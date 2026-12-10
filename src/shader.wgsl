// One full-screen pass. Every pixel works out which glyph cell it is in, samples
// the source at that cell, and draws a glyph: picked by brightness, or an edge
// glyph (| - / \) where the picture has a strong edge. Bright cells also get a
// grey block behind the glyph, so the picture reads in the backgrounds too.
// Transitions decide per cell when it switches from the old stage to the new.

struct U {
    a: vec4f, // res.x, res.y, time, progress
    b: vec4f, // cell_a, cell_b, src_a, src_b   (cell 0 = raw image; src 0 from, 1 media, 2 black, 3 beneath, 4 desk)
    c: vec4f, // from_w, from_h, media_w, media_h
    d: vec4f, // ramp_len, atlas_cols, glyph_w, glyph_h  (atlas pixels; edge glyphs follow the ramp)
    e: vec4f, // srgb_out, seed, pattern, -
    f: vec4f, // edges on, opening fade-in from t_desk (0..1), infect origin x, y (0..1 of the screen)
    g: vec4f, // lock ui: alpha, cols, rows, index of ' ' in the atlas
    h: vec4f, // lock ui: cell width px, style (0 ascii, 1 panel, 2 sigil, 3 hud), shake px, state (0 idle, 1 checking, 2 failed)
    i: vec4f, // lock ui: grid row on the centre line, secs since shown, clock secs, sigil grow-in secs
    j: vec4f, // sigil: size px, anchor px
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var media_samp: sampler;
@group(0) @binding(2) var t_from: texture_2d<f32>;
@group(0) @binding(3) var t_y: texture_2d<f32>;
@group(0) @binding(4) var t_atlas: texture_2d<f32>;
@group(0) @binding(5) var atlas_samp: sampler;
@group(0) @binding(6) var t_u: texture_2d<f32>;
@group(0) @binding(7) var t_v: texture_2d<f32>;
@group(0) @binding(8) var t_ui: texture_2d<f32>; // per cell: char byte, colour class
@group(0) @binding(9) var t_sigil: texture_2d<f32>; // r white ink, g growth order, b red ink, a any ink
@group(0) @binding(10) var t_desk: texture_2d<f32>; // the screen before we took over (lock), else black

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn h2(c: vec2f, salt: f32) -> f32 {
    let x = u32(i32(c.x) + 65536);
    let y = u32(i32(c.y) + 65536);
    return f32(pcg(x ^ pcg(y ^ pcg(u32(salt * 97.0))))) / 4294967295.0;
}

fn vnoise(p: vec2f, salt: f32) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * (3.0 - 2.0 * f);
    let a = h2(i, salt);
    let b = h2(i + vec2f(1.0, 0.0), salt);
    let c = h2(i + vec2f(0.0, 1.0), salt);
    let d = h2(i + vec2f(1.0, 1.0), salt);
    return mix(mix(a, b, w.x), mix(c, d, w.x), w.y);
}

// object-fit: cover
fn cover(p: vec2f, tex: vec2f) -> vec2f {
    let res = u.a.xy;
    let s = max(res.x / tex.x, res.y / tex.y);
    return (p - res * 0.5) / (tex * s) + 0.5;
}

// set when this pixel shows source 3: see-through to whatever is beneath us
// (--wallpaper: the wallpaper under ours). Only the opening stage uses it, and
// it's always drawn raw (cell 0), so it never feeds a glyph or a brightness
var<private> beneath: f32 = 0.0;

fn src(which: f32, p: vec2f) -> vec3f {
    if which < 0.5 {
        // --from settles from a slight zoom while it fades in (see fs)
        let f = u.f.y;
        let mid = u.a.xy * 0.5;
        let q = mid + (p - mid) / (1.0 + 0.04 * (1.0 - f));
        return textureSampleLevel(t_from, media_samp, cover(q, u.c.xy), 0.0).rgb;
    } else if which < 1.5 {
        // BT.709 limited-range YUV 4:2:0 → RGB
        let uv = cover(p, u.c.zw);
        let y = (textureSampleLevel(t_y, media_samp, uv, 0.0).r * 255.0 - 16.0) / 219.0;
        let cb = (textureSampleLevel(t_u, media_samp, uv, 0.0).r * 255.0 - 128.0) / 224.0;
        let cr = (textureSampleLevel(t_v, media_samp, uv, 0.0).r * 255.0 - 128.0) / 224.0;
        return clamp(vec3f(y + 1.5748 * cr, y - 0.1873 * cb - 0.4681 * cr, y + 1.8556 * cb), vec3f(0.0), vec3f(1.0));
    } else if which > 3.5 {
        // the screen as it was before we took over (--lock), captured at its
        // own resolution: no cover, no zoom
        return textureSampleLevel(t_desk, media_samp, p / u.a.xy, 0.0).rgb;
    } else if which > 2.5 {
        beneath = 1.0;
    }
    return vec3f(0.0);
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.299, 0.587, 0.114));
}

