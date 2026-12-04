//! Frame Desktop client. In a `dev` build `--pattern` shows a still test card
//! and does not need the PC; command-line switches live in `args`.
//!
//! Wiring only: transport lives in `clientnet`, placement in `screen`,
//! curvature in `curve`, the menu model in `ui`, settings in `settings`,
//! pointer smoothing in `pointer`, and panel rasterisation in `uipanel`.

#[cfg(target_os = "linux")]
mod clientaudio;
// Headset audio is Linux-only. These files are pure, and the mic level
// tests live in them, so a Windows `cargo test` can still run those tests.
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "miccapture.rs"]
mod miccapture;
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "miceq.rs"]
mod miceq;
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "sinkfollow.rs"]
mod sinkfollow;
#[cfg(target_os = "linux")]
mod clientnet;
mod curve;
mod cursoroverlay;
mod extras;
mod font;
mod framechain;
mod frameseq;
mod gamelook;
#[cfg(target_os = "linux")]
mod gamepass;
#[cfg(target_os = "linux")]
mod gameshader;
mod grab;
mod meshgpu;
mod meshpass;
mod jitter;
#[cfg(target_os = "linux")]
mod pair;
#[allow(dead_code)]
mod rng;
mod pointer;
mod screen;
mod settings;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod streamstats;
mod submit;
mod ui;
#[cfg(target_os = "linux")]
mod uipanel;
mod ux;
mod vrstate;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod autojoin;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod av1soft;
#[cfg(target_os = "linux")]
mod decode;
#[cfg(target_os = "linux")]
mod decode_dav1d;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod decode_dmabuf;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod decodefault;
#[cfg(target_os = "linux")]
mod dmabuf_import;
#[cfg(target_os = "linux")]
mod devlog;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod args;
#[cfg(all(target_os = "linux", feature = "dev"))]
mod decodefile;
#[cfg(all(target_os = "linux", feature = "dev"))]
mod probe10;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod devknob;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod fourcc;
#[cfg(target_os = "linux")]
mod layer;

#[cfg(target_os = "linux")]
use std::sync::atomic::Ordering;
#[cfg(target_os = "linux")]
use std::sync::Arc;

#[cfg(target_os = "linux")]
use crate::clientnet::{Out, Shared};
#[cfg(target_os = "linux")]
use crate::grab::{Controls, Hand, Quat, Vec3};
#[cfg(target_os = "linux")]
use crate::layer::{pose_of, Swap, CURSOR_TEX};
#[cfg(target_os = "linux")]
use crate::settings::ClientSettings;
#[cfg(target_os = "linux")]
use crate::ui::{SettingsRow, UiAction, UiModel};

use std::process::ExitCode;

