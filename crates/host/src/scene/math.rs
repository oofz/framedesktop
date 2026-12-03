//! Row-major matrices and vec3 helpers for the scene.
use openvr_sys as sys;

/// Row-major 4x4. Column vectors transform as `M * v`.
pub(super) type Mat4 = [[f32; 4]; 4];

pub(super) fn identity() -> Mat4 {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub(super) fn mul(a: Mat4, b: Mat4) -> Mat4 {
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
pub(super) fn apply(m: Mat4, v: [f32; 4]) -> [f32; 4] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3] * v[3],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3] * v[3],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3] * v[3],
        m[3][0] * v[0] + m[3][1] * v[1] + m[3][2] * v[2] + m[3][3] * v[3],
    ]
}

pub(super) fn from_hmd34(m: &sys::HmdMatrix34_t) -> Mat4 {
    [
        [m.m[0][0], m.m[0][1], m.m[0][2], m.m[0][3]],
        [m.m[1][0], m.m[1][1], m.m[1][2], m.m[1][3]],
        [m.m[2][0], m.m[2][1], m.m[2][2], m.m[2][3]],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub(super) fn from_hmd44(m: &sys::HmdMatrix44_t) -> Mat4 {
    [
        [m.m[0][0], m.m[0][1], m.m[0][2], m.m[0][3]],
        [m.m[1][0], m.m[1][1], m.m[1][2], m.m[1][3]],
        [m.m[2][0], m.m[2][1], m.m[2][2], m.m[2][3]],
        [m.m[3][0], m.m[3][1], m.m[3][2], m.m[3][3]],
    ]
}

pub(super) fn invert_rigid(m: Mat4) -> Mat4 {
    let mut out = identity();
    out[0][0] = m[0][0];
    out[0][1] = m[1][0];
    out[0][2] = m[2][0];
    out[1][0] = m[0][1];
    out[1][1] = m[1][1];
    out[1][2] = m[2][1];
    out[2][0] = m[0][2];
    out[2][1] = m[1][2];
    out[2][2] = m[2][2];
    let t = [m[0][3], m[1][3], m[2][3]];
    out[0][3] = -(out[0][0] * t[0] + out[0][1] * t[1] + out[0][2] * t[2]);
    out[1][3] = -(out[1][0] * t[0] + out[1][1] * t[1] + out[1][2] * t[2]);
    out[2][3] = -(out[2][0] * t[0] + out[2][1] * t[1] + out[2][2] * t[2]);
    out
}

pub(super) fn view_matrix(eye_to_head: Mat4, device_to_standing: Mat4) -> Mat4 {
    mul(invert_rigid(eye_to_head), invert_rigid(device_to_standing))
}

pub(super) fn view_projection(projection: Mat4, eye_to_head: Mat4, device_to_standing: Mat4) -> Mat4 {
    mul(projection, view_matrix(eye_to_head, device_to_standing))
}

/// HLSL reads a default `float4x4` as column-major and multiplies `M * v`.
pub(super) fn column_major(m: Mat4) -> [f32; 16] {
    let mut out = [0.0; 16];
    for column in 0..4 {
        for row in 0..4 {
            out[column * 4 + row] = m[row][column];
        }
    }
    out
}
pub(super) fn ray_point(origin: [f32; 3], dir: [f32; 3], metres: f32) -> [f32; 3] {
    let dir = unit3(dir).unwrap_or([0.0, 0.0, -1.0]);
    let metres = if metres.is_finite() { metres.clamp(0.05, 8.0) } else { 4.0 };
    add3(origin, scale3(dir, metres))
}

pub(super) fn local_ray(model: Mat4, origin: [f32; 3], dir: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let inv = invert_rigid(model);
    (transform_point(inv, origin), transform_dir(inv, dir))
}

pub(super) fn transform_point(m: Mat4, p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2] + m[0][3],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2] + m[1][3],
        m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2] + m[2][3],
    ]
}

pub(super) fn transform_dir(m: Mat4, d: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * d[0] + m[0][1] * d[1] + m[0][2] * d[2],
        m[1][0] * d[0] + m[1][1] * d[1] + m[1][2] * d[2],
        m[2][0] * d[0] + m[2][1] * d[1] + m[2][2] * d[2],
    ]
}

pub(super) fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(super) fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(super) fn scale3(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

pub(super) fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(super) fn unit3(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len < 1e-6 { None } else { Some(scale3(v, 1.0 / len)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_major_puts_translation_in_the_last_column() {
        let mut matrix = identity();
        matrix[0][3] = 4.0;
        let packed = column_major(matrix);
        assert_eq!(packed[0], 1.0);
        assert_eq!(packed[12], 4.0);
    }

    #[test]
    fn rigid_inverse_returns_a_point_to_its_origin() {
        let mut model = identity();
        model[0][3] = 2.0;
        model[1][3] = -3.0;
        model[2][3] = 4.0;
        let back = mul(invert_rigid(model), model);
        for row in 0..4 {
            for col in 0..4 {
                let want = if row == col { 1.0 } else { 0.0 };
                assert!((back[row][col] - want).abs() < 1e-5, "{back:?}");
            }
        }
    }

    #[test]
    fn ray_point_clamps_the_reach() {
        let point = ray_point([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], 100.0);
        assert!((point[2] + 8.0).abs() < 1e-4);
        let near = ray_point([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], 0.0);
        assert!((near[2] + 0.05).abs() < 1e-4);
    }
}
