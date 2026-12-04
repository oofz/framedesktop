use super::*;

// Panel used across the geometry tests: 1.6 m wide, 0.9 m tall.
const W: f32 = 1.6;
const H: f32 = 0.9;
// Toolbar/panel sizes at the default viewing distance.
const SIZES: UiSizes = UiSizes { bar_w: 0.9, bar_h: 0.11, settings_w: 1.1, settings_h: 0.56, icon_w: 1.5, icon_h: 0.22 };

fn bar_item_center(index: usize) -> (f32, f32) {
    bar_item_rect(W, H, SIZES, index).center()
}

fn row_center(index: usize) -> (f32, f32) {
    settings_row_rect(W, H, SIZES, index).center()
}

/// Panel-local x of the point `t` along the drawn slider track.
fn track_x(t: f32) -> f32 {
    let (left, right) = crate::ux::sheet_layout::TRACK_SPAN;
    (left + t * (right - left) - 0.5) * SIZES.settings_w
}

#[test]
fn labels_cover_every_entry() {
    assert_eq!(MenuItem::LaunchSteamVr.label(), "Launch SteamVR");
    for item in MenuItem::ALL {
        assert!(!item.label().is_empty());
        assert_eq!(MenuItem::from_index(item.index()), item);
    }
    for row in SettingsRow::ALL {
        assert!(!row.label().is_empty());
        assert_eq!(SettingsRow::from_index(row.index()), row);
    }
    for (index, tool) in LayoutTool::ALL.iter().enumerate() {
        assert!(!tool.label().is_empty());
        assert_eq!(LayoutTool::from_index(index), *tool);
    }
    assert!(SettingsRow::SHEET.iter().all(|row| row.sheet_index().is_some()));
    assert_eq!(SettingsRow::SHEET.len(), SettingsRow::ALL.len());
    assert!(SettingsRow::Size.is_slider());
    assert!(!SettingsRow::Back.is_slider());
    assert!(!SettingsRow::ResetLayout.is_slider());
}

#[test]
fn bar_rect_is_below_panel() {
    let bar = bar_rect(W, H, SIZES);
    assert!(bar.max_y <= -H / 2.0, "bar must hang below the panel: {bar:?}");
    assert!((bar.height() - SIZES.bar_h).abs() < 1e-6);
    // A compact centred toolbar, never the desktop panel's width.
    assert!((bar.width() - SIZES.bar_w).abs() < 1e-6);
    assert!(bar.width() < W, "bar must not span the panel: {bar:?}");
    assert!((bar.center().0).abs() < 1e-6, "bar is centred: {bar:?}");
    assert!((bar.min_y - (-H / 2.0 - BAR_GAP - SIZES.bar_h)).abs() < 1e-6);
    assert!((bar.max_y - (-H / 2.0 - BAR_GAP)).abs() < 1e-6);
}

#[test]
fn hit_each_bar_item_center() {
    for (index, item) in MenuItem::ALL.iter().enumerate() {
        let (x, y) = bar_item_center(index);
        let hit = hit_test(x, y, W, H, false, SIZES);
        assert_eq!(
            hit,
            Some(Hit::Bar {
                index,
                item: *item
            }),
            "item {index} at ({x}, {y})"
        );
    }
    // Bar is still hittable while settings are open (panel has priority
    // only where it overlaps, and it does not overlap the bar).
    let (x, y) = bar_item_center(0);
    assert_eq!(
        hit_test(x, y, W, H, true, SIZES),
        Some(Hit::Bar {
            index: 0,
            item: MenuItem::Recenter
        })
    );
}

#[test]
fn hit_miss_outside_bar_and_panel() {
    // Panel centre is neither bar nor (closed) settings.
    assert_eq!(hit_test(0.0, 0.0, W, H, false, SIZES), None);
    // Far outside everything.
    assert_eq!(hit_test(10.0, 10.0, W, H, false, SIZES), None);
    assert_eq!(hit_test(0.0, -10.0, W, H, true, SIZES), None);
    // Just above the bar (inside the panel, settings closed).
    let bar = bar_rect(W, H, SIZES);
    assert_eq!(hit_test(0.0, bar.max_y + 0.05, W, H, false, SIZES), None);
    // Just below the bar.
    assert_eq!(hit_test(0.0, bar.min_y - 0.05, W, H, false, SIZES), None);
    // Beside the bar.
    assert_eq!(hit_test(bar.max_x + 0.05, bar.center().1, W, H, false, SIZES), None);
    // Degenerate input never hits.
    assert_eq!(hit_test(f32::NAN, 0.0, W, H, false, SIZES), None);
    assert_eq!(hit_test(0.0, 0.0, 0.0, H, false, SIZES), None);
}

