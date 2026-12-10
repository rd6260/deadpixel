# Using `deadpixel` as a lockscreen

## Lock it

```sh
deadpixel ~/Videos/katana.mp4 --lock-dry-run                  # try it first: nothing gets locked, Ctrl+Q quits
deadpixel ~/Videos/katana.mp4 --lock                          # lock for real
deadpixel ~/Videos/katana.mp4 --lock --prompt hud             # pick a prompt style
deadpixel ~/Videos/katana.mp4 --lock --from ~/Pictures/brb.png  # open on this picture
deadpixel ~/Pictures/city.png --lock                          # images work too
```

Press any key to show the prompt, Enter to unlock, Esc to hide it.

## The starting picture

By default the lock starts from your screen as it is, windows and all, and
breaks that apart into the video. It needs `grim`; without it the lock starts
from black.

`--from IMAGE` starts from a picture instead, fading it in over your screen. To
have your windows melt away into your bare wallpaper first, make your
wallpaper-changing script save the current wallpaper's path to somewhere like
`~/.cache/wallpaper.txt`, and pass it on:

```sh
deadpixel ~/Videos/katana.mp4 --lock --from "$(cat ~/.cache/wallpaper.txt)"
```

## Prompt styles

| `--prompt` | looks like |
|---|---|
| `auto` | `box` with `--end ascii`, `panel` with `--end video` (default) |
| `box` | ASCII box with your user name in the top edge |
| `line` | User name, the input and a dashed rule |
| `bracket` | `user :: [ *******_            ]` |
| `shell` | `user@host:~$ unlock` / `password:`, and `Sorry, try again.` on a miss |
| `double` | Heavy frame of `##` and `==` |
| `panel` | Rounded translucent panel |
| `sigil` | Thorned cybersigilism line art, new every lock |
| `gothic` | An ornate gothic sword down the screen, new every lock |
| `hud` | Sci-fi terminal with clock, uptime, load and `ACCESS DENIED` |

## Lock automatically

**hypridle** (`~/.config/hypr/hypridle.conf`)

```
general {
    lock_cmd = pgrep -f '^[^ ]*deadpixel .*--lock' || deadpixel ~/Videos/katana.mp4 --lock
    before_sleep_cmd = loginctl lock-session
}

listener {
    timeout = 300
    on-timeout = loginctl lock-session
}
```

**swayidle** (sway, river, …; no `-w`)

```sh
swayidle timeout 300 "pgrep -f '^[^ ]*deadpixel .*--lock' || deadpixel ~/Videos/katana.mp4 --lock"
```

**A key** (Hyprland 0.55+, `hyprland.lua`)

```lua
hl.bind("SUPER + L", hl.dsp.exec_cmd("loginctl lock-session"))
```

Keep the `pgrep` pattern as written: a looser one matches its own shell and the
lock never starts.

## Unlock without the password

```sh
deadpixel --unlock                     # from a script or a TTY
ssh you@laptop deadpixel --unlock      # from another machine, or your phone
```

## If it crashes

The session stays locked. Switch to a TTY (Ctrl+Alt+F2), log in, and run:

```sh
hyprctl --instance 0 eval 'hl.config({ misc = { allow_session_lock_restore = true } })'
hyprctl --instance 0 eval 'hl.exec_cmd("deadpixel ~/Videos/katana.mp4 --lock")'
```

## Ideas

**Hacker terminal**

```sh
deadpixel ~/Videos/code.mp4 --lock --prompt shell --ramp ' 01' --transition decrypt
```

**Mission control**

```sh
deadpixel ~/Videos/earth.mp4 --lock --prompt hud --transition wipe --end video
```

**The blade**

```sh
deadpixel ~/Videos/katana.mp4 --lock --prompt gothic --cells 48,24,12,6 --step 1.4
```

**Slow melt:** your windows fade away into the wallpaper before it breaks apart

```sh
deadpixel ~/Videos/katana.mp4 --lock --from ~/Pictures/wall.png --fade-in 3 --lead 1 --transition infect
```

**Keeps glitching while you're away**

```sh
deadpixel ~/Videos/katana.mp4 --lock --cycle 60 --transition random
```

**Never the same twice**

```sh
#!/bin/sh
# ~/.local/bin/deadpixel-lock
video=$(find ~/Videos/locks -type f | shuf -n1)
prompt=$(printf '%s\n' box bracket shell sigil gothic hud | shuf -n1)
exec deadpixel "$video" --lock --prompt "$prompt" --transition random
```

## Tips

- **Fast lock:** `--lead 0 --step 0.4 --hold 0.15`.
- **Save battery while locked:** `--fps 30 --video-width 1280`, or lock on an image.
- **Wrong passwords count toward `pam_faillock`**, like a normal login (on Arch: 3 tries, then 10 minutes). `--pam-service NAME` uses `/etc/pam.d/NAME` instead of `login`.