/// The saved PC is still advertising. Returns the address the beacon is using now.
#[cfg(target_os = "linux")]
fn listed_host(saved: &(String, [u8; 32]), hosts: &[clientnet::HostSight]) -> Option<(String, [u8; 32])> {
    let ip = saved.0.split(':').next().unwrap_or("");
    if ip.is_empty() {
        return None;
    }
    let sight = hosts.iter().find(|sight| sight.addr.split(':').next() == Some(ip))?;
    Some((sight.addr.clone(), saved.1))
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        if let Err(err) = run() {
            eprintln!("Frame Desktop client failed: {err:#}");
            return ExitCode::from(1);
        }
        ExitCode::SUCCESS
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("framedesktop-client is built for the Frame (aarch64 Linux)");
        ExitCode::from(1)
    }
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_lines)]
fn run() -> anyhow::Result<()> {
    use std::net::UdpSocket;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use anyhow::{bail, Context};
    use ash::vk;
    use framedesktop_protocol::{InputState, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};
    use openxr as xr;

    use crate::clientnet::{Out, Shared};
    use crate::grab::{Controls, Hand, Quat, Vec3};
    use crate::layer::{self, placeholder_image, pose_of, test_card, DrawKind, Gpu, Swap, CURSOR_TEX, PLACEHOLDER_H, PLACEHOLDER_W, UI_H, UI_W};
    use crate::settings::ClientSettings;
    use crate::ui::{Hit, UiModel};

    #[cfg(feature = "dev")]
    if let Some(result) = probe10::from_args() {
        return result;
    }
    let args = crate::args::Args::parse();
    if args.help {
        crate::args::print_usage();
        return Ok(());
    }
    if devlog::requested() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/steamos".into());
        let name = if args.decode_file().is_some() { "framedesktop-decode.log" } else { "framedesktop-dev.log" };
        devlog::init(&std::path::Path::new(&home).join(name));
    }
    devlog::action("process start");
    devlog::action(format!("args {}", std::env::args().skip(1).collect::<Vec<_>>().join(" ")));
    #[cfg(feature = "dev")]
    if let Some(path) = args.decode_file() {
        return decodefile::run(path);
    }
    // One-time pairing (W3): derive and store the trusted-host secret, then exit.
    if let Some(code) = args.pair() {
        let host = match args.host() {
            Some(host) => host,
            None => {
                let found = crate::clientnet::discover_host(None);
                if found.is_empty() {
                    bail!("no PC answered; pass --host ip:port");
                }
                found
            }
        };
        return match pair::pair_with_host(&host, code) {
            Some(secret) => {
                pair::store(&host, "", &secret)?;
                eprintln!("paired with {host}");
                Ok(())
            }
            None => bail!("pairing failed"),
        };
    }
    // --dev opens the log and still waits on the PC list. There is no
    // built-in key: every connection uses a stored trusted secret from
    // pairing, or an explicit --key.
    let stored = if args.pattern() {
        None
    } else {
        pair::load_stored()
    };
    let mut host = args.host();
    let key: Option<[u8; 32]> = if args.pattern() {
        None
    } else if host.is_some() {
        if let Some(key) = args.key() {
            Some(key)
        } else if let Some(saved) = stored.as_ref().filter(|saved| pair::same_host(saved, "", host.as_deref().unwrap_or(""))) {
            devlog::action("connect with trusted host");
            Some(saved.secret)
        } else {
            args.key()
        }
    } else if let Some(key) = args.key() {
        Some(key)
    } else {
        None
    };
    let mut picking = !args.pattern() && key.is_none();
    if host.is_none() && args.key().is_some() && !args.pattern() {
        let found = crate::clientnet::discover_host(None);
        if !found.is_empty() {
            host = Some(found);
        }
    }

    let mut settings = ClientSettings::load_default().clamped();
    if let Some(path) = crate::settings::default_settings_path() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if !crate::settings::keeps_saved_curve(&text) {
                devlog::action("picture default is the flat full-resolution quad");
            }
        }
    }
    devlog::action(format!(
        "settings loaded width_deg={} distance={} curve={} preset={}",
        settings.screen_width_deg, settings.distance_m, settings.curve, settings.preset
    ));
    let shared = Arc::new(Shared::new());
    let stop = Arc::new(AtomicBool::new(false));
    let (mut input_tx, _input_rx) = channel::<Out>();
    let mut resume: Option<(String, [u8; 32])> = None;
    let mut last_restart = Instant::now() - Duration::from_secs(5);
    let sights: Arc<std::sync::Mutex<Vec<clientnet::HostSight>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let beacon_stop = Arc::new(AtomicBool::new(false));
    if !args.pattern() {
        let sights = sights.clone();
        let beacon_stop = beacon_stop.clone();
        std::thread::spawn(move || clientnet::watch_beacons(beacon_stop, sights));
    }
    if picking {
        if host.is_none() {
            devlog::action("waiting for a PC");
        } else if let Some(addr) = host.clone() {
            sights.lock().unwrap().push(clientnet::HostSight { id: String::new(), name: addr.clone(), addr });
            devlog::action("waiting for the pairing code");
        }
    } else if !args.pattern() {
        let key = key.expect("key resolved above");
        if let Some(addr) = host.clone() {
            resume = Some((addr.clone(), key));
            input_tx = clientnet::spawn_stream(Some(addr), key, shared.clone(), stop.clone());
        }
    }
    let _ = UdpSocket::bind("0.0.0.0:0");

    let loader = prepare_loader();
    devlog::action(format!("OpenXR runtime path {}", std::env::var("XR_RUNTIME_JSON").unwrap_or_else(|_| "unset".into())));
    devlog::action(format!("OpenXR loader {}", loader.display()));

    let entry = unsafe { xr::Entry::load_from(&loader, &()) }.map_err(|err| {
        devlog::error(format!("OpenXR loader {}: {err}", loader.display()));
        anyhow::anyhow!("OpenXR loader {}: {err}", loader.display())
    })?;
    let available = entry.enumerate_extensions().context("enumerate extensions")?;
    write_extensions(&available);
    let cylinder_ext = available.khr_composition_layer_cylinder;
    devlog::action(format!(
        "cylinder extension {cylinder_ext} (curve uses the cylinder layer when it is listed, otherwise the {}-column mesh)",
        curve::EYE_MESH_SEGMENTS
    ));
    if !available.khr_vulkan_enable2 {
        bail!("the OpenXR runtime does not list XR_KHR_vulkan_enable2");
    }
    let mut enabled = xr::ExtensionSet::default();
    enabled.khr_vulkan_enable2 = true;
    let valve = extension_present(&available, "XR_VALVE_frame_controller_interaction");
    if valve {
        enabled.other.push(b"XR_VALVE_frame_controller_interaction\0".to_vec());
    }
    let refresh_ext = extension_present(&available, "XR_FB_display_refresh_rate");
    if refresh_ext {
        enabled.fb_display_refresh_rate = true;
    }
    if cylinder_ext {
        enabled.khr_composition_layer_cylinder = true;
    }
    devlog::action(format!("refresh-rate extension {refresh_ext}"));
    devlog::action(format!("user-presence extension {}", extension_present(&available, "XR_EXT_user_presence")));
    let xr_instance = entry
        .create_instance(
            &xr::ApplicationInfo {
                application_name: "FrameDesktop",
                application_version: 1,
                engine_name: "FrameDesktop",
                engine_version: 1,
                api_version: xr::Version::new(1, 0, 0),
            },
            &enabled,
            &[],
            &(),
        )
        .map_err(|err| {
            devlog::error(format!("xrCreateInstance failed: {err}"));
            anyhow::anyhow!("xrCreateInstance failed: {err}")
        })?;
    let props = xr_instance.properties().context("runtime properties")?;
    devlog::action(format!("runtime {} {}", props.runtime_name, props.runtime_version));
    let system = xr_instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY).map_err(|err| {
        devlog::error(format!("xrGetSystem HEAD_MOUNTED_DISPLAY failed: {err}"));
        anyhow::anyhow!("xrGetSystem HEAD_MOUNTED_DISPLAY failed: {err}")
    })?;
    let mut max_layer_count: u32 = 16;
    if let Ok(sys_props) = xr_instance.system_properties(system) {
        max_layer_count = sys_props.graphics_properties.max_layer_count;
        devlog::action(format!("system max layer count {max_layer_count}"));
    }
    let blend_modes = xr_instance.enumerate_environment_blend_modes(system, xr::ViewConfigurationType::PRIMARY_STEREO)?;
    for mode in &blend_modes {
        devlog::action(format!("blend mode {mode:?}"));
    }
    let blend = blend_modes.into_iter().next().context("blend mode")?;
    let _requirements = xr_instance.graphics_requirements::<xr::Vulkan>(system)?;

    let mut gpu = Gpu::new(&xr_instance, system)?;
    let info = gpu.session_info();
    let (session, mut frame_wait, mut frame_stream) = match unsafe { xr_instance.create_session::<xr::Vulkan>(system, &info) } {
        Ok(session) => session,
        Err(err) => {
            devlog::error(format!("xrCreateSession failed: {err}"));
            return Err(anyhow::anyhow!("xrCreateSession failed: {err}"));
        }
    };
    devlog::action("session create");
    if refresh_ext {
        if let Ok(rates) = session.enumerate_display_refresh_rates() {
            *shared.refresh_rates.lock().unwrap() = rates.iter().map(|rate| (rate * 1000.0).round() as u32).collect();
            for rate in &rates {
                devlog::action(format!("display refresh rate {rate}"));
            }
            if let Some(rate) = extras::choose_refresh(&rates, f32::MAX) {
                let result = session.request_display_refresh_rate(rate);
                let granted = session.get_display_refresh_rate();
                devlog::action(format!(
                    "display refresh requested {rate} result={} granted={} available={rates:?}",
                    match &result {
                        Ok(()) => "ok".to_string(),
                        Err(err) => err.to_string(),
                    },
                    match granted {
                        Ok(hz) => hz.to_string(),
                        Err(err) => err.to_string(),
                    },
                ));
            }
        }
    }
    let formats = session.enumerate_swapchain_formats().context("swapchain formats")?;
    let listed: Vec<i64> = formats.iter().map(|item| *item as i64).collect();
    for item in &listed {
        devlog::action(format!("swapchain enumerated format {item}"));
    }
    let (format, format_name) = choose_swapchain_format(&listed);
    devlog::action(format!("swapchain format {format_name} ({})", format.as_raw()));
    gpu.init_format(format).context("swapchain format pipelines")?;

    let actions = Actions::bind(&xr_instance, valve)?;
    session.attach_action_sets(&[&actions.set]).context("attach actions")?;
    let aim_space = [
        actions.aim[0].create_space(&session, xr::Path::NULL, xr::Posef::IDENTITY).context("left aim space")?,
        actions.aim[1].create_space(&session, xr::Path::NULL, xr::Posef::IDENTITY).context("right aim space")?,
    ];
    let stage_ty = {
        let spaces = session.enumerate_reference_spaces().context("reference spaces")?;
        if spaces.contains(&xr::ReferenceSpaceType::STAGE) {
            xr::ReferenceSpaceType::STAGE
        } else {
            xr::ReferenceSpaceType::LOCAL
        }
    };
    let stage = session.create_reference_space(stage_ty, xr::Posef::IDENTITY).context("stage space")?;
    devlog::action(format!("reference space {stage_ty:?}"));

    let mut controls = Controls::new(*shared.aspect.lock().unwrap(), false);
    controls.apply_settings(&settings);
    let mut ui = UiModel::new();
    ui.screen.width_deg = settings.screen_width_deg;
    ui.screen.distance = settings.distance_m;
    ui.screen.height = settings.height_offset_m;
    ui.screen.tilt = settings.tilt_deg;
    ui.screen.curve = settings.curve;
    ui.screen.quality = settings.preset as f32;
    ui.screen.sharpen = settings.sharpen;
    ui.screen.gamma = settings.gamma;
    ui.screen.game_look = settings.game_look.index() as f32;
    let look_tuning = gamelook::Look::load_tuning();
    let mut game_look = gamelook::GameLookState::new();
    let mut last_game_poll = Instant::now();
    let mut stats_track = streamstats::Track::default();
    let mut stats_strip = streamstats::Strip::default();
    let mut told_stats = settings.show_stats;
    let mut told_ready = false;
    let mut keyboard_open = settings.keyboard_open;
    let mut kb_input = ux::kbinput::KeyboardInput::default();
    let mut kb_epoch = 0u32;
    let mut prev_keyboard_open = false;
    let mut selected_monitor = 0usize;
    let mut prev_trigger = [false; 2];
    let mut layout_hold: Option<grab::LayoutHold> = None;
    let mut layout_hover: Option<ui::LayoutTool> = None;
    let mut sheet_drag: Option<(ui::SettingsRow, usize)> = None;
    let mut prev_menu = false;
    let mut prev_y = false;
    let mut launch_counter = 0u64;
    let mut y_pressed_at: Option<Instant> = None;
    let mut prev_view_main = false;
    let mut prev_b_menu = false;
    let mut menu_tap = vrstate::DoubleTap::new();
    // A launch with a trusted PC rejoins it as soon as its beacon arrives.
    let mut auto_join = match stored.as_ref() {
        Some(_) if picking && host.is_none() => autojoin::AutoJoin::start(Instant::now()),
        _ => autojoin::AutoJoin::off(),
    };
    let auto_join_ip = stored.as_ref().map(|saved| saved.addr.split(':').next().unwrap_or("").to_string()).unwrap_or_default();
    let mut pick_phase = if auto_join.active() { uipanel::PICKER_AUTO_JOIN } else { 0u8 };
    let mut pick_index = 0usize;
    let mut pick_digits = String::new();
    let mut pick_status = if auto_join.active() { autojoin::status(&auto_join_ip) } else { String::from("Select a PC") };
    let mut picker_logged = String::new();
    let mut prev_pick_stick = 0.0f32;
    let mut prev_pick_triggers = [false; 2];
    let mut picker_input = ux::picker::PickerInput::default();
    let (pair_tx, pair_rx) = channel::<(String, String, Option<[u8; 32]>)>();
    let mut prev_settings_open = false;
    let mut settings_opened_at: Option<Instant> = None;
    let mut prev_stick_click = [false; 2];
    let mut current_yaw = 0.0f32;
    let mut head_pos = Vec3::new(0.0, 1.6, 0.0);
    let mut desk_aim = grab::DesktopAim::new();
    let mut last_ui_render = Instant::now() - Duration::from_secs(1);
    let mut ui_dirty = true;
    let mut ui_stamp: Option<u64> = None;
    let mut chrome_anchor = ux::anchor::ChromeAnchor::default();
    let started = Instant::now();
    let mut last_settings_save = Instant::now();
    let mut hover_haptics = pointer::HoverHaptics::new();
    let mut cursor_canvas: Option<cursoroverlay::CursorCanvas> = None;
    let mut cursor_meta: (u32, u32, i32, i32) = (0, 0, 0, 0);
    let mut cursor_shape_sig: u64 = 0;
    let dot_canvas = dot_image();
    let beam_canvas = beam_image();

    let mut event_storage = xr::EventDataBuffer::new();
    let mut session_running = false;
    let mut session_state = xr::SessionState::UNKNOWN;
    let mut slot = 0usize;
    let mut end_frame_errors = 0u64;
    let mut prev_decoded = 0u64;
    let mut curve_logged = false;
    let mut use_cylinder = cylinder_ext;
    let mut cylinder_failures = 0u32;
    let mut bar_fade = 0.0f32;
    let mut icon_fade = 0.0f32;
    let mut desk_scroll_accum = 0.0f32;
    let mut last_chrome = Instant::now();
    let mut prev_uploaded = 0u64;
    let mut prev_submitted = 0u64;
    let mut last_summary = Instant::now();
    let mut local_submitted = 0u64;
    let mut uploaded = 0u64;
    let mut uploaded_seq = 0u64;
    let mut projection: Option<Swap> = None;
    let mut ui_swap: Option<Swap> = None;
    let mut cursor_swap: Option<Swap> = None;
    let mut dot_swap: Option<Swap> = None;
    let mut ray_swap: Option<Swap> = None;
    let mut desktop_swap: Option<Swap> = None;
    let pattern_rgba = if args.pattern() { Some(test_card(1920, 1080)) } else { None };
    let mut placeholder_rgba = placeholder_image();
    let mut placeholder_fault = crate::decodefault::DECODER_OK;
    let view_type = xr::ViewConfigurationType::PRIMARY_STEREO;

    'main_loop: loop {
        while let Some(event) = xr_instance.poll_event(&mut event_storage).unwrap() {
            use xr::Event::*;
            match event {
                SessionStateChanged(next) => {
                    session_state = next.state();
                    devlog::action(format!("session {:?}", session_state));
                    match session_state {
                        xr::SessionState::READY => {
                            session.begin(view_type).context("begin session")?;
                            session_running = true;
                        }
                        xr::SessionState::STOPPING => {
                            session.end().ok();
                            session_running = false;
                        }
                        xr::SessionState::FOCUSED => {
                            if shared.steamvr_active.swap(false, Ordering::Relaxed) {
                                shared.want_local_keyframe.store(true, Ordering::Relaxed);
                                devlog::action("focus returned, desktop resume requested");
                            }
                        }
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => break 'main_loop,
                        _ => {}
                    }
                }
                InstanceLossPending(_) => break 'main_loop,
                _ => {}
            }
        }
        if !session_running {
            if last_summary.elapsed() >= Duration::from_secs(1) {
                devlog::action(format!(
                    "summary decoded={} uploaded={uploaded} submitted={}",
                    shared.decoded.load(Ordering::Relaxed),
                    local_submitted
                ));
                last_summary = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        let frame_state = frame_wait.wait().context("wait frame")?;
        frame_stream.begin().context("begin frame")?;
        let show = frame_state.should_render
            || matches!(session_state, xr::SessionState::FOCUSED | xr::SessionState::VISIBLE | xr::SessionState::SYNCHRONIZED);
        if !show {
            frame_stream.end(frame_state.predicted_display_time, blend, &[]).ok();
            continue;
        }
        // Headset refresh drives the host frame rate (Q3).
        let period_ns = frame_state.predicted_display_period.as_nanos();
        if period_ns > 0 {
            let millihz = (1_000_000_000_000i64 / period_ns) as usize;
            shared.refresh_millihz.store(millihz, Ordering::Relaxed);
            static LOGGED_HZ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let hz = (millihz + 500) / 1000;
            if LOGGED_HZ.swap(hz, Ordering::Relaxed) != hz {
                let runtime = if refresh_ext { session.get_display_refresh_rate().ok() } else { None };
                devlog::action(format!("display refresh running {hz} Hz (frame period), runtime rate {runtime:?}"));
            }
        }
        if projection.is_none() {
            let views_cfg = xr_instance.enumerate_view_configuration_views(system, view_type)?;
            if views_cfg.len() < 2 {
                bail!("expected a stereo view configuration");
            }
            let rec_w = views_cfg[0].recommended_image_rect_width.max(1);
            let rec_h = views_cfg[0].recommended_image_rect_height.max(1);
            let want_w = submit::eye_pixels(rec_w, views_cfg[0].max_image_rect_width);
            let want_h = submit::eye_pixels(rec_h, views_cfg[0].max_image_rect_height);
            let swap = match gpu.make_swap(&session, want_w, want_h, 2) {
                Ok(swap) => swap,
                Err(err) if want_w != rec_w || want_h != rec_h => {
                    devlog::error(format!("projection {want_w}x{want_h} rejected ({err}), using {rec_w}x{rec_h}"));
                    gpu.make_swap(&session, rec_w, rec_h, 2)?
                }
                Err(err) => return Err(err),
            };
            devlog::action(format!("swapchain projection {}x{} array=2", swap.width, swap.height));
            projection = Some(swap);
            ui_swap = Some(gpu.make_swap(&session, UI_W, UI_H, 1)?);
            ui_stamp = None;
            devlog::action(format!("swapchain ui {UI_W}x{UI_H} array=1"));
            cursor_swap = Some(gpu.make_swap(&session, CURSOR_TEX, CURSOR_TEX, 1)?);
            dot_swap = Some(gpu.make_swap(&session, CURSOR_TEX, CURSOR_TEX, 1)?);
            ray_swap = Some(gpu.make_swap(&session, CURSOR_TEX, CURSOR_TEX, 1)?);
            devlog::action(format!("swapchain cursor {CURSOR_TEX}x{CURSOR_TEX} array=1"));
        }
        let pixels = shared.latest.lock().unwrap().as_ref().map(|frame| (frame.width, frame.height));
        let hinted = *shared.picture.lock().unwrap();
        // Full stream resolution once known (3440x1440), never a fixed
        // downscale: see submit::desktop_swapchain_size. The flat picture
        // is a composition quad at this size; a curve uses the eye mesh.
        let (desk_w, desk_h) = submit::desktop_swapchain_size(pixels, hinted, args.pattern());
        if desk_h > 0 {
            controls.screen.aspect = desk_w as f32 / desk_h as f32;
        }

        let dt = (frame_state.predicted_display_period.as_nanos() as f32 / 1.0e9).clamp(0.001, 0.05);
        let (_, views) = session.locate_views(view_type, frame_state.predicted_display_time, &stage)?;
        if let Some(view) = views.first() {
            let o = view.pose.orientation;
            let q = Quat { x: o.x, y: o.y, z: o.z, w: o.w };
            let fwd = q.rotate(Vec3::new(0.0, 0.0, -1.0));
            current_yaw = (-fwd.x).atan2(-fwd.z);
            head_pos = if views.len() >= 2 {
                let a = views[0].pose.position;
                let b = views[1].pose.position;
                Vec3::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5, (a.z + b.z) * 0.5)
            } else {
                let p = view.pose.position;
                Vec3::new(p.x, p.y, p.z)
            };
        }
        session.sync_actions(&[(&actions.set).into()]).ok();
        let hands = [
            actions.read(&session, &stage, &aim_space, frame_state.predicted_display_time, 0)?,
            actions.read(&session, &stage, &aim_space, frame_state.predicted_display_time, 1)?,
        ];
        let steamvr_active = shared.steamvr_active.load(Ordering::Relaxed);
        controls.set_tool_busy(layout_hold.is_some());
        let _ = controls.update([&hands[0], &hands[1]], dt, desk_w, desk_h);
        // View edge: recenter in front of the current head yaw (H2).
        let view_now = hands.iter().any(|hand| hand.view);
        if view_now && !prev_view_main {
            if steamvr_active {
                shared.steamvr_active.store(false, Ordering::Relaxed);
                shared.want_local_keyframe.store(true, Ordering::Relaxed);
                devlog::action("desktop resumed from PC VR standby");
            } else {
                controls.recenter(current_yaw);
                controls.apply_settings(&settings);
                layout_hold = None;
            }
        }
        prev_view_main = view_now;

        // ---- UI / pointer interaction (Item C) ----
        // The keyboard and the settings sheet take turns; opening the
        // keyboard places it again under the screen where it is now.
        if ui.settings_open && !prev_settings_open && keyboard_open {
            keyboard_open = false;
        }
        if keyboard_open != prev_keyboard_open {
            if keyboard_open {
                kb_epoch = kb_epoch.wrapping_add(1);
                ui.close_settings();
            } else {
                kb_input.reset();
            }
            prev_keyboard_open = keyboard_open;
            ui_dirty = true;
        }
        // Menu/settings physical sizes from fixed angular sizes at the
        // panel's viewing distance: a compact toolbar at any panel size.
        let chrome_shown = ui.bar_visible()
            || ui.settings_open
            || keyboard_open
            || settings.show_stats
            || bar_fade > 0.04
            || icon_fade > 0.04
            || layout_hold.is_some()
            || sheet_drag.is_some();
        let chrome = chrome_anchor.update(chrome_shown, &controls.screen, controls.relocations.wrapping_add(kb_epoch));
        let view_distance = (chrome.center.x.powi(2) + chrome.center.z.powi(2)).sqrt().clamp(0.4, 10.0);
        let ui_sizes = ux::ui_sizes(view_distance);
        let kb_plane = keyboard_open.then(|| ux::kbplace::place(&chrome, ui_sizes.bar_h, view_distance));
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
                let local = grab::plane_local(&chrome, hand.origin, dir);
                let (lx, ly) = local.map(|(lx, ly, _)| (lx, ly)).unwrap_or((f32::NAN, f32::NAN));
                let panel_w = chrome.width;
                let panel_h = chrome.height();
                let (chrome_right, chrome_up, chrome_normal) = chrome.basis();
                let chrome_point = |lift: f32| {
                    chrome.center.add(chrome_right.scale(lx)).add(chrome_up.scale(ly)).add(chrome_normal.scale(lift))
                };
                if ui::bar_reveal_rect(panel_w, panel_h, ui_sizes).contains(lx, ly) {
                    near_bar = true;
                }
                if ui::icon_reveal_rect(panel_h, ui_sizes).contains(lx, ly) {
                    near_icons = true;
                }
                if !keyboard_open {
                    if let Some(tool) = ui::icon_hit(lx, ly, panel_h, ui_sizes) {
                        icon_hit_now = Some(tool);
                        aim_hand = index;
                        aim_origin = hand.origin;
                        aim_dir = dir;
                        aim_point = Some(chrome_point(0.02));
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
                let hit = ui::hit_test(lx, ly, panel_w, panel_h, ui.settings_open, ui_sizes);
                if hit.is_some() {
                    ui_hit = hit;
                    aim_hand = index;
                    aim_origin = hand.origin;
                    aim_dir = dir;
                    aim_point = Some(chrome_point(0.01));
                    break;
                }
                // A key press owns its hand until the trigger lets go.
                if kb_input.capturing(index) {
                    continue;
                }
                if layout_hold.is_none() && sheet_drag.is_none() && !picking {
                    if let Some(sample) = desk_aim.step(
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
                        let dist = (to_hit.x * to_hit.x + to_hit.y * to_hit.y + to_hit.z * to_hit.z).sqrt();
                        aim_dir = if dist > 1e-4 { to_hit.scale(1.0 / dist) } else { dir };
                        aim_point = Some(sample.world_point);
                        break;
                    }
                }
                if (near_bar || near_icons) && local.is_some() {
                    aim_hand = index;
                    aim_origin = hand.origin;
                    aim_dir = dir;
                    aim_point = Some(chrome_point(0.02));
                    break;
                }
            }
        }
        if desk_sample.is_none() {
            desk_aim.clear();
        }
        if let Some(hold) = layout_hold {
            if !hands[hold.hand].trigger || !hands[hold.hand].active {
                layout_hold = None;
                devlog::action("layout tool release");
            }
        }
        if let Some((_, hand)) = sheet_drag {
            if !hands[hand].trigger {
                sheet_drag = None;
            }
        }
        // A captured tool or slider ignores whatever the laser is over now:
        // the drag stays on the control the trigger went down on, and the
        // menu holds its own pose while the screen moves.
        let mut scrolled_desktop = false;
        if let Some(hold) = layout_hold {
            let hand = hands[hold.hand];
            hold.step(&mut controls, hand.origin, hand.dir);
            aim_origin = hand.origin;
            aim_dir = hand.dir;
            if let Some((lx, ly, _)) = grab::plane_local(&chrome, hand.origin, hand.dir) {
                let (right, up, normal) = chrome.basis();
                aim_point = Some(chrome.center.add(right.scale(lx)).add(up.scale(ly)).add(normal.scale(0.02)));
            }
        } else if let Some((row, hand_index)) = sheet_drag {
            let hand = hands[hand_index];
            aim_origin = hand.origin;
            aim_dir = hand.dir;
            if let Some((lx, ly, _)) = grab::plane_local(&chrome, hand.origin, hand.dir) {
                let rect = ui::settings_rect(chrome.width, chrome.height(), ui_sizes);
                let frac = ((lx - rect.min_x) / rect.width().max(0.001)).clamp(0.0, 1.0);
                let hit = Hit::Settings {
                    index: row.sheet_index().unwrap_or(0),
                    row,
                    slider_pos: Some(ui::drag_position(row, frac)),
                };
                let (right, up, normal) = chrome.basis();
                aim_point = Some(chrome.center.add(right.scale(lx)).add(up.scale(ly)).add(normal.scale(0.02)));
                let action = ui.apply_slider_hit(hit);
                apply_ui_action(
                    action,
                    &mut settings,
                    &mut ui,
                    &mut keyboard_open,
                    &mut controls,
                    current_yaw,
                    &input_tx,
                    &shared,
                    &mut ui_dirty,
                    &mut launch_counter,
                );
            }
        } else {
            if layout_hover != icon_hit_now {
                layout_hover = icon_hit_now;
                ui_dirty = true;
            }
            let hand_aim = hands[aim_hand];
            let trigger_edge = hand_aim.trigger && !prev_trigger[aim_hand];
            let stick_click_edge = hand_aim.stick_click && !prev_stick_click[aim_hand];
            if let Some(tool) = icon_hit_now.filter(|_| trigger_edge) {
                if tool == ui::LayoutTool::Reset {
                    controls.reset_location();
                    devlog::action("layout tool Reset");
                } else if !controls.screen_moving() {
                    layout_hold = Some(grab::LayoutHold::begin(tool, aim_hand, hand_aim.origin, hand_aim.dir, &controls));
                    devlog::action(format!("layout tool {}", tool.label()));
                }
                actions.tick(&session, aim_hand);
                ui_dirty = true;
            } else if kb_aim {
                // Keys are handled per hand by `kb_input` below.
                ui.hover_hit(None);
                if ui.pressed {
                    ui.pressed = false;
                    ui_dirty = true;
                }
            } else if ui_hit.is_some() {
                let changed = ui.hover_hit(ui_hit);
                let pressed = hand_aim.trigger && ui.hovered.is_some();
                if ui.pressed != pressed {
                    ui.pressed = pressed;
                    ui_dirty = true;
                }
                let hover_index = ui_hit.map(|hit| aim_hand * 1000 + hit.index() + if ui.settings_open { 500 } else { 0 });
                if changed && hover_haptics.update(hover_index) == pointer::HapticDecision::Tick {
                    actions.tick(&session, aim_hand);
                }
                if trigger_edge {
                    actions.tick(&session, aim_hand);
                    if let Some(hit) = ui_hit {
                        if let Hit::Settings { row, slider_pos, .. } = hit {
                            if row.is_slider() && slider_pos.is_some() {
                                sheet_drag = Some((row, aim_hand));
                                let action = ui.apply_slider_hit(hit);
                                apply_ui_action(action, &mut settings, &mut ui, &mut keyboard_open, &mut controls, current_yaw, &input_tx, &shared, &mut ui_dirty, &mut launch_counter);
                            } else {
                                ui.hover_hit(Some(hit));
                                let action = ui.activate();
                                apply_ui_action(action, &mut settings, &mut ui, &mut keyboard_open, &mut controls, current_yaw, &input_tx, &shared, &mut ui_dirty, &mut launch_counter);
                            }
                        } else if let Hit::Bar { index, .. } = hit {
                            ui.hover_hit(Some(hit));
                            let action = ui.activate_bar_item(index);
                            apply_ui_action(action, &mut settings, &mut ui, &mut keyboard_open, &mut controls, current_yaw, &input_tx, &shared, &mut ui_dirty, &mut launch_counter);
                        }
                    }
                }
                if ui.settings_open && hand_aim.stick_x.abs() > 0.3 {
                    let action = ui.adjust(hand_aim.stick_x * dt * 2.0);
                    apply_ui_action(action, &mut settings, &mut ui, &mut keyboard_open, &mut controls, current_yaw, &input_tx, &shared, &mut ui_dirty, &mut launch_counter);
                }
                if ui.settings_open && stick_click_edge {
                    let monitors = shared.monitors.lock().unwrap();
                    if !monitors.is_empty() {
                        selected_monitor = (selected_monitor + 1) % monitors.len();
                        let _ = input_tx.send(Out::Control(format!("cmd=set_monitor;index={selected_monitor}")));
                        devlog::action(format!("monitor cycle to {selected_monitor}"));
                        ui_dirty = true;
                    }
                }
            } else {
                ui.hover_hit(None);
                if ui.pressed {
                    ui.pressed = false;
                    ui_dirty = true;
                }
                if !args.pattern() && !steamvr_active && !picking {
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
                            && !keyboard_open
                            && !controls.screen_moving()
                            && !hands[0].grip
                            && !hands[1].grip;
                        let wheel_v = framedesktop_protocol::scroll::step(
                            &mut desk_scroll_accum,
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
            desk_scroll_accum = 0.0;
        }
        if keyboard_open {
            let targets = [kb_hits[0].map(|hit| hit.0), kb_hits[1].map(|hit| hit.0)];
            let hover_code = targets[aim_hand].map(|target| match target {
                ux::kblayout::Target::Key { row, col } => 3000 + aim_hand * 1000 + row * 32 + col,
                ux::kblayout::Target::Close => 3999 + aim_hand * 1000,
            });
            if targets[aim_hand] != kb_input.hover[aim_hand]
                && hover_code.is_some()
                && hover_haptics.update(hover_code) == pointer::HapticDecision::Tick
            {
                actions.tick(&session, aim_hand);
            }
            let triggers = [hands[0].trigger, hands[1].trigger];
            for event in kb_input.update(targets, triggers, prev_trigger, started.elapsed().as_secs_f32()) {
                match event {
                    ux::kbinput::KbEvent::Send(vks) => send_key_chord(&vks, &input_tx),
                    ux::kbinput::KbEvent::Tick(hand) => actions.tick(&session, hand),
                    ux::kbinput::KbEvent::Close => {
                        keyboard_open = false;
                        ui_dirty = true;
                        devlog::action("keyboard closed from its button");
                    }
                }
            }
        }
        if controls.copy_pose_to_settings(&mut settings) {
            mirror_screen(&mut ui, &settings);
            if sheet_drag.map(|(row, _)| row) != Some(ui::SettingsRow::Codec) {
                ui.screen.codec_index = crate::decode::codec_slider_index(shared.codec.load(Ordering::Relaxed));
            }
            ui_dirty = true;
        }
        if !picking && shared.link.load(Ordering::Relaxed) == 2 {
            let hosts = sights.lock().unwrap().clone();
            let listed = resume.as_ref().and_then(|saved| listed_host(saved, &hosts));
            if let Some((addr, secret)) = listed {
                if last_restart.elapsed() >= Duration::from_secs(2) {
                    last_restart = Instant::now();
                    devlog::action(format!("pc still listed, stream restarting {addr}"));
                    input_tx = clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                }
            } else {
                shared.link.store(0, Ordering::Relaxed);
                picking = true;
                pick_phase = 0;
                pick_digits.clear();
                pick_status = if shared.incompatible.swap(false, Ordering::Relaxed) {
                    "Update Frame Desktop on the PC and headset to match".into()
                } else {
                    "Select a PC".into()
                };
                devlog::action("pc gone, back at the PC list");
            }
        }
        let mut picker_hits: [Option<ux::picker::PickerRayHit>; 2] = [None; 2];
        if picking {
            if let Ok((addr, id, secret)) = pair_rx.try_recv() {
                match secret {
                    Some(secret) => match pair::store(&addr, &id, &secret) {
                        Ok(()) => {
                            resume = Some((addr.clone(), secret));
                            input_tx = clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                            picking = false;
                            picker_input.reset();
                            devlog::action("paired, stream starting");
                        }
                        Err(err) => {
                            pick_status = format!("Could not store the secret: {err}");
                            pick_phase = 1;
                            pick_digits.clear();
                        }
                    },
                    None => {
                        pick_status = "Code was not accepted".into();
                        pick_phase = 1;
                        pick_digits.clear();
                    }
                }
            }
            let hosts = sights.lock().unwrap().clone();
            let summary = hosts.iter().map(|sight| format!("{} {}", sight.name, sight.addr)).collect::<Vec<_>>().join(", ");
            if summary != picker_logged {
                if summary.is_empty() {
                    devlog::action("picker list empty");
                } else {
                    devlog::action(format!("picker list {summary}"));
                }
                picker_logged = summary;
            }
            if hosts.is_empty() {
                pick_index = 0;
            } else if pick_index >= hosts.len() {
                pick_index = hosts.len() - 1;
            }
            let stick = hands[1].stick_y;
            let stick_up = stick > 0.6 && prev_pick_stick <= 0.6;
            let stick_down = stick < -0.6 && prev_pick_stick >= -0.6;
            prev_pick_stick = stick;
            let triggers = [hands[0].trigger, hands[1].trigger];
            let was_triggers = prev_pick_triggers;
            prev_pick_triggers = triggers;
            let plane = ux::picker::plane(&controls.screen);
            for (h, hand) in hands.iter().enumerate() {
                if hand.active {
                    picker_hits[h] = ux::picker::ray_hit(&plane, pick_phase, hosts.len(), pick_index, hand.origin, hand.dir);
                }
            }
            let targets = [
                picker_hits[0].and_then(|hit| hit.target),
                picker_hits[1].and_then(|hit| hit.target),
            ];
            for h in 0..2 {
                if targets[h].is_some() && targets[h] != picker_input.hover[h] {
                    actions.tick(&session, h);
                }
            }
            let events = picker_input.update(targets, triggers, was_triggers);
            if auto_join.active() {
                let found = stored
                    .as_ref()
                    .and_then(|saved| autojoin::target(&saved.id, &saved.addr, hosts.iter().map(|sight| (sight.id.as_str(), sight.addr.as_str()))));
                let answered = shared.link.load(Ordering::Relaxed) == 1;
                match auto_join.poll(Instant::now(), found, answered) {
                    autojoin::Step::Join(index) => {
                        let sight = &hosts[index];
                        let secret = stored.as_ref().expect("auto-join needs a trusted PC").secret;
                        let name = if sight.name.is_empty() { sight.addr.as_str() } else { sight.name.as_str() };
                        pick_status = autojoin::status(name);
                        resume = Some((sight.addr.clone(), secret));
                        last_restart = Instant::now();
                        input_tx = clientnet::spawn_stream(Some(sight.addr.clone()), secret, shared.clone(), stop.clone());
                        devlog::action(format!("auto-join {} {}", sight.name, sight.addr));
                    }
                    autojoin::Step::Done => {
                        picking = false;
                        pick_phase = 0;
                        picker_input.reset();
                        devlog::action(format!("auto-join done answered={answered}"));
                    }
                    autojoin::Step::GiveUp => {
                        pick_phase = 0;
                        devlog::action("auto-join: trusted PC not seen, showing the list");
                    }
                    autojoin::Step::Idle | autojoin::Step::Waiting | autojoin::Step::Connecting => {}
                }
            } else if pick_phase == 0 {
                let rejoining = resume.as_ref().and_then(|saved| listed_host(saved, &hosts)).filter(|_| last_restart.elapsed() >= Duration::from_secs(2));
                if let Some((addr, secret)) = rejoining {
                    last_restart = Instant::now();
                    if session_state == xr::SessionState::FOCUSED && shared.steamvr_active.swap(false, Ordering::Relaxed) {
                        shared.want_local_keyframe.store(true, Ordering::Relaxed);
                        devlog::action("pc returned while focused, desktop resume requested");
                    }
                    devlog::action(format!("pc returned, stream restarting {addr}"));
                    input_tx = clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                    picking = false;
                    picker_input.reset();
                } else {
                    pick_status = if hosts.is_empty() { "Waiting for a PC".into() } else { "Select a PC".into() };
                    if stick_up {
                        pick_index = pick_index.saturating_sub(1);
                    }
                    if stick_down && !hosts.is_empty() {
                        pick_index = (pick_index + 1).min(hosts.len() - 1);
                    }
                    let mut chosen: Option<usize> = None;
                    for event in events {
                        match event {
                            ux::picker::PickerEvent::Tick(hand) => actions.tick(&session, hand),
                            ux::picker::PickerEvent::SelectHost(index) => chosen = Some(index),
                            _ => {}
                        }
                    }
                    // Stick-only fallback when right hand is not pointing at a row.
                    if chosen.is_none() && targets[1].is_none() && triggers[1] && !was_triggers[1] && !hosts.is_empty() {
                        actions.tick(&session, 1);
                        chosen = Some(pick_index);
                    }
                    if let Some(index) = chosen {
                        if let Some(sight) = hosts.get(index) {
                            pick_index = index;
                            devlog::action(format!("picker select {} {}", sight.name, sight.addr));
                            if let Some(saved) = stored.as_ref().filter(|saved| pair::same_host(saved, &sight.id, &sight.addr)) {
                                let secret = saved.secret;
                                let addr = sight.addr.clone();
                                resume = Some((addr.clone(), secret));
                                input_tx = clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                                picking = false;
                                picker_input.reset();
                                devlog::action("trusted host selected");
                            } else {
                                pick_phase = 1;
                                pick_digits.clear();
                                pick_status = "Enter the code on the PC".into();
                            }
                        }
                    }
                }
            } else if pick_phase == 1 {
                for event in events {
                    match event {
                        ux::picker::PickerEvent::Tick(hand) => actions.tick(&session, hand),
                        ux::picker::PickerEvent::Digit(d) => {
                            if pick_digits.len() < ux::picker::CODE_DIGITS {
                                pick_digits.push(char::from(b'0' + d));
                                if pick_digits.len() == ux::picker::CODE_DIGITS {
                                    if let Some(sight) = hosts.get(pick_index) {
                                        let addr = sight.addr.clone();
                                        let id = sight.id.clone();
                                        let code = pick_digits.clone();
                                        let tx = pair_tx.clone();
                                        pick_phase = 2;
                                        pick_status = "Connecting".into();
                                        std::thread::spawn(move || {
                                            let secret = pair::pair_with_host(&addr, &code);
                                            let _ = tx.send((addr, id, secret));
                                        });
                                    }
                                }
                            }
                        }
                        ux::picker::PickerEvent::Backspace => {
                            pick_digits.pop();
                        }
                        ux::picker::PickerEvent::Back => {
                            pick_phase = 0;
                            pick_digits.clear();
                            pick_status = if hosts.is_empty() { "Waiting for a PC".into() } else { "Select a PC".into() };
                        }
                        ux::picker::PickerEvent::SelectHost(_) => {}
                    }
                }
            }
        }
        // Menu toggle: one press shows or hides the sheet. A second press
        // of the right Menu button within 350 ms asks the PC to leave
        // SteamVR. The system button never reaches applications.
        // Two physical sources toggle it, whichever the runtime
        // delivers: the right controller's menu button
        // (/user/hand/right/input/menu/click, suggested below) and the
        // right controller's B button (/user/hand/right/input/b/click),
        // which is a plain app button the runtime always passes
        // through. The Steam/system button is reserved by the runtime
        // and never reaches apps, so it is not (and cannot be) used.
        let menu_now = hands[1].menu;
        let b_now = hands[1].b;
        // Prove press arrival in the log even if nothing else fires:
        // every raw state change of either toggle source is recorded.
        if menu_now != prev_menu || b_now != prev_b_menu {
            devlog::action(format!("menu button state menu={menu_now} b={b_now}"));
        }
        let menu_edge = menu_now && !prev_menu;
        let b_edge = b_now && !prev_b_menu;
        if (menu_edge || b_edge) && auto_join.cancel() {
            pick_phase = 0;
            devlog::action("auto-join cancelled, showing the list");
        } else if picking && pick_phase == 1 && b_edge {
            menu_tap.reset();
            if pick_digits.pop().is_none() {
                pick_phase = 0;
            }
            actions.tick(&session, 1);
        } else if picking && (menu_edge || b_edge) {
            menu_tap.reset();
        } else if menu_edge && menu_tap.on_tap(Instant::now()) {
            let _ = input_tx.send(Out::Control("cmd=leave_steamvr".to_string()));
            shared.steamvr_active.store(false, Ordering::Relaxed);
            shared.want_local_keyframe.store(true, Ordering::Relaxed);
            devlog::action("menu double-tap leave steamvr");
            actions.tick(&session, 1);
        } else if menu_edge || b_edge {
            if b_edge {
                menu_tap.reset();
            }
            let open = ui.toggle_settings();
            ui_dirty = true;
            devlog::action(format!(
                "menu toggle press via {} -> settings open={open}",
                if menu_edge { "menu" } else { "b" }
            ));
            actions.tick(&session, 1);
        }
        prev_menu = menu_now;
        prev_b_menu = b_now;
        // Y toggles the keyboard. The microphone stays open; the game's
        // own talk button is what transmits.
        let y_now = hands[1].y;
        if y_now && !prev_y {
            y_pressed_at = Some(Instant::now());
        }
        if !y_now && prev_y {
            let held = y_pressed_at.map(|at| at.elapsed()).unwrap_or_default();
            if held <= Duration::from_millis(250) {
                keyboard_open = !keyboard_open;
                ui_dirty = true;
                devlog::action(format!("keyboard toggled {keyboard_open}"));
            }
            y_pressed_at = None;
        }
        prev_y = y_now;
        prev_trigger = [hands[0].trigger, hands[1].trigger];
        prev_stick_click = [hands[0].stick_click, hands[1].stick_click];

        // Persist settings at most once a second while they change.
        if ui_dirty && last_settings_save.elapsed() >= Duration::from_secs(1) {
            settings.keyboard_open = keyboard_open;
            if settings.save_default().is_ok() {
                devlog::action("settings saved");
            }
            last_settings_save = Instant::now();
        }

        // Settings slide-in clock (A4): restart whenever the panel opens.
        if ui.settings_open != prev_settings_open {
            if ui.settings_open {
                settings_opened_at = Some(Instant::now());
            }
            prev_settings_open = ui.settings_open;
        }

        let chrome_dt = last_chrome.elapsed().as_secs_f32();
        last_chrome = Instant::now();
        bar_fade = ui::fade_step(bar_fade, if near_bar || ui.settings_open { 1.0 } else { 0.0 }, chrome_dt);
        icon_fade = ui::fade_step(icon_fade, if near_icons || layout_hold.is_some() { 1.0 } else { 0.0 }, chrome_dt);

        // The host only answers; Auto asks it once a second. The stored
        // reply goes stale without the poll or the link, so neither counts.
        let linked = shared.link.load(Ordering::Relaxed) == 1;
        let game_auto = settings.game_look == gamelook::GameLookMode::Auto && linked;
        match shared.show_stats_req.swap(0, Ordering::Relaxed) {
            req @ (1 | 2) => {
                let on = req == 2;
                if settings.show_stats != on {
                    settings.show_stats = on;
                    ui_dirty = true;
                    devlog::action(format!("ui stats {on} from pc"));
                }
            }
            _ => {}
        }
        if linked {
            if settings.show_stats && (!told_ready || settings.show_stats != told_stats) {
                last_game_poll = Instant::now() - Duration::from_secs(2);
            }
            if !told_ready || settings.show_stats != told_stats {
                let on = u8::from(settings.show_stats);
                let _ = input_tx.send(Out::Control(format!("cmd=show_stats;on={on}")));
                told_stats = settings.show_stats;
                told_ready = true;
            }
            if streamstats::want_poll(settings.show_stats, game_auto) && last_game_poll.elapsed() >= Duration::from_secs(1) {
                last_game_poll = Instant::now();
                let _ = input_tx.send(Out::Control("cmd=stats".to_string()));
            }
        } else {
            told_ready = false;
        }
        let host_game = game_auto && gamelook::host_game_flag(&shared.host_stats.lock().unwrap());
        if host_game != ui.game_detected {
            ui.game_detected = host_game;
            ui_dirty = true;
            devlog::action(format!("game look host game {host_game}"));
        }
        let look_was = game_look.active();
        let look_now = game_look.tick(settings.game_look, host_game, chrome_dt, &look_tuning);
        if game_look.active() != look_was {
            devlog::action(format!("game look {} mode {}", if look_was { "off" } else { "on" }, settings.game_look.key()));
        }

        // ---- Rendering ----
        // Flat is one full-resolution composition quad. A curve is a
        // cylinder layer at that same resolution when the runtime has one,
        // so the compositor samples the stream. Otherwise it is the eye mesh.
        let show_picture = !steamvr_active && !picking;
        let native_quad = show_picture && submit::desktop_is_native_quad(controls.screen.curve_amount);
        let curved = show_picture && !native_quad;
        let cylinder_now = curved
            && use_cylinder
            && curve::cylinder_layer(controls.screen.width, controls.screen.height(), controls.screen.curve_amount).is_some();
        if native_quad || cylinder_now {
            let stale = match desktop_swap.as_ref() {
                Some(swap) => swap.width != desk_w || swap.height != desk_h,
                None => true,
            };
            if stale {
                if let Some(old) = desktop_swap.take() {
                    gpu.destroy_swap_views(&old);
                }
                desktop_swap = Some(gpu.make_swap(&session, desk_w, desk_h, 1)?);
                devlog::action(format!("swapchain desktop {desk_w}x{desk_h} array=1"));
            }
        } else if let Some(old) = desktop_swap.take() {
            gpu.destroy_swap_views(&old);
        }
        gpu.wait_reset(slot)?;
        let projection = projection.as_mut().unwrap();
        let ui_swap_ref = ui_swap.as_mut().unwrap();
        let cursor_swap_ref = cursor_swap.as_mut().unwrap();
        let dot_swap_ref = dot_swap.as_mut().unwrap();
        let ray_swap_ref = ray_swap.as_mut().unwrap();
        let image_index = projection.handle.acquire_image().context("acquire projection")?;
        let cursor_index = cursor_swap_ref.handle.acquire_image().context("acquire cursor")?;
        let dot_index = dot_swap_ref.handle.acquire_image().context("acquire dot")?;
        let ray_index = ray_swap_ref.handle.acquire_image().context("acquire ray")?;
        let desktop_index = if show_picture {
            match desktop_swap.as_mut() {
                Some(swap) => Some(swap.handle.acquire_image().context("acquire desktop")?),
                None => None,
            }
        } else {
            None
        };
        let eye0 = projection.framebuffers[(image_index as usize) * 2];
        let eye1 = projection.framebuffers[(image_index as usize) * 2 + 1];
        if steamvr_active {
            gpu.draw(slot, eye0, projection.width, projection.height, DrawKind::Clear, [0.0, 0.0, 0.0, 1.0]);
            gpu.draw(slot, eye1, projection.width, projection.height, DrawKind::Clear, [0.0, 0.0, 0.0, 1.0]);
        }
        let nv12_mode = {
            let guard = shared.latest.lock().unwrap();
            match guard.as_ref() {
                Some(frame) => {
                    if frame.seq != uploaded_seq {
                        gpu.upload_frame(slot, frame)?;
                        uploaded_seq = frame.seq;
                        uploaded += 1;
                        if uploaded == 1 {
                            devlog::action(format!(
                                "upload first nv12 {}x{} stride={} seq={}",
                                frame.width, frame.height, frame.stride, frame.seq
                            ));
                        }
                    }
                    true
                }
                None => false,
            }
        };
        if !nv12_mode && show_picture {
            match &pattern_rgba {
                Some(rgba) => gpu.upload_rgba(slot, 1920, 1080, rgba)?,
                None => {
                    let fault = shared.decoder_fault.load(Ordering::Relaxed);
                    if fault != placeholder_fault {
                        placeholder_fault = fault;
                        placeholder_rgba = layer::placeholder_with(crate::decodefault::fault_lines(fault));
                    }
                    gpu.upload_rgba(slot, PLACEHOLDER_W, PLACEHOLDER_H, &placeholder_rgba)?
                }
            }
        }
        gpu.set_picture(settings.sharpen, settings.gamma);
        gpu.set_look(if nv12_mode { look_now } else { gamelook::Look { mix: 0.0, ..look_now } });
        if !steamvr_active {
            let clear = extras::env_clear(settings.env_mode);
            if curved && !cylinder_now && views.len() >= 2 {
                for eye in 0..2 {
                    let view = &views[eye];
                    let pos = Vec3::new(view.pose.position.x, view.pose.position.y, view.pose.position.z);
                    let o = view.pose.orientation;
                    let quat = Quat { x: o.x, y: o.y, z: o.z, w: o.w };
                    let fov = (view.fov.angle_left, view.fov.angle_right, view.fov.angle_up, view.fov.angle_down);
                    let verts = meshpass::build_eye_vertices(&controls.screen, &meshpass::view_projection(pos, quat, fov));
                    gpu.upload_mesh(slot, eye, &verts);
                    let fb = if eye == 0 { eye0 } else { eye1 };
                    gpu.draw_mesh(slot, fb, projection.width, projection.height, nv12_mode, eye, clear);
                }
                if !curve_logged {
                    curve_logged = true;
                    devlog::action(format!(
                        "desktop curve mesh {} columns eye {}x{} layers {max_layer_count}",
                        curve::EYE_MESH_SEGMENTS,
                        projection.width,
                        projection.height
                    ));
                }
            } else {
                gpu.draw(slot, eye0, projection.width, projection.height, DrawKind::Clear, clear);
                gpu.draw(slot, eye1, projection.width, projection.height, DrawKind::Clear, clear);
            }
        }
        if show_picture {
            if let Some(index) = desktop_index {
                let swap = desktop_swap.as_ref().unwrap();
                let kind = if nv12_mode { DrawKind::Nv12 } else { DrawKind::Rgba };
                gpu.draw(slot, swap.framebuffers[index as usize], swap.width, swap.height, kind, [0.0, 0.0, 0.0, 1.0]);
            }
        }
        // The UI swapchain keeps its last released image, so a frame whose
        // UI did not change skips the acquire, render, upload, and draw.
        let layout_tool = uipanel::ToolIcons::new(layout_hold.map(|hold| hold.tool), layout_hover, hands[aim_hand].trigger);
        if ui_dirty || last_ui_render.elapsed() >= Duration::from_millis(250) {
            last_ui_render = Instant::now();
            ui_dirty = false;
        }
        if !picking {
            let host_line = shared.host_stats.lock().unwrap().clone();
            let net = shared.net_stats.lock().unwrap().clone();
            let (cap_mbps, _) = stream_rate_now(settings.preset, &shared);
            stats_strip = stats_track.observe(
                settings.show_stats,
                &host_line,
                started.elapsed().as_millis() as u64,
                streamstats::Local { codec: net.codec, decoded_fps: net.decoded_fps, decode_ms: net.decode_ms_x10 as f32 / 10.0, cap_mbps: Some(cap_mbps) },
            );
        }
        let ui_image = if picking {
            let hosts = sights.lock().unwrap();
            let names: Vec<String> = hosts
                .iter()
                .map(|sight| if sight.name.is_empty() { sight.addr.clone() } else { sight.name.clone() })
                .collect();
            drop(hosts);
            let view = uipanel::PickerView {
                names: &names,
                selected: pick_index,
                phase: pick_phase,
                digits: &pick_digits,
                hover: picker_input.hover,
                pressed: picker_input.captured,
                status: &pick_status,
                spin: started.elapsed().as_secs_f32(),
                light_mode: settings.light_mode,
            };
            let stamp = uipanel::picker_stamp(&view) ^ 1;
            (ui_stamp != Some(stamp)).then(|| (stamp, uipanel::render_picker(&view)))
        } else {
            if shared.host_flags_known.load(Ordering::Relaxed) {
                ui.start_with_windows = shared.host_startup.load(Ordering::Relaxed);
                ui.show_frame_rate = shared.host_show_fps.load(Ordering::Relaxed);
            }
            if shared.host_light_known.load(Ordering::Relaxed) {
                let host_light = shared.host_light_mode.load(Ordering::Relaxed);
                if settings.light_mode != host_light {
                    settings.light_mode = host_light;
                    let _ = settings.save_default();
                }
            }
            ui.light_mode = settings.light_mode;
            let (vr_label, _vr_enabled) = vrstate::menu_label(&shared.vr_state.lock().unwrap(), shared.vr_server.load(Ordering::Relaxed));
            let frame = uipanel::UiFrame {
                model: &ui,
                settings: &settings,
                strip: &stats_strip,
                keyboard: keyboard_open.then(|| uipanel::KeyboardView {
                    state: kb_input.state,
                    hover: kb_input.hover,
                    pressed: kb_input.captured,
                }),
                vr_label,
                tools: layout_tool,
                bar_alpha: bar_fade,
                icon_alpha: icon_fade,
            };
            let stamp = frame.stamp();
            (ui_stamp != Some(stamp)).then(|| (stamp, uipanel::render(&frame)))
        };
        let ui_index = match ui_image {
            Some((stamp, image)) => {
                let index = ui_swap_ref.handle.acquire_image().context("acquire ui")?;
                gpu.upload_ui(slot, &image)?;
                gpu.draw(slot, ui_swap_ref.framebuffers[index as usize], UI_W, UI_H, DrawKind::Ui, [0.0, 0.0, 0.0, 0.0]);
                ui_stamp = Some(stamp);
                Some(index)
            }
            None => None,
        };
        // If the controller is pointing roughly toward the screen without
        // hitting a surface yet, still project an idle pointer beam from the
        // hand so you can immediately see where you are aiming.
        let mut ray_endpoint = aim_point;
        if ray_endpoint.is_none() && !steamvr_active && !picking {
            let (_, _, screen_normal) = controls.screen.basis();
            for index in [1usize, 0usize] {
                let hand = &hands[index];
                if hand.active && hand.dir.dot(screen_normal) < -0.35 {
                    aim_origin = hand.origin;
                    aim_dir = hand.dir;
                    ray_endpoint = Some(hand.origin.add(hand.dir.scale(0.85)));
                    break;
                }
            }
        }
        // Cursor, beam, and dot each own an image. Sharing one image made
        // the cursor sample the beam, which painted a white square on it.
        if !steamvr_active && (picking || ray_endpoint.is_some()) {
            gpu.upload_beam(slot, &beam_canvas)?;
            gpu.draw(slot, ray_swap_ref.framebuffers[ray_index as usize], CURSOR_TEX, CURSOR_TEX, DrawKind::Beam, [0.0, 0.0, 0.0, 0.0]);
            gpu.upload_dot(slot, &dot_canvas)?;
            gpu.draw(slot, dot_swap_ref.framebuffers[dot_index as usize], CURSOR_TEX, CURSOR_TEX, DrawKind::Dot, [0.0, 0.0, 0.0, 0.0]);
        }
        if !steamvr_active && !picking {
            if let Some(cursor) = shared.cursor.lock().unwrap().clone() {
                if cursor.visible && desk_w > 0 && desk_h > 0 {
                    update_cursor_canvas(&shared, &mut cursor_canvas, &mut cursor_meta, &mut cursor_shape_sig);
                    if let Some(canvas) = &cursor_canvas {
                        gpu.upload_cursor(slot, &canvas.rgba)?;
                        gpu.draw(slot, cursor_swap_ref.framebuffers[cursor_index as usize], CURSOR_TEX, CURSOR_TEX, DrawKind::Cursor, [0.0, 0.0, 0.0, 0.0]);
                    }
                }
            }
        }
        projection.handle.wait_image(xr::Duration::INFINITE).ok();
        if ui_index.is_some() {
            ui_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
        }
        cursor_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
        dot_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
        ray_swap_ref.handle.wait_image(xr::Duration::INFINITE).ok();
        if desktop_index.is_some() {
            if let Some(swap) = desktop_swap.as_mut() {
                swap.handle.wait_image(xr::Duration::INFINITE).ok();
            }
        }
        gpu.finish(slot)?;
        projection.handle.release_image().ok();
        if ui_index.is_some() {
            ui_swap_ref.handle.release_image().ok();
        }
        cursor_swap_ref.handle.release_image().ok();
        dot_swap_ref.handle.release_image().ok();
        ray_swap_ref.handle.release_image().ok();
        if desktop_index.is_some() {
            if let Some(swap) = desktop_swap.as_mut() {
                swap.handle.release_image().ok();
            }
        }

        let proj_rect = xr::Rect2Di {
            offset: xr::Offset2Di { x: 0, y: 0 },
            extent: xr::Extent2Di { width: projection.width as i32, height: projection.height as i32 },
        };
        let left_eye = xr::CompositionLayerProjectionView::new().pose(views[0].pose).fov(views[0].fov).sub_image(
            xr::SwapchainSubImage::new().swapchain(&projection.handle).image_array_index(0).image_rect(proj_rect),
        );
        let right_eye = xr::CompositionLayerProjectionView::new().pose(views[1].pose).fov(views[1].fov).sub_image(
            xr::SwapchainSubImage::new().swapchain(&projection.handle).image_array_index(1).image_rect(proj_rect),
        );
        let eye_views = [left_eye, right_eye];
        let projection_layer = xr::CompositionLayerProjection::new().space(&stage).views(&eye_views);
        if steamvr_active {
            // Stepped aside for PC VR: submit no desktop layers (V1).
            // A rejected frame must never kill the client: drop it and go on.
            if let Err(err) = frame_stream.end(frame_state.predicted_display_time, blend, &[&projection_layer]) {
                end_frame_errors += 1;
                if end_frame_errors == 1 || end_frame_errors % 120 == 0 {
                    devlog::error(format!("end frame: {err} (x{end_frame_errors})"));
                }
            }
        } else {
            let screen = &controls.screen;
            let (_, _, normal) = screen.basis();
            let stage_handle = xr_handle(stage.as_raw());
            let settings_wanted = !picking && (ui.settings_open || keyboard_open);
            let icons_wanted = !picking && !keyboard_open;
            let bar_wanted = !picking;
            let cursor_overlay = cursor_overlay_state(&shared, &cursor_canvas, cursor_meta);
            let cursor_wanted = !picking && cursor_overlay.present(desk_w, desk_h);
            let laser_wanted = !picking && ray_endpoint.is_some();
            let dot_wanted = !picking && aim_point.is_some();
            let plan = submit::quads_to_submit(&[
                submit::QuadCandidate {
                    id: submit::QuadId::Desktop,
                    wanted: native_quad,
                    space: stage_handle,
                    swapchain: desktop_swap.as_ref().map(|swap| xr_handle(swap.handle.as_raw())).unwrap_or(0),
                },
                submit::QuadCandidate {
                    id: submit::QuadId::Menu,
                    wanted: bar_wanted,
                    space: stage_handle,
                    swapchain: xr_handle(ui_swap_ref.handle.as_raw()),
                },
                submit::QuadCandidate {
                    id: submit::QuadId::Icons,
                    wanted: icons_wanted,
                    space: stage_handle,
                    swapchain: xr_handle(ui_swap_ref.handle.as_raw()),
                },
                submit::QuadCandidate {
                    id: submit::QuadId::Settings,
                    wanted: settings_wanted,
                    space: stage_handle,
                    swapchain: xr_handle(ui_swap_ref.handle.as_raw()),
                },
                submit::QuadCandidate {
                    id: submit::QuadId::Cursor,
                    wanted: cursor_wanted,
                    space: stage_handle,
                    swapchain: xr_handle(cursor_swap_ref.handle.as_raw()),
                },
                submit::QuadCandidate {
                    id: submit::QuadId::Laser,
                    wanted: laser_wanted,
                    space: stage_handle,
                    swapchain: xr_handle(ray_swap_ref.handle.as_raw()),
                },
                submit::QuadCandidate {
                    id: submit::QuadId::Dot,
                    wanted: dot_wanted,
                    space: stage_handle,
                    swapchain: xr_handle(dot_swap_ref.handle.as_raw()),
                },
            ]);
            let hand_quads = if picking {
                hand_pointers(&stage, &hands, &picker_hits, head_pos, screen.orientation, normal, ray_swap_ref, dot_swap_ref)
            } else {
                Vec::new()
            };
            let picker_layer = picking.then(|| ui_picker_layer(&stage, screen, ui_swap_ref, normal));
            let mut layers: Vec<&xr::CompositionLayerBase<'_, xr::Vulkan>> = vec![&projection_layer];
            if let Some(layer) = &picker_layer {
                push_ready_quad(&mut layers, layer);
            }
            for layer in &hand_quads {
                push_ready_quad(&mut layers, layer);
            }
            let cylinder_layer = if cylinder_now {
                desktop_swap.as_ref().and_then(|swap| {
                    let layer = curve::cylinder_layer(screen.width, screen.height(), screen.curve_amount)?;
                    let axis = screen.center.add(normal.scale(layer.radius));
                    Some(
                        xr::CompositionLayerCylinderKHR::new()
                            .space(&stage)
                            .pose(pose_of(axis, screen.orientation))
                            .radius(layer.radius)
                            .central_angle(layer.central_angle)
                            .aspect_ratio(layer.aspect)
                            .sub_image(
                                xr::SwapchainSubImage::new()
                                    .swapchain(&swap.handle)
                                    .image_array_index(0)
                                    .image_rect(xr::Rect2Di {
                                        offset: xr::Offset2Di { x: 0, y: 0 },
                                        extent: xr::Extent2Di { width: swap.width as i32, height: swap.height as i32 },
                                    }),
                            ),
                    )
                })
            } else {
                None
            };
            if let Some(layer) = &cylinder_layer {
                let raw = layer.as_raw();
                if submit::quad_ready(xr_handle(raw.space), xr_handle(raw.sub_image.swapchain)) {
                    if !curve_logged {
                        curve_logged = true;
                        devlog::action(format!(
                            "desktop cylinder radius={:.3} angle={:.3} swap {}x{}",
                            raw.radius, raw.central_angle, raw.sub_image.image_rect.extent.width, raw.sub_image.image_rect.extent.height
                        ));
                    }
                    layers.push(layer);
                }
            }
            let desktop_layer = if plan.contains(&submit::QuadId::Desktop) {
                desktop_swap.as_ref().map(|swap| {
                    xr::CompositionLayerQuad::new()
                        .space(&stage)
                        .pose(pose_of(screen.center, screen.orientation))
                        .size(xr::Extent2Df { width: screen.width, height: screen.height() })
                        .sub_image(
                            xr::SwapchainSubImage::new()
                                .swapchain(&swap.handle)
                                .image_array_index(0)
                                .image_rect(xr::Rect2Di {
                                    offset: xr::Offset2Di { x: 0, y: 0 },
                                    extent: xr::Extent2Di { width: swap.width as i32, height: swap.height as i32 },
                                }),
                        )
                })
            } else {
                None
            };
            if let Some(layer) = &desktop_layer {
                push_ready_quad(&mut layers, layer);
            }
            // Menu bar below the screen. Settings and the keyboard take the
            // sheet quad. The stream strip is its own quad under the screen.
            // A hidden menu is not submitted, and neither is a quad whose space is still null.
            let bar_layer = plan.contains(&submit::QuadId::Menu).then(|| {
                let (right, up, normal) = chrome.basis();
                ui_bar_layer(&stage, &chrome, ui_swap_ref, right, up, normal, ui_sizes)
            });
            if let Some(layer) = &bar_layer {
                push_ready_quad(&mut layers, layer);
            }
            let icon_layer = plan.contains(&submit::QuadId::Icons).then(|| {
                let (_, up, normal) = chrome.basis();
                ui_icon_layer(&stage, &chrome, ui_swap_ref, up, normal, ui_sizes)
            });
            if let Some(layer) = &icon_layer {
                push_ready_quad(&mut layers, layer);
            }
            let keyboard_layer = kb_plane
                .as_ref()
                .filter(|_| plan.contains(&submit::QuadId::Settings))
                .map(|plane| ui_keyboard_layer(&stage, plane, ui_swap_ref));
            if let Some(layer) = &keyboard_layer {
                push_ready_quad(&mut layers, layer);
            }
            let stats_plane = (settings.show_stats && !picking && !ui.settings_open).then(|| {
                ux::statsplace::place(&chrome, ui_sizes.bar_h, view_distance, kb_plane.as_ref())
            });
            let stats_layer = stats_plane.as_ref().map(|plane| ui_stats_layer(&stage, plane, ui_swap_ref));
            if let Some(layer) = &stats_layer {
                push_ready_quad(&mut layers, layer);
            }
            let settings_layer = (plan.contains(&submit::QuadId::Settings) && kb_plane.is_none()).then(|| {
                // Slide down from the top edge of the quad over ~200 ms, and sit
                // in front of the curved desktop surface at any curve (A4).
                let slide = ui::slide_progress(
                    settings_opened_at.map(|at| at.elapsed().as_millis() as f32).unwrap_or(1_000.0),
                );
                let rect = ui::settings_rect(chrome.width, chrome.height(), ui_sizes);
                let front = crate::curve::min_front_offset_m(chrome.width, rect.width(), chrome.curve_amount).max(0.02);
                let (right, up, normal) = chrome.basis();
                ui_settings_layer(&stage, &chrome, ui_swap_ref, right, up, normal, ui_sizes, ui::slide_offset_m(slide, rect.height()), front)
            });
            if let Some(layer) = &settings_layer {
                push_ready_quad(&mut layers, layer);
            }
            // PC cursor on the panel surface, then the aim dot on top.
            let cursor_layer = plan.contains(&submit::QuadId::Cursor).then(|| {
                cursor_canvas.as_ref().and_then(|canvas| {
                    cursor_layer_for(&stage, &cursor_overlay, canvas, screen, desk_w, desk_h, cursor_swap_ref)
                })
            });
            if let Some(Some(layer)) = &cursor_layer {
                push_ready_quad(&mut layers, layer);
            }
            // Full-length eye-billboarded laser from the controller to the
            // hit point (or idle endpoint): local +Y runs along the ray and
            // local +Z faces the viewer's head so it never turns edge-on.
            let ray_layer = plan.contains(&submit::QuadId::Laser).then(|| ray_endpoint).flatten().map(|point| {
                let to_hit = Vec3::new(point.x - aim_origin.x, point.y - aim_origin.y, point.z - aim_origin.z);
                let reach = to_hit.dot(aim_dir).max(0.08);
                let start_off = 0.03f32.min(reach * 0.25);
                let len = (reach - start_off).max(0.05);
                let mid = aim_origin.add(aim_dir.scale(start_off + len * 0.5));
                let orientation = grab::billboard_beam_orientation(mid, aim_dir, head_pos);
                xr::CompositionLayerQuad::new()
                    .layer_flags(layer_alpha())
                    .space(&stage)
                    .pose(pose_of(mid, orientation))
                    .size(xr::Extent2Df { width: 0.009, height: len })
                    .sub_image(
                        xr::SwapchainSubImage::new()
                            .swapchain(&ray_swap_ref.handle)
                            .image_array_index(0)
                            .image_rect(xr::Rect2Di {
                                offset: xr::Offset2Di { x: 0, y: 0 },
                                extent: xr::Extent2Di { width: CURSOR_TEX as i32, height: CURSOR_TEX as i32 },
                            }),
                    )
            });
            if let Some(layer) = &ray_layer {
                push_ready_quad(&mut layers, layer);
            }
            let dot_layer = plan.contains(&submit::QuadId::Dot).then(|| aim_point).flatten().map(|point| {
                let size = 0.026f32;
                xr::CompositionLayerQuad::new()
                    .layer_flags(layer_alpha())
                    .space(&stage)
                    .pose(pose_of(point.add(normal.scale(0.012)), screen.orientation))
                    .size(xr::Extent2Df { width: size, height: size })
                    .sub_image(
                        xr::SwapchainSubImage::new()
                            .swapchain(&dot_swap_ref.handle)
                            .image_array_index(0)
                            .image_rect(xr::Rect2Di {
                                offset: xr::Offset2Di { x: 0, y: 0 },
                                extent: xr::Extent2Di { width: CURSOR_TEX as i32, height: CURSOR_TEX as i32 },
                            }),
                    )
            });
            if let Some(layer) = &dot_layer {
                push_ready_quad(&mut layers, layer);
            }
            // A rejected frame must never kill the client: drop it and go on.
            if let Err(err) = frame_stream.end(frame_state.predicted_display_time, blend, &layers) {
                end_frame_errors += 1;
                if cylinder_now {
                    cylinder_failures = cylinder_failures.saturating_add(1);
                    if cylinder_failures == 3 {
                        use_cylinder = false;
                        curve_logged = false;
                        devlog::error("cylinder layer rejected, using the eye mesh");
                    }
                }
                if end_frame_errors == 1 || end_frame_errors % 120 == 0 {
                    devlog::error(format!("end frame: {err} (x{end_frame_errors})"));
                }
            } else if cylinder_now {
                cylinder_failures = 0;
            }
        }
        slot = (slot + 1) % 2;
        local_submitted += 1;
        shared.submitted.store(local_submitted, Ordering::Relaxed);
        if last_summary.elapsed() >= Duration::from_secs(1) {
            let secs = last_summary.elapsed().as_secs_f32().max(0.001);
            let decoded_now = shared.decoded.load(Ordering::Relaxed);
            devlog::action(format!(
                "summary decoded={decoded_now} uploaded={uploaded} submitted={} decoded_rate={:.1}/s uploaded_rate={:.1}/s submitted_rate={:.1}/s net_mbps={:.1}",
                local_submitted,
                (decoded_now - prev_decoded) as f32 / secs,
                (uploaded - prev_uploaded) as f32 / secs,
                (local_submitted - prev_submitted) as f32 / secs,
                shared.net_stats.lock().unwrap().bitrate_bps as f32 / 1_000_000.0,
            ));
            prev_decoded = decoded_now;
            prev_uploaded = uploaded;
            prev_submitted = local_submitted;
            last_summary = Instant::now();
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    // The decode and network threads may still be importing decoder buffers
    // into this Vulkan device. Tearing the ash Device/Instance and the OpenXR
    // session down while a worker still holds GPU resources aborted the driver
    // on the way out, a SIGABRT on every exit (E81). Give the workers a moment
    // to observe `stop` and let go, then exit the process directly so the OS
    // reclaims everything at once instead of running a racy native drop order.
    std::thread::sleep(Duration::from_millis(200));
    for swap in [
        projection.take(),
        ui_swap.take(),
        cursor_swap.take(),
        dot_swap.take(),
        ray_swap.take(),
        desktop_swap.take(),
    ]
    .into_iter()
    .flatten()
    {
        gpu.destroy_swap_views(&swap);
    }
    devlog::action("client exiting cleanly");
    std::process::exit(0);
}

/// Apply one UI action to the real client state (Item C/H6).
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn apply_ui_action(
    action: UiAction,
    settings: &mut ClientSettings,
    ui: &mut UiModel,
    keyboard_open: &mut bool,
    controls: &mut Controls,
    yaw: f32,
    input_tx: &std::sync::mpsc::Sender<Out>,
    shared: &Arc<Shared>,
    ui_dirty: &mut bool,
    launch_counter: &mut u64,
) {
    use crate::settings::ClientSettings as CS;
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
                let _ = input_tx.send(Out::Control(format!("cmd=launch_steamvr;launch_id={launch_counter}")));
                devlog::action("ui launch steamvr, client stepping aside");
            }
            shared.steamvr_active.store(true, Ordering::Relaxed);
        }
        UiAction::CyclePreset => {
            let preset = settings.cycle_preset();
            let (cap, fps) = stream_rate_now(preset, shared);
            let _ = input_tx.send(Out::Control(format!("cmd=set_quality;preset={preset};cap_mbps={cap};fps={fps}")));
            *ui_dirty = true;
            devlog::action(format!("ui preset {} {} cap={cap} fps={fps}", CS::preset_name_for(preset), preset));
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
                    let _ = input_tx.send(Out::Control(format!("cmd=set_quality;preset={preset};cap_mbps={cap};fps={fps}")));
                    devlog::action(format!("ui quality preset={preset} cap={cap} fps={fps}"));
                }
                SettingsRow::Codec => {
                    let id = crate::decode::codec_from_slider(value);
                    ui.screen.codec_index = crate::decode::codec_slider_index(id);
                    // A slider drag reports every step, most of them on the same codec.
                    if shared.codec.swap(id, Ordering::Relaxed) != id {
                        let _ = input_tx.send(Out::Control(format!("cmd=set_codec;codec={id}")));
                        devlog::action(format!("ui codec {} {id}", framedesktop_protocol::codec_name(id)));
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
            let aspect = settings.curve;
            let _ = aspect;
            *settings = ClientSettings {
                preset: settings.preset,
                sharpen: settings.sharpen,
                gamma: settings.gamma,
                game_look: settings.game_look,
                show_stats: settings.show_stats,
                light_mode: settings.light_mode,
                ..ClientSettings::default()
            };
            ui.screen = crate::ui::ScreenAdjust {
                quality: settings.preset as f32,
                sharpen: settings.sharpen,
                gamma: settings.gamma,
                game_look: settings.game_look.index() as f32,
                ..crate::ui::ScreenAdjust::default()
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
#[cfg(target_os = "linux")]
fn send_key_chord(vks: &[u8], input_tx: &std::sync::mpsc::Sender<Out>) {
    let list = vks.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(",");
    let _ = input_tx.send(Out::Control(format!("cmd=key_chord;vks={list}")));
}

/// Smooth Hermite interpolation matching HLSL `smoothstep(edge0, edge1, x)`.
#[cfg(target_os = "linux")]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Laser texture matching SteamVR's tapered light-purple brand beam
/// (`#D0BCFF`, `[0.816, 0.737, 1.0]`), tapering from ~7.2 mm at the controller
/// base (`y = size - 1`) down to a fine ~1.25 mm tip (`y = 0`) with sleek ~58%
/// translucency so text stays legible.
#[cfg(target_os = "linux")]
fn beam_image() -> Vec<u8> {
    let size = CURSOR_TEX as usize;
    let mut out = vec![0u8; size * size * 4];
    let half = size as f32 * 0.5;
    for y in 0..size {
        let ty = y as f32 / (size - 1) as f32;
        // Taper from 80% half-width near the controller (7.2 mm on a 9 mm quad)
        // down to 14% near the target tip (~1.26 mm).
        let half_w = 0.14 + 0.66 * ty;
        // Soft emergence near the controller base (`ty` near 1.0).
        let length_fade = if ty > 0.80 {
            let f = (1.0 - ty) / 0.20;
            0.12 + 0.88 * f.clamp(0.0, 1.0)
        } else if y < 2 {
            (y as f32 + 1.0) / 3.0
        } else {
            1.0
        };
        for x in 0..size {
            let d = ((x as f32 + 0.5) - half).abs() / half;
            if d >= half_w {
                continue;
            }
            let u = (d / half_w).clamp(0.0, 1.0);
            let edge = 1.0 - smoothstep(0.45, 1.0, u);
            let core = 1.0 - smoothstep(0.0, 0.65, u);
            // Brand light purple #D0BCFF [208, 188, 255] with soft lavender-white core [242, 232, 255].
            let r = 208.0 + (242.0 - 208.0) * core;
            let g = 188.0 + (232.0 - 188.0) * core;
            let alpha = 0.58 * edge * length_fade;
            let o = (y * size + x) * 4;
            out[o] = r.round() as u8;
            out[o + 1] = g.round() as u8;
            out[o + 2] = 255;
            out[o + 3] = (alpha * 255.0).clamp(0.0, 255.0).round() as u8;
        }
    }
    out
}

/// Rebuild the cursor canvas when the host sends a new shape (Item D).
/// Conversion/placement math lives in `cursoroverlay` (pure, tested);
/// the host already converted every shape type to straight-alpha BGRA.
#[cfg(target_os = "linux")]
fn update_cursor_canvas(
    shared: &Arc<Shared>,
    canvas: &mut Option<cursoroverlay::CursorCanvas>,
    meta: &mut (u32, u32, i32, i32),
    sig: &mut u64,
) {
    let Some((w, h, hot_x, hot_y, bgra)) = shared.cursor_shape.lock().unwrap().clone() else {
        return;
    };
    let new_sig = bgra.iter().fold((w as u64) << 32 | h as u64, |acc, b| acc.wrapping_mul(31).wrapping_add(u64::from(*b)));
    if new_sig == *sig && canvas.is_some() {
        return;
    }
    *sig = new_sig;
    *meta = (w, h, hot_x, hot_y);
    *canvas = cursoroverlay::build_canvas(&bgra, w, h, hot_x, hot_y, CURSOR_TEX);
    devlog::action(format!("cursor canvas updated {w}x{h} hot={hot_x},{hot_y}"));
}

/// Latest cursor facts for this frame. Presence is position + shape +
/// visibility only — a stationary cursor stays present every frame.
#[cfg(target_os = "linux")]
fn cursor_overlay_state(
    shared: &Arc<Shared>,
    canvas: &Option<cursoroverlay::CursorCanvas>,
    meta: (u32, u32, i32, i32),
) -> cursoroverlay::CursorOverlay {
    let cursor = shared.cursor.lock().unwrap().clone();
    cursoroverlay::CursorOverlay {
        pos: cursor.as_ref().map(|c| (c.x, c.y)),
        visible: cursor.is_some_and(|c| c.visible),
        shape_w: meta.0,
        shape_h: meta.1,
        hot_x: meta.2,
        hot_y: meta.3,
        has_shape: canvas.is_some(),
    }
}

/// Aim-dot texture matching SteamVR's `ps_dot`: vibrant brand purple rim
/// `[0.60, 0.48, 1.0]` blending smoothly into a soft lavender-white center
/// `[0.96, 0.93, 1.0]` with crisp anti-aliased edges.
#[cfg(target_os = "linux")]
fn dot_image() -> Vec<u8> {
    let size = CURSOR_TEX as i32;
    let mut out = vec![0u8; (CURSOR_TEX * CURSOR_TEX * 4) as usize];
    let center = size as f32 * 0.5;
    let radius = 44.0f32;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5) - center;
            let dy = (y as f32 + 0.5) - center;
            let rn = (dx * dx + dy * dy).sqrt() / radius;
            if rn >= 1.0 {
                continue;
            }
            let core = smoothstep(0.55, 0.0, rn);
            let edge = smoothstep(1.0, 0.86, rn);
            let r = 153.0 + (245.0 - 153.0) * core;
            let g = 122.0 + (237.0 - 122.0) * core;
            let o = ((y * size + x) * 4) as usize;
            out[o] = r.round() as u8;
            out[o + 1] = g.round() as u8;
            out[o + 2] = 255;
            out[o + 3] = (edge * 0.92 * 255.0).clamp(0.0, 255.0).round() as u8;
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn xr_handle(handle: impl openxr::sys::Handle) -> u64 {
    handle.into_raw()
}

/// Drop a quad whose reference space or swapchain is still null. SteamVR
/// kills the session on the first such layer (`ComposeLayerQuad: Invalid
/// CSxrSpace handle: 0`).
#[cfg(target_os = "linux")]
fn push_ready_quad<'a>(
    layers: &mut Vec<&'a openxr::CompositionLayerBase<'a, openxr::Vulkan>>,
    layer: &'a openxr::CompositionLayerQuad<'a, openxr::Vulkan>,
) {
    let raw = layer.as_raw();
    if submit::quad_ready(xr_handle(raw.space), xr_handle(raw.sub_image.swapchain)) {
        layers.push(layer);
    }
}


#[cfg(target_os = "linux")]
fn stream_rate_now(preset: u8, shared: &clientnet::Shared) -> (u32, u32) {
    let monitor = shared.monitor_hz.load(Ordering::Relaxed) as u32;
    let headset = ((shared.refresh_millihz.load(Ordering::Relaxed) + 500) / 1000) as u32;
    framedesktop_protocol::rate::stream_rate(preset, monitor, headset)
}

#[cfg(target_os = "linux")]
fn mirror_screen(ui: &mut ui::UiModel, settings: &crate::settings::ClientSettings) {
    ui.screen.width_deg = settings.screen_width_deg;
    ui.screen.distance = settings.distance_m;
    ui.screen.height = settings.height_offset_m;
    ui.screen.tilt = settings.tilt_deg;
    ui.screen.curve = settings.curve;
    ui.screen.quality = settings.preset as f32;
    ui.screen.sharpen = settings.sharpen;
    ui.screen.gamma = settings.gamma;
    ui.screen.game_look = settings.game_look.index() as f32;
}

#[cfg(target_os = "linux")]
fn layer_alpha() -> openxr::CompositionLayerFlags {
    openxr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA
        | openxr::CompositionLayerFlags::UNPREMULTIPLIED_ALPHA
}

#[cfg(target_os = "linux")]
fn hand_pointers<'a>(
    stage: &'a openxr::Space,
    hands: &[crate::grab::Hand],
    hits: &[Option<ux::picker::PickerRayHit>; 2],
    head_pos: Vec3,
    panel_orientation: Quat,
    panel_normal: Vec3,
    ray: &'a Swap,
    dot: &'a Swap,
) -> Vec<openxr::CompositionLayerQuad<'a, openxr::Vulkan>> {
    use openxr as xr;
    let image = |swap: &'a Swap| {
        xr::SwapchainSubImage::new()
            .swapchain(&swap.handle)
            .image_array_index(0)
            .image_rect(xr::Rect2Di {
                offset: xr::Offset2Di { x: 0, y: 0 },
                extent: xr::Extent2Di { width: CURSOR_TEX as i32, height: CURSOR_TEX as i32 },
            })
    };
    let mut layers = Vec::new();
    for (index, hand) in hands.iter().enumerate() {
        if !hand.active {
            continue;
        }
        let hit = hits.get(index).copied().flatten();
        let reach = hit.map(|h| h.reach.max(0.08)).unwrap_or(0.85f32);
        let start_off = 0.03f32.min(reach * 0.25);
        let len = (reach - start_off).max(0.05);
        let mid = hand.origin.add(hand.dir.scale(start_off + len * 0.5));
        let aim = grab::billboard_beam_orientation(mid, hand.dir, head_pos);
        layers.push(
            xr::CompositionLayerQuad::new()
                .layer_flags(layer_alpha())
                .space(stage)
                .pose(pose_of(mid, aim))
                .size(xr::Extent2Df { width: 0.009, height: len })
                .sub_image(image(ray)),
        );
        let body = hand.origin.add(hand.dir.scale(-0.03));
        layers.push(
            xr::CompositionLayerQuad::new()
                .layer_flags(layer_alpha())
                .space(stage)
                .pose(pose_of(body, hand.orientation))
                .size(xr::Extent2Df { width: 0.045, height: 0.11 })
                .sub_image(image(dot)),
        );
        if let Some(hit) = hit {
            layers.push(
                xr::CompositionLayerQuad::new()
                    .layer_flags(layer_alpha())
                    .space(stage)
                    .pose(pose_of(hit.point.add(panel_normal.scale(0.008)), panel_orientation))
                    .size(xr::Extent2Df { width: 0.024, height: 0.024 })
                    .sub_image(image(dot)),
            );
        }
    }
    layers
}

#[cfg(target_os = "linux")]
fn ui_picker_layer<'a>(
    stage: &'a openxr::Space,
    screen: &crate::grab::Screen,
    swap: &'a Swap,
    _normal: Vec3,
) -> openxr::CompositionLayerQuad<'a, openxr::Vulkan> {
    use openxr as xr;
    let plane = crate::ux::picker::plane(screen);
    let rect = uipanel::picker_tex_rect();
    xr::CompositionLayerQuad::new()
        .layer_flags(layer_alpha())
        .space(stage)
        .pose(pose_of(plane.center, plane.orientation))
        .size(xr::Extent2Df { width: plane.width, height: plane.height() })
        .sub_image(
            xr::SwapchainSubImage::new()
                .swapchain(&swap.handle)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: rect.x, y: rect.y },
                    extent: xr::Extent2Di { width: rect.w, height: rect.h },
                }),
        )
}

