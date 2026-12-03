#![allow(unused_imports)]
use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use framedesktop_protocol::{Button, MouseMove, BUTTON_LEFT};
use openvr_sys as sys;
use windows::core::{Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D::ID3DInclude;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT,
    DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};

use crate::capture::{Capture, CursorFrame};
use crate::input::{apply_button, apply_mouse, desktop_point, MonitorRect};
use crate::scene_menu::{format_compact, MenuUpdate, Sample, SceneMenu, ToolMotion, WIDTH_MAX, WIDTH_MIN};
use crate::scene_panel::{
    controller_forward, degrees_from_metres, grip_place, hand_span, menu_hit_uv, menu_indices, menu_sheet_mesh,
    model_matrix, placement_delta, panel_hit_uv, panel_mesh, ray_hit_panel, reveal_band_hit, tool_hit, tool_icons,
    width_from_hand_span, width_metres, GripGrab, HandSample, PanelRay, PanelTarget, PanelVertex, RayHit, Tool,
};
use crate::scene_screens::{self, ScreenPose};

use super::math::*;
use super::{APP_KEY, EYE_MAX_AXIS, ExtraScreen, FAR_M, GripFollow, MeshKey, NEAR_M};

/// Width stays `meters_wide`. Height follows the monitor aspect.
pub fn quad_size(width_px: u32, height_px: u32, meters_wide: f32) -> (f32, f32) {
    let width = width_px.max(1) as f32;
    (meters_wide, meters_wide * height_px as f32 / width)
}

pub fn manifest_json(exe: &str, image: &str, capsule: &str) -> String {
    let exe = crate::brand::json_path(exe);
    let image = crate::brand::json_path(image);
    let capsule = crate::brand::json_path(capsule);
    format!(
        r#"{{
  "source": "builtin",
  "applications": [
    {{
      "app_key": "{APP_KEY}",
      "launch_type": "binary",
      "binary_path_windows": "{exe}",
      "arguments": "",
      "image_path": "{image}",
      "image_path_capsule": "{capsule}",
      "strings": {{
        "en_us": {{
          "name": "Frame Desktop"
        }}
      }}
    }}
  ]
}}
"#
    )
}
pub(super) struct Vr {
    pub(super) compositor: *mut sys::VR_IVRCompositor_FnTable,
    pub(super) apps: *mut sys::VR_IVRApplications_FnTable,
    pub(super) system: *mut sys::VR_IVRSystem_FnTable,
    pub(super) overlay: *mut sys::VR_IVROverlay_FnTable,
    pub(super) models: *mut sys::VR_IVRRenderModels_FnTable,
    pub(super) shutdown: AtomicBool,
}

impl Drop for Vr {
    fn drop(&mut self) {
        shutdown_vr(self);
    }
}

pub(super) fn shutdown_vr(vr: &Vr) {
    if !vr.shutdown.swap(true, Ordering::Relaxed) {
        unsafe { sys::VR_ShutdownInternal() };
    }
}

pub(super) fn c_string(text: &str) -> Result<CString> {
    CString::new(text).context("openvr string")
}

pub(super) fn pcstr(bytes: &'static [u8]) -> PCSTR {
    PCSTR(bytes.as_ptr())
}

