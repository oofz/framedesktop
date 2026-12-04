//! Menu bar, movement tools strip, reveal band, and sliding settings sheet
//! geometry and ray hit testing in panel-local space.

use super::mesh::{add, cross, dot, lift_toward_viewer, panel_top, radius_for, scale, sub, surface_point, PanelMesh, PanelVertex};
use super::{BAR_GAP_M, COLUMNS, MENU_FRONT_M, REVEAL_BAND_M, TOOLS_GAP_M};

/// Bar width and height in metres at `distance_m`.
/// The width follows the headset bar, grown so Exit SteamVR fits.
pub fn bar_size_m(distance_m: f32) -> (f32, f32) {
    let distance = if distance_m.is_finite() { distance_m.max(0.1) } else { 1.0 };
    let (w_dp, h_dp) = crate::scene_menu::bar_dp_size();
    (w_dp * 0.001 * distance, h_dp * 0.001 * distance)
}

/// Movement strip size in metres at `distance_m`. Same dp as the headset tools.
pub fn tools_size_m(distance_m: f32) -> (f32, f32) {
    let distance = if distance_m.is_finite() { distance_m.max(0.1) } else { 1.0 };
    let (w_dp, h_dp) = crate::scene_widgets::TOOLS_DP;
    (w_dp * 0.001 * distance, h_dp * 0.001 * distance)
}

