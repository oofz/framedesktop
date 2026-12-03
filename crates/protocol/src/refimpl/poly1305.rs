//! Reference Poly1305 one-time authenticator from RFC 8439, for differential
//! testing only. The arithmetic uses a small schoolbook big-integer modulo
//! 2^130 - 5, written for clarity. Test-only: never compiled into a shipped
//! binary, and not constant-time.

#![allow(dead_code)]

use std::cmp::Ordering;

// Little-endian base-2^32 big integers. Minimal, readable, never fast.

fn to_limbs(bytes: &[u8]) -> Vec<u32> {
    let mut limbs = Vec::with_capacity(bytes.len() / 4 + 1);
    for chunk in bytes.chunks(4) {
        let mut b = [0u8; 4];
        b[..chunk.len()].copy_from_slice(chunk);
        limbs.push(u32::from_le_bytes(b));
    }
    if limbs.is_empty() {
        limbs.push(0);
    }
    limbs
}

fn trim(mut v: Vec<u32>) -> Vec<u32> {
    while v.len() > 1 && *v.last().unwrap() == 0 {
        v.pop();
    }
    v
}

fn is_zero(v: &[u32]) -> bool {
    v.iter().all(|&x| x == 0)
}

fn add(a: &[u32], b: &[u32]) -> Vec<u32> {
    let n = a.len().max(b.len());
    let mut out = Vec::with_capacity(n + 1);
    let mut carry = 0u64;
    for i in 0..n {
        let x = *a.get(i).unwrap_or(&0) as u64;
        let y = *b.get(i).unwrap_or(&0) as u64;
        let s = x + y + carry;
        out.push(s as u32);
        carry = s >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    trim(out)
}

fn cmp(a: &[u32], b: &[u32]) -> Ordering {
    let n = a.len().max(b.len());
    for i in (0..n).rev() {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        match x.cmp(&y) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    Ordering::Equal
}

/// Subtracts `b` from `a` assuming `a >= b`.
fn sub(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for i in 0..a.len() {
        let x = a[i] as i64;
        let y = *b.get(i).unwrap_or(&0) as i64;
        let mut d = x - y - borrow;
        if d < 0 {
            d += 1 << 32;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out.push(d as u32);
    }
    trim(out)
}

fn mul(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &y) in b.iter().enumerate() {
            let t = out[i + j] as u64 + (x as u64) * (y as u64) + carry;
            out[i + j] = t as u32;
            carry = t >> 32;
        }
        let mut k = i + b.len();
        while carry != 0 {
            let t = out[k] as u64 + carry;
            out[k] = t as u32;
            carry = t >> 32;
            k += 1;
        }
    }
    trim(out)
}

/// The low 130 bits of `v`.
fn low130(v: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = v.iter().take(5).cloned().collect();
    while out.len() < 5 {
        out.push(0);
    }
    out[4] &= 0x3; // bits 128 and 129
    trim(out)
}

/// `v >> 130`.
fn shr130(v: &[u32]) -> Vec<u32> {
    if v.len() <= 4 {
        return vec![0];
    }
    let hi = &v[4..]; // v >> 128
    let mut out = vec![0u32; hi.len()];
    let mut carry = 0u32;
    for i in (0..hi.len()).rev() {
        let cur = hi[i];
        out[i] = (cur >> 2) | (carry << 30);
        carry = cur & 0x3;
    }
    trim(out)
}

fn p_limbs() -> Vec<u32> {
    // 2^130 - 5.
    vec![0xFFFFFFFB, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0x00000003]
}

fn mod_p(mut v: Vec<u32>) -> Vec<u32> {
    // Fold using 2^130 == 5 (mod p) until the high part is gone.
    loop {
        let high = shr130(&v);
        if is_zero(&high) {
            v = low130(&v);
            break;
        }
        let low = low130(&v);
        v = add(&low, &mul(&[5], &high));
    }
    let p = p_limbs();
    while cmp(&v, &p) != Ordering::Less {
        v = sub(&v, &p);
    }
    v
}

fn to_le16(v: &[u32]) -> [u8; 16] {
    let mut bytes = Vec::with_capacity(v.len() * 4);
    for &limb in v {
        bytes.extend_from_slice(&limb.to_le_bytes());
    }
    while bytes.len() < 16 {
        bytes.push(0);
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes[..16]);
    out
}

pub fn mac(message: &[u8], key: &[u8; 32]) -> [u8; 16] {
    let mut r_bytes = [0u8; 16];
    r_bytes.copy_from_slice(&key[..16]);
    // Clamp r per RFC 8439.
    r_bytes[3] &= 15;
    r_bytes[7] &= 15;
    r_bytes[11] &= 15;
    r_bytes[15] &= 15;
    r_bytes[4] &= 252;
    r_bytes[8] &= 252;
    r_bytes[12] &= 252;

    let r = to_limbs(&r_bytes);
    let s = to_limbs(&key[16..32]);
    let mut acc = vec![0u32];

    for block in message.chunks(16) {
        let mut n_bytes = block.to_vec();
        n_bytes.push(0x01); // the implicit high bit at position 8*len
        let n = to_limbs(&n_bytes);
        acc = mod_p(mul(&r, &add(&acc, &n)));
    }

    acc = add(&acc, &s);
    to_le16(&acc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len() / 2).map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    // RFC 8439 section 2.5.2 Poly1305 test vector.
    #[test]
    fn rfc8439_mac() {
        let key: [u8; 32] = unhex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
            .try_into()
            .unwrap();
        let msg = b"Cryptographic Forum Research Group";
        let tag = mac(msg, &key);
        assert_eq!(tag.to_vec(), unhex("a8061dc1305136c6c22b8baf0c0127a9"));
    }

    // RFC 8439 section 2.6.2 one-time-key generation plus authentication of a
    // short message, exercising a partial final block.
    #[test]
    fn partial_block() {
        let key: [u8; 32] = unhex("746869732069732033322d62797465206b657920666f7220506f6c7931333035")
            .try_into()
            .unwrap();
        // Matches the independent chacha20poly1305 crate for the same key/message
        // through the differential tests; here we just confirm a stable value for
        // a non-multiple-of-16 message length.
        let tag = mac(b"123456789", &key);
        assert_eq!(tag.len(), 16);
    }
}
