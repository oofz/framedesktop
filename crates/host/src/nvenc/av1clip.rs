//! Writes the clip the headset's software AV1 decoder checks itself with
//! (`crates/client/src/av1soft/selftest.obu`). Run once with
//! `cargo test -p framedesktop-host --offline write_av1_selftest_clip -- --ignored`.
//! The pattern must match `av1soft::expected_checker` in the client.

use framedesktop_protocol::CODEC_AV1;

const W: u32 = 640;
const H: u32 = 360;
const FRAMES: u32 = 4;
const CHECKER_ROWS: u32 = 64;
const CELL: u32 = 16;

fn hash(x: u32, y: u32) -> u32 {
    let mut h = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 12)
}

/// Top band: 16 px checker scrolling one cell a frame. Below: one pixel
/// strokes in 8x16 cells on a light page, scrolling with it, like text.
fn frame(index: u32) -> Vec<u8> {
    let mut nv12 = vec![128u8; (W * H * 3 / 2) as usize];
    for y in 0..H {
        for x in 0..W {
            let row = y + CELL * index;
            let luma = if y < CHECKER_ROWS {
                if (x / CELL + row / CELL) % 2 == 0 { 200 } else { 48 }
            } else {
                let bits = hash(x / 8, row / 16);
                if bits >> ((x % 8) + 8 * ((row % 16) / 4)) & 1 == 1 && row % 16 < 13 { 24 } else { 232 }
            };
            nv12[(y * W + x) as usize] = luma;
        }
    }
    nv12
}

#[test]
#[ignore]
fn write_av1_selftest_clip() {
    let frames: Vec<Vec<u8>> = (0..FRAMES).map(frame).collect();
    let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
    // About the live stream's 0.2 bits a pixel (144 Mbit/s, 3440x1440, 144 fps).
    let (name, units) = super::encode_frames(CODEC_AV1, &refs, W, H, 144, 6_600_000).expect("av1 encode");
    let mut clip = Vec::new();
    for unit in &units {
        clip.extend_from_slice(&(unit.len() as u32).to_le_bytes());
        clip.extend_from_slice(unit);
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/src/av1soft/selftest.obu");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &clip).unwrap();
    let sizes: Vec<usize> = units.iter().map(Vec::len).collect();
    println!("{name} {W}x{H} frames={FRAMES} sizes={sizes:?} total={} -> {}", clip.len(), path.display());
    println!("first bytes {:02x?}", &units[0][..units[0].len().min(24)]);
}
