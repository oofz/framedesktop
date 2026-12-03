//! Steam and SteamVR library art: the mark and the title over the night sky.
//! The sky's colour comes from `source/`, washed smooth so upscaling cannot
//! blur its stars; the stars are drawn here at each output size instead.

use super::brand;
use super::canvas::{linear_to_srgb, srgb_to_linear, Canvas, Rgb};
use super::font;

pub const TITLE: &str = "Frame Desktop";
pub const STEAMVR_TILE: &str = "steamvr-460x215.png";
/// M3 on-surface of the headset theme.
const ON_SURFACE: Rgb = [0xE6, 0xE0, 0xE9];
const STAR_TINTS: [Rgb; 4] = [[0xFF, 0xFF, 0xFF], [0xDC, 0xE6, 0xFF], [0xFF, 0xF1, 0xDE], [0xE8, 0xDE, 0xFF]];
/// Width of the smoothed sky, small enough that the source's own stars average out.
const WASH_W: usize = 192;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Layout {
    /// Mark and title side by side.
    Row,
    /// Mark above the title, for portrait capsules.
    Stack,
    /// Sky only: Steam draws the library logo over the hero.
    Sky,
    /// Mark and title on transparency.
    Logo,
}

#[derive(Clone, Copy, Debug)]
pub struct Art {
    pub file: &'static str,
    pub w: usize,
    pub h: usize,
    pub layout: Layout,
}

pub const ALL: [Art; 8] = [
    Art { file: STEAMVR_TILE, w: 460, h: 215, layout: Layout::Row },
    Art { file: "header-460x215.png", w: 460, h: 215, layout: Layout::Row },
    Art { file: "capsule-small-231x87.png", w: 231, h: 87, layout: Layout::Row },
    Art { file: "capsule-main-616x353.png", w: 616, h: 353, layout: Layout::Row },
    Art { file: "library-capsule-600x900.png", w: 600, h: 900, layout: Layout::Stack },
    Art { file: "library-hero-1920x620.png", w: 1920, h: 620, layout: Layout::Sky },
    Art { file: "library-hero-3840x1240.png", w: 3840, h: 1240, layout: Layout::Sky },
    Art { file: "library-logo-1280x360.png", w: 1280, h: 360, layout: Layout::Logo },
];

/// The store capsule sizes Steamworks accepts since August 2024. The smaller
/// header, small, and main capsules in `ALL` are no longer accepted there.
pub const STORE_CAPSULES: [Art; 4] = [
    Art { file: "header-920x430.png", w: 920, h: 430, layout: Layout::Row },
    Art { file: "capsule-small-462x174.png", w: 462, h: 174, layout: Layout::Row },
    Art { file: "capsule-main-1232x706.png", w: 1232, h: 706, layout: Layout::Row },
    Art { file: "capsule-vertical-748x896.png", w: 748, h: 896, layout: Layout::Stack },
];

struct Lockup {
    icon_x: f32,
    icon_y: f32,
    icon: f32,
    text_x: f32,
    baseline: f32,
    text_px: f32,
}

impl Lockup {
    fn row(w: f32, h: f32, height_frac: f32) -> Self {
        let face = font::medium();
        let mut icon = h * height_frac;
        let total = |icon: f32| icon * 1.28 + face.width_f(TITLE, icon * 0.42);
        let room = w * 0.8;
        if total(icon) > room {
            icon *= room / total(icon);
        }
        let text_px = icon * 0.42;
        let x = (w - total(icon)) * 0.5;
        Self {
            icon_x: x,
            icon_y: (h - icon) * 0.5,
            icon,
            text_x: x + icon * 1.28,
            baseline: h * 0.5 + face.cap_height(text_px) * 0.5,
            text_px,
        }
    }

