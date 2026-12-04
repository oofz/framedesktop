#![allow(unused_imports)]
use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use framedesktop_protocol::{Button, MouseMove, BUTTON_LEFT};
use openvr_sys as sys;
use windows::core::{Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D::ID3DInclude;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT,
    DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};

use crate::capture::{Capture, CursorFrame};
use crate::input::{apply_button, apply_mouse, desktop_point, MonitorRect};
use crate::scene_menu::{format_compact, MenuUpdate, Sample, SceneMenu, ToolMotion, WIDTH_MAX, WIDTH_MIN};
use crate::scene_panel::{
    controller_forward, degrees_from_metres, grip_place, hand_span, menu_hit_uv, menu_indices, menu_sheet_mesh,
    model_matrix, placement_delta, panel_hit_uv, panel_mesh, ray_hit_panel, reveal_band_hit, tool_hit, tool_icons,
    width_from_hand_span, width_metres, GripGrab, HandSample, PanelRay, PanelTarget, PanelVertex, RayHit, Tool,
};
use crate::scene_screens::{self, ScreenPose};

use super::math::*;
use super::{APP_KEY, EYE_MAX_AXIS, ExtraScreen, FAR_M, GripFollow, MeshKey, NEAR_M};

use super::beam::sky_sphere;
use super::icons::*;
use super::session::pcstr;
use super::shaders::*;

pub(super) struct EyeTarget {
    pub(super) texture: ID3D11Texture2D,
    pub(super) view: ID3D11RenderTargetView,
    pub(super) depth: ID3D11Texture2D,
    pub(super) depth_view: ID3D11DepthStencilView,
    pub(super) eye: sys::EVREye,
}

pub(super) struct Gpu {
    pub(super) vs: ID3D11VertexShader,
    pub(super) sky_vs: ID3D11VertexShader,
    pub(super) ps: ID3D11PixelShader,
    pub(super) flat_ps: ID3D11PixelShader,
    pub(super) beam_ps: ID3D11PixelShader,
    pub(super) dot_ps: ID3D11PixelShader,
    pub(super) sky_ps: [ID3D11PixelShader; 4],
    pub(super) layout: ID3D11InputLayout,
    pub(super) panel_vb: ID3D11Buffer,
    pub(super) panel_ib: ID3D11Buffer,
    pub(super) panel_vb_cap: u32,
    pub(super) panel_ib_cap: u32,
    pub(super) panel_index_count: u32,
    pub(super) menu_vb: ID3D11Buffer,
    pub(super) menu_ib: ID3D11Buffer,
    pub(super) menu_vb_cap: u32,
    pub(super) menu_ib_cap: u32,
    pub(super) menu_index_count: u32,
    pub(super) sheet_vb: ID3D11Buffer,
    pub(super) sheet_ib: ID3D11Buffer,
    pub(super) sheet_vb_cap: u32,
    pub(super) sheet_index_count: u32,
    pub(super) quad_vb: ID3D11Buffer,
    pub(super) sky_vb: ID3D11Buffer,
    pub(super) sky_ib: ID3D11Buffer,
    pub(super) sky_index_count: u32,
    pub(super) constants: ID3D11Buffer,
    pub(super) sharpen_cb: ID3D11Buffer,
    pub(super) sampler: ID3D11SamplerState,
    pub(super) raster: ID3D11RasterizerState,
    pub(super) depth_state: ID3D11DepthStencilState,
    pub(super) eyes: Option<[EyeTarget; 2]>,
    pub(super) eye_w: u32,
    pub(super) eye_h: u32,
    pub(super) menu_tex: Option<ID3D11Texture2D>,
    pub(super) menu_srv: Option<ID3D11ShaderResourceView>,
    pub(super) bar_tex: Option<ID3D11Texture2D>,
    pub(super) bar_srv: Option<ID3D11ShaderResourceView>,
    pub(super) bar_hint_tex: Option<ID3D11Texture2D>,
    pub(super) bar_hint_srv: Option<ID3D11ShaderResourceView>,
    pub(super) kb_tex: Option<ID3D11Texture2D>,
    pub(super) kb_srv: Option<ID3D11ShaderResourceView>,
    pub(super) tools_tex: Option<ID3D11Texture2D>,
    pub(super) tools_srv: Option<ID3D11ShaderResourceView>,
    pub(super) tools_hint_tex: Option<ID3D11Texture2D>,
    pub(super) tools_hint_srv: Option<ID3D11ShaderResourceView>,
    pub(super) ui_ps: ID3D11PixelShader,
    pub(super) blend: ID3D11BlendState,
    pub(super) ui_depth: ID3D11DepthStencilState,
    pub(super) stats_srv: Option<ID3D11ShaderResourceView>,
    pub(super) stats_text: String,
}

