use crate::{
    layout::{Layout, LetterModifiers, Modifier},
    touchpad::Direction,
    Result,
};
use evdev::{
    raw_stream::RawDevice as Device, EventSummary as E, InputEvent, KeyCode as K, LedCode,
    RelativeAxisCode as R, SynchronizationCode as S,
};
use std::{fs, io};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Face {
    Ctrl,
    Super,
    Shift,
    Alt,
    Key(u16),
    Mouse(usize),
    Scroll(&'static str),
    Gesture(crate::touchpad::Icon),
}
#[derive(Default)]
struct State {
    pointer: crate::pointer::Pointer,
    mods: Vec<(K, Modifier)>,
    held: Vec<Face>,
    wheel: [i64; 2],
    legacy: [i64; 2],
    fine: [Option<i64>; 2],
    dropped: bool,
}

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Frame {
    pub faces: Vec<Face>,
    pub pressed: Vec<Face>,
    pub repeats: u16,
    pub drag: Option<crate::pointer::Action>,
    pub letters: Vec<(u16, LetterModifiers)>,
}
impl Frame {
    pub fn modifiers(&self, code: u16) -> Option<LetterModifiers> {
        self.letters
            .iter()
            .find(|(key, _)| *key == code)
            .map(|(_, mods)| *mods)
    }
    pub fn preview(faces: Vec<Face>) -> Self {
        Self {
            faces,
            ..Self::default()
        }
    }
    pub fn deadline(&self, now: std::time::Instant, ms: u64) -> Option<std::time::Instant> {
        self.pressed
            .is_empty()
            .then(|| now + std::time::Duration::from_millis(ms))
    }
}
#[derive(Default, Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Shortcut,
    Keyboard,
    History,
}
impl Mode {
    pub fn rows(self, limit: usize) -> usize {
        if matches!(self, Self::Keyboard) {
            1
        } else {
            limit
        }
    }
    fn standalone(self, code: u16, allow_plain_keys: bool) -> bool {
        !matches!(self, Self::Shortcut)
            && (allow_plain_keys
                || matches!(code, 1 | 59..=68 | 87 | 88 | 103 | 105 | 106 | 108 | 111))
    }
}

#[derive(Default)]
pub struct Activity {
    pub mode: Mode,
    pub allow_plain_keys: bool,
    caps: bool,
    states: Vec<State>,
    pub layout: Layout,
    frame: Frame,
}
const MOD_FACES: [Face; 4] = [Face::Ctrl, Face::Super, Face::Shift, Face::Alt];
impl Modifier {
    fn face(self) -> Option<Face> {
        match self {
            Self::Ctrl => Some(Face::Ctrl),
            Self::Super => Some(Face::Super),
            Self::Shift => Some(Face::Shift),
            Self::Alt => Some(Face::Alt),
            Self::Level => None,
        }
    }
}
const BUTTONS: [K; 5] = [
    K::BTN_LEFT,
    K::BTN_RIGHT,
    K::BTN_MIDDLE,
    K::BTN_SIDE,
    K::BTN_EXTRA,
];

