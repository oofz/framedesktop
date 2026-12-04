//! Segmented curved-panel geometry and ray intersection.
//!
//! Pure math only — no graphics or tracking dependencies — so this module
//! compiles and tests standalone.
//!
//! NOTE(coordinator): this module intentionally carries its own minimal
//! [`Vec3`] / [`Quat`] math instead of importing sibling modules. Dedupe
//! against the shared math types when wiring this module in, keeping the
//! public function signatures below.
//!
//! Local panel space: origin at the panel centre, `+X` right, `+Y` up and
//! `+Z` toward the viewer. UV space: `u` runs `0..1` left-to-right along the
//! panel arc, `v` runs `0..1` top-to-bottom (image order), so
//! [`uv_to_pixel`] maps `(0, 0)` to the top-left pixel.

/// Number of horizontal segments (columns) in the curved mesh.
pub use framedesktop_protocol::screen::CURVE_COLUMNS as SEGMENTS;
/// Cylinder radius (metres) at the strongest curve, `curve == 1.0`.
pub use framedesktop_protocol::screen::STRONG_RADIUS;
/// Large radius (metres) that `curve` interpolates from as it leaves `0`.
/// `curve == 0.0` is special-cased to an exactly flat panel, so this value
/// only shapes how quickly curvature appears for small `curve` values.
pub use framedesktop_protocol::screen::FLAT_RADIUS;

/// Minimal 3-vector (local to this module; see the module note).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    pub fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    pub fn scale(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k, self.z * k)
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn normalized(self) -> Self {
        let len = self.length();
        if len > 1e-12 { self.scale(1.0 / len) } else { self }
    }
}

/// Quaternion in `xyzw` order (local to this module; see the module note).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Quat {
    #[cfg(test)]
    pub const IDENTITY: Self = Self { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    /// Conjugate, which is the inverse for a unit quaternion.
    pub fn conjugate(self) -> Self {
        Self { x: -self.x, y: -self.y, z: -self.z, w: self.w }
    }

    /// Rotate `v` by this (unit) quaternion.
    pub fn rotate(self, v: Vec3) -> Vec3 {
        let q = Vec3::new(self.x, self.y, self.z);
        let uv = q.cross(v);
        let uuv = q.cross(uv);
        Vec3::new(
            v.x + 2.0 * (self.w * uv.x + uuv.x),
            v.y + 2.0 * (self.w * uv.y + uuv.y),
            v.z + 2.0 * (self.w * uv.z + uuv.z),
        )
    }
}

/// One mesh vertex: local-space position plus UV.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub position: Vec3,
    /// `[u, v]`, each in `0..=1` (v = 0 at the top edge).
    pub uv: [f32; 2],
}

/// A generated panel mesh: `(SEGMENTS + 1) * 2` vertices (top and bottom
/// rows) and `SEGMENTS * 6` triangle indices.
#[derive(Clone, Debug, PartialEq)]
pub struct CurvedMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Number of horizontal segments used (always [`SEGMENTS`]).
    pub segments: usize,
    /// Cylinder radius used, or `None` when the panel is flat.
    pub radius: Option<f32>,
    pub width: f32,
    pub height: f32,
    /// Clamped curve value the mesh was built with, `0..=1`.
    pub curve: f32,
}

fn clamp_curve(curve: f32) -> f32 {
    if curve.is_finite() { curve.clamp(0.0, 1.0) } else { 0.0 }
}

/// Cylinder radius for `curve` in `0..=1`, or `None` when flat.
///
/// `curve == 0` is exactly flat. Otherwise the radius interpolates from
/// [`FLAT_RADIUS`] down to [`STRONG_RADIUS`] (1.2 m) at `curve == 1`.
pub fn radius_for(curve: f32) -> Option<f32> {
    let c = clamp_curve(curve);
    if c <= 0.0 {
        None
    } else {
        Some(FLAT_RADIUS + (STRONG_RADIUS - FLAT_RADIUS) * c)
    }
}

/// Cylinder composition layer that sits on the same surface as [`panel_mesh`].
///
/// The compositor samples the stream texture, so the curve does not resample
/// the desktop into the eye image. `None` when the panel is flat or the arc
/// does not fit OpenXR's central-angle range, and the caller keeps the mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CylinderLayer {
    /// Panel-local axis depth. The visible centre stays at the origin.
    pub axis_z: f32,
    pub radius: f32,
    pub central_angle: f32,
    pub aspect: f32,
}

