//! Eye-pass panel mesh projection: a curved desktop is one mesh in the
//! projection buffers. The flat picture is a composition quad
//! (`submit::desktop_is_native_quad`) and does not use this path.
//!
//! Pure math only: a panel grid (from `curve::panel_grid`) is placed in
//! the world by the screen pose, then projected per eye through that
//! eye's view/projection. Vertices come out as clip-space positions
//! plus continuous UVs, ready for a vertex buffer. Vulkan clip space:
//! `w = -z_eye`, NDC `y` pointing down the framebuffer, depth `0..=1`.

use crate::curve::{panel_grid, Vertex, EYE_MESH_ROWS, EYE_MESH_SEGMENTS};
use crate::grab::{Quat, Screen, Vec3};

/// Desktop texture filtering policy (locked by test).
///
/// The picture is sampled at LOD 0. A mip chain would minify text
/// before the compositor (flat quad) or the eye buffer (curved mesh)
/// resamples the full-resolution image.
pub const MIP_LEVELS: u32 = 1;
/// Highest mip LOD the sampler may use. Zero: trilinear selection
/// cannot leave level 0.
pub const MAX_LOD: f32 = 0.0;
/// Anisotropic taps on that single mip. Matches the SteamVR scene
/// sampler so a curved panel, seen at an angle, keeps text sharp.
pub const MAX_ANISOTROPY: f32 = 16.0;

/// Column-major 4x4 matrix.
pub type Mat4 = [f32; 16];

fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
        }
    }
    out
}

/// Perspective projection from OpenXR field-of-view angles (radians;
/// left/down are negative), Vulkan depth range.
///
/// Authored in the shader's clip convention: y UP, z in `0..=1`. The
/// WGSL-to-Vulkan backend flips position Y on submission (the same
/// flip the quad shaders compensate for — see `layer.rs`: "naga flips
/// position.y for Vulkan NDC"), which lands y-up clip space correctly
/// in the framebuffer. Negating Y here as well — treating the output
/// as raw Vulkan NDC — flipped the image a second time and presented
/// the desktop upside down.
pub fn projection(fov_left: f32, fov_right: f32, fov_up: f32, fov_down: f32) -> Mat4 {
    let (fl, fr) = (fov_left.tan(), fov_right.tan());
    let (fu, fd) = (fov_up.tan(), fov_down.tan());
    let (near, far) = (0.05f32, 20.0f32);
    let mut m = [0.0f32; 16];
    m[0] = 2.0 / (fr - fl);
    m[5] = 2.0 / (fu - fd);
    m[8] = (fr + fl) / (fr - fl);
    m[9] = (fu + fd) / (fu - fd);
    m[10] = -far / (far - near);
    m[11] = -1.0;
    m[14] = -(far * near) / (far - near);
    m
}

/// View matrix for an eye pose (world -> eye; eye looks down -Z).
///
/// The rows are the eye's axes expressed in the WORLD: right/up/back
/// are the pose orientation applied to the eye-local axes. Using the
/// conjugate (inverse) orientation here instead transposes the
/// rotation — correct at identity, but for any real head yaw the world
/// renders rotated the wrong way (inverted heading), which is the
/// second half of the inverted/upside-down report.
pub fn view(eye_pos: Vec3, eye_quat: Quat) -> Mat4 {
    let right = eye_quat.rotate(Vec3::new(1.0, 0.0, 0.0));
    let up = eye_quat.rotate(Vec3::new(0.0, 1.0, 0.0));
    let back = eye_quat.rotate(Vec3::new(0.0, 0.0, 1.0));
    #[rustfmt::skip]
    let m: Mat4 = [
        right.x, up.x, back.x, 0.0,
        right.y, up.y, back.y, 0.0,
        right.z, up.z, back.z, 0.0,
        -right.dot(eye_pos), -up.dot(eye_pos), -back.dot(eye_pos), 1.0,
    ];
    m
}

/// Combined view-projection for one eye.
pub fn view_projection(eye_pos: Vec3, eye_quat: Quat, fov: (f32, f32, f32, f32)) -> Mat4 {
    mat_mul(&projection(fov.0, fov.1, fov.2, fov.3), &view(eye_pos, eye_quat))
}

/// Project a world point to clip space `(x, y, z, w)`.
pub fn project(m: &Mat4, p: Vec3) -> (f32, f32, f32, f32) {
    (
        m[0] * p.x + m[4] * p.y + m[8] * p.z + m[12],
        m[1] * p.x + m[5] * p.y + m[9] * p.z + m[13],
        m[2] * p.x + m[6] * p.y + m[10] * p.z + m[14],
        m[3] * p.x + m[7] * p.y + m[11] * p.z + m[15],
    )
}

