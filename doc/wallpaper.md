# Using `deadpixel` as a wallpaper

## Start it

```sh
deadpixel ~/Videos/katana.mp4 --wallpaper                    # breaks your current wallpaper into the video
deadpixel ~/Videos/katana.mp4 --wallpaper --detach           # same, in the background
deadpixel ~/Pictures/city.png --wallpaper                    # images work too
deadpixel ~/Videos/katana.mp4 --wallpaper --from start.png   # open on this picture instead
deadpixel ~/Videos/katana.mp4 --wallpaper --end video        # finish on the plain video
```

## Change it while it runs

```sh
deadpixel ctl set media ~/Videos/other.mp4    # switch video; the current one breaks into it
deadpixel ctl set transition infect           # any option below, live
deadpixel ctl get                             # show everything
deadpixel ctl replay                          # play the reveal again
deadpixel ctl quit                            # stop
```

| property | values |
|---|---|
| `media` | path to a video or image |
| `from` | path to an image, or `none` |
| `transition` | `breach`, `infect`, `decrypt`, `wipe`, `rain`, `diagonal`, `ripple`, `random` |
| `cells` | glyph widths, e.g. `32,18,10,5` |
| `end` | `ascii` or `video` |
| `motion` | `still` or `live` |
| `step`, `hold`, `lead`, `cycle` | seconds (`lead`: or `auto`; `cycle`: or `off`) |
| `ramp`, `font` | characters / font path, or `default` |
| `edges` | `on` or `off` |
| `fps` | frame-rate cap |

## Different wallpaper per monitor

```sh
deadpixel ~/Videos/city.mp4   --wallpaper --output DP-1  --detach
deadpixel ~/Pictures/moon.png --wallpaper --output eDP-1 --detach

deadpixel ctl --output DP-1 set media ~/Videos/rain.mp4
```

Monitor names: `hyprctl monitors`, `swaymsg -t get_outputs` or `wlr-randr`.

## Ideas

**Glitch every five minutes, in a new style each time**

```sh
deadpixel ~/Videos/katana.mp4 --wallpaper --cycle 300 --transition random
```

**Shuffle a folder on a keypress**

```sh
#!/bin/sh
# ~/.local/bin/deadpixel-shuffle
exec deadpixel ctl set media "$(find ~/Videos/walls -type f | shuf -n1)"
```

```lua
-- hyprland.lua
hl.bind("SUPER + W", hl.dsp.exec_cmd("~/.local/bin/deadpixel-shuffle"))
```

**Toggle ASCII ↔ plain video**

```sh
[ "$(deadpixel ctl get end)" = ascii ] && deadpixel ctl set end video || deadpixel ctl set end ascii
```

**Night mode from cron or a systemd timer** (they lack your Wayland env, so give the socket)

```sh
deadpixel ctl --socket "$XDG_RUNTIME_DIR/deadpixel/wallpaper-wayland-1.sock" set media ~/Videos/night.mp4
```

**Different alphabets**

```sh
deadpixel ctl set ramp ' 01'       # binary
deadpixel ctl set ramp ' .oO@'     # bubbles
deadpixel ctl set ramp ' ░▒▓█'     # shaded blocks
deadpixel ctl set ramp default
```

**Slow and dramatic, or a burst of static**

```sh
deadpixel clip.mp4 --wallpaper --cells 96,48,24,12,6 --step 2.5 --hold 1.5
deadpixel clip.mp4 --wallpaper --cells 40,30,20,14,10,7,5 --step 0.3 --hold 0.1
```

## Tips

- **Save battery:** `--fps 30 --video-width 1280`, or `deadpixel ctl set fps 15` when unplugged.
- **Seamless loops:** trim the clip so its ends match, e.g. `ffmpeg -ss 5 -t 20 -i in.mp4 -an out.mp4`.
- **`--detach` misbehaving?** Its log sits next to the socket in `$XDG_RUNTIME_DIR/deadpixel/`.
