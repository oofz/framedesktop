//! Roboto rasteriser. The standalone client has no font crate and no
//! system text API, so the TrueType outlines shipped with the host are
//! turned into coverage bitmaps here. ASCII covers the menus.
//!
//! Each glyph is rasterised at the exact pixel size it is drawn at, with
//! exact area coverage (signed-area accumulation), at one of four
//! horizontal subpixel phases. Bitmaps are cached per size and phase.
//! This file has no crate dependencies so the host's branding generator
//! can mount it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

const REGULAR: &[u8] = include_bytes!("../../host/fonts/Roboto-Regular.ttf");
const MEDIUM: &[u8] = include_bytes!("../../host/fonts/Roboto-Medium.ttf");

/// Horizontal positions a glyph can start at within one pixel.
pub const SUBPIXEL_STEPS: u8 = 4;

/// Coverage bitmap of one glyph. `left`/`top` place it relative to the pen
/// position on the baseline, `y` growing down.
pub struct Bitmap {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    pub coverage: Vec<u8>,
}

type CacheKey = (u16, u32, u8);

pub struct Face {
    font: Font,
    cap_units: f32,
    cache: Mutex<HashMap<CacheKey, Arc<Bitmap>>>,
}

pub fn regular() -> &'static Face {
    static FACE: OnceLock<Face> = OnceLock::new();
    FACE.get_or_init(|| Face::load(REGULAR).expect("Roboto Regular"))
}

pub fn medium() -> &'static Face {
    static FACE: OnceLock<Face> = OnceLock::new();
    FACE.get_or_init(|| Face::load(MEDIUM).expect("Roboto Medium"))
}

impl Face {
    fn load(data: &[u8]) -> Result<Self, String> {
        let font = Font::parse(data)?;
        let cap_units = font.glyphs.get(font.glyph_for(b'H')).map(|g| g.ymax as f32).filter(|h| *h > 0.0).unwrap_or(font.units as f32 * 0.71);
        Ok(Self { font, cap_units, cache: Mutex::new(HashMap::new()) })
    }

    fn scale(&self, px: f32) -> f32 {
        px / self.font.units.max(1) as f32
    }

    /// Height of a capital letter above the baseline at `px` (em size).
    pub fn cap_height(&self, px: f32) -> f32 {
        self.cap_units * self.scale(px)
    }

    /// Distance from the top of the em box to the baseline.
    pub fn ascent(&self, px: f32) -> f32 {
        self.font.ascent as f32 * self.scale(px)
    }

    fn glyph_id(ch: char, font: &Font) -> usize {
        if ch.is_ascii() && (ch as u8) >= 32 { font.glyph_for(ch as u8) } else { font.glyph_for(b'?') }
    }

    fn advance_units(&self, id: usize) -> f32 {
        self.font.advances.get(id).copied().unwrap_or(self.font.units) as f32
    }

    /// Unrounded advance of `text` at `px`.
    pub fn width_f(&self, text: &str, px: f32) -> f32 {
        let s = self.scale(px);
        text.chars().map(|ch| self.advance_units(Self::glyph_id(ch, &self.font)) * s).sum()
    }

    /// Advance of `text` at `px`, rounded up to whole pixels.
    pub fn width(&self, text: &str, px: f32) -> i32 {
        self.width_f(text, px).ceil() as i32
    }

    fn bitmap(&self, id: usize, px: f32, phase: u8) -> Arc<Bitmap> {
        let key = (id as u16, (px * 64.0).round() as u32, phase);
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return hit.clone();
        }
        let shift = phase as f32 / SUBPIXEL_STEPS as f32;
        let made = Arc::new(raster(&self.font, id, self.scale(px), shift));
        self.cache.lock().unwrap().insert(key, made.clone());
        made
    }

    /// Visit each glyph of `text` with the pen starting at `x` on the
    /// baseline `baseline`. The baseline snaps to a pixel row; `x` keeps
    /// its subpixel phase. Returns the advance.
    pub fn layout(&self, text: &str, px: f32, x: f32, baseline: f32, mut visit: impl FnMut(i32, i32, &Bitmap)) -> f32 {
        let s = self.scale(px);
        let base = baseline.round() as i32;
        let mut pen = x;
        for ch in text.chars() {
            let id = Self::glyph_id(ch, &self.font);
            let whole = pen.floor();
            let phase = (((pen - whole) * SUBPIXEL_STEPS as f32).round() as i32).rem_euclid(SUBPIXEL_STEPS as i32 + 1);
            let (whole, phase) = if phase == SUBPIXEL_STEPS as i32 { (whole + 1.0, 0) } else { (whole, phase as u8) };
            let bitmap = self.bitmap(id, px, phase);
            if bitmap.width > 0 && bitmap.height > 0 {
                visit(whole as i32 + bitmap.left, base + bitmap.top, &bitmap);
            }
            pen += self.advance_units(id) * s;
        }
        pen - x
    }
}

