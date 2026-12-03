//! Differential tests: the production crates and our own reference
//! implementations (`crate::refimpl`, built from the RFC / FIPS pseudocode)
//! must produce bit-identical output over many random cases, and both must
//! match the published RFC known-answer vectors. Two independent
//! implementations that cross-check each other, with no added dependency.
//!
//! Each case is driven by an xorshift generator seeded from the OS RNG. The
//! seed is included in every failure message so a mismatch is reproducible.
//!
//! Test-only module; it adds no code to the shipped library.

#![cfg(test)]

use crate::refimpl;

/// A 64-bit seed drawn from the operating system's RNG. `RandomState` is
/// seeded by the OS on construction, so this needs no extra dependency.
fn os_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let a = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let b = std::collections::hash_map::RandomState::new().build_hasher().finish();
    a ^ b.rotate_left(32)
}

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        // Avoid the xorshift fixed point at zero.
        Rng(if seed == 0 { 0x9e37_79b9_7f4a_7c15 } else { seed })
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(len);
        while v.len() < len {
            v.extend_from_slice(&self.next().to_le_bytes());
        }
        v.truncate(len);
        v
    }
    fn array32(&mut self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(&self.bytes(32));
        out
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn sha256_matches_reference_over_1000_cases() {
    use sha2::{Digest, Sha256};
    let seed = os_seed();
    let mut rng = Rng::new(seed);
    for i in 0..1000 {
        let len = (rng.next() % 300) as usize;
        let msg = rng.bytes(len);
        let production: [u8; 32] = {
            let mut h = Sha256::new();
            h.update(&msg);
            h.finalize().into()
        };
        let reference = refimpl::sha256::sha256(&msg);
        assert_eq!(
            production, reference,
            "sha256 mismatch at case {i} (seed {seed:#018x}): msg={}",
            hex(&msg)
        );
    }
}

#[test]
fn hmac_sha256_matches_reference_over_1000_cases() {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let seed = os_seed();
    let mut rng = Rng::new(seed);
    for i in 0..1000 {
        let key_len = 1 + (rng.next() % 80) as usize;
        let key = rng.bytes(key_len);
        let msg_len = (rng.next() % 200) as usize;
        let msg = rng.bytes(msg_len);
        let production: [u8; 32] = {
            let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&key).unwrap();
            m.update(&msg);
            m.finalize().into_bytes().into()
        };
        let reference = refimpl::hmac::hmac_sha256(&key, &msg);
        assert_eq!(
            production, reference,
            "hmac mismatch at case {i} (seed {seed:#018x}): key={} msg={}",
            hex(&key),
            hex(&msg)
        );
    }
}

#[test]
fn hkdf_sha256_matches_reference_over_1000_cases() {
    use hkdf::Hkdf;
    use sha2::Sha256;
    let seed = os_seed();
    let mut rng = Rng::new(seed);
    for i in 0..1000 {
        let ikm_len = 1 + (rng.next() % 64) as usize;
        let ikm = rng.bytes(ikm_len);
        let salt_len = 1 + (rng.next() % 48) as usize;
        let salt = rng.bytes(salt_len);
        let info_len = (rng.next() % 48) as usize;
        let info = rng.bytes(info_len);
        let out_len = 1 + (rng.next() % 200) as usize;

        let mut production = vec![0u8; out_len];
        Hkdf::<Sha256>::new(Some(&salt), &ikm).expand(&info, &mut production).unwrap();
        let reference = refimpl::hkdf::hkdf_sha256(&salt, &ikm, &info, out_len);
        assert_eq!(
            production, reference,
            "hkdf mismatch at case {i} (seed {seed:#018x}): ikm={} salt={} info={} len={out_len}",
            hex(&ikm),
            hex(&salt),
            hex(&info)
        );
    }
}

#[test]
fn chacha20poly1305_matches_reference_over_1000_cases() {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
    let seed = os_seed();
    let mut rng = Rng::new(seed);
    for i in 0..1000 {
        let key = rng.array32();
        let nonce = {
            let mut n = [0u8; 12];
            n.copy_from_slice(&rng.bytes(12));
            n
        };
        let aad_len = (rng.next() % 48) as usize;
        let aad = rng.bytes(aad_len);
        let pt_len = (rng.next() % 400) as usize;
        let pt = rng.bytes(pt_len);

        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
        let production = cipher.encrypt(Nonce::from_slice(&nonce), Payload { msg: &pt, aad: &aad }).unwrap();
        let reference = refimpl::chacha20poly1305_seal(&key, &nonce, &aad, &pt);
        assert_eq!(
            production, reference,
            "chacha20poly1305 mismatch at case {i} (seed {seed:#018x}): key={} nonce={} aad={} pt={}",
            hex(&key),
            hex(&nonce),
            hex(&aad),
            hex(&pt)
        );
    }
}

