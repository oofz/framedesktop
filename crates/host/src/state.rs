//! Process-wide streaming state shared by the capture, network, control,
//! and window threads. Atomics keep the video path lock-free.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Mutex;

use framedesktop_protocol::{CursorPos, CODEC_H264};

/// Target capture/encode frame rate, from the display pair and the preset.
/// `apply_preset_caps` sets it before capture starts; 90 is never streamed.
pub static TARGET_FPS: AtomicU32 = AtomicU32::new(90);
/// Quality preset index. 0 Sharp, 1 Balanced, 2 Smooth, 3 Battery.
pub static PRESET: AtomicU8 = AtomicU8::new(0);
/// PC monitor refresh, hertz. 0 until capture reports it.
pub static MONITOR_HZ: AtomicU32 = AtomicU32::new(0);
/// Headset panel refresh, hertz. 0 until the client reports it.
pub static HEADSET_HZ: AtomicU32 = AtomicU32::new(0);
/// Codec ids the connected headset said it can decode.
static CLIENT_CODECS: Mutex<Vec<u8>> = Mutex::new(Vec::new());
/// Refresh rates the headset's runtime offers, millihertz (`rates=` in caps).
static HEADSET_RATES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

pub fn set_headset_rates(rates: Vec<u32>) {
    if let Ok(mut guard) = HEADSET_RATES.lock() {
        *guard = rates;
    }
}

pub fn headset_rates() -> Vec<u32> {
    HEADSET_RATES.lock().map(|g| g.clone()).unwrap_or_default()
}
/// Megapixels a second the headset decodes AV1 at in software, 0 when it
/// decodes AV1 in hardware or not at all.
pub static HEADSET_AV1_SOFT_MPIX: AtomicU32 = AtomicU32::new(0);
/// Pixels in one encoded frame, 0 until capture opens.
pub static ENCODE_PIXELS: AtomicU32 = AtomicU32::new(0);
/// Live encoder bitrate chosen by the adaptive controller (S2).
pub static BITRATE_BPS: AtomicU32 = AtomicU32::new(60_000_000);
/// Bitrate the encoder was last given, with the frame budget stretch
/// (framebudget.rs). Pacing follows it.
pub static ENCODE_BPS: AtomicU32 = AtomicU32::new(0);
/// Preset bitrate cap (H6).
pub static BITRATE_CAP_BPS: AtomicU32 = AtomicU32::new(100_000_000);
/// Measured loss in per-mille, drives the FEC share (S1/S2).
pub static LOSS_PERMILLE: AtomicU32 = AtomicU32::new(50);
/// The connected headset drops shards of frames it already assembled, so
/// parity shards are safe to send. An older headset re-requests most of
/// every frame when parity completes it early, and gets no parity.
pub static CLIENT_FEC_SAFE: AtomicBool = AtomicBool::new(false);
/// Selected monitor index (W4).
pub static MONITOR_INDEX: AtomicUsize = AtomicUsize::new(0);
/// Extra screens in the room. The scene reloads this when the generation changes.
pub static SCENE_SCREENS: Mutex<String> = Mutex::new(String::new());
pub static SCENE_SCREENS_GEN: AtomicU64 = AtomicU64::new(0);
/// Encoder for fresh settings and the first auto pick (E60).
pub const DEFAULT_CODEC: u8 = CODEC_H264;
/// Negotiated codec id (S4).
pub static CODEC: AtomicU8 = AtomicU8::new(DEFAULT_CODEC);
/// Set while SteamVR owns the headset (V1); capture and audio pause.
/// Overlay mode ignores this: SteamVR running is required, not a reason to stop.
pub static STEAMVR_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Dashboard-overlay front-end. No native client, no own audio path.
pub static OVERLAY_MODE: AtomicBool = AtomicBool::new(false);
/// Scene loop is drawing the desktop. The tray reads this instead of waiting for a network client.
pub static SCENE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Frames presented by the scene loop in the last full second.
pub static SCENE_FPS: AtomicU32 = AtomicU32::new(0);
/// Headset badge under the desktop. The desktop window switch writes this.
pub static SHOW_FPS: AtomicBool = AtomicBool::new(true);
/// Material 3 light color theme across desktop window, SteamVR, and standalone.
pub static LIGHT_MODE: AtomicBool = AtomicBool::new(false);
/// Mirror of the headset's saved stream-strip switch. The headset file is
/// the stored copy; this only tracks what the headset last reported.
pub static HEADSET_STATS: AtomicBool = AtomicBool::new(false);
/// 1 asks the control thread to tell the headset to hide the strip, 2 to show it.
pub static HEADSET_STATS_PUSH: AtomicU8 = AtomicU8::new(0);
/// Asks the control thread to tell the connected headset that the PC is
/// launching SteamVR so the standalone client steps aside cleanly.
static VR_LAUNCH_PUSH: AtomicBool = AtomicBool::new(false);
/// Desktop settings window is on screen.
pub static WINDOW_OPEN: AtomicBool = AtomicBool::new(true);
pub static CLIENT_CONNECTED: AtomicBool = AtomicBool::new(false);
/// False while the headset proximity / presence sensor reports the user took
/// the headset off (XR_EXT_user_presence in standalone, HMD Standby in SteamVR).
pub static USER_PRESENT: AtomicBool = AtomicBool::new(true);
/// Stream host is waiting for a headset to enter the on-screen code.
pub static PAIRING_REQUIRED: AtomicBool = AtomicBool::new(false);
/// A headset tried to connect with an incompatible protocol version; the UI
/// shows "update one side to match" until a compatible client connects.
pub static PROTOCOL_MISMATCH: AtomicBool = AtomicBool::new(false);
/// Socket address of the streaming client. Empty while no client is connected.
pub static CLIENT_ADDR: Mutex<String> = Mutex::new(String::new());
/// Reported version of the connected headset client (`ver=` in caps, or `"0.0.0"` for pre-0.1.3 clients).
static CLIENT_VERSION: Mutex<String> = Mutex::new(String::new());

