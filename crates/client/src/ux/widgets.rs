//! Material 3 components drawn in dp: list rows grouped into cards,
//! section headers, sliders with a value indicator, segmented buttons,
//! tonal buttons, and the degree-aware value label.

use super::canvas::Rgb;
use super::icons::{self, Icon};
use super::m3::{self, TypeStyle};
use super::paint::Painter;

/// Outer corners of a grouped list card and the corners between its rows.
pub const CARD_RADIUS: f32 = 16.0;
pub const INNER_RADIUS: f32 = 4.0;
/// Space between rows of one card.
pub const ROW_GAP: f32 = 2.0;

/// One row container inside a grouped card. The first and last rows of
/// the card carry its outer radius.
pub fn list_row(p: &mut Painter, x: f32, y: f32, w: f32, h: f32, first: bool, last: bool, rgb: Rgb) {
    let top = if first { CARD_RADIUS } else { INNER_RADIUS };
    let bottom = if last { CARD_RADIUS } else { INNER_RADIUS };
    let inset_top = if first { 0.0 } else { ROW_GAP * 0.5 };
    let inset_bottom = if last { 0.0 } else { ROW_GAP * 0.5 };
    p.round_rect4(x, y + inset_top, w, h - inset_top - inset_bottom, [top, top, bottom, bottom], rgb);
}

/// Section title in the primary role, Android settings style.
pub fn section_header(p: &mut Painter, x: f32, baseline: f32, title: &str) {
    let color = p.palette.primary;
    p.text(x, baseline, m3::TITLE_SMALL, title, color);
}

/// Value text whose trailing `°` is drawn as a ring, because the panel
/// font only carries ASCII. Right-aligned at `right`. Returns its width.
pub fn value_label(p: &mut Painter, right: f32, center_y: f32, style: TypeStyle, text: &str, rgb: Rgb) -> f32 {
    let (body, degree) = match text.strip_suffix('°') {
        Some(body) => (body, true),
        None => (text, false),
    };
    let ring = style.sp * 0.17;
    let extra = if degree { ring * 2.0 + style.sp * 0.12 } else { 0.0 };
    let w = p.text_width(style, body) + extra;
    p.text_mid(right - w, center_y, style, body, rgb);
    if degree {
        let cap = p.baseline_for(center_y, style);
        let top = cap - style.sp * 0.70;
        p.ring(right - ring, top + ring, ring * 0.8, style.sp * 0.085, rgb);
    }
    w
}

pub fn value_width(p: &Painter, style: TypeStyle, text: &str) -> f32 {
    match text.strip_suffix('°') {
        Some(body) => p.text_width(style, body) + style.sp * 0.46,
        None => p.text_width(style, text),
    }
}

pub struct Slider {
    /// Position `0..=1`.
    pub t: f32,
    /// Discrete values; 0 or 1 means continuous.
    pub stops: usize,
    pub dragging: bool,
    /// The row behind is the stick selection.
    pub on_selected: bool,
}

pub const TRACK_H: f32 = 16.0;
const HANDLE_H: f32 = 36.0;
const HANDLE_GAP: f32 = 6.0;
const STOP_DOT: f32 = 4.0;

/// M3 switch dimensions in dp (matches Google Material 3 switch spec).
pub const SWITCH_W: f32 = 52.0;
pub const SWITCH_H: f32 = 32.0;

/// M3 toggle switch right-aligned at `right_x` and vertically centred on `cy`.
pub fn switch(p: &mut Painter, right_x: f32, cy: f32, on: bool, hovered: bool, pressed: bool) {
    let pal = p.palette;
    let x = right_x - SWITCH_W;
    let y = cy - SWITCH_H * 0.5;
    let radius = SWITCH_H * 0.5;
    let thumb_cx = if on { x + SWITCH_W - radius } else { x + radius };
    let thumb_d = if pressed { 28.0 } else if on { 24.0 } else { 16.0 };

    if hovered {
        let halo_rgb = if on { pal.primary } else { pal.on_surface };
        let alpha = if pressed { m3::PRESSED } else { m3::HOVER };
        p.circle_alpha(thumb_cx, cy, 20.0, halo_rgb, alpha);
    }
    if on {
        p.round_rect(x, y, SWITCH_W, SWITCH_H, radius, pal.primary, 1.0);
        p.circle(thumb_cx, cy, thumb_d * 0.5, pal.on_primary);
        icons::draw(p, Icon::Check, thumb_cx - 7.0, cy - 7.0, 14.0, pal.primary);
    } else {
        p.round_rect(x, y, SWITCH_W, SWITCH_H, radius, pal.surface_container_highest, 1.0);
        p.outline(x, y, SWITCH_W, SWITCH_H, radius, 2.0, pal.outline);
        p.circle(thumb_cx, cy, thumb_d * 0.5, pal.outline);
    }
}

