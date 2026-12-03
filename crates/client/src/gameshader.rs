#![cfg(target_os = "linux")]
//! WGSL for the game look (G1). Written for this project from published
//! algorithms:
//! - Luma S-curve: SweetFX `Curves.fx` (CeeJay.dk, MIT), smoothstep mode.
//! - Vibrance: SweetFX `Vibrance.fx` (CeeJay.dk, MIT).
//! - Skin protection: the Cb/Cr skin box of Chai and Ngan, IEEE TCSVT 1999.
//! - Bloom threshold: the quadratic soft knee of Unity PostProcessing v2
//!   (MIT), after Karis, "Real Shading in Unreal Engine 4", 2013.
//! - Blur chain: dual filtering, Bjorge, "Bandwidth-Efficient Rendering",
//!   SIGGRAPH 2015.
//! - Grain hash: `hash12` from Dave Hoskins, "Hash without Sine" (MIT).
//!
//! `look_rgb` must stay the formula of `gamelook::tone` for gray input.

/// Fullscreen triangle with the same V flip as the desktop quad shader.
const QUAD_VS: &str = r#"
struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
}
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
  out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
  return out;
}
"#;

/// Eye-pass mesh vertices, laid out as `meshgpu`.
const MESH_VS: &str = r#"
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

/// Push constants, field for field `gamelook::Look`.
const LOOK_STRUCT: &str = r#"
struct Look {
  sharpen: f32,
  gamma: f32,
  mix: f32,
  black: f32,
  contrast: f32,
  shoulder: f32,
  vibrance: f32,
  saturation: f32,
  skin: f32,
  clarity: f32,
  clarity_core: f32,
  clarity_clamp: f32,
  bloom: f32,
  bloom_threshold: f32,
  bloom_knee: f32,
  grain: f32,
  frame: f32,
}
var<push_constant> look: Look;
const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
"#;

