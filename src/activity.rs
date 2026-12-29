use crate::Result;
use evdev::{
    Device, EventSummary as E, InputEvent, KeyCode as K, RelativeAxisCode as R,
    SynchronizationCode as S,
};
use std::{fs, io};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Face {
    Ctrl,
    Super,
    Shift,
    Alt,
    Key(&'static str),
    Mouse(usize),
    Scroll(&'static str),
}
#[derive(Default)]
pub struct State {
    mods: [bool; 8],
    wheel: [i64; 2],
    legacy: [i64; 2],
    fine: [Option<i64>; 2],
    dropped: bool,
}
#[derive(Default)]
pub struct Activity {
    pub states: Vec<State>,
}
fn letter(code: u16) -> Option<&'static str> {
    let (start, row): (_, &[_]) = match code {
        2..=11 => (2, &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"]),
        16..=25 => (16, &["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"]),
        30..=38 => (30, &["A", "S", "D", "F", "G", "H", "J", "K", "L"]),
        44..=50 => (44, &["Z", "X", "C", "V", "B", "N", "M"]),
        _ => return None,
    };
    row.get(usize::from(code - start)).copied()
}
const MODS: [K; 8] = [
    K::KEY_LEFTCTRL,
    K::KEY_RIGHTCTRL,
    K::KEY_LEFTMETA,
    K::KEY_RIGHTMETA,
    K::KEY_LEFTSHIFT,
    K::KEY_RIGHTSHIFT,
    K::KEY_LEFTALT,
    K::KEY_RIGHTALT,
];
const BUTTONS: [K; 5] = [
    K::BTN_LEFT,
    K::BTN_RIGHT,
    K::BTN_MIDDLE,
    K::BTN_SIDE,
    K::BTN_EXTRA,
];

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
    pub fn feed(
        &mut self,
        id: usize,
        e: InputEvent,
        keyboard: bool,
        mouse: bool,
    ) -> Option<Vec<Face>> {
        let d = self.states.get_mut(id)?;
        if d.dropped {
            if matches!(e.destructure(), E::Synchronization(_, S::SYN_REPORT, _)) {
                d.dropped = false;
            }
            return None;
        }
        let action = match e.destructure() {
            E::Synchronization(_, S::SYN_DROPPED, _) => {
                *d = State {
                    dropped: true,
                    ..Default::default()
                };
                return Some(vec![]);
            }
            E::Key(_, k, v) => {
                if let Some(index) = MODS.iter().position(|m| *m == k) {
                    d.mods[index] = v != 0;
                    if !keyboard || v != 1 || index >= 7 {
                        return None;
                    }
                    None
                } else if v != 1 {
                    return None;
                } else if let Some(index) = BUTTONS.iter().position(|b| *b == k) {
                    if !mouse {
                        return None;
                    }
                    Some(Face::Mouse(index))
                } else if keyboard {
                    let held = |i: usize| self.states.iter().any(|d| d.mods[i]);
                    if held(7) || !(held(0) || held(1) || held(2) || held(3) || held(6)) {
                        return None;
                    }
                    Some(Face::Key(letter(k.0)?))
                } else {
                    return None;
                }
            }
            E::RelativeAxis(_, axis, v) if mouse => {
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
                return None;
            }
            E::Synchronization(_, S::SYN_REPORT, _) => {
                let mut scroll = None;
                for i in 0..2 {
                    d.wheel[i] += d.fine[i].take().unwrap_or(d.legacy[i] * 120);
                    d.legacy[i] = 0;
                    if d.wheel[i].abs() >= 120 {
                        scroll = Some(Face::Scroll(match (i, d.wheel[i] > 0) {
                            (0, true) => "Up",
                            (0, false) => "Down",
                            (_, true) => "Right",
                            _ => "Left",
                        }));
                        d.wheel[i] %= 120;
                    }
                }
                Some(scroll?)
            }
            _ => return None,
        };
        let held = |i: usize| self.states.iter().any(|d| d.mods[i]);
        let mut faces = vec![];
        if keyboard {
            for (i, face) in [Face::Ctrl, Face::Super, Face::Shift, Face::Alt]
                .into_iter()
                .enumerate()
            {
                if held(i * 2) || (i != 3 && held(i * 2 + 1)) {
                    faces.push(face)
                }
            }
        }
        faces.extend(action);
        Some(faces)
    }
}
pub fn devices(keyboard: bool, mouse: bool) -> Result<Vec<Device>> {
    let mut out = vec![];
    let mut found = [false; 2];
    for entry in fs::read_dir("/dev/input")? {
        let entry = entry?;
        if !entry.file_name().as_encoded_bytes().starts_with(b"event") {
            continue;
        }
        let device = match crate::input::open(&entry.path()) {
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
            let pointer = mouse && keys.contains(K::BTN_LEFT);
            if kb || pointer {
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
    fn privacy_and_devices() {
        let mut a = Activity {
            states: vec![State::default(), State::default()],
        };
        let mut key = |id, k, v| a.feed(id, event(1, k, v), true, true);
        assert_eq!(key(0, 30, 1), None);
        key(0, 42, 1);
        assert_eq!(key(1, 30, 1), None);
        key(1, 29, 1);
        assert_eq!(
            key(0, 30, 1),
            Some(vec![Face::Ctrl, Face::Shift, Face::Key("A")])
        );
        key(1, 100, 1);
        assert_eq!(key(0, 30, 1), None);
        assert_eq!(
            key(1, 272, 1),
            Some(vec![Face::Ctrl, Face::Shift, Face::Mouse(0)])
        );
        assert_eq!(a.feed(1, event(0, 3, 0), true, true), Some(vec![]));
        assert_eq!(a.feed(0, event(1, 30, 1), true, true), None);
    }
    #[test]
    fn mouse_switch_and_repeats() {
        let mut a = Activity {
            states: vec![State::default()],
        };
        for i in 0..5 {
            let press = event(1, 272 + i, 1);
            assert_eq!(a.feed(0, press, true, false), None);
            assert_eq!(
                a.feed(0, press, false, true),
                Some(vec![Face::Mouse(i.into())])
            );
            assert_eq!(a.feed(0, event(1, 272 + i, 0), false, true), None);
        }
        a.feed(0, event(1, 29, 1), true, true);
        assert_eq!(a.feed(0, event(1, 30, 2), true, true), None);
        a.states.clear();
        a.states.push(State::default());
        assert_eq!(a.feed(0, event(1, 30, 1), true, true), None);
    }
    #[test]
    fn scroll() {
        let mut a = Activity {
            states: vec![State::default()],
        };
        let mut send = |t, c, v| a.feed(0, event(t, c, v), true, true);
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
