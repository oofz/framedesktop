//! Desktop Duplication of the primary monitor.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, QueryDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, HMODULE, WIN32_ERROR};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

/// A short duplication wait rounds up to the 15.6 ms system tick, so a 1 ms
/// wait on a still desktop held a finished frame for a whole tick, and the
/// SteamVR scene's 8 ms wait missed every other 144 Hz frame. A 1 ms timer
/// for this process makes the waits mean what they say. Windows ignores the
/// request for a process without a visible window unless it opts out, and
/// it also runs such a process in efficiency mode, where an isolated desktop
/// update took 22 ms from encoder submit to output instead of 5.
fn fine_timer() {
    use windows::Win32::System::Threading::*;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION | power_throttle_mask(),
            StateMask: 0,
        };
        let kept = unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                std::ptr::addr_of!(state).cast(),
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
        };
        let result = unsafe { windows::Win32::Media::timeBeginPeriod(1) };
        crate::devlog::action(format!("timer resolution 1 ms result={result} kept_when_hidden={}", kept.is_ok()));
    });
}

/// `--dev` FRAME_DESKTOP_ECO=1 leaves efficiency mode allowed, to measure it.
fn power_throttle_mask() -> u32 {
    match crate::devknob::dev_knob("FRAME_DESKTOP_ECO") {
        Some(1) => 0,
        _ => windows::Win32::System::Threading::PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    }
}

#[derive(Clone, Debug)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub left: i32,
    pub top: i32,
    pub primary: bool,
}

/// Latest hardware cursor from Desktop Duplication (Q4 step 1).
#[derive(Clone, Debug)]
pub struct CursorFrame {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    pub hot_x: i32,
    pub hot_y: i32,
    pub shape_type: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub shape: Vec<u8>,
}

pub struct Capture {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    duplication: Option<IDXGIOutputDuplication>,
    recreate_after: Option<Instant>,
    duplication_lost: bool,
    last_recreate_err: Option<String>,
    pub width: u32,
    pub height: u32,
    pub enc_width: u32,
    pub enc_height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub hdr: bool,
    pub hdr_space: DXGI_COLOR_SPACE_TYPE,
    pub refresh_hz: u32,
    pub monitor_index: usize,
    cursor: CursorFrame,
    shape_buffer: Vec<u8>,
    /// From the last acquired frame: desktop presents folded into it, and
    /// whether the image changed at all (false when only the pointer moved).
    pub accumulated: u32,
    pub image_changed: bool,
}

