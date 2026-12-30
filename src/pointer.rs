use crate::activity::button_change;
use evdev::{EventSummary as E, InputEvent, RelativeAxisCode as R};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Count(u16),
    Drag,
    Drop,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    pub button: usize,
    pub action: Action,
}
struct Press {
    start: SystemTime,
    count: u16,
    dragging: bool,
}
#[derive(Default)]
pub struct Pointer {
    down: [Option<Press>; 5],
    last: Option<(usize, SystemTime, u16)>,
    delta: [i32; 2],
    origin: Option<[f64; 2]>,
}

impl Pointer {
    pub fn update(
        &mut self,
        event: InputEvent,
        now: SystemTime,
        pad: Option<[f64; 2]>,
    ) -> Option<Change> {
        let recent = |then| {
            now.duration_since(then)
                .is_ok_and(|d| d <= Duration::from_millis(350))
        };
        if let Some((button, pressed)) = button_change(event) {
            if pressed {
                if self.down[button].is_some() {
                    return None;
                }
                let count = match self.last.take() {
                    Some((key, time, n)) if button == key && recent(time) && n < 3 => n + 1,
                    _ => 1,
                };
                self.down[button] = Some(Press {
                    start: now,
                    count,
                    dragging: false,
                });
                self.delta = [0; 2];
                self.origin = pad;
                return Some(Change {
                    button,
                    action: Action::Count(count),
                });
            }
            let press = self.down[button].take()?;
            self.last = None;
            if press.dragging {
                return Some(Change {
                    button,
                    action: Action::Drop,
                });
            }
            if recent(press.start) && self.down.iter().all(Option::is_none) {
                self.last = Some((button, press.start, press.count));
            }
            return None;
        }
        let moved = match event.destructure() {
            E::RelativeAxis(_, axis @ (R::REL_X | R::REL_Y), value) => {
                let i = usize::from(axis == R::REL_Y);
                self.delta[i] = self.delta[i].saturating_add(value);
                (self.delta[0] as f64).hypot(self.delta[1] as f64) >= 8.
            }
            E::Synchronization(_, evdev::SynchronizationCode::SYN_REPORT, _) if pad.is_some() => {
                let [x, y] = pad?;
                let [a, b] = *self.origin.get_or_insert([x, y]);
                (x - a).hypot(y - b) >= 1.
            }
            E::RelativeAxis(
                _,
                R::REL_WHEEL | R::REL_HWHEEL | R::REL_WHEEL_HI_RES | R::REL_HWHEEL_HI_RES,
                _,
            ) => {
                self.last = None;
                return None;
            }
            _ => return None,
        };
        if !moved {
            return None;
        }
        self.last = None;
        for (button, slot) in self.down.iter_mut().enumerate() {
            if let Some(press) = slot {
                if !press.dragging {
                    press.dragging = true;
                    return Some(Change {
                        button,
                        action: Action::Drag,
                    });
                }
            }
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn send(p: &mut Pointer, ms: u64, ty: u16, code: u16, v: i32) -> Option<Action> {
        p.update(
            InputEvent::new(ty, code, v),
            SystemTime::UNIX_EPOCH + Duration::from_millis(ms),
            None,
        )
        .map(|c| c.action)
    }
    #[test]
    fn pad_motion_uses_contact_displacement_and_stationary_hold_is_not_drag() {
        let mut p = Pointer::default();
        let now = SystemTime::UNIX_EPOCH;
        p.update(InputEvent::new(1, 272, 1), now, Some([50., 75.]));
        let report = InputEvent::new(0, 0, 0);
        assert_eq!(p.update(report, now, Some([50.1, 75.2])), None);
        assert_eq!(
            p.update(report, now, Some([51.2, 75.])),
            Some(Change {
                button: 0,
                action: Action::Drag
            })
        );
        assert_eq!(send(&mut p, 100, 1, 272, 0), Some(Action::Drop));
        send(&mut p, 200, 1, 272, 1);
        assert_eq!(send(&mut p, 800, 1, 272, 0), None);
        assert_eq!(send(&mut p, 850, 1, 272, 1), Some(Action::Count(1)));
    }
    #[test]
    fn consecutive_clicks_reset_after_three_timeout_button_change_or_motion() {
        let mut p = Pointer::default();
        for (ms, button, n) in [
            (0, 272, 1),
            (120, 272, 2),
            (260, 272, 3),
            (330, 272, 1),
            (800, 272, 1),
            (875, 273, 1),
        ] {
            assert_eq!(send(&mut p, ms, 1, button, 1), Some(Action::Count(n)));
            assert_eq!(send(&mut p, ms + 20, 1, button, 0), None);
        }
        send(&mut p, 900, 2, 0, 9);
        assert_eq!(send(&mut p, 920, 1, 273, 1), Some(Action::Count(1)));
    }
    #[test]
    fn drag_requires_motion_and_ends_on_release() {
        let mut p = Pointer::default();
        send(&mut p, 0, 1, 272, 1);
        assert_eq!(send(&mut p, 10, 2, 0, 4), None);
        assert_eq!(send(&mut p, 20, 2, 1, 7), Some(Action::Drag));
        assert_eq!(send(&mut p, 30, 2, 0, 10), None);
        assert_eq!(send(&mut p, 40, 1, 272, 0), Some(Action::Drop));
        assert_eq!(send(&mut p, 50, 1, 272, 1), Some(Action::Count(1)));
    }
}