const COMPOSITE_FS: &str = r#"
@group(1) @binding(0) var base_tex: texture_2d<f32>;
@group(1) @binding(1) var base_samp: sampler;
struct Pixel {
  rgb: vec3<f32>,
  y: f32,
  chroma: vec2<f32>,
}
// The desktop shader's decode and luma sharpen, unchanged.
fn decode(uv: vec2<f32>) -> Pixel {
  let dims = vec2<f32>(textureDimensions(y_tex));
  let texel = 1.0 / max(dims, vec2<f32>(1.0));
  let y = textureSample(y_tex, samp, uv).r;
  let y_l = textureSample(y_tex, samp, uv - vec2<f32>(texel.x, 0.0)).r;
  let y_r = textureSample(y_tex, samp, uv + vec2<f32>(texel.x, 0.0)).r;
  let y_u = textureSample(y_tex, samp, uv - vec2<f32>(0.0, texel.y)).r;
  let y_d = textureSample(y_tex, samp, uv + vec2<f32>(0.0, texel.y)).r;
  let avg = (y_l + y_r + y_u + y_d) * 0.25;
  let yy = max(y + (y - avg) * clamp(look.sharpen, 0.0, 1.0), 0.0);
  let c = textureSample(uv_tex, samp, uv).rg - vec2<f32>(128.0 / 255.0);
  let rgb = vec3<f32>(yy + 1.5748 * c.y, yy - 0.1873 * c.x - 0.4681 * c.y, yy + 1.8556 * c.x);
  return Pixel(rgb, y, c);
}
fn s_curve(x: f32, c: f32) -> f32 {
  let t = clamp(x, 0.0, 1.0);
  let s = t * t * (3.0 - 2.0 * t);
  return x + (s - t) * c;
}
fn shoulder(rgb: vec3<f32>, start: f32) -> vec3<f32> {
  let m = max(max(rgb.r, rgb.g), rgb.b);
  let width = max(2.0 * (1.0 - start), 1e-4);
  let u = clamp((m - start) / width, 0.0, 1.0);
  let mapped = start + (1.0 - start) * u * (2.0 - u);
  let ratio = select(1.0, mapped / max(m, 1e-4), m > start);
  return rgb * ratio;
}
fn skin_mask(chroma: vec2<f32>) -> f32 {
  // Cb 77..127 and Cr 133..173 of 255, as an ellipse around the box centre.
  let d = (chroma - vec2<f32>(-0.102, 0.098)) / vec2<f32>(0.098, 0.078);
  return 1.0 - smoothstep(0.6, 1.0, length(d));
}
fn vibrance(rgb: vec3<f32>, amount: f32) -> vec3<f32> {
  let l = dot(rgb, LUMA);
  let sat = max(max(rgb.r, rgb.g), rgb.b) - min(min(rgb.r, rgb.g), rgb.b);
  return mix(vec3<f32>(l), rgb, vec3<f32>(1.0 + amount * (1.0 - sign(amount) * sat)));
}
fn hash12(p: vec2<f32>) -> f32 {
  var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
  p3 = p3 + vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
  return fract((p3.x + p3.y) * p3.z);
}
fn look_rgb(p: Pixel, uv: vec2<f32>) -> vec3<f32> {
  let base = textureSampleLevel(base_tex, base_samp, uv, 0.0);
  var rgb = max(p.rgb - vec3<f32>(look.black), vec3<f32>(0.0)) / max(1.0 - look.black, 1e-3);
  // Clarity: cored and clamped, so codec block steps and halos stay small.
  let detail = p.y - base.a;
  let cored = sign(detail) * max(abs(detail) - look.clarity_core, 0.0);
  let l0 = clamp(dot(rgb, LUMA), 0.0, 1.0);
  let mid = 4.0 * l0 * (1.0 - l0);
  rgb = rgb + vec3<f32>(clamp(cored * look.clarity, -look.clarity_clamp, look.clarity_clamp) * mid);
  let l1 = dot(rgb, LUMA);
  rgb = rgb + vec3<f32>(s_curve(l1, look.contrast) - l1);
  rgb = vibrance(rgb, look.vibrance * (1.0 - look.skin * skin_mask(p.chroma)));
  let l2 = dot(rgb, LUMA);
  rgb = mix(vec3<f32>(l2), rgb, vec3<f32>(look.saturation));
  rgb = rgb + base.rgb * look.bloom;
  rgb = shoulder(rgb, look.shoulder);
  // Grain sits on stream pixels, so both eyes see the same grain.
  let cell = floor(uv * vec2<f32>(textureDimensions(y_tex)));
  let seed = vec2<f32>(look.frame * 7.13, look.frame * 3.71);
  let n = hash12(cell + seed) + hash12(cell.yx + seed.yx + vec2<f32>(19.19)) - 1.0;
  let l3 = clamp(dot(rgb, LUMA), 0.0, 1.0);
  rgb = rgb + vec3<f32>(n * look.grain * 4.0 * l3 * (1.0 - l3));
  return rgb;
}
fn grade(rgb: vec3<f32>) -> vec3<f32> {
  let g = select(look.gamma, 1.0, look.gamma < 0.05);
  return clamp(pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / max(g, 0.05))), vec3<f32>(0.0), vec3<f32>(1.0));
}
fn shade(in: VsOut) -> vec3<f32> {
  let p = decode(in.uv);
  let graded = look_rgb(p, in.uv);
  return grade(mix(p.rgb, graded, vec3<f32>(clamp(look.mix, 0.0, 1.0))));
}
@fragment
fn fs_look(in: VsOut) -> @location(0) vec4<f32> {
  return vec4<f32>(shade(in), 1.0);
}
@fragment
fn fs_look_srgb(in: VsOut) -> @location(0) vec4<f32> {
  let c = shade(in);
  let lo = c / 12.92;
  let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
  return vec4<f32>(select(hi, lo, c <= vec3<f32>(0.04045)), 1.0);
}
"#;

/// Quarter resolution: an exact 4x4 luma box from four bilinear taps and
/// the matching 2x2 chroma from one. Alpha is luma for clarity, RGB is
/// the soft-knee bright pass for bloom.
const PREFILTER_FS: &str = r#"
@fragment
fn fs_prefilter(in: VsOut) -> @location(0) vec4<f32> {
  let t = 1.0 / max(vec2<f32>(textureDimensions(y_tex)), vec2<f32>(1.0));
  let y = (textureSampleLevel(y_tex, samp, in.uv + vec2<f32>(-t.x, -t.y), 0.0).r
    + textureSampleLevel(y_tex, samp, in.uv + vec2<f32>(t.x, -t.y), 0.0).r
    + textureSampleLevel(y_tex, samp, in.uv + vec2<f32>(-t.x, t.y), 0.0).r
    + textureSampleLevel(y_tex, samp, in.uv + vec2<f32>(t.x, t.y), 0.0).r) * 0.25;
  let c = textureSampleLevel(uv_tex, samp, in.uv, 0.0).rg - vec2<f32>(128.0 / 255.0);
  let rgb = max(vec3<f32>(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x), vec3<f32>(0.0));
  let bright = max(max(rgb.r, rgb.g), rgb.b);
  let knee = max(look.bloom_knee, 1e-4);
  var soft = clamp(bright - look.bloom_threshold + knee, 0.0, 2.0 * knee);
  soft = soft * soft / (4.0 * knee);
  let weight = max(soft, bright - look.bloom_threshold) / max(bright, 1e-4);
  return vec4<f32>(rgb * weight, y);
}
"#;

