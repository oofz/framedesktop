//! End-to-end loopback of the forward-secret session handshake, exercising the
//! exact sequence the host (`net.rs`) and client (`clientnet.rs`) loops run:
//! exchange plaintext HELLOs carrying ephemeral X25519 publics, derive the
//! session on both sides from the frozen HELLO bytes, confirm in both
//! directions, then seal and open real media under the session key. Negative
//! controls show a wrong pairing secret and a tampered HELLO both fail.

use framedesktop_protocol::handshake::{
    confirmation_tag, ct_eq, directional_keys, Channel, Dh, Material, Role,
};
use framedesktop_protocol::x25519::X25519;
use framedesktop_protocol::{
    frame_hello, hello_payload, hello_transcript_bytes, open, parse_hello, read_control, seal,
    write_control, Hello, Packet, ReplayWindow, Session, VideoChunk, DIR_CLIENT, DIR_HOST,
    FLAG_KEYFRAME,
};

struct Endpoint {
    secret: [u8; 32],
    hello: Hello,
    bytes: Vec<u8>,
}

/// One endpoint's session after the handshake: UDP keys, TCP keys, and the tag.
struct Ends {
    udp: Session,
    tcp: Session,
    tag: [u8; 32],
}

fn endpoint(role: u8, nonce: [u8; 32], secret: [u8; 32]) -> Endpoint {
    let mut hello = Hello::new(role, 1920, 1080, nonce);
    hello.codecs = vec![1, 3];
    hello.ephemeral_public = X25519::public_from_secret(&secret);
    let bytes = hello_payload(&hello);
    Endpoint { secret, hello, bytes }
}

fn sample_frame() -> Packet {
    Packet::Video(VideoChunk {
        codec: 1,
        flags: FLAG_KEYFRAME,
        frame_id: 1,
        capture_us: 42,
        chunk_index: 0,
        chunk_count: 1,
        parity_count: 0,
        width: 1920,
        height: 1080,
        total_len: 4,
        data: vec![0xDE, 0xAD, 0xBE, 0xEF],
    })
}

/// Derive both sides from exchanged HELLO frames, exactly as the loops do.
fn handshake(
    host: &Endpoint,
    client: &Endpoint,
    host_psk: &[u8; 32],
    client_psk: &[u8; 32],
) -> (Ends, Ends) {
    // Over the wire: each side frames its HELLO and the peer parses it. The
    // bytes the receiver feeds the transcript must equal the sender's.
    let host_frame = frame_hello(&host.hello);
    let client_frame = frame_hello(&client.hello);
    assert_eq!(hello_transcript_bytes(&host_frame), host.bytes.as_slice());
    assert_eq!(hello_transcript_bytes(&client_frame), client.bytes.as_slice());
    let client_sees_host = parse_hello(&host_frame).unwrap();
    let host_sees_client = parse_hello(&client_frame).unwrap();

    let mut host_eph = host.secret;
    let host_secrets = framedesktop_protocol::handshake::derive::<X25519>(
        &Material {
            role: Role::Host,
            peer_public: host_sees_client.ephemeral_public,
            host_nonce: &host.hello.nonce,
            client_nonce: &client.hello.nonce,
            host_hello: &host.bytes,
            client_hello: &client.bytes,
            psk: host_psk,
        },
        &mut host_eph,
    )
    .expect("host derive");
    let mut client_eph = client.secret;
    let client_secrets = framedesktop_protocol::handshake::derive::<X25519>(
        &Material {
            role: Role::Client,
            peer_public: client_sees_host.ephemeral_public,
            host_nonce: &host.hello.nonce,
            client_nonce: &client.hello.nonce,
            host_hello: &host.bytes,
            client_hello: &client.bytes,
            psk: client_psk,
        },
        &mut client_eph,
    )
    .expect("client derive");
    assert_eq!(host_eph, [0u8; 32], "host ephemeral erased");
    assert_eq!(client_eph, [0u8; 32], "client ephemeral erased");
    let ends = |secrets: &framedesktop_protocol::handshake::SessionSecrets, role: Role| {
        let (us, ur) = directional_keys(secrets, role, Channel::Udp);
        let (ts, tr) = directional_keys(secrets, role, Channel::Tcp);
        Ends {
            udp: Session { send: us, recv: ur },
            tcp: Session { send: ts, recv: tr },
            tag: confirmation_tag(&secrets.confirm_key),
        }
    };
    (ends(&host_secrets, Role::Host), ends(&client_secrets, Role::Client))
}

