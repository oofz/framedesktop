//! Laser ribbon, cursor dot, sky dome, and controller idle.
use std::time::Duration;

use crate::scene_panel::PanelVertex;

use super::math::*;

#[derive(Clone, Copy)]
pub(super) struct HandAim {
    pub(super) role: i32,
    pub(super) index: u32,
    pub(super) origin: [f32; 3],
    pub(super) dir: [f32; 3],
    pub(super) pose: Mat4,
    pub(super) grip: bool,
    pub(super) trigger: bool,
    pub(super) yaw: f32,
    /// Thumbstick Y of this controller. Positive is up. X is not stored:
    /// a grab does not take the horizontal axis.
    pub(super) stick_y: f32,
}
#[derive(Clone, Copy)]
pub(super) struct HandRest {
    pub(super) last: std::time::Instant,
    pub(super) origin: [f32; 3],
    pub(super) dir: [f32; 3],
}

/// A controller that has not moved or been clicked for 45 seconds drops out
/// of the laser, the pointer, and the drawn model.
pub(super) fn resting_hands(rest: &mut [HandRest; 2], hands: &[Option<HandAim>; 2]) -> [Option<HandAim>; 2] {
    let now = std::time::Instant::now();
    let mut live = *hands;
    for slot in 0..2 {
        let Some(hand) = hands[slot] else { continue };
        let delta = sub3(hand.origin, rest[slot].origin);
        let dist = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
        let facing = hand.dir[0] * rest[slot].dir[0] + hand.dir[1] * rest[slot].dir[1] + hand.dir[2] * rest[slot].dir[2];
        if dist > 0.015 || facing < 0.996 || hand.trigger || hand.grip || hand.stick_y.abs() > 0.22 {
            rest[slot].last = now;
            rest[slot].origin = hand.origin;
            rest[slot].dir = hand.dir;
        }
        if now.saturating_duration_since(rest[slot].last) >= Duration::from_secs(45) {
            live[slot] = None;
        }
    }
    live
}

