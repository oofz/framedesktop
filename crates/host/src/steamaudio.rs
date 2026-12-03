//! Standalone borrows the Steam streaming endpoints that are already installed.
//!
//! Playback: while the audio route is Headset, the Windows default output
//! becomes Steam Streaming Speakers and the loopback captures that device.
//! Microphone: headset audio is rendered into the Steam Streaming Microphone
//! playback endpoint, and the Windows default input becomes the matching
//! capture endpoint, so voice apps on Default hear the headset.
//! The previous defaults are put back when the headset disconnects.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use windows::core::{IUnknown, Interface, GUID, PCWSTR};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};

use crate::micrender::{self, is_steam_mic, is_steam_speakers};

/// `CPolicyConfigClient`.
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
/// `IPolicyConfig` (Vista layout). `SetDefaultEndpoint` is vtable slot 13.
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
/// Same method order on the Windows 10 interface.
const IID_POLICY_CONFIG_WIN10: GUID = GUID::from_u128(0xca286fc3_91fd_42c3_8e9b_caafa66242e3);

const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

struct Saved {
    render: Option<[Option<String>; 3]>,
    capture: Option<[Option<String>; 3]>,
}

static PRIOR: Mutex<Option<Saved>> = Mutex::new(None);
static HELD: AtomicU32 = AtomicU32::new(0);

/// Holds the Steam defaults until dropped.
pub struct Session;

impl Session {
    pub fn adopt() -> Self {
        if HELD.fetch_add(1, Ordering::SeqCst) == 0 {
            adopt_devices();
        }
        Session
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if HELD.fetch_sub(1, Ordering::SeqCst) == 1 {
            restore();
        }
    }
}

/// Put the saved defaults back. Safe to call when nothing was adopted.
pub fn restore() {
    let saved = PRIOR.lock().ok().and_then(|mut guard| guard.take());
    let Some(saved) = saved else {
        return;
    };
    if let Some(roles) = saved.render {
        restore_roles(&roles);
        crate::devlog::action("playback default restored");
    }
    if let Some(roles) = saved.capture {
        restore_roles(&roles);
        crate::devlog::action("microphone default restored");
    }
}

/// Render endpoint id for Steam Streaming Speakers, when that device is active.
pub fn speaker_render_id() -> Option<String> {
    micrender::endpoints()
        .into_iter()
        .find(|(_, name)| is_steam_speakers(name))
        .map(|(id, _)| id)
}

pub fn headset_route() -> bool {
    let route = crate::state::AUDIO_ROUTE.lock().map(|guard| guard.clone()).unwrap_or_default();
    route.is_empty() || route == "headset"
}

fn adopt_devices() {
    if let Some((id, name)) = find_render(is_steam_speakers) {
        let prior = snapshot(eRender);
        remember(true, prior.clone());
        // Headset routing moves every playback role onto Steam Streaming
        // Speakers. Headset and PC, and This PC, move only the
        // communications role so voice follows the headset and games stay
        // on the PC speakers.
        let pointed = if headset_route() {
            apply_default(&id, &prior)
        } else if prior[2].as_deref() == Some(id.as_str()) {
            Ok(())
        } else {
            set_default(&id, eCommunications)
        };
        match pointed {
            Ok(()) => crate::devlog::action(format!("playback default is {name}")),
            Err(err) => crate::devlog::error(format!("playback default: {err:#}")),
        }
    } else {
        crate::devlog::action("steam speakers endpoint is not installed");
    }
    if let Some((id, name)) = find_capture(is_steam_mic) {
        let prior = snapshot(eCapture);
        remember(false, prior.clone());
        match apply_default(&id, &prior) {
            Ok(()) => crate::devlog::action(format!("microphone default is {name}")),
            Err(err) => crate::devlog::error(format!("microphone default: {err:#}")),
        }
    } else {
        crate::devlog::action("steam microphone endpoint is not installed");
    }
}

fn remember(render: bool, prior: [Option<String>; 3]) {
    let Ok(mut guard) = PRIOR.lock() else { return };
    let saved = guard.get_or_insert(Saved { render: None, capture: None });
    if render {
        saved.render = Some(prior);
    } else {
        saved.capture = Some(prior);
    }
}

fn find_render(pred: fn(&str) -> bool) -> Option<(String, String)> {
    micrender::endpoints().into_iter().find(|(_, name)| pred(name))
}

fn find_capture(pred: fn(&str) -> bool) -> Option<(String, String)> {
    micrender::capture_endpoints().into_iter().find(|(_, name)| pred(name))
}

fn snapshot(flow: EDataFlow) -> [Option<String>; 3] {
    ROLES.map(|role| current_id(flow, role))
}

fn apply_default(id: &str, prior: &[Option<String>; 3]) -> anyhow::Result<()> {
    for (index, role) in ROLES.iter().copied().enumerate() {
        if prior[index].as_deref() == Some(id) {
            continue;
        }
        set_default(id, role)?;
    }
    Ok(())
}