impl Capture {
    pub fn open() -> Result<Self> {
        Self::open_for(crate::state::MONITOR_INDEX.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn open_for(index: usize) -> Result<Self> {
        fine_timer();
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let (adapter, output) = output_at(&factory, index)?;
            let output1: IDXGIOutput1 = output.cast().context("IDXGIOutput1")?;
            let desc = output.GetDesc()?;
            let rect = desc.DesktopCoordinates;
            let width = (rect.right - rect.left).max(2) as u32;
            let height = (rect.bottom - rect.top).max(2) as u32;
            let (hdr, hdr_space) = hdr_space(&output);
            let mut device = None;
            let mut context = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                flags,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("D3D11CreateDevice")?;
            let device = device.context("device")?;
            let context = context.context("context")?;
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            let duplication = output1
                .DuplicateOutput(&device)
                .context("Desktop Duplication failed. Another capture may already own the output.")?;
            let (enc_width, enc_height) = encoder_size(width, height);
            let refresh_hz = mode_refresh_hz(&desc).or_else(|| duplication_refresh_hz(&duplication)).unwrap_or_else(|| {
                crate::devlog::error("monitor refresh rate unknown from display settings and duplication, assuming 60 Hz until the next capture open");
                60
            });
            crate::devlog::action(format!(
                "monitors enumerated count={} selected={} refresh={}hz",
                enumerate_monitors().len(),
                index,
                refresh_hz
            ));
            Ok(Self {
                device,
                context,
                duplication: Some(duplication),
                recreate_after: None,
                duplication_lost: false,
                last_recreate_err: None,
                width,
                height,
                enc_width,
                enc_height,
                origin_x: rect.left,
                origin_y: rect.top,
                hdr,
                hdr_space,
                refresh_hz,
                monitor_index: index,
                cursor: CursorFrame {
                    x: 0,
                    y: 0,
                    visible: false,
                    hot_x: 0,
                    hot_y: 0,
                    shape_type: 0,
                    width: 0,
                    height: 0,
                    pitch: 0,
                    shape: Vec::new(),
                },
                shape_buffer: vec![0u8; 64 * 1024],
                accumulated: 0,
                image_changed: false,
            })
        }
    }

    pub fn acquire(&mut self) -> Result<Option<ID3D11Texture2D>> {
        self.acquire_within(8)
    }

    /// Waits at most `timeout_ms` for a changed desktop frame.
    pub fn acquire_within(&mut self, timeout_ms: u32) -> Result<Option<ID3D11Texture2D>> {
        if self.duplication.is_none() {
            if self.recreate_after.is_some_and(|at| Instant::now() < at) {
                return Ok(None);
            }
            self.recreate_duplication();
            if self.duplication.is_none() {
                return Ok(None);
            }
        }
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let acquire_res = self
                .duplication
                .as_ref()
                .expect("duplication checked above")
                .AcquireNextFrame(timeout_ms, &mut info, &mut resource);
            match acquire_res {
                Ok(()) => {
                    if self.duplication_lost {
                        self.duplication_lost = false;
                        self.last_recreate_err = None;
                        crate::devlog::action("desktop duplication recovered");
                    }
                }
                Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                // A monitor sleep, lock screen, fullscreen switch, or UAC drops
                // the duplication and can invalidate `IDXGIOutput1`. Drop the
                // old duplication, refresh the DXGI factory/output, and retry
                // with backoff instead of spinning at 144 Hz.
                Err(err) if err.code() == DXGI_ERROR_ACCESS_LOST => {
                    if !self.duplication_lost {
                        self.duplication_lost = true;
                        crate::devlog::action("desktop duplication access lost, recreating");
                    }
                    self.drop_duplication_and_backoff();
                    return Ok(None);
                }
                Err(err) => {
                    let msg = format!("{err}");
                    if self.last_recreate_err.as_deref() != Some(msg.as_str()) {
                        self.last_recreate_err = Some(msg);
                        crate::devlog::action(format!("acquire frame error, recreating: {err}"));
                    }
                    self.duplication_lost = true;
                    self.drop_duplication_and_backoff();
                    return Ok(None);
                }
            }
            self.accumulated = info.AccumulatedFrames;
            self.image_changed = info.LastPresentTime != 0;
            // Hardware cursor arrives separately from the desktop image (Q4).
            // A frame that did not move the pointer reports Visible false and
            // a zero position. Keep the last real sample so a still cursor
            // stays on the headset instead of flashing off.
            let held = hold_pointer(
                HeldPointer { x: self.cursor.x, y: self.cursor.y, visible: self.cursor.visible },
                info.LastMouseUpdateTime,
                info.PointerPosition.Visible.as_bool(),
                info.PointerPosition.Position.x - self.origin_x,
                info.PointerPosition.Position.y - self.origin_y,
            );
            self.cursor.visible = held.visible;
            self.cursor.x = held.x;
            self.cursor.y = held.y;
            if info.PointerShapeBufferSize > 0 {
                let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                let mut required = 0u32;
                if (self.shape_buffer.len() as u32) < info.PointerShapeBufferSize {
                    self.shape_buffer.resize(info.PointerShapeBufferSize as usize, 0);
                }
                let buffer = self.shape_buffer.as_mut_slice();
                if let Some(dup) = self.duplication.as_ref() {
                    if dup
                        .GetFramePointerShape(
                            buffer.len() as u32,
                            buffer.as_mut_ptr() as *mut _,
                            &mut required,
                            &mut shape_info,
                        )
                        .is_ok()
                    {
                        let used = (required as usize).min(buffer.len());
                        self.cursor.shape_type = shape_info.Type;
                        self.cursor.width = shape_info.Width;
                        self.cursor.height = shape_info.Height;
                        self.cursor.pitch = shape_info.Pitch;
                        self.cursor.hot_x = shape_info.HotSpot.x;
                        self.cursor.hot_y = shape_info.HotSpot.y;
                        self.cursor.shape = buffer[..used].to_vec();
                        crate::devlog::action(format!(
                            "cursor shape type={} {}x{} hot={},{}",
                            shape_info.Type, shape_info.Width, shape_info.Height, shape_info.HotSpot.x, shape_info.HotSpot.y
                        ));
                    }
                }
            }
            let resource = resource.context("duplication frame had no resource")?;
            let texture: ID3D11Texture2D = resource.cast().context("duplication texture")?;
            Ok(Some(texture))
        }
    }

    pub fn cursor(&self) -> CursorFrame {
        self.cursor.clone()
    }

