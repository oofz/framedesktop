//! D3D11 Game Look post-process pass for the SteamVR scene (parity with
//! `crates/client/src/gamepass.rs` + `gameshader.rs`).
//!
//! When `look.mix <= 0.0` this pass is bypassed completely: no offscreen
//! textures are allocated and the main desktop panel uses the untouched
//! single-pass `ps_main` shader. When active (`look.mix > 0.0`), four tiny
//! `R16G16B16A16_FLOAT` passes (quarter-res prefilter, eighth-res dual-filter
//! downsample, two eighth-res dual-filter blur passes) run once per frame
//! before drawing both eyes, and the main panel samples the full-resolution
//! desktop texture alongside the blurred eighth-res base.

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC};

use crate::gamelook::Look;

use super::gpu::{blob_bytes, compile_shader, DesktopTex};
use super::session::pcstr;

const GAME_LOOK_HLSL: &str = r#"
cbuffer LookCB : register(b2)
{
    float4 look0; // sharpen, gamma, mix, black
    float4 look1; // contrast, shoulder, vibrance, saturation
    float4 look2; // skin, clarity, clarity_core, clarity_clamp
    float4 look3; // bloom, bloom_threshold, bloom_knee, grain
    float4 look4; // frame, 0, 0, 0
};

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

struct FsOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

FsOut vs_fullscreen(uint id : SV_VertexID)
{
    FsOut output;
    float2 uv = float2((id == 1) ? 2.0 : 0.0, (id == 2) ? 2.0 : 0.0);
    output.uv = uv;
    output.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return output;
}

Texture2D src_tex : register(t0);
Texture2D base_tex : register(t1);
SamplerState main_samp : register(s0);
SamplerState linear_samp : register(s1);

float4 ps_prefilter(FsOut input) : SV_Target
{
    uint tw, th;
    src_tex.GetDimensions(tw, th);
    float2 t = 1.0 / max(float2(tw, th), float2(1.0, 1.0));
    float3 rgb = (
        src_tex.SampleLevel(main_samp, input.uv + float2(-t.x, -t.y), 0.0).rgb +
        src_tex.SampleLevel(main_samp, input.uv + float2( t.x, -t.y), 0.0).rgb +
        src_tex.SampleLevel(main_samp, input.uv + float2(-t.x,  t.y), 0.0).rgb +
        src_tex.SampleLevel(main_samp, input.uv + float2( t.x,  t.y), 0.0).rgb
    ) * 0.25;
    rgb = max(rgb, 0.0);
    float y = dot(rgb, LUMA);
    float bright = max(max(rgb.r, rgb.g), rgb.b);
    float threshold = look3.y;
    float knee = max(look3.z, 1e-4);
    float soft = clamp(bright - threshold + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee);
    float weight = max(soft, bright - threshold) / max(bright, 1e-4);
    return float4(rgb * weight, y);
}

float4 tap_src(float2 uv, float2 o)
{
    return src_tex.SampleLevel(main_samp, uv + o, 0.0);
}

// Dual-filter downsample: half resolution, centre plus four diagonal corners.
float4 ps_down(FsOut input) : SV_Target
{
    uint tw, th;
    src_tex.GetDimensions(tw, th);
    float2 o = 1.0 / max(float2(tw, th), float2(1.0, 1.0));
    float4 sum = tap_src(input.uv, float2(0.0, 0.0)) * 4.0;
    sum += tap_src(input.uv, float2(-o.x, -o.y)) + tap_src(input.uv, float2(o.x, -o.y));
    sum += tap_src(input.uv, float2(-o.x,  o.y)) + tap_src(input.uv, float2(o.x,  o.y));
    return sum / 8.0;
}

// Dual-filter upsample kernel, run at the same resolution as a wide blur.
float4 ps_blur(FsOut input) : SV_Target
{
    uint tw, th;
    src_tex.GetDimensions(tw, th);
    float2 o = 1.0 / max(float2(tw, th), float2(1.0, 1.0));
    float4 sum = tap_src(input.uv, float2(-2.0 * o.x, 0.0)) + tap_src(input.uv, float2(2.0 * o.x, 0.0));
    sum += tap_src(input.uv, float2(0.0, -2.0 * o.y)) + tap_src(input.uv, float2(0.0, 2.0 * o.y));
    sum += (tap_src(input.uv, float2(-o.x, -o.y)) + tap_src(input.uv, float2(o.x, -o.y))) * 2.0;
    sum += (tap_src(input.uv, float2(-o.x,  o.y)) + tap_src(input.uv, float2(o.x,  o.y))) * 2.0;
    return sum / 12.0;
}

