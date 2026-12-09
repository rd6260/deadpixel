//! `--window`: a regular winit window (Wayland or X11).
//! Keys: Esc/q quit · f/F11 fullscreen · r/space replay the reveal.

use crate::renderer::{Pacer, Renderer};
use anyhow::Result;
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

struct App {
    renderer: Renderer,
    fullscreen: bool,
    window: Option<Arc<Window>>,
    surface: Option<wgpu::Surface<'static>>,
    config: Option<wgpu::SurfaceConfiguration>,
    error: Option<anyhow::Error>,
    pacer: Pacer,
}

impl App {
    fn resize(&mut self, w: u32, h: u32) {
        if let Some(surface) = &self.surface {
            match self.renderer.gpu.configure(surface, w, h) {
                Ok(c) => self.config = Some(c),
                Err(e) => self.error = Some(e),
            }
        }
    }
}

impl ApplicationHandler for App {
    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if let (StartCause::ResumeTimeReached { .. }, Some(w)) = (cause, &self.window) {
            w.request_redraw();
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes().with_title("deadpixel").with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0));
        if self.fullscreen {
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.error = Some(e.into());
                return el.exit();
            }
        };
        match self.renderer.gpu.instance.create_surface(window.clone()) {
            Ok(s) => self.surface = Some(s),
            Err(e) => {
                self.error = Some(e.into());
                return el.exit();
            }
        }
        let size = window.inner_size();
        self.window = Some(window.clone());
        self.resize(size.width, size.height);
        if self.error.is_some() {
            return el.exit();
        }
        self.renderer.timeline.restart();
        window.request_redraw();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => self.resize(size.width, size.height),
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key, state: ElementState::Pressed, repeat: false, .. }, .. } => {
                match logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) | Key::Character("q") => el.exit(),
                    Key::Named(NamedKey::F11) | Key::Character("f") => {
                        if let Some(w) = &self.window {
                            let fs = w.fullscreen().is_some();
                            w.set_fullscreen(if fs { None } else { Some(Fullscreen::Borderless(None)) });
                        }
                    }
                    Key::Named(NamedKey::Space) | Key::Character("r") => self.renderer.timeline.restart(),
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                let (Some(surface), Some(config), Some(w)) = (&self.surface, &self.config, &self.window) else { return };
                if self.pacer.due() {
                    el.set_control_flow(ControlFlow::Wait);
                    w.pre_present_notify(); // lets winit pace the next redraw to the display
                    self.renderer.render(surface, config);
                    w.request_redraw();
                } else {
                    // not due yet under --fps: sleep until it is (see new_events)
                    el.set_control_flow(ControlFlow::WaitUntil(self.pacer.next_at()));
                }
            }
            _ => {}
        }
    }
}

pub fn run(renderer: Renderer, fullscreen: bool) -> Result<()> {
    let event_loop = EventLoop::new()?;
    let pacer = Pacer::new(renderer.fps);
    let mut app = App { renderer, fullscreen, window: None, surface: None, config: None, error: None, pacer };
    event_loop.run_app(&mut app)?;
    // the surface must go before the window it draws into
    app.surface = None;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
