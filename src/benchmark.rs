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

#[derive(Default)]
pub struct Feedback {
    pub monotonic: bool,
    pub discarded: usize,
    presented: usize,
    delays: Vec<u64>,
    first: Option<u64>,
    last: u64,
}
impl Feedback {
    pub fn record(&mut self, sent: u64, shown: u64) {
        self.presented += 1;
        self.first.get_or_insert(shown);
        self.last = shown;
        if self.monotonic && shown >= sent {
            self.delays.push((shown - sent) / 1000);
        }
    }
    pub fn report(&mut self, submitted: usize) {
        println!(
            "submitted={submitted} presented={} discarded={} unresolved={}",
            self.presented,
            self.discarded,
            submitted.saturating_sub(self.presented + self.discarded)
        );
        if let Some(first) = self.first.filter(|&first| first < self.last) {
            println!(
                "presented_fps={:.2}",
                (self.presented - 1) as f64 * 1e9 / (self.last - first) as f64
            );
        }
        self.delays.sort_unstable();
        let n = self.delays.len();
        if n > 0 {
            println!(
                "frame_to_presentation_us samples={n} p50={} p95={} max={}",
                self.delays[n / 2],
                self.delays[(95 * n).div_ceil(100) - 1],
                self.delays[n - 1]
            );
        }
    }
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
    let mut submitted = 0;
    let mut skipped = 0;
    let start = Instant::now();
    let mut tick = 0;
    let mut build = Vec::new();
    let mut action = 0;
    while tick < seconds * 60 {
        if let Some(surface) = panel.as_mut() {
            while surface.pending() {
                use rustix::event::{poll, PollFd, PollFlags, Timespec};
                let ready = poll(
                    &mut [PollFd::new(&surface.display(), PollFlags::IN)],
                    Some(&Timespec {
                        tv_sec: 1,
                        tv_nsec: 0,
                    }),
                )?;
                if ready == 0 {
                    return Err("frame callback timeout".into());
                }
                surface.read_ready()?;
            }
        }
        let scheduled = start + Duration::from_nanos(tick * 1_000_000_000 / 60);
        std::thread::sleep(scheduled.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        let stamp = timestamp();
        let current = (start.elapsed().as_nanos() * 60 / 1_000_000_000) as u64;
        skipped += current.saturating_sub(tick);
        tick = current + 1;
        while action <= current / 10 + 2 {
            let key = Face::Key(30 + (action % 6) as u16);
            history.push(
                Frame {
                    faces: vec![Face::Ctrl, Face::Shift, key],
                    pressed: vec![Face::Ctrl, Face::Shift, key],
                    repeats: 1,
                },
                now,
                1500,
                3,
            );
            action += 1;
        }
        if current % 10 == 4 {
            if let Some(last) = history.rows.last() {
                let mut repeat = last.frame.clone();
                repeat.repeats = 2;
                history.push(repeat, now, 1500, 3);
            }
        }
        history.advance(now);
        let image = render::compose(&mut history.rows, hud.position, &font, &layout, colors, now);
        build.push(now.elapsed().as_micros());
        let surface = match &mut panel {
            Some(surface) => surface,
            None => panel.insert(Halo::measured(&image, hud)?),
        };
        surface.measure(image, stamp)?;
        submitted += 1;
    }
    build.sort_unstable();
    println!(
        "skipped={skipped} raster_us_p95={}",
        build[(build.len() * 95).div_ceil(100) - 1]
    );
    if let Some(mut surface) = panel {
        std::thread::sleep(Duration::from_millis(60));
        surface.report(submitted)?;
    }
    Ok(())
}
