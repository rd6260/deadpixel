# Optimization ideas

None of these is implemented yet. They are ordered roughly by value for effort.

## Where the cost is today

Measured on 2026-12-09. The test played a 1080p, 60 fps video as the wallpaper on two monitors, with both wallpapers visible. Each run lasted 30 s after a 10 s warm-up, and each was done twice; the runs agreed within about 2%. The machine has an AMD iGPU (`renderD128`) and an NVIDIA RTX 3050 (`renderD129`).

| setup | CPU | RAM (PSS) | GPU busy |
|---|---|---|---|
| deadpixel, ASCII end (default) | 57% | 389 MiB | 23% |
| deadpixel, `--end video` | 59% | 394 MiB | 7% |
| mpvpaper, software decode | 44% | 265 MiB | 39% |
| mpvpaper, `hwdec=auto` | 11% | 153 MiB | 35% |

CPU is a percentage of one core. GPU busy is per process, from the amdgpu fdinfo stats.

How deadpixel's cost splits between its own process and its ffmpeg child:

| process | CPU | RAM |
|---|---|---|
| deadpixel (rendering, frame upload) | 16% | 77 MiB |
| ffmpeg (decode, scale, pipe) | 49% | 314 MiB |

What this shows:

- **The ASCII effect itself is cheap.** It adds about 16 points of GPU time over plain video, and deadpixel uses less GPU than mpv either way.
- **Nearly all the extra cost is in getting frames to the GPU.** ffmpeg decodes, copies each frame back to the CPU, and writes raw yuv420p into a pipe. At 1080p60 that is about 186 MB/s. deadpixel then reads the pipe and uploads every frame with `write_texture`.
- **`-hwaccel auto` picks CUDA,** so the wallpaper wakes the NVIDIA GPU. The CUDA context accounts for most of ffmpeg's RAM, and it saves no CPU, because frames are copied back to system memory anyway.

ffmpeg alone, with output read the way deadpixel reads it:

| decoding | ffmpeg CPU | ffmpeg RAM |
|---|---|---|
| `-hwaccel auto` (CUDA, current) | 34% | 321 MiB |
| VAAPI on the AMD iGPU | 41% | 212 MiB |
| software | 34% | 251 MiB |
| software, `-threads 4` | 34% | 160 MiB |

A larger pipe buffer made no difference.

## 1. Drop `-hwaccel auto` and use software decoding

**Where:** `Probe::start` in `src/media.rs`, which builds the ffmpeg arguments.

**Change:** remove `-hwaccel auto` and add `-threads 4`. Hardware decoding could become an opt-in flag, such as `--hwdec vaapi`, for files the CPU struggles with (4K, AV1 on older CPUs). If it is added, pin the device to the iGPU (`-hwaccel vaapi -hwaccel_device /dev/dri/renderD128`) instead of letting ffmpeg choose.

**Expected:** the same CPU, about 160 MiB less RAM, and the NVIDIA GPU stays asleep, which matters on battery.

**Effort:** a few lines.