pub fn set_client_version(ver: &str) {
    if let Ok(mut guard) = CLIENT_VERSION.lock() {
        *guard = ver.to_string();
    }
}

pub fn client_version() -> String {
    CLIENT_VERSION.lock().map(|g| g.clone()).unwrap_or_default()
}

/// True when a headset client is connected and running an older version than this host.
pub fn headset_update_available() -> bool {
    if !CLIENT_CONNECTED.load(Ordering::Relaxed) {
        return false;
    }
    let ver = client_version();
    if ver.is_empty() {
        return false;
    }
    crate::updater::is_newer(&ver, crate::updater::current_version())
}
/// Bytes currently queued in the network outbox (backpressure, S1).
pub static OUTBOX_BYTES: AtomicU64 = AtomicU64::new(0);
/// Pacing floor, bit/s (E83). During a congestion-backoff cooldown the sender
/// paces at the pre-backoff rate so the queue keeps draining at the old speed
/// while the encoder makes smaller frames; 0 means no floor.
pub static PACE_FLOOR_BPS: AtomicU32 = AtomicU32::new(0);
/// Encoder reported long-term-reference support at probe time (step 0).
pub static LTR_SUPPORTED: AtomicBool = AtomicBool::new(false);
/// One-shot request: encode a recovery frame (LTR if supported, else capped IDR).
pub static WANT_RECOVERY: AtomicBool = AtomicBool::new(false);
/// Latest no-IDR recovery picture, published when that picture is queued.
/// `frames == 0` is reference invalidation. The control thread sends it once.
struct RecoverySignal {
    frames: u32,
    frame_id: u32,
    seq: u64,
}
static RECOVERY_SIGNAL: Mutex<Option<RecoverySignal>> = Mutex::new(None);
static RECOVERY_SEQ: AtomicU64 = AtomicU64::new(0);
/// Last measured round-trip / stats line for the window and tray tooltip.
pub static HOST_STATS: Mutex<String> = Mutex::new(String::new());
/// Latest captured PC cursor position in encoded-frame pixels.
pub static CURSOR: Mutex<Option<CursorPos>> = Mutex::new(None);
/// Latest cursor shape as (width, height, hot_x, hot_y, BGRA pixels), for
/// the control channel (Q4 step 2). Version bumps on every shape change.
pub static CURSOR_SHAPE: Mutex<Option<(u32, u32, i32, i32, Vec<u8>)>> = Mutex::new(None);
pub static CURSOR_SHAPE_VERSION: AtomicU64 = AtomicU64::new(0);
/// Audio route: "headset", "both", or "pc".
pub static AUDIO_ROUTE: Mutex<String> = Mutex::new(String::new());
/// Sharpening is a client-side setting; the host only mirrors the preset fps/cap.

