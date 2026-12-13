//! Lockscreen state shared by the real lock and `--lock-dry-run`: the password
//! buffer, PAM checks on a worker thread, and the prompt at dead center,
//! described as a grid of characters the shader draws (plus, for some styles,
//! decorations the shader adds around it).
//!
//! The prompt stays hidden until a key is pressed, and fades away again after
//! a while with nothing typed.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const HIDE_AFTER: Duration = Duration::from_secs(10);
const FADE: f32 = 0.18;
const SHAKE: f32 = 0.45;
const FAIL_MSG: Duration = Duration::from_secs(3);

/// Colour classes for UI cells, decoded in the shader.
pub const WHITE: u8 = 1;
pub const DIM: u8 = 2;
pub const RED: u8 = 3;
pub const ACCENT: u8 = 4;

pub enum Key {
    Char(char),
    Backspace,
    Enter,
    Escape,
    ClearLine,
    /// any other key: just wakes the UI
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Prompt {
    /// `box` with --end ascii, `panel` with --end video
    Auto,
    /// ASCII box with your user name in the frame
    Box,
    /// Bare: user name, the input, and a rule under it
    Line,
    /// One line: user :: [ input field ]
    Bracket,
    /// A shell asking for your password, sudo-style ("Sorry, try again.")
    Shell,
    /// Heavy frame drawn with ## and ==
    Double,
    /// Rounded translucent panel with dots
    Panel,
    /// Cybersigilism: thorned, symmetric line art (new every lock) that grows
    /// out around the prompt
    Sigil,
    /// Gothic cybersigilism: bat-like wings of serrated blades over a haze of
    /// hairlines, dripping spikes, an ornate haloed cross and red jewels (new
    /// every lock, grows in fast)
    Gothic,
    /// Sci-fi terminal HUD: live clock and system readouts, scrolling hex,
    /// scanlines, corner brackets
    Hud,
}

impl Prompt {
    pub fn resolve(self, ascii_end: bool) -> Prompt {
        match self {
            Prompt::Auto if ascii_end => Prompt::Box,
            Prompt::Auto => Prompt::Panel,
            p => p,
        }
    }

    /// how the shader draws it: 0 ASCII cells, 1 panel, 2 sigil, 3 HUD
    fn style(self) -> f32 {
        match self {
            Prompt::Panel => 1.0,
            Prompt::Sigil | Prompt::Gothic => 2.0,
            Prompt::Hud => 3.0,
            _ => 0.0,
        }
    }
}

/// What the renderer needs to draw the prompt this frame.
pub struct Overlay {
    pub alpha: f32,
    pub cols: u32,
    pub rows: u32,
    /// per cell: (character byte, colour class); byte 0 = transparent
    pub cells: Vec<[u8; 2]>,
    pub shake: f32,
    /// 0 idle, 1 checking, 2 failed
    pub state: f32,
    pub style: f32,
    /// the grid row (fractional) that sits on the screen's centre line
    pub center_row: f32,
    /// seconds since the prompt appeared
    pub grow: f32,
    /// seconds since start, for animation
    pub clock: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Idle,
    Busy,
    Failed,
    Caps,
}

struct Ctx {
    busy: bool,
    cursor: bool,
    status: Status,
    clock: f32,
    grow: f32,
}

#[derive(Default)]
struct Sys {
    at: Option<Instant>,
    host: String,
    kernel: String,
    uptime: String,
    load: String,
    time: String,
    date: String,
}

pub struct LockUi {
    prompt: Prompt,
    service: String,
    user: String,
    input: Vec<char>,
    last_key: Option<Instant>,
    shown_at: Option<Instant>,
    checking: Option<Receiver<bool>>,
    failed_at: Option<Instant>,
    attempts: u32,
    pub caps_lock: bool,
    born: Instant,
    sys: Sys,
}

fn wipe(v: &mut Vec<char>) {
    for c in v.iter_mut() {
        *c = '\0';
    }
    v.clear();
}

pub fn current_user() -> String {
    // SAFETY: getpwuid returns a pointer into static storage or null
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            if let Ok(name) = std::ffi::CStr::from_ptr((*pw).pw_name).to_str() {
                return name.to_string();
            }
        }
    }
    std::env::var("USER").unwrap_or_default()
}

