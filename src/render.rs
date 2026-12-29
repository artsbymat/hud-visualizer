use crate::{activity::Face, layout::Layout, motion::Motion, Result};
use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};
use serde::Deserialize;

pub struct Image {
    pub width: i32,
    pub height: i32,
    pub bytes: Vec<u8>,
}
pub fn font() -> Result<FontVec> {
    for path in [
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            return Ok(FontVec::try_from_vec(bytes)?);
        }
    }
    Err("install DejaVu Sans Bold for the activity HUD".into())
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub name: Palette,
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
    fn color(self, face: Face) -> u32 {
        let colors = match self {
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
        };
        colors[match face {
            Face::Ctrl | Face::Mouse(0) => 0,
            Face::Super | Face::Mouse(1) => 1,
            Face::Shift | Face::Mouse(2) => 2,
            Face::Alt | Face::Scroll(_) => 3,
            Face::Key(1 | 111) | Face::Mouse(3) => 4,
            Face::Key(59..=68 | 87 | 88) | Face::Mouse(4) => 5,
            Face::Key(103 | 105 | 106 | 108) => 7,
            _ => 6,
        }]
    }
}
fn width(face: Face) -> i32 {
    match face {
        Face::Key(57) => 150,
        Face::Shift | Face::Key(14 | 15 | 28 | 96) => 90,
        _ => 60,
    }
}
fn blend(a: u32, b: u32, t: f32) -> u32 {
    let channel = |s: u32| {
        (((((a >> s) & 255) as f32 * (1. - t) + ((b >> s) & 255) as f32 * t).round()) as u32) << s
    };
    channel(24) | channel(16) | channel(8) | channel(0)
}
struct Canvas {
    pixels: Vec<u32>,
    w: i32,
}
impl Canvas {
    fn rect(&mut self, [x, y, w, h, r]: [i32; 5], top: u32, bottom: u32) {
        for j in 0..h {
            let color = blend(top, bottom, j as f32 / h as f32);
            for i in 0..w {
                let dx = (2 * i + 1) - (2 * i + 1).clamp(2 * r, 2 * (w - r));
                let dy = (2 * j + 1) - (2 * j + 1).clamp(2 * r, 2 * (h - r));
                let coverage =
                    (r as f32 + 0.5 - ((dx * dx + dy * dy) as f32).sqrt() / 2.).clamp(0., 1.);
                let p = &mut self.pixels[((y + j) * self.w + x + i) as usize];
                *p = blend(*p, color, coverage);
            }
        }
    }
    fn solid(&mut self, rect: [i32; 5], color: u32) {
        self.rect(rect, color, color)
    }
    fn text(&mut self, font: &FontVec, label: &str, [cx, cy, max]: [i32; 3], size: f32, ink: u32) {
        let scaled = font.as_scaled(PxScale::from(size));
        let len: f32 = label
            .chars()
            .map(|c| scaled.h_advance(font.glyph_id(c)))
            .sum();
        let fit = (max as f32 / len.max(1.)).min(1.);
        let scale = PxScale::from(size * fit);
        let scaled = font.as_scaled(scale);
        let mut pen = cx as f32 - len * fit / 2.;
        for c in label.chars() {
            let id = font.glyph_id(c);
            let glyph = id.with_scale_and_position(
                scale,
                point(pen, cy as f32 + (scaled.ascent() + scaled.descent()) / 2.),
            );
            pen += scaled.h_advance(id);
            if let Some(outline) = font.outline_glyph(glyph) {
                let origin = outline.px_bounds().min;
                outline.draw(|x, y, a| {
                    let x = origin.x as i32 + x as i32;
                    let y = origin.y as i32 + y as i32;
                    if x >= 0 && x < self.w && y >= 0 {
                        if let Some(p) = self.pixels.get_mut((y * self.w + x) as usize) {
                            *p = blend(*p, ink, a);
                        }
                    }
                });
            }
        }
    }
    fn mouse(&mut self, x: i32, y: i32, button: usize, ink: u32, fill: u32) {
        self.solid([x - 11, y - 16, 22, 32, 10], ink);
        self.solid([x - 9, y - 14, 18, 28, 8], fill);
        self.solid([x - 10, y - 3, 20, 2, 1], ink);
        self.solid([x - 1, y - 15, 2, 13, 1], ink);
        match button {
            0 => self.solid([x - 9, y - 13, 8, 11, 4], ink),
            1 => self.solid([x + 1, y - 13, 8, 11, 4], ink),
            2 => self.solid([x - 3, y - 13, 6, 10, 3], ink),
            _ => self.solid([x - 16, y + if button == 3 { 2 } else { -8 }, 5, 8, 2], ink),
        }
    }
}
pub fn draw(
    font: &FontVec,
    motion: &Motion,
    layout: &Layout,
    palette: Palette,
    now: std::time::Instant,
) -> Image {
    let frame = &motion.frame;
    let w = 24 + frame.faces.iter().map(|f| width(*f) + 12).sum::<i32>();
    let mut canvas = Canvas {
        pixels: vec![0; w as usize * 96],
        w,
    };
    canvas.solid([0, 0, w, 96, 18], 0xc0353535);
    canvas.solid([2, 2, w - 4, 92, 16], 0xbf151515);
    let mut x = 18;
    for &face in &frame.faces {
        let width = width(face);
        let base = 0xff000000 | palette.color(face);
        let ink = if matches!(face, Face::Key(103 | 105 | 106 | 108)) {
            0xffffffff
        } else {
            0xff10131b
        };
        let y = 18 + motion.travel(face, now);
        let cx = x + width / 2;
        let cy = y + 27;
        canvas.rect(
            [x, y, width, 78 - y, 9],
            base,
            blend(base, 0xff000000, 0.39),
        );
        canvas.rect(
            [x, y, width, 54, 9],
            blend(base, 0xffffffff, 0.36),
            blend(base, 0xff000000, 0.18),
        );
        canvas.rect(
            [x + 1, y + 1, width - 2, 52, 8],
            blend(base, 0xffffffff, 0.15),
            base,
        );
        match face {
            Face::Mouse(i) => canvas.mouse(cx, cy, i, ink, base),
            Face::Scroll(dir) => canvas.text(
                font,
                match dir {
                    "Up" => "↑",
                    "Down" => "↓",
                    "Left" => "←",
                    _ => "→",
                },
                [cx, cy, 38],
                38.,
                ink,
            ),
            Face::Key(code) => {
                let (label, shift) = layout.legends(code);
                if let Some(c) = shift {
                    canvas.text(font, &c.to_string(), [cx, y + 13, 24], 14., ink)
                }
                let size = if label.chars().count() == 1 { 25. } else { 16. };
                canvas.text(
                    font,
                    &label,
                    [cx, cy + if shift.is_some() { 9 } else { 0 }, width - 12],
                    size,
                    ink,
                );
            }
            _ => {
                let (name, symbol) = match face {
                    Face::Ctrl => ("ctrl", "⌃"),
                    Face::Shift => ("shift", "⇧"),
                    Face::Super => ("super", "◆"),
                    _ => ("alt", "⌥"),
                };
                canvas.text(font, symbol, [x + width - 15, y + 14, 21], 19., ink);
                canvas.text(font, name, [x + 27, y + 40, 43], 15., ink);
            }
        }
        x += width + 12;
    }
    if frame.repeats > 1 {
        canvas.solid([w - 49, 5, 44, 17, 8], 0xff10131b);
        canvas.text(
            font,
            &format!("×{}", frame.repeats),
            [w - 27, 13, 38],
            13.,
            0xffffffff,
        );
    }
    let opacity = motion.alpha(now);
    if opacity < 1. {
        for pixel in &mut canvas.pixels {
            *pixel = blend(0, *pixel, opacity);
        }
    }
    Image {
        width: w,
        height: 96,
        bytes: canvas
            .pixels
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::Frame;
    use std::time::{Duration, Instant};
    #[test]
    fn geometry_and_premultiplied_alpha() -> Result<()> {
        let font = font()?;
        let layout = Layout::preview();
        let start = Instant::now();
        let frame = Frame::preview(vec![Face::Super, Face::Shift, Face::Key(5), Face::Key(57)]);
        let motion = Motion::begin(frame, None, start, 1500);
        for palette in [
            Palette::Aurora,
            Palette::Monochrome,
            Palette::Midnight,
            Palette::Frost,
        ] {
            let image = draw(
                &font,
                &motion,
                &layout,
                palette,
                start + Duration::from_millis(60),
            );
            assert_eq!((image.width, image.height), (432, 96));
            assert_eq!(image.bytes.len(), 432 * 96 * 4);
            assert_eq!(&image.bytes[..4], &[0; 4]);
            for pixel in image.bytes.as_chunks::<4>().0 {
                let v = u32::from_ne_bytes(*pixel);
                let alpha = v >> 24;
                assert!(alpha <= 128 && [0, 8, 16].iter().all(|s| (v >> s) & 255 <= alpha));
            }
        }
        Ok(())
    }
    #[test]
    fn mouse_and_wheel_glyphs_are_distinct_without_color() -> Result<()> {
        let font = font()?;
        let layout = Layout::preview();
        let start = Instant::now();
        let mut icons = std::collections::HashSet::new();
        for face in (0..5)
            .map(Face::Mouse)
            .chain(["Up", "Down", "Left", "Right"].map(Face::Scroll))
        {
            let motion = Motion::begin(Frame::preview(vec![face]), None, start, 1500);
            let image = draw(
                &font,
                &motion,
                &layout,
                Palette::Monochrome,
                start + Duration::from_millis(150),
            );
            let ink: Vec<_> = image
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| u32::from_ne_bytes(*p) == 0xff10131b)
                .collect();
            assert!(ink.contains(&true));
            assert!(icons.insert(ink));
        }
        Ok(())
    }
}
