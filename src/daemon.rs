use crate::{
    activity::{self, Activity, Face, Frame},
    layout::Layout,
    motion::Motion,
    render,
    session::{self, Access, Monitor, Privacy},
    surface::Halo,
    Result,
};
use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    fs::inotify::{self, WatchFlags as Watch},
    net::sockopt::socket_peercred,
    process::getuid,
};
use serde::Deserialize;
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

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Profile {
    Tutorial,
    Presentation,
    Minimal,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Module {
    enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Animation {
    display_duration: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u8,
    profile: Profile,
    keyboard: Module,
    mouse: Module,
    animation: Animation,
    #[serde(default)]
    privacy: Privacy,
    #[serde(default)]
    theme: render::Theme,
}
fn config_dir() -> Result<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("missing config directory")?;
    Ok(base.join("hud-visualizer"))
}
fn load() -> Result<Settings> {
    let mut text = String::new();
    match File::open(config_dir()?.join("config.toml")) {
        Ok(file) => {
            file.take(65537).read_to_string(&mut text)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            text.push_str(include_str!("../config/default.toml"))
        }
        Err(e) => return Err(e.into()),
    }
    if text.len() > 65536 {
        return Err("configuration too large".into());
    }
    let cfg: Settings = toml::from_str(&text).map_err(|_| "invalid configuration")?;
    if cfg.version != 1 || !(100..=10000).contains(&cfg.animation.display_duration) {
        return Err("invalid version or duration".into());
    }
    cfg.privacy.validate()?;
    Ok(cfg)
}
#[derive(Default)]
struct Controls {
    paused: bool,
    keyboard: Option<bool>,
    mouse: Option<bool>,
    profile: Option<Profile>,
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
            "v1 toggle keyboard" | "v1 toggle mouse" => {
                let active = Controls {
                    paused: false,
                    ..*self
                }
                .enabled(cfg);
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

    fn enabled(&self, c: &Settings) -> (bool, bool) {
        if self.paused {
            return (false, false);
        }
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
fn client(path: &Path, command: &str) -> Result<()> {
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
    println!("{response}");
    Ok(())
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
            println!("hudv already running");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    }
    let config = config_dir()?;
    fs::create_dir_all(&config)?;
    let changes = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)?;
    let settings_watch =
        inotify::add_watch(&changes, &config, Watch::CLOSE_WRITE | Watch::MOVED_TO)?;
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
    let mut devices = Vec::new();
    let mut activity = Activity::default();
    activity.layout = if live {
        Layout::default()
    } else {
        Layout::preview()
    };
    let mut panel: Option<Halo> = None;
    let mut motion: Option<Motion> = None;
    let mut font = None;
    let mut reset = true;
    let mut failed = false;
    let mut denied: bool = false;
    loop {
        let (kb, mouse) = controls.enabled(&cfg);
        if reset {
            panel = None;
            motion = None;
            devices.clear();
            activity.reset(0);
            denied = false;
            if let Some(m) = &monitor {
                access = m.access(&cfg.privacy);
            }
            if access == Access::Allowed && (kb || mouse) {
                match activity::devices(kb, mouse) {
                    Ok(found) => devices = found,
                    Err(_) => {
                        denied = true;
                        eprintln!("input unavailable, check device access")
                    }
                }
                activity.reset(devices.len());
                if kb {
                    activity
                        .layout
                        .refresh(monitor.as_ref().and_then(Monitor::keyboards))
                }
            }
            reset = false;
        }
        let mut fds = vec![
            PollFd::new(&listener, PollFlags::IN),
            PollFd::new(&changes, PollFlags::IN),
        ];
        if let Some(m) = &monitor {
            fds.push(PollFd::new(&m.events, PollFlags::IN));
        }
        let device_start = fds.len();
        fds.extend(devices.iter().map(|d| PollFd::new(d, PollFlags::IN)));
        let timeout = motion
            .as_ref()
            .and_then(|m| m.next)
            .into_iter()
            .chain(reload_at)
            .min()
            .map(|end: Instant| Timespec::try_from(end.saturating_duration_since(Instant::now())))
            .transpose()?;
        poll(&mut fds, timeout.as_ref())?;
        if live && !fds[2].revents().is_empty() {
            drop(fds);
            let m = monitor.as_mut().ok_or("session monitor unavailable")?;
            if m.drain()? {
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
        let mut show = None;
        let mut reply = None;
        if !fds[0].revents().is_empty() {
            let Ok((mut stream, command)) = receive(&listener) else {
                continue;
            };
            reset = true;
            let message = match command.as_str() {
                "v1 status" => {
                    reset = false;
                    format!(
                        "paused={} profile={:?} keyboard={kb} mouse={mouse} capture={} visible={} \
                         cursor=blocked session={access:?} input_unavailable={denied} reload_error={failed} xkb={}",
                        controls.paused,
                        controls.profile.unwrap_or(cfg.profile),
                        live && !devices.is_empty(),
                        panel.is_some(), activity.layout.mapped()
                    )
                }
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
                "v1 preview" if !access.allows_display() => {
                    reset = false;
                    "error: session suppressed".into()
                }
                "v1 preview" => {
                    reset = false;
                    show = Some(Frame::preview(match (kb, mouse) {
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
                panel = None;
                motion = None;
                devices.clear();
                activity.reset(0);
            }
            reply = Some((stream, message));
        } else {
            let ready: Vec<_> = fds.iter().skip(device_start).map(|f| f.revents()).collect();
            drop(fds);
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
                        for event in events {
                            if !verified && activity::needs_check(event) {
                                if let Some(m) = &monitor {
                                    if m.access(&cfg.privacy) != Access::Allowed {
                                        reset = true;
                                        break;
                                    }
                                }
                                verified = true;
                            }
                            if let Some(frame) = activity.feed(index, event, kb, mouse) {
                                show = Some(frame)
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
        if let Some(frame) = show {
            if frame.faces.is_empty() {
                panel = None;
                motion = None
            } else {
                motion = Some(Motion::begin(
                    frame,
                    motion.as_ref(),
                    now,
                    cfg.animation.display_duration,
                ))
            }
        }
        if let Some(current) = motion.as_mut().filter(|m| m.next.is_some_and(|t| t <= now)) {
            if !current.advance(now) {
                panel = None;
                motion = None;
            } else {
                if let Some(m) = &mut monitor {
                    if m.drain()? || m.access(&cfg.privacy) != Access::Allowed {
                        if let Some((mut stream, _)) = reply {
                            let _ = stream.write_all(b"error: session changed");
                        }
                        reset = true;
                        continue;
                    }
                }
                let rendered = (|| -> Result<()> {
                    if font.is_none() {
                        font = Some(render::font()?)
                    }
                    let image = render::draw(
                        font.as_ref().ok_or("font unavailable")?,
                        current,
                        &activity.layout,
                        cfg.theme.name,
                        now,
                    );
                    if let Some(existing) = panel.as_mut() {
                        existing.replace(image)?
                    } else {
                        panel = Some(Halo::hud(image)?);
                    }
                    Ok(())
                })();
                if let Err(e) = rendered {
                    panel = None;
                    motion = None;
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
    let command = args.join(" ");
    if matches!(command.as_str(), "--help" | "-h") {
        println!(
            "hudv [daemon [--activity]]
hudv status | pause | resume | preview | reload | stop
hudv toggle [keyboard|mouse]
hudv profile tutorial|presentation|minimal
hudv session | protocols | hotplug | idle|load|follow [seconds]

--activity reads evdev until stopped. Follow reads pointer input.
Activity requires an active Hyprland session. Pause before sensitive input."
        );
        return Ok(());
    }
    if command == "session" {
        return session::probe(&load()?.privacy);
    }
    if command == "protocols" {
        return crate::surface::protocols();
    }
    let dir = runtime()?;
    let path = dir.join("control.sock");
    match command.as_str() {
        "" | "daemon" => serve(&dir, path, false),
        "daemon --activity" => serve(&dir, path, true),
        _ if command.len() <= 60 => client(&path, &command),
        _ => Err("invalid command".into()),
    }
}
