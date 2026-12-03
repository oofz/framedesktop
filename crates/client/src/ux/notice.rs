//! Full-panel notices shown on the screen quad: no video yet, decoder
//! faults. The first line is the headline, the rest supporting text.

use super::canvas::Canvas;
use super::m3;
use super::paint::{Painter, Region};

/// Notice height in dp; the width follows the texture aspect.
const NOTICE_DP_H: f32 = 180.0;

pub fn render(width: usize, height: usize, lines: &[&str]) -> Vec<u8> {
    render_themed(width, height, lines, false)
}

pub fn render_themed(width: usize, height: usize, lines: &[&str], light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let mut px = vec![0u8; width * height * 4];
    let mut canvas = Canvas::new(&mut px, width, height);
    canvas.clear(pal.surface, 255);
    let scale = height as f32 / NOTICE_DP_H;
    let region = Region { x: 0, y: 0, w: width as i32, h: height as i32 };
    let mut p = Painter::with_palette(&mut canvas, region, scale, pal);
    let w = p.width();
    let body = lines.len().saturating_sub(1) as f32;
    let block = 28.0 + 16.0 + 36.0 + body * 24.0;
    let top = (NOTICE_DP_H - block) * 0.5;
    let mark = 28.0;
    let (ix, iy) = p.px((w - mark) * 0.5, top);
    super::brand::draw_icon(p.canvas, ix, iy, mark * scale);
    let mut y = top + mark + 16.0 + 18.0;
    if let Some(headline) = lines.first() {
        p.text_center(w * 0.5, y, m3::HEADLINE_SMALL, headline, pal.on_surface);
    }
    y += 30.0;
    for line in lines.iter().skip(1) {
        let fit = p.fit(m3::BODY_LARGE, line, w - 32.0);
        p.text_center(w * 0.5, y, m3::BODY_LARGE, &fit, pal.on_surface_variant);
        y += 24.0;
    }
    px
}
