//! Writes `assets/branding` from the headset's own drawing code, so the exe
//! icon, tray, SteamVR art, and the headset login mark are one drawing:
//! `cargo test -p framedesktop-host -- --ignored branding_pngs`.

#[allow(dead_code)]
#[path = "../../client/src/ux/canvas.rs"]
mod canvas;
#[allow(dead_code)]
#[path = "../../client/src/ux/brand.rs"]
mod brand;
#[allow(dead_code)]
#[path = "../../client/src/font.rs"]
mod font;
mod card;

use std::path::{Path, PathBuf};

pub const ICON_SIZES: [usize; 8] = [16, 24, 32, 48, 64, 128, 256, 512];
/// ICO entries store sizes in one byte, so 256 is the largest it can hold.
const ICO_MAX: usize = 256;

fn out_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/branding")
}

fn encode_png(w: usize, h: usize, rgba: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().unwrap().write_image_data(rgba).unwrap();
    bytes
}

fn decode_png(path: &Path) -> (usize, usize, Vec<u8>) {
    let file = std::fs::File::open(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    let mut reader = png::Decoder::new(std::io::BufReader::new(file)).read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).unwrap();
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..info.buffer_size()].chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        other => panic!("{}: unsupported colour type {other:?}", path.display()),
    };
    (info.width as usize, info.height as usize, rgba)
}

/// PNG-compressed ICO; LoadImageW reads PNG entries at every size.
pub fn ico(pngs: &[(usize, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(pngs.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * pngs.len();
    for (size, png) in pngs {
        let side = if *size >= ICO_MAX { 0 } else { *size as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += png.len();
    }
    for (_, png) in pngs {
        out.extend_from_slice(png);
    }
    out
}

fn write(name: &str, bytes: &[u8]) {
    let path = out_dir().join(name);
    std::fs::write(&path, bytes).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
}

#[test]
fn ico_directory_points_at_each_png() {
    let pngs = vec![(16, vec![1u8; 5]), (256, vec![2u8; 7])];
    let bytes = ico(&pngs);
    assert_eq!(&bytes[..6], &[0, 0, 1, 0, 2, 0]);
    assert_eq!(bytes[6], 16);
    assert_eq!(bytes[22], 0, "256 is stored as 0");
    let second = u32::from_le_bytes(bytes[34..38].try_into().unwrap()) as usize;
    assert_eq!(&bytes[second..second + 7], &[2u8; 7]);
    assert_eq!(bytes.len(), 6 + 32 + 12);
}

#[test]
#[ignore]
fn branding_pngs() {
    std::fs::create_dir_all(out_dir()).unwrap();
    let mut entries = Vec::new();
    let flat_assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    for size in ICON_SIZES {
        let png = encode_png(size, size, &brand::icon_rgba(size));
        write(&format!("icon-{size}.png"), &png);
        if size == 256 {
            std::fs::write(flat_assets.join("steam-icon-256.png"), &png).unwrap();
        }
        if size <= ICO_MAX {
            entries.push((size, png));
        }
    }
    write("icon.ico", &ico(&entries));
    std::fs::write(flat_assets.join("icon.ico"), &ico(&entries)).unwrap();

    let source = out_dir().join("source");
    let wide = decode_png(&source.join("sky-wide.png"));
    let tall = decode_png(&source.join("sky-tall.png"));
    for art in card::ALL {
        let sky = if art.h > art.w { &tall } else { &wide };
        let rgba = card::render(art, sky);
        let png = encode_png(art.w, art.h, &rgba);
        write(art.file, &png);
        if art.file == card::STEAMVR_TILE {
            std::fs::write(flat_assets.join(card::STEAMVR_TILE), &png).unwrap();
            let depot = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../steam").join(crate::brand::TILE_NAME);
            std::fs::write(&depot, &png).unwrap();
        } else if art.file == "library-capsule-600x900.png" {
            std::fs::write(flat_assets.join("steam-capsule-600x900.png"), &png).unwrap();
        } else if art.file == "library-hero-1920x620.png" {
            std::fs::write(flat_assets.join("steam-hero-1920x620.png"), &png).unwrap();
        } else if art.file == "library-logo-1280x360.png" {
            std::fs::write(flat_assets.join("steam-logo-1280x360.png"), &png).unwrap();
        }
    }
    store_capsules();
}

/// Only the current Steamworks capsule sizes, leaving the rest untouched:
/// `cargo test -p framedesktop-host -- --ignored store_capsules`.
#[test]
#[ignore]
fn store_capsules() {
    let source = out_dir().join("source");
    let wide = decode_png(&source.join("sky-wide.png"));
    let tall = decode_png(&source.join("sky-tall.png"));
    let flat_assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    for art in card::STORE_CAPSULES {
        let sky = if art.h > art.w { &tall } else { &wide };
        let png = encode_png(art.w, art.h, &card::render(art, sky));
        write(art.file, &png);
        if art.file == "header-920x430.png" {
            std::fs::write(flat_assets.join("steam-header-920x430.png"), &png).unwrap();
        }
    }
}
