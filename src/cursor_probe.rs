use crate::{
    cursor_preview::Preview,
    session::{Access, Monitor, Privacy},
    Point, Result,
};
use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    fs::inotify,
};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use wayland_client::{
    delegate_noop,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_output, wl_pointer, wl_registry, wl_seat},
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols::ext::{
    image_capture_source::v1::client::{
        ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_cursor_session_v1 as cursor,
        ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
    },
};

#[derive(Default)]
struct Probe {
    pointer: bool,
    invalid: bool,
    inside: bool,
    enters: usize,
    leaves: usize,
    positions: usize,
    scale: Option<f64>,
    outputs: Vec<Output>,
    current: Option<usize>,
    last: Option<Point>,
    received: u64,
    first: Option<Point>,
    max_displacement: f64,
    first_change: Option<Instant>,
}

fn logical((x, y): Point, scale: f64) -> Point {
    let convert = |v| (f64::from(v) / scale).round() as i32;
    (convert(x), convert(y))
}
fn distance(a: Point, b: Point) -> f64 {
    (f64::from(a.0) - f64::from(b.0)).hypot(f64::from(a.1) - f64::from(b.1))
}
impl Probe {
    fn update(&mut self, event: cursor::Event) {
        match event {
            cursor::Event::Enter => {
                self.inside = true;
                self.enters += 1;
                self.last = None;
            }
            cursor::Event::Leave => {
                self.inside = false;
                self.leaves += 1;
                self.last = None;
            }
            cursor::Event::Position { x, y } if self.inside => {
                let point = logical((x, y), self.scale.unwrap_or(1.));
                let start = *self.first.get_or_insert(point);
                if point != start {
                    self.first_change.get_or_insert_with(Instant::now);
                }
                self.max_displacement = self.max_displacement.max(distance(start, point));
                self.received = crate::benchmark::timestamp();
                self.last = Some(point);
                self.positions += 1;
            }
            _ => (),
        }
    }
    fn verify(&self, monitor: &mut Monitor, privacy: &Privacy) -> Result<()> {
        if self.invalid
            || !self.pointer
            || monitor.drain(privacy, Access::Allowed)?
            || monitor.access(privacy) != Access::Allowed
        {
            return Err("cursor probe stopped: session or output changed".into());
        }
        Ok(())
    }
}

#[derive(Default)]
struct Output {
    size: Point,
    name: String,
    scale: f64,
    inside: bool,
}

impl Dispatch<wl_output::WlOutput, usize> for Probe {
    fn event(
        s: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            s.outputs[*index].name = name;
        }
    }
}
impl Probe {
    fn route(&mut self, index: usize, event: cursor::Event) {
        match event {
            cursor::Event::Enter => {
                self.outputs[index].inside = true;
                self.current = Some(index);
            }
            cursor::Event::Leave => {
                self.outputs[index].inside = false;
                if self.current != Some(index) {
                    return;
                }
                self.current = None;
            }
            cursor::Event::Position { .. } if self.current == Some(index) => {
                self.scale = Some(self.outputs[index].scale);
            }
            _ => return,
        }
        self.update(event);
    }
    fn ambiguous(&self) -> bool {
        self.outputs.iter().filter(|o| o.inside).count() > 1
    }
}

