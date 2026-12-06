//! Panel-local geometry, reveal zones, slide/fade easing, and hit-testing.

use super::adjust::segment_at;
use super::items::{LayoutTool, MenuItem, SettingsRow};

/// Gap between the bottom of the panel and the top of the menu bar, metres.
pub const BAR_GAP: f32 = 0.02;
/// Gap between the top of the panel and the layout-icon row, metres.
pub const ICON_GAP: f32 = 0.05;
/// Extra hit-test margin around the menu/settings regions, metres. The
/// nearest item inside the margin wins, so aiming between two items (or
/// just outside the drawn region) still selects one.
pub const HIT_MARGIN: f32 = 0.035;
/// How far past the drawn chrome a laser still counts as "in the area",
/// metres. The bar and the icons fade in across this margin.
pub const CHROME_REVEAL_M: f32 = 0.12;
/// How far the reveal zone reaches back onto the desktop, metres.
const CHROME_ONTO_PANEL_M: f32 = 0.10;

/// Settings panel slide-in duration, milliseconds (A4).
pub const SETTINGS_SLIDE_MS: f32 = 200.0;

/// Slide-in progress `0..=1` for an elapsed time in milliseconds:
/// ease-out cubic over [`SETTINGS_SLIDE_MS`], clamped at both ends.
pub fn slide_progress(elapsed_ms: f32) -> f32 {
    if !elapsed_ms.is_finite() || elapsed_ms <= 0.0 {
        return 0.0;
    }
    let t = (elapsed_ms / SETTINGS_SLIDE_MS).clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Offset (metres) of the settings sheet along panel up at this slide
/// progress. It starts one sheet-height above the panel's top edge and
/// slides down to rest at zero, anchored to the top of the quad.
pub fn slide_offset_m(progress: f32, panel_h: f32) -> f32 {
    (1.0 - progress.clamp(0.0, 1.0)) * panel_h.abs()
}

/// Move a 0..=1 fade toward `target`. A step of 0.18 seconds completes it.
pub fn fade_step(current: f32, target: f32, dt: f32) -> f32 {
    let current = if current.is_finite() { current.clamp(0.0, 1.0) } else { 0.0 };
    let target = if target.is_finite() { target.clamp(0.0, 1.0) } else { 0.0 };
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    let t = (dt / 0.18).clamp(0.0, 1.0);
    current + (target - current) * t
}

/// Physical menu/settings sizes for the current viewing distance, in
/// metres. These come from fixed *angular* sizes (see `ux`), so the menu
/// stays a compact toolbar however large or far the desktop panel is —
/// it no longer inherits the desktop panel's width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiSizes {
    /// Menu bar width.
    pub bar_w: f32,
    /// Menu bar height.
    pub bar_h: f32,
    /// Settings/keyboard panel width.
    pub settings_w: f32,
    /// Settings/keyboard panel height.
    pub settings_h: f32,
    /// Layout-icon row width.
    pub icon_w: f32,
    /// Layout-icon row height.
    pub icon_h: f32,
}

impl Default for UiSizes {
    /// Sizes at the default 2.1 m viewing distance.
    fn default() -> Self {
        Self { bar_w: 0.89, bar_h: 0.11, settings_w: 1.13, settings_h: 0.55, icon_w: 1.61, icon_h: 0.22 }
    }
}

/// An axis-aligned rectangle in panel-local metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub min_x: f32,
    /// Bottom edge.
    pub min_y: f32,
    /// Right edge.
    pub max_x: f32,
    /// Top edge.
    pub max_y: f32,
}

