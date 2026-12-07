//! PC audio capture: WASAPI loopback of the render endpoint, converted to
//! 48 kHz 16-bit stereo PCM in 5 ms packets (W5). Headset routing captures
//! Steam Streaming Speakers when that device is installed, and mutes a
//! physical endpoint. The loopback tap sits before volume/mute on standard
//! drivers, so capture keeps working.
//!
//! Hardening (research §1.3): the default endpoint is followed (polled
//! every ~2 s and reopened on change or `AUDCLNT_E_DEVICE_INVALIDATED`),
//! the capture is event-driven (`SetEventHandle`, with the old 4 ms poll
//! as fallback), and the audio engine is asked to do the sample-rate
//! conversion (`AUTOCONVERTPCM | SRC_DEFAULT_QUALITY` into 48 kHz float
//! stereo). If that initialise fails we fall back to the mix format with
//! the hand-rolled linear resampler below. Mute bookkeeping records the
//! prior mute state together with the endpoint id it belonged to, and is
//! restored on thread end, on device change, and via
//! [`restore_pc_audio`] (the tray's escape hatch).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static AUDIO_STOP: AtomicBool = AtomicBool::new(false);
static AUDIO_JOIN: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

pub fn shutdown() {
    AUDIO_STOP.store(true, Ordering::Relaxed);
}

pub fn join() {
    let handle = AUDIO_JOIN.lock().ok().and_then(|mut slot| slot.take());
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}

fn stopping() -> bool {
    AUDIO_STOP.load(Ordering::Relaxed)
}

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, eConsole, eRender,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// One 5 ms packet of 48 kHz stereo s16 = 240 frames = 960 bytes.
pub const PACKET_BYTES: usize = 960;

const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
/// `{00000003-0000-0010-8000-00AA00389B71}` — IEEE float subformat.
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
/// `{00000001-0000-0010-8000-00AA00389B71}` — PCM subformat.
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

/// The mute we applied, and the endpoint it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PriorMute {
    endpoint_id: String,
    muted: bool,
}

static PRIOR_MUTE: Mutex<Option<PriorMute>> = Mutex::new(None);

/// Restore the PC endpoint mute we changed, if any. No-op safe: callable
/// from the tray or any thread, any number of times.
pub fn restore_pc_audio() {
    let record = PRIOR_MUTE.lock().ok().and_then(|guard| guard.clone());
    let Some(record) = record else { return };
    match unsafe { set_endpoint_mute(&record.endpoint_id, record.muted) } {
        Ok(()) => {
            if let Ok(mut guard) = PRIOR_MUTE.lock() {
                if guard.as_ref() == Some(&record) {
                    *guard = None;
                }
            }
            crate::devlog::action("audio pc mute restored");
        }
        Err(err) => {
            crate::devlog::error(format!("audio pc mute restore failed: {err:#}"));
        }
    }
}

unsafe fn set_endpoint_mute(endpoint_id: &str, muted: bool) -> anyhow::Result<()> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let wide: Vec<u16> = endpoint_id.encode_utf16().chain(std::iter::once(0)).collect();
    let device = enumerator.GetDevice(PCWSTR(wide.as_ptr()))?;
    let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
    volume.SetMute(muted, std::ptr::null())?;
    Ok(())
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

pub fn spawn(tx: Sender<Vec<u8>>) {
    let handle = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            if let Err(err) = run(tx) {
                crate::devlog::error(format!("audio capture stopped: {err:#}"));
            }
            restore_pc_audio();
        })
        .ok();
    if let Some(handle) = handle {
        if let Ok(mut slot) = AUDIO_JOIN.lock() {
            *slot = Some(handle);
        }
    }
}

enum SessionExit {
    /// Headset went away. Keep the thread and wait for the next one.
    Disconnected,
    /// Process is stopping, or the sender is gone.
    Stopped,
    Reopen,
}

