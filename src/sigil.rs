//! Procedural cybersigilism artwork for `--prompt sigil`: thin, thorned,
//! mirror-symmetric line art. Wing arcs rise out of a node above the prompt,
//! a spined blade runs through it, and a crossguard carries the password; one
//! red crescent breaks the symmetry. A new one is grown for every lock.
//!
//! The texture is RGBA: R white ink, G when each pixel grows in (0 at the node,
//! 1 at the farthest tip), B red ink, A any ink (for the glow). It's drawn at
//! 1080p scale, with the password row at `ANCHOR`; the centre of the screen.

use std::f32::consts::PI;
use std::ops::{Add, Mul, Sub};

pub const W: u32 = 1300;
pub const H: u32 = 800;
/// where the password row sits in the texture
pub const ANCHOR: (f32, f32) = (650.0, 420.0);
pub const MIPS: u32 = 5;

pub struct Sigil {
    pub width: u32,
    pub height: u32,
    pub anchor: (f32, f32),
    /// RGBA8 levels, largest first
    pub mips: Vec<Vec<u8>>,
    /// how long it takes to grow in, seconds
    pub grow_secs: f32,
}

#[derive(Clone, Copy, Debug)]
struct V(f32, f32);

impl Add for V {
    type Output = V;
    fn add(self, o: V) -> V {
        V(self.0 + o.0, self.1 + o.1)
    }
}
impl Sub for V {
    type Output = V;
    fn sub(self, o: V) -> V {
        V(self.0 - o.0, self.1 - o.1)
    }
}
impl Mul<f32> for V {
    type Output = V;
    fn mul(self, k: f32) -> V {
        V(self.0 * k, self.1 * k)
    }
}
impl V {
    fn dot(self, o: V) -> f32 {
        self.0 * o.0 + self.1 * o.1
    }
    fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
    fn norm(self) -> V {
        self * (1.0 / self.len().max(1e-6))
    }
    fn rot(self, a: f32) -> V {
        let (s, c) = a.sin_cos();
        V(self.0 * c - self.1 * s, self.0 * s + self.1 * c)
    }
}

struct Rng(u64);

impl Rng {
    fn f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
    fn sign(&mut self) -> f32 {
        if self.f() < 0.5 { -1.0 } else { 1.0 }
    }
}

fn bezier(c: &[V; 4], t: f32) -> V {
    let u = 1.0 - t;
    c[0] * (u * u * u) + c[1] * (3.0 * u * u * t) + c[2] * (3.0 * u * t * t) + c[3] * (t * t * t)
}

