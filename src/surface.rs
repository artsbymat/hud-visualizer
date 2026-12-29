use super::{Point, Result};
use std::{fs::File, io::Write, os::fd::AsFd};
use wayland_client::{
    delegate_noop,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_buffer, wl_compositor, wl_region, wl_registry, wl_shm, wl_shm_pool, wl_surface},
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1 as shell, zwlr_layer_surface_v1 as layer,
};
#[derive(Default)]
struct State {
    ready: bool,
    closed: bool,
}
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State:ignore wl_compositor::WlCompositor);
delegate_noop!(State:ignore wl_surface::WlSurface);
delegate_noop!(State:ignore wl_region::WlRegion);
delegate_noop!(State:ignore wl_shm::WlShm);
delegate_noop!(State:ignore wl_shm_pool::WlShmPool);
delegate_noop!(State:ignore wl_buffer::WlBuffer);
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
    queue: EventQueue<State>,
    state: State,
    surface: wl_surface::WlSurface,
    layer: layer::ZwlrLayerSurfaceV1,
    buffer: wl_buffer::WlBuffer,
    shm: wl_shm::WlShm,
}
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
        Self::map(
            crate::render::Image {
                width: SIZE,
                height: SIZE,
                bytes,
            },
            false,
        )
    }
    pub fn hud(image: crate::render::Image) -> Result<Self> {
        let mut panel = Self::map(image, true)?;
        panel.layer.set_margin(0, 32, 32, 0);
        panel.commit()?;
        Ok(panel)
    }
    fn map(image: crate::render::Image, hud: bool) -> Result<Self> {
        let crate::render::Image {
            width,
            height,
            bytes,
        } = image;
        let c = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<State>(&c)?;
        let q = &queue.handle();
        let comp: wl_compositor::WlCompositor = globals.bind(q, 1..=4, ())?;
        let shm: wl_shm::WlShm = globals.bind(q, 1..=1, ())?;
        let layers: shell::ZwlrLayerShellV1 = globals.bind(q, 1..=4, ())?;
        let surface = comp.create_surface(q, ());
        let layer = layers.get_layer_surface(
            &surface,
            None,
            shell::Layer::Overlay,
            if hud { "hudv-activity" } else { "hudv-phase0" }.into(),
            q,
            (),
        );
        let region = comp.create_region(q, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        layer.set_keyboard_interactivity(layer::KeyboardInteractivity::None);
        layer.set_anchor(if hud {
            layer::Anchor::Bottom | layer::Anchor::Right
        } else {
            layer::Anchor::Top | layer::Anchor::Left
        });
        layer.set_exclusive_zone(-1);
        layer.set_size(width as u32, height as u32);
        surface.commit();
        let mut state = State::default();
        while !state.ready && !state.closed {
            queue.blocking_dispatch(&mut state)?;
        }
        if state.closed {
            return Err("layer closed".into());
        }
        let buffer = Self::buffer(&shm, q, width, height, &bytes)?;
        Ok(Self {
            queue,
            state,
            surface,
            layer,
            buffer,
            shm,
        })
    }
    fn buffer(
        shm: &wl_shm::WlShm,
        q: &QueueHandle<State>,
        width: i32,
        height: i32,
        bytes: &[u8],
    ) -> Result<wl_buffer::WlBuffer> {
        let mut file = File::from(rustix::fs::memfd_create(
            "halo",
            rustix::fs::MemfdFlags::CLOEXEC,
        )?);
        file.write_all(bytes)?;
        let pool = shm.create_pool(file.as_fd(), bytes.len() as i32, q, ());
        let buffer =
            pool.create_buffer(0, width, height, 4 * width, wl_shm::Format::Argb8888, q, ());
        pool.destroy();
        Ok(buffer)
    }
    pub fn replace(&mut self, image: crate::render::Image) -> Result<()> {
        let next = Self::buffer(
            &self.shm,
            &self.queue.handle(),
            image.width,
            image.height,
            &image.bytes,
        )?;
        self.layer.set_size(image.width as u32, image.height as u32);
        self.buffer.destroy();
        self.buffer = next;
        self.commit()
    }
    pub fn place(&mut self, (x, y): Point) -> Result<()> {
        self.layer.set_margin(margin(y, 0), 0, 0, margin(x, 0));
        self.commit()
    }
    fn commit(&mut self) -> Result<()> {
        self.surface.attach(Some(&self.buffer), 0, 0);
        self.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
        self.queue.roundtrip(&mut self.state)?;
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
            if ["pointer", "cursor", "seat", "presentation", "session_lock"]
                .iter()
                .any(|s| global.interface.contains(s))
            {
                println!("{} v{}", global.interface, global.version)
            }
        }
    });
    Ok(())
}
