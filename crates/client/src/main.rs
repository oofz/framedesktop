//! Frame Desktop client. In a `dev` build `--pattern` shows a still test card
//! and does not need the PC; command-line switches live in `args`.
//!
//! Wiring only: transport lives in `clientnet`, placement in `screen`,
//! curvature in `curve`, the menu model in `ui`, settings in `settings`,
//! pointer smoothing in `pointer`, panel rasterisation in `uipanel`,
//! OpenXR setup in `xr_setup`, layer composition in `compose`, UI actions
//! in `ui_actions`, PC picker / pairing flow in `picker_flow`, input routing
//! in `interaction`, and frame rendering/submission in `frame_render`.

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
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "decode/hevc.rs"]
mod decode_hevc;
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "decode/caps.rs"]
mod decode_caps;
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "layer/pattern.rs"]
mod layer_pattern;
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "clientnet/donefilter.rs"]
mod clientnet_donefilter;
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "clientnet/reassembly.rs"]
mod clientnet_reassembly;
#[cfg(all(test, not(target_os = "linux")))]
#[allow(dead_code)]
#[path = "clientnet/discovery.rs"]
mod clientnet_discovery;
#[cfg(target_os = "linux")]
mod clientnet;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod compose;
mod curve;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod presence;
mod cursoroverlay;
mod extras;
mod font;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod frame_render;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod frameseq;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod gamelook;
#[cfg(target_os = "linux")]
mod gamepass;
#[cfg(target_os = "linux")]
mod gameshader;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod grab;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod interaction;
mod meshgpu;
mod meshpass;
mod jitter;
#[cfg(target_os = "linux")]
mod pair;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod picker_flow;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod rng;
mod pointer;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod screen;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod settings;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod streamstats;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod submit;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod ui;
#[cfg(target_os = "linux")]
mod ui_actions;
#[cfg(target_os = "linux")]
mod uipanel;
mod ux;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod vrstate;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod xr_setup;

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

