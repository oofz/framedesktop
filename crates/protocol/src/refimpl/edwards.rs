//! Reference edwards25519 group operations for differential testing only.
//!
//! Affine twisted-Edwards coordinates (a = -1, d = -121665/121666) over the
//! field 2^255-19, reusing the schoolbook field math in `super::x25519`. Point
//! addition uses the complete twisted-Edwards formula (d is a non-square, so it
//! never hits an exceptional case), and scalar multiplication is plain
//! most-significant-bit-first double-and-add. Decompression follows RFC 8032
//! Section 5.1.3.
//!
//! Test-only: never compiled into a shipped binary, deliberately not
//! constant-time, and written for clarity so it can independently reproduce the
//! production SPAKE2 group math.

#![allow(dead_code)]

use super::x25519::{fadd, fe_from_bytes, fe_to_bytes, finv, fmul, fpow, fsqr, fsub, Fe, ONE, ZERO};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Point {
    pub x: Fe,
    pub y: Fe,
}

fn fe_small(v: u64) -> Fe {
    [v, 0, 0, 0]
}

fn fneg(a: &Fe) -> Fe {
    fsub(&ZERO, a)
}

// (p - 5) / 8 = 2^252 - 3, the exponent for the candidate square root.
const P_MINUS_5_DIV_8: Fe =
    [0xfffffffffffffffd, 0xffffffffffffffff, 0xffffffffffffffff, 0x0fffffffffffffff];
// (p - 1) / 4 = 2^253 - 5, the exponent for sqrt(-1) = 2^((p-1)/4).
const P_MINUS_1_DIV_4: Fe =
    [0xfffffffffffffffb, 0xffffffffffffffff, 0xffffffffffffffff, 0x1fffffffffffffff];

fn d() -> Fe {
    fmul(&fneg(&fe_small(121665)), &finv(&fe_small(121666)))
}

fn sqrt_m1() -> Fe {
    fpow(&fe_small(2), &P_MINUS_1_DIV_4)
}

pub fn identity() -> Point {
    Point { x: ZERO, y: ONE }
}

/// The edwards25519 base point B, from its standard compressed encoding.
pub fn basepoint() -> Point {
    let mut encoded = [0x66u8; 32];
    encoded[0] = 0x58;
    decompress(&encoded).expect("base point decompresses")
}

/// RFC 8032 Section 5.1.3 point decompression. Returns `None` if the bytes do
/// not encode a curve point.
pub fn decompress(bytes: &[u8; 32]) -> Option<Point> {
    let sign = (bytes[31] >> 7) & 1;
    let mut trimmed = *bytes;
    trimmed[31] &= 0x7f;
    let y = fe_from_bytes(&trimmed);

    let yy = fsqr(&y);
    let u = fsub(&yy, &ONE); // y^2 - 1
    let v = fadd(&fmul(&d(), &yy), &ONE); // d*y^2 + 1

    let v3 = fmul(&fsqr(&v), &v);
    let v7 = fmul(&fsqr(&v3), &v);
    let candidate = fpow(&fmul(&u, &v7), &P_MINUS_5_DIV_8);
    let mut x = fmul(&fmul(&u, &v3), &candidate);

    let vxx = fmul(&v, &fsqr(&x));
    if vxx != u {
        if vxx == fneg(&u) {
            x = fmul(&x, &sqrt_m1());
        } else {
            return None; // not a square: not a valid point
        }
    }

    if x == ZERO && sign == 1 {
        return None; // non-canonical encoding of the identity's x
    }
    if (x[0] & 1) as u8 != sign {
        x = fneg(&x);
    }
    Some(Point { x, y })
}

pub fn compress(p: &Point) -> [u8; 32] {
    let mut out = fe_to_bytes(&p.y);
    out[31] |= ((p.x[0] & 1) as u8) << 7;
    out
}

/// Complete twisted-Edwards addition (a = -1).
pub fn add(p1: &Point, p2: &Point) -> Point {
    let a = fmul(&p1.x, &p2.y);
    let b = fmul(&p1.y, &p2.x);
    let c = fmul(&p1.x, &p2.x); // x1*x2
    let e = fmul(&p1.y, &p2.y); // y1*y2
    let dcd = fmul(&d(), &fmul(&c, &e)); // d*x1*x2*y1*y2
    let num_x = fadd(&a, &b);
    let den_x = fadd(&ONE, &dcd);
    let num_y = fadd(&e, &c);
    let den_y = fsub(&ONE, &dcd);
    Point {
        x: fmul(&num_x, &finv(&den_x)),
        y: fmul(&num_y, &finv(&den_y)),
    }
}

pub fn double(p: &Point) -> Point {
    add(p, p)
}

pub fn neg(p: &Point) -> Point {
    Point { x: fneg(&p.x), y: p.y }
}

/// Multiply `p` by a 32-byte little-endian scalar, most-significant bit first.
pub fn scalar_mul(scalar: &[u8; 32], p: &Point) -> Point {
    let mut acc = identity();
    for bit in (0..256).rev() {
        acc = double(&acc);
        if (scalar[bit / 8] >> (bit % 8)) & 1 == 1 {
            acc = add(&acc, p);
        }
    }
    acc
}

pub fn mul_by_cofactor(p: &Point) -> Point {
    double(&double(&double(p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basepoint_roundtrips_and_is_on_curve() {
        let b = basepoint();
        let mut encoded = [0x66u8; 32];
        encoded[0] = 0x58;
        assert_eq!(compress(&b), encoded);
        // B has prime order, so 0*B is the identity and B + identity == B.
        assert_eq!(add(&b, &identity()), b);
    }

    #[test]
    fn scalar_mul_matches_repeated_addition() {
        let b = basepoint();
        let mut five = [0u8; 32];
        five[0] = 5;
        let by_mul = scalar_mul(&five, &b);
        let mut by_add = b;
        for _ in 0..4 {
            by_add = add(&by_add, &b);
        }
        assert_eq!(by_mul, by_add);
    }
}