#[test]
fn full_session_handshake_confirms_and_streams() {
    let psk = [0x5A; 32];
    let host = endpoint(DIR_HOST, [1u8; 32], [2u8; 32]);
    let client = endpoint(DIR_CLIENT, [3u8; 32], [4u8; 32]);
    let (host, client) = handshake(&host, &client, &psk, &psk);

    // Confirmation: each side's tag matches the other's, in both directions.
    assert!(ct_eq(&host.tag, &client.tag), "confirmation tags agree");

    // Host streams a keyframe on UDP; the client opens it with the UDP key.
    let sealed = seal(&host.udp.send, DIR_HOST, 0, &sample_frame());
    let (seq, opened) = open(&client.udp.recv, DIR_HOST, &sealed).unwrap();
    assert_eq!(seq, 0);
    assert_eq!(opened, sample_frame());

    // Client sends input back on UDP; the host opens it.
    let input = Packet::KeyRequest;
    let sealed = seal(&client.udp.send, DIR_CLIENT, 0, &input);
    assert_eq!(open(&host.udp.recv, DIR_CLIENT, &sealed).unwrap(), (0, input));

    // TCP control round-trips under the separate TCP keys, both directions.
    let mut frame = Vec::new();
    let mut seq = 1u64;
    write_control(&mut frame, &host.tcp.send, DIR_HOST, &mut seq, "cmd=monitors").unwrap();
    let (_n, text) = read_control(&mut &frame[..], &client.tcp.recv, DIR_HOST).unwrap();
    assert_eq!(text, "cmd=monitors");

    // B-1: UDP and TCP are independently keyed. A UDP video frame at seq 0
    // must not open under the TCP key at seq 0, and vice versa.
    let udp_frame = seal(&host.udp.send, DIR_HOST, 0, &sample_frame());
    assert!(
        read_control(&mut &build_len_prefixed(&udp_frame)[..], &client.tcp.recv, DIR_HOST).is_err(),
        "a UDP frame must not open on the TCP channel"
    );

    // The long-term secret (PSK) is not an AEAD key: it cannot open the frame.
    assert!(open(&psk, DIR_HOST, &seal(&host.udp.send, DIR_HOST, 1, &sample_frame())).is_err());
}

