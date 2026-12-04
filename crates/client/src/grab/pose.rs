//! Screen pose kinematics, grip motion math, and layout-tool gain curves.

use super::math::{Quat, Vec3};

const PLANE_GAIN: f32 = 3.0;
const DISTANCE_GAIN: f32 = 4.0;
const DEPTH_DEADZONE_M: f32 = 0.015;
/// Wrist turn inside this angle does not rotate the screen. Matches the scene.
const YAW_DEADZONE_DEG: f32 = 12.0;
const X_MIN: f32 = -8.0;
const X_MAX: f32 = 8.0;

/// Metres of distance per metre of hand travel along the panel normal.
pub const DISTANCE_TOOL_GAIN: (f32, f32) = (2.0, 20.0);
/// Metres of height per metre of hand travel along the panel up.
pub const HEIGHT_TOOL_GAIN: (f32, f32) = (1.5, 12.0);
/// Degrees of orbit per metre of hand travel along the panel right.
pub const PAN_TOOL_GAIN_DEG: (f32, f32) = (60.0, 600.0);
/// Pan orbits the screen around the user up to this far either way.
pub const PAN_LIMIT_DEG: f32 = 180.0;

/// Placement the scene stores as `scene_x_m`, `scene_height_m`, `scene_distance_m`,
/// plus yaw. `basis_yaw` is radians and only rotates that frame, so a recenter
/// still faces the head. Defaults stay the client's (width 80 is applied from
/// settings, distance 2.1, curve 0).
#[derive(Clone, Copy, Debug)]
pub(super) struct ScreenPose {
    pub(super) x_m: f32,
    pub(super) height_m: f32,
    pub(super) distance_m: f32,
    pub(super) tilt_deg: f32,
    pub(super) yaw_deg: f32,
    pub(super) width_deg: f32,
    pub(super) basis_yaw: f32,
}

/// Grip frozen when squeeze or the Move tool went down. The shift is from
/// the hand, the same way the scene's `grip_place` moves the centre.
#[derive(Clone, Copy, Debug)]
pub(super) struct GripGrab {
    pub(super) hand: usize,
    pub(super) origin: Vec3,
    pub(super) start_center: Vec3,
    pub(super) start_yaw: f32,
    pub(super) hand_yaw: f32,
    pub(super) width_m: f32,
    pub(super) normal: Vec3,
}

/// Tool travel for `travel_m` of hand travel: `base` per metre for small
/// motions, rising by `boost` per metre moved, so a short reach is precise
/// and a long one crosses the room.
pub fn tool_gain(travel_m: f32, (base, boost): (f32, f32)) -> f32 {
    if travel_m.is_finite() {
        travel_m * (base + boost * travel_m.abs())
    } else {
        0.0
    }
}

fn yaw_quat(rad: f32) -> Quat {
    Quat::axis_angle(Vec3::new(0.0, 1.0, 0.0), rad)
}

pub(super) fn pose_center(pose: &ScreenPose) -> Vec3 {
    let local = Vec3::new(
        pose.x_m,
        crate::screen::DEFAULT_EYE_HEIGHT + pose.height_m,
        -pose.distance_m,
    );
    yaw_quat(pose.basis_yaw).rotate(local)
}

pub(super) fn pose_orientation(pose: &ScreenPose) -> Quat {
    let tilt = Quat::axis_angle(Vec3::new(1.0, 0.0, 0.0), pose.tilt_deg.to_radians());
    yaw_quat(pose.yaw_deg.to_radians()).multiply(tilt)
}

fn to_basis(v: Vec3, basis_yaw: f32) -> Vec3 {
    yaw_quat(-basis_yaw).rotate(v)
}

fn decompose_center(center: Vec3, basis_yaw: f32) -> (f32, f32, f32) {
    let local = to_basis(center, basis_yaw);
    (local.x, local.y - crate::screen::DEFAULT_EYE_HEIGHT, -local.z)
}

pub(super) fn aim_yaw(dir: Vec3) -> f32 {
    dir.x.atan2(-dir.z).to_degrees()
}

pub(super) fn wrap_deg(value: f32) -> f32 {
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

fn yaw_after_twist(panel_yaw: f32, hand_yaw_at_grab: f32, hand_yaw: f32) -> f32 {
    let delta = wrap_deg(hand_yaw - hand_yaw_at_grab);
    if delta.abs() < YAW_DEADZONE_DEG {
        return wrap_deg(panel_yaw);
    }
    wrap_deg(panel_yaw + delta.signum() * (delta.abs() - YAW_DEADZONE_DEG))
}

pub(super) fn clamp_distance(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(crate::screen::MIN_DISTANCE, crate::screen::MAX_DISTANCE)
    } else {
        crate::screen::DEFAULT_DISTANCE
    }
}

pub(super) fn clamp_height(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(
            crate::screen::MIN_HEIGHT_OFFSET,
            crate::screen::MAX_HEIGHT_OFFSET,
        )
    } else {
        0.0
    }
}

fn clamp_x(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(X_MIN, X_MAX)
    } else {
        0.0
    }
}

