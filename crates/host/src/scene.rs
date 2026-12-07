//! SteamVR scene app. The host clears to black and draws the live desktop on a
//! world-locked panel. The capture texture is copied on the GPU and sampled
//! directly. This module does not encode.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use openvr_sys as sys;
use windows::Win32::Graphics::Direct3D11::*;

use crate::capture::Capture;
use crate::scene_menu::{format_compact, SceneMenu};
use crate::scene_panel::{menu_indices, model_matrix, panel_mesh, GripGrab};
use crate::scene_screens::ScreenPose;

mod beam;
mod draw;
mod extras;
mod game_look;
mod gpu;
mod grips;
mod hands;
mod icons;
mod math;
mod models;
mod pointer;
mod session;
mod shaders;
mod sky_shaders;
mod sky_shaders_more;
#[cfg(test)]
mod sky_preview;

use beam::*;
use draw::*;
use extras::{reconcile_screens, store_screens};
use gpu::*;
use grips::*;
use hands::*;
use icons::*;
#[cfg(test)]
use math::*;
use models::{poll_render_model, ModelCache};
use pointer::*;
pub use session::manifest_json;
use session::*;

pub const APP_KEY: &str = "framedesktop.scene";

const NEAR_M: f32 = 0.05;
const FAR_M: f32 = 100.0;
const EYE_MAX_AXIS: u32 = 4096;