float s_curve(float x, float c)
{
    float t = saturate(x);
    float s = t * t * (3.0 - 2.0 * t);
    return x + (s - t) * c;
}

float3 shoulder_fn(float3 rgb, float start)
{
    float m = max(max(rgb.r, rgb.g), rgb.b);
    float width = max(2.0 * (1.0 - start), 1e-4);
    float u = saturate((m - start) / width);
    float mapped = start + (1.0 - start) * u * (2.0 - u);
    float ratio = (m > start) ? (mapped / max(m, 1e-4)) : 1.0;
    return rgb * ratio;
}

float skin_mask(float2 chroma)
{
    float2 d = (chroma - float2(-0.102, 0.098)) / float2(0.098, 0.078);
    return 1.0 - smoothstep(0.6, 1.0, length(d));
}

float3 vibrance_fn(float3 rgb, float amount)
{
    float l = dot(rgb, LUMA);
    float sat = max(max(rgb.r, rgb.g), rgb.b) - min(min(rgb.r, rgb.g), rgb.b);
    return lerp(float3(l, l, l), rgb, 1.0 + amount * (1.0 - sign(amount) * sat));
}

float hash12(float2 p)
{
    float3 p3 = frac(float3(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 ps_desktop_look(PsIn input) : SV_Target
{
    uint tw, th;
    src_tex.GetDimensions(tw, th);
    float2 dims = max(float2(tw, th), float2(1.0, 1.0));
    float2 texel = 1.0 / dims;
    float2 uv = input.uv;
    float3 c = src_tex.Sample(main_samp, uv).rgb;
    float3 avg = (
        src_tex.Sample(main_samp, uv + float2(texel.x, 0.0)).rgb +
        src_tex.Sample(main_samp, uv + float2(-texel.x, 0.0)).rgb +
        src_tex.Sample(main_samp, uv + float2(0.0, texel.y)).rgb +
        src_tex.Sample(main_samp, uv + float2(0.0, -texel.y)).rgb
    ) * 0.25;
    float3 sharp = max(c + (c - avg) * saturate(look0.x), 0.0);

    float y_raw = dot(c, LUMA);
    float2 chroma = float2((c.b - y_raw) / 1.8556, (c.r - y_raw) / 1.5748);
    float4 base = base_tex.SampleLevel(linear_samp, uv, 0.0);

    float black = look0.w;
    float3 rgb = max(sharp - black, 0.0) / max(1.0 - black, 1e-3);

    float detail = y_raw - base.a;
    float cored = sign(detail) * max(abs(detail) - look2.z, 0.0);
    float l0 = saturate(dot(rgb, LUMA));
    float mid = 4.0 * l0 * (1.0 - l0);
    rgb += clamp(cored * look2.y, -look2.w, look2.w) * mid;

    float l1 = dot(rgb, LUMA);
    rgb += s_curve(l1, look1.x) - l1;
    rgb = vibrance_fn(rgb, look1.z * (1.0 - look2.x * skin_mask(chroma)));
    float l2 = dot(rgb, LUMA);
    rgb = lerp(float3(l2, l2, l2), rgb, look1.w);
    rgb += base.rgb * look3.x;
    rgb = shoulder_fn(rgb, look1.y);

    float2 cell = floor(uv * dims);
    float2 seed = float2(look4.x * 7.13, look4.x * 3.71);
    float n = hash12(cell + seed) + hash12(cell.yx + seed.yx + float2(19.19, 19.19)) - 1.0;
    float l3 = saturate(dot(rgb, LUMA));
    rgb += n * look3.w * 4.0 * l3 * (1.0 - l3);

    float3 blended = lerp(sharp, rgb, saturate(look0.z));
    float g = look0.y < 0.05 ? 1.0 : look0.y;
    return float4(saturate(pow(max(blended, 0.0), 1.0 / g)), 1.0);
}
"#;

struct HalfTarget {
    _texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

struct Targets {
    src_w: u32,
    src_h: u32,
    quarter: HalfTarget,
    eighth_a: HalfTarget,
    eighth_b: HalfTarget,
}

pub(super) struct GameLookPass {
    fs_vs: ID3D11VertexShader,
    prefilter_ps: ID3D11PixelShader,
    down_ps: ID3D11PixelShader,
    blur_ps: ID3D11PixelShader,
    pub(super) composite_ps: ID3D11PixelShader,
    pub(super) look_cb: ID3D11Buffer,
    pub(super) linear_sampler: ID3D11SamplerState,
    targets: Option<Targets>,
}

impl GameLookPass {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let fs_vs_blob = compile_shader(GAME_LOOK_HLSL, pcstr(b"vs_fullscreen\0"), pcstr(b"vs_5_0\0"))?;
            let prefilter_blob = compile_shader(GAME_LOOK_HLSL, pcstr(b"ps_prefilter\0"), pcstr(b"ps_5_0\0"))?;
            let down_blob = compile_shader(GAME_LOOK_HLSL, pcstr(b"ps_down\0"), pcstr(b"ps_5_0\0"))?;
            let blur_blob = compile_shader(GAME_LOOK_HLSL, pcstr(b"ps_blur\0"), pcstr(b"ps_5_0\0"))?;
            let comp_blob = compile_shader(GAME_LOOK_HLSL, pcstr(b"ps_desktop_look\0"), pcstr(b"ps_5_0\0"))?;

            let mut fs_vs = None;
            device.CreateVertexShader(blob_bytes(&fs_vs_blob), None::<&ID3D11ClassLinkage>, Some(&mut fs_vs))?;
            let mut prefilter_ps = None;
            device.CreatePixelShader(blob_bytes(&prefilter_blob), None::<&ID3D11ClassLinkage>, Some(&mut prefilter_ps))?;
            let mut down_ps = None;
            device.CreatePixelShader(blob_bytes(&down_blob), None::<&ID3D11ClassLinkage>, Some(&mut down_ps))?;
            let mut blur_ps = None;
            device.CreatePixelShader(blob_bytes(&blur_blob), None::<&ID3D11ClassLinkage>, Some(&mut blur_ps))?;
            let mut composite_ps = None;
            device.CreatePixelShader(blob_bytes(&comp_blob), None::<&ID3D11ClassLinkage>, Some(&mut composite_ps))?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<[f32; 20]>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut look_cb = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut look_cb))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: 0.0,
            };
            let mut linear_sampler = None;
            device.CreateSamplerState(&samp_desc, Some(&mut linear_sampler))?;

            Ok(Self {
                fs_vs: fs_vs.context("game look vs")?,
                prefilter_ps: prefilter_ps.context("game look prefilter")?,
                down_ps: down_ps.context("game look down")?,
                blur_ps: blur_ps.context("game look blur")?,
                composite_ps: composite_ps.context("game look composite")?,
                look_cb: look_cb.context("game look cb")?,
                linear_sampler: linear_sampler.context("game look sampler")?,
                targets: None,
            })
        }
    }

    /// Run the four tiny prefilter/blur passes once for this frame and return
    /// the eighth-res blurred base SRV (`RGB = bloom`, `A = blurred luma`).
    pub(super) fn prepare(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        desktop: &DesktopTex,
        look: &Look,
    ) -> Result<ID3D11ShaderResourceView> {
        let reuse = self
            .targets
            .as_ref()
            .is_some_and(|t| t.src_w == desktop.width && t.src_h == desktop.height);
        if !reuse {
            let ((qw, qh), (ew, eh)) = pyramid_sizes(desktop.width, desktop.height);
            self.targets = Some(Targets {
                src_w: desktop.width,
                src_h: desktop.height,
                quarter: half_target(device, qw, qh)?,
                eighth_a: half_target(device, ew, eh)?,
                eighth_b: half_target(device, ew, eh)?,
            });
        }
        let targets = self.targets.as_ref().context("game look targets")?;
        let packed = pack_look(look);

        unsafe {
            context.UpdateSubresource(&self.look_cb, 0, None, packed.as_ptr() as *const _, 0, 0);
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.fs_vs, None);
            context.OMSetBlendState(None, None, 0xffff_ffff);
            context.OMSetDepthStencilState(None, 0);
            context.PSSetConstantBuffers(2, Some(&[Some(self.look_cb.clone())]));
            context.PSSetSamplers(0, Some(&[Some(self.linear_sampler.clone())]));

            run_pass(context, &targets.quarter, &desktop.view, &self.prefilter_ps);
            run_pass(context, &targets.eighth_a, &targets.quarter.srv, &self.down_ps);
            run_pass(context, &targets.eighth_b, &targets.eighth_a.srv, &self.blur_ps);
            run_pass(context, &targets.eighth_a, &targets.eighth_b.srv, &self.blur_ps);

            context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            context.PSSetShaderResources(0, Some(&[None]));
        }

        Ok(targets.eighth_a.srv.clone())
    }
}