struct Canvas {
    w: u32,
    h: u32,
    /// brightness of what's drawn next (depth: dim back layers, bright front)
    ink: f32,
    white: Vec<f32>,
    red: Vec<f32>,
    grow: Vec<f32>,
    /// also draw everything mirrored about the vertical centre line
    mirror: bool,
    /// draw into the red layer
    red_ink: bool,
    /// cut a dark gap instead of drawing (for strokes that pass in front)
    erase: bool,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        let n = (w * h) as usize;
        Self { w, h, ink: 1.0, white: vec![0.0; n], red: vec![0.0; n], grow: vec![f32::MAX; n], mirror: true, red_ink: false, erase: false }
    }

    /// A tapered capsule from a (radius ra) to b (radius rb), anti-aliased.
    fn seg(&mut self, a: V, b: V, ra: f32, rb: f32, ga: f32, gb: f32) {
        self.seg1(a, b, ra, rb, ga, gb);
        if self.mirror {
            let w = self.w as f32;
            let m = |v: V| V(w - v.0, v.1);
            self.seg1(m(a), m(b), ra, rb, ga, gb);
        }
    }

    fn seg1(&mut self, a: V, b: V, ra: f32, rb: f32, ga: f32, gb: f32) {
        let r = ra.max(rb) + 1.5;
        let x0 = (a.0.min(b.0) - r).floor().max(0.0) as i32;
        let x1 = (a.0.max(b.0) + r).ceil().min(self.w as f32 - 1.0) as i32;
        let y0 = (a.1.min(b.1) - r).floor().max(0.0) as i32;
        let y1 = (a.1.max(b.1) + r).ceil().min(self.h as f32 - 1.0) as i32;
        let ab = b - a;
        let l2 = ab.dot(ab).max(1e-6);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let p = V(x as f32 + 0.5, y as f32 + 0.5);
                let t = ((p - a).dot(ab) / l2).clamp(0.0, 1.0);
                let d = (p - (a + ab * t)).len();
                let rr = ra + (rb - ra) * t;
                let cov = (rr + 0.5 - d).clamp(0.0, 1.0) * (2.0 * rr).min(1.0);
                if cov <= 0.0 {
                    continue;
                }
                let i = (y as u32 * self.w + x as u32) as usize;
                if self.erase {
                    self.white[i] *= 1.0 - cov;
                    continue;
                }
                let layer = if self.red_ink { &mut self.red } else { &mut self.white };
                layer[i] = layer[i].max(cov * self.ink);
                let g = ga + (gb - ga) * t;
                if g < self.grow[i] {
                    self.grow[i] = g;
                }
            }
        }
    }

    /// A stroke along `pts`, tapering w0 → w1, studded with thorns that point
    /// along the stroke; some thorns become smaller thorned branches.
    fn stroke(&mut self, rng: &mut Rng, pts: &[V], w0: f32, w1: f32, g0: f32, depth: u32, thorns: f32) {
        if pts.len() < 2 {
            return;
        }
        let mut s = vec![0.0f32; pts.len()];
        for i in 1..pts.len() {
            s[i] = s[i - 1] + (pts[i] - pts[i - 1]).len();
        }
        let total = s[pts.len() - 1].max(1.0);
        let width = |d: f32| w0 + (w1 - w0) * (d / total).clamp(0.0, 1.0).powf(0.7);
        for i in 0..pts.len() - 1 {
            self.seg(pts[i], pts[i + 1], width(s[i]), width(s[i + 1]), g0 + s[i], g0 + s[i + 1]);
        }
        if thorns <= 0.0 {
            return;
        }

        let mut next = rng.range(6.0, 16.0);
        let mut i = 0;
        while next < total * 0.95 {
            while i + 2 < pts.len() && s[i + 1] < next {
                i += 1;
            }
            let pos = pts[i];
            let tan = (pts[i + 1] - pts[i]).norm();
            let w = width(next);
            let side = rng.sign();
            let g = g0 + next;
            let branch_p = [0.2, 0.13, 0.05, 0.0][depth.min(3) as usize];
            if rng.f() < branch_p && total - next > 50.0 {
                let dir = tan.rot(side * rng.range(0.35, 0.95));
                let curl = side * rng.range(0.5, 1.9);
                let len = rng.range(40.0, 150.0) * if depth == 0 { 1.0 } else { 0.55 } * (0.45 + w / w0.max(0.1) * 0.6);
                let c = [pos, pos + dir * (len * 0.4), pos + dir.rot(curl * 0.5) * (len * 0.8), pos + dir.rot(curl) * len];
                let pts = sample_bezier(&c, 2.5);
                self.stroke(rng, &pts, w * 0.8, 0.25, g, depth + 1, thorns);
            } else {
                let dir = tan.rot(side * rng.range(0.4, 1.2));
                // mostly short barbs, now and then a long needle
                let needle = if rng.f() < 0.1 { rng.range(2.0, 3.2) } else { 1.0 };
                let len = rng.range(6.0, 22.0) * (0.45 + w * 0.42) * needle;
                let mid = pos + dir * (len * 0.55);
                let tip = mid + dir.rot(-side * rng.range(0.1, 0.45)) * (len * 0.45);
                self.seg(pos, mid, w * 0.85, w * 0.38 + 0.15, g, g + len * 0.55);
                self.seg(mid, tip, w * 0.38 + 0.15, 0.12, g + len * 0.55, g + len);
            }
            next += rng.range(5.0, 16.0) / thorns;
        }

        // a forked barb at the tip
        if depth == 0 && total > 120.0 {
            let n = pts.len();
            let tip = pts[n - 1];
            let tan = (pts[n - 1] - pts[n - 3]).norm();
            for a in [-0.55f32, 0.0, 0.55] {
                let l = rng.range(10.0, 24.0) * if a == 0.0 { 1.4 } else { 1.0 };
                let end = tip + tan.rot(a + rng.range(-0.15, 0.15)) * l;
                self.seg(tip, end, w1.max(0.6), 0.12, g0 + total, g0 + total + l);
            }
        }
    }

    fn curve(&mut self, rng: &mut Rng, c: [V; 4], w0: f32, w1: f32, g0: f32, thorns: f32) {
        let pts = wobble(rng, sample_bezier(&c, 2.0), 1.0 + w0 * 0.5);
        self.stroke(rng, &pts, w0, w1, g0, 0, thorns);
    }

    /// A straight blade with mirrored spine spikes that shrink toward the tip.
    fn blade(&mut self, rng: &mut Rng, base: V, tip: V, w_base: f32, g0: f32, spike: f32) {
        let pts = sample_line(base, tip, 2.0);
        self.stroke(rng, &pts, w_base, 0.35, g0, 0, 0.0);
        let len = (tip - base).len();
        let along = (tip - base).norm();
        let mut d = rng.range(10.0, 18.0);
        while d < len * 0.9 {
            let f = 1.0 - d / len;
            let pos = base + along * d;
            let w = w_base * (0.35 + 0.65 * f);
            let l = spike * f * rng.range(0.5, 1.0) + 4.0;
            // spikes go out sideways, leaning toward the tip
            let dir = V(1.0, 0.0).rot(if along.1 < 0.0 { -1.0 } else { 1.0 } * rng.range(0.25, 0.7));
            let mid = pos + dir * (l * 0.6);
            self.seg(pos, mid, w * 0.6, w * 0.3 + 0.15, g0 + d, g0 + d + l * 0.6);
            self.seg(mid, mid + dir.rot(along.1.signum() * 0.35) * (l * 0.4), w * 0.3 + 0.15, 0.12, g0 + d + l * 0.6, g0 + d + l);
            d += rng.range(9.0, 22.0);
        }
    }

    fn diamond(&mut self, c: V, rx: f32, ry: f32, w: f32, g: f32) {
        let p = [V(c.0, c.1 - ry), V(c.0 + rx, c.1), V(c.0, c.1 + ry), V(c.0 - rx, c.1)];
        for i in 0..4 {
            self.seg(p[i], p[(i + 1) % 4], w, w, g, g);
        }
    }
}

fn sample_bezier(c: &[V; 4], step: f32) -> Vec<V> {
    let rough = (c[1] - c[0]).len() + (c[2] - c[1]).len() + (c[3] - c[2]).len();
    let n = (rough / step).ceil().max(4.0) as usize;
    (0..=n).map(|i| bezier(c, i as f32 / n as f32)).collect()
}