impl LockUi {
    /// `prompt` must already be resolved (see `Prompt::resolve`).
    pub fn new(prompt: Prompt, service: String) -> Self {
        Self {
            prompt,
            service,
            user: current_user(),
            input: Vec::new(),
            last_key: None,
            shown_at: None,
            checking: None,
            failed_at: None,
            attempts: 0,
            caps_lock: false,
            born: Instant::now(),
            sys: Sys::default(),
        }
    }

    /// Show the failed state without asking PAM (for --snapshot previews).
    pub fn preview_failure(&mut self) {
        self.attempts += 1;
        self.failed_at = Some(Instant::now());
        self.last_key = Some(Instant::now());
    }

    pub fn key(&mut self, key: Key) {
        let now = Instant::now();
        if self.shown_at.is_none() {
            self.shown_at = Some(now);
        }
        self.last_key = Some(now);
        if self.checking.is_some() {
            return; // ignore typing while PAM is busy
        }
        match key {
            Key::Char(c) if !c.is_control() => {
                if self.input.len() < 512 {
                    self.input.push(c);
                }
                self.failed_at = None;
            }
            Key::Char(_) | Key::Other => {}
            Key::Backspace => {
                if let Some(c) = self.input.last_mut() {
                    *c = '\0';
                }
                self.input.pop();
            }
            Key::ClearLine => wipe(&mut self.input),
            Key::Escape => {
                wipe(&mut self.input);
                self.shown_at = None;
            }
            Key::Enter => {
                if !self.input.is_empty() {
                    self.submit();
                }
            }
        }
    }

