//! The Frame Desktop mark: a lavender rounded square framing a dark
//! screen. Drawn from geometry at any size, so the headset, the Windows
//! icon, and the SteamVR art all come from this one drawing. Only uses
//! `canvas`, so the host can mount it next to that file.

use super::canvas::{Canvas, Rgb};

/// M3 primary and surface of the headset theme.
pub const MARK: Rgb = [0xD0, 0xBC, 0xFF];
pub const SCREEN: Rgb = [0x14, 0x12, 0x18];

/// Corner radius of the outer square, as a fraction of its side.
const OUTER_RADIUS: f32 = 0.25;
/// Frame width, as a fraction of the side.
const FRAME: f32 = 0.1875;
const INNER_RADIUS: f32 = 0.125;

/// Draw the mark in the `size` pixel square at `(x, y)`.
pub fn draw_icon(c: &mut Canvas, x: f32, y: f32, size: f32) {
    c.round_rect(x, y, size, size, size * OUTER_RADIUS, MARK, 1.0);
    let inset = size * FRAME;
    let inner = size - inset * 2.0;
    c.round_rect(x + inset, y + inset, inner, inner, size * INNER_RADIUS, SCREEN, 1.0);
}

/// The mark alone on a transparent square of `size` pixels, RGBA.
#[cfg(any(windows, test))]
pub fn icon_rgba(size: usize) -> Vec<u8> {
    let mut px = vec![0u8; size * size * 4];
    let mut c = Canvas::new(&mut px, size, size);
    let s = size as f32;
    let margin = if size <= 32 { 0.0 } else { s / 32.0 };
    draw_icon(&mut c, margin, margin, s - margin * 2.0);
    px
}