impl Rect {
    /// Creates a rect from edges (edges are ordered automatically).
    pub fn new(min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Self {
        Self {
            min_x: min_x.min(max_x),
            min_y: min_y.min(max_y),
            max_x: min_x.max(max_x),
            max_y: min_y.max(max_y),
        }
    }

    /// Width in metres.
    pub fn width(&self) -> f32 {
        self.max_x - self.min_x
    }

    /// Height in metres.
    pub fn height(&self) -> f32 {
        self.max_y - self.min_y
    }

    /// Centre of the rect.
    pub fn center(&self) -> (f32, f32) {
        (
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
        )
    }

    /// Whether the panel-local point is inside (edges inclusive).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }

    /// This rectangle grown by `margin` on every side (hit-test generosity).
    pub fn expanded(&self, margin: f32) -> Rect {
        Rect::new(self.min_x - margin, self.min_y - margin, self.max_x + margin, self.max_y + margin)
    }
}

/// Rectangle of the menu bar below the panel, in panel-local coordinates.
///
/// The bar is centred under the panel, [`BAR_GAP`] below its bottom edge,
/// with the fixed toolbar size from [`UiSizes`] — not the panel's width.
/// Items are evenly spaced across the bar.
pub fn bar_rect(panel_width: f32, panel_height: f32, sizes: UiSizes) -> Rect {
    let _ = panel_width;
    let half_w = sizes.bar_w.abs() * 0.5;
    let bottom = -panel_height.abs() * 0.5;
    Rect::new(
        -half_w,
        bottom - BAR_GAP - sizes.bar_h.abs(),
        half_w,
        bottom - BAR_GAP,
    )
}

/// Zone that reveals the menu bar. It includes the bar, a margin around
/// it, and a strip of the desktop just above the bar.
pub fn bar_reveal_rect(panel_width: f32, panel_height: f32, sizes: UiSizes) -> Rect {
    let bar = bar_rect(panel_width, panel_height, sizes);
    Rect::new(
        bar.min_x - CHROME_REVEAL_M,
        bar.min_y - CHROME_REVEAL_M,
        bar.max_x + CHROME_REVEAL_M,
        bar.max_y + CHROME_ONTO_PANEL_M,
    )
}

/// Rectangle of a single menu-bar item (`index` in `0..6` wraps).
#[cfg(test)]
pub fn bar_item_rect(panel_width: f32, panel_height: f32, sizes: UiSizes, index: usize) -> Rect {
    let bar = bar_rect(panel_width, panel_height, sizes);
    let count = MenuItem::ALL.len() as f32;
    let item_w = bar.width() / count;
    let i = (index % MenuItem::ALL.len()) as f32;
    Rect::new(
        bar.min_x + i * item_w,
        bar.min_y,
        bar.min_x + (i + 1.0) * item_w,
        bar.max_y,
    )
}

/// Rectangle of the settings sheet, in panel-local coordinates.
///
/// The sheet anchors its top edge to the top edge of the desktop quad
/// (`+panel_height * 0.5`) and slides down over the quad, matching the
/// SteamVR scene. Its dimensions stay proportional to `sizes` while never
/// spilling past the bottom of the quad into the menu bar below.
pub fn settings_rect(panel_width: f32, panel_height: f32, sizes: UiSizes) -> Rect {
    let pw = panel_width.abs();
    let ph = panel_height.abs();
    let mut w = sizes.settings_w.abs();
    let mut h = sizes.settings_h.abs();
    let max_h = (ph * 0.94).max(0.05);
    if h > max_h && h > 1e-6 {
        let scale = max_h / h;
        h *= scale;
        w *= scale;
    }
    let max_w = (pw * 0.94).max(0.05);
    if pw > 1e-6 && w > max_w && w > 1e-6 {
        let scale = max_w / w;
        w *= scale;
        h *= scale;
    }
    let half_w = w * 0.5;
    let top = ph * 0.5;
    Rect::new(-half_w, top - h, half_w, top)
}

/// Rectangle of the layout-icon row, centred just above the panel.
pub fn icon_strip_rect(panel_height: f32, sizes: UiSizes) -> Rect {
    let half_w = sizes.icon_w.abs() * 0.5;
    let top = panel_height.abs() * 0.5;
    Rect::new(-half_w, top + ICON_GAP, half_w, top + ICON_GAP + sizes.icon_h.abs())
}

/// Zone that reveals the layout icons. It includes the icon row, a margin
/// around it, and a strip of the desktop just under the icons.
pub fn icon_reveal_rect(panel_height: f32, sizes: UiSizes) -> Rect {
    let strip = icon_strip_rect(panel_height, sizes);
    Rect::new(
        strip.min_x - CHROME_REVEAL_M,
        strip.min_y - CHROME_ONTO_PANEL_M,
        strip.max_x + CHROME_REVEAL_M,
        strip.max_y + CHROME_REVEAL_M,
    )
}

/// One icon cell in [`icon_strip_rect`].
#[cfg(test)]
pub fn icon_cell_rect(panel_height: f32, sizes: UiSizes, index: usize) -> Rect {
    let strip = icon_strip_rect(panel_height, sizes);
    let count = LayoutTool::ALL.len() as f32;
    let cell_w = strip.width() / count;
    let i = (index % LayoutTool::ALL.len()) as f32;
    Rect::new(strip.min_x + i * cell_w, strip.min_y, strip.min_x + (i + 1.0) * cell_w, strip.max_y)
}

/// Layout tool under a panel-local point, if the point is on the icon row.
///
/// The strip does not grow downward onto the panel, so the settings sheet
/// keeps its own top row.
pub fn icon_hit(local_x: f32, local_y: f32, panel_height: f32, sizes: UiSizes) -> Option<LayoutTool> {
    if !local_x.is_finite() || !local_y.is_finite() || panel_height <= 0.0 {
        return None;
    }
    let strip = icon_strip_rect(panel_height, sizes);
    let accept = Rect::new(
        strip.min_x - HIT_MARGIN,
        strip.min_y,
        strip.max_x + HIT_MARGIN,
        strip.max_y + HIT_MARGIN,
    );
    if !accept.contains(local_x, local_y) {
        return None;
    }
    let count = LayoutTool::ALL.len();
    let cell_w = strip.width() / count as f32;
    let x = local_x.clamp(strip.min_x, strip.max_x - cell_w * 0.001);
    let index = (((x - strip.min_x).max(0.0)) / cell_w) as usize;
    Some(LayoutTool::from_index(index.min(count - 1)))
}

/// Rectangle of a single settings row (`index` into [`SettingsRow::SHEET`] wraps).
#[cfg(test)]
pub fn settings_row_rect(panel_width: f32, panel_height: f32, sizes: UiSizes, index: usize) -> Rect {
    let panel = settings_rect(panel_width, panel_height, sizes);
    let band = crate::ux::sheet_layout::row_band(SettingsRow::from_sheet(index));
    let per_dp = panel.height() / crate::ux::sheet_layout::SHEET_DP_H;
    // Bands are measured down from the top edge.
    Rect::new(panel.min_x, panel.max_y - band.bottom() * per_dp, panel.max_x, panel.max_y - band.top * per_dp)
}

/// Slider value position for a point `frac` across the sheet while a drag
/// owns `row`: along the track for sliders, the raw fraction for the
/// segmented Game look control.
pub fn drag_position(row: SettingsRow, frac: f32) -> f32 {
    if row == SettingsRow::GameLook {
        frac.clamp(0.0, 1.0)
    } else {
        crate::ux::sheet_layout::track_position_clamped(frac)
    }
}

/// Position a press at `frac` reports for `row`, or `None` when the press
/// is beside the control and only selects the row.
fn press_position(row: SettingsRow, frac: f32) -> Option<f32> {
    match row {
        SettingsRow::GameLook => segment_at(frac).map(|_| frac),
        row if row.is_slider() => crate::ux::sheet_layout::track_position(frac, 0.03),
        _ => None,
    }
}

/// Result of hit-testing a panel-local point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    /// A menu-bar item.
    Bar {
        /// Index into [`MenuItem::ALL`].
        index: usize,
        /// The item hit.
        item: MenuItem,
    },
    /// A settings-panel row.
    Settings {
        /// Index into [`SettingsRow::SHEET`].
        index: usize,
        /// The row hit.
        row: SettingsRow,
        /// For slider rows: position along the drawn track, `0.0` at its
        /// left end ..= `1.0` at its right end. Game look reports the
        /// fraction across the sheet for [`segment_at`]. `None` for button
        /// rows and for presses beside the control.
        slider_pos: Option<f32>,
    },
    /// Top-right Themes chip on the Settings sheet.
    ThemesChip,
    /// Top app bar Back target on the Themes page.
    ThemesBack,
    /// One environment theme card (`0..THEME_COUNT`) on the Themes page.
    ThemeCard {
        /// Theme index (`0` = Default dark, `1..THEME_COUNT` = shader themes).
        index: u8,
    },
}