/// Push the points sideways a little along the way, so curves aren't too clean.
fn wobble(rng: &mut Rng, pts: Vec<V>, amp: f32) -> Vec<V> {
    let (f1, f2, p1, p2) = (rng.range(0.03, 0.06), rng.range(0.1, 0.2), rng.range(0.0, 6.3), rng.range(0.0, 6.3));
    let n = pts.len();
    let mut s = 0.0;
    (0..n)
        .map(|i| {
            if i > 0 {
                s += (pts[i] - pts[i - 1]).len();
            }
            let tan = (pts[(i + 1).min(n - 1)] - pts[i.saturating_sub(1)]).norm();
            let normal = V(-tan.1, tan.0);
            let fade = (i.min(n - 1 - i) as f32 / 12.0).min(1.0); // ends stay put
            pts[i] + normal * (((s * f1 + p1).sin() * 0.7 + (s * f2 + p2).sin() * 0.3) * amp * fade)
        })
        .collect()
}

fn sample_line(a: V, b: V, step: f32) -> Vec<V> {
    let n = ((b - a).len() / step).ceil().max(1.0) as usize;
    (0..=n).map(|i| a + (b - a) * (i as f32 / n as f32)).collect()
}

/// Grow a new sigil from `seed`.
pub fn generate(seed: u64) -> Sigil {
    let mut rng = Rng(seed | 1);
    for _ in 0..8 {
        rng.f();
    }
    let mut cv = Canvas::new(W, H);
    let cx = W as f32 / 2.0;
    let (ax, ay) = ANCHOR;
    let node = V(cx, ay - 110.0);
    let j = |rng: &mut Rng, k: f32| V(rng.range(-k, k), rng.range(-k, k));

    // upper blade and its crossbar
    let top = V(cx, rng.range(25.0, 60.0));
    cv.blade(&mut rng, node, top, 4.5, 0.0, 26.0);
    let bar_y = top.1 + rng.range(55.0, 85.0);
    let bar = V(cx, bar_y);
    let bar_end = V(cx + rng.range(38.0, 60.0), bar_y);
    cv.stroke(&mut rng, &sample_line(bar, bar_end, 2.0), 2.2, 0.3, node.1 - bar_y, 0, 0.6);
    cv.diamond(bar, 7.0, 10.0, 1.1, node.1 - bar_y);
    cv.diamond(node, 11.0, 17.0, 1.4, 0.0);
    cv.diamond(node, 4.0, 6.0, 1.0, 0.0);

    // wings: big horn, mid wing, low wing, inner curl
    let wings = [
        ([V(6.0, -4.0), V(50.0, -190.0), V(350.0, -270.0), V(600.0, 20.0)], 4.6, 1.0),
        ([V(8.0, 2.0), V(130.0, -110.0), V(370.0, -140.0), V(530.0, 160.0)], 3.6, 1.0),
        ([V(10.0, 6.0), V(170.0, -30.0), V(350.0, -10.0), V(430.0, 250.0)], 3.0, 1.1),
        ([V(5.0, -10.0), V(30.0, -110.0), V(110.0, -170.0), V(170.0, -140.0)], 2.2, 1.3),
    ];
    let filaments = [
        ([V(4.0, -6.0), V(90.0, -230.0), V(300.0, -300.0), V(470.0, -230.0)], 1.5, 1.4),
        ([V(9.0, 8.0), V(220.0, 40.0), V(380.0, 120.0), V(470.0, 330.0)], 1.4, 1.4),
    ];
    for (c, w, th) in wings.into_iter().chain(filaments) {
        let mut pts = c.map(|v| node + v);
        for p in pts.iter_mut().skip(1) {
            *p = *p + j(&mut rng, 22.0);
        }
        cv.curve(&mut rng, pts, w, 0.3, 0.0, th);
    }
    // tendrils hanging off the horn tips
    for _ in 0..2 {
        let start = node + V(rng.range(420.0, 560.0), rng.range(-40.0, 120.0));
        let c = [start, start + V(rng.range(10.0, 50.0), rng.range(40.0, 90.0)), start + V(rng.range(-40.0, 30.0), rng.range(110.0, 190.0)), start + V(rng.range(-90.0, -20.0), rng.range(150.0, 240.0))];
        cv.curve(&mut rng, c, 1.6, 0.25, 520.0, 1.2);
    }

    // crossguard carrying the password
    let gap = 150.0;
    let reach = rng.range(300.0, 350.0);
    let g_guard = 300.0;
    let guard = wobble(&mut rng, sample_line(V(cx + gap, ay), V(cx + reach, ay), 2.0), 0.8);
    cv.stroke(&mut rng, &guard, 1.5, 1.0, g_guard, 2, 0.8);
    cv.diamond(V(cx + gap, ay), 4.0, 9.0, 1.0, g_guard);
    let end = V(cx + reach, ay);
    let hook = [end, end + V(55.0, 0.0), end + V(70.0, 50.0), end + V(30.0, 62.0)];
    cv.curve(&mut rng, hook, 1.3, 0.25, g_guard + reach - gap, 0.9);
    let up = [end, end + V(30.0, -10.0), end + V(60.0, -60.0), end + V(40.0, -95.0)];
    cv.curve(&mut rng, up, 1.1, 0.2, g_guard + reach - gap, 0.9);

    // lower blade with its pommel and tendrils
    let low = V(cx, ay + 82.0);
    cv.diamond(low, 9.0, 13.0, 1.3, g_guard);
    let low_tip = V(cx, H as f32 - rng.range(8.0, 30.0));
    cv.blade(&mut rng, low + V(0.0, 13.0), low_tip, 4.6, g_guard, 30.0);
    let t0 = low + V(2.0, 30.0);
    let c = [t0, t0 + V(80.0, 10.0), t0 + V(110.0, 110.0), t0 + V(50.0, rng.range(170.0, 230.0))];
    cv.curve(&mut rng, c, 2.0, 0.25, g_guard + 40.0, 1.0);

    // one red crescent, off to one side
    cv.mirror = false;
    cv.red_ink = true;
    let side = rng.sign();
    let cc = V(cx + side * rng.range(250.0, 330.0), ay + rng.range(150.0, 230.0));
    let r = rng.range(58.0, 82.0);
    let a0 = rng.range(0.0, 2.0 * PI);
    let arc: Vec<V> = (0..=90).map(|i| cc + V(1.0, 0.0).rot(a0 + i as f32 / 90.0 * PI * 1.35) * r).collect();
    cv.stroke(&mut rng, &arc, 2.8, 0.3, g_guard + 200.0, 1, 1.5);
    cv.stroke(&mut rng, &sample_line(cc + V(-r * 0.5, 0.0), cc + V(r * 0.5, 0.0), 2.0), 0.8, 0.8, g_guard + 200.0, 2, 0.0);
    cv.stroke(&mut rng, &sample_line(cc + V(0.0, -r * 0.5), cc + V(0.0, r * 0.5), 2.0), 0.8, 0.8, g_guard + 200.0, 2, 0.0);
    let _ = ax;

    finish(cv, cx, ay, ANCHOR, 1.3)
}

