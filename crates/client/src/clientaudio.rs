//! Headset audio (W5 playback, W9 microphone uplink).
//!
//! Playback: network messages are `first_frame` (u32 LE) followed by the
//! payload (previous 5 ms repeated, then current 5 ms of 48 kHz stereo
//! s16). A feeder thread drops them into [`crate::jitter::JitterBuffer`];
//! a writer thread pulls one 5 ms block at packet cadence and writes it
//! through the simple PulseAudio API, loaded at runtime (`dlopen`) so the
//! binary has no hard link dependency. The simple API has no
//! `pa_simple_set_*` latency setter; latency is instead bounded explicitly
//! through the `pa_buffer_attr` passed to `pa_simple_new` (`tlength`
//! ≈ 30 ms, `minreq` one packet), with the jitter buffer absorbing the
//! rest. That is the documented substitute for a stream-latency call.
//!
//! The playback device stays null, so the server attaches its current
//! default sink. `pa_simple` has no move. About once a second the client
//! reads that sink's name. The same name, or an empty one, leaves the
//! stream alone. A different name opens one new stream on the default.
//! If that open fails, or the new stream rejects audio before it holds a
//! buffer, the stream that was already playing stays. The microphone
//! path does not do this.
//!
//! Microphone: 48 kHz mono s16. Capture sizes and the node order are
//! `miccapture`. A named PipeWire node is `micpipe`. EQ and the fixed
//! level are `miceq`. Optional echo is `micecho`. The live path does not
//! run the talk gate in `micptt`. The mic stays open so the game's own
//! talk button is the only control. Uplink messages are `first_frame`
//! (u32 LE) followed by 960 bytes (10 ms).

use std::ffi::{c_char, c_int, c_void};
#[cfg(target_os = "linux")]
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::jitter::JitterBuffer;

#[path = "miccapture.rs"]
mod miccapture;
#[path = "micecho.rs"]
mod micecho;
#[path = "miceq.rs"]
mod miceq;
#[path = "micpipe.rs"]
mod micpipe;
#[path = "micptt.rs"]
mod micptt;
#[path = "sinkfollow.rs"]
mod sinkfollow;
#[cfg(target_os = "linux")]
#[path = "sinkwatch.rs"]
mod sinkwatch;

#[allow(unused_imports)]
pub use micecho::set_mic_echo;
#[allow(unused_imports)]
pub use micptt::{PttAction, PttGate};

const PA_SAMPLE_S16LE: c_int = 3;
const PA_STREAM_PLAYBACK: c_int = 1;
const PA_STREAM_RECORD: c_int = 2;

/// Bytes of one 5 ms playback packet (240 stereo frames of s16).
pub const PACKET_BYTES: usize = 960;
pub const FRAMES_PER_PACKET: usize = 240;
/// Bytes of one 10 ms microphone packet (480 mono frames of s16).
pub const MIC_PACKET_BYTES: usize = 960;
pub const MIC_PACKET_FRAMES: u32 = 480;

fn log_action(message: impl std::fmt::Display) {
    #[cfg(target_os = "linux")]
    crate::devlog::action(message.to_string());
    #[cfg(not(target_os = "linux"))]
    let _ = message.to_string();
}

/// `pa_buffer_attr` (PulseAudio): all sizes in bytes, `u32::MAX` = server default.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

/// Playback attributes: bound the server buffer to ~30 ms, wake per packet.
fn playback_buffer_attr() -> BufferAttr {
    BufferAttr {
        maxlength: u32::MAX,
        tlength: 1_440 * 4, // 30 ms of stereo s16 frames
        prebuf: u32::MAX,
        minreq: PACKET_BYTES as u32,
        fragsize: u32::MAX,
    }
}