delegate_noop!(Probe:ignore wl_pointer::WlPointer);
delegate_noop!(Probe:ignore ExtImageCaptureSourceV1);
delegate_noop!(Probe:ignore ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(Probe:ignore ExtImageCopyCaptureManagerV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
    fn event(
        s: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::GlobalRemove { .. } => s.invalid = true,
            wl_registry::Event::Global { interface, .. }
                if interface == "wl_output" || interface == "wl_seat" =>
            {
                s.invalid = true
            }
            _ => (),
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for Probe {
    fn event(
        s: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            s.pointer =
                matches!(capabilities, WEnum::Value(c) if c.contains(wl_seat::Capability::Pointer));
        }
    }
}
impl Dispatch<cursor::ExtImageCopyCaptureCursorSessionV1, usize> for Probe {
    fn event(
        s: &mut Self,
        _: &cursor::ExtImageCopyCaptureCursorSessionV1,
        event: cursor::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.route(*index, event);
    }
}

#[derive(Default)]
struct Comparisons {
    next: Option<Instant>,
    errors: Vec<f64>,
    ipc_us: Vec<u128>,
}

impl Comparisons {
    fn sample(
        &mut self,
        point: Point,
        now: Instant,
        reference: impl FnOnce() -> Result<Point>,
    ) -> Result<()> {
        if self.next.is_some_and(|deadline| now < deadline) {
            return Ok(());
        }
        self.next = Some(now + Duration::from_millis(100));
        let before = Instant::now();
        let current = reference()?;
        self.ipc_us.push(before.elapsed().as_micros());
        self.errors.push(distance(point, current));
        Ok(())
    }
    fn report(&mut self) {
        let n = self.errors.len();
        println!("motion_samples={n}");
        if n == 0 {
            return;
        }
        self.errors.sort_unstable_by(f64::total_cmp);
        self.ipc_us.sort_unstable();
        let mid = n.div_ceil(2) - 1;
        let high = (n * 95).div_ceil(100) - 1;
        println!(
            "metadata_to_ipc_px p50={:.2} p95={:.2} max={:.2}",
            self.errors[mid],
            self.errors[high],
            self.errors[n - 1]
        );
        println!(
            "ipc_roundtrip_us p50={} p95={} max={}",
            self.ipc_us[mid],
            self.ipc_us[high],
            self.ipc_us[n - 1]
        );
    }
}

fn connect(
    monitor: &Monitor,
    privacy: &Privacy,
    expected: &[crate::session::CursorOutput],
) -> Result<(Probe, wayland_client::EventQueue<Probe>)> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&connection)?;
    let q = &queue.handle();
    let outputs = globals.contents().with_list(|list| {
        if list.iter().filter(|g| g.interface == "wl_seat").count() != 1
            || list.iter().filter(|g| g.interface == "wl_output").count() != expected.len()
        {
            return Err("cursor requires one seat and matching outputs");
        }
        list.iter()
            .filter(|g| g.interface == "wl_output")
            .enumerate()
            .map(|(i, g)| {
                if g.version < 4 {
                    return Err("cursor requires wl_output names");
                }
                Ok(globals
                    .registry()
                    .bind::<wl_output::WlOutput, _, _>(g.name, 4, q, i))
            })
            .collect::<std::result::Result<Vec<_>, _>>()
    })?;
    let seat: wl_seat::WlSeat = globals.bind(q, 1..=7, ())?;
    let sources: ExtOutputImageCaptureSourceManagerV1 = globals.bind(q, 1..=1, ())?;
    let manager: ExtImageCopyCaptureManagerV1 = globals.bind(q, 1..=1, ())?;
    let mut state = Probe {
        outputs: outputs.iter().map(|_| Output::default()).collect(),
        ..Default::default()
    };
    queue.roundtrip(&mut state)?;
    if state.invalid || !state.pointer || monitor.access(privacy) != Access::Allowed {
        return Err("cursor session unavailable".into());
    }
    let pointer = seat.get_pointer(q, ());
    for (i, output) in outputs.iter().enumerate() {
        let name = &state.outputs[i].name;
        if state.outputs[..i].iter().any(|o| &o.name == name) {
            return Err("duplicate cursor output".into());
        }
        let spec = expected
            .iter()
            .find(|o| o.name == *name)
            .ok_or("cursor output mismatch")?;
        state.outputs[i].scale = spec.scale;
        state.outputs[i].size = logical((spec.width as i32, spec.height as i32), spec.scale);
        let source = sources.create_source(output, q, ());
        manager.create_pointer_cursor_session(&source, &pointer, q, i);
    }
    queue.roundtrip(&mut state)?;
    if state.invalid || !state.pointer || state.ambiguous() {
        return Err("cursor session lost or ambiguous".into());
    }
    Ok((state, queue))
}

