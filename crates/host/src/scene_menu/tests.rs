use super::*;
use crate::scene_panel::placement_delta;

fn pulse(menu: &mut SceneMenu, sample: Sample, t: &mut u64) {
    *t += REPEAT_MS;
    menu.apply(sample, *t);
    *t += 20;
    menu.apply(Sample::default(), *t);
}

fn hold_x(menu: &mut SceneMenu, x: f32, steps: u32, t: &mut u64) {
    for _ in 0..steps {
        *t += REPEAT_MS;
        menu.apply(Sample { stick_x: x, ..Sample::default() }, *t);
    }
    *t += 20;
    menu.apply(Sample::default(), *t);
}

fn select(menu: &mut SceneMenu, row: Row, t: &mut u64) {
    for _ in 0..ROW_COUNT + 1 {
        if menu.row() == row {
            break;
        }
        let y = if menu.row().index() > row.index() { 1.0 } else { -1.0 };
        pulse(menu, Sample { stick_y: y, ..Sample::default() }, t);
    }
    assert_eq!(menu.row(), row);
}

fn open(menu: &mut SceneMenu, t: &mut u64) {
    pulse(menu, Sample { menu_down: true, ..Sample::default() }, t);
    assert!(menu.open);
}

#[test]
fn default_menu_curve_is_0_45_and_scale_is_2() {
    let menu = SceneMenu::default();
    assert_eq!(menu.curve, 0.45);
    assert_eq!(menu.scale, 2.0);
    assert_eq!(menu.quality_label(), "Max");
    assert_eq!(menu.width_deg, 90.0);
    assert_eq!(menu.distance, 4.0);
    assert_eq!(menu.x_m, 0.0);
    assert_eq!(menu.sharpen, 0.45);
    assert_eq!(menu.gamma, 1.0);
    assert_eq!(menu.theme, 0);
    assert!(!menu.themes);
    assert!(!menu.open);
}

#[test]
fn stick_adjust_clamps_at_the_ends_of_each_range() {
    let mut menu = SceneMenu::default();
    let mut t = 0u64;
    open(&mut menu, &mut t);

    hold_x(&mut menu, 1.0, 40, &mut t);
    assert_eq!(menu.width_deg, WIDTH_MAX);
    hold_x(&mut menu, -1.0, 40, &mut t);
    assert_eq!(menu.width_deg, WIDTH_MIN);

    select(&mut menu, Row::Curve, &mut t);
    hold_x(&mut menu, 1.0, 40, &mut t);
    assert_eq!(menu.curve, CURVE_MAX);
    hold_x(&mut menu, -1.0, 40, &mut t);
    assert_eq!(menu.curve, CURVE_MIN);

    select(&mut menu, Row::Distance, &mut t);
    hold_x(&mut menu, 1.0, 150, &mut t);
    assert_eq!(menu.distance, DISTANCE_MAX);
    hold_x(&mut menu, -1.0, 200, &mut t);
    assert_eq!(menu.distance, DISTANCE_MIN);

    select(&mut menu, Row::Height, &mut t);
    hold_x(&mut menu, 1.0, 150, &mut t);
    assert_eq!(menu.height, HEIGHT_MAX);
    hold_x(&mut menu, -1.0, 300, &mut t);
    assert_eq!(menu.height, HEIGHT_MIN);

    select(&mut menu, Row::Tilt, &mut t);
    hold_x(&mut menu, 1.0, 20, &mut t);
    assert_eq!(menu.tilt_deg, TILT_MAX);
    hold_x(&mut menu, -1.0, 20, &mut t);
    assert_eq!(menu.tilt_deg, TILT_MIN);

    select(&mut menu, Row::Quality, &mut t);
    hold_x(&mut menu, 1.0, 5, &mut t);
    assert_eq!(menu.scale, 2.0);
    assert_eq!(menu.quality_label(), "Max");
    hold_x(&mut menu, -1.0, 5, &mut t);
    assert_eq!(menu.scale, 1.0);
    assert_eq!(menu.quality_label(), "Standard");
    hold_x(&mut menu, 1.0, 1, &mut t);
    assert_eq!(menu.scale, 1.5);
    assert_eq!(menu.quality_label(), "High");

    select(&mut menu, Row::Sharpen, &mut t);
    hold_x(&mut menu, 1.0, 30, &mut t);
    assert_eq!(menu.sharpen, SHARPEN_MAX);
    hold_x(&mut menu, -1.0, 30, &mut t);
    assert_eq!(menu.sharpen, SHARPEN_MIN);
}