pub fn button_change(event: InputEvent) -> Option<(usize, bool)> {
    match event.destructure() {
        E::Key(_, key, value @ (0 | 1)) => BUTTONS
            .iter()
            .position(|b| *b == key)
            .map(|button| (button, value == 1)),
        _ => None,
    }
}
pub fn needs_check(event: InputEvent) -> bool {
    matches!(
        event.destructure(),
        E::Key(..)
            | E::RelativeAxis(
                _,
                R::REL_WHEEL | R::REL_HWHEEL | R::REL_WHEEL_HI_RES | R::REL_HWHEEL_HI_RES,
                _
            )
    )
}
impl Activity {
    pub fn reset(&mut self, count: usize) {
        self.caps = false;
        self.states.clear();
        self.states.resize_with(count, Default::default);
        self.frame = Frame::default();
    }
    pub fn sync_caps(&mut self, devices: &[Device]) {
        self.caps = devices
            .iter()
            .filter(|d| {
                d.supported_leds()
                    .is_some_and(|leds| leds.contains(LedCode::LED_CAPSL))
            })
            .find_map(|d| d.get_led_state().ok())
            .is_some_and(|leds| leds.contains(LedCode::LED_CAPSL));
    }
    fn held(&self, face: Face) -> bool {
        self.states
            .iter()
            .any(|d| d.mods.iter().any(|(_, m)| m.face() == Some(face)) || d.held.contains(&face))
    }
    fn refresh(&mut self) -> Option<Frame> {
        self.frame.pressed = self
            .frame
            .faces
            .iter()
            .copied()
            .filter(|f| self.held(*f))
            .collect();
        Some(self.frame.clone())
    }
    pub fn pointer(&mut self, id: usize) -> &mut crate::pointer::Pointer {
        &mut self.states[id].pointer
    }
    pub fn wheel(&mut self, id: usize, event: InputEvent) -> Option<Direction> {
        let d = self.states.get_mut(id)?;
        if d.dropped {
            return None;
        }
        match event.destructure() {
            E::RelativeAxis(_, axis, v) => {
                let i = match axis {
                    R::REL_WHEEL | R::REL_WHEEL_HI_RES => 0,
                    R::REL_HWHEEL | R::REL_HWHEEL_HI_RES => 1,
                    _ => return None,
                };
                if matches!(axis, R::REL_WHEEL | R::REL_HWHEEL) {
                    d.legacy[i] += i64::from(v)
                } else {
                    *d.fine[i].get_or_insert(0) += i64::from(v)
                }
                None
            }
            E::Synchronization(_, S::SYN_REPORT, _) => {
                let mut scroll = None;
                for i in 0..2 {
                    d.wheel[i] += d.fine[i].take().unwrap_or(d.legacy[i] * 120);
                    d.legacy[i] = 0;
                    if d.wheel[i].abs() >= 120 {
                        scroll = Some(match (i, d.wheel[i] > 0) {
                            (0, true) => Direction::Up,
                            (0, false) => Direction::Down,
                            (_, true) => Direction::Right,
                            _ => Direction::Left,
                        });
                        d.wheel[i] %= 120;
                    }
                }
                scroll
            }
            _ => None,
        }
    }
    pub fn scroll_frame(&mut self, direction: Direction, kb: bool) -> Option<Frame> {
        self.display(
            Some(Face::Scroll(match direction {
                Direction::Up => "Up",
                Direction::Down => "Down",
                Direction::Left => "Left",
                Direction::Right => "Right",
            })),
            kb,
        )
    }
    pub fn feed_pointer(
        &mut self,
        id: usize,
        event: InputEvent,
        kb: bool,
        mouse: bool,
        change: Option<crate::pointer::Change>,
    ) -> Option<Frame> {
        use crate::pointer::Action;
        let frame = self.feed(id, event, kb, mouse);
        let Some(change) = change.filter(|_| mouse) else {
            return frame;
        };
        let face = Face::Mouse(change.button);
        if change.action == Action::Drag {
            self.display(Some(face), kb)?;
        } else if !self.frame.faces.contains(&face) {
            return frame;
        }
        match change.action {
            Action::Count(n) => self.frame.repeats = n,
            Action::Drag | Action::Drop => {
                self.frame.repeats = 1;
                self.frame.drag = Some(change.action);
            }
        }
        Some(self.frame.clone())
    }
    pub fn feed(&mut self, id: usize, e: InputEvent, keyboard: bool, mouse: bool) -> Option<Frame> {
        let d = self.states.get_mut(id)?;
        if d.dropped {
            if matches!(e.destructure(), E::Synchronization(_, S::SYN_REPORT, _)) {
                d.dropped = false
            }
            return None;
        }
        let action = match e.destructure() {
            E::Synchronization(_, S::SYN_DROPPED, _) => {
                self.reset(self.states.len());
                self.states[id].dropped = true;
                return Some(Frame::default());
            }
            E::Led(_, LedCode::LED_CAPSL, value) if keyboard => {
                self.caps = value != 0;
                return None;
            }
            E::Key(_, k, v) => {
                if keyboard && v == 1 && self.layout.toggles_caps(k) {
                    self.caps = !self.caps;
                }
                if let Some(modifier) = self.layout.modifier(k) {
                    if !keyboard || !matches!(v, 0 | 1) {
                        return None;
                    }
                    let held = d.mods.iter().position(|(code, _)| *code == k);
                    if v == 0 {
                        d.mods.remove(held?);
                        if self.frame.faces.contains(&modifier.face()?) {
                            return self.refresh();
                        }
                        return None;
                    }
                    if held.is_some() {
                        return None;
                    }
                    d.mods.push((k, modifier));
                    modifier.face()?;
                    None
                } else {
                    let face = if let Some(index) = BUTTONS.iter().position(|b| *b == k) {
                        if !mouse {
                            return None;
                        }
                        Face::Mouse(index)
                    } else if keyboard
                        && matches!(k.0, 1..=28 | 30..=41 | 43..=53 | 55 | 57..=83 | 86..=88 | 96 | 98 | 102..=111 | 183..=194)
                    {
                        Face::Key(k.0)
                    } else {
                        return None;
                    };
                    if v == 0 {
                        let slot = d.held.iter().position(|item| *item == face)?;
                        d.held.remove(slot);
                        return if self.frame.faces.contains(&face) {
                            self.refresh()
                        } else {
                            None
                        };
                    }
                    if matches!(face, Face::Key(_))
                        && (self
                            .states
                            .iter()
                            .any(|d| d.mods.iter().any(|(_, m)| *m == Modifier::Level))
                            || !(self.mode.standalone(k.0, self.allow_plain_keys)
                                || self.held(Face::Ctrl)
                                || self.held(Face::Super)
                                || self.held(Face::Alt)))
                    {
                        return None;
                    }
                    if v == 2 {
                        if !self.states[id].held.contains(&face)
                            || self.frame.faces.last() != Some(&face)
                            || !matches!(face, Face::Key(_))
                        {
                            return None;
                        }
                        self.frame.repeats = self.frame.repeats.saturating_add(1);
                        return self.refresh();
                    }
                    if v != 1 {
                        return None;
                    }
                    let held = &mut self.states[id].held;
                    if !held.contains(&face) {
                        held.push(face)
                    }
                    Some(face)
                }
            }
            _ => return None,
        };
        self.display(action, keyboard)
    }
    pub fn display(&mut self, action: Option<Face>, keyboard: bool) -> Option<Frame> {
        let mut faces = Vec::new();
        if keyboard {
            faces.extend(MOD_FACES.into_iter().filter(|f| self.held(*f)))
        }
        if action.is_none() {
            faces.extend(
                self.frame
                    .faces
                    .iter()
                    .copied()
                    .filter(|f| matches!(f, Face::Key(_) | Face::Mouse(_)) && self.held(*f)),
            );
        }
        if let Some(next) = action {
            if matches!(next, Face::Key(_) | Face::Mouse(_)) {
                faces.extend(
                    self.frame
                        .faces
                        .iter()
                        .copied()
                        .filter(|f| {
                            matches!(
                                (f, next),
                                (Face::Key(_), Face::Key(_)) | (Face::Mouse(_), Face::Mouse(_))
                            ) && *f != next
                                && self.held(*f)
                        })
                        .take(2),
                );
            }
            faces.push(next)
        }
        let mut letters = std::mem::take(&mut self.frame.letters);
        letters.retain(|(code, _)| {
            faces.contains(&Face::Key(*code)) && action != Some(Face::Key(*code))
        });
        if let Some(Face::Key(code)) = action {
            if self.allow_plain_keys && !matches!(self.mode, Mode::Shortcut) {
                letters.push((
                    code,
                    LetterModifiers {
                        shift: self.held(Face::Shift),
                        caps: self.caps,
                    },
                ));
            }
        }
        self.frame = Frame {
            letters,
            faces,
            pressed: Vec::new(),
            repeats: 1,
            drag: None,
        };
        self.refresh()
    }
}
pub fn lost_sync(event: InputEvent) -> bool {
    matches!(
        event.destructure(),
        E::Synchronization(_, S::SYN_DROPPED, _)
    )
}

