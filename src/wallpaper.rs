//! Default mode: a wlr-layer-shell surface on the background layer of every
//! output (or just `--output NAME`), the same mechanism mpvpaper/swww use.
//! Rendering is driven by frame callbacks, so a fully covered wallpaper costs
//! nothing on the GPU.

use crate::renderer::{Pacer, Renderer};
use anyhow::{anyhow, Context, Result};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
};
use std::ptr::NonNull;
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_surface},
    Connection, Proxy, QueueHandle,
};

/// A wgpu surface drawing into a raw wl_surface. The caller must drop it
/// before the wl_surface and the connection.
pub fn gpu_surface(conn: &Connection, instance: &wgpu::Instance, wl: &wl_surface::WlSurface) -> Result<wgpu::Surface<'static>> {
    let display = NonNull::new(conn.backend().display_ptr() as *mut _).ok_or_else(|| anyhow!("null wl_display"))?;
    let surf = NonNull::new(wl.id().as_ptr() as *mut _).ok_or_else(|| anyhow!("null wl_surface"))?;
    // SAFETY: both handles stay valid while the caller keeps the surface and connection alive
    unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display)),
            raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(surf)),
        })
    }
    .context("creating a GPU surface")
}

struct Screen {
    // field order matters: the wgpu surface must drop before the wl_surface
    surface: wgpu::Surface<'static>,
    layer: LayerSurface,
    output: wl_output::WlOutput,
    config: Option<wgpu::SurfaceConfiguration>,
    size: (u32, u32),
    scale: i32,
    /// needs a frame right away (just configured), regardless of the fps cap
    fresh: bool,
    pacer: Pacer,
    /// told the compositor nothing shows through any more
    opaque: bool,
}

struct App {
    conn: Connection,
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    renderer: Renderer,
    only: Option<String>,
    screens: Vec<Screen>,
    error: Option<anyhow::Error>,
}

impl App {
    fn add_screen(&mut self, qh: &QueueHandle<Self>, output: wl_output::WlOutput) -> Result<()> {
        let info = self.outputs.info(&output);
        let name = info.as_ref().and_then(|i| i.name.clone()).unwrap_or_default();
        if self.only.as_deref().is_some_and(|o| o != name) {
            return Ok(());
        }
        let scale = info.map(|i| i.scale_factor).unwrap_or(1);

        let wl = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, wl, Layer::Background, Some("deadpixel"), Some(&output));
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0);
        layer.wl_surface().set_buffer_scale(scale);
        layer.commit();

        let surface = gpu_surface(&self.conn, &self.renderer.gpu.instance, layer.wl_surface())?;

        self.screens.push(Screen { surface, layer, output, config: None, size: (0, 0), scale, fresh: true, pacer: Pacer::new(self.renderer.fps), opaque: false });
        Ok(())
    }

    fn draw(&mut self, qh: &QueueHandle<Self>, i: usize) {
        let s = &mut self.screens[i];
        let Some(config) = &s.config else { return };
        let wl = s.layer.wl_surface();
        wl.frame(qh, wl.clone()); // fires at the next refresh
        if s.pacer.due() || s.fresh {
            s.fresh = false;
            if !s.opaque && !self.renderer.shows_beneath() {
                // from now on the wallpaper beneath ours is fully covered: say
                // so, and the compositor stops blending it in every frame
                if let Ok(region) = Region::new(&self.compositor) {
                    region.add(0, 0, i32::MAX, i32::MAX);
                    wl.set_opaque_region(Some(region.wl_region()));
                    s.opaque = true;
                }
            }
            self.renderer.render(&s.surface, config); // present() commits the frame request
        } else {
            wl.commit(); // nothing new to show yet: just wait for the next refresh
        }
    }

    fn reconfigure(&mut self, i: usize) {
        let s = &mut self.screens[i];
        let (w, h) = (s.size.0 * s.scale as u32, s.size.1 * s.scale as u32);
        match self.renderer.gpu.configure(&s.surface, w, h) {
            Ok(c) => s.config = Some(c),
            Err(e) => self.error = Some(e),
        }
    }

    fn index_of(&self, wl: &wl_surface::WlSurface) -> Option<usize> {
        self.screens.iter().position(|s| s.layer.wl_surface() == wl)
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, wl: &wl_surface::WlSurface, factor: i32) {
        if let Some(i) = self.index_of(wl) {
            self.screens[i].scale = factor;
            wl.set_buffer_scale(factor);
            self.reconfigure(i);
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, wl: &wl_surface::WlSurface, _: u32) {
        if let Some(i) = self.index_of(wl) {
            self.draw(qh, i);
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if let Err(e) = self.add_screen(qh, output) {
            self.error = Some(e);
        }
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.screens.retain(|s| s.output != output);
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.screens.retain(|s| &s.layer != layer);
    }
    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(i) = self.screens.iter().position(|s| &s.layer == layer) else { return };
        let first = self.screens[i].config.is_none();
        let (w, h) = cfg.new_size;
        if (w, h) == (0, 0) {
            return;
        }
        self.screens[i].size = (w, h);
        self.reconfigure(i);
        if first {
            self.draw(qh, i); // starts the frame-callback loop
        }
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(App);
delegate_output!(App);
delegate_layer!(App);
delegate_registry!(App);

pub fn run(renderer: Renderer, only: Option<String>) -> Result<()> {
    let conn = Connection::connect_to_env().context("not running under Wayland (use --window instead)")?;
    let (globals, mut queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor missing")?;
    let layer_shell = LayerShell::bind(&globals, &qh).context("compositor has no wlr-layer-shell (use --window)")?;

    let mut app = App {
        conn: conn.clone(),
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        renderer,
        only,
        screens: Vec::new(),
        error: None,
    };

    // the first roundtrips announce the outputs, which creates the layers
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;
    if app.screens.is_empty() {
        let names: Vec<String> = app.outputs.outputs().filter_map(|o| app.outputs.info(&o)?.name).collect();
        return Err(anyhow!("no matching output; available: {}", names.join(", ")));
    }

    loop {
        queue.blocking_dispatch(&mut app)?;
        if let Some(e) = app.error.take() {
            return Err(e);
        }
        if app.screens.is_empty() {
            return Ok(());
        }
    }
}