pub struct Tracker {
    state: Probe,
    queue: wayland_client::EventQueue<Probe>,
}
impl Tracker {
    pub fn start(monitor: &Monitor, privacy: &Privacy) -> Result<Self> {
        if std::env::var_os("WAYLAND_DEBUG").is_some() {
            return Err("cursor metadata logging enabled".into());
        }
        let (state, queue) = connect(monitor, privacy, &crate::session::cursor_outputs()?)?;
        if state.last.is_none() {
            return Err("cursor metadata unavailable".into());
        }
        Ok(Self { state, queue })
    }
    pub fn multiple(&self) -> bool {
        self.state.outputs.len() > 1
    }
    pub fn output(&self) -> Option<&str> {
        if !self.multiple() {
            return None;
        }
        self.state
            .current
            .map(|i| self.state.outputs[i].name.as_str())
    }
    pub fn screen(&self) -> Option<(&str, Point)> {
        let output = self.state.outputs.get(self.state.current?)?;
        Some((&output.name, output.size))
    }
    pub fn position(&self) -> Option<Point> {
        self.state.last
    }
    pub fn poll(&self) -> PollFd<'_> {
        PollFd::new(&self.queue, PollFlags::IN)
    }
    pub fn dispatch(&mut self, flags: PollFlags) -> Result<bool> {
        let leaves = self.state.leaves;
        if flags.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) {
            return Err("cursor session disconnected".into());
        }
        if flags.contains(PollFlags::IN) {
            if let Some(read) = self.queue.prepare_read() {
                read.read()?;
            }
            self.queue.dispatch_pending(&mut self.state)?;
            if self.state.invalid || !self.state.pointer || self.state.ambiguous() {
                return Err("cursor session changed".into());
            }
        }
        Ok(self.state.leaves != leaves)
    }
}

pub enum Mode {
    Probe,
    Compare,
    Preview(crate::cursor::Settings),
    Animated(crate::cursor::Settings, crate::theme::Colors, bool),
}

