use crate::touchpad::{Direction, Icon};
use crate::{activity::Face, layout::Layout, motion::Motion, Result};
use crate::{position::Position, theme::Colors};
use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Scale(u32);
impl Default for Scale {
    fn default() -> Self {
        Self(120)
    }
}
impl Scale {
    pub fn new(units: u32) -> Self {
        Self(units.clamp(60, 480))
    }
    pub fn px(self, logical: i32) -> i32 {
        (logical * self.0 as i32 + 60) / 120
    }
    fn factor(self) -> f32 {
        self.0 as f32 / 120.
    }
}
pub struct Image {
    pub scale: Scale,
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

impl Colors {
    pub(crate) fn color(self, face: Face) -> u32 {
        self.0[match face {
            Face::Ctrl | Face::Mouse(0) => 0,
            Face::Super | Face::Mouse(1) => 1,
            Face::Shift | Face::Mouse(2) => 2,
            Face::Alt | Face::Scroll(_) | Face::Gesture(_) => 3,
            Face::Key(1 | 111) | Face::Mouse(3) => 4,
            Face::Key(59..=68 | 87 | 88) | Face::Mouse(4) => 5,
            Face::Key(103 | 105 | 106 | 108) => 7,
            _ => 6,
        }]
    }
}
fn foreground(base: u32) -> u32 {
    let channel = |s: u32| {
        let c = ((base >> s) & 255) as f32 / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let l = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
    if l < 0.179 {
        0xffffffff
    } else if l < 0.22 {
        0xff000000
    } else {
        0xff10131b
    }
}

pub fn compose(
    rows: &mut [Motion],
    scale: Scale,
    position: Position,
    font: &FontVec,
    layout: &Layout,
    colors: Colors,
    now: std::time::Instant,
) -> Image {
    let mut images = Vec::with_capacity(rows.len());
    for row in rows {
        if row.cached.as_ref().is_none_or(|image| image.scale != scale) {
            row.cached = Some(draw(font, row, layout, colors, now, scale));
        }
        if let Some(image) = row.cached.as_ref() {
            images.push(image)
        }
    }
    stack(&images, position)
}
fn stack(rows: &[&Image], position: Position) -> Image {
    let width = rows.iter().map(|row| row.width).max().unwrap_or(0);
    let height = rows.len() as i32 * 108 - 12;
    let scale = rows[0].scale;
    let stride = scale.px(width);
    let mut bytes = vec![0; (stride * scale.px(height) * 4) as usize];
    for (i, row) in rows.iter().enumerate() {
        let y = scale
            .px(position.row(i, rows.len()) as i32 * 108)
            .min(scale.px(height) - scale.px(row.height));
        let x = position.offset(stride - scale.px(row.width));
        for (line, pixels) in row
            .bytes
            .chunks_exact(scale.px(row.width) as usize * 4)
            .enumerate()
        {
            let start = ((y + line as i32) * stride + x) as usize * 4;
            bytes[start..start + pixels.len()].copy_from_slice(pixels);
        }
    }
    Image {
        scale,
        width,
        height,
        bytes,
    }
}

fn width(face: Face) -> i32 {
    match face {
        Face::Gesture(_) => 214,
        Face::Key(57) => 150,
        Face::Shift | Face::Key(14 | 15 | 28 | 96) => 90,
        _ => 60,
    }
}
fn blend(a: u32, b: u32, t: f32) -> u32 {
    let weight = (t * 256. + 0.5) as u32;
    // Blend two byte lanes at once, leaving eight bits for each product.
    let pair = |v: u32, w: u32| {
        (((v & 0x00ff00ff) * (256 - weight) + (w & 0x00ff00ff) * weight + 0x00800080) >> 8)
            & 0x00ff00ff
    };
    pair(a, b) | (pair(a >> 8, b >> 8) << 8)
}
pub(crate) const BADGE_SIDE: i32 = 48;
pub(crate) fn gesture_badge(
    icon: Icon,
    progress: f32,
    color: u32,
    opacity: f32,
    scale: Scale,
) -> Image {
    let w = scale.px(BADGE_SIDE);
    let mut canvas = Canvas {
        scale,
        w,
        pixels: vec![0; (w * w) as usize],
    };
    let base = 0xff000000 | color;
    let center = BADGE_SIDE / 2;
    let phase = progress * 2. - 1.;
    let travel = (phase * 12.).round() as i32;
    let outline = foreground(base);
    let mut dot = |x: i32, y: i32, alpha: f32| {
        canvas.solid(
            [center + x - 4, center + y - 4, 8, 8, 4],
            blend(0, outline, alpha),
        );
        canvas.solid(
            [center + x - 3, center + y - 3, 6, 6, 3],
            blend(0, base, alpha),
        );
    };
    match icon {
        Icon::Swipe(count, direction) => {
            let mut row = |travel: i32, alpha: f32| {
                for i in 0..count {
                    let offset = (2 * i as i32 + 1 - count as i32) * 5;
                    match direction {
                        Direction::Up => dot(offset, -travel, alpha),
                        Direction::Down => dot(offset, travel, alpha),
                        Direction::Left => dot(-travel, offset, alpha),
                        Direction::Right => dot(travel, offset, alpha),
                    }
                }
            };
            // Crossfade the outgoing and incoming dots across the cycle boundary.
            let wrap = if count == 2 {
                ((phase.abs() - 0.6) / 0.8).max(0.)
            } else {
                0.
            };
            row(travel, 1. - wrap);
            if wrap > 0. {
                row(travel - 24 * travel.signum(), wrap);
            }
        }
        Icon::PinchIn | Icon::PinchOut => {
            let spread = if icon == Icon::PinchIn { -phase } else { phase };
            let distance = (11. + 6. * spread).round() as i32;
            dot(-distance, 0, 1.);
            dot(distance, 0, 1.);
        }
    }
    let mut bytes = Vec::with_capacity(canvas.pixels.len() * 4);
    for pixel in canvas.pixels {
        bytes.extend(
            pixel
                .to_ne_bytes()
                .map(|channel| (channel as f32 * opacity).round() as u8),
        );
    }
    Image {
        scale,
        width: BADGE_SIDE,
        height: BADGE_SIDE,
        bytes,
    }
}

struct Canvas {
    scale: Scale,
    pixels: Vec<u32>,
    w: i32,
}
impl Canvas {
    fn rect(&mut self, [x, y, w, h, r]: [i32; 5], top: u32, bottom: u32) {
        let px = |n| self.scale.px(n);
        let (w, h) = (px(x + w) - px(x), px(y + h) - px(y));
        let (x, y, r) = (px(x), px(y), px(r).min(w / 2).min(h / 2));
        for j in 0..h {
            let color = blend(top, bottom, j as f32 / h as f32);
            let start = ((y + j) * self.w + x) as usize;
            let row = &mut self.pixels[start..start + w as usize];
            if j >= r && j < h - r {
                row.fill(color);
                continue;
            }
            let dy = (2 * j + 1) - (2 * j + 1).clamp(2 * r, 2 * (h - r));
            row[r as usize..(w - r) as usize].fill(color);
            for i in 0..r {
                let dx = 2 * i + 1 - 2 * r;
                let coverage =
                    (r as f32 + 0.5 - ((dx * dx + dy * dy) as f32).sqrt() / 2.).clamp(0., 1.);
                for index in [i, w - 1 - i] {
                    let p = &mut row[index as usize];
                    *p = blend(*p, color, coverage);
                }
            }
        }
    }
    fn solid(&mut self, rect: [i32; 5], color: u32) {
        self.rect(rect, color, color)
    }
    fn gesture(
        &mut self,
        icon: Icon,
        [cx, cy]: [i32; 2],
        progress: f32,
        ink: u32,
        base: u32,
    ) -> String {
        let surface = blend(base, ink, 0.07);
        self.solid([cx - 40, cy - 21, 80, 42, 8], blend(base, ink, 0.45));
        self.solid([cx - 39, cy - 20, 78, 40, 7], surface);
        let (count, dx, dy, label) = match icon {
            Icon::Swipe(n, direction) => {
                let (dx, dy, arrow) = match direction {
                    Direction::Left => (-12, 0, "←"),
                    Direction::Right => (12, 0, "→"),
                    Direction::Up => (0, -10, "↑"),
                    Direction::Down => (0, 10, "↓"),
                };
                let name = if n == 2 {
                    "Scroll"
                } else if n == 3 {
                    "3F swipe"
                } else {
                    "4F swipe"
                };
                (n, dx, dy, format!("{name} {arrow}"))
            }
            Icon::PinchIn => (2, 0, 0, "Pinch in".into()),
            Icon::PinchOut => (2, 0, 0, "Pinch out".into()),
        };
        let position = |i: usize, t: f32| {
            let offset = 2 * i as i32 + 1 - count as i32;

            let phase = 2. * t - 1.;
            let spread = match icon {
                Icon::PinchIn => 16. - 10. * phase,
                Icon::PinchOut => 16. + 10. * phase,
                _ => 6.,
            };
            (
                cx + (offset as f32 * spread + dx as f32 * phase).round() as i32,
                cy + (dy as f32 * phase).round() as i32,
            )
        };
        for i in 0..count {
            for step in 0..6 {
                let (x, y) = position(i, progress * step as f32 / 6.);
                self.solid(
                    [x - 3, y - 3, 6, 6, 3],
                    blend(surface, ink, 0.09 + 0.055 * step as f32),
                );
            }
        }
        for i in 0..count {
            let (x, y) = position(i, progress);
            self.solid([x - 4, y - 6, 8, 12, 4], ink);
        }
        label
    }
    fn text(&mut self, font: &FontVec, label: &str, [cx, cy, max]: [i32; 3], size: f32, ink: u32) {
        let [cx, cy, max] = [cx, cy, max].map(|v| self.scale.px(v));
        let size = size * self.scale.factor();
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
fn row_width(row: &Motion) -> i32 {
    24 + row.frame.faces.iter().map(|f| width(*f) + 12).sum::<i32>()
}
pub fn dimensions(rows: &[Motion]) -> (i32, i32) {
    (
        rows.iter().map(row_width).max().unwrap_or_default(),
        rows.len() as i32 * 108 - 12,
    )
}
fn draw(
    font: &FontVec,
    motion: &Motion,
    layout: &Layout,
    palette: Colors,
    now: std::time::Instant,
    scale: Scale,
) -> Image {
    let frame = &motion.frame;
    let w = row_width(motion);
    let mut canvas = Canvas {
        scale,
        pixels: vec![0; (scale.px(w) * scale.px(96)) as usize],
        w: scale.px(w),
    };
    canvas.solid([0, 0, w, 96, 18], 0xc0353535);
    canvas.solid([2, 2, w - 4, 92, 16], 0xbf151515);
    let mut x = 18;
    for &face in &frame.faces {
        let width = width(face);
        let base = 0xff000000 | palette.color(face);
        let ink = foreground(base);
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
            Face::Gesture(icon) => {
                let label = canvas.gesture(
                    icon,
                    [x + 48, cy],
                    motion.gesture_progress(face, now),
                    ink,
                    base,
                );
                canvas.text(font, &label, [x + 150, cy, 112], 22., ink)
            }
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
                let (label, shift) = layout.legends(code, frame.modifiers(code));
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
                use crate::layout::Labels;
                match layout.labels {
                    Labels::Text => canvas.text(font, name, [cx, cy, width - 12], 18., ink),
                    Labels::Symbol => canvas.text(font, symbol, [cx, cy, width - 12], 28., ink),
                    Labels::Hybrid => {
                        canvas.text(font, symbol, [x + width - 15, y + 14, 21], 19., ink);
                        canvas.text(font, name, [x + 27, y + 40, 43], 15., ink);
                    }
                }
            }
        }
        x += width + 12;
    }
    let label = match frame.drag {
        Some(crate::pointer::Action::Drag) => Some("Drag".to_owned()),
        Some(crate::pointer::Action::Drop) => Some("Drop".to_owned()),
        _ if frame.repeats > 1 => Some(format!("×{}", frame.repeats)),
        _ => None,
    };
    if let Some(label) = label {
        canvas.solid([w - 49, 5, 44, 17, 8], 0xff10131b);
        canvas.text(font, &label, [w - 27, 13, 38], 13., 0xffffffff);
    }
    let mut bytes = vec![0; canvas.pixels.len() * 4];
    for (pixel, source) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(canvas.pixels) {
        *pixel = source.to_ne_bytes();
    }
    let opacity = (motion.alpha(now) * 256.).round() as u16;
    if opacity < 256 {
        for value in &mut bytes {
            *value = ((u16::from(*value) * opacity + 128) >> 8) as u8;
        }
    }
    Image {
        scale,
        width: w,
        height: 96,
        bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::Frame;
    use crate::theme::Palette;
    use std::time::{Duration, Instant};
    #[test]
    fn label_styles_have_distinct_modifier_faces() -> Result<()> {
        use crate::layout::Labels;
        let font = font()?;
        let mut layout = Layout::preview();
        let now = Instant::now();
        let motion = Motion::begin(Frame::preview(vec![Face::Ctrl]), None, now, 1500);
        let mut images = std::collections::HashSet::new();
        for style in [Labels::Text, Labels::Hybrid, Labels::Symbol] {
            layout.labels = style;
            let image = draw(
                &font,
                &motion,
                &layout,
                Colors(Palette::Aurora.values()),
                now + Duration::from_millis(150),
                Scale::default(),
            );
            assert!(images.insert(image.bytes));
        }
        Ok(())
    }
    #[test]
    fn fractional_raster_preserves_logical_geometry() -> Result<()> {
        let font = font()?;
        let now = Instant::now();
        let mut rows: Vec<_> = (0..3)
            .map(|_| {
                Motion::begin(
                    Frame::preview(vec![Face::Ctrl, Face::Shift, Face::Mouse(2)]),
                    None,
                    now,
                    1500,
                )
            })
            .collect();
        for (units, w, h) in [
            (120, 270, 312),
            (150, 338, 390),
            (180, 405, 468),
            (210, 473, 546),
            (240, 540, 624),
        ] {
            let image = compose(
                &mut rows,
                Scale::new(units),
                Position::BottomRight,
                &font,
                &Layout::preview(),
                Colors(Palette::Aurora.values()),
                now + Duration::from_millis(150),
            );
            assert_eq!((image.width, image.height), (270, 312));
            assert_eq!(image.bytes.len(), w * h * 4);
            assert_eq!(image.bytes[..4], [0; 4]);
            assert!(image
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| *p == 0xff10131bu32.to_ne_bytes()));
        }
        Ok(())
    }
    #[test]
    fn newest_row_is_nearest_the_selected_edge() {
        let row = |width, value| Image {
            scale: Scale::default(),
            width,
            height: 96,
            bytes: vec![value; width as usize * 96 * 4],
        };
        let old = row(8, 1);
        let new = row(4, 2);
        let top = stack(&[&old, &new], Position::TopRight);
        assert_eq!((top.width, top.height), (8, 204));
        assert_eq!(&top.bytes[..16], &[0; 16]);
        assert_eq!(top.bytes[16], 2);
        assert_eq!(top.bytes[96 * 8 * 4], 0);
        assert_eq!(top.bytes[108 * 8 * 4], 1);
        let bottom = stack(&[&old, &new], Position::BottomLeft);
        assert_eq!(bottom.bytes[0], 1);
        assert_eq!(bottom.bytes[108 * 8 * 4], 2);
        assert_eq!(bottom.bytes[108 * 8 * 4 + 16], 0);
    }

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
                Colors(palette.values()),
                start + Duration::from_millis(60),
                Scale::default(),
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
            .chain(
                [
                    Icon::PinchIn,
                    Icon::PinchOut,
                    Icon::Swipe(3, Direction::Right),
                    Icon::Swipe(4, Direction::Up),
                    Icon::Swipe(2, Direction::Down),
                ]
                .map(Face::Gesture),
            )
        {
            let motion = Motion::begin(Frame::preview(vec![face]), None, start, 1500);
            let image = draw(
                &font,
                &motion,
                &layout,
                Colors(Palette::Monochrome.values()),
                start + Duration::from_millis(150),
                Scale::default(),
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
    #[test]
    fn touchpad_animation_settles_before_expiry() -> Result<()> {
        let font = font()?;
        let layout = Layout::preview();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for icon in [
            Icon::Swipe(2, Direction::Up),
            Icon::Swipe(3, Direction::Right),
            Icon::Swipe(4, Direction::Down),
            Icon::PinchIn,
            Icon::PinchOut,
        ] {
            let mut motion =
                Motion::begin(Frame::preview(vec![Face::Gesture(icon)]), None, start, 1500);
            let pixels = |motion: &Motion, ms| {
                draw(
                    &font,
                    motion,
                    &layout,
                    Colors(Palette::Aurora.values()),
                    at(ms),
                    Scale::default(),
                )
                .bytes
            };
            assert!(motion.advance(at(180)));
            assert_eq!(motion.next, Some(at(180)));
            assert_ne!(pixels(&motion, 180), pixels(&motion, 360));
            assert!(motion.advance(at(480)));
            assert_eq!(motion.next, Some(at(1500)));
            assert_eq!(pixels(&motion, 480), pixels(&motion, 800));
        }
        Ok(())
    }
}
