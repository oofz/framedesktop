//! UDP packets for Frame Desktop, protocol v3.
//!
//! The clear 16-byte header is authenticated as associated data. The payload
//! is ChaCha20-Poly1305. Nonce = direction byte, channel byte, two zero bytes,
//! then the 64-bit sequence number, so a sequence number never repeats under
//! one session key and the UDP and TCP channels never share a nonce. Session
//! keys are the per-session, per-channel keys from the forward-secret
//! handshake (see `handshake::derive`), never the long-term pairing secret.
//! Codec id 2 is reserved for AV1 and is only used when a decoder lists it.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

pub mod click;
pub mod handshake;
pub mod nonce;
pub mod rate;
pub mod rng_health;
pub mod screen;
pub mod scroll;
pub mod spake2;
pub mod x25519;

#[cfg(test)]
mod kat;
#[cfg(test)]
mod refimpl;
#[cfg(test)]
mod diff;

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

const HEADER: usize = 16;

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

pub fn parse_key(text: &str) -> Option<[u8; 32]> {
    let hex: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn hex_key(key: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in key {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

/// The TCP control channel's directional keys for one session, handed from the
/// UDP handshake (`net.rs`) to the control thread. These are the per-session
/// TCP keys from `handshake::derive`, never the long-term secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionKeys {
    pub host_to_client: [u8; 32],
    pub client_to_host: [u8; 32],
}

/// One endpoint's view of a session on one channel: the key it seals with and
/// the key it opens with.
#[derive(Clone, Copy, Debug)]
pub struct Session {
    pub send: [u8; 32],
    pub recv: [u8; 32],
}

/// Replay window of 2048 sequence numbers per direction.
#[derive(Clone, Debug)]
pub struct ReplayWindow {
    highest: u64,
    seen: [u64; 32],
    started: bool,
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self { highest: 0, seen: [0; 32], started: false }
    }

    /// Returns true and records the sequence when it is fresh.
    pub fn check_and_mark(&mut self, seq: u64) -> bool {
        if !self.started {
            self.started = true;
            self.highest = seq;
            self.seen[(seq % 2048) as usize / 64] |= 1u64 << (seq % 64);
            return true;
        }
        if seq > self.highest {
            let shift = seq - self.highest;
            if shift >= 2048 {
                self.seen = [0; 32];
            } else {
                for back in 1..=shift {
                    let s = seq - back;
                    if back > 0 && s < seq {
                        // Slots are indexed by seq mod 2048; clearing happens on write below.
                        let _ = s;
                    }
                }
                // Clear slots for the newly entered range.
                let mut s = self.highest + 1;
                while s <= seq {
                    self.seen[(s % 2048) as usize / 64] &= !(1u64 << (s % 64));
                    s += 1;
                }
            }
            self.highest = seq;
            self.seen[(seq % 2048) as usize / 64] |= 1u64 << (seq % 64);
            return true;
        }
        if self.highest - seq >= 2048 {
            return false;
        }
        let slot = &mut self.seen[(seq % 2048) as usize / 64];
        let bit = 1u64 << (seq % 64);
        if *slot & bit != 0 {
            return false;
        }
        *slot |= bit;
        true
    }
}

pub fn chunk_video(
    codec: u8,
    flags: u8,
    frame_id: u32,
    width: u16,
    height: u16,
    data: &[u8],
) -> Vec<VideoChunk> {
    chunk_video_capture(codec, flags, frame_id, 0, width, height, data)
}

pub fn chunk_video_capture(
    codec: u8,
    flags: u8,
    frame_id: u32,
    capture_us: u64,
    width: u16,
    height: u16,
    data: &[u8],
) -> Vec<VideoChunk> {
    let count = data.len().div_ceil(CHUNK_BYTES).max(1) as u16;
    let mut chunks = Vec::with_capacity(count as usize);
    for index in 0..count {
        let start = index as usize * CHUNK_BYTES;
        let end = (start + CHUNK_BYTES).min(data.len());
        let slice = if data.is_empty() { &[][..] } else { &data[start..end] };
        chunks.push(VideoChunk {
            codec,
            flags,
            frame_id,
            capture_us,
            chunk_index: index,
            chunk_count: count,
            parity_count: 0,
            width,
            height,
            total_len: data.len() as u32,
            data: slice.to_vec(),
        });
    }
    chunks
}

/// Split a frame into data shards and append Reed-Solomon parity shards.
/// `parity_permille` is the parity share in per-mille of the data shard count
/// (50 = 5%). At least 2 parity shards are always produced for frames with
/// more than one data shard. Parity generation failure falls back to no parity.
pub fn chunk_video_fec(
    codec: u8,
    flags: u8,
    frame_id: u32,
    capture_us: u64,
    width: u16,
    height: u16,
    data: &[u8],
    parity_permille: u16,
) -> Vec<VideoChunk> {
    let mut chunks = chunk_video_capture(codec, flags, frame_id, capture_us, width, height, data);
    let k = chunks.len();
    if k < 2 || parity_permille == 0 {
        return chunks;
    }
    let m = ((k * parity_permille as usize).div_ceil(1000)).max(2);
    // Pad every data shard to CHUNK_BYTES (last one is short in `chunks`).
    let padded: Vec<Vec<u8>> = chunks
        .iter()
        .map(|c| {
            let mut v = c.data.clone();
            v.resize(CHUNK_BYTES, 0);
            v
        })
        .collect();
    let parity = match reed_solomon_simd::encode(k, m, padded.iter()) {
        Ok(parity) => parity,
        Err(_) => return chunks,
    };
    for c in &mut chunks {
        c.parity_count = m as u16;
    }
    for (i, shard) in parity.into_iter().enumerate() {
        chunks.push(VideoChunk {
            codec,
            flags,
            frame_id,
            capture_us,
            chunk_index: (k + i) as u16,
            chunk_count: k as u16,
            parity_count: m as u16,
            width,
            height,
            total_len: data.len() as u32,
            data: shard,
        });
    }
    chunks
}

/// Recover a full frame from received shards. `shards` is (shard index, bytes)
/// with data shards padded to CHUNK_BYTES by the caller when parity is used.
/// Returns None when there are not enough shards to recover.
pub fn fec_recover(meta: &VideoChunk, shards: &[(u16, Vec<u8>)]) -> Option<Vec<u8>> {
    let k = meta.chunk_count as usize;
    let m = meta.parity_count as usize;
    if k == 0 {
        return None;
    }
    let mut data_shards: Vec<Option<Vec<u8>>> = vec![None; k];
    let mut parity_shards: Vec<(usize, Vec<u8>)> = Vec::new();
    for (index, bytes) in shards {
        let i = *index as usize;
        if i < k {
            if data_shards[i].is_none() {
                data_shards[i] = Some(bytes.clone());
            }
        } else if i < k + m {
            parity_shards.push((i - k, bytes.clone()));
        }
    }
    let have_data = data_shards.iter().filter(|s| s.is_some()).count();
    if have_data == k {
        let mut out = Vec::with_capacity(meta.total_len as usize);
        for shard in data_shards.into_iter().flatten() {
            out.extend_from_slice(&shard);
        }
        out.truncate(meta.total_len as usize);
        return Some(out);
    }
    if m == 0 || have_data + parity_shards.len() < k {
        return None;
    }
    // All shards fed to the decoder must share one (even) size.
    let size = shards.iter().map(|(_, b)| b.len()).max().unwrap_or(0);
    if size == 0 || size % 2 != 0 {
        return None;
    }
    let original: Vec<(usize, Vec<u8>)> = data_shards
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.as_ref().map(|b| (i, pad_to(b, size))))
        .collect();
    let recovery: Vec<(usize, Vec<u8>)> = parity_shards.iter().map(|(i, b)| (*i, pad_to(b, size))).collect();
    let restored = reed_solomon_simd::decode(k, m, original, recovery).ok()?;
    let mut slots: Vec<Option<Vec<u8>>> = data_shards;
    for (i, bytes) in restored {
        slots[i] = Some(bytes);
    }
    if slots.iter().any(|s| s.is_none()) {
        return None;
    }
    let mut out = Vec::with_capacity(meta.total_len as usize);
    for shard in slots.into_iter().flatten() {
        out.extend_from_slice(&shard);
    }
    out.truncate(meta.total_len as usize);
    Some(out)
}

