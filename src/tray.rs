mod menu;

use crate::{
    config::Profile,
    cursor::{Effect, Shape, Visibility},
    theme::Palette,
    Result,
};
use dbus::{
    blocking::Connection,
    channel::{BusType, Channel},
    Message, MessageType,
};
use dbus_crossroads::Crossroads;
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    io::{self, Read, Write},
    os::{fd::BorrowedFd, unix::net::UnixStream},
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/Menu";

#[derive(Clone, Copy, PartialEq)]
pub struct State {
    pub live: bool,
    pub paused: bool,
    pub suppressed: bool,
    pub error: bool,
    pub keyboard: bool,
    pub mouse: bool,
    pub cursor: bool,
    pub spotlight: bool,
    pub profile: Profile,
    pub visibility: Visibility,
    pub shape: Shape,
    pub effect: Effect,
}
impl State {
    fn status(self) -> (&'static str, u32) {
        let colors = Palette::Aurora.values();
        if self.paused {
            ("Paused", colors[3])
        } else if self.suppressed {
            ("Privacy suppressed", colors[6])
        } else if self.error {
            ("Check configuration or input", colors[4])
        } else if self.live {
            ("Activity", colors[0])
        } else {
            ("Preview", colors[2])
        }
    }
    fn title(self) -> String {
        format!("HUD Visualizer — {}", self.status().0)
    }
    fn icon(self) -> Vec<(i32, i32, Vec<u8>)> {
        let color = self.status().1;
        let mut pixels = Vec::with_capacity(32 * 32 * 4);
        for y in 0..32 {
            for x in 0..32 {
                let d = ((x as f32 - 15.5).powi(2) + (y as f32 - 15.5).powi(2)).sqrt();
                let coverage = (2.25 - (d - 13.).abs())
                    .clamp(0., 1.)
                    .max((5. - d).clamp(0., 1.));
                pixels.extend_from_slice(&(color | ((coverage * 255.) as u32) << 24).to_be_bytes());
            }
        }
        vec![(32, 32, pixels)]
    }
}

#[derive(Default)]
pub struct Tray {
    previous: Option<State>,
    worker: Option<(UnixStream, Arc<Mutex<State>>)>,
}
impl Tray {
    pub fn sync(&mut self, enabled: bool, path: &Path, state: State) {
        if !enabled {
            self.worker = None;
            self.previous = None;
            return;
        }
        if self.previous == Some(state) {
            return;
        }
        let initial = self.previous.replace(state).is_none();
        if initial {
            if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
                return;
            }
            if self.start(path, state).is_err() {
                eprintln!("tray unavailable");
            }
        } else if let Some((wake, shared)) = &mut self.worker {
            if let Ok(mut latest) = shared.lock() {
                *latest = state;
            }
            if let Err(e) = wake.write(&[1]) {
                if e.kind() != io::ErrorKind::WouldBlock {
                    self.worker = None;
                }
            }
        }
    }
    fn start(&mut self, path: &Path, state: State) -> Result<()> {
        let (tx, rx) = UnixStream::pair()?;
        tx.set_nonblocking(true)?;
        let shared = Arc::new(Mutex::new(state));
        let latest = shared.clone();
        let path = path.to_owned();
        thread::Builder::new()
            .name("hudv-tray".into())
            .spawn(move || {
                if serve(rx, latest, &path, state).is_err() {
                    eprintln!("tray unavailable, HUD controls remain available via CLI");
                }
            })?;
        self.worker = Some((tx, shared));
        Ok(())
    }
}

