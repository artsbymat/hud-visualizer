mod output;
use super::{Point, Result};
use crate::benchmark::{timestamp, Timing};
use crate::render::Scale;
use std::{fs::File, io::Write, os::fd::AsFd};
use std::{
    os::unix::fs::FileExt,
    sync::atomic::{AtomicBool, Ordering},
};
use wayland_client::Proxy;
use wayland_client::{
    delegate_noop,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_region, wl_registry, wl_shm, wl_shm_pool,
        wl_surface,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation as presentation, wp_presentation_feedback as feedback,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1 as shell, zwlr_layer_surface_v1 as layer,
};
#[derive(Default)]
struct State {
    outputs: output::Outputs,
    feedback: crate::benchmark::Feedback,
    pending: bool,
    ready: bool,
    closed: bool,
}
impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.pending = false;
    }
}
impl Dispatch<presentation::WpPresentation, ()> for State {
    fn event(
        state: &mut Self,
        _: &presentation::WpPresentation,
        event: presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let presentation::Event::ClockId { clk_id } = event {
            state.feedback.monotonic = clk_id == rustix::time::ClockId::Monotonic as u32;
        }
    }
}
impl Dispatch<feedback::WpPresentationFeedback, Timing> for State {
    fn event(
        state: &mut Self,
        _: &feedback::WpPresentationFeedback,
        event: feedback::Event,
        sent: &Timing,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                ..
            } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let shown = seconds
                    .saturating_mul(1_000_000_000)
                    .saturating_add(u64::from(tv_nsec));
                state.feedback.record(*sent, shown)
            }
            feedback::Event::Discarded => state.feedback.discard(*sent),
            _ => (),
        }
    }
}
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { interface, .. } if interface == "wl_output" => {
                state.closed = true
            }
            wl_registry::Event::GlobalRemove { name } if state.outputs.ids.contains(&name) => {
                state.closed = true
            }
            _ => (),
        }
    }
}
delegate_noop!(State:ignore wl_compositor::WlCompositor);

