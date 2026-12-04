//! CPU-generated test card, placeholder notice card, and 5x7 bitmap stamper.

/// 3440x1440 divided by 5, so the card keeps the desktop aspect on the quad.
pub const PLACEHOLDER_W: u32 = 688;
pub const PLACEHOLDER_H: u32 = 288;

pub fn test_card(width: u32, height: u32) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let mut rgba = vec![255u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let o = (y * width + x) * 4;
            let band = (x * 8 / width).min(7);
            let colors = [
                [255, 255, 255],
                [255, 255, 0],
                [0, 255, 255],
                [0, 255, 0],
                [255, 0, 255],
                [255, 0, 0],
                [0, 0, 255],
                [0, 0, 0],
            ];
            if y < height / 8 {
                rgba[o] = colors[band][0];
                rgba[o + 1] = colors[band][1];
                rgba[o + 2] = colors[band][2];
            } else if x % 16 == 0 || y % 16 == 0 {
                rgba[o] = 0;
                rgba[o + 1] = 0;
                rgba[o + 2] = 0;
            } else if (x / 32 + y / 32) % 2 == 0 && y > height / 2 {
                rgba[o] = 20;
                rgba[o + 1] = 20;
                rgba[o + 2] = 20;
            }
        }
    }
    stamp(&mut rgba, width, height, width / 10, height / 3, "FRAME DESKTOP", [0, 0, 0]);
    rgba
}

/// Shown on the quad until the first decoded picture, so a visible panel and missing video look different.
pub fn placeholder_image() -> Vec<u8> {
    placeholder_with(crate::decodefault::fault_lines(crate::decodefault::DECODER_OK))
}

/// Headline and supporting lines, drawn by `ux::notice`.
pub fn placeholder_with(lines: &[&str]) -> Vec<u8> {
    crate::ux::notice::render(PLACEHOLDER_W as usize, PLACEHOLDER_H as usize, lines)
}

/// Draw 5x7 bitmap text scaled 4x. Used by the test card.
fn stamp(rgba: &mut [u8], width: usize, height: usize, x0: usize, y0: usize, text: &str, color: [u8; 3]) {
    stamp_scaled(rgba, width, height, x0, y0, text, color, 4);
}

/// Draw 5x7 bitmap text at an arbitrary integer scale.
fn stamp_scaled(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    x0: usize,
    y0: usize,
    text: &str,
    color: [u8; 3],
    scale: usize,
) {
    let scale = scale.max(1);
    for (i, ch) in text.chars().enumerate() {
        let glyph = glyph(ch);
        for row in 0..7 {
            for col in 0..5 {
                if glyph[row] & (1 << (4 - col)) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let x = x0 + i * (7 * scale) + col * scale + sx;
                        let y = y0 + row * scale + sy;
                        if x < width && y < height {
                            let o = (y * width + x) * 4;
                            rgba[o..o + 3].copy_from_slice(&color);
                            rgba[o + 3] = 255;
                        }
                    }
                }
            }
        }
    }
}

fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b11100, 0b10010, 0b10001, 0b10001, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10001, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b01110, 0b10000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110],
        '6' => [0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01110, 0b00001, 0b00001, 0b01110],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        ':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_card_draws_color_bars_and_fits_requested_size() {
        let img = test_card(64, 32);
        assert_eq!(img.len(), 64 * 32 * 4);
        // Band 0 (top-left) is white; band 7 (top-right) is black.
        assert_eq!(&img[0..4], &[255, 255, 255, 255]);
        let right = (63) * 4;
        assert_eq!(&img[right..right + 4], &[0, 0, 0, 255]);
    }

    #[test]
    fn stamp_scaled_paints_and_clips_at_image_bounds() {
        let mut buf = vec![0u8; 8 * 8 * 4];
        stamp_scaled(&mut buf, 8, 8, 1, 1, "I", [12, 34, 56], 1);
        // Top row of 'I' is all 5 bits set at y=1, x=1..=5.
        let o = (1 * 8 + 1) * 4;
        assert_eq!(&buf[o..o + 4], &[12, 34, 56, 255]);
        // Clipping past the edge must not panic.
        stamp_scaled(&mut buf, 8, 8, 6, 6, "ZZ", [1, 2, 3], 2);
    }

    #[test]
    fn placeholder_image_matches_placeholder_dimensions() {
        let img = placeholder_image();
        assert_eq!(img.len(), (PLACEHOLDER_W * PLACEHOLDER_H * 4) as usize);
    }
}
