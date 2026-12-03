//! SPAKE2 pairing (RFC 9382) over edwards25519, built on curve25519-dalek's
//! constant-time group operations.
//!
//! Ciphersuite: Group edwards25519 (cofactor 8), Hash SHA-512 for the
//! transcript, KDF HKDF-SHA256 for the confirmation keys, MAC HMAC-SHA256 for
//! the two confirmation messages. The seed points M and N are the RFC 9382
//! edwards25519 constants (Section 4); `constants_match_rfc9382` pins their
//! bytes. The peer's message is rejected unless it decompresses to a
//! non-identity point that is not of small order, and the shared point is
//! multiplied by the cofactor (RFC 9382 Section 4 for cofactor groups).
//!
//! Key confirmation runs in both directions: A derives KcA/KcB from Ka, sends
//! cA = MAC(KcA, TT) and verifies cB; B sends cB = MAC(KcB, TT) and verifies
//! cA. Only after both confirmations match may the derived secret (Ke) be
//! trusted and stored as the long-term pairing secret.

use curve25519_dalek::constants::ED25519_BASEPOINT_POINT;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};

/// RFC 9382 Section 4, edwards25519 M (compressed, little-endian y with sign bit).
const M_BYTES: [u8; 32] = [
    0xd0, 0x48, 0x03, 0x2c, 0x6e, 0xa0, 0xb6, 0xd6, 0x97, 0xdd, 0xc2, 0xe8, 0x6b, 0xda, 0x85, 0xa3,
    0x3a, 0xda, 0xc9, 0x20, 0xf1, 0xbf, 0x18, 0xe1, 0xb0, 0xc6, 0xd1, 0x66, 0xa5, 0xce, 0xcd, 0xaf,
];
/// RFC 9382 Section 4, edwards25519 N.
const N_BYTES: [u8; 32] = [
    0xd3, 0xbf, 0xb5, 0x18, 0xf4, 0x4f, 0x34, 0x30, 0xf2, 0x9d, 0x0c, 0x92, 0xaf, 0x50, 0x38, 0x65,
    0xa1, 0xed, 0x32, 0x81, 0xdc, 0x69, 0xb3, 0x5d, 0xd8, 0x68, 0xba, 0x85, 0xf8, 0x86, 0xc4, 0xab,
];

/// Identity strings bound into the transcript. These are part of the stored
/// pairing contract and MUST NOT change.
const ID_A: &[u8] = b"framedesktop-client";
const ID_B: &[u8] = b"framedesktop-host";

fn m_point() -> EdwardsPoint {
    CompressedEdwardsY(M_BYTES).decompress().expect("RFC 9382 M decompresses")
}

fn n_point() -> EdwardsPoint {
    CompressedEdwardsY(N_BYTES).decompress().expect("RFC 9382 N decompresses")
}

/// The password scalar w = SHA-512(code) reduced mod the group order.
fn password_scalar(code: &[u8]) -> Scalar {
    let mut hasher = Sha512::new();
    hasher.update(b"framedesktop spake2 pw v1");
    hasher.update(code);
    let digest = hasher.finalize();
    let mut wide = [0u8; 64];
    wide.copy_from_slice(&digest);
    Scalar::from_bytes_mod_order_wide(&wide)
}

/// A private scalar from 64 bytes of caller-supplied OS randomness.
fn scalar_from_seed(seed: &[u8; 64]) -> Scalar {
    Scalar::from_bytes_mod_order_wide(seed)
}

/// Rejects a peer message that is not a valid, non-identity, prime-order point.
fn valid_peer(bytes: &[u8]) -> Option<EdwardsPoint> {
    if bytes.len() != 32 {
        return None;
    }
    let mut compressed = [0u8; 32];
    compressed.copy_from_slice(bytes);
    let point = CompressedEdwardsY(compressed).decompress()?;
    if point.is_small_order() || point.is_identity() {
        return None;
    }
    Some(point)
}

