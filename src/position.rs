use serde::Deserialize;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

#[derive(Default, Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Position {
    TopLeft,
    TopCenter,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    BottomCenter,
    #[default]
    BottomRight,
}
#[derive(Deserialize, Clone, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hud {
    #[serde(skip_serializing)]
    pub monitor: String,
    pub position: Position,
    pub margin_x: u16,
    pub margin_y: u16,
}
impl Default for Hud {
    fn default() -> Self {
        Self {
            monitor: "active".into(),
            position: Position::default(),
            margin_x: 32,
            margin_y: 32,
        }
    }
}
impl Position {
    pub fn anchor(self) -> Anchor {
        use Position::*;
        match self {
            TopLeft => Anchor::Top | Anchor::Left,
            TopCenter => Anchor::Top,
            TopRight => Anchor::Top | Anchor::Right,
            Left => Anchor::Left,
            Center => Anchor::empty(),
            Right => Anchor::Right,
            BottomLeft => Anchor::Bottom | Anchor::Left,
            BottomCenter => Anchor::Bottom,
            BottomRight => Anchor::Bottom | Anchor::Right,
        }
    }
    pub fn row(self, index: usize, count: usize) -> usize {
        if self.anchor().contains(Anchor::Top) {
            count - index - 1
        } else {
            index
        }
    }
    pub fn offset(self, extra: i32) -> i32 {
        let anchor = self.anchor();
        if anchor.contains(Anchor::Left) {
            0
        } else if anchor.contains(Anchor::Right) {
            extra
        } else {
            extra / 2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_positions_preserve_anchor_alignment() {
        let mut anchors = std::collections::HashSet::new();
        for (i, name) in [
            "top-left",
            "top-center",
            "top-right",
            "left",
            "center",
            "right",
            "bottom-left",
            "bottom-center",
            "bottom-right",
        ]
        .iter()
        .enumerate()
        {
            let hud: Hud = toml::from_str(&format!("position = '{name}'")).unwrap();
            assert!(anchors.insert(hud.position.anchor().bits()));
            assert_eq!(hud.position.offset(102), [0, 51, 102][i % 3]);
            assert_eq!(hud.position.row(2, 3), if i < 3 { 0 } else { 2 });
        }
    }
}