pub(super) struct DesktopTex {
    pub(super) texture: ID3D11Texture2D,
    pub(super) view: ID3D11ShaderResourceView,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) format: DXGI_FORMAT,
}

impl Gpu {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let vs_blob = compile_shader(VS_SOURCE, pcstr(b"vs_main\0"), pcstr(b"vs_5_0\0"))?;
            let sky_vs_blob = compile_shader(SKY_VS_SOURCE, pcstr(b"vs_sky\0"), pcstr(b"vs_5_0\0"))?;
            let ps_blob = compile_shader(PS_SOURCE, pcstr(b"ps_main\0"), pcstr(b"ps_5_0\0"))?;
            let flat_ps_blob = compile_shader(FLAT_PS_SOURCE, pcstr(b"ps_flat\0"), pcstr(b"ps_5_0\0"))?;
            let beam_ps_blob = compile_shader(BEAM_PS_SOURCE, pcstr(b"ps_beam\0"), pcstr(b"ps_5_0\0"))?;
            let dot_ps_blob = compile_shader(DOT_PS_SOURCE, pcstr(b"ps_dot\0"), pcstr(b"ps_5_0\0"))?;
            let ui_ps_blob = compile_shader(UI_PS_SOURCE, pcstr(b"ps_ui\0"), pcstr(b"ps_5_0\0"))?;
            let sky_entries: [&[u8]; 4] = [
                b"ps_sky_sunrise\0",
                b"ps_sky_matrix\0",
                b"ps_sky_cyberpunk\0",
                b"ps_sky_forest\0",
            ];
            let sky_blobs: Vec<Result<Vec<u8>>> = std::thread::scope(|s| {
                let handles: Vec<_> = sky_entries
                    .iter()
                    .map(|&entry| {
                        s.spawn(move || {
                            let blob = compile_shader(SKY_PS_SOURCE, pcstr(entry), pcstr(b"ps_5_0\0"))?;
                            Ok(blob_bytes(&blob).to_vec())
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().expect("sky compile thread")).collect()
            });
            let vs_bytes = blob_bytes(&vs_blob);
            let mut vs = None;
            device.CreateVertexShader(vs_bytes, None::<&ID3D11ClassLinkage>, Some(&mut vs))?;
            let mut sky_vs = None;
            device.CreateVertexShader(blob_bytes(&sky_vs_blob), None::<&ID3D11ClassLinkage>, Some(&mut sky_vs))?;
            let mut ps = None;
            device.CreatePixelShader(blob_bytes(&ps_blob), None::<&ID3D11ClassLinkage>, Some(&mut ps))?;
            let mut flat_ps = None;
            device.CreatePixelShader(blob_bytes(&flat_ps_blob), None::<&ID3D11ClassLinkage>, Some(&mut flat_ps))?;
            let mut beam_ps = None;
            device.CreatePixelShader(blob_bytes(&beam_ps_blob), None::<&ID3D11ClassLinkage>, Some(&mut beam_ps))?;
            let mut dot_ps = None;
            device.CreatePixelShader(blob_bytes(&dot_ps_blob), None::<&ID3D11ClassLinkage>, Some(&mut dot_ps))?;
            let mut sky_ps_vec = Vec::with_capacity(4);
            for bytes in sky_blobs {
                let bytes = bytes?;
                let mut shader = None;
                device.CreatePixelShader(&bytes, None::<&ID3D11ClassLinkage>, Some(&mut shader))?;
                sky_ps_vec.push(shader.context("sky shader")?);
            }
            let sky_ps: [ID3D11PixelShader; 4] = sky_ps_vec.try_into().ok().context("sky shader count")?;
            let mut ui_ps = None;
            device.CreatePixelShader(blob_bytes(&ui_ps_blob), None::<&ID3D11ClassLinkage>, Some(&mut ui_ps))?;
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
            device.CreateInputLayout(&elements, vs_bytes, Some(&mut layout))?;
            let sample = panel_mesh(1.0, 1.0, 0.0);
            let panel_vb_cap = align16(std::mem::size_of::<PanelVertex>() * sample.vertices.len());
            let panel_ib_cap = align16(std::mem::size_of::<u32>() * sample.indices.len());
            let menu_v = unit_sheet();
            let menu_i = menu_indices();
            let menu_vb_cap = align16(std::mem::size_of_val(&menu_v));
            let menu_ib_cap = align16(std::mem::size_of_val(&menu_i));
            let panel_vb = dynamic_buffer(device, D3D11_BIND_VERTEX_BUFFER.0 as u32, panel_vb_cap)?;
            let panel_ib = dynamic_buffer(device, D3D11_BIND_INDEX_BUFFER.0 as u32, panel_ib_cap)?;
            let menu_vb = dynamic_buffer(device, D3D11_BIND_VERTEX_BUFFER.0 as u32, menu_vb_cap)?;
            let menu_ib = dynamic_buffer(device, D3D11_BIND_INDEX_BUFFER.0 as u32, menu_ib_cap)?;
            let sheet = menu_sheet_mesh(1.0, 1.0, 0.0, 1.0, 2.0);
            let sheet_vb_cap = align16(std::mem::size_of_val(sheet.vertices.as_slice()));
            let sheet_vb = dynamic_buffer(device, D3D11_BIND_VERTEX_BUFFER.0 as u32, sheet_vb_cap)?;
            let sheet_ib = static_buffer(device, D3D11_BIND_INDEX_BUFFER.0 as u32, pod_bytes(&sheet.indices))?;
            let sheet_index_count = sheet.indices.len() as u32;
            let quad_vb = dynamic_buffer(device, D3D11_BIND_VERTEX_BUFFER.0 as u32, menu_vb_cap)?;
            let (sky_vertices, sky_indices) = sky_sphere();
            let sky_vb = static_buffer(device, D3D11_BIND_VERTEX_BUFFER.0 as u32, pod_bytes(&sky_vertices))?;
            let sky_ib = static_buffer(device, D3D11_BIND_INDEX_BUFFER.0 as u32, pod_bytes(&sky_indices))?;
            let sky_index_count = sky_indices.len() as u32;
            let constant_desc = D3D11_BUFFER_DESC {
                ByteWidth: 64,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut constants = None;
            device.CreateBuffer(&constant_desc, None, Some(&mut constants))?;
            let sharpen_desc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut sharpen_cb = None;
            device.CreateBuffer(&sharpen_desc, None, Some(&mut sharpen_cb))?;
            // One mip on the desktop. Anisotropy filters that mip; MaxLOD 0
            // keeps the sampler from asking for a mip that is not there.
            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_ANISOTROPIC,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 16,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: 0.0,
            };
            let mut sampler = None;
            device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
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
            device.CreateRasterizerState(&raster_desc, Some(&mut raster))?;
            let depth_desc = D3D11_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D11_DEPTH_WRITE_MASK_ALL,
                DepthFunc: D3D11_COMPARISON_LESS_EQUAL,
                StencilEnable: false.into(),
                StencilReadMask: 0,
                StencilWriteMask: 0,
                FrontFace: D3D11_DEPTH_STENCILOP_DESC {
                    StencilFailOp: D3D11_STENCIL_OP_KEEP,
                    StencilDepthFailOp: D3D11_STENCIL_OP_KEEP,
                    StencilPassOp: D3D11_STENCIL_OP_KEEP,
                    StencilFunc: D3D11_COMPARISON_ALWAYS,
                },
                BackFace: D3D11_DEPTH_STENCILOP_DESC {
                    StencilFailOp: D3D11_STENCIL_OP_KEEP,
                    StencilDepthFailOp: D3D11_STENCIL_OP_KEEP,
                    StencilPassOp: D3D11_STENCIL_OP_KEEP,
                    StencilFunc: D3D11_COMPARISON_ALWAYS,
                },
            };
            let mut depth_state = None;
            device.CreateDepthStencilState(&depth_desc, Some(&mut depth_state))?;
            let mut ui_depth_desc = depth_desc;
            ui_depth_desc.DepthWriteMask = D3D11_DEPTH_WRITE_MASK_ZERO;
            let mut ui_depth = None;
            device.CreateDepthStencilState(&ui_depth_desc, Some(&mut ui_depth))?;
            let blend_desc = ui_blend_desc();
            let mut blend = None;
            device.CreateBlendState(&blend_desc, Some(&mut blend))?;
            Ok(Self {
                vs: vs.context("vertex shader")?,
                sky_vs: sky_vs.context("sky vertex shader")?,
                ps: ps.context("pixel shader")?,
                flat_ps: flat_ps.context("flat pixel shader")?,
                beam_ps: beam_ps.context("beam pixel shader")?,
                dot_ps: dot_ps.context("cursor dot shader")?,
                sky_ps,
                layout: layout.context("input layout")?,
                panel_vb,
                panel_ib,
                panel_vb_cap,
                panel_ib_cap,
                panel_index_count: sample.indices.len() as u32,
                menu_vb,
                menu_ib,
                menu_vb_cap,
                menu_ib_cap,
                menu_index_count: menu_i.len() as u32,
                sheet_vb,
                sheet_ib,
                sheet_vb_cap,
                sheet_index_count,
                quad_vb,
                sky_vb,
                sky_ib,
                sky_index_count,
                constants: constants.context("eye constants")?,
                sharpen_cb: sharpen_cb.context("sharpen constants")?,
                sampler: sampler.context("sampler")?,
                raster: raster.context("rasterizer")?,
                depth_state: depth_state.context("depth state")?,
                eyes: None,
                eye_w: 0,
                eye_h: 0,
                menu_tex: None,
                menu_srv: None,
                bar_tex: None,
                bar_srv: None,
                bar_hint_tex: None,
                bar_hint_srv: None,
                kb_tex: None,
                kb_srv: None,
                tools_tex: None,
                tools_srv: None,
                tools_hint_tex: None,
                tools_hint_srv: None,
                ui_ps: ui_ps.context("ui shader")?,
                blend: blend.context("ui blend")?,
                ui_depth: ui_depth.context("ui depth")?,
                stats_srv: None,
                stats_text: String::new(),
            })
        }
    }

