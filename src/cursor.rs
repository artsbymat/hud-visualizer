use crate::{
    activity::{self, Face},
    cursor_preview::{raster, RADIUS, SIDE},
    cursor_probe::Tracker,
    render::Image,
    session::{Monitor, Privacy},
    surface::Halo,
    theme::Colors,
    Point, Result,
};
use rustix::event::{PollFd, PollFlags};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const LIFE: Duration = Duration::from_millis(350);
const TINT: Duration = Duration::from_millis(150);
const LIMIT: usize = 4;
const WAVE_SIDE: i32 = 192;

#[derive(serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub ripples: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            ripples: true,
        }
    }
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

struct Ripple {
    origin: Point,
    color: u32,
    start: Instant,
    layer: Option<Halo>,
}

impl Ripple {
    fn render(&mut self, now: Instant) -> Result<()> {
        if self.layer.as_ref().is_some_and(Halo::pending) {
            return Ok(());
        }
        let layer = match &mut self.layer {
            Some(layer) => layer,
            None => {
                let layer = Halo::cursor_layer(WAVE_SIDE)?;
                layer.center(self.origin);
                self.layer.insert(layer)
            }
        };
        let t = now.saturating_duration_since(self.start).as_secs_f32() / LIFE.as_secs_f32();
        layer.replace(waves(self.color, t))
    }
}

fn waves(color: u32, t: f32) -> Image {
    let mut bytes = vec![0; (WAVE_SIDE * WAVE_SIDE * 4) as usize];
    let radii = [0.28, 0.53].map(|growth| RADIUS as f32 * (1. + growth * (1. - (1. - t).powi(2))));
    let strength = [0.9 * (1. - t), 0.7 * (1. - t).powi(2)];
    for (i, pixel) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let offset = |v: i32| v as f32 + 0.5 - WAVE_SIDE as f32 / 2.;
        let x = offset(i as i32 % WAVE_SIDE);
        let y = offset(i as i32 / WAVE_SIDE);
        let r = (x * x + y * y).sqrt();
        let wave = |j: usize| strength[j] * (2. - (r - radii[j]).abs()).clamp(0., 1.);
        let alpha = (255. * (1. - (1. - wave(0)) * (1. - wave(1)))).round() as u32;
        if alpha > 0 {
            *pixel = crate::cursor_preview::premultiply(color, alpha);
        }
    }
    Image {
        width: WAVE_SIDE,
        height: WAVE_SIDE,
        scale: Default::default(),
        bytes,
    }
}

#[derive(Default)]
pub struct Cursor {
    tracker: Option<Tracker>,
    demo_until: Option<Instant>,
    ring: Option<Halo>,
    submitted: Option<(Point, Option<u32>)>,
    held: Vec<(usize, usize, u32)>,
    clicks: VecDeque<Ripple>,
    unavailable: bool,
}