#[test]
fn laser_hits_a_row_and_the_track_drags_the_slider() {
    let mut menu = SceneMenu::default();
    menu.open = true;
    let size_y = row_center_laser_y(Row::Size);
    let label_x = 60.0;
    assert_eq!(SceneMenu::row_at(label_x, size_y), Some(Row::Size.index()));
    assert!(SceneMenu::row_at(-1.0, size_y).is_none());
    menu.laser_click(SLIDER_TRACK_L, size_y);
    assert!((menu.width_deg - WIDTH_MIN).abs() < 1e-3);
    let slid = menu.laser_slide(SLIDER_TRACK_R);
    assert!(slid.values_changed);
    assert!((menu.width_deg - WIDTH_MAX).abs() < 1e-3);
    menu.end_slide();
    // Clicking the label column selects without moving the slider value.
    menu.laser_click(label_x, size_y);
    assert!((menu.width_deg - WIDTH_MAX).abs() < 1e-3);
    let back_y = row_center_laser_y(Row::Back);
    menu.laser_hover(label_x, back_y);
    assert_eq!(menu.hovered, Some(Row::Back.index()));
    assert_eq!(menu.row(), Row::Size, "the laser does not move the stick selection");
    menu.laser_away();
    assert_eq!(menu.hovered, None);
    menu.laser_click(label_x, back_y);
    assert!(!menu.open);
}

#[test]
fn themes_chip_opens_cards_and_a_card_sets_the_room() {
    let mut menu = SceneMenu::default();
    menu.open = true;
    let (rx, ry, rw, rh) = crate::scene_widgets::sheet_ui::top_action_rect();
    let scale = crate::scene_widgets::m3::PX_PER_DP;
    let chip_x = (rx + rw * 0.5) * scale;
    let chip_y = MENU_TEX_H as f32 - (ry + rh * 0.5) * scale;
    assert!(SceneMenu::themes_button_at(chip_x, chip_y));
    assert!(SceneMenu::row_at(chip_x, chip_y).is_none());
    menu.laser_click(chip_x, chip_y);
    assert!(menu.themes);
    let sunrise_y = MENU_TEX_H as f32 - crate::scene_widgets::sheet_ui::theme_card_band(1).center() * scale;
    menu.laser_click(MENU_TEX_W as f32 * 0.5, sunrise_y);
    assert_eq!(menu.theme, 1);
    let last_card = THEME_COUNT - 1;
    let last_band = crate::scene_widgets::sheet_ui::theme_card_band(last_card as usize);
    assert!(last_band.bottom() <= MENU_DP_H, "all {THEME_COUNT} theme cards fit inside the sheet");
    let last_y = MENU_TEX_H as f32 - last_band.center() * scale;
    menu.laser_click(MENU_TEX_W as f32 * 0.5, last_y);
    assert_eq!(menu.theme, last_card);
    let pixels = raster(&menu);
    assert_eq!(pixels.len(), MENU_TEX_W as usize * MENU_TEX_H as usize * 4);
    // Clicking the top app bar on the Themes page returns to Settings.
    menu.laser_click(60.0, row_center_laser_y(Row::Back));
    assert!(!menu.themes);
}

