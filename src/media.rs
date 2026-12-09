//! Media sources, always delivered as planar YUV 4:2:0 (BT.709, limited range):
//! video streams straight out of `ffmpeg` in that format (no RGB conversion,
//! 1.5 bytes/pixel over the pipe), and still images are converted once at load.
//!
//! Video is paced by our own clock rather than ffmpeg's `-re`: the reader
//! thread hands out one frame per frame interval, and while paused it simply
//! stops reading, so ffmpeg blocks on the full pipe and playback resumes on the
//! very next frame instead of jumping ahead.

use anyhow::{anyhow, bail, Context, Result};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "gif"];

pub struct Frame {
    pub serial: u64,
    /// Y plane (w*h), then U and V planes (w/2 * h/2 each)
    pub data: Vec<u8>,
}

pub struct Media {
    pub width: u32,
    pub height: u32,
    latest: Arc<Mutex<Frame>>,
    paused: Arc<AtomicBool>,
    uploaded: u64,
    child: Option<Child>,
}

/// What `Media::probe` found out, before anything is decoded.
pub enum Probe {
    /// a still image, already loaded (at most `MAX_DIM` on a side)
    Image(image::RgbaImage),
    Video { path: std::path::PathBuf, width: u32, height: u32, interval: Duration },
}

/// Largest texture side deadpixel uses; GPUs it runs on all allow at least this
/// much, `Probe::start` scales down further if one doesn't.
pub const MAX_DIM: u32 = 4096;

impl Media {
    /// Look at `path` (ffprobe for a video, a full decode for an image). Safe
    /// to run on any thread, unlike `Probe::start`.
    pub fn probe(path: &Path) -> Result<Probe> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if IMAGE_EXTS.contains(&ext.as_str()) {
            return Ok(Probe::Image(load_image(path, MAX_DIM)?));
        }
        if !path.is_file() {
            bail!("no such file: {}", path.display());
        }
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,avg_frame_rate", "-of", "csv=p=0"])
            .arg(path)
            .output()
            .context("running ffprobe (is ffmpeg installed?)")?;
        let txt = String::from_utf8_lossy(&probe.stdout);
        let fields: Vec<&str> = txt.trim().split(',').map(str::trim).collect();
        let (Some(Ok(w)), Some(Ok(h))) = (fields.first().map(|v| v.parse::<u32>()), fields.get(1).map(|v| v.parse::<u32>())) else {
            bail!("ffprobe couldn't find a video stream in {}", path.display());
        };
        let fps = fields.get(2).and_then(|r| {
            let (n, d) = r.split_once('/')?;
            let (n, d) = (n.parse::<f64>().ok()?, d.parse::<f64>().ok()?);
            (n > 0.0 && d > 0.0).then(|| n / d)
        });
        let interval = Duration::from_secs_f64(1.0 / fps.unwrap_or(30.0).clamp(1.0, 240.0));
        Ok(Probe::Video { path: path.to_owned(), width: w, height: h, interval })
    }
}

impl Probe {
    /// Start decoding. Call this from the main thread: ffmpeg is tied to the
    /// thread that starts it (PR_SET_PDEATHSIG fires when that *thread* exits),
    /// so starting it from a short-lived helper would kill it right away.
    pub fn start(self, max_width: u32, max_dim: u32) -> Result<Media> {
        let (path, w, h, interval) = match self {
            Probe::Image(img) => {
                let img = fit(img, max_dim.min(max_width.max(2)));
                let (width, height, data) = rgba_to_yuv420(&img);
                let latest = Arc::new(Mutex::new(Frame { serial: 1, data }));
                return Ok(Media { width, height, latest, paused: Arc::default(), uploaded: 0, child: None });
            }
            Probe::Video { path, width, height, interval } => (path, width, height, interval),
        };
        let path = path.as_path();
        let (width, height) = if w > max_width {
            (max_width & !1, ((h as f64 * max_width as f64 / w as f64).round() as u32).max(2) & !1)
        } else {
            (w & !1, h & !1)
        };

        let filter = format!("scale={width}:{height}:flags=bicubic:out_color_matrix=bt709:out_range=tv,format=yuv420p");
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-hwaccel", "auto", "-stream_loop", "-1", "-i"])
            .arg(path)
            .args(["-an", "-vf", &filter, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        // SAFETY: prctl is async-signal-safe; it makes the kernel kill ffmpeg if we die
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let mut child = cmd.spawn().context("starting ffmpeg")?;
        let mut out = child.stdout.take().ok_or_else(|| anyhow!("no ffmpeg stdout"))?;

        let size = (width * height + 2 * (width / 2) * (height / 2)) as usize;
        let latest = Arc::new(Mutex::new(Frame { serial: 0, data: vec![0; size] }));
        let paused = Arc::new(AtomicBool::new(false));
        let (shared, hold) = (latest.clone(), paused.clone());
        std::thread::spawn(move || {
            let mut buf = vec![0u8; size];
            let mut due = Instant::now();
            while out.read_exact(&mut buf).is_ok() {
                if hold.load(Ordering::Relaxed) {
                    while hold.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(4));
                    }
                    due = Instant::now();
                }
                let now = Instant::now();
                if due > now {
                    std::thread::sleep(due - now);
                } else if now - due > interval * 8 {
                    due = now; // fell far behind (system stall): don't fast-forward
                }
                due += interval;
                let mut f = shared.lock().unwrap();
                std::mem::swap(&mut f.data, &mut buf);
                f.serial += 1;
            }
        });
        Ok(Media { width, height, latest, paused, uploaded: 0, child: Some(child) })
    }
}

