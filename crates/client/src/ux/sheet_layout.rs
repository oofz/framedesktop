//! Geometry of the settings sheet in dp, shared by the raster and the ray
//! hit test so every row is hit exactly where it is drawn.
//!
//! Top to bottom: a top app bar that is the Back target, four titled
//! sections of 48 dp rows, and the Reset layout button row.

use crate::ui::SettingsRow;
#[cfg(test)]
pub use super::sheet_ui::{CONTENT_X, ROW_DP, TRACK_SPAN};
pub use super::sheet_ui::{back_band, reset_band, track_position, track_position_clamped, Band, SEGMENT_SPAN, SHEET_DP_W};

pub struct Section {
    pub title: &'static str,
    pub rows: &'static [SettingsRow],
}

pub const SECTIONS: [Section; 4] = [
    Section {
        title: "Screen",
        rows: &[SettingsRow::Size, SettingsRow::Curve, SettingsRow::Distance, SettingsRow::Height, SettingsRow::Tilt],
    },
    Section { title: "Stream", rows: &[SettingsRow::Quality, SettingsRow::Codec, SettingsRow::StreamStats] },
    Section { title: "Picture", rows: &[SettingsRow::Sharpen, SettingsRow::Gamma, SettingsRow::GameLook] },
    Section {
        title: "General",
        rows: &[SettingsRow::LightMode, SettingsRow::StartWithWindows, SettingsRow::ShowFrameRate],
    },
];

pub const SECTION_COUNTS: [usize; 4] = [
    SECTIONS[0].rows.len(),
    SECTIONS[1].rows.len(),
    SECTIONS[2].rows.len(),
    SECTIONS[3].rows.len(),
];

/// Height of the whole sheet.
pub const SHEET_DP_H: f32 = super::sheet_ui::sheet_height_dp(&SECTION_COUNTS);

/// Band of the title above section `index`.
#[cfg(test)]
pub fn header_band(index: usize) -> Band {
    super::sheet_ui::header_band(&SECTION_COUNTS, index)
}

/// Where `row` is drawn and hit.
pub fn row_band(row: SettingsRow) -> Band {
    match row {
        SettingsRow::Back => back_band(),
        SettingsRow::ResetLayout => reset_band(SHEET_DP_H),
        _ => {
            for (index, section) in SECTIONS.iter().enumerate() {
                if let Some(at) = section.rows.iter().position(|r| *r == row) {
                    return super::sheet_ui::section_row_band(&SECTION_COUNTS, index, at);
                }
            }
            Band { top: 0.0, height: 0.0 }
        }
    }
}

/// Row whose band is nearest to `dp` from the top. Section titles and the
/// margins go to the closest row, so the ray never falls between rows.
pub fn nearest_row(dp: f32) -> SettingsRow {
    SettingsRow::SHEET
        .iter()
        .copied()
        .min_by(|a, b| row_band(*a).distance(dp).total_cmp(&row_band(*b).distance(dp)))
        .unwrap_or(SettingsRow::Back)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sheet_row_has_one_band_and_bands_do_not_overlap() {
        let mut bands: Vec<(Band, SettingsRow)> = SettingsRow::SHEET.iter().map(|r| (row_band(*r), *r)).collect();
        assert!(bands.iter().all(|(b, _)| b.height >= ROW_DP), "every row is at least a 48 dp target");
        bands.sort_by(|a, b| a.0.top.total_cmp(&b.0.top));
        for pair in bands.windows(2) {
            assert!(pair[0].0.bottom() <= pair[1].0.top + 1e-3, "{:?} overlaps {:?}", pair[0].1, pair[1].1);
        }
        assert!(bands.last().unwrap().0.bottom() <= SHEET_DP_H);
        assert_eq!(bands.len(), SettingsRow::SHEET.len());
    }

    #[test]
    fn the_nearest_row_is_the_row_under_the_point() {
        for row in SettingsRow::SHEET {
            assert_eq!(nearest_row(row_band(row).center()), row);
        }
        assert_eq!(nearest_row(header_band(0).top + 1.0), SettingsRow::Back);
        assert_eq!(nearest_row(header_band(1).bottom() - 1.0), SettingsRow::Quality);
        assert_eq!(nearest_row(-50.0), SettingsRow::Back);
        assert_eq!(nearest_row(SHEET_DP_H + 50.0), SettingsRow::ResetLayout);
    }

    #[test]
    fn track_positions_follow_the_drawn_track() {
        let (left, right) = TRACK_SPAN;
        assert_eq!(track_position(left, 0.0), Some(0.0));
        assert_eq!(track_position(right, 0.0), Some(1.0));
        assert_eq!(track_position(0.1, 0.02), None, "the label column does not move the value");
        assert!((track_position((left + right) / 2.0, 0.0).unwrap() - 0.5).abs() < 1e-5);
        assert_eq!(track_position_clamped(0.0), 0.0);
        assert_eq!(track_position_clamped(1.0), 1.0);
    }
}
