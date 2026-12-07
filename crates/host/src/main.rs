#![windows_subsystem = "windows"]

//! Frame Desktop host. The window is the settings panel. Closing it hides
//! to the tray. Quit stops this app and leaves SteamVR running. SteamVR
//! closing leaves this app running and continues as the standalone host.
//! A game that replaces the scene does the same, then this app becomes the
//! scene again when that game exits and SteamVR is still up.

mod audio;
mod brand;
#[cfg(test)]
mod branding;
mod capture;
mod codeclabel;
mod control;
mod cursor;
mod cursorpaint;
mod devknob;
mod devlog;
mod encode;
mod encstages;
mod framebudget;
mod framepipe;
#[allow(dead_code)]
#[path = "../../client/src/gamelook.rs"]
mod gamelook;
mod gamescope;
mod headsetinstall;
mod hostsys;
mod hostui;
mod input;
#[cfg(test)]
mod linkprobe_tests;
mod linkstats;
mod micrender;
mod net;
mod nvenc;
mod overlay;
mod paramsets;
mod parity;
mod rate_policy;
#[allow(dead_code)]
mod rng;
#[allow(dead_code)]
#[path = "../../client/src/font.rs"]
mod font;
mod scene;
mod scene_keyboard;
mod scene_menu;
mod scene_panel;
mod scene_screens;
mod scene_widgets;
mod settings;
mod state;
mod steamaudio;
mod stream_loop;
mod synth;
mod updater;
mod vr;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};

use anyhow::Result;

use input::MonitorRect;
use net::{serve, DEFAULT_BIND};
pub(crate) use rate_policy::{apply_preset_caps, note_headset_hz};
use stream_loop::{capture_loop, push};
pub(crate) use window::signal_window_shutdown;
use window::{should_close_window, window_loop, App};