fn capability(bits: &str, key: K) -> bool {
    let bit = usize::from(key.0);
    let width = usize::BITS as usize;
    bits.split_whitespace()
        .rev()
        .nth(bit / width)
        .and_then(|word| usize::from_str_radix(word, 16).ok())
        .is_some_and(|word| word & (1 << (bit % width)) != 0)
}

fn open_device(path: &std::path::Path) -> io::Result<Device> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::File::options()
        .read(true)
        .custom_flags((OFlags::NONBLOCK | OFlags::NOFOLLOW).bits() as i32)
        .open(path)?;
    Device::try_from(file)
}

pub fn retain_keyboards(devices: &mut Vec<Device>, keyboard: bool, activity: &mut Activity) {
    devices.retain(|d| {
        keyboard
            && d.supported_keys()
                .is_some_and(|keys| keys.contains(K::KEY_A))
    });
    activity.reset(devices.len());
    activity.sync_caps(devices);
}

pub fn devices(
    keyboard: bool,
    mouse: bool,
    cursor_clicks: bool,
    gestures: bool,
) -> Result<Vec<Device>> {
    let mut out = vec![];
    let mut found = [false; 2];
    for entry in fs::read_dir("/dev/input")? {
        let entry = entry?;
        if !entry.file_name().as_encoded_bytes().starts_with(b"event") {
            continue;
        }
        let caps = std::path::Path::new("/sys/class/input")
            .join(entry.file_name())
            .join("device/capabilities/key");
        let Ok(bits) = fs::read_to_string(caps) else {
            continue;
        };
        if !(keyboard && capability(&bits, K::KEY_A)
            || (mouse || cursor_clicks || gestures) && capability(&bits, K::BTN_LEFT)
            || gestures && capability(&bits, K::BTN_TOOL_FINGER) && capability(&bits, K::BTN_TOUCH))
        {
            continue;
        }
        let device = match open_device(&entry.path()) {
            Ok(d) => d,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                ) =>
            {
                continue
            }
            Err(e) => return Err(e.into()),
        };
        if let Some(keys) = device.supported_keys() {
            let kb = keyboard && keys.contains(K::KEY_A);
            let pointer = (mouse || cursor_clicks || gestures) && keys.contains(K::BTN_LEFT);
            if kb
                || pointer
                || (gestures && keys.contains(K::BTN_TOOL_FINGER) && keys.contains(K::BTN_TOUCH))
            {
                found[0] |= kb;
                found[1] |= pointer;
                out.push(device)
            }
        }
    }
    if keyboard && !found[0] {
        return Err("keyboard unavailable or access denied".into());
    }
    if mouse && !found[1] {
        return Err("mouse unavailable or access denied".into());
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn event(t: u16, c: u16, v: i32) -> InputEvent {
        InputEvent::new(t, c, v)
    }
    #[test]
    fn case_is_fixed_at_press_across_devices_and_releases() {
        let mut a = Activity {
            layout: Layout::preview(),
            mode: Mode::History,
            allow_plain_keys: true,
            ..Default::default()
        };
        a.reset(2);
        let send =
            |a: &mut Activity, id, code, value| a.feed(id, event(1, code, value), true, false);
        let label =
            |a: &Activity, frame: &Frame, code| a.layout.legends(code, frame.modifiers(code)).0;
        let lower = send(&mut a, 0, 30, 1).unwrap();
        send(&mut a, 1, 42, 1);
        let both = send(&mut a, 0, 31, 1).unwrap();
        assert_eq!(label(&a, &both, 30), "a");
        assert_eq!(label(&a, &both, 31), "S");
        let released = send(&mut a, 1, 42, 0).unwrap();
        assert_eq!(label(&a, &released, 31), "S");
        send(&mut a, 0, 30, 0);
        send(&mut a, 0, 31, 0);
        send(&mut a, 1, 58, 1);
        send(&mut a, 1, 58, 0);
        assert!(a.caps);
        a.feed(1, event(17, 1, 1), true, false);
        let caps = send(&mut a, 0, 30, 1).unwrap();
        assert_eq!(label(&a, &caps, 30), "A");
        send(&mut a, 0, 30, 0);
        send(&mut a, 1, 54, 1);
        let inverted = send(&mut a, 0, 30, 1).unwrap();
        assert_eq!(label(&a, &inverted, 30), "a");
        assert_eq!(label(&a, &lower, 30), "a");
        a.feed(1, event(17, 1, 0), true, false);
        assert!(!a.caps);
    }
    #[test]
    fn plain_keys_require_permission_and_a_non_shortcut_mode() {
        for mode in [Mode::Shortcut, Mode::Keyboard, Mode::History] {
            let mut a = Activity {
                mode,
                allow_plain_keys: true,
                layout: Layout::preview(),
                ..Default::default()
            };
            a.reset(1);
            for code in [30, 2, 39, 57, 14, 15, 28, 58, 79, 102, 109, 194] {
                let press = a.feed(0, event(1, code, 1), true, false);
                if matches!(mode, Mode::Shortcut) {
                    assert!(press.is_none());
                } else {
                    assert_eq!(press.unwrap().pressed, [Face::Key(code)]);
                    assert_eq!(
                        a.feed(0, event(1, code, 2), true, false).unwrap().repeats,
                        2
                    );
                    assert!(a
                        .feed(0, event(1, code, 0), true, false)
                        .unwrap()
                        .pressed
                        .is_empty());
                }
            }
            a.feed(0, event(1, 100, 1), true, false);
            assert!(a.feed(0, event(1, 30, 1), true, false).is_none());
            a.reset(1);
            assert!(a.feed(0, event(1, 30, 1), false, true).is_none());
            a.allow_plain_keys = false;
            assert!(a.feed(0, event(1, 30, 1), true, true).is_none());
        }
    }
    #[test]
    fn default_modes_suppress_typing() {
        for mode in [Mode::Shortcut, Mode::Keyboard, Mode::History] {
            let mut a = Activity {
                mode,
                ..Default::default()
            };
            a.reset(1);
            for code in [30, 5, 57, 28, 15, 14] {
                assert!(a.feed(0, event(1, code, 1), true, true).is_none());
            }
            assert_eq!(
                a.feed(0, event(1, 59, 1), true, true).is_some(),
                !matches!(mode, Mode::Shortcut)
            );
            a.feed(0, event(1, 100, 1), true, true);
            assert!(a.feed(0, event(1, 60, 1), true, true).is_none());
        }
        assert_eq!(Mode::Keyboard.rows(3), 1);
        assert_eq!(Mode::History.rows(3), 3);
    }
    #[test]
    fn added_modifiers_keep_held_actions_in_order() {
        let mut a = Activity::default();
        a.reset(1);
        for code in [56, 30, 29, 42] {
            a.feed(0, event(1, code, 1), true, true);
        }
        assert_eq!(
            a.frame.pressed,
            [Face::Ctrl, Face::Shift, Face::Alt, Face::Key(30)]
        );
        a.feed(0, event(1, 272, 1), true, true);
        a.feed(0, event(1, 273, 1), true, true);
        assert!(a.frame.pressed.ends_with(&[Face::Mouse(0), Face::Mouse(1)]));
    }
    #[test]
    fn privacy_and_devices() {
        let mut a = Activity {
            states: vec![State::default(), State::default()],
            ..Default::default()
        };
        let mut key = |id, k, v| a.feed(id, event(1, k, v), true, true).map(|f| f.faces);
        assert_eq!(key(0, 30, 1), None);
        key(0, 42, 1);
        assert_eq!(key(1, 30, 1), None);
        key(1, 29, 1);
        assert_eq!(
            key(0, 30, 1),
            Some(vec![Face::Ctrl, Face::Shift, Face::Key(30)])
        );
        key(1, 100, 1);
        assert_eq!(key(0, 30, 1), None);
        assert_eq!(
            key(1, 272, 1),
            Some(vec![Face::Ctrl, Face::Shift, Face::Mouse(0)])
        );
        assert_eq!(
            a.feed(1, event(0, 3, 0), true, true),
            Some(Frame::default())
        );
        assert_eq!(a.feed(0, event(1, 30, 1), true, true), None);
    }
    #[test]
    fn mouse_switch_and_repeats() {
        let mut a = Activity {
            states: vec![State::default()],
            ..Default::default()
        };
        for i in 0..5 {
            let press = event(1, 272 + i, 1);
            assert_eq!(a.feed(0, press, true, false), None);
            assert_eq!(
                a.feed(0, press, false, true).map(|f| f.faces),
                Some(vec![Face::Mouse(i.into())])
            );
            assert!(a.feed(0, event(1, 272 + i, 0), false, true).is_some());
            assert!(a.frame.pressed.is_empty());
        }
        a.feed(0, event(1, 29, 1), true, true);
        assert_eq!(a.feed(0, event(1, 30, 2), true, true), None);
        a.reset(1);
        assert_eq!(a.feed(0, event(1, 30, 1), true, true), None);
    }
    #[test]
    fn hold_until_last_device_releases() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let mut a = Activity::default();
        a.reset(2);
        let mut key = |id, k, v| a.feed(id, event(1, k, v), true, true);
        key(0, 29, 1);
        key(1, 29, 1);
        key(1, 30, 1);
        let repeated = key(1, 30, 2).unwrap();
        assert_eq!(repeated.repeats, 2);
        assert_eq!(repeated.pressed, vec![Face::Ctrl, Face::Key(30)]);
        assert_eq!(repeated.deadline(now, 1500), None);
        key(1, 29, 0);
        let released = key(1, 30, 0).unwrap();
        assert_eq!(released.pressed, vec![Face::Ctrl]);
        assert_eq!(released.deadline(now, 1500), None);
        let up = key(0, 29, 0).unwrap();
        assert_eq!(
            up.deadline(now, 1500),
            Some(now + Duration::from_millis(1500))
        );
        assert!(key(1, 30, 1).is_none());
        assert!(key(1, 30, 0).is_none());
    }
    #[test]
    fn simultaneous_actions_and_reset() {
        let mut a = Activity::default();
        a.reset(1);
        for code in [125, 42, 5, 57] {
            a.feed(0, event(1, code, 1), true, true);
        }
        assert_eq!(
            a.frame.pressed,
            vec![Face::Super, Face::Shift, Face::Key(5), Face::Key(57)]
        );
        a.reset(1);
        assert_eq!(a.frame, Frame::default());
        assert_eq!(a.feed(0, event(1, 5, 2), true, true), None);
    }
    #[test]
    fn wheel_without_panel() {
        let mut a = Activity::default();
        a.reset(1);
        for (axis, delta, direction) in [
            (8, 1, Direction::Up),
            (8, -1, Direction::Down),
            (6, 1, Direction::Right),
            (6, -1, Direction::Left),
        ] {
            assert_eq!(a.wheel(0, event(2, axis, delta)), None);
            assert_eq!(a.wheel(0, event(0, 0, 0)), Some(direction));
            assert_eq!(a.wheel(0, event(0, 0, 0)), None);
            assert_eq!(a.frame, Frame::default());
        }
    }
    #[test]
    fn scroll() {
        let mut a = Activity {
            states: vec![State::default()],
            ..Default::default()
        };
        let mut send = |t, c, v| {
            let e = event(t, c, v);
            match a.wheel(0, e) {
                Some(dir) => a.scroll_frame(dir, true),
                None => a.feed(0, e, true, true),
            }
            .map(|f| f.faces)
        };
        send(1, 29, 1);
        send(2, 8, 1);
        send(2, 11, 60);
        assert_eq!(send(0, 0, 0), None);
        send(2, 11, 60);
        assert_eq!(send(0, 0, 0), Some(vec![Face::Ctrl, Face::Scroll("Up")]));
        send(2, 6, -1);
        assert_eq!(send(0, 0, 0), Some(vec![Face::Ctrl, Face::Scroll("Left")]));
    }
}

