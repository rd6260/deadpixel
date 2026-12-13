//! The control sockets: Unix sockets in $XDG_RUNTIME_DIR, one request per
//! connection. `--wallpaper` listens for `deadpixel ctl`, and `--lock` (and
//! `--lock-dry-run`) for `deadpixel --unlock`.
//!
//! Wire format: the client sends its arguments separated by NUL bytes and shuts
//! down its write side; the server answers `ok\n` followed by any output, or
//! `error: <message>\n`, and closes. Requests are handled on the main thread
//! between frames (`wait` polls the socket alongside Wayland).

use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;
use wayland_client::{backend::WaylandError, Connection, EventQueue};

/// Properties `ctl get` / `ctl set` know, with what setting them does.
pub const PROPS: &[(&str, &str)] = &[
    ("media", "PATH: switch to another video or image; what's on screen breaks into it"),
    ("from", "PATH or none: the opening picture of the next replay (none: the wallpaper beneath)"),
    ("cells", "LIST: glyph widths, e.g. 32,18,10,5; reveals again from what's on screen"),
    ("end", "ascii or video; reveals again from what's on screen"),
    ("transition", "breach, infect, decrypt, wipe, rain, diagonal, ripple or random; from the next reveal"),
    ("motion", "still or live; right away"),
    ("step", "SECS per pass; from the next reveal"),
    ("hold", "SECS between passes; from the next reveal"),
    ("lead", "SECS or auto: before the first pass; from the next replay"),
    ("cycle", "SECS or off: replay the reveal that long after it ends"),
    ("edges", "on or off: outline glyphs | - / \\; right away"),
    ("fps", "frame-rate cap; right away"),
    ("font", "PATH or default; right away"),
    ("ramp", "the characters to draw with, or default; right away"),
];

pub fn prop_names() -> Vec<&'static str> {
    PROPS.iter().map(|(n, _)| *n).collect()
}

/// Help text listing the properties, for `ctl set --help`.
pub fn props_help() -> String {
    let mut s = String::from("Properties:\n");
    for (name, what) in PROPS {
        s += &format!("  {name:<11} {what}\n");
    }
    s
}

fn socket_dir() -> Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR isn't set; pass --socket PATH")?;
    Ok(PathBuf::from(runtime).join("deadpixel"))
}

/// $WAYLAND_DISPLAY, without the directory if it's an absolute path.
fn display_name() -> Option<String> {
    let display = std::env::var("WAYLAND_DISPLAY").ok().filter(|d| !d.is_empty())?;
    Some(Path::new(&display).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(display))
}

/// Where the wallpaper listens by default:
/// $XDG_RUNTIME_DIR/deadpixel/wallpaper-$WAYLAND_DISPLAY[-OUTPUT].sock
pub fn socket_path(output: Option<&str>) -> Result<PathBuf> {
    let display = display_name().unwrap_or_else(|| "wayland-0".into());
    let output = output.map(|o| format!("-{o}")).unwrap_or_default();
    Ok(socket_dir()?.join(format!("wallpaper-{display}{output}.sock")))
}

/// Where `--lock` listens: $XDG_RUNTIME_DIR/deadpixel/lock-$WAYLAND_DISPLAY.sock
pub fn lock_socket_path() -> Result<PathBuf> {
    let display = display_name().unwrap_or_else(|| "wayland-0".into());
    Ok(socket_dir()?.join(format!("lock-{display}.sock")))
}

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
}

impl Server {
    /// Listen on `path`. Fails with `busy` if another instance is already
    /// listening there; a socket file left behind by one that was killed is
    /// replaced.
    pub fn bind(path: PathBuf, busy: &str) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            if dir.file_name().is_some_and(|n| n == "deadpixel") {
                // our own folder (not a --socket elsewhere): only for this user
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        if path.exists() {
            if UnixStream::connect(&path).is_ok() {
                bail!("{busy} (socket {})", path.display());
            }
            std::fs::remove_file(&path).with_context(|| format!("removing the stale socket {}", path.display()))?;
        }
        let listener = UnixListener::bind(&path).with_context(|| format!("listening on {}", path.display()))?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener, path })
    }

    pub fn fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Answer every waiting connection with `handle(args)`.
    pub fn serve(&self, mut handle: impl FnMut(Vec<String>) -> Result<String>) {
        while let Ok((mut stream, _)) = self.listener.accept() {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut req = Vec::new();
            if (&mut stream).take(1 << 20).read_to_end(&mut req).is_err() {
                continue; // a client that never finished its request
            }
            let args = String::from_utf8_lossy(&req).split('\0').map(str::to_owned).collect();
            let reply = match handle(args) {
                Ok(out) if out.is_empty() => "ok\n".to_owned(),
                Ok(out) => format!("ok\n{}\n", out.trim_end()),
                Err(e) => format!("error: {e:#}\n"),
            };
            let _ = stream.write_all(reply.as_bytes());
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Wait until the Wayland connection or `server` has something to read, and
/// read the Wayland events (dispatch them next with `dispatch_pending`).
/// With a `timeout`, gives up waiting after that long.
/// Returns whether `server` has requests waiting (see `Server::serve`).
pub fn wait<D>(conn: &Connection, queue: &mut EventQueue<D>, server: Option<&Server>, timeout: Option<std::time::Duration>) -> Result<bool> {
    match conn.flush() {
        Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        r => r?,
    }
    let Some(guard) = queue.prepare_read() else { return Ok(false) };
    let mut fds = [
        libc::pollfd { fd: guard.connection_fd().as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: server.map_or(-1, Server::fd), events: libc::POLLIN, revents: 0 },
    ];
    // (poll skips a negative fd)
    if unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128) as i32)) } < 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e).context("waiting for events");
        }
        return Ok(false);
    }
    if fds[0].revents != 0 {
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(fds[1].revents != 0)
}