fn item(cr: &mut Crossroads, state: State) {
    let token = cr.register(ITEM, |b| {
        b.property("Id")
            .get(|_, _: &mut State| Ok("hud-visualizer".to_owned()));
        b.property("Category")
            .get(|_, _| Ok("ApplicationStatus".to_owned()));
        b.property("Title").get(|_, s| Ok(s.title()));
        b.property("Status").get(|_, _| Ok("Active".to_owned()));
        b.property("WindowId").get(|_, _| Ok(0u32));
        b.property("IconName").get(|_, _| Ok(String::new()));
        b.property("IconPixmap").get(|_, s| Ok(s.icon()));
        b.property("ToolTip")
            .get(|_, s| Ok((String::new(), s.icon(), s.title(), String::new())));
        b.property("ItemIsMenu").get(|_, _| Ok(true));
        b.property("Menu")
            .get(|_, _| Ok(dbus::Path::from(MENU_PATH)));
        // ItemIsMenu delegates activation to the host. Never resume capture on a bare click.
        for name in ["Activate", "SecondaryActivate", "ContextMenu"] {
            b.method(name, ("x", "y"), (), |_, _, _: (i32, i32)| Ok(()));
        }
        b.method(
            "Scroll",
            ("delta", "orientation"),
            (),
            |_, _, _: (i32, String)| Ok(()),
        );
        for signal in ["NewTitle", "NewIcon", "NewToolTip"] {
            b.signal::<(), _>(signal, ());
        }
    });
    cr.insert(ITEM_PATH, &[token], state);
}

fn register(bus: &Channel) -> Result<()> {
    let mut msg = Message::new_method_call(
        WATCHER,
        "/StatusNotifierWatcher",
        WATCHER,
        "RegisterStatusNotifierItem",
    )?
    .append1(ITEM_PATH);
    msg.set_auto_start(false);
    msg.set_no_reply(true);
    bus.send(msg).map_err(|_| "watcher registration failed")?;
    Ok(())
}

fn serve(
    mut rx: UnixStream,
    latest: Arc<Mutex<State>>,
    path: &Path,
    mut state: State,
) -> Result<()> {
    let mut channel = Channel::get_private(BusType::Session)?;
    channel.set_watch_enabled(true);
    let conn = Connection::from(channel);
    conn.add_match_no_cb("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.kde.StatusNotifierWatcher'")?;
    let bus = conn.channel();
    let mut cr = Crossroads::new();
    item(&mut cr, state);
    menu::install(&mut cr, path, state);
    register(bus)?;
    loop {
        while let Some(msg) = bus.pop_message() {
            match msg.msg_type() {
                MessageType::MethodCall => cr
                    .handle_message(msg, bus)
                    .map_err(|_| "invalid tray request")?,
                MessageType::Signal
                    if msg.sender().as_deref() == Some("org.freedesktop.DBus")
                        && msg.member().as_deref() == Some("NameOwnerChanged") =>
                {
                    let (name, _, owner) = msg.read3::<String, String, String>()?;
                    if name == WATCHER && !owner.is_empty() {
                        register(bus)?;
                    }
                }
                _ => (),
            }
        }
        let watch = bus.watch();
        if watch.fd < 0 {
            return Err("invalid session bus descriptor".into());
        }
        let mut events = PollFlags::IN;
        if watch.write {
            events |= PollFlags::OUT;
        }
        // SAFETY: the connection owns this descriptor and stays idle until poll returns.
        let fd = unsafe { BorrowedFd::borrow_raw(watch.fd) };
        let mut fds = [PollFd::new(&fd, events), PollFd::new(&rx, PollFlags::IN)];
        poll(&mut fds, None)?;
        let notify = fds[1].revents();
        if !fds[0].revents().is_empty() {
            bus.read_write(Some(Duration::ZERO))
                .map_err(|_| "session bus closed")?;
        }
        if !notify.is_empty() {
            if notify.contains(PollFlags::HUP) || rx.read(&mut [0; 256])? == 0 {
                return Ok(());
            }
            let next = *latest.lock().map_err(|_| "tray state unavailable")?;
            if next == state {
                continue;
            }
            if state.status() != next.status() {
                *cr.data_mut::<State>(&ITEM_PATH.into())
                    .ok_or("missing item")? = next;
                for signal in ["NewTitle", "NewIcon", "NewToolTip"] {
                    bus.send(Message::new_signal(ITEM_PATH, ITEM, signal)?)
                        .map_err(|_| "tray signal failed")?;
                }
            }
            state = next;
            menu::update(&mut cr, bus, state)?;
        }
    }
}
