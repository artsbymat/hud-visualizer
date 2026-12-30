use super::{Effect, Settings, Shape};
use crate::render::{Image, Scale};

impl Shape {
    // Normalize the implicit contour by the length of its gradient.
    fn edge(self, x: f32, y: f32) -> impl Fn(f32) -> f32 {
        let r = self.distance(x, y);
        let normal = match self {
            Shape::Circle => 1.,
            Shape::Rhombus => std::f32::consts::FRAC_1_SQRT_2,
            Shape::Squircle if r > 0. => r.powi(3) / (x.powi(6) + y.powi(6)).sqrt(),
            Shape::Squircle => 1.,
        };
        move |radius| (radius - r) * normal
    }
}

fn premultiply(color: u32, alpha: u32) -> [u8; 4] {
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
    ring_pixels(style, false, color, active, alpha, scale)
}
pub(super) fn ring_pixels(
    style: &Settings,
    dragging: bool,
    color: u32,
    active: bool,
    alpha: u8,
    scale: Scale,
) -> Vec<u8> {
    let thickness = if dragging {
        (style.thickness + 3).min(style.size / 3)
    } else {
        style.thickness
    };
    let side = scale.px(style.side());
    let factor = side as f32 / style.side() as f32;
    let mut bytes = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let offset = |v: i32| (v as f32 + 0.5 - side as f32 / 2.) / factor;
            let depth = style.shape.edge(offset(x), offset(y))(style.size as f32 / 2.);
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
                .min((thickness as f32 - depth) * factor + 0.5)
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

pub(super) fn effect_frame(style: &Settings, color: u32, t: f32, scale: Scale) -> Image {
    let side = style.effect_side();
    let radius = style.size as f32 / 2.;
    let pulse = radius * (1. + 0.24 * (std::f32::consts::PI * t).sin());

    let pixels = scale.px(side);
    let factor = pixels as f32 / side as f32;
    let mut bytes = vec![0; (pixels * pixels * 4) as usize];
    let radii = [
        (style.ripple_expansion - 1.) * 28. / 53.,
        style.ripple_expansion - 1.,
    ]
    .map(|growth| radius * (1. + growth * (1. - (1. - t).powi(2))));
    let strength = [0.9 * (1. - t), 0.7 * (1. - t).powi(2)];
    for (i, pixel) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let offset = |v: i32| (v as f32 + 0.5 - pixels as f32 / 2.) / factor;
        let x = offset(i as i32 % pixels);
        let y = offset(i as i32 / pixels);
        let depth = style.shape.edge(x, y);
        let wave = |j: usize| {
            strength[j]
                * ((style.ripple_thickness as f32 / 2. - depth(radii[j]).abs()) * factor + 0.5)
                    .clamp(0., 1.)
        };
        let coverage = match style.effect {
            Effect::Ripple => 1. - (1. - wave(0)) * (1. - wave(1)),
            Effect::Pulse => {
                (depth(pulse) * factor + 0.5)
                    .min((style.thickness as f32 - depth(pulse)) * factor + 0.5)
                    .clamp(0., 1.)
                    * (1. - t * t)
            }
            Effect::Flash => (depth(radius) * factor + 0.5).clamp(0., 1.) * 0.65 * (1. - t).powi(3),
            Effect::None => 0.,
        };
        let alpha = (255. * style.opacity * coverage).round() as u32;
        if alpha > 0 {
            *pixel = premultiply(color, alpha);
        }
    }
    Image {
        width: side,
        height: side,
        scale,
        bytes,
    }
}

#[test]
fn diagonal_normals_have_unit_length() {
    for shape in [Shape::Circle, Shape::Rhombus, Shape::Squircle] {
        let radius = shape.distance(40., 40.);
        let offset = 4. * std::f32::consts::FRAC_1_SQRT_2;
        let depth = shape.edge(40. - offset, 40. - offset)(radius);
        assert!((depth - 4.).abs() < 0.001);
    }
}

#[test]
fn maximum_glow_and_waves_fit_all_shapes() {
    for shape in [Shape::Circle, Shape::Squircle, Shape::Rhombus] {
        let style = Settings {
            shape,
            size: 240,
            glow_intensity: 2.,
            ripple_expansion: 2.,
            ripple_thickness: 12,
            ..Default::default()
        };
        let ring = raster(&style, style.idle, true, 255, Scale::default());
        assert!(ring[..style.side() as usize * 4].iter().all(|b| *b == 0));
        let wave = effect_frame(&style, style.idle, 0.91, Scale::default());
        assert!(wave.bytes[..wave.width as usize * 4]
            .iter()
            .all(|b| *b == 0));
    }
}

pub(super) fn click_dots(image: &mut Image, style: &Settings, color: u32, count: u16, t: f32) {
    let side = image.scale.px(image.width);
    let scale = side as f32 / image.width as f32;
    let radius = style.size as f32 / 2.;
    for index in 0..count {
        let cx = side as f32 / 2. + (index as f32 - (count - 1) as f32 / 2.) * 7. * scale;
        let cy = side as f32 / 2. - (radius * 0.65) * scale;
        let r = 2.5 * scale;
        for y in ((cy - r - 1.) as i32).max(0)..((cy + r + 1.).ceil() as i32).min(side) {
            for x in ((cx - r - 1.) as i32).max(0)..((cx + r + 1.).ceil() as i32).min(side) {
                let coverage =
                    (r + 0.5 - (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy)).clamp(0., 1.);
                let alpha = (255. * style.opacity * coverage * (1. - t * t)).round() as u32;
                let offset = ((y * side + x) * 4) as usize;
                if alpha > 0 {
                    image.bytes[offset..offset + 4].copy_from_slice(&premultiply(color, alpha));
                }
            }
        }
    }
}