/// M3 slider: a 16 dp track split by a narrow handle with a gap on each
/// side, rounded outer ends, and stop indicators.
pub fn slider(p: &mut Painter, x0: f32, x1: f32, cy: f32, s: &Slider) {
    let pal = p.palette;
    let t = if s.t.is_finite() { s.t.clamp(0.0, 1.0) } else { 0.0 };
    let handle_w = if s.dragging { 2.0 } else { 4.0 };
    let hx = x0 + t * (x1 - x0);
    let (active, inactive) = if s.on_selected {
        (pal.primary, m3::mix(pal.primary_container, pal.on_primary_container, 0.24))
    } else {
        (pal.primary, pal.secondary_container)
    };
    let top = cy - TRACK_H * 0.5;
    let left_end = hx - handle_w * 0.5 - HANDLE_GAP;
    if left_end - x0 > 0.5 {
        let outer = (TRACK_H * 0.5).min((left_end - x0) * 0.5);
        p.round_rect4(x0, top, left_end - x0, TRACK_H, [outer, 2.0, 2.0, outer], active);
    }
    let right_start = hx + handle_w * 0.5 + HANDLE_GAP;
    if x1 - right_start > 0.5 {
        let outer = (TRACK_H * 0.5).min((x1 - right_start) * 0.5);
        p.round_rect4(right_start, top, x1 - right_start, TRACK_H, [2.0, outer, outer, 2.0], inactive);
    }
    let inset = TRACK_H * 0.5;
    let stops: Vec<f32> = if s.stops > 1 {
        (0..s.stops).map(|i| i as f32 / (s.stops - 1) as f32).collect()
    } else {
        vec![1.0]
    };
    for stop in stops {
        let sx = x0 + inset + stop * (x1 - x0 - inset * 2.0);
        if (sx - hx).abs() < handle_w * 0.5 + HANDLE_GAP + STOP_DOT {
            continue;
        }
        let rgb = if sx < hx { pal.on_primary } else { pal.primary };
        p.circle(sx, cy, STOP_DOT * 0.5, rgb);
    }
    p.round_rect(hx - handle_w * 0.5, cy - HANDLE_H * 0.5, handle_w, HANDLE_H, handle_w * 0.5, pal.primary, 1.0);
}

/// Handle centre of a slider, for the value indicator.
pub fn slider_handle_x(x0: f32, x1: f32, t: f32) -> f32 {
    x0 + t.clamp(0.0, 1.0) * (x1 - x0)
}

/// Value indicator shown above the handle while it is dragged.
pub fn value_indicator(p: &mut Painter, cx: f32, bottom: f32, text: &str) {
    let pal = p.palette;
    let style = m3::LABEL_LARGE;
    let w = (value_width(p, style, text) + 24.0).max(48.0);
    let h = 44.0;
    let x = (cx - w * 0.5).clamp(4.0, p.width() - w - 4.0);
    p.round_rect(x, bottom - h, w, h, h * 0.5, pal.inverse_surface, 1.0);
    value_label(p, x + (w + value_width(p, style, text)) * 0.5, bottom - h * 0.5, style, text, pal.inverse_on_surface);
}

pub struct Segments<'s> {
    pub labels: &'s [&'s str],
    pub selected: usize,
    pub hovered: Option<usize>,
    pub pressed: bool,
    /// Index whose label carries a status dot.
    pub dot: Option<usize>,
}

pub const SEGMENT_H: f32 = 40.0;