/// Exact area coverage of the outline, `scale` pixels per font unit,
/// shifted right by `shift` pixels.
fn raster(font: &Font, id: usize, scale: f32, shift: f32) -> Bitmap {
    let empty = Bitmap { left: 0, top: 0, width: 0, height: 0, coverage: Vec::new() };
    let Some(raw) = font.glyphs.get(id) else { return empty };
    if raw.contours.is_empty() || scale <= 0.0 {
        return empty;
    }
    let left = (raw.xmin as f32 * scale + shift).floor() as i32 - 1;
    let top = (-(raw.ymax as f32) * scale).floor() as i32 - 1;
    let right = (raw.xmax as f32 * scale + shift).ceil() as i32 + 1;
    let bottom = (-(raw.ymin as f32) * scale).ceil() as i32 + 1;
    let width = (right - left).max(1) as usize;
    let height = (bottom - top).max(1) as usize;
    let mut acc = Accumulator::new(width, height);
    let map = |p: (f32, f32)| (p.0 * scale + shift - left as f32, -p.1 * scale - top as f32);
    for contour in &raw.contours {
        let points = flatten(contour, scale);
        for i in 0..points.len() {
            let a = map(points[i]);
            let b = map(points[(i + 1) % points.len()]);
            acc.line(a, b);
        }
    }
    Bitmap { left, top, width, height, coverage: acc.finish() }
}

/// Signed-area accumulation: each edge adds the area it covers to the
/// cell it crosses and the remainder to the next cell; a running sum
/// along each row then gives the exact coverage.
struct Accumulator {
    width: usize,
    height: usize,
    cells: Vec<f32>,
}

impl Accumulator {
    fn new(width: usize, height: usize) -> Self {
        Self { width, height, cells: vec![0.0; width * height + 4] }
    }

    fn add(&mut self, row: usize, col: i32, value: f32) {
        let col = col.clamp(0, self.width as i32) as usize;
        let index = row * self.width + col;
        if let Some(cell) = self.cells.get_mut(index) {
            *cell += value;
        }
    }

    fn line(&mut self, p0: (f32, f32), p1: (f32, f32)) {
        if (p0.1 - p1.1).abs() <= 1e-6 {
            return;
        }
        let (dir, p0, p1) = if p0.1 < p1.1 { (1.0, p0, p1) } else { (-1.0, p1, p0) };
        let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
        let mut x = p0.0;
        if p0.1 < 0.0 {
            x -= p0.1 * dxdy;
        }
        let y_start = p0.1.max(0.0) as usize;
        let y_end = (p1.1.ceil().max(0.0) as usize).min(self.height);
        for y in y_start..y_end {
            let dy = ((y + 1) as f32).min(p1.1) - (y as f32).max(p0.1);
            let x_next = x + dxdy * dy;
            let d = dy * dir;
            let (x0, x1) = if x < x_next { (x, x_next) } else { (x_next, x) };
            let x0_floor = x0.floor();
            let x0i = x0_floor as i32;
            let x1_ceil = x1.ceil();
            let x1i = x1_ceil as i32;
            if x1i <= x0i + 1 {
                let xmf = 0.5 * (x + x_next) - x0_floor;
                self.add(y, x0i, d - d * xmf);
                self.add(y, x0i + 1, d * xmf);
            } else {
                let s = (x1 - x0).recip();
                let x0f = x0 - x0_floor;
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = x1 - x1_ceil + 1.0;
                let am = 0.5 * s * x1f * x1f;
                self.add(y, x0i, d * a0);
                if x1i == x0i + 2 {
                    self.add(y, x0i + 1, d * (1.0 - a0 - am));
                } else {
                    let a1 = s * (1.5 - x0f);
                    self.add(y, x0i + 1, d * (a1 - a0));
                    for xi in x0i + 2..x1i - 1 {
                        self.add(y, xi, d * s);
                    }
                    let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                    self.add(y, x1i - 1, d * (1.0 - a2 - am));
                }
                self.add(y, x1i, d * am);
            }
            x = x_next;
        }
    }