fn pad_to(bytes: &[u8], size: usize) -> Vec<u8> {
    if bytes.len() >= size {
        bytes[..size].to_vec()
    } else {
        let mut v = bytes.to_vec();
        v.resize(size, 0);
        v
    }
}

/// Seal a UDP packet. The nonce is bound to the UDP channel; TCP control
/// frames use `write_control`, which binds a different channel and key.
pub fn seal(key: &[u8; 32], direction: u8, seq: u64, packet: &Packet) -> Vec<u8> {
    seal_on(key, direction, nonce::CHANNEL_UDP, seq, packet)
}

fn seal_on(key: &[u8; 32], direction: u8, channel: u8, seq: u64, packet: &Packet) -> Vec<u8> {
    let kind = match packet {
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
    };
    let payload = encode_payload(packet);
    let mut header = [0u8; HEADER];
    header[0..4].copy_from_slice(&MAGIC);
    header[4] = VERSION;
    header[5] = kind;
    header[6] = 0; // flags
    header[7] = 0; // stream id
    header[8..16].copy_from_slice(&seq.to_le_bytes());
    // Counter nonce: direction and channel salt then the 8-byte little-endian
    // sequence counter. Session keys are fresh per handshake and distinct per
    // channel, so the counter starting over never repeats a (key, nonce) pair.
    let nonce_bytes = nonce::compose([direction, channel, 0, 0], seq);
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let nonce = Nonce::from_slice(&nonce_bytes);
    let sealed = cipher
        .encrypt(nonce, Payload { msg: &payload, aad: &header })
        .expect("chacha20poly1305 seal");
    let mut out = Vec::with_capacity(HEADER + sealed.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&sealed);
    out
}

