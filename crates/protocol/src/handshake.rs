//! Forward-secret session handshake for Frame Desktop (protocol v3).
//!
//! Pattern: a two-message HELLO exchange in the spirit of a Noise `KK`
//! handshake with the pairing secret as a pre-shared key (PSK) and a fresh
//! ephemeral X25519 key pair per session.
//!
//! The pairing secret is NEVER used as an AEAD key. It is only mixed into the
//! key schedule as IKM. From one HKDF extract the schedule expands one key per
//! (channel, direction) under a distinct info label, so the UDP stream and the
//! TCP control channel never share a key:
//!
//!   dh         = X25519(local_ephemeral_secret, peer_ephemeral_public)
//!   transcript = SHA256(LABEL || len||host_hello || len||client_hello)
//!   prk        = HKDF-Extract(salt = host_nonce || client_nonce, ikm = dh || psk)
//!   key(label) = HKDF-Expand(prk, info = label || transcript, 32)
//!   udp_host_to_client = key("framedesktop udp host->client v3")
//!   udp_client_to_host = key("framedesktop udp client->host v3")
//!   tcp_host_to_client = key("framedesktop tcp host->client v3")
//!   tcp_client_to_host = key("framedesktop tcp client->host v3")
//!   confirm_key        = key("framedesktop confirm v3")
//!
//! Because every channel and direction gets its own key, two ChaCha20-Poly1305
//! records can never share a (key, nonce) pair across channels even when both
//! counters start at 1; the nonce additionally carries a channel byte so the
//! separation holds by construction even if a key were ever reused.
//!
//! Forward secrecy: `dh` requires an ephemeral secret that is erased after
//! derivation, so a later disclosure of `psk` cannot recover a recorded
//! session key. An all-zero `dh` (a low-order or absent peer ephemeral) is
//! rejected so the session key can never degrade to a function of `psk` and
//! the public transcript alone. Downgrade protection: the transcript binds the
//! full HELLO bytes (codecs and flags included), so any change makes both sides
//! derive different keys and the confirmation tag mismatch.

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

pub const LABEL: &[u8] = b"framedesktop session v3";
const CONFIRM_LABEL: &[u8] = b"framedesktop confirm v3";
// One info label per (channel, direction). Distinct labels mean distinct keys.
const INFO_UDP_H2C: &[u8] = b"framedesktop udp host->client v3";
const INFO_UDP_C2H: &[u8] = b"framedesktop udp client->host v3";
const INFO_TCP_H2C: &[u8] = b"framedesktop tcp host->client v3";
const INFO_TCP_C2H: &[u8] = b"framedesktop tcp client->host v3";
const INFO_CONFIRM: &[u8] = b"framedesktop confirm key v3";
pub const KEY_LEN: usize = 32;
pub const SECRET_LEN: usize = 32;
pub const PUBLIC_LEN: usize = 32;
pub const NONCE_SEED_LEN: usize = 32;

type HmacSha256 = Hmac<Sha256>;

/// X25519 ephemeral Diffie-Hellman. The production backend composes the
/// vetted constant-time field arithmetic already in the dependency tree
/// (`curve25519-dalek`); this crate does not reimplement curve or field math.
pub trait Dh {
    /// Clamped scalar multiplication of the basepoint: the public key for a secret.
    fn public_from_secret(secret: &[u8; SECRET_LEN]) -> [u8; PUBLIC_LEN];
    /// Clamped scalar multiplication of the peer's point: the shared secret.
    fn agree(secret: &[u8; SECRET_LEN], peer_public: &[u8; PUBLIC_LEN]) -> [u8; KEY_LEN];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Host,
    Client,
}

/// The two independently-keyed transports. Each has its own send and receive
/// key in both directions, so a UDP record and a TCP record never collide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Udp,
    Tcp,
}

/// Everything needed to derive one session, from the viewpoint of one endpoint.
/// `host_hello`/`client_hello` are the exact serialized HELLO payloads both
/// sides exchanged, in the sender's byte order, so the transcript binds them.
pub struct Material<'a> {
    pub role: Role,
    pub peer_public: [u8; PUBLIC_LEN],
    pub host_nonce: &'a [u8; NONCE_SEED_LEN],
    pub client_nonce: &'a [u8; NONCE_SEED_LEN],
    pub host_hello: &'a [u8],
    pub client_hello: &'a [u8],
    pub psk: &'a [u8; KEY_LEN],
}

