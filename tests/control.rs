use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    process::{Child, Command, Output},
    thread::sleep,
    time::Duration,
};
struct Session {
    root: PathBuf,
    child: Option<Child>,
}
impl Session {
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_hudv"));
        c.env("XDG_RUNTIME_DIR", &self.root)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env("XDG_CONFIG_HOME", self.root.join("config"));
        c
    }
    fn request(&self, s: &str) -> Output {
        self.cmd().args(s.split_whitespace()).output().unwrap()
    }
    fn ok(&self, s: &str) -> String {
        let out = self.request(s);
        assert!(out.status.success(), "{s}: {:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap()
    }
    fn start(&mut self) {
        self.child = Some(self.cmd().spawn().unwrap());
        for _ in 0..100 {
            if self.request("status").status.success() {
                return;
            }
            sleep(Duration::from_millis(10))
        }
        panic!("startup timeout")
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn control_lifecycle() {
    let root = std::env::temp_dir().join(format!("hudv-test-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut s = Session { root, child: None };
    let dir = s.root.join("hud-visualizer");
    let socket = dir.join("control.sock");
    let cfg = s.root.join("config/hud-visualizer/config.toml");
    fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    fs::write(&cfg, "version = 2").unwrap();
    assert!(!s.request("daemon").status.success());
    let defaults = include_str!("../config/default.toml");
    assert_eq!(s.ok("config default"), defaults);
    assert_eq!(s.ok("config path").trim(), cfg.to_str().unwrap());
    fs::write(&cfg, defaults.replace("always", "private-invalid-value")).unwrap();
    let bad = s.request("config check");
    let error = String::from_utf8(bad.stderr).unwrap();
    assert!(
        !bad.status.success()
            && error.contains("line")
            && error.contains("column")
            && error.contains("cursor.visibility")
            && !error.contains("private-invalid-value")
    );
    fs::write(
        &cfg,
        defaults
            .replace("excluded_apps = []", "excluded_apps = ['private-app']")
            .replace("active", "private-output"),
    )
    .unwrap();
    s.ok("config check");
    let summary = s.ok("config show");
    assert!(summary.contains("excluded_app_count") && !summary.contains("private-"));
    fs::write(&cfg, defaults).unwrap();
    s.start();
    assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(socket.metadata().unwrap().mode() & 0o777, 0o600);
    assert!(s.ok("daemon").contains("already running"));
    assert!(s.ok("cursor status").contains("cursor=off"));
    assert!(!s.request("cursor on").status.success());
    for command in ["spotlight on", "toggle spotlight"] {
        assert!(!s.request(command).status.success());
    }
    s.ok("keyboard off");
    s.ok("mouse off");
    assert!(s.ok("status").contains("keyboard=false mouse=false"));
    s.ok("keyboard on");
    s.ok("mouse on");
    s.ok("stop");
    assert!(s.child.take().unwrap().wait().unwrap().success());
    s.start();
    assert!(s.ok("status").contains("capture=false"));
    assert!(s.ok("status").contains("cursor=off"));
    assert!(!s.request("preview cursor unknown").status.success());
    s.ok("pause");
    assert!(!s.request("preview cursor").status.success());
    s.ok("profile presentation");
    s.ok("reload");
    assert!(s.ok("status").contains("paused=true"));
    s.ok("resume");
    assert!(s.ok("status").contains("mouse=false"));
    s.ok("toggle mouse");
    fs::write(
        &cfg,
        defaults.replacen("enabled = true", "enabled = false", 1),
    )
    .unwrap();
    s.ok("reload");
    assert!(s.ok("status").contains("keyboard=false mouse=true"));
    fs::write(&cfg, defaults.replace("1500", "-1")).unwrap();
    assert!(!s.request("reload").status.success());
    let status = s.ok("status");
    assert!(status.contains("keyboard=false mouse=true") && status.contains("reload_error=true"));
    let replacement = cfg.with_extension("new");
    fs::write(&replacement, defaults).unwrap();
    fs::rename(&replacement, &cfg).unwrap();
    for _ in 0..50 {
        if s.ok("status").contains("reload_error=false") {
            break;
        }
        sleep(Duration::from_millis(10));
    }
    assert!(s.ok("status").contains("keyboard=true mouse=true"));
    assert!(!s.request("toggle cursor").status.success());
    for bad in [
        defaults.replace("history_rows = 3", "history_rows = 0"),
        defaults.replace("ripples = true", "ripples = 3"),
        defaults.replace("idle_timeout = 1000", "idle_timeout = 0"),
        defaults.replace("fade_duration = 200", "fade_duration = 5001"),
        defaults.replace("always", "sometimes"),
        defaults.replace("effect_duration = 350", "effect_duration = 0"),
        defaults.replace("hold_opacity = 0.19", "hold_opacity = inf"),
        defaults.replace("glow_intensity = 1.0", "glow_intensity = nan"),
        defaults.replace("ripple_thickness = 3", "ripple_thickness = -1"),
        defaults.replace("ripple_expansion = 1.53", "ripple_expansion = 3"),
        defaults.replace("positive", "invalid"),
        defaults.replace("size = 120", "size = 121"),
        defaults.replace("thickness = 4", "thickness = 0"),
        defaults.replace("opacity = 1.0", "opacity = nan"),
        defaults.replace("primary", "#123"),
        defaults.replace("circle", "star"),
        defaults.replace("\"ripple\"", "\"bounce\""),
        defaults.replace("bottom-right", "outside"),
        defaults.replace("active", "cursor"),
        defaults.replace("active", ""),
        defaults.replace("shortcut", "invalid"),
        defaults.replace("hybrid", "unknown"),
        defaults.replace("aurora", "../other"),
    ] {
        fs::write(&cfg, bad).unwrap();
        assert!(!s.request("reload").status.success());
    }
    let theme = cfg.parent().unwrap().join("themes/ocean.toml");
    let valid = "base = \"frost\"\n[colors]\nprimary = \"#005588\"";
    fs::write(&theme, valid).unwrap();
    fs::write(&cfg, defaults.replace("aurora", "ocean")).unwrap();
    s.ok("reload");
    for (file, flag) in [
        (
            r#"base = "frost"
[colors]
primary = "primary""#,
            "reload_error=true",
        ),
        (valid, "reload_error=false"),
    ] {
        fs::write(&replacement, file).unwrap();
        fs::rename(&replacement, &theme).unwrap();
        for _ in 0..50 {
            if s.ok("status").contains(flag) {
                break;
            }
            sleep(Duration::from_millis(10));
        }
        assert!(s.ok("status").contains(flag));
    }
    let mut child = s.child.take().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(socket.exists());
    fs::write(&cfg, defaults).unwrap();
    s.start();
    s.ok("stop");
    assert!(s.child.take().unwrap().wait().unwrap().success());
    assert!(!socket.exists());
}

#[test]
fn tray_round_trip_on_private_bus() {
    use dbus::{
        arg::{PropMap, RefArg, Variant},
        blocking::{stdintf::org_freedesktop_dbus::Properties, Connection},
        channel::Channel,
    };
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
        time::Instant,
    };

    struct PrivateBus(Child);
    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    const MENU: &str = "com.canonical.dbusmenu";
    let root = std::env::temp_dir().join(format!("hudv-tray-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut session = Session { root, child: None };
    let mut bus = PrivateBus(
        Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .env("XDG_RUNTIME_DIR", &session.root)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut addr = String::new();
    BufReader::new(bus.0.stdout.take().unwrap())
        .read_line(&mut addr)
        .unwrap();
    let mut ch = Channel::open_private(addr.trim()).unwrap();
    ch.register().unwrap();
    let conn = Connection::from(ch);
    let register = || {
        conn.request_name(WATCHER, false, false, true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let msg = conn
                .channel()
                .blocking_pop_message(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
                .expect("missing registration");
            if msg.member().as_deref() == Some("RegisterStatusNotifierItem") {
                assert_eq!(msg.read1::<String>().unwrap(), "/StatusNotifierItem");
                break msg.sender().unwrap().to_string();
            }
        }
    };
    session.child = Some(
        session
            .cmd()
            .env("DBUS_SESSION_BUS_ADDRESS", addr.trim())
            .arg("daemon")
            .spawn()
            .unwrap(),
    );
    let id = register();
    let timeout = Duration::from_secs(2);
    conn.request_name("org.freedesktop.Notifications", false, false, true)
        .unwrap();
    let mut duplicate = session
        .cmd()
        .env("DBUS_SESSION_BUS_ADDRESS", addr.trim())
        .arg("daemon")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + timeout;
    loop {
        let msg = conn
            .channel()
            .blocking_pop_message(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
            .expect("missing notification");
        if msg.member().as_deref() == Some("Notify") {
            let mut fields = msg.iter_init();
            let app: String = fields.read().unwrap();
            assert_eq!(app, "HUD Visualizer");
            let _: u32 = fields.read().unwrap();
            let _: String = fields.read().unwrap();
            let _: String = fields.read().unwrap();
            let body: String = fields.read().unwrap();
            assert!(body.starts_with("Preview is already running"));
            conn.channel()
                .send(msg.method_return().append1(1u32))
                .unwrap();
            conn.channel().flush();
            break;
        }
    }
    assert!(duplicate.wait().unwrap().success());
    let item = conn.with_proxy(&id, "/StatusNotifierItem", timeout);
    let menu = conn.with_proxy(&id, "/Menu", timeout);
    let title = || {
        item.get::<String>("org.kde.StatusNotifierItem", "Title")
            .unwrap()
    };
    assert!(title().contains("Preview"));
    let pixmap: Vec<(i32, i32, Vec<u8>)> = item
        .get("org.kde.StatusNotifierItem", "IconPixmap")
        .unwrap();
    assert_eq!(pixmap[0].2.len(), 32 * 32 * 4);
    type Layout = (i32, PropMap, Vec<Variant<Box<dyn RefArg>>>);
    let (_, root): (u32, Layout) = menu
        .method_call(MENU, "GetLayout", (0i32, -1i32, Vec::<String>::new()))
        .unwrap();
    assert!(!root.2.is_empty());
    let click = |id: i32| {
        menu.method_call::<(), _, _, _>(MENU, "Event", (id, "clicked", Variant(0i32), 0u32))
    };
    assert!(click(5).is_err());
    assert!(click(999).is_err());
    click(4).unwrap();
    assert!(session.ok("status").contains("mouse=false"));
    click(51).unwrap();
    assert!(session.ok("status").contains("paused=true"));
    let wait_for = |condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + timeout;
        while !condition() {
            assert!(Instant::now() < deadline);
            sleep(Duration::from_millis(10));
        }
    };
    wait_for(&|| title().contains("Paused"));
    session.ok("resume");
    for id in [12, 23, 32, 42] {
        click(id).unwrap();
    }
    session.ok("reload");
    for id in [12, 23, 32, 42] {
        wait_for(&|| {
            let (v,): (Variant<Box<dyn RefArg>>,) = menu
                .method_call(MENU, "GetProperty", (id, "toggle-state"))
                .unwrap();
            v.0.as_i64() == Some(1)
        });
    }
    assert!(session.ok("status").contains("capture=false"));
    conn.release_name(WATCHER).unwrap();
    assert_eq!(register(), id);
    let file = session.root.join("config/hud-visualizer/config.toml");
    let defaults = include_str!("../config/default.toml");
    fs::write(
        &file,
        defaults.replace("[tray]\nenabled = true", "[tray]\nenabled = false"),
    )
    .unwrap();
    session.ok("reload");
    wait_for(&|| {
        item.get::<String>("org.kde.StatusNotifierItem", "Title")
            .is_err()
    });
    fs::write(file, defaults).unwrap();
    session.ok("reload");
    assert_ne!(register(), id);
    session.ok("stop");
    assert!(session.child.take().unwrap().wait().unwrap().success());
}

#[test]
fn desktop_launchers_distinguish_activity_from_preview() {
    for (desktop, name, exec) in [
        (
            include_str!("../packaging/hud-visualizer.desktop"),
            "HUD Visualizer",
            "hudv daemon --activity",
        ),
        (
            include_str!("../packaging/hud-visualizer-preview.desktop"),
            "HUD Visualizer Preview",
            "hudv daemon",
        ),
    ] {
        let commands: Vec<_> = desktop
            .lines()
            .filter_map(|line| line.strip_prefix("Exec="))
            .collect();
        assert_eq!(commands, [exec]);
        assert!(desktop.lines().any(|line| line == format!("Name={name}")));
        assert!(desktop.lines().any(|line| line == "Icon=hud-visualizer"));
    }
    assert!(include_str!("../packaging/hud-visualizer.svg").contains("<svg"));
}
