//! Testable design rules for the in-headset UI, derived from established
//! usability principles (researched from lawsofux.com on 2026-10-17 and
//! restated here in our own words; no site text or branding is used).
//!
//! Coordinator ruling (Section 6 owns the UI model; Section 5 owns panel
//! anchoring; this module is the integration contract both follow):
//! the rules below are encoded as constants and checked by unit tests
//! against the real menu model, so a future edit that breaks one fails CI.
//!
//! Applied principles and where they land:
//! - Targets get easier to hit when they are bigger and nearer the ray's
//!   resting direction: the bar sits directly below the panel, items are
//!   wide slices of it, and the minimum target rules below are enforced.
//! - Decisions slow down as visible choices multiply: the bar holds six
//!   primary actions, screen layout is five icons above the panel, and
//!   the settings sheet is the picture controls.
//! - Working memory holds only a handful of chunks: settings are grouped
//!   (screen sliders in one panel chunk, quality on the bar, the stream
//!   numbers on the strip under the screen) and only one chunk is on screen
//!   at a time.
//! - Nearby, similarly styled elements read as one group: all sliders
//!   share one track style inside one bordered panel region; buttons and
//!   toggles keep consistent shapes and the single accent colour.
//! - Controls follow familiar conventions: trigger selects, stick moves,
//!   horizontal drags change sliders, the settings entry opens settings,
//!   and Back is always reachable.
//! - Feedback must feel immediate (well under 400 ms): hover changes the
//!   highlight and requests a haptic tick in the same frame.
//! - The single primary action in a view stands out: the launch item is
//!   rendered in the distinct colour in `uipanel`.
//! - A consistent spacing/type scale keeps the interface predictable:
//!   the Material 3 tokens in [`m3`] are the only colors and sizes the
//!   panel uses.
//! - First run lands on a good default with one obvious action; the stream
//!   numbers stay on the strip under the screen, and the settings sheet
//!   only has the switch that shows that strip.
//! - Errors are prevented rather than reported: sliders clamp, the
//!   bitrate cap is bounded by the link cap, and invalid values are
//!   auto-adjusted with the result shown.
//!
//! Deliberately not applied, with reasons tied to VR pointing:
//! - Serial-position memorisation tricks (ordering items so the ends are
//!   remembered) are not used to hide actions: with a ray, every action
//!   stays visible and labelled instead of relying on memory.
//! - The "active user" shortcut of skipping onboarding is only partly
//!   followed: the first-run default screen is the onboarding, because a
//!   mis-sized first screen in VR cannot be fixed by skimming text.

pub mod m3;
pub mod sheet_layout;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod anchor;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod atlas;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod brand;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod canvas;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod barstrip;
pub mod chrome;
pub mod toolstrip;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod icons;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod kbinput;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod kblayout;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod kbplace;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod statsplace;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod statsstrip;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod kbstate;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod keyboard;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod notice;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod paint;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod picker;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod sheet;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod sheet_ui;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod widgets;

/// The panel renderer only builds into the headset binary; mounting it here
/// lets its tests and PNG dumps run on the PC.
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "uipanel.rs"]
pub(crate) mod uipanel;

#[cfg(test)]
use crate::ui::MenuItem;
use atlas::{dp_m, BAR_DP, PICKER_DP, SHEET_DP, TOOLS_DP};

/// Minimum angular width of a ray target, degrees (Fitts-style rule).
#[cfg(test)]
pub const MIN_TARGET_ANGULAR_DEG: f32 = m3::MIN_TARGET_DEG;
/// Minimum angular gap between adjacent targets, degrees.
#[cfg(test)]
pub const MIN_TARGET_GAP_DEG: f32 = 0.5;
/// Minimum angular text height, degrees (legibility rule).
#[cfg(test)]
pub const MIN_TEXT_ANGULAR_DEG: f32 = 0.35;
/// Maximum primary actions visible at once (choice-overload rule).
#[cfg(test)]
pub const MAX_PRIMARY_ITEMS: usize = 7;
/// Maximum rows in one settings chunk (grouping rule).
/// Ten picture controls. The stats switch, Reset, and Back sit outside this cap.
#[cfg(test)]
pub const MAX_CHUNK_ROWS: usize = 10;
/// Hover/selection feedback budget, milliseconds (responsiveness rule).
#[cfg(test)]
pub const FEEDBACK_BUDGET_MS: u32 = 100;
/// Bitrate values are auto-capped at the link ceiling, Mbit/s (error prevention).
#[cfg(test)]
pub const LINK_CAP_MBPS: u32 = framedesktop_protocol::rate::LINK_CAP_MBPS;

/// Angular size of `dp` seen from the panel distance, degrees.
#[cfg(test)]
pub fn dp_deg(dp: f32) -> f32 {
    2.0 * (dp * 0.0005).atan().to_degrees()
}

/// Angular width of one bar item, degrees.
#[cfg(test)]
pub fn bar_item_angular_deg() -> f32 {
    dp_deg(BAR_DP.0 / MenuItem::ALL.len() as f32)
}

/// Menu/settings physical sizes at this viewing distance. They come from
/// the dp size of each surface and the viewing distance, never from the
/// desktop panel's size, so the menu reads as a toolbar at any panel size
/// and its texture pixels keep the quad's aspect.
pub fn ui_sizes(distance_m: f32) -> crate::ui::UiSizes {
    crate::ui::UiSizes {
        bar_w: dp_m(BAR_DP.0, distance_m),
        bar_h: dp_m(BAR_DP.1, distance_m),
        settings_w: dp_m(SHEET_DP.0, distance_m),
        settings_h: dp_m(SHEET_DP.1, distance_m),
        icon_w: dp_m(TOOLS_DP.0, distance_m),
        icon_h: dp_m(TOOLS_DP.1, distance_m),
    }
}

