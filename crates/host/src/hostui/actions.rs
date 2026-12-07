//! Host settings command dispatch, live refresh, and screen/choice mutators.

use std::sync::atomic::Ordering;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{BN_CLICKED, CBN_CLOSEUP, CBN_DROPDOWN, CBN_SELCHANGE};

use crate::control::ControlHub;
use crate::net::DEFAULT_BIND;

use super::paint::apply_window_frame;
use super::widgets::{quality_picture, slider_value, write_slider};
use super::{
    add_string, child, installoverlay, linktext, linkview, lock_model, model_snapshot, note_shown,
    paircode, redraw, redraw_control, select_value, selection, set_text, startup,
    sync_update_footer, toggle_settings_sheet, CHOICES, ID_ADD_SCREEN, ID_AUDIO, ID_CHECK_UPDATE,
    ID_ENCODER, ID_FPS, ID_HEADSET_APP, ID_LIGHT_MODE, ID_LINK_DEBUG, ID_MONITOR, ID_QUALITY,
    ID_REMOVE_SCREEN, ID_SETTINGS, ID_STARTUP, ID_STATUS, ID_UPDATE, MODEL, QUALITY_NAMES, ROUTES,
    ROUTE_LABELS, STARTUP_ON,
};

pub fn refresh(hwnd: HWND, hub: &ControlHub) {
    let Some(model) = model_snapshot() else {
        return;
    };
    let connected = crate::state::CLIENT_CONNECTED.load(Ordering::Relaxed);
    let client = crate::state::client_addr();
    let code = pairing_code(hub, model.scene, model.overlay, connected);
    set_text(
        child(hwnd, ID_STATUS),
        &connection_line(model.scene, model.overlay, connected, &client, DEFAULT_BIND, &code),
    );
    paircode::update(hwnd, &code);
    linkview::tick(hwnd, !model.scene && !model.overlay, &code);

    let encoder_id = crate::state::CODEC.load(Ordering::Relaxed);
    let encoder_index = model.codecs.iter().position(|id| *id == encoder_id);
    let mut shown_encoder = model.shown_encoder;
    if select_value(child(hwnd, ID_ENCODER), encoder_index, shown_encoder != Some(encoder_id)) {
        shown_encoder = Some(encoder_id);
    }

    let monitor_id = crate::state::MONITOR_INDEX.load(Ordering::Relaxed);
    let monitor_index = model.monitors.iter().position(|index| *index == monitor_id);
    let mut shown_monitor = model.shown_monitor;
    if select_value(child(hwnd, ID_MONITOR), monitor_index, shown_monitor != Some(monitor_id)) {
        shown_monitor = Some(monitor_id);
    }

    // Copy settings out before touching a combo. CB_SETCURSEL reenters WM_COMMAND.
    let preset_i = hub
        .settings
        .lock()
        .ok()
        .map(|settings| preset_index(settings.get("quality_preset").unwrap_or("0")));
    let mut shown_quality = model.shown_quality;
    if let Some(preset_i) = preset_i {
        if shown_quality != Some(preset_i) {
            write_slider(hwnd, ID_QUALITY, preset_i);
            shown_quality = Some(preset_i);
        }
    }
    let quality_index = shown_quality.unwrap_or(0);
    let fps = quality_picture(quality_index).1;
    let mut shown_fps = model.shown_fps;
    if shown_fps != fps {
        redraw_control(hwnd, ID_QUALITY);
        shown_fps = fps;
    }
    let light_mode = crate::state::LIGHT_MODE.load(Ordering::Relaxed);
    let theme_changed = model.shown_light_mode != Some(light_mode);

    let switches = (STARTUP_ON.load(Ordering::Relaxed), crate::state::SHOW_FPS.load(Ordering::Relaxed));
    let shown_switches = model.shown_switches;
    if !theme_changed {
        if shown_switches.map(|shown| shown.0) != Some(switches.0) {
            redraw_control(hwnd, ID_STARTUP);
        }
        if shown_switches.map(|shown| shown.1) != Some(switches.1) {
            redraw_control(hwnd, ID_FPS);
        }
    }

    let route = crate::state::AUDIO_ROUTE.lock().ok().map(|guard| guard.clone());
    let mut shown_audio = model.shown_audio;
    if let Some(route) = route {
        let audio_index = ROUTES.iter().position(|item| *item == route);
        if select_value(child(hwnd, ID_AUDIO), audio_index, shown_audio != audio_index) {
            shown_audio = audio_index;
        }
    }

    let update_state = crate::updater::snapshot();
    let check_state = crate::updater::check_status();
    let headset_update = !model.scene && !model.overlay && crate::state::headset_update_available();
    let update_changed = model.shown_update.as_ref() != Some(&update_state)
        || model.shown_headset_update != Some(headset_update);
    let check_changed = model.shown_check != Some(check_state);
    let headset_btn_changed = model.shown_headset_update != Some(headset_update);

    if let Ok(mut model) = MODEL.lock() {
        model.shown_encoder = shown_encoder;
        model.shown_monitor = shown_monitor;
        model.shown_quality = shown_quality;
        model.shown_audio = shown_audio;
        model.shown_fps = shown_fps;
        model.shown_switches = Some(switches);
        model.shown_light_mode = Some(light_mode);
        model.shown_update = Some(update_state.clone());
        model.shown_check = Some(check_state);
        model.shown_headset_update = Some(headset_update);
    }
    if update_changed {
        let visible = update_state.button_label().is_some() || headset_update;
        sync_update_footer(hwnd, visible);
        if visible {
            redraw_control(hwnd, ID_UPDATE);
        }
    }
    if !theme_changed {
        if check_changed {
            redraw_control(hwnd, ID_CHECK_UPDATE);
        }
        if headset_btn_changed {
            redraw_control(hwnd, ID_HEADSET_APP);
        }
    }
    if theme_changed {
        apply_theme(hwnd);
    }
    installoverlay::sync_live_state(hwnd, &code, connected);
}

