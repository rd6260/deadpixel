//! GPU side, shared by every front-end (window, wallpaper, and later a lockscreen):
//! textures for the "from" image, the media and the glyph atlas, plus one
//! full-screen pipeline per surface format.

use crate::atlas::{self, Atlas};
use crate::media::Media;
use crate::timeline::{Motion, Timeline};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub struct Gpu {
    /// surfaces get an alpha channel, so what's beneath can show through
    pub transparent: bool,
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Gpu {
    pub fn new(high_performance: bool) -> Result<Self> {
        // Vulkan alone starts 40-60 ms faster than with OpenGL (EGL) set up
        // alongside it; GL is only the fallback
        let mut last = None;
        for backends in [wgpu::Backends::PRIMARY, wgpu::Backends::GL] {
            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends, ..Default::default() });
            let found = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: if high_performance {
                    wgpu::PowerPreference::HighPerformance
                } else {
                    wgpu::PowerPreference::LowPower
                },
                compatible_surface: None,
                force_fallback_adapter: false,
            }));
            match found {
                Ok(adapter) => return Self::with_adapter(instance, adapter),
                Err(e) => last = Some(e),
            }
        }
        Err(last.map(anyhow::Error::from).unwrap_or_else(|| anyhow!("no GPU adapter")))
    }

    fn with_adapter(instance: wgpu::Instance, adapter: wgpu::Adapter) -> Result<Self> {
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("deadpixel"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))?;
        Ok(Self { transparent: false, instance, adapter, device, queue })
    }

    pub fn max_texture(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    /// Configure `surface` for `w`×`h`, preferring a non-sRGB format and a
    /// present mode that never blocks.
    pub fn configure(&self, surface: &wgpu::Surface, w: u32, h: u32) -> Result<wgpu::SurfaceConfiguration> {
        let caps = surface.get_capabilities(&self.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| anyhow!("surface isn't supported by the {} adapter", self.adapter.get_info().name))?;
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: w.max(1),
            height: h.max(1),
            present_mode,
            alpha_mode: if self.transparent && caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
                wgpu::CompositeAlphaMode::PreMultiplied
            } else if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
                wgpu::CompositeAlphaMode::Opaque
            } else {
                caps.alpha_modes[0]
            },
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&self.device, &config);
        Ok(config)
    }
}

/// The `--fps` cap for one surface. Every surface (each monitor, the window)
/// keeps its own, because each is driven by its own display's refreshes.
pub struct Pacer {
    interval: Duration,
    next: Instant,
}

impl Pacer {
    pub fn new(fps: f32) -> Self {
        Self { interval: Duration::from_secs_f64(1.0 / fps.max(1.0) as f64), next: Instant::now() }
    }

    /// Whether it's time for the next frame. Meant to be asked once per display
    /// refresh; a little slack keeps e.g. 60 fps on a 144 Hz panel from
    /// collapsing to every third refresh (48 fps).
    pub fn due(&mut self) -> bool {
        let now = Instant::now();
        if now + self.interval / 5 < self.next {
            return false;
        }
        self.next += self.interval;
        if self.next + self.interval < now {
            self.next = now + self.interval;
        }
        true
    }

    pub fn next_at(&self) -> Instant {
        self.next
    }
}

/// The lock prompt for this frame (see lockui::Overlay); sizes in px at 1080p.
#[derive(Default, Clone, Copy)]
struct UiParams {
    alpha: f32,
    cols: f32,
    rows: f32,
    style: f32,
    shake: f32,
    state: f32,
    center_row: f32,
    grow: f32,
    clock: f32,
}

fn sigil_texture(gpu: &Gpu, s: Option<&crate::sigil::Sigil>) -> wgpu::Texture {
    let (w, h, levels) = s.map(|s| (s.width, s.height, s.mips.len() as u32)).unwrap_or((1, 1, 1));
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sigil"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let empty = [vec![0u8, 255, 0, 0]];
    let mips = s.map(|s| s.mips.as_slice()).unwrap_or(&empty);
    for (level, data) in mips.iter().enumerate() {
        let (lw, lh) = ((w >> level).max(1), (h >> level).max(1));
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(lw * 4), rows_per_image: Some(lh) },
            wgpu::Extent3d { width: lw, height: lh, depth_or_array_layers: 1 },
        );
    }
    tex
}

