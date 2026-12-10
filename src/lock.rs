//! `--lock`: a real screen locker through ext-session-lock-v1 (what hyprlock
//! and swaylock use). The compositor blanks every output and hands them to us;
//! the reveal plays on each one, and the password UI shows on any key press.
//!
//! If this process dies while locked the session stays locked (the compositor
//! shows its own fallback screen) — it fails closed, never open.
//!
//! `--lock-dry-run` runs the same thing on overlay layer-shell surfaces (one per
//! monitor, holding the keyboard) without creating a session lock, so nothing is
//! actually locked: the right password or Ctrl+Q quits.
//!
//! Both listen on a socket (ipc.rs) for `deadpixel --unlock`, which unlocks
//! without the password. Like the password, it can only end the lock, and only
//! this user can reach the socket ($XDG_RUNTIME_DIR/deadpixel is 0700).

use crate::ipc::Server;
use crate::lockui::{Key, LockUi};
use crate::renderer::{Pacer, Renderer};
use crate::wallpaper::gpu_surface;
use anyhow::{anyhow, Context, Result};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_session_lock,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    session_lock::{SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface, SessionLockSurfaceConfigure},
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface},
    Connection, QueueHandle,
};

enum Surf {
    Lock(SessionLockSurface),
    Layer(LayerSurface),
}

impl Surf {
    fn wl(&self) -> &wl_surface::WlSurface {
        match self {
            Surf::Lock(s) => s.wl_surface(),
            Surf::Layer(s) => s.wl_surface(),
        }
    }
}

struct Screen {
    // field order matters: the wgpu surface must drop before the wl_surface
    surface: wgpu::Surface<'static>,
    surf: Surf,
    output: wl_output::WlOutput,
    config: Option<wgpu::SurfaceConfiguration>,
    scale: i32,
    fresh: bool,
    pacer: Pacer,
    /// capture of this monitor from just before (see desk.rs)
    desk: Option<usize>,
}

struct App {
    conn: Connection,
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    seats: SeatState,
    keyboards: Vec<wl_keyboard::WlKeyboard>,
    pointers: Vec<wl_pointer::WlPointer>,
    mods: Modifiers,
    lock_state: SessionLockState,
    lock: Option<SessionLock>,
    /// set for --lock-dry-run
    layer_shell: Option<LayerShell>,
    renderer: Renderer,
    /// output name → captured desk
    desks: std::collections::HashMap<String, usize>,
    ui: LockUi,
    screens: Vec<Screen>,
    error: Option<anyhow::Error>,
    done: bool,
    /// `--unlock` came before the compositor confirmed the lock
    unlock_when_locked: bool,
}

impl App {
    fn add_screen(&mut self, qh: &QueueHandle<Self>, output: wl_output::WlOutput) -> Result<()> {
        if self.done || self.screens.iter().any(|s| s.output == output) {
            return Ok(());
        }
        let scale = self.outputs.info(&output).map(|i| i.scale_factor).unwrap_or(1);
        let wl = self.compositor.create_surface(qh);
        wl.set_buffer_scale(scale);
        let surf = if let Some(shell) = &self.layer_shell {
            let layer = shell.create_layer_surface(qh, wl, Layer::Overlay, Some("deadpixel-lock-dry-run"), Some(&output));
            layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
            layer.set_size(0, 0);
            layer.commit();
            Surf::Layer(layer)
        } else {
            // lock surfaces may (and should) exist before `locked` arrives: the
            // compositor waits for every output to show one before it locks
            match &self.lock {
                Some(lock) => Surf::Lock(lock.create_lock_surface(wl, &output, qh)),
                None => return Ok(()),
            }
        };
        let surface = gpu_surface(&self.conn, &self.renderer.gpu.instance, surf.wl())?;
        let desk = self.outputs.info(&output).and_then(|i| i.name).and_then(|n| self.desks.get(&n).copied());
        self.screens.push(Screen { surface, surf, output, config: None, scale, fresh: true, pacer: Pacer::new(self.renderer.fps), desk });
        Ok(())
    }