#[test]
fn light_mode_switch_toggles_and_changes_raster_palette() {
    let mut menu = SceneMenu::default();
    menu.open = true;
    let y = row_center_laser_y(Row::LightMode);
    let update = menu.laser_click(MENU_TEX_W as f32 * 0.5, y);
    assert_eq!(update.light_mode_on, Some(true));
    assert!(menu.light_mode);
    let light_px = raster(&menu);
    assert_eq!(light_px[3], 0, "rounded top-left corner stays transparent");
    let top_mid = pixel(&light_px, MENU_TEX_W as usize / 2, 16);
    assert_eq!(&top_mid[..3], &crate::scene_widgets::m3::LIGHT.surface);
    let update = menu.laser_click(MENU_TEX_W as f32 * 0.5, y);
    assert_eq!(update.light_mode_on, Some(false));
    assert!(!menu.light_mode);
    let dark_px = raster(&menu);
    let dark_mid = pixel(&dark_px, MENU_TEX_W as usize / 2, 16);
    assert_eq!(&dark_mid[..3], &crate::scene_widgets::m3::DARK.surface);
}

#[test]
fn gamma_stick_moves_and_clamps() {
    let mut menu = SceneMenu::default();
    let mut t = 0u64;
    open(&mut menu, &mut t);
    select(&mut menu, Row::Gamma, &mut t);
    hold_x(&mut menu, 1.0, 40, &mut t);
    assert_eq!(menu.gamma, GAMMA_MAX);
    hold_x(&mut menu, -1.0, 40, &mut t);
    assert_eq!(menu.gamma, GAMMA_MIN);
}

#[test]
fn b_toggles_back_closes_and_reset_restores_curve() {
    let mut menu = SceneMenu::default();
    let mut t = 0u64;
    open(&mut menu, &mut t);
    pulse(&mut menu, Sample { menu_down: true, ..Sample::default() }, &mut t);
    assert!(!menu.open);
    open(&mut menu, &mut t);

    select(&mut menu, Row::Curve, &mut t);
    hold_x(&mut menu, -1.0, 4, &mut t);
    assert!(menu.curve < 0.45);

    select(&mut menu, Row::Quality, &mut t);
    hold_x(&mut menu, -1.0, 2, &mut t);
    assert_eq!(menu.scale, 1.0);

    select(&mut menu, Row::ResetLayout, &mut t);
    pulse(&mut menu, Sample { accept_down: true, ..Sample::default() }, &mut t);
    assert!((menu.curve - 0.45).abs() < 1e-5);
    assert_eq!(menu.scale, 2.0);
    assert!(menu.open);

    // A on a slider does nothing.
    select(&mut menu, Row::Size, &mut t);
    let width = menu.width_deg;
    pulse(&mut menu, Sample { accept_down: true, ..Sample::default() }, &mut t);
    assert_eq!(menu.width_deg, width);
    assert!(menu.open);

    select(&mut menu, Row::Back, &mut t);
    pulse(&mut menu, Sample { accept_down: true, ..Sample::default() }, &mut t);
    assert!(!menu.open);
}

#[test]
fn stick_repeats_no_faster_than_150ms() {
    let mut menu = SceneMenu::default();
    menu.apply(Sample { menu_down: true, ..Sample::default() }, 0);
    menu.apply(Sample { stick_x: 1.0, ..Sample::default() }, 0);
    assert_eq!(menu.width_deg, 95.0);
    menu.apply(Sample { stick_x: 1.0, ..Sample::default() }, 100);
    assert_eq!(menu.width_deg, 95.0);
    menu.apply(Sample { stick_x: 1.0, ..Sample::default() }, 150);
    assert_eq!(menu.width_deg, 100.0);
}

#[test]
fn saved_pairs_round_trip_and_clamp() {
    let mut menu = SceneMenu::default();
    menu.curve = 0.2;
    menu.scale = 1.5;
    menu.x_m = -0.25;
    let pairs = menu.saved_pairs();
    assert!(pairs.iter().any(|(k, v)| *k == "scene_layout" && v == "2"));
    let mut loaded = SceneMenu::default();
    loaded.curve = 0.0;
    let migrated = loaded.load_pairs(|key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str()));
    assert!(!migrated);
    assert!((loaded.curve - 0.2).abs() < 1e-4);
    assert_eq!(loaded.scale, 1.5);
    assert!((loaded.x_m + 0.25).abs() < 1e-4);
    assert_eq!(loaded.width_deg, DEFAULT_WIDTH_DEG);

    let mut clamped = SceneMenu::default();
    clamped.load_pairs(|key| if key == "scene_curve" { Some("9") } else { None });
    assert_eq!(clamped.curve, 1.0);
    clamped.load_pairs(|_| None);
    assert_eq!(clamped.curve, 1.0);
}