pub fn open(key: &[u8; 32], direction: u8, datagram: &[u8]) -> Result<(u64, Packet), PacketError> {
    open_on(key, direction, nonce::CHANNEL_UDP, datagram)
}

fn open_on(key: &[u8; 32], direction: u8, channel: u8, datagram: &[u8]) -> Result<(u64, Packet), PacketError> {
    if datagram.len() < HEADER + 16 {
        return Err(PacketError::Short);
    }
    if datagram[0..4] != MAGIC {
        return Err(PacketError::Magic);
    }
    if datagram[4] != VERSION {
        return Err(PacketError::Version);
    }
    let kind = datagram[5];
    let seq = u64::from_le_bytes(datagram[8..16].try_into().unwrap());
    let nonce_bytes = nonce::compose([direction, channel, 0, 0], seq);
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let nonce = Nonce::from_slice(&nonce_bytes);
    let plain = cipher
        .decrypt(nonce, Payload { msg: &datagram[HEADER..], aad: &datagram[..HEADER] })
        .map_err(|_| PacketError::Crypto)?;
    let packet = decode_payload(kind, &plain)?;
    Ok((seq, packet))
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

fn encode_payload(packet: &Packet) -> Vec<u8> {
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

fn decode_payload(kind: u8, plain: &[u8]) -> Result<Packet, PacketError> {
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

// ---------------------------------------------------------------------------
// TCP control channel: length-prefixed sealed frames on the same port.
// ---------------------------------------------------------------------------

/// Write one sealed control frame. `seq` is a per-direction counter owned by the caller.
pub fn write_control<W: std::io::Write>(writer: &mut W, key: &[u8; 32], direction: u8, seq: &mut u64, text: &str) -> std::io::Result<()> {
    let bytes = seal_on(key, direction, nonce::CHANNEL_TCP, *seq, &Packet::Control(text.to_string()));
    *seq = seq.wrapping_add(1);
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

/// Read one sealed control frame. TCP work must stay off the video thread.
pub fn read_control<R: std::io::Read>(reader: &mut R, key: &[u8; 32], direction: u8) -> std::io::Result<(u64, String)> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > 1_048_576 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "control frame size"));
    }
    let mut bytes = vec![0u8; len];
    reader.read_exact(&mut bytes)?;
    match open_on(key, direction, nonce::CHANNEL_TCP, &bytes) {
        Ok((seq, Packet::Control(text))) => Ok((seq, text)),
        Ok(_) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "control frame kind")),
        Err(err) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("control frame {err}"))),
    }
}

