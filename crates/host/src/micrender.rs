//! Headset microphone render on the PC.
//!
//! The uplink transport ends here: mono 48 kHz PCM from the headset is
//! rendered into a playback endpoint. The automatic choice is the Steam
//! Streaming Microphone playback endpoint, which Windows already exposes
//! as the capture device voice apps record. A user-installed virtual cable
//! is the fallback. Without either, [`route_state`] reports
//! `(false, "microphone not routed")` and incoming audio is dropped.
//! Nothing is installed from here.
//!
//! Playback into the virtual mic stays about 10 ms ahead in the device
//! and 30 ms ahead in the queue (`micptt`). Level is `micgain`. The
//! optional rumble cut is `micnoise`. Keys and `cmd=mic_config` are
//! documented on those modules.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE,     AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, DEVICE_STATE_ACTIVE, EDataFlow, eCapture, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_LPWSTR;

#[path = "micgain.rs"]
mod micgain;
#[path = "micnoise.rs"]
mod micnoise;
#[path = "micptt.rs"]
mod micptt;

pub use micgain::voice_gain;
pub use micptt::enqueue_block;

/// `{A45C254E-DF1C-4EFD-8020-67D146A850E0}, 14` — device friendly name.
const PKEY_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};
/// `{B3F8FA53-0004-438E-9003-51A46E139BFC}, 6` — interface description.
/// Steam endpoints store "Steam Streaming Speakers" and
/// "Steam Streaming Microphone" here. The form factor ("Speakers") is shared
/// by both playback devices, so the description is what tells them apart.
const PKEY_DEVICE_DESC: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc),
    pid: 6,
};
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

static ROUTE: Mutex<(bool, String)> = Mutex::new((false, String::new()));
static LEVEL_BITS: AtomicU32 = AtomicU32::new(0);

/// Whether mic audio currently reaches an endpoint, plus a display label.
/// Honest default: not routed.
pub fn route_state() -> (bool, String) {
    match ROUTE.lock() {
        Ok(guard) if guard.0 => (true, guard.1.clone()),
        _ => (false, "microphone not routed".to_string()),
    }
}

fn set_route(routed: bool, label: String) {
    if let Ok(mut guard) = ROUTE.lock() {
        *guard = (routed, label);
    }
}

/// Recent peak input level, 0..1, for the mic test meter.
pub fn level() -> f32 {
    f32::from_bits(LEVEL_BITS.load(Ordering::Relaxed)).clamp(0.0, 1.0)
}

fn set_level(value: f32) {
    LEVEL_BITS.store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

/// Generic name hints that an endpoint belongs to a virtual cable the user
/// installed themselves (never a brand: any such product qualifies).
pub fn is_cable_like(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("cable") || lower.contains("virtual")
}

/// Steam Streaming Microphone, the playback side voice apps record.
pub fn is_steam_mic(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("steam") && lower.contains("microphone")
}

/// Steam Streaming Speakers. The microphone endpoint's form factor is also
/// "Speakers", so a microphone description is never a speaker endpoint.
pub fn is_steam_speakers(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("steam") && lower.contains("speaker") && !lower.contains("microphone")
}

/// Pick an endpoint: explicit settings substring first (case-insensitive),
/// then Steam Streaming Microphone, then a virtual cable.
/// Returns `None` when nothing routable exists.
pub fn choose_endpoint(
    endpoints: &[(String, String)],
    wanted: Option<&str>,
) -> Option<(String, String)> {
    if let Some(wanted) = wanted.map(str::trim).filter(|w| !w.is_empty()) {
        let needle = wanted.to_lowercase();
        if let Some(found) = endpoints
            .iter()
            .find(|(_, name)| name.to_lowercase().contains(&needle))
        {
            return Some(found.clone());
        }
    }
    if let Some(found) = endpoints.iter().find(|(_, name)| is_steam_mic(name)) {
        return Some(found.clone());
    }
    endpoints.iter().find(|(_, name)| is_cable_like(name)).cloned()
}

/// All active render endpoints as `(id, name)`.
pub fn endpoints() -> Vec<(String, String)> {
    list_endpoints(eRender)
}

/// All active capture endpoints as `(id, name)`.
pub fn capture_endpoints() -> Vec<(String, String)> {
    list_endpoints(eCapture)
}

fn list_endpoints(flow: EDataFlow) -> Vec<(String, String)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        enumerate_endpoints(flow).unwrap_or_default()
    }
}

