use crate::activity::{Face, Frame};
use std::time::{Duration, Instant};

pub(crate) const GESTURE: Duration = Duration::from_millis(480);
pub(crate) fn gesture_fraction(elapsed: Duration) -> f32 {
    let t = (elapsed.as_secs_f32() / GESTURE.as_secs_f32()).min(1.);
    t * t * (3. - 2. * t)
}
const FADE: Duration = Duration::from_millis(180);
#[derive(Clone, Copy)]
struct Transition {
    start: Instant,
    from: f32,
    to: f32,
    duration: Duration,
}
impl Transition {
    fn value(self, now: Instant) -> f32 {
        let t = (now.saturating_duration_since(self.start).as_secs_f32()
            / self.duration.as_secs_f32())
        .min(1.);
        self.from + (self.to - self.from) * t
    }
    fn moving(self, now: Instant) -> bool {
        self.from != self.to && now < self.start + self.duration
    }
}
pub struct Motion {
    pub frame: Frame,
    pub cached: Option<crate::render::Image>,
    keys: Vec<(Face, Transition)>,
    opacity: Transition,
    expires: Option<Instant>,
    pub next: Option<Instant>,
}
impl Motion {
    pub fn begin(frame: Frame, previous: Option<&Self>, now: Instant, display_ms: u64) -> Self {
        let keys = frame
            .faces
            .iter()
            .map(|&face| {
                let pressed = frame.pressed.contains(&face);
                let target = if pressed { 1. } else { 0. };
                let old = previous.and_then(|m| m.key(face));
                if let Some(t) = old {
                    if t.to == target {
                        return (face, t);
                    }
                }
                (
                    face,
                    Transition {
                        start: now,
                        from: old.map_or(0., |t| t.value(now)),
                        to: target,
                        duration: Duration::from_millis(if pressed { 60 } else { 100 }),
                    },
                )
            })
            .collect();
        let opacity = previous
            .filter(|p| p.expires.is_none_or(|end| now < end))
            .map(|p| p.opacity)
            .unwrap_or_else(|| Transition {
                start: now,
                from: previous.map_or(0., |p| p.alpha(now)),
                to: 1.,
                duration: Duration::from_millis(120),
            });
        let expires = frame.deadline(now, display_ms);
        Self {
            frame,
            cached: None,
            keys,
            opacity,
            expires,
            next: Some(now),
        }
    }
    fn key(&self, face: Face) -> Option<Transition> {
        self.keys
            .iter()
            .find(|(id, _)| *id == face)
            .map(|(_, t)| *t)
    }
    pub fn travel(&self, face: Face, now: Instant) -> i32 {
        (6. * self.key(face).map_or(0., |t| t.value(now))).round() as i32
    }
    pub fn gesture_progress(&self, face: Face, now: Instant) -> f32 {
        self.key(face).map_or(1., |key| {
            gesture_fraction(now.saturating_duration_since(key.start))
        })
    }
    pub fn alpha(&self, now: Instant) -> f32 {
        if let Some(end) = self.expires {
            if now >= end {
                return self.opacity.value(end)
                    * (1. - now.duration_since(end).as_secs_f32() / FADE.as_secs_f32()).max(0.);
            }
        }
        self.opacity.value(now)
    }
    pub fn advance(&mut self, now: Instant) -> bool {
        if self.expires.is_some_and(|end| now >= end + FADE) {
            self.next = None;
            return false;
        }
        self.cached = None;
        let moving = self.opacity.moving(now)
            || self.keys.iter().any(|(face, t)| {
                t.moving(now) || (matches!(face, Face::Gesture(_)) && now < t.start + GESTURE)
            })
            || self.expires.is_some_and(|end| now >= end);
        self.next = if moving {
            // The outstanding surface callback gates the next animation step.
            Some(now)
        } else {
            self.expires
        };
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_press_settles_and_expires() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let down = Frame {
            faces: vec![Face::Ctrl],
            pressed: vec![Face::Ctrl],
            repeats: 1,
            ..Frame::default()
        };
        let up = Frame::preview(vec![Face::Ctrl]);
        let first = Motion::begin(down.clone(), None, start, 1500);
        assert_eq!(first.travel(Face::Ctrl, at(30)), 3);
        let release = Motion::begin(up.clone(), Some(&first), at(30), 1500);
        let mut again = Motion::begin(down, Some(&release), at(65), 1500);
        assert_eq!(
            again.travel(Face::Ctrl, at(65)),
            release.travel(Face::Ctrl, at(65))
        );
        assert!(again.advance(at(200)));
        assert_eq!(again.next, None);
        assert_eq!(again.travel(Face::Ctrl, at(200)), 6);
        let mut exit = Motion::begin(up, Some(&again), at(500), 1500);
        assert!(exit.advance(at(650)));
        assert_eq!(exit.next, Some(at(2000)));
        assert!((exit.alpha(at(2090)) - 0.5).abs() < 0.01);
        assert!(!exit.advance(at(2180)));
        assert_eq!(exit.next, None);
    }
}