/// Remember a no-IDR recovery picture so the control thread can name it.
/// `frames == 0` means the lost reference was invalidated.
pub fn publish_recovery(frames: u32, frame_id: u32) {
    let seq = RECOVERY_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    if let Ok(mut guard) = RECOVERY_SIGNAL.lock() {
        *guard = Some(RecoverySignal { frames, frame_id, seq });
    }
}

/// The newest unpublished-or-published recovery notice. `seq` lets the
/// control thread send each one once.
pub fn recovery_signal() -> Option<(u32, u32, u64)> {
    RECOVERY_SIGNAL.lock().ok().and_then(|guard| guard.as_ref().map(|signal| (signal.frames, signal.frame_id, signal.seq)))
}

/// Drop a notice from a previous control connection.
pub fn clear_recovery_signal() {
    if let Ok(mut guard) = RECOVERY_SIGNAL.lock() {
        *guard = None;
    }
}

/// Control text for a no-IDR recovery. `frames == 0` is invalidation.
/// `frame_id` names the first recovery picture when it is known.
pub fn recovery_notice(frames: u32, frame_id: Option<u32>) -> String {
    let mut text = if frames == 0 {
        "cmd=recovery;mode=invalidate".to_string()
    } else {
        format!("cmd=recovery;mode=wave;frames={frames}")
    };
    if let Some(id) = frame_id {
        text.push_str(&format!(";frame={id}"));
    }
    text
}

pub fn set_stats(text: String) {
    if let Ok(mut guard) = HOST_STATS.lock() {
        *guard = text;
    }
}