unsafe fn enumerate_endpoints(flow: EDataFlow) -> anyhow::Result<Vec<(String, String)>> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let collection = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
    let count = collection.GetCount()?;
    let mut out = Vec::new();
    for index in 0..count {
        let Ok(device) = collection.Item(index) else { continue };
        let Ok(id) = endpoint_id(&device) else { continue };
        out.push((id.clone(), endpoint_name(&device, &id)));
    }
    Ok(out)
}

unsafe fn endpoint_id(device: &IMMDevice) -> anyhow::Result<String> {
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

/// Steam's description wins over the shared form factor ("Speakers").
unsafe fn endpoint_name(device: &IMMDevice, id: &str) -> String {
    let friendly = read_prop(device, &PKEY_FRIENDLY_NAME).unwrap_or_default();
    let desc = read_prop(device, &PKEY_DEVICE_DESC).unwrap_or_default();
    if desc.to_lowercase().contains("steam") {
        desc
    } else if !friendly.is_empty() {
        friendly
    } else if !desc.is_empty() {
        desc
    } else {
        id.to_string()
    }
}

unsafe fn read_prop(device: &IMMDevice, key: &PROPERTYKEY) -> anyhow::Result<String> {
    // `IPropertyStore` lives behind a windows-crate feature this crate does
    // not enable, so call OpenPropertyStore (IMMDevice vtable slot 4) and
    // IPropertyStore::GetValue (slot 5) through the raw vtables.
    use std::ffi::c_void;
    use windows::core::{HRESULT, Interface};
    type OpenPropertyStoreFn =
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT;
    type GetValueFn =
        unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut PROPVARIANT) -> HRESULT;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

    let raw = Interface::as_raw(device);
    let vtable = *(raw as *const *const usize);
    let open: OpenPropertyStoreFn = std::mem::transmute(*vtable.add(4));
    let mut store: *mut c_void = std::ptr::null_mut();
    open(raw, STGM_READ.0, &mut store).ok()?;
    if store.is_null() {
        anyhow::bail!("endpoint property store unavailable");
    }
    let store_vtable = *(store as *const *const usize);
    let get_value: GetValueFn = std::mem::transmute(*store_vtable.add(5));
    let release: ReleaseFn = std::mem::transmute(*store_vtable.add(2));
    let mut variant = PROPVARIANT::default();
    let result = get_value(store, key, &mut variant);
    let name = if result.is_ok() && variant.Anonymous.Anonymous.vt == VT_LPWSTR {
        let ptr = variant.Anonymous.Anonymous.Anonymous.pwszVal;
        if ptr.0.is_null() {
            String::new()
        } else {
            ptr.to_string().unwrap_or_default()
        }
    } else {
        String::new()
    };
    let _ = PropVariantClear(&mut variant);
    release(store);
    Ok(name)
}

/// Highest absolute sample in a mono block, normalised to 0..1.
pub fn peak_level(mono: &[i16]) -> f32 {
    mono.iter()
        .map(|sample| (f32::from(sample.unsigned_abs()) / 32768.0).min(1.0))
        .fold(0.0f32, f32::max)
}

/// Full-scale samples. Same rail as the one-shot clipping line.
const CLIP_ABS: u16 = 32_760;

/// Peak and clip count over one dev-log window, measured before host gain.
#[cfg(any(feature = "dev", test))]
#[derive(Default)]
struct LevelWindow {
    peak: f32,
    clips: u32,
}

#[cfg(any(feature = "dev", test))]
impl LevelWindow {
    fn observe(&mut self, samples: &[i16]) {
        for sample in samples {
            let abs = sample.unsigned_abs();
            if abs >= CLIP_ABS {
                self.clips = self.clips.saturating_add(1);
            }
            let unit = f32::from(abs) / 32768.0;
            if unit > self.peak {
                self.peak = unit;
            }
        }
    }

    fn peak_dbfs(&self) -> f32 {
        if self.peak <= 0.0 {
            -120.0
        } else {
            20.0 * self.peak.log10()
        }
    }

    fn clips(&self) -> u32 {
        self.clips
    }

