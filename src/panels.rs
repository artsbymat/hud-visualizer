use crate::{
    history::History, layout::Layout, position::Hud, render, surface::Halo, theme::Colors, Result,
};
use rustix::event::{PollFd, PollFlags};
use serde::Deserialize;
use std::time::Instant;

#[derive(Deserialize)]
pub struct Monitor {
    name: String,
    focused: bool,
    width: u32,
    height: u32,
    transform: u8,
    scale: f64,
}

impl Monitor {
    fn bounds(&self, hud: &Hud) -> (i32, i32) {
        let (w, h) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let available = |pixels: u32, margin: u16| {
            ((pixels as f64 / self.scale) as i32)
                .saturating_sub(2 * i32::from(margin))
                .max(1)
        };
        (available(w, hud.margin_x), available(h, hud.margin_y))
    }
}

fn select<'a>(outputs: &'a [Monitor], policy: &str) -> Vec<&'a Monitor> {
    if policy == "all" {
        return outputs.iter().collect();
    }
    let named = outputs.iter().find(|o| o.name == policy);
    named
        .or_else(|| outputs.iter().find(|o| o.focused))
        .into_iter()
        .collect()
}

#[derive(Default)]
pub struct Panels(Vec<Halo>);
impl Panels {
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn visible(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn pending(&self) -> bool {
        self.visible() && self.0.iter().all(Halo::pending)
    }
    pub fn advance(&mut self, history: &mut History, now: Instant) -> bool {
        if self.pending() {
            return false;
        }
        if history.advance(now) {
            for surface in &mut self.0 {
                surface.defer();
            }
            return true;
        }
        self.dirty()
    }
    fn dirty(&self) -> bool {
        self.0.iter().any(|s| !s.pending() && s.needs_redraw())
    }
    pub fn poll<'a>(&'a self, fds: &mut Vec<PollFd<'a>>) {
        fds.extend(self.0.iter().map(|s| PollFd::new(s, s.interests())));
    }
    pub fn dispatch(&mut self, events: &[PollFlags]) -> Result<()> {
        for (surface, &flags) in self.0.iter_mut().zip(events) {
            if !flags.is_empty() {
                surface.dispatch(flags)?;
            }
        }
        Ok(())
    }
    pub fn draw(
        &mut self,
        history: &mut History,
        hud: &Hud,
        font: &ab_glyph::FontVec,
        layout: &Layout,
        colors: Colors,
        now: Instant,
    ) -> Result<u64> {
        if self.0.is_empty() {
            let size = render::dimensions(&history.rows);
            let outputs = crate::session::monitors();
            let selected = select(&outputs, &hud.monitor);
            if selected.is_empty() {
                self.0.push(Halo::hud(size, hud, false, None)?);
            }
            for output in selected {
                self.0.push(Halo::hud(
                    size,
                    hud,
                    false,
                    Some((&output.name, output.bounds(hud))),
                )?);
            }
        }
        let mut count = 0;
        for surface in &mut self.0 {
            if surface.pending() || !surface.needs_redraw() {
                continue;
            }
            let image = render::compose(
                &mut history.rows,
                surface.scale(),
                hud.position,
                font,
                layout,
                colors,
                now,
            );
            surface.replace(image)?;
            count += 1;
        }
        Ok(count)
    }
}
#[test]
fn rotated_output_and_disconnect_fallback() {
    let outputs: Vec<Monitor> = serde_json::from_str(r#"[
        {"name":"A","focused":false,"width":1920,"height":1080,"transform":1,"scale":1.5,"x":-720,"refreshRate":144},
        {"name":"B","focused":true,"width":1920,"height":1080,"transform":0,"scale":1,"x":0,"refreshRate":60}
    ]"#).unwrap();
    assert_eq!(select(&outputs, "all").len(), 2);
    assert_eq!(
        select(&outputs, "A")[0].bounds(&Hud::default()),
        (656, 1216)
    );
    assert_eq!(select(&outputs, "active")[0].name, "B");
    assert_eq!(select(&outputs[1..], "A")[0].name, "B");
    assert!(select(&[], "all").is_empty());
}