/// Panel-local Y of the bar centre. The bar hangs under the quad.
pub fn bar_center_y(panel_h: f32, bar_h: f32) -> f32 {
    -panel_top(panel_h) - BAR_GAP_M - bar_h * 0.5
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Distance,
    Move,
    Height,
    Pan,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolIcon {
    pub tool: Tool,
    pub center: [f32; 3],
    pub half_x: f32,
    pub half_y: f32,
}

/// One cell of the headset movement strip, centred above the panel.
pub fn tool_icons(_width_m: f32, height_m: f32, distance_m: f32) -> [ToolIcon; 5] {
    let (strip_w, strip_h) = tools_size_m(distance_m);
    let y = panel_top(height_m) + TOOLS_GAP_M + strip_h * 0.5;
    let cell = strip_w / 5.0;
    let tools = [Tool::Distance, Tool::Move, Tool::Height, Tool::Pan, Tool::Reset];
    let mut icons = [ToolIcon {
        tool: Tool::Distance,
        center: [0.0, y, MENU_FRONT_M],
        half_x: cell * 0.5,
        half_y: strip_h * 0.5,
    }; 5];
    let mid = (tools.len() as f32 - 1.0) * 0.5;
    for (index, tool) in tools.into_iter().enumerate() {
        let x = (index as f32 - mid) * cell;
        icons[index] = ToolIcon { tool, center: [x, y, MENU_FRONT_M], half_x: cell * 0.5, half_y: strip_h * 0.5 };
    }
    icons
}

/// The movement strip quad. UV origin is the top-left of the headset tools bitmap.
pub fn tools_quad(panel_h: f32, distance_m: f32) -> [PanelVertex; 4] {
    let (width, height) = tools_size_m(distance_m);
    let y = panel_top(panel_h) + TOOLS_GAP_M + height * 0.5;
    let z = MENU_FRONT_M;
    let (hw, hh) = (width * 0.5, height * 0.5);
    [
        PanelVertex { pos: [-hw, y - hh, z], uv: [0.0, 1.0] },
        PanelVertex { pos: [-hw, y + hh, z], uv: [0.0, 0.0] },
        PanelVertex { pos: [hw, y - hh, z], uv: [1.0, 1.0] },
        PanelVertex { pos: [hw, y + hh, z], uv: [1.0, 0.0] },
    ]
}

/// Slab above the panel, the centre third of the width, from the top edge up [`REVEAL_BAND_M`].
pub fn reveal_band_hit(origin: [f32; 3], dir: [f32; 3], width_m: f32, height_m: f32) -> bool {
    let Some((min, max)) = reveal_box(width_m, height_m) else {
        return false;
    };
    ray_hits_box(origin, dir, min, max)
}

pub fn tool_hit(origin: [f32; 3], dir: [f32; 3], width_m: f32, height_m: f32, distance_m: f32) -> Option<Tool> {
    let mut best: Option<(f32, Tool)> = None;
    for icon in tool_icons(width_m, height_m, distance_m) {
        if icon.half_x < 0.0 || icon.half_y < 0.0 {
            continue;
        }
        let Some((t, point)) = ray_z_plane(origin, dir, icon.center[2]) else {
            continue;
        };
        let dx = (point[0] - icon.center[0]).abs();
        let dy = (point[1] - icon.center[1]).abs();
        if dx <= icon.half_x + 1e-4 && dy <= icon.half_y + 1e-4 && best.map_or(true, |(bt, _)| t < bt) {
            best = Some((t, icon.tool));
        }
    }
    best.map(|(_, tool)| tool)
}

/// Menu sheet on the same cylinder as the desktop. `open_t = 0` sits entirely
/// above the panel. `open_t = 1` covers the top of the panel. Each vertex is
/// [`MENU_FRONT_M`] in front of the desktop surface, toward the viewer.
pub fn menu_sheet_mesh(panel_w: f32, panel_h: f32, curve: f32, open_t: f32, distance_m: f32) -> PanelMesh {
    let (menu_w, menu_h) = menu_sheet_size(panel_w, panel_h);
    let y_center = sheet_center_y(open_t, panel_h, menu_h, distance_m);
    let y_top = y_center + menu_h * 0.5;
    let y_bot = y_center - menu_h * 0.5;
    let panel_w = if panel_w.is_finite() { panel_w.abs().max(1e-4) } else { 1e-4 };
    let span = (menu_w / panel_w).clamp(0.0, 1.0);
    let u_left = 0.5 - span * 0.5;
    let radius = radius_for(curve);
    let mut vertices = Vec::with_capacity((COLUMNS + 1) * 2);
    for row in 0..2 {
        let v = row as f32;
        let y = y_top + (y_bot - y_top) * v;
        for col in 0..=COLUMNS {
            let along = col as f32 / COLUMNS as f32;
            let u = u_left + span * along;
            let pos = lift_toward_viewer(surface_point(u, y, panel_w, radius), radius, MENU_FRONT_M);
            vertices.push(PanelVertex { pos, uv: [along, v] });
        }
    }
    let stride = (COLUMNS + 1) as u32;
    let mut indices = Vec::with_capacity(COLUMNS * 6);
    for col in 0..COLUMNS as u32 {
        let top_left = col;
        let top_right = col + 1;
        let bottom_left = col + stride;
        let bottom_right = bottom_left + 1;
        indices.extend_from_slice(&[top_left, bottom_left, top_right, top_right, bottom_left, bottom_right]);
    }
    PanelMesh { vertices, indices }
}

/// Hit on the sliding menu. UV origin is the top-left of the menu bitmap.
/// The ray is in panel-local space. `curve` is the desktop cylinder.
pub fn menu_hit_uv(
    origin: [f32; 3],
    dir: [f32; 3],
    open_t: f32,
    width_m: f32,
    height_m: f32,
    curve: f32,
    distance_m: f32,
) -> Option<(f32, f32)> {
    let (menu_w, menu_h) = menu_sheet_size(width_m, height_m);
    if menu_w < 1e-4 || menu_h < 1e-4 {
        return None;
    }
    let y_center = sheet_center_y(open_t, height_m, menu_h, distance_m);
    let y_top = y_center + menu_h * 0.5;
    let y_bot = y_center - menu_h * 0.5;
    let panel_w = if width_m.is_finite() { width_m.abs().max(1e-4) } else { 1e-4 };
    let span = (menu_w / panel_w).min(1.0);
    let u_left = 0.5 - span * 0.5;
    let radius = radius_for(curve);
    let steps = if radius.is_none() { 1 } else { COLUMNS };
    let mut best: Option<(f32, f32, f32)> = None;
    for col in 0..steps {
        let a = u_left + span * col as f32 / steps as f32;
        let b = u_left + span * (col + 1) as f32 / steps as f32;
        let Some((t, s, y)) = hit_lifted_span(origin, dir, a, b, y_bot, y_top, panel_w, radius) else {
            continue;
        };
        if best.map_or(true, |(bt, _, _)| t < bt) {
            let along = (col as f32 + s) / steps as f32;
            let from_top = (y_top - y) / menu_h;
            best = Some((t, along, from_top));
        }
    }
    best.and_then(|(_, u, v)| {
        if !u.is_finite() || !v.is_finite() || !(-1e-4..=1.0 + 1e-4).contains(&u) || !(-1e-4..=1.0 + 1e-4).contains(&v) {
            None
        } else {
            Some((u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)))
        }
    })
}