#[test]
fn selected_row_is_highlighted_and_labelled() {
    let pixels = raster(&SceneMenu::default());
    assert_eq!(pixels.len(), MENU_TEX_W as usize * MENU_TEX_H as usize * 4);
    let scale = crate::scene_widgets::m3::PX_PER_DP;
    let size_band = row_band(Row::Size);
    let curve_band = row_band(Row::Curve);
    let sample_x = (20.0 * scale) as usize;
    let hi = pixel(&pixels, sample_x, (size_band.center() * scale) as usize);
    let other = pixel(&pixels, sample_x, (curve_band.center() * scale) as usize);
    assert_eq!(&hi[..3], &crate::scene_widgets::m3::DARK.primary_container);
    assert_eq!(&other[..3], &crate::scene_widgets::m3::DARK.surface_container);
    let y0 = (size_band.top * scale) as usize;
    let y1 = (size_band.bottom() * scale) as usize;
    let x0 = (crate::scene_widgets::sheet_ui::CONTENT_X * scale) as usize;
    let x1 = (SLIDER_TRACK_L) as usize;
    let mut lit = false;
    for y in y0..y1 {
        for x in x0..x1 {
            if pixel(&pixels, x, y)[0] > 200 {
                lit = true;
            }
        }
    }
    assert!(lit, "Size label is drawn");
}

#[test]
fn laser_hover_selection_and_drag_draw_apart() {
    let scale = crate::scene_widgets::m3::PX_PER_DP;
    let sample = |pixels: &[u8], row: Row| {
        let y = (row_band(row).center() * scale) as usize;
        pixel(pixels, (20.0 * scale) as usize, y)
    };
    let mut menu = SceneMenu::default();
    menu.open = true;
    let rest = raster(&menu);
    menu.laser_hover(60.0, row_center_laser_y(Row::Distance));
    let hover = raster(&menu);
    assert_eq!(sample(&hover, Row::Size), sample(&rest, Row::Size), "selection unchanged");
    assert_ne!(sample(&hover, Row::Distance), sample(&rest, Row::Distance), "hover layer");
    assert_ne!(sample(&hover, Row::Distance), sample(&hover, Row::Size), "hover is not selection");
    menu.laser_hover(60.0, row_center_laser_y(Row::Size));
    let both = raster(&menu);
    assert_ne!(sample(&both, Row::Size), sample(&rest, Row::Size), "hover shows on the selected row");
    menu.laser_click(SLIDER_TRACK_L + 1.0, row_center_laser_y(Row::Size));
    let held = raster(&menu);
    assert_ne!(sample(&held, Row::Size), sample(&both, Row::Size), "pressed layer while dragging");
}

#[test]
fn overlay_top_y_selects_back_and_bottom_y_selects_reset() {
    let x = 80.0;
    let top = MENU_TEX_H as f32 - 4.0;
    let bottom = 4.0;
    assert_eq!(SceneMenu::row_at(x, top), Some(Row::Back.index()));
    assert_eq!(SceneMenu::row_at(x, bottom), Some(Row::ResetLayout.index()));
    assert_eq!(SceneMenu::row_at(x, row_center_laser_y(Row::Size)), Some(Row::Size.index()));
}

