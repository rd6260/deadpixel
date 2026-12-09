//! Glyph atlas: the ramp characters rasterized into fixed cells and sorted by
//! how much ink each has, so brightness maps straight to a glyph index. The
//! four edge glyphs `| - / \` follow the ramp, at indices ramp..ramp+3, and
//! then all of printable ASCII (for lockscreen text), starting at `ui_base`.

use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const GW: u32 = 32;
pub const GH: u32 = 64;
pub const COLS: u32 = 16;
/// Mip levels down to a 1x2 px glyph; every level divides the cells exactly.
pub const MIPS: u32 = 6;

pub const DEFAULT_RAMP: &str = " .:-=+itvxzcunoaYXZQ08B%&#$@";
const EDGES: [char; 4] = ['|', '-', '/', '\\'];

pub struct Atlas {
    pub width: u32,
    pub height: u32,
    /// glyphs in the brightness ramp; the edge glyphs come right after
    pub ramp: u32,
    /// index of ' ' in the printable-ASCII block (char c is at ui_base + c - 32)
    pub ui_base: u32,
    /// one R8 buffer per mip level, level 0 first
    pub mips: Vec<Vec<u8>>,
}

pub fn find_font(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    for pattern in ["JetBrains Mono:bold", "monospace:bold"] {
        if let Ok(out) = Command::new("fc-match").args(["-f", "%{file}", pattern]).output() {
            let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if out.status.success() && path.is_file() {
                return Ok(path);
            }
        }
    }
    Err(anyhow!("no monospace font found; pass one with --font"))
}

pub fn build(font_path: &Path, ramp: &str) -> Result<Atlas> {
    let bytes = std::fs::read(font_path).with_context(|| format!("reading font {}", font_path.display()))?;
    let font = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).map_err(|e| anyhow!(e))?;

    let ratio = font.metrics('M', 100.0).advance_width / 100.0;
    let px = GW as f32 * 0.96 / ratio.max(0.3);
    let lm = font.horizontal_line_metrics(px).ok_or_else(|| anyhow!("font has no horizontal metrics"))?;
    let baseline = (GH as f32 - (lm.ascent - lm.descent)) / 2.0 + lm.ascent;

    let mut chars: Vec<char> = Vec::new();
    for ch in ramp.chars() {
        if !chars.contains(&ch) {
            chars.push(ch);
        }
    }
    if !chars.contains(&' ') {
        chars.insert(0, ' ');
    }
    let raster = |ch: char| -> Vec<u8> {
        let (m, bmp) = font.rasterize(ch, px);
        let mut cell = vec![0u8; (GW * GH) as usize];
        let x0 = ((GW as f32 - m.advance_width) / 2.0 + m.xmin as f32).round() as i32;
        let y0 = (baseline - m.height as f32 - m.ymin as f32).round() as i32;
        for gy in 0..m.height {
            for gx in 0..m.width {
                let (x, y) = (x0 + gx as i32, y0 + gy as i32);
                if x >= 0 && y >= 0 && (x as u32) < GW && (y as u32) < GH {
                    cell[(y as u32 * GW + x as u32) as usize] = bmp[gy * m.width + gx];
                }
            }
        }
        cell
    };
    let ink = |cell: &Vec<u8>| cell.iter().map(|&v| v as f32).sum::<f32>();
    let mut glyphs: Vec<Vec<u8>> = chars.iter().map(|&c| raster(c)).collect();
    glyphs.sort_by(|a, b| ink(a).total_cmp(&ink(b)));
    let ramp = glyphs.len() as u32;
    glyphs.extend(EDGES.iter().map(|&c| raster(c)));
    let ui_base = glyphs.len() as u32;
    glyphs.extend((32u8..127).map(|b| raster(b as char)));

    let count = glyphs.len() as u32;
    let rows = count.div_ceil(COLS);
    let (width, height) = (COLS * GW, rows * GH);
    let mut base = vec![0u8; (width * height) as usize];
    for (i, cell) in glyphs.iter().enumerate() {
        let (cx, cy) = ((i as u32 % COLS) * GW, (i as u32 / COLS) * GH);
        for y in 0..GH {
            let dst = ((cy + y) * width + cx) as usize;
            base[dst..dst + GW as usize].copy_from_slice(&cell[(y * GW) as usize..((y + 1) * GW) as usize]);
        }
    }

    let mut mips = vec![base];
    let (mut w, mut h) = (width, height);
    for _ in 1..MIPS {
        let prev = mips.last().unwrap();
        let (nw, nh) = (w / 2, h / 2);
        let mut next = vec![0u8; (nw * nh) as usize];
        for y in 0..nh {
            for x in 0..nw {
                let i = |dx: u32, dy: u32| prev[((y * 2 + dy) * w + x * 2 + dx) as usize] as u32;
                next[(y * nw + x) as usize] = ((i(0, 0) + i(1, 0) + i(0, 1) + i(1, 1) + 2) / 4) as u8;
            }
        }
        mips.push(next);
        (w, h) = (nw, nh);
    }
    Ok(Atlas { width, height, ramp, ui_base, mips })
}