#[test]
fn hit_margin_snaps_to_the_nearest_item() {
    // Just outside the drawn bar, and right on an item boundary: the
    // nearest item still wins instead of a pixel-perfect miss.
    let bar = bar_rect(W, H, SIZES);
    let hit = hit_test(bar.min_x - 0.02, bar.center().1, W, H, false, SIZES);
    assert_eq!(hit, Some(Hit::Bar { index: 0, item: MenuItem::Recenter }));
    let hit = hit_test(bar.max_x + 0.02, bar.center().1, W, H, false, SIZES);
    assert_eq!(hit.map(|h| h.index()), Some(MenuItem::ALL.len() - 1));
    // Clearly outside the margin is still a miss.
    assert_eq!(hit_test(bar.max_x + 0.2, bar.center().1, W, H, false, SIZES), None);
}

#[test]
fn chrome_appears_only_when_the_laser_enters_its_area() {
    let panel_h = 2.0;
    let bar = bar_rect(3.0, panel_h, SIZES);
    let reveal = bar_reveal_rect(3.0, panel_h, SIZES);
    assert!(reveal.contains(0.0, bar.center().1));
    assert!(!reveal.contains(0.0, 0.0), "the middle of the desktop is not the bar");
    let bottom = -panel_h * 0.5;
    assert!(reveal.contains(0.0, bottom + 0.04));
    let icons = icon_reveal_rect(panel_h, SIZES);
    let strip = icon_strip_rect(panel_h, SIZES);
    assert!(icons.contains(strip.center().0, strip.center().1));
    assert!(!icons.contains(0.0, 0.0));
    assert!(icons.contains(0.0, panel_h * 0.5 - 0.04));
    assert_eq!(fade_step(0.0, 1.0, 0.0), 0.0);
    assert!((fade_step(0.0, 1.0, 0.18) - 1.0).abs() < 1e-4);
    let mid = fade_step(0.0, 1.0, 0.09);
    assert!(mid > 0.4 && mid < 0.6, "half step {mid}");
    assert_eq!(fade_step(1.0, 0.0, 0.0), 1.0);
}

#[test]
fn menu_is_hidden_until_toggled_and_hiding_closes_settings() {
    // A3: nothing of the bar exists at launch; one Menu press shows
    // it, the next hides it (and any settings it had opened).
    let mut model = UiModel::new();
    assert!(!model.bar_visible());
    assert!(model.toggle_menu());
    assert!(model.bar_visible());
    model.open_settings();
    assert!(model.settings_open);
    assert!(!model.toggle_menu());
    assert!(!model.bar_visible());
    assert!(!model.settings_open, "hiding the bar closes its settings");
}

#[test]
fn toggle_settings_opens_and_closes_settings_and_bar() {
    let mut model = UiModel::new();
    assert!(!model.settings_open);
    assert!(model.toggle_settings());
    assert!(model.settings_open);
    assert!(model.bar_visible());
    assert!(!model.toggle_settings());
    assert!(!model.settings_open);
    assert!(!model.bar_visible());
}

#[test]
fn settings_slide_is_200ms_ease_out() {
    assert_eq!(slide_progress(0.0), 0.0);
    assert_eq!(slide_progress(SETTINGS_SLIDE_MS), 1.0);
    assert_eq!(slide_progress(10_000.0), 1.0);
    let mid = slide_progress(SETTINGS_SLIDE_MS / 2.0);
    assert!(mid > 0.5 && mid < 1.0, "ease-out front-loads motion: {mid}");
    // The sheet starts a full sheet-height above its top-edge resting place.
    assert_eq!(slide_offset_m(0.0, 0.55), 0.55);
    assert_eq!(slide_offset_m(1.0, 0.55), 0.0);
    // Resting sheet anchors its top edge to the top of the quad and stays clear of bar and icons.
    let sheet = settings_rect(W, H, SIZES);
    let bar = bar_rect(W, H, SIZES);
    assert!((sheet.max_y - H * 0.5).abs() < 1e-6, "sheet top anchors to quad top: {sheet:?}");
    assert!(sheet.min_y > bar.max_y, "sheet stays clear of menu bar below: {sheet:?} vs {bar:?}");
    // Wide 21:9 panel still keeps the sheet inside the quad without stretching its aspect ratio.
    let wide_sizes = crate::ux::ui_sizes(2.1);
    let wide_sheet = settings_rect(3.52, 1.47, wide_sizes);
    let wide_bar = bar_rect(3.52, 1.47, wide_sizes);
    assert!((wide_sheet.max_y - 1.47 * 0.5).abs() < 1e-5);
    assert!(wide_sheet.min_y > wide_bar.max_y, "wide sheet clears menu bar");
    assert!(
        ((wide_sheet.width() / wide_sheet.height()) - (wide_sizes.settings_w / wide_sizes.settings_h)).abs() < 1e-4,
        "aspect ratio stays exact"
    );
}