pub(crate) fn apply_theme(hwnd: HWND) {
    apply_window_frame(hwnd);
    redraw::invalidate_all(hwnd);
}

pub fn on_command(hwnd: HWND, id: usize, notify: usize, hub: &ControlHub) {
    let id = id as i32;
    if id == ID_QUALITY && notify == 0 {
        apply_slider(id, hub);
        return;
    }
    if matches!(id, ID_ENCODER | ID_MONITOR | ID_QUALITY | ID_AUDIO) {
        if notify == CBN_DROPDOWN as usize || notify == CBN_CLOSEUP as usize {
            return;
        }
        if notify == CBN_SELCHANGE as usize {
            apply_combo(hwnd, id, hub);
        }
    } else if matches!(id, ID_ADD_SCREEN | ID_REMOVE_SCREEN) && notify == BN_CLICKED as usize {
        if id == ID_ADD_SCREEN {
            add_screen(hub);
        } else {
            remove_screen(hub);
        }
    } else if id == ID_LINK_DEBUG && notify == BN_CLICKED as usize && details_allowed() {
        linkview::toggle(hwnd);
        redraw_control(hwnd, id);
    } else if id == ID_LIGHT_MODE && notify == BN_CLICKED as usize {
        let on = !crate::state::LIGHT_MODE.load(Ordering::Relaxed);
        crate::state::LIGHT_MODE.store(on, Ordering::Relaxed);
        note_shown(|model| model.shown_light_mode = Some(on));
        if let Ok(mut settings) = hub.settings.lock() {
            settings.set("light_mode", if on { "1" } else { "0" });
        }
        apply_theme(hwnd);
    } else if id == ID_STARTUP && notify == BN_CLICKED as usize {
        startup::toggle(hwnd, hub);
    } else if id == ID_SETTINGS && notify == BN_CLICKED as usize {
        toggle_settings_sheet(hwnd);
    } else if id == ID_CHECK_UPDATE && notify == BN_CLICKED as usize {
        crate::updater::check_now();
    } else if id == ID_FPS && notify == BN_CLICKED as usize {
        let on = !crate::state::SHOW_FPS.load(Ordering::Relaxed);
        crate::state::SHOW_FPS.store(on, Ordering::Relaxed);
        redraw_control(hwnd, id);
        if let Ok(mut settings) = hub.settings.lock() {
            settings.set("show_fps", if on { "1" } else { "0" });
        }
    }
}

pub(crate) fn apply_combo(hwnd: HWND, id: i32, hub: &ControlHub) {
    let sel = selection(child(hwnd, id));
    let Some(sel) = sel else {
        return;
    };
    match id {
        ID_ENCODER => {
            let codec = {
                let model = lock_model();
                model.codecs.get(sel).copied()
            };
            let Some(codec) = codec else {
                return;
            };
            let client = crate::state::client_codecs();
            if !client.is_empty() && !client.contains(&codec) {
                crate::devlog::action(format!(
                    "encoder {} refused, headset decoder does not list it",
                    crate::control::codec_key(codec)
                ));
                note_shown(|model| model.shown_encoder = None);
                return;
            }
            crate::state::CODEC.store(codec, Ordering::Relaxed);
            hub.want_key.store(true, Ordering::Relaxed);
            if let Ok(mut settings) = hub.settings.lock() {
                settings.set("encoder", crate::control::codec_key(codec));
            }
            note_shown(|model| model.shown_encoder = Some(codec));
            crate::devlog::action(format!("encoder select {}", crate::control::codec_key(codec)));
        }
        ID_MONITOR => {
            let index = {
                let model = lock_model();
                model.monitors.get(sel).copied()
            };
            let Some(index) = index else {
                return;
            };
            crate::state::MONITOR_INDEX.store(index, Ordering::Relaxed);
            hub.want_key.store(true, Ordering::Relaxed);
            if let Ok(mut settings) = hub.settings.lock() {
                settings.set("monitor", &index.to_string());
            }
            note_shown(|model| model.shown_monitor = Some(index));
            crate::devlog::action(format!("monitor select {index}"));
        }
        ID_QUALITY => apply_quality(sel, hub),
        ID_AUDIO => apply_audio(sel, hub),
        _ => {}
    }
}