    pub(super) fn set_eyes(&mut self, device: &ID3D11Device, width: u32, height: u32) -> Result<()> {
        let (left_tex, left_view) = color_target(device, width, height)?;
        let (right_tex, right_view) = color_target(device, width, height)?;
        let (left_depth, left_dsv) = depth_target(device, width, height)?;
        let (right_depth, right_dsv) = depth_target(device, width, height)?;
        self.eyes = Some([
            EyeTarget {
                texture: left_tex,
                view: left_view,
                depth: left_depth,
                depth_view: left_dsv,
                eye: sys::EVREye_Eye_Left,
            },
            EyeTarget {
                texture: right_tex,
                view: right_view,
                depth: right_depth,
                depth_view: right_dsv,
                eye: sys::EVREye_Eye_Right,
            },
        ]);
        self.eye_w = width;
        self.eye_h = height;
        Ok(())
    }

    pub(super) fn upload_menu_tex(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext, pixels: &[u8]) -> Result<()> {
        let expect = (crate::scene_menu::MENU_TEX_W * crate::scene_menu::MENU_TEX_H * 4) as usize;
        if pixels.len() != expect {
            bail!("menu bitmap is {} bytes", pixels.len());
        }
        if self.menu_srv.is_none() {
            let (texture, view) = menu_texture(device)?;
            self.menu_tex = Some(texture);
            self.menu_srv = Some(view);
        }
        let texture = self.menu_tex.as_ref().context("menu texture")?;
        unsafe {
            context.UpdateSubresource(
                texture,
                0,
                None,
                pixels.as_ptr() as *const _,
                crate::scene_menu::MENU_TEX_W * 4,
                0,
            );
        }
        Ok(())
    }