#[test]
fn layout_before_2_rewrites_width_and_distance_only() {
    let mut menu = SceneMenu::default();
    let migrated = menu.load_pairs(|key| match key {
        "scene_width_deg" => Some("120"),
        "scene_distance_m" => Some("1.8"),
        "scene_x_m" => Some("0.4"),
        "scene_height_m" => Some("0.3"),
        "scene_tilt_deg" => Some("10"),
        "scene_curve" => Some("0.2"),
        "scene_scale" => Some("1.5"),
        "scene_sharpen" => Some("0.1"),
        "scene_layout" => Some("1"),
        _ => None,
    });
    assert!(migrated);
    assert_eq!(menu.width_deg, 90.0);
    assert_eq!(menu.distance, 4.0);
    assert!((menu.x_m - 0.4).abs() < 1e-4);
    assert!((menu.height - 0.3).abs() < 1e-4);
    assert!((menu.tilt_deg - 10.0).abs() < 1e-4);
    assert!((menu.curve - 0.2).abs() < 1e-4);
    assert_eq!(menu.scale, 1.5);
    assert!((menu.sharpen - 0.1).abs() < 1e-4);

    let mut missing = SceneMenu::default();
    assert!(missing.load_pairs(|key| match key {
        "scene_width_deg" => Some("110"),
        "scene_distance_m" => Some("2.2"),
        "scene_curve" => Some("0.7"),
        _ => None,
    }));
    assert_eq!(missing.width_deg, 90.0);
    assert_eq!(missing.distance, 4.0);
    assert!((missing.curve - 0.7).abs() < 1e-4);

    let mut kept = SceneMenu::default();
    assert!(!kept.load_pairs(|key| match key {
        "scene_width_deg" => Some("100"),
        "scene_distance_m" => Some("2.5"),
        "scene_layout" => Some("2"),
        "scene_curve" => Some("0.15"),
        _ => None,
    }));
    assert_eq!(kept.width_deg, 100.0);
    assert_eq!(kept.distance, 2.5);
    assert!((kept.curve - 0.15).abs() < 1e-4);
}

#[test]
fn reset_layout_restores_the_prime_pose() {
    let mut menu = SceneMenu::default();
    menu.open = true;
    menu.width_deg = 40.0;
    menu.distance = 2.0;
    menu.x_m = 1.25;
    menu.curve = 0.1;
    menu.laser_click(MENU_TEX_W as f32 * 0.5, row_center_laser_y(Row::ResetLayout));
    assert_eq!(menu.width_deg, 90.0);
    assert_eq!(menu.distance, 4.0);
    assert_eq!(menu.x_m, 0.0);
    assert_eq!(menu.curve, DEFAULT_CURVE);
    assert!(menu.open);
}

#[test]
fn grip_pose_writes_placement_and_keeps_curve() {
    let mut menu = SceneMenu::default();
    menu.curve = 0.33;
    menu.tilt_deg = 12.0;
    menu.sharpen = 0.2;
    menu.scale = 1.5;
    assert!(menu.apply_grip_pose(1.0, 0.2, 3.0, 80.0));
    assert_eq!(menu.x_m, 1.0);
    assert_eq!(menu.height, 0.2);
    assert_eq!(menu.distance, 3.0);
    assert_eq!(menu.width_deg, 80.0);
    assert_eq!(menu.curve, 0.33);
    assert_eq!(menu.tilt_deg, 12.0);
    assert_eq!(menu.sharpen, 0.2);
    assert_eq!(menu.scale, 1.5);
    assert!(menu.apply_grip_pose(9.0, 4.0, 12.0, 10.0));
    assert_eq!(menu.x_m, X_MAX);
    assert_eq!(menu.height, HEIGHT_MAX);
    assert_eq!(menu.distance, DISTANCE_MAX);
    assert_eq!(menu.width_deg, WIDTH_MIN);
    assert_eq!(menu.curve, 0.33);
}

fn posed() -> SceneMenu {
    let mut menu = SceneMenu::default();
    menu.distance = 2.0;
    menu.height = 0.1;
    menu.x_m = -0.2;
    menu.width_deg = 100.0;
    menu.curve = 0.2;
    menu.tilt_deg = 5.0;
    menu.scale = 1.5;
    menu.sharpen = 0.1;
    menu
}

#[test]
fn slide_open_eases_across_about_0_22s() {
    assert_eq!(slide_open(0.37, 0.0, true), 0.37);
    assert_eq!(slide_open(0.37, -0.1, false), 0.37);
    assert_eq!(slide_open(0.37, f32::NAN, true), 0.37);
    assert!((slide_open(0.0, 0.22, true) - 1.0).abs() < 1e-4);
    assert!(slide_open(1.0, 0.22, false).abs() < 1e-4);
    let quarter = slide_open(0.0, 0.22 * 0.25, true);
    assert!((quarter - 0.15625).abs() < 1e-4, "{quarter}");
    assert!(quarter < 0.25);
    let mid = slide_open(0.0, 0.11, true);
    assert!((mid - 0.5).abs() < 1e-4);
    assert!((slide_open(mid, 0.11, true) - 1.0).abs() < 1e-4);
    let partial = slide_open(0.0, 0.2, true);
    assert!(partial > 0.9 && partial < 1.0, "{partial}");
}

