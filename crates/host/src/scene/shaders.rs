//! Desktop, flat color, cursor dot, and UI shaders.
//! Sky-dome environment themes live in `sky_shaders`.

pub(super) use super::sky_shaders::{SKY_PS_SOURCE, SKY_VS_SOURCE};
pub(super) use super::sky_shaders_more::SKY_PS_MORE_SOURCE;

/// Ordered sky-dome theme shaders matching `scene_menu` indices `1..THEME_COUNT`.
pub(super) const SKY_SHADER_COUNT: usize = 9;
pub(super) const SKY_SHADER_SPECS: [(&str, &[u8], &str); SKY_SHADER_COUNT] = [
    (SKY_PS_SOURCE, b"ps_sky_sunrise\0", "ps_sky_sunrise"),
    (SKY_PS_SOURCE, b"ps_sky_matrix\0", "ps_sky_matrix"),
    (SKY_PS_SOURCE, b"ps_sky_cyberpunk\0", "ps_sky_cyberpunk"),
    (SKY_PS_SOURCE, b"ps_sky_forest\0", "ps_sky_forest"),
    (SKY_PS_MORE_SOURCE, b"ps_sky_space\0", "ps_sky_space"),
    (SKY_PS_MORE_SOURCE, b"ps_sky_deep_sea\0", "ps_sky_deep_sea"),
    (SKY_PS_MORE_SOURCE, b"ps_sky_lanterns\0", "ps_sky_lanterns"),
    (SKY_PS_MORE_SOURCE, b"ps_sky_cloud_sea\0", "ps_sky_cloud_sea"),
    (SKY_PS_MORE_SOURCE, b"ps_sky_zen_garden\0", "ps_sky_zen_garden"),
];

pub(super) const VS_SOURCE: &str = r#"
cbuffer Eye : register(b0)
{
    float4x4 view_proj;
};

struct VsIn
{
    float3 pos : POSITION;
    float2 uv : TEXCOORD0;
};

struct VsOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

VsOut vs_main(VsIn input)
{
    VsOut output;
    output.pos = mul(view_proj, float4(input.pos, 1));
    output.uv = input.uv;
    return output;
}
"#;

pub(super) const PS_SOURCE: &str = r#"
cbuffer Sharpen : register(b1)
{
    float4 params;
};

Texture2D desktop_tex : register(t0);
SamplerState desktop_samp : register(s0);

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 ps_main(PsIn input) : SV_Target
{
    uint tw, th;
    desktop_tex.GetDimensions(tw, th);
    float2 texel = 1.0 / max(float2(tw, th), float2(1.0, 1.0));
    float2 uv = input.uv;
    float4 c = desktop_tex.Sample(desktop_samp, uv);
    float4 avg = (
        desktop_tex.Sample(desktop_samp, uv + float2(texel.x, 0.0)) +
        desktop_tex.Sample(desktop_samp, uv + float2(-texel.x, 0.0)) +
        desktop_tex.Sample(desktop_samp, uv + float2(0.0, texel.y)) +
        desktop_tex.Sample(desktop_samp, uv + float2(0.0, -texel.y))
    ) * 0.25;
    float3 sharp = max(c.rgb + (c.rgb - avg.rgb) * params.x, 0.0);
    float g = params.y < 0.05 ? 1.0 : params.y;
    return float4(saturate(pow(sharp, 1.0 / g)), 1.0);
}
"#;

pub(super) const UI_PS_SOURCE: &str = r#"
cbuffer Sharpen : register(b1)
{
    float4 params;
};

Texture2D ui_tex : register(t0);
SamplerState ui_samp : register(s0);

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 ps_ui(PsIn input) : SV_Target
{
    float4 c = ui_tex.Sample(ui_samp, input.uv);
    float a = params.x > 0.0 ? params.x : 1.0;
    return float4(c.rgb, c.a * a);
}
"#;