/// M3 segmented button: outlined pill, dividers, the chosen segment in
/// the secondary container with a check mark.
pub fn segmented(p: &mut Painter, x: f32, cy: f32, w: f32, s: &Segments, rest: Rgb) {
    let pal = p.palette;
    let h = SEGMENT_H;
    let y = cy - h * 0.5;
    let r = h * 0.5;
    p.round_rect(x, y, w, h, r, pal.outline, 1.0);
    p.round_rect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, r - 1.0, rest, 1.0);
    let count = s.labels.len().max(1);
    let seg_w = w / count as f32;
    for (index, label) in s.labels.iter().enumerate() {
        let sx = x + index as f32 * seg_w;
        let on = index == s.selected;
        let hovered = s.hovered == Some(index);
        let base = if on { pal.secondary_container } else { rest };
        let content = if on { pal.on_secondary_container } else { pal.on_surface };
        let layer = match (hovered, s.pressed) {
            (true, true) => m3::PRESSED,
            (true, false) => m3::HOVER,
            _ => 0.0,
        };
        if on || layer > 0.0 {
            p.clip(sx, y, seg_w, h);
            p.round_rect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, r - 1.0, m3::mix(base, content, layer), 1.0);
            p.unclip();
        }
        if index > 0 {
            p.rect(sx - 0.5, y, 1.0, h, pal.outline);
        }
        let style = m3::LABEL_LARGE;
        let check = if on { 18.0 + 8.0 } else { 0.0 };
        let dot = if s.dot == Some(index) { 6.0 + 6.0 } else { 0.0 };
        let text_w = p.text_width(style, label);
        let start = sx + (seg_w - check - text_w - dot) * 0.5;
        if on {
            icons::draw(p, Icon::Check, start, cy - 9.0, 18.0, content);
        }
        p.text_mid(start + check, cy, style, label, content);
        if dot > 0.0 {
            p.circle(start + check + text_w + 9.0, cy, 3.0, if on { content } else { pal.primary });
        }
    }
}

/// Filled tonal button with an optional leading icon, centred on `cx`.
pub fn tonal_button(p: &mut Painter, cx: f32, cy: f32, icon: Option<Icon>, label: &str, fill: Rgb, content: Rgb) -> f32 {
    let style = m3::LABEL_LARGE;
    let icon_w = if icon.is_some() { 18.0 + 8.0 } else { 0.0 };
    let w = p.text_width(style, label) + icon_w + 48.0;
    let h = 40.0;
    let x = cx - w * 0.5;
    p.round_rect(x, cy - h * 0.5, w, h, h * 0.5, fill, 1.0);
    if let Some(icon) = icon {
        icons::draw(p, icon, x + 24.0, cy - 9.0, 18.0, content);
    }
    p.text_mid(x + 24.0 + icon_w, cy, style, label, content);
    w
}

/// Indeterminate circular progress, `phase` in seconds.
pub fn progress_ring(p: &mut Painter, cx: f32, cy: f32, r: f32, phase: f32) {
    use std::f32::consts::TAU;
    let pal = p.palette;
    p.ring(cx, cy, r, 4.0, pal.secondary_container);
    let start = (phase.fract() * TAU) - TAU * 0.25;
    let sweep = TAU * (0.20 + 0.25 * (1.0 + (phase * TAU * 0.5).sin()));
    p.arc(cx, cy, r, 4.0, start, sweep, pal.primary);
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::canvas::Canvas;
    use super::super::paint::Region;

    fn sample(px: &[u8], w: usize, x: f32, y: f32) -> Rgb {
        let o = (y.round() as usize * w + x.round() as usize) * 4;
        [px[o], px[o + 1], px[o + 2]]
    }

    #[test]
    fn switch_renders_distinct_on_and_off_states_in_dark_and_light() {
        for light in [false, true] {
            let pal = m3::palette(light);
            let (w, h) = (96usize, 64usize);
            let draw = |on: bool| {
                let mut px = vec![0u8; w * h * 4];
                let mut canvas = Canvas::new(&mut px, w, h);
                canvas.clear(pal.surface_container, 255);
                let mut p = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, 1.0, pal);
                switch(&mut p, 80.0, 32.0, on, false, false);
                px
            };
            let on_px = draw(true);
            let off_px = draw(false);
            // Left track interior is primary when on, outline thumb when off.
            assert_eq!(sample(&on_px, w, 40.0, 32.0), pal.primary);
            assert_eq!(sample(&off_px, w, 44.0, 32.0), pal.outline);
            // Right track interior is off-surface when off, on_primary thumb when on (away from check stroke).
            assert_eq!(sample(&off_px, w, 64.0, 32.0), pal.surface_container_highest);
            assert_eq!(sample(&on_px, w, 64.0, 23.0), pal.on_primary);
        }
    }
}
