//! PC cursor shape conversion (Q4). Desktop Duplication returns the cursor
//! separately from the desktop image; this converts its monochrome, color,
//! and masked-color shapes into a straight-alpha BGRA bitmap that the
//! control channel can send to the client for local rendering.
//!
//! Shape-type values are the Desktop Duplication constants:
//! monochrome = 1, color = 2, masked color = 4. (An earlier revision had
//! these rotated, so a monochrome bitmap was read as 32-bpp color and a
//! color bitmap was read through the masked-color path.)
//!
//! Conversion contract (output is BGRA, straight / non-premultiplied alpha):
//!
//! * Color: the source alpha is the opacity. If every pixel has alpha 0,
//!   the shape carries no usable alpha (common for 32-bpp DIB cursors), so
//!   it is treated as opaque RGB instead of inventing transparency from a
//!   zeroed alpha byte. Partial alpha is otherwise preserved unchanged.
//! * Masked color: the source alpha byte is a mask, not opacity. Only 0
//!   and 255 are defined. Mask 0 replaces the screen pixel, so the pixel
//!   is opaque with its RGB color. Mask 255 XORs the RGB value with the
//!   screen pixel: XOR with black is a no-op, so black becomes fully
//!   transparent, and any other color is an invert operation, which a
//!   static sprite cannot perform against an unknown background. Invert
//!   pixels are approximated as opaque with the bitwise-inverted RGB
//!   (white therefore renders black, the usual invert-cursor case).
//!   Any other mask value is treated by its high bit (set = XOR branch).
//! * Monochrome: two stacked 1-bpp masks. The resulting screen pixel is
//!   `(screen AND and_mask) XOR xor_mask`, mapped to a sprite as:
//!   AND=1, XOR=0 -> transparent black (screen unchanged);
//!   AND=0, XOR=0 -> opaque black;
//!   AND=0, XOR=1 -> opaque white;
//!   AND=1, XOR=1 -> invert the screen, approximated as opaque white
//!   (a light mark that stays visible where an inverting cursor is used;
//!   see the unit test that pins this choice).

pub const SHAPE_MONOCHROME: u32 = 1;
pub const SHAPE_COLOR: u32 = 2;
pub const SHAPE_MASKED_COLOR: u32 = 4;

/// A converted cursor bitmap plus its hotspot, in source-shape pixels.
/// The hotspot is the pixel inside the bitmap that sits exactly on the
/// pointer position; renderers offset the bitmap by it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorBitmap {
    pub width: u32,
    pub height: u32,
    pub hot_x: i32,
    pub hot_y: i32,
    /// BGRA, `width * height * 4` bytes, straight alpha.
    pub bgra: Vec<u8>,
}

/// Convert a captured shape to (width, height, BGRA pixels).
/// Returns None for empty or malformed shapes.
pub fn shape_to_bgra(shape_type: u32, width: u32, height: u32, pitch: u32, shape: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if width == 0 || height == 0 || pitch == 0 || shape.is_empty() {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    let pitch = pitch as usize;
    match shape_type {
        SHAPE_COLOR => {
            // First pass: does the shape carry any usable alpha at all?
            let mut any_alpha = false;
            for y in 0..h {
                for x in 0..w {
                    let src = y * pitch + x * 4;
                    if let Some(px) = shape.get(src..src + 4) {
                        if px[3] != 0 {
                            any_alpha = true;
                        }
                    }
                }
            }
            let mut out = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let src = y * pitch + x * 4;
                    let Some(px) = shape.get(src..src + 4) else { continue };
                    let dst = (y * w + x) * 4;
                    out[dst..dst + 4].copy_from_slice(px);
                    if !any_alpha {
                        out[dst + 3] = 255;
                    }
                }
            }
            Some((width, height, out))
        }
        SHAPE_MASKED_COLOR => {
            let mut out = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let src = y * pitch + x * 4;
                    let Some(px) = shape.get(src..src + 4) else { continue };
                    let dst = (y * w + x) * 4;
                    let (b, g, r, mask) = (px[0], px[1], px[2], px[3]);
                    if mask & 0x80 == 0 {
                        // Mask 0: replace the screen pixel -> opaque color.
                        out[dst] = b;
                        out[dst + 1] = g;
                        out[dst + 2] = r;
                        out[dst + 3] = 255;
                    } else if b == 0 && g == 0 && r == 0 {
                        // XOR with black leaves the screen unchanged.
                        out[dst + 3] = 0;
                    } else {
                        // XOR / invert against an unknown background,
                        // approximated with the inverted color, opaque.
                        out[dst] = !b;
                        out[dst + 1] = !g;
                        out[dst + 2] = !r;
                        out[dst + 3] = 255;
                    }
                }
            }
            Some((width, height, out))
        }
        SHAPE_MONOCHROME => {
            // Monochrome shapes stack an AND mask over an XOR mask.
            if h % 2 != 0 {
                return None;
            }
            let real_h = h / 2;
            if real_h == 0 {
                return None;
            }
            let mut out = vec![0u8; w * real_h * 4];
            for y in 0..real_h {
                for x in 0..w {
                    let byte_index = x / 8;
                    let bit = 7 - (x % 8);
                    let and_byte = shape.get(y * pitch + byte_index).copied().unwrap_or(0xFF);
                    let xor_byte = shape.get((y + real_h) * pitch + byte_index).copied().unwrap_or(0);
                    let and_bit = (and_byte >> bit) & 1;
                    let xor_bit = (xor_byte >> bit) & 1;
                    let dst = (y * w + x) * 4;
                    match (and_bit, xor_bit) {
                        // Screen unchanged.
                        (1, 0) => out[dst..dst + 4].copy_from_slice(&[0, 0, 0, 0]),
                        // Opaque black.
                        (0, 0) => out[dst..dst + 4].copy_from_slice(&[0, 0, 0, 255]),
                        // Opaque white.
                        (0, 1) => out[dst..dst + 4].copy_from_slice(&[255, 255, 255, 255]),
                        // Invert the screen; approximated as opaque white.
                        _ => out[dst..dst + 4].copy_from_slice(&[255, 255, 255, 255]),
                    }
                }
            }
            Some((width, real_h as u32, out))
        }
        _ => None,
    }
}