fn main() {
    if let Err(err) = run() {
        devlog::error(format!("Frame Desktop host failed: {err:#}"));
        hostui::fail_box(&format!("Frame Desktop could not start.\n\n{err:#}"));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    hostsys::set_dpi_awareness();
    #[cfg(feature = "dev")]
    if devlog::requested() {
        let path = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("FrameDesktop.log")))
            .unwrap_or_else(|| std::path::PathBuf::from("FrameDesktop.log"));
        devlog::init(&path);
    } else if devlog::debug_requested() {
        devlog::init(&devlog::debug_log_path());
    }
    #[cfg(not(feature = "dev"))]
    if devlog::debug_requested() {
        devlog::init(&devlog::debug_log_path());
    }
    hostsys::restore_profile_font_smoothing();
    updater::cleanup_stale();
    // A panic on the capture or net thread was invisible before. Log it with the
    // thread name and location, then fall through to the default abort/print.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        devlog::error(format!("panic on thread {thread}: {info}"));
        default_hook(info);
    }));
    let dev = devlog::requested();
    // One program. No flags: a live SteamVR session (the compositor) opens
    // the scene, and anything else starts the stream host so a standalone
    // headset can list this PC. A leftover vrserver process is not a session.
    // --scene forces the scene. --stream forces the host. --overlay is the
    // dashboard. The window's mode control starts the other one.
    // --resume-scene and --scene-return are private handoffs from a scene
    // yield. They are not saved settings.
    let scene_flag = std::env::args().any(|arg| arg == "--scene");
    let overlay_card_arg = devknob::dev_arg("--overlay-card");
    let overlay_arg = overlay_card_arg || std::env::args().any(|arg| arg == "--overlay");
    let stream_flag = std::env::args().any(|arg| arg == "--stream");
    let resume_scene = std::env::args().any(|arg| arg == "--resume-scene");
    let scene_return = std::env::args().any(|arg| arg == "--scene-return");
    let sync_dashboard = std::env::args().any(|arg| arg == "--sync-dashboard");
    let session_live = hostsys::steamvr_session_live();
    let (scene_mode, overlay_mode, stream_mode) =
        choose_launch(scene_flag, overlay_arg, stream_flag, session_live);
    let (scene_mode, overlay_mode, stream_mode, arm_return) =
        state::apply_scene_return(scene_mode, overlay_mode, stream_mode, session_live, scene_return);
    if scene_return && !session_live {
        devlog::action("steamvr not running, scene return stays standalone");
    }
    if arm_return {
        state::arm_scene_return_launch();
    }
    let vrserver = hostsys::process_running("vrserver.exe");
    let hmd = unsafe { openvr_sys::VR_IsHmdPresent() };
    if scene_flag && (overlay_arg || stream_flag) {
        devlog::action("--scene set; scene wins");
    }
    devlog::action(format!(
        "launch scene={scene_mode} overlay={overlay_mode} stream={stream_mode} session={session_live} vrserver={vrserver} hmd={hmd}"
    ));
    let overlay_card = overlay_mode && overlay_card_arg;
    if overlay_mode {
        state::OVERLAY_MODE.store(true, Ordering::Relaxed);
    }
    // Long-term secret: dev key under --dev, else the paired trusted-device
    // secret. A fresh unpaired host generates one. Normal launches never print a key.
    let mut app_settings = settings::Settings::load();
    if let Some(monitor) = app_settings.get("monitor").and_then(|v| v.parse::<usize>().ok()) {
        state::MONITOR_INDEX.store(monitor, Ordering::Relaxed);
    }
    if let Some(route) = app_settings.get("audio_route") {
        *state::AUDIO_ROUTE.lock().unwrap() = route.to_string();
    } else {
        *state::AUDIO_ROUTE.lock().unwrap() = "headset".into();
    }
    apply_preset_caps(app_settings.get("quality_preset").unwrap_or("0"));
    state::SHOW_FPS.store(app_settings.get("show_fps") != Some("0"), Ordering::Relaxed);
    state::LIGHT_MODE.store(app_settings.get("light_mode") == Some("1"), Ordering::Relaxed);
    hostui::STARTUP_ON.store(
        app_settings.get("start_with_windows") == Some("1"),
        Ordering::Relaxed,
    );
    if let Some(id) = app_settings.get("encoder").and_then(control::codec_from_key) {
        state::CODEC.store(id, Ordering::Relaxed);
    }
    let have = encode::available_hardware_codecs();
    devlog::action(format!(
        "hardware encoders {}",
        have.iter()
            .map(|id| control::codec_key(*id))
            .collect::<Vec<_>>()
            .join(",")
    ));
    let current = state::CODEC.load(Ordering::Relaxed);
    if !have.is_empty() && !have.contains(&current) {
        state::CODEC.store(have[0], Ordering::Relaxed);
        app_settings.set("encoder", control::codec_key(have[0]));
    }
    // `--dev` measurement only: encode this codec before a headset says hello. Not saved.
    if let Some(forced) = crate::devknob::dev_knob("FRAME_DESKTOP_CODEC")
        .and_then(|value| u8::try_from(value).ok())
        .filter(|codec| have.is_empty() || have.contains(codec))
    {
        state::CODEC.store(forced, Ordering::Relaxed);
    }
    let host_id = app_settings.host_id();
    // A paired headset stores the trusted secret. There is no built-in key:
    // an unpaired host (even under --dev) must complete the six-digit pairing.
    let trusted = app_settings.trusted_secret();
    let (key, unpaired) = match secret_source(trusted.is_some()) {
        SecretSource::Trusted => {
            devlog::action("trusted device secret loaded");
            (trusted.unwrap_or([0u8; 32]), false)
        }
        SecretSource::Pairing => {
            let mut key = [0u8; 32];
            getrandom::getrandom(&mut key)
                .map_err(|err| anyhow::anyhow!("pairing secret {err}"))?;
            (key, true)
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    let lines = Arc::new(Mutex::new(if scene_mode {
        vec![
            "Frame Desktop".into(),
            "SteamVR".into(),
            "Desktop in the headset".into(),
        ]
    } else if overlay_mode {
        vec![
            "Frame Desktop".into(),
            "SteamVR dashboard overlay".into(),
            "Open the dashboard and pick Frame Desktop".into(),
            "Speakers and mic: Steam Streaming".into(),
        ]
    } else if dev {
        vec![
            "Frame Desktop".into(),
            "Frame can connect".into(),
            format!("bind {DEFAULT_BIND}"),
            "client waiting".into(),
        ]
    } else if unpaired {
        vec![
            "Frame Desktop".into(),
            "pair a headset to begin".into(),
            format!("bind {DEFAULT_BIND}"),
            "client waiting".into(),
        ]
    } else {
        vec![
            "Frame Desktop".into(),
            "streaming".into(),
            format!("bind {DEFAULT_BIND}"),
            "client waiting".into(),
        ]
    }));
    let geometry = Arc::new(Mutex::new(MonitorRect {
        left: 0,
        top: 0,
        width: 1,
        height: 1,
        source_width: 1,
        source_height: 1,
    }));
    let want_key = Arc::new(AtomicBool::new(true));
    let hub = control::ControlHub::new(key, want_key.clone(), app_settings);
    let bind_ip = DEFAULT_BIND
        .rsplit_once(':')
        .map(|(ip, _)| ip.to_string())
        .unwrap_or_default();
    // Scene and overlay modes do not open the native stream, so they never
    // start control, audio, or microphone injection. SteamVR already carries
    // speakers and the headset mic.
    if stream_mode || scene_mode {
        gamescope::spawn();
    }
    if stream_mode {
        control::spawn_control(hub.clone(), &bind_ip);
        control::spawn_vr_monitor(hub.clone());
        control::spawn_beacon(&bind_ip, host_id, hostsys::computer_name());
        // A code on the window is how a headset pairs, and how a later
        // headset replaces the one stored secret. --dev keeps the built-in key.
        if !dev {
            state::PAIRING_REQUIRED.store(true, Ordering::Relaxed);
            let _ = hub.open_pairing();
        }
    }
    if state::MONITOR_INDEX.load(Ordering::Relaxed) == 0 {
        if let Some(saved) = settings::Settings::load()
            .get("monitor")
            .and_then(|v| v.parse().ok())
        {
            state::MONITOR_INDEX.store(saved, Ordering::Relaxed);
        }
    }
    let (video_tx, video_rx) = sync_channel(8);

    let capture_stop = stop.clone();
    let capture_lines = lines.clone();
    let capture_geometry = geometry.clone();
    let capture_key = want_key.clone();
    // SteamVR scene init has to run on the main thread. Doing it on a
    // worker access-violates inside vrclient before any scene log line.
    let capture_thread = if scene_mode {
        None
    } else if overlay_mode {
        let card = overlay_card;
        Some(
            std::thread::Builder::new()
                .name("overlay".into())
                .spawn(move || match overlay::run(capture_stop, capture_lines.clone(), card) {
                    Ok(()) => devlog::action("overlay thread exited"),
                    Err(err) => {
                        devlog::error(format!("overlay error: {err:#}"));
                        push(&capture_lines, format!("overlay error: {err:#}"));
                    }
                })
                .expect("spawn overlay thread"),
        )
    } else {
        Some(
            std::thread::Builder::new()
                .name("capture".into())
                .spawn(move || {
                    match capture_loop(
                        capture_stop,
                        capture_lines.clone(),
                        capture_geometry,
                        capture_key,
                        video_tx,
                    ) {
                        Ok(()) => devlog::action("capture thread exited"),
                        Err(err) => {
                            devlog::error(format!("capture error: {err:#}"));
                            push(&capture_lines, format!("capture error: {err:#}"));
                        }
                    }
                })
                .expect("spawn capture thread"),
        )
    };

    let net_stop = stop.clone();
    let net_lines = lines.clone();
    let net_key = want_key.clone();
    let net_hub = hub.clone();
    let net_thread = if scene_mode || overlay_mode {
        None
    } else {
        Some(
            std::thread::Builder::new()
                .name("net".into())
                .spawn(move || {
                    match serve(
                        net_stop,
                        net_lines.clone(),
                        geometry,
                        net_key,
                        DEFAULT_BIND,
                        video_rx,
                        net_hub,
                    ) {
                        Ok(()) => devlog::action("net thread exited"),
                        Err(err) => {
                            devlog::error(format!("network error: {err:#}"));
                            push(&net_lines, format!("network error: {err:#}"));
                        }
                    }
                })
                .expect("spawn net thread"),
        )
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            match brand::install_sidecar_art(dir) {
                Ok((tile, capsule)) => {
                    let manifest_path = dir.join("framedesktop.scene.vrmanifest");
                    let json = scene::manifest_json(
                        &exe.display().to_string(),
                        &tile.display().to_string(),
                        &capsule.display().to_string(),
                    );
                    if std::fs::read_to_string(&manifest_path).ok().as_deref()
                        != Some(json.as_str())
                    {
                        if let Err(err) = std::fs::write(&manifest_path, json) {
                            devlog::error(format!("steamvr manifest: {err:#}"));
                        }
                    }
                }
                Err(err) => devlog::error(format!("steamvr art: {err:#}")),
            }
        }
        brand::install_steam_grid_art(&exe);
    }
    let app = App {
        stop: stop.clone(),
        lines: lines.clone(),
        want_key: want_key.clone(),
        hub: hub.clone(),
    };
    if stream_mode && resume_scene {
        state::arm_scene_resume();
        scene::spawn_scene_return_watcher(stop.clone());
    }
    updater::spawn_check();
    let code = if scene_mode {
        // SteamVR scene init must stay on the main thread (worker threads crash inside vrclient),
        // while the Win32 settings window runs on its own thread so modal Win32 loops (minimize,
        // close, title-bar drag, tray menu) never stall the VR render and pointer loop.
        let ui_app = app.clone();
        let ui_thread = std::thread::Builder::new()
            .name("host-ui".into())
            .spawn(move || window_loop(&ui_app, true))
            .expect("spawn host-ui thread");
        devlog::action("scene running on the main thread, window on host-ui thread");
        if let Err(err) = scene::run(app.stop.clone(), app.lines.clone(), app.hub.clone(), sync_dashboard) {
            devlog::error(format!("scene error: {err:#}"));
            push(&app.lines, format!("scene error: {err:#}"));
        }
        devlog::action("scene returned");
        if should_close_window(&stop, state::APP_EXIT.load(Ordering::SeqCst)) {
            stop.store(true, Ordering::Relaxed);
            signal_window_shutdown();
        }
        ui_thread.join().unwrap_or(0)
    } else {
        window_loop(&app, false)
    };
    devlog::action(format!("window loop ended code={code}, stopping"));
    stop.store(true, Ordering::Relaxed);
    audio::shutdown();
    if let Some(capture_thread) = capture_thread {
        let _ = capture_thread.join();
    }
    if let Some(net_thread) = net_thread {
        let _ = net_thread.join();
    }
    audio::join();
    steamaudio::restore();
    match next_process(state::APP_EXIT.load(Ordering::SeqCst)) {
        NextProcess::Scene => {
            if let Err(err) = relaunch(true) {
                devlog::error(format!("mode switch failed: {err}"));
            }
        }
        NextProcess::Stream => {
            if state::APP_EXIT.load(Ordering::SeqCst) == state::EXIT_STEAMVR_CLOSED {
                devlog::action("steamvr closed, frame desktop stays open as standalone");
            }
            if let Err(err) = relaunch(false) {
                devlog::error(format!("mode switch failed: {err}"));
            }
        }
        NextProcess::UpdateRestart => {
            if let Err(err) = relaunch_updated(scene_mode) {
                devlog::error(format!("update restart failed: {err}"));
            }
        }
        NextProcess::Exit | NextProcess::Stay => {}
    }
    devlog::action("host exit");
    std::process::exit(code);
}

