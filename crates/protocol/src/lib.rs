//! UDP packets for Frame Desktop, protocol v3.
//!
//! The clear 16-byte header is authenticated as associated data. The payload
//! is ChaCha20-Poly1305. Nonce = direction byte, channel byte, two zero bytes,
//! then the 64-bit sequence number, so a sequence number never repeats under
//! one session key and the UDP and TCP channels never share a nonce. Session
//! keys are the per-session, per-channel keys from the forward-secret
//! handshake (see `handshake::derive`), never the long-term pairing secret.
//! Codec id 2 is reserved for AV1 and is only used when a decoder lists it.

pub mod click;
pub mod fec;
pub mod handshake;
pub mod nonce;
pub mod packet;
pub mod rate;
pub mod rng_health;
pub mod screen;
pub mod scroll;
pub mod session;
pub mod spake2;
pub mod text;
pub mod x25519;

#[cfg(test)]
mod diff;
#[cfg(test)]
mod kat;
#[cfg(test)]
mod refimpl;

pub use crate::fec::{chunk_video, chunk_video_capture, chunk_video_fec, fec_recover};
pub use crate::packet::{
    codec_name, frame_hello, hello_payload, hello_transcript_bytes, is_hello_frame, is_version_mismatch, parse_hello,
    AudioPacket, Button, CursorPos, Feedback, Hello, InputState, Lost, MouseMove, Nack, Packet, PacketError,
    VideoChunk, Wheel, AUDIO_FLAG_MUTED, AUDIO_FLAG_REDUNDANCY, AUDIO_FLAG_TRANSMIT, AUDIO_STREAM_MIC,
    AUDIO_STREAM_PLAYBACK, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT, CHUNK_BYTES, CODEC_AV1, CODEC_H264, CODEC_HEVC,
    CODEC_VP9, DIR_CLIENT, DIR_HOST, FLAG_KEYFRAME, FLAG_RECOVERY, HELLO_FLAG_DONE_FILTER, KIND_AUDIO, KIND_BUTTON,
    KIND_CONFIRM, KIND_CONTROL, KIND_CURSOR_POS, KIND_FEEDBACK, KIND_HELLO, KIND_INPUT, KIND_KEY_REQUEST, KIND_LOST,
    KIND_MOUSE, KIND_NACK, KIND_PING, KIND_PONG, KIND_VIDEO, KIND_WHEEL, MAGIC, PORT, VERSION,
};
pub use crate::session::{open, open_control, read_control, seal, write_control, ReplayWindow, Session, SessionKeys};
pub use crate::spake2::{
    pair_client_finish, pair_host_finish, pair_start_client, pair_start_host, PairClient, PairHost,
};
pub use crate::text::{beacon, control_get, hex_bytes, hex_key, parse_beacon, parse_key, unhex_bytes};

#[cfg(test)]
mod tests {
    use super::*;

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
}