pub fn run(privacy: &Privacy, config: &Path, seconds: u64, mode: Mode) -> Result<()> {
    if !(1..=60).contains(&seconds) {
        return Err("cursor probe duration must be 1..60 seconds".into());
    }
    if std::env::var_os("WAYLAND_DEBUG").is_some() {
        return Err("unset WAYLAND_DEBUG to avoid logging cursor metadata".into());
    }
    let changes = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)?;
    if config.is_dir() {
        use inotify::WatchFlags as Watch;
        inotify::add_watch(
            &changes,
            config,
            Watch::MOVED_TO
                | Watch::MOVED_FROM
                | Watch::CLOSE_WRITE
                | Watch::DELETE
                | Watch::MOVE_SELF
                | Watch::DELETE_SELF,
        )?;
    }
    let mut monitor = Monitor::connect(&changes)?;
    if monitor.access(privacy) != Access::Allowed {
        return Err("cursor probe requires an eligible session".into());
    }
    let (origin, scale) = crate::session::probe_origin()?;
    let outputs = crate::session::cursor_outputs()?;
    if outputs.len() != 1 || outputs[0].scale != scale {
        return Err("output changed".into());
    }
    let (mut state, mut queue) = connect(&monitor, privacy, &outputs)?;
    state.verify(&mut monitor, privacy)?;
    let reference = || -> Result<Point> {
        let (x, y) = crate::position()?;
        Ok((x.saturating_sub(origin.0), y.saturating_sub(origin.1)))
    };
    let compare = matches!(mode, Mode::Compare);
    let mut animated = match &mode {
        Mode::Animated(style, colors, click) => {
            Some((crate::cursor::Cursor::new(style), *colors, *click))
        }
        _ => None,
    };
    let mut preview = match mode {
        Mode::Preview(style) => Some(Preview::new(style)),
        _ => None,
    };
    let visual = preview.is_some() || animated.is_some();
    if visual && state.last.is_none() {
        return Err("no cursor metadata; check cursorpos permission and compositor support".into());
    }

    let initial = state
        .last
        .filter(|_| !visual)
        .map(|point| reference().map(|r| distance(point, r)))
        .transpose()?;
    let start = Instant::now();
    if let Some(error) = initial {
        println!("initial_error_px={error:.2}");
    }
    let end = start + Duration::from_secs(seconds);
    let mut comparisons = Comparisons::default();
    let mut release = None;
    let mut leaves = state.leaves;
    while Instant::now() < end {
        let mut wake = end;
        if let Some((cursor, colors, click)) = &mut animated {
            let now = Instant::now();
            if leaves != state.leaves {
                cursor.observe(None, now);
                leaves = state.leaves;
            }
            cursor.observe(state.last, now);
            if *click {
                cursor.input(0, evdev::InputEvent::new(1, 272, 1), *colors);
                *click = false;
                release = Some(now + Duration::from_millis(500));
            }
            if let Some(at) = release {
                if now >= at {
                    cursor.input(0, evdev::InputEvent::new(1, 272, 0), *colors);
                    release = None;
                } else {
                    wake = wake.min(at);
                }
            }
            if cursor.next(now).is_some_and(|at| at <= now) {
                state.verify(&mut monitor, privacy)?;
                cursor.draw(now)?;
            }
            if let Some(at) = cursor.next(now) {
                wake = wake.min(at);
            }
        }
        if let Some(view) = &mut preview {
            if state.last.is_some_and(|point| view.needs_commit(point)) {
                state.verify(&mut monitor, privacy)?;
            }
            view.update(state.last, state.received)?;
        }
        let Some(read) = queue.prepare_read() else {
            queue.dispatch_pending(&mut state)?;
            state.verify(&mut monitor, privacy)?;
            continue;
        };
        let mut fds = vec![
            PollFd::new(&queue, PollFlags::IN),
            PollFd::new(&monitor.events, PollFlags::IN),
            PollFd::new(&changes, PollFlags::IN),
        ];
        if let Some(halo) = preview.as_ref().and_then(|view| view.surface.as_ref()) {
            fds.push(PollFd::new(halo, halo.interests()));
        }
        if let Some((cursor, _, _)) = &animated {
            cursor.poll(&mut fds);
        }
        let timeout = Timespec::try_from(wake.saturating_duration_since(Instant::now()))?;
        if poll(&mut fds, Some(&timeout))? == 0 {
            continue;
        }
        if fds.iter().any(|fd| {
            fd.revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
        }) || !fds[2].revents().is_empty()
        {
            return Err("cursor probe stopped: session or connection changed".into());
        }
        let display = fds[0].revents().contains(PollFlags::IN);
        let layer_events = fds.get(3).map(PollFd::revents).filter(|f| !f.is_empty());
        let verify = !fds[1].revents().is_empty();
        let flags: Vec<_> = fds[3..].iter().map(PollFd::revents).collect();
        drop(fds);
        if verify {
            state.verify(&mut monitor, privacy)?;
        }
        if let Some((cursor, _, _)) = &mut animated {
            cursor.dispatch(&flags)?;
        }
        if let Some(flags) = layer_events {
            if let Some(halo) = preview.as_mut().and_then(|view| view.surface.as_mut()) {
                halo.dispatch(flags)?;
            }
        }
        if display {
            let previous = state.last;
            read.read()?;
            queue.dispatch_pending(&mut state)?;
            if state.invalid || !state.pointer {
                return Err("cursor probe lost output or pointer".into());
            }
            if compare && previous.is_some() && previous != state.last {
                if let Some(point) = state.last {
                    comparisons.sample(point, Instant::now(), reference)?;
                }
            }
        }
    }
    state.verify(&mut monitor, privacy)?;
    if animated.is_some() {
        println!("positions={}", state.positions);
        return Ok(());
    }
    if let Some(view) = preview {
        if let Some(mut halo) = view.surface {
            let deadline = Instant::now() + Duration::from_millis(60);
            while halo.awaiting_feedback() && Instant::now() < deadline {
                let mut fds = [PollFd::new(&halo, halo.interests())];
                let timeout =
                    Timespec::try_from(deadline.saturating_duration_since(Instant::now()))?;
                if poll(&mut fds, Some(&timeout))? == 0 {
                    break;
                }
                let flags = fds[0].revents();
                halo.dispatch(flags)?;
            }
            println!("positions={}", state.positions);
            halo.report("metadata")?;
        }
        return Ok(());
    }
    println!(
        "enters={} leaves={} positions={} max_displacement_px={:.2}",
        state.enters, state.leaves, state.positions, state.max_displacement
    );
    if let Some(elapsed) = state
        .first_change
        .and_then(|t| t.checked_duration_since(start))
    {
        println!("first_change_after_us={}", elapsed.as_micros());
    }
    let point = state
        .last
        .ok_or("no current cursor metadata; check cursorpos permission and compositor support")?;
    if crate::session::probe_origin()? != (origin, scale) {
        return Err("output geometry changed".into());
    }
    println!("final_error_px={:.2}", distance(point, reference()?));
    if compare {
        comparisons.report();
    }
    Ok(())
}

