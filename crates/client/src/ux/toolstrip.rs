//! Placement tools above the screen. The headset client and the SteamVR
//! scene both draw this strip.

use super::icons::{self, Icon, ToolGlyph};
use super::m3;
use super::paint::Painter;

#[cfg(test)]
pub const TOOLS_REST: m3::Rgb = m3::SURFACE_CONTAINER_HIGH;
/// Active indicator behind a tool icon, M3 navigation style.
pub const INDICATOR_DP: (f32, f32) = (56.0, 32.0);

/// The tool being held, the one under the ray, and whether the trigger is down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Tools {
    pub active: Option<ToolGlyph>,
    pub hovered: Option<ToolGlyph>,
    pub pressed: bool,
}

impl Tools {
    pub fn colors_in(&self, tool: ToolGlyph, pal: m3::Palette) -> (m3::Rgb, m3::Rgb) {
        let hovered = self.hovered == Some(tool);
        pal.item_colors_pressed(self.active == Some(tool), hovered, hovered && self.pressed, pal.surface_container_high)
    }
}

/// Top-left of the indicator of tool `index`, dp in the tools surface.
pub fn indicator_origin(index: usize, surface_w: f32) -> (f32, f32) {
    let cell = surface_w / ToolGlyph::ALL.len() as f32;
    (cell * (index as f32 + 0.5) - INDICATOR_DP.0 * 0.5, 12.0)
}

pub fn render(p: &mut Painter, tools: Tools) {
    let pal = p.palette;
    let (w, h) = (p.width(), p.height());
    p.round_rect(2.0, 2.0, (w - 4.0).max(0.0), (h - 4.0).max(0.0), m3::SHAPE_XL, pal.surface_container_high, 1.0);
    let cell = w / ToolGlyph::ALL.len() as f32;
    for (index, tool) in ToolGlyph::ALL.iter().enumerate() {
        let (indicator, content) = tools.colors_in(*tool, pal);
        let engaged = tools.active == Some(*tool) || tools.hovered == Some(*tool);
        let (ix, iy) = indicator_origin(index, w);
        if engaged {
            p.round_rect(ix, iy, INDICATOR_DP.0, INDICATOR_DP.1, INDICATOR_DP.1 * 0.5, indicator, 1.0);
        }
        let cx = cell * (index as f32 + 0.5);
        let icon_rgb = if engaged { content } else { pal.on_surface_variant };
        icons::draw(p, Icon::Tool(*tool), cx - 12.0, iy + 4.0, 24.0, icon_rgb);
        let label_rgb = if engaged { pal.on_surface } else { pal.on_surface_variant };
        p.text_center(cx, iy + INDICATOR_DP.1 + 16.0, m3::LABEL_MEDIUM, tool.label(), label_rgb);
    }
}

/// Subtle, mostly-transparent grabber pill resting above the top edge of the
/// desktop to signal that pointing here reveals the movement strip.
pub fn render_hint(p: &mut Painter, alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.01 {
        return;
    }
    let pal = p.palette;
    let (w, h) = (p.width(), p.height());
    let (pill_w, pill_h) = (108.0_f32.min(w - 8.0).max(24.0), 14.0);
    let cy = (h - 18.0).max(pill_h * 0.5 + 2.0);
    let px = (w - pill_w) * 0.5;
    let py = cy - pill_h * 0.5;
    let bg_alpha = if pal == m3::LIGHT { 0.36 } else { 0.28 } * a;
    p.round_rect(px, py, pill_w, pill_h, pill_h * 0.5, pal.surface_container_high, bg_alpha);
    p.outline_alpha(px, py, pill_w, pill_h, pill_h * 0.5, 1.0, pal.primary, 0.24 * a);
    let (bar_w, bar_h) = (52.0_f32.min(pill_w - 20.0).max(16.0), 4.0);
    let grip = m3::mix(pal.on_surface, pal.primary, 0.50);
    p.round_rect((w - bar_w) * 0.5, cy - bar_h * 0.5, bar_w, bar_h, bar_h * 0.5, grip, 0.48 * a);
}