/// Open one already-de-framed sealed control frame (the bytes after the 4-byte
/// length prefix). Control frames live on the TCP channel, so a caller that
/// does its own buffered framing must open them here, not with [`open`] — the
/// latter uses the UDP channel byte and would reject every control frame.
pub fn open_control(key: &[u8; 32], direction: u8, frame: &[u8]) -> Result<(u64, Packet), PacketError> {
    open_on(key, direction, nonce::CHANNEL_TCP, frame)
}

/// Fetch `key` from a `key=value;key=value` control message.
pub fn control_get<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.split(';').find_map(|part| {
        let (name, value) = part.split_once('=')?;
        (name == key).then_some(value)
    })
}

// ---------------------------------------------------------------------------
// Discovery beacon (plaintext, carries no secret): host id, name, version, port.
// ---------------------------------------------------------------------------

pub fn beacon(host_id: &str, name: &str) -> Vec<u8> {
    format!("FD-BEACON;v={VERSION};id={host_id};name={name};port={PORT}").into_bytes()
}

pub fn parse_beacon(bytes: &[u8]) -> Option<(String, String, u16)> {
    let text = std::str::from_utf8(bytes).ok()?;
    if !text.starts_with("FD-BEACON;") {
        return None;
    }
    let id = control_get(text, "id")?.to_string();
    let name = control_get(text, "name").unwrap_or("Frame Desktop").to_string();
    let port = control_get(text, "port").and_then(|p| p.parse().ok()).unwrap_or(PORT);
    Some((id, name, port))
}

// ---------------------------------------------------------------------------
// Pairing: SPAKE2 over the code, then an HMAC confirmation over the transcript.
// The shared SPAKE2 output is expanded with HKDF into the long-term secret.
// ---------------------------------------------------------------------------

// Pairing is our own RFC 9382 SPAKE2 (see `spake2` module). The exchange and
// the two-way HMAC confirmation live there; re-exported here so call sites keep
// the same import path. Each `*_finish` returns (secret, our_confirmation,
// expected_peer_confirmation): send ours on the wire, verify the peer's against
// the expected one before trusting the secret.
pub use crate::spake2::{
    pair_client_finish, pair_host_finish, pair_start_client, pair_start_host, PairClient, PairHost,
};

/// Hex helpers for carrying pairing messages inside control text.
pub fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

