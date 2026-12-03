//! Reference X25519 from RFC 7748, for differential testing only. Field
//! arithmetic is a naive schoolbook big-integer modulo 2^255 - 19 using
//! 64-bit limbs, written for clarity. Test-only: never compiled into a
//! shipped binary, and deliberately not constant-time (the conditional swap
//! and the modular reduction both branch on secret data here).

#![allow(dead_code)]

// Field elements are canonical values in [0, p) as four little-endian u64 limbs.
// Shared with `refimpl::edwards`, which reuses this field math for SPAKE2.
pub(crate) type Fe = [u64; 4];

pub(crate) const P: Fe = [0xffffffffffffffed, 0xffffffffffffffff, 0xffffffffffffffff, 0x7fffffffffffffff];
// p - 2, the exponent for the Fermat inverse.
const P_MINUS_2: Fe = [0xffffffffffffffeb, 0xffffffffffffffff, 0xffffffffffffffff, 0x7fffffffffffffff];
pub(crate) const ONE: Fe = [1, 0, 0, 0];
pub(crate) const ZERO: Fe = [0, 0, 0, 0];
const A24: Fe = [121665, 0, 0, 0];

fn add4(a: &Fe, b: &Fe) -> (Fe, u64) {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    for i in 0..4 {
        let s = a[i] as u128 + b[i] as u128 + carry;
        out[i] = s as u64;
        carry = s >> 64;
    }
    (out, carry as u64)
}

fn sub4(a: &Fe, b: &Fe) -> (Fe, u64) {
    let mut out = [0u64; 4];
    let mut borrow = 0i128;
    for i in 0..4 {
        let d = a[i] as i128 - b[i] as i128 - borrow;
        if d < 0 {
            out[i] = (d + (1i128 << 64)) as u64;
            borrow = 1;
        } else {
            out[i] = d as u64;
            borrow = 0;
        }
    }
    (out, borrow as u64)
}

fn ge_p(a: &Fe) -> bool {
    for i in (0..4).rev() {
        if a[i] != P[i] {
            return a[i] > P[i];
        }
    }
    true
}

fn cond_sub_p(a: Fe) -> Fe {
    if ge_p(&a) {
        sub4(&a, &P).0
    } else {
        a
    }
}

fn mul4(a: &Fe, b: &Fe) -> [u64; 8] {
    let mut out = [0u64; 8];
    for i in 0..4 {
        let mut carry = 0u128;
        for j in 0..4 {
            let t = out[i + j] as u128 + (a[i] as u128) * (b[j] as u128) + carry;
            out[i + j] = t as u64;
            carry = t >> 64;
        }
        let mut k = i + 4;
        while carry != 0 && k < 8 {
            let t = out[k] as u128 + carry;
            out[k] = t as u64;
            carry = t >> 64;
            k += 1;
        }
    }
    out
}

/// Folds a value held as five limbs down to a canonical field element using
/// 2^256 == 38 (mod p).
fn fold_high(mut r: [u64; 5]) -> Fe {
    while r[4] != 0 {
        let extra = r[4].wrapping_mul(38);
        r[4] = 0;
        let mut carry = extra as u128;
        for i in 0..4 {
            let s = r[i] as u128 + carry;
            r[i] = s as u64;
            carry = s >> 64;
        }
        r[4] = carry as u64;
    }
    let out = [r[0], r[1], r[2], r[3]];
    cond_sub_p(cond_sub_p(out))
}

fn reduce8(t: &[u64; 8]) -> Fe {
    // 38 * high, where high = t[4..8].
    let mut prod = [0u64; 5];
    let mut carry = 0u128;
    for i in 0..4 {
        let v = (t[4 + i] as u128) * 38 + carry;
        prod[i] = v as u64;
        carry = v >> 64;
    }
    prod[4] = carry as u64;
    // Add the low half t[0..4].
    let mut carry2 = 0u128;
    for i in 0..4 {
        let s = prod[i] as u128 + t[i] as u128 + carry2;
        prod[i] = s as u64;
        carry2 = s >> 64;
    }
    prod[4] = prod[4].wrapping_add(carry2 as u64);
    fold_high(prod)
}

pub(crate) fn fadd(a: &Fe, b: &Fe) -> Fe {
    let (s, carry) = add4(a, b);
    fold_high([s[0], s[1], s[2], s[3], carry])
}

pub(crate) fn fsub(a: &Fe, b: &Fe) -> Fe {
    let pb = sub4(&P, b).0; // p - b, with b < p
    fadd(a, &pb)
}

pub(crate) fn fmul(a: &Fe, b: &Fe) -> Fe {
    reduce8(&mul4(a, b))
}

