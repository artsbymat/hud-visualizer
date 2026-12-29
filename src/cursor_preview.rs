use crate::{
    cursor::Settings,
    render::{Image, Scale},
    surface::Halo,
    Point, Result,
};

pub(crate) fn premultiply(color: u32, alpha: u32) -> [u8; 4] {
    let channel = |shift: u32| (((color >> shift) & 255) * alpha + 127) / 255;
    (alpha << 24 | channel(16) << 16 | channel(8) << 8 | channel(0)).to_ne_bytes()
}

pub(crate) fn raster(
    style: &Settings,
    color: u32,
    active: bool,
    alpha: u8,
    scale: Scale,
) -> Vec<u8> {
    let side = scale.px(style.side());
    let factor = side as f32 / style.side() as f32;
    let mut bytes = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let offset = |v: i32| (v as f32 + 0.5 - side as f32 / 2.) / factor;
            let depth = style.size as f32 / 2. - style.shape.distance(offset(x), offset(y));
            let glow = |width: f32, blur: f32, opacity: f32| {
                if !style.glow {
                    return 0.;
                }
                let d = (depth - width / 2.) / (blur / 2.);
                (style.glow_intensity * opacity * width
                    / ((std::f32::consts::PI / 2.).sqrt() * blur)
                    * (-0.5 * d * d).exp())
                .min(1.)
            };
            let ambient = glow(10., 13., 0.565);
            let inner = glow(6., 5., 0.855);
            let stroke = (depth * factor + 0.5)
                .min((style.thickness as f32 - depth) * factor + 0.5)
                .clamp(0., 1.);
            let fill = if depth <= 0. {
                0.
            } else if active {
                style.hold_opacity
            } else {
                0.02
            };
            let alpha = ((1. - (1. - fill) * (1. - stroke) * (1. - inner) * (1. - ambient))
                * f32::from(alpha)
                * style.opacity)
                .round() as u32;
            bytes.extend(premultiply(color, alpha));
        }
    }
    bytes
}

#[derive(Default)]
pub struct Preview {
    style: Settings,
    pub surface: Option<Halo>,
    submitted: Option<Point>,
}

impl Preview {
    pub fn new(style: Settings) -> Self {
        Self {
            style,
            ..Default::default()
        }
    }
    pub fn needs_commit(&self, point: Point) -> bool {
        (self.submitted != Some(point) || self.surface.as_ref().is_some_and(Halo::needs_redraw))
            && !self.surface.as_ref().is_some_and(Halo::pending)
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
            None => self.surface.insert(Halo::cursor(self.style.side())?),
        };
        if surface.needs_redraw() {
            let stamp = crate::benchmark::Timing {
                frame: crate::benchmark::timestamp(),
                event: (self.submitted != Some(point)).then_some(received),
            };
            let scale = surface.scale();
            let side = self.style.side();
            surface.center(point);
            surface.measure(
                Image {
                    width: side,
                    height: side,
                    scale,
                    bytes: raster(&self.style, self.style.idle, false, 255, scale),
                },
                stamp,
            )?;
        } else {
            surface.move_cursor(point, received)?;
        }
        self.submitted = Some(point);
        Ok(())
    }
}

#[test]
fn halo_is_centered_and_premultiplied() {
    let style = Settings::default();
    let side = style.side();
    let bytes = raster(&style, style.idle, false, 255, Scale::default());
    let pixel =
        |x: i32, y: i32| u32::from_ne_bytes(bytes.as_chunks::<4>().0[(y * side + x) as usize]);
    let center = side / 2;
    assert_eq!(pixel(0, 0), 0);
    assert_eq!(pixel(0, center), 0);
    assert_eq!(pixel(center, center) >> 24, 5);
    assert_eq!(
        pixel(center + style.size / 2 - 2, center),
        0xff000000 | style.idle
    );
    assert!(pixel(center + style.size / 2 + 3, center) >> 24 > 0);
    for y in 0..side {
        for x in 0..side {
            let p = pixel(x, y);
            assert_eq!(p, pixel(side - 1 - x, side - 1 - y));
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