#[test]
fn light_mode_row_toggles_and_returns_action() {
    let mut model = UiModel::new();
    model.open_settings();
    model.hover(SettingsRow::LightMode.sheet_index().unwrap());
    assert!(!model.light_mode);
    assert_eq!(model.activate(), UiAction::SetLightMode(true));
    assert!(model.light_mode);
    assert_eq!(model.activate(), UiAction::SetLightMode(false));
    assert!(!model.light_mode);
}

#[test]
fn bar_items_work_while_settings_are_open() {
    // Regression: the bar stays visible under the settings panel, but
    // activating it used the settings-row selection and fired the
    // wrong action (or nothing).
    let mut model = UiModel::new();
    model.open_settings();
    assert_eq!(model.activate_bar_item(MenuItem::Recenter.index()), UiAction::Recenter);
    assert!(model.settings_open, "recenter leaves the panel open");
    assert_eq!(model.activate_bar_item(MenuItem::Quality.index()), UiAction::CyclePreset);
    // The Settings bar item closes the panel it opened.
    assert_eq!(model.activate_bar_item(MenuItem::Settings.index()), UiAction::ToggleSettings);
    assert!(!model.settings_open);
    assert_eq!(model.activate_bar_item(MenuItem::Settings.index()), UiAction::ToggleSettings);
    assert!(model.settings_open);
}

#[test]
fn settings_rows_hit_only_when_open() {
    for (index, row) in SettingsRow::SHEET.iter().enumerate() {
        let (x, y) = row_center(index);
        // Closed: the same point is a miss.
        assert_eq!(hit_test(x, y, W, H, false, SIZES), None, "row {index} closed");
        // Open: the row is hit, sliders report a position.
        let hit = hit_test(x, y, W, H, true, SIZES).expect("row hit");
        match hit {
            Hit::Settings {
                index: got,
                row: got_row,
                slider_pos,
            } => {
                assert_eq!(got, index);
                assert_eq!(got_row, *row);
                if row.is_slider() {
                    let pos = slider_pos.expect("slider pos");
                    let want = if *row == SettingsRow::GameLook { 0.5 } else { crate::ux::sheet_layout::track_position_clamped(0.5) };
                    assert!((pos - want).abs() < 0.01, "centre hit {want}, got {pos}");
                } else {
                    assert_eq!(slider_pos, None);
                }
            }
            other => panic!("expected settings hit, got {other:?}"),
        }
    }
    // Slider position tracks x along the drawn track; the label beside it
    // reports no position, so a press there only selects the row.
    let (_, y) = row_center(SettingsRow::Sharpen.sheet_index().unwrap());
    let left = hit_test(track_x(0.02), y, W, H, true, SIZES).unwrap();
    let right = hit_test(track_x(0.98), y, W, H, true, SIZES).unwrap();
    assert!(left.slider_pos().unwrap() < 0.1);
    assert!(right.slider_pos().unwrap() > 0.9);
    let label = hit_test(-SIZES.settings_w / 2.0 + 0.01, y, W, H, true, SIZES).unwrap();
    assert_eq!(label.slider_pos(), None);
}

#[test]
fn selection_wraps() {
    let mut model = UiModel::new();
    assert_eq!(model.selected_item(), MenuItem::Recenter);
    model.move_selection(-1);
    assert_eq!(model.selected_item(), MenuItem::Stats, "wraps to last");
    model.move_selection(1);
    assert_eq!(model.selected_item(), MenuItem::Recenter, "wraps to first");
    model.move_selection(6);
    assert_eq!(model.selected_item(), MenuItem::Recenter, "full lap");
    model.hover(3);
    assert_eq!(model.selected_item(), MenuItem::LaunchSteamVr);
    model.hover(99);
    assert_eq!(model.selected, 99 % MenuItem::ALL.len());

    // In settings, selection wraps over the rows instead.
    model.open_settings();
    assert_eq!(model.selected_row(), SettingsRow::Size);
    model.move_selection(-1);
    assert_eq!(model.selected_row(), SettingsRow::Back);
    model.move_selection(1);
    assert_eq!(model.selected_row(), SettingsRow::Size);
}

