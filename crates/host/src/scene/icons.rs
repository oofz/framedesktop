//! Status badge raster (shared Material 3 pill) and movement tool codes.
use crate::scene_panel::{PanelVertex, Tool};

pub(super) fn stats_rgba(text: &str, light_mode: bool) -> Vec<u8> {
    crate::scene_widgets::stats_badge_rgba(text, light_mode)
}

pub(super) fn tool_code(tool: &Tool) -> usize {
    match tool {
        Tool::Distance => 0,
        Tool::Move => 1,
        Tool::Height => 2,
        Tool::Pan => 3,
        Tool::Reset => 4,
    }
}

/// Badge under the desktop, clear of the panel. `+Y` is up, so this sits below the bottom edge.
pub(super) fn stats_quad(panel_h: f32, distance_m: f32) -> [PanelVertex; 4] {
    let w = 1.15_f32;
    let h = w * (64.0 / 512.0);
    let gap = 0.06_f32;
    let (_, bar_h) = crate::scene_panel::bar_size_m(distance_m);
    let y = crate::scene_panel::bar_center_y(panel_h, bar_h) - bar_h * 0.5 - gap - h * 0.5;
    let z = crate::scene_panel::MENU_FRONT_M;
    [
        PanelVertex { pos: [-w * 0.5, y - h * 0.5, z], uv: [0.0, 1.0] },
        PanelVertex { pos: [-w * 0.5, y + h * 0.5, z], uv: [0.0, 0.0] },
        PanelVertex { pos: [w * 0.5, y - h * 0.5, z], uv: [1.0, 1.0] },
        PanelVertex { pos: [w * 0.5, y + h * 0.5, z], uv: [1.0, 0.0] },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_badge_sits_under_the_panel() {
        let quad = stats_quad(1.0, 2.0);
        assert!(quad.iter().all(|vertex| vertex.pos[1] < 0.0));
        let dark = stats_rgba("90 FPS", false);
        let light = stats_rgba("90 FPS", true);
        assert_eq!(dark.len(), 512 * 64 * 4);
        assert_eq!(dark[3], 0, "pill corner stays transparent");
        assert_ne!(dark, light, "light mode changes badge palette");
    }
}
