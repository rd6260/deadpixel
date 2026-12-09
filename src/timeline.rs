//! The reveal schedule: a list of stages (cell size + source) and the
//! glitch transitions between them.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const SRC_FROM: f32 = 0.0;
pub const SRC_MEDIA: f32 = 1.0;
pub const SRC_BLACK: f32 = 2.0;
/// see-through: whatever is under our surface (the shader leaves it transparent)
pub const SRC_BENEATH: f32 = 3.0;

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

#[derive(Clone, Copy)]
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

pub struct Timeline {
    first: Vec<Stage>,
    again: Vec<Stage>,
    run: u32,
    start: Instant,
    clock: Instant,
    step: f32,
    hold: f32,
    lead: f32,
    /// seconds the opening picture takes to fade in, before the lead; 0 = no fade
    fade: f32,
    fade_secs: f32,
    cycle: Option<f32>,
    style: Style,
    rng: Rng,
    /// per-run choices: one pattern per pass, and the infect origin
    patterns: Vec<f32>,
    origin: (f32, f32),
    /// fixed clock for offline snapshots
    pinned: Option<f32>,
}

impl Timeline {
    pub fn new(cells: &[f32], has_from: bool, fade: f32, lead: Option<f32>, step: f32, hold: f32, cycle: Option<f32>, style: Style, end: End) -> Self {
        let glyphs: Vec<Stage> = cells.iter().map(|&c| Stage { cell: c, src: SRC_MEDIA }).collect();
        let raw = Stage { cell: 0.0, src: SRC_MEDIA };
        let open = Stage { cell: 0.0, src: if has_from { SRC_FROM } else { SRC_BLACK } };
        let last = match (end, glyphs.last()) {
            (End::Ascii, Some(&g)) => g,
            _ => raw,
        };
        let tail: &[Stage] = if last.cell > 0.0 { &[] } else { &[raw] };

        let first: Vec<Stage> = [open].iter().chain(&glyphs).chain(tail).copied().collect();
        let again: Vec<Stage> = [last].iter().chain(&glyphs).chain(tail).copied().collect();
        let now = Instant::now();
        let mut t = Self {
            first,
            again,
            run: 0,
            start: now,
            clock: now,
            step,
            hold,
            lead: lead.unwrap_or(if has_from { 1.2 } else { 0.3 }).max(0.0),
            fade: if has_from { fade.max(0.0) } else { 0.0 },
            fade_secs: fade.max(0.0),
            cycle,
            style,
            rng: Rng::new(),
            patterns: Vec::new(),
            origin: (0.5, 0.5),
            pinned: None,
        };
        t.new_run();
        t
    }

    fn new_run(&mut self) {
        let n = self.first.len().max(self.again.len());
        self.patterns = (0..n)
            .map(|_| match self.style {
                Style::Random => Style::ALL[(self.rng.next() * Style::ALL.len() as f32) as usize % Style::ALL.len()].code(),
                s => s.code(),
            })
            .collect();
        self.origin = (0.25 + self.rng.next() * 0.5, 0.25 + self.rng.next() * 0.5);
    }

    /// Start from whatever is beneath the surface instead of --from or black.
    pub fn open_over_beneath(&mut self) {
        self.first[0].src = SRC_BENEATH;
    }

    pub fn restart(&mut self) {
        self.run = 0;
        self.start = Instant::now();
        self.new_run();
    }

    /// Keep the first run from going past its opening picture (call every
    /// frame for as long as the media has nothing to show yet).
    pub fn hold_at_lead(&mut self) {
        if self.run != 0 || self.pinned.is_some() {
            return;
        }
        let lead = std::time::Duration::from_secs_f32(self.fade + self.lead);
        if self.start.elapsed() > lead {
            self.start = Instant::now().checked_sub(lead).unwrap_or(self.start);
        }
    }

    pub fn pin(&mut self, t: f32) {
        self.pinned = Some(t);
    }

    /// Fade the opening picture in even without --from (it then fades in over
    /// a capture of the screen, see Renderer::add_desk).
    pub fn fade_from_screen(&mut self) {
        self.fade = self.fade_secs;
    }

    fn elapsed(&self, since: Instant) -> f32 {
        self.pinned.unwrap_or_else(|| since.elapsed().as_secs_f32())
    }

    pub fn state(&mut self) -> State {
        let time = self.elapsed(self.clock);
        loop {
            let stages = if self.run == 0 { &self.first } else { &self.again };
            let lead = if self.run == 0 { self.fade + self.lead } else { 0.0 };
            let per = self.step + self.hold;
            let passes = stages.len() - 1;
            let reveal_end = lead + passes.saturating_sub(1) as f32 * per + self.step;
            let t = self.elapsed(self.start);

            if let Some(c) = self.cycle {
                if t > reveal_end + c && self.pinned.is_none() {
                    self.run += 1;
                    self.start = Instant::now();
                    self.new_run();
                    continue;
                }
            }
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
            if local >= self.step {
                return State { a: stages[k + 1], b: stages[k + 1], ..base };
            }
            return State {
                a: stages[k],
                b: stages[k + 1],
                progress: local / self.step,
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

    #[test]
    fn holds_the_opening_picture_until_the_media_is_ready() {
        let mut t = Timeline::new(&[32.0, 10.0], true, 0.0, Some(0.0), 0.5, 0.1, None, Style::Breach, End::Ascii);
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
        let mut t = Timeline::new(&[32.0], true, 0.8, None, 0.9, 0.6, None, Style::Breach, End::Ascii);
        t.pin(0.16);
        assert!((t.state().from_fade - 0.488).abs() < 0.01);
        t.pin(0.8);
        assert_eq!(t.state().from_fade, 1.0);
    }
}