#[test]
fn cursor_events_track_warps_and_clear_stale_positions() {
    use cursor::Event::*;
    let mut probe = Probe::default();
    probe.update(Enter);
    probe.update(Position { x: -1, y: 5 });
    probe.update(Hotspot { x: 8, y: 7 });
    probe.update(Position { x: 31, y: 5 });
    assert_eq!(probe.max_displacement, 32.);
    assert_eq!(probe.last, Some((31, 5)));
    probe.update(Leave);
    probe.update(Position { x: 5, y: 5 });
    probe.update(Enter);
    assert_eq!(probe.last, None);
    assert_eq!(probe.positions, 2);
}

#[test]
fn comparison_rate_is_bounded() -> Result<()> {
    let mut samples = Comparisons::default();
    let start = Instant::now();
    samples.sample((1, 2), start, || Ok((4, 6)))?;
    samples.sample((3, 2), start + Duration::from_millis(99), || {
        panic!("unexpected query")
    })?;
    samples.sample((4, 6), start + Duration::from_millis(100), || Ok((4, 6)))?;
    assert_eq!(samples.errors, [5., 0.]);
    Ok(())
}

#[test]
fn invalid_durations_fail_before_connecting() {
    for seconds in [0, 61] {
        assert_eq!(
            run(&Privacy::default(), Path::new("."), seconds, Mode::Probe)
                .unwrap_err()
                .to_string(),
            "cursor probe duration must be 1..60 seconds"
        );
    }
}

#[test]
fn transformed_pixels_are_converted_once() {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let x = (scale * 120.) as i32;
        assert_eq!(logical((x, -x), scale), (120, -120));
    }
}

#[test]
fn output_sessions_use_local_coordinates_and_reject_ambiguous_ownership() {
    use cursor::Event::*;
    let mut p = Probe {
        outputs: vec![
            Output {
                size: (1920, 1080),
                name: "left".into(),
                scale: 1.5,
                inside: false,
            },
            Output {
                size: (1920, 1080),
                name: "above".into(),
                scale: 1.,
                inside: false,
            },
        ],
        ..Default::default()
    };
    p.route(0, Enter);
    p.route(0, Position { x: 150, y: 90 });
    assert_eq!(p.last, Some((100, 60)));
    p.route(1, Enter);
    assert!(p.ambiguous());
    p.route(1, Position { x: 7, y: 11 });
    p.route(0, Leave);
    assert!(!p.ambiguous());
    assert_eq!(p.last, Some((7, 11)));
    p.route(1, Leave);
    assert_eq!(p.last, None);
}