/// Blocks until `stop`. If SteamVR is not up yet, waits and tries again.
/// A SteamVR quit sets `stop`, so this does not start SteamVR back up.
/// An automatic return after a game does not start SteamVR either.
pub fn run(
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    hub: Arc<crate::control::ControlHub>,
    mut sync_dashboard: bool,
) -> Result<()> {
    while !stop.load(Ordering::Relaxed) {
        if crate::state::scene_return_launch() && !crate::hostsys::steamvr_session_live() {
            crate::devlog::action("steamvr not running, scene return cancelled");
            break;
        }
        match connect() {
            Ok(vr) => {
                if sync_dashboard {
                    sync_dashboard = false;
                    sync_steam_dashboard(&vr, &stop);
                }
                if let Ok(mut guard) = lines.lock() {
                    guard.push("SteamVR connected".into());
                    guard.push("desktop is on the wall ahead".into());
                }
                if let Err(err) = pump(&vr, &stop, &hub) {
                    crate::devlog::error(format!("scene: {err:#}"));
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            Err(err) => {
                if crate::state::scene_return_launch() && !crate::hostsys::steamvr_session_live() {
                    crate::devlog::action("steamvr not running, scene return cancelled");
                    break;
                }
                crate::devlog::action(format!("scene waiting for SteamVR: {err:#}"));
                if let Ok(mut guard) = lines.lock() {
                    guard.push(format!("waiting for SteamVR: {err:#}"));
                }
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        for _ in 0..40 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            pump_window_messages();
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if crate::state::take_leave_steamvr() {
        let _ = crate::hostsys::leave_steamvr();
    }
    Ok(())
}

/// Work around a SteamVR Unified Dashboard startup race on PC-initiated cold
/// launches where `InitialOverlayToAutoShow` fires before `valve.steam.gamepadui.main`
/// exists, leaving the main dashboard window hidden (`WasHidden 1`) until an explicit
/// `ShowDashboard` (`dashboard_visibility_action: Show`) forwards `S->C` to the headset.
fn sync_steam_dashboard(vr: &Vr, stop: &AtomicBool) {
    let Ok(key) = c_string("valve.steam.gamepadui.main") else {
        return;
    };
    let (Some(find), Some(show)) = (unsafe { ((*vr.overlay).FindOverlay, (*vr.overlay).ShowDashboard) }) else {
        return;
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut found = false;
    while !stop.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
        let mut handle: sys::VROverlayHandle_t = 0;
        let err = unsafe { find(key.as_ptr() as *mut _, &mut handle) };
        if err == sys::EVROverlayError_VROverlayError_None && handle != 0 {
            found = true;
            break;
        }
        pump_window_messages();
        std::thread::sleep(Duration::from_millis(50));
    }
    if stop.load(Ordering::Relaxed) {
        return;
    }
    if !found {
        crate::devlog::action("scene dashboard sync: valve.steam.gamepadui.main not found");
        return;
    }
    let settle_until = std::time::Instant::now() + Duration::from_millis(800);
    while !stop.load(Ordering::Relaxed) && std::time::Instant::now() < settle_until {
        pump_window_messages();
        std::thread::sleep(Duration::from_millis(50));
    }
    if stop.load(Ordering::Relaxed) {
        return;
    }
    unsafe { show(key.as_ptr() as *mut _) };
    crate::devlog::action("scene dashboard sync: ShowDashboard(valve.steam.gamepadui.main)");
}

/// Standalone process, after this app yielded the scene to a game.
/// Polls about once a second and relaunches the scene once that game is gone.
pub fn spawn_scene_return_watcher(stop: Arc<AtomicBool>) {
    session::spawn_scene_return_watcher(stop);
}

struct SceneRun;

impl Drop for SceneRun {
    fn drop(&mut self) {
        crate::state::SCENE_ACTIVE.store(false, Ordering::Relaxed);
        crate::state::SCENE_FPS.store(0, Ordering::Relaxed);
        crate::state::USER_PRESENT.store(true, Ordering::Relaxed);
    }
}

fn pump(vr: &Vr, stop: &AtomicBool, hub: &crate::control::ControlHub) -> Result<()> {
    crate::state::SCENE_ACTIVE.store(true, Ordering::Relaxed);
    let _scene_run = SceneRun;
    let mut menu = {
        let mut settings = hub.settings.lock().unwrap_or_else(|poison| poison.into_inner());
        load_scene(&mut settings)
    };
    let mut capture = Capture::open()?;
    let mut cursor_painter = crate::cursorpaint::CursorPainter::new(&capture.device);
    let (rec_w, rec_h) = recommended_size(vr)?;
    let (meters_w, meters_h) = panel_metres(capture.width, capture.height, &menu);
    crate::devlog::action(format!(
        "scene desktop {}x{} cursor_on_gpu={}",
        capture.width,
        capture.height,
        cursor_painter.on_gpu()
    ));
    crate::devlog::action(format!("scene quad {meters_w:.3}x{meters_h:.3}"));
    let mut gpu = Gpu::new(&capture.device)?;
    let mut applied_scale = f32::NAN;
    ensure_eyes(&mut gpu, &capture.device, &mut menu, &mut applied_scale, rec_w, rec_h, hub)?;
    crate::devlog::action(format!(
        "scene quality scale={} eyes={}x{} curve={} width_deg={}",
        format_compact(applied_scale),
        gpu.eye_w,
        gpu.eye_h,
        format_compact(menu.curve),
        format_compact(menu.width_deg),
    ));
    let menu_panel = match menu_overlay(vr) {
        Ok(handle) => Some(handle),
        Err(err) => {
            crate::devlog::error(format!("scene system laser unavailable: {err:#}"));
            None
        }
    };
    let mut menu_shown = false;
    let mut mesh_key: Option<MeshKey> = None;
    let mut menu_uploaded = u64::MAX;
    let mut bar_key: (u8, bool) = (u8::MAX, false);
    let mut tools_key = u32::MAX;
    let mut hint_light: Option<bool> = None;
    let mut bar_fade = 0.0f32;
    let mut icon_fade = 0.0f32;
    let mut logged_menu = false;
    let started = std::time::Instant::now();
    let mut desktop: Option<DesktopTex> = None;
    let mut logged_pose = false;
    let mut logged_submit = false;
    let mut grips = GripFollow::default();
    let mut open_t = 0.0f32;
    let mut frame_at = std::time::Instant::now();
    let mut fps_frames = 0u32;
    let mut fps_window = std::time::Instant::now();
    let mut tool_hold: Option<ToolHold> = None;
    let mut trigger_was = [false; 2];
    let mut pointer = DeskPointer::default();
    let mut hand_rest = [HandRest { last: started, origin: [0.0; 3], dir: [0.0, 0.0, -1.0] }; 2];
    let mut controllers = ModelCache::default();
    let mut extras: Vec<ExtraScreen> = Vec::new();
    let mut screens_seen = u64::MAX;
    let mut switch_failed: Option<usize> = None;
    let mut board = crate::scene_keyboard::Board::default();
    let mut kb_uploaded: (u64, bool) = (u64::MAX, false);
    let mut kb_logged = false;
    let game_look_tuning = crate::gamelook::Look::load_tuning();
    let mut game_look_state = crate::gamelook::GameLookState::new();
    if let Some(saved) = hub.settings.lock().ok().and_then(|s| s.get("scene_screens").map(str::to_string)) {
        if let Ok(mut guard) = crate::state::SCENE_SCREENS.lock() {
            if guard.is_empty() {
                *guard = saved;
            }
        }
    }
    let mut standby_since: Option<std::time::Instant> = None;
    let mut standby_paused = false;
    log_scene_marks();
    while !stop.load(Ordering::Relaxed) {
        pump_window_messages();
        let leaving = crate::state::APP_EXIT.load(Ordering::SeqCst);
        if leaving == crate::state::EXIT_STEAMVR_CLOSED || leaving == crate::state::EXIT_TO_STREAM {
            stop.store(true, Ordering::Relaxed);
            return Ok(());
        }
        if poll_quit(vr, stop) {
            return Ok(());
        }
        if hmd_standby(vr) {
            let since = *standby_since.get_or_insert_with(std::time::Instant::now);
            if !standby_paused && since.elapsed() >= Duration::from_millis(1500) {
                standby_paused = true;
                crate::state::USER_PRESENT.store(false, Ordering::Relaxed);
                crate::state::SCENE_FPS.store(0, Ordering::Relaxed);
                crate::devlog::action("scene headset standby, pausing capture and render");
            }
            if standby_paused {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        } else if standby_since.take().is_some() && standby_paused {
            standby_paused = false;
            crate::state::USER_PRESENT.store(true, Ordering::Relaxed);
            frame_at = std::time::Instant::now();
            fps_frames = 0;
            fps_window = std::time::Instant::now();
            crate::devlog::action("scene headset active, resuming render");
        }
        let poses = wait_poses(vr, &mut logged_pose)?;
        let leaving = crate::state::APP_EXIT.load(Ordering::SeqCst);
        if leaving == crate::state::EXIT_STEAMVR_CLOSED || leaving == crate::state::EXIT_TO_STREAM {
            stop.store(true, Ordering::Relaxed);
            return Ok(());
        }
        if poll_quit(vr, stop) {
            return Ok(());
        }
        let now_ms = started.elapsed().as_millis() as u64;
        menu.sync_external_switches(
            crate::state::LIGHT_MODE.load(Ordering::Relaxed),
            crate::hostui::STARTUP_ON.load(Ordering::Relaxed),
            crate::state::SHOW_FPS.load(Ordering::Relaxed),
        );
        let sheet_was = menu.open;
        // A right-hand grip on a panel owns stick up and down for size.
        // Stick left and right still reach the sheet.
        let mut sample = poll_right_controller(vr);
        if right_grip_sizes(&grips) {
            sample.stick_y = 0.0;
        }
        let mut update = menu.apply(sample, now_ms);
        if menu.open && !sheet_was {
            board.close();
        }
        if board.note_button(keyboard_toggle_down(vr), now_ms) {
            menu.open = false;
        }
        let dt = frame_at.elapsed().as_secs_f32().min(0.1);
        frame_at = std::time::Instant::now();
        let game_detected = crate::gamescope::game_in_front();
        menu.sync_game_detected(game_detected);
        fps_frames += 1;
        if fps_window.elapsed() >= Duration::from_secs(1) {
            crate::state::SCENE_FPS.store(fps_frames, Ordering::Relaxed);
            fps_frames = 0;
            fps_window = std::time::Instant::now();
        }
        if !crate::state::SHOW_FPS.load(Ordering::Relaxed) {
            if gpu.stats_srv.is_some() {
                gpu.stats_srv = None;
                gpu.stats_text.clear();
            }
        } else {
            let fps = crate::state::SCENE_FPS.load(Ordering::Relaxed);
            if fps > 0 {
                let text = format!("{fps} FPS");
                if let Err(err) = update_stats_label(&mut gpu, &capture.device, &text, menu.light_mode) {
                    crate::devlog::error(format!("scene stats label: {err:#}"));
                }
            }
        }
        open_t = crate::scene_menu::slide_open(open_t, dt, menu.open);
        let wanted = crate::state::MONITOR_INDEX.load(Ordering::Relaxed);
        if capture.monitor_index != wanted && switch_failed != Some(wanted) {
            extras.retain(|extra| extra.pose.monitor != wanted);
            match crate::capture::open_shared(&capture.device, &capture.context, wanted) {
                Ok(next) => {
                    capture = next;
                    desktop = None;
                    switch_failed = None;
                }
                Err(err) => {
                    switch_failed = Some(wanted);
                    crate::devlog::error(format!("scene monitor {wanted}: {err:#}"));
                }
            }
        }
        // Never wait for the desktop here: SteamVR paces this loop, and an
        // 8 ms wait on a still desktop alone is more than a 144 Hz frame.
        if let Some(frame) = capture.acquire_within(0)? {
            // The duplication texture dies at release, so the drawable copy
            // has to exist before that call.
            let copied = copy_desktop(&capture, &frame, desktop.take());
            capture.release();
            desktop = Some(copied?);
            if let Some(tex) = desktop.as_ref() {
                let cursor = capture.cursor();
                if let Err(err) = cursor_painter.paint(
                    &capture.device,
                    &capture.context,
                    &tex.texture,
                    tex.width,
                    tex.height,
                    tex.format,
                    &cursor,
                ) {
                    crate::devlog::error(format!("scene cursor: {err:#}"));
                }
            }
        }
        let (px_w, px_h) = desktop
            .as_ref()
            .map(|tex| (tex.width, tex.height))
            .unwrap_or((capture.width, capture.height));
        {
            let mut settings = hub.settings.lock().unwrap_or_else(|poison| poison.into_inner());
            reconcile_screens(
                &mut extras,
                &mut settings,
                &menu,
                px_w,
                px_h,
                &capture.device,
                &capture.context,
                capture.monitor_index,
                &mut screens_seen,
            );
        }
        for index in 0..extras.len() {
            let frame = {
                let Some(cap) = extras[index].capture.as_mut() else { continue };
                match cap.acquire_within(0) {
                    Ok(frame) => frame,
                    Err(err) => {
                        crate::devlog::error(format!("added screen acquire: {err:#}"));
                        continue;
                    }
                }
            };
            let Some(frame) = frame else { continue };
            let previous = extras[index].desktop.take();
            let copied = {
                let Some(cap) = extras[index].capture.as_mut() else { continue };
                let copied = copy_desktop(cap, &frame, previous);
                cap.release();
                copied
            };
            match copied {
                Ok(tex) => {
                    if let Some(cap) = extras[index].capture.as_ref() {
                        let cursor = cap.cursor();
                        if let Err(err) = cursor_painter.paint(
                            &cap.device,
                            &cap.context,
                            &tex.texture,
                            tex.width,
                            tex.height,
                            tex.format,
                            &cursor,
                        ) {
                            crate::devlog::error(format!("added screen cursor: {err:#}"));
                        }
                    }
                    extras[index].desktop = Some(tex);
                }
                Err(err) => crate::devlog::error(format!("added screen copy: {err:#}")),
            }
        }
        let hands = hand_aims(vr, &poses);
        let live_hands = resting_hands(&mut hand_rest, &hands);
        let (kb_w, kb_h) = panel_metres(px_w, px_h, &menu);
        board.sync(crate::scene_keyboard::Pose::from_menu(&menu, kb_w, kb_h));
        let ray = |hand: &HandAim| crate::scene_keyboard::Ray { origin: hand.origin, dir: hand.dir, trigger: hand.trigger };
        let rays = [live_hands[0].as_ref().map(ray), live_hands[1].as_ref().map(ray)];
        let typing = board.aim(&rays, started.elapsed().as_secs_f32());
        for chord in &typing.chords {
            if let Err(err) = crate::input::send_chord(chord) {
                crate::devlog::error(format!("scene keyboard: {err:#}"));
            }
        }
        if typing.closed {
            menu.open = false;
        }
        if tool_hold.is_none() && follow_grips(vr, &poses, &mut menu, px_w, px_h, &mut extras, &mut grips, dt) {
            let mut settings = hub.settings.lock().unwrap_or_else(|poison| poison.into_inner());
            save_scene(&mut settings, &menu);
            store_screens(&mut settings, &extras);
        }
        let view = drive_pointers(
            &mut menu,
            &mut update,
            &live_hands,
            px_w,
            px_h,
            &capture,
            open_t,
            dt,
            &mut tool_hold,
            &mut trigger_was,
            &mut pointer,
            &mut extras,
            typing.on_board,
            typing.claim,
            board.is_open(),
        );
        if view.reset {
            board.relocate();
        }
        if let Some(item) = view.bar_action {
            match item {
                crate::scene_menu::BarItem::Recenter => {
                    if menu.reset_location() {
                        save_scene_hub(hub, &menu);
                    }
                    board.relocate();
                }
                crate::scene_menu::BarItem::Settings => {
                    menu.open = !menu.open;
                }
                crate::scene_menu::BarItem::Keyboard => {
                    board.toggle_from_bar();
                    if board.is_open() {
                        menu.open = false;
                    }
                }
                crate::scene_menu::BarItem::Standalone => {
                    crate::state::request_standalone();
                    crate::state::request_leave_steamvr();
                    stop.store(true, Ordering::Relaxed);
                    return Ok(());
                }
                crate::scene_menu::BarItem::Quality => {
                    if menu.cycle_scale() {
                        save_scene_hub(hub, &menu);
                    }
                }
                crate::scene_menu::BarItem::Stats => {
                    menu.show_fps = !menu.show_fps;
                    apply_show_fps(hub, menu.show_fps);
                }
            }
        }
        if let Some(on) = update.light_mode_on {
            menu.light_mode = on;
            apply_light_mode(hub, on);
        }
        if let Some(on) = update.startup_on {
            menu.start_with_windows = on;
            apply_startup(hub, on);
        }
        if let Some(on) = update.show_fps_on {
            menu.show_fps = on;
            apply_show_fps(hub, on);
        }
        let (kb_w, kb_h) = panel_metres(px_w, px_h, &menu);
        board.sync(crate::scene_keyboard::Pose::from_menu(&menu, kb_w, kb_h));
        let kb_key = (board.stamp(), menu.light_mode);
        if board.is_open() && kb_key != kb_uploaded {
            match gpu.upload_keyboard(&capture.device, &capture.context, &board.raster(menu.light_mode)) {
                Ok(()) => kb_uploaded = kb_key,
                Err(err) if !kb_logged => {
                    kb_logged = true;
                    crate::devlog::error(format!("scene keyboard texture: {err:#}"));
                }
                Err(_) => {}
            }
        }
        let keyboard_draw = board.draw();
        if view.screens_dirty {
            let mut settings = hub.settings.lock().unwrap_or_else(|poison| poison.into_inner());
            store_screens(&mut settings, &extras);
        }
        let scale_before = menu.scale.to_bits();
        ensure_eyes(&mut gpu, &capture.device, &mut menu, &mut applied_scale, rec_w, rec_h, hub)?;
        if update.values_changed || view.changed || menu.scale.to_bits() != scale_before {
            save_scene_hub(hub, &menu);
        }
        let key = MeshKey::from_menu(px_w, px_h, &menu);
        if mesh_key != Some(key) {
            upload_layout(&gpu, &capture.context, px_w, px_h, &menu)?;
            mesh_key = Some(key);
        }
        let fade_t = (dt / 0.18).clamp(0.0, 1.0);
        bar_fade += ((if view.show_bar { 1.0 } else { 0.0 }) - bar_fade) * fade_t;
        icon_fade += ((if view.show_icons { 1.0 } else { 0.0 }) - icon_fade) * fade_t;
        if hint_light != Some(menu.light_mode) {
            let bar_hint = crate::scene_menu::bar_hint_bitmap(menu.light_mode);
            let tools_hint = crate::scene_widgets::tools_hint_rgba(menu.light_mode);
            let mut ok = true;
            if let Err(err) = gpu.upload_bar_hint(&capture.device, &capture.context, &bar_hint) {
                crate::devlog::error(format!("scene bar hint texture: {err:#}"));
                ok = false;
            }
            if let Err(err) = gpu.upload_tools_hint(&capture.device, &capture.context, &tools_hint) {
                crate::devlog::error(format!("scene tools hint texture: {err:#}"));
                ok = false;
            }
            if ok {
                hint_light = Some(menu.light_mode);
            }
        }
        if view.show_bar || bar_fade > 0.02 {
            let key = (view.bar_hot.map(|index| index as u8).unwrap_or(254), menu.light_mode);
            if key != bar_key {
                let pixels = crate::scene_menu::bar_bitmap(view.bar_hot, menu.light_mode);
                if let Err(err) = gpu.upload_bar(&capture.device, &capture.context, &pixels) {
                    crate::devlog::error(format!("scene bar texture: {err:#}"));
                } else {
                    bar_key = key;
                }
            }
        }
        let tools_stamp = {
            let active = view.active.unwrap_or(7) as u32;
            let hovered = view.hovered.unwrap_or(7) as u32;
            active | (hovered << 4) | (u32::from(view.pressed) << 8) | (u32::from(menu.light_mode) << 9)
        };
        if tools_stamp != tools_key {
            let pixels = crate::scene_widgets::tools_rgba(view.active, view.hovered, view.pressed, menu.light_mode);
            if let Err(err) = gpu.upload_tools(&capture.device, &capture.context, &pixels) {
                crate::devlog::error(format!("scene tools texture: {err:#}"));
            } else {
                tools_key = tools_stamp;
            }
        }
        if (menu.open || open_t > 0.0) && menu.revision() != menu_uploaded {
            let pixels = crate::scene_menu::raster(&menu);
            match gpu.upload_menu_tex(&capture.device, &capture.context, &pixels) {
                Ok(()) => menu_uploaded = menu.revision(),
                Err(err) if !logged_menu => {
                    logged_menu = true;
                    crate::devlog::error(format!("scene menu texture: {err:#}"));
                }
                Err(_) => {}
            }
        }
        if let Some(handle) = menu_panel {
            hide_menu_overlay(vr, handle, &mut menu_shown);
        }
        for hand in hands.iter().flatten() {
            if let Some(name) = render_model_name(vr, hand.index) {
                poll_render_model(vr, &capture.device, &mut controllers, &name);
            }
        }
        let (meters_w, meters_h) = panel_metres(px_w, px_h, &menu);
        let model = model_matrix(menu.x_m, menu.height, menu.distance, menu.tilt_deg, menu.yaw_deg);
        let look_base = crate::gamelook::Look {
            sharpen: menu.sharpen,
            gamma: menu.gamma,
            ..game_look_tuning
        };
        let look = game_look_state.tick(menu.game_look, game_detected, dt, &look_base);
        draw_and_submit(
            vr,
            &capture,
            &mut gpu,
            desktop.as_ref(),
            &poses,
            model,
            menu.sharpen,
            menu.gamma,
            look,
            menu.theme,
            started.elapsed().as_secs_f32(),
            open_t,
            bar_fade,
            icon_fade,
            board.is_open(),
            menu.curve,
            meters_w,
            meters_h,
            menu.distance,
            &view,
            &live_hands,
            &controllers,
            &extras,
            keyboard_draw,
            &mut logged_submit,
        )?;
    }
    Ok(())
}








#[derive(Clone, Copy, PartialEq, Eq)]
struct MeshKey {
    px_w: u32,
    px_h: u32,
    width_bits: u32,
    distance_bits: u32,
    curve_bits: u32,
}

impl MeshKey {
    fn from_menu(px_w: u32, px_h: u32, menu: &SceneMenu) -> Self {
        Self {
            px_w,
            px_h,
            width_bits: menu.width_deg.to_bits(),
            distance_bits: menu.distance.to_bits(),
            curve_bits: menu.curve.to_bits(),
        }
    }
}

fn panel_metres(px_w: u32, px_h: u32, menu: &SceneMenu) -> (f32, f32) {
    let meters_w = crate::scene_panel::width_metres(menu.distance, menu.width_deg);
    quad_size(px_w, px_h, meters_w)
}

fn load_scene(settings: &mut crate::settings::Settings) -> SceneMenu {
    let mut menu = SceneMenu::default();
    // Layouts below 2 stored the old 120 deg / 1.8 m pose. Rewrite width and
    // distance, then store scene_layout 2. Curve, sharpen, scale, height,
    // tilt, and lateral X are left as loaded.
    if menu.load_pairs(|key| settings.get(key)) {
        save_scene(settings, &menu);
    }
    menu.light_mode = settings.get("light_mode") == Some("1");
    menu.start_with_windows = settings.get("start_with_windows") == Some("1");
    menu.show_fps = settings.get("show_fps") != Some("0");
    menu
}

fn apply_light_mode(hub: &crate::control::ControlHub, on: bool) {
    crate::state::LIGHT_MODE.store(on, Ordering::Relaxed);
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("light_mode", if on { "1" } else { "0" });
    }
}

fn apply_startup(hub: &crate::control::ControlHub, on: bool) {
    crate::hostui::STARTUP_ON.store(on, Ordering::Relaxed);
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("start_with_windows", if on { "1" } else { "0" });
    }
    std::thread::spawn(move || crate::hostsys::set_start_with_windows(on));
}

fn apply_show_fps(hub: &crate::control::ControlHub, on: bool) {
    crate::state::SHOW_FPS.store(on, Ordering::Relaxed);
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("show_fps", if on { "1" } else { "0" });
    }
}

fn save_scene_hub(hub: &crate::control::ControlHub, menu: &SceneMenu) {
    if let Ok(mut settings) = hub.settings.lock() {
        save_scene(&mut settings, menu);
    }
}

fn save_scene(settings: &mut crate::settings::Settings, menu: &SceneMenu) {
    let mut changed = false;
    for (key, value) in menu.saved_pairs() {
        let same = settings.get(key) == Some(value.as_str());
        if !same {
            settings.values.insert(key.to_string(), value);
            changed = true;
        }
    }
    if changed {
        settings.save();
    }
}

fn ensure_eyes(
    gpu: &mut Gpu,
    device: &ID3D11Device,
    menu: &mut SceneMenu,
    applied: &mut f32,
    rec_w: u32,
    rec_h: u32,
    hub: &crate::control::ControlHub,
) -> Result<()> {
    if gpu.eyes.is_some() && (*applied - menu.scale).abs() < 1e-3 {
        return Ok(());
    }
    let (width, height) = eye_pixel_size(rec_w, rec_h, menu.scale);
    let wanted = menu.scale;
    match gpu.set_eyes(device, width, height) {
        Ok(()) => {
            *applied = wanted;
            Ok(())
        }
        Err(err) if (wanted - 1.0).abs() > 1e-3 => {
            crate::devlog::error(format!(
                "scene eye targets at scale {} failed: {err:#}; falling back to scale 1.0",
                format_compact(wanted)
            ));
            menu.set_scale(1.0);
            let (width, height) = eye_pixel_size(rec_w, rec_h, 1.0);
            gpu.set_eyes(device, width, height)?;
            *applied = 1.0;
            save_scene_hub(hub, menu);
            Ok(())
        }
        Err(err) => Err(err),
    }
}


fn upload_layout(
    gpu: &Gpu,
    context: &ID3D11DeviceContext,
    px_w: u32,
    px_h: u32,
    menu: &SceneMenu,
) -> Result<()> {
    let (meters_w, meters_h) = panel_metres(px_w, px_h, menu);
    let mesh = panel_mesh(meters_w, meters_h, menu.curve);
    if mesh.indices.len() != gpu.panel_index_count as usize {
        bail!("panel index count changed");
    }
    write_dynamic(context, &gpu.panel_vb, gpu.panel_vb_cap, pod_bytes(&mesh.vertices))?;
    write_dynamic(context, &gpu.panel_ib, gpu.panel_ib_cap, pod_bytes(&mesh.indices))?;
    // Unit quad. slide_menu_model is the panel-local model of the sheet.
    let menu_verts = unit_sheet();
    let menu_idx = menu_indices();
    if menu_idx.len() != gpu.menu_index_count as usize {
        bail!("menu index count changed");
    }
    write_dynamic(context, &gpu.menu_vb, gpu.menu_vb_cap, pod_bytes(&menu_verts))?;
    write_dynamic(context, &gpu.menu_ib, gpu.menu_ib_cap, pod_bytes(&menu_idx))?;
    Ok(())
}

/// Kept so a previous overlay key cannot stay visible. The sheet quad is the
/// menu. A shown overlay would also turn on a runtime laser for the same ray.
fn menu_overlay(vr: &Vr) -> Result<u64> {
    unsafe {
        let create = (*vr.overlay).CreateOverlay.context("CreateOverlay missing")?;
        let key = c_string("framedesktop.scene.menu")?;
        let name = c_string("Frame Desktop")?;
        let mut handle = sys::k_ulOverlayHandleInvalid;
        let err = create(key.as_ptr() as *mut _, name.as_ptr() as *mut _, &mut handle);
        if err != sys::EVROverlayError_VROverlayError_None || handle == sys::k_ulOverlayHandleInvalid {
            bail!("create menu overlay ({err})");
        }
        if let Some(hide) = (*vr.overlay).HideOverlay {
            let _ = hide(handle);
        }
        Ok(handle)
    }
}

fn right_grip_sizes(grips: &GripFollow) -> bool {
    grips.grab.is_some()
        && grips.role == Some(sys::ETrackedControllerRole_TrackedControllerRole_RightHand as i32)
}

fn hide_menu_overlay(vr: &Vr, handle: u64, shown: &mut bool) {
    unsafe {
        if let Some(hide) = (*vr.overlay).HideOverlay {
            let _ = hide(handle);
        }
    }
    *shown = false;
}

#[derive(Default)]
struct GripFollow {
    role: Option<i32>,
    grab: Option<GripGrab>,
    resizing: bool,
    base_span: f32,
    base_width: f32,
    /// None is the main screen. Some is an added screen.
    which: Option<usize>,
}

struct ExtraScreen {
    pose: ScreenPose,
    capture: Option<Capture>,
    desktop: Option<DesktopTex>,
}





fn log_scene_marks() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, Ordering::Relaxed) {
        return;
    }
    crate::devlog::action("scene room black");
    crate::devlog::action("scene laser mouse");
    crate::devlog::action("scene tools above panel");
}



fn update_stats_label(gpu: &mut Gpu, device: &ID3D11Device, text: &str, light_mode: bool) -> Result<()> {
    let key = if light_mode { format!("L:{text}") } else { format!("D:{text}") };
    if gpu.stats_text == key {
        return Ok(());
    }
    let pixels = stats_rgba(text, light_mode);
    gpu.stats_srv = Some(stats_texture(device, &pixels)?);
    gpu.stats_text = key;
    Ok(())
}





#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_names_request_the_c_table() {
        let name = fn_table_name(sys::IVRCompositor_Version).unwrap();
        assert_eq!(name.to_str().unwrap(), "FnTable:IVRCompositor_029");
    }

    #[test]
    fn manifest_is_a_scene_app() {
        let json = manifest_json(
            r"C:\Program Files\FrameDesktop\FrameDesktop.exe",
            r"C:\Program Files\FrameDesktop\frame-desktop-tile.png",
            r"C:\Program Files\FrameDesktop\frame-desktop-capsule.png",
        );
        assert!(json.contains("\"arguments\": \"\""));
        assert!(!json.contains("--scene"));
        assert!(json.contains("framedesktop.scene"));
        assert!(!json.contains("is_dashboard_overlay"));
        assert!(json.contains("C:\\\\Program Files\\\\FrameDesktop\\\\FrameDesktop.exe"));
        assert!(json.contains("frame-desktop-tile.png"));
        assert!(json.contains("\"image_path_capsule\":"));
        assert!(json.contains("frame-desktop-capsule.png"));
        assert!(json.contains("Frame Desktop"));
        assert!(!json.contains("Room"));
    }

    #[test]
    fn quad_matches_monitor_aspect() {
        let (width, height) = quad_size(3440, 1440, 3.5);
        assert_eq!(width, 3.5);
        assert_eq!(height, 3.5 * 1440.0 / 3440.0);
    }

    #[test]
    fn identity_poses_keep_the_quad_center() {
        let model = model_matrix(0.0, 0.0, crate::scene_menu::DEFAULT_DISTANCE_M, 0.0, 0.0);
        let mvp = mul(view_projection(identity(), identity(), identity()), model);
        let point = apply(mvp, [0.0, 0.0, 0.0, 1.0]);
        assert!(point[0].abs() < 1e-5);
        assert!((point[1] - crate::scene_panel::STANDING_Y).abs() < 1e-5);
        assert!((point[2] + crate::scene_menu::DEFAULT_DISTANCE_M).abs() < 1e-5);
    }

    #[test]
    fn a_head_step_toward_the_quad_brings_it_closer() {
        let model = model_matrix(0.0, 0.0, crate::scene_menu::DEFAULT_DISTANCE_M, 0.0, 0.0);
        let centre = apply(model, [0.0, 0.0, 0.0, 1.0]);
        let mut head = identity();
        head[2][3] = -1.0;
        let view = view_matrix(identity(), head);
        let point = apply(view, centre);
        assert!(point[0].abs() < 1e-4);
        assert!((point[1] - centre[1]).abs() < 1e-4);
        assert!((point[2] - (centre[2] + 1.0)).abs() < 1e-4);
    }

    #[test]
    fn eye_pixel_size_scales_and_clamps() {
        assert_eq!(eye_pixel_size(2000, 2000, 2.0), (4000, 4000));
        assert_eq!(eye_pixel_size(3000, 3000, 2.0), (4096, 4096));
    }

    #[test]
    fn column_major_layout_matches_hlsl() {
        let mut matrix = identity();
        matrix[0][3] = 4.0;
        let packed = column_major(matrix);
        assert_eq!(packed[0], 1.0);
        assert_eq!(packed[12], 4.0);
    }
}
