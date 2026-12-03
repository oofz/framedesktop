//! Where each headset surface sits in the one UI texture. Every surface
//! is laid out in dp and rasterised at [`m3::PX_PER_DP`]; its quad is the
//! same dp size in metres per metre of viewing distance, so texture pixel
//! aspect always equals quad aspect.

use super::m3::PX_PER_DP;
use super::paint::Region;

/// UI texture size. Holds the sheet, the bar, and the tools side by side;
/// the picker reuses the sheet's corner because it is never shown with them.
pub const UI_W: u32 = 1776;
pub const UI_H: u32 = 1600;

/// Transparent pixels between surfaces, so the compositor's bilinear
/// taps at a quad's edge never reach the neighbouring surface.
const GUTTER: i32 = 16;

pub const SHEET_DP: (f32, f32) = (super::sheet_layout::SHEET_DP_W, super::sheet_layout::SHEET_DP_H);
pub const BAR_DP: (f32, f32) = (480.0, 64.0);
pub const TOOLS_DP: (f32, f32) = (440.0, 80.0);
pub const PICKER_DP: (f32, f32) = (600.0, 440.0);
pub const KEYBOARD_DP: (f32, f32) = (super::kblayout::WIDTH_DP, super::kblayout::HEIGHT_DP);
pub const STATS_DP: (f32, f32) = (super::statsplace::WIDTH_DP, super::statsplace::HEIGHT_DP);

fn px(dp: f32) -> i32 {
    (dp * PX_PER_DP).round() as i32
}

fn sized(x: i32, y: i32, dp: (f32, f32)) -> Region {
    Region { x, y, w: px(dp.0), h: px(dp.1) }
}

/// Settings and stats.
pub fn sheet() -> Region {
    sized(0, 0, SHEET_DP)
}

pub fn bar() -> Region {
    let sheet = sheet();
    sized(sheet.x + sheet.w + GUTTER, 0, BAR_DP)
}

/// Placement tools above the screen.
pub fn tools() -> Region {
    let bar = bar();
    sized(bar.x, bar.y + bar.h + GUTTER, TOOLS_DP)
}

/// PC list, pairing code, and the rejoin screen.
pub fn picker() -> Region {
    sized(0, 0, PICKER_DP)
}

/// The keyboard under the screen. It shares pixels with the sheet and
/// the picker, which are never drawn while it is open, and stays clear of
/// the bar and the tools, which are.
pub fn keyboard() -> Region {
    let h = px(KEYBOARD_DP.1);
    sized(0, UI_H as i32 - h, KEYBOARD_DP)
}

/// Stream strip under the screen. It is drawn with the sheet and with the
/// keyboard, so it stays clear of both, and of the bar and the tools.
pub fn stats() -> Region {
    let tools = tools();
    sized(tools.x, tools.y + tools.h + GUTTER, STATS_DP)
}

/// Metres a `dp` length spans at `distance_m`.
pub fn dp_m(dp: f32, distance_m: f32) -> f32 {
    dp * 0.001 * distance_m.max(0.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside(r: Region) -> bool {
        r.x >= 0 && r.y >= 0 && r.x + r.w <= UI_W as i32 && r.y + r.h <= UI_H as i32
    }

    fn apart(a: Region, b: Region) -> bool {
        a.x + a.w + GUTTER <= b.x || b.x + b.w + GUTTER <= a.x || a.y + a.h + GUTTER <= b.y || b.y + b.h + GUTTER <= a.y
    }

    #[test]
    fn surfaces_fit_the_texture_and_keep_their_gutters() {
        for region in [sheet(), bar(), tools(), picker(), keyboard(), stats()] {
            assert!(inside(region), "{region:?}");
        }
        assert!(apart(sheet(), bar()) && apart(sheet(), tools()) && apart(bar(), tools()));
        assert!(apart(keyboard(), bar()) && apart(keyboard(), tools()), "the bar shows with the keyboard");
        assert!(apart(stats(), sheet()) && apart(stats(), bar()) && apart(stats(), tools()) && apart(stats(), keyboard()));
        for (region, dp) in [(sheet(), SHEET_DP), (bar(), BAR_DP), (tools(), TOOLS_DP), (picker(), PICKER_DP), (keyboard(), KEYBOARD_DP), (stats(), STATS_DP)] {
            let pixels = region.w as f32 / region.h as f32;
            assert!((pixels - dp.0 / dp.1).abs() / (dp.0 / dp.1) < 0.005, "{region:?}");
        }
    }

    /// The headset's SteamVR runtime logged `mipCount: 8` for this atlas's
    /// swapchain but allocated 8,642,560 bytes per 1776x1200 image, one
    /// level; the menus showed flashing garbage (U12).
    #[test]
    fn every_openxr_swapchain_asks_for_one_mip_level() {
        let layer = include_str!("../layer.rs");
        let counts: Vec<&str> = layer
            .lines()
            .filter_map(|line| line.trim().strip_prefix("mip_count:"))
            .map(|rest| rest.trim().trim_end_matches(','))
            .collect();
        assert!(!counts.is_empty(), "swapchain creation moved out of layer.rs");
        assert!(counts.iter().all(|count| *count == "1"), "mip_count values {counts:?}");
        assert!(!layer.contains("TRANSFER_SRC | xr::"), "swapchain images are only rendered and sampled");
    }
}
