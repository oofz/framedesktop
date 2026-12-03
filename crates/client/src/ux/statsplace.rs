//! Where the stream strip sits. Closed keyboard: centred under the screen,
//! below the menu bar, facing the user. Open keyboard: to the right of the
//! keys, in the keyboard's plane, so it does not cover them. Placement uses
//! the anchored menu pose, so the strip holds still while the screen moves.

use super::atlas::dp_m;
use crate::grab::Screen;

/// Width and height of the strip texture, dp. The quad keeps this aspect.
pub const WIDTH_DP: f32 = 460.0;
pub const HEIGHT_DP: f32 = 56.0;
/// Space under the bar, or beside the keyboard, dp.
pub const GAP_DP: f32 = 16.0;
/// In front of the screen plane so a curve does not cover the strip.
const FRONT_M: f32 = 0.02;

/// The strip quad. `keyboard` is the placed keyboard while it is open.
pub fn place(chrome: &Screen, bar_h: f32, distance_m: f32, keyboard: Option<&Screen>) -> Screen {
    let min_w = dp_m(WIDTH_DP, distance_m);
    let width = if keyboard.is_some() { min_w } else { (chrome.width * 0.72).max(min_w) };
    let height = width * HEIGHT_DP / WIDTH_DP;
    if let Some(kb) = keyboard {
        let (right, _, _) = kb.basis();
        let gap = dp_m(GAP_DP, distance_m);
        let center = kb.center.add(right.scale(kb.width * 0.5 + width * 0.5 + gap));
        return Screen {
            center,
            orientation: kb.orientation,
            width,
            aspect: width / height,
            curve: 0,
            curve_amount: 0.0,
        };
    }
    let (_, up, normal) = chrome.basis();
    let below = chrome.height() * 0.5 + crate::ui::BAR_GAP + bar_h + dp_m(GAP_DP, distance_m) + height * 0.5;
    Screen {
        center: chrome.center.add(up.scale(-below)).add(normal.scale(FRONT_M)),
        orientation: chrome.orientation,
        width,
        aspect: width / height,
        curve: 0,
        curve_amount: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grab::{default_screen, Vec3};
    use crate::ux::anchor::ChromeAnchor;

    const BAR_H: f32 = 0.13;

    fn top(strip: &Screen) -> f32 {
        let (_, up, _) = strip.basis();
        let half = up.scale(strip.height() * 0.5);
        strip.center.add(half).y
    }

    #[test]
    fn it_sits_under_the_screen_and_holds_still_while_the_screen_moves() {
        let screen = default_screen(16.0 / 9.0);
        let strip = place(&screen, BAR_H, 2.1, None);
        let screen_bottom = screen.center.y - screen.height() * 0.5;
        let bar_bottom = screen_bottom - crate::ui::BAR_GAP - BAR_H;
        assert!(top(&strip) < bar_bottom - 0.005, "the strip clears the bar and the picture");
        assert_eq!(strip.orientation, screen.orientation, "it faces the user with the screen");
        assert!((strip.center.x - screen.center.x).abs() < 1e-4, "centred");

        let mut anchor = ChromeAnchor::default();
        let mut moving = screen;
        let first = place(&anchor.update(true, &moving, 0), BAR_H, 2.1, None);
        moving.center = moving.center.add(Vec3::new(0.4, 0.3, -0.5));
        moving.width *= 1.2;
        let held = place(&anchor.update(true, &moving, 0), BAR_H, 2.1, None);
        assert_eq!(held.center, first.center);
        assert_eq!(held.width, first.width);
        let again = place(&anchor.update(true, &moving, 1), BAR_H, 2.1, None);
        assert_ne!(again.center, first.center, "recenter places it again");
    }

    #[test]
    fn an_open_keyboard_parks_the_strip_beside_the_keys() {
        let screen = default_screen(21.0 / 9.0);
        let kb = crate::ux::kbplace::place(&screen, BAR_H, 2.1);
        let strip = place(&screen, BAR_H, 2.1, Some(&kb));
        let (right, _, _) = kb.basis();
        let delta = Vec3::new(strip.center.x - kb.center.x, strip.center.y - kb.center.y, strip.center.z - kb.center.z);
        let along = delta.dot(right);
        assert!(along > kb.width * 0.5 + strip.width * 0.5, "it clears the keys, {along}");
        assert_eq!(strip.orientation, kb.orientation, "it stays in the keyboard's plane");
        let screen_bottom = screen.center.y - screen.height() * 0.5;
        assert!(strip.center.y < screen_bottom, "it stays under the picture");
    }
}
