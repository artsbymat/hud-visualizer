use crate::{
    cursor_probe::Tracker,
    render::{Image, Scale},
    session::{Access, Monitor, Privacy},
    surface::Halo,
    Point, Result,
};
use rustix::event::{PollFd, PollFlags};

fn mask((w, h): Point, (cx, cy): Point, radius: i32) -> Image {
    // Viewporter stretches the soft mask. Only the aperture needs per-pixel math.
    let width = (w + 3) / 4;
    let height = (h + 3) / 4;
    let mut bytes = vec![0; (width * height * 4) as usize];
    bytes
        .as_chunks_mut::<4>()
        .0
        .fill(0xa6000000u32.to_ne_bytes());
    let sx = w as f32 / width as f32;
    let sy = h as f32 / height as f32;
    let r = radius as f32;
    let cx = cx as f32;
    let cy = cy as f32;
    for y in (((cy - r) / sy) as i32).max(0)..(((cy + r) / sy).ceil() as i32).min(height) {
        let dy = (y as f32 + 0.5) * sy - cy;
        for x in (((cx - r) / sx) as i32).max(0)..(((cx + r) / sx).ceil() as i32).min(width) {
            let dx = (x as f32 + 0.5) * sx - cx;
            let t = ((dx.hypot(dy) / r - 0.78) / 0.22).clamp(0., 1.);
            let alpha = (166. * t * t * (3. - 2. * t)).round() as u32;
            let i = ((y * width + x) * 4) as usize;
            bytes[i..i + 4].copy_from_slice(&(alpha << 24).to_ne_bytes());
        }
    }
    Image {
        width,
        height,
        bytes,
        scale: Scale::default(),
    }
}

pub struct Spotlight {
    tracker: Tracker,
    layer: Option<(String, Halo)>,
    submitted: Option<Point>,
    radius: i32,
}
impl Spotlight {
    fn start(m: &Monitor, p: &Privacy, radius: i32) -> Result<Self> {
        let tracker = Tracker::start(m, p)?;
        Ok(Self {
            tracker,
            layer: None,
            submitted: None,
            radius,
        })
    }
    pub fn poll<'a>(&'a self, fds: &mut Vec<PollFd<'a>>) {
        fds.push(self.tracker.poll());
        if let Some((_, layer)) = &self.layer {
            fds.push(PollFd::new(layer, layer.interests()));
        }
    }
    pub fn dispatch(&mut self, flags: &[PollFlags]) -> Result<()> {
        self.tracker.dispatch(flags[0])?;
        if let Some((_, layer)) = &mut self.layer {
            if !flags[1].is_empty() {
                layer.dispatch(flags[1])?;
            }
        }
        if self.layer.as_ref().is_some_and(|(name, _)| {
            self.tracker
                .screen()
                .is_none_or(|(current, _)| name != current)
        }) || self.tracker.position().is_none()
        {
            self.layer = None;
            self.submitted = None;
        }
        Ok(())
    }
    pub fn dirty(&self) -> bool {
        self.tracker.screen().is_some()
            && self.tracker.position() != self.submitted
            && !self
                .layer
                .as_ref()
                .is_some_and(|(_, layer)| layer.pending())
    }
    pub fn draw(&mut self) -> Result<()> {
        let (Some(point), Some((name, size))) = (self.tracker.position(), self.tracker.screen())
        else {
            return Ok(());
        };
        if !(1..=16384).contains(&size.0) || !(1..=16384).contains(&size.1) {
            return Err("unsupported spotlight dimensions".into());
        }
        let (_, layer) = match &mut self.layer {
            Some(layer) => layer,
            None => self
                .layer
                .insert((name.to_owned(), Halo::spotlight(size, name)?)),
        };
        layer.mask(mask(size, point, self.radius))?;
        self.submitted = Some(point);
        Ok(())
    }
}

pub fn command(
    spot: &mut Option<Spotlight>,
    cmd: &str,
    m: &Monitor,
    p: &Privacy,
    allowed: bool,
) -> Result<String> {
    let action = if cmd == "v1 toggle spotlight" {
        "toggle"
    } else {
        cmd.strip_prefix("v1 spotlight ").ok_or("invalid command")?
    };
    match action {
        "status" => return Ok(format!("spotlight={}", spot.is_some())),
        "off" => *spot = None,
        "toggle" if spot.is_some() => *spot = None,
        _ => {
            if !allowed || m.access(p) != Access::Allowed {
                return Err("session suppressed".into());
            }
            let radius = match action {
                "on" if spot.is_some() => return Ok("ok".into()),
                "on" | "toggle" => 180,
                _ => action.parse()?,
            };
            if !(48..=600).contains(&radius) {
                return Err("invalid radius".into());
            }
            if let Some(current) = spot {
                current.radius = radius;
                current.submitted = None;
            } else {
                *spot = Some(Spotlight::start(m, p, radius)?);
            }
        }
    }
    Ok("ok".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aperture_is_clear_feathered_and_clipped_at_edges() {
        let image = mask((800, 600), (400, 300), 100);
        let alpha = |x: usize, y: usize| {
            u32::from_ne_bytes(image.bytes.as_chunks::<4>().0[y * 200 + x]) >> 24
        };
        assert_eq!(alpha(100, 75), 0);
        assert_eq!(alpha(115, 75), 0);
        assert!((1..166).contains(&alpha(122, 75)));
        assert_eq!(alpha(126, 75), 166);
        assert_eq!(alpha(0, 0), 166);
        let edge = mask((801, 603), (0, 0), 180);
        assert_eq!((edge.width, edge.height), (201, 151));
        assert_eq!(&edge.bytes[..4], &[0; 4]);
        assert_eq!(edge.bytes.len(), 201 * 151 * 4);
    }
}
