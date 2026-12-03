//! Curved desktop panel for the SteamVR scene.
//!
//! Local space is centred on the origin: `+X` right, `+Y` up, `+Z` toward
//! the viewer. `curve == 0` is the plane `z = 0`. Otherwise the surface is
//! the same cylinder as the client panel: the radius interpolates from a
//! large value down to 1.2 m, the centre stays on the plane, and the left
//! and right edges move toward the viewer. Vertical edges are straight, so
//! one row of quads (the shared column count, a triangle list) is the whole panel.
//! Tool icons and the slide-down sheet use this same local space.

/// Horizontal quad columns. The centre column lands on `u = 0.5`.
pub use framedesktop_protocol::screen::{CURVE_COLUMNS as COLUMNS, FLAT_RADIUS, STRONG_RADIUS};
/// Standing eye height. The panel centre sits here plus the height offset.
pub const STANDING_Y: f32 = 1.4;
/// Menu clearance in front of the panel plane, toward the viewer.
pub const MENU_FRONT_M: f32 = 0.04;

/// Standing-space centre of the menu when SteamVR's own laser is aimed at it.
/// This is not glued to the far edge of the desktop panel.
pub const MENU_OVERLAY_X: f32 = -0.32;
pub const MENU_OVERLAY_Y: f32 = 1.25;
pub const MENU_OVERLAY_Z: f32 = -0.80;
/// Gap between the panel's left edge and the menu's right edge.
pub const MENU_GAP_M: f32 = 0.02;
/// Reveal slab above the panel top edge. Centre third of the width.
const REVEAL_BAND_M: f32 = 0.62;
/// Gap under the quad before the menu bar.
pub const BAR_GAP_M: f32 = 0.02;
/// Gap between the quad's top edge and the movement strip. Same as the headset.
pub const TOOLS_GAP_M: f32 = 0.05;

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

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
}

pub struct PanelMesh {
    pub vertices: Vec<PanelVertex>,
    pub indices: Vec<u32>,
}

fn clamp_curve(curve: f32) -> f32 {
    if curve.is_finite() { curve.clamp(0.0, 1.0) } else { 0.0 }
}

/// Cylinder radius for `curve`, or `None` when the panel is flat.
pub fn radius_for(curve: f32) -> Option<f32> {
    let curve = clamp_curve(curve);
    if curve <= 0.0 {
        None
    } else {
        Some(FLAT_RADIUS + (STRONG_RADIUS - FLAT_RADIUS) * curve)
    }
}

/// Chord width in metres for an angular width at `distance_m`.
pub fn width_metres(distance_m: f32, width_deg: f32) -> f32 {
    let distance = if distance_m.is_finite() { distance_m.max(0.0) } else { 0.0 };
    let degrees = if width_deg.is_finite() { width_deg } else { 0.0 };
    2.0 * distance * (degrees.to_radians() * 0.5).tan()
}

fn surface_point(u: f32, y: f32, width: f32, radius: Option<f32>) -> [f32; 3] {
    match radius {
        None => [(u - 0.5) * width, y, 0.0],
        Some(radius) => {
            let theta = (u - 0.5) * width / radius;
            [radius * theta.sin(), y, radius * (1.0 - theta.cos())]
        }
    }
}

