use super::{Effect, Profile, Shape, State, Visibility, MENU, MENU_PATH};
use crate::Result;
use dbus::{
    arg::{PropMap, RefArg, Variant},
    channel::Channel,
    Message, MethodErr,
};
use dbus_crossroads::Crossroads;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

type Value = Variant<Box<dyn RefArg>>;
type Layout = (i32, PropMap, Vec<Value>);
type Event = (i32, String, Value, u32);

struct Row {
    id: i32,
    parent: i32,
    label: &'static str,
    command: &'static str,
    checked: Option<bool>,
    enabled: bool,
}

fn row(id: i32, label: &'static str, command: &'static str) -> Row {
    Row {
        id,
        parent: 0,
        label,
        command,
        checked: None,
        enabled: true,
    }
}
impl Row {
    fn check(mut self, parent: i32, checked: bool) -> Self {
        self.parent = parent;
        self.checked = Some(checked);
        self
    }
    fn properties(&self, keys: &[String]) -> PropMap {
        let mut p = PropMap::new();
        let mut put = |key: &str, value: Box<dyn RefArg>| {
            if keys.is_empty() || keys.iter().any(|k| k == key) {
                p.insert(key.to_owned(), Variant(value));
            }
        };
        if self.id != 0 && self.label.is_empty() {
            put("type", Box::new("separator".to_owned()));
            return p;
        }
        put("label", Box::new(self.label.to_owned()));
        put("enabled", Box::new(self.enabled));
        put("visible", Box::new(true));
        if matches!(self.id, 0 | 10 | 20 | 30 | 40) {
            put("children-display", Box::new("submenu".to_owned()));
        }
        if let Some(checked) = self.checked {
            put(
                "toggle-type",
                Box::new(if self.parent == 0 {
                    "checkmark".to_owned()
                } else {
                    "radio".to_owned()
                }),
            );
            put("toggle-state", Box::new(i32::from(checked)));
        }
        p
    }
}

fn rows(s: State) -> Vec<Row> {
    let mut rows = vec![
        row(0, "", ""),
        Row {
            enabled: false,
            ..row(1, s.status().0, "")
        },
        row(2, "", ""),
        row(3, "Keyboard", "toggle keyboard").check(0, s.keyboard),
        row(4, "Mouse", "toggle mouse").check(0, s.mouse),
        Row {
            enabled: s.live,
            ..row(5, "Cursor", "toggle cursor").check(0, s.cursor)
        },
    ];
    if s.live {
        rows.push(Row {
            enabled: !s.paused && !s.suppressed,
            ..row(55, "Spotlight", "toggle spotlight").check(0, s.spotlight)
        });
    }
    if !s.live {
        rows.push(Row {
            enabled: !s.paused && (s.keyboard || s.mouse),
            ..row(6, "Preview HUD", "preview")
        });
        rows.push(Row {
            enabled: !s.paused,
            ..row(7, "Preview Cursor", "preview cursor")
        });
    }
    rows.extend([
        row(8, "", ""),
        row(10, "Cursor Visibility", ""),
        row(11, "Always", "cursor visibility always").check(10, s.visibility == Visibility::Always),
        row(12, "Movement", "cursor visibility movement")
            .check(10, s.visibility == Visibility::Movement),
        row(13, "Click", "cursor visibility click").check(10, s.visibility == Visibility::Click),
        row(20, "Cursor Shape", ""),
        row(21, "Circle", "cursor shape circle").check(20, s.shape == Shape::Circle),
        row(22, "Squircle", "cursor shape squircle").check(20, s.shape == Shape::Squircle),
        row(23, "Rhombus", "cursor shape rhombus").check(20, s.shape == Shape::Rhombus),
        row(30, "Click Effect", ""),
        row(31, "Ripple", "cursor effect ripple").check(30, s.effect == Effect::Ripple),
        row(32, "Pulse", "cursor effect pulse").check(30, s.effect == Effect::Pulse),
        row(33, "Flash", "cursor effect flash").check(30, s.effect == Effect::Flash),
        row(34, "None", "cursor effect none").check(30, s.effect == Effect::None),
        row(40, "Profile", ""),
        row(41, "Tutorial", "profile tutorial").check(40, s.profile == Profile::Tutorial),
        row(42, "Presentation", "profile presentation")
            .check(40, s.profile == Profile::Presentation),
        row(43, "Minimal", "profile minimal").check(40, s.profile == Profile::Minimal),
        row(50, "", ""),
        if s.paused {
            row(51, "Resume", "resume")
        } else {
            row(51, "Pause", "pause")
        },
        row(52, "Reload Configuration", "reload"),
        row(53, "Open Configuration", "open"),
        row(54, "Quit", "stop"),
    ]);
    rows
}

struct Menu {
    revision: u32,
    rows: Vec<Row>,
    socket: PathBuf,
    opener: Option<std::thread::JoinHandle<()>>,
}
impl Menu {
    fn find(&self, id: i32) -> std::result::Result<&Row, MethodErr> {
        self.rows
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| MethodErr::failed("Unknown menu item"))
    }
    fn layout(&self, row: &Row, depth: i32, keys: &[String]) -> Layout {
        let mut children = Vec::new();
        if depth != 0 {
            for child in self.rows.iter().filter(|r| r.id != 0 && r.parent == row.id) {
                children.push(Variant(
                    Box::new(self.layout(child, depth.saturating_sub(1), keys)) as Box<dyn RefArg>,
                ));
            }
        }
        (row.id, row.properties(keys), children)
    }
    fn event(&mut self, id: i32, kind: &str) -> std::result::Result<(), MethodErr> {
        if kind != "clicked" {
            return Ok(());
        }
        let r = self.find(id)?;
        if !r.enabled || r.command.is_empty() {
            return Err(MethodErr::failed("Unavailable action"));
        }
        if r.command == "open" {
            if self
                .opener
                .as_ref()
                .is_none_or(|worker| worker.is_finished())
            {
                self.opener = Some(
                    std::thread::Builder::new()
                        .name("hudv-open".into())
                        .spawn(|| {
                            if open_config().is_err() {
                                eprintln!("cannot open configuration, check xdg-open");
                            }
                        })
                        .map_err(|_| MethodErr::failed("Cannot open configuration"))?,
                );
            }
        } else {
            crate::daemon::request(&self.socket, r.command)
                .map_err(|_| MethodErr::failed("HUD command failed"))?;
        }
        Ok(())
    }
}