    fn stack(w: f32, h: f32) -> Self {
        let face = font::medium();
        let icon = w * 0.36;
        let mut text_px = icon * 0.3;
        if face.width_f(TITLE, text_px) > w * 0.8 {
            text_px *= w * 0.8 / face.width_f(TITLE, text_px);
        }
        let icon_y = h * 0.4 - icon * 0.5;
        Self {
            icon_x: (w - icon) * 0.5,
            icon_y,
            icon,
            text_x: (w - face.width_f(TITLE, text_px)) * 0.5,
            baseline: icon_y + icon * 1.3 + face.cap_height(text_px),
            text_px,
        }
    }

    fn bounds(&self) -> [f32; 4] {
        let face = font::medium();
        let right = (self.icon_x + self.icon).max(self.text_x + face.width_f(TITLE, self.text_px));
        let bottom = (self.icon_y + self.icon).max(self.baseline);
        [self.icon_x.min(self.text_x), self.icon_y, right, bottom]
    }

    fn draw(&self, c: &mut Canvas, halo: bool) {
        let half = self.icon * 0.5;
        if halo {
            glow(c, self.icon_x + half, self.icon_y + half, self.icon * 1.1, brand::MARK, 0.16);
        }
        brand::draw_icon(c, self.icon_x, self.icon_y, self.icon);
        font::medium().layout(TITLE, self.text_px, self.text_x, self.baseline, |x, y, glyph| {
            c.mask(x, y, glyph.width, glyph.height, &glyph.coverage, ON_SURFACE, 1.0);
        });
    }
}

pub fn render(art: Art, sky: &(usize, usize, Vec<u8>)) -> Vec<u8> {
    let (w, h) = (art.w as f32, art.h as f32);
    let mut px = vec![0u8; art.w * art.h * 4];
    if art.layout != Layout::Logo {
        paint_sky(&mut px, art.w, art.h, sky);
    }
    let lockup = match art.layout {
        Layout::Row => Some(Lockup::row(w, h, 0.42)),
        Layout::Logo => Some(Lockup::row(w, h, 0.72)),
        Layout::Stack => Some(Lockup::stack(w, h)),
        Layout::Sky => None,
    };
    let mut c = Canvas::new(&mut px, art.w, art.h);
    if art.layout != Layout::Logo {
        let keep = lockup.as_ref().map(Lockup::bounds);
        stars(&mut c, w, h, keep, (art.w * 7919 + art.h) as u64);
    }
    if let Some(lockup) = lockup {
        lockup.draw(&mut c, art.layout != Layout::Logo);
    }
    px
}