#[test]
fn activate_returns_right_actions() {
    let mut model = UiModel::new();
    model.show_menu();
    assert!(model.bar_visible());
    let expected = [
        (MenuItem::Recenter, UiAction::Recenter),
        (MenuItem::Keyboard, UiAction::ToggleKeyboard),
        (MenuItem::LaunchSteamVr, UiAction::LaunchSteamVr),
        (MenuItem::Quality, UiAction::CyclePreset),
        (MenuItem::Stats, UiAction::ToggleStats),
    ];
    for (item, action) in expected {
        model.hover(item.index());
        assert_eq!(model.activate(), action, "{item:?}");
        assert!(!model.settings_open);
    }

    // Settings opens the panel; Back closes it again.
    model.hover(MenuItem::Settings.index());
    assert_eq!(model.activate(), UiAction::ToggleSettings);
    assert!(model.settings_open);
    model.hover(SettingsRow::Back.sheet_index().unwrap());
    assert_eq!(model.activate(), UiAction::ToggleSettings);
    assert!(!model.settings_open);

    // Reset Layout restores defaults and reports the reset.
    model.open_settings();
    model.screen.width_deg = 120.0;
    model.screen.curve = 0.9;
    model.hover(SettingsRow::ResetLayout.sheet_index().unwrap());
    assert_eq!(model.activate(), UiAction::ResetLayout);
    assert_eq!(model.screen, ScreenAdjust::default());
    assert!(model.settings_open, "reset does not close the panel");

    // Plain click on a slider row is a no-op.
    model.hover(SettingsRow::Quality.sheet_index().unwrap());
    assert_eq!(model.activate(), UiAction::None);
}

#[test]
fn slider_adjust_applies_and_clamps() {
    let mut model = UiModel::new();
    // Closed panel: adjust does nothing.
    assert_eq!(model.adjust(1.0), UiAction::None);
    assert_eq!(model.screen, ScreenAdjust::default());

    model.open_settings();

    // Sharpen is on the sheet: 0.45 + 0.5, then clamps at 1.0 and 0.0.
    model.hover(SettingsRow::Sharpen.sheet_index().unwrap());
    match model.adjust(0.5) {
        UiAction::AdjustSetting { row, delta, value } => {
            assert_eq!(row, SettingsRow::Sharpen);
            assert!((value - 0.95).abs() < 1e-6, "{value}");
            assert!((delta - 0.5).abs() < 1e-6, "{delta}");
        }
        other => panic!("expected AdjustSetting, got {other:?}"),
    }
    assert!((model.screen.sharpen - 0.95).abs() < 1e-6);
    match model.adjust(10.0) {
        UiAction::AdjustSetting { value, .. } => assert_eq!(value, SHARPEN_MAX),
        other => panic!("expected AdjustSetting, got {other:?}"),
    }
    assert_eq!(model.screen.sharpen, 1.0);
    // Already at the clamp: no movement, no action.
    assert_eq!(model.adjust(1.0), UiAction::None);
    match model.adjust(-10.0) {
        UiAction::AdjustSetting { value, .. } => assert_eq!(value, SHARPEN_MIN),
        other => panic!("expected AdjustSetting, got {other:?}"),
    }

    // Size stays on the sheet. The value scale still clamps through the model.
    match model.screen.apply(SettingsRow::Size, 1.0) {
        Some((_, value)) => assert_eq!(value, 110.0, "80 + 1.0 * 30deg scale"),
        None => panic!("size is a slider"),
    }
    model.screen.set_value(SettingsRow::Size, 10_000.0);
    assert_eq!(model.screen.width_deg, WIDTH_DEG_MAX);
    model.screen.set_value(SettingsRow::Distance, -5.0);
    assert_eq!(model.screen.distance, DISTANCE_MIN);
    model.screen.set_value(SettingsRow::Tilt, 999.0);
    assert_eq!(model.screen.tilt, TILT_MAX);
    model.screen.set_value(SettingsRow::Height, -999.0);
    assert_eq!(model.screen.height, HEIGHT_MIN);

    // Button rows never adjust.
    model.hover(SettingsRow::Back.sheet_index().unwrap());
    assert_eq!(model.adjust(1.0), UiAction::None);
}