impl Media {

    /// Hold playback on the current frame (no effect on still images).
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn has_uploaded(&self) -> bool {
        self.uploaded > 0
    }

    pub fn has_frame(&self) -> bool {
        self.latest.lock().unwrap().serial > 0
    }

    /// The newest frame as RGBA (BT.709 limited range back to full RGB), or
    /// None before the first one has arrived.
    pub fn frame_rgba(&self) -> Option<image::RgbaImage> {
        let f = self.latest.lock().unwrap();
        if f.serial == 0 {
            return None;
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let (cw, ch) = (w / 2, h / 2);
        let (ys, us, vs) = (&f.data[..w * h], &f.data[w * h..w * h + cw * ch], &f.data[w * h + cw * ch..]);
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let ci = (y / 2).min(ch - 1) * cw + (x / 2).min(cw - 1);
                let l = (ys[y * w + x] as f32 - 16.0) / 219.0;
                let cb = (us[ci] as f32 - 128.0) / 224.0;
                let cr = (vs[ci] as f32 - 128.0) / 224.0;
                let rgb = [l + 1.5748 * cr, l - 0.1873 * cb - 0.4681 * cr, l + 1.8556 * cb];
                let o = (y * w + x) * 4;
                for i in 0..3 {
                    out[o + i] = (rgb[i] * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                out[o + 3] = 255;
            }
        }
        image::RgbaImage::from_raw(self.width, self.height, out)
    }

    /// Run `f` on the newest frame if it hasn't been handed out yet.
    pub fn with_new_frame(&mut self, f: impl FnOnce(&[u8])) {
        let frame = self.latest.lock().unwrap();
        if frame.serial != self.uploaded {
            self.uploaded = frame.serial;
            f(&frame.data);
        }
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub fn load_image(path: &Path, max_dim: u32) -> Result<image::RgbaImage> {
    let img = image::open(path).with_context(|| format!("opening {}", path.display()))?;
    let img = if img.width().max(img.height()) > max_dim {
        img.resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    Ok(img.to_rgba8())
}

/// Scale `img` down so neither side is over `max_dim` (no-op if it fits).
pub fn fit(img: image::RgbaImage, max_dim: u32) -> image::RgbaImage {
    if img.width().max(img.height()) <= max_dim {
        return img;
    }
    image::DynamicImage::ImageRgba8(img).resize(max_dim, max_dim, image::imageops::FilterType::Triangle).to_rgba8()
}

/// RGBA → planar YUV 4:2:0, BT.709 limited range (what the shader decodes).
fn rgba_to_yuv420(img: &image::RgbaImage) -> (u32, u32, Vec<u8>) {
    let (w, h) = (img.width().max(2) & !1, img.height().max(2) & !1);
    let (cw, ch) = (w / 2, h / 2);
    let mut out = vec![0u8; (w * h + 2 * cw * ch) as usize];
    let px = |x: u32, y: u32| {
        let p = img.get_pixel(x.min(img.width() - 1), y.min(img.height() - 1)).0;
        [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]
    };
    let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    for y in 0..h {
        for x in 0..w {
            out[(y * w + x) as usize] = (16.0 + 219.0 * luma(px(x, y))).round() as u8;
        }
    }
    let (u_off, v_off) = ((w * h) as usize, (w * h + cw * ch) as usize);
    for y in 0..ch {
        for x in 0..cw {
            let mut c = [0.0f32; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = px(x * 2 + dx, y * 2 + dy);
                (0..3).for_each(|i| c[i] += p[i] / 4.0);
            }
            let l = luma(c);
            let i = (y * cw + x) as usize;
            out[u_off + i] = (128.0 + 224.0 * (c[2] - l) / 1.8556).round().clamp(0.0, 255.0) as u8;
            out[v_off + i] = (128.0 + 224.0 * (c[0] - l) / 1.5748).round().clamp(0.0, 255.0) as u8;
        }
    }
    (w, h, out)
}