pub fn cylinder_layer(width: f32, height: f32, curve: f32) -> Option<CylinderLayer> {
    let radius = radius_for(curve)?;
    if !(width.is_finite() && height.is_finite()) || width <= 1.0e-4 || height <= 1.0e-4 {
        return None;
    }
    let angle = width / radius;
    // OpenXR requires the central angle in (0, 2π].
    if !(0.01..=std::f32::consts::TAU).contains(&angle) {
        return None;
    }
    Some(CylinderLayer {
        axis_z: radius,
        radius,
        central_angle: angle,
        aspect: width / height,
    })
}

/// Horizontal segments in the eye-pass panel mesh (A2). At least 64 so
/// the curve is smooth at any width; the mesh is one draw, not strips.
pub use framedesktop_protocol::screen::CURVE_COLUMNS as EYE_MESH_SEGMENTS;
/// Vertical rows in the eye-pass panel mesh.
pub const EYE_MESH_ROWS: usize = 16;

/// Full grid mesh for the eye pass: `(cols + 1) * (rows + 1)` vertices
/// with continuous UVs across the whole panel (`u` 0→1 left-to-right,
/// `v` 0→1 top-to-bottom with no per-strip resets), plus triangle
/// indices. Flat when `curve <= 0` (every `z = 0`), otherwise wrapped
/// on the same cylinder as [`panel_mesh`].
pub fn panel_grid(width: f32, height: f32, curve: f32, cols: usize, rows: usize) -> (Vec<Vertex>, Vec<u32>) {
    let cols = cols.max(1);
    let rows = rows.max(1);
    let radius = radius_for(curve);
    let mut vertices = Vec::with_capacity((cols + 1) * (rows + 1));
    for row in 0..=rows {
        let v = row as f32 / rows as f32;
        let y = (0.5 - v) * height;
        for col in 0..=cols {
            let u = col as f32 / cols as f32;
            vertices.push(Vertex { position: surface_point(u, y, width, radius), uv: [u, v] });
        }
    }
    let stride = (cols + 1) as u32;
    let mut indices = Vec::with_capacity(cols * rows * 6);
    for row in 0..rows as u32 {
        for col in 0..cols as u32 {
            let tl = row * stride + col;
            let tr = tl + 1;
            let bl = tl + stride;
            let br = bl + 1;
            indices.extend_from_slice(&[tl, bl, tr, tr, bl, br]);
        }
    }
    (vertices, indices)
}

/// Minimum distance (metres, along the panel normal) a flat overlay
/// panel of `overlay_w` must sit in front of the desktop panel centre
/// plane so that every point of it is nearer the viewer than the curved
/// desktop surface behind it, plus the shared latched clearance.
#[cfg(test)]
pub fn min_front_offset_m(panel_w: f32, overlay_w: f32, curve: f32) -> f32 {
    framedesktop_protocol::screen::curved_surface_front_z(panel_w, overlay_w, curve)
        + framedesktop_protocol::screen::SETTINGS_CLEARANCE_M
}