fn open_config() -> Result<()> {
    let dir = crate::config::config_dir()?.canonicalize()?;
    let file = dir.join("config.toml");
    let path = if file.is_file() { file } else { dir };
    if !Command::new("xdg-open").arg(path).status()?.success() {
        return Err("xdg-open failed".into());
    }
    Ok(())
}

pub(super) fn install(cr: &mut Crossroads, path: &Path, state: State) {
    let token = cr.register(MENU, |b| {
        b.property("Version").get(|_, _: &mut Menu| Ok(3u32));
        b.property("TextDirection").get(|_, _| Ok("ltr".to_owned()));
        b.property("Status").get(|_, _| Ok("normal".to_owned()));
        b.property("IconThemePath")
            .get(|_, _| Ok(Vec::<String>::new()));
        b.signal::<(u32, i32), _>("LayoutUpdated", ("revision", "parent"));
        b.method(
            "GetLayout",
            ("parentId", "recursionDepth", "propertyNames"),
            ("revision", "layout"),
            |_, m, (id, depth, keys): (i32, i32, Vec<String>)| {
                Ok((m.revision, m.layout(m.find(id)?, depth, &keys)))
            },
        );
        b.method(
            "GetGroupProperties",
            ("ids", "propertyNames"),
            ("properties",),
            |_, m, (ids, keys): (Vec<i32>, Vec<String>)| {
                Ok((m
                    .rows
                    .iter()
                    .filter(|r| ids.is_empty() || ids.contains(&r.id))
                    .map(|r| (r.id, r.properties(&keys)))
                    .collect::<Vec<_>>(),))
            },
        );
        b.method(
            "GetProperty",
            ("id", "name"),
            ("value",),
            |_, m, (id, name): (i32, String)| {
                let value = m
                    .find(id)?
                    .properties(&[])
                    .remove(&name)
                    .ok_or_else(|| MethodErr::failed("Unknown property"))?;
                Ok((value,))
            },
        );
        b.method(
            "Event",
            ("id", "eventId", "data", "timestamp"),
            (),
            |_, m, (id, kind, _, _): Event| m.event(id, &kind),
        );
        b.method(
            "EventGroup",
            ("events",),
            ("idErrors",),
            |_, m, (events,): (Vec<Event>,)| {
                if events.len() > 64 {
                    return Err(MethodErr::failed("Too many menu events"));
                }
                let mut errors = Vec::new();
                for (id, kind, _, _) in events {
                    if m.event(id, &kind).is_err() {
                        errors.push(id);
                    }
                }
                Ok((errors,))
            },
        );
        b.method(
            "AboutToShow",
            ("id",),
            ("needUpdate",),
            |_, _, _: (i32,)| Ok((false,)),
        );
        b.method(
            "AboutToShowGroup",
            ("ids",),
            ("updatesNeeded", "idErrors"),
            |_, _, _: (Vec<i32>,)| Ok((Vec::<i32>::new(), Vec::<i32>::new())),
        );
    });
    cr.insert(
        MENU_PATH,
        &[token],
        Menu {
            revision: 1,
            rows: rows(state),
            socket: path.to_owned(),
            opener: None,
        },
    );
}
pub(super) fn update(cr: &mut Crossroads, bus: &Channel, state: State) -> Result<()> {
    let m = cr
        .data_mut::<Menu>(&MENU_PATH.into())
        .ok_or("missing menu")?;
    m.revision = m.revision.wrapping_add(1);
    m.rows = rows(state);
    bus.send(Message::new_signal(MENU_PATH, MENU, "LayoutUpdated")?.append2(m.revision, 0i32))
        .map_err(|_| "menu signal failed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active() -> State {
        State {
            live: true,
            paused: false,
            suppressed: false,
            error: false,
            keyboard: true,
            mouse: false,
            cursor: true,
            spotlight: false,
            profile: Profile::Tutorial,
            visibility: Visibility::Movement,
            shape: Shape::Squircle,
            effect: Effect::Flash,
        }
    }

    #[test]
    fn live_menu_has_one_selection_per_group_and_no_preview_commands() {
        let rows = rows(active());
        assert!(rows.iter().all(|r| !r.command.starts_with("preview")));
        assert!(rows
            .iter()
            .any(|r| r.command == "toggle cursor" && r.enabled && r.checked == Some(true)));
        assert!(rows
            .iter()
            .any(|r| r.command == "toggle spotlight" && r.enabled && r.checked == Some(false)));
        for id in [10, 20, 30, 40] {
            assert_eq!(
                rows.iter()
                    .filter(|r| r.parent == id && r.checked == Some(true))
                    .count(),
                1
            );
        }
    }
    #[test]
    fn privacy_and_pause_override_the_activity_indicator() {
        let mut s = active();
        let icon = s.icon();
        s.error = true;
        assert_ne!(s.icon(), icon);
        s.suppressed = true;
        assert_eq!(s.status().0, "Privacy suppressed");
        s.paused = true;
        assert_eq!(s.status().0, "Paused");
        assert!(rows(s).iter().any(|r| r.command == "resume"));
    }
}