#[cfg(target_os = "linux")]
fn ui_icon_layer<'a>(
    stage: &'a openxr::Space,
    screen: &crate::grab::Screen,
    swap: &'a Swap,
    up: Vec3,
    normal: Vec3,
    sizes: ui::UiSizes,
) -> openxr::CompositionLayerQuad<'a, openxr::Vulkan> {
    use openxr as xr;
    let center = screen
        .center
        .add(up.scale(screen.height() / 2.0 + ui::ICON_GAP + sizes.icon_h / 2.0))
        .add(normal.scale(0.02));
    xr::CompositionLayerQuad::new()
        .layer_flags(layer_alpha())
        .space(stage)
        .pose(pose_of(center, screen.orientation))
        .size(xr::Extent2Df { width: sizes.icon_w, height: sizes.icon_h })
        .sub_image(
            xr::SwapchainSubImage::new()
                .swapchain(&swap.handle)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: uipanel::icon_tex_rect().x, y: uipanel::icon_tex_rect().y },
                    extent: xr::Extent2Di { width: uipanel::icon_tex_rect().w, height: uipanel::icon_tex_rect().h },
                }),
        )
}

#[cfg(target_os = "linux")]
fn ui_bar_layer<'a>(
    stage: &'a openxr::Space,
    screen: &crate::grab::Screen,
    swap: &'a Swap,
    _right: Vec3,
    up: Vec3,
    normal: Vec3,
    sizes: ui::UiSizes,
) -> openxr::CompositionLayerQuad<'a, openxr::Vulkan> {
    use openxr as xr;
    // Fixed toolbar size (see ux::ui_sizes), centred below the panel —
    // never the desktop panel's own width.
    let bar_h = sizes.bar_h;
    let center = screen
        .center
        .add(up.scale(-(screen.height() / 2.0 + ui::BAR_GAP + bar_h / 2.0)))
        .add(normal.scale(0.02));
    xr::CompositionLayerQuad::new()
        .layer_flags(layer_alpha())
        .space(stage)
        .pose(pose_of(center, screen.orientation))
        .size(xr::Extent2Df { width: sizes.bar_w, height: bar_h })
        .sub_image(
            xr::SwapchainSubImage::new()
                .swapchain(&swap.handle)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: uipanel::bar_tex_rect().x, y: uipanel::bar_tex_rect().y },
                    extent: xr::Extent2Di { width: uipanel::bar_tex_rect().w, height: uipanel::bar_tex_rect().h },
                }),
        )
}