fn run(tx: Sender<Vec<u8>>) -> anyhow::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    while !stopping() {
        while !crate::state::CLIENT_CONNECTED.load(Ordering::Relaxed) {
            if stopping() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if stopping() {
            return Ok(());
        }
        let _defaults = crate::steamaudio::Session::adopt();
        let stop_thread = loop {
            if stopping() {
                break true;
            }
            if !crate::state::CLIENT_CONNECTED.load(Ordering::Relaxed) {
                break false;
            }
            match capture_session(&tx) {
                Ok(SessionExit::Disconnected) => break false,
                Ok(SessionExit::Stopped) => break true,
                Ok(SessionExit::Reopen) => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(err) => {
                    restore_pc_audio();
                    if is_device_invalidated(&err) {
                        crate::devlog::action("audio endpoint invalidated, reopening");
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                    return Err(err);
                }
            }
        };
        restore_pc_audio();
        if stop_thread {
            return Ok(());
        }
    }
    Ok(())
}

fn is_device_invalidated(err: &anyhow::Error) -> bool {
    err.downcast_ref::<windows::core::Error>()
        .is_some_and(|e| e.code() == AUDCLNT_E_DEVICE_INVALIDATED)
}

fn capture_session(tx: &Sender<Vec<u8>>) -> anyhow::Result<SessionExit> {
    let result = capture_session_inner(tx);
    // Whatever happened, the mute from this session's endpoint is restored
    // before any reopen applies a fresh one to (possibly) another device.
    if matches!(result, Ok(SessionExit::Reopen)) {
        restore_pc_audio();
    }
    result
}

#[derive(Clone, Copy)]
struct SourceFormat {
    channels: u32,
    rate: u32,
    container_bits: u32,
    is_float: bool,
}

/// Negotiated format description out of a (possibly extensible) format blob.
fn describe_format(format: &WAVEFORMATEX, extensible: Option<&WAVEFORMATEXTENSIBLE>) -> SourceFormat {
    let mut is_float = format.wFormatTag == 3;
    if let Some(ext) = extensible {
        let sub_format = ext.SubFormat;
        if sub_format == SUBTYPE_IEEE_FLOAT {
            is_float = true;
        } else if sub_format == SUBTYPE_PCM {
            is_float = false;
        }
    }
    SourceFormat {
        channels: u32::from(format.nChannels.max(1)),
        rate: format.nSamplesPerSec.max(1),
        container_bits: u32::from(format.wBitsPerSample),
        is_float,
    }
}

/// The format we ask the engine to convert to: 48 kHz float stereo.
fn requested_format() -> WAVEFORMATEXTENSIBLE {
    let mut format = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE_TAG,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * 2 * 4,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        dwChannelMask: 0x3, // front left | front right
        SubFormat: SUBTYPE_IEEE_FLOAT,
        ..Default::default()
    };
    format.Samples.wValidBitsPerSample = 32;
    format
}

