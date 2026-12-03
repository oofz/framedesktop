//! Where the keyboard sits: centred under the bottom bar, its top edge a
//! gap below the bar, tipped back about that edge so it faces up toward
//! the eyes like a keyboard on a desk. It is placed from the anchored
//! menu pose, so it holds still while sliders and tools move the screen.

use super::atlas::dp_m;
use super::kblayout::{target_at, Target, HEIGHT_DP, WIDTH_DP};
use crate::grab::{plane_local, Quat, Screen, Vec3};

/// Tilt from vertical, degrees. 0 would stand like the screen, 90 lie flat.
pub const PITCH_DEG: f32 = 38.0;
/// Share of the screen's width.
pub const SCREEN_SHARE: f32 = 0.7;
/// Space between the bottom bar and the keyboard's top edge, dp.
pub const GAP_DP: f32 = 24.0;
/// In front of the screen plane, so the curve never covers the top edge.
const FRONT_M: f32 = 0.02;

/// The keyboard quad as a flat panel: centre, orientation, width, aspect.
pub fn place(chrome: &Screen, bar_h: f32, distance_m: f32) -> Screen {
    let width = (chrome.width * SCREEN_SHARE).max(dp_m(WIDTH_DP, distance_m));
    let height = width * HEIGHT_DP / WIDTH_DP;
    let (_, up, normal) = chrome.basis();
    let top = -(chrome.height() / 2.0 + crate::ui::BAR_GAP + bar_h + dp_m(GAP_DP, distance_m));
    let orientation = chrome.orientation.multiply(Quat::axis_angle(Vec3::new(1.0, 0.0, 0.0), -PITCH_DEG.to_radians()));
    let down_slope = orientation.rotate(Vec3::new(0.0, -1.0, 0.0));
    let top_mid = chrome.center.add(up.scale(top)).add(normal.scale(FRONT_M));
    Screen {
        center: top_mid.add(down_slope.scale(height / 2.0)),
        orientation,
        width,
        aspect: width / height,
        curve: 0,
        curve_amount: 0.0,
    }
}

/// Key or button under a ray, with the hit in panel metres.
pub fn target(plane: &Screen, origin: Vec3, dir: Vec3) -> Option<(Target, f32, f32)> {
    let (lx, ly, _) = plane_local(plane, origin, dir)?;
    let x = (lx / plane.width + 0.5) * WIDTH_DP;
    let y = (0.5 - ly / plane.height()) * HEIGHT_DP;
    target_at(x, y).map(|target| (target, lx, ly))
}

/// World point at panel metres `(lx, ly)`, `lift` in front of the keys.
pub fn point(plane: &Screen, lx: f32, ly: f32, lift: f32) -> Vec3 {
    let (right, up, normal) = plane.basis();
    plane.center.add(right.scale(lx)).add(up.scale(ly)).add(normal.scale(lift))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grab::default_screen;
    use crate::ux::anchor::ChromeAnchor;

    const BAR_H: f32 = 0.13;

    fn corners(plane: &Screen) -> [Vec3; 4] {
        let (w, h) = (plane.width / 2.0, plane.height() / 2.0);
        [point(plane, -w, h, 0.0), point(plane, w, h, 0.0), point(plane, -w, -h, 0.0), point(plane, w, -h, 0.0)]
    }

    #[test]
    fn it_sits_below_the_screen_and_the_bar_centred() {
        let screen = default_screen(21.0 / 9.0);
        let kb = place(&screen, BAR_H, 2.1);
        let bar_bottom = screen.center.y - screen.height() / 2.0 - crate::ui::BAR_GAP - BAR_H;
        for corner in corners(&kb) {
            assert!(corner.y < bar_bottom - 0.01, "{corner:?} clears the bar");
        }
        assert!((kb.center.x - screen.center.x).abs() < 1e-4, "centred");
        let top = point(&kb, 0.0, kb.height() / 2.0, 0.0);
        assert!(top.z > screen.center.z, "in front of the screen plane");
    }

    #[test]
    fn it_tips_back_to_face_up_toward_the_eyes() {
        let screen = default_screen(16.0 / 9.0);
        let kb = place(&screen, BAR_H, 2.1);
        let (_, _, normal) = kb.basis();
        let (_, screen_up, screen_normal) = screen.basis();
        let tilt = normal.dot(screen_normal).clamp(-1.0, 1.0).acos().to_degrees();
        assert!((tilt - PITCH_DEG).abs() < 0.01, "{tilt}");
        assert!(normal.dot(screen_up) > 0.5, "faces upward");
        let top = point(&kb, 0.0, kb.height() / 2.0, 0.0);
        let bottom = point(&kb, 0.0, -kb.height() / 2.0, 0.0);
        assert!(bottom.z > top.z, "the near edge is the bottom, like a desk keyboard");
    }

    #[test]
    fn width_follows_the_screen_with_a_physical_minimum() {
        let mut screen = default_screen(16.0 / 9.0);
        screen.width = 3.0;
        assert!((place(&screen, BAR_H, 2.0).width - 2.1).abs() < 1e-4);
        screen.width = 0.6;
        let small = place(&screen, BAR_H, 2.0);
        assert!((small.width - dp_m(WIDTH_DP, 2.0)).abs() < 1e-4, "keys stay 48 dp targets on a small screen");
        assert!((small.width / small.height() - WIDTH_DP / HEIGHT_DP).abs() < 1e-4, "quad aspect is texture aspect");
    }

    #[test]
    fn it_holds_still_while_the_screen_moves_and_returns_on_recenter() {
        let mut anchor = ChromeAnchor::default();
        let mut screen = default_screen(16.0 / 9.0);
        let first = place(&anchor.update(true, &screen, 0), BAR_H, 2.1);
        screen.center = screen.center.add(Vec3::new(0.4, 0.3, -0.5));
        screen.width *= 1.3;
        let held = place(&anchor.update(true, &screen, 0), BAR_H, 2.1);
        assert_eq!(held.center, first.center);
        assert_eq!(held.width, first.width);
        let moved = place(&anchor.update(true, &screen, 1), BAR_H, 2.1);
        assert_ne!(moved.center, first.center, "recenter or reopening places it again");
    }

    #[test]
    fn a_ray_from_the_eyes_hits_the_middle_keys() {
        let screen = default_screen(16.0 / 9.0);
        let kb = place(&screen, BAR_H, 2.1);
        let eye = Vec3::new(0.0, screen.center.y, 0.0);
        let to = kb.center;
        let dir = Vec3::new(to.x - eye.x, to.y - eye.y, to.z - eye.z);
        let len = dir.dot(dir).sqrt();
        let (hit, _, _) = target(&kb, eye, dir.scale(1.0 / len)).expect("hit");
        assert!(matches!(hit, Target::Key { row: 2, .. }), "{hit:?}");
    }
}