    fn index_of(&self, wl: &wl_surface::WlSurface) -> Option<usize> {
        self.screens.iter().position(|s| s.surf.wl() == wl)
    }

    fn configure_screen(&mut self, qh: &QueueHandle<Self>, wl: &wl_surface::WlSurface, (w, h): (u32, u32)) {
        let Some(i) = self.index_of(wl) else { return };
        if (w, h) == (0, 0) {
            return;
        }
        let s = &mut self.screens[i];
        let first = s.config.is_none();
        match self.renderer.gpu.configure(&s.surface, w * s.scale as u32, h * s.scale as u32) {
            Ok(c) => s.config = Some(c),
            Err(e) => return self.error = Some(e),
        }
        if first {
            self.draw(qh, i);
        }
    }

    fn draw(&mut self, qh: &QueueHandle<Self>, i: usize) {
        if self.done {
            return;
        }
        if self.ui.poll() {
            return self.unlock();
        }
        let s = &mut self.screens[i];
        let Some(config) = &s.config else { return };
        let wl = s.surf.wl();
        wl.frame(qh, wl.clone());
        if s.pacer.due() || s.fresh {
            s.fresh = false;
            let overlay = self.ui.overlay();
            self.renderer.set_overlay(&overlay);
            self.renderer.render_on(&s.surface, config, s.desk);
        } else {
            wl.commit();
        }
    }

    fn unlock(&mut self) {
        self.done = true;
        self.screens.clear();
        if let Some(lock) = self.lock.take() {
            lock.unlock();
        }
        let _ = self.conn.roundtrip(); // make sure the compositor saw it before we exit
    }

    /// A request on the socket, from `deadpixel --unlock`.
    fn request(&mut self, args: &[String]) -> Result<String> {
        match args {
            [cmd] if cmd == "unlock" => {
                match &self.lock {
                    // a lock can only be released once it's in place
                    Some(lock) if !lock.is_locked() => self.unlock_when_locked = true,
                    _ => self.unlock(),
                }
                Ok(String::new())
            }
            _ => Err(anyhow!("unknown request {args:?} (the lockscreen only takes `unlock`)")),
        }
    }
}

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: SessionLock) {
        // the surfaces were made right after the lock request; this only
        // catches an output that showed up in between
        if self.unlock_when_locked {
            return self.unlock();
        }
        let outputs: Vec<_> = self.outputs.outputs().collect();
        for o in outputs {
            if let Err(e) = self.add_screen(qh, o) {
                self.error = Some(e);
            }
        }
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        if !self.done {
            self.error = Some(anyhow!("the compositor refused the lock (is another locker running?)"));
        }
        self.done = true;
    }

    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, surface: SessionLockSurface, cfg: SessionLockSurfaceConfigure, _: u32) {
        self.configure_screen(qh, surface.wl_surface(), cfg.new_size);
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.screens.retain(|s| s.surf.wl() != layer.wl_surface());
        if self.screens.is_empty() {
            self.done = true;
        }
    }
    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        self.configure_screen(qh, layer.wl_surface(), cfg.new_size);
    }
}

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}

    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        let ctrl = self.mods.ctrl;
        let key = match event.keysym {
            Keysym::Return | Keysym::KP_Enter => Key::Enter,
            Keysym::BackSpace if ctrl => Key::ClearLine,
            Keysym::BackSpace => Key::Backspace,
            Keysym::Escape => Key::Escape,
            Keysym::u | Keysym::U if ctrl => Key::ClearLine,
            Keysym::q | Keysym::Q if ctrl && self.layer_shell.is_some() => {
                self.done = true; // dry run only: a real lock can't be quit
                return;
            }
            _ => match event.utf8.as_deref() {
                Some(text) if !ctrl && !self.mods.alt => {
                    for c in text.chars() {
                        self.ui.key(Key::Char(c));
                    }
                    return;
                }
                _ => Key::Other,
            },
        };
        self.ui.key(key);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, mods: Modifiers, _: u32) {
        self.ui.caps_lock = mods.caps_lock;
        self.mods = mods;
    }
}

