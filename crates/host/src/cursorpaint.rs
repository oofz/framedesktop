//! Draws the held hardware cursor into a desktop copy for the SteamVR scene
//! and dashboard overlay. Desktop Duplication hands the cursor over
//! separately, so both paths have to put it back into the image.
//!
//! The GPU path keeps the converted shape in a small texture, rebuilt only
//! when the shape changes, and blends it in a shader with the same integer
//! math as `overlay::blend_bgra`. The CPU path maps a staging copy of the
//! cursor area every frame, which waits for all queued GPU work. `--dev`
//! with FRAME_DESKTOP_CURSOR_CPU=1 keeps the CPU path for comparison.

mod gpu;
#[cfg(test)]
mod bench;

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ_WRITE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use crate::capture::CursorFrame;

pub struct CursorPainter {
    gpu: Option<gpu::GpuCursor>,
}

impl CursorPainter {
    pub fn new(device: &ID3D11Device) -> Self {
        if crate::devknob::dev_knob("FRAME_DESKTOP_CURSOR_CPU") == Some(1) {
            return Self { gpu: None };
        }
        match gpu::GpuCursor::new(device) {
            Ok(gpu) => Self { gpu: Some(gpu) },
            Err(err) => {
                crate::devlog::error(format!("gpu cursor unavailable, painting on the CPU: {err:#}"));
                Self { gpu: None }
            }
        }
    }

    #[cfg(test)]
    fn cpu() -> Self {
        Self { gpu: None }
    }

    pub fn on_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// `dest` must be bindable as a render target for the GPU path. Only
    /// 8-bit BGRA copies get a cursor; a float desktop copy is drawn without.
    pub fn paint(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        dest: &ID3D11Texture2D,
        dest_w: u32,
        dest_h: u32,
        format: DXGI_FORMAT,
        cursor: &CursorFrame,
    ) -> Result<()> {
        if !cursor.visible || cursor.shape.is_empty() || format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Ok(());
        }
        match self.gpu.as_mut() {
            Some(gpu) => gpu.draw(device, context, dest, dest_w, dest_h, cursor),
            None => paint_cpu(device, context, dest, dest_w, dest_h, cursor),
        }
    }
}

/// Where a `width` x `height` bitmap lands for a pointer at `cursor`: the
/// unclipped top left (pointer minus hotspot) and the on-screen part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub left: i32,
    pub top: i32,
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

pub(crate) fn placement(cursor: &CursorFrame, width: u32, height: u32, dest_w: u32, dest_h: u32) -> Option<Placement> {
    let left = cursor.x - cursor.hot_x;
    let top = cursor.y - cursor.hot_y;
    if left >= dest_w as i32 || top >= dest_h as i32 {
        return None;
    }
    let x0 = left.max(0) as u32;
    let y0 = top.max(0) as u32;
    let x1 = ((left + width as i32).max(0) as u32).min(dest_w);
    let y1 = ((top + height as i32).max(0) as u32).min(dest_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(Placement { left, top, x0, y0, x1, y1 })
}

fn paint_cpu(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    dest: &ID3D11Texture2D,
    dest_w: u32,
    dest_h: u32,
    cursor: &CursorFrame,
) -> Result<()> {
    let Some((width, height, bgra)) =
        crate::cursor::shape_to_bgra(cursor.shape_type, cursor.width, cursor.height, cursor.pitch, &cursor.shape)
    else {
        return Ok(());
    };
    let Some(Placement { left, top, x0, y0, x1, y1 }) = placement(cursor, width, height, dest_w, dest_h) else {
        return Ok(());
    };
    let stage = staging(device, x1 - x0, y1 - y0)?;
    unsafe {
        let region = D3D11_BOX { left: x0, top: y0, front: 0, right: x1, bottom: y1, back: 1 };
        context.CopySubresourceRegion(&stage, 0, 0, 0, 0, dest, 0, Some(&region));
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&stage, 0, D3D11_MAP_READ_WRITE, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch as usize;
        let dst_base = mapped.pData as *mut u8;
        for row in 0..(y1 - y0) {
            for col in 0..(x1 - x0) {
                let src_x = (x0 + col) as i32 - left;
                let src_y = (y0 + row) as i32 - top;
                let src_i = ((src_y as u32) * width + src_x as u32) as usize * 4;
                let Some(src) = bgra.get(src_i..src_i + 4) else { continue };
                let dst = std::slice::from_raw_parts_mut(dst_base.add(row as usize * pitch + col as usize * 4), 4);
                crate::overlay::blend_bgra(dst, src);
            }
        }
        context.Unmap(&stage, 0);
        context.CopySubresourceRegion(dest, 0, x0, y0, 0, &stage, 0, None);
    }
    Ok(())
}

fn staging(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width.max(1),
            Height: height.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: (D3D11_CPU_ACCESS_READ.0 | D3D11_CPU_ACCESS_WRITE.0) as u32,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        texture.context("cursor staging")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: i32, y: i32, hot_x: i32, hot_y: i32) -> CursorFrame {
        CursorFrame { x, y, visible: true, hot_x, hot_y, shape_type: 2, width: 32, height: 32, pitch: 128, shape: vec![255; 4096] }
    }

    #[test]
    fn cursor_lands_at_pointer_minus_hotspot_and_clips_to_the_screen() {
        assert_eq!(
            placement(&at(100, 50, 4, 2), 32, 32, 3440, 1440),
            Some(Placement { left: 96, top: 48, x0: 96, y0: 48, x1: 128, y1: 80 })
        );
        assert_eq!(
            placement(&at(1, 0, 7, 3), 32, 32, 3440, 1440),
            Some(Placement { left: -6, top: -3, x0: 0, y0: 0, x1: 26, y1: 29 })
        );
        assert_eq!(
            placement(&at(3439, 1439, 0, 0), 32, 32, 3440, 1440),
            Some(Placement { left: 3439, top: 1439, x0: 3439, y0: 1439, x1: 3440, y1: 1440 })
        );
        assert_eq!(placement(&at(3440, 10, 0, 0), 32, 32, 3440, 1440), None);
        assert_eq!(placement(&at(-40, 10, 0, 0), 32, 32, 3440, 1440), None);
    }
}