    fn finish(self) -> Vec<u8> {
        let mut out = vec![0u8; self.width * self.height];
        let mut sum = 0.0f32;
        for (i, slot) in out.iter_mut().enumerate() {
            sum += self.cells[i];
            *slot = (sum.abs().min(1.0) * 255.0 + 0.5) as u8;
        }
        out
    }
}

/// Outline points in font units, with quadratic segments split finely
/// enough that the chord error stays under a tenth of a pixel.
fn flatten(contour: &[Pt], scale: f32) -> Vec<(f32, f32)> {
    if contour.is_empty() {
        return Vec::new();
    }
    let n = contour.len();
    let mut pts = Vec::with_capacity(n + 2);
    for i in 0..n {
        let cur = contour[i];
        let next = contour[(i + 1) % n];
        pts.push(cur);
        if !cur.on && !next.on {
            pts.push(Pt { x: (cur.x + next.x) * 0.5, y: (cur.y + next.y) * 0.5, on: true });
        }
    }
    let Some(first_on) = pts.iter().position(|p| p.on) else { return Vec::new() };
    pts.rotate_left(first_on);
    let n = pts.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if b.on {
            out.push((a.x, a.y));
            i += 1;
        } else {
            let c = pts[(i + 2) % n];
            let dev = ((a.x - 2.0 * b.x + c.x).powi(2) + (a.y - 2.0 * b.y + c.y).powi(2)).sqrt() * scale;
            let steps = ((dev / 0.4).sqrt().ceil() as usize).clamp(1, 32);
            for s in 0..steps {
                let t = s as f32 / steps as f32;
                let u = 1.0 - t;
                out.push((u * u * a.x + 2.0 * u * t * b.x + t * t * c.x, u * u * a.y + 2.0 * u * t * b.y + t * t * c.y));
            }
            i += 2;
        }
    }
    out
}

struct Font {
    units: u16,
    ascent: i16,
    glyphs: Vec<RawGlyph>,
    advances: Vec<u16>,
    ascii: [usize; 128],
}

#[derive(Clone)]
struct RawGlyph {
    contours: Vec<Vec<Pt>>,
    xmin: i16,
    ymin: i16,
    xmax: i16,
    ymax: i16,
}

#[derive(Clone, Copy)]
struct Pt {
    x: f32,
    y: f32,
    on: bool,
}

struct Pending {
    id: usize,
    start: usize,
    end: usize,
}

impl Font {
    fn parse(data: &[u8]) -> Result<Self, String> {
        let (cmap, glyf, loca, head, hhea, hmtx, maxp) = (
            table(data, b"cmap")?,
            table(data, b"glyf")?,
            table(data, b"loca")?,
            table(data, b"head")?,
            table(data, b"hhea")?,
            table(data, b"hmtx")?,
            table(data, b"maxp")?,
        );
        let units = u16(data, head.0 + 18);
        let loc_fmt = i16(data, head.0 + 50);
        let ascent = i16(data, hhea.0 + 4);
        let metrics = u16(data, hhea.0 + 34) as usize;
        let nglyph = u16(data, maxp.0 + 4) as usize;
        let mut advances = Vec::with_capacity(nglyph);
        for g in 0..nglyph {
            let adv = if metrics > 0 {
                let slot = g.min(metrics - 1);
                u16(data, hmtx.0 + slot * 4)
            } else {
                units
            };
            advances.push(adv);
        }
        let empty = RawGlyph { contours: Vec::new(), xmin: 0, ymin: 0, xmax: 0, ymax: 0 };
        let mut glyphs = vec![empty; nglyph];
        let mut pending = Vec::new();
        for id in 0..nglyph {
            let (start, end) = loca_span(data, loca.0, id, nglyph, loc_fmt);
            if end <= start || glyf.0 + end > data.len() {
                continue;
            }
            let abs = glyf.0 + start;
            if i16(data, abs) < 0 {
                pending.push(Pending { id, start: abs, end: glyf.0 + end });
            } else {
                decode_simple(data, abs, glyf.0 + end, &mut glyphs, id);
            }
        }
        for _ in 0..4 {
            for item in &pending {
                if glyphs[item.id].contours.is_empty() {
                    decode_composite(data, item.start, item.end, &mut glyphs, item.id);
                }
            }
        }
        let mut ascii = [0usize; 128];
        fill_ascii(data, cmap.0, &mut ascii);
        Ok(Self { units, ascent, glyphs, advances, ascii })
    }

