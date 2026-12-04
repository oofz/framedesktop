//! Wire constants, packet types, payload codecs, and plaintext v3 HELLO framing.

use crate::handshake;

/// Short name for a video codec id. Unknown ids read as HEVC.
pub fn codec_name(codec: u8) -> &'static str {
    if codec == CODEC_H264 {
        "H.264"
    } else if codec == CODEC_AV1 {
        "AV1"
    } else {
        "HEVC"
    }
}

pub const PORT: u16 = 27500;

pub const MAGIC: [u8; 4] = *b"FD02";
/// Protocol v3: forward-secret session handshake (ephemeral X25519 + PSK) and
/// a confirmation tag before any media or input. v2 and earlier peers are
/// rejected: the key schedule and HELLO layout are incompatible.
pub const VERSION: u8 = 3;
pub const DIR_HOST: u8 = 1;
pub const DIR_CLIENT: u8 = 2;

pub const KIND_HELLO: u8 = 1;
pub const KIND_VIDEO: u8 = 2;
pub const KIND_MOUSE: u8 = 3;
pub const KIND_BUTTON: u8 = 4;
pub const KIND_WHEEL: u8 = 5;
/// Client to host: last-resort IDR request (rate-limited by the client).
pub const KIND_KEY_REQUEST: u8 = 6;
pub const KIND_FEEDBACK: u8 = 7;
pub const KIND_NACK: u8 = 8;
pub const KIND_LOST: u8 = 9;
pub const KIND_INPUT: u8 = 10;
pub const KIND_CURSOR_POS: u8 = 11;
pub const KIND_AUDIO: u8 = 12;
pub const KIND_PING: u8 = 13;
pub const KIND_PONG: u8 = 14;
/// Carried over the TCP control channel (length-prefixed sealed frames).
pub const KIND_CONTROL: u8 = 15;
/// Handshake confirmation tag, sealed under the session key. Both sides send
/// one and verify the peer's before any media or input is accepted.
pub const KIND_CONFIRM: u8 = 16;

pub const CODEC_HEVC: u8 = 1;
pub const CODEC_AV1: u8 = 2;
pub const CODEC_H264: u8 = 3;
pub const CODEC_VP9: u8 = 4;
pub const FLAG_KEYFRAME: u8 = 1;
/// Frame was encoded against a long-term reference (recovery frame).
pub const FLAG_RECOVERY: u8 = 2;
pub const BUTTON_LEFT: u8 = 1;
pub const BUTTON_RIGHT: u8 = 2;
pub const BUTTON_MIDDLE: u8 = 4;

/// Bytes of video in one datagram shard. Shard size is even, as the
/// Reed-Solomon encoder requires.
pub const CHUNK_BYTES: usize = 1400;

pub(crate) const HEADER: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    Hello(Hello),
    Video(VideoChunk),
    Mouse(MouseMove),
    Button(Button),
    Wheel(Wheel),
    KeyRequest,
    Feedback(Feedback),
    Nack(Nack),
    Lost(Lost),
    Input(InputState),
    CursorPos(CursorPos),
    Audio(AudioPacket),
    Ping(u64),
    Pong(u64),
    Control(String),
    /// Handshake confirmation tag (HMAC over the derived confirm key).
    Confirm([u8; 32]),
}