pub(super) const FLAT_PS_SOURCE: &str = r#"
cbuffer Sharpen : register(b1)
{
    float4 params;
};

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 ps_flat(PsIn input) : SV_Target
{
    float shade = lerp(0.72, 1.0, saturate(input.uv.y));
    return float4(params.rgb * shade, params.a);
}
"#;

pub(super) const BEAM_PS_SOURCE: &str = r#"
cbuffer Sharpen : register(b1)
{
    float4 params;
};

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 ps_beam(PsIn input) : SV_Target
{
    float u = abs(input.uv.y * 2.0 - 1.0);
    float edge = 1.0 - smoothstep(0.45, 1.0, u);
    float core = 1.0 - smoothstep(0.0, 0.65, u);
    float fade = input.uv.x < 0.20 ? lerp(0.12, 1.0, saturate(input.uv.x / 0.20)) : 1.0;
    float3 col = lerp(params.rgb, float3(0.95, 0.91, 1.0), core);
    return float4(col, params.a * edge * fade);
}
"#;

pub(super) const DOT_PS_SOURCE: &str = r#"
struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 ps_dot(PsIn input) : SV_Target
{
    float2 q = input.uv * 2.0 - 1.0;
    float d = length(q);
    clip(1.0 - d);
    float core = smoothstep(0.55, 0.0, d);
    float edge = smoothstep(1.0, 0.86, d);
    float3 col = lerp(float3(0.60, 0.48, 1.0), float3(0.96, 0.93, 1.0), core);
    return float4(col, edge * 0.92);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shader_keeps_its_entry_point() {
        assert!(VS_SOURCE.contains("vs_main"));
        assert!(SKY_VS_SOURCE.contains("vs_sky"));
        assert!(PS_SOURCE.contains("ps_main"));
        assert!(UI_PS_SOURCE.contains("ps_ui"));
        assert!(FLAT_PS_SOURCE.contains("ps_flat"));
        assert!(BEAM_PS_SOURCE.contains("ps_beam"));
        assert!(DOT_PS_SOURCE.contains("ps_dot"));
        assert!(SKY_PS_SOURCE.contains("ps_sky_sunrise"));
        assert!(SKY_PS_SOURCE.contains("ps_sky_matrix"));
        assert!(SKY_PS_SOURCE.contains("ps_sky_cyberpunk"));
        assert!(SKY_PS_SOURCE.contains("ps_sky_forest"));
        assert!(SKY_PS_SOURCE.contains("matrix_rain"));
        assert!(SKY_PS_SOURCE.contains("forest_night"));
        assert!(SKY_PS_MORE_SOURCE.contains("ps_sky_space"));
        assert!(SKY_PS_MORE_SOURCE.contains("ps_sky_deep_sea"));
        assert!(SKY_PS_MORE_SOURCE.contains("ps_sky_lanterns"));
        assert!(SKY_PS_MORE_SOURCE.contains("ps_sky_cloud_sea"));
        assert!(SKY_PS_MORE_SOURCE.contains("ps_sky_zen_garden"));
        assert_eq!(SKY_SHADER_COUNT + 1, crate::scene_menu::THEME_COUNT as usize);
        assert!(PS_SOURCE.contains("1.0 / g"));
    }

    #[test]
    fn scene_pixel_shaders_compile() {
        super::super::gpu::compile_shader(
            SKY_VS_SOURCE,
            super::super::session::pcstr(b"vs_sky\0"),
            super::super::session::pcstr(b"vs_5_0\0"),
        )
        .expect("vs_sky");
        for (source, entry, label) in [
            (UI_PS_SOURCE, b"ps_ui\0".as_slice(), "ps_ui"),
            (BEAM_PS_SOURCE, b"ps_beam\0".as_slice(), "ps_beam"),
            (DOT_PS_SOURCE, b"ps_dot\0".as_slice(), "ps_dot"),
        ]
        .into_iter()
        .chain(SKY_SHADER_SPECS)
        {
            super::super::gpu::compile_shader(
                source,
                super::super::session::pcstr(entry),
                super::super::session::pcstr(b"ps_5_0\0"),
            )
            .expect(label);
        }
    }
}
