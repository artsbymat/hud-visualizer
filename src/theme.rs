use crate::Result;
use serde::Deserialize;
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

const ROLES: [&str; 8] = [
    "primary",
    "secondary",
    "positive",
    "accent",
    "danger",
    "info",
    "neutral",
    "muted",
];
type Overrides = BTreeMap<String, String>;

fn default_name() -> String {
    "aurora".to_owned()
}
impl Default for Theme {
    fn default() -> Self {
        Self {
            name: default_name(),
            colors: Overrides::default(),
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    #[serde(default = "default_name")]
    pub name: String,
    #[serde(default)]
    colors: Overrides,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Custom {
    base: Palette,
    colors: Overrides,
}

fn resolve(index: usize, base: &[u32; 8], colors: &Overrides, visited: u8) -> Result<u32> {
    if visited & (1 << index) != 0 {
        return Err("cyclic theme color alias".into());
    }
    let Some(value) = colors.get(ROLES[index]) else {
        return Ok(base[index]);
    };
    if let Some(hex) = value.strip_prefix('#') {
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(u32::from_str_radix(hex, 16)?);
        }
    }
    let other = ROLES
        .iter()
        .position(|&name| name == value)
        .ok_or("invalid theme color")?;
    resolve(other, base, colors, visited | (1 << index))
}
impl Theme {
    pub fn resolve(&self, dir: &Path) -> Result<Colors> {
        let (palette, mut colors) = match self.name.as_str() {
            "aurora" => (Palette::Aurora, Overrides::new()),
            "monochrome" => (Palette::Monochrome, Overrides::new()),
            "midnight" => (Palette::Midnight, Overrides::new()),
            "frost" => (Palette::Frost, Overrides::new()),
            name => {
                if name.is_empty()
                    || name.len() > 64
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    return Err("invalid theme name".into());
                }
                let path = dir.join("themes").join(format!("{name}.toml"));
                let mut text = String::new();
                File::open(path)?.take(16385).read_to_string(&mut text)?;
                if text.len() > 16384 {
                    return Err("theme too large".into());
                }
                let custom: Custom = toml::from_str(&text).map_err(|_| "invalid custom theme")?;
                (custom.base, custom.colors)
            }
        };
        colors.extend(self.colors.clone());
        if colors.keys().any(|key| !ROLES.contains(&key.as_str())) {
            return Err("unknown theme role".into());
        }
        let base = palette.values();
        let mut values = base;
        for (index, value) in values.iter_mut().enumerate() {
            *value = resolve(index, &base, &colors, 0)?;
        }
        Ok(Colors(values))
    }
}
#[derive(Clone, Copy, Default)]
pub struct Colors(pub [u32; 8]);

impl Colors {
    pub fn resolve_color(self, name: &str) -> Result<u32> {
        if let Some(index) = ROLES.iter().position(|role| *role == name) {
            return Ok(self.0[index]);
        }
        let hex = name
            .strip_prefix('#')
            .filter(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or("invalid cursor color")?;
        Ok(u32::from_str_radix(hex, 16)?)
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Palette {
    #[default]
    Aurora,
    Monochrome,
    Midnight,
    Frost,
}
impl Palette {
    pub fn values(self) -> [u32; 8] {
        match self {
            Self::Aurora => [
                0x60a5fa, 0xa78bfa, 0x34d399, 0xfbbf24, 0xfb7185, 0x22d3ee, 0xe2e8f0, 0x334155,
            ],
            Self::Monochrome => [
                0xeeeeee, 0xdadada, 0xcccccc, 0xbbbbbb, 0xffffff, 0xdddddd, 0xf5f5f5, 0x404040,
            ],
            Self::Midnight => [
                0x679bd8, 0x9784ce, 0x55b99c, 0xd5a958, 0xdb788f, 0x52b8ce, 0xcbd5e1, 0x293548,
            ],
            Self::Frost => [
                0x93c5fd, 0xc4b5fd, 0xa7f3d0, 0xfde68a, 0xfda4af, 0xa5f3fc, 0xf1f5f9, 0x64748b,
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overrides_are_resolved_as_a_unit() {
        let mut theme = Theme::default();
        theme.colors.insert("primary".into(), "secondary".into());
        theme.colors.insert("secondary".into(), "#abcdef".into());
        assert_eq!(theme.resolve(Path::new(".")).unwrap().0[0], 0xabcdef);
        for bad in ["primary", "#gggggg", "#fff", "bogus"] {
            theme.colors.insert("secondary".into(), bad.into());
            assert!(theme.resolve(Path::new(".")).is_err())
        }
        theme.name = "../other".into();
        assert!(theme.resolve(Path::new(".")).is_err())
    }
}
