mod raster;
mod scroll;
mod visibility;
#[cfg(test)]
use crate::render::Scale;
use crate::{
    activity::{self, Face},
    cursor_probe::Tracker,
    motion::{gesture_fraction, GESTURE},
    render::{gesture_badge, Image, BADGE_SIDE},
    session::{Monitor, Privacy},
    surface::Halo,
    theme::Colors,
    touchpad::Icon,
    Point, Result,
};
use raster::effect_frame;
pub(crate) use raster::raster;
use rustix::event::{PollFd, PollFlags};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
pub(crate) use visibility::Visibility;
use visibility::VisibilityState;

#[cfg(test)]
const LIFE: Duration = Duration::from_millis(350);
const TINT: Duration = Duration::from_millis(150);
const LIMIT: usize = 4;
#[derive(Clone, Copy, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    #[default]
    Circle,
    Squircle,
    Rhombus,
}

impl Shape {
    pub fn distance(self, x: f32, y: f32) -> f32 {
        match self {
            Self::Circle => (x * x + y * y).sqrt(),
            Self::Squircle => (x.powi(4) + y.powi(4)).sqrt().sqrt(),
            Self::Rhombus => x.abs() + y.abs(),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    #[default]
    Ripple,
    Pulse,
    Flash,
    None,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
struct ButtonColors {
    left: Option<String>,
    right: Option<String>,
    middle: Option<String>,
    back: Option<String>,
    forward: Option<String>,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub ripples: bool,
    pub gestures: bool,
    pub visibility: Visibility,
    idle_timeout: u64,
    fade_duration: u64,
    pub shape: Shape,
    pub size: i32,
    pub thickness: i32,
    pub glow: bool,
    pub opacity: f32,
    color: String,
    #[serde(skip)]
    pub idle: u32,
    pub effect: Effect,
    effect_duration: u64,
    hold: Option<bool>,
    pub hold_opacity: f32,
    pub glow_intensity: f32,
    ripple_thickness: i32,
    ripple_expansion: f32,
    colors: Box<ButtonColors>,
    #[serde(skip)]
    resolved: [Option<u32>; 5],
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            ripples: true,
            gestures: true,
            visibility: Visibility::Always,
            idle_timeout: 1000,
            fade_duration: 200,
            shape: Shape::Circle,
            size: 120,
            thickness: 4,
            glow: true,
            opacity: 1.,
            color: "primary".into(),
            idle: crate::theme::Palette::Aurora.values()[0],
            effect: Effect::Ripple,
            effect_duration: 350,
            hold: None,
            hold_opacity: 0.19,
            glow_intensity: 1.,
            ripple_thickness: 3,
            ripple_expansion: 1.53,
            colors: Box::default(),
            resolved: [None; 5],
        }
    }
}
impl Settings {
    pub fn motion_only(&self) -> bool {
        self.visibility == Visibility::Movement
    }
    pub fn click_only(&self) -> bool {
        self.visibility == Visibility::Click
    }
    pub fn needs_buttons(&self) -> bool {
        (self.ripples && self.effect != Effect::None)
            || self.hold.unwrap_or(self.ripples)
            || self.visibility != Visibility::Always
    }
    fn lifetime(&self) -> Duration {
        Duration::from_millis(self.effect_duration)
    }
    fn button_color(&self, button: usize, colors: Colors) -> u32 {
        self.resolved[button].unwrap_or_else(|| colors.color(Face::Mouse(button)))
    }
    pub fn validate(&mut self, colors: Colors) -> Result<()> {
        if !(1..=60000).contains(&self.idle_timeout) {
            return Err("cursor.idle_timeout must be 1..60000 ms".into());
        }
        if self.fade_duration > 5000 {
            return Err("cursor.fade_duration must be 0..5000 ms".into());
        }
        if !(24..=240).contains(&self.size)
            || self.size % 2 != 0
            || !(1..=12.min(self.size / 4)).contains(&self.thickness)
            || !(0.0..=1.).contains(&self.opacity)
        {
            return Err("cursor.size must be even (24..240), cursor.thickness 1..12 and at most size/4, cursor.opacity 0..1".into());
        }
        if !(1..=5000).contains(&self.effect_duration) {
            return Err("cursor.effect_duration must be 1..5000 ms".into());
        }
        if !(0.0..=1.).contains(&self.hold_opacity) {
            return Err("cursor.hold_opacity must be 0..1".into());
        }
        if !(0.0..=2.).contains(&self.glow_intensity) {
            return Err("cursor.glow_intensity must be 0..2".into());
        }
        if !(1..=12).contains(&self.ripple_thickness) {
            return Err("cursor.ripple_thickness must be 1..12".into());
        }
        if !(1.0..=2.).contains(&self.ripple_expansion) {
            return Err("cursor.ripple_expansion must be 1..2".into());
        }
        self.hold.get_or_insert(self.ripples);
        self.idle = colors
            .resolve_color(&self.color)
            .map_err(|_| "invalid cursor.color")?;
        let c = &self.colors;
        for (dest, value) in self
            .resolved
            .iter_mut()
            .zip([&c.left, &c.right, &c.middle, &c.back, &c.forward])
        {
            *dest = value
                .as_deref()
                .map(|v| colors.resolve_color(v))
                .transpose()
                .map_err(|_| "invalid cursor.colors role or #RRGGBB")?;
        }
        Ok(())
    }
    pub fn side(&self) -> i32 {
        self.size
            + if matches!(self.shape, Shape::Rhombus) {
                64
            } else {
                48
            }
    }
    fn effect_side(&self) -> i32 {
        let expansion = match self.effect {
            Effect::Ripple => self.ripple_expansion,
            Effect::Pulse => 1.24,
            _ => 1.,
        };
        2 * ((self.size as f32 * expansion / 2.).ceil() as i32 + self.ripple_thickness + 2)
    }
}

#[derive(Default, Clone, Copy)]
pub struct Overrides {
    shape: Option<Shape>,
    visibility: Option<Visibility>,
    effect: Option<Effect>,
}
impl Overrides {
    pub fn update(&mut self, command: &str) -> bool {
        match command {
            "v1 cursor shape circle" => self.shape = Some(Shape::Circle),
            "v1 cursor shape squircle" => self.shape = Some(Shape::Squircle),
            "v1 cursor shape rhombus" => self.shape = Some(Shape::Rhombus),
            "v1 cursor visibility always" => self.visibility = Some(Visibility::Always),
            "v1 cursor visibility movement" => self.visibility = Some(Visibility::Movement),
            "v1 cursor visibility click" => self.visibility = Some(Visibility::Click),
            "v1 cursor effect ripple" => self.effect = Some(Effect::Ripple),
            "v1 cursor effect pulse" => self.effect = Some(Effect::Pulse),
            "v1 cursor effect flash" => self.effect = Some(Effect::Flash),
            "v1 cursor effect none" => self.effect = Some(Effect::None),
            _ => return false,
        }
        true
    }
    pub fn apply(&self, settings: &mut Settings) {
        if let Some(shape) = self.shape {
            settings.shape = shape;
        }
        if let Some(visibility) = self.visibility {
            settings.visibility = visibility;
        }
        if let Some(effect) = self.effect {
            settings.ripples = effect != Effect::None;
            settings.effect = effect;
        }
    }
}

pub fn preview_args(args: &[String], mut style: Settings) -> Result<(u64, Settings)> {
    if args.first().is_some_and(|arg| arg.starts_with("--")) {
        let mut seconds = 15;
        for pair in args.chunks(2) {
            let [key, value] = pair else {
                return Err("missing cursor preview option value".into());
            };
            match key.as_str() {
                "--shape" => {
                    style.shape = match value.as_str() {
                        "circle" => Shape::Circle,
                        "squircle" => Shape::Squircle,
                        "rhombus" => Shape::Rhombus,
                        _ => return Err("expected circle, squircle or rhombus".into()),
                    }
                }
                "--effect" => {
                    style.ripples = true;
                    style.effect = match value.as_str() {
                        "ripple" => Effect::Ripple,
                        "pulse" => Effect::Pulse,
                        "flash" => Effect::Flash,
                        "none" => Effect::None,
                        _ => return Err("expected ripple, pulse, flash or none".into()),
                    }
                }
                "--visibility" => {
                    style.visibility = match value.as_str() {
                        "always" => Visibility::Always,
                        "movement" => Visibility::Movement,
                        "click" => Visibility::Click,
                        _ => return Err("expected always, movement or click".into()),
                    }
                }
                "--size" => style.size = value.parse()?,
                "--thickness" => style.thickness = value.parse()?,
                "--opacity" => style.opacity = value.parse()?,
                "--color" => style.color = value.clone(),
                "--duration" => seconds = value.parse()?,
                _ => return Err("unknown cursor preview option".into()),
            }
        }
        return Ok((seconds, style));
    }
    let args = match args {
        [first, rest @ ..] if first.parse::<u64>().is_err() => {
            style.shape = match first.as_str() {
                "circle" => Shape::Circle,
                "squircle" => Shape::Squircle,
                "rhombus" => Shape::Rhombus,
                _ => return Err("expected circle, squircle or rhombus".into()),
            };
            rest
        }
        _ => args,
    };
    let seconds = match args {
        [] => 15,
        [seconds] => seconds.parse()?,
        _ => return Err("expected an optional shape and duration".into()),
    };
    Ok((seconds, style))
}

pub fn demo_button(command: &str) -> Option<usize> {
    if command == "v1 preview cursor" {
        return Some(0);
    }
    let button = command.strip_prefix("v1 preview cursor ")?;
    ["left", "right", "middle", "back", "forward"]
        .iter()
        .position(|name| *name == button)
}

const BADGE_FADE: Duration = Duration::from_millis(160);
struct Badge {
    icon: Icon,
    scroll: Option<scroll::Scroll>,
    color: u32,
    start: Instant,
    layer: Option<Halo>,
}
impl Badge {
    fn end(&self) -> Instant {
        self.start + self.scroll.as_ref().map_or(GESTURE, |s| s.active) + BADGE_FADE
    }
    fn next(&self, now: Instant) -> Instant {
        if self.layer.as_ref().is_some_and(Halo::pending) {
            self.end()
        } else {
            now
        }
    }
    fn center((x, y): Point, size: i32) -> Point {
        let gap = size / 2 + 8;
        let dx = BADGE_SIDE / 2;
        let dy = gap + BADGE_SIDE / 2;
        (
            if x >= dx + BADGE_SIDE / 2 {
                x - dx
            } else {
                x + dx
            },
            if y >= dy + BADGE_SIDE / 2 {
                y - dy
            } else {
                y + dy
            },
        )
    }
    fn draw(
        &mut self,
        now: Instant,
        point: Point,
        style: &Settings,
        output: Option<&str>,
    ) -> Result<()> {
        if self.layer.as_ref().is_some_and(Halo::pending) {
            return Ok(());
        }
        let elapsed = now.saturating_duration_since(self.start);
        let (progress, alpha) = match &self.scroll {
            Some(scroll) => scroll.frame(elapsed),
            None => (
                gesture_fraction(elapsed),
                (self.end().saturating_duration_since(now).as_secs_f32()
                    / BADGE_FADE.as_secs_f32())
                .min(1.),
            ),
        };
        let layer = match &mut self.layer {
            Some(layer) => layer,
            None => self.layer.insert(Halo::cursor_layer(BADGE_SIDE, output)?),
        };
        layer.center(Self::center(point, style.size));
        layer.replace(gesture_badge(
            self.icon,
            progress,
            self.color,
            style.opacity * alpha,
            layer.scale(),
        ))
    }
}

struct Click {
    count: u16,
    owner: Option<(usize, usize)>,
    output: Option<String>,
    origin: Point,
    color: u32,
    start: Instant,
    layer: Option<Halo>,
}

impl Click {
    fn render(&mut self, now: Instant, style: &Settings) -> Result<()> {
        if self.layer.as_ref().is_some_and(Halo::pending) {
            return Ok(());
        }
        let layer = match &mut self.layer {
            Some(layer) => layer,
            None => {
                let layer = Halo::cursor_layer(style.effect_side(), self.output.as_deref())?;
                layer.center(self.origin);
                self.layer.insert(layer)
            }
        };
        let t = now.saturating_duration_since(self.start).as_secs_f32()
            / style.lifetime().as_secs_f32();
        let mut image = effect_frame(style, self.color, t, layer.scale());
        if self.count > 1 {
            raster::click_dots(&mut image, style, self.color, self.count, t);
        }
        layer.replace(image)
    }
}

#[derive(Default)]
pub struct Cursor {
    style: Settings,
    tracker: Option<Tracker>,
    output: Option<String>,
    demo_until: Option<Instant>,
    demo_color: Option<u32>,
    gesture: Option<(Instant, bool)>,
    badge: Option<Badge>,
    ring: Option<Halo>,
    submitted: Option<(Point, Option<u32>, u8)>,
    submitted_drag: bool,
    visibility: VisibilityState,
    point: Option<Point>,
    held: Vec<(usize, usize, u32)>,
    dragging: Vec<(usize, usize)>,
    clicks: VecDeque<Click>,
    unavailable: bool,
}

impl Cursor {
    pub fn new(style: &Settings) -> Self {
        Self {
            style: style.clone(),
            ..Default::default()
        }
    }
    pub fn start(&mut self, monitor: &Monitor, privacy: &Privacy) {
        if self.style.opacity == 0. {
            return;
        }
        match Tracker::start(monitor, privacy) {
            Ok(tracker) => {
                self.output = tracker.output().map(str::to_owned);
                self.point = tracker.position();
                self.tracker = Some(tracker)
            }
            Err(_) => self.disable(),
        }
    }
    pub fn disable(&mut self) {
        *self = Self {
            unavailable: true,
            ..Default::default()
        };
        eprintln!("cursor unavailable, check session, output and cursorpos permission");
    }
    pub fn status(&self) -> &'static str {
        if self.unavailable {
            "unavailable"
        } else if self.tracker.is_some() {
            "active"
        } else if self.demo_until.is_some() {
            "preview"
        } else {
            "off"
        }
    }
    pub fn tracking(&self) -> bool {
        self.tracker.is_some()
    }
    fn position(&self) -> Option<Point> {
        if self.demo_until.is_some() {
            Some((240, 240))
        } else {
            self.point
        }
    }
    pub fn demo_command(
        &mut self,
        command: &str,
        base: &Settings,
        colors: Colors,
        now: Instant,
    ) -> bool {
        let mut style = base.clone();
        let gesture = match command.strip_prefix("v1 preview cursor ") {
            Some(kind @ ("hold" | "drag")) => Some((now, kind == "drag")),
            Some(kind @ ("ripple" | "pulse" | "flash" | "none")) => {
                style.ripples = true;
                style.effect = match kind {
                    "ripple" => Effect::Ripple,
                    "pulse" => Effect::Pulse,
                    "flash" => Effect::Flash,
                    _ => Effect::None,
                };
                None
            }
            _ if demo_button(command).is_some() => None,
            _ => return false,
        };
        if self.style.effect != style.effect || self.gesture.is_some() || gesture.is_some() {
            *self = Self::new(&style);
        }
        self.style = style;
        self.demo(demo_button(command).unwrap_or(0), colors, now);
        self.gesture = gesture;
        if gesture.is_some() {
            self.demo_until = Some(now + Duration::from_millis(1500).max(self.style.lifetime()));
        }
        true
    }
    pub fn demo(&mut self, button: usize, colors: Colors, now: Instant) {
        self.demo_until = Some(now + self.style.lifetime().max(TINT));
        self.demo_color = self
            .style
            .hold
            .unwrap_or(self.style.ripples)
            .then(|| self.style.button_color(button, colors));
        self.click(button, colors, now);
    }
    pub fn show_gesture(&mut self, icon: Icon, now: Instant) {
        if !self.style.gestures || self.point.is_none() || self.style.opacity == 0. {
            return;
        }
        if let Some(badge) = self.badge.as_mut().filter(|b| now < b.end()) {
            use crate::touchpad::Direction::{Down, Left, Right, Up};
            if let (Icon::Swipe(2, old), Icon::Swipe(2, new), Some(scroll)) =
                (badge.icon, icon, &mut badge.scroll)
            {
                let reverse = matches!(
                    (old, new),
                    (Up, Down) | (Down, Up) | (Left, Right) | (Right, Left)
                );
                if old == new || reverse {
                    scroll.repeat(now.saturating_duration_since(badge.start), reverse);
                    badge.start = now;
                    badge.icon = icon;
                    return;
                }
            }
        }
        let layer = self.badge.take().and_then(|badge| badge.layer);
        self.badge = Some(Badge {
            icon,
            scroll: matches!(icon, Icon::Swipe(2, _)).then(scroll::Scroll::new),
            color: self.style.idle,
            start: now,
            layer,
        });
    }
    pub fn interaction(&mut self, id: usize, change: crate::pointer::Change, colors: Colors) {
        use crate::pointer::Action;
        let button = change.button;
        let key = (id, button);
        for click in &mut self.clicks {
            if click.owner == Some(key) {
                click.count = 1;
            }
        }
        match change.action {
            Action::Count(n) if n > 1 && self.position().is_some() => {
                if let Some(click) = self.clicks.back_mut() {
                    click.count = n;
                    click.owner = Some(key);
                }
            }
            Action::Drag if self.held.iter().any(|&(device, k, _)| (device, k) == key) => {
                self.dragging.push(key);
            }
            Action::Drop if self.dragging.contains(&key) => {
                self.dragging.retain(|&held| held != key);
                self.click(button, colors, Instant::now());
            }
            _ => (),
        }
    }
    pub fn input(&mut self, device: usize, event: evdev::InputEvent, colors: Colors) {
        self.input_at(device, event, colors, Instant::now());
    }
    fn input_at(&mut self, device: usize, event: evdev::InputEvent, colors: Colors, now: Instant) {
        let Some((button, pressed)) = activity::button_change(event) else {
            return;
        };
        let slot = self
            .held
            .iter()
            .position(|&(id, key, _)| (id, key) == (device, button));
        if let Some(index) = slot {
            if !pressed {
                self.held.remove(index);
                if self.held.is_empty() {
                    self.visibility.button(&self.style, now, false);
                }
            }
        } else if pressed && self.position().is_some() {
            self.held
                .push((device, button, self.style.button_color(button, colors)));
            self.visibility.button(&self.style, now, true);
            self.click(button, colors, now);
        }
    }
    fn click(&mut self, button: usize, colors: Colors, now: Instant) {
        let Some(origin) = self.position() else {
            return;
        };
        self.push(origin, button, colors, now);
    }
    fn push(&mut self, origin: Point, button: usize, colors: Colors, now: Instant) {
        if self.style.opacity == 0. || !self.style.ripples || self.style.effect == Effect::None {
            return;
        }
        if self.clicks.len() == LIMIT {
            self.clicks.pop_front();
        }
        self.clicks.push_back(Click {
            count: 1,
            owner: None,
            output: self.output.clone(),
            origin,
            color: self.style.button_color(button, colors),
            start: now,
            layer: None,
        });
    }
    fn tint(&self, now: Instant) -> Option<u32> {
        if self.gesture.is_some() {
            return self.demo_color;
        }
        if let Some(end) = self.demo_until {
            self.demo_color
                .filter(|_| now < end - self.style.lifetime().max(TINT) + TINT)
        } else {
            self.held
                .last()
                .filter(|_| self.style.hold.unwrap_or(self.style.ripples))
                .map(|entry| entry.2)
        }
    }
    fn target(&self, now: Instant) -> Option<(Point, Option<u32>, u8)> {
        let alpha = if self.demo_until.is_some() {
            255
        } else {
            self.visibility.alpha(&self.style, now)
        };
        self.position()
            .filter(|_| alpha > 0 && self.style.opacity > 0.)
            .map(|mut point| {
                if let Some((start, true)) = self.gesture {
                    point.0 += (now.saturating_duration_since(start).as_secs_f32().min(1.5) * 160.)
                        .round() as i32;
                }
                (point, self.tint(now), alpha)
            })
    }
    fn is_dragging(&self) -> bool {
        !self.dragging.is_empty() && self.style.hold.unwrap_or(self.style.ripples)
    }
    fn dirty(&self) -> bool {
        self.ring.as_ref().is_some_and(Halo::needs_redraw)
            || (self.ring.is_some() && self.submitted_drag != self.is_dragging())
    }
    pub fn next(&self, now: Instant) -> Option<Instant> {
        if self.style.opacity == 0. {
            return self.demo_until;
        }
        let target = self.target(now);
        if (target != self.submitted || self.dirty())
            && (target.is_none() || !self.ring.as_ref().is_some_and(Halo::pending))
        {
            return Some(now);
        }
        if self
            .clicks
            .iter()
            .any(|c| !c.layer.as_ref().is_some_and(Halo::pending))
        {
            return Some(now);
        }
        self.clicks
            .front()
            .map(|c| c.start + self.style.lifetime())
            .into_iter()
            .chain(
                self.visibility
                    .next(now, self.ring.as_ref().is_some_and(Halo::pending)),
            )
            .chain(self.gesture.and_then(|(start, drag)| {
                let end = start + Duration::from_millis(1500);
                (drag
                    && now < end
                    && self.style.opacity > 0.
                    && !self.ring.as_ref().is_some_and(Halo::pending))
                .then(|| (now + Duration::from_nanos(6_250_000)).min(end))
            }))
            .chain(self.badge.as_ref().map(|badge| badge.next(now)))
            .chain(self.demo_until)
            .chain(
                self.demo_until
                    .map(|end| end - self.style.lifetime().max(TINT) + TINT)
                    .filter(|t| *t > now),
            )
            .min()
    }
    pub fn poll<'a>(&'a self, fds: &mut Vec<PollFd<'a>>) {
        if let Some(tracker) = &self.tracker {
            fds.push(tracker.poll());
        }
        for layer in self
            .ring
            .iter()
            .chain(self.badge.as_ref().and_then(|badge| badge.layer.as_ref()))
            .chain(self.clicks.iter().filter_map(|c| c.layer.as_ref()))
        {
            fds.push(PollFd::new(layer, layer.interests()));
        }
    }
    pub fn dispatch(&mut self, events: &[PollFlags]) -> Result<()> {
        let mut flags = events.iter();
        let mut left = false;
        if let Some(tracker) = &mut self.tracker {
            left = tracker.dispatch(*flags.next().ok_or("missing tracker")?)?;
        }
        for (layer, flags) in self
            .ring
            .iter_mut()
            .chain(self.badge.as_mut().and_then(|badge| badge.layer.as_mut()))
            .chain(self.clicks.iter_mut().filter_map(|c| c.layer.as_mut()))
            .zip(flags)
        {
            if !flags.is_empty() {
                layer.dispatch(*flags)?;
            }
        }
        if let Some(tracker) = &self.tracker {
            let now = Instant::now();
            let point = tracker.position();
            if tracker.multiple() {
                if self.output.as_deref() != tracker.output() {
                    self.cross(tracker.output().map(str::to_owned), point, now);
                } else if point.is_some() {
                    self.observe(point, now);
                }
            } else {
                if left {
                    self.observe(None, now);
                }
                self.observe(point, now);
            }
        }
        Ok(())
    }
    fn cross(&mut self, output: Option<String>, point: Option<Point>, now: Instant) {
        self.ring = None;
        self.submitted = None;
        self.badge = None;
        self.point = point;
        self.output = output;
        if self.held.is_empty() {
            self.visibility = VisibilityState::default();
            if self.output.is_some() {
                self.visibility.moved(&self.style, now);
            }
        }
    }
    pub fn observe(&mut self, point: Option<Point>, now: Instant) {
        if self.point.is_some() && self.point != point && point.is_some() && self.held.is_empty() {
            self.visibility.moved(&self.style, now);
        }
        self.point = point;
        if point.is_none() {
            self.visibility = VisibilityState::default();
            self.ring = None;
            self.submitted = None;
            self.badge = None;
            self.clicks.clear();
            self.held.clear();
            self.dragging.clear();
        }
    }
    pub fn draw(&mut self, now: Instant) -> Result<()> {
        if self.demo_until.is_some_and(|end| now >= end) {
            *self = Self::new(&self.style);
            return Ok(());
        }
        self.clicks
            .retain(|c| now < c.start + self.style.lifetime());
        self.visibility.advance(&self.style, now);
        if let Some(target) = self.target(now) {
            if (self.submitted != Some(target) || self.dirty())
                && !self.ring.as_ref().is_some_and(Halo::pending)
            {
                let dragging = self.is_dragging();
                let ring = match &mut self.ring {
                    Some(layer) => layer,
                    None => self.ring.insert(Halo::cursor_layer(
                        self.style.side(),
                        self.output.as_deref(),
                    )?),
                };
                ring.center(target.0);
                if dragging != self.submitted_drag
                    || ring.needs_redraw()
                    || self
                        .submitted
                        .is_none_or(|last| last.1 != target.1 || last.2 != target.2)
                {
                    let bytes = raster::ring_pixels(
                        &self.style,
                        dragging,
                        target.1.unwrap_or(self.style.idle),
                        target.1.is_some(),
                        target.2,
                        ring.scale(),
                    );
                    ring.replace(Image {
                        width: self.style.side(),
                        height: self.style.side(),
                        bytes,
                        scale: ring.scale(),
                    })?;
                } else {
                    ring.commit_position()?;
                }
                self.submitted = Some(target);
                self.submitted_drag = dragging;
            }
        } else {
            self.ring = None;
            self.submitted = None;
        }
        if self.badge.as_ref().is_some_and(|badge| now >= badge.end()) {
            self.badge = None;
        }
        if let (Some(badge), Some(point)) = (&mut self.badge, self.point) {
            badge.draw(now, point, &self.style, self.output.as_deref())?;
        }
        for click in &mut self.clicks {
            click.render(now, &self.style)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Palette;
    use evdev::InputEvent;

    #[test]
    fn repeated_clicks_become_drag_then_drop_in_both_views() {
        use crate::{activity::Activity, pointer::Action};
        use std::time::SystemTime;
        let colors = Colors(Palette::Aurora.values());
        let mut cursor = Cursor::default();
        cursor.observe(Some((100, 100)), Instant::now());
        let mut activity = Activity::default();
        activity.reset(2);
        let mut send = |cursor: &mut Cursor, id, ms, ty, code, value| {
            let event = InputEvent::new(ty, code, value);
            let change = activity.pointer(id).update(
                event,
                SystemTime::UNIX_EPOCH + Duration::from_millis(ms),
                None,
            );
            cursor.input(id, event, colors);
            if let Some(change) = change {
                cursor.interaction(id, change, colors);
            }
            activity
                .feed_pointer(id, event, true, true, change)
                .unwrap()
        };
        for n in 1..=3u16 {
            let ms = u64::from(n) * 100;
            assert_eq!(send(&mut cursor, 0, ms, 1, 272, 1).repeats, n);
            assert_eq!(cursor.clicks.back().unwrap().count, n);
            if n < 3 {
                let frame = send(&mut cursor, 0, ms + 30, 1, 272, 0);
                assert_eq!(frame.repeats, n);
                assert_eq!(frame.drag, None);
            }
        }
        let drag = send(&mut cursor, 0, 320, 2, 0, 10);
        assert_eq!(drag.drag, Some(Action::Drag));
        assert_eq!(drag.repeats, 1);
        assert!(cursor.is_dragging());
        assert!(cursor.clicks.iter().all(|c| c.count == 1));
        cursor.observe(Some((150, 120)), Instant::now());
        let release = send(&mut cursor, 0, 410, 1, 272, 0);
        assert_eq!(release.drag, Some(Action::Drop));
        assert!(release.pressed.is_empty());
        assert!(!cursor.is_dragging());
        assert_eq!(cursor.clicks.back().unwrap().origin, (150, 120));
        assert_eq!(send(&mut cursor, 0, 450, 1, 272, 1).repeats, 1);
        send(&mut cursor, 0, 490, 1, 272, 0);
        assert_eq!(send(&mut cursor, 1, 540, 1, 272, 1).repeats, 1);
    }
    #[test]
    fn scroll_wrap_and_reversal_preserve_pixels() {
        use crate::touchpad::Direction::{Down, Up};
        let now = Instant::now();
        let mut cursor = Cursor::default();
        cursor.observe(Some((100, 100)), now);
        let up = Icon::Swipe(2, Up);
        let render = |icon, progress, opacity| {
            gesture_badge(icon, progress, 0xff9933, opacity, Scale::new(120)).bytes
        };
        assert_eq!(render(up, 0., 1.), render(up, 1., 1.));
        cursor.show_gesture(up, now);
        let pixels = |cursor: &Cursor, at: Instant| {
            let badge = cursor.badge.as_ref().unwrap();
            let (progress, alpha) = badge.scroll.as_ref().unwrap().frame(at - badge.start);
            render(badge.icon, progress, alpha)
        };
        let at = now + Duration::from_millis(100);
        let before = pixels(&cursor, at);
        assert!(before.iter().any(|v| *v != 0));
        cursor.show_gesture(Icon::Swipe(2, Down), at);
        assert_eq!(before, pixels(&cursor, at));
        assert_ne!(before, pixels(&cursor, at + Duration::from_millis(50)));
        assert_eq!(
            cursor.badge.as_ref().unwrap().end(),
            at + Duration::from_millis(310)
        );
    }
    #[test]
    fn touchpad_badge_tracks_edges_and_clears_on_exit() {
        let now = Instant::now();
        let mut cursor = Cursor::default();
        cursor.observe(Some((0, 0)), now);
        cursor.show_gesture(Icon::PinchIn, now);
        assert_eq!(cursor.next(now), Some(now));
        for point in [(0, 0), (1920, 0), (0, 1080), (1920, 1080)] {
            let (x, y) = Badge::center(point, 120);
            assert!((24..=1896).contains(&x));
            assert!((24..=1056).contains(&y));
            assert!(point.1.abs_diff(y) > 60 + 24);
        }
        cursor.show_gesture(Icon::PinchOut, now + GESTURE);
        let badge = cursor.badge.as_ref().unwrap();
        assert_eq!(badge.icon, Icon::PinchOut);
        assert_eq!(badge.end(), now + GESTURE * 2 + BADGE_FADE);
        cursor.cross(Some("other".into()), Some((1, 1)), now);
        assert!(cursor.badge.is_none());
        cursor.show_gesture(Icon::PinchIn, now);
        cursor.observe(None, now);
        assert!(cursor.badge.is_none());
        cursor.style.gestures = false;
        cursor.observe(Some((1, 1)), now);
        cursor.show_gesture(Icon::PinchIn, now);
        assert!(cursor.badge.is_none());
    }
    #[test]
    fn badge_animation_scales_and_preserves_alpha() {
        for scale in [
            Scale::new(60),
            Scale::new(120),
            Scale::new(150),
            Scale::new(240),
        ] {
            let render =
                |progress| gesture_badge(Icon::PinchOut, progress, 0xff9933, 0.5, scale).bytes;
            let pixels = render(0.);
            assert_ne!(pixels, render(1.));
            let visible = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| u32::from_ne_bytes(**pixel) >> 24 != 0)
                .count();
            assert!(visible > 0 && visible < pixels.len() / 4 / 8);
            assert_eq!(pixels.len(), (scale.px(BADGE_SIDE).pow(2) * 4) as usize);
            for pixel in pixels.as_chunks::<4>().0 {
                let p = u32::from_ne_bytes(*pixel);
                let alpha = p >> 24;
                assert!(alpha <= 128);
                for shift in [0, 8, 16] {
                    assert!((p >> shift) & 255 <= alpha);
                }
            }
        }
    }
    #[test]
    fn preview_shape_override_preserves_duration_and_style() {
        let base = Settings {
            size: 80,
            ..Default::default()
        };
        assert_eq!(preview_args(&["30".into()], base.clone()).unwrap().0, 30);
        for (name, diagonal) in [
            ("circle", std::f32::consts::SQRT_2),
            ("squircle", 1.189),
            ("rhombus", 2.),
        ] {
            let (duration, style) = preview_args(&[name.into()], base.clone()).unwrap();
            assert_eq!((duration, style.size), (15, 80));
            assert!((style.shape.distance(1., 1.) - diagonal).abs() < 0.001);
            assert_eq!(
                preview_args(&[name.into(), "5".into()], base.clone())
                    .unwrap()
                    .0,
                5
            );
        }
        assert!(preview_args(&["star".into()], base).is_err());
    }

    #[test]
    fn configured_shapes_and_effects_keep_transparent_edges() {
        let colors = Colors(Palette::Frost.values());
        for shape in ["circle", "squircle", "rhombus"] {
            for effect in ["ripple", "pulse", "flash", "none"] {
                let mut style: Settings = toml::from_str(&format!(
                    "shape='{shape}'\neffect='{effect}'\ncolor='#ff3300'\nglow=false\nopacity=0.5\nsize=80\nthickness=3"
                )).unwrap();
                style.validate(colors).unwrap();
                assert_eq!(style.idle, 0xff3300);
                let side = style.side() as usize;
                let ring = raster(&style, style.idle, false, 255, Scale::default());
                let alpha =
                    |x| u32::from_ne_bytes(ring.as_chunks::<4>().0[side / 2 * side + x]) >> 24;
                assert_eq!(alpha(side / 2 + 41usize), 0);
                assert_eq!(alpha(side / 2 + 38usize), 128);
                let mut cursor = Cursor::new(&style);
                let now = Instant::now();
                cursor.demo(1, colors, now);
                assert_eq!(cursor.tint(now), Some(colors.0[1]));
                assert_eq!(cursor.clicks.is_empty(), effect == "none");
                let frame = effect_frame(&style, style.idle, 0.5, Scale::default());
                assert_eq!(frame.bytes.iter().all(|v| *v == 0), effect == "none");
                assert!(frame.bytes[..frame.width as usize * 4]
                    .iter()
                    .all(|v| *v == 0));
                assert!(effect_frame(&style, style.idle, 1., Scale::default())
                    .bytes
                    .iter()
                    .all(|v| *v == 0));
            }
        }
    }

    #[test]
    fn only_button_presses_start_effects() {
        let mut cursor = Cursor::default();
        let colors = Colors(Palette::Aurora.values());
        let start = Instant::now();
        assert_eq!(cursor.next(start), None);
        cursor.input(0, InputEvent::new(1, 272, 1), colors);
        assert!(cursor.clicks.is_empty());
        cursor.demo_until = Some(start + LIFE);
        for (i, button) in ["left", "right", "middle", "back", "forward"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(demo_button(&format!("v1 preview cursor {button}")), Some(i));
            cursor.input(0, InputEvent::new(1, 272 + i as u16, 1), colors);
            assert_eq!(
                cursor.clicks.back().unwrap().color,
                colors.0[[0, 1, 2, 4, 5][i]]
            );
            cursor.clicks.clear();
        }
        for (kind, code, value) in [(1, 272, 0), (1, 272, 2), (1, 30, 1), (2, 8, 1)] {
            cursor.input(0, InputEvent::new(kind, code, value), colors);
        }
        assert!(cursor.clicks.is_empty());
    }

    #[test]
    fn hold_survives_ripples_and_releases_per_device() {
        let colors = Colors(Palette::Aurora.values());
        let now = Instant::now();
        let mut cursor = Cursor {
            demo_until: Some(now + LIFE),
            ..Default::default()
        };
        for (device, key) in [(0, 272), (1, 272), (0, 273), (0, 273)] {
            cursor.input(device, InputEvent::new(1, key, 1), colors);
        }
        assert_eq!(cursor.clicks.len(), 3);
        cursor.demo_until = None;
        let later = now + Duration::from_secs(10);
        cursor.draw(later).unwrap();
        assert!(cursor.clicks.is_empty());
        assert_eq!(cursor.tint(later), Some(colors.0[1]));
        cursor.input(0, InputEvent::new(1, 273, 0), colors);
        assert_eq!(cursor.tint(later), Some(colors.0[0]));
        cursor.input(0, InputEvent::new(1, 272, 0), colors);
        assert_eq!(cursor.tint(later), Some(colors.0[0]));
        cursor.input(1, InputEvent::new(1, 272, 0), colors);
        assert_eq!(cursor.tint(later), None);
        assert_eq!(cursor.next(later), None);
    }

    #[test]
    fn bounded_clicks_keep_their_own_origins_and_expire() {
        let mut cursor = Cursor::default();
        let colors = Colors(Palette::Frost.values());
        let now = Instant::now();
        cursor.demo(1, colors, now);
        for i in 1..=8 {
            cursor.push((i, -i), 2, colors, now);
        }
        assert_eq!(cursor.clicks.len(), LIMIT);
        assert_eq!(cursor.clicks.front().unwrap().origin, (5, -5));
        assert_eq!(cursor.clicks.back().unwrap().origin, (8, -8));
        assert_eq!(
            cursor.target(now),
            Some(((240, 240), Some(colors.0[1]), 255))
        );
        assert_eq!(cursor.target(now + TINT), Some(((240, 240), None, 255)));
        cursor.draw(now + LIFE).unwrap();
        assert_eq!(cursor.status(), "off");
        assert_eq!(cursor.next(now + LIFE), None);
    }

    #[test]
    fn two_ripples_expand_and_fade_without_clipping() {
        let color = Palette::Aurora.values()[1];
        let style = Settings::default();
        let side = style.effect_side();
        let middle = effect_frame(&style, color, 0.5, Scale::default());
        let center = side / 2;
        let alpha = |r: i32| {
            u32::from_ne_bytes(
                middle.bytes.as_chunks::<4>().0[(center * side + center + r) as usize],
            ) >> 24
        };
        assert_eq!(alpha(0), 0);
        assert!(alpha(72) > alpha(83) && alpha(83) > 0);
        assert_eq!(alpha(78), 0);
        assert_eq!(alpha(95), 0);
        assert!(effect_frame(&style, color, 1., Scale::default())
            .bytes
            .iter()
            .all(|b| *b == 0));
        assert_ne!(
            raster(&style, color, true, 255, Scale::default()),
            raster(&style, color, false, 255, Scale::default())
        );
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;
    use crate::theme::Palette;
    fn press(c: &mut Cursor, t: Instant, device: usize, key: u16, value: i32) {
        c.input_at(
            device,
            evdev::InputEvent::new(1, key, value),
            Colors(Palette::Aurora.values()),
            t,
        );
    }
    fn setup(mode: Visibility, fade: u64, t: Instant) -> Cursor {
        let mut c = Cursor::new(&Settings {
            visibility: mode,
            fade_duration: fade,
            ripples: false,
            ..Default::default()
        });
        c.observe(Some((1, 1)), t);
        c
    }
    #[test]
    fn legacy_and_disabled_settle_without_wakes() {
        let t = Instant::now();
        let style: Settings = toml::from_str("enabled=true").unwrap();
        assert!(style.visibility == Visibility::Always);
        let mut c = Cursor::new(&style);
        assert_eq!(c.next(t), None);
        c.observe(Some((4, 5)), t);
        assert_eq!(c.target(t), Some(((4, 5), None, 255)));
        c.submitted = c.target(t);
        assert_eq!(c.next(t), None);
        assert_eq!(Cursor::default().next(t), None);
    }
    #[test]
    fn duplicate_motion_does_not_postpone_fade_and_reversal_is_continuous() {
        let start = Instant::now();
        let t = |ms| start + Duration::from_millis(ms);
        let mut c = setup(Visibility::Movement, 200, start);
        assert_eq!(c.next(start), None);
        c.observe(Some((2, 1)), start);
        assert_eq!(c.target(t(100)).unwrap().2, 128);
        c.submitted = c.target(t(200));
        c.observe(Some((2, 1)), t(900));
        assert_eq!(c.next(t(900)), Some(t(1000)));
        c.visibility.advance(&c.style, t(1000));
        assert_eq!(c.target(t(1100)).unwrap().2, 128);
        c.observe(Some((88, 9)), t(1100));
        assert_eq!(c.target(t(1100)), Some(((88, 9), None, 128)));
        assert_eq!(c.target(t(1200)).unwrap().2, 255);
        c.draw(t(2300)).unwrap();
        assert_eq!(c.next(t(2300)), None);
    }
    #[test]
    fn hidden_press_drag_and_release_restart_idle() {
        let t = Instant::now();
        let later = t + Duration::from_secs(3);
        let mut c = setup(Visibility::Movement, 0, t);
        press(&mut c, t, 0, 272, 1);
        c.observe(Some((8, 9)), later);
        assert_eq!(c.target(later), Some(((8, 9), None, 255)));
        c.submitted = c.target(later);
        assert_eq!(c.next(later), None);
        press(&mut c, later, 0, 272, 0);
        let end = later + Duration::from_secs(1);
        assert_eq!(c.next(later), Some(end));
        c.draw(end).unwrap();
        assert_eq!(c.next(end), None);
    }
    #[test]
    fn click_tracks_each_device_even_without_effects() {
        let t = Instant::now();
        let mut c = setup(Visibility::Click, 0, t);
        c.observe(Some((10, 11)), t);
        assert!(c.style.needs_buttons());
        assert_eq!(c.next(t), None);
        for (d, k, v) in [
            (0, 272, 1),
            (1, 272, 1),
            (0, 273, 1),
            (1, 272, 0),
            (0, 272, 0),
        ] {
            press(&mut c, t, d, k, v);
            assert_eq!(c.target(t), Some(((10, 11), None, 255)));
        }
        assert!(c.clicks.is_empty());
        press(&mut c, t, 0, 273, 0);
        assert_eq!(c.next(t), None);
    }
    #[test]
    fn interrupted_click_and_leave_clear_all_transients() {
        let start = Instant::now();
        let t = |ms| start + Duration::from_millis(ms);
        let mut c = setup(Visibility::Click, 200, start);
        c.style.ripples = true;
        press(&mut c, start, 0, 272, 1);
        press(&mut c, t(100), 0, 272, 0);
        assert_eq!(c.target(t(100)).unwrap().2, 128);
        let before = c.target(t(150)).unwrap().2;
        press(&mut c, t(150), 0, 272, 1);
        assert_eq!(c.target(t(150)).unwrap().2, before);
        assert_eq!(c.clicks.len(), 2);
        c.observe(None, t(160));
        assert!(c.held.is_empty() && c.clicks.is_empty());
        assert_eq!(c.next(t(160)), None);
    }
}

#[test]
fn custom_hold_and_effects_are_independent() {
    let colors = Colors(crate::theme::Palette::Frost.values());
    let mut style: Settings = toml::from_str(
        "ripples=false\nhold=true\neffect_duration=999\n[colors]\nleft='danger'\nright='#123456'",
    )
    .unwrap();
    style.validate(colors).unwrap();
    assert_eq!(style.button_color(0, colors), colors.0[4]);
    assert_eq!(style.button_color(1, colors), 0x123456);
    assert_eq!(style.lifetime(), Duration::from_millis(999));
    assert!(style.needs_buttons());
    let mut c = Cursor::new(&style);
    let t = Instant::now();
    c.observe(Some((2, 3)), t);
    c.input_at(0, evdev::InputEvent::new(1, 272, 1), colors, t);
    assert_eq!(c.tint(t), Some(colors.0[4]));
    assert!(c.clicks.is_empty());
    c.style.hold = Some(false);
    assert!(!c.style.needs_buttons());
    c.style.ripples = true;
    c.input_at(0, evdev::InputEvent::new(1, 273, 1), colors, t);
    assert_eq!(c.tint(t), None);
    assert_eq!(c.clicks[0].color, 0x123456);
}

#[test]
fn preview_flags_and_gestures_are_temporary() {
    let base = Settings::default();
    let colors = Colors(crate::theme::Palette::Frost.values());
    let args="--shape squircle --visibility click --effect pulse --size 96 --thickness 3 --opacity 0.8 --color #123456 --duration 5".split_whitespace().map(String::from).collect::<Vec<_>>();
    let (seconds, mut style) = preview_args(&args, base.clone()).unwrap();
    style.validate(colors).unwrap();
    assert_eq!(
        (seconds, style.size, style.thickness, style.idle),
        (5, 96, 3, 0x123456)
    );
    assert!(style.click_only() && style.effect == Effect::Pulse);
    assert!(preview_args(&args[..15], base.clone()).is_err());
    let t = Instant::now();
    let mut c = Cursor::new(&base);
    for name in ["drag", "hold", "pulse", "flash", "ripple", "none"] {
        assert!(c.demo_command(&format!("v1 preview cursor {name}"), &base, colors, t));
        assert_eq!(
            c.target(t + Duration::from_millis(500)).unwrap().0 .0,
            if name == "drag" { 320 } else { 240 }
        );
    }
    assert!(base.effect == Effect::Ripple);
}

#[test]
fn scaled_cursor_geometry_stays_centered_and_bounded() {
    for units in [120, 150, 180, 210, 240] {
        let scale = Scale::new(units);
        for shape in [Shape::Circle, Shape::Squircle, Shape::Rhombus] {
            let mut style = Settings {
                shape,
                size: 98,
                ..Default::default()
            };
            let ring = raster(&style, style.idle, true, 200, scale);
            let side = scale.px(style.side()) as usize;
            assert_eq!(ring.len(), side * side * 4);
            let pixels = ring.as_chunks::<4>().0;
            assert_eq!(pixels[0], [0; 4]);
            assert!(pixels.iter().eq(pixels.iter().rev()));
            for effect in [Effect::Ripple, Effect::Pulse, Effect::Flash] {
                style.effect = effect;
                let image = effect_frame(&style, style.idle, 0.5, scale);
                let w = scale.px(image.width) as usize;
                assert_eq!(image.bytes.len(), w * w * 4);
                assert!(image.bytes[..4 * w].iter().all(|b| *b == 0));
                assert!(image.bytes.iter().any(|b| *b != 0));
            }
        }
    }
}

#[test]
fn crossing_keeps_drag_and_old_effect_on_its_own_output() {
    let mut c = Cursor::new(&Settings {
        visibility: Visibility::Click,
        fade_duration: 0,
        ..Default::default()
    });
    let now = Instant::now();
    c.cross(Some("A".into()), Some((15, 16)), now);
    c.input_at(
        0,
        evdev::InputEvent::new(1, 272, 1),
        Colors(crate::theme::Palette::Aurora.values()),
        now,
    );
    c.submitted = c.target(now);
    c.cross(None, None, now);
    assert_eq!(c.target(now), None);
    c.cross(Some("B".into()), Some((0, 16)), now);
    assert_eq!(c.submitted, None);
    assert_eq!(c.target(now).unwrap().0, (0, 16));
    assert_eq!(c.clicks[0].origin, (15, 16));
    assert_eq!(c.clicks[0].output.as_deref(), Some("A"));
    c.disable();
    assert_eq!(c.next(now), None);
    assert!(c.held.is_empty() && c.clicks.is_empty());
}