fn capture_session_inner(tx: &Sender<Vec<u8>>) -> anyhow::Result<SessionExit> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let speakers = crate::steamaudio::speaker_render_id();
        let headset = crate::steamaudio::headset_route();
        let device = if headset {
            open_render(&enumerator, speakers.as_deref())?
        } else {
            enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?
        };
        let current_id = endpoint_id(&device).unwrap_or_default();
        let virtual_speakers = speakers.as_deref() == Some(current_id.as_str());

        // Headset-only routing mutes a physical endpoint. Steam Streaming
        // Speakers have no room output, and muting that device can silence
        // its loopback, so the virtual endpoint stays unmuted.
        let route = crate::state::AUDIO_ROUTE.lock().map(|r| r.clone()).unwrap_or_else(|_| "headset".into());
        if route == "headset" && !virtual_speakers {
            if let Ok(prior) = PRIOR_MUTE.lock() {
                let already = prior.as_ref().is_some_and(|p| p.endpoint_id == current_id);
                drop(prior);
                if !already {
                    // A record for another endpoint is restored first.
                    restore_pc_audio();
                    if let Ok(volume) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                        if let Ok(was) = volume.GetMute() {
                            let was_muted = was.as_bool();
                            if let Ok(mut guard) = PRIOR_MUTE.lock() {
                                *guard = Some(PriorMute { endpoint_id: current_id.clone(), muted: was_muted });
                            }
                            if !was_muted {
                                volume.SetMute(true, std::ptr::null())?;
                                crate::devlog::action("audio route headset-only, pc muted");
                            }
                        }
                    }
                }
            }
        }

        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format_ptr = client.GetMixFormat()?;
        let mix_format: WAVEFORMATEX = *format_ptr;
        let mix_extensible = if mix_format.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
            Some(std::ptr::read_unaligned(format_ptr as *const WAVEFORMATEXTENSIBLE))
        } else {
            None
        };

        // Prefer engine conversion to 48 kHz float stereo; fall back to the
        // mix format (and the resampler below) when the engine refuses.
        let requested = requested_format();
        let stream_flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let mut source = describe_format(
            &requested.Format,
            Some(&requested),
        );
        let converted = client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                stream_flags,
                1_000_000, // 100 ms buffer, in 100 ns units
                0,
                &requested.Format,
                None,
            )
            .is_ok();
        if !converted {
            source = describe_format(&mix_format, mix_extensible.as_ref());
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                1_000_000,
                0,
                format_ptr,
                None,
            )?;
            crate::devlog::action("audio engine conversion refused, using mix format + resampler");
        }
        CoTaskMemFree(Some(format_ptr as *const _));

        // Event-driven capture; the wait below still polls at 10 ms when
        // event creation or registration fails.
        let event = CreateEventW(None, true, false, PCWSTR::null()).ok();
        let event_driven = match &event {
            Some(handle) => client.SetEventHandle(*handle).is_ok(),
            None => false,
        };

        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        crate::devlog::action(format!(
            "audio loopback started rate={} channels={} bits={} float={} engine_src={converted} event={event_driven} endpoint={current_id}",
            source.rate, source.channels, source.container_bits, source.is_float
        ));

        let mut watcher = DeviceWatcher {
            enumerator: &enumerator,
            current_id: &current_id,
            last_poll: Instant::now(),
            follow: !virtual_speakers,
        };
        let side_id = speakers.as_deref().filter(|id| *id != current_id.as_str());
        let mut steam = open_steam_mix(&enumerator, side_id);
        if steam.is_some() {
            crate::devlog::action("mixing steam speakers into the headset");
        }
        let exit = capture_loop(tx, &capture, &source, event.as_ref(), &mut watcher, steam.as_mut());
        if let Some(steam) = &steam {
            steam.client.Stop().ok();
        }
        client.Stop().ok();
        if let Some(handle) = &event {
            let _ = CloseHandle(*handle);
        }
        exit
    }
}

struct DeviceWatcher<'a> {
    enumerator: &'a IMMDeviceEnumerator,
    current_id: &'a str,
    last_poll: Instant,
    /// Steam Streaming Speakers stay pinned for the headset route.
    follow: bool,
}

impl DeviceWatcher<'_> {
    /// True when the Windows default render endpoint has moved on.
    fn changed(&mut self) -> bool {
        if !self.follow {
            return false;
        }
        if self.last_poll.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.last_poll = Instant::now();
        unsafe {
            let Ok(device) = self.enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                return false;
            };
            endpoint_id(&device).map(|id| id != self.current_id).unwrap_or(false)
        }
    }
}

unsafe fn open_render(enumerator: &IMMDeviceEnumerator, id: Option<&str>) -> anyhow::Result<IMMDevice> {
    if let Some(id) = id {
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        if let Ok(device) = enumerator.GetDevice(PCWSTR(wide.as_ptr())) {
            return Ok(device);
        }
    }
    Ok(enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?)
}

struct SteamMix {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    source: SourceFormat,
    pending: Vec<f32>,
    position: f64,
    ready: VecDeque<f32>,
}

fn open_steam_mix(enumerator: &IMMDeviceEnumerator, id: Option<&str>) -> Option<SteamMix> {
    let id = id?;
    unsafe {
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let device = enumerator.GetDevice(PCWSTR(wide.as_ptr())).ok()?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).ok()?;
        let requested = requested_format();
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let mut source = describe_format(&requested.Format, Some(&requested));
        if client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &requested.Format, None)
            .is_err()
        {
            let format_ptr = client.GetMixFormat().ok()?;
            let mix: WAVEFORMATEX = *format_ptr;
            let ext = if mix.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
                Some(std::ptr::read_unaligned(format_ptr as *const WAVEFORMATEXTENSIBLE))
            } else {
                None
            };
            source = describe_format(&mix, ext.as_ref());
            if client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    1_000_000,
                    0,
                    format_ptr,
                    None,
                )
                .is_err()
            {
                CoTaskMemFree(Some(format_ptr as *const _));
                return None;
            }
            CoTaskMemFree(Some(format_ptr as *const _));
        }
        let capture: IAudioCaptureClient = client.GetService().ok()?;
        client.Start().ok()?;
        Some(SteamMix {
            client,
            capture,
            source,
            pending: Vec::new(),
            position: 0.0,
            ready: VecDeque::new(),
        })
    }
}