    pub(super) fn upload_bar(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext, pixels: &[u8]) -> Result<()> {
        let (width, height) = crate::scene_menu::bar_tex_size();
        let expect = (width * height * 4) as usize;
        if pixels.len() != expect {
            bail!("bar bitmap is {} bytes", pixels.len());
        }
        if self.bar_srv.is_none() {
            let (texture, view) = rgba_texture(device, width, height, pixels)?;
            self.bar_tex = Some(texture);
            self.bar_srv = Some(view);
            return Ok(());
        }
        let texture = self.bar_tex.as_ref().context("bar texture")?;
        unsafe {
            context.UpdateSubresource(texture, 0, None, pixels.as_ptr() as *const _, width * 4, 0);
        }
        Ok(())
    }

    pub(super) fn upload_bar_hint(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext, pixels: &[u8]) -> Result<()> {
        let (width, height) = crate::scene_menu::bar_tex_size();
        let expect = (width * height * 4) as usize;
        if pixels.len() != expect {
            bail!("bar hint bitmap is {} bytes", pixels.len());
        }
        if self.bar_hint_srv.is_none() {
            let (texture, view) = rgba_texture(device, width, height, pixels)?;
            self.bar_hint_tex = Some(texture);
            self.bar_hint_srv = Some(view);
            return Ok(());
        }
        let texture = self.bar_hint_tex.as_ref().context("bar hint texture")?;
        unsafe {
            context.UpdateSubresource(texture, 0, None, pixels.as_ptr() as *const _, width * 4, 0);
        }
        Ok(())
    }

