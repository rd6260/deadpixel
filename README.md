# deadpixel

A video or image wallpaper and lockscreen engine that resolves out of ASCII.

<video src="assets/demo.mp4" controls autoplay loop muted playsinline width="100%">
  <a href="assets/demo.mp4">Watch the demo</a>
</video>

## Install

### Dependencies

It needs a Wayland compositor with wlr-layer-shell (Hyprland, sway, river, …) and
a Vulkan driver (OpenGL is the fallback). At runtime it uses:

| package | for |
|---|---|
| `ffmpeg` (`ffmpeg`, `ffprobe`) | video playback |
| `fontconfig` and a monospace font | the glyphs (JetBrains Mono Bold if installed, or pass `--font`) |
| `wayland`, `libxkbcommon`, `pam` | linked in; present on any desktop system |
| `grim` (optional) | `--lock` starting from what's on your screen |

### From a release

Download the latest tarball for your architecture (x86_64 or aarch64) from the
[releases page](https://github.com/rd6260/deadpixel/releases/latest), extract it,
and put the `deadpixel` binary somewhere on your `PATH`.

Or do it all in one go. This installs to `~/.local/bin`:

```sh
tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' https://github.com/rd6260/deadpixel/releases/latest | sed 's|.*/||')
name="deadpixel-$tag-$(uname -m)-linux"
curl -fL "https://github.com/rd6260/deadpixel/releases/download/$tag/$name.tar.gz" -o "/tmp/$name.tar.gz"
tar -xzf "/tmp/$name.tar.gz" -C /tmp
install -Dm755 "/tmp/$name/deadpixel" ~/.local/bin/deadpixel
```

### From source

Needs a Rust toolchain, `clang`, and the development packages of `wayland`,
`libxkbcommon` and `pam`:

```sh
git clone https://github.com/rd6260/deadpixel
cd deadpixel
cargo install --path .
```

## Usage


```sh
# Video wallpaper on every monitor, running in the background
deadpixel ~/Videos/katana.mp4 --wallpaper --detach

# Shatter the wallpaper already on screen and end on the plain video
deadpixel ~/Videos/rain.mp4 --wallpaper --transition infect --end video

# Just the laptop screen, dissolving again every five minutes in a new style
deadpixel ~/Pictures/city.png --wallpaper --output eDP-1 --cycle 300 --transition random

# Matrix mode: binary glyphs raining down while the video keeps playing
deadpixel ~/Videos/code.mp4 --window --ramp ' 01' --transition rain --motion live

# A photo that breaks apart into a video, fullscreen
deadpixel ~/Videos/ocean.mp4 --window --fullscreen --from ~/Pictures/ocean.jpg

# Slow, cinematic reveal from huge blocks down to fine detail
deadpixel clip.mp4 --window --cells 64,32,16,8,4 --step 2 --hold 1.5 --no-edges

# Lock the screen behind a sword-shaped password prompt
deadpixel ~/Videos/katana.mp4 --lock --prompt gothic

# Rehearse the lockscreen first: nothing gets locked, Ctrl+Q quits
deadpixel ~/Videos/katana.mp4 --lock-dry-run --prompt hud

# Swap the running wallpaper's video without restarting it
deadpixel ctl set media ~/Videos/next.mp4
```

Detailed guides -
- **[Using it as a wallpaper](doc/wallpaper.md)**
- **[Using it as a lockscreen](doc/lockscreen.md)** 


## Options

```
deadpixel <MEDIA> <MODE> [OPTIONS]
```

`<MEDIA>` is a video (looped) or an image (png, jpg, webp, bmp, gif).
`--media <PATH>` works too. `-h` lists everything.

At least one mode has to be provided

| Mode | Description |
|---|---|
| `--wallpaper` | Behind your windows, on every monitor |
| `--window` | In a regular window; add `--fullscreen` to start fullscreen |
| `--lock` | Lock the screen |
| `--lock-dry-run` | The lockscreen without locking anything; Ctrl+Q quits |

**Reveal**

| option | what it does | default |
|---|---|---|
| `--from <IMAGE>` | Picture that breaks apart first | what's on screen (`--window`: black) |
| `--transition <STYLE>` | How each pass moves across the screen ([styles](#transitions)) | `breach` |
| `--cells <PX,…>` | Glyph width of each pass, coarse to fine (px at 1080p) | `32,18,10,5` |
| `--end <ascii\|video>` | Stay as ASCII, or finish on the plain video | `ascii` |
| `--motion <still\|live>` | Freeze the video during the passes, or keep it playing | `still` |
| `--fade-in <SECS>` | Fade-in of the `--from` picture (not with `--wallpaper`) | `0.8` |
| `--lead <SECS>` | Pause on the opening picture before the first pass | `1.2` with `--from`, else `0.3` |
| `--step <SECS>` | Length of each pass | `0.9` |
| `--hold <SECS>` | Pause between passes | `0.6` |
| `--cycle <SECS>` | Replay the reveal every N seconds | off |

**Look**

| option | what it does | default |
|---|---|---|
| `--ramp <CHARS>` | Characters to draw with, in any order | `" .:-=+itvxzcunoaYXZQ08B%&#$@"` |
| `--font <PATH>` | Glyph font | JetBrains Mono Bold |
| `--no-edges` | Don't trace outlines with `\| - / \` | — |

**Wallpaper** ([guide](doc/wallpaper.md))

| option | what it does | default |
|---|---|---|
| `--output <NAME>` | One monitor only, e.g. `eDP-1` | every monitor |
| `--detach` | Run in the background | — |
| `--socket <PATH>` | Socket for `deadpixel ctl` | `$XDG_RUNTIME_DIR/deadpixel/…` |

**Lockscreen** ([guide](doc/lockscreen.md))

| option | what it does | default |
|---|---|---|
| `--prompt <STYLE>` | Password prompt ([styles](doc/lockscreen.md#prompt-styles)) | `auto` |
| `--pam-service <NAME>` | PAM service that checks the password | `login` |
| `--unlock` | End a running lock without the password | — |

**Performance**

| option | what it does | default |
|---|---|---|
| `--fps <N>` | Frame-rate cap | `60` |
| `--video-width <PX>` | Widest the video is decoded at | `1920` |
| `--dgpu` | Use the discrete GPU | — |

### Transitions

`--transition`

| Option | Behaviour |
|---|---|
| `breach` | A faint ripple runs out from the middle of the screen, then the new size breaks through behind it |
| `infect` | Corruption grows from one random point with a ragged edge of scrambling glyphs |
| `decrypt` | Every cell scrambles through random glyphs at its own random moment |
| `wipe` | Scramble sweeps left to right |
| `rain` | Top to bottom |
| `diagonal` | Corner to corner |
| `ripple` | Rings out from the center |
| `random` | A different one of the above for every pass |