/// Clear the text rows (user name, password, status around `ay`), then pack
/// into RGBA mips: R white, G growth order, B red, A any ink.
fn finish(mut cv: Canvas, cx: f32, ay: f32, anchor: (f32, f32), grow_secs: f32) -> Sigil {
    let (w0, h0) = (cv.w, cv.h);
    let clear = [(ay - 52.0, 210.0), (ay, 146.0), (ay + 52.0, 270.0)];
    for y in 0..h0 {
        for x in 0..w0 {
            let (dx, fy) = ((x as f32 + 0.5 - cx).abs(), y as f32 + 0.5);
            let mut keep = 1.0f32;
            for (ry, half) in clear {
                let ex = ((dx - half) / 14.0).clamp(0.0, 1.0);
                let ey = (((fy - ry).abs() - 16.0) / 10.0).clamp(0.0, 1.0);
                keep = keep.min(ex.max(ey));
            }
            let i = (y * w0 + x) as usize;
            cv.white[i] *= keep;
            cv.red[i] *= keep;
        }
    }

    let gmax = cv.grow.iter().copied().filter(|g| *g < f32::MAX).fold(1.0f32, f32::max);
    let mut base = vec![0u8; (w0 * h0 * 4) as usize];
    for i in 0..(w0 * h0) as usize {
        let g = if cv.grow[i] < f32::MAX { cv.grow[i] / gmax } else { 1.0 };
        base[i * 4] = (cv.white[i].min(1.0) * 255.0) as u8;
        base[i * 4 + 1] = (g.clamp(0.0, 1.0) * 255.0) as u8;
        base[i * 4 + 2] = (cv.red[i].min(1.0) * 255.0) as u8;
        base[i * 4 + 3] = (cv.white[i].max(cv.red[i]).min(1.0) * 255.0) as u8;
    }
    let mut mips = vec![base];
    let (mut w, mut h) = (w0, h0);
    for _ in 1..MIPS {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let prev = mips.last().unwrap();
        let mut out = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let at = |xx: u32, yy: u32| prev[((yy.min(h - 1) * w + xx.min(w - 1)) * 4 + c) as usize] as u32;
                    let sum = at(2 * x, 2 * y) + at(2 * x + 1, 2 * y) + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1);
                    out[((y * nw + x) * 4 + c) as usize] = (sum / 4) as u8;
                }
            }
        }
        mips.push(out);
        (w, h) = (nw, nh);
    }
    Sigil { width: w0, height: h0, anchor, mips, grow_secs }
}

// ---------------------------------------------------------------------------
// gothic: the denser, sharper take. Bat-like wings fanned out of serrated
// blades over a haze of hairlines, stalactite drips, an ornate cross with a
// rose-window halo, a beaded crossguard and a double-edged lower blade, star
// glints and a few red jewels. Three depths: dim hair, wings, bright cross.

fn spike_pts(base: V, dir: V, len: f32, bend: f32) -> Vec<V> {
    let c = [base, base + dir * (len * 0.35), base + dir.rot(bend * 0.5) * (len * 0.7), base + dir.rot(bend) * len];
    sample_bezier(&c, 2.0)
}

/// point and direction at arc length `d` along `pts` (with lengths `s`)
fn at(pts: &[V], s: &[f32], d: f32) -> (V, V) {
    let i = s.iter().position(|&x| x >= d).unwrap_or(pts.len() - 1).clamp(1, pts.len() - 1);
    (pts[i], (pts[i] - pts[i - 1]).norm())
}

impl Canvas {
    /// A tapered stroke with a rough edge and straight, sharp barbs that lean
    /// toward the tip. Returns the arc length at each point.
    fn barbed(&mut self, rng: &mut Rng, pts: &[V], w0: f32, w1: f32, g0: f32, barbs: f32, barb_len: f32) -> Vec<f32> {
        let mut s = vec![0.0f32; pts.len()];
        if pts.len() < 2 {
            return s;
        }
        for i in 1..pts.len() {
            s[i] = s[i - 1] + (pts[i] - pts[i - 1]).len();
        }
        let total = s[pts.len() - 1].max(1.0);
        let (p1, p2) = (rng.range(0.0, 6.3), rng.range(0.0, 6.3));
        let width = |d: f32| {
            let base = w0 + (w1 - w0) * (d / total).clamp(0.0, 1.0).powf(0.85);
            base * (1.0 + 0.2 * (d * 0.21 + p1).sin() + 0.12 * (d * 0.67 + p2).sin()).max(0.4)
        };
        for i in 0..pts.len() - 1 {
            self.seg(pts[i], pts[i + 1], width(s[i]), width(s[i + 1]), g0 + s[i], g0 + s[i + 1]);
        }
        if barbs > 0.0 {
            let mut next = rng.range(8.0, 18.0);
            while next < total * 0.93 {
                let (pos, tan) = at(pts, &s, next);
                let w = width(next);
                let ang = rng.sign() * rng.range(0.32, 0.72);
                let len = barb_len * rng.range(0.45, 1.0) * (0.35 + (1.0 - next / total) * 0.9);
                self.seg(pos, pos + tan.rot(ang) * len, w * 0.75, 0.07, g0 + next, g0 + next + len);
                next += rng.range(9.0, 24.0) / barbs;
            }
        }
        s
    }