#[cfg(target_os = "linux")]
fn ui_settings_layer<'a>(
    stage: &'a openxr::Space,
    screen: &crate::grab::Screen,
    swap: &'a Swap,
    _right: Vec3,
    up: Vec3,
    normal: Vec3,
    sizes: ui::UiSizes,
    slide_up_m: f32,
    front_m: f32,
) -> openxr::CompositionLayerQuad<'a, openxr::Vulkan> {
    use openxr as xr;
    // Top edge anchors to the top edge of the desktop quad and slides down
    // over the quad, matching the SteamVR scene. `slide_up_m` is zero at rest
    // and positive while sliding down from above.
    let rect = ui::settings_rect(screen.width, screen.height(), sizes);
    let (w, h) = (rect.width(), rect.height());
    let (_, cy) = rect.center();
    let center = screen.center.add(up.scale(cy + slide_up_m)).add(normal.scale(front_m));
    xr::CompositionLayerQuad::new()
        .layer_flags(layer_alpha())
        .space(stage)
        .pose(pose_of(center, screen.orientation))
        .size(xr::Extent2Df { width: w, height: h })
        .sub_image(
            xr::SwapchainSubImage::new()
                .swapchain(&swap.handle)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: uipanel::sheet_tex_rect().x, y: uipanel::sheet_tex_rect().y },
                    extent: xr::Extent2Di { width: uipanel::sheet_tex_rect().w, height: uipanel::sheet_tex_rect().h },
                }),
        )
}