pub fn stats() -> String {
    HOST_STATS.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Cap and capture-to-send, appended to the existing once-per-second summary.
/// Both are what the desktop connection panel already shows beside those counters.
pub fn with_headset_fields(summary: &str, cap_bps: u32, capture_us: Option<u32>) -> String {
    let mut text = summary.to_string();
    text.push_str(&format!(" cap={cap_bps}"));
    if let Some(us) = capture_us {
        text.push_str(&format!(" capture_us={us}"));
    }
    text
}

/// One outbound `cmd=show_stats` for the control thread, if the window asked.
pub fn take_headset_stats_push() -> Option<String> {
    match HEADSET_STATS_PUSH.swap(0, Ordering::Relaxed) {
        1 => Some("cmd=show_stats;on=0".to_string()),
        2 => Some("cmd=show_stats;on=1".to_string()),
        _ => None,
    }
}

/// Queue a `cmd=vr_state;state=launching` notice for the connected headset.
pub fn request_client_vr_yield() {
    VR_LAUNCH_PUSH.store(true, Ordering::SeqCst);
}

/// Consume the pending VR-launch notice inside the control thread.
pub fn take_client_vr_yield() -> bool {
    VR_LAUNCH_PUSH.swap(false, Ordering::SeqCst)
}

/// True while the control thread has not yet flushed the VR-launch notice.
pub fn client_vr_yield_pending() -> bool {
    VR_LAUNCH_PUSH.load(Ordering::SeqCst)
}

/// The headset reported its saved switch. Does not ask to send it back.
pub fn note_headset_stats(on: bool) {
    HEADSET_STATS.store(on, Ordering::Relaxed);
}

/// Desktop connection panel flipped the switch. Returns the new value.
pub fn toggle_headset_stats() -> bool {
    let on = !HEADSET_STATS.load(Ordering::Relaxed);
    HEADSET_STATS.store(on, Ordering::Relaxed);
    HEADSET_STATS_PUSH.store(if on { 2 } else { 1 }, Ordering::Relaxed);
    on
}

pub fn client_addr() -> String {
    CLIENT_ADDR.lock().map(|g| g.clone()).unwrap_or_default()
}

pub fn set_client_codecs(codecs: Vec<u8>) {
    if let Ok(mut guard) = CLIENT_CODECS.lock() {
        *guard = codecs;
    }
}

pub fn client_codecs() -> Vec<u8> {
    CLIENT_CODECS.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Frame rate cap for AV1 when the headset decodes it in software.
pub fn soft_av1_fps() -> Option<u32> {
    let megapixels = HEADSET_AV1_SOFT_MPIX.load(Ordering::Relaxed);
    if megapixels == 0 {
        return None;
    }
    Some(framedesktop_protocol::rate::soft_decode_fps(megapixels, encode_pixels()))
}

/// What the headset's software AV1 decoder holds at the stream size, with a
/// quarter left over, and not raised to the 30 fps floor the cap uses.
pub fn soft_av1_measured_fps() -> Option<u32> {
    let megapixels = HEADSET_AV1_SOFT_MPIX.load(Ordering::Relaxed);
    (megapixels != 0).then(|| (u64::from(megapixels) * 750_000 / u64::from(encode_pixels())) as u32)
}

/// The codec holds less than the usable floor at this size. Only `--dev` may pick it then.
pub fn codec_too_slow(codec: u8) -> bool {
    match codec {
        framedesktop_protocol::CODEC_AV1 => crate::codeclabel::too_slow(soft_av1_measured_fps()),
        framedesktop_protocol::CODEC_HEVC => crate::codeclabel::too_slow(hevc_fps()),
        _ => false,
    }
}

/// Encoder engines NVENC reported on its last open, 0 before one opened.
pub static NVENC_ENGINES: AtomicU32 = AtomicU32::new(0);

/// Pixels a second one engine encodes in direct NVENC HEVC at 16x16 coding
/// units: 415 fps at 3440x1440 over three hardware NVENC engines in testing,
/// less the 5 percent the live stream lost to it at 8x8 (E54, E58).
const HEVC_PIXELS_PER_SEC_PER_ENGINE: u64 = 620_000_000;

/// HEVC's encode rate at this size when it is below what the stream asks for.
/// `None` until NVENC has reported its engine count.
pub fn hevc_fps() -> Option<u32> {
    if !crate::nvenc::wanted(framedesktop_protocol::CODEC_HEVC) {
        return None;
    }
    let fps = hevc_estimate_fps(NVENC_ENGINES.load(Ordering::Relaxed), encode_pixels())?;
    (fps < stream_fps()).then_some(fps)
}

fn hevc_estimate_fps(engines: u32, pixels: u32) -> Option<u32> {
    (engines != 0).then(|| (HEVC_PIXELS_PER_SEC_PER_ENGINE * u64::from(engines.min(3)) / u64::from(pixels.max(1))) as u32)
}

pub fn stream_fps() -> u32 {
    framedesktop_protocol::rate::stream_rate(
        PRESET.load(Ordering::Relaxed),
        MONITOR_HZ.load(Ordering::Relaxed),
        HEADSET_HZ.load(Ordering::Relaxed),
    )
    .1
}

fn encode_pixels() -> u32 {
    match ENCODE_PIXELS.load(Ordering::Relaxed) {
        0 => 3440 * 1440,
        pixels => pixels,
    }
}

/// Why this process is leaving its current mode. `0` means keep running.
pub const EXIT_NONE: u8 = 0;
/// Tray Quit. Leave SteamVR running.
pub const EXIT_QUIT: u8 = 1;
/// Mode selector asked for the SteamVR scene.
pub const EXIT_TO_SCENE: u8 = 2;
/// Mode selector asked for the standalone host.
pub const EXIT_TO_STREAM: u8 = 3;
/// SteamVR itself closed. This process stays up and becomes the standalone host.
pub const EXIT_STEAMVR_CLOSED: u8 = 4;
/// A game took the scene. Become the standalone host and return when that game leaves.
pub const EXIT_YIELD_TO_GAME: u8 = 5;
/// Self-updater replaced the executable; tear down cleanly and launch the new binary.
pub const EXIT_UPDATE_RESTART: u8 = 6;

pub static APP_EXIT: AtomicU8 = AtomicU8::new(EXIT_NONE);

/// The standalone process is watching for the game that replaced the scene.
/// Cleared when that return happens, when SteamVR exits, or when the user
/// picks standalone.
pub static SCENE_RESUME: AtomicBool = AtomicBool::new(false);
/// This process should take the scene back. OpenVR init must not start SteamVR.
pub static SCENE_RETURN_LAUNCH: AtomicBool = AtomicBool::new(false);
/// The next `--scene` relaunch is that return, so it carries the private guard.
pub static AUTO_SCENE_RETURN: AtomicBool = AtomicBool::new(false);
/// The user chose Exit SteamVR from the scene bar; ask vrmonitor to quit after
/// `VR_ShutdownInternal()` finishes.
static LEAVE_STEAMVR: AtomicBool = AtomicBool::new(false);

/// Record that SteamVR went away, unless the user already chose quit or a mode.
pub fn note_steamvr_closed() {
    let _ = APP_EXIT.compare_exchange(EXIT_NONE, EXIT_STEAMVR_CLOSED, Ordering::SeqCst, Ordering::SeqCst);
}

/// Record that another app took the scene. Same rule as `note_steamvr_closed`:
/// a choice the user already made wins.
pub fn note_yielded_to_game() {
    let _ = APP_EXIT.compare_exchange(EXIT_NONE, EXIT_YIELD_TO_GAME, Ordering::SeqCst, Ordering::SeqCst);
}

pub fn arm_scene_resume() {
    SCENE_RESUME.store(true, Ordering::SeqCst);
}

pub fn clear_scene_resume() {
    SCENE_RESUME.store(false, Ordering::SeqCst);
}

/// Leave the SteamVR scene and relaunch this process with `--stream`.
/// Does not start SteamVR and does not launch a headset client.
pub fn request_standalone() {
    clear_scene_resume();
    let _ = APP_EXIT.compare_exchange(EXIT_NONE, EXIT_TO_STREAM, Ordering::SeqCst, Ordering::SeqCst);
}

/// Leave the standalone host and relaunch this process with `--scene`.
pub fn request_scene() {
    clear_scene_resume();
    clear_auto_scene_return();
    let _ = APP_EXIT.compare_exchange(EXIT_NONE, EXIT_TO_SCENE, Ordering::SeqCst, Ordering::SeqCst);
}

/// Ask the scene exit path to close SteamVR cleanly after disconnecting from OpenVR.
pub fn request_leave_steamvr() {
    LEAVE_STEAMVR.store(true, Ordering::SeqCst);
}

pub fn take_leave_steamvr() -> bool {
    LEAVE_STEAMVR.swap(false, Ordering::SeqCst)
}

/// Whether a client `vr_yield` should swap the standalone host into `--scene`.
/// When `scene_resume` is armed, a VR game already owns the scene and the
/// return watcher will reclaim it once that game leaves.
pub fn scene_on_vr_yield(scene_resume: bool) -> bool {
    !scene_resume
}

pub fn scene_resume_armed() -> bool {
    SCENE_RESUME.load(Ordering::SeqCst)
}

pub fn arm_scene_return_launch() {
    SCENE_RETURN_LAUNCH.store(true, Ordering::SeqCst);
}

pub fn scene_return_launch() -> bool {
    SCENE_RETURN_LAUNCH.load(Ordering::SeqCst)
}

pub fn arm_auto_scene_return() {
    AUTO_SCENE_RETURN.store(true, Ordering::SeqCst);
}

pub fn clear_auto_scene_return() {
    AUTO_SCENE_RETURN.store(false, Ordering::SeqCst);
}

pub fn auto_scene_return() -> bool {
    AUTO_SCENE_RETURN.load(Ordering::SeqCst)
}

/// OpenVR scene-application states. The numbers are `EVRSceneApplicationState`.
#[cfg(test)]
pub const SCENE_APP_NONE: u32 = 0;
pub const SCENE_APP_STARTING: u32 = 1;
pub const SCENE_APP_QUITTING: u32 = 2;
pub const SCENE_APP_RUNNING: u32 = 3;
pub const SCENE_APP_WAITING: u32 = 4;

/// `VREvent_Quit` covers both SteamVR exiting and another app taking the
/// scene. A driver shutdown or a lost connection is SteamVR leaving. A
/// compositor that is still up is a game taking the scene.
pub fn yielded_to_game(driver_requested_quit: bool, connection_lost: bool, runtime_up: bool) -> bool {
    runtime_up && !driver_requested_quit && !connection_lost
}

/// The standalone control drops a pending return. Choosing the scene does not.
pub fn resume_after_standalone(resume: bool, chose_standalone: bool) -> bool {
    resume && !chose_standalone
}

/// What one poll of the running scene app means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneSeen {
    /// The query failed. SteamVR still looks up. Look again later.
    Unknown,
    /// No other application holds the scene.
    Gone,
    /// Another app is starting or running.
    /// `confirmed` means it got past Starting, so a later `Gone` is the game leaving.
    Present { confirmed: bool },
}

/// One second of the return watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneReturn {
    Wait,
    Relaunch,
    Stop,
}

