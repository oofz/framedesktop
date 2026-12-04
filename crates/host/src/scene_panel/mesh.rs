//! Curved desktop panel mesh construction, model transform, vector math,
//! and panel UV ray intersection.

use super::{COLUMNS, FLAT_RADIUS, STANDING_Y, STRONG_RADIUS};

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

pub(super) fn surface_point(u: f32, y: f32, width: f32, radius: Option<f32>) -> [f32; 3] {
    match radius {
        None => [(u - 0.5) * width, y, 0.0],
        Some(radius) => {
            let theta = (u - 0.5) * width / radius;
            [radius * theta.sin(), y, radius * (1.0 - theta.cos())]
        }
    }
}

pub(super) fn lift_toward_viewer(pos: [f32; 3], radius: Option<f32>, dist: f32) -> [f32; 3] {
    let Some(radius) = radius else {
        return [pos[0], pos[1], pos[2] + dist];
    };
    let toward = [-pos[0], 0.0, radius - pos[2]];
    match normalize(toward) {
        Some(normal) => add(pos, scale(normal, dist)),
        None => [pos[0], pos[1], pos[2] + dist],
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

pub(super) fn panel_top(height_m: f32) -> f32 {
    if height_m.is_finite() { height_m * 0.5 } else { 0.0 }
}

/// Right, up, and viewer-facing normal. Yaw around world up, then pitch about the panel's right.
pub(super) fn panel_basis(tilt_deg: f32, yaw_deg: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let tilt = if tilt_deg.is_finite() { tilt_deg.to_radians() } else { 0.0 };
    let yaw = if yaw_deg.is_finite() { yaw_deg.to_radians() } else { 0.0 };
    let (sin_t, cos_t) = tilt.sin_cos();
    let (sin_y, cos_y) = yaw.sin_cos();
    let right = [cos_y, 0.0, -sin_y];
    let up = [-sin_y * sin_t, cos_t, -cos_y * sin_t];
    let normal = [sin_y * cos_t, sin_t, cos_y * cos_t];
    (right, up, normal)
}

pub(super) fn panel_center(x_m: f32, height_m: f32, distance_m: f32) -> [f32; 3] {
    let x = if x_m.is_finite() { x_m } else { 0.0 };
    let height = if height_m.is_finite() { height_m } else { 0.0 };
    let distance = if distance_m.is_finite() { distance_m } else { 0.0 };
    [x, STANDING_Y + height, -distance]
}

pub(super) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(super) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(super) fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(super) fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(super) fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

pub(super) fn normalize(v: [f32; 3]) -> Option<[f32; 3]> {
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