impl Cursor {
    pub fn start(&mut self, monitor: &Monitor, privacy: &Privacy) {
        match Tracker::start(monitor, privacy) {
            Ok(tracker) => self.tracker = Some(tracker),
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
            self.tracker.as_ref().and_then(Tracker::position)
        }
    }
    pub fn demo(&mut self, button: usize, colors: Colors, now: Instant) {
        self.demo_until = Some(now + LIFE);
        self.click(button, colors, now);
    }
    pub fn input(&mut self, device: usize, event: evdev::InputEvent, colors: Colors) {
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
            }
        } else if pressed && self.position().is_some() {
            self.held
                .push((device, button, colors.color(Face::Mouse(button))));
            self.click(button, colors, Instant::now());
        }
    }
    fn click(&mut self, button: usize, colors: Colors, now: Instant) {
        let Some(origin) = self.position() else {
            return;
        };
        self.push(origin, button, colors, now);
    }
    fn push(&mut self, origin: Point, button: usize, colors: Colors, now: Instant) {
        if self.clicks.len() == LIMIT {
            self.clicks.pop_front();
        }
        self.clicks.push_back(Ripple {
            origin,
            color: colors.color(Face::Mouse(button)),
            start: now,
            layer: None,
        });
    }
    fn tint(&self, now: Instant) -> Option<u32> {
        if self.demo_until.is_some() {
            self.clicks
                .back()
                .filter(|click| now < click.start + TINT)
                .map(|click| click.color)
        } else {
            self.held.last().map(|entry| entry.2)
        }
    }
    fn target(&self, now: Instant) -> Option<(Point, Option<u32>)> {
        let tint = self.tint(now);
        self.position().map(|point| (point, tint))
    }
    pub fn next(&self, now: Instant) -> Option<Instant> {
        if self.target(now) != self.submitted && !self.ring.as_ref().is_some_and(Halo::pending) {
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
            .map(|c| c.start + LIFE)
            .into_iter()
            .chain(self.demo_until)
            .chain(
                self.clicks
                    .back()
                    .map(|c| c.start + TINT)
                    .filter(|t| self.demo_until.is_some() && *t > now),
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
            .chain(self.clicks.iter().filter_map(|c| c.layer.as_ref()))
        {
            fds.push(PollFd::new(layer, layer.interests()));
        }
    }
    pub fn dispatch(&mut self, events: &[PollFlags]) -> Result<()> {
        let mut flags = events.iter();
        if let Some(tracker) = &mut self.tracker {
            tracker.dispatch(*flags.next().ok_or("missing tracker")?)?;
        }
        for (layer, flags) in self
            .ring
            .iter_mut()
            .chain(self.clicks.iter_mut().filter_map(|c| c.layer.as_mut()))
            .zip(flags)
        {
            if !flags.is_empty() {
                layer.dispatch(*flags)?;
            }
        }
        if self.position().is_none() {
            self.ring = None;
            self.submitted = None;
            self.clicks.clear();
            self.held.clear();
        }
        Ok(())
    }
    pub fn draw(&mut self, now: Instant, colors: Colors) -> Result<()> {
        if self.demo_until.is_some_and(|end| now >= end) {
            *self = Self::default();
            return Ok(());
        }
        self.clicks.retain(|c| now < c.start + LIFE);
        let Some(target) = self.target(now) else {
            return Ok(());
        };
        if self.submitted != Some(target) && !self.ring.as_ref().is_some_and(Halo::pending) {
            let ring = match &mut self.ring {
                Some(layer) => layer,
                None => self.ring.insert(Halo::cursor_layer(SIDE)?),
            };
            ring.center(target.0);
            if self.submitted.is_none_or(|last| last.1 != target.1) {
                let bytes = raster(target.1.unwrap_or(colors.0[0]), target.1.is_some());
                ring.replace(Image {
                    width: SIDE,
                    height: SIDE,
                    bytes,
                    scale: Default::default(),
                })?;
            } else {
                ring.commit_position()?;
            }
            self.submitted = Some(target);
        }
        for click in &mut self.clicks {
            click.render(now)?;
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
        cursor.draw(later, colors).unwrap();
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
        assert_eq!(cursor.target(now), Some(((240, 240), Some(colors.0[2]))));
        assert_eq!(cursor.target(now + TINT), Some(((240, 240), None)));
        cursor.draw(now + LIFE, colors).unwrap();
        assert_eq!(cursor.status(), "off");
        assert_eq!(cursor.next(now + LIFE), None);
    }

    #[test]
    fn two_ripples_expand_and_fade_without_clipping() {
        let color = Palette::Aurora.values()[1];
        let middle = waves(color, 0.5);
        let center = WAVE_SIDE / 2;
        let alpha = |r: i32| {
            u32::from_ne_bytes(
                middle.bytes.as_chunks::<4>().0[(center * WAVE_SIDE + center + r) as usize],
            ) >> 24
        };
        assert_eq!(alpha(0), 0);
        assert!(alpha(72) > alpha(83) && alpha(83) > 0);
        assert_eq!(alpha(78), 0);
        assert_eq!(alpha(95), 0);
        assert!(waves(color, 1.).bytes.iter().all(|b| *b == 0));
        assert_ne!(raster(color, true), raster(color, false));
    }
}