// The full handshake: a reference-only key schedule (reference X25519 + HKDF +
// SHA-256) must derive the same session material as the production
// `handshake::derive`. Both sides use the reference X25519 backend, so the
// production HKDF/SHA-256 crates are what is being cross-checked against the
// reference HKDF/SHA-256; the reference X25519 itself is proved against the
// RFC 7748 vectors in `refimpl::x25519`.
struct RefDh;
impl crate::handshake::Dh for RefDh {
    fn public_from_secret(secret: &[u8; 32]) -> [u8; 32] {
        refimpl::x25519::public_from_secret(secret)
    }
    fn agree(secret: &[u8; 32], peer_public: &[u8; 32]) -> [u8; 32] {
        refimpl::x25519::agree(secret, peer_public)
    }
}

#[test]
fn handshake_matches_reference_over_1000_cases() {
    use crate::handshake::{derive, Material, Role};
    let seed = os_seed();
    let mut rng = Rng::new(seed);
    for i in 0..1000 {
        let mut local_secret = rng.array32();
        let saved_secret = local_secret;
        let peer_public = rng.array32();
        let host_nonce = rng.array32();
        let client_nonce = rng.array32();
        let psk = rng.array32();
        let host_hello_len = (rng.next() % 40) as usize;
        let host_hello = rng.bytes(host_hello_len);
        let client_hello_len = (rng.next() % 40) as usize;
        let client_hello = rng.bytes(client_hello_len);

        let secrets = derive::<RefDh>(
            &Material {
                role: Role::Host,
                peer_public,
                host_nonce: &host_nonce,
                client_nonce: &client_nonce,
                host_hello: &host_hello,
                client_hello: &client_hello,
                psk: &psk,
            },
            &mut local_secret,
        )
        .expect("random peer public yields a nonzero shared secret");
        let mut production = [0u8; 160];
        production[..32].copy_from_slice(&secrets.udp_host_to_client);
        production[32..64].copy_from_slice(&secrets.udp_client_to_host);
        production[64..96].copy_from_slice(&secrets.tcp_host_to_client);
        production[96..128].copy_from_slice(&secrets.tcp_client_to_host);
        production[128..].copy_from_slice(&secrets.confirm_key);

        let reference = refimpl::handshake_okm(
            &saved_secret,
            &peer_public,
            &host_nonce,
            &client_nonce,
            &host_hello,
            &client_hello,
            &psk,
        );
        assert_eq!(
            production.as_slice(),
            reference.as_slice(),
            "handshake mismatch at case {i} (seed {seed:#018x})"
        );
        // derive must also have erased the caller's ephemeral secret.
        assert_eq!(local_secret, [0u8; 32], "ephemeral not zeroized at case {i} (seed {seed:#018x})");
    }
}

// Both implementations against the published RFC known-answer vectors, in one
// place, so the differential and the fixed vectors agree on the same build.
#[test]
fn both_implementations_match_rfc_vectors() {
    use sha2::{Digest, Sha256};

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len() / 2).map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    // SHA-256 of "abc" (FIPS 180-4).
    let want = unhex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let prod: [u8; 32] = {
        let mut h = Sha256::new();
        h.update(b"abc");
        h.finalize().into()
    };
    assert_eq!(prod.to_vec(), want);
    assert_eq!(refimpl::sha256::sha256(b"abc").to_vec(), want);

    // HKDF-SHA256 RFC 5869 case 1.
    {
        use hkdf::Hkdf;
        let ikm = [0x0bu8; 22];
        let salt = unhex("000102030405060708090a0b0c");
        let info = unhex("f0f1f2f3f4f5f6f7f8f9");
        let want = unhex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865");
        let mut prod = vec![0u8; 42];
        Hkdf::<Sha256>::new(Some(&salt), &ikm).expand(&info, &mut prod).unwrap();
        assert_eq!(prod, want);
        assert_eq!(refimpl::hkdf::hkdf_sha256(&salt, &ikm, &info, 42), want);
    }

    // ChaCha20-Poly1305 AEAD RFC 8439 section 2.8.2.
    {
        use chacha20poly1305::aead::{Aead, KeyInit, Payload};
        use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
        let key: [u8; 32] = unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f").try_into().unwrap();
        let nonce: [u8; 12] = unhex("070000004041424344454647").try_into().unwrap();
        let aad = unhex("50515253c0c1c2c3c4c5c6c7");
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let prod = ChaCha20Poly1305::new(Key::from_slice(&key))
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: pt, aad: &aad })
            .unwrap();
        let reference = refimpl::chacha20poly1305_seal(&key, &nonce, &aad, pt);
        assert_eq!(prod, reference);
    }
}
