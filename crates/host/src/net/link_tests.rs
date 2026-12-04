//! A headset client relaunched while the host still holds its old session, or
//! after the host timed that session out, must get a fresh handshake: its HELLO
//! is answered and its seq=1 packets open under new keys instead of being
//! dropped as replays. A client timeout only clears the destination address in
//! `serve`, so both cases reach the same session table state.

use framedesktop_protocol::handshake::{self, confirmation_tag, directional_keys, Channel, Dh, Material, Role};
use framedesktop_protocol::x25519::X25519;
use framedesktop_protocol::{
    frame_hello, hello_payload, hello_transcript_bytes, open, parse_hello, seal, Hello, Packet, Session,
    DIR_CLIENT, DIR_HOST,
};

use super::link::{HelloSeen, Link, Opened};

const PAIRED: [u8; 32] = [0x42; 32];

struct Headset {
    secret: [u8; 32],
    hello: Hello,
    session: Session,
    tag: [u8; 32],
    seq: u64,
}

impl Headset {
    fn launch(seed: u8) -> Self {
        let secret = [seed ^ 0x5a; 32];
        let mut hello = Hello::new(DIR_CLIENT, 0, 0, [seed; 32]);
        hello.codecs = vec![1, 3];
        hello.ephemeral_public = X25519::public_from_secret(&secret);
        Self { secret, hello, session: Session { send: [0; 32], recv: [0; 32] }, tag: [0; 32], seq: 1 }
    }

    /// The HELLO as the host parses it off the wire.
    fn hello_to(&self, link: &mut Link, host_seed: u8) -> HelloSeen {
        let frame = frame_hello(&self.hello);
        let parsed = parse_hello(&frame).unwrap();
        link.on_hello(&parsed, hello_transcript_bytes(&frame), &PAIRED, move || {
            let secret = [host_seed; 32];
            let mut hello = Hello::new(DIR_HOST, 1920, 1080, [host_seed.wrapping_add(1); 32]);
            hello.codecs = vec![3];
            hello.ephemeral_public = X25519::public_from_secret(&secret);
            let bytes = hello_payload(&hello);
            Some((secret, hello, bytes))
        })
    }

    fn derive(&mut self, host_hello: &Hello, psk: &[u8; 32]) {
        let frame = frame_hello(host_hello);
        let seen = parse_hello(&frame).unwrap();
        let mut eph = self.secret;
        let secrets = handshake::derive::<X25519>(
            &Material {
                role: Role::Client,
                peer_public: seen.ephemeral_public,
                host_nonce: &seen.nonce,
                client_nonce: &self.hello.nonce,
                host_hello: hello_transcript_bytes(&frame),
                client_hello: &hello_payload(&self.hello),
                psk,
            },
            &mut eph,
        )
        .unwrap();
        let (send, recv) = directional_keys(&secrets, Role::Client, Channel::Udp);
        self.session = Session { send, recv };
        self.tag = confirmation_tag(&secrets.confirm_key);
    }

    fn send(&mut self, packet: &Packet) -> Vec<u8> {
        let bytes = seal(&self.session.send, DIR_CLIENT, self.seq, packet);
        self.seq += 1;
        bytes
    }

    fn confirm(&mut self) -> Vec<u8> {
        let tag = self.tag;
        self.send(&Packet::Confirm(tag))
    }
}

fn answer(seen: HelloSeen) -> Hello {
    match seen {
        HelloSeen::Answer(hello) => hello,
        HelloSeen::Keepalive => panic!("HELLO taken as a keepalive"),
        HelloSeen::Rejected(reason) => panic!("HELLO rejected: {reason}"),
    }
}

/// One headset launch against the host: HELLO, derive, confirm with seq=1.
fn launch_and_confirm(link: &mut Link, seed: u8, host_seed: u8) -> Headset {
    let mut headset = Headset::launch(seed);
    let host_hello = answer(headset.hello_to(link, host_seed));
    // A lost answer is re-asked with the same HELLO and gets the same candidate.
    assert_eq!(answer(headset.hello_to(link, host_seed.wrapping_add(1))), host_hello);
    headset.derive(&host_hello, &PAIRED);
    let first = headset.confirm();
    assert!(matches!(link.open(&first), Opened::Promoted), "seq=1 confirmation must promote");
    assert!(matches!(link.open(&first), Opened::Replay(1)));
    let ping = headset.send(&Packet::Ping(7));
    assert!(matches!(link.open(&ping), Opened::Packet(Packet::Ping(7))));
    assert_eq!(link.last_seq(), 2);
    // The promoted host session is the one this headset derived.
    let active = link.active.as_ref().unwrap();
    let from_host = seal(&active.udp.send, DIR_HOST, 1, &Packet::Confirm(active.tag));
    assert!(matches!(open(&headset.session.recv, DIR_HOST, &from_host), Ok((1, Packet::Confirm(tag))) if tag == headset.tag));
    assert!(matches!(headset.hello_to(link, 0xEE), HelloSeen::Keepalive));
    headset
}

#[test]
fn a_relaunched_headset_gets_a_fresh_session_and_its_seq_1_is_not_a_replay() {
    let mut link = Link::default();
    let mut first = launch_and_confirm(&mut link, 1, 0x10);

    // A forged HELLO without the pairing secret stages a candidate that can
    // never confirm, and the confirmed session keeps working meanwhile.
    let mut forger = Headset::launch(9);
    let forged_answer = answer(forger.hello_to(&mut link, 0x20));
    forger.derive(&forged_answer, &[0x13; 32]);
    assert!(matches!(link.open(&forger.confirm()), Opened::Undecryptable));
    assert!(matches!(link.open(&first.send(&Packet::Ping(8))), Opened::Packet(Packet::Ping(8))));
    assert_eq!(link.last_seq(), 3);

    // Relaunch while the old session is still held: the new process restarts
    // at seq=1. Until it confirms, the old session is untouched.
    let mut second = Headset::launch(2);
    let second_answer = answer(second.hello_to(&mut link, 0x30));
    second.derive(&second_answer, &PAIRED);
    assert!(matches!(link.open(&first.send(&Packet::Ping(9))), Opened::Packet(Packet::Ping(9))));
    assert_eq!(link.last_seq(), 4);
    assert!(matches!(link.open(&second.confirm()), Opened::Promoted), "seq=1 confirmation must promote");
    assert!(matches!(link.open(&second.send(&Packet::Ping(1))), Opened::Packet(Packet::Ping(1))));
    assert_eq!(link.last_seq(), 2);
    // The old process's keys no longer open anything.
    assert!(matches!(link.open(&first.send(&Packet::Ping(10))), Opened::Undecryptable));

    // Relaunch after the host timed the second process out: seq=1 again.
    let _third = launch_and_confirm(&mut link, 3, 0x40);
    assert!(matches!(link.open(&second.send(&Packet::Ping(2))), Opened::Undecryptable));
}