fn restore_roles(roles: &[Option<String>; 3]) {
    for (index, id) in roles.iter().enumerate() {
        let Some(id) = id else { continue };
        if let Err(err) = set_default(id, ROLES[index]) {
            crate::devlog::error(format!("restore audio default: {err:#}"));
        }
    }
}

fn current_id(flow: EDataFlow, role: ERole) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(flow, role).ok()?;
        device_id(&device).ok()
    }
}

unsafe fn device_id(device: &IMMDevice) -> anyhow::Result<String> {
    let pwstr = device.GetId()?;
    if pwstr.0.is_null() {
        return Ok(String::new());
    }
    let mut len = 0usize;
    while *pwstr.0.add(len) != 0 {
        len += 1;
    }
    let id = String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len));
    CoTaskMemFree(Some(pwstr.0 as *const _));
    Ok(id)
}

fn set_default(id: &str, role: ERole) -> anyhow::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let unknown: IUnknown = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)?;
        let mut raw = std::ptr::null_mut();
        let hr = unknown.query(&IID_POLICY_CONFIG, &mut raw);
        if hr.is_err() || raw.is_null() {
            let hr = unknown.query(&IID_POLICY_CONFIG_WIN10, &mut raw);
            if hr.is_err() || raw.is_null() {
                anyhow::bail!("audio policy interface unavailable ({hr})");
            }
        }
        let vtable = *(raw as *const *const usize);
        type SetFn = unsafe extern "system" fn(*mut std::ffi::c_void, PCWSTR, i32) -> windows::core::HRESULT;
        type ReleaseFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> u32;
        let set: SetFn = std::mem::transmute(*vtable.add(13));
        let release: ReleaseFn = std::mem::transmute(*vtable.add(2));
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let result = set(raw, PCWSTR(wide.as_ptr()), role.0);
        release(raw);
        result.ok().map_err(|err| anyhow::anyhow!("set default endpoint: {err}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_steam_endpoints_use_the_interface_description() {
        let render = micrender::endpoints();
        let capture = micrender::capture_endpoints();
        let render_names: Vec<_> = render.iter().map(|(_, name)| name.clone()).collect();
        let capture_names: Vec<_> = capture.iter().map(|(_, name)| name.clone()).collect();
        if render_names.iter().all(|name| !name.to_lowercase().contains("steam"))
            && capture_names.iter().all(|name| !name.to_lowercase().contains("steam"))
        {
            return;
        }
        assert!(
            render_names.iter().any(|name| is_steam_speakers(name)),
            "render {render_names:?}"
        );
        assert!(
            render_names.iter().any(|name| is_steam_mic(name)),
            "render {render_names:?}"
        );
        assert!(
            capture_names.iter().any(|name| is_steam_mic(name)),
            "capture {capture_names:?}"
        );
    }

    #[test]
    fn headset_session_points_defaults_at_steam_and_puts_them_back() {
        let render = micrender::endpoints();
        let capture = micrender::capture_endpoints();
        let Some(speakers) = render.iter().find(|(_, name)| is_steam_speakers(name)) else {
            return;
        };
        let Some(microphone) = capture.iter().find(|(_, name)| is_steam_mic(name)) else {
            return;
        };
        let before_play = current_id(eRender, eConsole);
        let before_mic = current_id(eCapture, eCommunications);
        let previous_route = crate::state::AUDIO_ROUTE.lock().ok().map(|guard| guard.clone()).unwrap_or_default();
        struct PutRoute(String);
        impl Drop for PutRoute {
            fn drop(&mut self) {
                if let Ok(mut route) = crate::state::AUDIO_ROUTE.lock() {
                    *route = self.0.clone();
                }
            }
        }
        let _route = PutRoute(previous_route);
        if let Ok(mut route) = crate::state::AUDIO_ROUTE.lock() {
            *route = "headset".to_string();
        }
        {
            let _session = Session::adopt();
            assert_eq!(current_id(eRender, eConsole).as_deref(), Some(speakers.0.as_str()));
            assert_eq!(current_id(eCapture, eCommunications).as_deref(), Some(microphone.0.as_str()));
        }
        assert_eq!(current_id(eRender, eConsole), before_play);
        assert_eq!(current_id(eCapture, eCommunications), before_mic);

        if let Ok(mut route) = crate::state::AUDIO_ROUTE.lock() {
            *route = "both".to_string();
        }
        let console_before = current_id(eRender, eConsole);
        let comm_before = current_id(eRender, eCommunications);
        {
            let _session = Session::adopt();
            assert_eq!(current_id(eRender, eConsole), console_before);
            assert_eq!(current_id(eRender, eCommunications).as_deref(), Some(speakers.0.as_str()));
            assert_eq!(current_id(eCapture, eCommunications).as_deref(), Some(microphone.0.as_str()));
        }
        assert_eq!(current_id(eRender, eConsole), console_before);
        assert_eq!(current_id(eRender, eCommunications), comm_before);
        assert_eq!(current_id(eCapture, eCommunications), before_mic);
    }
}