#[test]
fn device_capability_words_and_sync_loss() {
    assert!(capability("0 40000000", K::KEY_A));
    assert!(!capability("0 40000000", K::BTN_LEFT));
    let pointer = format!("10000{}", " 0".repeat(272 / usize::BITS as usize));
    assert!(capability(&pointer, K::BTN_LEFT));
    assert!(!capability(&pointer, K::KEY_A));
    assert!(lost_sync(InputEvent::new(0, 3, 0)));
    assert!(!lost_sync(InputEvent::new(0, 0, 0)));
}

#[test]
fn workspace_digits_survive_hidden_mouse_events() {
    let mut a = Activity {
        layout: Layout::preview(),
        ..Default::default()
    };
    a.reset(2);
    a.feed(0, InputEvent::new(1, 125, 1), true, false);
    for code in 2..=11 {
        let frame = a.feed(1, InputEvent::new(1, code, 1), true, false).unwrap();
        assert_eq!(frame.faces, [Face::Super, Face::Key(code)]);
        assert_eq!(
            a.layout.legends(code, None).0,
            ((code - 1) % 10).to_string()
        );
        for (kind, key, value) in [
            (1, 272, 1),
            (1, 272, 0),
            (2, 8, 1),
            (2, 12, 120),
            (2, 6, 1),
            (2, 11, 120),
            (0, 0, 0),
        ] {
            assert_eq!(
                a.feed(1, InputEvent::new(kind, key, value), true, false),
                None
            );
        }
        assert_eq!(a.frame, frame);
        a.feed(1, InputEvent::new(1, code, 0), true, false);
    }
}
