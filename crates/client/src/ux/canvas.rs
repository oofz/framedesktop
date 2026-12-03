//! Antialiased raster into an RGBA8 buffer: sRGB colour, straight alpha.
//! Shapes take analytic coverage from signed distances measured at pixel
//! centres, and every blend runs in linear light before it is stored back
//! as sRGB. Nothing here knows about the UI, so the host's branding
//! generator mounts this file too.

use std::sync::OnceLock;

pub type Rgb = [u8; 3];

const ENCODE_STEPS: usize = 4096;

struct Lut {
    to_linear: [f32; 256],
    to_srgb: Vec<u8>,
}

fn lut() -> &'static Lut {
    static LUT: OnceLock<Lut> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut to_linear = [0f32; 256];
        for (i, slot) in to_linear.iter_mut().enumerate() {
            *slot = srgb_to_linear(i as f32 / 255.0);
        }
        let to_srgb = (0..ENCODE_STEPS)
            .map(|i| (linear_to_srgb(i as f32 / (ENCODE_STEPS - 1) as f32) * 255.0).round() as u8)
            .collect();
        Lut { to_linear, to_srgb }
    })
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn linear_to_srgb(l: f32) -> f32 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

fn encode(l: f32) -> u8 {
    lut().to_srgb[((l.clamp(0.0, 1.0) * (ENCODE_STEPS - 1) as f32) + 0.5) as usize]
}

/// Linear-light mix of two sRGB colours, `t` of the way from `a` to `b`.
pub fn mix_linear(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let table = &lut().to_linear;
    let c = |i: usize| encode(table[a[i] as usize] + (table[b[i] as usize] - table[a[i] as usize]) * t);
    [c(0), c(1), c(2)]
}

/// Pen colour with its linear form, computed once per shape.
#[derive(Clone, Copy)]
struct Ink {
    rgb: Rgb,
    lin: [f32; 3],
    alpha: f32,
}

impl Ink {
    fn new(rgb: Rgb, alpha: f32) -> Self {
        let table = &lut().to_linear;
        Self { rgb, lin: [table[rgb[0] as usize], table[rgb[1] as usize], table[rgb[2] as usize]], alpha: alpha.clamp(0.0, 1.0) }
    }
}

