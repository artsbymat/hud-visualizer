use crate::{
    cursor::{raster, Settings},
    render::Image,
    surface::Halo,
    Point, Result,
};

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
        self.style.opacity > 0.
            && (self.submitted != Some(point)
                || self.surface.as_ref().is_some_and(Halo::needs_redraw))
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
    let bytes = raster(
        &style,
        style.idle,
        false,
        255,
        crate::render::Scale::default(),
    );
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