// luminance only; for media this is a single Y-plane fetch
fn lum(which: f32, p: vec2f) -> f32 {
    if which > 0.5 && which < 1.5 {
        let y = textureSampleLevel(t_y, media_samp, cover(p, u.c.zw), 0.0).r;
        return clamp((y * 255.0 - 16.0) / 219.0, 0.0, 1.0);
    }
    return luma(src(which, p));
}

fn cell_size(w: f32) -> vec2f {
    return vec2f(w, w * u.d.w / u.d.z);
}

// coverage of glyph `idx` at position `local` (0..1) inside a cell `cell` px big
fn glyph(idx: f32, local: vec2f, cell: vec2f) -> f32 {
    let cols = u.d.y;
    let g = vec2f(idx % cols, floor(idx / cols));
    let gsize = u.d.zw;
    let asize = vec2f(textureDimensions(t_atlas));
    let uv = (g + clamp(local, vec2f(0.01), vec2f(0.99))) * gsize / asize;
    let duv = gsize / asize / cell;
    return textureSampleGrad(t_atlas, atlas_samp, uv, vec2f(duv.x, 0.0), vec2f(0.0, duv.y)).r;
}

// average colour of the cell around `c`
fn cell_color(which: f32, c: vec2f, cell: vec2f) -> vec3f {
    let q = cell * 0.25;
    return src(which, c) * 0.4
        + src(which, c + vec2f(-q.x, -q.y)) * 0.15
        + src(which, c + vec2f(q.x, -q.y)) * 0.15
        + src(which, c + vec2f(-q.x, q.y)) * 0.15
        + src(which, c + vec2f(q.x, q.y)) * 0.15;
}

// glyph for a cell: an edge glyph where the picture has a strong edge, else by brightness
fn pick(which: f32, c: vec2f, cell: vec2f, l: f32) -> f32 {
    let n = u.d.x;
    if u.f.x > 0.5 {
        let tl = lum(which, c + cell * vec2f(-1.0, -1.0));
        let t = lum(which, c + cell * vec2f(0.0, -1.0));
        let tr = lum(which, c + cell * vec2f(1.0, -1.0));
        let ml = lum(which, c + cell * vec2f(-1.0, 0.0));
        let mr = lum(which, c + cell * vec2f(1.0, 0.0));
        let bl = lum(which, c + cell * vec2f(-1.0, 1.0));
        let b = lum(which, c + cell * vec2f(0.0, 1.0));
        let br = lum(which, c + cell * vec2f(1.0, 1.0));
        var gx = (tr + 2.0 * mr + br) - (tl + 2.0 * ml + bl);
        var gy = (bl + 2.0 * b + br) - (tl + 2.0 * t + tr);
        if length(vec2f(gx, gy)) > 1.5 && max(l, max(max(t, b), max(ml, mr))) > 0.3 {
            if gy < 0.0 {
                gx = -gx;
                gy = -gy;
            }
            let a = atan2(gy, gx) / 3.14159265; // 0..1 (half turn)
            if a < 0.125 || a >= 0.875 { return n; }       // |
            if a < 0.375 { return n + 2.0; }               // /
            if a < 0.625 { return n + 1.0; }               // -
            return n + 3.0;                                // \
        }
    }
    return floor(pow(l, 0.75) * (n - 1.0) + 0.5);
}

