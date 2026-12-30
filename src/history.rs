use crate::{
    activity::{Face, Frame},
    motion::Motion,
};
use std::time::Instant;

#[derive(Default)]
pub struct History {
    pub rows: Vec<Motion>,
}

fn action(face: &Face) -> bool {
    matches!(
        face,
        Face::Key(_) | Face::Mouse(_) | Face::Scroll(_) | Face::Gesture(_)
    )
}
fn continues(previous: &Frame, next: &Frame) -> bool {
    if !previous.faces.iter().any(action) {
        return !previous.pressed.is_empty() || previous.faces == next.faces;
    }
    if previous.faces == next.faces {
        return next.repeats > 1
            || (!previous.pressed.is_empty()
                && next.pressed.iter().all(|p| previous.pressed.contains(p))
                && (next.pressed != previous.pressed
                    || !next
                        .faces
                        .iter()
                        .any(|f| matches!(f, Face::Scroll(_) | Face::Gesture(_)))));
    }
    previous
        .pressed
        .iter()
        .any(|p| action(p) && next.pressed.contains(p))
}
impl History {
    pub fn clear(&mut self) {
        self.rows.clear()
    }
    pub fn next(&self) -> Option<Instant> {
        self.rows.iter().filter_map(|m| m.next).min()
    }
    pub fn push(&mut self, frame: Frame, now: Instant, ms: u64, limit: usize) {
        if frame.faces.is_empty() {
            self.clear();
            return;
        }
        let replace = self
            .rows
            .last()
            .is_some_and(|m| continues(&m.frame, &frame));
        if replace {
            let next = Motion::begin(frame, self.rows.last(), now, ms);
            self.rows.pop();
            self.rows.push(next);
            return;
        }
        if let Some(last) = self.rows.last_mut() {
            if !last.frame.pressed.is_empty() {
                let mut released = last.frame.clone();
                released.pressed.clear();
                *last = Motion::begin(released, Some(last), now, ms);
            }
        }
        if self.rows.len() >= limit {
            self.rows.remove(0);
        }
        self.rows.push(Motion::begin(frame, None, now, ms));
    }
    pub fn advance(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        self.rows.retain_mut(|m| {
            if m.next.is_some_and(|t| t <= now) {
                dirty = true;
                m.advance(now)
            } else {
                true
            }
        });
        dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn workspace_shortcuts_keep_super_held_between_digits() {
        let mut input = crate::activity::Activity::default();
        input.layout = crate::layout::Layout::preview();
        input.reset(1);
        let mut history = History::default();
        let start = Instant::now();
        for (ms, code, value) in [
            (0, 125, 1),
            (10, 2, 1),
            (30, 2, 0),
            (100, 3, 1),
            (120, 3, 0),
            (150, 125, 0),
        ] {
            let frame = input
                .feed(0, evdev::InputEvent::new(1, code, value), true, false)
                .unwrap();
            history.push(frame, start + Duration::from_millis(ms), 1500, 3);
        }
        history.advance(start + Duration::from_millis(300));
        assert_eq!(history.rows.len(), 2);
        for (row, code) in history.rows.iter().zip([2, 3]) {
            assert_eq!(row.frame.faces, [Face::Super, Face::Key(code)]);
            assert!(row.frame.pressed.is_empty());
        }
    }

    #[test]
    fn shortcuts_release_and_expire_independently() {
        let start = Instant::now();
        let mut history = History::default();
        let mut input = crate::activity::Activity::default();
        input.reset(1);
        for (ms, code, value) in [
            (0, 29, 1),
            (10, 30, 1),
            (20, 30, 2),
            (30, 30, 0),
            (40, 29, 0),
            (200, 29, 1),
            (210, 31, 1),
        ] {
            let frame = input
                .feed(0, evdev::InputEvent::new(1, code, value), true, true)
                .unwrap();
            history.push(frame, start + Duration::from_millis(ms), 1000, 3);
        }
        assert_eq!(history.rows.len(), 2);
        assert_eq!(history.rows[0].frame.repeats, 2);
        history.advance(start + Duration::from_secs(2));
        assert_eq!(history.rows.len(), 1);
        assert_eq!(history.next(), None);
        history.clear();
        assert!(history.rows.is_empty())
    }
    #[test]
    fn modifier_release_on_another_device_does_not_duplicate_the_row() {
        let mut input = crate::activity::Activity::default();
        input.reset(2);
        let mut history = History::default();
        let now = Instant::now();
        for (id, code, value) in [(0, 29, 1), (1, 29, 1), (1, 30, 1), (0, 29, 0)] {
            let frame = input
                .feed(id, evdev::InputEvent::new(1, code, value), true, true)
                .unwrap();
            history.push(frame, now, 1500, 3);
        }
        assert_eq!(history.rows.len(), 1);
        assert_eq!(
            history.rows[0].frame.pressed,
            vec![Face::Ctrl, Face::Key(30)]
        );
        history.push(Frame::default(), now, 1500, 3);
        assert!(history.rows.is_empty());
        assert!(history.next().is_none());
    }
    #[test]
    fn settled_rows_wait_for_expiration_and_new_entries_respect_single_row_mode() {
        let mut history = History::default();
        let start = Instant::now();
        let frame = Frame::preview(vec![Face::Ctrl, Face::Key(46)]);
        history.push(frame, start, 1500, 1);
        assert!(history.advance(start + Duration::from_millis(200)));
        assert_eq!(history.next(), Some(start + Duration::from_millis(1500)));
        assert!(!history.advance(start + Duration::from_millis(800)));
        history.push(
            Frame::preview(vec![Face::Shift]),
            start + Duration::from_millis(900),
            1500,
            1,
        );
        assert_eq!(history.rows.len(), 1);
        assert_eq!(history.rows[0].frame.faces, vec![Face::Shift]);
        assert!(history.advance(start + Duration::from_secs(3)));
        assert!(history.rows.is_empty());
    }

    #[test]
    fn evicts_oldest_in_a_burst() {
        let mut history = History::default();
        for code in 2..=7 {
            history.push(
                Frame::preview(vec![Face::Ctrl, Face::Key(code)]),
                Instant::now(),
                1500,
                3,
            )
        }
        assert_eq!(history.rows.len(), 3);
        assert_eq!(history.rows[0].frame.faces.last(), Some(&Face::Key(5)));
    }
}
