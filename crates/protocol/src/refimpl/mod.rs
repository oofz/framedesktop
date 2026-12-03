//! Independent reference implementations of the cryptographic primitives the
//! session handshake composes, written from the RFC / FIPS pseudocode. They
//! exist only to cross-check the production crates in differential tests
//! (`crate::diff`): two independent implementations, one of them ours and
//! auditable, must agree bit for bit.
//!
//! Test-only: this whole module is gated behind `#[cfg(test)]` in `lib.rs`, so
//! none of it is compiled into the shipped host or client binaries. Because it
//! never runs in production, it favours readability over speed and is NOT
//! constant-time.

pub mod chacha20;
pub mod edwards;
pub mod hkdf;
pub mod hmac;
pub mod poly1305;
pub mod sha256;
pub mod sha512;
pub mod spake2;
pub mod x25519;

/// ChaCha20-Poly1305 AEAD seal per RFC 8439 section 2.8, returning
/// ciphertext followed by the 16-byte tag (the layout the `chacha20poly1305`
/// crate produces).
pub fn chacha20poly1305_seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let block0 = chacha20::block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block0[..32]);

    let ciphertext = chacha20::encrypt(key, 1, nonce, plaintext);

    let mut mac_data = Vec::new();
    mac_data.extend_from_slice(aad);
    pad16(&mut mac_data);
    mac_data.extend_from_slice(&ciphertext);
    pad16(&mut mac_data);
    mac_data.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_data.extend_from_slice(&(ciphertext.len() as u64).to_le_bytes());

    let tag = poly1305::mac(&mac_data, &otk);
    let mut out = ciphertext;
    out.extend_from_slice(&tag);
    out
}

fn pad16(buf: &mut Vec<u8>) {
    while buf.len() % 16 != 0 {
        buf.push(0);
    }
}

/// Session-key material derived with the reference primitives only, mirroring
/// `crate::handshake::derive`'s schedule. The info labels are restated here
/// independently so a typo in the production labels is caught. The 160-byte
/// output is `udp_host_to_client || udp_client_to_host || tcp_host_to_client ||
/// tcp_client_to_host || confirm_key`.
#[allow(clippy::too_many_arguments)]
pub fn handshake_okm(
    local_secret: &[u8; 32],
    peer_public: &[u8; 32],
    host_nonce: &[u8; 32],
    client_nonce: &[u8; 32],
    host_hello: &[u8],
    client_hello: &[u8],
    psk: &[u8; 32],
) -> [u8; 160] {
    // Independent restatement of the production info labels (handshake.rs).
    const LABELS: [&[u8]; 5] = [
        b"framedesktop udp host->client v3",
        b"framedesktop udp client->host v3",
        b"framedesktop tcp host->client v3",
        b"framedesktop tcp client->host v3",
        b"framedesktop confirm key v3",
    ];
    let dh = x25519::agree(local_secret, peer_public);

    let mut transcript_input = Vec::new();
    transcript_input.extend_from_slice(crate::handshake::LABEL);
    transcript_input.extend_from_slice(&(host_hello.len() as u32).to_le_bytes());
    transcript_input.extend_from_slice(host_hello);
    transcript_input.extend_from_slice(&(client_hello.len() as u32).to_le_bytes());
    transcript_input.extend_from_slice(client_hello);
    let transcript = sha256::sha256(&transcript_input);

    let mut ikm = [0u8; 64];
    ikm[..32].copy_from_slice(&dh);
    ikm[32..].copy_from_slice(psk);

    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(host_nonce);
    salt[32..].copy_from_slice(client_nonce);

    let mut out = [0u8; 160];
    for (i, label) in LABELS.iter().enumerate() {
        let mut info = Vec::new();
        info.extend_from_slice(label);
        info.extend_from_slice(&transcript);
        let key = hkdf::hkdf_sha256(&salt, &ikm, &info, 32);
        out[i * 32..(i + 1) * 32].copy_from_slice(&key);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len() / 2).map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    // RFC 8439 section 2.8.2 AEAD construction test vector.
    #[test]
    fn rfc8439_aead_seal() {
        let key: [u8; 32] = unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
            .try_into()
            .unwrap();
        let nonce: [u8; 12] = unhex("070000004041424344454647").try_into().unwrap();
        let aad = unhex("50515253c0c1c2c3c4c5c6c7");
        let plaintext = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let out = chacha20poly1305_seal(&key, &nonce, &aad, plaintext);
        let expected = unhex(
            "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd0600691",
        );
        assert_eq!(out, expected);
    }
}
