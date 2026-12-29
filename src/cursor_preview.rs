use crate::{surface::Halo, theme::Palette, Point, Result};

pub(crate) const RADIUS: i32 = 60;
const PADDING: i32 = 24;
pub(crate) const SIDE: i32 = 2 * (RADIUS + PADDING);

pub(crate) fn premultiply(color: u32, alpha: u32) -> [u8; 4] {
    let channel = |shift: u32| (((color >> shift) & 255) * alpha + 127) / 255;
    (alpha << 24 | channel(16) << 16 | channel(8) << 8 | channel(0)).to_ne_bytes()
}

pub(crate) fn raster(color: u32, active: bool) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let offset = |v: i32| v as f32 + 0.5 - (SIDE / 2) as f32;
            let depth = RADIUS as f32 - offset(x).hypot(offset(y));
            let glow = |width: f32, blur: f32, opacity: f32| {
                let d = (depth - width / 2.) / (blur / 2.);
                opacity * width / ((std::f32::consts::PI / 2.).sqrt() * blur) * (-0.5 * d * d).exp()
            };
            let ambient = glow(10., 13., 0.565);
            let inner = glow(6., 5., 0.855);
            let stroke = (depth + 0.5).min(4. - depth).clamp(0., 1.);
            let fill = if depth <= 0. {
                0.
            } else if active {
                0.19
            } else {
                0.02
            };
            let alpha = ((1. - (1. - fill) * (1. - stroke) * (1. - inner) * (1. - ambient)) * 255.)
                .round() as u32;
            bytes.extend(premultiply(color, alpha));
        }
    }
    bytes
}

#[derive(Default)]
pub struct Preview {
    pub surface: Option<Halo>,
    submitted: Option<Point>,
}

impl Preview {
    pub fn needs_commit(&self, point: Point) -> bool {
        self.submitted != Some(point) && !self.surface.as_ref().is_some_and(Halo::pending)
    }
    pub fn update(&mut self, position: Option<Point>, received: u64) -> Result<()> {
        let Some(point) = position else {
            self.surface = None;
            self.submitted = None;
            return Ok(());
        };
        if !self.needs_commit(point) {
            return Ok(());
        }
        let surface = match &mut self.surface {
            Some(surface) => surface,
            None => self.surface.insert(Halo::cursor(
                SIDE,
                &raster(Palette::Aurora.values()[0], false),
            )?),
        };
        surface.move_cursor(point, received)?;
        self.submitted = Some(point);
        Ok(())
    }
}

#[test]
fn halo_is_centered_and_premultiplied() {
    let bytes = raster(Palette::Aurora.values()[0], false);
    let pixel =
        |x: i32, y: i32| u32::from_ne_bytes(bytes.as_chunks::<4>().0[(y * SIDE + x) as usize]);
    let center = SIDE / 2;
    assert_eq!(pixel(0, 0), 0);
    assert_eq!(pixel(0, center), 0);
    assert_eq!(pixel(center, center) >> 24, 5);
    assert_eq!(
        pixel(center + RADIUS - 2, center),
        0xff000000 | Palette::Aurora.values()[0]
    );
    assert!(pixel(center + RADIUS + 3, center) >> 24 > 0);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let p = pixel(x, y);
            assert_eq!(p, pixel(SIDE - 1 - x, SIDE - 1 - y));
            assert!([0, 8, 16].iter().all(|shift| (p >> shift) & 255 <= p >> 24));
        }
    }
}

#[test]
fn settled_preview_does_not_commit_again() {
    let mut preview = Preview {
        submitted: Some((0, 0)),
        ..Default::default()
    };
    assert!(!preview.needs_commit((0, 0)));
    assert!(preview.needs_commit((1, 0)));
    preview.update(None, 0).unwrap();
    assert!(preview.needs_commit((0, 0)));
}