/// Derived keys: one per (channel, direction), plus the confirmation key both
/// sides compare. No key is shared between the UDP stream and the TCP control
/// channel.
#[derive(Clone)]
pub struct SessionSecrets {
    pub udp_host_to_client: [u8; KEY_LEN],
    pub udp_client_to_host: [u8; KEY_LEN],
    pub tcp_host_to_client: [u8; KEY_LEN],
    pub tcp_client_to_host: [u8; KEY_LEN],
    pub confirm_key: [u8; KEY_LEN],
}

impl Drop for SessionSecrets {
    fn drop(&mut self) {
        zeroize(&mut self.udp_host_to_client);
        zeroize(&mut self.udp_client_to_host);
        zeroize(&mut self.tcp_host_to_client);
        zeroize(&mut self.tcp_client_to_host);
        zeroize(&mut self.confirm_key);
    }
}

/// The key the endpoint seals with and the key it opens with, on one channel.
pub fn directional_keys(
    secrets: &SessionSecrets,
    role: Role,
    channel: Channel,
) -> (/* send */ [u8; KEY_LEN], /* recv */ [u8; KEY_LEN]) {
    let (h2c, c2h) = match channel {
        Channel::Udp => (secrets.udp_host_to_client, secrets.udp_client_to_host),
        Channel::Tcp => (secrets.tcp_host_to_client, secrets.tcp_client_to_host),
    };
    match role {
        Role::Host => (h2c, c2h),
        Role::Client => (c2h, h2c),
    }
}

/// Transcript hash over both HELLO payloads, length-prefixed and ordered
/// host-then-client so both endpoints compute the same value.
pub fn transcript(host_hello: &[u8], client_hello: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(LABEL);
    hasher.update((host_hello.len() as u32).to_le_bytes());
    hasher.update(host_hello);
    hasher.update((client_hello.len() as u32).to_le_bytes());
    hasher.update(client_hello);
    hasher.finalize().into()
}

/// Derives the session secrets and erases the caller's ephemeral secret and
/// the Diffie-Hellman output. `local_secret` is zeroed on return whether or
/// not derivation succeeds for the caller's later use.
///
/// Returns `None` when the Diffie-Hellman output is all zero: an all-zero
/// shared secret means a low-order or absent peer ephemeral (RFC 7748 requires
/// rejecting it), and accepting it would make the session key a function of the
/// pairing secret and the public transcript alone. The caller MUST abort the
/// session when this returns `None`.
pub fn derive<D: Dh>(material: &Material, local_secret: &mut [u8; SECRET_LEN]) -> Option<SessionSecrets> {
    let mut dh = D::agree(local_secret, &material.peer_public);
    zeroize(local_secret);
    if ct_eq(&dh, &[0u8; KEY_LEN]) {
        zeroize(&mut dh);
        return None;
    }

    let transcript = transcript(material.host_hello, material.client_hello);

    let mut ikm = [0u8; KEY_LEN * 2];
    ikm[..KEY_LEN].copy_from_slice(&dh);
    ikm[KEY_LEN..].copy_from_slice(material.psk);
    zeroize(&mut dh);

    let mut salt = [0u8; NONCE_SEED_LEN * 2];
    salt[..NONCE_SEED_LEN].copy_from_slice(material.host_nonce);
    salt[NONCE_SEED_LEN..].copy_from_slice(material.client_nonce);

    let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    zeroize(&mut ikm);
    // One key per (channel, direction) under its own info label, each bound to
    // the transcript so a downgrade changes every key.
    let expand = |label: &[u8]| -> [u8; KEY_LEN] {
        let mut info = Vec::with_capacity(label.len() + transcript.len());
        info.extend_from_slice(label);
        info.extend_from_slice(&transcript);
        let mut key = [0u8; KEY_LEN];
        hk.expand(&info, &mut key).expect("hkdf expand");
        key
    };

    Some(SessionSecrets {
        udp_host_to_client: expand(INFO_UDP_H2C),
        udp_client_to_host: expand(INFO_UDP_C2H),
        tcp_host_to_client: expand(INFO_TCP_H2C),
        tcp_client_to_host: expand(INFO_TCP_C2H),
        confirm_key: expand(INFO_CONFIRM),
    })
}