    fn glyph_for(&self, ch: u8) -> usize {
        if (ch as usize) < self.ascii.len() { self.ascii[ch as usize] } else { 0 }
    }
}


fn fill_ascii(data: &[u8], off: usize, ascii: &mut [usize; 128]) {
    let n = u16(data, off + 2) as usize;
    let mut sub = None;
    for i in 0..n {
        let e = off + 4 + i * 8;
        let plat = u16(data, e);
        let enc = u16(data, e + 2);
        let o = off + u32(data, e + 4) as usize;
        if (plat == 3 && enc == 1) || plat == 0 {
            sub = Some(o);
            if plat == 3 && enc == 1 {
                break;
            }
        }
    }
    let Some(o) = sub else { return };
    if u16(data, o) != 4 {
        return;
    }
    let seg = u16(data, o + 6) as usize / 2;
    let end = o + 14;
    let start = end + 2 + seg * 2;
    let delta = start + seg * 2;
    let range = delta + seg * 2;
    for ch in 0u16..128 {
        for s in 0..seg {
            let ecode = u16(data, end + s * 2);
            let scode = u16(data, start + s * 2);
            if ch < scode || ch > ecode {
                continue;
            }
            let ro = i16(data, range + s * 2) as i32;
            let id = if ro == 0 {
                (ch as i32 + i16(data, delta + s * 2) as i32) as u16
            } else {
                let pos = (range + s * 2) as i32 + ro + (ch - scode) as i32 * 2;
                if pos < 0 {
                    0
                } else {
                    u16(data, pos as usize)
                }
            };
            ascii[ch as usize] = id as usize;
            break;
        }
    }
}

fn loca_span(data: &[u8], loca: usize, id: usize, nglyph: usize, fmt: i16) -> (usize, usize) {
    if fmt == 0 {
        let a = u16(data, loca + id * 2) as usize * 2;
        let b = if id + 1 <= nglyph { u16(data, loca + (id + 1) * 2) as usize * 2 } else { a };
        (a, b)
    } else {
        let a = u32(data, loca + id * 4) as usize;
        let b = if id + 1 <= nglyph { u32(data, loca + (id + 1) * 4) as usize } else { a };
        (a, b)
    }
}

fn decode_simple(data: &[u8], start: usize, end: usize, glyphs: &mut [RawGlyph], id: usize) {
    if start + 10 > data.len() || end > data.len() || end < start + 10 {
        return;
    }
    let n = i16(data, start);
    if n <= 0 {
        return;
    }
    let n = n as usize;
    let xmin = i16(data, start + 2);
    let ymin = i16(data, start + 4);
    let xmax = i16(data, start + 6);
    let ymax = i16(data, start + 8);
    if start + 10 + n * 2 + 2 > end {
        return;
    }
    let mut ends = Vec::with_capacity(n);
    for i in 0..n {
        ends.push(u16(data, start + 10 + i * 2) as usize);
    }
    let npts = ends.last().copied().unwrap_or(0) + 1;
    let mut p = start + 10 + n * 2;
    let instr = u16(data, p) as usize;
    p += 2 + instr;
    if p > end {
        return;
    }
    let mut flags = Vec::with_capacity(npts);
    while flags.len() < npts && p < end {
        let f = data[p];
        p += 1;
        let rep = if f & 8 != 0 && p < end {
            let r = data[p] as usize;
            p += 1;
            r
        } else {
            0
        };
        flags.push(f);
        for _ in 0..rep {
            if flags.len() >= npts {
                break;
            }
            flags.push(f);
        }
    }
    if flags.len() < npts {
        return;
    }
    let mut xs = vec![0i32; npts];
    let mut x = 0i32;
    for i in 0..npts {
        let f = flags[i];
        if f & 2 != 0 {
            if p >= end {
                return;
            }
            let d = data[p] as i32;
            p += 1;
            x += if f & 16 != 0 { d } else { -d };
        } else if f & 16 == 0 {
            if p + 1 >= end {
                return;
            }
            x += i16(data, p) as i32;
            p += 2;
        }
        xs[i] = x;
    }
    let mut ys = vec![0i32; npts];
    let mut y = 0i32;
    for i in 0..npts {
        let f = flags[i];
        if f & 4 != 0 {
            if p >= end {
                return;
            }
            let d = data[p] as i32;
            p += 1;
            y += if f & 32 != 0 { d } else { -d };
        } else if f & 32 == 0 {
            if p + 1 >= end {
                return;
            }
            y += i16(data, p) as i32;
            p += 2;
        }
        ys[i] = y;
    }
    let mut contours = Vec::with_capacity(n);
    let mut begin = 0usize;
    for end_pt in ends {
        if end_pt >= npts {
            break;
        }
        let mut c = Vec::new();
        for i in begin..=end_pt {
            c.push(Pt { x: xs[i] as f32, y: ys[i] as f32, on: flags[i] & 1 != 0 });
        }
        if !c.is_empty() {
            contours.push(c);
        }
        begin = end_pt + 1;
    }
    if id < glyphs.len() {
        glyphs[id] = RawGlyph { contours, xmin, ymin, xmax, ymax };
    }
}

