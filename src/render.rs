use crate::{activity::Face, Result};
use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};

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
fn rounded(x: i32, y: i32, w: i32, h: i32, r: i32) -> bool {
    let dx = x - x.clamp(r, w - 1 - r);
    let dy = y - y.clamp(r, h - 1 - r);
    dx * dx + dy * dy <= r * r
}
const PRIMARY: u32 = 0x60a5fa;
const SECONDARY: u32 = 0xa78bfa;
const POSITIVE: u32 = 0x34d399;
const ACCENT: u32 = 0xfbbf24;
fn style(f: Face) -> (&'static str, u32) {
    match f {
        Face::Ctrl => ("Ctrl", PRIMARY),
        Face::Super => ("Super", SECONDARY),
        Face::Shift => ("Shift", POSITIVE),
        Face::Alt => ("Alt", ACCENT),
        Face::Key(k) => (k, 0xe2e8f0),
        Face::Mouse(i) => [
            ("LMB", PRIMARY),
            ("RMB", SECONDARY),
            ("MMB", POSITIVE),
            ("Back", 0xfb7185),
            ("Fwd", 0x22d3ee),
        ][i],
        Face::Scroll(direction) => (direction, ACCENT),
    }
}
pub fn draw(font: &FontVec, faces: &[Face]) -> Image {
    let height = 96;
    let width = 24 + 72 * faces.len() as i32;
    let mut pixels = vec![0u32; (height * width) as usize];
    for y in 0..height {
        for x in 0..width {
            if rounded(x, y, width, height, 18) {
                pixels[(y * width + x) as usize] = 0xbf15151b
            }
        }
    }
    for (index, face) in faces.iter().enumerate() {
        let (label, color) = style(*face);
        let x0 = 18 + index as i32 * 72;
        for y in 0..60 {
            for x in 0..60 {
                if rounded(x, y, 60, 60, 9) {
                    let shade = if rounded(x, y, 60, 54, 9) {
                        1.0 - y as f32 * 0.002
                    } else {
                        0.57
                    };
                    let channel =
                        |shift: u32| ((((color >> shift) & 255) as f32 * shade) as u32) << shift;
                    pixels[((y + 18) * width + x + x0) as usize] =
                        0xff000000 | channel(16) | channel(8) | channel(0);
                }
            }
        }
        let scale = PxScale::from(if label.len() > 4 { 14.0 } else { 18.0 });
        let scaled = font.as_scaled(scale);
        let len: f32 = label
            .chars()
            .map(|c| scaled.h_advance(font.glyph_id(c)))
            .sum();
        let mut pen = x0 as f32 + 30. - len / 2.;
        for c in label.chars() {
            let id = font.glyph_id(c);
            let glyph = id.with_scale_and_position(
                scale,
                point(pen, 45. + (scaled.ascent() + scaled.descent()) / 2.),
            );
            pen += scaled.h_advance(id);
            if let Some(outline) = font.outline_glyph(glyph) {
                let origin = outline.px_bounds().min;
                outline.draw(|x, y, a| {
                    let x = origin.x as i32 + x as i32;
                    let y = origin.y as i32 + y as i32;
                    if x < 0 || y < 0 || x >= width || y >= height {
                        return;
                    }
                    let p = &mut pixels[(y * width + x) as usize];
                    let blend = |shift: u32| {
                        ((((*p >> shift) & 255) as f32 * (1. - a) + 15. * a) as u32) << shift
                    };
                    *p = 0xff000000 | blend(16) | blend(8) | blend(0);
                });
            }
        }
    }
    Image {
        width,
        height,
        bytes: pixels.into_iter().flat_map(u32::to_ne_bytes).collect(),
    }
}