impl Hit {
    /// Index of the hit item/row within its list.
    pub fn index(&self) -> usize {
        match *self {
            Hit::Bar { index, .. } => index,
            Hit::Settings { index, .. } => index,
            Hit::ThemesChip => 90,
            Hit::ThemesBack => 91,
            Hit::ThemeCard { index } => 100 + index as usize,
        }
    }

    /// Normalized slider position for slider-row hits, else `None`.
    #[cfg(test)]
    pub fn slider_pos(&self) -> Option<f32> {
        match *self {
            Hit::Settings { slider_pos, .. } => slider_pos,
            Hit::Bar { .. } | Hit::ThemesChip | Hit::ThemesBack | Hit::ThemeCard { .. } => None,
        }
    }
}

/// Hit-tests a panel-local point (`x` right, `y` up, origin at panel
/// centre; sizes in metres).
///
/// The settings panel (when `settings_open`) is tested first and wins over
/// the bar; the menu bar is always present below the panel. Returns `None`
/// for points outside both regions (including non-finite coordinates).
pub fn hit_test(
    local_x: f32,
    local_y: f32,
    panel_w: f32,
    panel_h: f32,
    settings_open: bool,
    sizes: UiSizes,
) -> Option<Hit> {
    hit_test_with_themes(local_x, local_y, panel_w, panel_h, settings_open, false, sizes)
}