fn reveal_box(width_m: f32, height_m: f32) -> Option<([f32; 3], [f32; 3])> {
    if !width_m.is_finite() || !height_m.is_finite() {
        return None;
    }
    let half_x = width_m.abs() / 6.0;
    let top = panel_top(height_m);
    Some(([-half_x, top, 0.0], [half_x, top + REVEAL_BAND_M, MENU_FRONT_M]))
}

fn menu_sheet_size(width_m: f32, height_m: f32) -> (f32, f32) {
    let aspect = crate::scene_menu::MENU_TEX_H as f32 / crate::scene_menu::MENU_TEX_W as f32;
    if width_m.is_finite() && height_m.is_finite() && width_m > 0.0 && height_m > 0.0 {
        let mut menu_h = 0.72 * height_m;
        let mut menu_w = menu_h / aspect;
        let limit = 0.50 * width_m;
        if menu_w > limit {
            menu_w = limit;
            menu_h = menu_w * aspect;
        }
        (menu_w, menu_h)
    } else {
        (crate::scene_menu::MENU_WIDTH_M, crate::scene_menu::menu_height_m())
    }
}

/// Y of the open sheet's top edge. That edge is the top of the quad.
pub fn sheet_top_anchor(panel_h: f32) -> f32 {
    panel_top(panel_h)
}

/// `open_t` 0 sits entirely above the quad. `open_t` 1 pins the sheet's top
/// to [`sheet_top_anchor`] and covers the quad downward from there.
fn sheet_center_y(open_t: f32, height_m: f32, menu_h: f32, _distance_m: f32) -> f32 {
    let t = if open_t.is_finite() { open_t.clamp(0.0, 1.0) } else { 0.0 };
    let menu_h = if menu_h.is_finite() { menu_h.abs() } else { 0.0 };
    let anchor = sheet_top_anchor(height_m);
    let closed = anchor + menu_h * 0.5;
    let open = anchor - menu_h * 0.5;
    closed + (open - closed) * t
}

/// Flat menu bar under the quad. UV origin is the top-left of the bar bitmap.
pub fn bar_quad(panel_h: f32, distance_m: f32) -> [PanelVertex; 4] {
    let (width, height) = bar_size_m(distance_m);
    let y = bar_center_y(panel_h, height);
    let z = MENU_FRONT_M;
    let (hw, hh) = (width * 0.5, height * 0.5);
    [
        PanelVertex { pos: [-hw, y - hh, z], uv: [0.0, 1.0] },
        PanelVertex { pos: [-hw, y + hh, z], uv: [0.0, 0.0] },
        PanelVertex { pos: [hw, y - hh, z], uv: [1.0, 1.0] },
        PanelVertex { pos: [hw, y + hh, z], uv: [1.0, 0.0] },
    ]
}

/// Fraction across the bar, when the ray hits it. `None` misses the bar.
pub fn bar_hit_frac(origin: [f32; 3], dir: [f32; 3], panel_h: f32, distance_m: f32) -> Option<f32> {
    let (width, height) = bar_size_m(distance_m);
    let y = bar_center_y(panel_h, height);
    let (_, point) = ray_z_plane(origin, dir, MENU_FRONT_M)?;
    let dx = point[0].abs();
    let dy = (point[1] - y).abs();
    if dx <= width * 0.5 + 1e-4 && dy <= height * 0.5 + 1e-4 {
        Some(((point[0] + width * 0.5) / width.max(1e-4)).clamp(0.0, 0.999))
    } else {
        None
    }
}

/// Laser near the bar, including a margin, so the bar can fade in.
pub fn bar_reveal_hit(origin: [f32; 3], dir: [f32; 3], panel_h: f32, distance_m: f32) -> bool {
    let (width, height) = bar_size_m(distance_m);
    let y = bar_center_y(panel_h, height);
    let Some((_, point)) = ray_z_plane(origin, dir, MENU_FRONT_M) else {
        return false;
    };
    point[0].abs() <= width * 0.5 + 0.12 && (point[1] - y).abs() <= height * 0.5 + 0.12
}