/// `(scene, overlay, stream)` for one launch. Flags win. With no flags, a
/// live SteamVR session opens the scene; otherwise the standalone host starts
/// so a headset can list this PC. The window can start the other mode.
pub(crate) fn choose_launch(
    scene_flag: bool,
    overlay_arg: bool,
    stream_flag: bool,
    session_live: bool,
) -> (bool, bool, bool) {
    if scene_flag {
        return (true, false, false);
    }
    if stream_flag {
        return (false, false, true);
    }
    if overlay_arg {
        return (false, true, false);
    }
    if session_live {
        return (true, false, false);
    }
    (false, false, true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NextProcess {
    Stay,
    Exit,
    Scene,
    Stream,
    UpdateRestart,
}

/// Where the stream key comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SecretSource {
    Trusted,
    Pairing,
}

/// Paired headsets keep the stored secret. Everything else, including `--dev`,
/// must pair: there is no built-in key.
fn secret_source(has_trusted: bool) -> SecretSource {
    if has_trusted {
        SecretSource::Trusted
    } else {
        SecretSource::Pairing
    }
}

/// What the process does after the window loop. SteamVR closing continues
/// as the standalone host. A game taking the scene does too, and that
/// relaunch carries a return intent. Tray Quit exits and leaves SteamVR running.
pub(crate) fn next_process(code: u8) -> NextProcess {
    match code {
        state::EXIT_QUIT => NextProcess::Exit,
        state::EXIT_TO_SCENE => NextProcess::Scene,
        state::EXIT_TO_STREAM | state::EXIT_STEAMVR_CLOSED | state::EXIT_YIELD_TO_GAME => {
            NextProcess::Stream
        }
        state::EXIT_UPDATE_RESTART => NextProcess::UpdateRestart,
        _ => NextProcess::Stay,
    }
}

fn relaunch(scene: bool) -> std::io::Result<()> {
    let yield_resume = !scene && state::APP_EXIT.load(Ordering::SeqCst) == state::EXIT_YIELD_TO_GAME;
    let auto_return = scene && state::auto_scene_return();
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(if scene { "--scene" } else { "--stream" });
    if yield_resume {
        cmd.arg("--resume-scene");
    }
    if auto_return {
        cmd.arg("--scene-return");
    } else if scene
        && state::STEAMVR_ACTIVE.load(Ordering::Relaxed)
        && !hostsys::steamvr_session_live()
    {
        cmd.arg("--sync-dashboard");
    }
    #[cfg(feature = "dev")]
    if devlog::requested() {
        cmd.arg("--dev");
    }
    if devlog::debug_requested() {
        cmd.arg("-debug");
    }
    cmd.spawn()?;
    let note = if yield_resume {
        "relaunched standalone, will return to the scene"
    } else if auto_return {
        "relaunched scene"
    } else if scene {
        "relaunched SteamVR"
    } else {
        "relaunched standalone"
    };
    devlog::action(note);
    Ok(())
}

fn relaunch_updated(scene: bool) -> std::io::Result<()> {
    let exe = match updater::take_restart_exe() {
        Some(path) => path,
        None => std::env::current_exe()?,
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(if scene { "--scene" } else { "--stream" });
    #[cfg(feature = "dev")]
    if devlog::requested() {
        cmd.arg("--dev");
    }
    if devlog::debug_requested() {
        cmd.arg("-debug");
    }
    cmd.spawn()?;
    devlog::action("relaunched updated executable");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{choose_launch, next_process, secret_source, NextProcess, SecretSource};

    #[test]
    fn no_flags_follow_the_steamvr_session() {
        assert_eq!(choose_launch(false, false, false, false), (false, false, true));
        assert_eq!(choose_launch(false, false, false, true), (true, false, false));
    }

    #[test]
    fn flags_force_one_mode() {
        assert_eq!(choose_launch(true, false, false, false), (true, false, false));
        assert_eq!(choose_launch(false, false, true, true), (false, false, true));
        assert_eq!(choose_launch(false, true, false, true), (false, true, false));
        assert_eq!(choose_launch(true, true, true, false), (true, false, false));
    }

    #[test]
    fn steamvr_closing_keeps_the_app_and_quit_leaves_steamvr() {
        assert_eq!(next_process(crate::state::EXIT_NONE), NextProcess::Stay);
        assert_eq!(next_process(crate::state::EXIT_QUIT), NextProcess::Exit);
        assert_eq!(next_process(crate::state::EXIT_TO_SCENE), NextProcess::Scene);
        assert_eq!(next_process(crate::state::EXIT_TO_STREAM), NextProcess::Stream);
        assert_eq!(
            next_process(crate::state::EXIT_STEAMVR_CLOSED),
            NextProcess::Stream
        );
        assert_eq!(
            next_process(crate::state::EXIT_YIELD_TO_GAME),
            NextProcess::Stream
        );
    }

    #[test]
    fn a_paired_headset_keeps_its_secret_and_unpaired_must_pair() {
        assert_eq!(secret_source(true), SecretSource::Trusted);
        // No built-in key: an unpaired host always falls through to pairing.
        assert_eq!(secret_source(false), SecretSource::Pairing);
    }
}
