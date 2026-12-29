use evdev::KeyCode as K;
use serde::Deserialize;
use xkbcommon::xkb::{self, keysyms as sym};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LetterModifiers {
    pub shift: bool,
    pub caps: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Modifier {
    Ctrl,
    Super,
    Shift,
    Alt,
    Level,
}

#[derive(Deserialize)]
pub struct Devices {
    keyboards: Vec<Keyboard>,
}
#[derive(Deserialize, Default, PartialEq)]
#[serde(default)]
struct Keyboard {
    main: bool,
    layout: String,
    variant: String,
    model: String,
    options: String,
    active_layout_index: Option<u32>,
    active_keymap: String,
}

#[derive(Default, Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Labels {
    Text,
    Symbol,
    #[default]
    Hybrid,
}

#[derive(Default)]
pub struct Layout {
    pub labels: Labels,
    source: Option<Keyboard>,
    states: Option<[xkb::State; 4]>,
}

impl Keyboard {
    fn compile(&self) -> Option<[xkb::State; 4]> {
        if self.layout.is_empty()
            || [&self.layout, &self.variant, &self.model, &self.options]
                .iter()
                .any(|s| s.len() > 512 || s.contains('\0'))
        {
            return None;
        }
        let mut ctx = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        ctx.set_log_level(xkb::LogLevel::Critical);
        let map = xkb::Keymap::new_from_names(
            &ctx,
            "",
            &self.model,
            &self.layout,
            &self.variant,
            Some(self.options.clone()),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        let group = self.active_layout_index.or_else(|| {
            (0..map.num_layouts()).find(|&g| map.layout_get_name(g) == self.active_keymap)
        })?;
        if group >= map.num_layouts() {
            return None;
        }
        let shift = 1u32.checked_shl(map.mod_get_index(xkb::MOD_NAME_SHIFT))?;
        let caps = 1u32.checked_shl(map.mod_get_index(xkb::MOD_NAME_CAPS))?;
        Some(
            [(0, 0), (shift, 0), (0, caps), (shift, caps)].map(|(mask, locked)| {
                let mut state = xkb::State::new(&map);
                state.update_mask(mask, 0, locked, 0, 0, group);
                state
            }),
        )
    }
}
impl Layout {
    pub fn preview() -> Self {
        let mut layout = Self::default();
        layout.refresh(Some(Devices {
            keyboards: vec![Keyboard {
                main: true,
                layout: "us".into(),
                active_layout_index: Some(0),
                ..Default::default()
            }],
        }));
        layout
    }
    pub fn refresh(&mut self, devices: Option<Devices>) {
        let source = devices.and_then(|d| d.keyboards.into_iter().find(|k| k.main));
        if source != self.source {
            self.states = source.as_ref().and_then(Keyboard::compile);
            self.source = source;
        }
    }
    pub fn mapped(&self) -> bool {
        self.states.is_some()
    }
    pub fn modifier(&self, key: K) -> Option<Modifier> {
        if key.0 >= 256 {
            return None;
        }
        if let Some(states) = &self.states {
            let symbol = states[0].key_get_one_sym(xkb::Keycode::new(u32::from(key.0) + 8));
            return match symbol.raw() {
                sym::KEY_Control_L | sym::KEY_Control_R => Some(Modifier::Ctrl),
                sym::KEY_Super_L | sym::KEY_Super_R => Some(Modifier::Super),
                sym::KEY_Shift_L | sym::KEY_Shift_R => Some(Modifier::Shift),
                sym::KEY_Alt_L => Some(Modifier::Alt),
                sym::KEY_Alt_R
                | sym::KEY_ISO_Level3_Shift
                | sym::KEY_ISO_Level5_Shift
                | sym::KEY_Mode_switch => Some(Modifier::Level),
                _ => None,
            };
        }
        match key {
            K::KEY_LEFTCTRL | K::KEY_RIGHTCTRL => Some(Modifier::Ctrl),
            K::KEY_LEFTMETA | K::KEY_RIGHTMETA => Some(Modifier::Super),
            K::KEY_LEFTSHIFT | K::KEY_RIGHTSHIFT => Some(Modifier::Shift),
            K::KEY_LEFTALT => Some(Modifier::Alt),
            K::KEY_RIGHTALT => Some(Modifier::Level),
            _ => None,
        }
    }
    pub fn toggles_caps(&self, key: K) -> bool {
        self.states.as_ref().is_some_and(|states| {
            states[0]
                .key_get_one_sym(xkb::Keycode::new(u32::from(key.0) + 8))
                .raw()
                == sym::KEY_Caps_Lock
        })
    }
    pub fn legends(&self, code: u16, modifiers: Option<LetterModifiers>) -> (String, Option<char>) {
        if matches!(self.labels, Labels::Symbol) {
            let symbol = match code {
                14 => Some("⌫"),
                15 => Some("⇥"),
                28 | 96 => Some("↵"),
                57 => Some("␣"),
                111 => Some("Del"),
                _ => None,
            };
            if let Some(symbol) = symbol {
                return (symbol.into(), None);
            }
        }
        if matches!(self.labels, Labels::Text) {
            let name = match code {
                103 => Some("Up"),
                105 => Some("Left"),
                106 => Some("Right"),
                108 => Some("Down"),
                _ => None,
            };
            if let Some(name) = name {
                return (name.into(), None);
            }
        }
        match code {
            1 => return ("Esc".into(), None),
            14 => return ("Backspace".into(), None),
            15 => return ("Tab".into(), None),
            28 | 96 => return ("Enter".into(), None),
            57 => return ("Space".into(), None),
            58 => return ("Caps".into(), None),
            69 => return ("Num".into(), None),
            70 => return ("Scroll".into(), None),
            55 => return ("KP *".into(), None),
            98 => return ("KP /".into(), None),
            71..=83 => {
                let key = [
                    "7", "8", "9", "-", "4", "5", "6", "+", "1", "2", "3", "0", ".",
                ][(code - 71) as usize];
                return (format!("KP {key}"), None);
            }
            102 => return ("Home".into(), None),
            104 => return ("PgUp".into(), None),
            107 => return ("End".into(), None),
            109 => return ("PgDn".into(), None),
            110 => return ("Ins".into(), None),
            183..=194 => return (format!("F{}", code - 170), None),
            59..=68 => return (format!("F{}", code - 58), None),
            87 | 88 => return (format!("F{}", code - 76), None),
            103 | 105 | 106 | 108 => {
                return (
                    match code {
                        103 => "↑",
                        105 => "←",
                        106 => "→",
                        _ => "↓",
                    }
                    .into(),
                    None,
                )
            }
            111 => return ("Del".into(), None),
            _ => (),
        }
        if let Some(states) = &self.states {
            // Linux evdev keycodes start eight positions below XKB keycodes.
            let key = xkb::Keycode::new(u32::from(code) + 8);
            let glyph = |state: &xkb::State| {
                char::from_u32(state.key_get_utf32(key))
                    .filter(|c| !c.is_control() && !c.is_whitespace())
            };
            if let Some(base) = glyph(&states[0]) {
                if let Some(modifiers) = modifiers.filter(|_| base.is_alphabetic()) {
                    let index = usize::from(modifiers.shift) + 2 * usize::from(modifiers.caps);
                    if let Some(letter) = glyph(&states[index]) {
                        return (letter.to_string(), None);
                    }
                }
                let label = base.to_uppercase().to_string();
                let shifted = glyph(&states[1]).filter(|c| *c != base && c.to_string() != label);
                return (label, shifted);
            }
        }
        (format!("K{code}"), None)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modifier_remapping() {
        let mut layout = Layout::default();
        layout.refresh(Some(Devices {
            keyboards: vec![Keyboard {
                main: true,
                layout: "us".into(),
                options: "ctrl:swapcaps,lv3:lalt_switch".into(),
                active_layout_index: Some(0),
                ..Default::default()
            }],
        }));
        assert!(!layout.toggles_caps(K::KEY_CAPSLOCK));
        assert!(layout.toggles_caps(K::KEY_LEFTCTRL));
        assert_eq!(layout.modifier(K::KEY_CAPSLOCK), Some(Modifier::Ctrl));
        assert_eq!(layout.modifier(K::KEY_LEFTCTRL), None);
        assert_eq!(layout.modifier(K::KEY_LEFTALT), Some(Modifier::Level));
    }
    #[test]
    fn group_switch_and_fallback() {
        let mut layout = Layout::default();
        let keyboards = |index| {
            Some(Devices {
                keyboards: vec![Keyboard {
                    main: true,
                    layout: "us,de".into(),
                    active_layout_index: Some(index),
                    ..Default::default()
                }],
            })
        };
        layout.refresh(keyboards(0));
        assert_eq!(layout.legends(21, None), ("Y".into(), None));
        assert_eq!(layout.legends(5, None), ("4".into(), Some('$')));
        layout.refresh(keyboards(1));
        assert_eq!(layout.legends(21, None), ("Z".into(), None));
        layout.refresh(keyboards(3));
        assert_eq!(layout.legends(21, None), ("K21".into(), None));
    }
}
