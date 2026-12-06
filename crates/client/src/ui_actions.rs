//! Applying UI menu/bar actions to live client settings, controls, and
//! outbound control commands.

use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use crate::clientnet::{Out, Shared};
use crate::devlog;
use crate::grab::Controls;
use crate::settings::ClientSettings;
use crate::ui::{ScreenAdjust, SettingsRow, UiAction, UiModel};
use crate::vrstate;

/// Apply one UI action to the real client state (Item C/H6).
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_ui_action(
    action: UiAction,
    settings: &mut ClientSettings,
    ui: &mut UiModel,
    keyboard_open: &mut bool,
    controls: &mut Controls,
    yaw: f32,
    input_tx: &Sender<Out>,
    shared: &Arc<Shared>,
    ui_dirty: &mut bool,
    launch_counter: &mut u64,
) {
    match action {
        UiAction::Recenter => {
            controls.recenter(yaw);
            controls.apply_settings(settings);
            devlog::action("ui recenter");
        }
        UiAction::ToggleSettings => {
            *ui_dirty = true;
            devlog::action(format!("ui settings open={}", ui.settings_open));
        }
        UiAction::ToggleKeyboard => {
            *keyboard_open = !*keyboard_open;
            *ui_dirty = true;
            devlog::action(format!("ui keyboard {keyboard_open}"));
        }
        UiAction::LaunchSteamVr => {
            let state = shared.vr_state.lock().unwrap().clone();
            let server = shared.vr_server.load(Ordering::Relaxed);
            if vrstate::is_return_to_vr(&state, server) {
                let _ = input_tx.send(Out::Control("cmd=vr_yield;reason=return_to_vr".to_string()));
                devlog::action("ui return to VR, client yielding");
            } else {
                *launch_counter += 1;
                let _ = input_tx.send(Out::Control(format!(
                    "cmd=launch_steamvr;launch_id={launch_counter}"
                )));
                devlog::action("ui launch steamvr, client stepping aside");
            }
            shared.steamvr_active.store(true, Ordering::Relaxed);
        }
        UiAction::CyclePreset => {
            let preset = settings.cycle_preset();
            let (cap, fps) = stream_rate_now(preset, shared);
            let _ = input_tx.send(Out::Control(format!(
                "cmd=set_quality;preset={preset};cap_mbps={cap};fps={fps}"
            )));
            *ui_dirty = true;
            devlog::action(format!(
                "ui preset {} {} cap={cap} fps={fps}",
                ClientSettings::preset_name_for(preset),
                preset
            ));
        }
        UiAction::ToggleStats => {
            settings.show_stats = !settings.show_stats;
            *ui_dirty = true;
            devlog::action(format!("ui stats {}", settings.show_stats));
        }
        UiAction::SetLightMode(on) => {
            settings.light_mode = on;
            shared.host_light_mode.store(on, Ordering::Relaxed);
            shared.host_light_known.store(true, Ordering::Relaxed);
            let _ = input_tx.send(Out::Control(format!("cmd=set_light_mode;on={}", u8::from(on))));
            *ui_dirty = true;
            devlog::action(format!("ui light mode {on}"));
        }
        UiAction::SetTheme(theme) => {
            let clamped = theme.min(crate::ux::sheet_ui::THEME_COUNT - 1);
            settings.theme = clamped;
            ui.theme = clamped;
            *ui_dirty = true;
            devlog::action(format!("ui theme {} ({clamped})", crate::ux::sheet_ui::theme_name(clamped)));
        }
        UiAction::ToggleThemes(open) => {
            ui.themes_open = open;
            *ui_dirty = true;
            devlog::action(format!("ui themes open={open}"));
        }
        UiAction::SetStartWithWindows(on) => {
            shared.host_startup.store(on, Ordering::Relaxed);
            shared.host_flags_known.store(true, Ordering::Relaxed);
            let _ = input_tx.send(Out::Control(format!("cmd=set_startup;on={}", u8::from(on))));
            *ui_dirty = true;
            devlog::action(format!("ui start with windows {on}"));
        }
        UiAction::SetShowFrameRate(on) => {
            shared.host_show_fps.store(on, Ordering::Relaxed);
            shared.host_flags_known.store(true, Ordering::Relaxed);
            let _ = input_tx.send(Out::Control(format!("cmd=set_show_fps;on={}", u8::from(on))));
            *ui_dirty = true;
            devlog::action(format!("ui show frame rate {on}"));
        }
        UiAction::AdjustSetting { row, value, .. } => {
            match row {
                SettingsRow::Size => settings.screen_width_deg = value,
                SettingsRow::Curve => settings.curve = value,
                SettingsRow::Distance => settings.distance_m = value,
                SettingsRow::Height => settings.height_offset_m = value,
                SettingsRow::Tilt => settings.tilt_deg = value,
                SettingsRow::Quality => {
                    let preset = value.round().clamp(0.0, 3.0) as u8;
                    settings.preset = preset;
                    ui.screen.quality = preset as f32;
                    let (cap, fps) = stream_rate_now(preset, shared);
                    let _ = input_tx.send(Out::Control(format!(
                        "cmd=set_quality;preset={preset};cap_mbps={cap};fps={fps}"
                    )));
                    devlog::action(format!("ui quality preset={preset} cap={cap} fps={fps}"));
                }
                SettingsRow::Codec => {
                    let id = crate::decode::codec_from_slider(value);
                    ui.screen.codec_index = crate::decode::codec_slider_index(id);
                    // A slider drag reports every step, most of them on the same codec.
                    if shared.codec.swap(id, Ordering::Relaxed) != id {
                        let _ = input_tx.send(Out::Control(format!("cmd=set_codec;codec={id}")));
                        devlog::action(format!(
                            "ui codec {} {id}",
                            framedesktop_protocol::codec_name(id)
                        ));
                    }
                }
                SettingsRow::Sharpen => settings.sharpen = value,
                SettingsRow::Gamma => settings.gamma = value,
                SettingsRow::GameLook => {
                    settings.game_look = crate::gamelook::GameLookMode::from_value(value);
                    ui.screen.game_look = settings.game_look.index() as f32;
                    devlog::action(format!("ui game look {}", settings.game_look.key()));
                }
                SettingsRow::StreamStats
                | SettingsRow::LightMode
                | SettingsRow::StartWithWindows
                | SettingsRow::ShowFrameRate
                | SettingsRow::ResetLayout
                | SettingsRow::Back => {}
            }
            *settings = settings.clamped();
            controls.apply_settings(settings);
            *ui_dirty = true;
        }
        UiAction::ResetLayout => {
            *settings = ClientSettings {
                preset: settings.preset,
                sharpen: settings.sharpen,
                gamma: settings.gamma,
                game_look: settings.game_look,
                show_stats: settings.show_stats,
                light_mode: settings.light_mode,
                theme: settings.theme,
                ..ClientSettings::default()
            };
            ui.screen = ScreenAdjust {
                quality: settings.preset as f32,
                sharpen: settings.sharpen,
                gamma: settings.gamma,
                game_look: settings.game_look.index() as f32,
                ..ScreenAdjust::default()
            };
            controls.recenter(yaw);
            controls.apply_settings(settings);
            *ui_dirty = true;
            devlog::action("ui reset layout");
        }
        UiAction::None => {}
    }
}