/// Stream strip under the screen, or beside the keyboard (`ux::statsplace`).
#[cfg(target_os = "linux")]
fn ui_stats_layer<'a>(
    stage: &'a openxr::Space,
    plane: &crate::grab::Screen,
    swap: &'a Swap,
) -> openxr::CompositionLayerQuad<'a, openxr::Vulkan> {
    use openxr as xr;
    let rect = uipanel::stats_tex_rect();
    xr::CompositionLayerQuad::new()
        .layer_flags(layer_alpha())
        .space(stage)
        .pose(pose_of(plane.center, plane.orientation))
        .size(xr::Extent2Df { width: plane.width, height: plane.height() })
        .sub_image(
            xr::SwapchainSubImage::new()
                .swapchain(&swap.handle)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: rect.x, y: rect.y },
                    extent: xr::Extent2Di { width: rect.w, height: rect.h },
                }),
        )
}

/// The keyboard quad, tipped back under the screen (`ux::kbplace`).
#[cfg(target_os = "linux")]
fn ui_keyboard_layer<'a>(
    stage: &'a openxr::Space,
    plane: &crate::grab::Screen,
    swap: &'a Swap,
) -> openxr::CompositionLayerQuad<'a, openxr::Vulkan> {
    use openxr as xr;
    let rect = uipanel::keyboard_tex_rect();
    xr::CompositionLayerQuad::new()
        .layer_flags(layer_alpha())
        .space(stage)
        .pose(pose_of(plane.center, plane.orientation))
        .size(xr::Extent2Df { width: plane.width, height: plane.height() })
        .sub_image(
            xr::SwapchainSubImage::new()
                .swapchain(&swap.handle)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: rect.x, y: rect.y },
                    extent: xr::Extent2Di { width: rect.w, height: rect.h },
                }),
        )
}

