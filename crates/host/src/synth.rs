//! `--dev` motion source for bitrate and latency checks. FRAME_DESKTOP_SYNTH=N
//! scrolls a picture N rows a frame, every refresh slot, whether or not the
//! real desktop changed. FRAME_DESKTOP_SYNTH_KIND picks the picture: 0 the
//! first captured desktop, 1 random pixels (no encoder can compress them),
//! 2 a full screen of small dark text on white.

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::devknob::dev_knob;

/// Rows scrolled per frame, when the source is on.
pub fn step() -> Option<u32> {
    dev_knob("FRAME_DESKTOP_SYNTH").filter(|step| *step > 0)
}

pub struct Synth {
    /// The picture twice, one above the other, so any window into it wraps.
    tall: ID3D11Texture2D,
    frame: ID3D11Texture2D,
    height: u32,
    width: u32,
    offset: u32,
    step: u32,
}

impl Synth {
    /// Built from a desktop frame so the size and format match what the
    /// converter expects. Only 8-bit BGRA desktops are supported.
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, desktop: &ID3D11Texture2D, step: u32) -> Result<Self> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { desktop.GetDesc(&mut desc) };
        anyhow::ensure!(desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM, "synthetic motion needs an 8-bit desktop");
        Self::build(device, context, desc, Some(desktop), step)
    }

    /// Text or noise at the capture size, for a desktop that sends no frames
    /// (display asleep or locked). The desktop scroll kind needs a frame.
    pub fn without_desktop(device: &ID3D11Device, context: &ID3D11DeviceContext, width: u32, height: u32, step: u32) -> Result<Self> {
        anyhow::ensure!(matches!(dev_knob("FRAME_DESKTOP_SYNTH_KIND"), Some(1 | 2)), "desktop scroll needs a desktop frame");
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ..Default::default()
        };
        Self::build(device, context, desc, None, step)
    }

    fn build(device: &ID3D11Device, context: &ID3D11DeviceContext, desc: D3D11_TEXTURE2D_DESC, desktop: Option<&ID3D11Texture2D>, step: u32) -> Result<Self> {
        let (width, height) = (desc.Width, desc.Height);
        let plain = D3D11_TEXTURE2D_DESC {
            MipLevels: 1,
            ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            ..desc
        };
        let tall_desc = D3D11_TEXTURE2D_DESC { Height: height * 2, ..plain };
        let kind = dev_knob("FRAME_DESKTOP_SYNTH_KIND").unwrap_or(0);
        let pixels = match kind {
            1 => Some(noise_bgra(width, height * 2)),
            2 => Some(text_bgra(width, height)),
            _ => None,
        };
        unsafe {
            let mut tall = None;
            if let Some(pixels) = &pixels {
                let init = D3D11_SUBRESOURCE_DATA { pSysMem: pixels.as_ptr() as *const _, SysMemPitch: width * 4, SysMemSlicePitch: 0 };
                device.CreateTexture2D(&tall_desc, Some(&init), Some(&mut tall)).context("pattern texture")?;
            } else {
                device.CreateTexture2D(&tall_desc, None, Some(&mut tall)).context("scroll texture")?;
            }
            let tall = tall.context("scroll texture")?;
            if pixels.is_none() {
                let desktop = desktop.context("desktop scroll needs a desktop frame")?;
                context.CopySubresourceRegion(&tall, 0, 0, 0, 0, desktop, 0, None);
                context.CopySubresourceRegion(&tall, 0, 0, height, 0, desktop, 0, None);
            }
            let mut frame = None;
            device.CreateTexture2D(&plain, None, Some(&mut frame)).context("synthetic frame")?;
            let name = ["desktop scroll", "noise", "text"].get(kind as usize).copied().unwrap_or("desktop scroll");
            crate::devlog::action(format!("synthetic motion {name} {step} rows a frame"));
            Ok(Self { tall, frame: frame.context("synthetic frame")?, height, width, offset: 0, step })
        }
    }

    /// The next picture, `step` rows further down.
    pub fn next(&mut self, context: &ID3D11DeviceContext) -> ID3D11Texture2D {
        self.offset = (self.offset + self.step) % self.height;
        let window = D3D11_BOX { left: 0, top: self.offset, front: 0, right: self.width, bottom: self.offset + self.height, back: 1 };
        unsafe { context.CopySubresourceRegion(&self.frame, 0, 0, 0, 0, &self.tall, 0, Some(&window)) };
        self.frame.clone()
    }
}

/// Rows of 7x12 glyph-like strokes every 18 rows, repeated so the bottom
/// half matches the top and the scroll wraps without a seam.
fn text_bgra(width: u32, height: u32) -> Vec<u8> {
    let (width, height) = (width as usize, height as usize);
    let mut half = vec![235u8; width * height];
    let mut seed = 0x2545_f491u32;
    for line in 0..height / 18 {
        let row = line * 18 + 4;
        let mut x = 8;
        while x + 12 < width {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let glyph = seed >> 8;
            for gy in 0..12 {
                for gx in 0..7 {
                    if (glyph >> ((gy * 7 + gx) % 24)) & 1 == 1 && (gx == 0 || gy % 4 == 0 || gx == 6) {
                        half[(row + gy) * width + x + gx] = 30;
                    }
                }
            }
            x += 9;
        }
    }
    let one: Vec<u8> = half.iter().flat_map(|&luma| [luma, luma, luma, 255]).collect();
    [one.as_slice(), one.as_slice()].concat()
}

fn noise_bgra(width: u32, height: u32) -> Vec<u8> {
    let mut seed = 0x9e37_79b9u32;
    (0..width as usize * height as usize)
        .flat_map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let [b, g, r, _] = seed.to_le_bytes();
            [b, g, r, 255]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn noise_is_opaque_and_varied() {
        let pixels = super::noise_bgra(64, 4);
        assert_eq!(pixels.len(), 64 * 4 * 4);
        assert!(pixels.chunks(4).all(|px| px[3] == 255));
        let first = &pixels[..4];
        assert!(pixels.chunks(4).filter(|px| *px == first).count() < 4);
    }

    #[test]
    fn text_wraps_without_a_seam() {
        let pixels = super::text_bgra(64, 36);
        assert_eq!(pixels.len(), 64 * 72 * 4);
        let (top, bottom) = pixels.split_at(pixels.len() / 2);
        assert_eq!(top, bottom);
        assert!(top.chunks(4).any(|px| px[0] == 30));
    }
}