impl SteamMix {
    fn pump(&mut self) {
        let step = f64::from(self.source.rate) / 48_000.0;
        let bytes_per_sample = (self.source.container_bits as usize / 8).max(1);
        let frame_bytes = self.source.channels as usize * bytes_per_sample;
        loop {
            match unsafe { self.capture.GetNextPacketSize() } {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            };
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut got = 0u32;
            let mut flags = 0u32;
            if unsafe { self.capture.GetBuffer(&mut data, &mut got, &mut flags, None, None) }.is_err() {
                break;
            }
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            if !data.is_null() && got > 0 {
                let bytes = unsafe { std::slice::from_raw_parts(data, got as usize * frame_bytes) };
                for i in 0..got as usize {
                    let mut left = 0.0f32;
                    let mut right = 0.0f32;
                    for ch in 0..self.source.channels as usize {
                        let off = i * frame_bytes + ch * bytes_per_sample;
                        let sample = decode_sample(bytes, off, &self.source, silent);
                        if ch == 0 {
                            left = sample;
                        }
                        if ch == 1 || self.source.channels == 1 {
                            right = sample;
                        }
                    }
                    self.pending.push(left);
                    self.pending.push(right);
                }
            }
            if unsafe { self.capture.ReleaseBuffer(got) }.is_err() {
                break;
            }
        }
        let total = (self.pending.len() / 2) as f64;
        while self.position + 1.0 < total {
            let i0 = self.position.floor() as usize;
            let frac = (self.position - i0 as f64) as f32;
            for ch in 0..2 {
                let a = self.pending.get(i0 * 2 + ch).copied().unwrap_or(0.0);
                let b = self.pending.get((i0 + 1) * 2 + ch).copied().unwrap_or(a);
                self.ready.push_back(a + (b - a) * frac);
            }
            self.position += step;
        }
        let consumed = self.position.floor() as usize;
        if consumed > 0 {
            let drop_n = (consumed * 2).min(self.pending.len());
            self.pending.drain(..drop_n);
            self.position -= consumed as f64;
        }
        while self.ready.len() > 9_600 {
            self.ready.pop_front();
        }
    }

    fn frame(&mut self) -> (f32, f32) {
        self.pump();
        if self.ready.len() >= 2 {
            (self.ready.pop_front().unwrap_or(0.0), self.ready.pop_front().unwrap_or(0.0))
        } else {
            (0.0, 0.0)
        }
    }
}

/// Peak of each channel in interleaved stereo, in dBFS. Full scale is 0.
/// Silence is -120. A channel twice as hot is 6 dB hotter.
#[cfg(any(feature = "dev", test))]
fn stereo_peak_dbfs(interleaved: &[f32]) -> (f32, f32) {
    let mut left = 0.0f32;
    let mut right = 0.0f32;
    for pair in interleaved.chunks_exact(2) {
        let l = pair[0].abs();
        let r = pair[1].abs();
        if l.is_finite() {
            left = left.max(l);
        }
        if r.is_finite() {
            right = right.max(r);
        }
    }
    (linear_dbfs(left), linear_dbfs(right))
}

#[cfg(any(feature = "dev", test))]
fn linear_dbfs(peak: f32) -> f32 {
    if peak > 0.0 {
        20.0 * peak.log10()
    } else {
        -120.0
    }
}

/// Running peak of the captured loopback, before the Steam speaker mix.
#[cfg(any(feature = "dev", test))]
struct StereoLevel {
    left: f32,
    right: f32,
    since: Instant,
}

#[cfg(any(feature = "dev", test))]
impl StereoLevel {
    fn new() -> Self {
        Self { left: 0.0, right: 0.0, since: Instant::now() }
    }

    fn observe(&mut self, left: f32, right: f32) {
        let left = left.abs();
        let right = right.abs();
        if left.is_finite() {
            self.left = self.left.max(left);
        }
        if right.is_finite() {
            self.right = self.right.max(right);
        }
    }

    fn line_if_due(&mut self) -> Option<String> {
        if self.since.elapsed() < Duration::from_secs(2) {
            return None;
        }
        let (left_dbfs, right_dbfs) = stereo_peak_dbfs(&[self.left, self.right]);
        self.left = 0.0;
        self.right = 0.0;
        self.since = Instant::now();
        Some(format!(
            "desktop audio left_dbfs={left_dbfs:.1} right_dbfs={right_dbfs:.1}"
        ))
    }
}