#[test]
fn forward_hand_motion_on_distance_leaves_height_and_x() {
    let mut menu = posed();
    let (forward_m, up_m, right_m) = placement_delta(0.0, 0.0, [0.0, 0.0, 0.25]);
    assert!((forward_m - 0.25).abs() < 1e-5);
    assert!(right_m.abs() < 1e-5 && up_m.abs() < 1e-5);
    assert!(menu.apply_tool_motion(ToolMotion::Distance, forward_m));
    assert!((menu.distance - 2.25).abs() < 1e-4);
    assert_eq!(menu.height, 0.1);
    assert_eq!(menu.x_m, -0.2);
    assert_eq!(menu.width_deg, 100.0);
    assert_eq!(menu.curve, 0.2);
    assert_eq!(menu.tilt_deg, 5.0);
    assert_eq!(menu.scale, 1.5);
    let pairs = menu.saved_pairs();
    assert!(pairs.iter().any(|(key, value)| *key == "scene_distance_m" && value == "2.25"));
    assert!(pairs.iter().any(|(key, value)| *key == "scene_height_m" && value == "0.1"));
    assert!(pairs.iter().any(|(key, value)| *key == "scene_x_m" && value == "-0.2"));
    assert!(pairs.iter().any(|(key, value)| *key == "scene_layout" && value == "2"));
    assert_eq!(menu.width_deg, DEFAULT_WIDTH_DEG + 10.0);
    menu.distance = DISTANCE_MAX;
    assert!(!menu.apply_tool_motion(ToolMotion::Distance, 0.5));
    assert_eq!(menu.distance, DISTANCE_MAX);
    assert_eq!(DEFAULT_DISTANCE_M, 4.0);
    assert_eq!(DEFAULT_WIDTH_DEG, 90.0);
    assert_eq!(SCENE_LAYOUT, 2);
}

#[test]
fn vertical_hand_motion_on_height_leaves_distance_and_x() {
    let mut menu = posed();
    let (forward_m, up_m, right_m) = placement_delta(0.0, 0.0, [0.0, 0.25, 0.0]);
    assert!((up_m - 0.25).abs() < 1e-5);
    assert!(forward_m.abs() < 1e-5 && right_m.abs() < 1e-5);
    assert!(menu.apply_tool_motion(ToolMotion::Height, up_m));
    assert!((menu.height - 0.35).abs() < 1e-4);
    assert_eq!(menu.distance, 2.0);
    assert_eq!(menu.x_m, -0.2);
    assert_eq!(menu.width_deg, 100.0);
    assert_eq!(menu.curve, 0.2);
    let pairs = menu.saved_pairs();
    assert!(pairs.iter().any(|(key, value)| *key == "scene_height_m" && value == "0.35"));
    assert!(pairs.iter().any(|(key, value)| *key == "scene_distance_m" && value == "2"));
    assert!(pairs.iter().any(|(key, value)| *key == "scene_layout" && value == "2"));
}

