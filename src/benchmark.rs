use crate::{
    activity::{Face, Frame},
    history::History,
    layout::Layout,
    position::Hud,
    render,
    surface::Halo,
    theme::{Colors, Palette},
    Result,
};
use rustix::time::{clock_gettime, ClockId};
use std::time::{Duration, Instant};

pub fn timestamp() -> u64 {
    let t = clock_gettime(ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub frame: u64,
    pub event: Option<u64>,
}

fn distribution(name: &str, samples: &mut [u64]) {
    samples.sort_unstable();
    let n = samples.len();
    if n > 0 {
        println!(
            "{name}_us samples={n} p50={} p95={} max={}",
            samples[n.div_ceil(2) - 1],
            samples[(95 * n).div_ceil(100) - 1],
            samples[n - 1]
        );
    }
}

#[derive(Default)]
pub struct Feedback {
    pub monotonic: bool,
    pub discarded: usize,
    presented: usize,
    submitted: usize,
    peak_pending: usize,
    commits: Vec<u64>,
    pending: std::collections::VecDeque<(u64, u64)>,
    after_commit: Vec<u64>,
    events: Vec<u64>,
    delays: Vec<u64>,
    first: Option<u64>,
    last: u64,
}
impl Feedback {
    pub fn commit(&mut self, timing: Timing, commit: u64) {
        self.submitted += 1;
        if self.pending.len() == 64 {
            self.pending.pop_front();
        }
        self.pending.push_back((timing.frame, commit));
        self.peak_pending = self
            .peak_pending
            .max(self.submitted - self.presented - self.discarded);
        if let Some(event) = timing.event {
            self.commits.push(commit.saturating_sub(event) / 1000);
        }
    }
    fn take_commit(&mut self, timing: Timing) -> Option<u64> {
        let index = self
            .pending
            .iter()
            .position(|(frame, _)| *frame == timing.frame)?;
        self.pending.remove(index).map(|(_, time)| time)
    }
    pub fn discard(&mut self, timing: Timing) {
        self.take_commit(timing);
        self.discarded += 1;
    }
    pub fn record(&mut self, timing: Timing, shown: u64) {
        let sent = timing.frame;
        if let Some(commit) = self
            .take_commit(timing)
            .filter(|c| self.monotonic && shown >= *c)
        {
            self.after_commit.push((shown - commit) / 1000);
        }
        self.presented += 1;
        self.first.get_or_insert(shown);
        self.last = shown;
        if self.monotonic && shown >= sent {
            if let Some(event) = timing.event {
                self.events.push(shown.saturating_sub(event) / 1000);
            }
            self.delays.push((shown - sent) / 1000);
        }
    }
    pub fn unresolved(&self) -> usize {
        self.submitted
            .saturating_sub(self.presented + self.discarded)
    }
    pub fn report(&mut self, event_name: &str) {
        let submitted = self.submitted;
        println!("peak_pending_feedback={}", self.peak_pending);
        println!(
            "submitted={submitted} presented={} discarded={} unresolved={}",
            self.presented,
            self.discarded,
            self.unresolved()
        );
        if let Some(first) = self.first.filter(|&first| first < self.last) {
            println!(
                "presented_fps={:.2}",
                (self.presented - 1) as f64 * 1e9 / (self.last - first) as f64
            );
        }
        distribution("commit_to_presentation", &mut self.after_commit);
        distribution("frame_to_presentation", &mut self.delays);
        distribution(&format!("{event_name}_to_commit"), &mut self.commits);
        distribution(&format!("{event_name}_to_presentation"), &mut self.events);
    }
}
fn wait_frame(surface: &mut Halo) -> Result<()> {
    while surface.pending() {
        use rustix::event::{poll, PollFd, Timespec};
        let fd = surface.display();
        let mut fds = [PollFd::new(&fd, surface.interests())];
        let ready = poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 1,
                tv_nsec: 0,
            }),
        )?;
        if ready == 0 {
            return Err("frame callback timeout".into());
        }
        let events = fds[0].revents();
        drop(fd);
        surface.dispatch(events)?;
    }
    Ok(())
}