    pub(super) fn upload_tools(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext, pixels: &[u8]) -> Result<()> {
        let (width, height) = crate::scene_widgets::tools_px();
        let expect = (width * height * 4) as usize;
        if pixels.len() != expect {
            bail!("tools bitmap is {} bytes", pixels.len());
        }
        if self.tools_srv.is_none() {
            let (texture, view) = rgba_texture(device, width, height, pixels)?;
            self.tools_tex = Some(texture);
            self.tools_srv = Some(view);
            return Ok(());
        }
        let texture = self.tools_tex.as_ref().context("tools texture")?;
        unsafe {
            context.UpdateSubresource(texture, 0, None, pixels.as_ptr() as *const _, width * 4, 0);
        }
        Ok(())
    }

    pub(super) fn upload_tools_hint(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext, pixels: &[u8]) -> Result<()> {
        let (width, height) = crate::scene_widgets::tools_px();
        let expect = (width * height * 4) as usize;
        if pixels.len() != expect {
            bail!("tools hint bitmap is {} bytes", pixels.len());
        }
        if self.tools_hint_srv.is_none() {
            let (texture, view) = rgba_texture(device, width, height, pixels)?;
            self.tools_hint_tex = Some(texture);
            self.tools_hint_srv = Some(view);
            return Ok(());
        }
        let texture = self.tools_hint_tex.as_ref().context("tools hint texture")?;
        unsafe {
            context.UpdateSubresource(texture, 0, None, pixels.as_ptr() as *const _, width * 4, 0);
        }
        Ok(())
    }

    pub(super) fn upload_keyboard(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext, pixels: &[u8]) -> Result<()> {
        let expect = (crate::scene_keyboard::TEX_W * crate::scene_keyboard::TEX_H * 4) as usize;
        if pixels.len() != expect {
            bail!("keyboard bitmap is {} bytes", pixels.len());
        }
        if self.kb_srv.is_none() {
            let (texture, view) = keyboard_texture(device)?;
            self.kb_tex = Some(texture);
            self.kb_srv = Some(view);
        }
        let texture = self.kb_tex.as_ref().context("keyboard texture")?;
        unsafe {
            context.UpdateSubresource(
                texture,
                0,
                None,
                pixels.as_ptr() as *const _,
                crate::scene_keyboard::TEX_W * 4,
                0,
            );
        }
        Ok(())
    }
}

pub(super) fn color_target(device: &ID3D11Device, width: u32, height: u32) -> Result<(ID3D11Texture2D, ID3D11RenderTargetView)> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32 | D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.context("eye target")?;
        let mut view = None;
        device.CreateRenderTargetView(&texture, None, Some(&mut view))?;
        Ok((texture, view.context("eye view")?))
    }
}

pub(super) fn depth_target(device: &ID3D11Device, width: u32, height: u32) -> Result<(ID3D11Texture2D, ID3D11DepthStencilView)> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_D32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.context("eye depth")?;
        let mut view = None;
        device.CreateDepthStencilView(&texture, None, Some(&mut view))?;
        Ok((texture, view.context("eye depth view")?))
    }
}

pub(super) fn copy_desktop(capture: &Capture, frame: &ID3D11Texture2D, slot: Option<DesktopTex>) -> Result<DesktopTex> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { frame.GetDesc(&mut desc) };
    let reuse = slot.as_ref().is_some_and(|tex| {
        tex.width == desc.Width && tex.height == desc.Height && tex.format == desc.Format
    });
    let slot = if reuse {
        slot.context("desktop copy")?
    } else {
        desktop_texture(&capture.device, desc.Width, desc.Height, desc.Format)?
    };
    unsafe {
        capture.context.CopyResource(&slot.texture, frame);
    }
    Ok(slot)
}

pub(super) fn desktop_texture(device: &ID3D11Device, width: u32, height: u32, format: DXGI_FORMAT) -> Result<DesktopTex> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width.max(1),
            Height: height.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            // Render target so the cursor can be drawn into the copy.
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.context("desktop copy")?;
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        Ok(DesktopTex {
            texture,
            view: view.context("desktop view")?,
            width,
            height,
            format,
        })
    }
}
pub(super) fn compile_shader(source: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let compiled = D3DCompile(
            source.as_ptr() as *const _,
            source.len(),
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
            let detail = errors.as_ref().map(blob_text).unwrap_or_default();
            bail!("shader compile: {err} {detail}");
        }
        code.context("shader blob")
    }
}