fn paint_sky(px: &mut [u8], w: usize, h: usize, (sw, sh, src): &(usize, usize, Vec<u8>)) {
    let (sw, sh) = (*sw, *sh);
    let wash_h = (sh * WASH_W / sw).max(1);
    let mut wash = vec![[0f32; 3]; WASH_W * wash_h];
    for wy in 0..wash_h {
        for wx in 0..WASH_W {
            let (x0, x1) = (wx * sw / WASH_W, ((wx + 1) * sw / WASH_W).max(wx * sw / WASH_W + 1));
            let (y0, y1) = (wy * sh / wash_h, ((wy + 1) * sh / wash_h).max(wy * sh / wash_h + 1));
            let mut sum = [0f32; 3];
            for y in y0..y1 {
                for x in x0..x1 {
                    let o = (y * sw + x) * 4;
                    for (ch, total) in sum.iter_mut().enumerate() {
                        *total += srgb_to_linear(src[o + ch] as f32 / 255.0);
                    }
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            wash[wy * WASH_W + wx] = sum.map(|v| v / n);
        }
    }
    let sample = |u: f32, v: f32| -> [f32; 3] {
        let u = u.clamp(0.0, (WASH_W - 1) as f32);
        let v = v.clamp(0.0, (wash_h - 1) as f32);
        let (x0, y0) = (u.floor() as usize, v.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(WASH_W - 1), (y0 + 1).min(wash_h - 1));
        let (fx, fy) = (u - x0 as f32, v - y0 as f32);
        let at = |x: usize, y: usize| wash[y * WASH_W + x];
        let mut out = [0f32; 3];
        for ch in 0..3 {
            let top = at(x0, y0)[ch] * (1.0 - fx) + at(x1, y0)[ch] * fx;
            let bottom = at(x0, y1)[ch] * (1.0 - fx) + at(x1, y1)[ch] * fx;
            out[ch] = top * (1.0 - fy) + bottom * fy;
        }
        out
    };
    let scale = (w as f32 / sw as f32).max(h as f32 / sh as f32);
    let ox = (sw as f32 * scale - w as f32) * 0.5;
    let oy = (sh as f32 * scale - h as f32) * 0.5;
    let to_wash = WASH_W as f32 / sw as f32;
    for y in 0..h {
        for x in 0..w {
            let u = (x as f32 + 0.5 + ox) / scale * to_wash - 0.5;
            let v = (y as f32 + 0.5 + oy) / scale * to_wash - 0.5;
            let dx = x as f32 / w as f32 * 2.0 - 1.0;
            let dy = y as f32 / h as f32 * 2.0 - 1.0;
            let vignette = 1.0 - 0.18 * (dx * dx + dy * dy);
            let lin = sample(u, v);
            let o = (y * w + x) * 4;
            for ch in 0..3 {
                px[o + ch] = (linear_to_srgb(lin[ch] * vignette) * 255.0).round() as u8;
            }
            px[o + 3] = 255;
        }
    }
}

/// Radial falloff, brightest at the centre and gone at `r`.
fn glow(c: &mut Canvas, cx: f32, cy: f32, r: f32, rgb: Rgb, alpha: f32) {
    let (x0, x1) = ((cx - r).floor() as i32, (cx + r).ceil() as i32);
    let (y0, y1) = ((cy - r).floor() as i32, (cy + r).ceil() as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let d = ((x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) / r).min(1.0);
            let falloff = (1.0 - d) * (1.0 - d);
            if falloff > 0.0 {
                c.blend(x, y, rgb, alpha, falloff);
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// The same field at every size: density and star size follow the short side.
fn stars(c: &mut Canvas, w: f32, h: f32, keep: Option<[f32; 4]>, seed: u64) {
    let scale = w.min(h) / 215.0;
    let mut rng = Rng(seed);
    let spacing = scale.max(1.0);
    let count = (w * h / (520.0 * spacing * spacing)) as usize;
    let margin = 10.0 * scale;
    for _ in 0..count {
        let (x, y) = (rng.next() * w, rng.next() * h);
        let magnitude = rng.next().powi(4);
        let tint = STAR_TINTS[(rng.next() * STAR_TINTS.len() as f32) as usize % STAR_TINTS.len()];
        if let Some([l, t, r, b]) = keep {
            if x > l - margin && x < r + margin && y > t - margin && y < b + margin {
                continue;
            }
        }
        let radius = (scale * (0.32 + 0.95 * magnitude)).max(0.45);
        c.circle(x, y, radius, tint, 0.35 + 0.65 * magnitude);
        if magnitude > 0.8 {
            glow(c, x, y, radius * 4.0, tint, 0.14);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_lockup_fits_inside_its_art() {
        for art in ALL.into_iter().chain(STORE_CAPSULES) {
            let (w, h) = (art.w as f32, art.h as f32);
            let lockup = match art.layout {
                Layout::Row => Lockup::row(w, h, 0.42),
                Layout::Logo => Lockup::row(w, h, 0.72),
                Layout::Stack => Lockup::stack(w, h),
                Layout::Sky => continue,
            };
            let [l, t, r, b] = lockup.bounds();
            assert!(l >= w * 0.05 && r <= w * 0.95, "{}: {l}..{r} of {w}", art.file);
            assert!(t >= 0.0 && b <= h, "{}: {t}..{b} of {h}", art.file);
        }
    }

    #[test]
    fn stars_are_the_same_every_run() {
        let mut a = vec![0u8; 64 * 64 * 4];
        let mut b = a.clone();
        stars(&mut Canvas::new(&mut a, 64, 64), 64.0, 64.0, None, 3);
        stars(&mut Canvas::new(&mut b, 64, 64), 64.0, 64.0, None, 3);
        assert_eq!(a, b);
        assert!(a.iter().any(|v| *v != 0));
    }
}