pub(crate) fn apply_slider(id: i32, hub: &ControlHub) {
    let Some(sel) = slider_value(id) else {
        return;
    };
    if id == ID_QUALITY {
        apply_quality(sel, hub);
    }
}

pub(crate) fn apply_quality(sel: usize, hub: &ControlHub) {
    if sel > 3 {
        return;
    }
    let preset = sel.to_string();
    crate::apply_preset_caps(&preset);
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("quality_preset", &preset);
        note_shown(|model| model.shown_quality = Some(sel));
    }
    crate::devlog::action(format!("quality preset {preset}"));
}

pub(crate) fn apply_audio(sel: usize, hub: &ControlHub) {
    let Some(route) = ROUTES.get(sel) else {
        return;
    };
    if let Ok(mut guard) = crate::state::AUDIO_ROUTE.lock() {
        *guard = (*route).to_string();
    }
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("audio_route", route);
    }
    note_shown(|model| model.shown_audio = Some(sel));
    crate::devlog::action(format!("audio route {route}"));
}

pub(crate) fn screen_text(hub: &ControlHub) -> String {
    if let Ok(guard) = crate::state::SCENE_SCREENS.lock() {
        if !guard.is_empty() {
            return guard.clone();
        }
    }
    hub.settings
        .lock()
        .ok()
        .and_then(|settings| settings.get("scene_screens").map(str::to_string))
        .unwrap_or_default()
}

pub(crate) fn publish_screens(hub: &ControlHub, text: String) {
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("scene_screens", &text);
    }
    if let Ok(mut guard) = crate::state::SCENE_SCREENS.lock() {
        *guard = text;
    }
    crate::state::SCENE_SCREENS_GEN.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn add_screen(hub: &ControlHub) {
    let monitors = crate::capture::enumerate_monitors();
    let primary = crate::state::MONITOR_INDEX.load(Ordering::Relaxed);
    let mut list = crate::scene_screens::parse(&screen_text(hub));
    list.retain(|screen| screen.monitor != primary);
    let used: Vec<usize> = list.iter().map(|screen| screen.monitor).chain(std::iter::once(primary)).collect();
    let Some(next) = monitors.into_iter().find(|monitor| !used.contains(&monitor.index)) else {
        crate::devlog::action("add screen: every monitor is already in the room");
        return;
    };
    list.push(crate::scene_screens::ScreenPose::unset(next.index));
    let text = crate::scene_screens::format_screens(&list);
    publish_screens(hub, text);
    crate::devlog::action(format!("add screen {}", next.name));
}

pub(crate) fn remove_screen(hub: &ControlHub) {
    let mut list = crate::scene_screens::parse(&screen_text(hub));
    let Some(removed) = list.pop() else {
        return;
    };
    publish_screens(hub, crate::scene_screens::format_screens(&list));
    crate::devlog::action(format!("remove screen {}", removed.monitor));
}

pub(crate) fn fill_choices(hwnd: HWND) {
    let codecs = crate::encode::available_hardware_codecs();
    let encoder_labels: Vec<String> = codecs.iter().map(|id| codec_label(*id).to_string()).collect();
    let monitors = crate::capture::enumerate_monitors();
    let monitor_ids: Vec<usize> = monitors.iter().map(|info| info.index).collect();
    let monitor_labels: Vec<String> = monitors
        .iter()
        .map(|info| format!("{} ({}x{})", info.name, info.width, info.height))
        .collect();
    let quality_labels: Vec<String> = QUALITY_NAMES.iter().map(|name| (*name).to_string()).collect();
    let audio_labels: Vec<String> = ROUTE_LABELS.iter().map(|route| (*route).to_string()).collect();
    // Store before CB_ADDSTRING. Adding a string can paint, and the draw path reads these.
    if let Ok(mut choices) = CHOICES.lock() {
        choices.encoder = encoder_labels.clone();
        choices.monitor = monitor_labels.clone();
        choices.quality = quality_labels.clone();
        choices.audio = audio_labels.clone();
    }
    if let Some(combo) = child(hwnd, ID_ENCODER) {
        for label in &encoder_labels {
            add_string(combo, label);
        }
    }
    if let Some(combo) = child(hwnd, ID_MONITOR) {
        for label in &monitor_labels {
            add_string(combo, label);
        }
    }
    if let Some(combo) = child(hwnd, ID_QUALITY) {
        for label in &quality_labels {
            add_string(combo, label);
        }
    }
    if let Some(combo) = child(hwnd, ID_AUDIO) {
        for label in &audio_labels {
            add_string(combo, label);
        }
    }
    if let Ok(mut model) = MODEL.lock() {
        model.codecs = codecs;
        model.monitors = monitor_ids;
    }
}

