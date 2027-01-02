use super::{BADGE_FADE, GESTURE};
use std::time::Duration;

const IDLE: Duration = Duration::from_millis(150);
const RAMP: f32 = 0.08;
const NORMAL: f32 = 1. / GESTURE.as_secs_f32();
const FAST: f32 = 1. / 0.2;

pub(super) struct Scroll {
    phase: f32,
    speed: f32,
    target: f32,
    opacity: f32,
    pub active: Duration,
}

impl Scroll {
    pub fn new() -> Self {
        Self {
            phase: 0.,
            speed: NORMAL,
            target: NORMAL,
            opacity: 0.,
            active: GESTURE,
        }
    }

    // Integrate the speed ramp from the last input, independent of frame rate.
    fn sample(&self, elapsed: Duration) -> (f32, f32, f32) {
        let t = elapsed.min(self.active).as_secs_f32();
        let ramp = t.min(RAMP);
        let speed = self.speed + (self.target - self.speed) * ramp / RAMP;
        let travel = (self.speed + speed) * ramp * 0.5 + speed * (t - ramp);
        let tail = elapsed
            .saturating_sub(self.active)
            .as_secs_f32()
            .min(BADGE_FADE.as_secs_f32());
        let fade = tail / BADGE_FADE.as_secs_f32();
        let phase = self.phase + travel + speed * tail * (1. - fade * 0.5);
        let opacity = (self.opacity + t / RAMP).min(1.) * (1. - fade);
        (phase.fract(), speed * (1. - fade), opacity)
    }

    pub fn repeat(&mut self, elapsed: Duration, reverse: bool) {
        let (phase, speed, opacity) = self.sample(elapsed);
        self.phase = if reverse { 1. - phase } else { phase };
        self.speed = speed;
        self.opacity = opacity;
        let intensity = (1. - elapsed.as_secs_f32() / IDLE.as_secs_f32()).clamp(0., 1.);
        self.target = NORMAL + intensity * (FAST - NORMAL);
        self.active = IDLE;
    }

    pub fn frame(&self, elapsed: Duration) -> (f32, f32) {
        let (phase, _, opacity) = self.sample(elapsed);
        (phase, opacity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Duration as D;

    #[test]
    fn rapid_input_preserves_phase_and_limits_speed() {
        let mut scroll = Scroll::new();
        let step = D::from_millis(10);
        for _ in 0..100 {
            let before = scroll.frame(step);
            scroll.repeat(step, false);
            assert_eq!(scroll.frame(D::ZERO), before);
            assert!((NORMAL..=FAST).contains(&scroll.speed));
        }
        assert!(scroll.speed > 4.5);
        let (_, speed, alpha) = scroll.sample(IDLE + BADGE_FADE / 2);
        assert!(speed < scroll.speed);
        assert!((alpha - 0.5).abs() < 0.001);
        scroll.repeat(IDLE + BADGE_FADE / 2, true);
        assert_eq!(scroll.frame(D::ZERO).1, alpha);
        assert_eq!(scroll.frame(IDLE + BADGE_FADE).1, 0.);
    }
}
