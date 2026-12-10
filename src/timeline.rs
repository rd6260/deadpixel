//! The reveal schedule: a list of stages (cell size + source) and the
//! glitch transitions between them.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const SRC_FROM: f32 = 0.0;
pub const SRC_MEDIA: f32 = 1.0;
pub const SRC_BLACK: f32 = 2.0;
/// see-through: whatever is under our surface (the shader leaves it transparent)
pub const SRC_BENEATH: f32 = 3.0;
/// the screen as it was before we took over (--lock: captured with grim)
pub const SRC_DESK: f32 = 4.0;

/// How a pass moves across the screen. The numbers are the shader's codes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Style {
    /// The look from the reference videos: a faint ripple runs out from the
    /// middle, then the new size breaks through center-first and spreads out
    /// in ragged clumps; dark areas arrive full of filler glyphs that thin out
    Breach,
    /// Corruption grows from one random point with a scrambling edge of
    /// inverted blocks, then the leftover noise glyphs thin out
    Infect,
    /// Every cell scrambles at its own random moment
    Decrypt,
    /// Left to right
    Wipe,
    /// Top to bottom
    Rain,
    /// Corner to corner
    Diagonal,
    /// Rings out from the center
    Ripple,
    /// A different one of the above for every pass
    Random,
}

impl Style {
    const ALL: [Style; 7] = [Style::Breach, Style::Infect, Style::Decrypt, Style::Wipe, Style::Rain, Style::Diagonal, Style::Ripple];

    fn code(self) -> f32 {
        match self {
            Style::Wipe => 0.0,
            Style::Rain => 1.0,
            Style::Diagonal => 2.0,
            Style::Ripple => 3.0,
            Style::Decrypt => 4.0,
            Style::Infect => 5.0,
            Style::Breach | Style::Random => 6.0,
        }
    }
}

/// What's left on screen once the reveal is over.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum End {
    /// Keep playing as ASCII at the finest glyph size
    Ascii,
    /// One last pass into the plain video
    Video,
}

/// What the media does while the passes run.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Motion {
    /// Hold a still frame until the reveal is done, then play
    Still,
    /// Keep the video playing through the passes
    Live,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stage {
    /// glyph cell width in px at 1080p; 0 = raw pixels
    pub cell: f32,
    pub src: f32,
}

pub struct State {
    pub a: Stage,
    pub b: Stage,
    pub progress: f32,
    pub pattern: f32,
    pub seed: f32,
    pub time: f32,
    /// where `infect` starts, as a fraction of the screen
    pub origin: (f32, f32),
    /// true until the last pass has finished
    pub revealing: bool,
    /// how far the --from picture has faded in (0 black .. 1 full)
    pub from_fade: f32,
}

struct Rng(u64);