fn hit_lifted_span(
    origin: [f32; 3],
    dir: [f32; 3],
    u0: f32,
    u1: f32,
    y_bot: f32,
    y_top: f32,
    width: f32,
    radius: Option<f32>,
) -> Option<(f32, f32, f32)> {
    if !origin.iter().all(|value| value.is_finite()) || !dir.iter().all(|value| value.is_finite()) {
        return None;
    }
    let a = lift_toward_viewer(surface_point(u0, 0.0, width, radius), radius, MENU_FRONT_M);
    let b = lift_toward_viewer(surface_point(u1, 0.0, width, radius), radius, MENU_FRONT_M);
    let chord = sub(b, a);
    let normal = cross([0.0, 1.0, 0.0], chord);
    let denom = dot(dir, normal);
    if !denom.is_finite() || denom.abs() < 1e-8 {
        return None;
    }
    let t = dot(sub(a, origin), normal) / denom;
    if !t.is_finite() || t < -1e-4 {
        return None;
    }
    let point = add(origin, scale(dir, t));
    if point[1] < y_bot - 1e-4 || point[1] > y_top + 1e-4 {
        return None;
    }
    let span = dot(chord, chord);
    if span < 1e-12 {
        return None;
    }
    let s = dot(sub(point, a), chord) / span;
    if !s.is_finite() || !(-1e-4..=1.0 + 1e-4).contains(&s) {
        return None;
    }
    Some((t, s.clamp(0.0, 1.0), point[1]))
}

fn ray_z_plane(origin: [f32; 3], dir: [f32; 3], z: f32) -> Option<(f32, [f32; 3])> {
    if !origin.iter().all(|value| value.is_finite()) || !dir.iter().all(|value| value.is_finite()) || !z.is_finite() {
        return None;
    }
    if dir[2].abs() < 1e-8 {
        return None;
    }
    let t = (z - origin[2]) / dir[2];
    if !t.is_finite() || t < -1e-4 {
        return None;
    }
    Some((t, add(origin, scale(dir, t))))
}

fn ray_hits_box(origin: [f32; 3], dir: [f32; 3], min: [f32; 3], max: [f32; 3]) -> bool {
    if !origin.iter().all(|value| value.is_finite()) || !dir.iter().all(|value| value.is_finite()) {
        return false;
    }
    let mut t_min = 0.0_f32;
    let mut t_max = f32::INFINITY;
    for axis in 0..3 {
        if dir[axis].abs() < 1e-8 {
            if origin[axis] < min[axis] || origin[axis] > max[axis] {
                return false;
            }
            continue;
        }
        let inv = 1.0 / dir[axis];
        let mut t1 = (min[axis] - origin[axis]) * inv;
        let mut t2 = (max[axis] - origin[axis]) * inv;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        t_min = t_min.max(t1);
        t_max = t_max.min(t2);
        if t_min > t_max {
            return false;
        }
    }
    t_max >= 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_hit_and_reveal_respect_bounds_and_non_finite_inputs() {
        let panel_h = 1.2;
        let distance = 2.0;
        let (bar_w, bar_h) = bar_size_m(distance);
        let y = bar_center_y(panel_h, bar_h);

        let centre = bar_hit_frac([0.0, y, 1.0], [0.0, 0.0, -1.0], panel_h, distance).expect("centre hit");
        assert!((centre - 0.5).abs() < 1e-3);
        assert!(bar_hit_frac([bar_w, y, 1.0], [0.0, 0.0, -1.0], panel_h, distance).is_none());
        assert!(bar_hit_frac([0.0, y, 1.0], [0.0, 0.0, 1.0], panel_h, distance).is_none());
        assert!(bar_hit_frac([f32::NAN, y, 1.0], [0.0, 0.0, -1.0], panel_h, distance).is_none());

        // Just outside the bar width but inside the 0.12 m reveal margin.
        assert!(bar_reveal_hit([bar_w * 0.5 + 0.05, y, 1.0], [0.0, 0.0, -1.0], panel_h, distance));
        assert!(!bar_reveal_hit([bar_w * 0.5 + 0.25, y, 1.0], [0.0, 0.0, -1.0], panel_h, distance));
    }
}