#[test]
fn pan_orbits_at_the_same_radius_and_keeps_facing_the_user() {
    let mut menu = posed();
    let radius = (menu.x_m.powi(2) + menu.distance.powi(2)).sqrt();
    let yaw = menu.yaw_deg;
    assert!(menu.apply_tool_motion(ToolMotion::Pan, 30.0));
    assert!(((menu.x_m.powi(2) + menu.distance.powi(2)).sqrt() - radius).abs() < 1e-3);
    let angle = menu.x_m.atan2(menu.distance).to_degrees();
    assert!((angle - ((-0.2f32).atan2(2.0).to_degrees() + 30.0)).abs() < 1e-2, "{angle}");
    assert!((menu.yaw_deg - (yaw - 30.0)).abs() < 1e-2, "turns with the swing: yaw {}", menu.yaw_deg);
    assert_eq!(menu.height, 0.1);
    assert_eq!(menu.width_deg, 100.0);
    assert!(menu.apply_tool_motion(ToolMotion::Pan, 400.0));
    assert!((menu.distance - DISTANCE_MIN).abs() < 1e-3, "stops in front: {}", menu.distance);
    assert!(!menu.apply_tool_motion(ToolMotion::Pan, 10.0));
    assert!(menu.saved_pairs().iter().any(|(key, _)| *key == "scene_x_m"));
    assert!(tool_gain(0.5, PAN_TOOL_GAIN_DEG) >= YAW_MAX);
    assert!(tool_gain(0.5, DISTANCE_TOOL_GAIN) > 5.0 && tool_gain(0.01, DISTANCE_TOOL_GAIN) < 0.03);
}

#[test]
fn standalone_bar_item_asks_for_the_stream() {
    assert_eq!(BarItem::from_frac(0.0), Some(BarItem::Recenter));
    assert_eq!(BarItem::from_frac(3.0 / 6.0 + 0.01), Some(BarItem::Standalone));
    assert_eq!(BarItem::from_frac(0.99), Some(BarItem::Stats));
    assert!(BarItem::from_frac(-0.01).is_none());
    assert_eq!(BarItem::Standalone.label(), "Exit SteamVR");
}

#[test]
fn exit_steamvr_button_fits_its_label() {
    assert_eq!(BarItem::ALL[3].label(), "Exit SteamVR");
    assert_eq!(BarItem::Standalone.label(), "Exit SteamVR");
    let pad = crate::scene_widgets::LABEL_PAD;
    let labels = bar_label_list();
    let widths: Vec<f32> = labels.iter().copied().map(crate::scene_widgets::label_width_dp).collect();
    let cell = crate::scene_widgets::cell_width(&widths, pad, crate::scene_widgets::BAR_MIN_CELL_DP);
    let exit = crate::scene_widgets::label_width_dp("Exit SteamVR");
    let settings = crate::scene_widgets::label_width_dp("Settings");
    let same_size = crate::font::medium().width_f("Exit SteamVR", 14.0);
    let settings_same = crate::font::medium().width_f("Settings", 14.0);
    assert!((exit - same_size).abs() < 1e-3, "mode label uses the bar type size");
    assert!((settings - settings_same).abs() < 1e-3, "other labels use that same type size");
    assert!(cell + 1e-3 >= exit + pad * 2.0, "cell {cell} text {exit} pad {pad}");
    assert!(cell + 1e-3 >= settings + pad * 2.0, "settings keeps the same pad");
    assert!((cell - exit) * 0.5 + 1e-3 >= pad);
    assert!((cell - settings) * 0.5 + 1e-3 >= pad);

    let pixels = bar_bitmap(None, false);
    let (width, height) = bar_tex_size();
    assert_eq!(pixels.len(), width as usize * height as usize * 4);
    let cell_px = width as f32 / labels.len() as f32;
    let pad_px = pad * (width as f32 / crate::scene_menu::bar_dp_size().0);
    let left = 3.0 * cell_px;
    let right = 4.0 * cell_px;
    let mut ink = 0u32;
    let mut min_x = width as i32;
    let mut max_x = 0i32;
    let y0 = (height as f32 * 0.35) as i32;
    let y1 = (height as f32 * 0.65) as i32;
    for y in y0..y1 {
        for x in left as i32..right as i32 {
            let i = (y as usize * width as usize + x as usize) * 4;
            let px = [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]];
            if !bar_ink(px) {
                continue;
            }
            ink += 1;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
        }
    }
    assert!(ink > 20, "Exit SteamVR is drawn");
    assert!(min_x as f32 >= left + pad_px - 1.0, "text starts inside the pad, x {min_x}");
    assert!((max_x as f32) <= right - pad_px + 1.0, "text ends inside the pad, x {max_x}");
}