/// SteamVR scene mode with no stream snapshot cannot fill Connection details.
fn details_allowed() -> bool {
    let steamvr = model_snapshot().is_some_and(|model| model.scene || model.overlay);
    let has_stats = linktext::current(&crate::linkstats::snapshot()).is_some();
    linktext::show_connection_details(steamvr, has_stats)
}

fn pairing_code(hub: &ControlHub, scene: bool, overlay: bool, connected: bool) -> String {
    if scene || overlay || connected || !crate::state::PAIRING_REQUIRED.load(Ordering::Relaxed) {
        return String::new();
    }
    if let Some(code) = hub.pairing_code() {
        return code;
    }
    hub.open_pairing().unwrap_or_default()
}

pub(crate) fn connection_line(
    scene: bool,
    overlay: bool,
    connected: bool,
    client: &str,
    bind: &str,
    pair_code: &str,
) -> String {
    if scene {
        if !crate::state::USER_PRESENT.load(Ordering::Relaxed) {
            return "SteamVR, headset resting".to_string();
        }
        let fps = crate::state::SCENE_FPS.load(Ordering::Relaxed);
        if crate::state::SHOW_FPS.load(Ordering::Relaxed) {
            if let Some(text) = linktext::fps_label((fps > 0).then_some(fps)) {
                return text;
            }
        }
        return "SteamVR".to_string();
    }
    if overlay {
        return "SteamVR dashboard".to_string();
    }
    if connected && !client.is_empty() {
        if !crate::state::USER_PRESENT.load(Ordering::Relaxed) {
            return format!("Connected {client}, paused (headset off)");
        }
        let mbps = crate::state::BITRATE_BPS.load(Ordering::Relaxed) / 1_000_000;
        format!("Connected {client}, {mbps} Mbit/s")
    } else if !pair_code.is_empty() {
        format!("Pairing code {pair_code}")
    } else {
        format!("Waiting, bind {bind}")
    }
}

pub(crate) fn codec_label(id: u8) -> &'static str {
    framedesktop_protocol::codec_name(id)
}

pub(crate) fn preset_index(preset: &str) -> usize {
    match preset {
        "1" => 1,
        "2" => 2,
        "3" => 3,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{codec_label, connection_line, preset_index};
    use crate::hostui::{handles, rgb, ID_ENCODER, ID_HEADSET_APP, ID_SETTINGS, ID_STATUS};

    #[test]
    fn preset_index_and_connection_line_cover_modes_and_pairing() {
        assert_eq!(preset_index("0"), 0);
        assert_eq!(preset_index("1"), 1);
        assert_eq!(preset_index("2"), 2);
        assert_eq!(preset_index("3"), 3);
        assert_eq!(preset_index("unexpected"), 0);

        assert_eq!(connection_line(false, true, false, "", "0.0.0.0:39000", ""), "SteamVR dashboard");
        assert_eq!(
            connection_line(false, false, false, "", "0.0.0.0:39000", "482910"),
            "Pairing code 482910"
        );
        assert_eq!(
            connection_line(false, false, false, "", "0.0.0.0:39000", ""),
            "Waiting, bind 0.0.0.0:39000"
        );
        let connected = connection_line(false, false, true, "10.0.0.9", "0.0.0.0:39000", "");
        assert!(connected.starts_with("Connected 10.0.0.9, ") && connected.ends_with(" Mbit/s"));

        assert!(!codec_label(framedesktop_protocol::CODEC_HEVC).is_empty());
        assert!(handles(ID_ENCODER as usize));
        assert!(handles(ID_SETTINGS as usize));
        assert!(!handles(ID_STATUS as usize));
        assert!(!handles(ID_HEADSET_APP as usize));
        assert_eq!(rgb(0x12, 0x34, 0x56), 0x0056_3412);
    }
}