impl Packet {
    pub(crate) fn kind(&self) -> u8 {
        match self {
            Packet::Hello(_) => KIND_HELLO,
            Packet::Video(_) => KIND_VIDEO,
            Packet::Mouse(_) => KIND_MOUSE,
            Packet::Button(_) => KIND_BUTTON,
            Packet::Wheel(_) => KIND_WHEEL,
            Packet::KeyRequest => KIND_KEY_REQUEST,
            Packet::Feedback(_) => KIND_FEEDBACK,
            Packet::Nack(_) => KIND_NACK,
            Packet::Lost(_) => KIND_LOST,
            Packet::Input(_) => KIND_INPUT,
            Packet::CursorPos(_) => KIND_CURSOR_POS,
            Packet::Audio(_) => KIND_AUDIO,
            Packet::Ping(_) => KIND_PING,
            Packet::Pong(_) => KIND_PONG,
            Packet::Control(_) => KIND_CONTROL,
            Packet::Confirm(_) => KIND_CONFIRM,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub role: u8,
    pub width: u16,
    pub height: u16,
    /// Random per-launch nonce used for session-key derivation.
    pub nonce: [u8; 32],
    /// Decoder codec ids the sender can decode (client), or the chosen codec (host, one entry).
    pub codecs: Vec<u8>,
    /// Headset refresh in millihertz (client), 0 when unknown.
    pub refresh_millihz: u32,
    pub max_width: u16,
    pub max_height: u16,
    /// This HELLO follows a PC VR episode: resume without re-pairing (V1).
    pub resume: bool,
    /// `HELLO_FLAG_*` bits. A trailing byte, so older readers ignore it
    /// and an older sender reads as 0.
    pub flags: u8,
    /// Megapixels a second the client decodes AV1 at in software, 0 when
    /// AV1 is hardware decoded or absent. The host caps the AV1 frame rate
    /// with it. Trailing, so older readers ignore it.
    pub soft_av1_mpix: u16,
    /// Ephemeral X25519 public key for the forward-secret session handshake
    /// (protocol v3). Frozen for the lifetime of the session: the exact HELLO
    /// bytes carrying it are bound into the handshake transcript.
    pub ephemeral_public: [u8; 32],
}

/// The client drops shards of a frame it has already assembled. Without
/// this, parity that arrives after an early FEC completion opens a second
/// partial for the same frame, and that partial asks for most of the frame again.
pub const HELLO_FLAG_DONE_FILTER: u8 = 1;

impl Hello {
    pub fn new(role: u8, width: u16, height: u16, nonce: [u8; 32]) -> Self {
        Self {
            role,
            width,
            height,
            nonce,
            codecs: Vec::new(),
            refresh_millihz: 0,
            max_width: 0,
            max_height: 0,
            resume: false,
            flags: 0,
            soft_av1_mpix: 0,
            ephemeral_public: [0u8; 32],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoChunk {
    pub codec: u8,
    pub flags: u8,
    pub frame_id: u32,
    /// Capture time in microseconds (host monotonic, for latency stats).
    pub capture_us: u64,
    /// Shard index: 0..chunk_count are data, the rest are parity.
    pub chunk_index: u16,
    /// Number of data shards (k).
    pub chunk_count: u16,
    /// Number of parity shards (m).
    pub parity_count: u16,
    pub width: u16,
    pub height: u16,
    /// True length of the encoded frame before shard padding.
    pub total_len: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseMove {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub button: u8,
    pub down: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wheel {
    pub delta: i16,
    pub h_delta: i16,
}

/// Periodic headset feedback for adaptive bitrate (about every 50 ms).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feedback {
    pub bytes_received: u64,
    pub shards_received: u32,
    /// Shards missing before FEC repair, per interval.
    pub shards_lost: u32,
    pub frames_repaired: u32,
    pub frames_lost: u32,
    /// Arrival delay trend in microseconds (positive means queueing delay grew).
    pub delay_gradient_us: i32,
    pub decode_ms_x10: u16,
    pub decoder_queue: u16,
    /// Current headset refresh in millihertz.
    pub refresh_millihz: u32,
    pub frames_decoded: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nack {
    pub frame_id: u32,
    pub missing: Vec<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lost {
    pub frame_id: u32,
    pub last_decoded: u32,
}

/// Full pointer/key state. A lost datagram cannot leave a button held down,
/// because the next datagram carries the complete state again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputState {
    pub x: i32,
    pub y: i32,
    /// Bitmask of BUTTON_LEFT / BUTTON_RIGHT / BUTTON_MIDDLE.
    pub buttons: u8,
    pub wheel_v: i16,
    pub wheel_h: i16,
    /// Virtual-key codes currently held (keyboard panel / shortcuts).
    pub keys: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorPos {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    pub hot_x: i16,
    pub hot_y: i16,
}

/// Audio packet with a stream header (research doc section 1.5).
/// Stream 0 is PC-to-headset playback (48 kHz stereo, 5 ms packets);
/// stream 1 is headset-to-PC microphone (48 kHz mono, 10 ms packets).
/// Codec 0 is PCM s16le; codec 1 is reserved and not used in v1.
/// Flag bit 0: transmit-active. Bit 1: muted-by-user. Bit 2: redundancy
/// present (previous packet repeated at the front of `data`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioPacket {
    pub stream_id: u8,
    pub codec: u8,
    pub flags: u8,
    pub channels: u8,
    /// Sample-frame index of the first sample in `data` (drift math).
    pub first_frame: u32,
    /// Sender monotonic timestamp in microseconds (latency stats).
    pub capture_us: u64,
    pub data: Vec<u8>,
}

pub const AUDIO_STREAM_PLAYBACK: u8 = 0;
pub const AUDIO_STREAM_MIC: u8 = 1;
pub const AUDIO_FLAG_TRANSMIT: u8 = 1;
pub const AUDIO_FLAG_MUTED: u8 = 2;
pub const AUDIO_FLAG_REDUNDANCY: u8 = 4;

#[derive(Debug)]
pub enum PacketError {
    Short,
    Magic,
    Version,
    Crypto,
    Kind,
    Payload,
}

impl std::fmt::Display for PacketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PacketError::Short => write!(f, "short packet"),
            PacketError::Magic => write!(f, "bad magic"),
            PacketError::Version => write!(f, "bad version"),
            PacketError::Crypto => write!(f, "crypto"),
            PacketError::Kind => write!(f, "bad kind"),
            PacketError::Payload => write!(f, "bad payload"),
        }
    }
}

/// Serialize a HELLO as a plaintext datagram (protocol v3 handshake). HELLO is
/// not sealed: the session key does not exist until both ephemeral publics
/// have been exchanged. Authenticity comes afterwards from the confirmation
/// tag, which binds these exact bytes through the handshake transcript. The
/// 16-byte header matches `seal`'s so version/magic checks are uniform.
pub fn frame_hello(hello: &Hello) -> Vec<u8> {
    let payload = hello_payload(hello);
    let mut out = Vec::with_capacity(HEADER + payload.len());
    let mut header = [0u8; HEADER];
    header[0..4].copy_from_slice(&MAGIC);
    header[4] = VERSION;
    header[5] = KIND_HELLO;
    out.extend_from_slice(&header);
    out.extend_from_slice(&payload);
    out
}

/// The HELLO payload bytes bound into the handshake transcript (sender side).
pub fn hello_payload(hello: &Hello) -> Vec<u8> {
    encode_payload(&Packet::Hello(hello.clone()))
}

/// The received HELLO payload bytes bound into the transcript (receiver side):
/// the datagram with its 16-byte header stripped.
pub fn hello_transcript_bytes(datagram: &[u8]) -> &[u8] {
    &datagram[HEADER.min(datagram.len())..]
}

/// Parse a plaintext HELLO datagram. Returns `PacketError::Version` when the
/// peer speaks a different protocol version so the caller can show a clear
/// message instead of silently failing.
pub fn parse_hello(datagram: &[u8]) -> Result<Hello, PacketError> {
    if datagram.len() < HEADER {
        return Err(PacketError::Short);
    }
    if datagram[0..4] != MAGIC {
        return Err(PacketError::Magic);
    }
    if datagram[4] != VERSION {
        return Err(PacketError::Version);
    }
    if datagram[5] != KIND_HELLO {
        return Err(PacketError::Kind);
    }
    let payload = &datagram[HEADER..];
    // A v3 HELLO MUST carry the ephemeral public as its trailing field; a
    // payload too short to contain it is rejected rather than read as zeros,
    // so an absent ephemeral cannot force an all-zero Diffie-Hellman.
    if payload.len() < 38 {
        return Err(PacketError::Payload);
    }
    let codec_count = payload[37] as usize;
    // 38 fixed bytes + codecs + 12 bytes (refresh..soft_av1) + 32 ephemeral.
    if payload.len() < 38 + codec_count + 12 + handshake::PUBLIC_LEN {
        return Err(PacketError::Payload);
    }
    match decode_payload(KIND_HELLO, payload)? {
        Packet::Hello(hello) => Ok(hello),
        _ => Err(PacketError::Kind),
    }
}

/// A received datagram is a plaintext HELLO when its kind byte is HELLO.
/// Sealed packets never carry the HELLO kind in v3.
pub fn is_hello_frame(datagram: &[u8]) -> bool {
    datagram.len() >= 6 && datagram[0..4] == MAGIC && datagram[5] == KIND_HELLO
}

/// A datagram declares a protocol version this build cannot speak.
pub fn is_version_mismatch(datagram: &[u8]) -> bool {
    datagram.len() >= 5 && datagram[0..4] == MAGIC && datagram[4] != VERSION
}

pub(crate) fn encode_payload(packet: &Packet) -> Vec<u8> {
    match packet {
        Packet::Hello(hello) => {
            let mut out = Vec::with_capacity(45 + hello.codecs.len());
            out.push(hello.role);
            out.extend_from_slice(&hello.width.to_le_bytes());
            out.extend_from_slice(&hello.height.to_le_bytes());
            out.extend_from_slice(&hello.nonce);
            out.push(hello.codecs.len().min(255) as u8);
            out.extend_from_slice(&hello.codecs);
            out.extend_from_slice(&hello.refresh_millihz.to_le_bytes());
            out.extend_from_slice(&hello.max_width.to_le_bytes());
            out.extend_from_slice(&hello.max_height.to_le_bytes());
            out.push(u8::from(hello.resume));
            out.push(hello.flags);
            out.extend_from_slice(&hello.soft_av1_mpix.to_le_bytes());
            out.extend_from_slice(&hello.ephemeral_public);
            out
        }
        Packet::Video(video) => {
            let mut out = Vec::with_capacity(32 + video.data.len());
            out.push(video.codec);
            out.push(video.flags);
            out.extend_from_slice(&video.frame_id.to_le_bytes());
            out.extend_from_slice(&video.capture_us.to_le_bytes());
            out.extend_from_slice(&video.chunk_index.to_le_bytes());
            out.extend_from_slice(&video.chunk_count.to_le_bytes());
            out.extend_from_slice(&video.parity_count.to_le_bytes());
            out.extend_from_slice(&video.width.to_le_bytes());
            out.extend_from_slice(&video.height.to_le_bytes());
            out.extend_from_slice(&video.total_len.to_le_bytes());
            out.extend_from_slice(&[0u8; 4]); // reserved
            out.extend_from_slice(&video.data);
            out
        }
        Packet::Mouse(mouse) => {
            let mut out = Vec::with_capacity(8);
            out.extend_from_slice(&mouse.x.to_le_bytes());
            out.extend_from_slice(&mouse.y.to_le_bytes());
            out
        }
        Packet::Button(button) => vec![button.button, u8::from(button.down)],
        Packet::Wheel(wheel) => {
            let mut out = Vec::with_capacity(4);
            out.extend_from_slice(&wheel.delta.to_le_bytes());
            out.extend_from_slice(&wheel.h_delta.to_le_bytes());
            out
        }
        Packet::KeyRequest => Vec::new(),
        Packet::Feedback(f) => {
            let mut out = Vec::with_capacity(40);
            out.extend_from_slice(&f.bytes_received.to_le_bytes());
            out.extend_from_slice(&f.shards_received.to_le_bytes());
            out.extend_from_slice(&f.shards_lost.to_le_bytes());
            out.extend_from_slice(&f.frames_repaired.to_le_bytes());
            out.extend_from_slice(&f.frames_lost.to_le_bytes());
            out.extend_from_slice(&f.delay_gradient_us.to_le_bytes());
            out.extend_from_slice(&f.decode_ms_x10.to_le_bytes());
            out.extend_from_slice(&f.decoder_queue.to_le_bytes());
            out.extend_from_slice(&f.refresh_millihz.to_le_bytes());
            out.extend_from_slice(&f.frames_decoded.to_le_bytes());
            out
        }
        Packet::Nack(nack) => {
            let mut out = Vec::with_capacity(6 + nack.missing.len() * 2);
            out.extend_from_slice(&nack.frame_id.to_le_bytes());
            out.extend_from_slice(&(nack.missing.len() as u16).to_le_bytes());
            for index in &nack.missing {
                out.extend_from_slice(&index.to_le_bytes());
            }
            out
        }
        Packet::Lost(lost) => {
            let mut out = Vec::with_capacity(8);
            out.extend_from_slice(&lost.frame_id.to_le_bytes());
            out.extend_from_slice(&lost.last_decoded.to_le_bytes());
            out
        }
        Packet::Input(input) => {
            let mut out = Vec::with_capacity(14 + input.keys.len());
            out.extend_from_slice(&input.x.to_le_bytes());
            out.extend_from_slice(&input.y.to_le_bytes());
            out.push(input.buttons);
            out.extend_from_slice(&input.wheel_v.to_le_bytes());
            out.extend_from_slice(&input.wheel_h.to_le_bytes());
            out.push(input.keys.len().min(255) as u8);
            out.extend_from_slice(&input.keys);
            out
        }
        Packet::CursorPos(cursor) => {
            let mut out = Vec::with_capacity(13);
            out.extend_from_slice(&cursor.x.to_le_bytes());
            out.extend_from_slice(&cursor.y.to_le_bytes());
            out.push(u8::from(cursor.visible));
            out.extend_from_slice(&cursor.hot_x.to_le_bytes());
            out.extend_from_slice(&cursor.hot_y.to_le_bytes());
            out
        }
        Packet::Audio(audio) => {
            let mut out = Vec::with_capacity(20 + audio.data.len());
            out.push(audio.stream_id);
            out.push(audio.codec);
            out.push(audio.flags);
            out.push(audio.channels);
            out.extend_from_slice(&audio.first_frame.to_le_bytes());
            out.extend_from_slice(&audio.capture_us.to_le_bytes());
            out.extend_from_slice(&(audio.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&audio.data);
            out
        }
        Packet::Ping(value) | Packet::Pong(value) => value.to_le_bytes().to_vec(),
        Packet::Control(text) => text.as_bytes().to_vec(),
        Packet::Confirm(tag) => tag.to_vec(),
    }
}

pub(crate) fn decode_payload(kind: u8, plain: &[u8]) -> Result<Packet, PacketError> {
    match kind {
        KIND_HELLO => {
            if plain.len() < 38 {
                return Err(PacketError::Payload);
            }
            let codec_count = plain[37] as usize;
            let mut codecs = Vec::new();
            let mut at = 38;
            for _ in 0..codec_count {
                let Some(codec) = plain.get(at) else { break };
                codecs.push(*codec);
                at += 1;
            }
            let u32_at = |at: usize| plain.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0);
            let u16_at = |at: usize| plain.get(at..at + 2).map(|s| u16::from_le_bytes(s.try_into().unwrap())).unwrap_or(0);
            let mut ephemeral_public = [0u8; 32];
            if let Some(slice) = plain.get(at + 12..at + 44) {
                ephemeral_public.copy_from_slice(slice);
            }
            Ok(Packet::Hello(Hello {
                role: plain[0],
                width: u16::from_le_bytes(plain[1..3].try_into().unwrap()),
                height: u16::from_le_bytes(plain[3..5].try_into().unwrap()),
                nonce: plain[5..37].try_into().unwrap(),
                codecs,
                refresh_millihz: u32_at(at),
                max_width: u16_at(at + 4),
                max_height: u16_at(at + 6),
                resume: plain.get(at + 8).copied().unwrap_or(0) != 0,
                flags: plain.get(at + 9).copied().unwrap_or(0),
                soft_av1_mpix: u16_at(at + 10),
                ephemeral_public,
            }))
        }
        KIND_VIDEO => {
            if plain.len() < 32 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Video(VideoChunk {
                codec: plain[0],
                flags: plain[1],
                frame_id: u32::from_le_bytes(plain[2..6].try_into().unwrap()),
                capture_us: u64::from_le_bytes(plain[6..14].try_into().unwrap()),
                chunk_index: u16::from_le_bytes(plain[14..16].try_into().unwrap()),
                chunk_count: u16::from_le_bytes(plain[16..18].try_into().unwrap()),
                parity_count: u16::from_le_bytes(plain[18..20].try_into().unwrap()),
                width: u16::from_le_bytes(plain[20..22].try_into().unwrap()),
                height: u16::from_le_bytes(plain[22..24].try_into().unwrap()),
                total_len: u32::from_le_bytes(plain[24..28].try_into().unwrap()),
                // Bytes 28..32 are reserved for future per-frame fields.
                data: plain[32..].to_vec(),
            }))
        }
        KIND_MOUSE => {
            if plain.len() < 8 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Mouse(MouseMove {
                x: i32::from_le_bytes(plain[0..4].try_into().unwrap()),
                y: i32::from_le_bytes(plain[4..8].try_into().unwrap()),
            }))
        }
        KIND_BUTTON => {
            if plain.len() < 2 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Button(Button { button: plain[0], down: plain[1] != 0 }))
        }
        KIND_WHEEL => {
            if plain.len() < 2 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Wheel(Wheel {
                delta: i16::from_le_bytes(plain[0..2].try_into().unwrap()),
                h_delta: plain.get(2..4).map(|s| i16::from_le_bytes(s.try_into().unwrap())).unwrap_or(0),
            }))
        }
        KIND_KEY_REQUEST => Ok(Packet::KeyRequest),
        KIND_FEEDBACK => {
            if plain.len() < 40 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Feedback(Feedback {
                bytes_received: u64::from_le_bytes(plain[0..8].try_into().unwrap()),
                shards_received: u32::from_le_bytes(plain[8..12].try_into().unwrap()),
                shards_lost: u32::from_le_bytes(plain[12..16].try_into().unwrap()),
                frames_repaired: u32::from_le_bytes(plain[16..20].try_into().unwrap()),
                frames_lost: u32::from_le_bytes(plain[20..24].try_into().unwrap()),
                delay_gradient_us: i32::from_le_bytes(plain[24..28].try_into().unwrap()),
                decode_ms_x10: u16::from_le_bytes(plain[28..30].try_into().unwrap()),
                decoder_queue: u16::from_le_bytes(plain[30..32].try_into().unwrap()),
                refresh_millihz: u32::from_le_bytes(plain[32..36].try_into().unwrap()),
                frames_decoded: u32::from_le_bytes(plain[36..40].try_into().unwrap()),
            }))
        }
        KIND_NACK => {
            if plain.len() < 6 {
                return Err(PacketError::Payload);
            }
            let count = u16::from_le_bytes(plain[4..6].try_into().unwrap()) as usize;
            let mut missing = Vec::new();
            for i in 0..count {
                let Some(s) = plain.get(6 + i * 2..8 + i * 2) else { break };
                missing.push(u16::from_le_bytes(s.try_into().unwrap()));
            }
            Ok(Packet::Nack(Nack { frame_id: u32::from_le_bytes(plain[0..4].try_into().unwrap()), missing }))
        }
        KIND_LOST => {
            if plain.len() < 8 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Lost(Lost {
                frame_id: u32::from_le_bytes(plain[0..4].try_into().unwrap()),
                last_decoded: u32::from_le_bytes(plain[4..8].try_into().unwrap()),
            }))
        }
        KIND_INPUT => {
            if plain.len() < 14 {
                return Err(PacketError::Payload);
            }
            let key_count = plain[13] as usize;
            let keys = plain.get(14..14 + key_count).unwrap_or(&[]).to_vec();
            Ok(Packet::Input(InputState {
                x: i32::from_le_bytes(plain[0..4].try_into().unwrap()),
                y: i32::from_le_bytes(plain[4..8].try_into().unwrap()),
                buttons: plain[8],
                wheel_v: i16::from_le_bytes(plain[9..11].try_into().unwrap()),
                wheel_h: i16::from_le_bytes(plain[11..13].try_into().unwrap()),
                keys,
            }))
        }
        KIND_CURSOR_POS => {
            if plain.len() < 13 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::CursorPos(CursorPos {
                x: i32::from_le_bytes(plain[0..4].try_into().unwrap()),
                y: i32::from_le_bytes(plain[4..8].try_into().unwrap()),
                visible: plain[8] != 0,
                hot_x: i16::from_le_bytes(plain[9..11].try_into().unwrap()),
                hot_y: i16::from_le_bytes(plain[11..13].try_into().unwrap()),
            }))
        }
        KIND_AUDIO => {
            if plain.len() < 20 {
                return Err(PacketError::Payload);
            }
            let len = u32::from_le_bytes(plain[16..20].try_into().unwrap()) as usize;
            Ok(Packet::Audio(AudioPacket {
                stream_id: plain[0],
                codec: plain[1],
                flags: plain[2],
                channels: plain[3],
                first_frame: u32::from_le_bytes(plain[4..8].try_into().unwrap()),
                capture_us: u64::from_le_bytes(plain[8..16].try_into().unwrap()),
                data: plain[20..20 + len.min(plain.len() - 20)].to_vec(),
            }))
        }
        KIND_PING => {
            if plain.len() < 8 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Ping(u64::from_le_bytes(plain[0..8].try_into().unwrap())))
        }
        KIND_PONG => {
            if plain.len() < 8 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Pong(u64::from_le_bytes(plain[0..8].try_into().unwrap())))
        }
        KIND_CONTROL => Ok(Packet::Control(String::from_utf8_lossy(plain).into_owned())),
        KIND_CONFIRM => {
            if plain.len() < 32 {
                return Err(PacketError::Payload);
            }
            Ok(Packet::Confirm(plain[..32].try_into().unwrap()))
        }
        _ => Err(PacketError::Kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_packet_variants_payload_roundtrip() {
        let cases = vec![
            Packet::Mouse(MouseMove { x: -12, y: 840 }),
            Packet::Button(Button { button: BUTTON_RIGHT, down: true }),
            Packet::Wheel(Wheel { delta: -120, h_delta: 60 }),
            Packet::KeyRequest,
            Packet::Feedback(Feedback {
                bytes_received: 9_876_543,
                shards_received: 512,
                shards_lost: 3,
                frames_repaired: 2,
                frames_lost: 1,
                delay_gradient_us: -420,
                decode_ms_x10: 35,
                decoder_queue: 2,
                refresh_millihz: 90_000,
                frames_decoded: 180,
            }),
            Packet::Nack(Nack { frame_id: 99, missing: vec![0, 3, 7] }),
            Packet::Lost(Lost { frame_id: 101, last_decoded: 98 }),
            Packet::Input(InputState {
                x: 1920,
                y: 1080,
                buttons: BUTTON_LEFT | BUTTON_MIDDLE,
                wheel_v: 120,
                wheel_h: -120,
                keys: vec![0x41, 0x10],
            }),
            Packet::CursorPos(CursorPos { x: 640, y: 360, visible: true, hot_x: -4, hot_y: 8 }),
            Packet::Ping(0x1122_3344_5566_7788),
            Packet::Pong(0x8877_6655_4433_2211),
            Packet::Control("cmd=stats;fps=90".into()),
            Packet::Confirm([0xAB; 32]),
        ];
        for packet in cases {
            let encoded = encode_payload(&packet);
            let decoded = decode_payload(packet.kind(), &encoded).expect("decode");
            assert_eq!(decoded, packet);
        }
    }

    #[test]
    fn hello_flags_roundtrip_and_older_hello_reads_as_zero() {
        let mut hello = Hello::new(DIR_CLIENT, 0, 0, [3u8; 32]);
        hello.codecs = vec![CODEC_HEVC];
        hello.refresh_millihz = 90_000;
        hello.flags = HELLO_FLAG_DONE_FILTER;
        let payload = encode_payload(&Packet::Hello(hello.clone()));
        assert_eq!(decode_payload(KIND_HELLO, &payload).unwrap(), Packet::Hello(hello.clone()));
        // Drop the trailing ephemeral_public (32), soft_av1_mpix (2) and flags
        // (1): a reader must default them while keeping the earlier fields.
        let older = &payload[..payload.len() - 35];
        let Packet::Hello(read) = decode_payload(KIND_HELLO, older).unwrap() else { panic!("hello") };
        assert_eq!(read.flags, 0);
        assert_eq!(read.ephemeral_public, [0u8; 32]);
        assert_eq!(read.refresh_millihz, 90_000);
    }

    #[test]
    fn parse_hello_rejects_a_hello_without_an_ephemeral() {
        let mut hello = Hello::new(DIR_CLIENT, 0, 0, [3u8; 32]);
        hello.codecs = vec![CODEC_HEVC];
        hello.ephemeral_public = [7u8; 32];
        let full = frame_hello(&hello);
        assert!(is_hello_frame(&full));
        assert!(!is_version_mismatch(&full));
        assert!(parse_hello(&full).is_ok());
        // Chop the trailing 32-byte ephemeral: a v3 HELLO without it is refused
        // rather than read as an all-zero (and therefore fixed) ephemeral.
        let truncated = &full[..full.len() - 32];
        assert!(matches!(parse_hello(truncated), Err(PacketError::Payload)));
    }

    #[test]
    fn hello_soft_av1_rate_roundtrips_and_reads_zero_from_an_older_client() {
        let mut hello = Hello::new(DIR_CLIENT, 0, 0, [5u8; 32]);
        hello.codecs = vec![CODEC_HEVC, CODEC_H264, CODEC_AV1];
        hello.flags = HELLO_FLAG_DONE_FILTER;
        hello.soft_av1_mpix = 410;
        let payload = encode_payload(&Packet::Hello(hello.clone()));
        assert_eq!(decode_payload(KIND_HELLO, &payload).unwrap(), Packet::Hello(hello.clone()));
        // Drop the trailing ephemeral_public (32) and soft_av1_mpix (2).
        let older = &payload[..payload.len() - 34];
        let Packet::Hello(read) = decode_payload(KIND_HELLO, older).unwrap() else { panic!("hello") };
        assert_eq!(read.soft_av1_mpix, 0);
        assert_eq!(read.flags, HELLO_FLAG_DONE_FILTER);
    }

    #[test]
    fn codec_name_and_version_mismatch_detection() {
        assert_eq!(codec_name(CODEC_HEVC), "HEVC");
        assert_eq!(codec_name(CODEC_H264), "H.264");
        assert_eq!(codec_name(CODEC_AV1), "AV1");
        assert_eq!(codec_name(99), "HEVC");

        let mut old = frame_hello(&Hello::new(DIR_CLIENT, 0, 0, [1u8; 32]));
        old[4] = VERSION - 1;
        assert!(is_version_mismatch(&old));
        assert!(matches!(parse_hello(&old), Err(PacketError::Version)));
    }
}