fn bar_ink(px: [u8; 4]) -> bool {
    let rest = [0x2B, 0x29, 0x30];
    px[3] > 200
        && (px[0].abs_diff(rest[0]) > 24 || px[1].abs_diff(rest[1]) > 24 || px[2].abs_diff(rest[2]) > 24)
}

fn pixel(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
    let width = MENU_TEX_W as usize;
    let offset = (y * width + x) * 4;
    pixels[offset..offset + 4].try_into().unwrap()
}

#[test]
fn laser_click_toggles_switches_and_merge_preserves_them() {
    let mut menu = SceneMenu { open: true, ..SceneMenu::default() };
    let x = MENU_TEX_W as f32 * 0.5;
    let mut merged = MenuUpdate::default();
    merged.merge(menu.laser_click(x, row_center_laser_y(Row::LightMode)));
    merged.merge(menu.laser_click(x, row_center_laser_y(Row::StartWithWindows)));
    merged.merge(menu.laser_click(x, row_center_laser_y(Row::ShowFrameRate)));
    assert_eq!(merged.light_mode_on, Some(true));
    assert_eq!(merged.startup_on, Some(true));
    assert_eq!(merged.show_fps_on, Some(false));
    assert!(menu.light_mode);
    assert!(menu.start_with_windows);
    assert!(!menu.show_fps);
    menu.sync_external_switches(
        merged.light_mode_on.unwrap(),
        merged.startup_on.unwrap(),
        merged.show_fps_on.unwrap(),
    );
    assert!(menu.light_mode);
    assert!(menu.start_with_windows);
    assert!(!menu.show_fps);
}

#[test]
fn game_look_segments_stick_laser_persist_and_detect_dot() {
    use crate::gamelook::GameLookMode;
    let mut menu = SceneMenu::default();
    assert_eq!(menu.game_look, GameLookMode::Auto);
    let mut t = 0u64;
    open(&mut menu, &mut t);
    select(&mut menu, Row::GameLook, &mut t);
    hold_x(&mut menu, 1.0, 1, &mut t);
    assert_eq!(menu.game_look, GameLookMode::On);
    hold_x(&mut menu, 1.0, 5, &mut t);
    assert_eq!(menu.game_look, GameLookMode::Off);
    hold_x(&mut menu, -1.0, 5, &mut t);
    assert_eq!(menu.game_look, GameLookMode::Auto);

    let y = row_center_laser_y(Row::GameLook);
    let (left, right) = crate::scene_widgets::sheet_ui::SEGMENT_SPAN;
    let seg_x = |i: usize| (left + (right - left) * (i as f32 + 0.5) / 3.0) * MENU_TEX_W as f32;
    // Label column does not change the selected segment.
    let label_upd = menu.laser_click(60.0, y);
    assert!(!label_upd.values_changed);
    assert_eq!(menu.game_look, GameLookMode::Auto);
    let on_upd = menu.laser_click(seg_x(1), y);
    assert!(on_upd.values_changed);
    assert_eq!(menu.game_look, GameLookMode::On);
    let off_upd = menu.laser_click(seg_x(2), y);
    assert!(off_upd.values_changed);
    assert_eq!(menu.game_look, GameLookMode::Off);
    menu.laser_hover(seg_x(0), y);
    assert_eq!(menu.hovered_segment, Some(0));

    // Persistence round-trip & ResetLayout preservation.
    let pairs = menu.saved_pairs();
    assert!(pairs.iter().any(|(k, v)| *k == "scene_game_look" && v == "off"));
    let mut loaded = SceneMenu::default();
    loaded.load_pairs(|key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str()));
    assert_eq!(loaded.game_look, GameLookMode::Off);
    select(&mut menu, Row::ResetLayout, &mut t);
    pulse(&mut menu, Sample { accept_down: true, ..Sample::default() }, &mut t);
    assert_eq!(menu.game_look, GameLookMode::Off);

    // Game-detected dot updates revision and bitmap.
    let rev_before = menu.revision();
    let before = raster(&menu);
    menu.sync_game_detected(true);
    assert_ne!(menu.revision(), rev_before);
    let after = raster(&menu);
    assert_ne!(before, after);
}
