use crate::activity::Face;
use evdev::{
    raw_stream::RawDevice, AbsoluteAxisCode as A, EventSummary as E, InputEvent, KeyCode as K,
};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Icon {
    Swipe(usize, Direction),
    PinchIn,
    PinchOut,
}

#[derive(Default, Debug, PartialEq, Clone, Copy)]
pub enum Gesture {
    #[default]
    None,
    Tap(K),
    Drag(bool),
    Show(Face),
    ScrollRepeat(Direction),
}
impl Gesture {
    pub fn buttons(self) -> (K, &'static [i32]) {
        match self {
            Self::Tap(k) => (k, &[1, 0]),
            Self::Drag(true) => (K::BTN_LEFT, &[1]),
            Self::Drag(false) => (K::BTN_LEFT, &[0]),
            _ => (K::BTN_LEFT, &[]),
        }
    }
    pub fn cursor_icon(self) -> Option<Icon> {
        match self {
            Self::ScrollRepeat(dir) => Some(Icon::Swipe(2, dir)),
            Self::Show(Face::Gesture(icon)) => Some(icon),
            _ => None,
        }
    }
    pub fn face(self) -> Option<Face> {
        if let Self::Show(face) = self {
            Some(face)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Contact {
    active: bool,
    pos: [i32; 2],
}
#[derive(Default)]
struct Stroke {
    peak: usize,
    origin: [f64; 3],
    moved: bool,
    last: Option<Face>,
}
#[derive(Default)]
pub struct Pad {
    limit: [u32; 2],
    pos: [i32; 2],
    touching: bool,
    blocked: bool,
    buttons: u8,
    start: Option<SystemTime>,
    last: Option<SystemTime>,
    dragging: bool,
    tools: u8,
    slot: usize,
    contacts: [Contact; 5],
    stroke: Stroke,
}
impl Pad {
    pub fn detect(d: &RawDevice) -> Option<Self> {
        let keys = d.supported_keys()?;
        if !keys.contains(K::BTN_TOOL_FINGER)
            || !keys.contains(K::BTN_TOUCH)
            || d.properties().contains(evdev::PropType::DIRECT)
        {
            return None;
        }
        let mut pad = Self::default();
        for (axis, info) in d.get_absinfo().ok()? {
            if matches!(axis, A::ABS_X | A::ABS_Y) {
                let i = axis.0 as usize;
                pad.pos[i] = info.value();
                pad.limit[i] = if info.resolution() > 0 {
                    info.resolution() as u32 * 3
                } else {
                    info.maximum().abs_diff(info.minimum()) / 30
                };
            }
        }
        (!pad.limit.contains(&0)).then_some(pad)
    }
    pub fn process(&mut self, event: InputEvent, now: SystemTime) -> Gesture {
        match event.destructure() {
            E::AbsoluteAxis(_, axis @ (A::ABS_X | A::ABS_Y), v) => self.pos[axis.0 as usize] = v,
            E::AbsoluteAxis(_, A::ABS_MT_SLOT, v) => self.slot = v as usize,
            E::AbsoluteAxis(_, axis, v) => {
                if let Some(c) = self.contacts.get_mut(self.slot) {
                    match axis {
                        A::ABS_MT_TRACKING_ID => c.active = v >= 0,
                        A::ABS_MT_POSITION_X => c.pos[0] = v,
                        A::ABS_MT_POSITION_Y => c.pos[1] = v,
                        _ => (),
                    }
                }
            }
            E::Key(_, K::BTN_TOUCH, v) => self.touching = v != 0,
            E::Key(
                _,
                key @ (K::BTN_TOOL_DOUBLETAP
                | K::BTN_TOOL_TRIPLETAP
                | K::BTN_TOOL_QUADTAP
                | K::BTN_TOOL_QUINTTAP),
                v,
            ) => {
                let fingers = match key {
                    K::BTN_TOOL_DOUBLETAP => 2,
                    K::BTN_TOOL_TRIPLETAP => 3,
                    K::BTN_TOOL_QUADTAP => 4,
                    _ => 5,
                };
                if v == 0 {
                    self.tools &= !(1 << fingers)
                } else {
                    self.tools |= 1 << fingers
                }
            }
            E::Key(_, key @ (K::BTN_LEFT | K::BTN_RIGHT | K::BTN_MIDDLE), v) => {
                let bit = 1 << (key.0 - K::BTN_LEFT.0);
                if v == 0 {
                    self.buttons &= !bit;
                } else {
                    self.buttons |= bit;
                    self.blocked = true;
                    if self.dragging {
                        self.dragging = false;
                        return Gesture::Drag(false);
                    }
                }
            }
            E::Synchronization(_, evdev::SynchronizationCode::SYN_REPORT, _) => {
                return self.report(now)
            }
            _ => (),
        }
        Gesture::None
    }

    pub fn contact(&self) -> Option<[f64; 2]> {
        self.touching.then(|| {
            [
                self.pos[0] as f64 / self.limit[0] as f64,
                self.pos[1] as f64 / self.limit[1] as f64,
            ]
        })
    }

    // Measure the centroid and two-finger separation in units of the tap tolerance.
    fn sample(&self) -> (usize, [f64; 3]) {
        let scale = |p: [i32; 2]| {
            [
                p[0] as f64 / self.limit[0] as f64,
                p[1] as f64 / self.limit[1] as f64,
            ]
        };
        let mut center = [0.; 2];
        let mut n = 0;
        let mut span = 0.;
        for c in self.contacts.iter().filter(|c| c.active) {
            let [x, y] = scale(c.pos);
            if n == 1 {
                span = (x - center[0]).hypot(y - center[1])
            }
            center[0] += x;
            center[1] += y;
            n += 1;
        }
        let tools = (8 - self.tools.leading_zeros()) as usize;
        let fingers = n.max(tools.saturating_sub(1)).max(1);
        if n == 0 {
            center = scale(self.pos)
        } else {
            for v in &mut center {
                *v /= n as f64
            }
        }
        (
            fingers,
            [center[0], center[1], if n == 2 { span } else { 0. }],
        )
    }
    fn report(&mut self, now: SystemTime) -> Gesture {
        let recent = |then| {
            now.duration_since(then)
                .is_ok_and(|dt| dt <= Duration::from_millis(180))
        };
        if !self.touching {
            let blocked = std::mem::take(&mut self.blocked);
            let started = self.start.take();
            let stroke = std::mem::take(&mut self.stroke);
            if std::mem::take(&mut self.dragging) {
                return Gesture::Drag(false);
            }
            if blocked {
                self.last = None
            }
            if !blocked && !stroke.moved && started.is_some_and(recent) {
                return match stroke.peak {
                    1 => {
                        self.last = Some(now);
                        Gesture::Tap(K::BTN_LEFT)
                    }
                    2 => Gesture::Tap(K::BTN_RIGHT),
                    3 => Gesture::Tap(K::BTN_MIDDLE),
                    _ => Gesture::None,
                };
            }
            return Gesture::None;
        }
        let (count, point) = self.sample();
        self.blocked |= self.buttons != 0;
        if self.start.is_none() {
            self.start = Some(now);
            self.dragging = self.last.take().is_some_and(recent) && !self.blocked && count == 1;
            if self.dragging {
                return Gesture::Drag(true);
            }
        }
        if self.dragging {
            if count > 1 || self.blocked {
                self.dragging = false;
                self.blocked = true;
                return Gesture::Drag(false);
            }
            return Gesture::None;
        }
        if self.blocked {
            return Gesture::None;
        }
        self.stroke.update(count, point)
    }
}
impl Stroke {
    fn update(&mut self, count: usize, point: [f64; 3]) -> Gesture {
        if count > self.peak {
            self.peak = count;
            self.origin = point;
            return Gesture::None;
        }
        // Lifting fingers one at a time shifts the centroid without a swipe.
        if count < self.peak || count > 4 {
            return Gesture::None;
        }
        let [x, y, span] = std::array::from_fn(|i| point[i] - self.origin[i]);
        let distance = x.hypot(y);
        let pinch = count == 2
            && span.abs() > 1.5
            && span.abs() > distance
            && self.origin[2] > 0.
            && point[2] > 0.;
        if !pinch && distance < 1. {
            return Gesture::None;
        }
        self.moved = true;
        if count == 1 {
            return Gesture::None;
        }
        let face = Face::Gesture(if pinch {
            if span > 0. {
                Icon::PinchOut
            } else {
                Icon::PinchIn
            }
        } else {
            let direction = if x.abs() > y.abs() {
                if x > 0. {
                    Direction::Right
                } else {
                    Direction::Left
                }
            } else if y > 0. {
                Direction::Down
            } else {
                Direction::Up
            };
            Icon::Swipe(count, direction)
        });
        self.origin = point;
        if self.last.replace(face) == Some(face) {
            if let Face::Gesture(Icon::Swipe(2, dir)) = face {
                return Gesture::ScrollRepeat(dir);
            }
            return Gesture::None;
        }
        Gesture::Show(face)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn replay(events: &[(u64, u16, u16, i32)]) -> Vec<i32> {
        let mut pad = Pad {
            limit: [30; 2],
            ..Default::default()
        };
        let mut result = vec![];
        for &(ms, ty, code, value) in events {
            let now = SystemTime::UNIX_EPOCH + Duration::from_millis(ms);
            result.extend_from_slice(
                pad.process(InputEvent::new(ty, code, value), now)
                    .buttons()
                    .1,
            );
            result.extend_from_slice(pad.process(InputEvent::new(0, 0, 0), now).buttons().1);
        }
        result
    }
    #[test]
    fn tap_then_drag() {
        let t = K::BTN_TOUCH.0;
        let sequence = [
            (0, 1, t, 1),
            (60, 1, t, 0),
            (145, 1, t, 1),
            (400, 3, A::ABS_X.0, 100),
            (700, 1, t, 0),
        ];
        assert_eq!(replay(&sequence[..2]), [1, 0]);
        assert_eq!(replay(&sequence[..3]), [1, 0, 1]);
        assert_eq!(replay(&sequence[..4]), [1, 0, 1]);
        assert_eq!(replay(&sequence), [1, 0, 1, 0]);
    }
    #[test]
    fn ignore_motion_long_contact_and_physical_click() {
        let t = K::BTN_TOUCH.0;
        for (ty, code, val) in [(3, A::ABS_X.0, 40), (1, K::BTN_LEFT.0, 1)] {
            assert!(replay(&[(0, 1, t, 1), (20, ty, code, val), (80, 1, t, 0)]).is_empty());
        }
        assert!(replay(&[(0, 1, t, 1), (500, 1, t, 0)]).is_empty());
    }

    fn pad() -> Pad {
        Pad {
            limit: [30; 2],
            ..Default::default()
        }
    }
    fn frame(p: &mut Pad, events: &[(u16, u16, i32)]) -> Gesture {
        let now = SystemTime::UNIX_EPOCH;
        for &(ty, code, v) in events {
            assert_eq!(p.process(InputEvent::new(ty, code, v), now), Gesture::None);
        }
        p.process(InputEvent::new(0, 0, 0), now)
    }
    #[test]
    fn staggered_taps_use_peak_count() {
        for (tool, key) in [
            (K::BTN_TOOL_DOUBLETAP, K::BTN_RIGHT),
            (K::BTN_TOOL_TRIPLETAP, K::BTN_MIDDLE),
        ] {
            let mut p = pad();
            assert_eq!(frame(&mut p, &[(1, K::BTN_TOUCH.0, 1)]), Gesture::None);
            assert_eq!(frame(&mut p, &[(1, tool.0, 1)]), Gesture::None);
            assert_eq!(
                frame(&mut p, &[(1, tool.0, 0), (3, A::ABS_X.0, 200)]),
                Gesture::None
            );
            assert_eq!(frame(&mut p, &[(1, K::BTN_TOUCH.0, 0)]), Gesture::Tap(key));
        }
    }
    #[test]
    fn scroll_and_swipe_do_not_click_on_lift() {
        for (tool, axis, delta, face) in [
            (
                K::BTN_TOOL_DOUBLETAP,
                A::ABS_Y,
                -60,
                Face::Gesture(Icon::Swipe(2, Direction::Up)),
            ),
            (
                K::BTN_TOOL_DOUBLETAP,
                A::ABS_Y,
                60,
                Face::Gesture(Icon::Swipe(2, Direction::Down)),
            ),
            (
                K::BTN_TOOL_DOUBLETAP,
                A::ABS_X,
                -60,
                Face::Gesture(Icon::Swipe(2, Direction::Left)),
            ),
            (
                K::BTN_TOOL_DOUBLETAP,
                A::ABS_X,
                60,
                Face::Gesture(Icon::Swipe(2, Direction::Right)),
            ),
            (
                K::BTN_TOOL_TRIPLETAP,
                A::ABS_X,
                60,
                Face::Gesture(Icon::Swipe(3, Direction::Right)),
            ),
            (
                K::BTN_TOOL_QUADTAP,
                A::ABS_Y,
                -60,
                Face::Gesture(Icon::Swipe(4, Direction::Up)),
            ),
        ] {
            let mut p = pad();
            frame(&mut p, &[(1, K::BTN_TOUCH.0, 1), (1, tool.0, 1)]);
            assert_eq!(frame(&mut p, &[(3, axis.0, delta)]), Gesture::Show(face));
            let repeat = frame(&mut p, &[(3, axis.0, delta * 2)]);
            assert_eq!(repeat.face(), None);
            if tool == K::BTN_TOOL_DOUBLETAP {
                assert_eq!(repeat.cursor_icon().map(Face::Gesture), Some(face));
            }
            assert_eq!(
                frame(&mut p, &[(1, K::BTN_TOUCH.0, 0), (1, tool.0, 0)]),
                Gesture::None
            );
        }
    }
    #[test]
    fn tracked_contacts_distinguish_pinch_and_scroll() {
        let mut p = pad();
        let slot = A::ABS_MT_SLOT.0;
        let id = A::ABS_MT_TRACKING_ID.0;
        let x = A::ABS_MT_POSITION_X.0;
        frame(
            &mut p,
            &[
                (1, K::BTN_TOUCH.0, 1),
                (3, id, 1),
                (3, x, 100),
                (3, slot, 1),
                (3, id, 2),
                (3, x, 300),
            ],
        );
        for (a, b, face) in [
            (140, 260, Face::Gesture(Icon::PinchIn)),
            (100, 300, Face::Gesture(Icon::PinchOut)),
            (150, 350, Face::Gesture(Icon::Swipe(2, Direction::Right))),
        ] {
            assert_eq!(
                frame(&mut p, &[(3, slot, 0), (3, x, a), (3, slot, 1), (3, x, b)]),
                Gesture::Show(face)
            );
        }
        assert_eq!(frame(&mut p, &[(3, id, -1)]), Gesture::None);
        assert_eq!(
            frame(&mut p, &[(3, slot, 0), (3, id, -1), (1, K::BTN_TOUCH.0, 0)]),
            Gesture::None
        );
    }
}