/// Latched `+Z` offset along `chrome_normal` so a flat overlay of width
/// `overlay_w` anchored on `chrome` stays at least `clearance_m` in front of
/// BOTH `chrome`'s curved surface AND the live desktop screen surface (even
/// when the user pulls the screen closer, increases curve, tilts, or resizes
/// it while the menu is open). Clamps safely in front of `head_pos`.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn latched_front_offset_m(
    chrome_center: Vec3,
    chrome_right: Vec3,
    chrome_normal: Vec3,
    chrome_w: f32,
    chrome_curve: f32,
    live_center: Vec3,
    live_right: Vec3,
    live_up: Vec3,
    live_normal: Vec3,
    live_w: f32,
    live_h: f32,
    live_curve: f32,
    overlay_w: f32,
    clearance_m: f32,
    head_pos: Vec3,
) -> f32 {
    let clearance = if clearance_m.is_finite() { clearance_m.max(0.01) } else { 0.08 };
    let ow = if overlay_w.is_finite() { overlay_w.abs() } else { 0.0 };
    let base = framedesktop_protocol::screen::curved_surface_front_z(chrome_w, ow, chrome_curve)
        + clearance;
    let live_advance = live_center.sub(chrome_center).dot(chrome_normal);
    let live_analytic = if live_advance.is_finite() {
        live_advance
            + framedesktop_protocol::screen::curved_surface_front_z(live_w, ow, live_curve)
            + clearance
    } else {
        base
    };

    // Sample the live curved/tilted surface in world space and project into
    // `chrome`'s frame so any tilt, yaw, resize, pull-in, or curve change is
    // cleared with exact geometry.
    let live_radius = radius_for(clamp_curve(live_curve));
    let half_x = ow * 0.5 + 0.08;
    let half_h = if live_h.is_finite() { live_h.abs() * 0.5 } else { 0.0 };
    let lw = if live_w.is_finite() { live_w.abs() } else { 0.0 };
    let mut max_live_z = f32::NEG_INFINITY;
    const SAMPLES: usize = 24;
    for col in 0..=SAMPLES {
        let u = col as f32 / SAMPLES as f32;
        for y in [-half_h, 0.0, half_h] {
            let local = surface_point(u, y, lw, live_radius);
            let world = live_center
                .add(live_right.scale(local.x))
                .add(live_up.scale(local.y))
                .add(live_normal.scale(local.z));
            let rel = world.sub(chrome_center);
            let cx = rel.dot(chrome_right);
            let cz = rel.dot(chrome_normal);
            if cx.is_finite() && cz.is_finite() && cx.abs() <= half_x {
                max_live_z = max_live_z.max(cz);
            }
        }
    }
    let mut want = base.max(live_analytic);
    if max_live_z.is_finite() {
        want = want.max(max_live_z + clearance);
    }
    // Keep the latched overlay safely in front of the user's head even if the
    // screen is pulled right up to the viewer's face.
    let head_dist = head_pos.sub(chrome_center).dot(chrome_normal);
    if head_dist.is_finite() && head_dist > 0.0 {
        let max_front = (head_dist - framedesktop_protocol::screen::SETTINGS_MIN_VIEWER_M)
            .max(clearance);
        want = want.min(max_front);
    }
    want
}

/// Local-space surface point at arc parameter `u` and vertical `y`.
///
/// The panel wraps toward the viewer: its centre stays at `z = 0` and the
/// left/right edges move to positive `z` (closer to the viewer). Arc length
/// is preserved, so at radius `R` the half-angle is `width / (2R)` and a
/// point at arc offset `a` sits at `(R sin(a/R), y, R (1 - cos(a/R)))` on
/// the cylinder whose axis runs vertically through `(0, 0, R)`.
fn surface_point(u: f32, y: f32, width: f32, radius: Option<f32>) -> Vec3 {
    match radius {
        None => Vec3::new((u - 0.5) * width, y, 0.0),
        Some(r) => {
            let theta = (u - 0.5) * width / r;
            Vec3::new(r * theta.sin(), y, r * (1.0 - theta.cos()))
        }
    }
}

/// Generate the panel mesh for `width` x `height` metres and `curve`.
///
/// Layout: row `0` is the top edge (`v = 0`, `y = +height/2`), row `1` the
/// bottom edge (`v = 1`, `y = -height/2`); each row has `SEGMENTS + 1`
/// vertices from `u = 0` (left) to `u = 1` (right). With `curve == 0` every
/// vertex lies exactly on the plane `z = 0`.
pub fn panel_mesh(width: f32, height: f32, curve: f32) -> CurvedMesh {
    let curve = clamp_curve(curve);
    let radius = radius_for(curve);
    let mut vertices = Vec::with_capacity((SEGMENTS + 1) * 2);
    for row in 0..2 {
        let v = row as f32;
        let y = (0.5 - v) * height;
        for col in 0..=SEGMENTS {
            let u = col as f32 / SEGMENTS as f32;
            vertices.push(Vertex { position: surface_point(u, y, width, radius), uv: [u, v] });
        }
    }
    let cols = (SEGMENTS + 1) as u32;
    let mut indices = Vec::with_capacity(SEGMENTS * 6);
    for col in 0..SEGMENTS as u32 {
        let tl = col;
        let tr = col + 1;
        let bl = col + cols;
        let br = col + cols + 1;
        indices.extend_from_slice(&[tl, bl, tr, tr, bl, br]);
    }
    CurvedMesh { vertices, indices, segments: SEGMENTS, radius, width, height, curve }
}

