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
mod gamescope;
mod hostsys;
mod headsetinstall;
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
#[allow(dead_code)]
mod rng;
#[allow(dead_code)]
#[path = "../../client/src/font.rs"]
mod font;
mod scene;
mod scene_keyboard;
mod scene_widgets;
mod scene_menu;
mod scene_panel;
mod scene_screens;
mod settings;
mod state;
mod steamaudio;
mod synth;
mod vr;

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, FillRect, GetSysColorBrush, COLOR_BTNFACE, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use capture::Capture;
use encode::Encoder;
use framepipe::{reopen_encoder, CaptureTally, Delivery, Dump};
use input::MonitorRect;
use net::{serve, DEFAULT_BIND};

#[derive(Clone)]
struct App {
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    want_key: Arc<AtomicBool>,
    hub: Arc<control::ControlHub>,
}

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
    // A panic on the capture or net thread was invisible before. Log it with the
    // thread name and location, then fall through to the default abort/print.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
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
    let session_live = hostsys::steamvr_session_live();
    let (scene_mode, overlay_mode, stream_mode) = choose_launch(scene_flag, overlay_arg, stream_flag, session_live);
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
    hostui::STARTUP_ON.store(app_settings.get("start_with_windows") == Some("1"), Ordering::Relaxed);
    if let Some(id) = app_settings.get("encoder").and_then(control::codec_from_key) {
        state::CODEC.store(id, Ordering::Relaxed);
    }
    let have = encode::available_hardware_codecs();
    devlog::action(format!(
        "hardware encoders {}",
        have.iter().map(|id| control::codec_key(*id)).collect::<Vec<_>>().join(",")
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
            getrandom::getrandom(&mut key).map_err(|err| anyhow::anyhow!("pairing secret {err}"))?;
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
    let bind_ip = DEFAULT_BIND.rsplit_once(':').map(|(ip, _)| ip.to_string()).unwrap_or_default();
    // Scene and overlay modes do not open the native stream, so they never
    // start control, audio, or microphone injection. SteamVR already carries
    // speakers and the headset mic.
    if stream_mode {
        control::spawn_control(hub.clone(), &bind_ip);
        control::spawn_vr_monitor(hub.clone());
        gamescope::spawn();
        control::spawn_beacon(&bind_ip, host_id, hostsys::computer_name());
        // A code on the window is how a headset pairs, and how a later
        // headset replaces the one stored secret. --dev keeps the built-in key.
        if !dev {
            state::PAIRING_REQUIRED.store(true, Ordering::Relaxed);
            let _ = hub.open_pairing();
        }
    }
    if state::MONITOR_INDEX.load(Ordering::Relaxed) == 0 {
        if let Some(saved) = settings::Settings::load().get("monitor").and_then(|v| v.parse().ok()) {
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
                .spawn(move || {
                    match overlay::run(capture_stop, capture_lines.clone(), card) {
                        Ok(()) => devlog::action("overlay thread exited"),
                        Err(err) => {
                            devlog::error(format!("overlay error: {err:#}"));
                            push(&capture_lines, format!("overlay error: {err:#}"));
                        }
                    }
                })
                .expect("spawn overlay thread"),
        )
    } else {
        Some(
            std::thread::Builder::new()
                .name("capture".into())
                .spawn(move || {
                    match capture_loop(capture_stop, capture_lines.clone(), capture_geometry, capture_key, video_tx) {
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
                    match serve(net_stop, net_lines.clone(), geometry, net_key, DEFAULT_BIND, video_rx, net_hub) {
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
                    if std::fs::read_to_string(&manifest_path).ok().as_deref() != Some(json.as_str()) {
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
    let app = App { stop: stop.clone(), lines: lines.clone(), want_key: want_key.clone(), hub: hub.clone() };
    if stream_mode && resume_scene {
        state::arm_scene_resume();
        scene::spawn_scene_return_watcher(stop.clone());
    }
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
        if let Err(err) = scene::run(app.stop.clone(), app.lines.clone(), app.hub.clone()) {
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
        NextProcess::Exit | NextProcess::Stay => {}
    }
    devlog::action("host exit");
    std::process::exit(code);
}

/// Quality preset index. Out of range values are Sharp.
fn preset_id(preset: &str) -> u8 {
    match preset {
        "1" => 1,
        "2" => 2,
        "3" => 3,
        _ => 0,
    }
}

/// Bitrate and frame rate for the saved preset at the displays we know.
pub(crate) fn preset_caps(preset: &str) -> (u32, u32) {
    framedesktop_protocol::rate::stream_rate(
        preset_id(preset),
        state::MONITOR_HZ.load(Ordering::Relaxed),
        state::HEADSET_HZ.load(Ordering::Relaxed),
    )
}

pub(crate) fn apply_preset_caps(preset: &str) {
    let index = preset_id(preset);
    state::PRESET.store(index, Ordering::Relaxed);
    let monitor = state::MONITOR_HZ.load(Ordering::Relaxed);
    let headset = state::HEADSET_HZ.load(Ordering::Relaxed);
    let (mut cap_mbps, mut fps) = preset_caps(preset);
    cap_mbps = framebudget::codec_cap_mbps(state::CODEC.load(Ordering::Relaxed), cap_mbps);
    let soft_cap = (state::CODEC.load(Ordering::Relaxed) == framedesktop_protocol::CODEC_AV1)
        .then(state::soft_av1_fps)
        .flatten()
        .filter(|&soft| soft < fps);
    if let Some(soft) = soft_cap {
        // Same bits per frame at the lower rate.
        cap_mbps = (cap_mbps * soft / fps).max(5);
        fps = soft;
    }
    let cap = cap_mbps * 1_000_000;
    state::BITRATE_CAP_BPS.store(cap, Ordering::Relaxed);
    state::BITRATE_BPS.store(cap, Ordering::Relaxed);
    state::TARGET_FPS.store(fps, Ordering::Relaxed);
    let soft_note = soft_cap.map(|soft| format!(" (AV1 software decode cap {soft})")).unwrap_or_default();
    devlog::action(format!(
        "stream rate preset={index} monitor={monitor} headset={headset} -> {cap_mbps} Mbit/s {fps} fps{soft_note}"
    ));
}

/// Panel and monitor rates in use, for a headset that has not sent its own
/// list. A report within 2 Hz of one snaps to it (a 144 Hz panel reports
/// 143000 and 144000 on alternating packets); any other is a stray frame
/// period. Not a cap: the headset's list replaces it when sent.
const COMMON_MODES: [u32; 20] = [60, 72, 75, 80, 85, 90, 96, 100, 108, 110, 120, 144, 160, 165, 170, 180, 200, 240, 360, 480];

/// The panel rate a refresh report means, `None` for a stray report.
/// `offered` is the headset runtime's own list in millihertz (`rates=` in
/// caps): a report within 2 percent of one of those is that rate.
pub(crate) fn headset_hz_from_millihz(millihz: u32, offered: &[u32]) -> Option<u32> {
    use framedesktop_protocol::rate::{FPS_BOUND, FPS_MIN};
    if millihz == 0 {
        return None;
    }
    let whole = |millihz: u32| ((millihz + 500) / 1000).clamp(FPS_MIN, FPS_BOUND);
    if let Some(&rate) = offered.iter().min_by_key(|rate| rate.abs_diff(millihz)) {
        return (rate.abs_diff(millihz) <= rate / 50).then(|| whole(rate));
    }
    let hz = whole(millihz);
    let nearest = COMMON_MODES.into_iter().min_by_key(|mode| mode.abs_diff(hz))?;
    (nearest.abs_diff(hz) <= 2).then_some(nearest)
}

/// Feedback arrives about every 50 ms. A lower mode has to hold for a second
/// before the encoder follows it. One late frame is not a mode change.
const MODE_HOLD: u32 = 20;

/// `(stored hz, pending hz, pending count)`.
/// A report that is not a panel mode (`headset_hz_from_millihz`) is ignored.
/// A higher mode applies at once. A lower mode applies only after it repeats.
pub(crate) fn next_headset_hz(current: u32, millihz: u32, pending_hz: u32, pending: u32, offered: &[u32]) -> (u32, u32, u32) {
    let Some(hz) = headset_hz_from_millihz(millihz, offered) else {
        return (current, pending_hz, pending);
    };
    if current == 0 || hz == current {
        return (if current == 0 { hz } else { current }, 0, 0);
    }
    if hz > current {
        return (hz, 0, 0);
    }
    let pending_count = if pending_hz == hz { pending.saturating_add(1) } else { 1 };
    if pending_count >= MODE_HOLD {
        (hz, 0, 0)
    } else {
        (current, hz, pending_count)
    }
}

/// Remember a headset refresh report and recompute the stream when it changes.
pub(crate) fn note_headset_hz(millihz: u32) {
    use std::sync::atomic::AtomicU32;
    static PENDING_HZ: AtomicU32 = AtomicU32::new(0);
    static PENDING_HITS: AtomicU32 = AtomicU32::new(0);
    let current = state::HEADSET_HZ.load(Ordering::Relaxed);
    let (hz, pending_hz, pending) = next_headset_hz(
        current,
        millihz,
        PENDING_HZ.load(Ordering::Relaxed),
        PENDING_HITS.load(Ordering::Relaxed),
        &state::headset_rates(),
    );
    PENDING_HZ.store(pending_hz, Ordering::Relaxed);
    PENDING_HITS.store(pending, Ordering::Relaxed);
    if hz != current {
        state::HEADSET_HZ.store(hz, Ordering::Relaxed);
        apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
    }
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
enum NextProcess {
    Stay,
    Exit,
    Scene,
    Stream,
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
fn next_process(code: u8) -> NextProcess {
    match code {
        state::EXIT_QUIT => NextProcess::Exit,
        state::EXIT_TO_SCENE => NextProcess::Scene,
        state::EXIT_TO_STREAM | state::EXIT_STEAMVR_CLOSED | state::EXIT_YIELD_TO_GAME => NextProcess::Stream,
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

fn capture_loop(
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    geometry: Arc<Mutex<MonitorRect>>,
    want_key: Arc<AtomicBool>,
    video_tx: std::sync::mpsc::SyncSender<encode::EncodedFrame>,
) -> Result<()> {
    devlog::action("capture start");
    let capture = Capture::open()?;
    devlog::action(format!(
        "monitor {}x{} encode {}x{} hdr={} space={}",
        capture.width,
        capture.height,
        capture.enc_width,
        capture.enc_height,
        if capture.hdr { "yes" } else { "no" },
        capture::space_name(capture.hdr_space),
    ));
    *geometry.lock().unwrap() = MonitorRect {
        left: capture.origin_x,
        top: capture.origin_y,
        width: capture.enc_width,
        height: capture.enc_height,
        source_width: capture.width,
        source_height: capture.height,
    };
    push(
        &lines,
        format!(
            "monitor {}x{} encode {}x{}",
            capture.width, capture.height, capture.enc_width, capture.enc_height
        ),
    );
    if capture.hdr {
        push(
            &lines,
            "HDR monitor: sending a tonemapped preview".into(),
        );
    }
    state::MONITOR_HZ.store(capture.refresh_hz, Ordering::Relaxed);
    state::ENCODE_PIXELS.store(capture.enc_width * capture.enc_height, Ordering::Relaxed);
    apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
    let mut encoder = Encoder::open(&capture)?;
    devlog::action(format!(
        "encoder created codec={} bitrate={} fps={} size={}x{} name={}",
        encoder.codec,
        encoder.bitrate,
        encoder.fps,
        capture.enc_width,
        capture.enc_height,
        encoder.name()
    ));
    devlog::action("NV12 path hardware");
    push(&lines, format!("encoder {}", encoder.name()));
    let mut delivery = Delivery { frames: 0, saved: false, dump: Dump::open(), lines: &lines, want_key: &want_key, video_tx: &video_tx, sharp: false };
    let mut logged_format = false;
    let mut next = Instant::now();
    let mut last_encode: Option<Instant> = None;
    let mut capture = capture;
    let mut last_shape_sig: u64 = 0;
    let mut last_recovery = Instant::now() - Duration::from_secs(1);
    let mut tally = CaptureTally::default();
    let mut tally_at = Instant::now();
    // Live budget multiplier. The rate stretch is its ceiling; one capture-to-send
    // average per second moves it a single 5% step (framebudget::follow_logged).
    let mut budget_x100 = framebudget::MAX_STRETCH_X100;
    let mut synth_step = synth::step();
    let mut synth: Option<synth::Synth> = None;
    let synth_since = Instant::now();
    let refresh_total = framepipe::idle_refresh_frames();
    let refresh_boost = framepipe::idle_refresh_boost();
    let mut refresh_left = 0u32;
    let warm_interval = framepipe::warm_interval();
    let mut last_real: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        if tally_at.elapsed() >= Duration::from_secs(1) {
            if tally.delivered > 0 {
                devlog::action(format!("capture {}", tally.line()));
            }
            let sent_fps = tally.encoded;
            let capture_to_send_us = linkstats::last_capture_to_send_us();
            let (next_budget, budget_line) = framebudget::follow_logged(
                budget_x100,
                encoder.fps,
                sent_fps,
                capture_to_send_us,
            );
            budget_x100 = next_budget;
            if let Some(budget_line) = budget_line {
                devlog::action(budget_line);
            }
            tally = CaptureTally::default();
            tally_at = Instant::now();
        }
        // SteamVR owns the headset: pause capture and encode (V1).
        // Overlay mode is the exception: the dashboard tab only exists while SteamVR runs.
        if overlay::should_pause_capture(
            state::STEAMVR_ACTIVE.load(Ordering::Relaxed),
            state::OVERLAY_MODE.load(Ordering::Relaxed),
        ) {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        // Monitor switch (W4): rebuild capture and encoder for the new output.
        let wanted_monitor = state::MONITOR_INDEX.load(Ordering::Relaxed);
        if wanted_monitor != capture.monitor_index {
            match Capture::open_for(wanted_monitor) {
                Ok(new_capture) => {
                    capture = new_capture;
                    *geometry.lock().unwrap() = MonitorRect {
                        left: capture.origin_x,
                        top: capture.origin_y,
                        width: capture.enc_width,
                        height: capture.enc_height,
                        source_width: capture.width,
                        source_height: capture.height,
                    };
                    state::ENCODE_PIXELS.store(capture.enc_width * capture.enc_height, Ordering::Relaxed);
                    apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
                    match Encoder::open(&capture) {
                        Ok(new_encoder) => encoder = new_encoder,
                        Err(err) => devlog::error(format!("encoder reopen on monitor switch: {err:#}")),
                    }
                    want_key.store(true, Ordering::Relaxed);
                    devlog::action(format!("monitor switched to {wanted_monitor} {}x{}", capture.width, capture.height));
                }
                Err(err) => {
                    devlog::error(format!("monitor switch {wanted_monitor}: {err:#}"));
                    state::MONITOR_INDEX.store(capture.monitor_index, Ordering::Relaxed);
                }
            }
        }
        let wanted_codec = state::CODEC.load(Ordering::Relaxed);
        if wanted_codec != encoder.codec {
            // AV1 decoded in software on the headset runs at a lower rate.
            apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
            match Encoder::open(&capture) {
                Ok(new_encoder) => {
                    devlog::action(format!(
                        "encoder reopened for codec {} {}",
                        new_encoder.codec,
                        new_encoder.name()
                    ));
                    encoder = new_encoder;
                    want_key.store(true, Ordering::Relaxed);
                }
                Err(err) => {
                    devlog::error(format!("encoder reopen for codec {wanted_codec}: {err:#}"));
                    state::CODEC.store(encoder.codec, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
        }
        // Live bitrate from the adaptive controller (S2), raised while the
        // idle refresh runs.
        let base_bitrate = state::BITRATE_BPS.load(Ordering::Relaxed);
        // follow_logged already moved budget_x100 by at most one 0.05 step
        // toward the rate stretch. Min with this second's ceiling would skip
        // the rest of that walk.
        let frame_bitrate = framebudget::bitrate_for_stretch(base_bitrate, budget_x100);
        state::ENCODE_BPS.store(frame_bitrate, Ordering::Relaxed);
        let refreshing = refresh_left > 0 && refresh_left < refresh_total;
        let refresh_bitrate = framepipe::still_boost_bitrate(base_bitrate, refresh_boost);
        encoder.set_bitrate(if refreshing { refresh_bitrate } else { frame_bitrate });
        // A finished frame leaves before the next desktop wait.
        match encoder.collect(false) {
            Ok(Some(encoded)) => delivery.send(encoded, &mut tally),
            Ok(None) => {}
            Err(err) => {
                reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
                continue;
            }
        }
        if std::mem::take(&mut delivery.sharp) {
            refresh_left = 0;
        }
        let wait_ms = if encoder.in_flight() {
            1
        } else if synth.is_some() {
            next.saturating_duration_since(Instant::now()).as_millis().min(8) as u32
        } else {
            8
        };
        // While NVENC works, wait on its completion event, which returns the
        // moment the frame is done; a desktop wait only ends on the next
        // present or a timer tick, and a finished frame sat until then.
        let texture = if encoder.in_flight() {
            match capture.acquire_within(0)? {
                Some(texture) => Some(texture),
                None if encoder.wait_output(8).is_some() => None,
                None => capture.acquire_within(wait_ms)?,
            }
        } else {
            capture.acquire_within(wait_ms)?
        };
        // Publish cursor position/shape BEFORE any frame-skip below:
        // pointer-only motion over a static desktop must still move the
        // client's locally rendered cursor, and the shape must exist
        // before the first shape-change check on the control channel.
        {
            let cursor = capture.cursor();
            let scale_x = capture.enc_width as f32 / capture.width.max(1) as f32;
            let scale_y = capture.enc_height as f32 / capture.height.max(1) as f32;
            if let Ok(mut guard) = state::CURSOR.lock() {
                *guard = Some(framedesktop_protocol::CursorPos {
                    x: (cursor.x as f32 * scale_x) as i32,
                    y: (cursor.y as f32 * scale_y) as i32,
                    visible: cursor.visible,
                    hot_x: cursor.hot_x as i16,
                    hot_y: cursor.hot_y as i16,
                });
            }
            let sig = cursor.shape.iter().fold(cursor.shape.len() as u64, |acc, b| acc.wrapping_mul(31).wrapping_add(u64::from(*b)));
            if cursor.visible && !cursor.shape.is_empty() && sig != last_shape_sig {
                last_shape_sig = sig;
                if let Some((w, h, bgra)) = cursor::shape_to_bgra(cursor.shape_type, cursor.width, cursor.height, cursor.pitch, &cursor.shape) {
                    if let Ok(mut guard) = state::CURSOR_SHAPE.lock() {
                        *guard = Some((w, h, cursor.hot_x, cursor.hot_y, bgra));
                    }
                    state::CURSOR_SHAPE_VERSION.fetch_add(1, Ordering::Relaxed);
                    devlog::action(format!("cursor shape published {w}x{h}"));
                }
            }
        }
        let texture = match synth_step {
            Some(step) => {
                if let Some(desktop) = &texture {
                    if synth.is_none() {
                        match synth::Synth::new(&capture.device, &capture.context, desktop, step) {
                            Ok(source) => synth = Some(source),
                            Err(err) => {
                                devlog::error(format!("synthetic motion: {err:#}"));
                                synth_step = None;
                            }
                        }
                    }
                    capture.release();
                } else if synth.is_none() && synth_since.elapsed() >= Duration::from_secs(1) {
                    match synth::Synth::without_desktop(&capture.device, &capture.context, capture.width, capture.height, step) {
                        Ok(source) => synth = Some(source),
                        Err(err) => {
                            devlog::error(format!("synthetic motion: {err:#}"));
                            synth_step = None;
                        }
                    }
                }
                match synth.as_mut() {
                    Some(source) if Instant::now() >= next => Some(source.next(&capture.context)),
                    _ => None,
                }
            }
            None => texture,
        };
        // Desktop Duplication only delivers changed frames.
        let repeat = texture.is_none()
            && want_key.load(Ordering::Relaxed)
            && last_encode.is_some_and(|at| at.elapsed() >= Duration::from_millis(100));
        let slot_fps = state::TARGET_FPS.load(Ordering::Relaxed).max(1);
        let slot = Duration::from_micros(1_000_000 / u64::from(slot_fps));
        let link_clear = state::OUTBOX_BYTES.load(Ordering::Relaxed) <= u64::from(base_bitrate / 8 / slot_fps) * 3 / 2;
        let refresh = texture.is_none()
            && !repeat
            && link_clear
            && last_encode.is_some_and(|at| framepipe::idle_refresh_due(refresh_left, refresh_total, at.elapsed(), slot));
        let warm = texture.is_none()
            && !repeat
            && !refresh
            && refresh_left == 0
            && !encoder.in_flight()
            && last_encode.zip(last_real).is_some_and(|(encoded, real)| {
                framepipe::keep_warm_due(warm_interval, encoded.elapsed(), real.elapsed())
            });
        if texture.is_none() && !repeat && !refresh && !warm {
            continue;
        }
        if let Some(texture) = &texture {
            tally.delivered += 1;
            tally.presents += capture.accumulated;
            // The headset draws the cursor itself, so a frame where only the
            // pointer moved is the same picture. Encoding it held the encoder
            // for a full frame time and delayed the next real one.
            if synth.is_none() && !capture.image_changed && !want_key.load(Ordering::Relaxed) {
                tally.pointer_only += 1;
                capture.release();
                continue;
            }
            if !logged_format {
                logged_format = true;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { texture.GetDesc(&mut desc) };
                devlog::action(format!(
                    "monitor format {}",
                    capture::format_name(desc.Format)
                ));
            }
            if Instant::now() < next {
                tally.early += 1;
                capture.release();
                continue;
            }
            // Backpressure (S1): while more than about 1.5 frame intervals
            // are queued, skip capture/encode instead of dropping a frame.
            let fps = state::TARGET_FPS.load(Ordering::Relaxed).max(1);
            let frame_bytes = (state::BITRATE_BPS.load(Ordering::Relaxed) / 8 / fps) as u64;
            if state::OUTBOX_BYTES.load(Ordering::Relaxed) > frame_bytes * 3 / 2 {
                tally.backpressure += 1;
                capture.release();
                continue;
            }
        }
        // Pace to the headset refresh, capped by the monitor refresh (Q3).
        let target_fps = state::TARGET_FPS
            .load(Ordering::Relaxed)
            .min(capture.refresh_hz.max(1))
            .max(1);
        if (encoder.fps as i32 - target_fps as i32).abs() > 2 {
            if let Ok(new_encoder) = Encoder::open(&capture) {
                encoder = new_encoder;
                devlog::action(format!("encoder reopened at {target_fps} fps"));
            }
        }
        // Next slot stays on the refresh grid. Adding the interval to "now"
        // piled the encode time on top of the frame time, so motion arrived
        // in uneven gaps instead of at the headset rate.
        let interval = Duration::from_micros(1_000_000 / u64::from(target_fps));
        next = next_encode_slot(next, Instant::now(), interval);
        let mut force = want_key.swap(false, Ordering::Relaxed);
        if refresh {
            encoder.set_bitrate(framepipe::still_boost_bitrate(base_bitrate, refresh_boost));
        } else if texture.is_some() {
            // A keyframe's budget scales with the P frame's; keep it at the target rate's.
            encoder.set_bitrate(if force { base_bitrate } else { frame_bitrate });
        }
        // Loss recovery. A gradual intra-refresh wave is far cheaper than the
        // IDR a loss forces (E84 bench: HEVC recovers a single lost frame in
        // 9 KB by invalidation or spreads an intra wave over N frames at about
        // zero extra bytes for N >= 16, against a 182 KB mid-stream IDR that also
        // craters quality under the one-frame VBV). The wave stays behind
        // FRAME_DESKTOP_RECOVERY_FRAMES. Unset, the next picture is still the
        // size-capped IDR and nothing is signalled, so an older client is
        // unchanged. Set, the host arms the client with cmd=recovery and marks
        // the recovery picture; a client that understands the notice keeps
        // decoding instead of asking for an IDR. A connect, resolution change
        // or broken decoder still forces a full IDR through want_key above.
        // One recovery at a time: a loss burst was turning every frame into an
        // IDR and the link never caught up.
        let recovery = state::WANT_RECOVERY.swap(false, Ordering::Relaxed);
        let mut capped_recovery = false;
        if recovery && !force && last_recovery.elapsed() >= Duration::from_millis(250) {
            last_recovery = Instant::now();
            match crate::devknob::dev_knob("FRAME_DESKTOP_RECOVERY_FRAMES") {
                Some(frames) if frames > 0 => {
                    encoder.request_recovery(frames);
                    devlog::action(format!("loss recovery via intra-refresh wave {frames} frames"));
                }
                _ => {
                    force = true;
                    if state::LTR_SUPPORTED.load(Ordering::Relaxed) {
                        devlog::action("recovery frame via long-term reference support");
                    } else {
                        capped_recovery = true;
                        encoder.set_bitrate(state::BITRATE_BPS.load(Ordering::Relaxed) / 2);
                        devlog::action("recovery frame via size-capped IDR (no LTR)");
                    }
                }
            }
        }
        // The cursor is NOT drawn into the video: the client renders it
        // locally from the shape + position stream above, so it stays
        // sharp, leaves no compression trail, and tracks at link rate.
        // The next frame is converted while the previous one encodes. Media
        // Foundation takes one frame at a time; NVENC queues a second.
        if let Some(texture) = &texture {
            let prepared = encoder.prepare(texture);
            capture.release();
            if let Err(err) = prepared {
                reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
                continue;
            }
        }
        if encoder.busy() {
            let waited = Instant::now();
            match encoder.collect(true) {
                Ok(Some(encoded)) => delivery.send(encoded, &mut tally),
                Ok(None) => {}
                Err(err) => {
                    reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
                    continue;
                }
            }
            tally.note_wait(waited.elapsed());
            if std::mem::take(&mut delivery.sharp) {
                refresh_left = 0;
            }
        }
        if texture.is_none() {
            // A repeat has no new capture; time it from now.
            encoder.restamp();
        }
        if let Err(err) = encoder.submit(force) {
            reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
            continue;
        }
        tally.encoded += 1;
        if texture.is_some() {
            refresh_left = refresh_total;
            last_real = Some(Instant::now());
        } else if warm {
            tally.warm += 1;
        } else if refresh {
            refresh_left = refresh_left.saturating_sub(1);
            tally.refresh += 1;
        }
        if capped_recovery {
            // Restore on the next loop iteration through the normal poll.
            encoder.bitrate = 0;
        }
        last_encode = Some(Instant::now());
        if repeat {
            devlog::action("idle desktop encoded again for a keyframe request");
        }
    }
    Ok(())
}

fn push(lines: &Mutex<Vec<String>>, line: String) {
    let mut guard = lines.lock().unwrap();
    let key = line.split_whitespace().next().unwrap_or("").to_string();
    guard.retain(|item| item.split_whitespace().next() != Some(key.as_str()));
    guard.push(line);
}

fn window_loop(app: &App, scene_mode: bool) -> i32 {
    unsafe {
        let class_name = widestring("FrameDesktopHost");
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let icon = hostui::load_icon(instance.into(), 0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            hbrBackground: hostui::background_brush(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let boxed = Box::new(AppState {
            stop: app.stop.clone(),
            lines: app.lines.clone(),
            want_key: app.want_key.clone(),
            hub: app.hub.clone(),
            quitting: AtomicBool::new(false),
        });
        let tray_start = std::env::args().any(|arg| arg == "--tray");
        let style = if tray_start {
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN
        } else {
            WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN
        };
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(widestring("Frame Desktop").as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            760,
            420,
            None,
            None,
            Some(instance.into()),
            Some(Box::into_raw(boxed) as *const _),
        );
        let Ok(hwnd) = hwnd else {
            devlog::error("window create failed");
            return 1;
        };
        devlog::action("window up");
        state::WINDOW_OPEN.store(!tray_start, Ordering::Relaxed);
        UI_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        hostui::install(hwnd, scene_mode, &app.hub);
        tray_add(hwnd);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey(
            Some(hwnd),
            HOTKEY_MONITOR,
            windows::Win32::UI::Input::KeyboardAndMouse::MOD_CONTROL | windows::Win32::UI::Input::KeyboardAndMouse::MOD_ALT,
            0x4D,
        );
        SetTimer(Some(hwnd), 1, 200, None);
        if should_close_window(&app.stop, state::APP_EXIT.load(Ordering::SeqCst)) {
            devlog::action("window closing");
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            return 0;
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        message.wParam.0 as i32
    }
}

struct AppState {
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    want_key: Arc<AtomicBool>,
    hub: Arc<control::ControlHub>,
    quitting: AtomicBool,
}

const TRAY_MSG: u32 = WM_APP + 7;
const SHUTDOWN_MSG: u32 = WM_APP + 8;
static UI_HWND: AtomicIsize = AtomicIsize::new(0);

fn should_close_window(stop: &AtomicBool, exit_code: u8) -> bool {
    stop.load(Ordering::Relaxed) || next_process(exit_code) != NextProcess::Stay
}

pub(crate) fn signal_window_shutdown() {
    let raw = UI_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), SHUTDOWN_MSG, WPARAM(0), LPARAM(0));
        }
    }
}
const HOTKEY_MONITOR: i32 = 1;
const ID_TRAY_SHOW: usize = 101;
const ID_TRAY_MONITOR: usize = 102;
const ID_TRAY_STEAMVR: usize = 103;
const ID_TRAY_STARTUP: usize = 105;
const ID_TRAY_QUIT: usize = 106;

fn tray_data(hwnd: HWND, tip: &str) -> windows::Win32::UI::Shell::NOTIFYICONDATAW {
    let mut data = windows::Win32::UI::Shell::NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<windows::Win32::UI::Shell::NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: windows::Win32::UI::Shell::NIF_MESSAGE | windows::Win32::UI::Shell::NIF_ICON | windows::Win32::UI::Shell::NIF_TIP,
        uCallbackMessage: TRAY_MSG,
        ..Default::default()
    };
    let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let icon = hostui::load_icon(instance.into(), 16);
    if !icon.0.is_null() {
        data.hIcon = icon;
    }
    for (slot, ch) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = ch;
    }
    data
}

fn tray_add(hwnd: HWND) {
    unsafe {
        let mut data = tray_data(hwnd, "Frame Desktop");
        let _ = windows::Win32::UI::Shell::Shell_NotifyIconW(windows::Win32::UI::Shell::NIM_ADD, &mut data);
    }
    devlog::action("tray icon added");
}

fn app_status() -> String {
    if state::SCENE_ACTIVE.load(Ordering::Relaxed) {
        let fps = state::SCENE_FPS.load(Ordering::Relaxed);
        if state::SHOW_FPS.load(Ordering::Relaxed) && fps > 0 {
            format!("Frame Desktop, {fps} fps")
        } else {
            "Frame Desktop".to_string()
        }
    } else if state::CLIENT_CONNECTED.load(Ordering::Relaxed) {
        let mbps = state::BITRATE_BPS.load(Ordering::Relaxed) / 1_000_000;
        format!("Frame Desktop, streaming, {mbps} Mbit/s")
    } else if state::OVERLAY_MODE.load(Ordering::Relaxed) {
        "Frame Desktop, dashboard".to_string()
    } else {
        "Frame Desktop".to_string()
    }
}

static TRAY_TIP: Mutex<String> = Mutex::new(String::new());

/// The window timer calls this 5 times a second; the shell only hears about
/// a tooltip that changed.
fn tray_update(hwnd: HWND) {
    let tip = app_status();
    {
        let mut shown = TRAY_TIP.lock().unwrap_or_else(|poison| poison.into_inner());
        if *shown == tip {
            return;
        }
        shown.clone_from(&tip);
    }
    unsafe {
        let mut data = tray_data(hwnd, &tip);
        data.uFlags = windows::Win32::UI::Shell::NIF_TIP;
        let _ = windows::Win32::UI::Shell::Shell_NotifyIconW(windows::Win32::UI::Shell::NIM_MODIFY, &mut data);
    }
}

static TRAY_MENU_OPEN: AtomicBool = AtomicBool::new(false);

fn show_settings_window(hwnd: HWND) {
    state::WINDOW_OPEN.store(true, Ordering::Relaxed);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
    hostui::repaint(hwnd);
}

/// Native menu. The owner is hidden after close, and a custom popup cannot
/// take capture from a window the shell will not foreground.
fn show_tray_menu(hwnd: HWND) {
    if TRAY_MENU_OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let status = app_status();
    let startup = if hostui::startup::enabled() {
        "Start with Windows: on"
    } else {
        "Start with Windows"
    };
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        if !menu.0.is_null() {
            append_tray(menu, MF_STRING | MF_GRAYED, 0, &status);
            append_tray(menu, MF_SEPARATOR, 0, "");
            append_tray(menu, MF_STRING, ID_TRAY_SHOW, "Show window");
            append_tray(menu, MF_STRING, ID_TRAY_MONITOR, "Cycle monitor");
            append_tray(menu, MF_STRING, ID_TRAY_STEAMVR, "Launch SteamVR");
            append_tray(menu, MF_STRING, ID_TRAY_STARTUP, &startup);
            append_tray(menu, MF_SEPARATOR, 0, "");
            append_tray(menu, MF_STRING, ID_TRAY_QUIT, "Quit");
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }
    TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
}

fn append_tray(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, label: &str) {
    let wide = widestring(label);
    unsafe {
        let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
    }
}

fn tray_remove(hwnd: HWND) {
    unsafe {
        let mut data = tray_data(hwnd, "");
        let _ = windows::Win32::UI::Shell::Shell_NotifyIconW(windows::Win32::UI::Shell::NIM_DELETE, &mut data);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            let code = state::APP_EXIT.load(Ordering::SeqCst);
            let stopped = user_state(hwnd).is_some_and(|state| state.stop.load(Ordering::Relaxed));
            if stopped || next_process(code) != NextProcess::Stay {
                if let Some(state) = user_state(hwnd) {
                    state.quitting.store(true, Ordering::Relaxed);
                    state.stop.store(true, Ordering::Relaxed);
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if let Some(state) = user_state(hwnd) {
                hostui::refresh(hwnd, &state.hub);
            }
            tray_update(hwnd);
            LRESULT(0)
        }
        SHUTDOWN_MSG => {
            if let Some(state) = user_state(hwnd) {
                state.quitting.store(true, Ordering::Relaxed);
                state.stop.store(true, Ordering::Relaxed);
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => hostui::control_color(wparam, lparam),
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_MONITOR {
                let count = capture::enumerate_monitors().len().max(1);
                let next = (state::MONITOR_INDEX.load(Ordering::Relaxed) + 1) % count;
                state::MONITOR_INDEX.store(next, Ordering::Relaxed);
                if let Some(state) = user_state(hwnd) {
                    state.want_key.store(true, Ordering::Relaxed);
                }
                devlog::action(format!("hotkey monitor cycle to {next}"));
            }
            LRESULT(0)
        }
        TRAY_MSG => {
            let event = lparam.0 as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                show_settings_window(hwnd);
            } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_SHOWWINDOW => {
            state::WINDOW_OPEN.store(wparam.0 != 0, Ordering::Relaxed);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xffff;
            let notify = (wparam.0 >> 16) & 0xffff;
            if notify == BN_CLICKED as usize
                && (id == hostui::ID_MODE_SCENE as usize || id == hostui::ID_MODE_STREAM as usize)
            {
                request_mode_switch(hwnd, id == hostui::ID_MODE_SCENE as usize);
                return LRESULT(0);
            }
            if notify == BN_CLICKED as usize && id == hostui::ID_HEADSET_APP as usize {
                if let Some(state) = user_state(hwnd) {
                    hostui::open_headset_app(hwnd, &state.hub);
                }
                return LRESULT(0);
            }
            if hostui::handles(id) {
                if let Some(state) = user_state(hwnd) {
                    hostui::on_command(hwnd, id, notify, &state.hub);
                    hostui::refresh(hwnd, &state.hub);
                }
                return LRESULT(0);
            }
            match id {
                ID_TRAY_SHOW => show_settings_window(hwnd),
                ID_TRAY_MONITOR => {
                    let count = capture::enumerate_monitors().len().max(1);
                    let next = (state::MONITOR_INDEX.load(Ordering::Relaxed) + 1) % count;
                    state::MONITOR_INDEX.store(next, Ordering::Relaxed);
                    if let Some(state) = user_state(hwnd) {
                        state.want_key.store(true, Ordering::Relaxed);
                    }
                    devlog::action(format!("tray monitor cycle to {next}"));
                }
                ID_TRAY_STEAMVR => {
                    if let Some(state) = user_state(hwnd) {
                        let accepted = {
                            let mut machine = state.hub.vr.lock().unwrap();
                            machine.request_launch(0, Instant::now())
                        };
                        let launched = if accepted {
                            if hostsys::launch_steamvr() {
                                true
                            } else {
                                state.hub.vr.lock().unwrap().on_launch_failed();
                                false
                            }
                        } else {
                            false
                        };
                        if launched || hostsys::steamvr_session_live() {
                            request_mode_switch(hwnd, true);
                        }
                    }
                }
                ID_TRAY_STARTUP => {
                    if let Some(state) = user_state(hwnd) {
                        hostui::startup::toggle(hwnd, &state.hub);
                    }
                }
                ID_TRAY_QUIT => {
                    state::APP_EXIT.store(state::EXIT_QUIT, Ordering::SeqCst);
                    if let Some(state) = user_state(hwnd) {
                        state.quitting.store(true, Ordering::Relaxed);
                        state.stop.store(true, Ordering::Relaxed);
                    }
                    hostsys::keep_awake(false);
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let _ = FillRect(dc, &paint.rcPaint, GetSysColorBrush(COLOR_BTNFACE));
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_CLOSE => {
            // Closing the window hides it to the tray (W1); Quit stops the host.
            let quitting = user_state(hwnd).is_some_and(|state| state.quitting.load(Ordering::Relaxed));
            if quitting {
                let _ = DestroyWindow(hwnd);
            } else {
                devlog::action("window hidden to tray");
                state::WINDOW_OPEN.store(false, Ordering::Relaxed);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            UI_HWND.store(0, Ordering::SeqCst);
            tray_remove(hwnd);
            let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !raw.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(raw));
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn request_mode_switch(hwnd: HWND, want_scene: bool) {
    if !state::resume_after_standalone(state::scene_resume_armed(), !want_scene) {
        state::clear_scene_resume();
    }
    let Some(model) = hostui::model_snapshot() else {
        return;
    };
    if !model.overlay && model.scene == want_scene {
        return;
    }
    state::APP_EXIT.store(
        if want_scene { state::EXIT_TO_SCENE } else { state::EXIT_TO_STREAM },
        Ordering::SeqCst,
    );
    devlog::action(if want_scene { "switch to SteamVR" } else { "switch to standalone" });
    if let Some(state) = user_state(hwnd) {
        state.quitting.store(true, Ordering::Relaxed);
        state.stop.store(true, Ordering::Relaxed);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn user_state(hwnd: HWND) -> Option<&'static AppState> {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const AppState;
    if raw.is_null() {
        None
    } else {
        Some(unsafe { &*raw })
    }
}

fn widestring(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

trait EncoderName {
    fn name(&self) -> &str;
}

impl EncoderName for Encoder {
    fn name(&self) -> &str {
        &self.name
    }
}

/// The encode slot after one that was just taken. A late encode does not
/// schedule a burst of catch-up frames; an on-time encode keeps the grid.
fn next_encode_slot(slot: std::time::Instant, now: std::time::Instant, interval: std::time::Duration) -> std::time::Instant {
    let upcoming = slot + interval;
    if upcoming <= now { now } else { upcoming }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{choose_launch, next_encode_slot, next_process, secret_source, NextProcess, SecretSource};

    #[test]
    fn encode_slots_stay_on_the_refresh_grid() {
        let start = Instant::now();
        let interval = Duration::from_millis(7);
        let on_time = next_encode_slot(start, start + Duration::from_millis(1), interval);
        assert_eq!(on_time, start + interval);
        let late = next_encode_slot(start, start + Duration::from_millis(20), interval);
        assert_eq!(late, start + Duration::from_millis(20));
    }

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
        assert_eq!(next_process(crate::state::EXIT_STEAMVR_CLOSED), NextProcess::Stream);
        assert_eq!(next_process(crate::state::EXIT_YIELD_TO_GAME), NextProcess::Stream);
    }

    #[test]
    fn a_144_panel_reporting_143_stays_on_144() {
        let none: &[u32] = &[];
        assert_eq!(super::headset_hz_from_millihz(143_000, none), Some(144));
        assert_eq!(super::headset_hz_from_millihz(144_000, none), Some(144));
        assert_eq!(super::headset_hz_from_millihz(90_000, none), Some(90));
        assert_eq!(super::headset_hz_from_millihz(100_000, none), Some(100));
        let (hz, _, _) = super::next_headset_hz(0, 144_000, 0, 0, none);
        assert_eq!(hz, 144);
        let (hz, pending_hz, pending) = super::next_headset_hz(144, 47_000, 0, 0, none);
        assert_eq!((hz, pending_hz, pending), (144, 0, 0));
        let (hz, pending_hz, pending) = super::next_headset_hz(144, 143_000, 0, 0, none);
        assert_eq!((hz, pending_hz, pending), (144, 0, 0));
        let (hz, _, _) = super::next_headset_hz(72, 144_000, 0, 0, none);
        assert_eq!(hz, 144);
        let mut pending_hz = 0;
        let mut pending = 0;
        let mut hz = 144;
        for _ in 0..19 {
            let next = super::next_headset_hz(hz, 72_000, pending_hz, pending, none);
            hz = next.0;
            pending_hz = next.1;
            pending = next.2;
            assert_eq!(hz, 144);
        }
        let (hz, _, _) = super::next_headset_hz(hz, 72_000, pending_hz, pending, none);
        assert_eq!(hz, 72);
    }

    #[test]
    fn faster_and_off_list_panels_are_followed() {
        let none: &[u32] = &[];
        assert_eq!(super::headset_hz_from_millihz(165_000, none), Some(165));
        assert_eq!(super::headset_hz_from_millihz(239_760, none), Some(240));
        assert_eq!(super::headset_hz_from_millihz(360_000, none), Some(360));
        assert_eq!(super::next_headset_hz(0, 240_000, 0, 0, none).0, 240);
        assert_eq!(super::next_headset_hz(144, 165_000, 0, 0, none).0, 165, "a higher rate applies at once");
        // A rate no common panel runs, offered by this headset's runtime.
        let offered = [72_000, 93_000, 165_000];
        assert_eq!(super::headset_hz_from_millihz(93_000, none), None);
        assert_eq!(super::headset_hz_from_millihz(92_700, &offered), Some(93));
        assert_eq!(super::next_headset_hz(0, 93_000, 0, 0, &offered).0, 93);
        assert_eq!(super::headset_hz_from_millihz(164_100, &offered), Some(165));
        assert_eq!(super::headset_hz_from_millihz(120_000, &offered), None, "not a rate this headset offers");
        assert_eq!(super::next_headset_hz(165, 120_000, 0, 0, &offered), (165, 0, 0));
    }

    #[test]
    fn a_paired_headset_keeps_its_secret_and_unpaired_must_pair() {
        assert_eq!(secret_source(true), SecretSource::Trusted);
        // No built-in key: an unpaired host always falls through to pairing.
        assert_eq!(secret_source(false), SecretSource::Pairing);
    }

    #[test]
    fn ui_window_closes_on_stop_or_exit_code() {
        let running = std::sync::atomic::AtomicBool::new(false);
        let stopped = std::sync::atomic::AtomicBool::new(true);
        assert!(!super::should_close_window(&running, crate::state::EXIT_NONE));
        assert!(super::should_close_window(&stopped, crate::state::EXIT_NONE));
        assert!(super::should_close_window(&running, crate::state::EXIT_QUIT));
        assert!(super::should_close_window(&running, crate::state::EXIT_TO_STREAM));
        assert!(super::should_close_window(&running, crate::state::EXIT_TO_SCENE));
        assert!(super::should_close_window(&running, crate::state::EXIT_STEAMVR_CLOSED));
        assert!(super::should_close_window(&running, crate::state::EXIT_YIELD_TO_GAME));
    }
}