/// Hit-test variant aware of whether the Settings sheet is currently showing
/// the Themes sub-page.
pub fn hit_test_with_themes(
    local_x: f32,
    local_y: f32,
    panel_w: f32,
    panel_h: f32,
    settings_open: bool,
    themes_open: bool,
    sizes: UiSizes,
) -> Option<Hit> {
    if !local_x.is_finite() || !local_y.is_finite() || panel_w <= 0.0 || panel_h <= 0.0 {
        return None;
    }

    if settings_open {
        let panel = settings_rect(panel_w, panel_h, sizes);
        if panel.expanded(HIT_MARGIN).contains(local_x, local_y) {
            // Clamp into the drawn region: the nearest row/item wins when
            // the ray lands in the margin or between two rows.
            let x = local_x.clamp(panel.min_x, panel.max_x);
            let y = local_y.clamp(panel.min_y, panel.max_y);
            let layout_h = crate::ux::sheet_layout::SHEET_DP_H;
            let layout_w = crate::ux::sheet_layout::SHEET_DP_W;
            let x_dp = (x - panel.min_x).max(0.0) / panel.width() * layout_w;
            let from_top = (panel.max_y - y).max(0.0) / panel.height() * layout_h;

            if themes_open {
                if from_top < crate::ux::sheet_ui::TOP_BAR_DP {
                    return Some(Hit::ThemesBack);
                }
                let count = crate::ux::sheet_ui::THEME_COUNT;
                let last_bottom = crate::ux::sheet_ui::theme_card_band(count as usize - 1).bottom();
                if from_top <= last_bottom + 12.0 {
                    let index = (0..count)
                        .min_by(|&a, &b| {
                            crate::ux::sheet_ui::theme_card_band(a as usize)
                                .distance(from_top)
                                .total_cmp(&crate::ux::sheet_ui::theme_card_band(b as usize).distance(from_top))
                        })
                        .unwrap_or(0);
                    return Some(Hit::ThemeCard { index });
                }
                return Some(Hit::ThemesBack);
            }

            if crate::ux::sheet_ui::point_in_top_action(x_dp, from_top) {
                return Some(Hit::ThemesChip);
            }

            let row = crate::ux::sheet_layout::nearest_row(from_top);
            let index = row.sheet_index().unwrap_or(0);
            let slider_pos = press_position(row, ((x - panel.min_x) / panel.width()).clamp(0.0, 1.0));
            return Some(Hit::Settings {
                index,
                row,
                slider_pos,
            });
        }
    }

    let bar = bar_rect(panel_w, panel_h, sizes);
    if bar.expanded(HIT_MARGIN).contains(local_x, local_y) {
        let count = MenuItem::ALL.len();
        let item_w = bar.width() / count as f32;
        let x = local_x.clamp(bar.min_x, bar.max_x);
        let index = (((x - bar.min_x).max(0.0)) / item_w) as usize;
        let index = index.min(count - 1);
        return Some(Hit::Bar {
            index,
            item: MenuItem::from_index(index),
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_orders_swapped_edges_and_drag_position_clamps() {
        let r = Rect::new(2.0, 3.0, -1.0, -2.0);
        assert_eq!((r.min_x, r.max_x, r.min_y, r.max_y), (-1.0, 2.0, -2.0, 3.0));
        assert_eq!(drag_position(SettingsRow::GameLook, -0.5), 0.0);
        assert_eq!(drag_position(SettingsRow::GameLook, 1.5), 1.0);
        assert_eq!(drag_position(SettingsRow::Sharpen, 0.0), 0.0);
        assert_eq!(drag_position(SettingsRow::Sharpen, 1.0), 1.0);
    }

    #[test]
    fn themes_chip_and_all_theme_cards_hit_test() {
        let sizes = UiSizes::default();
        let (pw, ph) = (3.4, 1.45);
        let panel = settings_rect(pw, ph, sizes);
        let layout_w = crate::ux::sheet_layout::SHEET_DP_W;
        let layout_h = crate::ux::sheet_layout::SHEET_DP_H;
        let (rx, ry, rw, rh) = crate::ux::sheet_ui::top_action_rect();
        let chip_x = panel.min_x + ((rx + rw * 0.5) / layout_w) * panel.width();
        let chip_y = panel.max_y - ((ry + rh * 0.5) / layout_h) * panel.height();
        assert_eq!(
            hit_test_with_themes(chip_x, chip_y, pw, ph, true, false, sizes),
            Some(Hit::ThemesChip)
        );
        let back_y = panel.max_y - (crate::ux::sheet_ui::TOP_BAR_DP * 0.5 / layout_h) * panel.height();
        assert_eq!(
            hit_test_with_themes(panel.min_x + 0.1, back_y, pw, ph, true, true, sizes),
            Some(Hit::ThemesBack)
        );
        for index in 0..crate::ux::sheet_ui::THEME_COUNT {
            let band = crate::ux::sheet_ui::theme_card_band(index as usize);
            assert!(band.bottom() <= layout_h, "card {index} fits inside standalone sheet");
            let card_y = panel.max_y - (band.center() / layout_h) * panel.height();
            assert_eq!(
                hit_test_with_themes(0.0, card_y, pw, ph, true, true, sizes),
                Some(Hit::ThemeCard { index })
            );
        }
    }
}