fn record_buffer_attr() -> BufferAttr {
    let packet = MIC_PACKET_BYTES as u32;
    BufferAttr {
        maxlength: miccapture::queue_bytes(packet),
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: miccapture::fragment_bytes(packet),
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

type PaSimpleNew = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    *const c_char,
    *const c_char,
    *const SampleSpec,
    *const c_void,
    *const BufferAttr,
    *mut c_int,
) -> *mut c_void;
type PaSimpleWrite = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
type PaSimpleRead = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
type PaSimpleFlush = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type PaSimpleFree = unsafe extern "C" fn(*mut c_void);
type PaSimpleDrain = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;

struct Pulse {
    handle: *mut c_void,
    write: Option<PaSimpleWrite>,
    read: Option<PaSimpleRead>,
    flush: Option<PaSimpleFlush>,
    drain: Option<PaSimpleDrain>,
    free: PaSimpleFree,
    /// Set once `free` has run, so Drop does not free the handle twice.
    closed: bool,
}

// The handle is only ever used from the single thread that opened it.
unsafe impl Send for Pulse {}

#[cfg(target_os = "linux")]
fn load_stream(
    direction: c_int,
    stream_name: &str,
    spec: SampleSpec,
    attr: &BufferAttr,
    device: Option<&std::ffi::CStr>,
) -> Option<Pulse> {
    unsafe {
        let lib_name = CString::new("libpulse-simple.so.0").ok()?;
        let lib = libc::dlopen(lib_name.as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            log_action("audio unavailable (pulse simple library not found)");
            return None;
        }
        let sym = |name: &str| -> *mut c_void {
            let c = CString::new(name).unwrap();
            libc::dlsym(lib, c.as_ptr())
        };
        let p_new = sym("pa_simple_new");
        let p_free = sym("pa_simple_free");
        if p_new.is_null() || p_free.is_null() {
            log_action("audio unavailable (pulse symbols missing)");
            return None;
        }
        let new_fn: PaSimpleNew = std::mem::transmute(p_new);
        let free: PaSimpleFree = std::mem::transmute(p_free);
        let write: Option<PaSimpleWrite> = {
            let ptr = sym("pa_simple_write");
            if ptr.is_null() { None } else { Some(std::mem::transmute(ptr)) }
        };
        let read: Option<PaSimpleRead> = {
            let ptr = sym("pa_simple_read");
            if ptr.is_null() { None } else { Some(std::mem::transmute(ptr)) }
        };
        let flush: Option<PaSimpleFlush> = {
            let ptr = sym("pa_simple_flush");
            if ptr.is_null() { None } else { Some(std::mem::transmute(ptr)) }
        };
        let drain: Option<PaSimpleDrain> = {
            let ptr = sym("pa_simple_drain");
            if ptr.is_null() { None } else { Some(std::mem::transmute(ptr)) }
        };
        let app = CString::new("FrameDesktop").ok()?;
        let stream = CString::new(stream_name).ok()?;
        let mut err: c_int = 0;
        let handle = new_fn(
            std::ptr::null(),
            app.as_ptr(),
            direction,
            device.map(|name| name.as_ptr()).unwrap_or(std::ptr::null()),
            stream.as_ptr(),
            &spec,
            std::ptr::null(),
            attr,
            &mut err,
        );
        if handle.is_null() {
            log_action(format!("audio stream open failed code={err}"));
            return None;
        }
        Some(Pulse { handle, write, read, flush, drain, free, closed: false })
    }
}

#[cfg(not(target_os = "linux"))]
fn load_stream(
    _direction: c_int,
    _name: &str,
    _spec: SampleSpec,
    _attr: &BufferAttr,
    _device: Option<&std::ffi::CStr>,
) -> Option<Pulse> {
    None
}

impl Pulse {
    /// `false` when the stream did not accept the bytes.
    fn write_pcm(&self, pcm: &[u8]) -> bool {
        let Some(write) = self.write else {
            return false;
        };
        unsafe {
            let mut err: c_int = 0;
            write(self.handle, pcm.as_ptr() as *const c_void, pcm.len(), &mut err) == 0
        }
    }

    fn read_pcm(&self, buf: &mut [u8]) -> bool {
        match self.read {
            Some(read) => unsafe {
                let mut err: c_int = 0;
                read(self.handle, buf.as_mut_ptr() as *mut c_void, buf.len(), &mut err) == 0
            },
            None => false,
        }
    }

    fn flush(&self) {
        if let Some(flush) = self.flush {
            unsafe {
                let mut err: c_int = 0;
                flush(self.handle, &mut err);
            }
        }
    }

    /// Release the stream without waiting for queued audio to finish.
    /// The replacement playback stream is already open.
    fn close_without_drain(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        unsafe { (self.free)(self.handle) };
    }
}

impl Drop for Pulse {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        unsafe {
            if let Some(drain) = self.drain {
                let mut err: c_int = 0;
                drain(self.handle, &mut err);
            }
            (self.free)(self.handle);
        }
    }
}