    /// `mic before gain peak=-6.0 dBFS clips=0 gain=0.16`
    fn line(&self, gain: f32) -> String {
        format!(
            "mic before gain peak={:.1} dBFS clips={} gain={:.2}",
            self.peak_dbfs(),
            self.clips,
            gain
        )
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Mono sample repeated into every endpoint channel.
pub fn upmix_mono(mono: &[i16], channels: usize) -> Vec<i16> {
    let channels = channels.max(1);
    let mut out = Vec::with_capacity(mono.len() * channels);
    for sample in mono {
        for _ in 0..channels {
            out.push(*sample);
        }
    }
    out
}

/// Render thread: consumes `first_frame` u32 LE + 10 ms mono PCM messages.
pub fn spawn(rx: Receiver<Vec<u8>>) {
    std::thread::Builder::new()
        .name("mic-render".into())
        .spawn(move || run(rx))
        .ok();
}

fn run(rx: Receiver<Vec<u8>>) {
    loop {
        // (Re)select on every attempt so a cable installed mid-session or a
        // changed `mic_endpoint` setting is picked up without a restart.
        let wanted = crate::settings::Settings::load()
            .get("mic_endpoint")
            .map(str::to_string);
        let available = endpoints();
        let Some((endpoint_id_value, name)) = choose_endpoint(&available, wanted.as_deref()) else {
            set_route(false, "microphone not routed".to_string());
            // Drain (and drop) uplink audio while unrouted so stale speech
            // never plays out later; bail out when the sender goes away.
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(_) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        };
        set_route(true, name.clone());
        crate::devlog::action(format!("microphone routed to {name}"));
        match render_to(&rx, &endpoint_id_value) {
            Ok(()) => return, // sender disconnected
            Err(err) => {
                set_route(false, "microphone not routed".to_string());
                set_level(0.0);
                crate::devlog::error(format!("mic render reopening: {err:#}"));
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct EndpointFormat {
    channels: usize,
    rate: u32,
    container_bits: u32,
    is_float: bool,
}

fn describe(format: &WAVEFORMATEX, extensible: Option<&WAVEFORMATEXTENSIBLE>) -> EndpointFormat {
    let mut is_float = format.wFormatTag == 3;
    if let Some(ext) = extensible {
        let sub = ext.SubFormat;
        if sub == SUBTYPE_IEEE_FLOAT {
            is_float = true;
        }
    }
    EndpointFormat {
        channels: usize::from(format.nChannels.max(1)),
        rate: format.nSamplesPerSec.max(1),
        container_bits: u32::from(format.wBitsPerSample),
        is_float,
    }
}

fn mic_prefs() -> (f32, bool, bool) {
    let settings = crate::settings::Settings::load();
    (
        micgain::parse_gain(settings.get("mic_gain")),
        micnoise::enabled(settings.get("mic_noise")),
        micnoise::enabled(settings.get("mic_echo")),
    )
}

/// Shared event-driven mode wants a 0 duration, which is one engine period.
/// 1_000_000 (100 ms) was kept full, so the talk button trailed the mouth
/// by that buffer plus the 100 ms queue. Fall back to 10 ms, then 20 ms.
unsafe fn open_render_client(device: &IMMDevice, format_ptr: *mut WAVEFORMATEX) -> anyhow::Result<IAudioClient> {
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    let mut last = None;
    for hns in [0i64, 100_000, 200_000] {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        match client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, hns, 0, format_ptr, None) {
            Ok(()) => return Ok(client),
            Err(err) => last = Some(err),
        }
    }
    match last {
        Some(err) => Err(err.into()),
        None => anyhow::bail!("mic render initialize failed"),
    }
}

fn render_to(rx: &Receiver<Vec<u8>>, endpoint_id_value: &str) -> anyhow::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let wide: Vec<u16> = endpoint_id_value.encode_utf16().chain(std::iter::once(0)).collect();
        let device = enumerator.GetDevice(PCWSTR(wide.as_ptr()))?;
        let probe: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format_ptr = probe.GetMixFormat()?;
        let mix: WAVEFORMATEX = *format_ptr;
        let extensible = if mix.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
            Some(std::ptr::read_unaligned(format_ptr as *const WAVEFORMATEXTENSIBLE))
        } else {
            None
        };
        let format = describe(&mix, extensible.as_ref());
        let client = match open_render_client(&device, format_ptr) {
            Ok(client) => client,
            Err(err) => {
                CoTaskMemFree(Some(format_ptr as *const _));
                return Err(err);
            }
        };
        CoTaskMemFree(Some(format_ptr as *const _));
        drop(probe);
        // Auto-reset. A manual-reset event stays signaled and the loop spins.
        let event = CreateEventW(None, false, false, PCWSTR::null()).ok();
        let event_driven = match &event {
            Some(handle) => client.SetEventHandle(*handle).is_ok(),
            None => false,
        };
        let render: IAudioRenderClient = client.GetService()?;
        let buffer_frames = client.GetBufferSize()?;
        let mut default_period = 0i64;
        let mut minimum_period = 0i64;
        let period = if client
            .GetDevicePeriod(
                Some(std::ptr::addr_of_mut!(default_period)),
                Some(std::ptr::addr_of_mut!(minimum_period)),
            )
            .is_ok()
        {
            micptt::period_frames(default_period, format.rate)
        } else {
            0
        };
        let ahead = micptt::render_ahead_frames(format.rate, buffer_frames, period);
        let buffer_ms = u64::from(buffer_frames) * 1_000 / u64::from(format.rate.max(1));
        let ahead_ms = u64::from(ahead) * 1_000 / u64::from(format.rate.max(1));
        let queue_ms = micptt::preroll_ms();
        let (mut gain, mut noise, _) = mic_prefs();
        client.Start()?;
        crate::devlog::action(format!(
            "mic render started rate={} channels={} bits={} float={} event={event_driven} buffer_ms={buffer_ms} ahead_ms={ahead_ms} queue_ms={queue_ms} gain={gain:.2}",
            format.rate, format.channels, format.container_bits, format.is_float
        ));

        // Mono source queue at 48 kHz. Endpoints that are not 48 kHz are
        // read with linear interpolation, one output frame at a time.
        let mut queue: VecDeque<i16> = VecDeque::new();
        let mut expected_frame: Option<u32> = None;
        let step = 48_000.0f64 / f64::from(format.rate);
        let mut position = 0.0f64;
        let mut last_drain = Instant::now();
        let mut prefs_at = Instant::now();
        let mut prefs_logged = false;
        let mut echo_noted = false;
        let mut clip_logged = false;
        #[cfg(any(feature = "dev", test))]
        let dev_log = crate::devlog::requested();
        #[cfg(any(feature = "dev", test))]
        let mut level_window = LevelWindow::default();
        #[cfg(any(feature = "dev", test))]
        let mut level_at = Instant::now();
        let mut primed = false;
        let mut edge = 1.0f32;
        let mut hpf = micnoise::HighPass::at_80_hz(format.rate as f32);
        let result = loop {
            if prefs_at.elapsed() >= Duration::from_millis(500) {
                let (next_gain, next_noise, echo_key) = mic_prefs();
                if !prefs_logged || (next_gain - gain).abs() > 0.001 || next_noise != noise {
                    let noise_label = if next_noise { "on" } else { "off" };
                    crate::devlog::action(format!("microphone gain {next_gain:.2} noise {noise_label}"));
                    prefs_logged = true;
                }
                if next_noise != noise {
                    hpf.reset();
                }
                gain = next_gain;
                noise = next_noise;
                if echo_key && !echo_noted {
                    echo_noted = true;
                    crate::devlog::action(
                        "microphone echo is applied on the headset (mic_echo), not in this render",
                    );
                }
                prefs_at = Instant::now();
            }
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(message) => {
                        if message.len() < 4 {
                            continue;
                        }
                        let first_frame = u32::from_le_bytes(message[0..4].try_into().unwrap_or([0; 4]));
                        let samples: Vec<i16> = message[4..]
                            .chunks_exact(2)
                            .map(|c| i16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        let peak = peak_level(&samples);
                        set_level((level() * 0.92).max(peak));
                        #[cfg(any(feature = "dev", test))]
                        if dev_log {
                            level_window.observe(&samples);
                        }
                        if !clip_logged && samples.iter().any(|sample| sample.unsigned_abs() >= CLIP_ABS) {
                            clip_logged = true;
                            crate::devlog::action("microphone input is clipping before gain");
                        }
                        enqueue_block(&mut queue, &mut expected_frame, &mut position, first_frame, &samples);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected {
                break Ok(());
            }
            micptt::catch_up(&mut queue, &mut position);
            let padding = match client.GetCurrentPadding() {
                Ok(padding) => padding,
                Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                    break Err(err.into());
                }
                Err(err) => break Err(err.into()),
            };
            // Do not fill the rest of a large device buffer, and do not
            // write silence while the 30 ms queue is still gathering.
            // Both of those used to sit in front of every phrase.
            if micptt::playback_ready(primed, queue.len()) && padding < ahead {
                primed = true;
                let count = (ahead - padding) as usize;
                let mut shaped = Vec::with_capacity(count);
                for _ in 0..count {
                    let frame = micptt::pull(&mut queue, &mut position, step);
                    edge = micptt::approach(edge, if frame.live { 1.0 } else { 0.0 });
                    let mut unit = f32::from(frame.sample) / 32_768.0 * edge;
                    if noise {
                        unit = hpf.apply(unit);
                    }
                    shaped.push(micgain::shape_sample(unit, gain));
                }
                match write_frames(&render, &shaped, &format) {
                    Ok(()) => {}
                    Err(err) if is_invalidated(&err) => break Err(err),
                    Err(err) => break Err(err),
                }
            }
            if last_drain.elapsed() > Duration::from_millis(100) {
                set_level(level() * 0.9);
                last_drain = Instant::now();
            }
            #[cfg(any(feature = "dev", test))]
            if dev_log && level_at.elapsed() >= Duration::from_secs(2) {
                crate::devlog::action(level_window.line(gain));
                level_window.reset();
                level_at = Instant::now();
            }
            match &event {
                Some(handle) => {
                    WaitForSingleObject(*handle, 10);
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        client.Stop().ok();
        if let Some(handle) = &event {
            let _ = CloseHandle(*handle);
        }
        result
    }
}

fn is_invalidated(err: &anyhow::Error) -> bool {
    err.downcast_ref::<windows::core::Error>()
        .is_some_and(|e| e.code() == AUDCLNT_E_DEVICE_INVALIDATED)
}

fn write_frames(render: &IAudioRenderClient, shaped: &[f32], format: &EndpointFormat) -> anyhow::Result<()> {
    if shaped.is_empty() {
        return Ok(());
    }
    let channels = format.channels.max(1);
    let bytes_per_sample = (format.container_bits as usize / 8).max(1);
    let frame_bytes = channels * bytes_per_sample;
    unsafe {
        let data = render.GetBuffer(shaped.len() as u32)?;
        let out = std::slice::from_raw_parts_mut(data, shaped.len() * frame_bytes);
        for (frame, sample) in shaped.iter().enumerate() {
            for channel in 0..channels {
                let off = (frame * channels + channel) * bytes_per_sample;
                encode_sample(out, off, *sample, format);
            }
        }
        render.ReleaseBuffer(shaped.len() as u32, 0)?;
    }
    Ok(())
}

fn encode_sample(out: &mut [u8], off: usize, value: f32, format: &EndpointFormat) {
    let value = value.clamp(-1.0, 1.0);
    if format.is_float && format.container_bits == 32 {
        out[off..off + 4].copy_from_slice(&value.to_le_bytes());
    } else if format.container_bits == 16 {
        let sample = (value * 32767.0) as i16;
        out[off..off + 2].copy_from_slice(&sample.to_le_bytes());
    } else if format.container_bits == 24 {
        let sample = (value * 8_388_607.0) as i32;
        out[off..off + 3].copy_from_slice(&sample.to_le_bytes()[0..3]);
    } else if format.container_bits == 32 {
        let sample = (value * 2_147_483_647.0) as i32;
        out[off..off + 4].copy_from_slice(&sample.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Vec<(String, String)> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| (format!("id-{i}"), name.to_string()))
            .collect()
    }

    #[test]
    fn empty_list_is_not_routed() {
        assert_eq!(choose_endpoint(&[], None), None);
        assert_eq!(choose_endpoint(&[], Some("anything")), None);
    }

    #[test]
    fn settings_substring_wins_case_insensitively() {
        let endpoints = list(&["Speakers (Generic Audio)", "CABLE Input (Virtual Cable)"]);
        let chosen = choose_endpoint(&endpoints, Some("generic audio")).unwrap();
        assert_eq!(chosen.0, "id-0");
    }

    #[test]
    fn cable_like_is_the_default_pick() {
        let endpoints = list(&["Speakers", "Line In Virtual Cable", "Headphones"]);
        let chosen = choose_endpoint(&endpoints, None).unwrap();
        assert_eq!(chosen.0, "id-1");
        // A wanted string that matches nothing falls back to the cable.
        let fallback = choose_endpoint(&endpoints, Some("no such device")).unwrap();
        assert_eq!(fallback.0, "id-1");
        assert_eq!(choose_endpoint(&list(&["Speakers", "Headphones"]), None), None);
    }

    #[test]
    fn steam_microphone_is_the_automatic_route() {
        let endpoints = list(&["Speakers", "Steam Streaming Speakers", "Steam Streaming Microphone"]);
        let chosen = choose_endpoint(&endpoints, None).unwrap();
        assert_eq!(chosen.1, "Steam Streaming Microphone");
        assert!(is_steam_speakers("Steam Streaming Speakers"));
        assert!(!is_steam_speakers("Steam Streaming Microphone"));
        assert!(!is_steam_mic("Steam Streaming Speakers"));
    }

    #[test]
    fn speakers_alone_are_not_a_microphone() {
        let endpoints = list(&["Steam Streaming Speakers", "Speakers"]);
        assert_eq!(choose_endpoint(&endpoints, None), None);
    }

    #[test]
    fn an_explicit_cable_wins_over_the_steam_microphone() {
        let endpoints = list(&["Steam Streaming Microphone", "CABLE Input"]);
        let chosen = choose_endpoint(&endpoints, Some("cable")).unwrap();
        assert_eq!(chosen.1, "CABLE Input");
    }

    #[test]
    fn selection_string_round_trips_through_settings_shape() {
        let endpoints = list(&["Speakers", "My Virtual Cable Output"]);
        let chosen = choose_endpoint(&endpoints, None).unwrap();
        // What settings.ini stores is the friendly name; feeding it back
        // must select the same endpoint id again.
        let stored = chosen.1.clone();
        let again = choose_endpoint(&endpoints, Some(&stored)).unwrap();
        assert_eq!(again.0, chosen.0);
    }

    #[test]
    fn upmix_repeats_mono_into_every_channel() {
        assert_eq!(upmix_mono(&[10, -20], 2), vec![10, 10, -20, -20]);
        assert_eq!(upmix_mono(&[7], 1), vec![7]);
        assert_eq!(upmix_mono(&[7], 0), vec![7]); // clamped to mono
    }

    #[test]
    fn enqueue_block_skips_holes_and_trims_overlap() {
        let mut queue = VecDeque::new();
        let mut expected = None;
        let mut position = 0.0;
        enqueue_block(&mut queue, &mut expected, &mut position, 0, &[1, 2, 3]);
        enqueue_block(&mut queue, &mut expected, &mut position, 5, &[6]);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 6]);
        assert_eq!(expected, Some(6));
        enqueue_block(&mut queue, &mut expected, &mut position, 4, &[99, 99, 7]);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 6, 7]);
        assert_eq!(expected, Some(7));
    }

    #[test]
    fn voice_gain_is_fixed_for_the_level_the_menu_sets() {
        assert!((voice_gain(0.16, 1.0) - 0.16).abs() < 1e-6);
        assert!((voice_gain(0.16, 0.05) - 0.16).abs() < 1e-6);
        assert!((voice_gain(voice_gain(0.16, 1.0), 0.05) - 0.16).abs() < 1e-6);
    }

    #[test]
    fn peak_level_is_normalised() {
        assert_eq!(peak_level(&[]), 0.0);
        assert!((peak_level(&[0, 16_384, -100]) - 0.5).abs() < 0.001);
        assert!((peak_level(&[i16::MIN]) - 1.0).abs() < 0.001);
    }

    #[test]
    fn level_window_reports_a_peak_and_a_clip_count() {
        let mut window = LevelWindow::default();
        window.observe(&[16_384, 1_000]);
        assert_eq!(window.clips(), 0);
        assert!(
            (window.peak_dbfs() - (-6.0206)).abs() < 0.02,
            "{}",
            window.peak_dbfs()
        );
        window.observe(&[i16::MAX, i16::MIN, 0]);
        assert_eq!(window.clips(), 2);
        assert!(
            (window.peak_dbfs() - 0.0).abs() < 0.01,
            "{}",
            window.peak_dbfs()
        );
        let line = window.line(0.16);
        assert!(line.contains("peak="), "{line}");
        assert!(line.contains("clips=2"), "{line}");
        assert!(line.contains("gain=0.16"), "{line}");
        assert!(!line.contains('\u{2014}'));
        assert!(!line.contains('\u{2013}'));
        window.reset();
        assert_eq!(window.clips(), 0);
        assert!(window.peak_dbfs() < -100.0, "{}", window.peak_dbfs());
    }
}
