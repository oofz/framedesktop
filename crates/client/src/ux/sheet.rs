//! The settings sheet (the B menu) in the sheet region, delegating its
//! layout and Material 3 raster to the shared `sheet_ui` module.

#[cfg(test)]
use super::m3;
use super::paint::Painter;
use super::sheet_layout::SECTIONS;
use super::sheet_ui::{self, ActionState, RowControl, RowItem, SectionView, SheetView, ThemeCard, ThemesView, TopAction};
use crate::ui::{Hit, SettingsRow, UiModel};

#[cfg(target_os = "linux")]
use crate::decode::codec_from_slider;
/// Same answer `decode` gives when no headset decoder is present.
#[cfg(not(target_os = "linux"))]
fn codec_from_slider(_index: f32) -> u8 {
    framedesktop_protocol::CODEC_HEVC
}

/// Rows rest on this container; the sheet behind them is the surface.
#[cfg(test)]
pub const ROW_REST: m3::Rgb = m3::SURFACE_CONTAINER;

pub fn quality_name(preset: u8) -> &'static str {
    match preset {
        0 => "Sharp",
        2 => "Smooth",
        3 => "Battery",
        _ => "Balanced",
    }
}

/// Value text for a row, with units. A trailing `°` is drawn as a ring.
pub fn row_value(model: &UiModel, row: SettingsRow) -> String {
    let s = &model.screen;
    match row {
        SettingsRow::Size => format!("{:.0}°", s.width_deg),
        SettingsRow::Curve => format!("{:.0}%", s.curve * 100.0),
        SettingsRow::Distance => format!("{:.2} m", s.distance),
        SettingsRow::Height if s.height.abs() < 0.005 => "0.00 m".to_string(),
        SettingsRow::Height => format!("{:+.2} m", s.height),
        SettingsRow::Tilt => format!("{:.0}°", s.tilt),
        SettingsRow::Quality => quality_name(s.quality.round() as u8).to_string(),
        SettingsRow::Codec => framedesktop_protocol::codec_name(codec_from_slider(s.codec_index)).to_string(),
        SettingsRow::Sharpen => format!("{:.0}%", s.sharpen * 100.0),
        SettingsRow::Gamma => format!("{:.2}", s.gamma),
        SettingsRow::GameLook
        | SettingsRow::StreamStats
        | SettingsRow::LightMode
        | SettingsRow::StartWithWindows
        | SettingsRow::ShowFrameRate
        | SettingsRow::ResetLayout
        | SettingsRow::Back => String::new(),
    }
}

/// Discrete stops a slider shows, 0 for continuous.
fn stops(row: SettingsRow) -> usize {
    match row {
        SettingsRow::Quality => 4,
        SettingsRow::Codec => crate::ui::codec_count(),
        _ => 0,
    }
}

struct RowState {
    selected: bool,
    hovered: bool,
    pressed: bool,
    /// The trigger went down on the track, so the handle is held.
    dragging: bool,
    hovered_x: Option<f32>,
}

fn row_state(model: &UiModel, row: SettingsRow) -> RowState {
    let selected = model.settings_open && model.selected_row() == row;
    let hover = match model.hovered {
        Some(Hit::Settings { row: r, slider_pos, .. }) if r == row => Some(slider_pos),
        _ => None,
    };
    let hovered = hover.is_some();
    let pressed = hovered && model.pressed;
    let hovered_x = hover.flatten();
    RowState { selected, hovered, pressed, dragging: pressed && row.is_slider() && hovered_x.is_some(), hovered_x }
}

pub fn render_settings(p: &mut Painter, model: &UiModel, show_stats: bool) {
    if model.themes_open {
        let back_hovered = matches!(model.hovered, Some(Hit::ThemesBack));
        let cards = (0..sheet_ui::THEME_COUNT)
            .map(|index| {
                let hovered = matches!(model.hovered, Some(Hit::ThemeCard { index: h }) if h == index);
                ThemeCard {
                    label: sheet_ui::theme_name(index),
                    swatch: sheet_ui::theme_swatch_rgb(index),
                    active: index == model.theme,
                    selected: false,
                    hovered,
                    pressed: hovered && model.pressed,
                }
            })
            .collect();
        let view = ThemesView {
            back: ActionState {
                selected: false,
                hovered: back_hovered,
                pressed: back_hovered && model.pressed,
            },
            cards,
        };
        sheet_ui::render_themes(p, &view);
        return;
    }

    let modes = crate::gamelook::GameLookMode::ALL;
    let game_labels: Vec<&str> = modes.iter().map(|mode| mode.label()).collect();
    let game_current = crate::gamelook::GameLookMode::from_value(model.screen.game_look);
    let game_selected = modes.iter().position(|mode| *mode == game_current).unwrap_or(0);
    let game_auto = modes.iter().position(|mode| *mode == crate::gamelook::GameLookMode::Auto);

    let sections = SECTIONS
        .iter()
        .map(|section| SectionView {
            title: section.title,
            rows: section
                .rows
                .iter()
                .map(|&row| {
                    let state = row_state(model, row);
                    let control = match row {
                        SettingsRow::GameLook => RowControl::Segments {
                            labels: &game_labels,
                            selected: game_selected,
                            hovered: state.hovered_x.and_then(crate::ui::segment_at).map(|s| s as usize),
                            pressed: state.pressed,
                            dot: game_auto.filter(|_| model.game_detected),
                        },
                        SettingsRow::StreamStats => RowControl::Switch { on: show_stats },
                        SettingsRow::LightMode => RowControl::Switch { on: model.light_mode },
                        SettingsRow::StartWithWindows => RowControl::Switch { on: model.start_with_windows },
                        SettingsRow::ShowFrameRate => RowControl::Switch { on: model.show_frame_rate },
                        _ => RowControl::Slider {
                            t: model.screen.normalized_for(row).unwrap_or(0.0),
                            stops: stops(row),
                            value: row_value(model, row),
                            dragging: state.dragging,
                        },
                    };
                    RowItem {
                        label: row.label(),
                        selected: state.selected,
                        hovered: state.hovered,
                        pressed: state.pressed,
                        control,
                    }
                })
                .collect(),
        })
        .collect();

    let back = row_state(model, SettingsRow::Back);
    let reset = row_state(model, SettingsRow::ResetLayout);
    let themes_hovered = matches!(model.hovered, Some(Hit::ThemesChip));
    let view = SheetView {
        title: "Settings",
        back: ActionState { selected: back.selected, hovered: back.hovered, pressed: back.pressed },
        top_action: Some(TopAction {
            label: "Themes",
            swatch: sheet_ui::theme_swatch_rgb(model.theme),
            hovered: themes_hovered,
            pressed: themes_hovered && model.pressed,
            active: false,
        }),
        sections,
        reset: ActionState { selected: reset.selected, hovered: reset.hovered, pressed: reset.pressed },
    };
    sheet_ui::render_sheet(p, &view);
}
