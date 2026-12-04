//! Panel grab kinematics, ray-plane intersection, placement deltas,
//! and two-hand span scaling for the SteamVR scene.

use super::mesh::{add, dot, normalize, panel_basis, panel_center, scale, sub};
use super::STANDING_Y;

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

/// Grab frozen when the grip went down on a hit.
#[derive(Clone, Copy, Debug)]
pub struct GripGrab {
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandSample {
    pub origin: [f32; 3],
    pub forward: [f32; 3],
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

/// Move from the pose frozen in `grab`, without rotating yaw. Used by the
/// Move icon above the screen so sweeping the arm left/right/up/down/in/out
/// never twists the screen orientation.
pub fn move_place(grab: GripGrab, origin: [f32; 3]) -> PanelTarget {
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
        yaw_deg: grab.yaw_deg,
        width_m: grab.width_m,
        panel_height_m: fallback.panel_height_m,
    }
}

/// Snapshot a `GripGrab` directly from the current panel pose and hand origin
/// (used by the Move tool icon above the panel, whose ray intentionally hits
/// the tool strip rather than the desktop rectangle below it).
pub fn grip_from_target(target: PanelTarget, origin: [f32; 3], hand_yaw: f32) -> GripGrab {
    GripGrab {
        along: target.distance_m.max(0.05),
        origin,
        x_m: target.x_m,
        height_m: target.height_m,
        distance_m: target.distance_m,
        yaw_deg: target.yaw_deg,
        tilt_deg: target.tilt_deg,
        width_m: target.width_m,
        hand_yaw,
    }
}

/// Move from the pose frozen in `grab`. Pulling the hand back, toward the
/// viewer, brings the screen closer. Twisting the aim past a small angle yaws it.
pub fn grip_place(grab: GripGrab, origin: [f32; 3], hand_yaw: f32) -> PanelTarget {
    let mut placed = move_place(grab, origin);
    if origin.iter().all(|value| value.is_finite()) && grab.origin.iter().all(|value| value.is_finite()) {
        placed.yaw_deg = yaw_after_twist(grab.yaw_deg, grab.hand_yaw, hand_yaw);
    }
    placed
}

fn yaw_after_twist(panel_yaw: f32, hand_yaw_at_grab: f32, hand_yaw: f32) -> f32 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degrees_from_metres_and_grip_place_handle_non_finite_inputs() {
        let deg = degrees_from_metres(2.0, 4.0);
        assert!((deg - 90.0).abs() < 1e-3);
        assert_eq!(degrees_from_metres(f32::NAN, f32::NAN), 0.0);

        let grab = GripGrab {
            along: 2.0,
            origin: [0.0, 1.2, -0.5],
            x_m: 0.25,
            height_m: 0.1,
            distance_m: 3.5,
            yaw_deg: 15.0,
            tilt_deg: 0.0,
            width_m: 2.0,
            hand_yaw: 0.0,
        };
        let fallback = grip_place(grab, [f32::NAN, 1.2, -0.5], 0.0);
        assert_eq!((fallback.x_m, fallback.height_m, fallback.distance_m), (0.25, 0.1, 3.5));
        assert_eq!(placement_delta(0.0, 0.0, [f32::NAN, 0.0, 0.0]), (0.0, 0.0, 0.0));
    }
}