impl Rng {
    fn new() -> Self {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        Self(t | 1)
    }
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Everything about the reveal that can be set (and changed while running).
#[derive(Clone, Debug)]
pub struct Config {
    /// glyph widths, coarse to fine (empty: no glyph passes)
    pub cells: Vec<f32>,
    pub end: End,
    pub style: Style,
    pub step: f32,
    pub hold: f32,
    /// None: 1.2 s with an opening picture, 0.3 s over black / what's beneath
    pub lead: Option<f32>,
    pub cycle: Option<f32>,
    /// seconds the --from picture fades in (0 = no fade)
    pub fade: f32,
}

impl Config {
    fn end(&self) -> End {
        if self.cells.is_empty() {
            End::Video
        } else {
            self.end
        }
    }
}

pub struct Timeline {
    cfg: Config,
    /// source of the opening stage (SRC_FROM, SRC_BLACK, SRC_BENEATH or SRC_DESK)
    open: f32,
    /// the stages of the run in progress, and how long it waits before the
    /// first pass (including the fade-in on run 0)
    stages: Vec<Stage>,
    run_lead: f32,
    run: u32,
    start: Instant,
    clock: Instant,
    /// seconds the opening picture takes to fade in on run 0; 0 = no fade
    fade: f32,
    rng: Rng,
    /// per-run choices: one pattern per pass, and the infect origin
    patterns: Vec<f32>,
    origin: (f32, f32),
    /// fixed clock for offline snapshots
    pinned: Option<f32>,
}

impl Timeline {
    pub fn new(cfg: Config, has_from: bool) -> Self {
        let now = Instant::now();
        let mut t = Self {
            fade: if has_from { cfg.fade.max(0.0) } else { 0.0 },
            cfg,
            open: if has_from { SRC_FROM } else { SRC_BLACK },
            stages: Vec::new(),
            run_lead: 0.0,
            run: 0,
            start: now,
            clock: now,
            rng: Rng::new(),
            patterns: Vec::new(),
            origin: (0.5, 0.5),
            pinned: None,
        };
        t.restart();
        t
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// Change the settings. The run in progress keeps going as it was (except
    /// for --cycle, which is checked all the time); the next one uses them.
    pub fn reconfigure(&mut self, cfg: Config) {
        self.cfg = cfg;
    }

    /// What stays on screen once a reveal is over.
    fn last(&self) -> Stage {
        let raw = Stage { cell: 0.0, src: SRC_MEDIA };
        match (self.cfg.end(), self.cfg.cells.last()) {
            (End::Ascii, Some(&c)) => Stage { cell: c, src: SRC_MEDIA },
            _ => raw,
        }
    }

    /// A reveal: `open`, then every glyph size, then the end state.
    fn path(&self, open: Stage) -> Vec<Stage> {
        let glyphs = self.cfg.cells.iter().map(|&c| Stage { cell: c, src: SRC_MEDIA });
        let last = self.last();
        let tail = (last.cell == 0.0).then_some(Stage { cell: 0.0, src: SRC_MEDIA });
        std::iter::once(open).chain(glyphs).chain(tail).collect()
    }

    fn begin(&mut self, run: u32, stages: Vec<Stage>, lead: f32) {
        self.run = run;
        self.stages = stages;
        self.run_lead = lead;
        self.start = Instant::now();
        self.patterns = (0..self.stages.len())
            .map(|_| match self.cfg.style {
                Style::Random => Style::ALL[(self.rng.next() * Style::ALL.len() as f32) as usize % Style::ALL.len()].code(),
                s => s.code(),
            })
            .collect();
        self.origin = (0.25 + self.rng.next() * 0.5, 0.25 + self.rng.next() * 0.5);
    }

    /// Play the whole reveal again from the opening picture.
    pub fn restart(&mut self) {
        let lead = self.cfg.lead.unwrap_or(if self.open == SRC_FROM { 1.2 } else { 0.3 }).max(0.0);
        let stages = self.path(Stage { cell: 0.0, src: self.open });
        self.begin(0, stages, self.fade + lead);
    }

    /// Reveal again, starting right away from `open` (usually what's on screen
    /// now) instead of the opening picture.
    pub fn run_from(&mut self, open: Stage) {
        let stages = self.path(open);
        self.begin(self.run + 1, stages, 0.0);
    }

    /// The stage on screen now, or the one being revealed if a pass is running.
    pub fn showing(&mut self) -> Stage {
        let s = self.state();
        if s.progress > 0.0 {
            s.b
        } else {
            s.a
        }
    }

    /// Open with the --from picture (true) or what's beneath the surface (false)
    /// from the next `restart`.
    pub fn set_opening(&mut self, has_from: bool) {
        self.open = if has_from { SRC_FROM } else { SRC_BENEATH };
    }

    /// Start from whatever is beneath the surface instead of --from or black.
    pub fn open_over_beneath(&mut self) {
        self.open = SRC_BENEATH;
        if self.run == 0 {
            self.stages[0].src = SRC_BENEATH;
        }
    }

    /// Keep the run from going past its lead (call every frame for as long as
    /// the media has nothing to show yet).
    pub fn hold_at_lead(&mut self) {
        if self.pinned.is_some() {
            return;
        }
        let lead = std::time::Duration::from_secs_f32(self.run_lead);
        if self.start.elapsed() > lead {
            self.start = Instant::now().checked_sub(lead).unwrap_or(self.start);
        }
    }

    pub fn pin(&mut self, t: f32) {
        self.pinned = Some(t);
    }

    /// The screen was captured (see Renderer::add_desk): without --from, open
    /// on the capture itself, so taking over the screen shows no change until
    /// the first pass breaks it apart. With --from, that picture still fades
    /// in over the capture.
    pub fn open_over_screen(&mut self) {
        if self.open == SRC_FROM {
            return;
        }
        self.open = SRC_DESK;
        if self.run == 0 {
            self.stages[0].src = SRC_DESK;
        }
    }

    fn elapsed(&self, since: Instant) -> f32 {
        self.pinned.unwrap_or_else(|| since.elapsed().as_secs_f32())
    }

    pub fn state(&mut self) -> State {
        let time = self.elapsed(self.clock);
        loop {
            let lead = self.run_lead;
            let per = self.cfg.step + self.cfg.hold;
            let passes = self.stages.len() - 1;
            let reveal_end = lead + passes.saturating_sub(1) as f32 * per + self.cfg.step;
            let t = self.elapsed(self.start);

            if let Some(c) = self.cfg.cycle {
                if t > reveal_end + c && self.pinned.is_none() {
                    let stages = self.path(self.last());
                    self.begin(self.run + 1, stages, 0.0);
                    continue;
                }
            }
            let stages = &self.stages;
            let revealing = passes > 0 && t < reveal_end;
            let from_fade = if self.run == 0 && self.fade > 0.0 {
                // ease-out: most of the picture is there within the first
                // quarter, then it settles softly
                let x = 1.0 - (t / self.fade).clamp(0.0, 1.0);
                1.0 - x * x * x
            } else {
                1.0
            };
            let base = State {
                a: stages[0],
                b: stages[0],
                progress: 0.0,
                pattern: 0.0,
                seed: 0.0,
                time,
                origin: self.origin,
                revealing,
                from_fade,
            };
            if t < lead {
                return base;
            }
            let k = ((t - lead) / per) as usize;
            if k >= passes {
                return State { a: stages[passes], b: stages[passes], ..base };
            }
            let local = t - lead - k as f32 * per;
            if local >= self.cfg.step {
                return State { a: stages[k + 1], b: stages[k + 1], ..base };
            }
            return State {
                a: stages[k],
                b: stages[k + 1],
                progress: local / self.cfg.step,
                pattern: self.patterns[k],
                seed: (k as u32 * 7 + self.run * 131 + 1) as f32,
                ..base
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(cells: &[f32], fade: f32, lead: Option<f32>, step: f32, hold: f32) -> Config {
        Config { cells: cells.to_vec(), end: End::Ascii, style: Style::Breach, step, hold, lead, cycle: None, fade }
    }

    #[test]
    fn run_from_starts_at_the_given_stage_and_ends_on_the_new_config() {
        let mut t = Timeline::new(cfg(&[32.0, 10.0], 0.0, None, 0.5, 0.1), false);
        let now = Stage { cell: 10.0, src: SRC_FROM };
        t.reconfigure(Config { end: End::Video, ..cfg(&[18.0], 0.0, None, 0.5, 0.1) });
        t.run_from(now);
        t.pin(0.0);
        assert_eq!(t.state().a, now);
        t.pin(100.0);
        let s = t.state();
        assert_eq!((s.a.cell, s.a.src), (0.0, SRC_MEDIA), "ends on the plain video");
        assert_eq!(t.stages.iter().map(|s| s.cell).collect::<Vec<_>>(), vec![10.0, 18.0, 0.0]);
    }

    #[test]
    fn holds_the_opening_picture_until_the_media_is_ready() {
        let mut t = Timeline::new(cfg(&[32.0, 10.0], 0.0, Some(0.0), 0.5, 0.1), true);
        std::thread::sleep(std::time::Duration::from_millis(120));
        t.hold_at_lead();
        let s = t.state();
        assert_eq!(s.a.src, SRC_FROM, "still on the --from picture");
        assert!(s.progress < 0.05, "first pass hasn't moved: {}", s.progress);
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(t.state().progress > 0.15, "runs on once no longer held");
    }

    #[test]
    fn fade_in_eases_out() {
        let mut t = Timeline::new(cfg(&[32.0], 0.8, None, 0.9, 0.6), true);
        t.pin(0.16);
        assert!((t.state().from_fade - 0.488).abs() < 0.01);
        t.pin(0.8);
        assert_eq!(t.state().from_fade, 1.0);
    }
}