/// Remembers that a replacing app was actually in the scene, so an empty
/// sample before that app appears does not bounce straight back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneWatch {
    seen_game: bool,
}

impl SceneWatch {
    pub fn new() -> Self {
        Self { seen_game: false }
    }

    /// `resume` is cleared when the watch ends, including the one relaunch.
    pub fn poll(self, resume: &mut bool, steamvr_up: bool, seen: SceneSeen) -> (Self, SceneReturn) {
        if !*resume || !steamvr_up {
            *resume = false;
            return (Self { seen_game: false }, SceneReturn::Stop);
        }
        match seen {
            SceneSeen::Unknown => (self, SceneReturn::Wait),
            SceneSeen::Present { confirmed } => (Self { seen_game: self.seen_game || confirmed }, SceneReturn::Wait),
            SceneSeen::Gone if !self.seen_game => (self, SceneReturn::Wait),
            SceneSeen::Gone => {
                *resume = false;
                (Self { seen_game: false }, SceneReturn::Relaunch)
            }
        }
    }
}

/// Classify one applications-interface sample.
/// Our own process, including the scene process that just yielded, is not a game.
/// `Starting` blocks a return but does not count as the game having arrived.
pub fn scene_seen(pid: u32, alive: bool, state: u32, self_pid: u32, same_image: bool) -> SceneSeen {
    let ours = (pid != 0 && pid == self_pid) || same_image;
    if ours {
        return SceneSeen::Gone;
    }
    let starting = state == SCENE_APP_STARTING;
    let active = matches!(state, SCENE_APP_QUITTING | SCENE_APP_RUNNING | SCENE_APP_WAITING);
    let foreign = alive && pid != 0;
    if starting || active || foreign {
        SceneSeen::Present { confirmed: active || foreign }
    } else {
        SceneSeen::Gone
    }
}

