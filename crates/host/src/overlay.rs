//! SteamVR dashboard overlay. The host captures the desktop on this PC and
//! hands that texture to SteamVR. The Frame is already in a SteamVR session,
//! so the picture, speakers, and microphone travel on Steam's link. This
//! module does not encode, and it does not talk to the native headset client.
//!
//! `--overlay` shows the live desktop. `--overlay-card` shows a static test
//! card so a headset sitting can compare it with Steam's own desktop tab
//! before anyone claims a sharpness win.

use std::ffi::{CStr, CString};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use openvr_sys as sys;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use crate::capture::Capture;
use crate::input::{apply_button, apply_mouse, apply_wheel, MonitorRect};
use framedesktop_protocol::{Button, MouseMove, Wheel, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};

pub const APP_KEY: &str = "framedesktop.desktop";
pub const CARD_WIDTH: u32 = 3840;
pub const CARD_HEIGHT: u32 = 2160;

/// Capture stays paused while SteamVR owns the headset, except in overlay
/// mode, where SteamVR running is the whole point.
pub fn should_pause_capture(steamvr_active: bool, overlay_mode: bool) -> bool {
    steamvr_active && !overlay_mode
}

/// Dashboard mouse coordinates are in the scale set by `SetOverlayMouseScale`.
/// We set that scale to the monitor size, so the values are already pixels.
pub fn mouse_pixel(x: f32, y: f32, width: u32, height: u32) -> (i32, i32) {
    let max_x = width.saturating_sub(1) as i32;
    let max_y = height.saturating_sub(1) as i32;
    (
        (x.round() as i32).clamp(0, max_x).max(0),
        (y.round() as i32).clamp(0, max_y).max(0),
    )
}

/// Straight-alpha blend of one BGRA pixel onto another. Opaque source
/// replaces. Zero source leaves the destination. The destination alpha
/// becomes opaque because the desktop texture is displayed, not blended.
pub fn blend_bgra(dst: &mut [u8], src: &[u8]) {
    if src.len() < 4 || dst.len() < 4 {
        return;
    }
    let alpha = u32::from(src[3]);
    if alpha == 0 {
        return;
    }
    if alpha == 255 {
        dst[..4].copy_from_slice(&src[..4]);
        dst[3] = 255;
        return;
    }
    for channel in 0..3 {
        let mixed = u32::from(src[channel]) * alpha + u32::from(dst[channel]) * (255 - alpha);
        dst[channel] = (mixed / 255) as u8;
    }
    dst[3] = 255;
}