/// Local PC cursor layer at the cursor's panel position: rendered on
/// the headset every frame from the latest position + shape, on the
/// (possibly curved) panel surface, sampling only the shape's
/// sub-rectangle of the cursor texture so neither padding nor the
/// hotspot shifts it. It is never part of the video stream.
#[cfg(target_os = "linux")]
fn cursor_layer_for<'a>(
    stage: &'a openxr::Space,
    overlay: &cursoroverlay::CursorOverlay,
    canvas: &cursoroverlay::CursorCanvas,
    screen: &crate::grab::Screen,
    desk_w: u32,
    desk_h: u32,
    swap: &'a Swap,
) -> Option<openxr::CompositionLayerQuad<'a, openxr::Vulkan>> {
    use openxr as xr;
    let placement = overlay.placement(desk_w, desk_h, screen.width, screen.height())?;
    let point = grab::surface_point_world(screen, placement.u, placement.v);
    let (right, up, normal) = screen.basis();
    // Quad centre offset from the pointer point by the hotspot, so the
    // hotspot pixel lands exactly on the pointer point.
    let center = point
        .add(right.scale(placement.right_m))
        .add(up.scale(placement.up_m))
        .add(normal.scale(0.008));
    Some(
        xr::CompositionLayerQuad::new()
            .layer_flags(layer_alpha())
            .space(stage)
            .pose(pose_of(center, screen.orientation))
            .size(xr::Extent2Df {
                width: placement.width_m,
                height: placement.height_m,
            })
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&swap.handle)
                    .image_array_index(0)
                    .image_rect(xr::Rect2Di {
                        offset: xr::Offset2Di { x: 0, y: 0 },
                        extent: xr::Extent2Di { width: canvas.drawn_w as i32, height: canvas.drawn_h as i32 },
                    }),
            ),
    )
}