fn ascii(p: vec2f, w: f32, which: f32) -> vec3f {
    if w < 0.5 {
        return src(which, p);
    }
    let cell = cell_size(w);
    let id = floor(p / cell);
    let c = (id + 0.5) * cell;
    let col = cell_color(which, c, cell);
    let l = clamp(luma(col), 0.0, 1.0);
    let cov = glyph(pick(which, c, cell, l), fract(p / cell), cell);
    let bg = col * 0.55 * smoothstep(0.28, 0.75, l);
    let fg = clamp(col * 1.5 + vec3f(0.18), vec3f(0.0), vec3f(1.0));
    return mix(bg, fg, cov);
}

// 0..1: when (relative to the other cells) a cell starts to scramble
fn wave_key(center: vec2f, r: f32) -> f32 {
    let res = u.a.xy;
    let n = center / res;
    let mode = u.e.z;
    if mode < 0.5 {
        return n.x;
    } else if mode < 1.5 {
        return n.y;
    } else if mode < 2.5 {
        return (n.x + n.y) * 0.5;
    } else if mode < 3.5 {
        return clamp(length((n - 0.5) * vec2f(res.x / res.y, 1.0)) / 0.95, 0.0, 1.0);
    }
    return r;
}

// "infect": corruption grows out from one random point with a ragged edge.
// Cells ahead of the edge break into flat blocks of the old picture, the edge
// itself scrambles (half of it as inverted blocks), and behind it the new picture
// arrives with a haze of noise glyphs in its dark areas that then thins out.
fn infect(p: vec2f, gcell: vec2f, prog: f32, seed: f32) -> vec3f {
    let res = u.a.xy;
    let t = u.a.z;
    let gid = floor(p / gcell);
    let c = (gid + 0.5) * gcell;
    let o = u.f.zw * res;
    let far = max(max(length(o), length(o - vec2f(res.x, 0.0))), max(length(o - vec2f(0.0, res.y)), length(o - res)));
    let d = length(c - o) / far;
    let q = c / res.y;
    let n = vnoise(q * 4.0, seed) * 0.65 + vnoise(q * 11.0, seed + 1.0) * 0.35;
    let r = h2(gid, seed);
    let key = clamp(d * 0.8 + (n - 0.5) * 0.45 + r * 0.05, 0.0, 1.0);
    let arrive = key * 0.5;
    let edge = 0.05 + 0.03 * h2(gid, seed + 2.0);

    if prog < arrive {
        if prog > arrive - 0.07 && r < 0.6 {
            return src(u.b.z, c); // the old picture, flattened into cell blocks
        }
        return ascii(p, u.b.x, u.b.z);
    }
    if prog < arrive + edge {
        let tick = floor(t * 16.0 + r * 9.0);
        let cov = glyph(floor(h2(gid, tick + 11.0) * u.d.x), fract(p / gcell), gcell);
        if h2(gid, tick + 23.0) < 0.55 {
            return mix(vec3f(0.80), vec3f(0.04), cov);
        }
        return mix(vec3f(0.02), vec3f(0.95), cov);
    }

    let base = ascii(p, u.b.y, u.b.w);
    let dies = 0.42 + 0.53 * h2(gid, seed + 5.0);
    if prog < dies && h2(gid, seed + 6.0) < 0.8 && luma(src(u.b.w, c)) < 0.3 {
        let tick = floor(t * 5.0 + r * 5.0);
        let cov = glyph(1.0 + floor(h2(gid, tick + 31.0) * u.d.x * 0.4), fract(p / gcell), gcell);
        let fade = clamp((dies - prog) * 8.0, 0.0, 1.0);
        return max(base, vec3f(0.5) * cov * fade);
    }
    return base;
}