unsafe fn run_pass(
    context: &ID3D11DeviceContext,
    dst: &HalfTarget,
    src: &ID3D11ShaderResourceView,
    ps: &ID3D11PixelShader,
) {
    // Clear SRV slot 0 before binding dst as RTV to prevent read-while-write hazards.
    context.PSSetShaderResources(0, Some(&[None]));
    context.OMSetRenderTargets(Some(&[Some(dst.rtv.clone())]), None::<&ID3D11DepthStencilView>);
    context.RSSetViewports(Some(&[D3D11_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: dst.width as f32,
        Height: dst.height as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }]));
    context.PSSetShader(ps, None);
    context.PSSetShaderResources(0, Some(&[Some(src.clone())]));
    context.Draw(3, 0);
}

fn half_target(device: &ID3D11Device, width: u32, height: u32) -> Result<HalfTarget> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width.max(1),
            Height: height.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.context("game look half target")?;
        let mut rtv = None;
        device.CreateRenderTargetView(&texture, None, Some(&mut rtv))?;
        let mut srv = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut srv))?;
        Ok(HalfTarget {
            _texture: texture,
            rtv: rtv.context("game look rtv")?,
            srv: srv.context("game look srv")?,
            width: width.max(1),
            height: height.max(1),
        })
    }
}

