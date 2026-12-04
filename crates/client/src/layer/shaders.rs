//! WGSL fullscreen shaders and SPIR-V compilation via `naga`.

use anyhow::Result;

pub(crate) fn spirv(wgsl: &str) -> Result<Vec<u32>> {
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|err| anyhow::anyhow!("wgsl {err}"))?;
    let caps = naga::valid::Capabilities::default() | naga::valid::Capabilities::PUSH_CONSTANT;
    let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps);
    let info = validator.validate(&module).map_err(|err| anyhow::anyhow!("naga {err}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None)
        .map_err(|err| anyhow::anyhow!("spirv {err}"))
}

pub(super) const RGBA_WGSL: &str = r#"
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@vertex
fn vs(@builtin(vertex_index) index: u32) -> VsOut {
  var pos = vec2<f32>(-1.0, -1.0);
  var uv = vec2<f32>(0.0, 0.0);
  if index == 1u {
    pos = vec2<f32>(3.0, -1.0);
    uv = vec2<f32>(2.0, 0.0);
  } else if index == 2u {
    pos = vec2<f32>(-1.0, 3.0);
    uv = vec2<f32>(0.0, 2.0);
  }
  var out: VsOut;
  out.pos = vec4<f32>(pos, 0.0, 1.0);
  // naga flips position.y for Vulkan NDC. Flip v so image row 0 stays at the top.
  out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
  return out;
}
@fragment
fn fs_rgba(in: VsOut) -> @location(0) vec4<f32> {
  return textureSample(tex, samp, in.uv);
}
"#;

pub(super) const NV12_WGSL: &str = r#"
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
struct Picture {
  sharpen: f32,
  gamma: f32,
}
var<push_constant> picture: Picture;
@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@vertex
fn vs(@builtin(vertex_index) index: u32) -> VsOut {
  var pos = vec2<f32>(-1.0, -1.0);
  var uv = vec2<f32>(0.0, 0.0);
  if index == 1u {
    pos = vec2<f32>(3.0, -1.0);
    uv = vec2<f32>(2.0, 0.0);
  } else if index == 2u {
    pos = vec2<f32>(-1.0, 3.0);
    uv = vec2<f32>(0.0, 2.0);
  }
  var out: VsOut;
  out.pos = vec4<f32>(pos, 0.0, 1.0);
  // naga flips position.y for Vulkan NDC. Flip v so image row 0 stays at the top.
  out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
  return out;
}
fn bt709(in: VsOut) -> vec3<f32> {
  // Full-range BT.709 end to end, with light contrast-adaptive sharpening
  // on luma (4-tap neighbourhood, 0.4 strength) to restore edge contrast
  // after chroma reconstruction. Chroma comes from the centre tap, which
  // the linear sampler reconstructs bilinearly.
  let dims = vec2<f32>(textureDimensions(y_tex));
  let texel = 1.0 / max(dims, vec2<f32>(1.0));
  let y = textureSample(y_tex, samp, in.uv).r;
  let y_l = textureSample(y_tex, samp, in.uv - vec2<f32>(texel.x, 0.0)).r;
  let y_r = textureSample(y_tex, samp, in.uv + vec2<f32>(texel.x, 0.0)).r;
  let y_u = textureSample(y_tex, samp, in.uv - vec2<f32>(0.0, texel.y)).r;
  let y_d = textureSample(y_tex, samp, in.uv + vec2<f32>(0.0, texel.y)).r;
  let avg = (y_l + y_r + y_u + y_d) * 0.25;
  // Overshoot stays until grade(), which is the one saturate. Clamping
  // luma here flattened bright edges before the colour matrix.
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