// "breach" (the reference-video look): a faint ripple runs out from the middle
// of the screen, then the new stage breaks through behind it, center first and
// spreading outward in ragged clumps, with the brightest parts of the new picture
// a little ahead. Cells just ahead of it flatten into blocks of the old picture;
// dark cells arrive as black boxes holding a filler glyph, which then thins out.
fn breach(p: vec2f, gcell: vec2f, prog: f32, seed: f32) -> vec3f {
    let res = u.a.xy;
    let t = u.a.z;
    let gid = floor(p / gcell);
    let c = (gid + 0.5) * gcell;
    let r = h2(gid, seed);
    let mid = res * 0.5;
    let reach = length(mid);
    let d = length(c - mid) / reach; // 0 at the center, 1 in the corners
    let s = gcell * 1.5;
    let lb = lum(u.b.w, c) * 0.4
        + (lum(u.b.w, c + vec2f(s.x, 0.0)) + lum(u.b.w, c - vec2f(s.x, 0.0))
         + lum(u.b.w, c + vec2f(0.0, s.y)) + lum(u.b.w, c - vec2f(0.0, s.y))) * 0.15;
    let n = vnoise(c / res.y * 7.0, seed);
    let key = clamp(d * 0.62 + (1.0 - lb) * 0.2 + n * 0.25 + r * 0.12 - 0.1, 0.0, 1.0);
    let arrive = 0.1 + key * 0.34;

    if prog < arrive {
        // the ripple: a soft ring that runs outward ahead of the glyphs and
        // nudges the old picture along the radius
        let dp = length(p - mid) / reach;
        let ring = prog * 3.4 - 0.04;
        let x = dp - ring;
        let wave = sin(x * 55.0) * exp(-abs(x) * 14.0) * smoothstep(0.0, 0.08, prog) * (1.0 - smoothstep(0.35, 0.6, prog));
        let q = p + normalize(p - mid + vec2f(0.001)) * wave * res.y * 0.006;
        if prog > arrive - 0.06 && r < 0.6 && u.b.x < 0.5 {
            return src(u.b.z, c); // the old picture, flattened into cell blocks
        }
        return ascii(q, u.b.x, u.b.z);
    }
    let base = ascii(p, u.b.y, u.b.w);
    let dies = 0.4 + 0.5 * h2(gid, seed + 5.0);
    if prog < dies && h2(gid, seed + 6.0) < 0.85 && lum(u.b.w, c) < 0.3 {
        // filler from the sparse end of the ramp: . : - = + i t v x
        let tick = floor(t * 4.0 + r * 4.0);
        let idx = 1.0 + floor(h2(gid, tick + 31.0) * u.d.x * 0.4);
        let cov = glyph(idx, fract(p / gcell), gcell);
        let fade = clamp((dies - prog) * 10.0, 0.0, 1.0);
        return max(base, vec3f(0.6) * cov * fade);
    }
    return base;
}

fn shade(p_in: vec2f) -> vec3f {
    let prog = u.a.w;
    let ca = u.b.x;
    let cb = u.b.y;
    if prog <= 0.0 {
        return ascii(p_in, ca, u.b.z);
    }

    // transitions run on the grid of the incoming cell size
    var gw = cb;
    if gw < 0.5 { gw = ca; }
    if gw < 0.5 { gw = 8.0; }
    let gcell = cell_size(gw);
    let seed = u.e.y;
    let t = u.a.z;
    if u.e.z > 5.5 {
        return breach(p_in, gcell, prog, seed);
    }
    if u.e.z > 4.5 {
        return infect(p_in, gcell, prog, seed);
    }

    // tearing: whole rows of cells slip sideways for a moment
    var p = p_in;
    let band = floor(p.y / gcell.y);
    let tear = h2(vec2f(band, floor(t * 14.0)), seed + 3.0);
    if tear > 0.965 && prog > 0.05 && prog < 0.9 {
        p.x += (h2(vec2f(band, floor(t * 14.0)), seed + 4.0) - 0.5) * gcell.x * 10.0;
    }

    let gid = floor(p / gcell);
    let r = h2(gid, seed);
    let start = wave_key((gid + 0.5) * gcell, r) * 0.62 + r * 0.2;
    let len = 0.07 + 0.11 * h2(gid, seed + 1.0);
    let lt = (prog - start) / len;

    if lt < 0.0 {
        return ascii(p, ca, u.b.z);
    }
    if lt > 1.0 {
        let flash = max(0.0, 1.0 - (lt - 1.0) * 2.5);
        return ascii(p, cb, u.b.w) + vec3f(0.22) * flash;
    }

    // scrambling: random glyph, re-rolled ~18x per second
    let tick = floor(t * 18.0 + r * 9.0);
    let gidx = floor(h2(gid, tick + 11.0) * u.d.x);
    let cov = glyph(gidx, fract(p / gcell), gcell);
    let base = src(u.b.w, (gid + 0.5) * gcell);
    if h2(gid, tick + 23.0) < 0.42 {
        // inverted block: light cell, dark glyph
        let bg = mix(vec3f(0.78), base, 0.25);
        return mix(bg, vec3f(0.04), cov);
    }
    return mix(base * 0.12, mix(vec3f(1.0), base, 0.3), cov);
}

