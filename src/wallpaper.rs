//! `--wallpaper`: a wlr-layer-shell surface on the background layer of every
//! output (or just `--output NAME`), the same mechanism mpvpaper/swww use.
//! Rendering is driven by frame callbacks, so a fully covered wallpaper costs
//! nothing on the GPU.
//!
//! It listens on a control socket (ipc.rs) for `deadpixel ctl`: the main loop
//! polls the Wayland connection and the socket together, so requests are
//! answered even while no frames are being drawn.

use crate::ipc::Server;
use crate::renderer::{Pacer, Renderer};
use crate::timeline::{End, Motion, Stage, Style, SRC_FROM, SRC_MEDIA};
use clap::ValueEnum;
use std::path::PathBuf;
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
use crate::power::{Power, PowerHandler};
use std::ptr::NonNull;
use std::time::{Duration, Instant};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_surface},
    Connection, Proxy, QueueHandle,
};

/// No frame callbacks for this long: the screen is covered or off.
const HIDDEN_AFTER: Duration = Duration::from_millis(500);

/// What `deadpixel ctl` can change that isn't kept in the renderer or timeline.
pub struct Settings {
    pub media: PathBuf,
    pub from: Option<PathBuf>,
    /// the --from picture, kept to restore it on replay (the renderer's copy is
    /// replaced by a still of the old video when switching media)
    pub from_img: Option<image::RgbaImage>,
    pub motion: Motion,
    pub edges: bool,
    pub font: Option<PathBuf>,
    pub ramp: String,
    pub video_width: u32,
}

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
    /// a frame callback is outstanding
    waiting: bool,
    /// when the compositor last said it was time to draw
    last_frame: Instant,
}

struct App {
    conn: Connection,
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    power: Power,
    renderer: Renderer,
    only: Option<String>,
    screens: Vec<Screen>,
    error: Option<anyhow::Error>,
    settings: Settings,
    quit: bool,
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