/// First frame covered by a playback payload. The payload ends with the
/// current 5 ms packet whose first frame is `first_frame`; anything before
/// it is the repeated previous packet.
pub fn payload_start_frame(first_frame: u32, payload_bytes: usize) -> u32 {
    let payload_frames = payload_bytes / 4;
    if payload_frames > FRAMES_PER_PACKET {
        first_frame.wrapping_sub((payload_frames - FRAMES_PER_PACKET) as u32)
    } else {
        first_frame
    }
}

/// Stops the default-sink watch when the playback thread ends.
struct WatchStop(Arc<AtomicBool>);

impl Drop for WatchStop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

enum SwitchEvent {
    None,
    Committed,
    Restored,
}

struct Playback {
    active: Option<Pulse>,
    /// Previous stream, kept until the new one holds a full target buffer
    /// so the server buffer can keep playing through the reopen.
    retiring: Option<Pulse>,
    primed: usize,
}

impl Playback {
    fn open(spec: SampleSpec) -> Option<Self> {
        let active = load_stream(
            PA_STREAM_PLAYBACK,
            "PC audio",
            spec,
            &playback_buffer_attr(),
            None,
        )?;
        Some(Self { active: Some(active), retiring: None, primed: 0 })
    }

    /// Open again with a null device. The server attaches its default sink
    /// as of this call. `pa_simple` cannot move the existing stream. A
    /// failed open leaves `active` where it was.
    fn reopen_on_default(&mut self, spec: SampleSpec) -> bool {
        if self.retiring.is_some() {
            return false;
        }
        let Some(current) = self.active.take() else {
            return false;
        };
        let switch = sinkfollow::take_open(
            current,
            load_stream(
                PA_STREAM_PLAYBACK,
                "PC audio",
                spec,
                &playback_buffer_attr(),
                None,
            ),
        );
        let opened = switch.previous.is_some();
        self.active = Some(switch.playing);
        if !opened {
            return false;
        }
        self.retiring = switch.previous;
        self.primed = 0;
        true
    }

    fn write(&mut self, pcm: &[u8]) -> SwitchEvent {
        let accepted = self.active.as_ref().is_some_and(|pulse| pulse.write_pcm(pcm));
        if sinkfollow::restore_previous(self.retiring.is_some(), accepted) {
            if let Some(previous) = self.retiring.take() {
                if let Some(mut failed) = self.active.replace(previous) {
                    failed.close_without_drain();
                }
                self.primed = 0;
                if let Some(pulse) = self.active.as_ref() {
                    let _ = pulse.write_pcm(pcm);
                }
                return SwitchEvent::Restored;
            }
        }
        if self.retiring.is_some() && accepted {
            self.primed = self.primed.saturating_add(pcm.len());
        }
        if sinkfollow::release_previous(
            self.retiring.is_some(),
            accepted,
            self.primed,
            playback_buffer_attr().tlength as usize,
        ) {
            if let Some(mut old) = self.retiring.take() {
                old.close_without_drain();
            }
            return SwitchEvent::Committed;
        }
        SwitchEvent::None
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        if let Some(mut old) = self.retiring.take() {
            old.close_without_drain();
        }
    }
}