/// Intersect a ray with one vertical chord segment of the curved panel.
///
/// The segment spans surface points at `u0..u1` (full height). Returns
/// `(t, s)` — ray distance and the `0..1` position along the chord — when
/// the hit's height is within `±height/2`.
fn ray_segment(
    origin: Vec3,
    dir: Vec3,
    u0: f32,
    u1: f32,
    width: f32,
    height: f32,
    radius: Option<f32>,
) -> Option<(f32, f32)> {
    let a = surface_point(u0, 0.0, width, radius);
    let b = surface_point(u1, 0.0, width, radius);
    // Chord plane: contains `a` and the vertical direction.
    let chord = b.sub(a);
    let normal = Vec3::new(0.0, 1.0, 0.0).cross(chord).normalized();
    let denom = dir.dot(normal);
    if denom.abs() < 1e-8 {
        return None;
    }
    let t = a.sub(origin).dot(normal) / denom;
    if t < 1e-6 {
        return None;
    }
    let point = origin.add(dir.scale(t));
    if point.y.abs() > height * 0.5 + 1e-6 {
        return None;
    }
    // Position along the chord, measured on the dominant horizontal axis.
    let s = if chord.x.abs() >= chord.z.abs() {
        (point.x - a.x) / chord.x
    } else {
        (point.z - a.z) / chord.z
    };
    if !(0.0..=1.0).contains(&s) {
        return None;
    }
    Some((t, s))
}