fn decode_composite(data: &[u8], start: usize, end: usize, glyphs: &mut [RawGlyph], id: usize) {
    if start + 10 > end {
        return;
    }
    let xmin = i16(data, start + 2);
    let ymin = i16(data, start + 4);
    let xmax = i16(data, start + 6);
    let ymax = i16(data, start + 8);
    let mut p = start + 10;
    let mut contours = Vec::new();
    loop {
        if p + 4 > end {
            break;
        }
        let flags = u16(data, p);
        let gid = u16(data, p + 2) as usize;
        p += 4;
        let (arg1, arg2) = if flags & 1 != 0 {
            if p + 4 > end {
                break;
            }
            let a = (i16(data, p) as f32, i16(data, p + 2) as f32);
            p += 4;
            a
        } else {
            if p + 2 > end {
                break;
            }
            let a = (data[p] as i8 as f32, data[p + 1] as i8 as f32);
            p += 2;
            a
        };
        let (sx, sy) = if flags & 8 != 0 {
            if p + 2 > end {
                break;
            }
            let s = i16(data, p) as f32 / 16384.0;
            p += 2;
            (s, s)
        } else if flags & 64 != 0 {
            if p + 4 > end {
                break;
            }
            let s0 = i16(data, p) as f32 / 16384.0;
            let s1 = i16(data, p + 2) as f32 / 16384.0;
            p += 4;
            (s0, s1)
        } else if flags & 128 != 0 {
            if p + 8 > end {
                break;
            }
            p += 8;
            (1.0, 1.0)
        } else {
            (1.0, 1.0)
        };
        if flags & 2 != 0 && gid < glyphs.len() {
            for contour in &glyphs[gid].contours {
                contours.push(
                    contour
                        .iter()
                        .map(|pt| Pt { x: pt.x * sx + arg1, y: pt.y * sy + arg2, on: pt.on })
                        .collect(),
                );
            }
        }
        if flags & 0x20 == 0 {
            break;
        }
    }
    if id < glyphs.len() && !contours.is_empty() {
        glyphs[id] = RawGlyph { contours, xmin, ymin, xmax, ymax };
    }
}

fn table(data: &[u8], tag: &[u8; 4]) -> Result<(usize, usize), String> {
    if data.len() < 12 {
        return Err("font too small".into());
    }
    let ntables = u16(data, 4) as usize;
    for i in 0..ntables {
        let e = 12 + i * 16;
        if e + 16 > data.len() {
            break;
        }
        if &data[e..e + 4] == tag {
            return Ok((u32(data, e + 8) as usize, u32(data, e + 12) as usize));
        }
    }
    Err(format!("missing {}", String::from_utf8_lossy(tag)))
}

