//! Platform-neutral half of the software AV1 path (`decode_dav1d`): the
//! self-test clip and what it must decode to, the OBU walk that checks a
//! unit before it reaches the library, I420 to NV12, and the throughput
//! figure the hello reports.

use std::time::Duration;

/// Four 640x360 frames from the PC's hardware AV1 encoder, each prefixed
/// with its length (u32 LE). Written by the host test `write_av1_selftest_clip`.
pub const SELF_TEST_CLIP: &[u8] = include_bytes!("av1soft/selftest.obu");
pub const SELF_TEST_W: u32 = 640;
pub const SELF_TEST_H: u32 = 360;
pub const SELF_TEST_FRAMES: usize = 4;
const CHECKER_ROWS: u32 = 64;
const CELL: u32 = 16;

/// Access units of the self-test clip.
pub fn clip_units(clip: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    let mut at = 0;
    while let Some(len) = clip.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) {
        let Some(unit) = clip.get(at + 4..at + 4 + len) else { break };
        units.push(unit);
        at += 4 + len;
    }
    units
}

/// OBU types in a low-overhead-format unit, or `None` when it does not parse
/// as one (every OBU needs its size field for that format).
pub fn obu_types(unit: &[u8]) -> Option<Vec<u8>> {
    let mut types = Vec::new();
    let mut at = 0;
    while at < unit.len() {
        let header = unit[at];
        if header & 0x80 != 0 || header & 0x02 == 0 {
            return None;
        }
        at += 1 + usize::from(header & 0x04 != 0);
        let (size, used) = leb128(unit.get(at..)?)?;
        at = at.checked_add(used)?.checked_add(size)?;
        if at > unit.len() {
            return None;
        }
        types.push((header >> 3) & 0x0f);
    }
    (!types.is_empty()).then_some(types)
}