pub fn unhex_bytes(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = char::from(bytes[i]).to_digit(16)?;
        let lo = char::from(bytes[i + 1]).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_reject_bad_key() {
        let key = [7u8; 32];
        let packet = Packet::Video(VideoChunk {
            codec: CODEC_HEVC,
            flags: FLAG_KEYFRAME,
            frame_id: 4,
            capture_us: 123,
            chunk_index: 1,
            chunk_count: 3,
            parity_count: 0,
            width: 1920,
            height: 1080,
            total_len: 5,
            data: vec![0, 0, 0, 1, 0x40],
        });
        let bytes = seal(&key, DIR_HOST, 9, &packet);
        let (seq, opened) = open(&key, DIR_HOST, &bytes).unwrap();
        assert_eq!(seq, 9);
        assert_eq!(opened, packet);
        assert!(open(&[8u8; 32], DIR_HOST, &bytes).is_err());
        assert!(open(&key, DIR_CLIENT, &bytes).is_err());
        let request = seal(&key, DIR_CLIENT, 10, &Packet::KeyRequest);
        assert_eq!(open(&key, DIR_CLIENT, &request).unwrap(), (10, Packet::KeyRequest));
    }

    #[test]
    fn audio_packet_roundtrip_with_stream_header() {
        let key = [9u8; 32];
        let packet = Packet::Audio(AudioPacket {
            stream_id: AUDIO_STREAM_MIC,
            codec: 0,
            flags: AUDIO_FLAG_TRANSMIT,
            channels: 1,
            first_frame: 4800,
            capture_us: 123_456,
            data: vec![1, 2, 3, 4],
        });
        let bytes = seal(&key, DIR_CLIENT, 42, &packet);
        assert_eq!(open(&key, DIR_CLIENT, &bytes).unwrap(), (42, packet));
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
    fn an_old_magic_datagram_is_rejected() {
        let secret = [3u8; 32];
        // A v1 datagram (old magic) is rejected cleanly.
        let mut v1 = seal(&secret, DIR_HOST, 1, &Packet::KeyRequest);
        v1[0..4].copy_from_slice(b"FD01");
        assert!(open(&secret, DIR_HOST, &v1).is_err());
    }

    #[test]
    fn udp_and_tcp_frames_use_different_nonces_under_one_session() {
        // B-1 regression. At one shared key and one seq, the UDP packet and the
        // TCP control frame must not land on the same nonce. The channel byte
        // in the salt guarantees it even before the per-channel keys differ.
        let seq = 1u64;
        let udp_nonce = nonce::compose([DIR_HOST, nonce::CHANNEL_UDP, 0, 0], seq);
        let tcp_nonce = nonce::compose([DIR_HOST, nonce::CHANNEL_TCP, 0, 0], seq);
        assert_ne!(udp_nonce, tcp_nonce, "channel byte must separate the nonces");

        // A sealed UDP frame and a sealed TCP frame under the SAME key open only
        // on their own channel: the channel binding is enforced end to end.
        let key = [0x5A; 32];
        let udp = seal(&key, DIR_HOST, seq, &Packet::KeyRequest);
        let mut tcp = Vec::new();
        let mut tcp_seq = seq;
        write_control(&mut tcp, &key, DIR_HOST, &mut tcp_seq, "cmd=ping").unwrap();
        let tcp_frame = tcp[4..].to_vec(); // drop the 4-byte length prefix
        assert!(open(&key, DIR_HOST, &udp).is_ok(), "UDP opens on the UDP channel");
        assert!(open(&key, DIR_HOST, &tcp_frame).is_err(), "TCP frame must not open as UDP");

        // Negative control: the removed construction forced the channel byte to
        // 0 for both, so the two nonces collided at the same seq, the critical
        // bug this test guards against.
        let old_udp = nonce::compose([DIR_HOST, 0, 0, 0], seq);
        let old_tcp = nonce::compose([DIR_HOST, 0, 0, 0], seq);
        assert_eq!(old_udp, old_tcp, "the old single-salt construction collided");
    }

    #[test]
    fn a_control_frame_opens_with_open_control_but_not_with_udp_open() {
        // Regression for the live cursor-shape drop: the host seals control
        // frames (monitor list, codec, cursor shape) with `write_control` on
        // the TCP channel. A reader doing its own buffered de-framing must use
        // `open_control`; the bare `open` uses the UDP channel byte and silently
        // rejects every one of them, which is how the client lost the cursor.
        let key = [0x33; 32];
        let mut sealed = Vec::new();
        let mut seq = 1u64;
        write_control(&mut sealed, &key, DIR_HOST, &mut seq, "cmd=cursor_shape;w=32;h=32").unwrap();
        let frame = &sealed[4..]; // strip the 4-byte length prefix the reader consumes

        // The UDP-channel open rejects it — the exact silent drop of the bug.
        assert!(open(&key, DIR_HOST, frame).is_err(), "open() must not accept a TCP control frame");

        // The channel-aware open recovers the control text end to end.
        let (opened_seq, packet) = open_control(&key, DIR_HOST, frame).expect("open_control");
        assert_eq!(opened_seq, 1);
        assert_eq!(packet, Packet::Control("cmd=cursor_shape;w=32;h=32".to_string()));
    }

    #[test]
    fn replay_window_rejects_reuse() {
        let mut window = ReplayWindow::new();
        assert!(window.check_and_mark(10));
        assert!(!window.check_and_mark(10));
        assert!(window.check_and_mark(11));
        assert!(window.check_and_mark(9));
        assert!(!window.check_and_mark(9));
        assert!(window.check_and_mark(5000));
        assert!(!window.check_and_mark(9));
    }

    #[test]
    fn fec_recovers_missing_data_shards() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let chunks = chunk_video_fec(CODEC_HEVC, FLAG_KEYFRAME, 7, 0, 64, 64, &data, 100);
        let k = chunks[0].chunk_count as usize;
        let meta = chunks[0].clone();
        assert!(meta.parity_count >= 2);
        // Drop two data shards, keep the parity shards: recovery must rebuild the frame.
        let kept: Vec<(u16, Vec<u8>)> = chunks
            .iter()
            .filter(|c| c.chunk_index >= 2)
            .map(|c| (c.chunk_index, c.data.clone()))
            .collect();
        let recovered = fec_recover(&meta, &kept).expect("recover");
        assert_eq!(recovered, data);
        // Too few shards cannot recover.
        let few: Vec<(u16, Vec<u8>)> = chunks.iter().take(k - meta.parity_count as usize - 1).map(|c| (c.chunk_index, c.data.clone())).collect();
        assert!(fec_recover(&meta, &few).is_none());
        let _ = k;
    }

    #[test]
    fn chunks_cover_the_frame() {
        let data = vec![1u8, 2, 3, 4, 5];
        let chunks = chunk_video(CODEC_AV1, 0, 1, 16, 9, &data[..3]);
        assert_eq!(chunks.len(), 1);
        let chunks = chunk_video(CODEC_HEVC, FLAG_KEYFRAME, 2, 16, 9, &data);
        let total: usize = chunks.iter().map(|c| c.data.len()).sum();
        assert_eq!(total, data.len());
        assert!(chunks.iter().all(|c| c.chunk_count == chunks.len() as u16));
    }

    #[test]
    fn pairing_roundtrip_and_wrong_code() {
        let seed_a = [0x33u8; 64];
        let seed_b = [0x44u8; 64];
        let (client, client_msg) = pair_start_client("123456", &seed_a);
        let (host, host_msg) = pair_start_host("123456", &seed_b);
        // Each side sends its own confirmation and verifies the peer's.
        let (secret_a, send_a, expect_b) = pair_client_finish(client, &host_msg).unwrap();
        let (secret_b, send_b, expect_a) = pair_host_finish(host, &client_msg).unwrap();
        assert_eq!(secret_a, secret_b);
        assert_eq!(send_a, expect_a);
        assert_eq!(send_b, expect_b);
        let (client2, client_msg2) = pair_start_client("000000", &seed_a);
        let (host2, host_msg2) = pair_start_host("123456", &seed_b);
        let (secret_c, _, _) = pair_client_finish(client2, &host_msg2).unwrap();
        let (secret_d, _, _) = pair_host_finish(host2, &client_msg2).unwrap();
        assert_ne!(secret_c, secret_d);
    }

    #[test]
    fn control_frame_roundtrip() {
        let key = [5u8; 32];
        let mut buf: Vec<u8> = Vec::new();
        let mut seq = 1u64;
        write_control(&mut buf, &key, DIR_CLIENT, &mut seq, "cmd=caps;codec=1").unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let (got_seq, text) = read_control(&mut cursor, &key, DIR_CLIENT).unwrap();
        assert_eq!(got_seq, 1);
        assert_eq!(control_get(&text, "cmd"), Some("caps"));
    }

    #[test]
    fn key_hex() {
        let key = [0u8; 32];
        let text = hex_key(&key);
        assert_eq!(parse_key(&text), Some(key));
        assert_eq!(parse_key("zz"), None);
    }
}