fn u16(data: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([data.get(o).copied().unwrap_or(0), data.get(o + 1).copied().unwrap_or(0)])
}
fn u32(data: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([
        data.get(o).copied().unwrap_or(0),
        data.get(o + 1).copied().unwrap_or(0),
        data.get(o + 2).copied().unwrap_or(0),
        data.get(o + 3).copied().unwrap_or(0),
    ])
}
fn i16(data: &[u8], o: usize) -> i16 {
    u16(data, o) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(face: &Face, img: &mut [u8], w: usize, h: usize, x: f32, baseline: f32, px: f32, text: &str) -> f32 {
        face.layout(text, px, x, baseline, |gx, gy, bitmap| {
            for row in 0..bitmap.height {
                for col in 0..bitmap.width {
                    let (tx, ty) = (gx + col as i32, gy + row as i32);
                    if tx >= 0 && ty >= 0 && (tx as usize) < w && (ty as usize) < h {
                        let o = (ty as usize * w + tx as usize) * 4 + 3;
                        img[o] = img[o].max(bitmap.coverage[row * bitmap.width + col]);
                    }
                }
            }
        })
    }

    #[test]
    fn roboto_draws_the_product_name() {
        let face = Face::load(REGULAR).expect("parse");
        Face::load(MEDIUM).expect("medium");
        let mut img = vec![0u8; 480 * 80 * 4];
        let advance = draw(&face, &mut img, 480, 80, 4.0, 44.0, 36.0, "Frame Desktop");
        assert!(advance > 120.0, "advance {advance}");
        let ink = img.chunks(4).filter(|p| p[3] > 20).count();
        assert!(ink > 80, "ink pixels {ink}");
        let a = face.width("A", 36.0);
        let space = face.width(" ", 36.0);
        assert!(a > space && space > 4, "A {a} space {space}");
        let mut ring = vec![0u8; 128 * 128 * 4];
        draw(&face, &mut ring, 128, 128, 16.0, 96.0, 80.0, "O");
        let (mut min_x, mut min_y, mut max_x, mut max_y, mut ink) = (128i32, 128i32, 0i32, 0i32, 0usize);
        for y in 0..128 {
            for x in 0..128 {
                if ring[(y * 128 + x) * 4 + 3] > 40 {
                    ink += 1;
                    min_x = min_x.min(x as i32);
                    min_y = min_y.min(y as i32);
                    max_x = max_x.max(x as i32);
                    max_y = max_y.max(y as i32);
                }
            }
        }
        assert!(ink > 40, "O ink {ink}");
        let hole = ring[(((min_y + max_y) / 2) as usize * 128 + ((min_x + max_x) / 2) as usize) * 4 + 3];
        assert!(hole < 20, "O center should be open, alpha {hole}");
    }

    #[test]
    fn coverage_is_exact_area_not_a_hard_edge() {
        let face = Face::load(REGULAR).expect("parse");
        let bitmap = face.bitmap(Face::glyph_id('l', &face.font), 64.0, 0);
        let row = bitmap.height / 2;
        let values: Vec<u8> = (0..bitmap.width).map(|x| bitmap.coverage[row * bitmap.width + x]).collect();
        let solid = values.iter().filter(|v| **v == 255).count();
        let partial = values.iter().filter(|v| **v > 0 && **v < 255).count();
        assert!(solid >= 3, "stem is solid {values:?}");
        assert!((1..=2).contains(&partial), "one or two partial cells per edge side {values:?}");
        let total: f32 = values.iter().map(|v| *v as f32 / 255.0).sum();
        let stem = 64.0 / face.font.units as f32 * stem_units(&face);
        assert!((total - stem).abs() < 0.2, "row ink {total} vs stem {stem}");
    }

    fn stem_units(face: &Face) -> f32 {
        let raw = &face.font.glyphs[Face::glyph_id('l', &face.font)];
        (raw.xmax - raw.xmin) as f32
    }

    #[test]
    fn subpixel_phases_shift_ink_and_are_cached() {
        let face = Face::load(REGULAR).expect("parse");
        let id = Face::glyph_id('I', &face.font);
        let centroid = |phase: u8| {
            let b = face.bitmap(id, 20.0, phase);
            let mut sum = 0.0f32;
            let mut weight = 0.0f32;
            for y in 0..b.height {
                for x in 0..b.width {
                    let c = b.coverage[y * b.width + x] as f32;
                    sum += (x as i32 + b.left) as f32 * c;
                    weight += c;
                }
            }
            sum / weight
        };
        let (c0, c2) = (centroid(0), centroid(2));
        assert!((c2 - c0 - 0.5).abs() < 0.05, "half-pixel phase moves the ink by half a pixel: {c0} {c2}");
        let before = face.cache.lock().unwrap().len();
        face.bitmap(id, 20.0, 2);
        assert_eq!(face.cache.lock().unwrap().len(), before);
    }

    #[test]
    fn bar_words_fit_in_one_menu_cell() {
        let face = Face::load(REGULAR).expect("parse");
        for label in [
            "Quality", "Balanced", "Smooth", "Battery", "Sharp", "Recenter", "Settings", "Keyboard", "SteamVR",
            "Returning", "Launching", "Stats", "On", "Off",
        ] {
            let w = face.width(label, 15.0);
            assert!(w < 140, "{label} is {w}px");
        }
        assert!(face.cap_height(100.0) > 65.0 && face.cap_height(100.0) < 75.0);
    }
}
