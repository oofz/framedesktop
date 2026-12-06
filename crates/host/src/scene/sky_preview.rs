//! Offscreen D3D11 preview renderer for the sky-dome themes.
//! Run with: `cargo test -p framedesktop-host --offline -- --ignored render_sky_theme_previews`

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32_UINT,
    DXGI_SAMPLE_DESC,
};

use crate::scene_panel::PanelVertex;

use super::beam::{sky_place, sky_sphere};
use super::gpu::{blob_bytes, compile_shader, pod_bytes};
use super::math::{column_major, mul, Mat4};
use super::session::pcstr;
use super::shaders::{SKY_SHADER_SPECS, SKY_VS_SOURCE};

fn perspective(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y_rad * 0.5).tan();
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), (far * near) / (near - far)],
        [0.0, 0.0, -1.0, 0.0],
    ]
}

fn look_yaw_pitch(yaw: f32, pitch: f32) -> Mat4 {
    // View matrix for camera at origin looking along rotated -Z.
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let r_yaw = [
        [cy, 0.0, -sy, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [sy, 0.0, cy, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let r_pitch = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, cp, sp, 0.0],
        [0.0, -sp, cp, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    mul(r_pitch, r_yaw)
}

fn render_all_views(views: &[(&str, f32, f32, f32)]) {
    let tile_w = 640u32;
    let tile_h = 360u32;
    let gap = 8u32;
    let cols = 2u32;
    let count = SKY_SHADER_SPECS.len() as u32;
    let rows = count.div_ceil(cols);
    let out_w = tile_w * cols + gap * (cols - 1);
    let out_h = tile_h * rows + gap * (rows - 1);

    unsafe {
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .expect("d3d11 device");
        let device = device.unwrap();
        let context = context.unwrap();

        let vs_blob = compile_shader(SKY_VS_SOURCE, pcstr(b"vs_sky\0"), pcstr(b"vs_5_0\0")).expect("sky vs");
        let vs_bytes = blob_bytes(&vs_blob);
        let mut vs = None;
        device.CreateVertexShader(vs_bytes, None::<&ID3D11ClassLinkage>, Some(&mut vs)).unwrap();
        let vs = vs.unwrap();
        let mut shaders = Vec::with_capacity(SKY_SHADER_SPECS.len());
        for &(source, entry, label) in &SKY_SHADER_SPECS {
            let ps_blob = compile_shader(source, pcstr(entry), pcstr(b"ps_5_0\0")).expect(label);
            let mut ps = None;
            device.CreatePixelShader(blob_bytes(&ps_blob), None::<&ID3D11ClassLinkage>, Some(&mut ps)).unwrap();
            shaders.push(ps.unwrap());
        }

        let elements = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: pcstr(b"POSITION\0"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: pcstr(b"TEXCOORD\0"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 12,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let mut layout = None;
        device.CreateInputLayout(&elements, vs_bytes, Some(&mut layout)).unwrap();
        let layout = layout.unwrap();

        let (verts, indices) = sky_sphere();
        let vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: pod_bytes(&verts).len() as u32,
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr().cast(), SysMemPitch: 0, SysMemSlicePitch: 0 };
        let mut vb = None;
        device.CreateBuffer(&vb_desc, Some(&vb_init), Some(&mut vb)).unwrap();
        let vb = vb.unwrap();

        let ib_desc = D3D11_BUFFER_DESC {
            ByteWidth: pod_bytes(&indices).len() as u32,
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_INDEX_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let ib_init = D3D11_SUBRESOURCE_DATA { pSysMem: indices.as_ptr().cast(), SysMemPitch: 0, SysMemSlicePitch: 0 };
        let mut ib = None;
        device.CreateBuffer(&ib_desc, Some(&ib_init), Some(&mut ib)).unwrap();
        let ib = ib.unwrap();

        let cb_eye_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb_eye = None;
        device.CreateBuffer(&cb_eye_desc, None, Some(&mut cb_eye)).unwrap();
        let cb_eye = cb_eye.unwrap();

        let cb_params_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb_params = None;
        device.CreateBuffer(&cb_params_desc, None, Some(&mut cb_params)).unwrap();
        let cb_params = cb_params.unwrap();

        let raster_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            FrontCounterClockwise: false.into(),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: true.into(),
            ScissorEnable: false.into(),
            MultisampleEnable: false.into(),
            AntialiasedLineEnable: false.into(),
        };
        let mut raster = None;
        device.CreateRasterizerState(&raster_desc, Some(&mut raster)).unwrap();
        let raster = raster.unwrap();

        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: tile_w,
            Height: tile_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut rt_tex = None;
        device.CreateTexture2D(&rt_desc, None, Some(&mut rt_tex)).unwrap();
        let rt_tex = rt_tex.unwrap();
        let mut rtv = None;
        device.CreateRenderTargetView(&rt_tex, None, Some(&mut rtv)).unwrap();
        let rtv = rtv.unwrap();

        let mut staging_desc = rt_desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).unwrap();
        let staging = staging.unwrap();

        let proj = perspective(72.0f32.to_radians(), tile_w as f32 / tile_h as f32, 0.05, 100.0);

        let stride = std::mem::size_of::<PanelVertex>() as u32;
        let offset = 0u32;
        context.IASetInputLayout(&layout);
        context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context.IASetVertexBuffers(0, 1, Some(&Some(vb)), Some(&stride), Some(&offset));
        context.IASetIndexBuffer(&ib, DXGI_FORMAT_R32_UINT, 0);
        context.VSSetShader(&vs, None);
        context.VSSetConstantBuffers(0, Some(&[Some(cb_eye.clone())]));
        context.PSSetConstantBuffers(1, Some(&[Some(cb_params.clone())]));
        context.RSSetState(&raster);
        context.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: tile_w as f32,
            Height: tile_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);

        for &(out_name, time_s, yaw_rad, pitch_rad) in views {
            let mut sheet = vec![14u8; (out_w * out_h * 4) as usize];
            for px in sheet.chunks_exact_mut(4) {
                px[3] = 255;
            }
            let view = look_yaw_pitch(yaw_rad, pitch_rad);
            let mvp = column_major(mul(mul(proj, view), sky_place([0.0, 0.0, 0.0])));
            context.UpdateSubresource(&cb_eye, 0, None, mvp.as_ptr().cast(), 0, 0);

            for (slot, shader) in shaders.iter().enumerate() {
                let theme = (slot + 1) as u8;
                context.PSSetShader(shader, None);
                let params = [theme as f32, time_s, 0.0, 0.0];
                context.UpdateSubresource(&cb_params, 0, None, params.as_ptr().cast(), 0, 0);
                context.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]);
                context.DrawIndexed(indices.len() as u32, 0, 0);
                context.CopyResource(&staging, &rt_tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
                let src = std::slice::from_raw_parts(mapped.pData as *const u8, (mapped.RowPitch * tile_h) as usize);
                let gx = (slot as u32 % cols) * (tile_w + gap);
                let gy = (slot as u32 / cols) * (tile_h + gap);
                for y in 0..tile_h {
                    let row_src = &src[(y * mapped.RowPitch) as usize..];
                    for x in 0..tile_w {
                        let si = (x * 4) as usize;
                        let di = (((gy + y) * out_w + (gx + x)) * 4) as usize;
                        // BGRA -> RGBA
                        sheet[di] = row_src[si + 2];
                        sheet[di + 1] = row_src[si + 1];
                        sheet[di + 2] = row_src[si];
                        sheet[di + 3] = 255;
                    }
                }
                context.Unmap(&staging, 0);
            }
            crate::hostui::snapshot::write_png(out_name, out_w, out_h, &sheet);
        }
    }
}

#[test]
#[ignore]
fn render_sky_theme_previews() {
    render_all_views(&[
        ("themes-forward.png", 12.5, 0.0, -0.04),
        ("themes-right.png", 12.5, 1.55, 0.02),
        ("themes-up.png", 12.5, 0.0, 0.55),
    ]);
}