pub(super) fn clamp_width_deg(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(
            crate::screen::MIN_ANGULAR_WIDTH_DEG,
            crate::screen::MAX_ANGULAR_WIDTH_DEG,
        )
    } else {
        crate::screen::MIN_ANGULAR_WIDTH_DEG
    }
}

/// Angular width scales with the distance between the two controllers.
/// A still pair does not jump the width. Matches the scene.
pub(super) fn width_from_hand_span(
    base_deg: f32,
    base_span_m: f32,
    span_m: f32,
    min_deg: f32,
    max_deg: f32,
) -> f32 {
    let fallback = if base_deg.is_finite() {
        base_deg.clamp(min_deg, max_deg)
    } else {
        min_deg
    };
    if !span_m.is_finite() || !base_span_m.is_finite() || base_span_m < 1e-3 {
        return fallback;
    }
    let scaled = base_deg * (span_m / base_span_m);
    if scaled.is_finite() {
        scaled.clamp(min_deg, max_deg)
    } else {
        fallback
    }
}

pub(super) fn hand_span(a: Vec3, b: Vec3) -> f32 {
    let delta = a.sub(b);
    (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt()
}

/// Translate the screen from the pose frozen in `grab` without rotating yaw.
/// Used by the Move icon above the screen so sweeping the arm sideways never
/// twists the screen orientation.
pub(super) fn apply_move_motion(pose: &mut ScreenPose, grab: &GripGrab, hand: Vec3) {
    let center = grab
        .start_center
        .add(grip_shift(grab.normal, grab.origin, hand));
    let (x_m, height_m, distance_m) = decompose_center(center, pose.basis_yaw);
    pose.x_m = clamp_x(x_m);
    pose.height_m = clamp_height(height_m);
    pose.distance_m = clamp_distance(distance_m);
    pose.width_deg = clamp_width_deg(crate::screen::angular_for_width(
        grab.width_m,
        pose.distance_m,
    ));
}

pub(super) fn apply_grip_motion(pose: &mut ScreenPose, grab: &GripGrab, hand: Vec3, dir: Vec3) {
    apply_move_motion(pose, grab, hand);
    pose.yaw_deg = yaw_after_twist(grab.start_yaw, grab.hand_yaw, aim_yaw(dir));
}

/// Plane motion is tripled and depth is quadrupled, with a small depth
/// deadzone, matching the scene grip.
fn grip_shift(normal: Vec3, hand_origin: Vec3, origin: Vec3) -> Vec3 {
    let delta = origin.sub(hand_origin);
    let along = delta.dot(normal);
    let along = if along.is_finite() { along } else { 0.0 };
    let depth = if along.abs() < DEPTH_DEADZONE_M {
        0.0
    } else {
        along.signum() * (along.abs() - DEPTH_DEADZONE_M)
    };
    let plane = delta.sub(normal.scale(along));
    plane
        .scale(PLANE_GAIN)
        .add(normal.scale(depth * DISTANCE_GAIN))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grip_shift_matches_the_scene_gains() {
        let normal = Vec3::new(0.0, 0.0, 1.0);
        let start = Vec3::new(0.0, 1.0, 0.0);
        let shift = grip_shift(normal, start, Vec3::new(0.1, 1.0, 0.1));
        assert!((shift.x - 0.3).abs() < 1e-4, "{shift:?}");
        assert!((shift.z - 0.34).abs() < 1e-4, "{shift:?}");
        let held = grip_shift(normal, start, Vec3::new(0.0, 1.0, 0.01));
        assert_eq!(held.z, 0.0);
    }

    #[test]
    fn tool_gain_is_fine_near_the_hand_and_far_reaching() {
        assert!(
            tool_gain(0.01, DISTANCE_TOOL_GAIN) < 0.03,
            "a centimetre stays a few centimetres"
        );
        assert!(
            tool_gain(0.5, DISTANCE_TOOL_GAIN)
                >= crate::screen::MAX_DISTANCE - crate::screen::DEFAULT_DISTANCE - 2.0
        );
        assert!(tool_gain(0.5, HEIGHT_TOOL_GAIN) >= crate::screen::MAX_HEIGHT_OFFSET);
        assert!(tool_gain(0.5, PAN_TOOL_GAIN_DEG) >= PAN_LIMIT_DEG);
        assert_eq!(
            tool_gain(-0.2, HEIGHT_TOOL_GAIN),
            -tool_gain(0.2, HEIGHT_TOOL_GAIN)
        );
        let mut last = 0.0;
        for step in 1..50 {
            let out = tool_gain(step as f32 * 0.01, DISTANCE_TOOL_GAIN);
            assert!(out > last);
            last = out;
        }
        assert_eq!(tool_gain(f32::NAN, DISTANCE_TOOL_GAIN), 0.0);
    }

    #[test]
    fn wrap_deg_and_yaw_twist_respect_deadzone_and_non_finite() {
        assert_eq!(wrap_deg(f32::NAN), 0.0);
        assert!((wrap_deg(270.0) + 90.0).abs() < 1e-4);
        assert!((wrap_deg(-270.0) - 90.0).abs() < 1e-4);
        assert!((yaw_after_twist(10.0, 0.0, 8.0) - 10.0).abs() < 1e-4);
        assert!((yaw_after_twist(10.0, 0.0, 22.0) - 20.0).abs() < 1e-4);
    }
}