/// Intersect a world-space ray with the (possibly curved) panel.
///
/// `center` / `orientation` place the panel in the world; the ray is
/// transformed into panel-local space, flat panels are intersected with
/// the `z = 0` plane exactly, and curved panels are intersected against
/// the [`SEGMENTS`] chord planes of [`panel_mesh`], keeping the nearest
/// hit. Returns `(u, v, distance)` with `u, v in 0..=1` (v = 0 at the top)
/// and `distance` measured along `dir` (in world units when `dir` is
/// normalised), or `None` when the ray misses.
pub fn ray_panel_intersect(
    origin: Vec3,
    dir: Vec3,
    center: Vec3,
    orientation: Quat,
    width: f32,
    height: f32,
    curve: f32,
) -> Option<(f32, f32, f32)> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let inv = orientation.conjugate();
    let local_origin = inv.rotate(origin.sub(center));
    let local_dir = inv.rotate(dir);
    let curve = clamp_curve(curve);
    let radius = radius_for(curve);

    match radius {
        None => {
            // Exact flat case: single plane at z = 0.
            let hit = ray_segment(local_origin, local_dir, 0.0, 1.0, width, height, None)?;
            let point = local_origin.add(local_dir.scale(hit.0));
            let u = point.x / width + 0.5;
            let v = 0.5 - point.y / height;
            if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                Some((u, v, hit.0))
            } else {
                None
            }
        }
        Some(_) => {
            let mut best: Option<(f32, usize, f32)> = None; // (t, col, s)
            for col in 0..SEGMENTS {
                let u0 = col as f32 / SEGMENTS as f32;
                let u1 = (col + 1) as f32 / SEGMENTS as f32;
                if let Some((t, s)) = ray_segment(local_origin, local_dir, u0, u1, width, height, radius) {
                    if best.map_or(true, |(bt, _, _)| t < bt) {
                        best = Some((t, col, s));
                    }
                }
            }
            let (t, col, s) = best?;
            let point = local_origin.add(local_dir.scale(t));
            let u = (col as f32 + s) / SEGMENTS as f32;
            let v = 0.5 - point.y / height;
            if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                Some((u.clamp(0.0, 1.0), v, t))
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 2.4;
    const H: f32 = 1.0;
    const EPS: f32 = 1e-5;

    fn approx(actual: f32, expected: f32, eps: f32) {
        assert!((actual - expected).abs() <= eps, "expected {expected}, got {actual}");
    }

    fn vertex_at(mesh: &CurvedMesh, u_index: usize, row: usize) -> Vertex {
        mesh.vertices[row * (SEGMENTS + 1) + u_index]
    }

    #[test]
    fn flat_mesh_is_exactly_the_flat_quad() {
        let mesh = panel_mesh(W, H, 0.0);
        assert_eq!(mesh.radius, None);
        assert_eq!(mesh.vertices.len(), (SEGMENTS + 1) * 2);
        assert_eq!(mesh.indices.len(), SEGMENTS * 6);
        for v in &mesh.vertices {
            assert_eq!(v.position.z, 0.0, "flat vertex must lie exactly on z=0: {v:?}");
        }
        // Corners, in order: top-left, top-right, bottom-left, bottom-right.
        let tl = vertex_at(&mesh, 0, 0);
        assert_eq!(tl.position, Vec3::new(-W / 2.0, H / 2.0, 0.0));
        assert_eq!(tl.uv, [0.0, 0.0]);
        let tr = vertex_at(&mesh, SEGMENTS, 0);
        assert_eq!(tr.position, Vec3::new(W / 2.0, H / 2.0, 0.0));
        assert_eq!(tr.uv, [1.0, 0.0]);
        let bl = vertex_at(&mesh, 0, 1);
        assert_eq!(bl.position, Vec3::new(-W / 2.0, -H / 2.0, 0.0));
        assert_eq!(bl.uv, [0.0, 1.0]);
        let br = vertex_at(&mesh, SEGMENTS, 1);
        assert_eq!(br.position, Vec3::new(W / 2.0, -H / 2.0, 0.0));
        assert_eq!(br.uv, [1.0, 1.0]);
    }

    #[test]
    fn flat_mesh_columns_are_evenly_spaced_with_arc_uvs() {
        let mesh = panel_mesh(W, H, 0.0);
        for col in 0..=SEGMENTS {
            let v = vertex_at(&mesh, col, 0);
            let u = col as f32 / SEGMENTS as f32;
            approx(v.uv[0], u, EPS);
            approx(v.position.x, (u - 0.5) * W, 1e-6);
        }
    }

    #[test]
    fn eye_grid_has_64_plus_segments_and_continuous_uvs() {
        assert!(EYE_MESH_SEGMENTS >= 64);
        let (verts, indices) = panel_grid(W, H, 1.0, EYE_MESH_SEGMENTS, EYE_MESH_ROWS);
        assert_eq!(verts.len(), (EYE_MESH_SEGMENTS + 1) * (EYE_MESH_ROWS + 1));
        assert_eq!(indices.len(), EYE_MESH_SEGMENTS * EYE_MESH_ROWS * 6);
        // UVs run continuously 0->1 across the whole panel (no strip
        // resets), left to right and top to bottom.
        for row in 0..=EYE_MESH_ROWS {
            let mut prev_u = -1.0f32;
            for col in 0..=EYE_MESH_SEGMENTS {
                let v = &verts[row * (EYE_MESH_SEGMENTS + 1) + col];
                assert!(v.uv[0] > prev_u, "u must increase across a row");
                prev_u = v.uv[0];
                approx(v.uv[1], row as f32 / EYE_MESH_ROWS as f32, EPS);
            }
            assert_eq!(prev_u, 1.0);
        }
        // At max curve the edges come toward the viewer, centre stays.
        let mid = &verts[(EYE_MESH_SEGMENTS + 1) * (EYE_MESH_ROWS / 2) + EYE_MESH_SEGMENTS / 2];
        approx(mid.position.z, 0.0, EPS);
        let edge = &verts[(EYE_MESH_SEGMENTS + 1) * (EYE_MESH_ROWS / 2)];
        assert!(edge.position.z > 0.05, "edge z {}", edge.position.z);
        // Flat grid is exactly planar.
        let (flat, _) = panel_grid(W, H, 0.0, EYE_MESH_SEGMENTS, EYE_MESH_ROWS);
        assert!(flat.iter().all(|v| v.position.z == 0.0));
    }

    #[test]
    fn front_offset_clears_the_curved_surface_at_every_corner() {
        // An overlay (settings) panel of this width, placed flat at the
        // returned offset, must have all four corners nearer the viewer
        // (+Z local) than the TRUE curved desktop surface behind those same x.
        for overlay_w in [1.1f32, 1.6] {
            for curve in [0.0f32, 0.35, 1.0] {
                let offset = min_front_offset_m(W, overlay_w, curve);
                let radius = radius_for(curve);
                let half = overlay_w * 0.5;
                for sx in [-half, half] {
                    let surface_z = match radius {
                        None => 0.0,
                        Some(r) => r - (r * r - sx * sx).max(0.0).sqrt(),
                    };
                    assert!(
                        offset >= surface_z + framedesktop_protocol::screen::SETTINGS_CLEARANCE_M - 1e-4,
                        "w={overlay_w} curve={curve} corner x={sx}: offset={offset} vs true surface_z={surface_z}"
                    );
                }
            }
        }
        // More curve needs strictly more offset; flat needs the latched clearance.
        assert!(min_front_offset_m(W, 1.1, 1.0) > min_front_offset_m(W, 1.1, 0.35));
        approx(
            min_front_offset_m(W, 1.1, 0.0),
            framedesktop_protocol::screen::SETTINGS_CLEARANCE_M,
            EPS,
        );
    }

    #[test]
    fn latched_front_offset_tracks_live_pull_in_curve_and_tilt() {
        let right = Vec3::new(1.0, 0.0, 0.0);
        let up = Vec3::new(0.0, 1.0, 0.0);
        let normal = Vec3::new(0.0, 0.0, 1.0);
        let chrome_center = Vec3::new(0.0, 1.4, -2.1);
        let head = Vec3::new(0.0, 1.4, 0.0);
        let clearance = framedesktop_protocol::screen::SETTINGS_CLEARANCE_M;

        // Still flat screen stays cleanly at clearance.
        let still = latched_front_offset_m(
            chrome_center, right, normal, 3.0, 0.0,
            chrome_center, right, up, normal, 3.0, 1.7, 0.0,
            1.13, clearance, head,
        );
        approx(still, clearance, EPS);

        // Pulling live screen 0.9 m closer latches the settings menu 0.9 m + clearance forward.
        let pulled_center = Vec3::new(0.0, 1.4, -1.2);
        let pulled = latched_front_offset_m(
            chrome_center, right, normal, 3.0, 0.0,
            pulled_center, right, up, normal, 3.0, 1.7, 0.0,
            1.13, clearance, head,
        );
        assert!(pulled >= 0.9 + clearance - 1e-4, "pulled={pulled}");
        assert!(pulled <= 2.1 - framedesktop_protocol::screen::SETTINGS_MIN_VIEWER_M + 1e-4);

        // Curving the live screen while chrome stayed flat pushes the menu ahead of the curved edges.
        let curved = latched_front_offset_m(
            chrome_center, right, normal, 3.0, 0.0,
            chrome_center, right, up, normal, 3.0, 1.7, 1.0,
            1.13, clearance, head,
        );
        let true_edge = STRONG_RADIUS - (STRONG_RADIUS * STRONG_RADIUS - (1.13f32 * 0.5).powi(2)).sqrt();
        assert!(curved > true_edge + clearance, "curved={curved} vs edge={true_edge}");

        // Tilting the live screen forward pushes the menu past the protruding top/bottom edge.
        let tilt = 30.0f32.to_radians();
        let (st, ct) = tilt.sin_cos();
        let tilted_up = Vec3::new(0.0, ct, -st);
        let tilted_normal = Vec3::new(0.0, st, ct);
        let tilted = latched_front_offset_m(
            chrome_center, right, normal, 3.0, 0.0,
            chrome_center, right, tilted_up, tilted_normal, 3.0, 1.7, 0.0,
            1.13, clearance, head,
        );
        let edge_protrusion = (1.7 * 0.5) * st;
        assert!(tilted >= edge_protrusion + clearance - 1e-3, "tilted={tilted} vs {edge_protrusion}");
    }

    #[test]
    fn cylinder_layer_matches_the_mesh_and_stays_in_range() {
        assert!(cylinder_layer(1.6, 0.67, 0.0).is_none());
        let layer = cylinder_layer(1.6, 0.67, 0.95).unwrap();
        assert!((0.01..=std::f32::consts::TAU).contains(&layer.central_angle));
        assert!((layer.aspect - 1.6 / 0.67).abs() < 1.0e-4);
        let (verts, _) = panel_grid(1.6, 0.67, 0.95, 64, 2);
        let mid = &verts[65 + 32];
        approx(mid.position.x, 0.0, EPS);
        approx(mid.position.z, layer.axis_z - layer.radius, EPS);
        let edge = &verts[65];
        let theta = -layer.central_angle * 0.5;
        approx(edge.position.x, layer.radius * theta.sin(), EPS);
        approx(edge.position.z, layer.radius * (1.0 - theta.cos()), EPS);
    }

    #[test]
    fn radius_interpolates_and_zero_is_flat() {
        assert_eq!(radius_for(0.0), None);
        assert_eq!(radius_for(-1.0), None);
        approx(radius_for(1.0).unwrap(), STRONG_RADIUS, EPS);
        approx(radius_for(1.0).unwrap(), 1.2, EPS);
        let mid = radius_for(0.5).unwrap();
        approx(mid, (FLAT_RADIUS + STRONG_RADIUS) * 0.5, EPS);
        assert!(radius_for(0.25).unwrap() > mid && mid > radius_for(1.0).unwrap());
        assert_eq!(radius_for(5.0), radius_for(1.0), "curve clamps to 1");
    }

    #[test]
    fn strong_curve_edges_come_toward_the_viewer_symmetrically() {
        let mesh = panel_mesh(W, H, 1.0);
        approx(mesh.radius.unwrap(), 1.2, EPS);
        let centre = vertex_at(&mesh, SEGMENTS / 2, 0);
        let left = vertex_at(&mesh, 0, 0);
        let right = vertex_at(&mesh, SEGMENTS, 0);
        approx(centre.position.z, 0.0, EPS);
        assert!(
            left.position.z > centre.position.z + 0.05,
            "left edge z {} should be well toward the viewer of centre z {}",
            left.position.z,
            centre.position.z
        );
        assert!(right.position.z > centre.position.z + 0.05);
        // Symmetric wrap.
        approx(left.position.z, right.position.z, EPS);
        approx(left.position.x, -right.position.x, EPS);
        // Arc length is preserved, so the chord is narrower than the panel.
        assert!(right.position.x - left.position.x < W);
        assert!(right.position.x - left.position.x > 0.0);
        // Same bend on the bottom row.
        approx(vertex_at(&mesh, 0, 1).position.z, left.position.z, EPS);
        approx(vertex_at(&mesh, SEGMENTS, 1).position.z, right.position.z, EPS);
    }

    #[test]
    fn curved_mesh_uvs_still_span_the_full_panel() {
        let mesh = panel_mesh(W, H, 1.0);
        assert_eq!(vertex_at(&mesh, 0, 0).uv, [0.0, 0.0]);
        assert_eq!(vertex_at(&mesh, SEGMENTS, 0).uv, [1.0, 0.0]);
        assert_eq!(vertex_at(&mesh, 0, 1).uv, [0.0, 1.0]);
        assert_eq!(vertex_at(&mesh, SEGMENTS, 1).uv, [1.0, 1.0]);
        for (i, v) in mesh.vertices.iter().enumerate() {
            assert_eq!(v.uv[1], if i <= SEGMENTS { 0.0 } else { 1.0 });
        }
    }

    #[test]
    fn indices_form_valid_triangles_over_the_grid() {
        let mesh = panel_mesh(W, H, 0.5);
        let n = mesh.vertices.len() as u32;
        assert!(mesh.indices.iter().all(|&i| i < n));
        assert_eq!(mesh.indices.len() % 3, 0);
    }

    /// Ray from a viewer 2 m in front of a panel centred at the origin,
    /// aimed at local point `target`.
    fn ray_at(target: Vec3) -> (Vec3, Vec3) {
        let origin = Vec3::new(0.0, 0.0, 2.0);
        (origin, target.sub(origin).normalized())
    }

    #[test]
    fn centre_ray_hits_centre_uv_flat_and_curved() {
        for curve in [0.0, 0.5, 1.0] {
            let (origin, dir) = ray_at(Vec3::new(0.0, 0.0, 0.0));
            let (u, v, dist) = ray_panel_intersect(
                origin, dir, Vec3::new(0.0, 0.0, 0.0), Quat::IDENTITY, W, H, curve,
            )
            .unwrap_or_else(|| panic!("centre ray missed at curve {curve}"));
            approx(u, 0.5, 1e-4);
            approx(v, 0.5, 1e-4);
            approx(dist, 2.0, 1e-3);
        }
    }

    #[test]
    fn flat_corners_and_edges_hit_expected_uvs() {
        let centre = Vec3::new(0.0, 0.0, 0.0);
        for (target, eu, ev) in [
            (Vec3::new(-W / 2.0, H / 2.0, 0.0), 0.0, 0.0),  // top-left
            (Vec3::new(W / 2.0, H / 2.0, 0.0), 1.0, 0.0),   // top-right
            (Vec3::new(-W / 2.0, -H / 2.0, 0.0), 0.0, 1.0), // bottom-left
            (Vec3::new(W / 2.0, -H / 2.0, 0.0), 1.0, 1.0),  // bottom-right
            (Vec3::new(0.0, H / 2.0, 0.0), 0.5, 0.0),       // top-middle
        ] {
            let (origin, dir) = ray_at(target);
            let (u, v, _) = ray_panel_intersect(origin, dir, centre, Quat::IDENTITY, W, H, 0.0)
                .unwrap_or_else(|| panic!("ray to {target:?} missed"));
            approx(u, eu, 1e-4);
            approx(v, ev, 1e-4);
        }
    }

    #[test]
    fn curved_edge_ray_hits_expected_u() {
        let mesh = panel_mesh(W, H, 1.0);
        // Mid-height point of the right and left edges (average of rows).
        for (col, expected_u) in [(SEGMENTS, 1.0f32), (0, 0.0f32)] {
            let top = vertex_at(&mesh, col, 0).position;
            let bottom = vertex_at(&mesh, col, 1).position;
            let target = top.add(bottom).scale(0.5);
            assert!(target.z > 0.0, "curved edge should sit toward the viewer");
            let (origin, dir) = ray_at(target);
            let (u, v, _) = ray_panel_intersect(
                origin, dir, Vec3::new(0.0, 0.0, 0.0), Quat::IDENTITY, W, H, 1.0,
            )
            .unwrap_or_else(|| panic!("edge ray at col {col} missed"));
            // Segment-plane approximation: allow one segment of slack.
            approx(u, expected_u, 1.0 / SEGMENTS as f32 + 1e-3);
            approx(v, 0.5, 1e-3);
        }
    }

    #[test]
    fn curved_interior_ray_hits_expected_u() {
        // Aim at the surface point for u = 0.75, mid-height.
        let mesh = panel_mesh(W, H, 1.0);
        let col = (0.75 * SEGMENTS as f32) as usize;
        let top = vertex_at(&mesh, col, 0).position;
        let bottom = vertex_at(&mesh, col, 1).position;
        let target = top.add(bottom).scale(0.5);
        let (origin, dir) = ray_at(target);
        let (u, v, _) = ray_panel_intersect(
            origin, dir, Vec3::new(0.0, 0.0, 0.0), Quat::IDENTITY, W, H, 1.0,
        )
        .expect("interior curved ray missed");
        approx(u, 0.75, 1.0 / SEGMENTS as f32);
        approx(v, 0.5, 1e-3);
    }

    #[test]
    fn ray_uses_panel_centre_and_orientation() {
        // Panel placed 1.6 m ahead on -Z (identity) and on -X (yawed 90 deg
        // about Y: quaternion (0, sin(pi/4), 0, cos(pi/4))).
        let viewer = Vec3::new(0.0, 1.45, 0.0);
        let dir_fwd = Vec3::new(0.0, 0.0, -1.0);
        let hit = ray_panel_intersect(
            viewer, dir_fwd, Vec3::new(0.0, 1.45, -1.6), Quat::IDENTITY, W, H, 1.0,
        )
        .expect("forward ray missed placed panel");
        approx(hit.0, 0.5, 1e-3);
        approx(hit.1, 0.5, 1e-3);
        approx(hit.2, 1.6, 1e-3);

        let s = (std::f32::consts::FRAC_PI_4).sin();
        let c = (std::f32::consts::FRAC_PI_4).cos();
        let yaw90 = Quat { x: 0.0, y: s, z: 0.0, w: c };
        let hit = ray_panel_intersect(
            viewer,
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(-1.6, 1.45, 0.0),
            yaw90,
            W, H, 1.0,
        )
        .expect("sideways ray missed yawed panel");
        approx(hit.0, 0.5, 1e-3);
        approx(hit.1, 0.5, 1e-3);
        approx(hit.2, 1.6, 1e-3);
    }

    #[test]
    fn missing_rays_return_none() {
        let centre = Vec3::new(0.0, 0.0, 0.0);
        let viewer = Vec3::new(0.0, 0.0, 2.0);
        // Aimed above the panel.
        let (o, d) = (viewer, Vec3::new(0.0, 1.0, -0.5).normalized());
        assert_eq!(ray_panel_intersect(o, d, centre, Quat::IDENTITY, W, H, 0.0), None);
        assert_eq!(ray_panel_intersect(o, d, centre, Quat::IDENTITY, W, H, 1.0), None);
        // Aimed away from the panel.
        let away = Vec3::new(0.0, 0.0, 1.0);
        assert_eq!(ray_panel_intersect(viewer, away, centre, Quat::IDENTITY, W, H, 0.0), None);
        assert_eq!(ray_panel_intersect(viewer, away, centre, Quat::IDENTITY, W, H, 1.0), None);
    }
}