const BLUR_FS: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;
fn tap(uv: vec2<f32>, o: vec2<f32>) -> vec4<f32> {
  return textureSampleLevel(src, src_samp, uv + o, 0.0);
}
// Dual-filter downsample: half resolution, centre plus four diagonal corners.
@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
  let o = 1.0 / max(vec2<f32>(textureDimensions(src)), vec2<f32>(1.0));
  var sum = tap(in.uv, vec2<f32>(0.0)) * 4.0;
  sum = sum + tap(in.uv, vec2<f32>(-o.x, -o.y)) + tap(in.uv, vec2<f32>(o.x, -o.y));
  sum = sum + tap(in.uv, vec2<f32>(-o.x, o.y)) + tap(in.uv, vec2<f32>(o.x, o.y));
  return sum / 8.0;
}
// Dual-filter upsample kernel, run at the same resolution as a wide blur.
@fragment
fn fs_blur(in: VsOut) -> @location(0) vec4<f32> {
  let o = 1.0 / max(vec2<f32>(textureDimensions(src)), vec2<f32>(1.0));
  var sum = tap(in.uv, vec2<f32>(-2.0 * o.x, 0.0)) + tap(in.uv, vec2<f32>(2.0 * o.x, 0.0));
  sum = sum + tap(in.uv, vec2<f32>(0.0, -2.0 * o.y)) + tap(in.uv, vec2<f32>(0.0, 2.0 * o.y));
  sum = sum + (tap(in.uv, vec2<f32>(-o.x, -o.y)) + tap(in.uv, vec2<f32>(o.x, -o.y))) * 2.0;
  sum = sum + (tap(in.uv, vec2<f32>(-o.x, o.y)) + tap(in.uv, vec2<f32>(o.x, o.y))) * 2.0;
  return sum / 12.0;
}
"#;

/// Composite for the flat quad and the cylinder swapchain.
pub fn composite_quad() -> String {
    [QUAD_VS, LOOK_STRUCT, COMPOSITE_FS].concat()
}

/// Composite for the curved eye-pass mesh.
pub fn composite_mesh() -> String {
    [MESH_VS, LOOK_STRUCT, COMPOSITE_FS].concat()
}

pub fn prefilter() -> String {
    [QUAD_VS, LOOK_STRUCT, PREFILTER_FS].concat()
}

pub fn blur() -> String {
    [QUAD_VS, BLUR_FS].concat()
}

/// Every module and the entry points it must export, for validation.
#[cfg(test)]
pub fn all() -> [(&'static str, String, &'static [&'static str]); 4] {
    [
        ("composite quad", composite_quad(), &["vs", "fs_look", "fs_look_srgb"]),
        ("composite mesh", composite_mesh(), &["vs", "fs_look", "fs_look_srgb"]),
        ("prefilter", prefilter(), &["vs", "fs_prefilter"]),
        ("blur", blur(), &["vs", "fs_down", "fs_blur"]),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_module_validates_and_exports_its_entry_points() {
        for (name, source, entries) in super::all() {
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|err| panic!("{name}: {err}"));
            let caps = naga::valid::Capabilities::default() | naga::valid::Capabilities::PUSH_CONSTANT;
            let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps)
                .validate(&module)
                .unwrap_or_else(|err| panic!("{name}: {err:?}"));
            naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None)
                .unwrap_or_else(|err| panic!("{name} spirv: {err}"));
            for entry in entries {
                assert!(module.entry_points.iter().any(|point| point.name == *entry), "{name} lacks {entry}");
            }
        }
    }
}