use std::process::ExitCode;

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
fn run() -> anyhow::Result<()> {
    use std::net::UdpSocket;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use anyhow::{bail, Context};
    use openxr as xr;

    use crate::clientnet::{Out, Shared};
    use crate::frame_render::RenderState;
    use crate::grab::{Controls, Quat, Vec3};
    use crate::interaction::{resolve_connect_key, InteractionState};
    use crate::picker_flow::PickerState;
    use crate::settings::ClientSettings;
    use crate::ui::UiModel;
    use crate::ui_actions::mirror_screen;
    use crate::xr_setup::XrBoot;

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
    let stored = if args.pattern() { None } else { pair::load_stored() };
    let mut host = args.host();
    let trusted_for_host = host.as_deref().and_then(|addr| {
        stored
            .as_ref()
            .filter(|saved| pair::same_host(saved, "", addr))
            .map(|saved| {
                devlog::action("connect with trusted host");
                saved.secret
            })
    });
    let (key, initial_picking) =
        resolve_connect_key(args.pattern(), host.is_some(), args.key(), trusted_for_host);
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
    if initial_picking {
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

    let XrBoot {
        instance: xr_instance,
        system,
        max_layer_count,
        blend,
        cylinder_ext,
        refresh_ext,
        mut gpu,
        session,
        mut frame_wait,
        mut frame_stream,
        actions,
        aim_space,
        stage,
    } = XrBoot::init(&shared)?;

    let mut controls = Controls::new(*shared.aspect.lock().unwrap(), false);
    controls.apply_settings(&settings);
    let mut ui = UiModel::new();
    mirror_screen(&mut ui, &settings);
    let mut picker = PickerState::new(initial_picking, stored.as_ref(), host.is_none());
    let mut interaction = InteractionState::new(&settings);
    let mut render = RenderState::new(args.pattern(), cylinder_ext);

    let mut prev_view_main = false;
    let mut current_yaw = 0.0f32;
    let mut head_pos = Vec3::new(0.0, 1.6, 0.0);
    let mut presence = presence::PresenceTracker::new();
    let mut event_storage = xr::EventDataBuffer::new();
    let mut session_running = false;
    let mut session_state = xr::SessionState::UNKNOWN;
    let mut prev_decoded = 0u64;
    let mut prev_uploaded = 0u64;
    let mut prev_submitted = 0u64;
    let mut last_summary = Instant::now();
    let mut local_submitted = 0u64;
    let view_type = xr::ViewConfigurationType::PRIMARY_STEREO;

    let notify_presence = |present: bool, input_tx: &std::sync::mpsc::Sender<Out>, shared: &Arc<Shared>| {
        let _ = input_tx.send(Out::Control(presence::control_message(present).to_string()));
        if present {
            shared.want_local_keyframe.store(true, Ordering::Relaxed);
            devlog::action("headset present, resuming stream");
        } else {
            devlog::action("headset absent, pausing stream and rendering");
        }
    };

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
                            if let Some(present) = presence.force_absent(Instant::now()) {
                                notify_presence(present, &input_tx, &shared);
                            }
                        }
                        xr::SessionState::FOCUSED => {
                            if shared.steamvr_active.swap(false, Ordering::Relaxed) {
                                shared.want_local_keyframe.store(true, Ordering::Relaxed);
                                devlog::action("focus returned, desktop resume requested");
                            }
                            if let Some(present) = presence.note_present(true, Instant::now()) {
                                notify_presence(present, &input_tx, &shared);
                            }
                        }
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => break 'main_loop,
                        _ => {}
                    }
                }
                UserPresenceChangedEXT(ev) => {
                    let now_present = ev.is_user_present();
                    devlog::action(format!("user presence {now_present}"));
                    if let Some(present) = presence.note_present(now_present, Instant::now()) {
                        notify_presence(present, &input_tx, &shared);
                    }
                }
                InstanceLossPending(_) => break 'main_loop,
                _ => {}
            }
        }
        if let Some(present) = presence.tick(Instant::now()) {
            notify_presence(present, &input_tx, &shared);
        }
        if !session_running {
            if last_summary.elapsed() >= Duration::from_secs(1) {
                devlog::action(format!(
                    "summary decoded={} uploaded={} submitted={}",
                    shared.decoded.load(Ordering::Relaxed),
                    render.uploaded,
                    local_submitted
                ));
                last_summary = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        let frame_state = frame_wait.wait().context("wait frame")?;
        frame_stream.begin().context("begin frame")?;
        let show = (frame_state.should_render
            || matches!(
                session_state,
                xr::SessionState::FOCUSED | xr::SessionState::VISIBLE | xr::SessionState::SYNCHRONIZED
            ))
            && (!presence.is_paused() || args.pattern());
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
        render.ensure_base_swaps(&xr_instance, system, view_type, &mut gpu, &session)?;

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
        controls.set_tool_busy(interaction.layout_hold.is_some());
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
                interaction.layout_hold = None;
            }
        }
        prev_view_main = view_now;

        let aim = interaction.step_chrome_and_input(
            &hands,
            head_pos,
            dt,
            desk_w,
            desk_h,
            steamvr_active,
            args.pattern(),
            picker.picking,
            current_yaw,
            &mut controls,
            &mut settings,
            &mut ui,
            &actions,
            &session,
            &input_tx,
            &shared,
        );

        picker.check_disconnect(&shared, &sights, &resume, &mut last_restart, &mut input_tx, &stop);
        let picker_hits = picker.step(
            &hands,
            &controls.screen,
            &session,
            session_state,
            &actions,
            stored.as_ref(),
            &shared,
            &sights,
            &mut resume,
            &mut last_restart,
            &mut input_tx,
            &stop,
        );

        let look_now = interaction.step_buttons_and_timers(
            &hands,
            &aim,
            &mut picker,
            &mut ui,
            &mut settings,
            &actions,
            &session,
            &input_tx,
            &shared,
        );

        render.render_and_submit(
            &mut gpu,
            &session,
            &stage,
            &mut frame_stream,
            blend,
            frame_state.predicted_display_time,
            max_layer_count,
            &views,
            head_pos,
            &hands,
            desk_w,
            desk_h,
            steamvr_active,
            &picker,
            &picker_hits,
            &sights,
            &controls,
            &mut settings,
            &mut ui,
            &mut interaction,
            &aim,
            look_now,
            &shared,
        )?;

        local_submitted += 1;
        shared.submitted.store(local_submitted, Ordering::Relaxed);
        if last_summary.elapsed() >= Duration::from_secs(1) {
            let secs = last_summary.elapsed().as_secs_f32().max(0.001);
            let decoded_now = shared.decoded.load(Ordering::Relaxed);
            devlog::action(format!(
                "summary decoded={decoded_now} uploaded={} submitted={} decoded_rate={:.1}/s uploaded_rate={:.1}/s submitted_rate={:.1}/s net_mbps={:.1}",
                render.uploaded,
                local_submitted,
                (decoded_now - prev_decoded) as f32 / secs,
                (render.uploaded - prev_uploaded) as f32 / secs,
                (local_submitted - prev_submitted) as f32 / secs,
                shared.net_stats.lock().unwrap().bitrate_bps as f32 / 1_000_000.0,
            ));
            prev_decoded = decoded_now;
            prev_uploaded = render.uploaded;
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
    render.destroy_all(&mut gpu);
    devlog::action("client exiting cleanly");
    std::process::exit(0);
}