/// Convert a captured shape and carry its hotspot through unchanged.
/// The hotspot is clamped into the bitmap so renderers can rely on it
/// being a pixel of the converted shape (monochrome height is halved).
pub fn shape_to_bitmap(
    shape_type: u32,
    width: u32,
    height: u32,
    pitch: u32,
    shape: &[u8],
    hot_x: i32,
    hot_y: i32,
) -> Option<CursorBitmap> {
    let (w, h, bgra) = shape_to_bgra(shape_type, width, height, pitch, shape)?;
    Some(CursorBitmap {
        width: w,
        height: h,
        hot_x: hot_x.clamp(0, (w - 1) as i32),
        hot_y: hot_y.clamp(0, (h - 1) as i32),
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_type_constants_match_desktop_duplication() {
        assert_eq!(SHAPE_MONOCHROME, 1);
        assert_eq!(SHAPE_COLOR, 2);
        assert_eq!(SHAPE_MASKED_COLOR, 4);
    }

    #[test]
    fn color_shape_passes_through() {
        let shape = vec![10, 20, 30, 255, 1, 2, 3, 255];
        let (w, h, bgra) = shape_to_bgra(SHAPE_COLOR, 2, 1, 8, &shape).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(bgra, shape);
    }

    #[test]
    fn color_alpha_is_preserved() {
        // Partial alpha must survive untouched (straight alpha).
        let shape = vec![10, 20, 30, 128, 1, 2, 3, 64];
        let (_, _, bgra) = shape_to_bgra(SHAPE_COLOR, 2, 1, 8, &shape).unwrap();
        assert_eq!(bgra, shape);
    }

    #[test]
    fn color_all_zero_alpha_is_opaque_rgb() {
        // No usable alpha anywhere: keep the RGB, do not make the whole
        // cursor transparent (or, when alpha is ignored, a black box is
        // avoided downstream because the RGB is intact and opaque).
        let shape = vec![10, 20, 30, 0, 200, 100, 50, 0];
        let (_, _, bgra) = shape_to_bgra(SHAPE_COLOR, 2, 1, 8, &shape).unwrap();
        assert_eq!(bgra, vec![10, 20, 30, 255, 200, 100, 50, 255]);
    }

    #[test]
    fn masked_color_mask_zero_is_opaque_color() {
        let shape = vec![10, 20, 30, 0];
        let (_, _, bgra) = shape_to_bgra(SHAPE_MASKED_COLOR, 1, 1, 4, &shape).unwrap();
        assert_eq!(bgra, vec![10, 20, 30, 255]);
    }

    #[test]
    fn masked_color_mask_set_black_is_transparent() {
        // Mask 255 with black RGB means XOR-by-black: no change.
        // This is the transparent surround of a masked cursor; rendering
        // it as opaque black is the black-box bug.
        let shape = vec![0, 0, 0, 255];
        let (_, _, bgra) = shape_to_bgra(SHAPE_MASKED_COLOR, 1, 1, 4, &shape).unwrap();
        assert_eq!(bgra, vec![0, 0, 0, 0]);
    }

    #[test]
    fn masked_color_mask_set_white_is_invert_approximation() {
        // Mask 255 with white RGB means invert the screen; approximated
        // as opaque inverted RGB (black).
        let shape = vec![255, 255, 255, 255];
        let (_, _, bgra) = shape_to_bgra(SHAPE_MASKED_COLOR, 1, 1, 4, &shape).unwrap();
        assert_eq!(bgra, vec![0, 0, 0, 255]);
    }

    /// Build a 4-wide monochrome shape holding exactly one AND/XOR case
    /// in its first pixel; the remaining pixels are AND=1, XOR=0.
    fn mono_pixel(and_bit: u8, xor_bit: u8) -> Vec<u8> {
        // Width 8, height 2 -> one AND row and one XOR row, pitch 1.
        let mut shape = vec![0xFFu8, 0x00u8];
        shape[0] = if and_bit == 1 { 0xFF } else { 0x7F };
        shape[1] = if xor_bit == 1 { 0x80 } else { 0x00 };
        shape
    }

    #[test]
    fn monochrome_and1_xor0_is_transparent() {
        let (_, _, bgra) = shape_to_bgra(SHAPE_MONOCHROME, 8, 2, 1, &mono_pixel(1, 0)).unwrap();
        assert_eq!(&bgra[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn monochrome_and0_xor0_is_opaque_black() {
        let (_, _, bgra) = shape_to_bgra(SHAPE_MONOCHROME, 8, 2, 1, &mono_pixel(0, 0)).unwrap();
        assert_eq!(&bgra[0..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn monochrome_and0_xor1_is_opaque_white() {
        let (_, _, bgra) = shape_to_bgra(SHAPE_MONOCHROME, 8, 2, 1, &mono_pixel(0, 1)).unwrap();
        assert_eq!(&bgra[0..4], &[255, 255, 255, 255]);
    }

    #[test]
    fn monochrome_and1_xor1_is_invert_approximation() {
        // Invert cannot be expressed in a static sprite; pinned choice:
        // opaque white (documented at the top of this module).
        let (_, _, bgra) = shape_to_bgra(SHAPE_MONOCHROME, 8, 2, 1, &mono_pixel(1, 1)).unwrap();
        assert_eq!(&bgra[0..4], &[255, 255, 255, 255]);
    }

    #[test]
    fn monochrome_shape_splits_masks() {
        // 8x2 shape: AND row all zero (visible), XOR row 0b1000_0000.
        let mut shape = vec![0u8; 4];
        shape[2] = 0b1000_0000;
        let (w, h, bgra) = shape_to_bgra(SHAPE_MONOCHROME, 8, 4, 1, &shape).unwrap();
        // Height in the shape includes both masks; the bitmap is half as tall.
        assert_eq!((w, h), (8, 2));
        assert_eq!(&bgra[0..4], &[255, 255, 255, 255]);
        assert_eq!(&bgra[4..8], &[0, 0, 0, 255]);
    }

    #[test]
    fn monochrome_odd_height_is_none() {
        assert!(shape_to_bgra(SHAPE_MONOCHROME, 8, 3, 1, &[0u8; 3]).is_none());
    }

    #[test]
    fn hotspot_is_carried_through() {
        let shape = vec![10, 20, 30, 255, 1, 2, 3, 255];
        let bmp = shape_to_bitmap(SHAPE_COLOR, 2, 1, 8, &shape, 1, 0).unwrap();
        assert_eq!((bmp.width, bmp.height, bmp.hot_x, bmp.hot_y), (2, 1, 1, 0));
        assert_eq!(bmp.bgra, shape);
    }

    #[test]
    fn hotspot_is_carried_through_monochrome_halved_height() {
        let shape = vec![0u8; 4];
        let bmp = shape_to_bitmap(SHAPE_MONOCHROME, 8, 4, 1, &shape, 3, 1).unwrap();
        assert_eq!((bmp.width, bmp.height, bmp.hot_x, bmp.hot_y), (8, 2, 3, 1));
    }

    #[test]
    fn empty_shape_is_none() {
        assert!(shape_to_bgra(SHAPE_COLOR, 4, 4, 16, &[]).is_none());
        assert!(shape_to_bgra(99, 4, 4, 16, &[0u8; 64]).is_none());
        assert!(shape_to_bgra(0, 4, 4, 16, &[0u8; 64]).is_none());
    }
}