    pub fn release(&self) {
        if let Some(dup) = self.duplication.as_ref() {
            unsafe {
                let _ = dup.ReleaseFrame();
            }
        }
    }

    fn drop_duplication_and_backoff(&mut self) {
        if let Some(old) = self.duplication.take() {
            unsafe {
                let _ = old.ReleaseFrame();
            }
            drop(old);
        }
        self.recreate_after = Some(Instant::now() + Duration::from_millis(250));
    }

    /// Rebuilds the DXGI output and duplication after an access loss. Dropping
    /// the old `IDXGIOutputDuplication` and re-creating `IDXGIFactory1` before
    /// `DuplicateOutput` is required so monitor sleep / desktop switches do not
    /// leave a stale `IDXGIOutput1` that returns `DXGI_ERROR_ACCESS_LOST` forever.
    fn recreate_duplication(&mut self) {
        if let Some(old) = self.duplication.take() {
            unsafe {
                let _ = old.ReleaseFrame();
            }
            drop(old);
        }
        let result: Result<IDXGIOutputDuplication> = (|| unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let (_adapter, output) = output_at(&factory, self.monitor_index)?;
            let output1: IDXGIOutput1 = output.cast().context("IDXGIOutput1")?;
            if let Ok(desc) = output.GetDesc() {
                let rect = desc.DesktopCoordinates;
                self.origin_x = rect.left;
                self.origin_y = rect.top;
                self.refresh_hz = refresh_hz(&desc);
            }
            output1
                .DuplicateOutput(&self.device)
                .context("DuplicateOutput")
        })();
        match result {
            Ok(duplication) => {
                self.duplication = Some(duplication);
                self.recreate_after = None;
            }
            Err(err) => {
                let msg = format!("{err:#}");
                if self.last_recreate_err.as_deref() != Some(msg.as_str()) {
                    self.last_recreate_err = Some(msg);
                    crate::devlog::error(format!("recreate duplication: {err:#}"));
                }
                self.recreate_after = Some(Instant::now() + Duration::from_millis(250));
            }
        }
    }
}

/// All attached outputs in enumeration order (W4).
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut out = Vec::new();
    let names = friendly_monitor_names();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return out;
        };
        let mut adapter_index = 0u32;
        loop {
            let Ok(adapter) = factory.EnumAdapters(adapter_index) else { break };
            let mut output_index = 0u32;
            loop {
                let Ok(output) = adapter.EnumOutputs(output_index) else { break };
                if let Ok(desc) = output.GetDesc() {
                    if desc.AttachedToDesktop.as_bool() {
                        let rect = desc.DesktopCoordinates;
                        let name: Vec<u16> = desc.DeviceName.iter().take_while(|c| **c != 0).copied().collect();
                        let raw = String::from_utf16_lossy(&name);
                        out.push(MonitorInfo {
                            index: out.len(),
                            name: monitor_label(&raw, names.iter().find(|(gdi, _)| gdi.eq_ignore_ascii_case(&raw)).map(|(_, name)| name.as_str())),
                            width: (rect.right - rect.left).max(0) as u32,
                            height: (rect.bottom - rect.top).max(0) as u32,
                            refresh_hz: refresh_hz(&desc),
                            left: rect.left,
                            top: rect.top,
                            primary: rect.left <= 0 && rect.top <= 0,
                        });
                    }
                }
                output_index += 1;
            }
            adapter_index += 1;
        }
    }
    out
}

/// A second output on the device that already owns the scene.
pub fn open_shared(device: &ID3D11Device, context: &ID3D11DeviceContext, index: usize) -> Result<Capture> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let (_adapter, output) = output_at(&factory, index)?;
        let output1: IDXGIOutput1 = output.cast().context("IDXGIOutput1")?;
        let desc = output.GetDesc()?;
        let rect = desc.DesktopCoordinates;
        let width = (rect.right - rect.left).max(2) as u32;
        let height = (rect.bottom - rect.top).max(2) as u32;
        let (hdr, hdr_space) = hdr_space(&output);
        let duplication = output1.DuplicateOutput(device).context("Desktop Duplication failed for an added screen.")?;
        let (enc_width, enc_height) = encoder_size(width, height);
        let refresh_hz = refresh_hz(&desc);
        crate::devlog::action(format!("added screen monitor={index} {width}x{height} refresh={refresh_hz}hz"));
        Ok(Capture {
            device: device.clone(),
            context: context.clone(),
            duplication: Some(duplication),
            recreate_after: None,
            duplication_lost: false,
            last_recreate_err: None,
            width,
            height,
            enc_width,
            enc_height,
            origin_x: rect.left,
            origin_y: rect.top,
            hdr,
            hdr_space,
            refresh_hz,
            monitor_index: index,
            cursor: CursorFrame {
                x: 0,
                y: 0,
                visible: false,
                hot_x: 0,
                hot_y: 0,
                shape_type: 0,
                width: 0,
                height: 0,
                pitch: 0,
                shape: Vec::new(),
            },
            shape_buffer: vec![0u8; 64 * 1024],
            accumulated: 0,
            image_changed: false,
        })
    }
}

