//! SteamVR rasters of every in-headset Material 3 surface: menu bar,
//! placement tools, settings & themes sheet, on-screen keyboard, and
//! status badge. The drawing code is the client's shared `ux` layer.

#![allow(dead_code)]

#[path = "../../client/src/ux/canvas.rs"]
pub(crate) mod canvas;
#[path = "../../client/src/ux/m3.rs"]
pub(crate) mod m3;
#[path = "../../client/src/ux/paint.rs"]
pub(crate) mod paint;
#[path = "../../client/src/ux/icons.rs"]
pub(crate) mod icons;
#[path = "../../client/src/ux/widgets.rs"]
pub(crate) mod widgets;
#[path = "../../client/src/ux/toolstrip.rs"]
pub(crate) mod toolstrip;
#[path = "../../client/src/ux/barstrip.rs"]
pub(crate) mod barstrip;
#[path = "../../client/src/ux/sheet_ui.rs"]
pub(crate) mod sheet_ui;
#[path = "../../client/src/ux/kblayout.rs"]
pub(crate) mod kblayout;
#[path = "../../client/src/ux/kbstate.rs"]
pub(crate) mod kbstate;
#[path = "../../client/src/ux/kbinput.rs"]
pub(crate) mod kbinput;
#[path = "../../client/src/ux/keyboard.rs"]
pub(crate) mod keyboard;

use canvas::Canvas;
use icons::ToolGlyph;
use m3::PX_PER_DP;
use paint::{Painter, Region};

pub use barstrip::{cell_width, label_width_dp, LABEL_PAD};

/// Headset bar height, dp. The width grows with the longest label.
pub const BAR_H_DP: f32 = 64.0;
/// Narrowest button, dp. Matches the headset bar's six-way split of 480.
pub const BAR_MIN_CELL_DP: f32 = 80.0;
pub const TOOLS_DP: (f32, f32) = (440.0, 80.0);

pub fn bar_px(labels: &[&str]) -> (u32, u32) {
    let widths: Vec<f32> = labels.iter().copied().map(label_width_dp).collect();
    let cell = cell_width(&widths, LABEL_PAD, BAR_MIN_CELL_DP);
    let w = cell * labels.len().max(1) as f32;
    ((w * PX_PER_DP).ceil().max(1.0) as u32, (BAR_H_DP * PX_PER_DP).ceil().max(1.0) as u32)
}

/// Bar size in dp after the texture is rounded up to whole pixels.
pub fn bar_dp_for(labels: &[&str]) -> (f32, f32) {
    let (px_w, px_h) = bar_px(labels);
    (px_w as f32 / PX_PER_DP, px_h as f32 / PX_PER_DP)
}

pub fn tools_px() -> (u32, u32) {
    ((TOOLS_DP.0 * PX_PER_DP).round().max(1.0) as u32, (TOOLS_DP.1 * PX_PER_DP).round().max(1.0) as u32)
}

pub fn bar_rgba(labels: &[&str], accent: Option<usize>, hot: Option<usize>, light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let (w, h) = bar_px(labels);
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
    canvas.clear(pal.surface, 0);
    let mut painter = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, PX_PER_DP, pal);
    let entries: Vec<barstrip::Entry> = labels
        .iter()
        .enumerate()
        .map(|(index, title)| barstrip::Entry { title, detail: "", accent: accent == Some(index) })
        .collect();
    barstrip::render(&mut painter, &entries, hot, None, false);
    px
}

pub fn bar_hint_rgba(labels: &[&str], light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let (w, h) = bar_px(labels);
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
    canvas.clear(pal.surface, 0);
    let mut painter = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, PX_PER_DP, pal);
    barstrip::render_hint(&mut painter, 1.0);
    px
}

/// `active` and `hovered` are tool indexes. A held tool hides hover.
pub fn tools_rgba(active: Option<usize>, hovered: Option<usize>, pressed: bool, light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let (w, h) = tools_px();
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
    canvas.clear(pal.surface, 0);
    let mut painter = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, PX_PER_DP, pal);
    let glyph = |index: Option<usize>| index.and_then(|i| ToolGlyph::ALL.get(i).copied());
    let active = glyph(active);
    let hovered = glyph(hovered).filter(|_| active.is_none());
    toolstrip::render(
        &mut painter,
        toolstrip::Tools { active, hovered, pressed: hovered.is_some() && pressed },
    );
    px
}