/// `--scene-return` enters the scene only when SteamVR is already running.
/// The bool is whether this process should call scene init.
pub fn apply_scene_return(scene: bool, overlay: bool, stream: bool, session_live: bool, scene_return: bool) -> (bool, bool, bool, bool) {
    if !scene_return {
        return (scene, overlay, stream, false);
    }
    if session_live {
        (true, false, false, true)
    } else {
        (false, false, true, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_estimate_follows_the_engine_count_and_says_nothing_before_it_is_known() {
        let ultrawide = 3440 * 1440;
        assert_eq!(hevc_estimate_fps(0, ultrawide), None);
        assert_eq!(hevc_estimate_fps(1, ultrawide), Some(125));
        assert_eq!(hevc_estimate_fps(3, ultrawide), Some(375));
        assert_eq!(hevc_estimate_fps(4, ultrawide), Some(375), "the split uses at most three");
        assert_eq!(hevc_estimate_fps(3, 1920 * 1080), Some(896));
    }

    #[test]
    fn headset_fields_add_cap_and_capture_without_dropping_the_counters() {
        let line = with_headset_fields("frames_sent=10 bytes=20 nacks=3", 90_000_000, Some(6_400));
        assert!(line.starts_with("frames_sent=10 bytes=20 nacks=3 "));
        assert!(line.contains("cap=90000000"));
        assert!(line.contains("capture_us=6400"));
        let bare = with_headset_fields("frames_sent=10 bytes=20", 90_000_000, None);
        assert!(!bare.contains("capture_us"));
        assert!(bare.contains("cap=90000000"));
    }

    #[test]
    fn scene_resume_yielded_to_game_sets_resume_and_steamvr_closed_does_not() {
        assert!(yielded_to_game(false, false, true));
        assert!(!yielded_to_game(false, false, false), "the runtime is already gone");
        assert!(!yielded_to_game(true, false, true), "a driver asked SteamVR to exit");
        assert!(!yielded_to_game(false, true, true), "the quit was a lost connection");
        assert_eq!(apply_scene_return(true, false, false, false, true), (false, false, true, false));
        assert_eq!(apply_scene_return(true, false, false, true, true), (true, false, false, true));
        assert_eq!(apply_scene_return(false, false, true, true, false), (false, false, true, false));
    }

    #[test]
    fn scene_resume_explicit_standalone_clears_resume() {
        assert!(!resume_after_standalone(true, true));
        assert!(resume_after_standalone(true, false));
        let mut resume = resume_after_standalone(true, true);
        let (_, action) = SceneWatch::new().poll(&mut resume, true, SceneSeen::Gone);
        assert!(!resume);
        assert_eq!(action, SceneReturn::Stop);
    }

    #[test]
    fn scene_resume_game_present_does_not_relaunch() {
        let running = scene_seen(40, true, SCENE_APP_RUNNING, 7, false);
        assert_eq!(running, SceneSeen::Present { confirmed: true });
        assert_eq!(scene_seen(40, true, SCENE_APP_RUNNING, 7, true), SceneSeen::Gone, "our own image is not a game");
        assert_eq!(scene_seen(0, false, SCENE_APP_NONE, 7, false), SceneSeen::Gone);
        assert_eq!(scene_seen(0, false, SCENE_APP_STARTING, 7, false), SceneSeen::Present { confirmed: false });
        assert_eq!(scene_seen(40, true, SCENE_APP_QUITTING, 7, false), SceneSeen::Present { confirmed: true });
        let mut resume = true;
        let (watch, action) = SceneWatch::new().poll(&mut resume, true, running);
        assert_eq!(action, SceneReturn::Wait);
        assert!(resume);
        let (_, action) = watch.poll(&mut resume, true, SceneSeen::Present { confirmed: false });
        assert_eq!(action, SceneReturn::Wait);
        let mut resume = true;
        let (_, action) = SceneWatch::new().poll(&mut resume, true, SceneSeen::Gone);
        assert_eq!(action, SceneReturn::Wait, "the replacing app has not appeared");
        assert!(resume);
        let (watch, action) = SceneWatch::new().poll(&mut resume, true, SceneSeen::Present { confirmed: false });
        assert_eq!(action, SceneReturn::Wait);
        let (_, action) = watch.poll(&mut resume, true, SceneSeen::Gone);
        assert_eq!(action, SceneReturn::Wait, "a start that never became the scene does not relaunch");
        assert!(resume);
    }

    #[test]
    fn scene_resume_game_gone_and_steamvr_up_relaunches_once() {
        let mut resume = true;
        let (watch, action) = SceneWatch::new().poll(&mut resume, true, SceneSeen::Present { confirmed: true });
        assert_eq!(action, SceneReturn::Wait);
        let (watch, action) = watch.poll(&mut resume, true, SceneSeen::Gone);
        assert_eq!(action, SceneReturn::Relaunch);
        assert!(!resume, "the relaunch consumes the intent");
        let (_, action) = watch.poll(&mut resume, true, SceneSeen::Gone);
        assert_eq!(action, SceneReturn::Stop);
        let mut resume = true;
        let (watch, _) = SceneWatch::new().poll(&mut resume, true, SceneSeen::Present { confirmed: true });
        let (_, action) = watch.poll(&mut resume, false, SceneSeen::Gone);
        assert_eq!(action, SceneReturn::Stop, "SteamVR leaving does not relaunch the scene");
        assert!(!resume);
    }

    #[test]
    fn recovery_notice_names_the_mode_and_the_picture() {
        assert_eq!(recovery_notice(16, None), "cmd=recovery;mode=wave;frames=16");
        assert_eq!(recovery_notice(16, Some(40)), "cmd=recovery;mode=wave;frames=16;frame=40");
        assert_eq!(recovery_notice(0, Some(9)), "cmd=recovery;mode=invalidate;frame=9");
    }

    #[test]
    fn standalone_and_steamvr_transition_requests_update_exit_state() {
        assert!(scene_on_vr_yield(false), "returning to idle SteamVR switches host to scene");
        assert!(!scene_on_vr_yield(true), "returning to a running VR game must not take its scene");

        APP_EXIT.store(EXIT_NONE, Ordering::SeqCst);
        arm_scene_resume();
        arm_auto_scene_return();
        request_scene();
        assert_eq!(APP_EXIT.load(Ordering::SeqCst), EXIT_TO_SCENE);
        assert!(!scene_resume_armed());
        assert!(!auto_scene_return());
        request_standalone();
        assert_eq!(APP_EXIT.load(Ordering::SeqCst), EXIT_TO_SCENE, "an existing mode choice wins");

        APP_EXIT.store(EXIT_NONE, Ordering::SeqCst);
        request_standalone();
        assert_eq!(APP_EXIT.load(Ordering::SeqCst), EXIT_TO_STREAM);

        request_leave_steamvr();
        assert!(take_leave_steamvr());
        assert!(!take_leave_steamvr());
        APP_EXIT.store(EXIT_NONE, Ordering::SeqCst);
    }

    #[test]
    fn headset_update_available_detects_older_and_legacy_clients() {
        CLIENT_CONNECTED.store(false, Ordering::Relaxed);
        set_client_version("0.0.0");
        assert!(!headset_update_available(), "disconnected headset must not prompt");

        CLIENT_CONNECTED.store(true, Ordering::Relaxed);
        set_client_version("0.0.0");
        assert!(headset_update_available(), "legacy client without ver= must prompt");

        set_client_version("0.1.2");
        assert!(headset_update_available(), "older client version must prompt");

        set_client_version(crate::updater::current_version());
        assert!(!headset_update_available(), "matching version must not prompt");

        set_client_version("99.0.0");
        assert!(!headset_update_available(), "newer headset client must not prompt");

        CLIENT_CONNECTED.store(false, Ordering::Relaxed);
        set_client_version("");
    }
}
