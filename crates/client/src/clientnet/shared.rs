//! Shared cross-thread state between the OpenXR render loop, transport, control, and decode threads.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize};
use std::sync::{Arc, Mutex};

use framedesktop_protocol::{InputState, CODEC_HEVC};

use crate::decode::Nv12;

#[derive(Clone, Default)]
pub struct NetStats {
    pub decoded_fps: u32,
    pub bitrate_bps: u32,
    pub loss_permille: u32,
    pub frames_repaired: u32,
    pub frames_lost: u32,
    pub decode_ms_x10: u32,
    pub rtt_ms: u32,
    pub codec: u8,
    pub width: u32,
    pub height: u32,
}

/// State shared between the render loop and the network/decode threads.
/// Contract (Section 4 owns this shape; Section 6 renders from it):
/// `cursor` is in encoded-frame pixels; `monitors` holds display strings;
/// `net_stats` is the performance-overlay source.
pub struct Shared {
    pub latest: Arc<Mutex<Option<Nv12>>>,
    pub aspect: Arc<Mutex<f32>>,
    pub picture: Arc<Mutex<(u32, u32)>>,
    pub decoded: Arc<AtomicU64>,
    /// Pictures the decoder handed back, counting ones a newer picture
    /// from the same poll replaced before they were shown.
    pub pictures_out: Arc<AtomicU64>,
    pub submitted: Arc<AtomicU64>,
    pub refresh_millihz: Arc<AtomicUsize>,
    /// Refresh rates the headset runtime offers, millihertz, sent in caps.
    pub refresh_rates: Arc<Mutex<Vec<u32>>>,
    /// PC monitor refresh, hertz, from the host monitor list. 0 until it arrives.
    pub monitor_hz: Arc<AtomicUsize>,
    pub cursor: Arc<Mutex<Option<framedesktop_protocol::CursorPos>>>,
    pub cursor_shape: Arc<Mutex<Option<(u32, u32, i32, i32, Vec<u8>)>>>,
    pub monitors: Arc<Mutex<Vec<String>>>,
    pub host_stats: Arc<Mutex<String>>,
    /// 0 none, 1 hide the stream strip, 2 show it. The render thread applies this.
    pub show_stats_req: Arc<AtomicU8>,
    pub codec: Arc<AtomicU8>,
    pub net_stats: Arc<Mutex<NetStats>>,
    pub decode_ms_x10: Arc<AtomicUsize>,
    /// Most access units inside the hardware decoder since the last feedback.
    pub decoder_depth: Arc<AtomicUsize>,
    pub steamvr_active: Arc<AtomicBool>,
    pub want_local_keyframe: Arc<AtomicBool>,
    /// Frames dropped as stale by ordering/latest-wins rules (A1).
    pub stale_drops: Arc<AtomicU64>,
    /// Host-reported VR state string for the menu label (V1).
    pub vr_state: Arc<Mutex<String>>,
    /// Host-reported "a VR server process is running" flag (V1).
    pub vr_server: Arc<AtomicBool>,
    /// Host-reported microphone routing state for honest UI copy (W9).
    pub mic_route: Arc<Mutex<String>>,
    /// 0 while a stream is starting, 1 while the PC is answering, 2 when it goes quiet.
    pub link: Arc<AtomicU8>,
    /// `decodefault::DECODER_*`: why the last decoder open failed, 0 once one opens.
    pub decoder_fault: Arc<AtomicU8>,
    /// Set when the PC answered with an incompatible protocol version, so the
    /// UI can tell the user to update both sides to match.
    pub incompatible: Arc<AtomicBool>,
    /// Host no-IDR recovery notice (`cmd=recovery`). Empty until the host
    /// sends one, which an older host and an unset recovery knob never do.
    pub recovery_note: Arc<Mutex<RecoveryNote>>,
    /// Host "Start with Windows", from the stats reply. Meaningful after `host_flags_known`.
    pub host_startup: Arc<AtomicBool>,
    /// Host "Show frame rate", from the stats reply.
    pub host_show_fps: Arc<AtomicBool>,
    /// Host "Light mode", from the stats reply.
    pub host_light_mode: Arc<AtomicBool>,
    pub host_light_known: Arc<AtomicBool>,
    pub host_flags_known: Arc<AtomicBool>,
}

/// Latest `cmd=recovery` from the host. `frame_gen` bumps when a picture id
/// is named, so the video thread notices a new recovery without missing one
/// that reuses a frame id.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecoveryNote {
    pub mode: Option<crate::frameseq::HostRecovery>,
    pub frame_id: Option<u32>,
    pub frame_gen: u64,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            latest: Arc::new(Mutex::new(None)),
            aspect: Arc::new(Mutex::new(16.0 / 9.0)),
            picture: Arc::new(Mutex::new((0, 0))),
            decoded: Arc::new(AtomicU64::new(0)),
            pictures_out: Arc::new(AtomicU64::new(0)),
            submitted: Arc::new(AtomicU64::new(0)),
            refresh_millihz: Arc::new(AtomicUsize::new(0)),
            refresh_rates: Arc::new(Mutex::new(Vec::new())),
            monitor_hz: Arc::new(AtomicUsize::new(0)),
            cursor: Arc::new(Mutex::new(None)),
            cursor_shape: Arc::new(Mutex::new(None)),
            monitors: Arc::new(Mutex::new(Vec::new())),
            host_stats: Arc::new(Mutex::new(String::new())),
            show_stats_req: Arc::new(AtomicU8::new(0)),
            codec: Arc::new(AtomicU8::new(CODEC_HEVC)),
            net_stats: Arc::new(Mutex::new(NetStats::default())),
            decode_ms_x10: Arc::new(AtomicUsize::new(0)),
            decoder_depth: Arc::new(AtomicUsize::new(0)),
            steamvr_active: Arc::new(AtomicBool::new(false)),
            want_local_keyframe: Arc::new(AtomicBool::new(false)),
            stale_drops: Arc::new(AtomicU64::new(0)),
            vr_state: Arc::new(Mutex::new("desktop".to_string())),
            vr_server: Arc::new(AtomicBool::new(false)),
            mic_route: Arc::new(Mutex::new("microphone not routed".to_string())),
            link: Arc::new(AtomicU8::new(0)),
            decoder_fault: Arc::new(AtomicU8::new(0)),
            incompatible: Arc::new(AtomicBool::new(false)),
            recovery_note: Arc::new(Mutex::new(RecoveryNote::default())),
            host_startup: Arc::new(AtomicBool::new(false)),
            host_show_fps: Arc::new(AtomicBool::new(false)),
            host_light_mode: Arc::new(AtomicBool::new(false)),
            host_light_known: Arc::new(AtomicBool::new(false)),
            host_flags_known: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Outbound messages from the render/input side to the network thread.
pub enum Out {
    /// Full pointer/key state (H3/H4).
    Input(InputState),
    /// A `cmd=...` control message for the TCP channel.
    Control(String),
}
