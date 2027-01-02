use crate::{
    activity::{self, Activity, Face, Frame},
    config::{self, config_dir, load, Profile, Settings},
    cursor::{self, Cursor},
    desktop,
    history::History,
    layout::Layout,
    panels::Panels,
    render,
    session::{self, Access, Monitor},
    Result,
};
use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    fs::inotify::{self, WatchFlags as Watch},
    net::sockopt::socket_peercred,
    process::getuid,
};
use std::{
    env,
    fs::{self, DirBuilder, File, Permissions},
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Controls {
    paused: bool,
    keyboard: Option<bool>,
    mouse: Option<bool>,
    cursor: Option<bool>,
    profile: Option<Profile>,
    style: cursor::Overrides,
}
impl Controls {
    fn update(&mut self, cfg: &Settings, command: &str) -> Option<&'static str> {
        Some(match command {
            "v1 pause" => {
                self.paused = true;
                "paused"
            }
            "v1 resume" => {
                self.paused = false;
                "resumed"
            }
            "v1 toggle" => {
                self.paused = !self.paused;
                "ok"
            }
            "v1 keyboard on" | "v1 keyboard off" => {
                self.keyboard = Some(command.ends_with(" on"));
                "ok"
            }
            "v1 mouse on" | "v1 mouse off" => {
                self.mouse = Some(command.ends_with(" on"));
                "ok"
            }
            "v1 toggle keyboard" | "v1 toggle mouse" => {
                let active = self.selected(cfg);
                if command.ends_with("mouse") {
                    self.mouse = Some(!active.1)
                } else {
                    self.keyboard = Some(!active.0)
                }
                "ok"
            }
            "v1 profile tutorial" | "v1 profile presentation" | "v1 profile minimal" => {
                self.profile = Some(match command {
                    "v1 profile tutorial" => Profile::Tutorial,
                    "v1 profile presentation" => Profile::Presentation,
                    _ => Profile::Minimal,
                });
                "ok"
            }

            _ => return None,
        })
    }

    fn cursor_enabled(&self, c: &Settings) -> bool {
        self.cursor.unwrap_or(
            c.cursor.enabled && !matches!(self.profile.unwrap_or(c.profile), Profile::Minimal),
        )
    }
    fn enabled(&self, c: &Settings) -> (bool, bool) {
        if self.paused {
            return (false, false);
        }
        self.selected(c)
    }
    fn selected(&self, c: &Settings) -> (bool, bool) {
        (
            self.keyboard.unwrap_or(c.keyboard.enabled),
            self.mouse.unwrap_or(
                c.mouse.enabled && matches!(self.profile.unwrap_or(c.profile), Profile::Tutorial),
            ),
        )
    }
}
fn runtime() -> Result<PathBuf> {
    let root = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing XDG_RUNTIME_DIR")?);
    if !root.is_absolute() {
        return Err("invalid runtime path".into());
    }
    let dir = root.join("hud-visualizer");
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => (),
    }
    let info = dir.symlink_metadata()?;
    if !info.is_dir() || info.uid() != getuid().as_raw() || info.mode() & 0o777 != 0o700 {
        return Err("unsafe runtime directory".into());
    }
    Ok(dir)
}
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn peer(stream: &UnixStream) -> Result<()> {
    if socket_peercred(stream)?.uid != getuid() {
        return Err("wrong peer".into());
    }
    let limit = Some(Duration::from_millis(500));
    stream.set_read_timeout(limit)?;
    stream.set_write_timeout(limit)?;
    Ok(())
}
pub(crate) fn request(path: &Path, command: &str) -> Result<String> {
    let mut stream = UnixStream::connect(path)?;
    peer(&stream)?;
    stream.write_all(format!("v1 {command}").as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut response = String::new();
    stream.take(513).read_to_string(&mut response)?;
    if response.is_empty() || response.len() > 512 {
        return Err("invalid daemon reply".into());
    }
    if response.starts_with("error") {
        return Err(response.into());
    }
    Ok(response)
}
fn receive(socket: &UnixListener) -> Result<(UnixStream, String)> {
    let (mut stream, _) = socket.accept()?;
    peer(&stream)?;
    let mut request = String::new();
    (&mut stream).take(65).read_to_string(&mut request)?;
    if request.len() > 64 {
        return Err("request too long".into());
    }
    Ok((stream, request))
}
fn serve(dir: &Path, path: PathBuf, live: bool) -> Result<()> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join("lock"))?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => {
            let status = request(&path, "status").ok();
            desktop::notify(desktop::already_running(status.as_deref()));
            println!("hudv already running");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    }
    let config = config_dir()?;
    let themes = config.join("themes");
    fs::create_dir_all(&themes)?;
    let changes = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)?;
    let settings_watch =
        inotify::add_watch(&changes, &config, Watch::CLOSE_WRITE | Watch::MOVED_TO)?;
    let theme_watch = inotify::add_watch(
        &changes,
        &themes,
        Watch::CLOSE_WRITE | Watch::MOVED_TO | Watch::DELETE | Watch::MOVED_FROM,
    )?;
    if live {
        inotify::add_watch(
            &changes,
            "/dev/input",
            Watch::CREATE | Watch::DELETE | Watch::ATTRIB | Watch::MOVED_TO | Watch::MOVED_FROM,
        )?;
    }
    let mut monitor = if live {
        Some(
            Monitor::connect(&changes)
                .map_err(|_| "session monitor unavailable, capture disabled")?,
        )
    } else {
        None
    };
    let mut access = Access::Preview;
    let mut reload_at = None;
    let mut cfg = load()?;
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.file_type().is_socket() || meta.uid() != getuid().as_raw() {
            return Err("unexpected socket path".into());
        }
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    let _cleanup = Cleanup(path.clone());
    fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    let mut controls = Controls::default();
    let mut tray = crate::tray::Tray::default();
    let mut devices = Vec::new();
    let mut pads = Vec::new();
    let mut activity = Activity::default();
    activity.layout = if live {
        Layout::default()
    } else {
        Layout::preview()
    };
    let mut panel = Panels::default();
    let mut cursor = Cursor::default();
    let mut spotlight: Option<crate::spotlight::Spotlight> = None;
    let mut history = History::default();
    let mut commits = 0u64;
    let mut font = None;
    let mut reset = true;
    let mut failed = false;
    let mut denied: bool = false;
    let mut input_warning = desktop::InputWarning::default();
    loop {
        if monitor
            .as_mut()
            .is_some_and(|m| std::mem::take(&mut m.monitor_focus))
        {
            panel.clear();
            history.clear();
        }
        let (kb, mouse) = controls.enabled(&cfg);
        if reset {
            controls.style.apply(&mut cfg.cursor);
            cursor = Cursor::new(&cfg.cursor);
            panel.clear();
            history.clear();
            devices.clear();
            pads.clear();
            activity.reset(0);
            activity.mode = cfg.keyboard.mode;
            activity.allow_plain_keys = cfg.privacy.allow_plain_keys;
            activity.layout.labels = cfg.keyboard.labels;
            denied = false;
            if let Some(m) = &monitor {
                access = m.access(&cfg.privacy);
                if access == Access::Allowed && !controls.paused && controls.cursor_enabled(&cfg) {
                    cursor.start(m, &cfg.privacy);
                }
            }
            if controls.paused || access != Access::Allowed {
                spotlight = None;
            }
            let clicks = cursor.tracking() && cfg.cursor.needs_buttons();
            let gestures = cursor.tracking() && cfg.cursor.gestures;
            if access == Access::Allowed && (kb || mouse || clicks || gestures) {
                match activity::devices(kb, mouse, clicks, gestures) {
                    Ok(found) => devices = found,
                    Err(_) => {
                        denied = true;
                        eprintln!("input unavailable, check device access")
                    }
                }
                if mouse || clicks || gestures {
                    pads = devices.iter().map(crate::touchpad::Pad::detect).collect();
                }
                activity.reset(devices.len());
                if kb {
                    activity.sync_caps(&devices);
                    activity
                        .layout
                        .refresh(monitor.as_ref().and_then(Monitor::keyboards))
                }
            }
            input_warning.update(denied);
            reset = false;
        }
        let (keyboard, mouse_selected) = controls.selected(&cfg);
        tray.sync(
            cfg.tray.enabled,
            &path,
            crate::tray::State {
                live,
                paused: controls.paused,
                keyboard,
                mouse: mouse_selected,
                cursor: live && controls.cursor_enabled(&cfg),
                spotlight: spotlight.is_some(),
                suppressed: live && access != Access::Allowed,
                error: failed || denied || cursor.status() == "unavailable",
                profile: controls.profile.unwrap_or(cfg.profile),
                visibility: cfg.cursor.visibility,
                shape: cfg.cursor.shape,
                effect: if cfg.cursor.ripples {
                    cfg.cursor.effect
                } else {
                    cursor::Effect::None
                },
            },
        );
        let mut fds = vec![
            PollFd::new(&listener, PollFlags::IN),
            PollFd::new(&changes, PollFlags::IN),
        ];
        if let Some(m) = &monitor {
            fds.push(PollFd::new(&m.events, PollFlags::IN));
        }
        let display_index = fds.len();
        panel.poll(&mut fds);
        let cursor_start = fds.len();
        cursor.poll(&mut fds);
        let spot_start = fds.len();
        if let Some(spot) = &spotlight {
            spot.poll(&mut fds);
        }
        let device_start = fds.len();
        fds.extend(devices.iter().map(|d| PollFd::new(d, PollFlags::IN)));
        let timeout = history
            .next()
            .filter(|_| !panel.pending())
            .into_iter()
            .chain(reload_at)
            .chain(cursor.next(Instant::now()))
            .chain(
                spotlight
                    .as_ref()
                    .filter(|spot| spot.dirty())
                    .map(|_| Instant::now()),
            )
            .min()
            .map(|end: Instant| Timespec::try_from(end.saturating_duration_since(Instant::now())))
            .transpose()?;
        poll(&mut fds, timeout.as_ref())?;
        if live && !fds[2].revents().is_empty() {
            drop(fds);
            let m = monitor.as_mut().ok_or("session monitor unavailable")?;
            if m.drain(&cfg.privacy, access)? {
                reset = true;
            }
            continue;
        }
        if !fds[1].revents().is_empty() {
            let mut bytes = [std::mem::MaybeUninit::uninit(); 4096];
            let mut events = inotify::Reader::new(&changes, &mut bytes);
            loop {
                match events.next() {
                    Ok(event) if monitor.as_ref().is_some_and(|m| m.watch == event.wd()) => {
                        let name = event.file_name().ok_or("session monitor lost")?;
                        if monitor.as_ref().is_some_and(|m| m.changed(name)) {
                            reset = true
                        }
                    }
                    Ok(event) if event.wd() == theme_watch => {
                        if event.file_name().is_some_and(|n| {
                            n.to_bytes() == format!("{}.toml", cfg.theme.name).as_bytes()
                        }) {
                            reload_at = Some(Instant::now() + Duration::from_millis(80));
                        }
                    }
                    Ok(event) if event.wd() == settings_watch => {
                        if event.file_name() == Some(c"config.toml") {
                            reload_at = Some(Instant::now() + Duration::from_millis(80));
                        }
                    }
                    Ok(event) if event.wd() == -1 => {
                        reset = true;
                        reload_at = Some(Instant::now());
                    }
                    Ok(event) => {
                        if event
                            .file_name()
                            .is_some_and(|n| n.to_bytes().starts_with(b"event"))
                        {
                            reset = true;
                        }
                    }
                    Err(rustix::io::Errno::WOULDBLOCK) => break,
                    Err(e) => return Err(e.into()),
                }
            }
            if reset {
                continue;
            }
        }
        if reload_at.is_some_and(|t| Instant::now() >= t) {
            reload_at = None;
            match load() {
                Ok(new) => {
                    cfg = new;
                    failed = false;
                    reset = true;
                    continue;
                }
                Err(_) => failed = true,
            }
        }
        let ready: Vec<_> = fds.iter().map(|fd| fd.revents()).collect();
        drop(fds);
        if panel.dispatch(&ready[display_index..cursor_start]).is_err() {
            reset = true;
            continue;
        }
        if spotlight
            .as_mut()
            .is_some_and(|spot| spot.dispatch(&ready[spot_start..device_start]).is_err())
        {
            spotlight = None;
        }
        if cursor.dispatch(&ready[cursor_start..spot_start]).is_err() {
            cursor.disable();
            if !mouse {
                pads.clear();
                activity::retain_keyboards(&mut devices, kb, &mut activity);
                panel.clear();
                history.clear();
                continue;
            }
        }
        let mut clear = false;
        let mut push = |frame: Frame| {
            clear |= frame.faces.is_empty();
            history.push(
                frame,
                Instant::now(),
                cfg.animation.display_duration,
                cfg.keyboard.mode.rows(cfg.keyboard.history_rows),
            )
        };
        let mut reply = None;
        if !ready[0].is_empty() {
            let Ok((mut stream, command)) = receive(&listener) else {
                continue;
            };
            reset = true;
            let message = match command.as_str() {
                "v1 status" => {
                    reset = false;
                    format!(
                        "paused={} profile={:?} keyboard={kb} mouse={mouse} capture={} visible={} \
                         cursor={} spotlight={} session={access:?} input_unavailable={denied} reload_error={failed} xkb={} commits={commits}",
                        controls.paused,
                        controls.profile.unwrap_or(cfg.profile),
                        live && !devices.is_empty(),
                        panel.visible(),
                        cursor.status(),
                        spotlight.is_some(),
                        activity.layout.mapped()
                    )
                }
                cmd if live
                    && (cmd.starts_with("v1 spotlight ") || cmd == "v1 toggle spotlight") =>
                {
                    reset = false;
                    let monitor = monitor.as_ref().ok_or("missing monitor")?;
                    let allowed = !controls.paused && access == Access::Allowed;
                    crate::spotlight::command(&mut spotlight, cmd, monitor, &cfg.privacy, allowed)
                        .unwrap_or_else(|_| {
                            "error: check spotlight radius, session and compositor access".into()
                        })
                }
                "v1 cursor status" => {
                    reset = false;
                    format!(
                        "cursor={} enabled={}",
                        cursor.status(),
                        controls.cursor_enabled(&cfg)
                    )
                }
                "v1 toggle cursor" | "v1 cursor toggle" | "v1 cursor on" | "v1 cursor off"
                    if live =>
                {
                    controls.cursor = Some(match command.as_str() {
                        "v1 cursor on" => true,
                        "v1 cursor off" => false,
                        _ => !controls.cursor_enabled(&cfg),
                    });
                    "ok".into()
                }
                _ if controls.style.update(&command) => "ok".into(),
                "v1 stop" => {
                    let _ = stream.write_all(b"stopped");
                    break;
                }
                "v1 reload" => match load() {
                    Ok(new) => {
                        cfg = new;
                        failed = false;
                        "reloaded".into()
                    }
                    Err(_) => {
                        failed = true;
                        reset = false;
                        "error: invalid configuration, previous settings retained".into()
                    }
                },
                "v1 preview" | "v1 preview history" if !access.allows_display() => {
                    reset = false;
                    "error: session suppressed".into()
                }
                command
                    if !live && !controls.paused && command.starts_with("v1 preview cursor") =>
                {
                    reset = false;
                    if cursor.demo_command(command, &cfg.cursor, cfg.colors, Instant::now()) {
                        "ok".into()
                    } else {
                        "error: invalid cursor preview".into()
                    }
                }
                "v1 preview history" if kb => {
                    reset = false;
                    for row in [
                        vec![Face::Super, Face::Shift, Face::Key(5)],
                        vec![Face::Ctrl, Face::Key(46)],
                        vec![Face::Ctrl, Face::Key(47)],
                    ] {
                        push(Frame::preview(row))
                    }
                    "ok".into()
                }
                "v1 preview" => {
                    reset = false;
                    push(Frame::preview(match (kb, mouse) {
                        (true, true) => vec![Face::Ctrl, Face::Scroll("Up")],
                        (true, false) => vec![Face::Super, Face::Shift, Face::Key(5)],
                        (false, true) => vec![Face::Mouse(0)],
                        _ => vec![],
                    }));
                    "ok".into()
                }
                _ => match controls.update(&cfg, &command) {
                    Some(message) => message.into(),
                    None => {
                        reset = false;
                        "error: unsupported command".into()
                    }
                },
            };
            if reset {
                if controls.paused {
                    spotlight = None;
                }
                cursor = Cursor::default();
                panel.clear();
                history.clear();
                devices.clear();
                pads.clear();
                activity.reset(0);
            }
            reply = Some((stream, message));
        } else {
            let ready = &ready[device_start..];
            for (index, d) in devices.iter_mut().enumerate() {
                if reset {
                    break;
                }
                if ready[index].is_empty() {
                    continue;
                }
                if ready[index].intersects(PollFlags::ERR | PollFlags::HUP) {
                    reset = true;
                    break;
                }
                match d.fetch_events() {
                    Ok(events) => {
                        let mut verified = false;
                        for raw in events {
                            let gesture = pads
                                .get_mut(index)
                                .and_then(Option::as_mut)
                                .map(|pad| pad.process(raw, raw.timestamp()))
                                .unwrap_or_default();
                            let contact = pads
                                .get(index)
                                .and_then(Option::as_ref)
                                .and_then(crate::touchpad::Pad::contact);
                            let (button, values) = gesture.buttons();
                            let clicks = values
                                .iter()
                                .map(|&v| evdev::InputEvent::new(1, button.0, v));
                            for event in clicks.chain(std::iter::once(raw)) {
                                if activity::lost_sync(event) {
                                    reset = true;
                                    break;
                                }
                                let change =
                                    activity
                                        .pointer(index)
                                        .update(event, raw.timestamp(), contact);
                                if !verified
                                    && (activity::needs_check(event)
                                        || gesture.face().is_some()
                                        || change.is_some())
                                {
                                    if let Some(m) = &monitor {
                                        if m.access(&cfg.privacy) != Access::Allowed {
                                            reset = true;
                                            break;
                                        }
                                    }
                                    verified = true;
                                }
                                if cursor.tracking() && cfg.cursor.needs_buttons() {
                                    cursor.input(index, event, cfg.colors);
                                    if let Some(change) = change {
                                        cursor.interaction(index, change, cfg.colors);
                                    }
                                }
                                let gestures = cursor.tracking() && cfg.cursor.gestures;
                                if mouse || gestures {
                                    if let Some(direction) = activity.wheel(index, event) {
                                        if gestures {
                                            cursor.show_gesture(
                                                crate::touchpad::Icon::Swipe(2, direction),
                                                Instant::now(),
                                            );
                                        }
                                        if mouse {
                                            if let Some(frame) =
                                                activity.scroll_frame(direction, kb)
                                            {
                                                push(frame);
                                            }
                                        }
                                    }
                                }
                                if let Some(frame) =
                                    activity.feed_pointer(index, event, kb, mouse, change)
                                {
                                    push(frame)
                                }
                            }
                            if reset {
                                break;
                            }
                            if cursor.tracking() {
                                if let Some(Face::Gesture(icon)) = gesture.face() {
                                    cursor.show_gesture(icon, Instant::now());
                                }
                            }
                            if mouse && gesture.face().is_some() {
                                if let Some(frame) = activity.display(gesture.face(), kb) {
                                    push(frame)
                                }
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                    Err(e) if e.raw_os_error() == Some(rustix::io::Errno::NODEV.raw_os_error()) => {
                        reset = true;
                        break;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            if reset {
                continue;
            }
        }
        let now = Instant::now();
        if clear {
            panel.clear();
            if reply.is_none() {
                reset = true;
                continue;
            }
        }
        let draw_cursor = cursor.next(now).is_some_and(|end| end <= now);
        let draw_panel = panel.advance(&mut history, now);
        let draw_spot = spotlight.as_ref().is_some_and(|spot| spot.dirty());
        if draw_spot || draw_cursor || (draw_panel && !history.rows.is_empty()) {
            if let Some(m) = &mut monitor {
                if m.drain(&cfg.privacy, access)? || m.access(&cfg.privacy) != Access::Allowed {
                    if let Some((mut stream, _)) = reply {
                        let _ = stream.write_all(b"error: session changed");
                    }
                    reset = true;
                    continue;
                }
            }
        }
        if draw_spot && spotlight.as_mut().is_some_and(|spot| spot.draw().is_err()) {
            spotlight = None;
            if let Some((_, message)) = &mut reply {
                *message = "error: spotlight unavailable".into();
            }
        }
        if draw_cursor && cursor.draw(now).is_err() {
            cursor.disable();
            if !mouse {
                pads.clear();
                activity::retain_keyboards(&mut devices, kb, &mut activity);
                panel.clear();
                history.clear();
            }
            if let Some((_, message)) = &mut reply {
                *message = "error: cursor unavailable".into();
            }
        }
        if draw_panel {
            if history.rows.is_empty() {
                panel.clear();
            } else {
                let rendered = (|| -> Result<()> {
                    if font.is_none() {
                        font = Some(render::font()?)
                    }
                    let font = font.as_ref().ok_or("font unavailable")?;
                    commits += panel.draw(
                        &mut history,
                        &cfg.hud,
                        font,
                        &activity.layout,
                        cfg.colors,
                        now,
                    )?;
                    Ok(())
                })();
                if let Err(e) = rendered {
                    panel.clear();
                    history.clear();
                    if let Some((_, message)) = &mut reply {
                        *message = "error: Wayland or font unavailable".into()
                    } else {
                        return Err(e);
                    }
                }
            }
        }
        if let Some((mut stream, message)) = reply {
            let _ = stream.write_all(message.as_bytes());
        }
    }
    Ok(())
}
pub fn run(args: &[String]) -> Result<()> {
    if let [name, action] = args {
        if name == "config" {
            return config::command(action);
        }
    }
    let command = args.join(" ");
    if matches!(command.as_str(), "--help" | "-h") {
        println!(
            "hudv [daemon [--activity]]
hudv status | pause | resume | preview [history] | reload | stop
hudv toggle [keyboard|mouse|cursor|spotlight]
hudv spotlight on|off|toggle|status|<radius 48..600>
hudv config check|path|default|show
hudv keyboard on|off
hudv mouse on|off
hudv cursor on|off|toggle|status
hudv cursor shape circle|squircle|rhombus
hudv cursor visibility always|movement|click
hudv cursor effect ripple|pulse|flash|none
hudv preview cursor [left|right|middle|back|forward|hold|drag|ripple|pulse|flash|none]
hudv profile tutorial|presentation|minimal
hudv benchmark <seconds> [cursor]
hudv cursor-preview [circle|squircle|rhombus] [seconds] (default 15, range 1..60)
hudv cursor-preview [--shape NAME] [--visibility MODE] [--effect NAME] [--size PX]
                    [--thickness PX] [--opacity VALUE] [--color COLOR] [--duration SEC]
hudv cursor-probe <seconds> [--compare] (cursor metadata only, no images)
hudv session | protocols | hotplug | idle|load|follow [seconds]

--activity reads evdev until stopped. Follow reads pointer input.
Activity requires an active Hyprland session. Pause before sensitive input."
        );
        return Ok(());
    }
    if let [name, rest @ ..] = args {
        use crate::cursor_probe::Mode;
        if name == "cursor-preview" || name == "cursor-probe" {
            let cfg = load()?;
            let (duration, mode) = match (name.as_str(), rest) {
                ("cursor-preview", args) => {
                    let (seconds, mut style) = cursor::preview_args(args, cfg.cursor)?;
                    style.validate(cfg.colors)?;
                    let click = style.click_only() || args.iter().any(|a| a == "--effect");
                    if style.motion_only() || click {
                        (seconds, Mode::Animated(style, cfg.colors, click))
                    } else {
                        (seconds, Mode::Preview(style))
                    }
                }
                ("cursor-probe", [seconds]) => (seconds.parse()?, Mode::Probe),
                ("cursor-probe", [seconds, flag]) if flag == "--compare" => {
                    (seconds.parse()?, Mode::Compare)
                }
                _ => return Err("usage: hudv cursor-probe <seconds> [--compare]".into()),
            };
            return crate::cursor_probe::run(&cfg.privacy, &config_dir()?, duration, mode);
        }
    }
    if command == "session" {
        return session::probe(&load()?.privacy);
    }
    if command == "protocols" {
        return crate::surface::protocols();
    }
    if matches!(command.as_str(), "" | "daemon" | "daemon --activity") {
        return runtime()
            .and_then(|dir| {
                serve(
                    &dir,
                    dir.join("control.sock"),
                    command == "daemon --activity",
                )
            })
            .inspect_err(|_| desktop::notify(desktop::START_FAILED));
    }
    let path = runtime()?.join("control.sock");
    match command.as_str() {
        _ if command.len() <= 60 => {
            println!("{}", request(&path, &command)?);
            Ok(())
        }
        _ => Err("invalid command".into()),
    }
}

#[test]
fn history_mode_accepts_omitted_keyboard_defaults() {
    let config = r#"
        version = 1
        profile = "tutorial"
        [keyboard]
        mode = "history"
        [privacy]
        allow_plain_keys = true
        [mouse]
        enabled = true
        [animation]
        display_duration = 1500
    "#;
    let settings: Settings = toml::from_str(config).unwrap();
    assert!(settings.keyboard.enabled);
    assert!(settings.tray.enabled);
    assert_eq!(settings.keyboard.history_rows, 3);
    assert!(settings.privacy.allow_plain_keys);
    let disabled: Settings =
        toml::from_str(&config.replace("[keyboard]", "[keyboard]\nenabled = false")).unwrap();
    assert!(!disabled.keyboard.enabled);
}

#[test]
fn cursor_defaults_and_profile_override() {
    let mut settings: Settings = toml::from_str(include_str!("../config/default.toml")).unwrap();
    let mut controls = Controls::default();
    assert!(!controls.cursor_enabled(&settings));
    settings.cursor.enabled = true;
    assert!(controls.cursor_enabled(&settings));
    controls.update(&settings, "v1 profile minimal");
    assert!(!controls.cursor_enabled(&settings));
    controls.cursor = Some(true);
    assert!(controls.cursor_enabled(&settings));
    assert_eq!(controls.enabled(&settings), (true, false));
}