fn pyramid_sizes(src_w: u32, src_h: u32) -> ((u32, u32), (u32, u32)) {
    let qw = (src_w / 4).max(1);
    let qh = (src_h / 4).max(1);
    let ew = (qw / 2).max(1);
    let eh = (qh / 2).max(1);
    ((qw, qh), (ew, eh))
}

fn pack_look(look: &Look) -> [f32; 20] {
    [
        look.sharpen,
        look.gamma,
        look.mix,
        look.black,
        look.contrast,
        look.shoulder,
        look.vibrance,
        look.saturation,
        look.skin,
        look.clarity,
        look.clarity_core,
        look.clarity_clamp,
        look.bloom,
        look.bloom_threshold,
        look.bloom_knee,
        look.grain,
        look.frame,
        0.0,
        0.0,
        0.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_look_hlsl_shaders_compile() {
        compile_shader(GAME_LOOK_HLSL, pcstr(b"vs_fullscreen\0"), pcstr(b"vs_5_0\0"))
            .expect("vs_fullscreen");
        for (entry, label) in [
            (b"ps_prefilter\0".as_slice(), "ps_prefilter"),
            (b"ps_down\0".as_slice(), "ps_down"),
            (b"ps_blur\0".as_slice(), "ps_blur"),
            (b"ps_desktop_look\0".as_slice(), "ps_desktop_look"),
        ] {
            compile_shader(GAME_LOOK_HLSL, pcstr(entry), pcstr(b"ps_5_0\0")).expect(label);
        }
    }

    #[test]
    fn pyramid_sizes_scale_and_clamp() {
        assert_eq!(pyramid_sizes(3440, 1440), ((860, 360), (430, 180)));
        assert_eq!(pyramid_sizes(1920, 1080), ((480, 270), (240, 135)));
        assert_eq!(pyramid_sizes(1, 1), ((1, 1), (1, 1)));
    }

    #[test]
    fn pack_look_matches_hlsl_layout() {
        let look = Look {
            sharpen: 0.45,
            gamma: 1.1,
            mix: 0.75,
            frame: 42.0,
            ..Look::default()
        };
        let packed = pack_look(&look);
        assert_eq!(packed[0], 0.45);
        assert_eq!(packed[1], 1.1);
        assert_eq!(packed[2], 0.75);
        assert_eq!(packed[3], look.black);
        assert_eq!(packed[12], look.bloom);
        assert_eq!(packed[16], 42.0);
        assert_eq!(packed[19], 0.0);
    }
}