/// Coverage of a pixel whose centre is `d` pixels outside an edge.
#[inline]
fn cover(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

/// Signed distance from `(px, py)` to a rounded rectangle.
#[inline]
pub fn round_rect_sdf(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.max(0.0).min(w * 0.5).min(h * 0.5);
    let qx = (px - (x + w * 0.5)).abs() - w * 0.5 + r;
    let qy = (py - (y + h * 0.5)).abs() - h * 0.5 + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Signed distance from `(px, py)` to the segment `a`-`b`, minus nothing:
/// callers subtract half the stroke width.
#[inline]
fn segment_distance(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (vx, vy) = (bx - ax, by - ay);
    let (wx, wy) = (px - ax, py - ay);
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 1e-9 { ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dy) = (wx - vx * t, wy - vy * t);
    (dx * dx + dy * dy).sqrt()
}

pub struct Canvas<'a> {
    px: &'a mut [u8],
    pub width: usize,
    pub height: usize,
    clip: [i32; 4],
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u8], width: usize, height: usize) -> Self {
        assert!(px.len() >= width * height * 4, "canvas buffer is {} bytes for {width}x{height}", px.len());
        Self { px, width, height, clip: [0, 0, width as i32, height as i32] }
    }

    /// Fill every pixel, alpha included.
    pub fn clear(&mut self, rgb: Rgb, alpha: u8) {
        for p in self.px.chunks_exact_mut(4) {
            p.copy_from_slice(&[rgb[0], rgb[1], rgb[2], alpha]);
        }
    }

    pub fn clip(&self) -> [i32; 4] {
        self.clip
    }

    /// Restrict drawing to `x0..x1`, `y0..y1`, inside the buffer.
    pub fn set_clip(&mut self, clip: [i32; 4]) {
        self.clip = [
            clip[0].clamp(0, self.width as i32),
            clip[1].clamp(0, self.height as i32),
            clip[2].clamp(0, self.width as i32),
            clip[3].clamp(0, self.height as i32),
        ];
    }

    pub fn reset_clip(&mut self) {
        self.clip = [0, 0, self.width as i32, self.height as i32];
    }

    pub fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let o = (y * self.width + x) * 4;
        [self.px[o], self.px[o + 1], self.px[o + 2], self.px[o + 3]]
    }

    #[inline]
    fn put(&mut self, o: usize, ink: &Ink, coverage: f32) {
        let a = coverage * ink.alpha;
        if a <= 1.0 / 512.0 {
            return;
        }
        let p = &mut self.px[o..o + 4];
        if a >= 0.998 {
            p.copy_from_slice(&[ink.rgb[0], ink.rgb[1], ink.rgb[2], 255]);
            return;
        }
        let da = p[3] as f32 / 255.0;
        if da <= 0.0 {
            p.copy_from_slice(&[ink.rgb[0], ink.rgb[1], ink.rgb[2], (a * 255.0).round() as u8]);
            return;
        }
        let table = &lut().to_linear;
        let keep = da * (1.0 - a);
        let out_a = a + keep;
        for c in 0..3 {
            p[c] = encode((ink.lin[c] * a + table[p[c] as usize] * keep) / out_a);
        }
        p[3] = (out_a * 255.0).round() as u8;
    }

    /// Blend one pixel with `coverage` of `rgb` at `alpha`.
    pub fn blend(&mut self, x: i32, y: i32, rgb: Rgb, alpha: f32, coverage: f32) {
        if !self.inside(x, y) {
            return;
        }
        let o = (y as usize * self.width + x as usize) * 4;
        self.put(o, &Ink::new(rgb, alpha), coverage);
    }

    #[inline]
    fn inside(&self, x: i32, y: i32) -> bool {
        x >= self.clip[0] && x < self.clip[2] && y >= self.clip[1] && y < self.clip[3]
    }

    fn span(&mut self, y: i32, x0: i32, x1: i32, ink: &Ink, coverage: f32) {
        let x0 = x0.max(self.clip[0]);
        let x1 = x1.min(self.clip[2]);
        if y < self.clip[1] || y >= self.clip[3] || x0 >= x1 {
            return;
        }
        let row = y as usize * self.width;
        for x in x0..x1 {
            self.put((row + x as usize) * 4, ink, coverage);
        }
    }

    /// Pixel rows and columns a shape with this bounding box can touch.
    fn bounds(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(i32, i32, i32, i32)> {
        let bx0 = (x0.floor() as i32 - 1).max(self.clip[0]);
        let by0 = (y0.floor() as i32 - 1).max(self.clip[1]);
        let bx1 = (x1.ceil() as i32 + 1).min(self.clip[2]);
        let by1 = (y1.ceil() as i32 + 1).min(self.clip[3]);
        (bx0 < bx1 && by0 < by1).then_some((bx0, by0, bx1, by1))
    }

    /// Any shape given by a signed distance field over a bounding box.
    pub fn shape(&mut self, bbox: (f32, f32, f32, f32), rgb: Rgb, alpha: f32, sdf: impl Fn(f32, f32) -> f32) {
        let Some((x0, y0, x1, y1)) = self.bounds(bbox.0, bbox.1, bbox.2, bbox.3) else { return };
        let ink = Ink::new(rgb, alpha);
        for y in y0..y1 {
            let row = y as usize * self.width;
            let cy = y as f32 + 0.5;
            for x in x0..x1 {
                let c = cover(sdf(x as f32 + 0.5, cy));
                if c > 0.0 {
                    self.put((row + x as usize) * 4, &ink, c);
                }
            }
        }
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: Rgb, alpha: f32) {
        self.round_rect(x, y, w, h, 0.0, rgb, alpha);
    }

    /// Filled rounded rectangle.
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgb: Rgb, alpha: f32) {
        self.round_rect4(x, y, w, h, [r; 4], rgb, alpha);
    }

    /// Filled rectangle with its own radius per corner: top-left,
    /// top-right, bottom-right, bottom-left. Only the edge bands evaluate
    /// the distance field; the interior of every row is one span.
    pub fn round_rect4(&mut self, x: f32, y: f32, w: f32, h: f32, radii: [f32; 4], rgb: Rgb, alpha: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let limit = (w * 0.5).min(h * 0.5);
        let [tl, tr, br, bl] = radii.map(|r| r.max(0.0).min(limit));
        let Some((bx0, by0, bx1, by1)) = self.bounds(x, y, x + w, y + h) else { return };
        let ink = Ink::new(rgb, alpha);
        let (right, bottom) = (x + w, y + h);
        let (mid_x, mid_y) = (x + w * 0.5, y + h * 0.5);
        let sdf = |px: f32, py: f32| {
            let r = match (px < mid_x, py < mid_y) {
                (true, true) => tl,
                (false, true) => tr,
                (false, false) => br,
                (true, false) => bl,
            };
            round_rect_sdf(px, py, x, y, w, h, r)
        };
        for py in by0..by1 {
            let cy = py as f32 + 0.5;
            let edge_v = cover(-(cy - y).min(bottom - cy));
            if edge_v <= 0.0 {
                continue;
            }
            let left_r = if cy < y + tl { tl } else if cy > bottom - bl { bl } else { 0.0 };
            let right_r = if cy < y + tr { tr } else if cy > bottom - br { br } else { 0.0 };
            let left_end = ((x + left_r).ceil() as i32).max((x + 0.5).ceil() as i32).clamp(bx0, bx1);
            let right_start = ((right - right_r).floor() as i32).min((right - 0.5).floor() as i32).clamp(left_end, bx1);
            let row = py as usize * self.width;
            for px in bx0..left_end {
                let c = cover(sdf(px as f32 + 0.5, cy));
                if c > 0.0 {
                    self.put((row + px as usize) * 4, &ink, c);
                }
            }
            self.span(py, left_end, right_start, &ink, edge_v);
            for px in right_start..bx1 {
                let c = cover(sdf(px as f32 + 0.5, cy));
                if c > 0.0 {
                    self.put((row + px as usize) * 4, &ink, c);
                }
            }
        }
    }

    /// Outline of a rounded rectangle, `stroke` pixels wide, inside the box.
    pub fn round_rect_outline(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, stroke: f32, rgb: Rgb, alpha: f32) {
        self.shape((x, y, x + w, y + h), rgb, alpha, |px, py| {
            let d = round_rect_sdf(px, py, x, y, w, h, r);
            d.max(-d - stroke)
        });
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb, alpha: f32) {
        self.round_rect(cx - r, cy - r, r * 2.0, r * 2.0, r, rgb, alpha);
    }

    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, stroke: f32, rgb: Rgb, alpha: f32) {
        let half = stroke * 0.5;
        self.shape((cx - r - half, cy - r - half, cx + r + half, cy + r + half), rgb, alpha, |px, py| {
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
            d.abs() - half
        });
    }

    /// Stroke with round caps.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, rgb: Rgb, alpha: f32) {
        let half = width * 0.5;
        let bbox = (x0.min(x1) - half, y0.min(y1) - half, x0.max(x1) + half, y0.max(y1) + half);
        self.shape(bbox, rgb, alpha, |px, py| segment_distance(px, py, x0, y0, x1, y1) - half);
    }

    /// Connected strokes with round joins.
    pub fn polyline(&mut self, points: &[(f32, f32)], width: f32, rgb: Rgb, alpha: f32) {
        if points.len() < 2 {
            return;
        }
        let half = width * 0.5;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in points {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        self.shape((x0 - half, y0 - half, x1 + half, y1 + half), rgb, alpha, |px, py| {
            points
                .windows(2)
                .map(|seg| segment_distance(px, py, seg[0].0, seg[0].1, seg[1].0, seg[1].1))
                .fold(f32::MAX, f32::min)
                - half
        });
    }

    /// Circular arc stroke with round caps. Angles are radians, clockwise
    /// on screen from +x, `sweep` from `start`.
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, stroke: f32, start: f32, sweep: f32, rgb: Rgb, alpha: f32) {
        use std::f32::consts::TAU;
        if sweep.abs() >= TAU {
            self.ring(cx, cy, r, stroke, rgb, alpha);
            return;
        }
        let (start, sweep) = if sweep < 0.0 { (start + sweep, -sweep) } else { (start, sweep) };
        let half = stroke * 0.5;
        let ends = [start, start + sweep].map(|a| (cx + r * a.cos(), cy + r * a.sin()));
        self.shape((cx - r - half, cy - r - half, cx + r + half, cy + r + half), rgb, alpha, |px, py| {
            let (dx, dy) = (px - cx, py - cy);
            let along = (dy.atan2(dx) - start).rem_euclid(TAU);
            if along <= sweep {
                ((dx * dx + dy * dy).sqrt() - r).abs() - half
            } else {
                ends.iter()
                    .map(|&(ex, ey)| ((px - ex).powi(2) + (py - ey).powi(2)).sqrt())
                    .fold(f32::MAX, f32::min)
                    - half
            }
        });
    }

    /// Filled triangle.
    pub fn triangle(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), rgb: Rgb, alpha: f32) {
        let pts = [a, b, c];
        let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        let sign = if area < 0.0 { -1.0 } else { 1.0 };
        let bbox = (a.0.min(b.0).min(c.0), a.1.min(b.1).min(c.1), a.0.max(b.0).max(c.0), a.1.max(b.1).max(c.1));
        self.shape(bbox, rgb, alpha, |px, py| {
            let mut d = f32::MIN;
            for i in 0..3 {
                let (p, q) = (pts[i], pts[(i + 1) % 3]);
                let (ex, ey) = (q.0 - p.0, q.1 - p.1);
                let len = (ex * ex + ey * ey).sqrt().max(1e-6);
                let cross = ex * (py - p.1) - ey * (px - p.0);
                d = d.max(-sign * cross / len);
            }
            d
        });
    }

    /// Coverage mask (`w` x `h` bytes) at integer position `(x, y)`.
    pub fn mask(&mut self, x: i32, y: i32, w: usize, h: usize, coverage: &[u8], rgb: Rgb, alpha: f32) {
        let ink = Ink::new(rgb, alpha);
        for row in 0..h as i32 {
            let py = y + row;
            if py < self.clip[1] || py >= self.clip[3] {
                continue;
            }
            let base = py as usize * self.width;
            for col in 0..w as i32 {
                let px = x + col;
                if px < self.clip[0] || px >= self.clip[2] {
                    continue;
                }
                let c = coverage[row as usize * w + col as usize];
                if c != 0 {
                    self.put((base + px as usize) * 4, &ink, c as f32 / 255.0);
                }
            }
        }
    }

    /// Scale the alpha of a pixel rectangle, for fades.
    pub fn fade(&mut self, x: i32, y: i32, w: i32, h: i32, alpha: f32) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha >= 0.998 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = ((x + w).max(0) as usize).min(self.width);
        let y1 = ((y + h).max(0) as usize).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                let o = (py * self.width + px) * 4 + 3;
                self.px[o] = (self.px[o] as f32 * alpha).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas_alpha(px: &[u8], w: usize, x: usize, y: usize) -> u8 {
        px[(y * w + x) * 4 + 3]
    }

    #[test]
    fn edges_get_partial_coverage_and_interiors_are_solid() {
        let (w, h) = (64usize, 64usize);
        let mut px = vec![0u8; w * h * 4];
        let mut canvas = Canvas::new(&mut px, w, h);
        canvas.round_rect(10.25, 10.0, 40.5, 30.0, 8.0, [255, 255, 255], 1.0);
        assert_eq!(canvas.pixel(30, 25)[3], 255, "interior");
        assert_eq!(canvas.pixel(5, 25)[3], 0, "outside");
        let left = canvas.pixel(10, 25)[3];
        assert!((150..=220).contains(&left), "a quarter-covered left edge column is partial: {left}");
        assert_eq!(canvas.pixel(11, 11)[3], 0, "outside the corner arc");
        let corner = canvas.pixel(12, 12)[3];
        assert!(corner > 0 && corner < 200, "rounded corner is soft: {corner}");
        let mut alphas: Vec<u8> = (0..w).map(|x| canvas_alpha(&px, w, x, 25)).collect();
        alphas.dedup();
        assert!(alphas.len() >= 4, "edge ramps exist: {alphas:?}");
    }

    #[test]
    fn blending_happens_in_linear_light() {
        let mut px = vec![0u8; 4];
        let mut canvas = Canvas::new(&mut px, 1, 1);
        canvas.clear([0, 0, 0], 255);
        canvas.blend(0, 0, [255, 255, 255], 1.0, 0.5);
        let v = canvas.pixel(0, 0)[0];
        assert!((186..=189).contains(&v), "half white over black is sRGB 188, not 128: {v}");
        assert_eq!(mix_linear([0, 0, 0], [255, 255, 255], 0.5)[1], v);
    }

    #[test]
    fn strokes_and_rings_are_antialiased_and_clipped() {
        let (w, h) = (48usize, 48usize);
        let mut px = vec![0u8; w * h * 4];
        let mut canvas = Canvas::new(&mut px, w, h);
        canvas.set_clip([0, 0, 24, 48]);
        canvas.line(4.0, 4.0, 44.0, 44.0, 3.0, [255, 0, 0], 1.0);
        canvas.ring(24.0, 24.0, 12.0, 2.0, [0, 255, 0], 1.0);
        assert_eq!(canvas.pixel(30, 30)[3], 0, "right half is clipped");
        assert!(canvas.pixel(10, 10)[3] > 200, "line centre");
        let soft = (0..24).map(|x| canvas.pixel(x, 6)[3]).filter(|a| *a > 0 && *a < 255).count();
        assert!(soft >= 2, "line edges are soft");
        assert!(canvas.pixel(12, 24)[3] > 200, "ring left side");
        assert_eq!(canvas.pixel(18, 24)[3], 0, "ring is hollow");
    }

    #[test]
    fn colour_survives_over_transparent_pixels() {
        let mut px = vec![0u8; 4];
        let mut canvas = Canvas::new(&mut px, 1, 1);
        canvas.blend(0, 0, [208, 188, 255], 1.0, 0.25);
        assert_eq!(canvas.pixel(0, 0), [208, 188, 255, 64]);
    }
}