#[cfg(target_os = "linux")]
struct Actions {
    set: openxr::ActionSet,
    aim: [openxr::Action<openxr::Posef>; 2],
    grip: [openxr::Action<bool>; 2],
    trigger: [openxr::Action<bool>; 2],
    stick: [openxr::Action<openxr::Vector2f>; 2],
    stick_click: [openxr::Action<bool>; 2],
    haptic: [openxr::Action<openxr::Haptic>; 2],
    hand_path: [openxr::Path; 2],
    a: openxr::Action<bool>,
    b: openxr::Action<bool>,
    view: openxr::Action<bool>,
    menu: openxr::Action<bool>,
    y: openxr::Action<bool>,
}

#[cfg(target_os = "linux")]
impl Actions {
    fn bind(instance: &openxr::Instance, valve: bool) -> anyhow::Result<Self> {
        use anyhow::Context;
        use openxr as xr;
        let set = instance.create_action_set("framedesktop", "Frame Desktop", 0).context("action set")?;
        let aim = [
            set.create_action::<xr::Posef>("aim_l", "Left aim", &[]).context("aim")?,
            set.create_action::<xr::Posef>("aim_r", "Right aim", &[]).context("aim")?,
        ];
        let grip = [
            set.create_action::<bool>("grip_l", "Left grip", &[]).context("grip")?,
            set.create_action::<bool>("grip_r", "Right grip", &[]).context("grip")?,
        ];
        let trigger = [
            set.create_action::<bool>("trigger_l", "Left trigger", &[]).context("trigger")?,
            set.create_action::<bool>("trigger_r", "Right trigger", &[]).context("trigger")?,
        ];
        let stick = [
            set.create_action::<xr::Vector2f>("stick_l", "Left stick", &[]).context("stick")?,
            set.create_action::<xr::Vector2f>("stick_r", "Right stick", &[]).context("stick")?,
        ];
        let stick_click = [
            set.create_action::<bool>("stickclick_l", "Left stick click", &[]).context("stick click")?,
            set.create_action::<bool>("stickclick_r", "Right stick click", &[]).context("stick click")?,
        ];
        let haptic = [
            set.create_action::<xr::Haptic>("haptic_l", "Left haptic", &[]).context("haptic")?,
            set.create_action::<xr::Haptic>("haptic_r", "Right haptic", &[]).context("haptic")?,
        ];
        let a = set.create_action::<bool>("a", "A", &[]).context("a")?;
        let b = set.create_action::<bool>("b", "B", &[]).context("b")?;
        let view = set.create_action::<bool>("view", "View", &[]).context("view")?;
        let menu = set.create_action::<bool>("menu", "Menu", &[]).context("menu")?;
        let y = set.create_action::<bool>("y", "Y", &[]).context("y")?;
        let hand_path = [
            instance.string_to_path("/user/hand/left").unwrap_or(xr::Path::NULL),
            instance.string_to_path("/user/hand/right").unwrap_or(xr::Path::NULL),
        ];
        if valve {
            // The intended interaction profile only (Item C): suggesting a
            // second profile produced unsupported-binding noise before.
            let mut bound = Vec::new();
            bind_path(instance, &mut bound, &aim[0], "/user/hand/left/input/aim/pose");
            bind_path(instance, &mut bound, &aim[1], "/user/hand/right/input/aim/pose");
            bind_path(instance, &mut bound, &grip[0], "/user/hand/left/input/squeeze/click");
            bind_path(instance, &mut bound, &grip[1], "/user/hand/right/input/squeeze/click");
            bind_path(instance, &mut bound, &trigger[0], "/user/hand/left/input/trigger/click");
            bind_path(instance, &mut bound, &trigger[1], "/user/hand/right/input/trigger/click");
            bind_path(instance, &mut bound, &stick[0], "/user/hand/left/input/thumbstick");
            bind_path(instance, &mut bound, &stick[1], "/user/hand/right/input/thumbstick");
            bind_path(instance, &mut bound, &stick_click[0], "/user/hand/left/input/thumbstick/click");
            bind_path(instance, &mut bound, &stick_click[1], "/user/hand/right/input/thumbstick/click");
            bind_path(instance, &mut bound, &haptic[0], "/user/hand/left/output/haptic");
            bind_path(instance, &mut bound, &haptic[1], "/user/hand/right/output/haptic");
            bind_path(instance, &mut bound, &a, "/user/hand/right/input/a/click");
            bind_path(instance, &mut bound, &b, "/user/hand/right/input/b/click");
            bind_path(instance, &mut bound, &view, "/user/hand/left/input/view/click");
            bind_path(instance, &mut bound, &menu, "/user/hand/right/input/menu/click");
            bind_path(instance, &mut bound, &y, "/user/hand/right/input/y/click");
            suggest(instance, "/interaction_profiles/valve/frame_controller_valve", &bound);
        } else {
            // Only the Frame controller profile is suggested (Item C); the
            // runtime provides it whenever the controller extension is listed.
            devlog::action("frame controller profile not listed, no bindings suggested");
        }
        Ok(Self { set, aim, grip, trigger, stick, stick_click, haptic, hand_path, a, b, view, menu, y })
    }

