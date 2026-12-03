//! Menu bar shared by the headset client and the SteamVR scene.
//! Every label uses one type size. Each button keeps the same horizontal
//! pad, and the row grows so the longest label still fits inside it.

use super::m3;
use super::paint::Painter;

/// Space from a bar button's side to its label, in dp. Both modes use this.
pub const LABEL_PAD: f32 = 6.0;
const BAR_REST: m3::Rgb = m3::SURFACE_CONTAINER_HIGH;

pub struct Entry<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    pub accent: bool,
}

/// Width of one equal bar button. `pad` is the inset on each side.
pub fn cell_width(label_widths: &[f32], pad: f32, min_cell: f32) -> f32 {
    let pad = if pad.is_finite() { pad.max(0.0) } else { 0.0 };
    let min_cell = if min_cell.is_finite() { min_cell.max(0.0) } else { 0.0 };
    let need = label_widths.iter().copied().fold(0.0_f32, |widest, width| {
        let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
        widest.max(width + pad * 2.0)
    });
    need.max(min_cell)
}

/// Label advance in dp at the bar's type size.
pub fn label_width_dp(text: &str) -> f32 {
    crate::font::medium().width_f(text, m3::LABEL_LARGE.sp)
}

pub fn render(p: &mut Painter, items: &[Entry<'_>], hot: Option<usize>, selected: Option<usize>, pressed: bool) {
    let pal = p.palette;
    let rest = pal.surface_container_high;
    let (w, h) = (p.width(), p.height());
    let count = items.len().max(1);
    p.round_rect(2.0, 2.0, (w - 4.0).max(0.0), (h - 4.0).max(0.0), ((h - 4.0).max(0.0)) * 0.5, rest, 1.0);
    let item_w = w / count as f32;
    for (index, item) in items.iter().enumerate() {
        let x = index as f32 * item_w;
        let is_selected = selected == Some(index);
        let hovered = hot == Some(index);
        let (pill, content) = pal.item_colors_pressed(is_selected, hovered, hovered && pressed, rest);
        if is_selected || hovered {
            p.round_rect(x + 4.0, 8.0, (item_w - 8.0).max(0.0), (h - 16.0).max(0.0), ((h - 16.0).max(0.0)) * 0.5, pill, 1.0);
        }
        let color = if item.accent && !is_selected { pal.primary } else { content };
        let cx = x + item_w * 0.5;
        let title = p.fit(m3::LABEL_LARGE, item.title, (item_w - LABEL_PAD * 2.0).max(0.0));
        if item.detail.is_empty() {
            p.text_center(cx, h * 0.5, m3::LABEL_LARGE, &title, color);
        } else {
            p.text_center(cx, h * 0.5 - 8.0, m3::LABEL_LARGE, &title, color);
            let accent = if is_selected { content } else { pal.primary };
            p.text_center(cx, h * 0.5 + 10.0, m3::LABEL_MEDIUM, item.detail, accent);
        }
    }
}