fn leb128(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    for (index, byte) in bytes.iter().take(8).enumerate() {
        value |= usize::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

/// Luma the clip was encoded with in its checker band, or `None` below it.
pub fn expected_checker(x: u32, y: u32, frame: u32) -> Option<u8> {
    (y < CHECKER_ROWS).then(|| if (x / CELL + (y + CELL * frame) / CELL) % 2 == 0 { 200 } else { 48 })
}

/// Cell centres of the checker band whose decoded luma is off by more than
/// `tolerance`.
pub fn checker_misses(luma: &[u8], stride: usize, frame: u32, tolerance: u8) -> usize {
    let mut misses = 0;
    for cy in 0..CHECKER_ROWS / CELL {
        for cx in 0..SELF_TEST_W / CELL {
            let (x, y) = (cx * CELL + CELL / 2, cy * CELL + CELL / 2);
            let want = expected_checker(x, y, frame).unwrap_or(0);
            let got = luma.get(y as usize * stride + x as usize).copied().unwrap_or(0);
            if got.abs_diff(want) > tolerance {
                misses += 1;
            }
        }
    }
    misses
}

/// Planar 4:2:0 into the renderer's NV12: luma rows at `stride`, then
/// interleaved chroma rows. `width` and `height` are rounded down to even.
pub fn i420_to_nv12(
    width: u32,
    height: u32,
    y: &[u8],
    y_stride: usize,
    u: &[u8],
    v: &[u8],
    uv_stride: usize,
    out: &mut Vec<u8>,
) -> Option<(u32, u32, u32)> {
    let (w, h) = ((width & !1) as usize, (height & !1) as usize);
    if w == 0 || h == 0 || y_stride < w || uv_stride < w / 2 {
        return None;
    }
    if y.len() < y_stride * (h - 1) + w || u.len() < uv_stride * (h / 2 - 1) + w / 2 || v.len() < uv_stride * (h / 2 - 1) + w / 2 {
        return None;
    }
    out.clear();
    out.resize(w * h * 3 / 2, 0);
    let (luma, chroma) = out.split_at_mut(w * h);
    for row in 0..h {
        luma[row * w..row * w + w].copy_from_slice(&y[row * y_stride..row * y_stride + w]);
    }
    for row in 0..h / 2 {
        let (us, vs) = (&u[row * uv_stride..row * uv_stride + w / 2], &v[row * uv_stride..row * uv_stride + w / 2]);
        for (pair, (cb, cr)) in chroma[row * w..row * w + w].chunks_exact_mut(2).zip(us.iter().zip(vs)) {
            pair[0] = *cb;
            pair[1] = *cr;
        }
    }
    Some((w as u32, h as u32, w as u32))
}

/// Decoded megapixels a second, saturating at what the hello can carry.
pub fn megapixels_per_second(pixels: u64, elapsed: Duration) -> u16 {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return 0;
    }
    (pixels as f64 / seconds / 1e6).min(u16::MAX as f64) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBU_SEQUENCE_HEADER: u8 = 1;
    const OBU_TEMPORAL_DELIMITER: u8 = 2;
    const OBU_FRAME: u8 = 6;

    #[test]
    fn self_test_clip_is_four_low_overhead_av1_units() {
        let units = clip_units(SELF_TEST_CLIP);
        assert_eq!(units.len(), SELF_TEST_FRAMES);
        let first = obu_types(units[0]).expect("first unit parses");
        assert_eq!(first[0], OBU_TEMPORAL_DELIMITER);
        assert!(first.contains(&OBU_SEQUENCE_HEADER), "{first:?}");
        for unit in &units {
            let types = obu_types(unit).expect("unit parses");
            assert!(types.iter().any(|t| *t == OBU_FRAME || *t == 3), "{types:?}");
        }
        assert_eq!(obu_types(&[0x12, 0x05, 0x00]), None, "size runs past the end");
        assert_eq!(obu_types(&[0x10, 0x00]), None, "no size field");
    }

    #[test]
    fn checker_matches_the_host_generator() {
        assert_eq!(expected_checker(0, 0, 0), Some(200));
        assert_eq!(expected_checker(16, 0, 0), Some(48));
        assert_eq!(expected_checker(0, 0, 1), Some(48), "one cell of scroll flips the parity");
        assert_eq!(expected_checker(0, 64, 0), None);
        let mut luma = vec![0u8; (SELF_TEST_W * 64) as usize];
        for y in 0..64 {
            for x in 0..SELF_TEST_W {
                luma[(y * SELF_TEST_W + x) as usize] = expected_checker(x, y, 2).unwrap();
            }
        }
        assert_eq!(checker_misses(&luma, SELF_TEST_W as usize, 2, 0), 0);
        assert_eq!(checker_misses(&luma, SELF_TEST_W as usize, 3, 24), (SELF_TEST_W / 16 * 4) as usize);
    }

    #[test]
    fn i420_becomes_tight_nv12() {
        // 4x2 with padded strides: luma stride 6, chroma stride 3.
        let y = [1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0];
        let u = [10, 11, 0];
        let v = [20, 21, 0];
        let mut out = Vec::new();
        assert_eq!(i420_to_nv12(4, 2, &y, 6, &u, &v, 3, &mut out), Some((4, 2, 4)));
        assert_eq!(out, vec![1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21]);
        assert_eq!(i420_to_nv12(5, 3, &y, 6, &u, &v, 3, &mut out), Some((4, 2, 4)), "odd sizes round down");
        assert_eq!(i420_to_nv12(4, 2, &y[..6], 6, &u, &v, 3, &mut out), None, "short luma");
    }

    #[test]
    fn throughput_in_megapixels() {
        assert_eq!(megapixels_per_second(3440 * 1440 * 90, Duration::from_secs(1)), 445);
        assert_eq!(megapixels_per_second(1, Duration::ZERO), 0);
        assert_eq!(megapixels_per_second(u64::MAX, Duration::from_nanos(1)), u16::MAX);
    }
}