fn capture_loop(
    tx: &Sender<Vec<u8>>,
    capture: &IAudioCaptureClient,
    source: &SourceFormat,
    event: Option<&HANDLE>,
    watcher: &mut DeviceWatcher,
    mut steam: Option<&mut SteamMix>,
) -> anyhow::Result<SessionExit> {
    // Convert to 48 kHz stereo: carry a fractional resample position.
    let step = f64::from(source.rate) / 48_000.0;
    let mut position = 0.0f64;
    let mut pending: Vec<f32> = Vec::new(); // interleaved stereo at source rate
    let mut pcm: Vec<u8> = Vec::with_capacity(PACKET_BYTES * 2);
    let bytes_per_sample = (source.container_bits as usize / 8).max(1);
    #[cfg(any(feature = "dev", test))]
    let dev_log = crate::devlog::requested();
    #[cfg(any(feature = "dev", test))]
    let mut level = StereoLevel::new();
    loop {
        if stopping() {
            return Ok(SessionExit::Stopped);
        }
        if !crate::state::CLIENT_CONNECTED.load(Ordering::Relaxed) {
            return Ok(SessionExit::Disconnected);
        }
        if watcher.changed() {
            crate::devlog::action("audio default endpoint changed, reopening capture");
            return Ok(SessionExit::Reopen);
        }
        let packet_frames = match unsafe { capture.GetNextPacketSize() } {
            Ok(frames) => frames,
            Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                return Ok(SessionExit::Reopen);
            }
            Err(err) => return Err(err.into()),
        };
        if packet_frames == 0 {
            #[cfg(any(feature = "dev", test))]
            if dev_log {
                if let Some(line) = level.line_if_due() {
                    crate::devlog::action(line);
                }
            }
            match event {
                Some(handle) => unsafe {
                    WaitForSingleObject(*handle, 10);
                },
                None => std::thread::sleep(Duration::from_millis(4)),
            }
            continue;
        }
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut frames = 0u32;
        let mut flags = 0u32;
        match unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) } {
            Ok(()) => {}
            Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                return Ok(SessionExit::Reopen);
            }
            Err(err) => return Err(err.into()),
        }
        if !crate::state::USER_PRESENT.load(Ordering::Relaxed) {
            unsafe { capture.ReleaseBuffer(frames)? };
            pending.clear();
            pcm.clear();
            position = 0.0;
            continue;
        }
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let frame_bytes = source.channels as usize * bytes_per_sample;
        if !data.is_null() && frames > 0 {
            let bytes = unsafe { std::slice::from_raw_parts(data, frames as usize * frame_bytes) };
            for i in 0..frames as usize {
                let mut left = 0.0f32;
                let mut right = 0.0f32;
                for ch in 0..source.channels as usize {
                    let off = i * frame_bytes + ch * bytes_per_sample;
                    let v = decode_sample(bytes, off, source, silent);
                    if ch == 0 {
                        left = v;
                    }
                    if ch == 1 || source.channels == 1 {
                        right = v;
                    }
                }
                // Captured mix, before the Steam speaker add (0 on the desktop path).
                #[cfg(any(feature = "dev", test))]
                if dev_log {
                    level.observe(left, right);
                }
                pending.push(left);
                pending.push(right);
            }
        }
        #[cfg(any(feature = "dev", test))]
        if dev_log {
            if let Some(line) = level.line_if_due() {
                crate::devlog::action(line);
            }
        }
        unsafe { capture.ReleaseBuffer(frames)? };
        // Linear-interpolated resample into 5 ms packets.
        let total = (pending.len() / 2) as f64;
        while position + 1.0 < total {
            let i0 = position.floor() as usize;
            let frac = (position - i0 as f64) as f32;
            let (mix_l, mix_r) = match &mut steam {
                Some(mix) => mix.frame(),
                None => (0.0, 0.0),
            };
            for ch in 0..2 {
                let a = pending.get(i0 * 2 + ch).copied().unwrap_or(0.0);
                let b = pending.get((i0 + 1) * 2 + ch).copied().unwrap_or(a);
                let extra = if ch == 0 { mix_l } else { mix_r };
                let sample = ((a + (b - a) * frac + extra).clamp(-1.0, 1.0) * 32767.0) as i16;
                pcm.extend_from_slice(&sample.to_le_bytes());
            }
            position += step;
            if pcm.len() >= PACKET_BYTES {
                let packet: Vec<u8> = pcm.drain(..PACKET_BYTES).collect();
                if tx.send(packet).is_err() {
                    return Ok(SessionExit::Stopped);
                }
            }
        }
        let consumed = position.floor() as usize;
        if consumed > 0 {
            pending.drain(..(consumed * 2).min(pending.len()));
            position -= consumed as f64;
        }
    }
}