    fn submit(&mut self) {
        let password: String = self.input.iter().collect();
        wipe(&mut self.input);
        let (service, user) = (self.service.clone(), self.user.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let ok = (|| {
                let mut client = pam::Client::with_password(&service).ok()?;
                client.conversation_mut().set_credentials(user, password);
                client.authenticate().ok()
            })()
            .is_some();
            let _ = tx.send(ok);
        });
        self.checking = Some(rx);
    }

    /// Whether a password is being checked, so `poll` has something to wait for.
    pub fn is_checking(&self) -> bool {
        self.checking.is_some()
    }

    /// Poll the PAM worker. Returns true once the password was accepted.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.checking else { return false };
        match rx.try_recv() {
            Ok(true) => {
                self.checking = None;
                true
            }
            Ok(false) | Err(mpsc::TryRecvError::Disconnected) => {
                self.checking = None;
                self.attempts += 1;
                self.failed_at = Some(Instant::now());
                self.last_key = Some(Instant::now());
                false
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    pub fn overlay(&mut self) -> Overlay {
        let now = Instant::now();
        let busy = self.checking.is_some();
        // hide again after a quiet spell with nothing typed
        if let (Some(_), Some(last)) = (self.shown_at, self.last_key) {
            if !busy && self.input.is_empty() && now - last > HIDE_AFTER + Duration::from_secs_f32(FADE) {
                self.shown_at = None;
            }
        }
        let alpha = match (self.shown_at, self.last_key) {
            (Some(shown), Some(last)) => {
                let fade_in = ((now - shown).as_secs_f32() / FADE).min(1.0);
                let quiet = (now - last).as_secs_f32() - HIDE_AFTER.as_secs_f32();
                let fade_out = if busy || !self.input.is_empty() { 1.0 } else { (1.0 - quiet / FADE).clamp(0.0, 1.0) };
                fade_in * fade_out
            }
            _ => 0.0,
        };

        let failed = self.failed_at.filter(|t| now - *t < FAIL_MSG);
        let shake = failed
            .map(|t| {
                let s = (now - t).as_secs_f32();
                if s < SHAKE { (s * 46.0).sin() * (1.0 - s / SHAKE) * 14.0 } else { 0.0 }
            })
            .unwrap_or(0.0);
        let clock = (now - self.born).as_secs_f32();
        let status = if busy {
            Status::Busy
        } else if failed.is_some() {
            Status::Failed
        } else if self.caps_lock {
            Status::Caps
        } else {
            Status::Idle
        };
        let grow = self.shown_at.map(|s| (now - s).as_secs_f32()).unwrap_or(0.0);
        let blink = (clock * 1.8) as u32 % 2 == 0;
        let cx = Ctx { busy, cursor: blink && !busy, status, clock, grow };
        if matches!(self.prompt, Prompt::Hud | Prompt::Shell) {
            self.refresh_sys();
        }

        let (g, center_row) = match self.prompt {
            Prompt::Auto | Prompt::Box => self.box_grid(&cx),
            Prompt::Line => self.line_grid(&cx),
            Prompt::Bracket => self.bracket_grid(&cx),
            Prompt::Shell => self.shell_grid(&cx),
            Prompt::Double => self.double_grid(&cx),
            Prompt::Panel => self.panel_grid(&cx),
            Prompt::Sigil | Prompt::Gothic => self.sigil_grid(&cx),
            Prompt::Hud => self.hud_grid(&cx),
        };
        Overlay {
            alpha,
            cols: g.cols,
            rows: g.rows,
            cells: g.cells,
            shake,
            state: match status {
                Status::Busy => 1.0,
                Status::Failed => 2.0,
                _ => 0.0,
            },
            style: self.prompt.style(),
            center_row,
            grow,
            clock,
        }
    }

    fn masked(&self, room: usize) -> String {
        "*".repeat(self.input.len().min(room))
    }

    /// the typed input plus a blinking cursor (or a space, so it doesn't jump)
    fn field(&self, room: usize, cx: &Ctx, cursor: char) -> String {
        let mut s = self.masked(room);
        if !cx.busy {
            s.push(if cx.cursor { cursor } else { ' ' });
        }
        s
    }

    fn status_text(&self, cx: &Ctx) -> (String, u8) {
        match cx.status {
            Status::Busy => (format!("checking{}", ".".repeat((cx.clock * 3.0) as usize % 4)), ACCENT),
            Status::Failed if self.attempts > 1 => (format!("wrong password ({})", self.attempts), RED),
            Status::Failed => ("wrong password".into(), RED),
            Status::Caps => ("caps lock is on".into(), ACCENT),
            Status::Idle => (String::new(), DIM),
        }
    }

    fn user_short(&self, n: usize) -> String {
        self.user.chars().take(n).collect()
    }

    /// +-- user ------------------+
    /// |                          |
    /// |  > ******_               |
    /// |                          |
    /// +--------------------------+
    ///
    ///        wrong password
    fn box_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let (cols, rows) = (34u32, 7u32);
        let mut g = Grid::new(cols, rows);
        let w = cols as usize;
        let label = format!(" {} ", self.user_short(20));
        let top = format!("+--{label}{}+", "-".repeat(w.saturating_sub(label.len() + 4)));
        let blank = format!("|{}|", " ".repeat(w - 2));
        g.text(0, 0, &top, DIM);
        g.text(0, 3, &label, WHITE);
        for r in 1..4 {
            g.text(r, 0, &blank, DIM);
        }
        g.text(4, 0, &format!("+{}+", "-".repeat(w - 2)), DIM);
        g.text(2, 3, ">", if cx.busy { ACCENT } else { DIM });
        g.text(2, 5, &self.field(w - 9, cx, '_'), WHITE);
        let (t, c) = self.status_text(cx);
        g.center(6, &t, c);
        (g, 2.5)
    }

    ///      user
    ///   ********_
    /// --------------
    fn line_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let mut g = Grid::new(30, 5);
        g.center(0, &self.user_short(28), DIM);
        g.center(1, &self.field(26, cx, '_'), WHITE);
        g.center(2, &"-".repeat(26), if cx.busy { ACCENT } else { DIM });
        let (t, c) = self.status_text(cx);
        g.center(4, &t, c);
        (g, 1.5)
    }

    /// user :: [ ********_          ]
    fn bracket_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let cols = 46u32;
        let mut g = Grid::new(cols, 3);
        let user = self.user_short(14);
        let fw = cols as usize - user.chars().count() - 8;
        let edge = if cx.busy { ACCENT } else { WHITE };
        let mut x = g.put(0, 0, &user, WHITE);
        x = g.put(0, x, " :: ", DIM);
        x = g.put(0, x, "[ ", edge);
        x = g.put(0, x, &format!("{:<fw$}", self.field(fw - 1, cx, '_')), WHITE);
        g.put(0, x, " ]", edge);
        let (t, c) = self.status_text(cx);
        g.center(2, &t, c);
        (g, 0.5)
    }

    /// user@host:~$ unlock
    /// password: ********_
    /// Sorry, try again.
    fn shell_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let mut g = Grid::new(44, 4);
        let mut x = g.put(0, 0, &format!("{}@{}", self.user_short(16), self.sys.host.chars().take(16).collect::<String>()), ACCENT);
        x = g.put(0, x, ":~$ ", DIM);
        g.put(0, x, "unlock", WHITE);
        let x = g.put(1, 0, "password: ", DIM);
        g.put(1, x, &self.field(32, cx, '_'), WHITE);
        let (t, c) = match cx.status {
            Status::Failed if self.attempts >= 3 => (format!("unlock: {} incorrect password attempts", self.attempts), RED),
            Status::Failed => ("Sorry, try again.".to_string(), RED),
            Status::Caps => ("caps lock is on".to_string(), ACCENT),
            _ => (String::new(), DIM),
        };
        g.put(2, 0, &t, c);
        (g, 1.5)
    }

    /// ##==[ user ]==================##
    /// ##                            ##
    /// ##  >> ********_              ##
    /// ##                            ##
    /// ##============================##
    fn double_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let (cols, rows) = (36u32, 7u32);
        let w = cols as usize;
        let mut g = Grid::new(cols, rows);
        let label = format!("[ {} ]", self.user_short(20));
        let fill = w.saturating_sub(6 + label.chars().count());
        g.text(0, 0, &format!("##=={label}{}##", "=".repeat(fill)), DIM);
        g.text(0, 4, &label, WHITE);
        for r in 1..4 {
            g.text(r, 0, &format!("##{}##", " ".repeat(w - 4)), WHITE);
        }
        g.text(4, 0, &format!("##{}##", "=".repeat(w - 4)), DIM);
        for r in [0, 4] {
            g.text(r, 0, "##", WHITE);
            g.text(r, cols - 2, "##", WHITE);
        }
        g.text(2, 4, ">>", if cx.busy { ACCENT } else { DIM });
        g.text(2, 7, &self.field(w - 11, cx, '_'), WHITE);
        let (t, c) = self.status_text(cx);
        g.center(6, &t, c);
        (g, 2.5)
    }

    /// The input as dots on a rounded panel the shader draws around rows 0..2.
    fn panel_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let (cols, rows) = (30u32, 5u32);
        let mut g = Grid::new(cols, rows);
        let stars = self.masked(cols as usize - 6);
        if stars.is_empty() && !cx.busy {
            g.center(1, "password", DIM);
        } else {
            g.center(1, &stars, WHITE);
        }
        if cx.cursor && !stars.is_empty() {
            let start = (cols as usize - stars.len()) / 2;
            g.text(1, (start + stars.len()) as u32, "|", WHITE);
        }
        let (t, c) = self.status_text(cx);
        g.center(4, &t, c);
        (g, 1.5)
    }

    /// Spaced-out capitals over the sigil; the input sits on its crossguard.
    fn sigil_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let mut g = Grid::new(44, 5);
        g.center(0, &spaced(&self.user_short(12).to_uppercase()), DIM);
        g.center(2, &self.field(20, cx, '_'), WHITE);
        let (t, c) = self.status_text(cx);
        g.center(4, &spaced(&t), c);
        (g, 2.5)
    }

    fn hud_grid(&self, cx: &Ctx) -> (Grid, f32) {
        let s = &self.sys;
        let (w, rows) = (56u32, 12u32);
        let mut g = Grid::new(w, rows);
        g.put(0, 1, "// DEADPIXEL", WHITE);
        let (tag, tc) = match cx.status {
            Status::Busy => ("VERIFYING", ACCENT),
            Status::Failed => ("ACCESS DENIED", RED),
            _ => ("SESSION LOCKED", DIM),
        };
        g.text(0, w - 1 - tag.len() as u32, tag, tc);
        g.text(1, 0, &"-".repeat(w as usize), DIM);
        let mut kv = |r: u32, col: u32, k: &str, v: &str| {
            g.put(r, col, k, DIM);
            g.put(r, col + 8, &v.chars().take(20).collect::<String>(), WHITE);
        };
        kv(2, 1, "HOST", &s.host);
        kv(2, 31, "TIME", &s.time);
        kv(3, 1, "USER", &self.user);
        kv(3, 31, "DATE", &s.date);
        kv(4, 1, "UPTIME", &s.uptime);
        kv(4, 31, "LOAD", &s.load);

        g.put(6, 1, "AUTH", DIM);
        g.put(6, 9, ">", if cx.busy { ACCENT } else { WHITE });
        g.put(6, 11, &self.field(42, cx, '_'), WHITE);

        let bw = 24usize;
        let (bar, bc): (String, u8) = match cx.status {
            Status::Busy => {
                let pos = (cx.clock * 16.0) as usize % (bw + 6);
                ((0..bw).map(|i| if i < pos && i + 6 >= pos { '#' } else { '.' }).collect(), ACCENT)
            }
            Status::Failed => ("#".repeat(bw), RED),
            _ => {
                let n = self.input.len().min(bw);
                (format!("{}{}", "#".repeat(n), ".".repeat(bw - n)), WHITE)
            }
        };
        g.put(8, 1, "[", DIM);
        g.put(8, 2, &bar, bc);
        g.put(8, 2 + bw as u32, "]", DIM);
        let (t, c) = match cx.status {
            Status::Busy => (format!("VERIFYING{}", ".".repeat((cx.clock * 3.0) as usize % 4)), ACCENT),
            Status::Failed => (format!("DENIED  x{}", self.attempts), RED),
            Status::Caps => ("CAPS LOCK ON".into(), ACCENT),
            Status::Idle => ("AWAITING INPUT".into(), DIM),
        };
        g.put(8, 31, &t, c);
        g.text(9, 0, &"-".repeat(w as usize), DIM);

        // hex stream scrolling left
        let tick = (cx.clock * 7.0) as u64;
        let hex: Vec<String> = (0..11).map(|i| format!("{:04X}", mix(tick + i) & 0xFFFF)).collect();
        g.put(10, 1, &hex.join(" "), DIM);
        let foot = format!("FAILED {:02}   PID {}   KERNEL {}", self.attempts, std::process::id(), s.kernel);
        g.put(11, 1, &foot, DIM);

        // boot-in: the panel types itself out row by row when it appears
        let total = (w * rows) as usize;
        let shown = (cx.grow / 0.55 * total as f32) as usize;
        for i in shown.min(total)..total {
            if g.cells[i][0] != 0 && i < shown + 4 {
                g.cells[i] = [b"#%&@$/\\|"[(mix(i as u64 + tick) % 8) as usize], WHITE];
            } else {
                g.cells[i] = [0, 0];
            }
        }
        (g, rows as f32 / 2.0)
    }

    fn refresh_sys(&mut self) {
        if self.sys.at.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
            return;
        }
        let s = &mut self.sys;
        s.at = Some(Instant::now());
        if s.host.is_empty() {
            s.host = host_name();
            s.kernel = kernel_release();
        }
        if let Ok(up) = std::fs::read_to_string("/proc/uptime") {
            let secs = up.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) as u64;
            let (d, h, m) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
            s.uptime = if d > 0 { format!("{d}d {h}h {m}m") } else { format!("{h}h {m}m") };
        }
        if let Ok(l) = std::fs::read_to_string("/proc/loadavg") {
            s.load = l.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
        }
        // SAFETY: localtime_r fills the tm we pass in
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&now, &mut tm).is_null() {
                s.time = format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
                s.date = format!("{}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday);
            }
        }
    }
}