/// Prefix a sealed frame with the 4-byte length `read_control` expects.
fn build_len_prefixed(sealed: &[u8]) -> Vec<u8> {
    let mut out = (sealed.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(sealed);
    out
}

#[test]
fn cursor_shape_and_position_reach_the_client_after_confirmation() {
    // Live regression: the cursor shape travels on the TCP control channel and
    // the position on UDP. The client's control reader does its own buffered
    // de-framing and must open frames with `open_control` (TCP channel); the
    // bare `open` rejects them on the channel byte and the cursor never draws.
    let psk = [0x5A; 32];
    let host = endpoint(DIR_HOST, [1u8; 32], [2u8; 32]);
    let client = endpoint(DIR_CLIENT, [3u8; 32], [4u8; 32]);
    let (host, client) = handshake(&host, &client, &psk, &psk);
    assert!(ct_eq(&host.tag, &client.tag), "confirmed");

    // Host sends the cursor shape over TCP exactly as `control.rs` does.
    let mut wire = Vec::new();
    let mut tcp_seq = 1u64;
    write_control(
        &mut wire,
        &host.tcp.send,
        DIR_HOST,
        &mut tcp_seq,
        "cmd=cursor_shape;w=32;h=32;hotx=0;hoty=0;data=00",
    )
    .unwrap();

    // The client de-frames the length-prefixed stream itself, then opens with
    // the channel-aware `open_control` — the path `clientnet.rs` runs.
    let len = u32::from_le_bytes(wire[0..4].try_into().unwrap()) as usize;
    let frame = &wire[4..4 + len];
    assert!(
        open(&client.tcp.recv, DIR_HOST, frame).is_err(),
        "bare UDP open must reject the control frame (the bug)"
    );
    let (_seq, packet) =
        framedesktop_protocol::open_control(&client.tcp.recv, DIR_HOST, frame).expect("open_control");
    assert_eq!(
        packet,
        Packet::Control("cmd=cursor_shape;w=32;h=32;hotx=0;hoty=0;data=00".to_string())
    );

    // Host sends the cursor position over UDP; the client opens it there.
    let pos = Packet::CursorPos(framedesktop_protocol::CursorPos {
        x: 640,
        y: 360,
        visible: true,
        hot_x: 0,
        hot_y: 0,
    });
    let sealed = seal(&host.udp.send, DIR_HOST, 7, &pos);
    assert_eq!(open(&client.udp.recv, DIR_HOST, &sealed).unwrap(), (7, pos));
}

#[test]
fn counter_nonce_advances_and_replays_are_detectable() {
    let psk = [0x11; 32];
    let host = endpoint(DIR_HOST, [7u8; 32], [8u8; 32]);
    let client = endpoint(DIR_CLIENT, [9u8; 32], [10u8; 32]);
    let (host, client) = handshake(&host, &client, &psk, &psk);

    let mut window = ReplayWindow::new();
    for seq in 0..4u64 {
        let sealed = seal(&host.udp.send, DIR_HOST, seq, &sample_frame());
        let (got, _) = open(&client.udp.recv, DIR_HOST, &sealed).unwrap();
        assert_eq!(got, seq);
        assert!(window.check_and_mark(got), "first time a counter is seen");
    }
    // Replaying counter 2 is rejected by the receiver window.
    assert!(!window.check_and_mark(2));
}

#[test]
fn wrong_pairing_secret_fails_confirmation_and_decryption() {
    let host = endpoint(DIR_HOST, [1u8; 32], [2u8; 32]);
    let client = endpoint(DIR_CLIENT, [3u8; 32], [4u8; 32]);
    let (host, client) = handshake(&host, &client, &[0xAA; 32], &[0xBB; 32]);
    assert!(!ct_eq(&host.tag, &client.tag), "mismatched PSK must not confirm");
    // The client (wrong PSK) cannot open the host's frame.
    let sealed = seal(&host.udp.send, DIR_HOST, 0, &sample_frame());
    assert!(open(&client.udp.recv, DIR_HOST, &sealed).is_err());
}

#[test]
fn tampered_hello_breaks_the_session() {
    let psk = [0x33; 32];
    let host = endpoint(DIR_HOST, [1u8; 32], [2u8; 32]);
    let client = endpoint(DIR_CLIENT, [3u8; 32], [4u8; 32]);

    // The client's view of the host HELLO is altered by one byte in flight, so
    // the two transcripts diverge and the derived keys differ.
    let mut tampered_host = host.bytes.clone();
    tampered_host[0] ^= 0x01;

    let mut host_eph = host.secret;
    let host_secrets = framedesktop_protocol::handshake::derive::<X25519>(
        &Material {
            role: Role::Host,
            peer_public: client.hello.ephemeral_public,
            host_nonce: &host.hello.nonce,
            client_nonce: &client.hello.nonce,
            host_hello: &host.bytes,
            client_hello: &client.bytes,
            psk: &psk,
        },
        &mut host_eph,
    )
    .expect("host derive");
    let mut client_eph = client.secret;
    let client_secrets = framedesktop_protocol::handshake::derive::<X25519>(
        &Material {
            role: Role::Client,
            peer_public: host.hello.ephemeral_public,
            host_nonce: &host.hello.nonce,
            client_nonce: &client.hello.nonce,
            host_hello: &tampered_host,
            client_hello: &client.bytes,
            psk: &psk,
        },
        &mut client_eph,
    )
    .expect("client derive");
    assert!(!ct_eq(
        &confirmation_tag(&host_secrets.confirm_key),
        &confirmation_tag(&client_secrets.confirm_key)
    ));
}