pub(super) fn sky_place(head: [f32; 3]) -> Mat4 {
    let scale = 36.0;
    [
        [scale, 0.0, 0.0, head[0]],
        [0.0, scale, 0.0, head[1]],
        [0.0, 0.0, scale, head[2]],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub(super) fn sky_sphere() -> (Vec<PanelVertex>, Vec<u32>) {
    let stacks = 16i32;
    let slices = 32i32;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for stack in 0..=stacks {
        let phi = (stack as f32 / stacks as f32) * std::f32::consts::PI;
        for slice in 0..=slices {
            let u = slice as f32 / slices as f32;
            let theta = u * std::f32::consts::PI * 2.0;
            let y = phi.cos();
            let ring = phi.sin();
            vertices.push(PanelVertex {
                pos: [ring * theta.cos(), y, ring * theta.sin()],
                uv: [y * 0.5 + 0.5, u],
            });
        }
    }
    let row = (slices + 1) as u32;
    for stack in 0..stacks {
        for slice in 0..slices {
            let a = stack as u32 * row + slice as u32;
            let b = a + row;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    (vertices, indices)
}

pub(super) fn laser_ribbon(origin: [f32; 3], end: [f32; 3], eye: [f32; 3]) -> [PanelVertex; 4] {
    let axis = sub3(end, origin);
    let side = unit3(cross3(axis, sub3(eye, origin))).unwrap_or([0.0, 1.0, 0.0]);
    let near = scale3(side, 0.0036);
    let far = scale3(side, 0.00045);
    [
        PanelVertex { pos: add3(origin, near), uv: [0.0, 0.0] },
        PanelVertex { pos: sub3(origin, near), uv: [0.0, 1.0] },
        PanelVertex { pos: add3(end, far), uv: [1.0, 0.0] },
        PanelVertex { pos: sub3(end, far), uv: [1.0, 1.0] },
    ]
}

pub(super) fn cursor_dot(center: [f32; 3], eye: [f32; 3], radius: f32) -> [PanelVertex; 4] {
    let to_eye = unit3(sub3(eye, center)).unwrap_or([0.0, 0.0, 1.0]);
    let right = unit3(cross3([0.0, 1.0, 0.0], to_eye)).unwrap_or([1.0, 0.0, 0.0]);
    let up = unit3(cross3(to_eye, right)).unwrap_or([0.0, 1.0, 0.0]);
    let right = scale3(right, radius);
    let up = scale3(up, radius);
    let center = add3(center, scale3(to_eye, 0.01));
    [
        PanelVertex { pos: sub3(sub3(center, right), up), uv: [0.0, 1.0] },
        PanelVertex { pos: add3(sub3(center, right), up), uv: [0.0, 0.0] },
        PanelVertex { pos: sub3(add3(center, right), up), uv: [1.0, 1.0] },
        PanelVertex { pos: add3(add3(center, right), up), uv: [1.0, 0.0] },
    ]
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{cursor_dot, laser_ribbon, resting_hands, sky_place, sky_sphere, HandAim, HandRest};

    fn aim(origin: [f32; 3], dir: [f32; 3], trigger: bool, grip: bool) -> HandAim {
        HandAim {
            role: 0,
            index: 1,
            origin,
            dir,
            pose: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            grip,
            trigger,
            yaw: 0.0,
            stick_y: 0.0,
        }
    }

    fn span(a: [f32; 3], b: [f32; 3]) -> f32 {
        let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }

    #[test]
    fn the_laser_tapers_toward_the_end() {
        let ribbon = laser_ribbon([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        let near = span(ribbon[0].pos, ribbon[1].pos);
        let far = span(ribbon[2].pos, ribbon[3].pos);
        assert!((near - 0.0072).abs() < 1e-4, "{near}");
        assert!((far - 0.0009).abs() < 1e-4, "{far}");
    }

    #[test]
    fn the_cursor_dot_sits_just_in_front_of_the_hit() {
        let quad = cursor_dot([0.0, 0.0, -1.0], [0.0, 0.0, 0.0], 0.016);
        let mut center = [0.0; 3];
        for vertex in &quad {
            for axis in 0..3 {
                center[axis] += vertex.pos[axis] / 4.0;
            }
        }
        assert!(center[0].abs() < 1e-4);
        assert!(center[1].abs() < 1e-4);
        assert!((center[2] + 0.99).abs() < 1e-3, "{center:?}");
    }

    #[test]
    fn the_sky_is_a_unit_sphere_around_the_head() {
        let (vertices, indices) = sky_sphere();
        assert_eq!(indices.len(), 16 * 32 * 6);
        for vertex in &vertices {
            let pos = vertex.pos;
            let length = (pos[0] * pos[0] + pos[1] * pos[1] + pos[2] * pos[2]).sqrt();
            assert!((length - 1.0).abs() < 1e-4, "{pos:?}");
        }
        let placed = sky_place([1.0, 2.0, 3.0]);
        assert_eq!(placed[0][0], 36.0);
        assert_eq!(placed[0][3], 1.0);
        assert_eq!(placed[1][3], 2.0);
        assert_eq!(placed[2][3], 3.0);
    }

    #[test]
    fn a_still_controller_hides_after_forty_five_seconds() {
        let hand = aim([0.0, 1.0, -1.0], [0.0, 0.0, -1.0], false, false);
        let mut rest = [
            HandRest { last: Instant::now() - Duration::from_secs(46), origin: hand.origin, dir: hand.dir },
            HandRest { last: Instant::now(), origin: [0.0; 3], dir: [0.0, 0.0, -1.0] },
        ];
        let live = resting_hands(&mut rest, &[Some(hand), None]);
        assert!(live[0].is_none());
    }

    #[test]
    fn a_trigger_press_keeps_the_controller_visible() {
        let hand = aim([0.0, 1.0, -1.0], [0.0, 0.0, -1.0], true, false);
        let mut rest = [
            HandRest { last: Instant::now() - Duration::from_secs(46), origin: hand.origin, dir: hand.dir },
            HandRest { last: Instant::now(), origin: [0.0; 3], dir: [0.0, 0.0, -1.0] },
        ];
        let live = resting_hands(&mut rest, &[Some(hand), None]);
        assert!(live[0].is_some());
    }
}