pub(super) fn vr_error_text(code: sys::EVRInitError) -> String {
    unsafe {
        let ptr = sys::VR_GetVRInitErrorAsEnglishDescription(code);
        if ptr.is_null() {
            return format!("{code}");
        }
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

/// The generated version bytes name the C++ interface (`IVRCompositor_029`).
/// The function-pointer table this file calls is the C API, which is
/// requested with a `FnTable:` prefix. Asking for the C++ name and then
/// calling the first field as a function access-violates inside vrclient.
pub(super) fn fn_table_name(version: &[u8]) -> Result<CString> {
    let end = version.iter().position(|byte| *byte == 0).unwrap_or(version.len());
    let name = std::str::from_utf8(&version[..end]).context("openvr version")?;
    CString::new(format!("FnTable:{name}")).context("openvr interface name")
}

pub(super) fn connect() -> Result<Vr> {
    unsafe {
        if !sys::VR_IsRuntimeInstalled() {
            bail!("SteamVR runtime is not installed");
        }
        if crate::state::scene_return_launch() && !crate::hostsys::steamvr_session_live() {
            bail!("SteamVR is not running");
        }
        crate::devlog::action("scene init on this thread");
        let mut err = sys::EVRInitError_VRInitError_None;
        let _token = sys::VR_InitInternal(&mut err, sys::EVRApplicationType_VRApplication_Scene);
        if err != sys::EVRInitError_VRInitError_None {
            bail!("SteamVR init: {}", vr_error_text(err));
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let compositor_name = fn_table_name(sys::IVRCompositor_Version)?;
        let compositor = sys::VR_GetGenericInterface(compositor_name.as_ptr(), &mut err)
            as *mut sys::VR_IVRCompositor_FnTable;
        if compositor.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            bail!("compositor interface: {}", vr_error_text(err));
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let apps_name = fn_table_name(sys::IVRApplications_Version)?;
        let apps = sys::VR_GetGenericInterface(apps_name.as_ptr(), &mut err)
            as *mut sys::VR_IVRApplications_FnTable;
        if apps.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            bail!("applications interface: {}", vr_error_text(err));
        }
        // Eye size, projection, and quit events are on the system interface.
        let mut err = sys::EVRInitError_VRInitError_None;
        let system_name = fn_table_name(sys::IVRSystem_Version)?;
        let system = sys::VR_GetGenericInterface(system_name.as_ptr(), &mut err)
            as *mut sys::VR_IVRSystem_FnTable;
        if system.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            bail!("system interface: {}", vr_error_text(err));
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let overlay_name = fn_table_name(sys::IVROverlay_Version)?;
        let overlay = sys::VR_GetGenericInterface(overlay_name.as_ptr(), &mut err)
            as *mut sys::VR_IVROverlay_FnTable;
        if overlay.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            bail!("overlay interface: {}", vr_error_text(err));
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let models_name = fn_table_name(sys::IVRRenderModels_Version)?;
        let models = sys::VR_GetGenericInterface(models_name.as_ptr(), &mut err)
            as *mut sys::VR_IVRRenderModels_FnTable;
        if models.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            bail!("render models interface: {}", vr_error_text(err));
        }
        let vr = Vr {
            compositor,
            apps,
            system,
            overlay,
            models,
            shutdown: AtomicBool::new(false),
        };
        let set_space = (*compositor).SetTrackingSpace.context("SetTrackingSpace missing")?;
        set_space(sys::ETrackingUniverseOrigin_TrackingUniverseStanding);
        register_manifest(&vr)?;
        crate::devlog::action("steamvr scene connected");
        Ok(vr)
    }
}

pub(super) fn register_manifest(vr: &Vr) -> Result<()> {
    let exe = std::env::current_exe().context("current exe")?;
    let dir = exe.parent().context("exe directory")?;
    let path = dir.join("framedesktop.scene.vrmanifest");
    let (tile, capsule) = crate::brand::install_sidecar_art(dir)?;
    let json = manifest_json(
        &exe.display().to_string(),
        &tile.display().to_string(),
        &capsule.display().to_string(),
    );
    std::fs::write(&path, json).with_context(|| format!("write {}", path.display()))?;
    let c_path = c_string(&path.display().to_string())?;
    let key = c_string(APP_KEY)?;
    unsafe {
        let add = (*vr.apps).AddApplicationManifest.context("AddApplicationManifest missing")?;
        let err = add(c_path.as_ptr() as *mut _, false);
        if err != sys::EVRApplicationError_VRApplicationError_None {
            crate::devlog::error(format!("scene manifest register failed ({err})"));
        } else {
            crate::devlog::action(format!("scene manifest registered {}", path.display()));
        }
        let identify = (*vr.apps).IdentifyApplication.context("IdentifyApplication missing")?;
        let _ = identify(std::process::id(), key.as_ptr() as *mut _);
    }
    Ok(())
}
pub(super) fn pump_window_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

pub(super) fn recommended_size(vr: &Vr) -> Result<(u32, u32)> {
    unsafe {
        let get = (*vr.system)
            .GetRecommendedRenderTargetSize
            .context("GetRecommendedRenderTargetSize missing")?;
        let mut width = 0u32;
        let mut height = 0u32;
        get(&mut width, &mut height);
        if width == 0 || height == 0 {
            bail!("recommended eye target is {width}x{height}");
        }
        Ok((width, height))
    }
}

pub(super) fn wait_poses(vr: &Vr, logged: &mut bool) -> Result<[sys::TrackedDevicePose_t; 64]> {
    unsafe {
        let wait = (*vr.compositor).WaitGetPoses.context("WaitGetPoses missing")?;
        let mut render = [sys::TrackedDevicePose_t::default(); 64];
        let mut game = [sys::TrackedDevicePose_t::default(); 64];
        let err = wait(
            render.as_mut_ptr(),
            sys::k_unMaxTrackedDeviceCount as u32,
            game.as_mut_ptr(),
            sys::k_unMaxTrackedDeviceCount as u32,
        );
        if err != sys::EVRCompositorError_VRCompositorError_None {
            if !*logged {
                *logged = true;
                crate::devlog::error(format!("WaitGetPoses failed ({err})"));
            }
            if !crate::hostsys::steamvr_session_live() {
                crate::devlog::action("steamvr ended, scene disconnecting");
                crate::state::note_steamvr_closed();
            }
        }
        Ok(render)
    }
}

static DRIVER_REQUESTED_QUIT: AtomicBool = AtomicBool::new(false);

pub(super) fn poll_quit(vr: &Vr, stop: &AtomicBool) -> bool {
    unsafe {
        let Some(poll) = (*vr.system).PollNextEvent else {
            return false;
        };
        let mut quit = false;
        let mut connection_lost = false;
        loop {
            let mut event = sys::VREvent_t::default();
            if !poll(&mut event, std::mem::size_of::<sys::VREvent_t>() as u32) {
                break;
            }
            if event.eventType == sys::EVREventType_VREvent_DriverRequestedQuit as u32 {
                DRIVER_REQUESTED_QUIT.store(true, Ordering::Relaxed);
            } else if event.eventType == sys::EVREventType_VREvent_Quit as u32 {
                quit = true;
                connection_lost = event.data.process.bConnectionLost;
            }
        }
        if !quit {
            return false;
        }
        let driver_quit = DRIVER_REQUESTED_QUIT.load(Ordering::Relaxed);
        if let Some(ack) = (*vr.system).AcknowledgeQuit_Exiting {
            ack();
        }
        stop.store(true, Ordering::Relaxed);
        shutdown_vr(vr);
        let runtime_up = crate::hostsys::steamvr_session_live();
        crate::devlog::action(format!(
            "scene quit runtime_up={runtime_up} driver_quit={driver_quit} connection_lost={connection_lost}"
        ));
        if crate::state::yielded_to_game(driver_quit, connection_lost, runtime_up) {
            crate::devlog::action("scene yielded, standalone will return when the game exits");
            crate::state::note_yielded_to_game();
        } else {
            crate::devlog::action("steamvr quit, scene disconnecting");
            crate::state::note_steamvr_closed();
        }
        true
    }
}

pub(super) fn hmd_matrix(poses: &[sys::TrackedDevicePose_t]) -> Mat4 {
    let index = sys::k_unTrackedDeviceIndex_Hmd as usize;
    let Some(pose) = poses.get(index) else {
        return identity();
    };
    if pose.bPoseIsValid {
        from_hmd34(&pose.mDeviceToAbsoluteTracking)
    } else {
        identity()
    }
}
/// Eye target size. Each axis is `recommended * scale`, clamped to 4096.
pub(super) fn eye_pixel_size(recommended_w: u32, recommended_h: u32, scale: f32) -> (u32, u32) {
    (scaled_axis(recommended_w, scale), scaled_axis(recommended_h, scale))
}

pub(super) fn scaled_axis(recommended: u32, scale: f32) -> u32 {
    let recommended = recommended.max(1);
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let scaled = (recommended as f32 * scale).round();
    if !scaled.is_finite() {
        return EYE_MAX_AXIS;
    }
    scaled.clamp(1.0, EYE_MAX_AXIS as f32) as u32
}

pub(super) fn spawn_scene_return_watcher(stop: Arc<AtomicBool>) {
    let spawned = std::thread::Builder::new().name("scene-return".into()).spawn(move || watch_scene_return(stop));
    if let Err(err) = spawned {
        crate::devlog::error(format!("scene return watcher: {err}"));
    }
}

fn watch_scene_return(stop: Arc<AtomicBool>) {
    crate::devlog::action("scene return watching");
    let mut watch = crate::state::SceneWatch::new();
    let mut connection: Option<BackgroundVr> = None;
    let mut logged_game = false;
    while !stop.load(Ordering::Relaxed) {
        if !crate::state::scene_resume_armed() {
            crate::devlog::action("scene return cleared");
            break;
        }
        let (up, seen) = observe_scene(&mut connection);
        if !logged_game && matches!(seen, crate::state::SceneSeen::Present { confirmed: true }) {
            logged_game = true;
            crate::devlog::action("scene return saw another app");
        }
        let mut resume = crate::state::scene_resume_armed();
        let (next, action) = watch.poll(&mut resume, up, seen);
        watch = next;
        match action {
            crate::state::SceneReturn::Wait => std::thread::sleep(Duration::from_secs(1)),
            crate::state::SceneReturn::Stop => {
                crate::state::clear_scene_resume();
                crate::devlog::action(if up {
                    "scene return cleared"
                } else {
                    "scene return cleared, steamvr exited"
                });
                break;
            }
            crate::state::SceneReturn::Relaunch => {
                if !crate::state::scene_resume_armed() {
                    crate::devlog::action("scene return cleared");
                    break;
                }
                drop(connection.take());
                crate::state::clear_scene_resume();
                if crate::state::APP_EXIT.load(Ordering::SeqCst) != crate::state::EXIT_NONE {
                    crate::devlog::action("scene return cleared");
                    break;
                }
                crate::state::arm_auto_scene_return();
                if crate::state::APP_EXIT
                    .compare_exchange(
                        crate::state::EXIT_NONE,
                        crate::state::EXIT_TO_SCENE,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_err()
                {
                    crate::state::clear_auto_scene_return();
                    crate::devlog::action("scene return cleared");
                    break;
                }
                stop.store(true, Ordering::SeqCst);
                crate::devlog::action("game left, returning to the scene");
                break;
            }
        }
    }
}

enum WatchFail {
    Down,
    Retry,
}

struct BackgroundVr {
    apps: *mut sys::VR_IVRApplications_FnTable,
}

impl Drop for BackgroundVr {
    fn drop(&mut self) {
        unsafe { sys::VR_ShutdownInternal() };
    }
}

fn observe_scene(connection: &mut Option<BackgroundVr>) -> (bool, crate::state::SceneSeen) {
    if !crate::hostsys::steamvr_session_live() {
        *connection = None;
        return (false, crate::state::SceneSeen::Gone);
    }
    if connection.is_none() {
        match connect_background() {
            Ok(vr) => *connection = Some(vr),
            Err(WatchFail::Down) => return (false, crate::state::SceneSeen::Gone),
            Err(WatchFail::Retry) => return (true, crate::state::SceneSeen::Unknown),
        }
    }
    let Some(vr) = connection.as_ref() else {
        return (true, crate::state::SceneSeen::Unknown);
    };
    match classify_scene(vr) {
        Ok(seen) => (true, seen),
        Err(_) => {
            *connection = None;
            if crate::hostsys::steamvr_session_live() {
                (true, crate::state::SceneSeen::Unknown)
            } else {
                (false, crate::state::SceneSeen::Gone)
            }
        }
    }
}

fn connect_background() -> std::result::Result<BackgroundVr, WatchFail> {
    unsafe {
        if !crate::hostsys::steamvr_session_live() {
            return Err(WatchFail::Down);
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let _token = sys::VR_InitInternal(&mut err, sys::EVRApplicationType_VRApplication_Background);
        if err != sys::EVRInitError_VRInitError_None {
            if err == sys::EVRInitError_VRInitError_Init_NoServerForBackgroundApp {
                return Err(WatchFail::Down);
            }
            return Err(WatchFail::Retry);
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let Ok(name) = fn_table_name(sys::IVRApplications_Version) else {
            sys::VR_ShutdownInternal();
            return Err(WatchFail::Retry);
        };
        let apps = sys::VR_GetGenericInterface(name.as_ptr(), &mut err) as *mut sys::VR_IVRApplications_FnTable;
        if apps.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            return Err(WatchFail::Retry);
        }
        Ok(BackgroundVr { apps })
    }
}

fn classify_scene(vr: &BackgroundVr) -> std::result::Result<crate::state::SceneSeen, WatchFail> {
    unsafe {
        let Some(pid_of) = (*vr.apps).GetCurrentSceneProcessId else {
            return Err(WatchFail::Retry);
        };
        let Some(state_of) = (*vr.apps).GetSceneApplicationState else {
            return Err(WatchFail::Retry);
        };
        let pid = pid_of();
        let state = state_of() as u32;
        let name = if pid == 0 { None } else { crate::hostsys::process_name(pid) };
        let alive = name.is_some();
        let same = name.as_deref().is_some_and(image_is_current);
        Ok(crate::state::scene_seen(pid, alive, state, std::process::id(), same))
    }
}

fn image_is_current(name: &str) -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|file| file.to_string_lossy().eq_ignore_ascii_case(name)))
        .unwrap_or(false)
}