const UI_COLS: u32 = 64;
const UI_ROWS: u32 = 16;
/// Lockscreen UI glyph width in px at 1080p
const UI_CELL: f32 = 13.0;

pub struct Options {
    pub motion: Motion,
    pub edges: bool,
    pub fps: f32,
    /// artwork for `--prompt sigil`
    pub sigil: Option<crate::sigil::Sigil>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms([[f32; 4]; 10]);

pub struct Renderer {
    pub gpu: Gpu,
    pub timeline: Timeline,
    motion: Motion,
    /// nothing can be seen (screens off or covered): hold the video
    suspended: bool,
    media: Media,
    /// Y, U, V planes
    planes: [wgpu::Texture; 3],
    from_size: (u32, u32),
    ramp: u32,
    ui_base: u32,
    edges: bool,
    ui: UiParams,
    /// sigil texture size and anchor, px at 1080p
    sigil_dims: [f32; 4],
    /// seconds the sigil takes to grow in
    sigil_grow: f32,
    ui_tex: wgpu::Texture,
    /// whether the last frame showed what's beneath anywhere (see SRC_BENEATH)
    beneath: bool,
    pub fps: f32,
    uniform: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    /// bindings with a black desk; `desks` has one per captured screen
    bind_group: wgpu::BindGroup,
    bound: Bound,
    /// black stand-in for the desk binding, and the captured desks themselves
    no_desk: wgpu::Texture,
    desk_tex: Vec<wgpu::Texture>,
    desks: Vec<wgpu::BindGroup>,
    module: wgpu::ShaderModule,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
}

/// Resources the bind groups are made of, besides the per-frame ones.
struct Bound {
    from: wgpu::Texture,
    atlas: wgpu::Texture,
    sigil: wgpu::Texture,
    media_samp: wgpu::Sampler,
    atlas_samp: wgpu::Sampler,
}

fn make_bind_group(d: &wgpu::Device, layout: &wgpu::BindGroupLayout, uniform: &wgpu::Buffer, b: &Bound, planes: &[wgpu::Texture; 3], ui: &wgpu::Texture, desk: &wgpu::Texture) -> wgpu::BindGroup {
    let views: Vec<wgpu::TextureView> = [&b.from, &planes[0], &b.atlas, &planes[1], &planes[2], ui, &b.sigil, desk].iter().map(|t| t.create_view(&Default::default())).collect();
    fn tex(binding: u32, v: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
        wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(v) }
    }
    d.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&b.media_samp) },
            tex(2, &views[0]),
            tex(3, &views[1]),
            tex(4, &views[2]),
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&b.atlas_samp) },
            tex(6, &views[3]),
            tex(7, &views[4]),
            tex(8, &views[5]),
            tex(9, &views[6]),
            tex(10, &views[7]),
        ],
    })
}

fn rgba_texture(gpu: &Gpu, label: &str, w: u32, h: u32, data: Option<&[u8]>) -> wgpu::Texture {
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    if let Some(d) = data {
        write_rgba(gpu, &tex, w, h, d);
    }
    tex
}

fn plane_texture(gpu: &Gpu, label: &str, w: u32, h: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// Upload a packed YUV 4:2:0 frame into the three plane textures.
fn write_yuv(gpu: &Gpu, planes: &[wgpu::Texture; 3], w: u32, h: u32, data: &[u8]) {
    let (cw, ch) = (w / 2, h / 2);
    let sizes = [(w, h), (cw, ch), (cw, ch)];
    let mut off = 0usize;
    for (tex, (pw, ph)) in planes.iter().zip(sizes) {
        let len = (pw * ph) as usize;
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &data[off..off + len],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pw), rows_per_image: Some(ph) },
            wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
        );
        off += len;
    }
}

fn write_rgba(gpu: &Gpu, tex: &wgpu::Texture, w: u32, h: u32, data: &[u8]) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

fn atlas_texture(gpu: &Gpu, a: &Atlas) -> wgpu::Texture {
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("glyph atlas"),
        size: wgpu::Extent3d { width: a.width, height: a.height, depth_or_array_layers: 1 },
        mip_level_count: a.mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, data) in a.mips.iter().enumerate() {
        let (w, h) = (a.width >> level, a.height >> level);
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
    tex
}