pub(crate) fn fsqr(a: &Fe) -> Fe {
    fmul(a, a)
}

pub(crate) fn fpow(base: &Fe, exp: &Fe) -> Fe {
    let mut result = ONE;
    for i in (0..256).rev() {
        result = fsqr(&result);
        if (exp[i / 64] >> (i % 64)) & 1 == 1 {
            result = fmul(&result, base);
        }
    }
    result
}

pub(crate) fn finv(a: &Fe) -> Fe {
    fpow(a, &P_MINUS_2)
}

pub(crate) fn fe_from_bytes(bytes: &[u8; 32]) -> Fe {
    let mut out = [0u64; 4];
    for i in 0..4 {
        out[i] = u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().unwrap());
    }
    cond_sub_p(cond_sub_p(out))
}

pub(crate) fn fe_to_bytes(a: &Fe) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[8 * i..8 * i + 8].copy_from_slice(&a[i].to_le_bytes());
    }
    out
}

fn cswap(swap: u8, a: &mut Fe, b: &mut Fe) {
    if swap == 1 {
        core::mem::swap(a, b);
    }
}

fn decode_scalar(scalar: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    k
}

fn decode_u(u: &[u8; 32]) -> Fe {
    let mut bytes = *u;
    bytes[31] &= 0x7f; // clear the unused most-significant bit
    fe_from_bytes(&bytes)
}

pub fn x25519(scalar: &[u8; 32], u_in: &[u8; 32]) -> [u8; 32] {
    let k = decode_scalar(scalar);
    let x1 = decode_u(u_in);

    let mut x2 = ONE;
    let mut z2 = ZERO;
    let mut x3 = x1;
    let mut z3 = ONE;
    let mut swap = 0u8;

    for t in (0..255).rev() {
        let kt = (k[t / 8] >> (t % 8)) & 1;
        swap ^= kt;
        cswap(swap, &mut x2, &mut x3);
        cswap(swap, &mut z2, &mut z3);
        swap = kt;

        let a = fadd(&x2, &z2);
        let aa = fsqr(&a);
        let b = fsub(&x2, &z2);
        let bb = fsqr(&b);
        let e = fsub(&aa, &bb);
        let c = fadd(&x3, &z3);
        let d = fsub(&x3, &z3);
        let da = fmul(&d, &a);
        let cb = fmul(&c, &b);
        x3 = fsqr(&fadd(&da, &cb));
        z3 = fmul(&x1, &fsqr(&fsub(&da, &cb)));
        x2 = fmul(&aa, &bb);
        z2 = fmul(&e, &fadd(&aa, &fmul(&A24, &e)));
    }

    cswap(swap, &mut x2, &mut x3);
    cswap(swap, &mut z2, &mut z3);

    let result = fmul(&x2, &finv(&z2));
    fe_to_bytes(&result)
}

/// Clamped basepoint multiplication: the X25519 public key for a secret.
pub fn public_from_secret(secret: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(secret, &base)
}

/// Clamped multiplication of the peer's point: the shared secret.
pub fn agree(secret: &[u8; 32], peer_public: &[u8; 32]) -> [u8; 32] {
    x25519(secret, peer_public)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    // RFC 7748 section 5.2 single-shot vectors.
    #[test]
    fn rfc7748_single_vectors() {
        let k1 = unhex("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let u1 = unhex("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        let r1 = unhex("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552");
        assert_eq!(x25519(&k1, &u1), r1);

        let k2 = unhex("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d");
        let u2 = unhex("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493");
        let r2 = unhex("95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957");
        assert_eq!(x25519(&k2, &u2), r2);
    }

    // RFC 7748 section 5.2 iterated vectors (1 and 1000 iterations).
    #[test]
    fn rfc7748_iterated_vectors() {
        let mut k = unhex("0900000000000000000000000000000000000000000000000000000000000000");
        let mut u = k;
        let after_1 = unhex("422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079");
        let after_1000 = unhex("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51");
        for i in 0..1000 {
            let next = x25519(&k, &u);
            u = k;
            k = next;
            if i == 0 {
                assert_eq!(k, after_1);
            }
        }
        assert_eq!(k, after_1000);
    }

    // Diffie-Hellman agreement is symmetric.
    #[test]
    fn agreement_is_symmetric() {
        let a = [7u8; 32];
        let b = [9u8; 32];
        let pa = public_from_secret(&a);
        let pb = public_from_secret(&b);
        assert_eq!(agree(&a, &pb), agree(&b, &pa));
        assert_ne!(agree(&a, &pb), [0u8; 32]);
    }
}
