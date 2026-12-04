//! Authenticated UDP/TCP packet sealing, replay protection, and session keys.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

use crate::nonce;
use crate::packet::{decode_payload, encode_payload, Packet, PacketError, HEADER, MAGIC, VERSION};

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

/// Seal a UDP packet. The nonce is bound to the UDP channel; TCP control
/// frames use `write_control`, which binds a different channel and key.
pub fn seal(key: &[u8; 32], direction: u8, seq: u64, packet: &Packet) -> Vec<u8> {
    seal_on(key, direction, nonce::CHANNEL_UDP, seq, packet)
}

fn seal_on(key: &[u8; 32], direction: u8, channel: u8, seq: u64, packet: &Packet) -> Vec<u8> {
    let payload = encode_payload(packet);
    let mut header = [0u8; HEADER];
    header[0..4].copy_from_slice(&MAGIC);
    header[4] = VERSION;
    header[5] = packet.kind();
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

// ---------------------------------------------------------------------------
// TCP control channel: length-prefixed sealed frames on the same port.
// ---------------------------------------------------------------------------

/// Write one sealed control frame. `seq` is a per-direction counter owned by the caller.
pub fn write_control<W: std::io::Write>(
    writer: &mut W,
    key: &[u8; 32],
    direction: u8,
    seq: &mut u64,
    text: &str,
) -> std::io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{
        AudioPacket, VideoChunk, AUDIO_FLAG_TRANSMIT, AUDIO_STREAM_MIC, CODEC_HEVC, DIR_CLIENT, DIR_HOST,
        FLAG_KEYFRAME,
    };
    use crate::text::control_get;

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
    fn replay_window_rejects_reuse_and_enforces_2048_horizon() {
        let mut window = ReplayWindow::new();
        assert!(window.check_and_mark(10));
        assert!(!window.check_and_mark(10));
        assert!(window.check_and_mark(11));
        assert!(window.check_and_mark(9));
        assert!(!window.check_and_mark(9));
        assert!(window.check_and_mark(2058));
        // Exactly 2048 behind highest (2058 - 10 == 2048) is rejected; 2047 behind (11) was already marked;
        // 12 (2046 behind) was never marked and is still inside the window.
        assert!(!window.check_and_mark(10));
        assert!(!window.check_and_mark(11));
        assert!(window.check_and_mark(12));
        assert!(!window.check_and_mark(12));
        assert!(window.check_and_mark(5000));
        assert!(!window.check_and_mark(9));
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
}