**Risk:** high-bitrate 4K or AV1 may decode slower in software. Check that the decoder keeps up (the reader thread's pacing would show stalls).

## 2. Stop decoding while the wallpaper is hidden or the screen is off

**Status: implemented** (`src/power.rs`, `refresh_suspended` in `src/wallpaper.rs` and `src/lock.rs`, `Renderer::set_suspended`). Not yet measured or tested on a real DPMS off/on cycle.

The wallpaper should pause whenever nobody can see it: covered by windows, monitor off (DPMS), or session locked behind another surface. When windows cover the wallpaper completely, the compositor stops sending frame callbacks, so deadpixel stops drawing, but ffmpeg keeps decoding at full speed. mpvpaper's `--auto-pause` handles this case. The benchmark doesn't measure it, because both wallpapers were visible, but in daily use the wallpaper is covered most of the time. This is probably the largest real-world saving.

**Where:**

- `src/wallpaper.rs` tracks per screen when the last frame callback arrived.
- `Media::set_paused` in `src/media.rs` already exists. It stops the reader thread from reading the pipe; the pipe fills, and ffmpeg blocks on its write, using no CPU. No signals are needed.

**Change:**

- If no screen has had a frame callback for some time (about 500 ms), call `set_paused(true)`.
- Unpause on the next callback.
- **DPMS / screen off:** most compositors stop frame callbacks for an output that is powered off, so the same heuristic covers it. Don't rely on that alone. Also bind `wlr-output-power-management-unstable-v1` (`zwlr_output_power_v1` mode events) and treat an output in `off` mode as hidden immediately, without the 500 ms wait. `ext-idle-notify-v1` is a fallback for compositors without it. Pause only when every output is hidden; a single visible output keeps decoding.
- Per-screen state: skip `draw` (and the GPU work) on a hidden screen, not just the decode.
- Never pause during the reveal: the timeline should hold, as it already does while media is missing.

**Expected:** close to 0% CPU for both processes while covered, instead of about 57%.

**Effort:** small to medium. The main work is choosing the "hidden" heuristic and making sure the poll loop wakes up for it (a timeout on `poll`).

**Risk:**

- On resume, the first frame comes from where ffmpeg stopped. That is fine for a wallpaper.
- Waking from DPMS must resume at once: unpause on the output-power `on` event, not on the first callback, so there is no stale frame on wake.
- Some compositors send callbacks to hidden surfaces at a slow rate rather than stopping. Treat "callbacks well below the expected rate" as hidden too, or accept partial savings there.

## 3. Cap the decode frame rate

**Where:** `Probe::start`'s filter chain in `src/media.rs`. This is separate from the existing `--fps`, which caps rendering only.

**Change:** add `fps=30` to the `-vf` chain, and set the reader thread's `interval` to match. Expose it as `--video-fps N`, and as a `ctl set video-fps` property in `src/ipc.rs`; that property needs an ffmpeg restart, just as `set media` does.

**Expected:** decoding, the pipe, and the uploads roughly halve for 60 fps sources. Behind ASCII glyphs the difference is hard to see.

**Effort:** small.

**Risk:** with `--end video`, the 30 fps cap is visible on smooth pans. Keep the default as the source rate, or as 30 only when the end is ASCII.

## 4. Decode at the resolution that is actually shown

Once the reveal has settled on an ASCII end, the shader only needs about one colour and brightness sample per cell, plus neighbours for edge detection. A 1920-wide screen with 8 px cells is 240 columns, yet frames arrive at 1920×1080.

**Change:**

- Once the timeline has finished and the end isn't `video`, restart ffmpeg at a small width, for example 4× the column count, through the same path as `set media`.
- Switch back to full size before any stage that shows the media directly (replay, `set end video`).
- `--video-width` already lets the user do this by hand; this would make it automatic.

**Expected:** at 480 px wide, the pipe and uploads shrink about 16×, and ffmpeg's scaling cost drops with them.

**Effort:** medium. The restart must not glitch, so keep the last frame up until the new process delivers its first one (as `set media` does).

**Risk:** edge detection and the glyph choice may look different at a lower resolution. Compare screenshots before making it the default.

## 5. Find the unexplained ffmpeg overhead

Inside deadpixel, ffmpeg used 49% CPU. The closest standalone copy of its setup used 34%. That leaves about 15 points unexplained.

Things to check:

- **Pacing.** Is the reader thread's pacing (sleep until `due`) making ffmpeg block and wake in bursts? Try reading the pipe in a tight loop and dropping frames instead.
- **Scaling.** The `scale` filter with `out_color_matrix=bt709:out_range=tv` runs even when the size doesn't change. Skip the filter when the source is already the target size and is already BT.709 limited-range yuv420p.
- **The second monitor.** Does a second monitor cause more uploads or more lock contention on `latest`?
- **Measurement method.** Measure with `perf top -p <ffmpeg pid>` while the wallpaper runs, rather than guessing.

**Effort:** investigation first; the fix is likely small once found.

## 6. Keep decoded frames on the GPU (zero-copy)

mpvpaper is cheap because mpv decodes on the AMD GPU with VAAPI and hands the frame to its renderer as a DMA-BUF, with no copy to the CPU and no pipe. Doing the same here would bring deadpixel close to mpvpaper's 11% CPU.

**Change:**

- Use libav directly (for example through the `ffmpeg-next` crate) instead of a child process. Decode with VAAPI and export each frame as a DMA-BUF (`av_hwframe_map` to DRM PRIME).
- Import it into Vulkan as external memory (`VK_EXT_external_memory_dma_buf` plus `VK_EXT_image_drm_format_modifier`).
- Wrap the image for wgpu with `create_texture_from_hal`.
- Sample NV12 in the shader (two planes) instead of the current three yuv420p planes.

**Expected:** most of the decode and copy CPU disappears, and RAM falls by the frame buffers and the pipe.

**Effort:** large. wgpu has no public DMA-BUF import, so this means `unsafe` Vulkan through wgpu-hal. The GL fallback would need its own EGL image path, or keep the current pipe as a fallback. It also adds a link-time dependency on libav.

**Risk:** driver-specific bugs (modifiers, multi-planar formats), and the GPU used for decoding must match the one used for rendering.

## Smaller items

- **Image wallpapers already cost nothing after the first upload.** They start no ffmpeg; keep it that way.
- **`frame_rgba` is per-pixel f32 code,** but it only runs when the media is switched over `ctl`, so it is not worth optimizing.

## How to measure

Use the same method for every change so the numbers stay comparable:

1. Run the wallpaper on both monitors with nothing covering it (and, for idea 2, a second run fully covered).
2. Wait 10 s, then sample for 30 s:
   - CPU from `/proc/<pid>/stat` (utime + stime) for deadpixel and its ffmpeg child;
   - RAM as PSS from `/proc/<pid>/smaps_rollup`;
   - GPU busy from `/proc/<pid>/fdinfo/*` (`drm-engine-gfx`).
3. Repeat each run twice; differences under about 3% are noise.
4. Compare against mpvpaper with `hwdec=auto` on the same video as the target to beat.