/// Windows monitor name when the display reports one, otherwise `Display N`.
pub fn monitor_label(device_name: &str, friendly: Option<&str>) -> String {
    if let Some(name) = friendly.map(str::trim).filter(|name| !name.is_empty()) {
        return name.to_string();
    }
    let tail = device_name.rsplit('\\').next().unwrap_or(device_name);
    let number = tail.trim_start_matches("DISPLAY");
    if number.is_empty() || number == tail {
        "Display".to_string()
    } else {
        format!("Display {number}")
    }
}

fn friendly_monitor_names() -> Vec<(String, String)> {
    unsafe {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        let _ = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            std::ptr::null_mut(),
            &mut mode_count,
            std::ptr::null_mut(),
            None,
        );
        if path_count == 0 {
            return Vec::new();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count.max(1) as usize];
        let err = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        );
        if err != ERROR_SUCCESS && err != WIN32_ERROR(0) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for path in paths.iter().take(path_count as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                viewGdiDeviceName: [0; 32],
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                continue;
            }
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut target.header) != 0 {
                continue;
            }
            let gdi = utf16_text(&source.viewGdiDeviceName);
            let friendly = utf16_text(&target.monitorFriendlyDeviceName);
            if !gdi.is_empty() && !friendly.is_empty() {
                out.push((gdi, friendly));
            }
        }
        out
    }
}

fn utf16_text(chars: &[u16]) -> String {
    let end = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..end]).trim().to_string()
}

fn output_at(factory: &IDXGIFactory1, want: usize) -> Result<(IDXGIAdapter, IDXGIOutput)> {
    unsafe {
        let mut count = 0usize;
        let mut fallback = None;
        let mut index = 0u32;
        loop {
            let adapter = match factory.EnumAdapters(index) {
                Ok(adapter) => adapter,
                Err(_) => break,
            };
            let mut output_index = 0u32;
            loop {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(output) => output,
                    Err(_) => break,
                };
                let desc = output.GetDesc()?;
                let rect = desc.DesktopCoordinates;
                if desc.AttachedToDesktop.as_bool() && rect.right > rect.left && rect.bottom > rect.top {
                    let pair = (adapter.clone(), output);
                    if count == want {
                        return Ok(pair);
                    }
                    if fallback.is_none() {
                        fallback = Some(pair);
                    }
                    count += 1;
                }
                output_index += 1;
            }
            index += 1;
        }
        fallback.context("no attached monitor")
    }
}

/// The output's current refresh rate, for listing monitors.
fn refresh_hz(desc: &DXGI_OUTPUT_DESC) -> u32 {
    mode_refresh_hz(desc).unwrap_or(60)
}

/// Refresh rate of the duplicated output's mode, rounded to whole Hz
/// (a 59.94 Hz mode is 60000/1001).
fn duplication_refresh_hz(duplication: &IDXGIOutputDuplication) -> Option<u32> {
    let desc = unsafe { duplication.GetDesc() };
    let rate = desc.ModeDesc.RefreshRate;
    (rate.Denominator != 0 && rate.Numerator / rate.Denominator > 1).then(|| (rate.Numerator + rate.Denominator / 2) / rate.Denominator)
}