    /// Short haptic tick for hover/selection feedback (Doherty-style immediacy).
    fn tick(&self, session: &openxr::Session<openxr::Vulkan>, hand: usize) {
        let haptic = openxr::HapticVibration::new()
            .amplitude(0.5)
            .duration(openxr::Duration::from_nanos(20_000_000));
        let _ = self.haptic[hand].apply_feedback(session, self.hand_path[hand], &haptic);
    }

    fn read(
        &self,
        session: &openxr::Session<openxr::Vulkan>,
        stage: &openxr::Space,
        aim_space: &[openxr::Space; 2],
        time: openxr::Time,
        hand: usize,
    ) -> anyhow::Result<Hand> {
        use openxr as xr;
        let located = aim_space[hand].locate(stage, time);
        let Ok(located) = located else {
            return Ok(Hand::idle());
        };
        let flags = located.location_flags;
        let pose = located.pose;
        let orientation = Quat { x: pose.orientation.x, y: pose.orientation.y, z: pose.orientation.z, w: pose.orientation.w };
        let stick = self.stick[hand]
            .state(session, xr::Path::NULL)
            .map(|state| if state.is_active { state.current_state } else { xr::Vector2f { x: 0.0, y: 0.0 } })
            .unwrap_or(xr::Vector2f { x: 0.0, y: 0.0 });
        let down = |action: &xr::Action<bool>| {
            action
                .state(session, xr::Path::NULL)
                .map(|state| state.is_active && state.current_state)
                .unwrap_or(false)
        };
        Ok(Hand {
            active: flags.contains(xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::ORIENTATION_VALID),
            origin: Vec3::new(pose.position.x, pose.position.y, pose.position.z),
            dir: orientation.rotate(Vec3::new(0.0, 0.0, -1.0)),
            orientation,
            grip: down(&self.grip[hand]),
            trigger: down(&self.trigger[hand]),
            stick_x: stick.x,
            stick_y: stick.y,
            stick_click: down(&self.stick_click[hand]),
            a: if hand == 1 { down(&self.a) } else { false },
            b: if hand == 1 { down(&self.b) } else { false },
            view: if hand == 0 { down(&self.view) } else { false },
            menu: if hand == 1 { down(&self.menu) } else { false },
            y: if hand == 1 { down(&self.y) } else { false },
        })
    }
}

#[cfg(target_os = "linux")]
fn bind_path<'a, T: openxr::ActionTy>(
    instance: &openxr::Instance,
    out: &mut Vec<openxr::Binding<'a>>,
    action: &'a openxr::Action<T>,
    path: &str,
) {
    if let Ok(xr_path) = instance.string_to_path(path) {
        out.push(openxr::Binding::new(action, xr_path));
    } else {
        devlog::error(format!("bindings missing path {path}"));
    }
}

#[cfg(target_os = "linux")]
fn suggest(instance: &openxr::Instance, profile: &str, bound: &[openxr::Binding<'_>]) {
    let Ok(profile_path) = instance.string_to_path(profile) else {
        devlog::error(format!("bindings missing profile {profile}"));
        return;
    };
    if let Err(err) = instance.suggest_interaction_profile_bindings(profile_path, bound) {
        devlog::error(format!("bindings unsupported {profile}: {err}"));
    } else {
        devlog::action(format!("bindings suggested {profile}"));
    }
}

#[cfg(target_os = "linux")]
fn choose_swapchain_format(listed: &[i64]) -> (ash::vk::Format, &'static str) {
    // sRGB first (Q1): filtering and shading happen in linear light.
    const PREFERRED: &[(i32, &str)] = &[
        (43, "R8G8B8A8_SRGB"),
        (50, "B8G8R8A8_SRGB"),
        (37, "R8G8B8A8_UNORM"),
        (44, "B8G8R8A8_UNORM"),
        (64, "A2B10G10R10_UNORM_PACK32"),
        (97, "R16G16B16A16_SFLOAT"),
        (109, "R32G32B32A32_SFLOAT"),
    ];
    for (raw, name) in PREFERRED {
        if listed.iter().any(|item| *item == i64::from(*raw)) {
            return (ash::vk::Format::from_raw(*raw), name);
        }
    }
    for item in listed {
        let raw = *item as i32;
        if !matches!(raw, 124 | 125 | 126 | 127 | 128 | 129 | 130) {
            return (ash::vk::Format::from_raw(raw), "listed");
        }
    }
    (ash::vk::Format::R8G8B8A8_SRGB, "R8G8B8A8_SRGB")
}

#[cfg(target_os = "linux")]
fn prepare_loader() -> std::path::PathBuf {
    let dir = std::path::Path::new("/opt/steamvr/bin/linuxarm64");
    let old = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
    if !old.split(':').any(|part| part == dir) {
        let joined = if old.is_empty() {
            dir.display().to_string()
        } else {
            format!("{}:{old}", dir.display())
        };
        std::env::set_var("LD_LIBRARY_PATH", joined);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/steamos".into());
    if std::env::var_os("XR_RUNTIME_JSON").is_none() {
        let path = std::path::Path::new(&home).join("framedesktop-runtime.json");
        let json = "{\n  \"file_format_version\": \"1.0.0\",\n  \"runtime\": {\n    \"name\": \"SteamVR\",\n    \"library_path\": \"/opt/steamvr/bin/linuxarm64/vrclient.so\"\n  }\n}\n";
        if std::fs::write(&path, json).is_ok() {
            std::env::set_var("XR_RUNTIME_JSON", &path);
        }
    }
    let candidates = [
        dir.join("libopenxr_loader.so.1"),
        dir.join("libopenxr_loader.so"),
        std::path::Path::new(&home).join("framedesktop-lib/libopenxr_loader.so.1"),
    ];
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| dir.join("libopenxr_loader.so.1"))
}

/// Lists the runtime's extensions in the dev log, and in a `dev` build also
/// in `~/framedesktop-extensions.txt`.
#[cfg(target_os = "linux")]
fn write_extensions(set: &openxr::ExtensionSet) {
    let mut text = String::new();
    for name in set.names() {
        let end = name.iter().position(|byte| *byte == 0).unwrap_or(name.len());
        let line = String::from_utf8_lossy(&name[..end]);
        devlog::action(format!("extension {line}"));
        text.push_str(&line);
        text.push('\n');
    }
    text.push_str(&format!("cylinder={}\n", set.khr_composition_layer_cylinder));
    #[cfg(feature = "dev")]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/steamos".into());
        let path = std::path::Path::new(&home).join("framedesktop-extensions.txt");
        match std::fs::write(&path, &text) {
            Ok(()) => eprintln!("wrote {}", path.display()),
            Err(err) => eprintln!("could not write {}: {err}", path.display()),
        }
    }
}

#[cfg(target_os = "linux")]
fn extension_present(set: &openxr::ExtensionSet, want: &str) -> bool {
    set.names().iter().any(|name| {
        let end = name.iter().position(|byte| *byte == 0).unwrap_or(name.len());
        &name[..end] == want.as_bytes()
    })
}
