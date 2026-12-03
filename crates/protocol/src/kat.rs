//! Known-answer tests proving the composed primitives are the standard ones:
//! RFC 5869 (HKDF-SHA256), RFC 4231 (HMAC-SHA256), RFC 8439 (ChaCha20-Poly1305).
//! Test-only module; it adds no code to the shipped library.

#![cfg(test)]

fn unhex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = char::from(bytes[i]).to_digit(16).unwrap();
        let lo = char::from(bytes[i + 1]).to_digit(16).unwrap();
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    out
}

#[test]
fn rfc5869_hkdf_sha256_case_1() {
    use hkdf::Hkdf;
    use sha2::Sha256;
    let ikm = unhex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b");
    let salt = unhex("000102030405060708090a0b0c");
    let info = unhex("f0f1f2f3f4f5f6f7f8f9");
    let expected = unhex(
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865",
    );
    let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    let mut okm = vec![0u8; 42];
    hk.expand(&info, &mut okm).unwrap();
    assert_eq!(okm, expected);
}

#[test]
fn rfc5869_hkdf_sha256_case_2_long() {
    use hkdf::Hkdf;
    use sha2::Sha256;
    let ikm: Vec<u8> = (0u8..=0x4f).collect();
    let salt: Vec<u8> = (0x60u8..=0xaf).collect();
    let info: Vec<u8> = (0xb0u8..=0xff).collect();
    let expected = unhex(
        "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71cc30c58179ec3e87c14c01d5c1f3434f1d87",
    );
    let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    let mut okm = vec![0u8; 82];
    hk.expand(&info, &mut okm).unwrap();
    assert_eq!(okm, expected);
}

#[test]
fn rfc4231_hmac_sha256_case_1() {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let key = unhex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b");
    let expected = unhex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&key).unwrap();
    mac.update(b"Hi There");
    assert_eq!(mac.finalize().into_bytes().as_slice(), expected.as_slice());
}

#[test]
fn rfc4231_hmac_sha256_case_2() {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let expected = unhex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(b"Jefe").unwrap();
    mac.update(b"what do ya want for nothing?");
    assert_eq!(mac.finalize().into_bytes().as_slice(), expected.as_slice());
}

#[test]
fn rfc8439_chacha20poly1305_aead() {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
    let key = unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
    let nonce = unhex("070000004041424344454647");
    let aad = unhex("50515253c0c1c2c3c4c5c6c7");
    let plaintext = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let expected = unhex(
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd0600691",
    );
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
    let out = cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: plaintext, aad: &aad })
        .unwrap();
    assert_eq!(out, expected);
    // And it round-trips.
    let back = cipher
        .decrypt(Nonce::from_slice(&nonce), Payload { msg: &out, aad: &aad })
        .unwrap();
    assert_eq!(back, plaintext);
}