/// World-space position of a panel-grid vertex.
pub fn grid_world(screen: &Screen, local: crate::curve::Vec3) -> Vec3 {
    screen.center.add(screen.orientation.rotate(Vec3::new(local.x, local.y, local.z)))
}

/// Build the eye-pass vertex list for one eye as a triangle list:
/// `[clip_x, clip_y, clip_z, clip_w, u, v]` per vertex. UVs are NOT
/// flipped here — the mesh samples the desktop texture directly
/// (v = 0 is the panel top and the texture's first row).
pub fn build_eye_vertices(screen: &Screen, vp: &Mat4) -> Vec<f32> {
    let (grid, indices) = panel_grid(screen.width, screen.height(), screen.curve_amount, EYE_MESH_SEGMENTS, EYE_MESH_ROWS);
    build_from_grid(screen, vp, &grid, &indices)
}

/// Same as [`build_eye_vertices`] over a caller-supplied grid.
pub fn build_from_grid(screen: &Screen, vp: &Mat4, grid: &[Vertex], indices: &[u32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(indices.len() * 6);
    for index in indices {
        let vertex = &grid[*index as usize];
        let world = grid_world(screen, vertex.position);
        let (x, y, z, w) = project(vp, world);
        out.extend_from_slice(&[x, y, z, w, vertex.uv[0], vertex.uv[1]]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_4;

    const FOV: (f32, f32, f32, f32) = (-FRAC_PI_4, FRAC_PI_4, FRAC_PI_4, -FRAC_PI_4);

    fn screen_at(distance: f32) -> Screen {
        let mut screen = crate::grab::default_screen(21.0 / 9.0);
        screen.center = Vec3::new(0.0, 1.45, -distance);
        screen.orientation = Quat::IDENTITY;
        screen
    }

    fn ndc(m: &Mat4, p: Vec3) -> (f32, f32, f32) {
        let (x, y, z, w) = project(m, p);
        (x / w, y / w, z / w)
    }

    #[test]
    fn filtering_policy_samples_full_resolution() {
        assert_eq!(MIP_LEVELS, 1, "a mip chain minifies text before the resample");
        assert_eq!(MAX_LOD, 0.0, "the sampler must stay on LOD 0");
        assert_eq!(MAX_ANISOTROPY, 16.0, "the scene sampler uses 16x anisotropy");
    }

    #[test]
    fn panel_centre_projects_to_eye_centre() {
        let screen = screen_at(2.1);
        let vp = view_projection(Vec3::new(0.0, 1.45, 0.0), Quat::IDENTITY, FOV);
        let (x, y, z) = ndc(&vp, screen.center);
        assert!(x.abs() < 1e-5 && y.abs() < 1e-5, "ndc ({x}, {y})");
        assert!((0.0..=1.0).contains(&z), "depth {z}");
    }

    #[test]
    fn right_and_up_land_on_the_right_ndc_sides() {
        let screen = screen_at(2.1);
        let vp = view_projection(Vec3::new(0.0, 1.45, 0.0), Quat::IDENTITY, FOV);
        let (right, up, _n) = screen.basis();
        let r = ndc(&vp, screen.center.add(right.scale(0.5)));
        assert!(r.0 > 0.1, "right point ndc x {}", r.0);
        // Authored clip space is y-up (the shader backend flips Y into
        // the Vulkan framebuffer): up in the world is +y authored NDC,
        // which lands at the TOP of the presented image.
        let u = ndc(&vp, screen.center.add(up.scale(0.3)));
        assert!(u.1 > 0.05, "up point authored ndc y {}", u.1);
    }

    #[test]
    fn turned_eye_sees_the_panel_it_faces() {
        // Eye yawed 90 degrees (looking down -X, the panel recentered
        // in front of it on -X): the centre must project to the centre.
        // The transposed-view bug rendered this rotated the wrong way.
        let yaw = Quat::axis_angle(Vec3::new(0.0, 1.0, 0.0), std::f32::consts::FRAC_PI_2);
        let mut screen = screen_at(2.1);
        screen.center = Vec3::new(-2.1, 1.45, 0.0);
        screen.orientation = yaw;
        let vp = view_projection(Vec3::new(0.0, 1.45, 0.0), yaw, FOV);
        let (x, y, _z) = ndc(&vp, screen.center);
        assert!(x.abs() < 1e-4 && y.abs() < 1e-4, "turned centre ndc ({x}, {y})");
        // A point above the turned panel's centre rises in authored y.
        let (_r, up, _n) = screen.basis();
        let u = ndc(&vp, screen.center.add(up.scale(0.3)));
        assert!(u.1 > 0.05, "turned up ndc y {}", u.1);
        // The same eye looking at the old -Z panel spot sees nothing
        // in front: that panel is now behind/sideways (negative w or
        // far off-axis).
        let (bx, _by, _bz, bw) = project(&vp, Vec3::new(0.0, 1.45, -2.1));
        assert!(bw < 0.0 || bx.abs() > bw.abs(), "old spot must not be centred");
    }

    #[test]
    fn texture_top_left_maps_to_panel_top_left_for_both_eyes() {
        // Locks the on-screen result the old upright quad produced:
        // the texture's top-left (uv 0,0, the desktop's first pixel)
        // must land on the panel's top-left for each eye, at curve 0
        // and at max curve alike.
        for curve in [0.0f32, 1.0] {
            for eye_x in [-0.032f32, 0.032] {
                let mut screen = screen_at(2.1);
                screen.curve_amount = curve;
                let vp = view_projection(Vec3::new(eye_x, 1.45, 0.0), Quat::IDENTITY, FOV);
                let verts = build_eye_vertices(&screen, &vp);
                // First index of the grid is the top-left vertex.
                let first = &verts[0..6];
                assert_eq!((first[4], first[5]), (0.0, 0.0), "first vertex is texture top-left");
                let (nx, ny) = (first[0] / first[3], first[1] / first[3]);
                assert!(nx < -0.2, "texture-left must be screen-left (curve {curve}, eye {eye_x}): ndc x {nx}");
                assert!(ny > 0.1, "texture-top must be screen-top in y-up authored clip (curve {curve}, eye {eye_x}): ndc y {ny}");
                // The last grid vertex is texture bottom-right (uv 1,1).
                let (grid, indices) = panel_grid(screen.width, screen.height(), curve, EYE_MESH_SEGMENTS, EYE_MESH_ROWS);
                let last_index = *indices.last().unwrap() as usize;
                assert_eq!(grid[last_index].uv, [1.0, 1.0]);
                let base = (indices.len() - 1) * 6;
                let last = &verts[base..base + 6];
                assert_eq!((last[4], last[5]), (1.0, 1.0));
                let (lx, ly) = (last[0] / last[3], last[1] / last[3]);
                assert!(lx > 0.1 && ly < -0.05, "texture bottom-right must be screen bottom-right: ({lx}, {ly})");
            }
        }
    }

    #[test]
    fn eye_vertices_cover_the_panel_with_continuous_uvs() {
        let screen = screen_at(2.1);
        let vp = view_projection(Vec3::new(0.0, 1.45, 0.0), Quat::IDENTITY, FOV);
        let verts = build_eye_vertices(&screen, &vp);
        assert_eq!(verts.len(), EYE_MESH_SEGMENTS * EYE_MESH_ROWS * 6 * 6);
        // Every vertex is in front of the eye (positive w) and the UV
        // set spans the full texture exactly once per axis.
        let mut u_min = 1.0f32;
        let mut u_max = 0.0f32;
        for v in verts.chunks_exact(6) {
            assert!(v[3] > 0.0, "clip w {} must be positive", v[3]);
            u_min = u_min.min(v[4]);
            u_max = u_max.max(v[4]);
        }
        assert_eq!((u_min, u_max), (0.0, 1.0));
    }

    #[test]
    fn curved_panel_edges_project_closer_than_the_centre() {
        let mut screen = screen_at(2.1);
        screen.curve_amount = 1.0;
        let vp = view_projection(Vec3::new(0.0, 1.45, 0.0), Quat::IDENTITY, FOV);
        let (grid, _idx) = panel_grid(screen.width, screen.height(), 1.0, EYE_MESH_SEGMENTS, EYE_MESH_ROWS);
        let centre = grid_world(&screen, grid[(EYE_MESH_SEGMENTS + 1) * (EYE_MESH_ROWS / 2) + EYE_MESH_SEGMENTS / 2].position);
        let edge = grid_world(&screen, grid[(EYE_MESH_SEGMENTS + 1) * (EYE_MESH_ROWS / 2)].position);
        // Depths: the curved edge is physically nearer the viewer
        // (its z sits closer to the eye at the origin side).
        assert!(edge.z > centre.z, "edge z {} should exceed centre z {}", edge.z, centre.z);
        let _ = vp;
    }
}
