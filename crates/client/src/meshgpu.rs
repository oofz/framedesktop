#![cfg(target_os = "linux")]
//! Eye-pass mesh pipelines (A2): vertex-input variants of the desktop
//! shaders. The vertex stage takes clip-space positions computed on
//! the CPU (`meshpass`) plus continuous UVs; the fragment stages are
//! the same texture sampling as the quad path, minus the quad's UV
//! flip (the mesh samples the desktop texture directly).
//!
//! Kept out of `layer.rs` so the GPU module stays split by concern:
//! this file owns mesh shader source and pipeline construction only.

use anyhow::{Context, Result};
use ash::vk;

/// Floats per mesh vertex: clip `xyzw` + `uv`.
pub const VERTEX_FLOATS: usize = 6;
/// Bytes per mesh vertex.
pub const VERTEX_STRIDE: u32 = (VERTEX_FLOATS * 4) as u32;

const MESH_COMMON_VS: &str = r#"
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
@vertex
fn vs(@location(0) clip: vec4<f32>, @location(1) uv: vec2<f32>) -> VsOut {
  var out: VsOut;
  out.pos = clip;
  out.uv = uv;
  return out;
}
"#;

const MESH_RGBA_WGSL: &str = r#"
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@vertex
fn vs(@location(0) clip: vec4<f32>, @location(1) uv: vec2<f32>) -> VsOut {
  var out: VsOut;
  out.pos = clip;
  out.uv = uv;
  return out;
}
@fragment
fn fs_rgba(in: VsOut) -> @location(0) vec4<f32> {
  return textureSample(tex, samp, in.uv);
}
"#;

const MESH_NV12_WGSL: &str = r#"
struct Picture {
  sharpen: f32,
  gamma: f32,
}
var<push_constant> picture: Picture;
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@vertex
fn vs(@location(0) clip: vec4<f32>, @location(1) uv: vec2<f32>) -> VsOut {
  var out: VsOut;
  out.pos = clip;
  out.uv = uv;
  return out;
}
fn bt709(in: VsOut) -> vec3<f32> {
  // Full-range BT.709 end to end, with the quad path's neighbour-tap
  // luma sharpen (0.4). No UV flip: the mesh carries panel-true UVs.
  // Sampled at LOD 0; the eye buffer resamples this only when the
  // panel is actually curved.
  let dims = vec2<f32>(textureDimensions(y_tex));
  let texel = 1.0 / max(dims, vec2<f32>(1.0));
  let y = textureSample(y_tex, samp, in.uv).r;
  let y_l = textureSample(y_tex, samp, in.uv - vec2<f32>(texel.x, 0.0)).r;
  let y_r = textureSample(y_tex, samp, in.uv + vec2<f32>(texel.x, 0.0)).r;
  let y_u = textureSample(y_tex, samp, in.uv - vec2<f32>(0.0, texel.y)).r;
  let y_d = textureSample(y_tex, samp, in.uv + vec2<f32>(0.0, texel.y)).r;
  let avg = (y_l + y_r + y_u + y_d) * 0.25;
  // Same single saturate as the quad shader: grade() clamps after gamma.
  let yy = max(y + (y - avg) * clamp(picture.sharpen, 0.0, 1.0), 0.0);
  let uvv = textureSample(uv_tex, samp, in.uv).rg;
  let u = uvv.r - 128.0 / 255.0;
  let v = uvv.g - 128.0 / 255.0;
  let r = yy + 1.5748 * v;
  let g = yy - 0.1873 * u - 0.4681 * v;
  let b = yy + 1.8556 * u;
  return vec3<f32>(r, g, b);
}
fn grade(rgb: vec3<f32>) -> vec3<f32> {
  let g = select(picture.gamma, 1.0, picture.gamma < 0.05);
  return clamp(pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / max(g, 0.05))), vec3<f32>(0.0), vec3<f32>(1.0));
}
@fragment
fn fs_nv12(in: VsOut) -> @location(0) vec4<f32> {
  return vec4<f32>(grade(bt709(in)), 1.0);
}
@fragment
fn fs_nv12_srgb(in: VsOut) -> @location(0) vec4<f32> {
  let c = grade(bt709(in));
  let lo = c / 12.92;
  let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
  return vec4<f32>(select(hi, lo, c <= vec3<f32>(0.04045)), 1.0);
}
"#;

fn spirv(wgsl: &str) -> Result<Vec<u32>> {
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|err| anyhow::anyhow!("wgsl {err}"))?;
    let caps = naga::valid::Capabilities::default() | naga::valid::Capabilities::PUSH_CONSTANT;
    let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps);
    let info = validator.validate(&module).map_err(|err| anyhow::anyhow!("naga {err}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None)
        .map_err(|err| anyhow::anyhow!("spirv {err}"))
}

/// Build one mesh pipeline (RGBA or NV12 fragment) sharing the quad
/// path's pipeline layout and descriptor sets.
pub fn create_mesh_pipeline(
    device: &ash::Device,
    render_pass: vk::RenderPass,
    layout: vk::PipelineLayout,
    nv12: bool,
    srgb: bool,
) -> Result<vk::Pipeline> {
    let _ = MESH_COMMON_VS;
    let wgsl = if nv12 { MESH_NV12_WGSL } else { MESH_RGBA_WGSL };
    let words = spirv(wgsl)?;
    let module = unsafe { device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None) }
        .context("mesh shader")?;
    let vs_name = std::ffi::CString::new("vs").unwrap();
    let fs_name = std::ffi::CString::new(match (nv12, srgb) {
        (true, true) => "fs_nv12_srgb",
        (true, false) => "fs_nv12",
        (false, _) => "fs_rgba",
    })
    .unwrap();
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(module)
            .name(&vs_name),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(module)
            .name(&fs_name),
    ];
    let bindings = [vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(VERTEX_STRIDE)
        .input_rate(vk::VertexInputRate::VERTEX)];
    let attributes = [
        vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32B32A32_SFLOAT)
            .offset(0),
        vk::VertexInputAttributeDescription::default()
            .location(1)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(16),
    ];
    let pipeline = unsafe {
        device.create_graphics_pipelines(
            vk::PipelineCache::null(),
            &[vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(
                    &vk::PipelineVertexInputStateCreateInfo::default()
                        .vertex_binding_descriptions(&bindings)
                        .vertex_attribute_descriptions(&attributes),
                )
                .input_assembly_state(
                    &vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST),
                )
                .viewport_state(&vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1))
                .rasterization_state(
                    &vk::PipelineRasterizationStateCreateInfo::default()
                        .polygon_mode(vk::PolygonMode::FILL)
                        .cull_mode(vk::CullModeFlags::NONE)
                        .line_width(1.0),
                )
                .multisample_state(
                    &vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1),
                )
                .color_blend_state(&vk::PipelineColorBlendStateCreateInfo::default().attachments(&[
                    vk::PipelineColorBlendAttachmentState {
                        color_write_mask: vk::ColorComponentFlags::R
                            | vk::ColorComponentFlags::G
                            | vk::ColorComponentFlags::B
                            | vk::ColorComponentFlags::A,
                        ..Default::default()
                    },
                ]))
                .dynamic_state(
                    &vk::PipelineDynamicStateCreateInfo::default()
                        .dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]),
                )
                .layout(layout)
                .render_pass(render_pass)
                .subpass(0)],
            None,
        )
    }
    .map_err(|(_pipes, err)| anyhow::anyhow!("mesh pipeline {err:?}"))?
    .into_iter()
    .next()
    .context("mesh pipeline list")?;
    unsafe { device.destroy_shader_module(module, None) };
    Ok(pipeline)
}
