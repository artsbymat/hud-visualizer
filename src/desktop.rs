use crate::Result;
use dbus::{arg::PropMap, blocking::Connection};
use std::{thread, time::Duration};

pub const INPUT_DENIED: &str = "Keyboard or mouse unavailable. Check read access to the selected input devices, then reload HUD Visualizer.";
pub const START_FAILED: &str = "Could not run the HUD. Check your desktop session, input permissions and configuration with hudv session and hudv config check.";

pub fn already_running(status: Option<&str>) -> &'static str {
    match status {
        Some(s) if s.split_whitespace().any(|field| field == "session=Preview") => {
            "Preview is already running. Quit it from the tray before starting live activity."
        }
        Some(s)
            if s.split_whitespace()
                .any(|field| field.starts_with("session=")) =>
        {
            "Activity mode is already running. Quit it from the tray before starting a preview."
        }
        _ => "HUD Visualizer is already running. Use the tray or hudv status to check its mode.",
    }
}

fn send(body: &str) -> Result<()> {
    let bus = Connection::new_session()?;
    let proxy = bus.with_proxy(
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        Duration::from_millis(750),
    );
    let _: (u32,) = proxy.method_call(
        "org.freedesktop.Notifications",
        "Notify",
        (
            "HUD Visualizer",
            0u32,
            "hud-visualizer",
            "HUD Visualizer",
            body,
            Vec::<String>::new(),
            PropMap::new(),
            -1i32,
        ),
    )?;
    Ok(())
}

pub fn notify(body: &'static str) {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() && send(body).is_err() {
        eprintln!("desktop notification unavailable");
    }
}

#[derive(Default)]
pub struct InputWarning {
    denied: bool,
    worker: Option<thread::JoinHandle<()>>,
}
impl InputWarning {
    pub fn update(&mut self, denied: bool) {
        let changed = self.denied != denied;
        self.denied = denied;
        if changed && denied && self.worker.as_ref().is_none_or(|t| t.is_finished()) {
            match thread::Builder::new()
                .name("hudv-notify".into())
                .spawn(|| notify(INPUT_DENIED))
            {
                Ok(handle) => self.worker = Some(handle),
                Err(_) => eprintln!("could not start desktop notification"),
            }
        }
    }
}

#[test]
fn duplicate_messages_only_report_the_daemon_mode() {
    assert!(already_running(Some("paused=false session=Preview")).starts_with("Preview"));
    assert!(already_running(Some("capture=false session=Locked")).starts_with("Activity"));
    assert_eq!(already_running(Some("unknown")), already_running(None));
}