/// One new default-sink name is one open. The same name and an empty
/// name do nothing. A failed open does not replace the playing stream.
fn follow_sink(
    playback: &mut Playback,
    follow: &mut sinkfollow::Follow,
    seen: &mut String,
    slot: &Mutex<String>,
    spec: SampleSpec,
) {
    let name = {
        let guard = slot.lock().unwrap_or_else(|err| err.into_inner());
        if *guard == *seen {
            return;
        }
        guard.clone()
    };
    seen.clone_from(&name);
    let unbound = follow.bound().is_none();
    match follow.observe(&name) {
        sinkfollow::Step::Keep => {
            if unbound && follow.bound().is_some() {
                log_action(format!("audio playback default sink {name}"));
            }
        }
        sinkfollow::Step::Reopen => {
            follow.begin(&name);
            if !playback.reopen_on_default(spec) {
                follow.reject();
                log_action("audio playback kept the current stream");
            }
        }
    }
}

/// Playback entry point: `rx` messages are `first_frame` u32 LE + payload.
pub fn spawn(rx: Receiver<Vec<u8>>) {
    let jitter = Arc::new(Mutex::new(JitterBuffer::new()));
    let done = Arc::new(AtomicBool::new(false));
    {
        let jitter = jitter.clone();
        let done = done.clone();
        std::thread::Builder::new()
            .name("audio-feed".into())
            .spawn(move || {
                while let Ok(message) = rx.recv() {
                    if message.len() < 4 {
                        continue;
                    }
                    let first_frame =
                        u32::from_le_bytes(message[0..4].try_into().unwrap_or([0; 4]));
                    let payload = &message[4..];
                    let start = payload_start_frame(first_frame, payload.len());
                    if let Ok(mut buffer) = jitter.lock() {
                        buffer.push(start, payload);
                    }
                }
                done.store(true, Ordering::Relaxed);
            })
            .ok();
    }
    let sink_slot = Arc::new(Mutex::new(String::new()));
    let watch_stop = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "linux")]
    sinkwatch::start(sink_slot.clone(), watch_stop.clone());
    let watch_stop_for_thread = watch_stop.clone();
    let spawned = std::thread::Builder::new()
        .name("audio-play".into())
        .spawn(move || {
            let _stop_watch = WatchStop(watch_stop_for_thread);
            let spec = SampleSpec { format: PA_SAMPLE_S16LE, rate: 48_000, channels: 2 };
            let Some(mut playback) = Playback::open(spec) else {
                log_action("audio playback unavailable");
                return;
            };
            log_action("audio playback started 48kHz stereo (jitter target 30ms)");
            let mut follow = sinkfollow::Follow::new();
            let mut seen = String::new();
            let mut samples = [0i16; FRAMES_PER_PACKET * 2];
            let mut bytes = [0u8; PACKET_BYTES];
            loop {
                if done.load(Ordering::Relaxed)
                    && jitter.lock().map(|b| b.occupancy_frames() < FRAMES_PER_PACKET).unwrap_or(true)
                {
                    break;
                }
                if let Ok(mut buffer) = jitter.lock() {
                    buffer.pull(&mut samples);
                }
                // Off unless mic_echo is on. Playback timing is unchanged.
                micecho::push_playback_stereo(&samples);
                for (i, sample) in samples.iter().enumerate() {
                    bytes[i * 2..i * 2 + 2].copy_from_slice(&sample.to_le_bytes());
                }
                follow_sink(&mut playback, &mut follow, &mut seen, &sink_slot, spec);
                // pa_simple_write blocks once the ~30 ms server buffer is
                // full, which paces this loop at packet cadence.
                match playback.write(&bytes) {
                    SwitchEvent::Committed => {
                        if let Some(name) = follow.commit() {
                            log_action(format!("audio playback reopened on the default sink {name}"));
                        }
                    }
                    SwitchEvent::Restored => {
                        follow.reject();
                        log_action("audio playback kept the current stream");
                    }
                    SwitchEvent::None => {}
                }
            }
        });
    if spawned.is_err() {
        watch_stop.store(true, Ordering::Relaxed);
    }
}