    /// a hairline
    fn hair(&mut self, rng: &mut Rng, base: V, dir: V, len: f32, bend: f32, g0: f32) {
        let pts = wobble(rng, spike_pts(base, dir, len, bend), 0.8);
        self.barbed(rng, &pts, 0.5, 0.06, g0, 0.0, 0.0);
    }

    /// a four-point star glint
    fn star(&mut self, c: V, size: f32, g: f32) {
        for (d, l) in [(V(0.0, -1.0), size), (V(0.0, 1.0), size * 0.8), (V(1.0, 0.0), size * 0.5), (V(-1.0, 0.0), size * 0.5)] {
            self.seg(c, c + d * l, 1.1, 0.05, g, g + l);
        }
        for a in 0..4 {
            let d = V(1.0, 0.0).rot(PI / 4.0 + a as f32 * PI / 2.0);
            self.seg(c, c + d * (size * 0.22), 0.6, 0.05, g, g + 4.0);
        }
    }

    fn ring(&mut self, c: V, r: f32, w: f32, g: f32) {
        let n = ((2.0 * PI * r) / 3.0).ceil().max(12.0) as usize;
        for i in 0..n {
            let (a0, a1) = (i as f32 / n as f32 * 2.0 * PI, (i + 1) as f32 / n as f32 * 2.0 * PI);
            self.seg(c + V(a0.cos(), a0.sin()) * r, c + V(a1.cos(), a1.sin()) * r, w, w, g, g);
        }
    }

    fn dot(&mut self, c: V, r: f32, g: f32) {
        self.seg(c, c + V(0.01, 0.0), r, r, g, g);
    }

    fn line(&mut self, rng: &mut Rng, a: V, b: V, w0: f32, w1: f32, g0: f32, barbs: f32, barb_len: f32) {
        self.barbed(rng, &sample_line(a, b, 2.0), w0, w1, g0, barbs, barb_len);
    }
}

