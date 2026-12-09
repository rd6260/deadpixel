# deadpixel

A video or image wallpaper that resolves out of ASCII. It starts as big glyphs,
and each pass breaks the screen into finer ones (32 → 18 → 10 → 5 px).

```sh
cargo build --release
./target/release/deadpixel katana.mp4 --wallpaper                    # wallpaper on every monitor
./target/release/deadpixel katana.mp4 --wallpaper --from clouds.png  # clouds break apart into the video
./target/release/deadpixel katana.mp4 --window                       # window: f fullscreen · r replay · q/Esc quit
./target/release/deadpixel katana.mp4 --window --end video --motion live --transition random
./target/release/deadpixel katana.mp4 --wallpaper --cycle 60         # replay the reveal every minute
./target/release/deadpixel katana.mp4 --lock                         # lock the screen
./target/release/deadpixel katana.mp4 --lock-dry-run                 # try the lockscreen without locking anything
```

Exactly one of `--wallpaper`, `--window`, `--lock` or `--lock-dry-run` is required.
The video can also go anywhere as `--media katana.mp4` (or `--video katana.mp4`).

## Install

Prebuilt binaries for x86_64 and aarch64 Linux are on the
[releases page](https://github.com/rd6260/deadpixel/releases). Each tarball
contains the `deadpixel` binary and this README; put the binary anywhere on your
`PATH`. Or build it yourself with `cargo install --path .`.

It needs a Wayland compositor with wlr-layer-shell (Hyprland, sway, river, …) and
a Vulkan driver (OpenGL is the fallback). At runtime it uses:

| package | for |
|---|---|
| `ffmpeg` (`ffmpeg`, `ffprobe`) | video playback |
| `fontconfig` and a monospace font | the glyphs (JetBrains Mono Bold if installed, or pass `--font`) |
| `wayland`, `libxkbcommon`, `pam` | linked in; present on any desktop system |
| `grim` (optional) | `--lock` fading in over your workspace |

Building from source also needs `clang` (bindgen for the PAM bindings) and the
development packages of `wayland`, `libxkbcommon` and `pam`.

### Making a release

The full procedure, including checks and fixing a failed release, is in
[doc/release-guide.md](doc/release-guide.md). In short:

Bump `version` in `Cargo.toml`, commit, then push a matching tag:

```sh
git tag v0.2.0 && git push origin v0.2.0
```

`.github/workflows/release.yml` tests and builds both architectures and publishes
the release with checksums. A tag that doesn't match `Cargo.toml` fails the run
before anything is published. Tags with a hyphen (`v0.2.0-rc1`) become pre-releases.

## Options

| option | what it does | default |
|---|---|---|
| `<MEDIA>` | Video or image to reveal. Videos loop forever (needs `ffmpeg`/`ffprobe`); images: png, jpg, webp, bmp, gif | required |
| `--media <PATH>` | The same, as a flag instead of the first argument (alias `--video`). Give one or the other | — |
| `--from <IMAGE>` | Image that breaks apart into glyphs first. With `--wallpaper` it shows at once, with no fade | `--wallpaper`: the wallpaper already on screen; otherwise black |
| `--wallpaper` | Run as the wallpaper on every monitor (one mode is required) | — |
| `--window` | Run in a regular window (one mode is required) | — |
| `--fullscreen` | With `--window`: start fullscreen | off |
| `--output <NAME>` | With `--wallpaper`: this monitor only (e.g. `eDP-1`) | every monitor |
| `--detach` | With `--wallpaper`: run in the background, detached from the terminal. Returns once the wallpaper is up; startup errors still print in the terminal, and later output goes to a log next to the socket | off |
| `--socket <PATH>` | With `--wallpaper`: where to listen for `deadpixel ctl` | `$XDG_RUNTIME_DIR/deadpixel/wallpaper-$WAYLAND_DISPLAY.sock` |
| `--lock` | Lock the screen (see [Lockscreen](#lockscreen)) (one mode is required) | — |
| `--lock-dry-run` | The lockscreen on every monitor, but nothing gets locked: the right password or Ctrl+Q quits (one mode is required) | — |
| `--prompt <STYLE>` | Look of the password prompt (see [Lockscreen](#lockscreen)) | `auto` |
| `--pam-service <NAME>` | PAM service that checks the password (a file in `/etc/pam.d`) | `login` |
| `--transition <STYLE>` | How each pass moves across the screen (see below) | `breach` |
| `--end <ascii\|video>` | `ascii`: keep playing as ASCII at the finest size · `video`: one last pass into the plain video | `ascii` |
| `--motion <still\|live>` | `still`: passes run on a frozen frame and the video starts once the reveal is done · `live`: the video plays through the passes | `still` |
| `--cells <PX,PX,…>` | Glyph widths in px (at 1080p, scaled to your screen) for each pass, coarse to fine | `32,18,10,5` |
| `--fade-in <SECS>` | How long the opening picture takes to fade in (the `--from` picture also settles from a slight zoom). With `--lock` it fades in over your workspace; with `--window` out of black, and only with `--from`. Not allowed with `--wallpaper`, which starts from what's already on screen. It eases out: about half the picture shows within the first fifth of the time. `0` shows it at once | `0.8` |
| `--lead <SECS>` | How long the starting picture (`--from`, the wallpaper beneath, or black) stays, once faded in, before the first pass | `1.2` with `--from`, `0.3` without |
| `--step <SECS>` | How long each pass takes | `0.9` |
| `--hold <SECS>` | Rest at each size between passes | `0.6` |
| `--cycle <SECS>` | Replay the reveal every N seconds once it has finished | off |
| `--ramp <CHARS>` | Characters to draw with; sorted automatically by how much ink they have | `" .:-=+itvxzcunoaYXZQ08B%&#$@"` |
| `--no-edges` | Don't trace outlines with `\| - / \` | edges on |
| `--font <PATH>` | Font for the glyphs | JetBrains Mono Bold (via fontconfig) |
| `--fps <N>` | Frame-rate cap | `60` |
| `--video-width <PX>` | Decode video at most this wide | `1920` |
| `--dgpu` | Use the discrete GPU instead of the integrated one | integrated |
| `-h`, `--help` / `-V`, `--version` | Help / version | |

### Transitions

| `--transition` | |
|---|---|
| `breach` | The look from the reference video. A faint ripple runs out from the middle of the screen, then the new size breaks through behind it: center first, spreading outward in ragged clumps, with the brightest parts of the picture slightly ahead. Just ahead of it the old picture flattens into blocks; dark cells arrive as black boxes holding a filler glyph (`. : - = + i t v x`), and the filler then thins out until only clean ASCII is left. |
| `infect` | Corruption grows from one random point with a ragged edge of scrambling glyphs (half of them inverted blocks); the old picture flattens into blocks just ahead of it, and the noise left behind thins out. |
| `decrypt` | Every cell scrambles through random glyphs at its own random moment |
| `wipe` | Scramble sweeps left to right |
| `rain` | Top to bottom |
| `diagonal` | Corner to corner |
| `ripple` | Rings out from the center |
| `random` | A different one of the above for every pass |

## Controlling a running wallpaper

`--wallpaper` listens on a Unix socket, and `deadpixel ctl` changes it while it
runs:

```sh
deadpixel katana.mp4 --wallpaper --detach        # start it in the background
deadpixel ctl get                                # every property and its value
deadpixel ctl set media ~/Videos/other.mp4       # switch video: the current one breaks into it
deadpixel ctl set end video                      # reveals again, into the plain video
deadpixel ctl set transition infect              # used from the next reveal...
deadpixel ctl replay                             # ...e.g. this one, from the opening picture
deadpixel ctl quit                               # stop it
```

| property | value | takes effect |
|---|---|---|
| `media` | path to a video or image | right away: what's on screen freezes and breaks into the new one |
| `cells` | glyph widths, e.g. `32,18,10,5` | right away: reveals again from what's on screen |
| `end` | `ascii` or `video` | right away, the same way |
| `motion` | `still` or `live` | right away |
| `edges` | `on` or `off` | right away |
| `fps` | frame-rate cap | right away |
| `font` | path to a font, or `default` | right away |
| `ramp` | the characters to draw with, or `default` | right away |
| `cycle` | seconds, or `off` | right away |
| `transition` | a `--transition` name | from the next reveal |
| `step`, `hold` | seconds | from the next reveal |
| `lead` | seconds, or `auto` | from the next replay |
| `from` | path to an image, or `none` (open over the wallpaper beneath) | from the next replay |

Paths are resolved relative to where you run `ctl`. Only one wallpaper per
Wayland display listens on the default socket. With `--output NAME` the socket
name gets `-NAME` appended, and `deadpixel ctl --output NAME …` talks to that
one. `ctl --socket PATH` talks to any other. A socket left behind by a killed
instance is replaced on the next start.

## Lockscreen

`--lock` locks the session through `ext-session-lock-v1`, the protocol hyprlock
and swaylock use. Everything else works as usual: the reveal plays on every
monitor with whatever options you pass. It starts by fading the opening picture
(`--from`, or black) in over your workspace. A locked session can't see what's
behind it, so deadpixel grabs each monitor with `grim` the moment it starts,
while the GPU is still warming up.
Without `grim` it fades in from black. Nothing is drawn on top until you press a
key. Then the password prompt fades in at dead center, in the style picked by
`--prompt`:

| style | looks like |
|---|---|
| `auto` | `box` with `--end ascii`, `panel` with `--end video` (default) |
| `box` | ASCII box of `+ - \|` with your user name in the top edge |
| `line` | Bare: user name, the input, a dashed rule under it |
| `bracket` | One line: `user :: [ *******_            ]` |
| `shell` | A shell asking for your password: `user@host:~$ unlock` / `password:`; a wrong one gets sudo's `Sorry, try again.` |
| `double` | Heavy frame of `##` and `==` |
| `panel` | Rounded translucent panel with dots |
| `sigil` | Cybersigilism. Thorned, mirror-symmetric line art grows out from a node above the prompt when it appears: wing arcs, spined blades, a crossguard the password sits on, one red crescent. A new one is generated every time you lock. It shimmers while the password is checked and bleeds red on a wrong one; the password shows as diamonds. |
| `gothic` | Gothic cybersigilism, built as an ornate sword down the middle of the screen. At the top is a crowned pommel with a red jewel, a burst of serrated rays and a spire with a small cross, above a banded grip. The crossguard's heavy quillons carry the password and curl up into fleurs, with spiral scrolls, thorned shoots and drips. Below is an engraved, double-edged blade rising from a rose-window halo, with a thorned vine coiled round it that passes in front of and behind it, and a red drop at the tip. A new one every lock; it grows out from the guard in about half a second. |
| `hud` | Sci-fi terminal: host, user, live clock and date, uptime, load, an input meter, scrolling hex, failed-attempt counter and kernel version on a scanlined panel with corner brackets. It types itself out when it appears and turns red with `ACCESS DENIED` on a wrong password. |

All of them work with either `--end`.

Enter checks the password through PAM, on a separate thread so the animation keeps
running. A wrong password shakes the prompt and shows `wrong password` in red.
Other keys: Backspace, Ctrl+Backspace or Ctrl+U to clear, Esc to clear and hide.
The prompt hides itself after 10 s with nothing typed. "caps lock is on" appears
when it is.

Always try it with `--lock-dry-run` first. It looks and behaves the same on every
monitor, but it's an ordinary overlay that holds the keyboard, not a session lock,
and Ctrl+Q gets you out. If deadpixel crashes while locked, the
session stays locked (it fails closed) and Hyprland shows its "lockscreen died"
screen. To get back in from there, switch to a TTY (Ctrl+Alt+F2), log in, then run:

```sh
hyprctl --instance 0 'keyword misc:allow_session_lock_restore 1'
hyprctl --instance 0 'dispatch exec deadpixel /path/to/katana.mp4 --lock'
```

To use it with hypridle:

```
listener {
    timeout = 300
    on-timeout = pgrep -f 'deadpixel.* --lock' || deadpixel /path/to/katana.mp4 --lock
}
```

Or bind it to a key: `bind = SUPER, L, exec, deadpixel /path/to/katana.mp4 --lock`.

Wrong passwords count toward `pam_faillock` like a normal login: on Arch that's 3
tries, then a 10-minute lockout. That's the same as hyprlock, which also uses the
`login` stack.

## Hyprland autostart

```
exec-once = awww-daemon        # or swww-daemon, hyprpaper, swaybg: your normal wallpaper
exec-once = /path/to/deadpixel /path/to/katana.mp4 --wallpaper
# then e.g. bind = SUPER, W, exec, deadpixel ctl set media ~/Videos/next.mp4
```

It sits on the layer-shell *background* layer, like mpvpaper/swww, on top of
your normal wallpaper daemon if it starts after it. It starts out see-through:
you see the wallpaper that's already there, and the first pass breaks it into
glyphs. Nothing is captured and nothing fades. Once the first pass is over, it
marks itself opaque so the compositor stops drawing the wallpaper beneath. With
no wallpaper daemon underneath, you see the compositor's own background instead
(Hyprland's default wallpaper or a plain colour). `--from IMAGE` opens on that
image instead, shown at once.

## How it works

- **One fragment shader** draws everything. Each pixel finds its glyph cell and
  samples the media there. Strong edges (a Sobel filter on brightness) get an
  edge glyph `| - / \` along the edge; other cells get a glyph from the ramp by
  brightness. Bright cells also get a grey block behind the glyph, so the picture
  reads in the cell backgrounds too.
- **Glyph atlas**: the ramp is rasterized with fontdue, sorted by ink coverage,
  with mipmaps so tiny glyphs stay smooth.
- **Video**: `ffmpeg` decodes (hardware-accelerated when available) and streams raw
  YUV 4:2:0 frames over a pipe; the shader does the colour conversion. deadpixel
  paces the frames itself, so `--motion still` really pauses the decoder and
  playback picks up on the next frame instead of jumping ahead. The ffmpeg child is
  killed by the kernel if deadpixel dies.
- **Front-ends** share the renderer: `wallpaper.rs` (smithay-client-toolkit layer
  surface, driven by frame callbacks, so a covered wallpaper does no GPU work) and
  `window.rs` (winit), plus `lock.rs` (`ext-session-lock` surfaces with keyboard
  input). `lockui.rs` holds the password prompt: it describes the UI as a small
  grid of characters, which the shader draws on top of the frame along with each
  style's decorations. `sigil.rs` grows the sigil artwork: tapered, thorned
  strokes rasterized on the CPU (about 30 ms) with the order they grow in stored
  alongside, so the shader can draw them in. The atlas also
  holds all of printable ASCII for this.
