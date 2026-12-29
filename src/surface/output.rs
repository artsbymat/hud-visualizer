use super::*;
use crate::render::Scale;
use wayland_client::protocol::wl_output;
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1 as manager, wp_fractional_scale_v1 as fractional,
    },
    viewporter::client::{wp_viewport, wp_viewporter},
};

delegate_noop!(State:ignore manager::WpFractionalScaleManagerV1);
delegate_noop!(State:ignore wp_viewporter::WpViewporter);
delegate_noop!(State:ignore wp_viewport::WpViewport);

#[derive(Default)]
pub(super) struct Outputs {
    pub(super) ids: Vec<u32>,
    pub(super) names: Vec<(String, wl_output::WlOutput)>,
    entered: Vec<wl_output::WlOutput>,
    preferred: Option<Scale>,
    integer: Option<i32>,
}
impl Outputs {
    pub(super) fn scale(&self, version: u32) -> Scale {
        if let Some(scale) = self.preferred {
            return scale;
        }
        if version < 3 {
            return Scale::default();
        }
        let factor = self
            .integer
            .or_else(|| {
                self.entered
                    .iter()
                    .filter_map(|o| o.data::<std::sync::atomic::AtomicI32>())
                    .map(|f| f.load(Ordering::Relaxed))
                    .max()
            })
            .unwrap_or(1);
        Scale::new(factor.clamp(1, 4) as u32 * 120)
    }
}
pub(super) fn setup(
    globals: &wayland_client::globals::GlobalList,
    q: &QueueHandle<State>,
    surface: &wl_surface::WlSurface,
) -> Option<wp_viewport::WpViewport> {
    globals.contents().with_list(|list| {
        for g in list.iter().filter(|g| g.interface == "wl_output") {
            globals.registry().bind::<wl_output::WlOutput, _, _>(
                g.name,
                g.version.min(4),
                q,
                std::sync::atomic::AtomicI32::new(1),
            );
        }
    });
    let manager: manager::WpFractionalScaleManagerV1 = globals.bind(q, 1..=1, ()).ok()?;
    let viewporter: wp_viewporter::WpViewporter = globals.bind(q, 1..=1, ()).ok()?;
    manager.get_fractional_scale(surface, q, ());
    Some(viewporter.get_viewport(surface, q, ()))
}
impl Dispatch<fractional::WpFractionalScaleV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &fractional::WpFractionalScaleV1,
        e: fractional::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let fractional::Event::PreferredScale { scale } = e {
            s.outputs.preferred = Some(Scale::new(scale));
        }
    }
}
impl Dispatch<wl_output::WlOutput, std::sync::atomic::AtomicI32> for State {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        e: wl_output::Event,
        factor: &std::sync::atomic::AtomicI32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = e {
            state.outputs.names.push((name, output.clone()));
            return;
        }
        if let wl_output::Event::Scale { factor: value } = e {
            factor.store(value, Ordering::Relaxed);
        }
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_surface::WlSurface,
        e: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_surface::Event::Enter { output } => s.outputs.entered.push(output),
            wl_surface::Event::Leave { output } => s.outputs.entered.retain(|o| o != &output),
            wl_surface::Event::PreferredBufferScale { factor } => s.outputs.integer = Some(factor),
            _ => (),
        }
    }
}