/// Grow a new gothic sword sigil from `seed`: hilt above the password, the
/// crossguard carrying it, the blade below with a thorned vine coiled round it.
pub fn generate_gothic(seed: u64) -> Sigil {
    let (w, h) = (1100u32, 1060u32);
    let (wf, hf) = (w as f32, h as f32);
    let mut rng = Rng(seed | 1);
    for _ in 0..8 {
        rng.f();
    }
    let mut cv = Canvas::new(w, h);
    let cx = wf / 2.0;
    let ay = 530.0;

    // ---- crossguard on the password row: heavy double-outlined quillons
    // curling up into fleurs, spiral scrolls, thorned shoots, a thinner pair
    // curling down, drips and hair
    let g_guard = 0.0;
    let q0 = V(cx + 150.0, ay);
    cv.ink = 1.0;
    cv.line(&mut rng, V(q0.0, ay - 18.0), V(q0.0, ay + 18.0), 3.0, 3.0, g_guard, 0.0, 0.0);
    cv.diamond(V(q0.0, ay), 7.0, 13.0, 1.3, g_guard);
    let up_end = V(cx + rng.range(360.0, 395.0), ay - rng.range(70.0, 100.0));
    let quillon = [V(q0.0 + 4.0, ay - 3.0), V(cx + 255.0, ay + 4.0), V(cx + 330.0, ay - 14.0), up_end];
    let qp = wobble(&mut rng, sample_bezier(&quillon, 2.0), 1.0);
    let qs = cv.barbed(&mut rng, &qp, 7.0, 2.6, g_guard, 0.7, 16.0);
    let ql = *qs.last().unwrap_or(&1.0);
    cv.ink = 0.6;
    let outline: Vec<V> = qp.windows(2).map(|p| p[0] + (p[1] - p[0]).norm().rot(-PI / 2.0) * 9.0).collect();
    cv.barbed(&mut rng, &outline, 0.8, 0.5, g_guard, 0.0, 0.0);
    let (_, qt) = at(&qp, &qs, ql);
    cv.ink = 1.0;
    for (a, l, wd) in [(0.0f32, 56.0, 3.6), (-0.7, 36.0, 2.4), (0.7, 36.0, 2.4)] {
        cv.line(&mut rng, up_end, up_end + qt.rot(a) * l, wd, 0.06, g_guard + ql, 0.0, 0.0);
    }
    cv.diamond(up_end, 6.0, 9.0, 1.1, g_guard + ql);
    // a spiral scroll hanging under the quillon
    let (sp_at, _) = at(&qp, &qs, ql * 0.42);
    let sc = sp_at + V(4.0, 24.0);
    let spiral: Vec<V> = (0..=80)
        .map(|i| {
            let t = i as f32 / 80.0;
            let a = -PI / 2.0 + t * PI * 3.4;
            sc + V(a.cos(), a.sin()) * (22.0 * (1.0 - t * 0.85))
        })
        .collect();
    cv.ink = 0.95;
    cv.barbed(&mut rng, &spiral, 2.4, 0.7, g_guard + ql * 0.42, 0.0, 0.0);
    // thorned shoots off the quillon
    cv.ink = 0.9;
    for k in 0..2 {
        let (p, t) = at(&qp, &qs, ql * (0.62 + 0.2 * k as f32));
        let d = t.rot(-rng.range(0.7, 1.1));
        let l = rng.range(60.0, 110.0);
        let c = [p, p + d * (l * 0.4), p + d.rot(0.5) * (l * 0.8), p + d.rot(1.0) * l];
        cv.curve(&mut rng, c, 2.2, 0.2, g_guard + ql * 0.62, 1.4);
    }
    let low = [V(q0.0 + 4.0, ay + 8.0), V(cx + 245.0, ay + 24.0), V(cx + 305.0, ay + 74.0), V(cx + 288.0, ay + 124.0)];
    cv.ink = 0.9;
    let lp = wobble(&mut rng, sample_bezier(&low, 2.0), 1.0);
    cv.barbed(&mut rng, &lp, 3.4, 0.1, g_guard + 10.0, 0.9, 11.0);
    cv.ink = 0.38;
    for _ in 0..16 {
        let d = rng.range(0.0, 0.95) * ql;
        let (p, t) = at(&qp, &qs, d);
        let off = t.rot(PI / 2.0) * rng.range(-9.0, 9.0);
        let (hd, hl) = (t.rot(rng.range(-0.1, 0.1)), rng.range(40.0, 160.0));
        let hb = rng_bend(&mut rng);
        cv.hair(&mut rng, p + off, hd, hl, hb, g_guard + d);
    }
    cv.ink = 0.75;
    for _ in 0..8 {
        let d = rng.range(0.25, 0.95) * ql;
        let (p, _) = at(&qp, &qs, d);
        let l = rng.range(20.0, 130.0);
        let dw = rng.range(0.8, 1.8);
        let dp = spike_pts(p, V(rng.range(-0.05, 0.05), 1.0).norm(), l, 0.0);
        cv.barbed(&mut rng, &dp, dw, 0.06, g_guard + d, 0.6, 6.0);
    }
    cv.ink = 1.0;
    cv.star(up_end + qt * 82.0, 16.0, g_guard + ql + 70.0);

    // ---- grip: banded, cross-wrapped, flared ferrule
    let g_hilt = 60.0;
    let pom = V(cx, 236.0);
    let grip_top = pom.1 + 36.0;
    let grip_bot = ay - 92.0;
    cv.ink = 1.0;
    cv.line(&mut rng, V(cx + 9.0, grip_bot), V(cx + 9.0, grip_top), 1.4, 1.4, g_hilt, 0.0, 0.0);
    cv.line(&mut rng, V(cx, grip_bot), V(cx, grip_top), 1.6, 1.6, g_hilt, 0.0, 0.0);
    cv.ink = 0.7;
    let mut y = grip_bot - 8.0;
    while y > grip_top + 8.0 {
        let g = g_hilt + grip_bot - y;
        cv.seg(V(cx - 9.0, y + 5.0), V(cx + 9.0, y - 5.0), 0.7, 0.7, g, g);
        y -= 10.0;
    }
    cv.ink = 1.0;
    let mut y = grip_bot - 30.0;
    while y > grip_top + 20.0 {
        let g = g_hilt + grip_bot - y;
        cv.line(&mut rng, V(cx, y), V(cx + 15.0, y), 2.0, 2.0, g, 0.0, 0.0);
        cv.line(&mut rng, V(cx + 15.0, y), V(cx + 26.0, y - 6.0), 1.4, 0.06, g, 0.0, 0.0);
        y -= 52.0;
    }
    let fer = V(cx, grip_bot + 6.0);
    cv.line(&mut rng, fer, fer + V(20.0, 4.0), 2.4, 0.4, g_hilt, 0.0, 0.0);
    cv.ring(fer + V(0.0, 6.0), 5.0, 1.2, g_hilt);

    // ---- pommel: crowned ring, quatrefoil, fleur finial, a burst behind
    let g_pom = g_hilt + grip_bot - grip_top;
    cv.ink = 0.55;
    for _ in 0..12 {
        let a = rng.range(-PI * 0.97, PI * 0.12);
        let d = V(a.cos(), a.sin());
        let mut l = rng.range(80.0, 270.0);
        if d.1 < -0.1 {
            l = l.min((pom.1 - 46.0) / -d.1);
        }
        cv.ink = 0.55;
        let rp = spike_pts(pom + d * 36.0, d, l, rng_bend(&mut rng) * 0.5);
        cv.barbed(&mut rng, &rp, 2.2, 0.06, g_pom + 20.0, 0.7, 10.0);
        cv.ink = 0.3;
        for _ in 0..5 {
            let (hd, hl) = (d.rot(rng.range(-0.12, 0.12)), l * rng.range(0.6, 1.4));
            cv.hair(&mut rng, pom + d * 36.0, hd, hl, 0.0, g_pom + 20.0);
        }
    }
    cv.ink = 1.0;
    cv.ring(pom, 34.0, 2.0, g_pom);
    cv.ring(pom, 27.0, 0.8, g_pom);
    for d in [V(9.0, 0.0), V(-9.0, 0.0), V(0.0, 9.0), V(0.0, -9.0)] {
        cv.ring(pom + d, 8.0, 1.0, g_pom);
    }
    for i in 0..16 {
        let a = -PI / 2.0 + i as f32 / 16.0 * 2.0 * PI;
        let d = V(a.cos(), a.sin());
        let l = if i % 4 == 0 { 46.0 } else if i % 2 == 0 { 24.0 } else { 13.0 };
        cv.line(&mut rng, pom + d * 34.0, pom + d * (34.0 + l), if i % 4 == 0 { 3.0 } else { 1.8 }, 0.06, g_pom + 10.0, 0.0, 0.0);
    }
    let fin = pom + V(0.0, -34.0);
    cv.line(&mut rng, fin, V(cx, 6.0), 3.6, 0.06, g_pom + 10.0, 0.0, 0.0);
    let curl = [fin, fin + V(14.0, -4.0), fin + V(26.0, -24.0), fin + V(20.0, -44.0)];
    cv.barbed(&mut rng, &sample_bezier(&curl, 2.0), 2.4, 0.08, g_pom + 12.0, 0.0, 0.0);
    // a small cross on the spire, and a faint ring round the crown
    let bar = V(cx, fin.1 - 92.0);
    let g_bar = g_pom + 100.0;
    cv.line(&mut rng, bar, bar + V(26.0, 0.0), 2.4, 1.0, g_bar, 0.0, 0.0);
    for (d, l, wd) in [(V(1.0, 0.0), 16.0, 1.6), (V(0.8, -0.6), 11.0, 1.1), (V(0.8, 0.6), 11.0, 1.1)] {
        cv.line(&mut rng, bar + V(26.0, 0.0), bar + V(26.0, 0.0) + d * l, wd, 0.05, g_bar + 26.0, 0.0, 0.0);
    }
    cv.diamond(bar, 5.0, 8.0, 1.0, g_bar);
    cv.ink = 0.45;
    cv.ring(pom, 62.0, 0.7, g_pom);
    cv.ink = 0.6;
    for i in 0..40 {
        let a = i as f32 / 40.0 * 2.0 * PI;
        let d = V(a.cos(), a.sin());
        let l = if i % 2 == 0 { 7.0 } else { 3.0 };
        cv.seg(pom + d * 62.0, pom + d * (62.0 + l), 0.6, 0.1, g_pom, g_pom + 3.0);
    }
    cv.ink = 1.0;

    // ---- blade: rose window at the root, thorny double edge, bevels,
    // fuller with runes, engraving hatch, flamberge spikes near the root
    let g_blade = 60.0;
    let b0 = ay + 95.0;
    let b1 = hf - 170.0;
    let tipy = hf - 14.0;
    let half = |y: f32| {
        if y < b0 + 20.0 {
            16.0 + 18.0 * (y - b0) / 20.0 // angled shoulders
        } else if y < b1 {
            34.0 - 8.0 * (y - b0) / (b1 - b0)
        } else {
            26.0 * (1.0 - (y - b1) / (tipy - b1)).powf(0.9)
        }
    };
    let root = V(cx, b0 + 58.0);
    cv.ink = 0.95;
    cv.ring(root, 68.0, 1.3, g_blade);
    cv.ink = 0.55;
    cv.ring(root, 56.0, 0.7, g_blade);
    cv.ring(root, 80.0, 0.5, g_blade);
    cv.ink = 0.8;
    for i in 0..64 {
        let a = i as f32 / 64.0 * 2.0 * PI;
        let d = V(a.cos(), a.sin());
        let l = if i % 4 == 0 { 16.0 } else if i % 2 == 0 { 9.0 } else { 4.0 };
        cv.seg(root + d * 68.0, root + d * (68.0 + l), 0.8, 0.1, g_blade, g_blade + 4.0);
    }
    cv.ink = 1.0;
    let edge: Vec<V> = (0..=240).map(|i| {
        let y = b0 + (tipy - b0) * i as f32 / 240.0;
        V(cx + half(y), y)
    }).collect();
    cv.barbed(&mut rng, &edge, 2.0, 0.7, g_blade, 1.4, 15.0);
    cv.line(&mut rng, V(cx, b0), V(cx + 16.0, b0), 2.2, 2.2, g_blade, 0.0, 0.0);
    cv.ink = 0.7;
    let bevel: Vec<V> = (0..=200).map(|i| {
        let y = b0 + 24.0 + (tipy - 48.0 - b0) * i as f32 / 200.0;
        V(cx + (half(y) - 10.0).max(0.0), y)
    }).collect();
    cv.barbed(&mut rng, &bevel, 0.8, 0.4, g_blade, 0.0, 0.0);
    cv.ink = 0.8;
    cv.line(&mut rng, V(cx + 5.0, b0 + 130.0), V(cx + 3.0, b1 + 40.0), 0.9, 0.6, g_blade + 70.0, 0.0, 0.0);
    let mut y = b0 + 150.0;
    let mut k = 0;
    while y < b1 {
        let g = g_blade + y - b0;
        if k % 2 == 0 {
            cv.diamond(V(cx, y), 2.6, 5.0, 0.8, g);
        } else {
            cv.seg(V(cx, y - 5.0), V(cx, y + 5.0), 0.7, 0.7, g, g);
            cv.seg(V(cx, y - 1.0), V(cx + 3.5, y - 1.0), 0.7, 0.7, g, g);
        }
        y += 22.0;
        k += 1;
    }
    cv.ink = 0.22;
    let mut y = b0 + 14.0;
    while y < b1 + 60.0 {
        let hw = half(y) - 2.0;
        let g = g_blade + y - b0;
        cv.seg(V(cx + (hw - 9.0).max(1.0), y), V(cx + hw, y + 6.0), 0.45, 0.45, g, g);
        y += 5.0;
    }
    cv.ink = 0.95;
    for _ in 0..3 {
        let y = rng.range(b0 + 150.0, b0 + 360.0);
        let p = V(cx + half(y), y);
        let a = rng.range(0.35, 0.85);
        let l = rng.range(60.0, 150.0);
        let fp = spike_pts(p, V(a.cos(), a.sin()), l, -0.15);
        cv.barbed(&mut rng, &fp, 3.0, 0.07, g_blade + y - b0, 0.9, 10.0);
    }

    // ---- the thorned vine coiled round the blade (asymmetric). Behind the
    // blade it only shows outside it; in front it cuts a gap and goes over.
    cv.mirror = false;
    let v0 = b0 + 20.0;
    let v1 = hf - 90.0;
    let turns = rng.range(3.0, 4.0);
    let phase = rng.range(0.0, 2.0 * PI);
    let omega = turns * 2.0 * PI / (v1 - v0);
    let path: Vec<(V, bool)> = (0..=600)
        .map(|i| {
            let y = v0 + (v1 - v0) * i as f32 / 600.0;
            let t = (y - v0) / (v1 - v0);
            let amp = 58.0 - 28.0 * t;
            let th = omega * (y - v0) + phase;
            (V(cx + amp * th.sin(), y), th.cos() > 0.0)
        })
        .collect();
    let mut runs: Vec<(Vec<V>, bool, f32)> = Vec::new();
    let mut g = g_blade + 30.0;
    for (i, &(p, front)) in path.iter().enumerate() {
        if i > 0 {
            g += (p - path[i - 1].0).len();
        }
        match runs.last_mut() {
            Some((pts, f, _)) if *f == front => pts.push(p),
            _ => {
                let mut pts = Vec::new();
                if let Some(prev) = runs.last().and_then(|r| r.0.last()) {
                    pts.push(*prev);
                }
                pts.push(p);
                runs.push((pts, front, g));
            }
        }
    }
    for (pts, front, g0) in &runs {
        if *front {
            continue;
        }
        // behind: only the parts outside the blade, dim
        cv.ink = 0.4;
        let mut piece: Vec<V> = Vec::new();
        for &p in pts {
            if (p.0 - cx).abs() > half(p.1) + 3.0 {
                piece.push(p);
            } else if piece.len() > 1 {
                cv.barbed(&mut rng, &piece, 2.0, 2.0, *g0, 0.0, 0.0);
                piece.clear();
            } else {
                piece.clear();
            }
        }
        if piece.len() > 1 {
            cv.barbed(&mut rng, &piece, 2.0, 2.0, *g0, 0.0, 0.0);
        }
    }
    for (pts, front, g0) in &runs {
        if !*front || pts.len() < 2 {
            continue;
        }
        let t = ((pts[0].1 - v0) / (v1 - v0)).clamp(0.0, 1.0);
        let wv = 3.4 - 1.6 * t;
        cv.erase = true;
        cv.barbed(&mut rng, pts, wv + 3.0, wv + 3.0, *g0, 0.0, 0.0);
        cv.erase = false;
        cv.ink = 1.0;
        cv.stroke(&mut rng, pts, wv, wv * 0.8, *g0, 2, 1.3);
    }
    // the vine's loose end curling off the guard, and its tail at the bottom
    cv.ink = 0.95;
    let tail = path.last().unwrap().0;
    let tc = [tail, tail + V(30.0, 20.0), tail + V(40.0, 60.0), tail + V(10.0, 70.0)];
    cv.curve(&mut rng, tc, 1.6, 0.2, g, 1.2);
    cv.mirror = true;

    // ---- glints and red jewels
    cv.ink = 1.0;
    for _ in 0..4 {
        let p = V(cx + rng.range(120.0, 480.0), rng.range(60.0, hf - 60.0));
        let size = rng.range(7.0, 15.0);
        cv.star(p, size, rng.range(200.0, 700.0));
    }
    cv.star(V(cx, tipy - 2.0), 12.0, g_blade + tipy - b0);
    cv.red_ink = true;
    cv.dot(pom, 5.0, g_pom);
    cv.dot(root, 4.0, g_blade);
    cv.dot(up_end, 2.6, g_guard + ql);
    cv.mirror = false;
    cv.seg(V(cx, tipy + 4.0), V(cx, tipy + 4.0 + 0.01), 2.6, 2.6, g_blade + tipy - b0 + 20.0, g_blade + tipy - b0 + 20.0);
    cv.red_ink = false;

    finish(cv, cx, ay, (cx, ay), 0.55)
}