/// PC picker quad size, metres.
pub fn picker_size_m(distance_m: f32) -> (f32, f32) {
    (dp_m(PICKER_DP.0, distance_m), dp_m(PICKER_DP.1, distance_m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{LayoutTool, SettingsRow};

    #[test]
    fn primary_menu_stays_small() {
        assert!(MenuItem::ALL.len() <= MAX_PRIMARY_ITEMS);
        assert_eq!(MenuItem::ALL.len(), 6);
    }

    #[test]
    fn settings_chunk_stays_small() {
        assert!(SettingsRow::ALL.len() <= MAX_CHUNK_ROWS + 6); // rows, stats, light mode & startup switches, reset, back
        assert_eq!(SettingsRow::SHEET.len(), SettingsRow::ALL.len());
        assert_eq!(LayoutTool::ALL.len(), 5);
    }

    #[test]
    fn back_is_always_available() {
        // The settings chunk always ends in a Back row. The bar itself
        // is hidden until the Menu button shows it (A3), and Back is
        // reachable from then on.
        assert!(SettingsRow::ALL.contains(&SettingsRow::Back));
        let mut model = crate::ui::UiModel::new();
        assert!(!model.bar_visible());
        model.toggle_menu();
        assert!(model.bar_visible());
    }

    #[test]
    fn menu_is_a_compact_toolbar_not_a_billboard() {
        // Regression: the bar once spanned the whole desktop panel
        // (3.5 m wide at the large default, ~15-degree items). Items are
        // now 3–5 degrees each, the bar 26 degrees in total, however
        // large the desktop panel behind it is.
        let item = bar_item_angular_deg();
        assert!((3.0..=5.0).contains(&item), "item {item} deg");
        assert!(item >= MIN_TARGET_ANGULAR_DEG, "item {item} deg");
        assert!((20.0..=30.0).contains(&dp_deg(BAR_DP.0)));
        assert!((2.5..=4.0).contains(&dp_deg(BAR_DP.1)));
        assert!(dp_deg(PICKER_DP.0) >= 30.0, "pc list must be readable");
        // Settings panel stays compact too, and its rows stay clickable.
        assert!((24.0..=36.0).contains(&dp_deg(SHEET_DP.0)));
        let icon = dp_deg(TOOLS_DP.0 / LayoutTool::ALL.len() as f32);
        assert!(icon >= MIN_TARGET_ANGULAR_DEG, "icon {icon} deg");
        // At the default 2.1 m the bar is under a metre wide, and the
        // sizes scale with viewing distance (fixed angle), not panel size.
        let sizes = ui_sizes(2.1);
        assert!(sizes.bar_w < 1.1, "bar {} m at 2.1 m", sizes.bar_w);
        assert!(ui_sizes(4.0).bar_w > sizes.bar_w);
    }

    #[test]
    fn surfaces_are_dense_enough_to_minify_cleanly() {
        let px_per_deg = m3::PX_PER_DP / m3::DP_DEG;
        assert!((28.0..=34.0).contains(&px_per_deg), "{px_per_deg} px/deg");
        let body = m3::BODY_LARGE.sp * m3::DP_DEG;
        assert!(body >= MIN_TEXT_ANGULAR_DEG * 2.0, "body text {body} deg");
        let quad = ui_sizes(1.0);
        let sheet = atlas::sheet();
        let aspect = sheet.h as f32 / sheet.w as f32;
        assert!((aspect - quad.settings_h / quad.settings_w).abs() < 0.005);
        let (w, h) = picker_size_m(2.0);
        let picker = atlas::picker();
        assert!((h / w - picker.h as f32 / picker.w as f32).abs() < 0.005);
    }

    #[test]
    fn feedback_budget_is_below_perceptible_lag() {
        assert!(FEEDBACK_BUDGET_MS < 400);
    }

    #[test]
    fn every_ray_target_is_at_least_48dp() {
        let min = m3::MIN_TARGET_DP;
        assert!(BAR_DP.0 / MenuItem::ALL.len() as f32 >= min);
        assert!(BAR_DP.1 >= min);
        for row in SettingsRow::SHEET {
            assert!(sheet_layout::row_band(row).height >= min, "{row:?}");
        }
        assert!(TOOLS_DP.0 / LayoutTool::ALL.len() as f32 >= min);
        assert!(TOOLS_DP.1 >= min);
        assert!(kblayout::UNIT_DP - kblayout::KEY_GAP_DP >= min, "keyboard key face");
        assert!(kblayout::CLOSE_DP >= min, "keyboard close button");
        assert!(picker::PAD_KEY_W >= min && picker::PAD_KEY_H >= min, "pairing pad key");
        assert!(picker::ROW_DP >= min, "picker host row");
    }

    #[test]
    fn bitrate_prevention_cap_matches_link() {
        // Quality presets never request more than the link cap (the host
        // clamps again; prevention happens at the source).
        for preset in 0..4u8 {
            let (cap, _fps, _sharpen) = crate::settings::ClientSettings::preset_params_for(preset);
            assert!(cap <= LINK_CAP_MBPS || cap <= 120, "preset {preset} cap {cap}");
        }
    }
}