/// No mouse cursor over the lockscreen: an empty cursor image on every enter.
impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            if let PointerEventKind::Enter { serial } = e.kind {
                pointer.set_cursor(serial, None, 0, 0);
            }
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Pointer {
            match self.seats.get_pointer(qh, &seat) {
                Ok(p) => self.pointers.push(p),
                Err(e) => eprintln!("deadpixel: no pointer on a seat: {e}"),
            }
        }
        if cap == Capability::Keyboard {
            match self.seats.get_keyboard(qh, &seat, None) {
                Ok(k) => self.keyboards.push(k),
                Err(e) => eprintln!("deadpixel: no keyboard on a seat: {e}"),
            }
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, _: Capability) {}
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, wl: &wl_surface::WlSurface, factor: i32) {
        if let Some(i) = self.index_of(wl) {
            // takes effect with the next configure
            self.screens[i].scale = factor;
            wl.set_buffer_scale(factor);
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
        // a monitor plugged in while locked has to be covered too
        if let Err(e) = self.add_screen(qh, output) {
            self.error = Some(e);
        }
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.screens.retain(|s| s.output != output);
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(App);
delegate_output!(App);
delegate_seat!(App);
delegate_keyboard!(App);
delegate_pointer!(App);
delegate_session_lock!(App);
delegate_layer!(App);
delegate_registry!(App);

/// `desks`: what each output showed at launch, by name (see desk.rs).
/// `server`: where `deadpixel --unlock` reaches it.
pub fn run(renderer: Renderer, ui: LockUi, dry_run: bool, desks: std::collections::HashMap<String, image::RgbaImage>, server: Option<Server>) -> Result<()> {
    let conn = Connection::connect_to_env().context("not running under Wayland")?;
    let (globals, mut queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor missing")?;

    let mut app = App {
        conn: conn.clone(),
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor,
        seats: SeatState::new(&globals, &qh),
        keyboards: Vec::new(),
        pointers: Vec::new(),
        mods: Modifiers::default(),
        lock_state: SessionLockState::new(&globals, &qh),
        lock: None,
        layer_shell: if dry_run { Some(LayerShell::bind(&globals, &qh).context("compositor has no wlr-layer-shell")?) } else { None },
        renderer,
        desks: Default::default(),
        ui,
        screens: Vec::new(),
        error: None,
        done: false,
        unlock_when_locked: false,
    };
    queue.roundtrip(&mut app)?; // learn the outputs and seats first
    app.renderer.prewarm();
    for (name, img) in desks {
        let i = app.renderer.add_desk(&img);
        app.desks.insert(name, i);
    }
    if !app.desks.is_empty() {
        app.renderer.timeline.open_over_screen();
    }
    if !dry_run {
        app.lock = Some(app.lock_state.lock(&qh).map_err(|_| anyhow!("the compositor doesn't support ext-session-lock-v1"))?);
    }
    // the reveal starts now, and every monitor gets its first frame right away
    app.renderer.timeline.restart();
    let outputs: Vec<_> = app.outputs.outputs().collect();
    for o in outputs {
        app.add_screen(&qh, o)?;
    }

    loop {
        queue.dispatch_pending(&mut app)?;
        if let Some(e) = app.error.take() {
            // keep the session locked: fail closed. The compositor shows its
            // fallback screen and a new locker can take over.
            return Err(e);
        }
        if app.done {
            return Ok(());
        }
        // frames stop coming while the monitors are off, so the socket is
        // watched alongside Wayland rather than between frames
        if crate::ipc::wait(&conn, &mut queue, server.as_ref())? {
            if let Some(server) = &server {
                server.serve(|args| app.request(&args));
            }
        }
    }
}