/// Send `args` and return the answer's output, or its error.
fn send(mut stream: UnixStream, args: &[String]) -> Result<String> {
    stream.write_all(args.join("\0").as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    if let Some(out) = reply.strip_prefix("ok\n") {
        return Ok(out.to_owned());
    }
    let msg = reply.trim_end();
    bail!("{}", msg.strip_prefix("error: ").unwrap_or(if msg.is_empty() { "deadpixel closed the connection without answering" } else { msg }))
}

/// `deadpixel --unlock`: unlock the `--lock` on this Wayland display. Without
/// $WAYLAND_DISPLAY (over ssh, from a TTY) every lock of this user's is unlocked.
pub fn unlock() -> Result<()> {
    let sockets = match display_name() {
        Some(_) => vec![lock_socket_path()?],
        None => {
            let dir = socket_dir()?;
            let mut found: Vec<PathBuf> = std::fs::read_dir(&dir)
                .map(|entries| entries.filter_map(|e| Some(e.ok()?.path())).collect())
                .unwrap_or_default();
            found.retain(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("lock-") && n.ends_with(".sock")));
            found.sort();
            found
        }
    };
    let mut unlocked = 0;
    for socket in &sockets {
        // a socket nobody answers on was left by a lock that died: skip it
        let Ok(stream) = UnixStream::connect(socket) else { continue };
        send(stream, &["unlock".to_owned()]).with_context(|| format!("unlocking through {}", socket.display()))?;
        unlocked += 1;
    }
    if unlocked == 0 {
        match sockets.as_slice() {
            [one] => bail!("no deadpixel lock is listening on {}", one.display()),
            _ => bail!("no deadpixel lock is running"),
        }
    }
    Ok(())
}

/// `deadpixel ctl`: send `args` to the wallpaper on `socket` and print its answer.
pub fn ctl(socket: &Path, mut args: Vec<String>) -> Result<()> {
    // paths are resolved here, relative to where ctl runs, not the wallpaper
    if let [cmd, prop, value] = args.as_mut_slice() {
        if cmd == "set" && matches!(prop.as_str(), "media" | "from" | "font") && !matches!(value.as_str(), "none" | "default") {
            if let Ok(abs) = std::fs::canonicalize(&*value) {
                *value = abs.to_string_lossy().into_owned();
            }
        }
    }
    let stream = UnixStream::connect(socket).with_context(|| format!("no deadpixel wallpaper is listening on {} (is one running with --wallpaper?)", socket.display()))?;
    print!("{}", send(stream, &args)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_reply_round_trip() {
        let dir = std::env::temp_dir().join(format!("deadpixel-ipc-test-{}", std::process::id()));
        let path = dir.join("t.sock");
        let server = Server::bind(path.clone(), "busy").unwrap();
        assert!(Server::bind(path.clone(), "busy").is_err(), "a second instance is refused");
        let client = std::thread::spawn({
            let path = path.clone();
            move || {
                let mut s = UnixStream::connect(&path).unwrap();
                s.write_all(b"set\0ramp\0 .:a b").unwrap();
                s.shutdown(std::net::Shutdown::Write).unwrap();
                let mut r = String::new();
                s.read_to_string(&mut r).unwrap();
                r
            }
        });
        let mut got = Vec::new();
        while !client.is_finished() {
            server.serve(|args| {
                got = args;
                Ok("done".into())
            });
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(client.join().unwrap(), "ok\ndone\n");
        assert_eq!(got, ["set", "ramp", " .:a b"]);
        drop(server);
        assert!(!path.exists(), "the socket is removed on exit");
        let _ = std::fs::remove_dir(dir);
    }
}