/// Panel mesh in local space. `v = 0` is the top edge.
pub fn panel_mesh(width: f32, height: f32, curve: f32) -> PanelMesh {
    let radius = radius_for(curve);
    let mut vertices = Vec::with_capacity((COLUMNS + 1) * 2);
    for row in 0..2 {
        let v = row as f32;
        let y = (0.5 - v) * height;
        for col in 0..=COLUMNS {
            let u = col as f32 / COLUMNS as f32;
            vertices.push(PanelVertex { pos: surface_point(u, y, width, radius), uv: [u, v] });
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

/// Flat menu quad just to the left of a panel of `panel_width`, in the
/// same local space. `+Z` is toward the viewer, so the quad sits
/// [`MENU_FRONT_M`] in front of the panel plane.
pub fn menu_vertices(panel_width: f32, menu_width: f32, menu_height: f32) -> [PanelVertex; 4] {
    let half_h = menu_height * 0.5;
    let right = -panel_width.abs() * 0.5 - MENU_GAP_M;
    let left = right - menu_width;
    let z = MENU_FRONT_M;
    [
        PanelVertex { pos: [left, -half_h, z], uv: [0.0, 1.0] },
        PanelVertex { pos: [left, half_h, z], uv: [0.0, 0.0] },
        PanelVertex { pos: [right, -half_h, z], uv: [1.0, 1.0] },
        PanelVertex { pos: [right, half_h, z], uv: [1.0, 0.0] },
    ]
}

pub fn menu_indices() -> [u32; 6] {
    [0, 1, 2, 2, 1, 3]
}

/// Model matrix for the panel. Local `z = 0` is the panel plane. The
/// centre stands at `(x_m, STANDING_Y + height, -distance)`. Positive tilt
/// pitches about the panel's right axis and moves the top edge away from
/// the viewer. Yaw turns the panel around world up. Curve lives in the mesh.
pub fn model_matrix(x_m: f32, height_m: f32, distance_m: f32, tilt_deg: f32, yaw_deg: f32) -> [[f32; 4]; 4] {
    let (right, up, normal) = panel_basis(tilt_deg, yaw_deg);
    let center = panel_center(x_m, height_m, distance_m);
    // Pitch about X, then translate. Row-major, column vectors (`M * v`).
    let rotation = [
        [right[0], up[0], normal[0], 0.0],
        [right[1], up[1], normal[1], 0.0],
        [right[2], up[2], normal[2], 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let translation = [
        [1.0, 0.0, 0.0, center[0]],
        [0.0, 1.0, 0.0, center[1]],
        [0.0, 0.0, 1.0, center[2]],
        [0.0, 0.0, 0.0, 1.0],
    ];
    mul(translation, rotation)
}

/// World direction a controller points. OpenVR device space aims along local -Z,
/// the negated Z column of the device-to-absolute rotation.
pub fn controller_forward(local_z_column: [f32; 3]) -> [f32; 3] {
    [-local_z_column[0], -local_z_column[1], -local_z_column[2]]
}

/// Flat panel the grip ray is tested against. Width and height are metres.
#[derive(Clone, Copy, Debug)]
pub struct PanelTarget {
    pub x_m: f32,
    pub height_m: f32,
    pub distance_m: f32,
    pub tilt_deg: f32,
    pub yaw_deg: f32,
    pub width_m: f32,
    pub panel_height_m: f32,
}

/// Ray in standing space. `dir` is the controller's local -Z and need not be a unit.
#[derive(Clone, Copy, Debug)]
pub struct PanelRay {
    pub origin: [f32; 3],
    pub dir: [f32; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct RayHit {
    /// Metres from the ray origin to the hit, along the unit direction.
    pub along: f32,
    pub local_x: f32,
    pub local_y: f32,
}

/// Grab frozen when the grip went down on a hit. The point stays on the ray.
#[derive(Clone, Copy, Debug)]
pub struct GripGrab {
    pub local_x: f32,
    pub local_y: f32,
    pub along: f32,
    /// Hand position when the grip went down.
    pub origin: [f32; 3],
    pub x_m: f32,
    pub height_m: f32,
    pub distance_m: f32,
    pub yaw_deg: f32,
    pub tilt_deg: f32,
    /// Physical width at the grab, so a push or pull keeps that size.
    pub width_m: f32,
    /// Horizontal aim of the controller when the grip went down.
    pub hand_yaw: f32,
}

/// Intersect the upright panel plane. A miss (parallel, behind, or outside
/// the rectangle) is `None`. Curve bows the mesh toward the viewer; the
/// grab uses this plane, which still contains the centre.
pub fn ray_hit_panel(target: PanelTarget, ray: PanelRay) -> Option<RayHit> {
    let dir = normalize(ray.dir)?;
    if !ray.origin.iter().all(|value| value.is_finite()) {
        return None;
    }
    let (right, up, normal) = panel_basis(target.tilt_deg, target.yaw_deg);
    let center = panel_center(target.x_m, target.height_m, target.distance_m);
    let denom = dot(dir, normal);
    if denom.abs() < 1e-5 {
        return None;
    }
    let along = dot(sub(center, ray.origin), normal) / denom;
    if !along.is_finite() || along < 0.05 {
        return None;
    }
    let hit = add(ray.origin, scale(dir, along));
    let rel = sub(hit, center);
    let local_x = dot(rel, right);
    let local_y = dot(rel, up);
    let half_w = target.width_m.abs() * 0.5;
    let half_h = target.panel_height_m.abs() * 0.5;
    if !local_x.is_finite() || !local_y.is_finite() || !half_w.is_finite() || !half_h.is_finite() {
        return None;
    }
    if local_x.abs() > half_w + 1e-4 || local_y.abs() > half_h + 1e-4 {
        return None;
    }
    Some(RayHit { along, local_x, local_y })
}

/// Move the centre so `grab` stays on `ray` at the same distance from the hand.
/// Tilt is unchanged, so the panel does not roll or pitch with the controller.
pub fn grip_drag(target: PanelTarget, grab: GripGrab, ray: PanelRay) -> PanelTarget {
    let Some(dir) = normalize(ray.dir) else {
        return target;
    };
    if !ray.origin.iter().all(|value| value.is_finite()) || !grab.along.is_finite() {
        return target;
    }
    let (right, up, _) = panel_basis(target.tilt_deg, target.yaw_deg);
    let hit = add(ray.origin, scale(dir, grab.along));
    let center = sub(sub(hit, scale(right, grab.local_x)), scale(up, grab.local_y));
    if !center.iter().all(|value| value.is_finite()) {
        return target;
    }
    PanelTarget {
        x_m: center[0],
        height_m: center[1] - STANDING_Y,
        distance_m: -center[2],
        ..target
    }
}

/// Push and pull along the panel normal move the screen by this multiple of
/// the hand travel, so distance is visible.
const DISTANCE_GAIN: f32 = 4.0;
/// Sideways and vertical hand travel. The screen is metres away, so a short
/// reach has to shift it by more than the hand moved.
const PLANE_GAIN: f32 = 3.0;
const DEPTH_DEADZONE_M: f32 = 0.015;
/// Wrist turn inside this angle does not rotate the screen.
const YAW_DEADZONE_DEG: f32 = 12.0;

/// Angular width that keeps `width_m` at `distance_m`.
pub fn degrees_from_metres(distance_m: f32, width_m: f32) -> f32 {
    let distance = if distance_m.is_finite() && distance_m > 0.05 { distance_m } else { 0.05 };
    let width = if width_m.is_finite() { width_m.abs() } else { 0.0 };
    let ratio = (width * 0.5 / distance).max(0.0);
    2.0 * ratio.atan().to_degrees()
}

/// Move from the pose frozen in `grab`. Pulling the hand back, toward the
/// viewer, brings the screen closer. Twisting the aim past a small angle yaws it.
pub fn grip_place(grab: GripGrab, origin: [f32; 3], hand_yaw: f32) -> PanelTarget {
    let fallback = PanelTarget {
        x_m: grab.x_m,
        height_m: grab.height_m,
        distance_m: grab.distance_m,
        tilt_deg: grab.tilt_deg,
        yaw_deg: grab.yaw_deg,
        width_m: grab.width_m,
        panel_height_m: 1.0,
    };
    if !origin.iter().all(|value| value.is_finite()) || !grab.origin.iter().all(|value| value.is_finite()) {
        return fallback;
    }
    let (_, _, normal) = panel_basis(grab.tilt_deg, grab.yaw_deg);
    let delta = sub(origin, grab.origin);
    let mut depth = dot(delta, normal);
    if !depth.is_finite() {
        depth = 0.0;
    }
    if depth.abs() < DEPTH_DEADZONE_M {
        depth = 0.0;
    } else {
        depth = depth.signum() * (depth.abs() - DEPTH_DEADZONE_M);
    }
    let plane = sub(delta, scale(normal, dot(delta, normal)));
    let shift = add(scale(plane, PLANE_GAIN), scale(normal, depth * DISTANCE_GAIN));
    let center = add(panel_center(grab.x_m, grab.height_m, grab.distance_m), shift);
    if !center.iter().all(|value| value.is_finite()) {
        return fallback;
    }
    PanelTarget {
        x_m: center[0],
        height_m: center[1] - STANDING_Y,
        distance_m: -center[2],
        tilt_deg: grab.tilt_deg,
        yaw_deg: yaw_after_twist(grab.yaw_deg, grab.hand_yaw, hand_yaw),
        width_m: grab.width_m,
        panel_height_m: fallback.panel_height_m,
    }
}

pub fn yaw_after_twist(panel_yaw: f32, hand_yaw_at_grab: f32, hand_yaw: f32) -> f32 {
    let delta = wrap_deg(hand_yaw - hand_yaw_at_grab);
    if delta.abs() < YAW_DEADZONE_DEG {
        return wrap_deg(panel_yaw);
    }
    wrap_deg(panel_yaw + delta.signum() * (delta.abs() - YAW_DEADZONE_DEG))
}

fn wrap_deg(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let mut wrapped = value % 360.0;
    if wrapped > 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// Distance in metres between two controller positions.
pub fn hand_span(a: [f32; 3], b: [f32; 3]) -> f32 {
    let delta = sub(a, b);
    (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt()
}

/// Angular width scales with the distance between the two controllers.
/// `base_span_m` is that distance when the second grip went down, so a still
/// pair does not jump the width. The result is clamped to `[min_deg, max_deg]`.
pub fn width_from_hand_span(base_deg: f32, base_span_m: f32, span_m: f32, min_deg: f32, max_deg: f32) -> f32 {
    let fallback = if base_deg.is_finite() { base_deg.clamp(min_deg, max_deg) } else { min_deg };
    if !span_m.is_finite() || !base_span_m.is_finite() || base_span_m < 1e-3 {
        return fallback;
    }
    let scaled = base_deg * (span_m / base_span_m);
    if scaled.is_finite() { scaled.clamp(min_deg, max_deg) } else { fallback }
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

/// Panel-local model of a flat slide-down sheet. The drawn menu uses
/// [`menu_sheet_mesh`] so it follows the panel cylinder.
pub fn slide_menu_model(open_t: f32, width_m: f32, height_m: f32, distance_m: f32) -> [[f32; 4]; 4] {
    let sheet = placed_menu(open_t, width_m, height_m, distance_m);
    [
        [sheet.half_w * 2.0, 0.0, 0.0, sheet.center[0]],
        [0.0, sheet.half_h * 2.0, 0.0, sheet.center[1]],
        [0.0, 0.0, 1.0, sheet.center[2]],
        [0.0, 0.0, 0.0, 1.0],
    ]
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
    let sheet = placed_menu(open_t, width_m, height_m, distance_m);
    let y_top = sheet.center[1] + sheet.half_h;
    let y_bot = sheet.center[1] - sheet.half_h;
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

/// Hit on the desktop panel. UV matches the mesh: `(0, 0)` is the top-left.
pub fn panel_hit_uv(origin: [f32; 3], dir: [f32; 3], width_m: f32, height_m: f32, curve: f32) -> Option<(f32, f32)> {
    if !width_m.is_finite() || !height_m.is_finite() || width_m.abs() < 1e-6 || height_m.abs() < 1e-6 {
        return None;
    }
    let radius = radius_for(curve);
    let steps = if radius.is_none() { 1 } else { COLUMNS };
    let mut best: Option<(f32, f32, f32)> = None;
    for col in 0..steps {
        let u0 = col as f32 / steps as f32;
        let u1 = (col + 1) as f32 / steps as f32;
        let Some(hit) = hit_span(origin, dir, u0, u1, width_m, height_m, radius) else {
            continue;
        };
        if best.map_or(true, |(t, _, _)| hit.0 < t) {
            best = Some(hit);
        }
    }
    best.map(|(_, u, v)| (u, v))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandSample {
    pub origin: [f32; 3],
    pub forward: [f32; 3],
}

/// Metres of hand travel between the two samples, in world axes the tools care about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandDelta {
    pub forward_m: f32,
    pub right_m: f32,
    pub up_m: f32,
}

/// Metres to add to distance, height, and lateral X for a hand movement.
/// `normal` points toward the viewer, so pulling the hand back increases distance.
/// Height follows world up. Lateral X follows the panel's right axis.
pub fn placement_delta(tilt_deg: f32, yaw_deg: f32, disp: [f32; 3]) -> (f32, f32, f32) {
    if !disp.iter().all(|value| value.is_finite()) {
        return (0.0, 0.0, 0.0);
    }
    let (right, up, normal) = panel_basis(tilt_deg, yaw_deg);
    (dot(disp, normal), dot(disp, up), dot(disp, right))
}

/// World Y is up. Forward is `start.forward` flattened onto the horizontal
/// plane, or world `-Z` when that projection is degenerate. Right is world
/// up crossed with that forward. Components are metres from `start` to `now`.
pub fn hand_delta(start: HandSample, now: HandSample) -> HandDelta {
    let disp = sub(now.origin, start.origin);
    if !disp.iter().all(|value| value.is_finite()) {
        return HandDelta { forward_m: 0.0, right_m: 0.0, up_m: 0.0 };
    }
    let forward = horizontal_forward(start.forward);
    let right = [forward[2], 0.0, -forward[0]];
    HandDelta {
        forward_m: disp[0] * forward[0] + disp[2] * forward[2],
        right_m: disp[0] * right[0] + disp[2] * right[2],
        up_m: disp[1],
    }
}

struct PlacedMenu {
    center: [f32; 3],
    half_w: f32,
    half_h: f32,
}

fn panel_top(height_m: f32) -> f32 {
    if height_m.is_finite() { height_m * 0.5 } else { 0.0 }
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

fn placed_menu(open_t: f32, width_m: f32, height_m: f32, distance_m: f32) -> PlacedMenu {
    let (menu_w, menu_h) = menu_sheet_size(width_m, height_m);
    let y = sheet_center_y(open_t, height_m, menu_h, distance_m);
    PlacedMenu { center: [0.0, y, MENU_FRONT_M], half_w: menu_w * 0.5, half_h: menu_h * 0.5 }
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

fn horizontal_forward(forward: [f32; 3]) -> [f32; 3] {
    let flat = [forward[0], 0.0, forward[2]];
    normalize(flat).unwrap_or([0.0, 0.0, -1.0])
}

fn lift_toward_viewer(pos: [f32; 3], radius: Option<f32>, dist: f32) -> [f32; 3] {
    let Some(radius) = radius else {
        return [pos[0], pos[1], pos[2] + dist];
    };
    let toward = [-pos[0], 0.0, radius - pos[2]];
    match normalize(toward) {
        Some(normal) => add(pos, scale(normal, dist)),
        None => [pos[0], pos[1], pos[2] + dist],
    }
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

fn hit_span(
    origin: [f32; 3],
    dir: [f32; 3],
    u0: f32,
    u1: f32,
    width: f32,
    height: f32,
    radius: Option<f32>,
) -> Option<(f32, f32, f32)> {
    if !origin.iter().all(|value| value.is_finite()) || !dir.iter().all(|value| value.is_finite()) {
        return None;
    }
    let a = surface_point(u0, 0.0, width, radius);
    let b = surface_point(u1, 0.0, width, radius);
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
    if point[1].abs() > height.abs() * 0.5 + 1e-4 {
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
    let u = (u0 + (u1 - u0) * s.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let v = 0.5 - point[1] / height;
    if !v.is_finite() || !(-1e-4..=1.0 + 1e-4).contains(&v) {
        return None;
    }
    Some((t, u, v.clamp(0.0, 1.0)))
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
            let swap = t1;
            t1 = t2;
            t2 = swap;
        }
        t_min = t_min.max(t1);
        t_max = t_max.min(t2);
        if t_min > t_max {
            return false;
        }
    }
    t_max >= 0.0
}

/// Right, up, and viewer-facing normal. Yaw around world up, then pitch about the panel's right.
fn panel_basis(tilt_deg: f32, yaw_deg: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let tilt = if tilt_deg.is_finite() { tilt_deg.to_radians() } else { 0.0 };
    let yaw = if yaw_deg.is_finite() { yaw_deg.to_radians() } else { 0.0 };
    let (sin_t, cos_t) = tilt.sin_cos();
    let (sin_y, cos_y) = yaw.sin_cos();
    let right = [cos_y, 0.0, -sin_y];
    let up = [-sin_y * sin_t, cos_t, -cos_y * sin_t];
    let normal = [sin_y * cos_t, sin_t, cos_y * cos_t];
    (right, up, normal)
}

fn panel_center(x_m: f32, height_m: f32, distance_m: f32) -> [f32; 3] {
    let x = if x_m.is_finite() { x_m } else { 0.0 };
    let height = if height_m.is_finite() { height_m } else { 0.0 };
    let distance = if distance_m.is_finite() { distance_m } else { 0.0 };
    [x, STANDING_Y + height, -distance]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn normalize(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len < 1e-6 {
        None
    } else {
        Some(scale(v, 1.0 / len))
    }
}

fn mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for row in 0..4 {
        for col in 0..4 {
            out[row][col] = a[row][0] * b[0][col]
                + a[row][1] * b[1][col]
                + a[row][2] * b[2][col]
                + a[row][3] * b[3][col];
        }
    }
    out
}

#[cfg(test)]
fn transform(m: [[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3] * v[3],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3] * v[3],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3] * v[3],
        m[3][0] * v[0] + m[3][1] * v[1] + m[3][2] * v[2] + m[3][3] * v[3],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_0_is_flat_and_matches_width_and_height() {
        let width = 3.5;
        let height = 1.25;
        let mesh = panel_mesh(width, height, 0.0);
        assert_eq!(mesh.vertices.len(), (COLUMNS + 1) * 2);
        assert_eq!(mesh.indices.len(), COLUMNS * 6);
        let mut min_x = f32::MAX;
        let mut max_x = f32::MIN;
        let mut min_y = f32::MAX;
        let mut max_y = f32::MIN;
        for vertex in &mesh.vertices {
            assert_eq!(vertex.pos[2], 0.0);
            min_x = min_x.min(vertex.pos[0]);
            max_x = max_x.max(vertex.pos[0]);
            min_y = min_y.min(vertex.pos[1]);
            max_y = max_y.max(vertex.pos[1]);
        }
        assert!((max_x - min_x - width).abs() < 1e-5);
        assert!((max_y - min_y - height).abs() < 1e-5);
        assert!(min_x < 0.0 && max_x > 0.0);
    }

    #[test]
    fn curve_0_45_keeps_the_centre_and_pulls_the_edges_closer() {
        let mesh = panel_mesh(2.4, 1.2, 0.45);
        let centre: Vec<_> = mesh.vertices.iter().filter(|v| (v.uv[0] - 0.5).abs() < 1e-5).collect();
        assert!(!centre.is_empty());
        for vertex in &centre {
            assert_eq!(vertex.pos[2], 0.0);
        }
        let edges: Vec<_> = mesh
            .vertices
            .iter()
            .filter(|v| v.uv[0] == 0.0 || v.uv[0] == 1.0)
            .collect();
        assert!(!edges.is_empty());
        for vertex in edges {
            assert!(vertex.pos[2] > 1e-4, "edge z {}", vertex.pos[2]);
        }
    }

    #[test]
    fn width_metres_is_the_angular_chord() {
        let width = width_metres(4.0, 90.0);
        let expect = 2.0 * 4.0 * (45.0_f32.to_radians().tan());
        assert!((width - expect).abs() < 1e-4);
    }

    #[test]
    fn model_places_the_panel_centre() {
        let placed = model_matrix(0.35, 0.2, 4.0, 0.0, 0.0);
        let centre = transform(placed, [0.0, 0.0, 0.0, 1.0]);
        assert!((centre[0] - 0.35).abs() < 1e-5);
        assert!((centre[1] - (STANDING_Y + 0.2)).abs() < 1e-5);
        assert!((centre[2] + 4.0).abs() < 1e-5);
        let right = transform(placed, [1.0, 0.0, 0.0, 0.0]);
        assert!((right[0] - 1.0).abs() < 1e-5);
        assert!(right[1].abs() < 1e-5 && right[2].abs() < 1e-5);
    }

    #[test]
    fn positive_tilt_moves_the_top_edge_away() {
        let placed = model_matrix(0.0, 0.0, 2.0, 20.0, 0.0);
        let centre = transform(placed, [0.0, 0.0, 0.0, 1.0]);
        let top = transform(placed, [0.0, 1.0, 0.0, 1.0]);
        assert!(top[2] < centre[2]);
    }

    #[test]
    fn menu_overlay_is_within_reach() {
        assert!(MENU_OVERLAY_Z > -1.0);
        assert!(MENU_OVERLAY_Z < 0.0);
        assert!(MENU_OVERLAY_Y > 0.8 && MENU_OVERLAY_Y < STANDING_Y);
    }

    #[test]
    fn menu_sits_left_of_the_panel_and_in_front() {
        let verts = menu_vertices(2.0, 0.55, 0.6);
        let max_x = verts.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
        assert!(max_x < -1.0, "menu right edge {max_x}");
        assert!(verts.iter().all(|v| (v.pos[2] - MENU_FRONT_M).abs() < 1e-6));
    }

    fn centre_target() -> PanelTarget {
        PanelTarget {
            x_m: 0.0,
            height_m: 0.0,
            distance_m: 4.0,
            tilt_deg: 0.0,
            yaw_deg: 0.0,
            width_m: 2.0,
            panel_height_m: 1.0,
        }
    }

    #[test]
    fn ray_from_the_origin_through_the_centre_hits() {
        let target = centre_target();
        let centre = panel_center(target.x_m, target.height_m, target.distance_m);
        let hit = ray_hit_panel(target, PanelRay { origin: [0.0, 0.0, 0.0], dir: centre }).unwrap();
        assert!(hit.local_x.abs() < 1e-4, "local x {}", hit.local_x);
        assert!(hit.local_y.abs() < 1e-4, "local y {}", hit.local_y);
        let expect = (centre[0] * centre[0] + centre[1] * centre[1] + centre[2] * centre[2]).sqrt();
        assert!((hit.along - expect).abs() < 1e-4);
        assert!(ray_hit_panel(target, PanelRay { origin: [0.0, 0.0, 0.0], dir: [1.0, 0.0, 0.0] }).is_none());
    }

    #[test]
    fn grip_drag_moves_the_centre_and_keeps_the_grab_point() {
        let target = PanelTarget { x_m: 0.0, height_m: 0.0, distance_m: 3.0, tilt_deg: 10.0, yaw_deg: 0.0, width_m: 2.4, panel_height_m: 1.2 };
        let (right, up, _) = panel_basis(target.tilt_deg, target.yaw_deg);
        let centre = panel_center(target.x_m, target.height_m, target.distance_m);
        let point = add(centre, add(scale(right, 0.25), scale(up, -0.1)));
        let origin = [0.15, 1.2, -0.4];
        let dir = sub(point, origin);
        let hit = ray_hit_panel(target, PanelRay { origin, dir }).unwrap();
        assert!((hit.local_x - 0.25).abs() < 1e-3);
        assert!((hit.local_y + 0.1).abs() < 1e-3);
        let grab = GripGrab {
            local_x: hit.local_x,
            local_y: hit.local_y,
            along: hit.along,
            origin: origin,
            x_m: target.x_m,
            height_m: target.height_m,
            distance_m: target.distance_m,
            yaw_deg: target.yaw_deg,
            tilt_deg: target.tilt_deg,
            width_m: target.width_m,
            hand_yaw: 0.0,
        };

        let origin2 = [0.45, 1.55, -0.3];
        let dir2 = [-0.15, -0.2, -1.0];
        let moved = grip_drag(target, grab, PanelRay { origin: origin2, dir: dir2 });
        assert!((moved.tilt_deg - target.tilt_deg).abs() < 1e-6);
        assert!((moved.width_m - target.width_m).abs() < 1e-6);
        assert!((moved.x_m - target.x_m).abs() > 1e-3 || (moved.distance_m - target.distance_m).abs() > 1e-3);

        let again = ray_hit_panel(moved, PanelRay { origin: origin2, dir: dir2 }).unwrap();
        assert!((again.local_x - grab.local_x).abs() < 1e-3, "local x {}", again.local_x);
        assert!((again.local_y - grab.local_y).abs() < 1e-3, "local y {}", again.local_y);
        assert!((again.along - grab.along).abs() < 1e-3, "along {}", again.along);
    }

    #[test]
    fn controller_forward_is_local_negative_z() {
        assert_eq!(controller_forward([0.0, 0.0, 1.0]), [0.0, 0.0, -1.0]);
        assert_eq!(controller_forward([0.0, 1.0, 0.0]), [0.0, -1.0, 0.0]);
    }

    #[test]
    fn two_hand_span_scales_angular_width() {
        let wide = width_from_hand_span(90.0, 0.4, 0.8, 30.0, 150.0);
        assert!((wide - 150.0).abs() < 1e-4);
        let narrow = width_from_hand_span(90.0, 0.5, 0.25, 30.0, 150.0);
        assert!((narrow - 45.0).abs() < 1e-4);
        let still = width_from_hand_span(90.0, 0.5, 0.5, 30.0, 150.0);
        assert!((still - 90.0).abs() < 1e-4);
        let span = hand_span([0.0, 1.2, -0.4], [0.3, 1.2, -0.4]);
        assert!((span - 0.3).abs() < 1e-5);
    }

    fn sheet_corners(open_t: f32, width: f32, height: f32, distance: f32) -> [[f32; 3]; 4] {
        let mesh = menu_sheet_mesh(width, height, 0.0, open_t, distance);
        [
            mesh.vertices[0].pos,
            mesh.vertices[COLUMNS].pos,
            mesh.vertices[COLUMNS + 1].pos,
            mesh.vertices[mesh.vertices.len() - 1].pos,
        ]
    }

    #[test]
    fn open_sheet_anchors_at_the_top_of_the_quad() {
        let width = 2.4;
        let height = 1.2;
        let distance = 2.0;
        let anchor = sheet_top_anchor(height);
        assert!((anchor - height * 0.5).abs() < 1e-6, "the anchor is the top of the quad, not the bottom");
        let top_of = |open_t: f32| {
            sheet_corners(open_t, width, height, distance).iter().map(|corner| corner[1]).fold(f32::MIN, f32::max)
        };
        let bottom_of = |open_t: f32| {
            sheet_corners(open_t, width, height, distance).iter().map(|corner| corner[1]).fold(f32::MAX, f32::min)
        };
        let closed_top = top_of(0.0);
        let mid_top = top_of(0.5);
        let open_top = top_of(1.0);
        assert!((open_top - anchor).abs() < 1e-3, "open top {open_top} anchor {anchor}");
        assert!(bottom_of(1.0) < anchor, "the open sheet covers the quad downward");
        assert!(bottom_of(1.0) > -height * 0.5, "the open sheet stays over the quad");
        assert!(bottom_of(0.0) >= anchor - 1e-3, "a closed sheet is above the quad");
        assert!(mid_top < closed_top && mid_top > open_top, "the sheet moves down from the top edge");
        let (_, bar_h) = bar_size_m(distance);
        let bar_top = bar_center_y(height, bar_h) + bar_h * 0.5;
        assert!(bottom_of(1.0) > bar_top, "the sheet is not under the bar");
        let at_panel = [0.0, 0.0, -1.0];
        let sheet = transform(slide_menu_model(1.0, width, height, distance), [0.0, 0.0, 0.0, 1.0]);
        let uv = menu_hit_uv([sheet[0], sheet[1], 1.0], at_panel, 1.0, width, height, 0.0, distance).unwrap();
        assert!((uv.0 - 0.5).abs() < 1e-3 && (uv.1 - 0.5).abs() < 1e-3, "{uv:?}");
        assert!(menu_hit_uv([0.0, anchor + 0.2, 1.0], at_panel, 1.0, width, height, 0.0, distance).is_none());
    }

    #[test]
    fn curved_menu_stays_in_front_of_the_panel() {
        let width = 8.0;
        let height = 3.3;
        let curve = 0.45;
        let mesh = menu_sheet_mesh(width, height, curve, 1.0, 4.0);
        let edge = mesh.vertices[COLUMNS].pos;
        let radius = radius_for(curve);
        let (menu_w, _) = {
            let aspect = crate::scene_menu::MENU_TEX_H as f32 / crate::scene_menu::MENU_TEX_W as f32;
            let menu_h = 0.72 * height;
            let menu_w = menu_h / aspect;
            (menu_w.min(0.50 * width), menu_h)
        };
        let u = 0.5 + 0.5 * (menu_w / width);
        let panel = surface_point(u, edge[1], width, radius);
        assert!(edge[2] > panel[2] + 0.02, "menu z {} panel z {}", edge[2], panel[2]);
    }

    #[test]
    fn reveal_band_is_the_top_centre_slab_only() {
        let width = 2.4;
        let height = 1.2;
        let top = height * 0.5;
        let y = top + REVEAL_BAND_M * 0.5;
        let dir = [0.0, 0.0, -1.0];
        assert!(reveal_band_hit([0.0, y, 1.0], dir, width, height));
        assert!(!reveal_band_hit([0.0, 0.0, 1.0], dir, width, height));
        assert!(!reveal_band_hit([width * 0.5, y, 1.0], dir, width, height));
        assert!(!reveal_band_hit([0.0, top - 0.05, 1.0], dir, width, height));
        assert!(!reveal_band_hit([0.0, top + REVEAL_BAND_M + 0.05, 1.0], dir, width, height));
    }

    #[test]
    fn each_icon_returns_its_own_tool() {
        let width = 2.4;
        let height = 1.2;
        let distance = 2.0;
        let icons = tool_icons(width, height, distance);
        assert_eq!(icons.map(|icon| icon.tool), [Tool::Distance, Tool::Move, Tool::Height, Tool::Pan, Tool::Reset]);
        let top = height * 0.5;
        for icon in icons {
            assert!(icon.center[1] - icon.half_y >= top - 1e-4);
            assert!(icon.center[1] + icon.half_y <= top + REVEAL_BAND_M + 1e-4);
            let origin = [icon.center[0], icon.center[1], icon.center[2] + 0.5];
            let dir = [0.0, 0.0, -1.0];
            assert_eq!(tool_hit(origin, dir, width, height, distance), Some(icon.tool));
        }
        assert!(tool_hit([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], width, height, distance).is_none());
    }

    #[test]
    fn panel_uv_origin_is_the_top_left_corner() {
        let width = 2.4;
        let height = 1.2;
        let curve = 0.45;
        let mesh = panel_mesh(width, height, curve);
        let corner = mesh.vertices.iter().find(|vertex| vertex.uv == [0.0, 0.0]).unwrap().pos;
        assert!(corner[0] < 0.0 && corner[1] > 0.0 && corner[2] > 1e-4);
        let uv = panel_hit_uv([corner[0], corner[1], corner[2] + 0.4], [0.0, 0.0, -1.0], width, height, curve).unwrap();
        assert!(uv.0.abs() < 1e-3 && uv.1.abs() < 1e-3, "{uv:?}");
        let centre = panel_hit_uv([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], width, height, curve).unwrap();
        assert!((centre.0 - 0.5).abs() < 1e-3 && (centre.1 - 0.5).abs() < 1e-3, "{centre:?}");
        let flat = panel_mesh(width, height, 0.0);
        let flat_corner = flat.vertices.iter().find(|vertex| vertex.uv == [0.0, 0.0]).unwrap().pos;
        let uv = panel_hit_uv([flat_corner[0], flat_corner[1], 0.5], [0.0, 0.0, -1.0], width, height, 0.0).unwrap();
        assert!(uv.0.abs() < 1e-4 && uv.1.abs() < 1e-4, "{uv:?}");
        assert!(panel_hit_uv([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], width, height, curve).is_none());
    }

    #[test]
    fn hand_delta_uses_horizontal_forward_and_world_up() {
        let start = HandSample { origin: [0.0, 1.0, 0.0], forward: [0.0, 0.4, -1.0] };
        let now = HandSample { origin: [0.0, 1.0, -0.25], forward: [0.0, 0.4, -1.0] };
        let delta = hand_delta(start, now);
        assert!((delta.forward_m - 0.25).abs() < 1e-5);
        assert!(delta.right_m.abs() < 1e-5 && delta.up_m.abs() < 1e-5);
        let up = hand_delta(start, HandSample { origin: [0.0, 1.25, 0.0], forward: start.forward });
        assert!((up.up_m - 0.25).abs() < 1e-5);
        let sideways = hand_delta(start, HandSample { origin: [-0.25, 1.0, 0.0], forward: [0.0, 0.0, -1.0] });
        assert!((sideways.right_m - 0.25).abs() < 1e-5, "right {}", sideways.right_m);
        let vertical = HandSample { origin: [0.0, 1.0, 0.0], forward: [0.0, 1.0, 0.0] };
        let fallback = hand_delta(vertical, HandSample { origin: [0.0, 1.0, -0.4], forward: [0.0, 1.0, 0.0] });
        assert!((fallback.forward_m - 0.4).abs() < 1e-5);
    }

    #[test]
    fn placement_follows_the_panel_axes() {
        let (distance, height, x) = placement_delta(0.0, 0.0, [0.0, 0.0, 0.2]);
        assert!((distance - 0.2).abs() < 1e-5);
        assert!(height.abs() < 1e-5 && x.abs() < 1e-5);
        let (_, height, _) = placement_delta(0.0, 0.0, [0.0, -0.15, 0.0]);
        assert!((height + 0.15).abs() < 1e-5);
        let (_, _, x) = placement_delta(0.0, 0.0, [0.3, 0.0, 0.0]);
        assert!((x - 0.3).abs() < 1e-5);
    }

    #[test]
    fn grip_place_pulls_the_screen_closer_and_ignores_a_small_twist() {
        let grab = GripGrab {
            local_x: 0.0,
            local_y: 0.0,
            along: 2.0,
            origin: [0.0, 1.2, -0.5],
            x_m: 0.0,
            height_m: 0.0,
            distance_m: 4.0,
            yaw_deg: 0.0,
            tilt_deg: 0.0,
            width_m: 2.0,
            hand_yaw: 0.0,
        };
        let closer = grip_place(grab, [0.0, 1.2, -0.3], 0.0);
        assert!(closer.distance_m < grab.distance_m - 0.2, "distance {}", closer.distance_m);
        assert!(closer.x_m.abs() < 1e-4);
        assert!((closer.yaw_deg).abs() < 1e-4);
        let twisted = grip_place(grab, grab.origin, 20.0);
        assert!((twisted.yaw_deg - 8.0).abs() < 1e-3, "yaw {}", twisted.yaw_deg);
        let still = grip_place(grab, [0.2, 1.4, -0.5], 5.0);
        assert!((still.x_m - 0.6).abs() < 1e-3);
        assert!((still.height_m - 0.6).abs() < 1e-3);
        assert!((still.distance_m - 4.0).abs() < 1e-3);
        assert!(still.yaw_deg.abs() < 1e-4);
    }
}