fn decode_sample(bytes: &[u8], off: usize, source: &SourceFormat, silent: bool) -> f32 {
    if silent {
        return 0.0;
    }
    let bits = source.container_bits;
    if source.is_float && bits == 32 {
        f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap_or([0; 4]))
    } else if source.is_float && bits == 64 {
        f64::from_le_bytes(bytes[off..off + 8].try_into().unwrap_or([0; 8])) as f32
    } else if bits == 16 {
        i16::from_le_bytes(bytes[off..off + 2].try_into().unwrap_or([0; 2])) as f32 / 32768.0
    } else if bits == 24 {
        let raw = [bytes.get(off).copied().unwrap_or(0), bytes.get(off + 1).copied().unwrap_or(0), bytes.get(off + 2).copied().unwrap_or(0), 0];
        let value = i32::from_le_bytes(raw) << 8 >> 8;
        value as f32 / 8_388_608.0
    } else if bits == 32 {
        i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap_or([0; 4])) as f32 / 2_147_483_648.0
    } else if bits == 8 {
        (f32::from(bytes.get(off).copied().unwrap_or(128)) - 128.0) / 128.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_pc_audio_is_noop_without_record() {
        // Must never panic or touch a device when nothing was recorded.
        *PRIOR_MUTE.lock().unwrap() = None;
        restore_pc_audio();
        assert!(PRIOR_MUTE.lock().unwrap().is_none());
    }

    #[test]
    fn requested_format_is_48k_float_stereo() {
        let format = requested_format();
        let (tag, channels, rate, bits, sub_format) = (
            format.Format.wFormatTag,
            format.Format.nChannels,
            format.Format.nSamplesPerSec,
            format.Format.wBitsPerSample,
            format.SubFormat,
        );
        assert_eq!(tag, WAVE_FORMAT_EXTENSIBLE_TAG);
        assert_eq!(channels, 2);
        assert_eq!(rate, 48_000);
        assert_eq!(bits, 32);
        assert_eq!(sub_format, SUBTYPE_IEEE_FLOAT);
        let described = describe_format(&format.Format, Some(&format));
        assert_eq!(described.rate, 48_000);
        assert_eq!(described.channels, 2);
        assert!(described.is_float);
    }

    #[test]
    fn decode_sample_covers_common_layouts() {
        let pcm16 = SourceFormat { channels: 2, rate: 48_000, container_bits: 16, is_float: false };
        assert!((decode_sample(&16384i16.to_le_bytes(), 0, &pcm16, false) - 0.5).abs() < 0.001);
        assert_eq!(decode_sample(&16384i16.to_le_bytes(), 0, &pcm16, true), 0.0);
        let float = SourceFormat { channels: 2, rate: 48_000, container_bits: 32, is_float: true };
        assert!((decode_sample(&0.25f32.to_le_bytes(), 0, &float, false) - 0.25).abs() < 1e-6);
        let pcm24 = SourceFormat { channels: 2, rate: 48_000, container_bits: 24, is_float: false };
        assert!((decode_sample(&[0x00, 0x00, 0x40], 0, &pcm24, false) - 0.5).abs() < 0.001);
        assert!(decode_sample(&[0x00, 0x00, 0x80], 0, &pcm24, false) < -0.99);
    }

    #[test]
    fn twice_as_hot_on_the_left_is_about_six_db() {
        // The peak on the left is the negative sample. Twice the amplitude is 6 dB.
        let buffer = [-0.5f32, 0.1, 0.2, 0.25];
        let (left, right) = stereo_peak_dbfs(&buffer);
        let hotter = left - right;
        assert!(
            (hotter - 6.0206).abs() < 0.05,
            "left {left} right {right} difference {hotter}"
        );
    }
}