pub fn cursor(seconds: u64) -> Result<()> {
    if !(1..=60).contains(&seconds) {
        return Err("benchmark duration must be 1..60 seconds".into());
    }
    let mut preview = crate::cursor_preview::Preview::new(crate::cursor::Settings::default());
    let start = Instant::now();
    let epoch = timestamp();
    let mut tick = 0;
    let mut skipped = 0;
    while tick < seconds * 60 {
        if let Some(surface) = preview.surface.as_mut() {
            wait_frame(surface)?;
        }
        let scheduled = start + Duration::from_nanos(tick * 1_000_000_000 / 60);
        std::thread::sleep(scheduled.saturating_duration_since(Instant::now()));
        let current = ((timestamp() - epoch) * 60 / 1_000_000_000)
            .max(tick)
            .min(seconds * 60 - 1);
        skipped += current - tick;
        tick = current + 1;
        let x = 240 + ((current % 240) as i32 - 120).abs() * 3;
        preview.update(Some((x, 240)), epoch + current * 1_000_000_000 / 60)?;
    }
    println!("skipped={skipped}");
    if let Some(mut surface) = preview.surface {
        std::thread::sleep(Duration::from_millis(60));
        surface.report("synthetic_event")?;
    }
    Ok(())
}
pub fn run(seconds: u64) -> Result<()> {
    if !(1..=60).contains(&seconds) {
        return Err("benchmark duration must be 1..60 seconds".into());
    }
    let font = render::font()?;
    let layout = Layout::preview();
    let colors = Colors(Palette::Aurora.values());
    let hud = Hud::default();
    let mut history = History::default();
    let mut panel: Option<Halo> = None;

    let mut skipped = 0;
    let start = Instant::now();
    let epoch = timestamp();
    let mut tick = 0;
    let mut build = Vec::new();
    let mut action = 0u64;
    while tick < seconds * 60 {
        if let Some(surface) = panel.as_mut() {
            wait_frame(surface)?;
        }
        let scheduled = start + Duration::from_nanos(tick * 1_000_000_000 / 60);
        std::thread::sleep(scheduled.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        let stamp = timestamp();
        let current = ((stamp - epoch) * 60 / 1_000_000_000)
            .max(tick)
            .min(seconds * 60 - 1);
        let mut event = None;
        skipped += current.saturating_sub(tick);
        tick = current + 1;
        while action <= current / 10 + 2 {
            event.get_or_insert(epoch + action.saturating_sub(2) * 10 * 1_000_000_000 / 60);
            let key = Face::Key(30 + (action % 6) as u16);
            history.push(
                Frame {
                    faces: vec![Face::Ctrl, Face::Shift, key],
                    pressed: vec![Face::Ctrl, Face::Shift, key],
                    repeats: 1,
                    ..Frame::default()
                },
                now,
                1500,
                3,
            );
            action += 1;
        }
        if current % 10 == 4 {
            if let Some(last) = history.rows.last() {
                event.get_or_insert(epoch + current * 1_000_000_000 / 60);
                let mut repeat = last.frame.clone();
                repeat.repeats = 2;
                history.push(repeat, now, 1500, 3);
            }
        }
        history.advance(now);
        let surface = match &mut panel {
            Some(surface) => surface,
            None => panel.insert(Halo::hud(
                render::dimensions(&history.rows),
                &hud,
                true,
                None,
            )?),
        };
        let raster = Instant::now();
        let image = render::compose(
            &mut history.rows,
            surface.scale(),
            hud.position,
            &font,
            &layout,
            colors,
            now,
        );
        build.push(raster.elapsed().as_micros());
        surface.measure(
            image,
            Timing {
                frame: stamp,
                event,
            },
        )?;
    }
    build.sort_unstable();
    println!(
        "skipped={skipped} raster_us_p95={}",
        build[(build.len() * 95).div_ceil(100) - 1]
    );
    if let Some(mut surface) = panel {
        std::thread::sleep(Duration::from_millis(60));
        surface.report("synthetic_event")?;
    }
    Ok(())
}

#[test]
fn feedback_separates_scheduled_events_from_animation_frames() {
    let mut stats = Feedback {
        monotonic: true,
        ..Default::default()
    };
    let event = Timing {
        frame: 5000,
        event: Some(1000),
    };
    let animation = Timing {
        frame: 8000,
        event: None,
    };
    stats.commit(event, 6000);
    stats.commit(animation, 9000);
    stats.record(event, 12000);
    stats.record(animation, 15000);
    assert_eq!(stats.peak_pending, 2);
    assert_eq!(stats.delays, [7, 7]);
    assert_eq!(stats.after_commit, [6, 6]);
    assert_eq!(stats.commits, [5]);
    assert_eq!(stats.events, [11]);
    stats.monotonic = false;
    stats.commit(event, 7000);
    stats.record(event, 18000);
    assert_eq!(stats.events, [11]);
    assert_eq!(stats.commits, [5, 6]);
}

#[test]
fn feedback_discards_and_out_of_order_presentations_match_their_commits() {
    let mut stats = Feedback {
        monotonic: true,
        ..Default::default()
    };
    let stamp = |frame| Timing { frame, event: None };
    for i in 0..100 {
        stats.commit(stamp(i), i * 1000);
    }
    assert_eq!(stats.pending.len(), 64);
    stats.discard(stamp(90));
    stats.record(stamp(99), 100000);
    stats.record(stamp(98), 101000);
    assert_eq!(stats.after_commit, [1, 3]);
    assert_eq!(stats.pending.len(), 61);
    assert!(cursor(0).is_err() && cursor(61).is_err());
}