pub fn tools_hint_rgba(light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let (w, h) = tools_px();
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
    canvas.clear(pal.surface, 0);
    let mut painter = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, PX_PER_DP, pal);
    toolstrip::render_hint(&mut painter, 1.0);
    px
}

pub fn sheet_rgba(w: u32, h: u32, view: &sheet_ui::SheetView<'_>, light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
    canvas.clear(pal.surface, 0);
    let mut painter = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, PX_PER_DP, pal);
    sheet_ui::render_sheet(&mut painter, view);
    px
}

pub fn themes_rgba(w: u32, h: u32, view: &sheet_ui::ThemesView<'_>, light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
    canvas.clear(pal.surface, 0);
    let mut painter = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, PX_PER_DP, pal);
    sheet_ui::render_themes(&mut painter, view);
    px
}

pub fn keyboard_rgba(w: u32, h: u32, scale: f32, view: &keyboard::KeyboardView, light_mode: bool) -> Vec<u8> {
    let pal = m3::palette(light_mode);
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let mut canvas = Canvas::new(&mut px, w as usize, h as usize);
    canvas.clear(pal.surface, 0);
    let mut painter = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: w as i32, h: h as i32 }, scale, pal);
    keyboard::render(&mut painter, view);
    px
}

/// Material 3 rounded pill for the frame-rate badge under the screen.
pub fn stats_badge_rgba(text: &str, light_mode: bool) -> Vec<u8> {
    const W: usize = 512;
    const H: usize = 64;
    let pal = m3::palette(light_mode);
    let mut px = vec![0u8; W * H * 4];
    let mut canvas = Canvas::new(&mut px, W, H);
    canvas.clear(pal.surface_container, 0);
    let mut p = Painter::with_palette(&mut canvas, Region { x: 0, y: 0, w: W as i32, h: H as i32 }, PX_PER_DP, pal);
    let (w, h) = (p.width(), p.height());
    let radius = ((h - 4.0) * 0.5).max(1.0);
    p.round_rect(2.0, 2.0, (w - 4.0).max(0.0), (h - 4.0).max(0.0), radius, pal.surface_container, 1.0);
    p.outline(2.0, 2.0, (w - 4.0).max(0.0), (h - 4.0).max(0.0), radius, 1.0, pal.outline_variant);
    let fit = p.fit(m3::LABEL_LARGE, text, (w - 28.0).max(1.0));
    p.text_center(w * 0.5, h * 0.5, m3::LABEL_LARGE, &fit, pal.on_surface);
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_hints_are_centered_and_mostly_transparent() {
        let labels = ["Recenter", "Settings", "Keyboard", "Exit SteamVR"];
        let (bw, bh) = bar_px(&labels);
        let dark_bar = bar_hint_rgba(&labels, false);
        let light_bar = bar_hint_rgba(&labels, true);
        assert_eq!(dark_bar.len(), (bw * bh * 4) as usize);
        assert_eq!(dark_bar[3], 0, "bar hint corner stays transparent");
        let bar_center = ((18.0 * PX_PER_DP) as usize * bw as usize + (bw as usize / 2)) * 4 + 3;
        assert!(dark_bar[bar_center] > 40 && dark_bar[bar_center] < 190, "subtle bar hint alpha={}", dark_bar[bar_center]);
        assert_ne!(dark_bar, light_bar, "light mode switches hint palette");

        let (tw, th) = tools_px();
        let tools = tools_hint_rgba(false);
        assert_eq!(tools.len(), (tw * th * 4) as usize);
        assert_eq!(tools[3], 0, "tools hint corner stays transparent");
        let tools_center = (((TOOLS_DP.1 - 18.0) * PX_PER_DP) as usize * tw as usize + (tw as usize / 2)) * 4 + 3;
        assert!(tools[tools_center] > 40 && tools[tools_center] < 190, "subtle tools hint alpha={}", tools[tools_center]);
    }
}