/// One microphone uplink message: `first_frame` u32 LE + mono s16 PCM.
pub fn encode_mic_message(first_frame: u32, pcm: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(4 + pcm.len());
    message.extend_from_slice(&first_frame.to_le_bytes());
    message.extend_from_slice(pcm);
    message
}

enum MicIn {
    Pipe(micpipe::PwCapture),
    Pulse(Pulse),
}

impl MicIn {
    fn read(&mut self, buf: &mut [u8]) -> bool {
        match self {
            MicIn::Pipe(pipe) => pipe.read(buf),
            MicIn::Pulse(pulse) => pulse.read_pcm(buf),
        }
    }
}

/// Microphone entry point: sends 10 ms mono packets for the whole session.
/// The game's talk button is what other players hear.
pub fn spawn_microphone(tx: Sender<Vec<u8>>) {
    std::thread::Builder::new()
        .name("audio-mic".into())
        .spawn(move || {
            let spec = SampleSpec { format: PA_SAMPLE_S16LE, rate: 48_000, channels: 1 };
            let mut opened = None;
            for attempt in miccapture::attempts() {
                if let Some(node) = attempt.node.as_deref() {
                    match micpipe::open(node) {
                        Ok(pipe) => {
                            log_action(format!("microphone record started 48kHz mono source={node}"));
                            opened = Some((MicIn::Pipe(pipe), attempt.tap));
                            break;
                        }
                        Err(err) => {
                            log_action(format!("microphone source {node} failed ({err})"));
                        }
                    }
                } else if let Some(pulse) = load_stream(
                    PA_STREAM_RECORD,
                    "Microphone",
                    spec,
                    &record_buffer_attr(),
                    None,
                ) {
                    log_action("microphone record started 48kHz mono source=default");
                    opened = Some((MicIn::Pulse(pulse), attempt.tap));
                    break;
                }
            }
            let Some((mut input, tap)) = opened else {
                log_action("microphone unavailable");
                return;
            };
            let mut eq = miceq::Chain::for_tap(tap);
            let gain = miceq::gain_for(tap);
            log_action(format!("microphone eq {} gain {gain:.2}", eq.name()));
            let mut first_frame: u32 = 0;
            let mut pcm = vec![0u8; MIC_PACKET_BYTES];
            let mut echo = micecho::Stage::new();
            loop {
                if !input.read(&mut pcm) {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                eq.apply(&mut pcm, gain);
                echo.apply(&mut pcm);
                if tx.send(encode_mic_message(first_frame, &pcm)).is_err() {
                    break;
                }
                first_frame = first_frame.wrapping_add(MIC_PACKET_FRAMES);
            }
        })
        .ok();
}

/// Keeps the cadence constant referenced on builds without playback.
#[allow(dead_code)]
fn _cadence_marker() -> Duration {
    Duration::from_millis(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mic_message_layout_is_first_frame_then_mono_pcm() {
        let message = encode_mic_message(480, &[1, 2, 3, 4]);
        assert_eq!(&message[0..4], &480u32.to_le_bytes());
        assert_eq!(&message[4..], &[1, 2, 3, 4]);
    }

    #[test]
    fn payload_start_accounts_for_repeated_previous_packet() {
        // Single packet: starts at first_frame. With redundancy the
        // payload's first frame is one packet earlier.
        assert_eq!(payload_start_frame(1_000, PACKET_BYTES), 1_000);
        assert_eq!(payload_start_frame(1_000, PACKET_BYTES * 2), 760);
        assert_eq!(payload_start_frame(100, PACKET_BYTES * 2), 100u32.wrapping_sub(240));
    }

    #[test]
    fn buffer_attrs_bound_playback_and_fragment_record() {
        let playback = playback_buffer_attr();
        assert_eq!(playback.tlength, 1_440 * 4);
        assert_eq!(playback.minreq, PACKET_BYTES as u32);
        let record = record_buffer_attr();
        assert_eq!(record.fragsize, MIC_PACKET_BYTES as u32);
        assert_eq!(record.maxlength, MIC_PACKET_BYTES as u32 * 4);
        assert_ne!(record.maxlength, u32::MAX);
    }
}
