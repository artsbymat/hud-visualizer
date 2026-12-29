use super::{Duration, Instant, Settings};

#[derive(Clone, Copy, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    #[default]
    Always,
    Movement,
    Click,
}

#[derive(Default)]
pub(super) struct VisibilityState {
    fade: Option<Fade>,
    idle: Option<Instant>,
}

struct Fade {
    start: Instant,
    from: f32,
    to: f32,
    duration: Duration,
}

impl Fade {
    fn value(&self, now: Instant) -> f32 {
        if now >= self.start + self.duration {
            return self.to;
        }
        let t =
            now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32();
        self.from + (self.to - self.from) * t
    }
}

impl VisibilityState {
    fn transition(&mut self, at: Instant, to: f32, ms: u64) {
        if ms != 0 && self.fade.as_ref().is_some_and(|fade| fade.to == to) {
            return;
        }
        let from = self.fade.as_ref().map_or(0., |fade| fade.value(at));
        self.fade = Some(Fade {
            start: at,
            from,
            to,
            duration: Duration::from_millis(ms).mul_f32((to - from).abs()),
        });
    }

    pub(super) fn advance(&mut self, style: &Settings, now: Instant) {
        if let Some(at) = self.idle.filter(|at| now >= *at) {
            self.idle = None;
            self.transition(at, 0., style.fade_duration);
        }
    }

    pub(super) fn moved(&mut self, style: &Settings, now: Instant) {
        if style.visibility == Visibility::Movement {
            self.advance(style, now);
            self.transition(now, 1., style.fade_duration);
            self.idle = Some(now + Duration::from_millis(style.idle_timeout));
        }
    }

    pub(super) fn button(&mut self, style: &Settings, now: Instant, down: bool) {
        if style.visibility == Visibility::Always {
            return;
        }
        self.advance(style, now);
        if down {
            self.idle = None;
            let immediate = style.visibility == Visibility::Movement && self.alpha(style, now) == 0;
            self.transition(now, 1., if immediate { 0 } else { style.fade_duration });
        } else if style.visibility == Visibility::Movement {
            self.moved(style, now);
        } else {
            self.transition(now, 0., style.fade_duration);
        }
    }

    pub(super) fn alpha(&self, style: &Settings, now: Instant) -> u8 {
        if style.visibility == Visibility::Always {
            return 255;
        }
        self.fade
            .as_ref()
            .map_or(0, |fade| (255. * fade.value(now)).round() as u8)
    }

    pub(super) fn next(&self, now: Instant, pending: bool) -> Option<Instant> {
        let step = self
            .fade
            .as_ref()
            .filter(|f| (!pending || f.to == 0.) && now < f.start + f.duration)
            .map(|f| {
                if pending {
                    return f.start + f.duration;
                }
                (now + f.duration.div_f32(255. * (f.to - f.from).abs())).min(f.start + f.duration)
            });
        self.idle.into_iter().chain(step).min()
    }
}

#[test]
fn fade_out_cleanup_does_not_depend_on_another_frame_callback() {
    let start = Instant::now();
    let style = Settings {
        visibility: Visibility::Movement,
        ..Default::default()
    };
    let mut state = VisibilityState::default();
    state.moved(&style, start);
    let idle = start + Duration::from_secs(1);
    assert_eq!(state.next(start, true), Some(idle));
    state.advance(&style, idle);
    assert_eq!(
        state.next(idle, true),
        Some(idle + Duration::from_millis(200))
    );
}
