//! Shared Material 3 bitmap for the SteamVR settings sheet, themes page,
//! and menu bar. Delegates all rendering to `scene_widgets` (the client's
//! shared Material 3 `ux` layer) so Standalone and SteamVR match 1:1.

use crate::scene_widgets::m3::{self, PX_PER_DP};
use crate::scene_widgets::sheet_ui::{
    self, ActionState, RowControl, RowItem, SectionView, SheetView, ThemeCard, ThemesView, TopAction,
};

use super::{fraction, row_value, Row, SceneMenu, MENU_TEX_H, MENU_TEX_W, SECTIONS, THEME_COUNT};

pub(super) fn theme_name(theme: u8) -> &'static str {
    sheet_ui::theme_name(theme)
}

pub(super) fn theme_swatch_rgb(theme: u8) -> m3::Rgb {
    sheet_ui::theme_swatch_rgb(theme)
}

/// Theme card index under SteamVR laser coordinates (`y_px = 0` at bottom,
/// `MENU_TEX_H` at top). Returns `None` on the top app bar or outside the cards.
pub(super) fn card_at(x_px: f32, y_px: f32) -> Option<u8> {
    if !x_px.is_finite() || !y_px.is_finite() {
        return None;
    }
    if x_px < 0.0 || x_px >= MENU_TEX_W as f32 || y_px < 0.0 || y_px >= MENU_TEX_H as f32 {
        return None;
    }
    let y_dp = (MENU_TEX_H as f32 - y_px) / PX_PER_DP;
    if y_dp < sheet_ui::TOP_BAR_DP {
        return None;
    }
    let last_bottom = sheet_ui::theme_card_band(THEME_COUNT as usize - 1).bottom();
    if y_dp > last_bottom + 12.0 {
        return None;
    }
    (0..THEME_COUNT)
        .min_by(|&a, &b| {
            sheet_ui::theme_card_band(a as usize)
                .distance(y_dp)
                .total_cmp(&sheet_ui::theme_card_band(b as usize).distance(y_dp))
        })
}

/// Menu bar bitmap. `hot` is the item under the laser.
pub fn bar(hot: Option<usize>, light_mode: bool) -> Vec<u8> {
    let labels = super::bar_label_list();
    crate::scene_widgets::bar_rgba(&labels, Some(super::BarItem::Standalone.index()), hot, light_mode)
}

/// Quiet rest-state reveal indicator for the bottom menu bar.
pub fn bar_hint(light_mode: bool) -> Vec<u8> {
    let labels = super::bar_label_list();
    crate::scene_widgets::bar_hint_rgba(&labels, light_mode)
}

pub fn raster(menu: &SceneMenu) -> Vec<u8> {
    if menu.themes {
        let cards = (0..THEME_COUNT)
            .map(|index| ThemeCard {
                label: theme_name(index),
                swatch: theme_swatch_rgb(index),
                active: index == menu.theme,
                selected: index == menu.card,
                hovered: menu.hovered == Some(index as usize),
                pressed: false,
            })
            .collect();
        let view = ThemesView {
            back: ActionState { selected: false, hovered: menu.back_hovered, pressed: false },
            cards,
        };
        return crate::scene_widgets::themes_rgba(MENU_TEX_W, MENU_TEX_H, &view, menu.light_mode);
    }

    let modes = crate::gamelook::GameLookMode::ALL;
    let game_labels: [&str; 3] = modes.map(|mode| mode.label());
    let game_selected = menu.game_look.index();
    let game_auto = modes.iter().position(|mode| *mode == crate::gamelook::GameLookMode::Auto);

    let sections = SECTIONS
        .iter()
        .map(|section| SectionView {
            title: section.title,
            rows: section
                .rows
                .iter()
                .map(|&row| {
                    let index = row.index();
                    let selected = index == menu.selected;
                    let hovered = menu.hovered == Some(index);
                    let dragging = menu.sliding == Some(index);
                    let pressed = dragging;
                    let control = match row {
                        Row::GameLook => RowControl::Segments {
                            labels: &game_labels,
                            selected: game_selected,
                            hovered: if hovered { menu.hovered_segment } else { None },
                            pressed: false,
                            dot: game_auto.filter(|_| menu.game_detected),
                        },
                        Row::LightMode => RowControl::Switch { on: menu.light_mode },
                        Row::StartWithWindows => RowControl::Switch { on: menu.start_with_windows },
                        Row::ShowFrameRate => RowControl::Switch { on: menu.show_fps },
                        _ => RowControl::Slider {
                            t: fraction(menu, row).unwrap_or(0.0),
                            stops: if row == Row::Quality { super::SCALES.len() } else { 0 },
                            value: row_value(menu, row),
                            dragging,
                        },
                    };
                    RowItem {
                        label: row.label(),
                        selected,
                        hovered,
                        pressed,
                        control,
                    }
                })
                .collect(),
        })
        .collect();

    let back_idx = Row::Back.index();
    let reset_idx = Row::ResetLayout.index();
    let view = SheetView {
        title: "Settings",
        back: ActionState {
            selected: menu.selected == back_idx,
            hovered: menu.hovered == Some(back_idx),
            pressed: false,
        },
        top_action: Some(TopAction {
            label: "Themes",
            swatch: theme_swatch_rgb(menu.theme),
            hovered: menu.themes_hovered,
            pressed: false,
            active: false,
        }),
        sections,
        reset: ActionState {
            selected: menu.selected == reset_idx,
            hovered: menu.hovered == Some(reset_idx),
            pressed: false,
        },
    };
    crate::scene_widgets::sheet_rgba(MENU_TEX_W, MENU_TEX_H, &view, menu.light_mode)
}