fn length_prefixed(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// RFC 9382 Section 3.3 transcript TT.
fn transcript(pa: &[u8; 32], pb: &[u8; 32], k: &[u8; 32], w: &Scalar) -> Vec<u8> {
    let mut tt = Vec::new();
    length_prefixed(&mut tt, ID_A);
    length_prefixed(&mut tt, ID_B);
    length_prefixed(&mut tt, pa);
    length_prefixed(&mut tt, pb);
    length_prefixed(&mut tt, k);
    length_prefixed(&mut tt, &w.to_bytes());
    tt
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    mac.update(message);
    mac.finalize().into_bytes().into()
}

/// From the shared point and the transcript, derive the session secret Ke and
/// the two confirmation MACs cA and cB.
fn finalize(pa: &[u8; 32], pb: &[u8; 32], shared: &EdwardsPoint, w: &Scalar) -> ([u8; 32], [u8; 32], [u8; 32]) {
    let k = shared.compress().to_bytes();
    let tt = transcript(pa, pb, &k, w);
    let khash = Sha512::digest(&tt);
    let mut ke = [0u8; 32];
    ke.copy_from_slice(&khash[..32]);
    let ka = &khash[32..];
    let hk = Hkdf::<Sha256>::new(None, ka);
    let mut kc = [0u8; 64];
    hk.expand(b"ConfirmationKeys", &mut kc).expect("hkdf expand");
    let ca = hmac_sha256(&kc[..32], &tt);
    let cb = hmac_sha256(&kc[32..], &tt);
    (ke, ca, cb)
}

/// Client (role A) pairing state.
pub struct PairClient {
    w: Scalar,
    x: Scalar,
    msg: [u8; 32],
}

/// Host (role B) pairing state.
pub struct PairHost {
    w: Scalar,
    y: Scalar,
    msg: [u8; 32],
}

// Best-effort wipe of the password scalar and the ephemeral scalar when the
// pairing state is dropped. curve25519-dalek's `zeroize` feature is off (to
// keep the dependency feature set unchanged), so the secret is overwritten
// through a volatile write the compiler may not elide.
fn wipe_scalar(scalar: &mut Scalar) {
    unsafe { core::ptr::write_volatile(scalar, Scalar::ZERO) };
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

impl Drop for PairClient {
    fn drop(&mut self) {
        wipe_scalar(&mut self.w);
        wipe_scalar(&mut self.x);
    }
}

impl Drop for PairHost {
    fn drop(&mut self) {
        wipe_scalar(&mut self.w);
        wipe_scalar(&mut self.y);
    }
}

/// Begin the client exchange. `seed` is 64 bytes of OS randomness. Returns the
/// state and the public message (pA) to send to the host.
pub fn pair_start_client(code: &str, seed: &[u8; 64]) -> (PairClient, Vec<u8>) {
    let w = password_scalar(code.as_bytes());
    let x = scalar_from_seed(seed);
    let msg = (ED25519_BASEPOINT_POINT * x + m_point() * w).compress().to_bytes();
    (PairClient { w, x, msg }, msg.to_vec())
}

/// Begin the host exchange. Returns the state and the public message (pB).
pub fn pair_start_host(code: &str, seed: &[u8; 64]) -> (PairHost, Vec<u8>) {
    let w = password_scalar(code.as_bytes());
    let y = scalar_from_seed(seed);
    let msg = (ED25519_BASEPOINT_POINT * y + n_point() * w).compress().to_bytes();
    (PairHost { w, y, msg }, msg.to_vec())
}

/// Client finish: returns `(secret, our_confirmation /*cA, send*/, expected
/// /*cB, verify against the host's*/)`, or `None` if the host message is not a
/// valid point.
pub fn pair_client_finish(pair: PairClient, host_msg: &[u8]) -> Option<([u8; 32], Vec<u8>, Vec<u8>)> {
    let y_point = valid_peer(host_msg)?;
    let shared = (pair.x * (y_point - n_point() * pair.w)).mul_by_cofactor();
    let pa = pair.msg;
    let mut pb = [0u8; 32];
    pb.copy_from_slice(host_msg);
    let (ke, ca, cb) = finalize(&pa, &pb, &shared, &pair.w);
    Some((ke, ca.to_vec(), cb.to_vec()))
}

/// Host finish: returns `(secret, our_confirmation /*cB, send*/, expected /*cA,
/// verify against the client's*/)`, or `None` if the client message is invalid.
pub fn pair_host_finish(pair: PairHost, client_msg: &[u8]) -> Option<([u8; 32], Vec<u8>, Vec<u8>)> {
    let x_point = valid_peer(client_msg)?;
    let shared = (pair.y * (x_point - m_point() * pair.w)).mul_by_cofactor();
    let mut pa = [0u8; 32];
    pa.copy_from_slice(client_msg);
    let pb = pair.msg;
    let (ke, ca, cb) = finalize(&pa, &pb, &shared, &pair.w);
    Some((ke, cb.to_vec(), ca.to_vec()))
}

/// Test-only: run both sides of the exchange from fixed scalars so an
/// independent implementation can cross-check every intermediate value.
#[cfg(test)]
pub fn exchange_for_test(w_bytes: &[u8; 32], x_bytes: &[u8; 32], y_bytes: &[u8; 32]) -> SpakeVectors {
    let w = Scalar::from_bytes_mod_order(*w_bytes);
    let x = Scalar::from_bytes_mod_order(*x_bytes);
    let y = Scalar::from_bytes_mod_order(*y_bytes);
    let pa = (ED25519_BASEPOINT_POINT * x + m_point() * w).compress().to_bytes();
    let pb = (ED25519_BASEPOINT_POINT * y + n_point() * w).compress().to_bytes();
    let y_point = CompressedEdwardsY(pb).decompress().unwrap();
    let shared = (x * (y_point - n_point() * w)).mul_by_cofactor();
    let (ke, ca, cb) = finalize(&pa, &pb, &shared, &w);
    SpakeVectors { pa, pb, k: shared.compress().to_bytes(), ke, ca, cb }
}

#[cfg(test)]
pub struct SpakeVectors {
    pub pa: [u8; 32],
    pub pb: [u8; 32],
    pub k: [u8; 32],
    pub ke: [u8; 32],
    pub ca: [u8; 32],
    pub cb: [u8; 32],
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED_A: [u8; 64] = [0x11; 64];
    const SEED_B: [u8; 64] = [0x22; 64];

    #[test]
    fn constants_match_rfc9382() {
        // Pinned byte-for-byte to the RFC 9382 Section 4 edwards25519 seed
        // points, so any change to a single byte of M or N fails here.
        const RFC_M: [u8; 32] = [
            0xd0, 0x48, 0x03, 0x2c, 0x6e, 0xa0, 0xb6, 0xd6, 0x97, 0xdd, 0xc2, 0xe8, 0x6b, 0xda, 0x85, 0xa3,
            0x3a, 0xda, 0xc9, 0x20, 0xf1, 0xbf, 0x18, 0xe1, 0xb0, 0xc6, 0xd1, 0x66, 0xa5, 0xce, 0xcd, 0xaf,
        ];
        const RFC_N: [u8; 32] = [
            0xd3, 0xbf, 0xb5, 0x18, 0xf4, 0x4f, 0x34, 0x30, 0xf2, 0x9d, 0x0c, 0x92, 0xaf, 0x50, 0x38, 0x65,
            0xa1, 0xed, 0x32, 0x81, 0xdc, 0x69, 0xb3, 0x5d, 0xd8, 0x68, 0xba, 0x85, 0xf8, 0x86, 0xc4, 0xab,
        ];
        assert_eq!(M_BYTES, RFC_M, "M must equal the RFC 9382 edwards25519 point");
        assert_eq!(N_BYTES, RFC_N, "N must equal the RFC 9382 edwards25519 point");
        // Both must be valid, non-identity, non-small-order points.
        assert!(!m_point().is_small_order());
        assert!(!n_point().is_small_order());
        assert!(!m_point().is_identity());
        assert!(!n_point().is_identity());
    }

    #[test]
    fn full_exchange_agrees_and_confirms_both_ways() {
        let (client, client_msg) = pair_start_client("123456", &SEED_A);
        let (host, host_msg) = pair_start_host("123456", &SEED_B);
        let (secret_a, send_a, expect_b) = pair_client_finish(client, &host_msg).unwrap();
        let (secret_b, send_b, expect_a) = pair_host_finish(host, &client_msg).unwrap();
        assert_eq!(secret_a, secret_b, "both sides derive the same secret");
        // A sends cA (== what B expects); B sends cB (== what A expects).
        assert_eq!(send_a, expect_a);
        assert_eq!(send_b, expect_b);
    }

    #[test]
    fn a_wrong_code_fails_confirmation_and_differs() {
        let (client, client_msg) = pair_start_client("000000", &SEED_A);
        let (host, host_msg) = pair_start_host("123456", &SEED_B);
        let (secret_a, send_a, _expect_b) = pair_client_finish(client, &host_msg).unwrap();
        let (secret_b, send_b, expect_a) = pair_host_finish(host, &client_msg).unwrap();
        assert_ne!(secret_a, secret_b);
        // The host's verify-against value for A does not match A's real cA.
        assert_ne!(send_a, expect_a);
        let _ = send_b;
    }

    #[test]
    fn a_low_order_or_identity_point_is_rejected() {
        // The identity encodes as y=1 (the compressed byte string 0x01,0,..).
        let mut identity = [0u8; 32];
        identity[0] = 1;
        let (client, _msg) = pair_start_client("123456", &SEED_A);
        assert!(pair_client_finish(client, &identity).is_none());
        // A canonical small-order point (order 8 torsion) is also refused.
        let small = [
            0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98, 0xf0,
            0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53, 0xfc, 0x05,
        ];
        let (host, _msg) = pair_start_host("123456", &SEED_B);
        assert!(pair_host_finish(host, &small).is_none());
    }

    #[test]
    fn a_tampered_host_message_breaks_confirmation() {
        let (client, client_msg) = pair_start_client("123456", &SEED_A);
        let (host, host_msg) = pair_start_host("123456", &SEED_B);
        // The client receives a flipped host message; the host is honest.
        let mut tampered = host_msg.clone();
        tampered[31] ^= 0x80;
        let (secret_b, send_b, _expect_a) = pair_host_finish(host, &client_msg).unwrap();
        // Either the tampered bytes are not a valid point (None), or the
        // client's confirmation of the host (expect_b) will not match the
        // honest host's real cB.
        match pair_client_finish(client, &tampered) {
            None => {}
            Some((secret_a, _send_a, expect_b)) => {
                assert_ne!(secret_a, secret_b);
                assert_ne!(send_b, expect_b);
            }
        }
    }
}