fn mode_refresh_hz(desc: &DXGI_OUTPUT_DESC) -> Option<u32> {
    unsafe {
        use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
        let name: Vec<u16> = desc.DeviceName.iter().copied().collect();
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if EnumDisplaySettingsW(windows::core::PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool()
            && mode.dmDisplayFrequency > 1
        {
            Some(mode.dmDisplayFrequency)
        } else {
            None
        }
    }
}

/// Stream at native monitor size; the decoder limit replaces the old
/// 3840 long-edge cap (kept only as a safety bound at 8192).
pub fn encoder_size(width: u32, height: u32) -> (u32, u32) {
    let width = width.max(2) & !1;
    let height = height.max(2) & !1;
    let long = width.max(height);
    if long <= 8192 {
        return (width, height);
    }
    let scale = 8192.0 / long as f32;
    (
        ((width as f32 * scale).round() as u32).max(2) & !1,
        ((height as f32 * scale).round() as u32).max(2) & !1,
    )
}

fn hdr_space(output: &IDXGIOutput) -> (bool, DXGI_COLOR_SPACE_TYPE) {
    unsafe {
        let Ok(output6) = output.cast::<IDXGIOutput6>() else {
            return (false, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        };
        let Ok(desc) = output6.GetDesc1() else {
            return (false, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        };
        let space = desc.ColorSpace;
        let hdr = space == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
            || space == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
            || space == DXGI_COLOR_SPACE_RGB_STUDIO_G2084_NONE_P2020
            || space == DXGI_COLOR_SPACE_RGB_STUDIO_G22_NONE_P2020
            || space == DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P2020;
        (hdr, space)
    }
}

/// Last pointer sample. Desktop Duplication clears the pointer on any
/// frame that did not move it, so the capture loop holds this across those
/// frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldPointer {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}

/// Keep a still cursor. `mouse_update_time` is zero when this desktop frame
/// did not change the pointer. A non-zero time with `visible` false means
/// the pointer really left the output or was hidden.
pub fn hold_pointer(current: HeldPointer, mouse_update_time: i64, visible: bool, x: i32, y: i32) -> HeldPointer {
    if mouse_update_time == 0 {
        return current;
    }
    if !visible {
        return HeldPointer { visible: false, ..current };
    }
    HeldPointer { x, y, visible: true }
}

pub fn format_name(format: DXGI_FORMAT) -> String {
    let name = match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => "B8G8R8A8_UNORM",
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => "B8G8R8A8_UNORM_SRGB",
        DXGI_FORMAT_R8G8B8A8_UNORM => "R8G8B8A8_UNORM",
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => "R8G8B8A8_UNORM_SRGB",
        DXGI_FORMAT_R16G16B16A16_FLOAT => "R16G16B16A16_FLOAT",
        DXGI_FORMAT_R10G10B10A2_UNORM => "R10G10B10A2_UNORM",
        _ => "DXGI_FORMAT",
    };
    format!("{name}({})", format.0)
}

pub fn space_name(space: DXGI_COLOR_SPACE_TYPE) -> String {
    let name = if space == DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 {
        "RGB_FULL_G22_NONE_P709"
    } else if space == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
        "RGB_FULL_G2084_NONE_P2020"
    } else if space == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709 {
        "RGB_FULL_G10_NONE_P709"
    } else {
        "COLOR_SPACE"
    };
    format!("{name}({})", space.0)
}

#[cfg(test)]
mod tests {
    use super::{hold_pointer, monitor_label, HeldPointer};

    #[test]
    fn device_path_becomes_display_number_without_a_friendly_name() {
        assert_eq!(monitor_label(r"\\.\DISPLAY1", None), "Display 1");
        assert_eq!(monitor_label(r"\\.\DISPLAY2", Some("")), "Display 2");
        assert_eq!(monitor_label(r"\\.\DISPLAY1", Some("Gaming Monitor")), "Gaming Monitor");
    }

    #[test]
    fn a_still_pointer_stays_visible_until_the_mouse_actually_changes() {
        let shown = HeldPointer { x: 400, y: 220, visible: true };
        assert_eq!(hold_pointer(shown, 0, false, 0, 0), shown);
        assert_eq!(
            hold_pointer(shown, 50, true, 410, 230),
            HeldPointer { x: 410, y: 230, visible: true }
        );
        assert_eq!(
            hold_pointer(shown, 50, false, 0, 0),
            HeldPointer { x: 400, y: 220, visible: false }
        );
    }

    /// How long a short duplication wait really blocks on a still desktop.
    #[test]
    #[ignore]
    fn short_acquire_waits_on_a_still_desktop() {
        let mut capture = super::Capture::open().expect("capture");
        for timeout in [0u32, 1, 2, 4, 8] {
            let mut took = Vec::new();
            for _ in 0..40 {
                let at = std::time::Instant::now();
                if capture.acquire_within(timeout).expect("acquire").is_some() {
                    capture.release();
                    continue;
                }
                took.push(at.elapsed().as_secs_f64() * 1000.0);
            }
            took.sort_by(f64::total_cmp);
            if let (Some(low), Some(high)) = (took.first(), took.last()) {
                println!("acquire timeout={timeout} ms: samples={} min={low:.2} median={:.2} max={high:.2}", took.len(), took[took.len() / 2]);
            }
        }
    }
}