fn ui_color(kind: f32) -> vec3f {
    if kind > 3.5 { return vec3f(0.62, 0.84, 1.0); } // accent
    if kind > 2.5 { return vec3f(1.0, 0.3, 0.32); }  // red
    if kind > 1.5 { return vec3f(0.55); }            // dim
    return vec3f(0.96);                              // white
}

fn state_color(idle: vec3f) -> vec3f {
    if u.h.w > 1.5 { return vec3f(1.0, 0.3, 0.32); }
    if u.h.w > 0.5 { return vec3f(0.62, 0.84, 1.0); }
    return idle;
}

fn rounded_box(p: vec2f, half: vec2f, r: f32) -> f32 {
    let q = abs(p) - half + r;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// --prompt panel: a rounded translucent panel around rows 0..2
fn panel_layer(p: vec2f, scene: vec3f, origin: vec2f, size: vec2f, cell: vec2f, alpha: f32) -> vec3f {
    let ph = cell.y * 3.0;
    let center = origin + vec2f(size.x * 0.5, ph * 0.5);
    let half = vec2f(size.x * 0.5, ph * 0.5) + vec2f(cell.x * 1.5, cell.y * 0.4);
    let d = rounded_box(p - center, half, cell.y * 0.9);
    let fill = 1.0 - smoothstep(-1.0, 0.5, d);
    let line = 1.0 - smoothstep(0.5, 1.5, abs(d + 0.5));
    var out = mix(scene, scene * 0.25 + vec3f(0.02), fill * 0.85 * alpha);
    return mix(out, state_color(vec3f(1.0)), line * 0.45 * alpha);
}

// --prompt sigil: the thorned artwork grows out from its node when the prompt
// appears, shimmers while the password is checked and bleeds red on a failure.
fn sigil_layer(p: vec2f, scene: vec3f, alpha: f32) -> vec3f {
    let res = u.a.xy;
    let size = u.j.xy;
    let tl = res * 0.5 - u.j.zw + vec2f(u.h.z, 0.0);
    let uv = (p - tl) / size;
    // darken around it so it reads over the busiest frame
    let c = (p - res * 0.5) / (size * vec2f(0.5, 0.55));
    var out = scene * (1.0 - alpha * 0.78 * clamp(1.3 - length(c), 0.0, 1.0));
    if any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) {
        return out;
    }
    let s = textureSampleLevel(t_sigil, atlas_samp, uv, 0.0);
    let glow = textureSampleLevel(t_sigil, atlas_samp, uv, 3.0);
    let gp = clamp(u.i.y / u.i.w, 0.0, 1.0) * 1.06;
    let vis = 1.0 - smoothstep(gp - 0.035, gp, s.g);
    let growing = 1.0 - step(1.0, gp);
    let tip = exp(-abs(s.g - gp) * 80.0) * growing;
    let t = u.i.z;

    var ink = vec3f(0.93);
    if u.h.w > 1.5 {
        ink = mix(vec3f(0.93), vec3f(1.0, 0.2, 0.24), 0.8 + 0.2 * sin(t * 14.0));
    } else if u.h.w > 0.5 {
        let band = exp(-pow((fract(s.g * 1.4 - t * 0.9) - 0.5) * 6.0, 2.0));
        ink = vec3f(0.5) + vec3f(0.55, 0.62, 0.7) * band;
    }
    let red = vec3f(0.95, 0.1, 0.16);
    let a = alpha * vis;
    let ga = alpha * smoothstep(0.5, 1.0, gp);
    out += (ink * glow.r + red * glow.b * 1.4) * 0.55 * ga;
    out = mix(out, ink + vec3f(tip * 0.8), s.r * a);
    out = mix(out, red + vec3f(tip * 0.5), s.b * a);
    return out;
}