        self.screens.push(Screen { surface, layer, output, config: None, size: (0, 0), scale, fresh: true, pacer: Pacer::new(self.renderer.fps), opaque: false, waiting: false, last_frame: Instant::now() });
        self.power.watch(qh, &self.screens.last().unwrap().output);
        Ok(())
    }

    /// Whether any screen can be seen: one that is powered on and still gets
    /// frame callbacks (the compositor stops them for covered surfaces and
    /// switched-off monitors). When none can, the video is held.
    fn refresh_suspended(&mut self) {
        let now = Instant::now();
        let hidden = self.screens.iter().all(|s| self.power.is_off(&s.output) || now.duration_since(s.last_frame) > HIDDEN_AFTER);
        self.renderer.set_suspended(hidden);
    }

    /// How long the main loop may sleep: while the video plays, it has to wake
    /// up to notice that the frame callbacks stopped.
    fn wake_in(&self) -> Option<Duration> {
        (!self.renderer.is_suspended()).then_some(HIDDEN_AFTER / 2)
    }

    fn draw(&mut self, qh: &QueueHandle<Self>, i: usize) {
        let s = &mut self.screens[i];
        let Some(config) = &s.config else { return };
        if self.power.is_off(&s.output) {
            return; // nobody can see it; power_changed starts the loop again
        }
        let wl = s.layer.wl_surface();
        if !s.waiting {
            wl.frame(qh, wl.clone()); // fires at the next refresh
            s.waiting = true;
        }
        if s.pacer.due() || s.fresh {
            s.fresh = false;
            if s.opaque && self.renderer.shows_beneath() {
                wl.set_opaque_region(None); // replaying over the wallpaper beneath
                s.opaque = false;
            }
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

    /// Handle one `deadpixel ctl` request; the Ok text is printed by ctl.
    fn request(&mut self, args: &[String]) -> Result<String> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["get"] => Ok(crate::ipc::prop_names().iter().map(|p| format!("{p:<11} {}", self.prop(p))).collect::<Vec<_>>().join("\n")),
            ["get", prop] if crate::ipc::prop_names().contains(prop) => Ok(self.prop(prop)),
            ["set", prop, value] => self.set(prop, value),
            ["replay"] => {
                self.replay();
                Ok(String::new())
            }
            ["quit"] => {
                self.quit = true;
                Ok(String::new())
            }
            ["get", prop] | ["set", prop, ..] => Err(anyhow!("unknown property '{prop}' (known: {})", crate::ipc::prop_names().join(", "))),
            _ => Err(anyhow!("unknown request {:?}; try get, set, replay or quit", args.join(" "))),
        }
    }

    fn prop(&self, name: &str) -> String {
        let cfg = self.renderer.timeline.config();
        let secs = |v: f32| format!("{v}");
        match name {
            "media" => self.settings.media.display().to_string(),
            "from" => self.settings.from.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into()),
            "cells" => cfg.cells.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(","),
            "end" => name_of(cfg.end),
            "transition" => name_of(cfg.style),
            "motion" => name_of(self.settings.motion),
            "step" => secs(cfg.step),
            "hold" => secs(cfg.hold),
            "lead" => cfg.lead.map(secs).unwrap_or_else(|| "auto".into()),
            "cycle" => cfg.cycle.map(secs).unwrap_or_else(|| "off".into()),
            "edges" => if self.settings.edges { "on" } else { "off" }.into(),
            "fps" => format!("{}", self.renderer.fps),
            "font" => self.settings.font.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "default".into()),
            "ramp" => self.settings.ramp.clone(),
            _ => String::new(),
        }
    }

    fn set(&mut self, prop: &str, v: &str) -> Result<String> {
        const LATER: &str = "applies from the next reveal (deadpixel ctl replay to see it now)";
        let mut cfg = self.renderer.timeline.config().clone();
        let secs = |v: &str| -> Result<f32> {
            v.parse::<f32>().ok().filter(|x| x.is_finite() && *x >= 0.0).ok_or_else(|| anyhow!("'{v}' isn't a number of seconds"))
        };
        match prop {
            "media" => {
                let path = PathBuf::from(v);
                let max = self.renderer.max_dim();
                let media = crate::media::Media::probe(&path)?.start(self.settings.video_width.min(max), max)?;
                // what's on screen now opens the new reveal; a video has to be
                // frozen into a still first, since its source is being replaced
                let mut open = self.renderer.timeline.showing();
                if open.src == SRC_MEDIA {
                    open = match self.renderer.media_frame() {
                        Some(still) => {
                            self.renderer.set_from(Some(&still));
                            Stage { cell: open.cell, src: SRC_FROM }
                        }
                        None => Stage { cell: 0.0, src: crate::timeline::SRC_BLACK },
                    };
                }
                self.renderer.set_media(media);
                self.renderer.timeline.run_from(open);
                self.settings.media = path;
                Ok(String::new())
            }
            "from" => {
                if v == "none" {
                    self.settings.from = None;
                    self.settings.from_img = None;
                } else {
                    let path = PathBuf::from(v);
                    self.settings.from_img = Some(crate::media::load_image(&path, self.renderer.max_dim())?);
                    self.settings.from = Some(path);
                }
                Ok(LATER.into())
            }
            "cells" | "end" => {
                if prop == "cells" {
                    let cells: Vec<f32> = v.split(',').map(|c| c.trim().parse::<f32>()).collect::<Result<_, _>>().map_err(|_| anyhow!("cells: expected widths like 32,18,10,5"))?;
                    cfg.cells = cells.into_iter().filter(|c| *c >= 1.0).collect();
                } else {
                    cfg.end = End::from_str(v, true).map_err(|_| anyhow!("end: ascii or video"))?;
                }
                // reveal again, from what's showing into the new end state
                self.renderer.timeline.reconfigure(cfg);
                let now = self.renderer.timeline.showing();
                self.renderer.timeline.run_from(now);
                Ok(String::new())
            }
            "transition" => {
                cfg.style = Style::from_str(v, true).map_err(|_| anyhow!("transition: one of {}", names::<Style>()))?;
                self.renderer.timeline.reconfigure(cfg);
                Ok(LATER.into())
            }
            "step" | "hold" | "lead" | "cycle" => {
                match prop {
                    "step" => cfg.step = secs(v)?.max(0.1),
                    "hold" => cfg.hold = secs(v)?,
                    "lead" => cfg.lead = if v == "auto" { None } else { Some(secs(v)?) },
                    _ => cfg.cycle = if v == "off" { None } else { Some(secs(v)?) },
                }
                self.renderer.timeline.reconfigure(cfg);
                Ok(if prop == "cycle" { String::new() } else { LATER.into() })
            }
            "motion" => {
                let m = Motion::from_str(v, true).map_err(|_| anyhow!("motion: still or live"))?;
                self.renderer.set_motion(m);
                self.settings.motion = m;
                Ok(String::new())
            }
            "edges" => {
                let on = match v {
                    "on" | "true" | "yes" | "1" => true,
                    "off" | "false" | "no" | "0" => false,
                    _ => return Err(anyhow!("edges: on or off")),
                };
                self.renderer.set_edges(on);
                self.settings.edges = on;
                Ok(String::new())
            }
            "fps" => {
                let fps = v.parse::<f32>().ok().filter(|f| f.is_finite() && *f >= 1.0).ok_or_else(|| anyhow!("fps: a number, at least 1"))?;
                self.renderer.fps = fps;
                for s in &mut self.screens {
                    s.pacer = Pacer::new(fps);
                }
                Ok(String::new())
            }
            "font" | "ramp" => {
                let mut font = self.settings.font.clone();
                let mut ramp = self.settings.ramp.clone();
                if prop == "font" {
                    font = (v != "default").then(|| PathBuf::from(v));
                } else {
                    ramp = if v == "default" { crate::atlas::DEFAULT_RAMP.to_owned() } else { v.to_owned() };
                }
                let atlas = crate::atlas::build(&crate::atlas::find_font(font.as_deref())?, &ramp)?;
                self.renderer.set_atlas(&atlas);
                (self.settings.font, self.settings.ramp) = (font, ramp);
                Ok(String::new())
            }
            _ => Err(anyhow!("unknown property '{prop}' (known: {})", crate::ipc::prop_names().join(", "))),
        }
    }

    /// The whole reveal again, from the --from picture or the wallpaper beneath.
    fn replay(&mut self) {
        self.renderer.set_from(self.settings.from_img.as_ref());
        self.renderer.timeline.set_opening(self.settings.from_img.is_some());
        self.renderer.timeline.restart();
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
            self.screens[i].waiting = false;
            self.screens[i].last_frame = Instant::now();
            self.refresh_suspended();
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
        self.power.forget(&output);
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
crate::delegate_power!(App);

impl PowerHandler for App {
    fn power(&mut self) -> &mut Power {
        &mut self.power
    }
    fn power_changed(&mut self, qh: &QueueHandle<Self>, output: &wl_output::WlOutput) {
        for i in 0..self.screens.len() {
            if &self.screens[i].output == output {
                if !self.power.is_off(output) {
                    // woke up: count it as visible again and start drawing
                    self.screens[i].last_frame = Instant::now();
                    self.screens[i].fresh = true;
                }
                self.draw(qh, i);
            }
        }
        self.refresh_suspended();
    }
}

fn name_of(v: impl ValueEnum) -> String {
    v.to_possible_value().map(|p| p.get_name().to_owned()).unwrap_or_default()
}

fn names<T: ValueEnum>() -> String {
    T::value_variants().iter().map(|v| name_of(v.clone())).collect::<Vec<_>>().join(", ")
}

pub fn run(renderer: Renderer, only: Option<String>, settings: Settings, server: Server) -> Result<()> {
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
        power: Power::new(&globals, &qh),
        renderer,
        only,
        screens: Vec::new(),
        error: None,
        settings,
        quit: false,
    };

    // the first roundtrips announce the outputs, which creates the layers
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;
    if app.screens.is_empty() {
        let names: Vec<String> = app.outputs.outputs().filter_map(|o| app.outputs.info(&o)?.name).collect();
        return Err(anyhow!("no matching output; available: {}", names.join(", ")));
    }
    eprintln!("deadpixel: listening on {}", server.path().display());
    crate::detach::ready();

    loop {
        queue.dispatch_pending(&mut app)?;
        if let Some(e) = app.error.take() {
            return Err(e);
        }
        if app.screens.is_empty() || app.quit {
            return Ok(());
        }
        // wait for Wayland events or a ctl request, whichever comes first
        if crate::ipc::wait(&conn, &mut queue, Some(&server), app.wake_in())? {
            server.serve(|args| app.request(&args));
        }
        app.refresh_suspended();
    }
}