delegate_noop!(State:ignore wl_region::WlRegion);
delegate_noop!(State:ignore wl_shm::WlShm);
delegate_noop!(State:ignore wl_shm_pool::WlShmPool);
impl Dispatch<wl_buffer::WlBuffer, AtomicBool> for State {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        released: &AtomicBool,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            released.store(true, Ordering::Release)
        }
    }
}
struct Buffer {
    object: wl_buffer::WlBuffer,
    file: File,
    size: (i32, i32),
}
delegate_noop!(State:ignore shell::ZwlrLayerShellV1);
impl Dispatch<layer::ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        l: &layer::ZwlrLayerSurfaceV1,
        e: layer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            layer::Event::Configure { serial, .. } => {
                l.ack_configure(serial);
                state.ready = true
            }
            layer::Event::Closed => state.closed = true,
            _ => (),
        }
    }
}
pub struct Halo {
    bounds: (i32, i32),
    deferred: bool,
    writable_needed: bool,
    paced: bool,
    presentation: Option<presentation::WpPresentation>,
    queue: EventQueue<State>,
    state: State,
    surface: wl_surface::WlSurface,
    layer: layer::ZwlrLayerSurfaceV1,
    buffer: Option<Buffer>,
    viewport: Option<wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport>,
    logical: (i32, i32),
    rendered_scale: Scale,
    spare: Vec<Buffer>,
    allocations: usize,
    shm: wl_shm::WlShm,
}
impl AsFd for Halo {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.queue.as_fd()
    }
}
fn fit((w, h): (i32, i32), bounds: (i32, i32), viewport: bool) -> (i32, i32) {
    if !viewport {
        return (w, h);
    }
    let ratio = (bounds.0 as f64 / w as f64)
        .min(bounds.1 as f64 / h as f64)
        .min(1.);
    (
        ((w as f64 * ratio).round() as i32).max(1),
        ((h as f64 * ratio).round() as i32).max(1),
    )
}
#[test]
fn long_chords_fit_small_outputs() {
    assert_eq!(fit((640, 312), (320, 480), true), (320, 156));
    assert_eq!(fit((640, 312), (1920, 1080), true), (640, 312));
}
const CURSOR_LAYER: &str = "hudv-cursor-preview";
const SIZE: i32 = 120;
fn margin(global: i32, origin: i32) -> i32 {
    global.saturating_sub(origin).saturating_sub(SIZE / 2)
}
impl Halo {
    pub fn new() -> Result<Self> {
        let mut bytes = Vec::new();
        for y in -60..60 {
            for x in -60..60 {
                let r = (2 * x + 1) * (2 * x + 1) + (2 * y + 1) * (2 * y + 1);
                let argb: u32 = match r {
                    0..=12996 => 0x30121f2f,
                    12997..=14400 => 0xff60a5fa,
                    _ => 0,
                };
                bytes.extend(argb.to_ne_bytes());
            }
        }
        let mut halo = Self::map((SIZE, SIZE), None, false, None, "hudv-phase0")?;
        halo.buffer = Some(Self::buffer(
            &halo.shm,
            &halo.queue.handle(),
            SIZE,
            SIZE,
            &bytes,
        )?);
        Ok(halo)
    }
    pub fn cursor(side: i32) -> Result<Self> {
        Self::map((side, side), None, true, None, CURSOR_LAYER)
    }
    pub fn spotlight(size: Point, output: &str) -> Result<Self> {
        let layer = Self::map(size, None, false, Some((output, size)), CURSOR_LAYER)?;
        if layer.viewport.is_none() {
            return Err("spotlight requires viewporter".into());
        }
        Ok(layer)
    }
    pub fn mask(&mut self, image: crate::render::Image) -> Result<()> {
        self.submit(image, self.bounds)
    }
    pub fn cursor_layer(side: i32, output: Option<&str>) -> Result<Self> {
        Self::map(
            (side, side),
            None,
            false,
            output.map(|name| (name, (i32::MAX, i32::MAX))),
            CURSOR_LAYER,
        )
    }
    pub fn center(&self, (x, y): Point) {
        let half = self.logical.0 / 2;
        self.layer
            .set_margin(y.saturating_sub(half), 0, 0, x.saturating_sub(half));
    }
    pub fn move_cursor(&mut self, point: Point, received: u64) -> Result<()> {
        self.center(point);
        let timing = Timing {
            frame: timestamp(),
            event: Some(received),
        };
        if let Some(presentation) = &self.presentation {
            presentation.feedback(&self.surface, &self.queue.handle(), timing);
        }
        if self.deferred {
            self.commit()?;
            self.deferred = false;
        } else {
            self.commit_position()?;
        }
        self.state.feedback.commit(timing, timestamp());
        Ok(())
    }
    pub fn commit_position(&mut self) -> Result<()> {
        // Layer margins are double-buffered. The original pixels stay attached.
        self.surface.frame(&self.queue.handle(), ());
        self.state.pending = true;
        self.surface.commit();
        self.flush()
    }
    pub fn hud(
        size: (i32, i32),
        hud: &crate::position::Hud,
        measure: bool,
        target: Option<(&str, (i32, i32))>,
    ) -> Result<Self> {
        Self::map(size, Some(hud), measure, target, "hudv-activity")
    }
    pub fn scale(&self) -> Scale {
        self.state.outputs.scale(self.surface.version())
    }
    pub fn needs_redraw(&self) -> bool {
        self.deferred || self.rendered_scale != self.scale()
    }
    pub fn defer(&mut self) {
        self.deferred = true;
    }
    fn map(
        (width, height): (i32, i32),
        hud: Option<&crate::position::Hud>,
        measure: bool,
        target: Option<(&str, (i32, i32))>,
        namespace: &str,
    ) -> Result<Self> {
        let c = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<State>(&c)?;
        let q = &queue.handle();
        let presentation = if measure {
            globals.bind(q, 1..=1, ()).ok()
        } else {
            None
        };
        let comp: wl_compositor::WlCompositor = globals.bind(q, 1..=6, ())?;
        let shm: wl_shm::WlShm = globals.bind(q, 1..=1, ())?;
        let layers: shell::ZwlrLayerShellV1 = globals.bind(q, 1..=4, ())?;
        let surface = comp.create_surface(q, ());
        let viewport = (hud.is_some() || namespace == CURSOR_LAYER)
            .then(|| output::setup(&globals, q, &surface))
            .flatten();
        let mut state = State::default();
        state.outputs.ids = globals.contents().with_list(|list| {
            list.iter()
                .filter(|g| g.interface == "wl_output")
                .map(|g| g.name)
                .collect()
        });
        let output = if let Some((name, _)) = target {
            queue.roundtrip(&mut state)?;
            state
                .outputs
                .names
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, o)| o)
        } else {
            None
        };
        if target.is_some()
            && output.is_none()
            && (namespace == CURSOR_LAYER || !state.outputs.names.is_empty())
        {
            return Err("selected output disconnected".into());
        }
        let bounds = target.map_or((i32::MAX, i32::MAX), |(_, b)| b);
        let (width, height) = fit((width, height), bounds, viewport.is_some());
        let layer = layers.get_layer_surface(
            &surface,
            output,
            shell::Layer::Overlay,
            namespace.into(),
            q,
            (),
        );
        let region = comp.create_region(q, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        layer.set_keyboard_interactivity(layer::KeyboardInteractivity::None);
        if let Some(hud) = hud {
            let anchor = hud.position.anchor();
            layer.set_anchor(anchor);
            let margin = |side, size: u16| {
                if anchor.contains(side) {
                    i32::from(size)
                } else {
                    0
                }
            };
            layer.set_margin(
                margin(layer::Anchor::Top, hud.margin_y),
                margin(layer::Anchor::Right, hud.margin_x),
                margin(layer::Anchor::Bottom, hud.margin_y),
                margin(layer::Anchor::Left, hud.margin_x),
            );
        } else {
            layer.set_anchor(layer::Anchor::Top | layer::Anchor::Left)
        }
        layer.set_exclusive_zone(-1);
        layer.set_size(width as u32, height as u32);
        surface.commit();
        while !state.ready && !state.closed {
            queue.blocking_dispatch(&mut state)?;
        }
        if state.closed {
            return Err("layer closed".into());
        }

        Ok(Self {
            bounds,
            deferred: true,
            writable_needed: false,
            paced: hud.is_some() || namespace == CURSOR_LAYER,
            presentation,
            queue,
            state,
            surface,
            layer,
            buffer: None,
            viewport,
            logical: (width, height),
            rendered_scale: Scale::default(),
            spare: Vec::new(),
            allocations: 0,
            shm,
        })
    }
    fn buffer(
        shm: &wl_shm::WlShm,
        q: &QueueHandle<State>,
        width: i32,
        height: i32,
        bytes: &[u8],
    ) -> Result<Buffer> {
        let mut file = File::from(rustix::fs::memfd_create(
            "halo",
            rustix::fs::MemfdFlags::CLOEXEC,
        )?);
        file.write_all(bytes)?;
        let pool = shm.create_pool(file.as_fd(), bytes.len() as i32, q, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            4 * width,
            wl_shm::Format::Argb8888,
            q,
            AtomicBool::new(false),
        );
        pool.destroy();
        Ok(Buffer {
            object: buffer,
            file,
            size: (width, height),
        })
    }
    pub fn measure(&mut self, image: crate::render::Image, stamp: Timing) -> Result<()> {
        if let Some(presentation) = &self.presentation {
            presentation.feedback(&self.surface, &self.queue.handle(), stamp);
        }
        self.replace(image)?;
        self.state.feedback.commit(stamp, timestamp());
        Ok(())
    }
    pub fn awaiting_feedback(&self) -> bool {
        self.presentation.is_some() && self.state.feedback.unresolved() != 0
    }
    pub fn report(&mut self, event_name: &str) -> Result<()> {
        self.queue.roundtrip(&mut self.state)?;
        if self.presentation.is_none() {
            println!("presentation_feedback=unavailable");
        }
        self.state.feedback.report(event_name);
        println!("buffer_allocations={}", self.allocations);
        Ok(())
    }
    pub fn replace(&mut self, image: crate::render::Image) -> Result<()> {
        self.deferred = false;
        let logical = fit(
            (image.width, image.height),
            self.bounds,
            self.viewport.is_some(),
        );
        self.submit(image, logical)
    }
    fn submit(&mut self, image: crate::render::Image, logical: Point) -> Result<()> {
        let size = (image.scale.px(image.width), image.scale.px(image.height));
        if self.logical != logical || self.buffer.is_none() || image.scale != self.rendered_scale {
            self.logical = logical;
            self.rendered_scale = image.scale;
            self.layer.set_size(logical.0 as u32, logical.1 as u32);
            if let Some(viewport) = &self.viewport {
                viewport.set_destination(logical.0, logical.1);
            } else if self.surface.version() >= 3 {
                self.surface.set_buffer_scale(image.scale.px(1));
            }
        }
        let next = if let Some(index) = self.spare.iter().position(|b| {
            b.size == size
                && b.object
                    .data::<AtomicBool>()
                    .is_some_and(|released| released.swap(false, Ordering::AcqRel))
        }) {
            let buffer = self.spare.swap_remove(index);
            buffer.file.write_all_at(&image.bytes, 0)?;
            buffer
        } else {
            self.allocations += 1;
            Self::buffer(
                &self.shm,
                &self.queue.handle(),
                size.0,
                size.1,
                &image.bytes,
            )?
        };
        if let Some(old) = self.buffer.replace(next) {
            if self.spare.len() >= 2 {
                self.spare.remove(0).object.destroy();
            }
            self.spare.push(old);
        }
        self.commit()
    }
    pub fn place(&mut self, (x, y): Point) -> Result<()> {
        self.layer.set_margin(margin(y, 0), 0, 0, margin(x, 0));
        self.commit()
    }
    pub fn pending(&self) -> bool {
        self.state.pending
    }
    pub fn display(&self) -> impl AsFd + '_ {
        self.queue.as_fd()
    }
    pub fn interests(&self) -> rustix::event::PollFlags {
        use rustix::event::PollFlags;
        if self.writable_needed {
            PollFlags::IN | PollFlags::OUT
        } else {
            PollFlags::IN
        }
    }
    fn flush(&mut self) -> Result<()> {
        self.writable_needed = match self.queue.flush() {
            Ok(()) => false,
            Err(wayland_client::backend::WaylandError::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                true
            }
            Err(e) => return Err(e.into()),
        };
        Ok(())
    }
    pub fn dispatch(&mut self, events: rustix::event::PollFlags) -> Result<()> {
        use rustix::event::PollFlags;
        if events.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) {
            return Err("display disconnected".into());
        }
        if events.contains(PollFlags::IN) {
            if let Some(guard) = self.queue.prepare_read() {
                guard.read()?;
            }
            self.queue.dispatch_pending(&mut self.state)?;
        }
        self.flush()?;
        if self.state.closed {
            return Err("layer closed".into());
        }
        Ok(())
    }
    fn commit(&mut self) -> Result<()> {
        if self.paced {
            self.surface.frame(&self.queue.handle(), ());
            self.state.pending = true;
        }
        let buffer = self.buffer.as_ref().ok_or("missing surface buffer")?;
        self.surface.attach(Some(&buffer.object), 0, 0);
        if self.surface.version() >= 4 {
            self.surface
                .damage_buffer(0, 0, buffer.size.0, buffer.size.1);
        } else {
            self.surface.damage(0, 0, self.logical.0, self.logical.1);
        }
        self.surface.commit();
        if self.paced {
            self.flush()?;
        } else {
            self.queue.roundtrip(&mut self.state)?;
        }
        if self.state.closed {
            return Err("layer closed".into());
        }
        Ok(())
    }
}
#[test]
fn logical_coordinates() {
    assert_eq!(margin(-1920, -1920), -60);
    assert_eq!(margin(-1, -1920), 1859);
    assert_eq!(margin(0, 0), -60);
    // A 2400px panel at 1.25 scale meets a scale-1 panel at logical x=0.
    for x in -60..=60 {
        for (origin, scale) in [(-1920, 1.25), (0, 1.0)] {
            let center = f64::from(margin(x, origin) + SIZE / 2) * scale;
            assert_eq!(center / scale + f64::from(origin), f64::from(x));
        }
    }
}

pub fn protocols() -> Result<()> {
    let c = Connection::connect_to_env()?;
    let (globals, _) = registry_queue_init::<State>(&c)?;
    globals.contents().with_list(|list| {
        for global in list {
            if [
                "pointer",
                "cursor",
                "ext_output_image_capture_source_manager",
                "ext_image_copy_capture_manager",
                "seat",
                "presentation",
                "session_lock",
                "fractional_scale",
                "viewporter",
                "wl_output",
            ]
            .iter()
            .any(|s| global.interface.contains(s))
            {
                println!("{} v{}", global.interface, global.version)
            }
        }
    });
    Ok(())
}