pub(super) fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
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

pub(super) fn blob_text(blob: &ID3DBlob) -> String {
    String::from_utf8_lossy(blob_bytes(blob)).trim_end_matches('\0').trim().to_string()
}
pub(super) fn dynamic_buffer(device: &ID3D11Device, bind: u32, bytes: u32) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes.max(16),
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: bind,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut buffer = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer))? };
    buffer.context("dynamic buffer")
}

fn rgba_texture(device: &ID3D11Device, width: u32, height: u32, pixels: &[u8]) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    if pixels.len() != (width * height * 4) as usize {
        bail!("rgba texture is {} bytes", pixels.len());
    }
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const _,
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, Some(&init), Some(&mut texture))?;
        let texture = texture.context("rgba texture")?;
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        Ok((texture, view.context("rgba view")?))
    }
}

pub(super) fn keyboard_texture(device: &ID3D11Device) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: crate::scene_keyboard::TEX_W,
            Height: crate::scene_keyboard::TEX_H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.context("keyboard texture")?;
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        Ok((texture, view.context("keyboard view")?))
    }
}

pub(super) fn menu_texture(device: &ID3D11Device) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: crate::scene_menu::MENU_TEX_W,
            Height: crate::scene_menu::MENU_TEX_H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.context("menu texture")?;
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        Ok((texture, view.context("menu view")?))
    }
}

pub(super) fn write_dynamic(context: &ID3D11DeviceContext, buffer: &ID3D11Buffer, cap: u32, bytes: &[u8]) -> Result<()> {
    if bytes.len() > cap as usize {
        bail!("dynamic buffer is {cap} bytes, write is {}", bytes.len());
    }
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
        if mapped.pData.is_null() {
            context.Unmap(buffer, 0);
            bail!("dynamic buffer map returned no pointer");
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.pData as *mut u8, bytes.len());
        context.Unmap(buffer, 0);
    }
    Ok(())
}

pub(super) fn pod_bytes<T>(items: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(items.as_ptr() as *const u8, std::mem::size_of_val(items)) }
}

pub(super) fn align16(n: usize) -> u32 {
    ((n + 15) & !15) as u32
}
/// Centred unit quad in panel axes. `v = 0` is the top of the bitmap.
/// `slide_menu_model` scales and places this quad.
pub(super) fn unit_sheet() -> [PanelVertex; 4] {
    [
        PanelVertex { pos: [-0.5, -0.5, 0.0], uv: [0.0, 1.0] },
        PanelVertex { pos: [-0.5, 0.5, 0.0], uv: [0.0, 0.0] },
        PanelVertex { pos: [0.5, -0.5, 0.0], uv: [1.0, 1.0] },
        PanelVertex { pos: [0.5, 0.5, 0.0], uv: [1.0, 0.0] },
    ]
}

pub(super) fn static_buffer(device: &ID3D11Device, bind: u32, bytes: &[u8]) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes.len().max(4) as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: bytes.as_ptr() as *const _,
        SysMemPitch: 0,
        SysMemSlicePitch: 0,
    };
    let mut buffer = None;
    unsafe { device.CreateBuffer(&desc, Some(std::ptr::addr_of!(init)), Some(&mut buffer))? };
    buffer.context("static buffer")
}

fn ui_blend_desc() -> D3D11_BLEND_DESC {
    let mut target = D3D11_RENDER_TARGET_BLEND_DESC::default();
    target.BlendEnable = true.into();
    target.SrcBlend = D3D11_BLEND_SRC_ALPHA;
    target.DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
    target.BlendOp = D3D11_BLEND_OP_ADD;
    target.SrcBlendAlpha = D3D11_BLEND_ONE;
    target.DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
    target.BlendOpAlpha = D3D11_BLEND_OP_ADD;
    target.RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0] = target;
    desc
}

pub(super) fn stats_texture(device: &ID3D11Device, pixels: &[u8]) -> Result<ID3D11ShaderResourceView> {
    const W: u32 = 512;
    const H: u32 = 64;
    if pixels.len() != (W * H * 4) as usize {
        bail!("stats label is {} bytes", pixels.len());
    }
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const _,
            SysMemPitch: W * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, Some(std::ptr::addr_of!(init)), Some(&mut texture))?;
        let texture = texture.context("stats label")?;
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        view.context("stats label view")
    }
}