impl Renderer {
    pub fn new(gpu: Gpu, media: Media, from: Option<image::RgbaImage>, atlas: &Atlas, timeline: Timeline, opts: Options) -> Self {
        let d = &gpu.device;
        let (from_tex, from_size) = match &from {
            Some(img) => (rgba_texture(&gpu, "from", img.width(), img.height(), Some(img.as_raw())), img.dimensions()),
            None => (rgba_texture(&gpu, "from", 1, 1, Some(&[0, 0, 0, 255])), (1, 1)),
        };
        let (mw, mh) = (media.width, media.height);
        let planes = [plane_texture(&gpu, "y", mw, mh), plane_texture(&gpu, "u", mw / 2, mh / 2), plane_texture(&gpu, "v", mw / 2, mh / 2)];
        let atlas_tex = atlas_texture(&gpu, atlas);
        let sigil_tex = sigil_texture(&gpu, opts.sigil.as_ref());
        let sigil_dims = opts.sigil.as_ref().map(|s| [s.width as f32, s.height as f32, s.anchor.0, s.anchor.1]).unwrap_or([1.0; 4]);
        let ui_tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lock ui"),
            size: wgpu::Extent3d { width: UI_COLS, height: UI_ROWS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let uniform = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let linear = |mip| {
            d.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: mip,
                ..Default::default()
            })
        };
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let samp_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                samp_entry(1),
                tex_entry(2),
                tex_entry(3),
                tex_entry(4),
                samp_entry(5),
                tex_entry(6),
                tex_entry(7),
                tex_entry(8),
                tex_entry(9),
                tex_entry(10),
            ],
        });
        let bound = Bound {
            from: from_tex,
            atlas: atlas_tex,
            sigil: sigil_tex,
            media_samp: linear(wgpu::FilterMode::Nearest),
            atlas_samp: linear(wgpu::FilterMode::Linear),
        };
        let no_desk = rgba_texture(&gpu, "desk", 1, 1, Some(&[0, 0, 0, 255]));
        let bind_group = make_bind_group(d, &layout, &uniform, &bound, &planes, &ui_tex, &no_desk);
        let module = d.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));

        Self {
            gpu,
            timeline,
            motion: opts.motion,
            suspended: false,
            media,
            planes,
            from_size,
            ramp: atlas.ramp,
            ui_base: atlas.ui_base,
            ui: UiParams::default(),
            sigil_dims,
            sigil_grow: opts.sigil.as_ref().map(|s| s.grow_secs).unwrap_or(1.0),
            ui_tex,
            beneath: true,
            edges: opts.edges,
            fps: opts.fps,
            uniform,
            layout,
            bind_group,
            bound,
            no_desk,
            desk_tex: Vec::new(),
            desks: Vec::new(),
            module,
            pipelines: HashMap::new(),
        }
    }

    fn pipeline(&mut self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        let (d, module, layout) = (&self.gpu.device, &self.module, &self.layout);
        self.pipelines.entry(format).or_insert_with(|| {
            let pl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[layout], push_constant_ranges: &[] });
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ascii"),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview: None,
                cache: None,
            })
        })
    }

    fn update(&mut self, width: u32, height: u32, format: wgpu::TextureFormat) {
        // startup doesn't wait for the video; if it's still not decoding by
        // the first pass, stay on the opening picture instead of revealing
        // glyphs of nothing
        if !self.media.has_uploaded() && !self.media.has_frame() {
            self.timeline.hold_at_lead();
        }
        let s = self.timeline.state();
        let see = |src: f32| src == crate::timeline::SRC_BENEATH;
        self.beneath = see(s.a.src) || see(s.b.src);
        let frozen = self.motion == Motion::Still && s.revealing && self.media.has_uploaded();
        self.media.set_paused(frozen || self.suspended);
        let (gpu, planes, (mw, mh)) = (&self.gpu, &self.planes, (self.media.width, self.media.height));
        if !frozen {
            self.media.with_new_frame(|data| write_yuv(gpu, planes, mw, mh, data));
        }

        let (w, h) = (width as f32, height as f32);
        let k = h / 1080.0; // cell sizes are given at 1080p
        let u = Uniforms([
            [w, h, s.time, s.progress],
            [s.a.cell * k, s.b.cell * k, s.a.src, s.b.src],
            [self.from_size.0 as f32, self.from_size.1 as f32, mw as f32, mh as f32],
            [self.ramp as f32, atlas::COLS as f32, atlas::GW as f32, atlas::GH as f32],
            [format.is_srgb() as u32 as f32, s.seed, s.pattern, 0.0],
            [self.edges as u32 as f32, s.from_fade, s.origin.0, s.origin.1],
            [self.ui.alpha, self.ui.cols, self.ui.rows, self.ui_base as f32],
            [UI_CELL * k, self.ui.style, self.ui.shake * k, self.ui.state],
            [self.ui.center_row, self.ui.grow, self.ui.clock, self.sigil_grow],
            [self.sigil_dims[0] * k, self.sigil_dims[1] * k, self.sigil_dims[2] * k, self.sigil_dims[3] * k],
        ]);
        self.gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
    }

    /// Whether the last frame let anything beneath show through; once false
    /// it stays false, and the surface can be marked opaque.
    pub fn shows_beneath(&self) -> bool {
        self.beneath
    }

    /// Use `img` (what the screen showed before we took over) as a starting
    /// point the opening picture fades in from. Returns the handle for `render_on`.
    pub fn add_desk(&mut self, img: &image::RgbaImage) -> usize {
        let tex = rgba_texture(&self.gpu, "desk", img.width(), img.height(), Some(img.as_raw()));
        let bg = make_bind_group(&self.gpu.device, &self.layout, &self.uniform, &self.bound, &self.planes, &self.ui_tex, &tex);
        self.desk_tex.push(tex);
        self.desks.push(bg);
        self.desks.len() - 1
    }

    /// Bind groups hold texture views, so they're rebuilt whenever one of the
    /// textures is replaced.
    fn rebind(&mut self) {
        let d = &self.gpu.device;
        self.bind_group = make_bind_group(d, &self.layout, &self.uniform, &self.bound, &self.planes, &self.ui_tex, &self.no_desk);
        self.desks = self.desk_tex.iter().map(|t| make_bind_group(d, &self.layout, &self.uniform, &self.bound, &self.planes, &self.ui_tex, t)).collect();
    }

    /// Switch to another video or image (its first frame shows once decoded;
    /// see `update` for the hold until then).
    pub fn set_media(&mut self, media: Media) {
        let (mw, mh) = (media.width, media.height);
        if (mw, mh) != (self.media.width, self.media.height) {
            let gpu = &self.gpu;
            self.planes = [plane_texture(gpu, "y", mw, mh), plane_texture(gpu, "u", mw / 2, mh / 2), plane_texture(gpu, "v", mw / 2, mh / 2)];
        }
        media.set_paused(self.suspended);
        self.media = media; // drops the old one, which stops its ffmpeg
        self.rebind();
    }

    /// The media's newest frame as an image, e.g. to keep showing it while
    /// switching to something else.
    pub fn media_frame(&self) -> Option<image::RgbaImage> {
        self.media.frame_rgba()
    }

    /// Replace the opening picture (None: black).
    pub fn set_from(&mut self, img: Option<&image::RgbaImage>) {
        let (tex, size) = match img {
            Some(img) => (rgba_texture(&self.gpu, "from", img.width(), img.height(), Some(img.as_raw())), img.dimensions()),
            None => (rgba_texture(&self.gpu, "from", 1, 1, Some(&[0, 0, 0, 255])), (1, 1)),
        };
        self.bound.from = tex;
        self.from_size = size;
        self.rebind();
    }

    /// Draw with another glyph set (font or ramp).
    pub fn set_atlas(&mut self, atlas: &Atlas) {
        self.bound.atlas = atlas_texture(&self.gpu, atlas);
        self.ramp = atlas.ramp;
        self.ui_base = atlas.ui_base;
        self.rebind();
    }

    pub fn set_edges(&mut self, on: bool) {
        self.edges = on;
    }

    /// Hold the video while nothing shows it (every screen off or covered), so
    /// ffmpeg blocks on its pipe and uses no CPU. It resumes with the next
    /// rendered frame once this is cleared.
    pub fn set_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
        if suspended {
            self.media.set_paused(true);
        }
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    pub fn set_motion(&mut self, motion: Motion) {
        self.motion = motion;
    }

    /// Largest size an image or video frame is uploaded at.
    pub fn max_dim(&self) -> u32 {
        self.gpu.max_texture().min(crate::media::MAX_DIM)
    }

    fn encode(&mut self, view: &wgpu::TextureView, format: wgpu::TextureFormat, desk: Option<usize>) -> wgpu::CommandEncoder {
        let pipeline = self.pipeline(format).clone();
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, desk.and_then(|i| self.desks.get(i)).unwrap_or(&self.bind_group), &[]);
            pass.draw(0..3, 0..1);
        }
        enc
    }

    /// Set the lockscreen UI drawn on top of every following frame.
    pub fn set_overlay(&mut self, o: &crate::lockui::Overlay) {
        let (cols, rows) = (o.cols.min(UI_COLS), o.rows.min(UI_ROWS));
        let mut data = vec![0u8; (UI_COLS * UI_ROWS * 2) as usize];
        for r in 0..rows {
            for c in 0..cols {
                let cell = o.cells[(r * o.cols + c) as usize];
                let i = ((r * UI_COLS + c) * 2) as usize;
                data[i..i + 2].copy_from_slice(&cell);
            }
        }
        self.gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.ui_tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(UI_COLS * 2), rows_per_image: Some(UI_ROWS) },
            wgpu::Extent3d { width: UI_COLS, height: UI_ROWS, depth_or_array_layers: 1 },
        );
        self.ui = UiParams {
            alpha: o.alpha,
            cols: cols as f32,
            rows: rows as f32,
            style: o.style,
            shake: o.shake,
            state: o.state,
            center_row: o.center_row,
            grow: o.grow,
            clock: o.clock,
        };
    }

    /// Draw one frame into `surface` and present it.
    pub fn render(&mut self, surface: &wgpu::Surface, config: &wgpu::SurfaceConfiguration) {
        self.render_on(surface, config, None);
    }

    /// Like `render`, fading in from the screen captured as `desk`. Returns
    /// whether a frame was presented; if not, nothing was committed.
    pub fn render_on(&mut self, surface: &wgpu::Surface, config: &wgpu::SurfaceConfiguration, desk: Option<usize>) -> bool {
        self.update(config.width, config.height, config.format);
        let frame = match surface.get_current_texture() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("deadpixel: no frame to draw into: {e}");
                if matches!(e, wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) {
                    surface.configure(&self.gpu.device, config);
                }
                return false;
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let enc = self.encode(&view, config.format, desk);
        self.gpu.queue.submit([enc.finish()]);
        frame.present();
        true
    }

    /// Render offscreen at a pinned timeline time and return RGBA pixels.
    pub fn snapshot(&mut self, width: u32, height: u32, time: f32, desk: Option<usize>) -> Result<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let tex = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row = (width * 4).div_ceil(256) * 256;
        let buf = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.timeline.pin(time);
        self.update(width, height, format);
        let mut enc = self.encode(&tex.create_view(&Default::default()), format, desk);
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) } },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.gpu.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.gpu.device.poll(wgpu::PollType::Wait)?;
        let data = buf.slice(..).get_mapped_range();
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height as usize {
            out.extend_from_slice(&data[y * row as usize..y * row as usize + width as usize * 4]);
        }
        Ok(out)
    }

    /// Get the first frame cheap: wait for the media, upload it, and build the
    /// pipelines for the usual surface formats by drawing a tiny frame
    /// offscreen. The lockscreen does this before locking, so the first frame
    /// on each monitor doesn't stall on shader compilation.
    /// Build the pipelines and run the shader once, so the first real frame
    /// isn't held up by it. Doesn't wait for the video (see `update`).
    pub fn prewarm(&mut self) {
        for format in [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm] {
            let tex = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("prewarm"),
                size: wgpu::Extent3d { width: 64, height: 36, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.update(64, 36, format);
            let enc = self.encode(&tex.create_view(&Default::default()), format, None);
            self.gpu.queue.submit([enc.finish()]);
        }
        let _ = self.gpu.device.poll(wgpu::PollType::Wait);
    }

    pub fn wait_for_media(&mut self) {
        for _ in 0..200 {
            if self.media.has_frame() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
}
