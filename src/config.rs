use crate::{
    activity, cursor,
    position::Hud,
    session::Privacy,
    theme::{Colors, Theme},
    Result,
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::{self, Read},
    path::PathBuf,
};

const DEFAULT: &str = include_str!("../config/default.toml");
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    Tutorial,
    Presentation,
    Minimal,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Keyboard {
    #[serde(default)]
    pub mode: activity::Mode,
    #[serde(default)]
    pub labels: crate::layout::Labels,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default = "default_rows")]
    pub history_rows: usize,
}
fn default_enabled() -> bool {
    true
}
fn default_rows() -> usize {
    3
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    pub enabled: bool,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tray {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}
impl Default for Tray {
    fn default() -> Self {
        Self { enabled: true }
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    pub display_duration: u64,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub version: u8,
    pub profile: Profile,
    pub keyboard: Keyboard,
    pub mouse: Module,
    #[serde(default)]
    pub tray: Tray,
    #[serde(default)]
    pub cursor: cursor::Settings,
    pub animation: Animation,
    #[serde(default, skip_serializing)]
    pub privacy: Privacy,
    #[serde(default, skip_serializing)]
    pub theme: Theme,
    #[serde(skip)]
    pub colors: Colors,
    #[serde(default)]
    pub hud: Hud,
}
pub fn config_dir() -> Result<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("missing config directory")?;
    Ok(base.join("hud-visualizer"))
}
pub fn load() -> Result<Settings> {
    let mut text = String::new();
    match File::open(config_dir()?.join("config.toml")) {
        Ok(file) => {
            file.take(65537).read_to_string(&mut text)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => text.push_str(DEFAULT),
        Err(e) => return Err(e.into()),
    }
    if text.len() > 65536 {
        return Err("configuration too large".into());
    }
    let mut cfg: Settings = toml::from_str(&text).map_err(|e| diagnostic(&text, e))?;
    if cfg.version != 1 || !(100..=10000).contains(&cfg.animation.display_duration) {
        return Err(
            "version must be 1 and animation.display_duration must be 100..10000 ms".into(),
        );
    }
    if !(1..=3).contains(&cfg.keyboard.history_rows) {
        return Err("keyboard.history_rows must be 1..3".into());
    }
    if cfg.hud.monitor.is_empty()
        || cfg.hud.monitor.len() > 128
        || cfg.hud.monitor == "cursor"
        || cfg.hud.monitor.chars().any(char::is_whitespace)
        || cfg.hud.margin_x > 4096
        || cfg.hud.margin_y > 4096
    {
        return Err("invalid hud.monitor or margins (expected 0..4096)".into());
    }
    cfg.colors = cfg.theme.resolve(&config_dir()?)?;
    cfg.cursor.validate(cfg.colors)?;
    cfg.privacy.validate()?;
    Ok(cfg)
}

fn diagnostic(text: &str, error: toml::de::Error) -> String {
    let Some(span) = error.span() else {
        return "invalid configuration".into();
    };
    let prefix = &text[..text.floor_char_boundary(span.start.min(text.len()))];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count()
        + 1;
    let key = text
        .lines()
        .nth(line - 1)
        .and_then(|s| s.split_once('='))
        .map(|(k, _)| k.trim());
    let reason = match key {
        Some("shape") => "cursor.shape expects circle, squircle or rhombus",
        Some("visibility") => "cursor.visibility expects always, movement or click",
        Some("effect") => "cursor.effect expects ripple, pulse, flash or none",
        Some("mode") => "keyboard.mode expects shortcut, keyboard or history",
        Some("labels") => "keyboard.labels expects text, symbol or hybrid",
        Some("enabled" | "ripples" | "gestures" | "hold" | "glow" | "allow_plain_keys") => {
            "expected a boolean"
        }
        Some("idle_timeout" | "fade_duration" | "effect_duration" | "display_duration") => {
            "expected non-negative integer milliseconds"
        }
        _ => "check field name, type and TOML syntax",
    };
    format!("invalid configuration at line {line}, column {col}: {reason}")
}

pub fn command(action: &str) -> Result<()> {
    match action {
        "default" => print!("{DEFAULT}"),
        "path" => println!("{}", config_dir()?.join("config.toml").display()),
        "check" => {
            load()?;
            println!("configuration valid");
        }
        "show" => {
            let cfg = load()?;
            let mut summary = serde_json::to_value(&cfg)?;
            summary["privacy"] = serde_json::json!({"allow_plain_keys":cfg.privacy.allow_plain_keys,"excluded_app_count":cfg.privacy.excluded_apps.len()});
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        _ => return Err("usage: hudv config check|path|default|show".into()),
    }
    Ok(())
}