/// One key press as a chord on the reliable control channel: the host
/// presses the keys in order and releases them in reverse.
pub(crate) fn send_key_chord(vks: &[u8], input_tx: &Sender<Out>) {
    let list = vks.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(",");
    let _ = input_tx.send(Out::Control(format!("cmd=key_chord;vks={list}")));
}

pub(crate) fn stream_rate_now(preset: u8, shared: &Shared) -> (u32, u32) {
    let monitor = shared.monitor_hz.load(Ordering::Relaxed) as u32;
    let headset = ((shared.refresh_millihz.load(Ordering::Relaxed) + 500) / 1000) as u32;
    framedesktop_protocol::rate::stream_rate(preset, monitor, headset)
}

pub(crate) fn mirror_screen(ui: &mut UiModel, settings: &ClientSettings) {
    ui.screen.width_deg = settings.screen_width_deg;
    ui.screen.distance = settings.distance_m;
    ui.screen.height = settings.height_offset_m;
    ui.screen.tilt = settings.tilt_deg;
    ui.screen.curve = settings.curve;
    ui.screen.quality = settings.preset as f32;
    ui.screen.sharpen = settings.sharpen;
    ui.screen.gamma = settings.gamma;
    ui.screen.game_look = settings.game_look.index() as f32;
    ui.theme = settings.theme;
}