/// Confirmation tag both endpoints compute and compare after the handshake.
/// A mismatch means a different PSK, a substituted ephemeral key, or a
/// tampered HELLO, and the session MUST be rejected.
pub fn confirmation_tag(confirm_key: &[u8; KEY_LEN]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(confirm_key).expect("hmac key");
    mac.update(CONFIRM_LABEL);
    mac.finalize().into_bytes().into()
}

/// Constant-time equality for confirmation tags and other secret comparisons.
/// The loop visits every byte regardless of where a difference appears.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Overwrites a buffer with zeros through volatile writes so the compiler
/// cannot elide the clear, with a fence to order it before later use.
pub fn zeroize(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
    use std::collections::HashSet;

    // ----------------------------------------------------------------------
    // Test-only Diffie-Hellman. This is NOT X25519 and NOT secure: it is a
    // tiny modular-exponentiation group over the Mersenne prime 2^61-1, used
    // only to exercise the handshake plumbing (symmetry, transcript, key
    // schedule). Its discrete log is trivial, so forward-secrecy against an
    // attacker who recovers the ephemeral secret is proved separately with
    // the real X25519 backend. The schedule's
    // dependence on `dh` is proved here with a negative control.
    const P: u128 = (1u128 << 61) - 1;
    const G: u128 = 37;

    fn modpow(mut base: u128, mut exp: u128, modulus: u128) -> u128 {
        let mut acc = 1u128;
        base %= modulus;
        while exp > 0 {
            if exp & 1 == 1 {
                acc = acc * base % modulus;
            }
            base = base * base % modulus;
            exp >>= 1;
        }
        acc
    }

    fn exponent(secret: &[u8; 32]) -> u128 {
        let mut e = u64::from_le_bytes(secret[..8].try_into().unwrap()) as u128 % (P - 1);
        if e == 0 {
            e = 1;
        }
        e
    }

    fn encode(value: u128) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[..16].copy_from_slice(&value.to_le_bytes());
        out
    }

    struct MockDh;
    impl Dh for MockDh {
        fn public_from_secret(secret: &[u8; 32]) -> [u8; 32] {
            encode(modpow(G, exponent(secret), P))
        }
        fn agree(secret: &[u8; 32], peer_public: &[u8; 32]) -> [u8; 32] {
            let peer = u128::from_le_bytes(peer_public[..16].try_into().unwrap());
            encode(modpow(peer, exponent(secret), P))
        }
    }

    struct Party {
        secret: [u8; 32],
        public: [u8; 32],
        nonce: [u8; 32],
        hello: Vec<u8>,
    }

    fn party(role: Role, secret_seed: u8, nonce_seed: u8, hello: &[u8]) -> Party {
        let secret = [secret_seed; 32];
        let public = MockDh::public_from_secret(&secret);
        let _ = role;
        Party { secret, public, nonce: [nonce_seed; 32], hello: hello.to_vec() }
    }

    fn run_handshake(host: &Party, client: &Party, host_psk: &[u8; 32], client_psk: &[u8; 32]) -> (SessionSecrets, SessionSecrets) {
        let mut host_secret = host.secret;
        let host_material = Material {
            role: Role::Host,
            peer_public: client.public,
            host_nonce: &host.nonce,
            client_nonce: &client.nonce,
            host_hello: &host.hello,
            client_hello: &client.hello,
            psk: host_psk,
        };
        let host_secrets = derive::<MockDh>(&host_material, &mut host_secret).expect("host derive");

        let mut client_secret = client.secret;
        let client_material = Material {
            role: Role::Client,
            peer_public: host.public,
            host_nonce: &host.nonce,
            client_nonce: &client.nonce,
            host_hello: &host.hello,
            client_hello: &client.hello,
            psk: client_psk,
        };
        let client_secrets = derive::<MockDh>(&client_material, &mut client_secret).expect("client derive");
        (host_secrets, client_secrets)
    }

    fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], msg: &[u8]) -> Vec<u8> {
        let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
        cipher.encrypt(Nonce::from_slice(nonce), Payload { msg, aad }).unwrap()
    }

    fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> Option<Vec<u8>> {
        let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
        cipher.decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad }).ok()
    }

    // ----------------------------------------------------------------------
    // Happy path and the two directions.

    #[test]
    fn both_sides_derive_matching_directional_keys() {
        let psk = [0x11; 32];
        let host = party(Role::Host, 2, 10, b"HOST-HELLO;codecs=1,3;flags=1");
        let client = party(Role::Client, 3, 20, b"CLIENT-HELLO;codecs=1,3;flags=1");
        let (h, c) = run_handshake(&host, &client, &psk, &psk);
        assert_eq!(h.udp_host_to_client, c.udp_host_to_client);
        assert_eq!(h.udp_client_to_host, c.udp_client_to_host);
        assert_eq!(h.tcp_host_to_client, c.tcp_host_to_client);
        assert_eq!(h.tcp_client_to_host, c.tcp_client_to_host);
        assert_eq!(h.confirm_key, c.confirm_key);
        assert_ne!(h.udp_host_to_client, h.udp_client_to_host);
        for channel in [Channel::Udp, Channel::Tcp] {
            let (host_send, host_recv) = directional_keys(&h, Role::Host, channel);
            let (client_send, client_recv) = directional_keys(&c, Role::Client, channel);
            assert_eq!(host_send, client_recv);
            assert_eq!(client_send, host_recv);
        }
    }

    #[test]
    fn every_channel_and_direction_key_is_distinct() {
        let psk = [0x1A; 32];
        let host = party(Role::Host, 2, 10, b"HOST");
        let client = party(Role::Client, 3, 20, b"CLIENT");
        let (h, _c) = run_handshake(&host, &client, &psk, &psk);
        let keys = [
            h.udp_host_to_client,
            h.udp_client_to_host,
            h.tcp_host_to_client,
            h.tcp_client_to_host,
            h.confirm_key,
        ];
        let unique: HashSet<[u8; 32]> = keys.iter().copied().collect();
        assert_eq!(unique.len(), keys.len(), "every derived key must be distinct");
    }

    #[test]
    fn a_zero_shared_secret_is_rejected() {
        // A peer ephemeral that yields dh = 0 (low order / absent) must abort.
        struct ZeroDh;
        impl Dh for ZeroDh {
            fn public_from_secret(_s: &[u8; 32]) -> [u8; 32] {
                [0u8; 32]
            }
            fn agree(_s: &[u8; 32], _p: &[u8; 32]) -> [u8; 32] {
                [0u8; 32]
            }
        }
        let mut secret = [7u8; 32];
        let material = Material {
            role: Role::Host,
            peer_public: [0u8; 32],
            host_nonce: &[1u8; 32],
            client_nonce: &[2u8; 32],
            host_hello: b"HOST",
            client_hello: b"CLIENT",
            psk: &[9u8; 32],
        };
        assert!(derive::<ZeroDh>(&material, &mut secret).is_none());
        assert_eq!(secret, [0u8; 32], "ephemeral is still erased on rejection");
    }

    #[test]
    fn confirmation_tag_matches_only_on_agreement() {
        let psk = [0x22; 32];
        let host = party(Role::Host, 4, 11, b"HOST");
        let client = party(Role::Client, 5, 21, b"CLIENT");
        let (h, c) = run_handshake(&host, &client, &psk, &psk);
        assert!(ct_eq(&confirmation_tag(&h.confirm_key), &confirmation_tag(&c.confirm_key)));
    }

    // ----------------------------------------------------------------------
    // Forward secrecy (composition level). Full discrete-log forward secrecy
    // is proved with real X25519 in the backend tests; here we prove the key
    // schedule binds the session key to the DH output, so psk alone cannot
    // reproduce it.

    #[test]
    fn session_key_depends_on_dh_output_not_psk_alone() {
        let psk = [0x33; 32];
        let host = party(Role::Host, 6, 12, b"HOST");
        let client = party(Role::Client, 7, 22, b"CLIENT");
        let (real, _) = run_handshake(&host, &client, &psk, &psk);

        // An attacker who later learns psk, the nonces and the transcript but
        // not the DH output derives with dh = zero and gets a different key,
        // even using the exact same info label as the real schedule.
        let transcript_v = transcript(&host.hello, &client.hello);
        let mut ikm = [0u8; 64];
        ikm[32..].copy_from_slice(&psk);
        let mut salt = [0u8; 64];
        salt[..32].copy_from_slice(&host.nonce);
        salt[32..].copy_from_slice(&client.nonce);
        let mut info = Vec::new();
        info.extend_from_slice(INFO_UDP_H2C);
        info.extend_from_slice(&transcript_v);
        let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
        let mut okm = [0u8; 32];
        hk.expand(&info, &mut okm).unwrap();
        assert_ne!(okm, real.udp_host_to_client);
    }

    #[test]
    fn recorded_packet_is_not_decryptable_with_psk_after_the_fact() {
        let psk = [0x34; 32];
        let host = party(Role::Host, 8, 13, b"HOST");
        let client = party(Role::Client, 9, 23, b"CLIENT");
        let (h, _c) = run_handshake(&host, &client, &psk, &psk);
        let nonce = crate::nonce::compose([1, 2, 3, 4], 0);
        let secret_desktop = b"a frame of the private desktop";
        let ct = seal(&h.udp_host_to_client, &nonce, b"", secret_desktop);

        // The attacker holds psk but not the erased ephemeral secrets. The
        // best they can do is reconstruct the psk-only key from above.
        let mut ikm = [0u8; 64];
        ikm[32..].copy_from_slice(&psk);
        let mut salt = [0u8; 64];
        salt[..32].copy_from_slice(&host.nonce);
        salt[32..].copy_from_slice(&client.nonce);
        let transcript_v = transcript(&host.hello, &client.hello);
        let mut info = Vec::new();
        info.extend_from_slice(INFO_UDP_H2C);
        info.extend_from_slice(&transcript_v);
        let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
        let mut guess = [0u8; 32];
        hk.expand(&info, &mut guess).unwrap();
        assert!(open(&guess, &nonce, b"", &ct).is_none());
    }

    // ----------------------------------------------------------------------
    // Key compromise, MITM, tampering, downgrade.

    #[test]
    fn wrong_psk_fails_confirmation() {
        let host = party(Role::Host, 2, 10, b"HOST");
        let client = party(Role::Client, 3, 20, b"CLIENT");
        let (h, c) = run_handshake(&host, &client, &[0xAA; 32], &[0xBB; 32]);
        assert!(!ct_eq(&confirmation_tag(&h.confirm_key), &confirmation_tag(&c.confirm_key)));
        assert_ne!(h.udp_host_to_client, c.udp_host_to_client);
    }

    #[test]
    fn substituted_peer_ephemeral_fails_confirmation() {
        let psk = [0x44; 32];
        let host = party(Role::Host, 2, 10, b"HOST");
        let client = party(Role::Client, 3, 20, b"CLIENT");
        let attacker = party(Role::Client, 99, 20, b"CLIENT");
        // Host is fed the attacker's ephemeral public instead of the client's.
        let mut host_secret = host.secret;
        let host_material = Material {
            role: Role::Host,
            peer_public: attacker.public,
            host_nonce: &host.nonce,
            client_nonce: &client.nonce,
            host_hello: &host.hello,
            client_hello: &client.hello,
            psk: &psk,
        };
        let h = derive::<MockDh>(&host_material, &mut host_secret).expect("host derive");
        let mut client_secret = client.secret;
        let client_material = Material {
            role: Role::Client,
            peer_public: host.public,
            host_nonce: &host.nonce,
            client_nonce: &client.nonce,
            host_hello: &host.hello,
            client_hello: &client.hello,
            psk: &psk,
        };
        let c = derive::<MockDh>(&client_material, &mut client_secret).expect("client derive");
        assert!(!ct_eq(&confirmation_tag(&h.confirm_key), &confirmation_tag(&c.confirm_key)));
    }

    #[test]
    fn swapped_hello_field_fails_transcript() {
        let psk = [0x55; 32];
        let host = party(Role::Host, 2, 10, b"HOST-HELLO;codecs=1,3;flags=1");
        let mut client = party(Role::Client, 3, 20, b"CLIENT-HELLO;codecs=1,3;flags=1");
        let (h, _) = run_handshake(&host, &client, &psk, &psk);
        // Client's view of the host hello was altered by one byte in flight.
        client.hello = b"CLIENT-HELLO;codecs=1,3;flags=1".to_vec();
        let host2 = Party { hello: b"HOST-HELLO;codecs=1,3;flags=0".to_vec(), ..party(Role::Host, 2, 10, b"") };
        let (_, c2) = run_handshake(&host2, &client, &psk, &psk);
        assert_ne!(h.udp_host_to_client, c2.udp_host_to_client);
    }

    #[test]
    fn dropping_codecs_changes_transcript() {
        let full = transcript(b"HOST;codecs=1,3;flags=1", b"CLIENT;codecs=1,3");
        let downgraded = transcript(b"HOST;codecs=1;flags=1", b"CLIENT;codecs=1,3");
        let flags_dropped = transcript(b"HOST;codecs=1,3", b"CLIENT;codecs=1,3");
        assert_ne!(full, downgraded);
        assert_ne!(full, flags_dropped);
    }

    // ----------------------------------------------------------------------
    // Replay, including across a simulated restart.

    #[test]
    fn packet_from_a_previous_session_does_not_open_under_the_new_session() {
        let psk = [0x66; 32];
        // Session A.
        let host_a = party(Role::Host, 2, 10, b"HOST");
        let client_a = party(Role::Client, 3, 20, b"CLIENT");
        let (ha, _) = run_handshake(&host_a, &client_a, &psk, &psk);
        let nonce = crate::nonce::compose([7, 7, 7, 7], 5);
        let ct = seal(&ha.udp_host_to_client, &nonce, b"aad", b"old frame");
        // Restart: fresh ephemerals, same psk.
        let host_b = party(Role::Host, 4, 11, b"HOST");
        let client_b = party(Role::Client, 5, 21, b"CLIENT");
        let (hb, _) = run_handshake(&host_b, &client_b, &psk, &psk);
        assert_ne!(ha.udp_host_to_client, hb.udp_host_to_client);
        assert!(open(&hb.udp_host_to_client, &nonce, b"aad", &ct).is_none());
    }

    #[test]
    fn replaying_the_same_nonce_counter_is_detectable_by_a_receiver_window() {
        // The real receiver window rejects a repeated counter.
        let mut window = crate::ReplayWindow::new();
        assert!(window.check_and_mark(0));
        assert!(window.check_and_mark(1));
        assert!(!window.check_and_mark(1));
    }

    // ----------------------------------------------------------------------
    // Nonce uniqueness across many restarts.

    #[test]
    fn no_key_nonce_collision_across_ten_thousand_restarts() {
        let psk = [0x77; 32];
        let mut pairs: HashSet<[u8; 44]> = HashSet::new();
        let mut rng = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for _ in 0..10_000 {
            let hs = (next() & 0xff) as u8;
            let cs = (next() & 0xff) as u8;
            let host = party(Role::Host, hs.wrapping_add(1), (next() & 0xff) as u8, b"HOST");
            let client = party(Role::Client, cs.wrapping_add(1), (next() & 0xff) as u8, b"CLIENT");
            let (h, _) = run_handshake(&host, &client, &psk, &psk);
            let salt = (next() as u32).to_le_bytes();
            for counter in 0..3u64 {
                let nonce = crate::nonce::compose(salt, counter);
                let mut tag = [0u8; 44];
                tag[..32].copy_from_slice(&h.udp_host_to_client);
                tag[32..].copy_from_slice(&nonce);
                assert!(pairs.insert(tag), "key/nonce pair repeated across restarts");
            }
        }
    }

    // ----------------------------------------------------------------------
    // Tampering: any single-bit flip, truncation, or extension fails to open.

    #[test]
    fn single_bit_flip_truncation_and_extension_all_fail() {
        let key = [0x88; 32];
        let nonce = crate::nonce::compose([1, 1, 1, 1], 0);
        let aad = b"header";
        let ct = seal(&key, &nonce, aad, b"short payload");
        assert!(open(&key, &nonce, aad, &ct).is_some());
        for byte in 0..ct.len() {
            for bit in 0..8 {
                let mut bad = ct.clone();
                bad[byte] ^= 1 << bit;
                assert!(open(&key, &nonce, aad, &bad).is_none());
            }
        }
        assert!(open(&key, &nonce, aad, &ct[..ct.len() - 1]).is_none());
        let mut longer = ct.clone();
        longer.push(0);
        assert!(open(&key, &nonce, aad, &longer).is_none());
        // A single flipped AAD bit also fails.
        assert!(open(&key, &nonce, b"heades", &ct).is_none());
    }

    // ----------------------------------------------------------------------
    // Zeroization.

    #[test]
    fn derive_erases_the_caller_ephemeral_secret() {
        let psk = [0x99; 32];
        let host = party(Role::Host, 2, 10, b"HOST");
        let client = party(Role::Client, 3, 20, b"CLIENT");
        let mut host_secret = host.secret;
        let material = Material {
            role: Role::Host,
            peer_public: client.public,
            host_nonce: &host.nonce,
            client_nonce: &client.nonce,
            host_hello: &host.hello,
            client_hello: &client.hello,
            psk: &psk,
        };
        let _ = derive::<MockDh>(&material, &mut host_secret);
        assert_eq!(host_secret, [0u8; 32]);
    }

    #[test]
    fn zeroize_clears_a_buffer() {
        let mut buf = [0xABu8; 64];
        zeroize(&mut buf);
        assert_eq!(buf, [0u8; 64]);
    }

    // ----------------------------------------------------------------------
    // Negative controls: broken designs where the attack SUCCEEDS, proving
    // the tests above can actually detect the failures they claim to.

    #[test]
    fn negative_control_reused_nonce_leaks_plaintext_xor() {
        // Reusing one (key, nonce) for two messages is catastrophic: the
        // keystream repeats, so XOR of ciphertexts equals XOR of plaintexts.
        let key = [0x12; 32];
        let nonce = crate::nonce::compose([0, 0, 0, 0], 0);
        let p1 = b"attack at dawn!!";
        let p2 = b"retreat at dusk!";
        let c1 = seal(&key, &nonce, b"", p1);
        let c2 = seal(&key, &nonce, b"", p2);
        let body = p1.len();
        let mut recovered_xor = vec![0u8; body];
        for i in 0..body {
            recovered_xor[i] = c1[i] ^ c2[i];
        }
        let mut plaintext_xor = vec![0u8; body];
        for i in 0..body {
            plaintext_xor[i] = p1[i] ^ p2[i];
        }
        assert_eq!(recovered_xor, plaintext_xor, "reused nonce must leak plaintext xor");
    }

    #[test]
    fn negative_control_no_ephemeral_lets_psk_decrypt_recorded_traffic() {
        // A design without an ephemeral secret (key = f(psk, nonces only))
        // has no forward secrecy: two sessions share a key and psk decrypts
        // recorded traffic. This is the behaviour the real design avoids.
        let psk = [0x13; 32];
        let host_nonce = [10u8; 32];
        let client_nonce = [20u8; 32];
        let insecure_key = |p: &[u8; 32]| {
            let mut salt = [0u8; 64];
            salt[..32].copy_from_slice(&host_nonce);
            salt[32..].copy_from_slice(&client_nonce);
            let hk = Hkdf::<Sha256>::new(Some(&salt), p);
            let mut k = [0u8; 32];
            hk.expand(LABEL, &mut k).unwrap();
            k
        };
        let session1 = insecure_key(&psk);
        let session2 = insecure_key(&psk);
        assert_eq!(session1, session2, "no-ephemeral design reuses keys across sessions");
        let nonce = crate::nonce::compose([1, 2, 3, 4], 0);
        let ct = seal(&session1, &nonce, b"", b"private frame");
        let attacker_key = insecure_key(&psk);
        assert_eq!(open(&attacker_key, &nonce, b"", &ct).unwrap(), b"private frame");
    }
}
