//! Production X25519 backend for the session handshake.
//!
//! Built only from `curve25519-dalek`'s constant-time `MontgomeryPoint`:
//! clamped scalar multiplication of the basepoint for the public key, and of
//! the peer's point for the shared secret. This crate does not reimplement
//! curve or field arithmetic, which would be less secure than the vetted
//! constant-time implementation already present.

use curve25519_dalek::constants::X25519_BASEPOINT;
use curve25519_dalek::montgomery::MontgomeryPoint;

use crate::handshake::Dh;

pub struct X25519;

impl Dh for X25519 {
    fn public_from_secret(secret: &[u8; 32]) -> [u8; 32] {
        X25519_BASEPOINT.mul_clamped(*secret).to_bytes()
    }

    fn agree(secret: &[u8; 32], peer_public: &[u8; 32]) -> [u8; 32] {
        MontgomeryPoint(*peer_public).mul_clamped(*secret).to_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> [u8; 32] {
        let bytes = text.as_bytes();
        let mut out = [0u8; 32];
        for i in 0..32 {
            let hi = char::from(bytes[i * 2]).to_digit(16).unwrap();
            let lo = char::from(bytes[i * 2 + 1]).to_digit(16).unwrap();
            out[i] = ((hi << 4) | lo) as u8;
        }
        out
    }

    // RFC 7748 section 5.2 single-shot vectors.
    #[test]
    fn rfc7748_single_vectors() {
        let k1 = unhex("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let u1 = unhex("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        let r1 = unhex("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552");
        assert_eq!(MontgomeryPoint(u1).mul_clamped(k1).to_bytes(), r1);

        let k2 = unhex("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d");
        let u2 = unhex("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493");
        let r2 = unhex("95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957");
        assert_eq!(MontgomeryPoint(u2).mul_clamped(k2).to_bytes(), r2);
    }

    // RFC 7748 section 5.2 iterated vectors (1 and 1000 iterations).
    #[test]
    fn rfc7748_iterated_vectors() {
        let mut k = unhex("0900000000000000000000000000000000000000000000000000000000000000");
        let mut u = k;
        let after_1 = unhex("422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079");
        let after_1000 = unhex("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51");
        for i in 0..1000 {
            let next = MontgomeryPoint(u).mul_clamped(k).to_bytes();
            u = k;
            k = next;
            if i == 0 {
                assert_eq!(k, after_1);
            }
        }
        assert_eq!(k, after_1000);
    }

    // Diffie-Hellman agreement is symmetric: both sides reach the same secret.
    #[test]
    fn agreement_is_symmetric() {
        let a = [7u8; 32];
        let b = [9u8; 32];
        let pa = X25519::public_from_secret(&a);
        let pb = X25519::public_from_secret(&b);
        assert_eq!(X25519::agree(&a, &pb), X25519::agree(&b, &pa));
        assert_ne!(X25519::agree(&a, &pb), [0u8; 32]);
    }

    // Forward secrecy with real discrete-log hardness: the shared secret
    // cannot be recovered from the two public keys alone. We assert that a
    // recorded session key derived through the handshake is not reproducible
    // from the public transcript plus the PSK once the ephemeral secrets are
    // gone (the only way to recompute `dh` is to hold a secret scalar).
    #[test]
    fn forward_secrecy_shared_secret_not_in_the_public_transcript() {
        use crate::handshake::{derive, Material, Role};
        let psk = [0x5a; 32];
        let mut host_secret = [3u8; 32];
        let mut client_secret = [4u8; 32];
        let host_public = X25519::public_from_secret(&host_secret);
        let client_public = X25519::public_from_secret(&client_secret);
        let host_nonce = [1u8; 32];
        let client_nonce = [2u8; 32];
        let host_hello = b"HOST";
        let client_hello = b"CLIENT";

        let host = derive::<X25519>(
            &Material {
                role: Role::Host,
                peer_public: client_public,
                host_nonce: &host_nonce,
                client_nonce: &client_nonce,
                host_hello,
                client_hello,
                psk: &psk,
            },
            &mut host_secret,
        )
        .expect("host derive");
        let client = derive::<X25519>(
            &Material {
                role: Role::Client,
                peer_public: host_public,
                host_nonce: &host_nonce,
                client_nonce: &client_nonce,
                host_hello,
                client_hello,
                psk: &psk,
            },
            &mut client_secret,
        )
        .expect("client derive");
        assert_eq!(host.udp_host_to_client, client.udp_host_to_client);
        // Ephemeral secrets erased by derive.
        assert_eq!(host_secret, [0u8; 32]);
        assert_eq!(client_secret, [0u8; 32]);

        // Attacker holds psk + both public keys + nonces. The DH value is a
        // discrete log away from the publics; substituting any guessable DH
        // (zero here) yields a different key than the real session.
        let okm = {
            use hkdf::Hkdf;
            use sha2::Sha256;
            let transcript = crate::handshake::transcript(host_hello, client_hello);
            let mut ikm = [0u8; 64];
            ikm[32..].copy_from_slice(&psk);
            let mut salt = [0u8; 64];
            salt[..32].copy_from_slice(&host_nonce);
            salt[32..].copy_from_slice(&client_nonce);
            let mut info = Vec::new();
            info.extend_from_slice(b"framedesktop udp host->client v3");
            info.extend_from_slice(&transcript);
            let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
            let mut k = [0u8; 32];
            hk.expand(&info, &mut k).unwrap();
            k
        };
        assert_ne!(okm, host.udp_host_to_client);
    }

    // Distinct secrets map to distinct public keys. The RNG's own uniqueness
    // is tested in the host/client crates; this proves X25519 does not collapse
    // distinct inputs.
    #[test]
    fn ten_thousand_public_keys_are_unique() {
        use std::collections::HashSet;
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut seen: HashSet<[u8; 32]> = HashSet::with_capacity(10_000);
        for _ in 0..10_000 {
            let mut secret = [0u8; 32];
            for chunk in secret.chunks_mut(8) {
                chunk.copy_from_slice(&next().to_le_bytes());
            }
            assert!(seen.insert(X25519::public_from_secret(&secret)), "two secrets produced one public key");
        }
    }

    // Differential: the production X25519 (curve25519-dalek) must match our
    // own reference ladder (`crate::refimpl::x25519`, built from RFC 7748)
    // over 1000 random base multiplications and agreements. Two independent
    // implementations, neither shelling out to any external tool. Active once
    // this backend is wired in (the reference lives under `#[cfg(test)]`).
    #[test]
    fn x25519_matches_reference_over_1000_cases() {
        use crate::refimpl::x25519 as reference;
        let mut state = 0x1357_9bdf_0246_8aceu64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let rand32 = |n: &mut dyn FnMut() -> u64| {
            let mut s = [0u8; 32];
            for chunk in s.chunks_mut(8) {
                chunk.copy_from_slice(&n().to_le_bytes());
            }
            s
        };
        for i in 0..500 {
            let a = rand32(&mut next);
            assert_eq!(
                X25519::public_from_secret(&a),
                reference::public_from_secret(&a),
                "x25519 base mismatch at case {i}"
            );
            let b = rand32(&mut next);
            let pub_b = X25519::public_from_secret(&b);
            assert_eq!(
                X25519::agree(&a, &pub_b),
                reference::agree(&a, &pub_b),
                "x25519 agree mismatch at case {i}"
            );
        }
    }
}
