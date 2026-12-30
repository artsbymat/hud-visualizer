use crate::Result;
use rustix::{
    fs::inotify::{self, WatchFlags},
    process::getuid,
};
use serde::Deserialize;
use std::{
    env, fs,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Privacy {
    #[serde(default)]
    pub allow_plain_keys: bool,
    #[serde(default)]
    pub excluded_apps: Vec<String>,
}
impl Privacy {
    pub fn validate(&self) -> Result<()> {
        if self.excluded_apps.len() > 128
            || self.excluded_apps.iter().any(|id| {
                id.is_empty()
                    || id.trim() != id
                    || id.len() > 256
                    || id.chars().any(char::is_control)
            })
        {
            return Err("invalid application exclusion".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Preview,
    Allowed,
    Locked,
    Inactive,
    Excluded,
    Unknown,
}
impl Access {
    pub fn allows_display(self) -> bool {
        matches!(self, Self::Preview | Self::Allowed)
    }
}
#[derive(Deserialize)]
struct Lock {
    locked: bool,
}
#[derive(Deserialize)]
struct Window {
    class: String,
}

fn query<T: serde::de::DeserializeOwned>(path: &Path, command: &[u8]) -> Result<T> {
    let mut stream = UnixStream::connect(path)?;
    let timeout = Some(Duration::from_millis(100));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    stream.write_all(command)?;
    let mut data = Vec::new();
    stream.take(65537).read_to_end(&mut data)?;
    if data.len() > 65536 {
        return Err("oversized compositor reply".into());
    }
    serde_json::from_slice(&data).map_err(|_| "invalid compositor reply".into())
}
fn hyprland_dir() -> Result<PathBuf> {
    let signature = env::var("HYPRLAND_INSTANCE_SIGNATURE")?;
    if signature.is_empty() || signature.contains('/') || signature.starts_with('.') {
        return Err("invalid compositor instance".into());
    }
    Ok(
        PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime")?)
            .join("hypr")
            .join(signature),
    )
}
#[derive(Deserialize)]
pub struct CursorOutput {
    pub name: String,
    x: i32,
    y: i32,
    pub scale: f64,
    pub width: u32,
    pub height: u32,
    transform: u8,
}
pub fn cursor_outputs() -> Result<Vec<CursorOutput>> {
    let outputs: Vec<CursorOutput> = query(&hyprland_dir()?.join(".socket.sock"), b"j/monitors")?;
    if !(1..=16).contains(&outputs.len())
        || outputs.iter().enumerate().any(|(i, o)| {
            o.name.is_empty()
                || o.transform != 0
                || !(1.0..=2.).contains(&o.scale)
                || outputs[..i].iter().any(|other| other.name == o.name)
        })
    {
        return Err("cursor requires named unrotated outputs at scale 1..2".into());
    }
    Ok(outputs)
}
pub fn probe_origin() -> Result<(crate::Point, f64)> {
    match cursor_outputs()?.as_slice() {
        [o] => Ok(((o.x, o.y), o.scale)),
        _ => Err("cursor probe requires one output".into()),
    }
}
pub fn monitors() -> Vec<crate::panels::Monitor> {
    hyprland_dir()
        .and_then(|dir| query(&dir.join(".socket.sock"), b"j/monitors"))
        .unwrap_or_default()
}
fn check(path: &Path, privacy: &Privacy) -> Result<Access> {
    if query::<Lock>(path, b"j/locked")?.locked {
        return Ok(Access::Locked);
    }
    if !privacy.excluded_apps.is_empty() {
        let app = query::<Window>(path, b"j/activewindow")?.class;
        if app.trim().is_empty() {
            return Ok(Access::Unknown);
        }
        if privacy.excluded_apps.contains(&app) {
            return Ok(Access::Excluded);
        }
    }
    Ok(Access::Allowed)
}
fn active(text: &str) -> bool {
    let uid = format!("UID={}", getuid().as_raw());
    [uid.as_str(), "ACTIVE=1", "STATE=active", "TYPE=wayland"]
        .iter()
        .all(|expected| text.lines().any(|line| line == *expected))
        && !text
            .lines()
            .any(|line| matches!(line, "LOCKED_HINT=1" | "LOCKED_HINT=yes"))
}
pub struct Monitor {
    pub monitor_focus: bool,
    pub events: UnixStream,
    pub watch: i32,
    session: PathBuf,
    socket: PathBuf,
    prefix: Vec<u8>,
}
impl Monitor {
    pub fn connect(changes: &impl std::os::fd::AsFd) -> Result<Self> {
        let id = env::var("XDG_SESSION_ID")?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err("invalid session".into());
        }
        let dir = Path::new("/run/systemd/sessions");
        let watch = inotify::add_watch(
            changes,
            dir,
            WatchFlags::MOVED_TO
                | WatchFlags::DELETE
                | WatchFlags::MOVED_FROM
                | WatchFlags::CLOSE_WRITE
                | WatchFlags::DELETE_SELF
                | WatchFlags::MOVE_SELF,
        )?;
        let runtime = hyprland_dir()?;
        let events = UnixStream::connect(runtime.join(".socket2.sock"))?;
        events.set_nonblocking(true)?;
        Ok(Self {
            monitor_focus: false,
            events,
            watch,
            session: dir.join(id),
            socket: runtime.join(".socket.sock"),
            prefix: Vec::new(),
        })
    }
    pub fn changed(&self, name: &std::ffi::CStr) -> bool {
        self.session
            .file_name()
            .is_some_and(|s| s.as_encoded_bytes() == name.to_bytes())
    }
    pub fn keyboards(&self) -> Option<crate::layout::Devices> {
        query(&self.socket, b"j/devices").ok()
    }
    pub fn access(&self, privacy: &Privacy) -> Access {
        match fs::read_to_string(&self.session) {
            Ok(text) if active(&text) => check(&self.socket, privacy).unwrap_or(Access::Unknown),
            Ok(_) => Access::Inactive,
            Err(_) => Access::Unknown,
        }
    }
    pub fn drain(&mut self, privacy: &Privacy, access: Access) -> Result<bool> {
        let mut buffer = [0u8; 4096];
        let mut changed = Change::None;
        loop {
            match self.events.read(&mut buffer) {
                Ok(0) => return Err("compositor disconnected".into()),
                Ok(n) => changed = changed.max(transition(&mut self.prefix, &buffer[..n])),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Ok(match changed {
                        Change::None => false,
                        Change::MonitorFocus | Change::Focus => {
                            self.monitor_focus |= changed == Change::MonitorFocus;
                            access != Access::Allowed
                                || !privacy.excluded_apps.is_empty()
                                || self.access(privacy) != Access::Allowed
                        }
                        Change::Reset => true,
                    });
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Change {
    None,
    Focus,
    MonitorFocus,
    Reset,
}
// Keep only the event name across reads. Payloads can include private window titles.
fn transition(prefix: &mut Vec<u8>, bytes: &[u8]) -> Change {
    let mut changed = Change::None;
    for &b in bytes {
        match b {
            b'\n' => prefix.clear(),
            b'>' if prefix.last() != Some(&b'>') => {
                changed = changed.max(match prefix.as_slice() {
                    b"activewindow" | b"activewindowv2" => Change::Focus,
                    b"focusedmon" | b"focusedmonv2" => Change::MonitorFocus,
                    b"monitoradded" | b"monitoraddedv2" | b"monitorremoved"
                    | b"monitorremovedv2" | b"activelayout" | b"configreloaded"
                    | b"sessionlock" | b"locked" | b"lock" | b"unlock" | b"unlocked" => {
                        Change::Reset
                    }
                    _ => Change::None,
                });
                prefix.clear();
                prefix.push(b'>');
            }
            _ if prefix.last() != Some(&b'>') && prefix.len() < 32 => prefix.push(b),
            _ => (),
        }
    }
    changed
}
pub fn probe(privacy: &Privacy) -> Result<()> {
    let changes = inotify::init(inotify::CreateFlags::CLOEXEC)?;
    let monitor = Monitor::connect(&changes)?;
    let access = monitor.access(privacy);
    let mut layout = crate::layout::Layout::default();
    if access == Access::Allowed {
        layout.refresh(monitor.keyboards());
    }
    println!("session={access:?} xkb={}", layout.mapped());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::net::UnixListener, thread};

    #[test]
    fn reject_ambiguous_exclusions() {
        for app in ["", " hidden", "hidden ", "a\nb"] {
            assert!(Privacy {
                excluded_apps: vec![app.into()],
                ..Default::default()
            }
            .validate()
            .is_err());
        }
    }

    #[test]
    fn session_must_be_active_and_owned() {
        let valid = format!(
            "UID={}\nACTIVE=1\nSTATE=active\nTYPE=wayland\n",
            getuid().as_raw()
        );
        assert!(active(&valid));
        assert!(!active(&valid.replace("ACTIVE=1", "ACTIVE=0")));
        assert!(!active(&valid.replace("UID=", "OTHER=")));
        assert!(!active(&valid.replace("wayland", "tty")));
        assert!(!active(&(valid + "LOCKED_HINT=1\n")));
    }
    #[test]
    fn split_notifications_discard_payload() {
        let mut prefix = Vec::new();
        assert_eq!(
            transition(&mut prefix, b"windowtitle>>ignored\nactivewin"),
            Change::None
        );
        assert_eq!(transition(&mut prefix, b"dowv2>>ignored"), Change::Focus);
        assert_eq!(prefix, b">");
        assert_eq!(
            transition(&mut prefix, b"activewindow>>ignored\n"),
            Change::None
        );
        assert_eq!(
            transition(&mut prefix, b"focusedmon>>ignored\n"),
            Change::MonitorFocus
        );
        assert!(prefix.is_empty());
        for events in [
            b"lock>>1\nactivewindow>>ignored\n".as_slice(),
            b"activewindowv2>>ignored\nactivelayout>>ignored\n",
        ] {
            assert_eq!(transition(&mut prefix, events), Change::Reset);
        }
    }
    #[test]
    fn compositor_policy() -> Result<()> {
        let dir = env::temp_dir().join(format!("hudv-session-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let socket = dir.join("ipc");
        let listener = UnixListener::bind(&socket)?;
        let server = thread::spawn(move || {
            for (expected, reply) in [
                ("j/locked", r#"{"locked":true}"#),
                ("j/locked", "invalid"),
                ("j/locked", r#"{"locked":false}"#),
                ("j/activewindow", r#"{"class":"hidden"}"#),
                ("j/locked", r#"{"locked":false}"#),
                ("j/activewindow", "{}"),
                ("j/locked", r#"{"locked":false}"#),
                ("j/activewindow", r#"{"class":"hidden-other"}"#),
                ("j/locked", r#"{"locked":false}"#),
                ("j/locked", r#"{"locked":false}"#),
                ("j/locked", r#"{"locked":true}"#),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = vec![0; expected.len()];
                stream.read_exact(&mut request).unwrap();
                assert_eq!(request, expected.as_bytes());
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        let (events, mut other) = UnixStream::pair()?;
        events.set_nonblocking(true)?;
        let session = dir.join("session");
        fs::write(
            &session,
            format!(
                "UID={}\nACTIVE=1\nSTATE=active\nTYPE=wayland\n",
                getuid().as_raw()
            ),
        )?;
        let mut monitor = Monitor {
            monitor_focus: false,
            events,
            watch: 0,
            session,
            socket,
            prefix: vec![],
        };
        let privacy = Privacy {
            excluded_apps: vec!["hidden".into()],
            ..Default::default()
        };
        for expected in [
            Access::Locked,
            Access::Unknown,
            Access::Excluded,
            Access::Unknown,
            Access::Allowed,
        ] {
            assert_eq!(monitor.access(&privacy), expected);
        }
        assert_eq!(monitor.access(&Privacy::default()), Access::Allowed);
        let unrestricted = Privacy::default();
        for reset in [false, true] {
            other
                .write_all(b"workspacev2>>1,1\nactivewindow>>ignored\nactivewindowv2>>ignored\n")?;
            assert_eq!(monitor.drain(&unrestricted, Access::Allowed)?, reset);
        }
        server.join().unwrap();
        assert_eq!(monitor.access(&privacy), Access::Unknown);
        other.write_all(b"activewindow>>ignored\n")?;
        assert!(monitor.drain(&privacy, Access::Allowed)?);
        assert!(!monitor.drain(&privacy, Access::Allowed)?);
        drop(other);
        assert!(monitor.drain(&privacy, Access::Allowed).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