fn spaced(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn host_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname NUL-terminates on success
    if unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        return String::from_utf8_lossy(&buf[..end]).into_owned();
    }
    "localhost".into()
}

fn kernel_release() -> String {
    // SAFETY: uname fills the struct we pass in
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) == 0 {
            return std::ffi::CStr::from_ptr(u.release.as_ptr()).to_string_lossy().into_owned();
        }
    }
    String::new()
}

struct Grid {
    cols: u32,
    rows: u32,
    cells: Vec<[u8; 2]>,
}

impl Grid {
    fn new(cols: u32, rows: u32) -> Self {
        Self { cols, rows, cells: vec![[0, 0]; (cols * rows) as usize] }
    }

    fn text(&mut self, row: u32, col: u32, s: &str, class: u8) {
        self.put(row, col, s, class);
    }

    /// Write `s` at (row, col) and return the column after it.
    fn put(&mut self, row: u32, col: u32, s: &str, class: u8) -> u32 {
        let mut x = col;
        for ch in s.chars() {
            if x < self.cols && row < self.rows {
                let b = if ch.is_ascii() && !ch.is_ascii_control() { ch as u8 } else { b'?' };
                self.cells[(row * self.cols + x) as usize] = [b, class];
            }
            x += 1;
        }
        x
    }

