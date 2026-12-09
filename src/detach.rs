//! `--detach`: keep running in the background, independent of the terminal.
//!
//! The process forks before it starts any thread. The child starts a new
//! session (so closing the terminal doesn't hang it up), reads stdin from
//! /dev/null, and writes its output (and ffmpeg's) to a log file. The parent
//! waits until the child reports that the wallpaper is up, or why it failed,
//! so startup errors still show in the terminal; then it exits.

use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::Path;
use std::sync::Mutex;

/// the child's end of the pipe to the waiting parent, until it's told
static NOTIFY: Mutex<Option<File>> = Mutex::new(None);

/// Fork into the background. Returns in the child only; the parent exits once
/// the child calls `ready` or `fail`, or dies. Call before starting any thread.
pub fn start(log: &Path) -> Result<()> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let log_file = File::create(log).with_context(|| format!("creating the log {}", log.display()))?;
    let null = File::open("/dev/null")?;
    let mut fds = [0; 2];
    // close-on-exec: ffmpeg & co. mustn't hold the pipe open
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error()).context("creating a pipe");
    }
    // SAFETY: no other thread exists yet, so the child is a complete copy
    match unsafe { libc::fork() } {
        -1 => Err(std::io::Error::last_os_error()).context("fork"),
        0 => {
            unsafe {
                libc::close(fds[0]);
                libc::setsid();
                libc::dup2(null.as_raw_fd(), 0);
                libc::dup2(log_file.as_raw_fd(), 1);
                libc::dup2(log_file.as_raw_fd(), 2);
            }
            *NOTIFY.lock().unwrap() = Some(unsafe { File::from_raw_fd(fds[1]) });
            Ok(())
        }
        pid => {
            unsafe { libc::close(fds[1]) };
            let mut msg = Vec::new();
            let _ = unsafe { File::from_raw_fd(fds[0]) }.read_to_end(&mut msg);
            match msg.split_first() {
                Some((b'R', _)) => {
                    eprintln!("deadpixel: running in the background (pid {pid}); log: {}", log.display());
                    std::process::exit(0)
                }
                Some((b'E', why)) => bail!("{}", String::from_utf8_lossy(why)),
                _ => bail!("the background process stopped during startup; see {}", log.display()),
            }
        }
    }
}

/// Tell the waiting terminal that startup went fine (no-op without --detach).
pub fn ready() {
    if let Some(mut f) = NOTIFY.lock().unwrap().take() {
        let _ = f.write_all(b"R");
    }
}

/// Tell the waiting terminal why startup failed (no-op without --detach, or
/// once `ready` was sent).
pub fn fail(why: &str) {
    if let Some(mut f) = NOTIFY.lock().unwrap().take() {
        let _ = f.write_all(format!("E{why}").as_bytes());
    }
}