/// One pixel of the static sharpness card. White field, a black 1 px grid
/// every 8 px, coloured bars, and rows of 1 px lines at increasing gaps.
pub fn test_card_pixel(x: u32, y: u32) -> [u8; 4] {
    let band = y / 120;
    let mut px = match band % 6 {
        0 => [255, 255, 255, 255],
        1 => [0, 0, 0, 255],
        2 => [0, 0, 220, 255],
        3 => [0, 180, 0, 255],
        4 => [220, 0, 0, 255],
        _ => [240, 240, 240, 255],
    };
    if x % 8 == 0 || y % 8 == 0 {
        px = [0, 0, 0, 255];
    }
    let row = (y % 120) / 12;
    let gap = (row % 6) + 1;
    if y % 120 > 40 && x % gap == 0 {
        px = if px[0] > 128 { [0, 0, 0, 255] } else { [255, 255, 255, 255] };
    }
    px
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
      "arguments": "--overlay",
      "is_dashboard_overlay": true,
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

struct Vr {
    overlay: *mut sys::VR_IVROverlay_FnTable,
    apps: *mut sys::VR_IVRApplications_FnTable,
    handle: u64,
}

unsafe impl Send for Vr {}

impl Drop for Vr {
    fn drop(&mut self) {
        unsafe { sys::VR_ShutdownInternal() };
    }
}

fn c_string(text: &str) -> Result<CString> {
    CString::new(text).context("openvr string")
}

fn vr_error_text(code: sys::EVRInitError) -> String {
    unsafe {
        let ptr = sys::VR_GetVRInitErrorAsEnglishDescription(code);
        if ptr.is_null() {
            return format!("{code}");
        }
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

fn connect() -> Result<Vr> {
    unsafe {
        if !sys::VR_IsRuntimeInstalled() {
            bail!("SteamVR runtime is not installed");
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let _token = sys::VR_InitInternal(&mut err, sys::EVRApplicationType_VRApplication_Overlay);
        if err != sys::EVRInitError_VRInitError_None {
            bail!("SteamVR init: {}", vr_error_text(err));
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let overlay = sys::VR_GetGenericInterface(sys::IVROverlay_Version.as_ptr() as *const _, &mut err)
            as *mut sys::VR_IVROverlay_FnTable;
        if overlay.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            bail!("overlay interface: {}", vr_error_text(err));
        }
        let mut err = sys::EVRInitError_VRInitError_None;
        let apps = sys::VR_GetGenericInterface(sys::IVRApplications_Version.as_ptr() as *const _, &mut err)
            as *mut sys::VR_IVRApplications_FnTable;
        if apps.is_null() || err != sys::EVRInitError_VRInitError_None {
            sys::VR_ShutdownInternal();
            bail!("applications interface: {}", vr_error_text(err));
        }
        let mut handle = 0u64;
        let mut thumb = 0u64;
        let key = c_string(APP_KEY)?;
        let name = c_string("Frame Desktop")?;
        let create = (*overlay).CreateDashboardOverlay.context("CreateDashboardOverlay missing")?;
        let overlay_err = create(
            key.as_ptr() as *mut _,
            name.as_ptr() as *mut _,
            &mut handle,
            &mut thumb,
        );
        if overlay_err != sys::EVROverlayError_VROverlayError_None {
            sys::VR_ShutdownInternal();
            bail!("create dashboard overlay failed ({overlay_err})");
        }
        let identify = (*apps).IdentifyApplication.context("IdentifyApplication missing")?;
        let _ = identify(std::process::id(), key.as_ptr() as *mut _);
        let vr = Vr { overlay, apps, handle };
        if let Some(set_width) = (*overlay).SetOverlayWidthInMeters {
            let _ = set_width(handle, 2.0);
        }
        if let Some(set_curve) = (*overlay).SetOverlayCurvature {
            let _ = set_curve(handle, 0.25);
        }
        let _ = thumb;
        register_manifest(&vr)?;
        crate::devlog::action("steamvr overlay connected");
        Ok(vr)
    }
}

fn register_manifest(vr: &Vr) -> Result<()> {
    let exe = std::env::current_exe().context("current exe")?;
    let dir = exe.parent().context("exe directory")?;
    let path = dir.join("framedesktop.vrmanifest");
    let (tile, capsule) = crate::brand::install_sidecar_art(dir)?;
    let json = manifest_json(
        &exe.display().to_string(),
        &tile.display().to_string(),
        &capsule.display().to_string(),
    );
    std::fs::write(&path, json).with_context(|| format!("write {}", path.display()))?;
    let c_path = c_string(&path.display().to_string())?;
    unsafe {
        let add = (*vr.apps).AddApplicationManifest.context("AddApplicationManifest missing")?;
        let err = add(c_path.as_ptr() as *mut _, false);
        if err != sys::EVRApplicationError_VRApplicationError_None {
            crate::devlog::error(format!("overlay manifest register failed ({err})"));
        } else {
            crate::devlog::action(format!("overlay manifest registered {}", path.display()));
        }
    }
    Ok(())
}

fn gpu_texture(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            // Render target so the cursor can be drawn into it.
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        texture.context("overlay texture")
    }
}

fn upload_card(context: &ID3D11DeviceContext, texture: &ID3D11Texture2D) {
    let mut pixels = vec![0u8; (CARD_WIDTH as usize) * (CARD_HEIGHT as usize) * 4];
    for y in 0..CARD_HEIGHT {
        for x in 0..CARD_WIDTH {
            let px = test_card_pixel(x, y);
            let i = ((y as usize) * (CARD_WIDTH as usize) + (x as usize)) * 4;
            pixels[i..i + 4].copy_from_slice(&px);
        }
    }
    unsafe {
        context.UpdateSubresource(texture, 0, None, pixels.as_ptr() as *const _, CARD_WIDTH * 4, 0);
    }
}

fn submit(vr: &Vr, texture: &ID3D11Texture2D, context: &ID3D11DeviceContext) {
    unsafe {
        context.Flush();
        let mut tex = sys::Texture_t {
            handle: texture as *const _ as *mut _,
            eType: sys::ETextureType_TextureType_DirectX,
            eColorSpace: sys::EColorSpace_ColorSpace_Gamma,
        };
        if let Some(set) = (*vr.overlay).SetOverlayTexture {
            let err = set(vr.handle, &mut tex);
            if err != sys::EVROverlayError_VROverlayError_None {
                crate::devlog::error(format!("set overlay texture failed ({err})"));
            }
        }
    }
}

fn active(vr: &Vr) -> bool {
    unsafe {
        match (*vr.overlay).IsActiveDashboardOverlay {
            Some(is_active) => is_active(vr.handle),
            None => true,
        }
    }
}

fn set_mouse_scale(vr: &Vr, width: u32, height: u32) {
    unsafe {
        if let Some(set) = (*vr.overlay).SetOverlayMouseScale {
            let mut scale = sys::HmdVector2_t { v: [width as f32, height as f32] };
            let _ = set(vr.handle, &mut scale);
        }
    }
}

fn poll_input(vr: &Vr, width: u32, height: u32, origin_x: i32, origin_y: i32) -> bool {
    let mut quit = false;
    unsafe {
        let Some(poll) = (*vr.overlay).PollNextOverlayEvent else { return false };
        loop {
            let mut event = sys::VREvent_t::default();
            if !poll(vr.handle, &mut event, std::mem::size_of::<sys::VREvent_t>() as u32) {
                break;
            }
            match event.eventType {
                x if x == sys::EVREventType_VREvent_Quit as u32 => {
                    crate::devlog::action("steamvr quit, overlay disconnecting");
                    crate::state::note_steamvr_closed();
                    quit = true;
                }
                x if x == sys::EVREventType_VREvent_MouseMove as u32 => {
                    let (x, y) = mouse_pixel(event.data.mouse.x, event.data.mouse.y, width, height);
                    let _ = apply_mouse(
                        MonitorRect {
                            left: origin_x,
                            top: origin_y,
                            width,
                            height,
                            source_width: width,
                            source_height: height,
                        },
                        &MouseMove { x, y },
                    );
                }
                x if x == sys::EVREventType_VREvent_MouseButtonDown as u32
                    || x == sys::EVREventType_VREvent_MouseButtonUp as u32 =>
                {
                    let down = event.eventType == sys::EVREventType_VREvent_MouseButtonDown as u32;
                    let button = match event.data.mouse.button {
                        x if x == sys::EVRMouseButton_VRMouseButton_Right as u32 => BUTTON_RIGHT,
                        x if x == sys::EVRMouseButton_VRMouseButton_Middle as u32 => BUTTON_MIDDLE,
                        _ => BUTTON_LEFT,
                    };
                    let _ = apply_button(&Button { button, down });
                }
                x if x == sys::EVREventType_VREvent_ScrollDiscrete as u32
                    || x == sys::EVREventType_VREvent_ScrollSmooth as u32 =>
                {
                    let _ = apply_wheel(&Wheel {
                        delta: (event.data.scroll.ydelta * 120.0) as i16,
                        h_delta: (event.data.scroll.xdelta * 120.0) as i16,
                    });
                }
                _ => {}
            }
        }
    }
    quit
}

fn device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    unsafe {
        let mut device = None;
        let mut context = None;
        windows::Win32::Graphics::Direct3D11::D3D11CreateDevice(
            None,
            windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[
                windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_1,
                windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
            ]),
            windows::Win32::Graphics::Direct3D11::D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .context("D3D11CreateDevice")?;
        Ok((device.context("device")?, context.context("context")?))
    }
}

/// Blocks until `stop` or SteamVR quits. Retries while SteamVR is not up.
pub fn run(stop: Arc<std::sync::atomic::AtomicBool>, lines: Arc<Mutex<Vec<String>>>, card: bool) -> Result<()> {
    while !stop.load(Ordering::Relaxed) {
        match connect() {
            Ok(vr) => {
                if let Ok(mut guard) = lines.lock() {
                    guard.push("SteamVR overlay connected".into());
                    guard.push(if card {
                        "test card tab: compare with Steam desktop".into()
                    } else {
                        "dashboard tab shows the desktop".into()
                    });
                    guard.push("audio: Steam Streaming Speakers and Microphone".into());
                }
                if let Err(err) = pump(&vr, &stop, card) {
                    crate::devlog::error(format!("overlay: {err:#}"));
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            Err(err) => {
                crate::devlog::action(format!("overlay waiting for SteamVR: {err:#}"));
                if let Ok(mut guard) = lines.lock() {
                    guard.push(format!("waiting for SteamVR: {err:#}"));
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Ok(())
}

fn pump(vr: &Vr, stop: &std::sync::atomic::AtomicBool, card: bool) -> Result<()> {
    if card {
        let (device, context) = device()?;
        let texture = gpu_texture(&device, CARD_WIDTH, CARD_HEIGHT)?;
        upload_card(&context, &texture);
        set_mouse_scale(vr, CARD_WIDTH, CARD_HEIGHT);
        crate::devlog::action(format!("overlay test card {CARD_WIDTH}x{CARD_HEIGHT}"));
        while !stop.load(Ordering::Relaxed) {
            if poll_input(vr, CARD_WIDTH, CARD_HEIGHT, 0, 0) {
                stop.store(true, Ordering::Relaxed);
                return Ok(());
            }
            if active(vr) {
                submit(vr, &texture, &context);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        return Ok(());
    }

    let mut capture = Capture::open()?;
    let texture = gpu_texture(&capture.device, capture.width, capture.height)?;
    let mut cursor_painter = crate::cursorpaint::CursorPainter::new(&capture.device);
    set_mouse_scale(vr, capture.width, capture.height);
    crate::devlog::action(format!(
        "overlay desktop {}x{} cursor_on_gpu={}",
        capture.width,
        capture.height,
        cursor_painter.on_gpu()
    ));
    while !stop.load(Ordering::Relaxed) {
        if poll_input(vr, capture.width, capture.height, capture.origin_x, capture.origin_y) {
            stop.store(true, Ordering::Relaxed);
            return Ok(());
        }
        if !active(vr) {
            std::thread::sleep(Duration::from_millis(30));
            continue;
        }
        let frame = capture.acquire()?;
        let Some(frame) = frame else { continue };
        unsafe {
            capture.context.CopyResource(&texture, &frame);
        }
        capture.release();
        let cursor = capture.cursor();
        if let Err(err) = cursor_painter.paint(
            &capture.device,
            &capture.context,
            &texture,
            capture.width,
            capture.height,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            &cursor,
        ) {
            crate::devlog::error(format!("overlay cursor: {err:#}"));
        }
        submit(vr, &texture, &capture.context);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_mode_does_not_pause_capture() {
        assert!(should_pause_capture(true, false));
        assert!(!should_pause_capture(true, true));
        assert!(!should_pause_capture(false, true));
    }

    #[test]
    fn mouse_pixels_clamp_to_the_monitor() {
        assert_eq!(mouse_pixel(10.4, 20.6, 100, 50), (10, 21));
        assert_eq!(mouse_pixel(-4.0, 80.0, 100, 50), (0, 49));
    }

    #[test]
    fn blend_respects_alpha() {
        let mut dst = [10, 20, 30, 255];
        blend_bgra(&mut dst, &[0, 0, 0, 0]);
        assert_eq!(dst, [10, 20, 30, 255]);
        blend_bgra(&mut dst, &[255, 0, 0, 255]);
        assert_eq!(dst, [255, 0, 0, 255]);
        let mut dst = [0, 0, 0, 255];
        blend_bgra(&mut dst, &[255, 255, 255, 128]);
        assert!(dst[0] > 100 && dst[0] < 160);
        assert_eq!(dst[3], 255);
    }

    #[test]
    fn test_card_is_opaque_and_not_flat() {
        let a = test_card_pixel(1, 1);
        let b = test_card_pixel(1, 121);
        assert_eq!(a[3], 255);
        assert_ne!(a, b);
    }

    #[test]
    fn manifest_is_an_overlay_app() {
        let json = manifest_json(
            r"C:\Program Files\FrameDesktop\FrameDesktop.exe",
            r"C:\Program Files\FrameDesktop\frame-desktop-tile.png",
            r"C:\Program Files\FrameDesktop\frame-desktop-capsule.png",
        );
        assert!(json.contains("\"is_dashboard_overlay\": true"));
        assert!(json.contains("--overlay"));
        assert!(json.contains("framedesktop.desktop"));
        assert!(json.contains("C:\\\\Program Files\\\\FrameDesktop\\\\FrameDesktop.exe"));
        assert!(json.contains("frame-desktop-tile.png"));
        assert!(json.contains("\"image_path_capsule\":"));
        assert!(json.contains("frame-desktop-capsule.png"));
    }
}
