use anyhow::{bail, Context, Result};
use windows::core::{Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, ID3DInclude, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use super::{placement, Placement};
use crate::capture::CursorFrame;

/// The blend is done in the shader, not by the output merger, so the result
/// matches `overlay::blend_bgra` bit for bit: alpha 0 leaves the pixel,
/// 255 replaces it, anything else is `(s*a + d*(255-a)) / 255` truncated.
/// `under` holds the desktop pixels beneath the cursor, in cursor texels.
const SHADER: &str = r#"
cbuffer Place : register(b0) { float4 rect; float4 target; };
float4 vs_main(uint id : SV_VertexID) : SV_Position {
    float2 px = rect.xy + float2(id & 1, id >> 1) * rect.zw;
    return float4(px.x / target.x * 2.0 - 1.0, 1.0 - px.y / target.y * 2.0, 0.0, 1.0);
}
Texture2D<float4> shape : register(t0);
Texture2D<float4> under : register(t1);
float4 ps_main(float4 pos : SV_Position) : SV_Target {
    int3 texel = int3(int2(pos.xy - rect.xy), 0);
    uint4 s = uint4(round(shape.Load(texel) * 255.0));
    if (s.a == 0) discard;
    uint3 d = uint3(round(under.Load(texel).rgb * 255.0));
    uint3 rgb = s.a == 255 ? s.rgb : (s.rgb * s.a + d * (255 - s.a)) / 255;
    return float4(float3(rgb) / 255.0, 1.0);
}
"#;

struct Shape {
    width: u32,
    height: u32,
    view: ID3D11ShaderResourceView,
    under: ID3D11Texture2D,
    under_view: ID3D11ShaderResourceView,
}

#[derive(PartialEq)]
struct ShapeKey {
    shape_type: u32,
    width: u32,
    height: u32,
    pitch: u32,
    bytes: Vec<u8>,
}

pub(super) struct GpuCursor {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    place: ID3D11Buffer,
    raster: ID3D11RasterizerState,
    key: Option<ShapeKey>,
    shape: Option<Shape>,
    /// Views keep their texture alive, so a cached address is never reused.
    targets: Vec<(usize, ID3D11RenderTargetView)>,
}

/// The main screen plus added screens.
const TARGETS: usize = 4;

impl GpuCursor {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let vs_blob = compile(PCSTR(b"vs_main\0".as_ptr()), PCSTR(b"vs_5_0\0".as_ptr()))?;
            let ps_blob = compile(PCSTR(b"ps_main\0".as_ptr()), PCSTR(b"ps_5_0\0".as_ptr()))?;
            let mut vs = None;
            device.CreateVertexShader(bytes(&vs_blob), None::<&ID3D11ClassLinkage>, Some(&mut vs))?;
            let mut ps = None;
            device.CreatePixelShader(bytes(&ps_blob), None::<&ID3D11ClassLinkage>, Some(&mut ps))?;
            let place_desc = D3D11_BUFFER_DESC {
                ByteWidth: 32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut place = None;
            device.CreateBuffer(&place_desc, None, Some(&mut place))?;
            let raster_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            device.CreateRasterizerState(&raster_desc, Some(&mut raster))?;
            Ok(Self {
                vs: vs.context("cursor vs")?,
                ps: ps.context("cursor ps")?,
                place: place.context("cursor constants")?,
                raster: raster.context("cursor raster")?,
                key: None,
                shape: None,
                targets: Vec::new(),
            })
        }
    }

    pub(super) fn draw(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        dest: &ID3D11Texture2D,
        dest_w: u32,
        dest_h: u32,
        cursor: &CursorFrame,
    ) -> Result<()> {
        self.refresh_shape(device, cursor)?;
        let Some(shape) = self.shape.as_ref() else { return Ok(()) };
        let Some(Placement { left, top, x0, y0, x1, y1 }) = placement(cursor, shape.width, shape.height, dest_w, dest_h)
        else {
            return Ok(());
        };
        let raw = dest.as_raw() as usize;
        if !self.targets.iter().any(|(key, _)| *key == raw) {
            let mut view = None;
            unsafe { device.CreateRenderTargetView(dest, None, Some(&mut view))? };
            if self.targets.len() >= TARGETS {
                self.targets.remove(0);
            }
            self.targets.push((raw, view.context("cursor target")?));
        }
        let Some((_, target)) = self.targets.iter().find(|(key, _)| *key == raw) else { return Ok(()) };
        let place = [left as f32, top as f32, shape.width as f32, shape.height as f32, dest_w as f32, dest_h as f32, 0.0, 0.0];
        unsafe {
            let region = D3D11_BOX { left: x0, top: y0, front: 0, right: x1, bottom: y1, back: 1 };
            context.CopySubresourceRegion(&shape.under, 0, (x0 as i32 - left) as u32, (y0 as i32 - top) as u32, 0, dest, 0, Some(&region));
            context.UpdateSubresource(&self.place, 0, None, place.as_ptr() as *const _, 0, 0);
            context.IASetInputLayout(None::<&ID3D11InputLayout>);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            context.VSSetShader(&self.vs, None);
            context.PSSetShader(&self.ps, None);
            context.VSSetConstantBuffers(0, Some(&[Some(self.place.clone())]));
            context.PSSetConstantBuffers(0, Some(&[Some(self.place.clone())]));
            context.PSSetShaderResources(0, Some(&[Some(shape.view.clone()), Some(shape.under_view.clone())]));
            context.RSSetState(&self.raster);
            context.OMSetBlendState(None::<&ID3D11BlendState>, None, 0xffff_ffff);
            context.OMSetDepthStencilState(None::<&ID3D11DepthStencilState>, 0);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: dest_w as f32,
                Height: dest_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None::<&ID3D11DepthStencilView>);
            context.Draw(4, 0);
            // The scene never sets a raster state of null or these slots
            // itself, so put them back to the defaults it expects.
            context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            context.PSSetShaderResources(0, Some(&[None, None]));
            context.PSSetConstantBuffers(0, Some(&[None]));
            context.RSSetState(None::<&ID3D11RasterizerState>);
        }
        Ok(())
    }

    fn refresh_shape(&mut self, device: &ID3D11Device, cursor: &CursorFrame) -> Result<()> {
        let same = self.key.as_ref().is_some_and(|key| {
            key.shape_type == cursor.shape_type
                && key.width == cursor.width
                && key.height == cursor.height
                && key.pitch == cursor.pitch
                && key.bytes == cursor.shape
        });
        if same {
            return Ok(());
        }
        self.key = Some(ShapeKey {
            shape_type: cursor.shape_type,
            width: cursor.width,
            height: cursor.height,
            pitch: cursor.pitch,
            bytes: cursor.shape.clone(),
        });
        self.shape = None;
        let Some((width, height, bgra)) =
            crate::cursor::shape_to_bgra(cursor.shape_type, cursor.width, cursor.height, cursor.pitch, &cursor.shape)
        else {
            return Ok(());
        };
        let (_, view) = texture(device, width, height, Some(&bgra))?;
        let (under, under_view) = texture(device, width, height, None)?;
        self.shape = Some(Shape { width, height, view, under, under_view });
        Ok(())
    }
}

fn texture(device: &ID3D11Device, width: u32, height: u32, pixels: Option<&[u8]>) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = pixels.map(|pixels| D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const _,
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        });
        let mut texture = None;
        device.CreateTexture2D(&desc, init.as_ref().map(|init| init as *const _), Some(&mut texture))?;
        let texture = texture.context("cursor texture")?;
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        Ok((texture, view.context("cursor view")?))
    }
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let compiled = D3DCompile(
            SHADER.as_ptr() as *const _,
            SHADER.len(),
            None::<&PCSTR>,
            None,
            None::<&ID3DInclude>,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(err) = compiled {
            let detail = errors.as_ref().map(|blob| String::from_utf8_lossy(bytes(blob)).trim().to_string()).unwrap_or_default();
            bail!("cursor shader: {err} {detail}");
        }
        code.context("cursor shader blob")
    }
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        let ptr = blob.GetBufferPointer();
        let len = blob.GetBufferSize();
        if ptr.is_null() || len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(ptr as *const u8, len)
        }
    }
}