#[test]
fn slider_normalized_positions_round_trip() {
    let mut screen = ScreenAdjust::default();
    for row in SettingsRow::ALL {
        if !row.is_slider() {
            assert_eq!(screen.value_for(row), None);
            assert_eq!(screen.set_normalized(row, 0.5), None);
            continue;
        }
        if row == SettingsRow::GameLook {
            let (left, right) = SEGMENT_SPAN;
            let third = (right - left) / 3.0;
            assert_eq!(screen.set_normalized(row, left + third * 0.5), Some(0.0));
            assert_eq!(screen.set_normalized(row, left + third * 1.5), Some(1.0));
            assert_eq!(screen.set_normalized(row, left + third * 2.5), Some(2.0));
            assert_eq!(screen.set_normalized(row, 1.0), Some(2.0));
            assert_eq!(screen.set_normalized(row, 0.2), None, "the label picks nothing");
            assert_eq!(screen.game_look, 2.0);
            continue;
        } else if row == SettingsRow::Quality {
            assert_eq!(screen.set_normalized(row, 0.25), Some(1.0));
        } else if row == SettingsRow::Codec {
            assert_eq!(screen.set_normalized(row, 0.6), Some(1.0));
        } else {
            let value = screen.set_normalized(row, 0.25).unwrap();
            let back = screen.normalized_for(row).unwrap();
            assert!((back - 0.25).abs() < 1e-5, "{row:?}: {value} -> {back}");
        }
        // Extremes land exactly on the range ends.
        screen.set_normalized(row, -1.0);
        assert_eq!(screen.normalized_for(row), Some(0.0));
        screen.set_normalized(row, 2.0);
        assert_eq!(screen.normalized_for(row), Some(1.0));
    }
}

#[test]
fn apply_slider_hit_sets_value_from_position() {
    let mut model = UiModel::new();
    model.open_settings();
    let (_, y) = row_center(SettingsRow::Sharpen.sheet_index().unwrap());
    // Hit near the right end of the Sharpen track.
    let hit = hit_test(track_x(0.95), y, W, H, true, SIZES).unwrap();
    let before = model.screen.sharpen;
    match model.apply_slider_hit(hit) {
        UiAction::AdjustSetting { row, delta, value } => {
            assert_eq!(row, SettingsRow::Sharpen);
            assert!(value > before, "{value} should exceed {before}");
            assert!((delta - (value - before)).abs() < 1e-6);
            assert_eq!(model.screen.sharpen, value);
        }
        other => panic!("expected AdjustSetting, got {other:?}"),
    }
    // A bar hit through the same entry point only hovers.
    let (x, y) = bar_item_center(1);
    let hit = hit_test(x, y, W, H, true, SIZES).unwrap();
    assert_eq!(model.apply_slider_hit(hit), UiAction::None);
}

#[test]
fn hover_hit_tracks_changes() {
    let mut model = UiModel::new();
    let (x, y) = bar_item_center(2);
    let hit = hit_test(x, y, W, H, false, SIZES);
    assert!(model.hover_hit(hit), "first hover is a change");
    assert!(!model.hover_hit(hit), "same hover again is not");
    assert_eq!(model.selected_item(), MenuItem::Keyboard);
    assert!(model.hover_hit(None), "clearing hover is a change");
    assert!(!model.hover_hit(None));
}

#[test]
fn layout_icons_sit_above_the_panel() {
    let strip = icon_strip_rect(H, SIZES);
    let sheet = settings_rect(W, H, SIZES);
    assert!(strip.min_y >= H * 0.5, "icons start at the top edge of the panel");
    assert!(strip.min_y >= sheet.max_y, "icons clear the settings sheet");
    for (index, tool) in LayoutTool::ALL.iter().enumerate() {
        let (x, y) = icon_cell_rect(H, SIZES, index).center();
        assert_eq!(icon_hit(x, y, H, SIZES), Some(*tool));
        assert!(
            !matches!(hit_test(x, y, W, H, true, SIZES), Some(Hit::Settings { .. })),
            "icon {tool:?} must not be a sheet row"
        );
    }
    // A point on the sheet is not an icon.
    let (x, y) = row_center(0);
    assert_eq!(icon_hit(x, y, H, SIZES), None);
    assert!(matches!(
        hit_test(x, y, W, H, true, SIZES),
        Some(Hit::Settings { row: SettingsRow::Size, .. })
    ));
}