    fn center(&mut self, row: u32, s: &str, class: u8) {
        let len = s.chars().count() as u32;
        self.text(row, self.cols.saturating_sub(len) / 2, s, class);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(o: &Overlay) -> String {
        o.cells.iter().map(|c| if c[0] == 0 { ' ' } else { c[0] as char }).collect()
    }

    // An unknown PAM service falls back to /etc/pam.d/other (deny everything),
    // so this goes through real PAM without counting against faillock.
    #[test]
    fn wrong_password_is_rejected() {
        let mut ui = LockUi::new(Prompt::Box, "deadpixel-test-nonexistent".into());
        "nope".chars().for_each(|c| ui.key(Key::Char(c)));
        assert!(text(&ui.overlay()).contains("****"));
        ui.key(Key::Enter);
        assert!(text(&ui.overlay()).contains("checking"));
        let start = Instant::now();
        while ui.checking.is_some() {
            assert!(!ui.poll(), "accepted a wrong password");
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        let o = ui.overlay();
        assert!(text(&o).contains("wrong password"));
        assert_eq!(o.state, 2.0);
        assert!(ui.input.is_empty());
    }

    #[test]
    fn editing() {
        let mut ui = LockUi::new(Prompt::Panel, "x".into());
        assert_eq!(ui.overlay().alpha, 0.0); // hidden until a key
        "abc".chars().for_each(|c| ui.key(Key::Char(c)));
        ui.key(Key::Backspace);
        assert_eq!(ui.input, vec!['a', 'b']);
        ui.key(Key::ClearLine);
        assert!(ui.input.is_empty());
        ui.key(Key::Enter); // empty: nothing submitted
        assert!(ui.checking.is_none());
    }

    // every style fits the GPU grid and shows the input once it's up
    #[test]
    fn every_prompt_lays_out() {
        for p in [Prompt::Box, Prompt::Line, Prompt::Bracket, Prompt::Shell, Prompt::Double, Prompt::Panel, Prompt::Sigil, Prompt::Gothic, Prompt::Hud] {
            let mut ui = LockUi::new(p, "x".into());
            "secret".chars().for_each(|c| ui.key(Key::Char(c)));
            std::thread::sleep(Duration::from_millis(600));
            let o = ui.overlay();
            assert!(o.cols <= 64 && o.rows <= 16, "{p:?} is {}x{}", o.cols, o.rows);
            assert!(text(&o).contains("******"), "{p:?} doesn't show the input");
        }
    }
}