// --prompt hud: dark scanlined backdrop, thin frame, corner brackets, a sweep
fn hud_layer(p: vec2f, scene: vec3f, origin: vec2f, size: vec2f, cell: vec2f, alpha: f32) -> vec3f {
    let pad = vec2f(cell.x * 1.5, cell.y * 0.8);
    let lo = origin - pad;
    let hi = origin + size + pad;
    let e = hi - lo;
    let q = p - lo;
    let m = min(q, e - q); // distance in from the nearest vertical / horizontal side
    let col = state_color(vec3f(0.92));
    var out = scene;
    if all(m >= vec2f(0.0)) {
        var bg = scene * 0.16 + vec3f(0.006, 0.008, 0.012);
        bg *= 0.82 + 0.18 * step(1.5, p.y % 3.0);
        let sweep = lo.y + fract(u.i.z * 0.22) * e.y;
        bg += col * 0.05 * exp(-abs(p.y - sweep) * 0.12);
        out = mix(out, bg, alpha * 0.92);
    }
    let arm = cell.x * 3.0;
    let th = 2.0;
    let on_h = m.y >= -th && m.y < 0.0 && m.x >= -th && m.x < arm;
    let on_v = m.x >= -th && m.x < 0.0 && m.y >= -th && m.y < arm;
    if on_h || on_v {
        return mix(out, col, alpha);
    }
    let border = (abs(m.x + 0.5) < 0.5 && m.y >= 0.0) || (abs(m.y + 0.5) < 0.5 && m.x >= 0.0);
    if border {
        return mix(out, col, alpha * 0.28);
    }
    return out;
}

// The lockscreen prompt at dead centre: a grid of characters from t_ui on top
// of the style's own decorations.
fn overlay(p: vec2f, scene: vec3f) -> vec3f {
    let alpha = u.g.x;
    if alpha <= 0.0 {
        return scene;
    }
    let cell = cell_size(u.h.x);
    let size = vec2f(u.g.y, u.g.z) * cell;
    let origin = floor(vec2f(u.a.x * 0.5 - size.x * 0.5, u.a.y * 0.5 - u.i.x * cell.y)) + vec2f(u.h.z, 0.0);
    let style = u.h.y;
    var out = scene;
    if style > 2.5 {
        out = hud_layer(p, out, origin, size, cell, alpha);
    } else if style > 1.5 {
        out = sigil_layer(p, out, alpha);
    } else if style > 0.5 {
        out = panel_layer(p, out, origin, size, cell, alpha);
    }

    let q = p - origin;
    if q.x < 0.0 || q.y < 0.0 || q.x >= size.x || q.y >= size.y {
        return out;
    }
    let id = floor(q / cell);
    let local = fract(q / cell);
    let texel = textureLoad(t_ui, vec2i(id), 0);
    let code = round(texel.r * 255.0);
    if code < 0.5 {
        return out;
    }
    let col = ui_color(round(texel.g * 255.0));
    let lp = (local - 0.5) * cell;
    if abs(code - 42.0) < 0.5 && style > 0.5 && style < 2.5 {
        var d = length(lp) - cell.x * 0.32;                       // panel: dot
        if style > 1.5 {
            d = (abs(lp.x) + abs(lp.y) * 0.62) - cell.x * 0.36;   // sigil: diamond
        }
        return mix(out, col, (1.0 - smoothstep(-1.0, 0.0, d)) * alpha);
    }
    let cov = glyph(u.g.w + code - 32.0, local, cell);
    if style > 0.5 {
        return mix(out, col, cov * alpha);
    }
    return mix(out, mix(vec3f(0.0), col, cov), alpha); // ascii: black cell behind
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    var scene = clamp(shade(pos.xy), vec3f(0.0), vec3f(1.0));
    if u.f.y < 1.0 {
        // the opening picture fades in over what the screen showed before
        let desk = textureSampleLevel(t_desk, media_samp, pos.xy / u.a.xy, 0.0).rgb;
        scene = mix(desk, scene, u.f.y);
    }
    var c = overlay(pos.xy, scene);
    if u.e.x > 0.5 {
        c = pow(c, vec3f(2.2)); // surface re-encodes to sRGB; undo that
    }
    let a = 1.0 - beneath;
    return vec4f(c * a, a); // premultiplied
}
