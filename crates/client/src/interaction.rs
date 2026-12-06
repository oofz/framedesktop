//! Controller aiming, UI/keyboard/desktop input routing, button edges,
//! and periodic host stats / Game Look synchronization.

use crate::grab::{Screen, Vec3};

/// Decide whether the client connects immediately with a resolved secret or
/// opens the PC picker, based on `--pattern`, `--host`, `--key`, and a stored
/// trusted secret matching `--host`.
pub(crate) fn resolve_connect_key(
    pattern: bool,
    has_host: bool,
    arg_key: Option<[u8; 32]>,
    trusted_for_host: Option<[u8; 32]>,
) -> (Option<[u8; 32]>, bool) {
    let key = if pattern {
        None
    } else if has_host {
        arg_key.or(trusted_for_host)
    } else {
        arg_key
    };
    let initial_picking = !pattern && key.is_none();
    (key, initial_picking)
}

/// If no interactive surface was hit yet, project a short idle beam from the
/// first active controller roughly facing the desktop screen so the user can
/// immediately see where they are aiming.
pub(crate) fn idle_ray_endpoint(
    screen: &Screen,
    hands: &[(bool, Vec3, Vec3); 2],
) -> Option<(Vec3, Vec3, Vec3)> {
    let (_, _, screen_normal) = screen.basis();
    for index in [1usize, 0usize] {
        let (active, origin, dir) = hands[index];
        if active && dir.dot(screen_normal) < -0.35 {
            return Some((origin, dir, origin.add(dir.scale(0.85))));
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::Sender;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use framedesktop_protocol::{InputState, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};
    use openxr as xr;

    use crate::clientnet::{Out, Shared};
    use crate::devlog;
    use crate::gamelook;
    use crate::grab::{self, Controls, Hand, Screen, Vec3};
    use crate::picker_flow::PickerState;
    use crate::pointer;
    use crate::settings::ClientSettings;
    use crate::streamstats;
    use crate::ui::{self, Hit, UiModel};
    use crate::ui_actions::{apply_ui_action, mirror_screen, send_key_chord};
    use crate::ux;
    use crate::vrstate;
    use crate::xr_setup::Actions;

    pub(crate) struct AimResult {
        pub(crate) chrome: Screen,
        pub(crate) view_distance: f32,
        pub(crate) ui_sizes: ui::UiSizes,
        pub(crate) settings_front: f32,
        pub(crate) bar_front: f32,
        pub(crate) icon_front: f32,
        pub(crate) kb_plane: Option<Screen>,
        pub(crate) aim_point: Option<Vec3>,
        pub(crate) aim_origin: Vec3,
        pub(crate) aim_dir: Vec3,
        pub(crate) aim_hand: usize,
        pub(crate) near_bar: bool,
        pub(crate) near_icons: bool,
    }

    pub(crate) struct InteractionState {
        pub(crate) look_tuning: gamelook::Look,
        pub(crate) game_look: gamelook::GameLookState,
        pub(crate) last_game_poll: Instant,
        pub(crate) stats_track: streamstats::Track,
        pub(crate) stats_strip: streamstats::Strip,
        pub(crate) told_stats: bool,
        pub(crate) told_ready: bool,
        pub(crate) keyboard_open: bool,
        pub(crate) kb_input: ux::kbinput::KeyboardInput,
        pub(crate) kb_epoch: u32,
        pub(crate) prev_keyboard_open: bool,
        pub(crate) selected_monitor: usize,
        pub(crate) prev_trigger: [bool; 2],
        pub(crate) layout_hold: Option<grab::LayoutHold>,
        pub(crate) layout_hover: Option<ui::LayoutTool>,
        pub(crate) sheet_drag: Option<(ui::SettingsRow, usize)>,
        pub(crate) prev_menu: bool,
        pub(crate) prev_y: bool,
        pub(crate) launch_counter: u64,
        pub(crate) y_pressed_at: Option<Instant>,
        pub(crate) prev_b_menu: bool,
        pub(crate) menu_tap: vrstate::DoubleTap,
        pub(crate) prev_settings_open: bool,
        pub(crate) settings_opened_at: Option<Instant>,
        pub(crate) prev_stick_click: [bool; 2],
        pub(crate) desk_aim: grab::DesktopAim,
        pub(crate) last_ui_render: Instant,
        pub(crate) ui_dirty: bool,
        pub(crate) chrome_anchor: ux::anchor::ChromeAnchor,
        pub(crate) started: Instant,
        pub(crate) last_settings_save: Instant,
        pub(crate) hover_haptics: pointer::HoverHaptics,
        pub(crate) bar_fade: f32,
        pub(crate) icon_fade: f32,
        pub(crate) desk_scroll_accum: f32,
        pub(crate) last_chrome: Instant,
    }

    impl InteractionState {
        pub(crate) fn new(settings: &ClientSettings) -> Self {
            let now = Instant::now();
            Self {
                look_tuning: gamelook::Look::load_tuning(),
                game_look: gamelook::GameLookState::new(),
                last_game_poll: now,
                stats_track: streamstats::Track::default(),
                stats_strip: streamstats::Strip::default(),
                told_stats: settings.show_stats,
                told_ready: false,
                keyboard_open: settings.keyboard_open,
                kb_input: ux::kbinput::KeyboardInput::default(),
                kb_epoch: 0,
                prev_keyboard_open: false,
                selected_monitor: 0,
                prev_trigger: [false; 2],
                layout_hold: None,
                layout_hover: None,
                sheet_drag: None,
                prev_menu: false,
                prev_y: false,
                launch_counter: 0,
                y_pressed_at: None,
                prev_b_menu: false,
                menu_tap: vrstate::DoubleTap::new(),
                prev_settings_open: false,
                settings_opened_at: None,
                prev_stick_click: [false; 2],
                desk_aim: grab::DesktopAim::new(),
                last_ui_render: now - Duration::from_secs(1),
                ui_dirty: true,
                chrome_anchor: ux::anchor::ChromeAnchor::default(),
                started: now,
                last_settings_save: now,
                hover_haptics: pointer::HoverHaptics::new(),
                bar_fade: 0.0,
                icon_fade: 0.0,
                desk_scroll_accum: 0.0,
                last_chrome: now,
            }
        }

        #[allow(clippy::too_many_arguments)]
        pub(crate) fn step_chrome_and_input(
            &mut self,
            hands: &[Hand; 2],
            head_pos: Vec3,
            dt: f32,
            desk_w: u32,
            desk_h: u32,
            steamvr_active: bool,
            pattern_mode: bool,
            picker_picking: bool,
            current_yaw: f32,
            controls: &mut Controls,
            settings: &mut ClientSettings,
            ui: &mut UiModel,
            actions: &Actions,
            session: &xr::Session<xr::Vulkan>,
            input_tx: &Sender<Out>,
            shared: &Arc<Shared>,
        ) -> AimResult {
            // The keyboard and the settings sheet take turns; opening the
            // keyboard places it again under the screen where it is now.
            if ui.settings_open && !self.prev_settings_open && self.keyboard_open {
                self.keyboard_open = false;
            }
            if self.keyboard_open != self.prev_keyboard_open {
                if self.keyboard_open {
                    self.kb_epoch = self.kb_epoch.wrapping_add(1);
                    ui.close_settings();
                } else {
                    self.kb_input.reset();
                }
                self.prev_keyboard_open = self.keyboard_open;
                self.ui_dirty = true;
            }
            // Menu/settings physical sizes from fixed angular sizes at the
            // panel's viewing distance: a compact toolbar at any panel size.
            let chrome_shown = ui.bar_visible()
                || ui.settings_open
                || self.keyboard_open
                || settings.show_stats
                || self.bar_fade > 0.04
                || self.icon_fade > 0.04
                || self.layout_hold.is_some()
                || self.sheet_drag.is_some();
            let chrome = self.chrome_anchor.update(
                chrome_shown,
                &controls.screen,
                controls.relocations.wrapping_add(self.kb_epoch),
            );
            let view_distance = (chrome.center.x.powi(2) + chrome.center.z.powi(2)).sqrt().clamp(0.4, 10.0);
            let ui_sizes = ux::ui_sizes(view_distance);
            let (chrome_right, chrome_up, chrome_normal) = chrome.basis();
            let (live_right, live_up, live_normal) = controls.screen.basis();
            let cv = |v: Vec3| crate::curve::Vec3::new(v.x, v.y, v.z);
            let settings_rect = ui::settings_rect(chrome.width, chrome.height(), ui_sizes);
            let latch_front = |overlay_w: f32, clearance: f32| {
                crate::curve::latched_front_offset_m(
                    cv(chrome.center),
                    cv(chrome_right),
                    cv(chrome_normal),
                    chrome.width,
                    chrome.curve_amount,
                    cv(controls.screen.center),
                    cv(live_right),
                    cv(live_up),
                    cv(live_normal),
                    controls.screen.width,
                    controls.screen.height(),
                    controls.screen.curve_amount,
                    overlay_w,
                    clearance,
                    cv(head_pos),
                )
            };
            let settings_front = latch_front(
                settings_rect.width(),
                framedesktop_protocol::screen::SETTINGS_CLEARANCE_M,
            );
            let bar_front = latch_front(ui_sizes.bar_w, 0.02);
            let icon_front = latch_front(ui_sizes.icon_w, 0.02);
            let settings_plane = Screen {
                center: chrome.center.add(chrome_normal.scale(settings_front)),
                ..chrome
            };
            let bar_plane = Screen {
                center: chrome.center.add(chrome_normal.scale(bar_front)),
                ..chrome
            };
            let icon_plane = Screen {
                center: chrome.center.add(chrome_normal.scale(icon_front)),
                ..chrome
            };
            let kb_plane = self
                .keyboard_open
                .then(|| ux::kbplace::place(&chrome, ui_sizes.bar_h, view_distance));
            let mut kb_hits: [Option<(ux::kblayout::Target, f32, f32)>; 2] = [None, None];
            if let Some(plane) = kb_plane.as_ref().filter(|_| !steamvr_active) {
                for (index, hand) in hands.iter().enumerate() {
                    if hand.active {
                        kb_hits[index] = ux::kbplace::target(plane, hand.origin, hand.dir);
                    }
                }
            }
            let mut kb_aim = false;
            // Pick the aiming hand: right first, then left. Identical behaviour
            // from either controller.
            let mut ui_hit: Option<Hit> = None;
            let mut icon_hit_now: Option<ui::LayoutTool> = None;
            let mut near_bar = false;
            let mut near_icons = false;
            let mut desk_sample: Option<grab::DesktopAimSample> = None;
            let mut aim_point: Option<Vec3> = None;
            let mut aim_origin = Vec3::new(0.0, 0.0, 0.0);
            let mut aim_dir = Vec3::new(0.0, 0.0, -1.0);
            let mut aim_hand = 1usize;
            if !steamvr_active {
                for index in [1usize, 0usize] {
                    let hand = &hands[index];
                    if !hand.active {
                        continue;
                    }
                    let dir = hand.dir;
                    let panel_w = chrome.width;
                    let panel_h = chrome.height();
                    let icon_local = grab::plane_local(&icon_plane, hand.origin, dir);
                    let (ilx, ily) = icon_local.map(|(lx, ly, _)| (lx, ly)).unwrap_or((f32::NAN, f32::NAN));
                    let bar_local = grab::plane_local(&bar_plane, hand.origin, dir);
                    let (blx, bly) = bar_local.map(|(lx, ly, _)| (lx, ly)).unwrap_or((f32::NAN, f32::NAN));
                    let settings_local = ui
                        .settings_open
                        .then(|| grab::plane_local(&settings_plane, hand.origin, dir))
                        .flatten();
                    let (slx, sly) = settings_local.map(|(lx, ly, _)| (lx, ly)).unwrap_or((f32::NAN, f32::NAN));
                    let plane_point = |plane: &Screen, lx: f32, ly: f32, lift: f32| {
                        plane
                            .center
                            .add(chrome_right.scale(lx))
                            .add(chrome_up.scale(ly))
                            .add(chrome_normal.scale(lift))
                    };
                    if ui::bar_reveal_rect(panel_w, panel_h, ui_sizes).contains(blx, bly) {
                        near_bar = true;
                    }
                    if ui::icon_reveal_rect(panel_h, ui_sizes).contains(ilx, ily) {
                        near_icons = true;
                    }
                    if !self.keyboard_open {
                        if let Some(tool) = ui::icon_hit(ilx, ily, panel_h, ui_sizes) {
                            icon_hit_now = Some(tool);
                            aim_hand = index;
                            aim_origin = hand.origin;
                            aim_dir = dir;
                            aim_point = Some(plane_point(&icon_plane, ilx, ily, 0.008));
                            break;
                        }
                    }
                    if let (Some(plane), Some((_, kx, ky))) = (kb_plane.as_ref(), kb_hits[index]) {
                        kb_aim = true;
                        aim_hand = index;
                        aim_origin = hand.origin;
                        aim_dir = dir;
                        aim_point = Some(ux::kbplace::point(plane, kx, ky, 0.01));
                        break;
                    }
                    if ui.settings_open {
                        if let Some(hit @ (Hit::Settings { .. } | Hit::ThemesChip | Hit::ThemesBack | Hit::ThemeCard { .. })) =
                            ui::hit_test_with_themes(slx, sly, panel_w, panel_h, true, ui.themes_open, ui_sizes)
                        {
                            ui_hit = Some(hit);
                            aim_hand = index;
                            aim_origin = hand.origin;
                            aim_dir = dir;
                            aim_point = Some(plane_point(&settings_plane, slx, sly, 0.008));
                            break;
                        }
                    }
                    let bar_hit = ui::hit_test(blx, bly, panel_w, panel_h, false, ui_sizes);
                    if bar_hit.is_some() {
                        ui_hit = bar_hit;
                        aim_hand = index;
                        aim_origin = hand.origin;
                        aim_dir = dir;
                        aim_point = Some(plane_point(&bar_plane, blx, bly, 0.008));
                        break;
                    }
                    // A key press owns its hand until the trigger lets go.
                    if self.kb_input.capturing(index) {
                        continue;
                    }
                    if self.layout_hold.is_none() && self.sheet_drag.is_none() && !picker_picking {
                        if let Some(sample) = self.desk_aim.step(
                            index,
                            &controls.screen,
                            hand.origin,
                            dir,
                            hand.trigger,
                            dt,
                            desk_w,
                            desk_h,
                        ) {
                            desk_sample = Some(sample);
                            aim_hand = index;
                            aim_origin = hand.origin;
                            let to_hit = sample.world_point.sub(hand.origin);
                            let dist =
                                (to_hit.x * to_hit.x + to_hit.y * to_hit.y + to_hit.z * to_hit.z).sqrt();
                            aim_dir = if dist > 1e-4 { to_hit.scale(1.0 / dist) } else { dir };
                            aim_point = Some(sample.world_point);
                            break;
                        }
                    }
                    if near_icons && icon_local.is_some() {
                        aim_hand = index;
                        aim_origin = hand.origin;
                        aim_dir = dir;
                        aim_point = Some(plane_point(&icon_plane, ilx, ily, 0.008));
                        break;
                    }
                    if near_bar && bar_local.is_some() {
                        aim_hand = index;
                        aim_origin = hand.origin;
                        aim_dir = dir;
                        aim_point = Some(plane_point(&bar_plane, blx, bly, 0.008));
                        break;
                    }
                }
            }
            if desk_sample.is_none() {
                self.desk_aim.clear();
            }
            if let Some(hold) = self.layout_hold {
                if !hands[hold.hand].trigger || !hands[hold.hand].active {
                    self.layout_hold = None;
                    devlog::action("layout tool release");
                }
            }
            if let Some((_, hand)) = self.sheet_drag {
                if !hands[hand].trigger {
                    self.sheet_drag = None;
                }
            }
            // A captured tool or slider ignores whatever the laser is over now:
            // the drag stays on the control the trigger went down on, and the
            // menu holds its own pose while the screen moves.
            let mut scrolled_desktop = false;
            if let Some(hold) = self.layout_hold {
                let hand = hands[hold.hand];
                hold.step(controls, hand.origin, hand.dir);
                aim_origin = hand.origin;
                aim_dir = hand.dir;
                if let Some((lx, ly, _)) = grab::plane_local(&icon_plane, hand.origin, hand.dir) {
                    aim_point = Some(
                        icon_plane
                            .center
                            .add(chrome_right.scale(lx))
                            .add(chrome_up.scale(ly))
                            .add(chrome_normal.scale(0.008)),
                    );
                }
            } else if let Some((row, hand_index)) = self.sheet_drag {
                let hand = hands[hand_index];
                aim_origin = hand.origin;
                aim_dir = hand.dir;
                if let Some((lx, ly, _)) = grab::plane_local(&settings_plane, hand.origin, hand.dir) {
                    let rect = settings_rect;
                    let frac = ((lx - rect.min_x) / rect.width().max(0.001)).clamp(0.0, 1.0);
                    let hit = Hit::Settings {
                        index: row.sheet_index().unwrap_or(0),
                        row,
                        slider_pos: Some(ui::drag_position(row, frac)),
                    };
                    aim_point = Some(
                        settings_plane
                            .center
                            .add(chrome_right.scale(lx))
                            .add(chrome_up.scale(ly))
                            .add(chrome_normal.scale(0.008)),
                    );
                    let action = ui.apply_slider_hit(hit);
                    apply_ui_action(
                        action,
                        settings,
                        ui,
                        &mut self.keyboard_open,
                        controls,
                        current_yaw,
                        input_tx,
                        shared,
                        &mut self.ui_dirty,
                        &mut self.launch_counter,
                    );
                }
            } else {
                if self.layout_hover != icon_hit_now {
                    self.layout_hover = icon_hit_now;
                    self.ui_dirty = true;
                }
                let hand_aim = hands[aim_hand];
                let trigger_edge = hand_aim.trigger && !self.prev_trigger[aim_hand];
                let stick_click_edge = hand_aim.stick_click && !self.prev_stick_click[aim_hand];
                if let Some(tool) = icon_hit_now.filter(|_| trigger_edge) {
                    if tool == ui::LayoutTool::Reset {
                        controls.reset_location();
                        devlog::action("layout tool Reset");
                    } else if !controls.screen_moving() {
                        self.layout_hold = Some(grab::LayoutHold::begin(
                            tool,
                            aim_hand,
                            hand_aim.origin,
                            hand_aim.dir,
                            controls,
                        ));
                        devlog::action(format!("layout tool {}", tool.label()));
                    }
                    actions.tick(session, aim_hand);
                    self.ui_dirty = true;
                } else if kb_aim {
                    // Keys are handled per hand by `kb_input` below.
                    ui.hover_hit(None);
                    if ui.pressed {
                        ui.pressed = false;
                        self.ui_dirty = true;
                    }
                } else if ui_hit.is_some() {
                    let changed = ui.hover_hit(ui_hit);
                    let pressed = hand_aim.trigger && ui.hovered.is_some();
                    if ui.pressed != pressed {
                        ui.pressed = pressed;
                        self.ui_dirty = true;
                    }
                    let hover_index = ui_hit
                        .map(|hit| aim_hand * 1000 + hit.index() + if ui.settings_open { 500 } else { 0 });
                    if changed && self.hover_haptics.update(hover_index) == pointer::HapticDecision::Tick {
                        actions.tick(session, aim_hand);
                    }
                    if trigger_edge {
                        actions.tick(session, aim_hand);
                        if let Some(hit) = ui_hit {
                            if let Hit::Settings { row, slider_pos, .. } = hit {
                                if row.is_slider() && slider_pos.is_some() {
                                    self.sheet_drag = Some((row, aim_hand));
                                    let action = ui.apply_slider_hit(hit);
                                    apply_ui_action(
                                        action,
                                        settings,
                                        ui,
                                        &mut self.keyboard_open,
                                        controls,
                                        current_yaw,
                                        input_tx,
                                        shared,
                                        &mut self.ui_dirty,
                                        &mut self.launch_counter,
                                    );
                                } else {
                                    ui.hover_hit(Some(hit));
                                    let action = ui.activate();
                                    apply_ui_action(
                                        action,
                                        settings,
                                        ui,
                                        &mut self.keyboard_open,
                                        controls,
                                        current_yaw,
                                        input_tx,
                                        shared,
                                        &mut self.ui_dirty,
                                        &mut self.launch_counter,
                                    );
                                }
                            } else if matches!(hit, Hit::ThemesChip) {
                                apply_ui_action(
                                    ui::UiAction::ToggleThemes(true),
                                    settings,
                                    ui,
                                    &mut self.keyboard_open,
                                    controls,
                                    current_yaw,
                                    input_tx,
                                    shared,
                                    &mut self.ui_dirty,
                                    &mut self.launch_counter,
                                );
                            } else if matches!(hit, Hit::ThemesBack) {
                                apply_ui_action(
                                    ui::UiAction::ToggleThemes(false),
                                    settings,
                                    ui,
                                    &mut self.keyboard_open,
                                    controls,
                                    current_yaw,
                                    input_tx,
                                    shared,
                                    &mut self.ui_dirty,
                                    &mut self.launch_counter,
                                );
                            } else if let Hit::ThemeCard { index } = hit {
                                apply_ui_action(
                                    ui::UiAction::SetTheme(index),
                                    settings,
                                    ui,
                                    &mut self.keyboard_open,
                                    controls,
                                    current_yaw,
                                    input_tx,
                                    shared,
                                    &mut self.ui_dirty,
                                    &mut self.launch_counter,
                                );
                            } else if let Hit::Bar { index, .. } = hit {
                                ui.hover_hit(Some(hit));
                                let action = ui.activate_bar_item(index);
                                apply_ui_action(
                                    action,
                                    settings,
                                    ui,
                                    &mut self.keyboard_open,
                                    controls,
                                    current_yaw,
                                    input_tx,
                                    shared,
                                    &mut self.ui_dirty,
                                    &mut self.launch_counter,
                                );
                            }
                        }
                    }
                    if ui.settings_open && !ui.themes_open && hand_aim.stick_x.abs() > 0.3 {
                        let action = ui.adjust(hand_aim.stick_x * dt * 2.0);
                        apply_ui_action(
                            action,
                            settings,
                            ui,
                            &mut self.keyboard_open,
                            controls,
                            current_yaw,
                            input_tx,
                            shared,
                            &mut self.ui_dirty,
                            &mut self.launch_counter,
                        );
                    }
                    if ui.settings_open && stick_click_edge {
                        let monitors = shared.monitors.lock().unwrap();
                        if !monitors.is_empty() {
                            self.selected_monitor = (self.selected_monitor + 1) % monitors.len();
                            let _ = input_tx.send(Out::Control(format!(
                                "cmd=set_monitor;index={}",
                                self.selected_monitor
                            )));
                            devlog::action(format!("monitor cycle to {}", self.selected_monitor));
                            self.ui_dirty = true;
                        }
                    }
                } else {
                    ui.hover_hit(None);
                    if ui.pressed {
                        ui.pressed = false;
                        self.ui_dirty = true;
                    }
                    if !pattern_mode && !steamvr_active && !picker_picking {
                        if let Some(sample) = desk_sample {
                            let (x, y) = sample.pixel;
                            let mut buttons = 0u8;
                            if hand_aim.trigger {
                                buttons |= BUTTON_LEFT;
                            }
                            if hand_aim.a {
                                buttons |= BUTTON_RIGHT;
                            }
                            if hand_aim.stick_click {
                                buttons |= BUTTON_MIDDLE;
                            }
                            let other_hand = hands[1 - aim_hand];
                            let stick_y = framedesktop_protocol::scroll::pick_stick_y(
                                hand_aim.active.then_some(hand_aim.stick_y),
                                other_hand.active.then_some(other_hand.stick_y),
                            );
                            let allow_scroll = !ui.settings_open
                                && !self.keyboard_open
                                && !controls.screen_moving()
                                && !hands[0].grip
                                && !hands[1].grip;
                            let wheel_v = framedesktop_protocol::scroll::step(
                                &mut self.desk_scroll_accum,
                                stick_y,
                                dt,
                                allow_scroll,
                            );
                            scrolled_desktop = true;
                            let input = InputState {
                                x,
                                y,
                                buttons,
                                wheel_v,
                                wheel_h: 0,
                                keys: Vec::new(),
                            };
                            let _ = input_tx.send(Out::Input(input));
                        }
                    }
                }
            }
            if !scrolled_desktop {
                self.desk_scroll_accum = 0.0;
            }
            if self.keyboard_open {
                let targets = [kb_hits[0].map(|hit| hit.0), kb_hits[1].map(|hit| hit.0)];
                let hover_code = targets[aim_hand].map(|target| match target {
                    ux::kblayout::Target::Key { row, col } => 3000 + aim_hand * 1000 + row * 32 + col,
                    ux::kblayout::Target::Close => 3999 + aim_hand * 1000,
                });
                if targets[aim_hand] != self.kb_input.hover[aim_hand]
                    && hover_code.is_some()
                    && self.hover_haptics.update(hover_code) == pointer::HapticDecision::Tick
                {
                    actions.tick(session, aim_hand);
                }
                let triggers = [hands[0].trigger, hands[1].trigger];
                for event in
                    self.kb_input
                        .update(targets, triggers, self.prev_trigger, self.started.elapsed().as_secs_f32())
                {
                    match event {
                        ux::kbinput::KbEvent::Send(vks) => send_key_chord(&vks, input_tx),
                        ux::kbinput::KbEvent::Tick(hand) => actions.tick(session, hand),
                        ux::kbinput::KbEvent::Close => {
                            self.keyboard_open = false;
                            self.ui_dirty = true;
                            devlog::action("keyboard closed from its button");
                        }
                    }
                }
            }
            if controls.copy_pose_to_settings(settings) {
                mirror_screen(ui, settings);
                if self.sheet_drag.map(|(row, _)| row) != Some(ui::SettingsRow::Codec) {
                    ui.screen.codec_index =
                        crate::decode::codec_slider_index(shared.codec.load(Ordering::Relaxed));
                }
                self.ui_dirty = true;
            }
            AimResult {
                chrome,
                view_distance,
                ui_sizes,
                settings_front,
                bar_front,
                icon_front,
                kb_plane,
                aim_point,
                aim_origin,
                aim_dir,
                aim_hand,
                near_bar,
                near_icons,
            }
        }

        #[allow(clippy::too_many_arguments)]
        pub(crate) fn step_buttons_and_timers(
            &mut self,
            hands: &[Hand; 2],
            aim: &AimResult,
            picker: &mut PickerState,
            ui: &mut UiModel,
            settings: &mut ClientSettings,
            actions: &Actions,
            session: &xr::Session<xr::Vulkan>,
            input_tx: &Sender<Out>,
            shared: &Arc<Shared>,
        ) -> gamelook::Look {
            // Menu toggle: one press shows or hides the sheet. A second press
            // of the right Menu button within 350 ms asks the PC to leave
            // SteamVR. The system button never reaches applications.
            let menu_now = hands[1].menu;
            let b_now = hands[1].b;
            if menu_now != self.prev_menu || b_now != self.prev_b_menu {
                devlog::action(format!("menu button state menu={menu_now} b={b_now}"));
            }
            let menu_edge = menu_now && !self.prev_menu;
            let b_edge = b_now && !self.prev_b_menu;
            if (menu_edge || b_edge) && picker.auto_join.cancel() {
                picker.phase = 0;
                devlog::action("auto-join cancelled, showing the list");
            } else if picker.picking && picker.phase == 1 && b_edge {
                self.menu_tap.reset();
                if picker.digits.pop().is_none() {
                    picker.phase = 0;
                }
                actions.tick(session, 1);
            } else if picker.picking && (menu_edge || b_edge) {
                self.menu_tap.reset();
            } else if menu_edge && self.menu_tap.on_tap(Instant::now()) {
                let _ = input_tx.send(Out::Control("cmd=leave_steamvr".to_string()));
                shared.steamvr_active.store(false, Ordering::Relaxed);
                shared.want_local_keyframe.store(true, Ordering::Relaxed);
                devlog::action("menu double-tap leave steamvr");
                actions.tick(session, 1);
            } else if menu_edge || b_edge {
                if b_edge {
                    self.menu_tap.reset();
                }
                let open = ui.toggle_settings();
                self.ui_dirty = true;
                devlog::action(format!(
                    "menu toggle press via {} -> settings open={open}",
                    if menu_edge { "menu" } else { "b" }
                ));
                actions.tick(session, 1);
            }
            self.prev_menu = menu_now;
            self.prev_b_menu = b_now;
            // Y toggles the keyboard. The microphone stays open; the game's
            // own talk button is what transmits.
            let y_now = hands[1].y;
            if y_now && !self.prev_y {
                self.y_pressed_at = Some(Instant::now());
            }
            if !y_now && self.prev_y {
                let held = self.y_pressed_at.map(|at| at.elapsed()).unwrap_or_default();
                if held <= Duration::from_millis(250) {
                    self.keyboard_open = !self.keyboard_open;
                    self.ui_dirty = true;
                    devlog::action(format!("keyboard toggled {}", self.keyboard_open));
                }
                self.y_pressed_at = None;
            }
            self.prev_y = y_now;
            self.prev_trigger = [hands[0].trigger, hands[1].trigger];
            self.prev_stick_click = [hands[0].stick_click, hands[1].stick_click];

            // Persist settings at most once a second while they change.
            if self.ui_dirty && self.last_settings_save.elapsed() >= Duration::from_secs(1) {
                settings.keyboard_open = self.keyboard_open;
                if settings.save_default().is_ok() {
                    devlog::action("settings saved");
                }
                self.last_settings_save = Instant::now();
            }

            // Settings slide-in clock (A4): restart whenever the panel opens.
            if ui.settings_open != self.prev_settings_open {
                if ui.settings_open {
                    self.settings_opened_at = Some(Instant::now());
                }
                self.prev_settings_open = ui.settings_open;
            }

            let chrome_dt = self.last_chrome.elapsed().as_secs_f32();
            self.last_chrome = Instant::now();
            self.bar_fade = ui::fade_step(
                self.bar_fade,
                if aim.near_bar || ui.settings_open { 1.0 } else { 0.0 },
                chrome_dt,
            );
            self.icon_fade = ui::fade_step(
                self.icon_fade,
                if aim.near_icons || self.layout_hold.is_some() { 1.0 } else { 0.0 },
                chrome_dt,
            );

            // The host only answers; Auto asks it once a second. The stored
            // reply goes stale without the poll or the link, so neither counts.
            let linked = shared.link.load(Ordering::Relaxed) == 1;
            let game_auto = settings.game_look == gamelook::GameLookMode::Auto && linked;
            match shared.show_stats_req.swap(0, Ordering::Relaxed) {
                req @ (1 | 2) => {
                    let on = req == 2;
                    if settings.show_stats != on {
                        settings.show_stats = on;
                        self.ui_dirty = true;
                        devlog::action(format!("ui stats {on} from pc"));
                    }
                }
                _ => {}
            }
            if linked {
                if settings.show_stats && (!self.told_ready || settings.show_stats != self.told_stats) {
                    self.last_game_poll = Instant::now() - Duration::from_secs(2);
                }
                if !self.told_ready || settings.show_stats != self.told_stats {
                    let on = u8::from(settings.show_stats);
                    let _ = input_tx.send(Out::Control(format!("cmd=show_stats;on={on}")));
                    self.told_stats = settings.show_stats;
                    self.told_ready = true;
                }
                if streamstats::want_poll(settings.show_stats, game_auto)
                    && self.last_game_poll.elapsed() >= Duration::from_secs(1)
                {
                    self.last_game_poll = Instant::now();
                    let _ = input_tx.send(Out::Control("cmd=stats".to_string()));
                }
            } else {
                self.told_ready = false;
            }
            let host_game = game_auto && gamelook::host_game_flag(&shared.host_stats.lock().unwrap());
            if host_game != ui.game_detected {
                ui.game_detected = host_game;
                self.ui_dirty = true;
                devlog::action(format!("game look host game {host_game}"));
            }
            let look_was = self.game_look.active();
            let look_now = self.game_look.tick(settings.game_look, host_game, chrome_dt, &self.look_tuning);
            if self.game_look.active() != look_was {
                devlog::action(format!(
                    "game look {} mode {}",
                    if look_was { "off" } else { "on" },
                    settings.game_look.key()
                ));
            }
            look_now
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{idle_ray_endpoint, resolve_connect_key};
    use crate::grab::{default_screen, Vec3};

    #[test]
    fn resolve_connect_key_handles_pattern_explicit_key_and_trusted_host() {
        let arg = [1u8; 32];
        let trusted = [2u8; 32];
        assert_eq!(resolve_connect_key(true, true, Some(arg), Some(trusted)), (None, false));
        assert_eq!(resolve_connect_key(false, true, Some(arg), Some(trusted)), (Some(arg), false));
        assert_eq!(resolve_connect_key(false, true, None, Some(trusted)), (Some(trusted), false));
        assert_eq!(resolve_connect_key(false, true, None, None), (None, true));
        assert_eq!(resolve_connect_key(false, false, None, Some(trusted)), (None, true));
        assert_eq!(resolve_connect_key(false, false, Some(arg), None), (Some(arg), false));
    }

    #[test]
    fn idle_ray_endpoint_picks_right_hand_facing_screen_and_ignores_away_rays() {
        let screen = default_screen(16.0 / 9.0);
        let away = (true, Vec3::new(0.0, 1.4, 0.0), Vec3::new(0.0, 0.0, 1.0));
        let toward_l = (true, Vec3::new(-0.2, 1.4, 0.0), Vec3::new(0.0, 0.0, -1.0));
        let toward_r = (true, Vec3::new(0.2, 1.4, 0.0), Vec3::new(0.0, 0.0, -1.0));

        assert!(idle_ray_endpoint(&screen, &[away, away]).is_none());
        let (orig, dir, end) = idle_ray_endpoint(&screen, &[toward_l, toward_r]).expect("right hand");
        assert!((orig.x - 0.2).abs() < 1e-5);
        assert!((dir.z + 1.0).abs() < 1e-5);
        assert!((end.z + 0.85).abs() < 1e-5);
    }
}
