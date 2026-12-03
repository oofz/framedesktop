//! First screens on the headset: the PC list, the pairing code, and the
//! rejoin screen shown while the last PC is reconnected.

use super::icons::{self, Icon};
use super::m3;
use super::paint::Painter;
use super::widgets;

/// Picker phase that shows only the status line while rejoining the last PC.
pub const PICKER_AUTO_JOIN: u8 = 3;
pub const PICKER_ROWS: usize = 3;
pub const ROW_DP: f32 = 64.0;
pub const CODE_DIGITS: usize = 6;
pub const CELL_DP: (f32, f32) = (56.0, 72.0);
const CELL_GAP: f32 = 12.0;
const MARGIN: f32 = 24.0;
pub const ICON_DP: f32 = 56.0;
const TITLE_Y: f32 = 112.0;
const STATUS_Y: f32 = 142.0;
pub const LIST_TOP: f32 = 172.0;
pub const CELLS_TOP: f32 = 176.0;

const CARD: m3::Rgb = m3::SURFACE_CONTAINER;
pub const ROW_REST: m3::Rgb = m3::SURFACE_CONTAINER_HIGH;

/// What the picker shows this frame.
pub struct PickerView<'a> {
    pub names: &'a [String],
    pub selected: usize,
    pub phase: u8,
    pub digits: &'a str,
    pub digit: u8,
    pub status: &'a str,
    /// Seconds, turns the progress indicator.
    pub spin: f32,
    pub light_mode: bool,
}

/// The picker only receives a status line, so a failure is recognised by
/// the two messages the pairing path shows for one.
pub fn status_is_error(status: &str) -> bool {
    status.starts_with("Code was not accepted") || status.starts_with("Could not")
}

/// First listed row when `selected` must stay in view.
pub fn first_visible(count: usize, selected: usize) -> usize {
    if count <= PICKER_ROWS { 0 } else { selected.saturating_sub(1).min(count - PICKER_ROWS) }
}

pub fn code_cell_x(index: usize, surface_w: f32) -> f32 {
    let total = CODE_DIGITS as f32 * CELL_DP.0 + (CODE_DIGITS as f32 - 1.0) * CELL_GAP;
    (surface_w - total) * 0.5 + index as f32 * (CELL_DP.0 + CELL_GAP)
}

pub fn render(p: &mut Painter, view: &PickerView) {
    let pal = p.palette;
    let (w, h) = (p.width(), p.height());
    p.round_rect(0.0, 0.0, w, h, m3::SHAPE_XL, pal.surface_container, 1.0);
    let (ix, iy) = p.px((w - ICON_DP) * 0.5, MARGIN);
    let size = ICON_DP * p.scale;
    super::brand::draw_icon(p.canvas, ix, iy, size);
    p.text_center(w * 0.5, TITLE_Y, m3::HEADLINE_SMALL, "Frame Desktop", pal.on_surface);
    let status_rgb = if status_is_error(view.status) { pal.error } else { pal.on_surface_variant };
    let status = p.fit(m3::BODY_MEDIUM, view.status, w - MARGIN * 2.0);
    p.text_center(w * 0.5, STATUS_Y, m3::BODY_MEDIUM, &status, status_rgb);
    match view.phase {
        0 => list(p, view),
        PICKER_AUTO_JOIN => {
            widgets::progress_ring(p, w * 0.5, 252.0, 24.0, view.spin);
            p.text_center(w * 0.5, 336.0, m3::BODY_MEDIUM, "B or Menu shows the PC list.", pal.on_surface_variant);
        }
        phase => {
            let active = (phase == 1).then_some(view.digits.chars().count());
            code_cells(p, view.digits, view.digit, active);
            if phase == 1 {
                let hint = "Stick changes a digit. Trigger confirms it.";
                p.text_center(w * 0.5, CELLS_TOP + CELL_DP.1 + 56.0, m3::BODY_MEDIUM, hint, pal.on_surface_variant);
            } else {
                widgets::progress_ring(p, w * 0.5, CELLS_TOP + CELL_DP.1 + 64.0, 18.0, view.spin);
            }
        }
    }
}

fn list(p: &mut Painter, view: &PickerView) {
    let pal = p.palette;
    let w = p.width();
    if view.names.is_empty() {
        widgets::progress_ring(p, w * 0.5, 248.0, 24.0, view.spin);
        p.text_center(w * 0.5, 318.0, m3::BODY_LARGE, "Open Frame Desktop on the PC", pal.on_surface);
        return;
    }
    let start = first_visible(view.names.len(), view.selected);
    let shown: Vec<(usize, &String)> = view.names.iter().enumerate().skip(start).take(PICKER_ROWS).collect();
    let row_w = w - MARGIN * 2.0;
    for (at, (index, name)) in shown.iter().enumerate() {
        let y = LIST_TOP + at as f32 * ROW_DP;
        let hot = *index == view.selected;
        let (fill, content) = pal.item_colors(hot, false, pal.surface_container_high);
        widgets::list_row(p, MARGIN, y, row_w, ROW_DP, at == 0, at + 1 == shown.len(), fill);
        let cy = y + ROW_DP * 0.5;
        let muted = if hot { content } else { pal.on_surface_variant };
        icons::draw(p, Icon::Computer, MARGIN + 16.0, cy - 12.0, 24.0, muted);
        let name = p.fit(m3::BODY_LARGE, name, row_w - 112.0);
        p.text_mid(MARGIN + 56.0, cy, m3::BODY_LARGE, &name, content);
        if hot {
            icons::draw(p, Icon::ChevronRight, MARGIN + row_w - 40.0, cy - 12.0, 24.0, content);
        }
    }
    let below = LIST_TOP + shown.len() as f32 * ROW_DP + 32.0;
    p.text_center(w * 0.5, below, m3::BODY_MEDIUM, "Stick moves. Trigger connects.", pal.on_surface_variant);
}

/// Six code cells. Entered digits sit in plain cells; the digit being
/// chosen sits in the outlined cell in the primary color, with arrows
/// for the stick.
fn code_cells(p: &mut Painter, digits: &str, digit: u8, active: Option<usize>) {
    let pal = p.palette;
    let w = p.width();
    let entered: Vec<char> = digits.chars().collect();
    let (cw, ch) = CELL_DP;
    for index in 0..CODE_DIGITS {
        let x = code_cell_x(index, w);
        let y = CELLS_TOP;
        let here = active == Some(index);
        let fill = if here || index < entered.len() { pal.surface_container_highest } else { pal.surface_container_high };
        p.round_rect(x, y, cw, ch, m3::SHAPE_M, fill, 1.0);
        if here {
            p.outline(x, y, cw, ch, m3::SHAPE_M, 2.0, pal.primary);
            let cx = x + cw * 0.5;
            p.triangle((cx - 6.0, y - 6.0), (cx + 6.0, y - 6.0), (cx, y - 13.0), pal.primary);
            p.triangle((cx - 6.0, y + ch + 6.0), (cx + 6.0, y + ch + 6.0), (cx, y + ch + 13.0), pal.primary);
        }
        let glyph = if here { Some(char::from(b'0' + digit % 10)) } else { entered.get(index).copied() };
        if let Some(glyph) = glyph {
            let rgb = if here { pal.primary } else { pal.on_surface };
            p.text_center(x + cw * 0.5, y + ch * 0.5, m3::DISPLAY_SMALL, &glyph.to_string(), rgb);
        }
    }
}