fn rng_bend(rng: &mut Rng) -> f32 {
    rng.range(-0.15, 0.15)
}

#[cfg(test)]
mod tests {
    #[test]
    fn generates_quickly_and_leaves_the_text_rows_clear() {
        let t = std::time::Instant::now();
        let s = super::generate(12345);
        eprintln!("sigil took {:?}", t.elapsed());
        let (w, ay) = (super::W as usize, super::ANCHOR.1 as usize);
        let cx = w / 2;
        let ink: u32 = (ay - 8..ay + 8).flat_map(|y| (cx - 120..cx + 120).map(move |x| (y, x))).map(|(y, x)| s.mips[0][(y * w + x) * 4] as u32).sum();
        assert_eq!(ink, 0, "art under the password row");
    }

    #[test]
    fn gothic_generates_quickly_and_leaves_the_text_rows_clear() {
        let t = std::time::Instant::now();
        let s = super::generate_gothic(987654);
        eprintln!("gothic took {:?}", t.elapsed());
        let (w, (ax, ay)) = (s.width as usize, s.anchor);
        let (cx, ay) = (ax as usize, ay as usize);
        let ink: u32 = (ay - 8..ay + 8).flat_map(|y| (cx - 120..cx + 120).map(move |x| (y, x))).map(|(y, x)| s.mips[0][(y * w + x) * 4] as u32).sum();
        assert_eq!(ink, 0, "art under the password row");
        assert_eq!(s.grow_secs, 0.55);
    }
}
