//! WGSL sky-dome shaders for the standalone OpenXR Vulkan client.
//! Mirrors all 9 procedural SteamVR themes 1:1 (indices `1..=9`):
//! 1: Sunrise      2: Matrix       3: Cyberpunk    4: Forest night
//! 5: Deep space   6: Deep sea     7: Sky lanterns 8: Cloud sea
//! 9: Zen garden

pub(crate) const SKY_SHADER_COUNT: usize = 9;

/// Fullscreen ray-space vertex shader, push constants, procedural noise,
/// ACES filmic tone mapping, and anti-banding dither shared by every theme.
pub(crate) const SKY_COMMON_WGSL: &str = r#"
struct SkyPush {
    right: vec4<f32>,
    up: vec4<f32>,
    fwd: vec4<f32>,
    params: vec4<f32>,
}

var<push_constant> sky: SkyPush;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) ray_dir: vec3<f32>,
}

@vertex
fn vs_sky(@builtin(vertex_index) index: u32) -> VsOut {
    var pos = vec2<f32>(-1.0, -1.0);
    var u = 0.0;
    var v = 0.0;
    if (index == 1u) {
        pos = vec2<f32>(3.0, -1.0);
        u = 2.0;
        v = 0.0;
    } else if (index == 2u) {
        pos = vec2<f32>(-1.0, 3.0);
        u = 0.0;
        v = 2.0;
    }
    let tx = mix(sky.right.w, sky.up.w, u);
    let ty = mix(sky.fwd.w, sky.params.x, v);
    var out: VsOut;
    out.pos = vec4<f32>(pos, 0.0, 1.0);
    out.ray_dir = sky.right.xyz * tx + sky.up.xyz * ty + sky.fwd.xyz;
    return out;
}

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318530;

fn hash11(p_in: f32) -> f32 {
    var p = fract(p_in * 0.1031);
    p = p * (p + 33.33);
    p = p * (p + p);
    return fract(p);
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 = p3 + vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
    return fract((p3.x + p3.y) * p3.z);
}

fn hash22(p: vec2<f32>) -> vec2<f32> {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * vec3<f32>(0.1031, 0.1030, 0.0973));
    p3 = p3 + vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
    return fract((p3.xx + p3.yz) * p3.zy);
}

fn hash33(p3_in: vec3<f32>) -> vec3<f32> {
    var p3 = fract(p3_in * vec3<f32>(0.1031, 0.1030, 0.0973));
    p3 = p3 + vec3<f32>(dot(p3, p3.yxz + vec3<f32>(33.33)));
    return fract((p3.xxy + p3.yxx) * p3.zyx);
}

fn vnoise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec2<f32>(3.0) - 2.0 * f);
    let a = hash12(i);
    let b = hash12(i + vec2<f32>(1.0, 0.0));
    let c = hash12(i + vec2<f32>(0.0, 1.0));
    let d = hash12(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn rot2(p: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(0.80 * p.x - 0.60 * p.y, 0.60 * p.x + 0.80 * p.y);
}

fn fbm2(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.5;
    for (var i: i32 = 0; i < 4; i = i + 1) {
        sum = sum + amp * vnoise2(p);
        p = rot2(p) * 2.04 + vec2<f32>(17.1, 31.7);
        amp = amp * 0.5;
    }
    return sum;
}

fn fbm3_fast(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.52;
    for (var i: i32 = 0; i < 3; i = i + 1) {
        sum = sum + amp * vnoise2(p);
        p = rot2(p) * 2.08 + vec2<f32>(11.3, 23.9);
        amp = amp * 0.48;
    }
    return sum;
}

fn ridge2(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.55;
    var weight = 1.0;
    for (var i: i32 = 0; i < 4; i = i + 1) {
        var n = 1.0 - abs(vnoise2(p) * 2.0 - 1.0);
        n = n * n * weight;
        weight = saturate(n * 1.8);
        sum = sum + n * amp;
        p = rot2(p) * 2.12 + vec2<f32>(7.3, 19.4);
        amp = amp * 0.48;
    }
    return sum;
}

fn wrap_angle(a: f32) -> f32 {
    return a - TAU * floor(a / TAU + 0.5);
}

fn blackbody_star(h: f32) -> vec3<f32> {
    if (h > 0.90) { return vec3<f32>(0.68, 0.84, 1.22); }
    if (h > 0.68) { return vec3<f32>(0.94, 0.97, 1.06); }
    if (h > 0.40) { return vec3<f32>(1.06, 0.97, 0.84); }
    if (h > 0.16) { return vec3<f32>(1.14, 0.82, 0.54); }
    return vec3<f32>(1.16, 0.58, 0.36);
}

fn aces_film(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + vec3<f32>(b))) / (x * (c * x + vec3<f32>(d)) + vec3<f32>(e)), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(c_in: vec3<f32>) -> vec3<f32> {
    let c = max(c_in, vec3<f32>(0.0));
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn ign_dither(px: vec2<f32>) -> f32 {
    let n = fract(52.9829189 * fract(dot(px, vec2<f32>(0.06711056, 0.00583715))));
    return (n - 0.5) / 255.0;
}

fn finish_hdr(linear_col: vec3<f32>, px: vec2<f32>, srgb_swap: f32) -> vec4<f32> {
    let tone = aces_film(max(linear_col, vec3<f32>(0.0)));
    if (srgb_swap > 0.5) {
        return vec4<f32>(tone, 1.0);
    }
    let mapped = clamp(linear_to_srgb(tone) + vec3<f32>(ign_dither(px)), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(mapped, 1.0);
}
"#;

const THEME_SUNRISE: &str = r#"
fn sun_atmosphere(rd: vec3<f32>, sunDir: vec3<f32>) -> vec3<f32> {
    let y = max(rd.y, 0.0);
    let cosS = dot(rd, sunDir);
    let sunAmt = saturate(cosS);

    let zenith = vec3<f32>(0.020, 0.066, 0.230);
    let midSky = vec3<f32>(0.110, 0.240, 0.445);
    let lowSky = vec3<f32>(0.420, 0.355, 0.425);
    let horizonCool = vec3<f32>(0.540, 0.330, 0.315);
    let horizonWarm = vec3<f32>(1.220, 0.445, 0.160);

    var col = mix(lowSky, midSky, smoothstep(0.03, 0.34, y));
    col = mix(col, zenith, smoothstep(0.24, 0.85, y));

    let band = exp(-y * 9.2);
    let azWarm = pow(saturate(cosS * 0.5 + 0.5), 2.1);
    col = mix(col, mix(horizonCool, horizonWarm, azWarm), band * 0.87);

    let roseBand = exp(-pow((y - 0.115) / 0.115, 2.0)) * pow(saturate(cosS * 0.5 + 0.5), 2.5);
    col = col + vec3<f32>(0.50, 0.155, 0.090) * roseBand;

    col = col + vec3<f32>(1.00, 0.50, 0.18) * pow(sunAmt, 7.0) * (0.28 + 0.36 * exp(-y * 5.0));
    col = col + vec3<f32>(1.38, 0.78, 0.34) * pow(sunAmt, 42.0) * 0.65;
    col = col + vec3<f32>(1.85, 1.18, 0.64) * pow(sunAmt, 380.0) * 1.40;
    return col;
}

fn sun_clouds_layer(sky_in: vec3<f32>, rd: vec3<f32>, sunDir: vec3<f32>, time: f32) -> vec3<f32> {
    if (rd.y < 0.008) {
        return sky_in;
    }
    var sky = sky_in;
    let p = rd.xz / (rd.y + 0.17);
    let cosS = dot(rd, sunDir);
    let mie = pow(saturate(cosS), 4.5);
    let silver = pow(saturate(cosS), 24.0);

    let cirrusP = p * vec2<f32>(0.85, 1.75) + vec2<f32>(time * 0.005, -time * 0.002);
    let cWarp = vnoise2(cirrusP * 1.35 + vec2<f32>(3.1, 7.4));
    let cirrus = fbm3_fast(cirrusP * 2.0 + vec2<f32>(cWarp * 1.15, 0.0));
    let cirrusMask = smoothstep(0.50, 0.80, cirrus) * smoothstep(0.03, 0.22, rd.y) * smoothstep(0.88, 0.22, rd.y);
    let cirrusLit = mix(vec3<f32>(0.62, 0.31, 0.34), vec3<f32>(1.65, 0.80, 0.38), saturate(0.36 + mie * 0.85));
    sky = mix(sky, cirrusLit, cirrusMask * 0.46);

    let wind = vec2<f32>(time * 0.010, time * 0.004);
    let q = p * 0.62 + vec2<f32>(1.4, -0.7) + wind;
    let baseN = fbm2(q);
    let detail = fbm3_fast(q * 2.35 - wind * 1.4 + vec2<f32>(baseN * 0.65, -baseN * 0.45));
    let dens = smoothstep(0.41, 0.74, baseN * 0.66 + detail * 0.38);

    let stepSun = normalize(sunDir.xz) * 0.14;
    let towards = fbm3_fast((q + stepSun) * 1.15);
    let edgeLit = saturate((baseN - towards) * 2.7 + 0.44);
    let horizonFade = smoothstep(0.012, 0.15, rd.y) * smoothstep(0.92, 0.26, rd.y);
    let alpha = dens * horizonFade * 0.84;

    let cloudShade = mix(vec3<f32>(0.11, 0.11, 0.21), vec3<f32>(0.30, 0.18, 0.26), saturate(cosS * 0.5 + 0.5));
    let cloudGold = vec3<f32>(1.45, 0.56, 0.24);
    let cloudRim = vec3<f32>(2.35, 1.32, 0.60);
    var cloudCol = mix(cloudShade, cloudGold, saturate(edgeLit * (0.42 + 0.78 * pow(saturate(cosS * 0.5 + 0.5), 1.5))));
    cloudCol = cloudCol + cloudRim * silver * (1.0 - dens * 0.52) * 0.80;

    let distHaze = exp(-rd.y * 8.0);
    cloudCol = mix(cloudCol, sky, distHaze * 0.42);
    return mix(sky, cloudCol, alpha);
}

fn sun_mountain_h(ring: vec2<f32>, freq: f32, offset: f32, amp: f32, base: f32) -> f32 {
    let r = ridge2(ring * freq + vec2<f32>(offset, offset * 0.71));
    let broad = vnoise2(ring * (freq * 0.38) + vec2<f32>(offset * 1.3, 4.2));
    return base + (r * 0.74 + broad * 0.26) * amp;
}

fn sun_sky_and_mountains(rd: vec3<f32>, sunDir: vec3<f32>, time: f32, includeSunDisk: bool) -> vec3<f32> {
    var col = sun_atmosphere(rd, sunDir);

    if (rd.y > 0.34) {
        let cell = floor(rd * 145.0);
        let h = hash33(cell);
        if (h.x > 0.992) {
            let center = normalize(cell + vec3<f32>(0.20) + 0.60 * h);
            let d = length(rd - center);
            let s = exp(-d * d * 520000.0);
            let vis = smoothstep(0.34, 0.75, rd.y) * saturate(0.65 - dot(rd, sunDir));
            col = col + vec3<f32>(0.75, 0.86, 1.0) * s * vis * 0.42;
        }
    }

    if (includeSunDisk) {
        let ang = acos(clamp(dot(rd, sunDir), -1.0, 1.0));
        let rNorm = ang / 0.0175;
        let diskMask = smoothstep(1.04, 0.82, rNorm);
        let mu = sqrt(saturate(1.0 - rNorm * rNorm));
        let limb = vec3<f32>(2.8, 1.35, 0.42);
        let core = vec3<f32>(6.5, 5.2, 3.3);
        col = mix(col, mix(limb, core, pow(mu, 0.55)), diskMask);
    }

    col = sun_clouds_layer(col, rd, sunDir, time);

    let cosS = dot(rd, sunDir);
    if (cosS > 0.55 && rd.y > -0.02) {
        let sDelta = vec2<f32>(wrap_angle(atan2(rd.x, -rd.z) - atan2(sunDir.x, -sunDir.z)), rd.y - sunDir.y);
        let rayAng = atan2(sDelta.y, sDelta.x);
        let shafts = pow(saturate(0.5 + 0.5 * sin(rayAng * 14.0 + time * 0.08) * sin(rayAng * 23.0 - 1.4)), 2.4);
        let radial = exp(-length(sDelta) * 3.8) * smoothstep(-0.01, 0.14, rd.y);
        col = col + vec3<f32>(1.15, 0.62, 0.24) * shafts * radial * 0.14;
    }

    let el = asin(clamp(rd.y, -1.0, 1.0));
    let ring = normalize(rd.xz + vec2<f32>(1e-5, 0.0));
    let azSun = pow(saturate(dot(ring, normalize(sunDir.xz)) * 0.5 + 0.5), 2.5);
    let sunPass = 1.0 - 0.58 * exp(-pow(wrap_angle(atan2(rd.x, -rd.z) - atan2(sunDir.x, -sunDir.z)) * 2.4, 2.0));

    let hFar = sun_mountain_h(ring, 2.8, 3.7, 0.165, 0.012) * mix(0.55, 1.0, sunPass);
    let mFar = smoothstep(hFar + 0.0022, hFar - 0.0022, el);
    if (mFar > 0.001) {
        let slope = saturate((hFar - el) * 14.0);
        let rim = exp(-max(hFar - el, 0.0) * 110.0) * (0.35 + 0.65 * azSun);
        var farCol = mix(vec3<f32>(0.14, 0.12, 0.21), vec3<f32>(0.32, 0.19, 0.24), azSun * 0.72);
        farCol = mix(farCol, vec3<f32>(0.085, 0.085, 0.155), slope * 0.45);
        farCol = farCol + vec3<f32>(1.05, 0.48, 0.20) * rim * 0.55;
        let mist = exp(-max(el, 0.0) * 36.0);
        farCol = mix(farCol, mix(vec3<f32>(0.28, 0.22, 0.30), vec3<f32>(0.85, 0.44, 0.24), azSun), mist * 0.55);
        col = mix(col, farCol, mFar);
    }

    let hMid = sun_mountain_h(ring, 4.3, 14.2, 0.105, -0.002) * mix(0.32, 1.0, sunPass);
    let mMid = smoothstep(hMid + 0.0018, hMid - 0.0018, el);
    if (mMid > 0.001) {
        let crest = exp(-max(hMid - el, 0.0) * 140.0) * azSun;
        let tex = fbm3_fast(vec2<f32>(atan2(ring.x, -ring.y) * 9.0, el * 26.0));
        var midCol = mix(vec3<f32>(0.048, 0.052, 0.095), vec3<f32>(0.115, 0.078, 0.098), azSun * 0.65);
        midCol = midCol * (0.80 + 0.35 * tex);
        midCol = midCol + vec3<f32>(0.90, 0.40, 0.16) * crest * 0.45;
        let mist = exp(-max(el, 0.0) * 48.0);
        midCol = mix(midCol, mix(vec3<f32>(0.18, 0.15, 0.22), vec3<f32>(0.55, 0.30, 0.19), azSun), mist * 0.42);
        col = mix(col, midCol, mMid);
    }

    let shoreGate = smoothstep(0.15, 0.68, abs(wrap_angle(atan2(rd.x, -rd.z) - 0.20)));
    let hNear = sun_mountain_h(ring, 6.2, 27.9, 0.058, 0.004) * shoreGate;
    let mNear = smoothstep(hNear + 0.0015, hNear - 0.0015, el);
    if (mNear > 0.001) {
        let rim = exp(-max(hNear - el, 0.0) * 180.0) * azSun;
        let nearCol = vec3<f32>(0.018, 0.022, 0.036) + vec3<f32>(0.32, 0.14, 0.06) * rim * 0.35;
        col = mix(col, nearCol, mNear);
    }

    return col;
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let time = sky.params.y;
    let sunDir = normalize(vec3<f32>(0.46, 0.125, -0.879));
    var col: vec3<f32>;

    if (rd.y >= 0.0) {
        col = sun_sky_and_mountains(rd, sunDir, time, true);
    } else {
        let dist = 1.9 / max(-rd.y, 0.0045);
        let wp = rd.xz * dist;
        let atten = 1.0 / (1.0 + dist * 0.045);

        let r1 = wp * vec2<f32>(1.4, 3.2) + vec2<f32>(time * 0.16, -time * 0.24);
        let r2 = wp * vec2<f32>(3.1, 6.5) + vec2<f32>(-time * 0.21, time * 0.18);
        let nx = ((vnoise2(r1) - 0.5) * 0.65 + (vnoise2(r2) - 0.5) * 0.35) * 0.036 * atten;
        let nz = (vnoise2(r1 + vec2<f32>(5.2, 1.3)) - 0.5) * 0.048 * atten;
        let N = normalize(vec3<f32>(nx, 1.0, nz));

        var refl = reflect(rd, N);
        refl.y = max(refl.y, 0.0015);
        let envRefl = sun_sky_and_mountains(normalize(refl), sunDir, time, false);

        let ndv = saturate(-rd.y);
        let fresnel = 0.035 + 0.965 * pow(1.0 - ndv, 4.2);
        let waterBase = mix(vec3<f32>(0.010, 0.022, 0.042), vec3<f32>(0.026, 0.036, 0.056), exp(-dist * 0.04));
        col = mix(waterBase, envRefl * 0.84, fresnel);

        let halfV = normalize(sunDir - rd);
        let specBroad = pow(saturate(dot(N, halfV)), 28.0);
        let specTight = pow(saturate(dot(N, halfV)), 260.0);
        let specSparkle = pow(saturate(dot(N, halfV)), 1100.0);
        let pathFade = smoothstep(0.0, 0.03, -rd.y);
        col = col + vec3<f32>(1.15, 0.52, 0.16) * specBroad * 0.30 * pathFade;
        col = col + vec3<f32>(2.40, 1.25, 0.45) * specTight * 0.85 * pathFade;
        col = col + vec3<f32>(4.50, 3.10, 1.65) * specSparkle * 1.40 * pathFade;

        let horBlend = exp(-abs(rd.y) * 95.0);
        col = mix(col, envRefl * 0.90, horBlend);
    }

    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_MATRIX: &str = r#"
fn mx_sd_seg(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = saturate(dot(pa, ba) / max(dot(ba, ba), 1e-6));
    return length(pa - ba * h);
}

fn mx_glyph_sdf(p: vec2<f32>, seed: f32) -> f32 {
    let h0 = hash11(seed * 13.7 + 1.1);
    let h1 = hash11(seed * 29.3 + 4.7);
    let h2 = hash11(seed * 47.9 + 9.3);
    let h3 = hash11(seed * 71.1 + 2.9);

    var d = 10.0;
    if (h0 < 0.72) {
        let y0 = mix(0.42, 0.64, fract(h0 * 7.3));
        let xL = mix(-0.56, -0.20, fract(h1 * 5.1));
        let xR = mix(0.22, 0.58, fract(h2 * 6.7));
        let slant = select(0.0, 0.15, h0 > 0.52);
        d = min(d, mx_sd_seg(p, vec2<f32>(xL, y0 + slant), vec2<f32>(xR, y0 - slant)));
    }
    if (h1 < 0.82) {
        let vx = select(select(0.34, 0.0, h1 < 0.56), -0.34, h1 < 0.28);
        let yTop = mix(0.28, 0.66, fract(h2 * 4.3));
        let yBot = mix(-0.66, -0.18, fract(h3 * 5.9));
        d = min(d, mx_sd_seg(p, vec2<f32>(vx, yTop), vec2<f32>(vx, yBot)));
        if (h1 > 0.64) {
            d = min(d, mx_sd_seg(p, vec2<f32>(-vx, yTop * 0.84), vec2<f32>(-vx, yBot * 0.68)));
        }
    }
    if (h2 < 0.78) {
        if (h2 < 0.42) {
            let ym = mix(-0.14, 0.18, fract(h2 * 9.1));
            d = min(d, mx_sd_seg(p, vec2<f32>(-0.46, ym), vec2<f32>(0.46, ym)));
        } else {
            let flip = select(-1.0, 1.0, h2 > 0.60);
            d = min(d, mx_sd_seg(p, vec2<f32>(-0.44 * flip, 0.42), vec2<f32>(0.44 * flip, -0.52)));
        }
    }
    if (h3 < 0.75) {
        if (h3 < 0.35) {
            d = min(d, mx_sd_seg(p, vec2<f32>(-0.48, -0.56), vec2<f32>(0.50, -0.56)));
        } else if (h3 < 0.56) {
            d = min(d, mx_sd_seg(p, vec2<f32>(0.06, -0.05), vec2<f32>(0.50, -0.58)));
        } else {
            d = min(d, mx_sd_seg(p, vec2<f32>(-0.48, 0.24), vec2<f32>(-0.16, -0.08)));
        }
    }
    return d;
}

fn mx_cyl_layer(
    az: f32,
    cylY: f32,
    horizFade: f32,
    pxRad: f32,
    time: f32,
    cols: f32,
    rowsPerUnit: f32,
    speedLo: f32,
    speedHi: f32,
    seed: f32,
    gain: f32,
    strokeRad: f32,
    sparseCut: f32,
    trailTint: vec3<f32>,
    headTint: vec3<f32>
) -> vec3<f32> {
    let u = fract(az / TAU + 0.5);
    let colF = u * cols;
    let colId = floor(colF);
    let cellX = fract(colF);

    let rSpd = hash11(colId * 1.13 + seed);
    let rPhase = hash11(colId * 2.71 + seed + 13.7);
    let rSparse = hash11(colId * 4.19 + seed + 29.3);
    if (rSparse < sparseCut) {
        return vec3<f32>(0.0);
    }

    let spd = mix(speedLo, speedHi, rSpd * rSpd);
    let scroll = cylY * rowsPerUnit + (time * spd + rPhase * 28.0);
    let rowId = floor(scroll);
    let cellY = fract(scroll);

    let dropLen = floor(mix(11.0, 28.0, hash11(colId * 3.37 + seed + 5.1)));
    let gapLen = floor(mix(10.0, 36.0, hash11(colId * 5.83 + seed + 8.9)));
    let period = dropLen + gapLen;
    let m = scroll - period * floor(scroll / period);
    let mCell = floor(m);
    if (mCell >= dropLen) {
        return vec3<f32>(0.0);
    }

    let trailT = saturate(mCell / max(dropLen, 1.0));
    let mutSpeed = mix(1.0, 5.5, hash11(colId * 7.1 + rowId * 0.31 + seed));
    let mutTick = floor(time * mutSpeed * step(0.58, hash11(rowId * 3.7 + colId + seed)));
    let glyphSeed = colId * 19.7 + rowId * 7.31 + mutTick * 3.17 + seed;

    let p = (vec2<f32>(cellX, cellY) - vec2<f32>(0.5)) * vec2<f32>(2.45, 2.22);
    if (abs(p.x) > 0.86 || abs(p.y) > 0.86) {
        return vec3<f32>(0.0);
    }

    let d = mx_glyph_sdf(p, glyphSeed);
    let aa = clamp(pxRad * rowsPerUnit * 1.4, 0.008, strokeRad * 0.65);
    let core = 1.0 - smoothstep(strokeRad - aa, strokeRad + aa, d);
    let halo = exp(-(d * d) / max(strokeRad * strokeRad * 4.2, 0.0014)) * 0.34;

    let head = exp(-mCell * mCell * 1.10);
    let nearHead = exp(-mCell * 0.30);
    let tailFade = pow(saturate(1.0 - trailT), 1.55);
    let surge = 0.86 + 0.14 * sin(mCell * 0.42 - time * 2.8 + rPhase * TAU);

    let ink = mix(trailTint, headTint, saturate(head * 1.15 + nearHead * 0.16));
    let intensity = (core + halo * (0.35 + 0.70 * head)) * max(tailFade * surge, head * 1.15) * gain * horizFade;
    return ink * intensity;
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let pxRad = max(length(fwidth(rd)), 0.0008);
    let time = sky.params.y;

    var col = vec3<f32>(0.0004, 0.0026, 0.0015);
    let az = atan2(rd.x, -rd.z);
    let horiz = length(rd.xz);
    let cylY = rd.y / max(horiz, 0.20);

    let glowBand = exp(-rd.y * rd.y * 8.5);
    let shaft = 0.55 + 0.45 * sin(az * 5.0 + time * 0.11) * sin(az * 9.0 - time * 0.06);
    col = col + vec3<f32>(0.003, 0.024, 0.011) * glowBand * (0.55 + 0.45 * shaft);

    let zFadeFar = smoothstep(0.16, 0.46, horiz);
    let zFadeMid = smoothstep(0.20, 0.52, horiz);
    let zFadeNear = smoothstep(0.26, 0.60, horiz);

    col = col + mx_cyl_layer(
        az + 0.13, cylY * 1.45, zFadeFar, pxRad, time,
        240.0, 32.0, 1.5, 3.2, 2.3, 0.18, 0.082, 0.24,
        vec3<f32>(0.014, 0.24, 0.14), vec3<f32>(0.28, 0.72, 0.46)
    );
    col = col + mx_cyl_layer(
        az - 0.37, cylY * 1.18, zFadeMid, pxRad, time,
        172.0, 24.0, 2.6, 5.2, 11.7, 0.40, 0.066, 0.30,
        vec3<f32>(0.020, 0.44, 0.17), vec3<f32>(0.62, 1.15, 0.72)
    );
    col = col + mx_cyl_layer(
        az + 0.71, cylY * 0.96, zFadeMid, pxRad, time,
        118.0, 17.5, 4.0, 7.6, 23.9, 0.70, 0.056, 0.40,
        vec3<f32>(0.028, 0.62, 0.21), vec3<f32>(1.10, 1.75, 1.15)
    );
    col = col + mx_cyl_layer(
        az - 1.19, cylY * 0.78, zFadeNear, pxRad, time,
        78.0, 12.0, 5.2, 9.2, 41.3, 0.80, 0.048, 0.64,
        vec3<f32>(0.038, 0.74, 0.25), vec3<f32>(1.35, 2.05, 1.38)
    );

    if (rd.y < -0.04) {
        let dist = 3.4 / max(-rd.y, 0.01);
        let gp = rd.xz * dist;
        let fw = max(vec2<f32>(dist * pxRad * 0.65 / max(-rd.y, 0.10)), vec2<f32>(0.004));
        let cell = abs(fract(gp * 0.65 - vec2<f32>(0.5)) - vec2<f32>(0.5)) / (fw * 1.25);
        let lineMask = 1.0 - saturate(min(cell.x, cell.y));
        let radialFade = exp(-dist * 0.065) * smoothstep(-0.04, -0.22, rd.y);
        let pulse = 0.55 + 0.45 * sin(length(gp) * 0.40 - time * 1.4);
        col = col + vec3<f32>(0.012, 0.13, 0.055) * lineMask * radialFade * (0.28 + 0.32 * pulse);

        let reflPool = exp(-dist * 0.04) * smoothstep(-0.04, -0.16, rd.y);
        col = col + vec3<f32>(0.004, 0.028, 0.013) * reflPool * (0.5 + 0.5 * shaft);
    }

    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_CYBERPUNK: &str = r#"
fn cp_tower_layer(
    az: f32,
    el: f32,
    pxRad: f32,
    time: f32,
    cols: f32,
    seed: f32,
    minH: f32,
    maxH: f32,
    fogAmt: f32,
    baseTint: vec3<f32>,
    fogCol: vec3<f32>,
    drawBeacons: bool,
    softReflection: bool
) -> vec4<f32> {
    let u = fract(az / TAU + 0.5) * cols;
    let id = floor(u);
    let lx = fract(u);

    let h0 = hash11(id * 3.17 + seed);
    let h1 = hash11(id * 7.43 + seed + 11.2);
    let h2 = hash11(id * 13.89 + seed + 27.6);
    let h3 = hash11(id * 19.51 + seed + 43.1);

    let gapL = 0.04 + h1 * 0.08;
    let gapR = 0.96 - fract(h1 * 3.7) * 0.08;
    let widthMask = step(gapL, lx) * step(lx, gapR);

    let hero = pow(h0, 1.72);
    let bH = mix(minH, maxH, hero);

    let inCore = step(gapL + 0.14, lx) * step(lx, gapR - 0.14);
    let setbackH = bH + select(0.0, (0.022 + h2 * 0.044) * inCore, h2 > 0.42);

    let spireX = abs(lx - 0.5);
    let hasSpire = step(0.64, h0) * step(spireX, 0.013);
    let spireTop = setbackH + hasSpire * (0.028 + h3 * 0.055);

    let topH = max(setbackH * widthMask, spireTop);
    let aa = select(max(pxRad * 0.9, 0.0008), 0.003, softReflection);
    let body = smoothstep(topH + aa, topH - aa, el) * step(0.0, el);

    var rgb = baseTint;

    if (drawBeacons && !softReflection && hasSpire > 0.5) {
        let bx = (lx - 0.5) * (TAU / cols);
        let by = el - spireTop;
        let bd2 = bx * bx + by * by;
        let blink = smoothstep(0.1, 0.9, 0.5 + 0.5 * sin(time * 2.6 + id * 1.9));
        let beacon = exp(-bd2 * 160000.0) * (0.25 + 0.75 * blink);
        rgb = rgb + vec3<f32>(3.4, 0.16, 0.22) * beacon;
    }

    if (body <= 0.001) {
        return vec4<f32>(rgb - baseTint, 0.0);
    }

    let normX = saturate((lx - gapL) / max(gapR - gapL, 0.05));
    let sideShade = mix(0.72, 1.18, smoothstep(0.0, 0.20, normX) * smoothstep(1.0, 0.80, normX));
    rgb = rgb * sideShade;

    let inFacade = smoothstep(setbackH + aa, setbackH - aa, el) * widthMask;
    if (inFacade > 0.5 && el > 0.006) {
        let inset = step(0.07, normX) * step(normX, 0.93) * step(el, setbackH - 0.006);
        if (!softReflection) {
            let winCols = floor(mix(5.0, 11.0, h2));
            let winRows = floor(mix(20.0, 38.0, h3));
            let wx = normX * winCols;
            let wy = (el / max(maxH, 0.05)) * winRows;
            let wCell = floor(vec2<f32>(wx, wy));
            let wFrac = fract(vec2<f32>(wx, wy));

            let pane = step(0.20, wFrac.x) * step(wFrac.x, 0.80) * step(0.24, wFrac.y) * step(wFrac.y, 0.74);
            let floorLit = hash12(vec2<f32>(id * 3.1, wCell.y + seed));
            let winRand = hash12(wCell + vec2<f32>(id * 17.3, seed * 5.7));
            let lit = step(0.55, winRand * 0.65 + floorLit * 0.45) * pane * inset;

            let tintPick = hash12(wCell * 1.7 + vec2<f32>(id, seed + 9.0));
            var wCol = vec3<f32>(1.22, 0.70, 0.28);
            if (tintPick > 0.74) {
                wCol = vec3<f32>(0.22, 0.98, 1.24);
            } else if (tintPick > 0.63) {
                wCol = vec3<f32>(1.30, 0.22, 0.68);
            } else if (tintPick < 0.24) {
                wCol = vec3<f32>(1.35, 1.05, 0.70);
            }

            let flicker = 0.88 + 0.12 * sin(time * (1.4 + tintPick * 3.8) + winRand * TAU);
            rgb = rgb + wCol * lit * flicker * mix(0.85, 0.34, fogAmt);
        } else {
            let floorGlow = vnoise2(vec2<f32>(id * 2.1 + normX * 2.5, el * 65.0 + seed));
            let softCol = mix(vec3<f32>(0.85, 0.45, 0.22), vec3<f32>(0.25, 0.82, 1.05), step(0.55, h2));
            rgb = rgb + softCol * smoothstep(0.42, 0.82, floorGlow) * inset * mix(0.32, 0.14, fogAmt);
        }

        let neonTone = select(vec3<f32>(0.12, 1.50, 1.95), vec3<f32>(2.00, 0.16, 0.68), h3 > 0.5);
        if (h2 > 0.74) {
            let crown = exp(-pow((el - (setbackH - 0.004)) / 0.0026, 2.0)) * inset;
            rgb = rgb + neonTone * crown * 1.40;
        }
        if (h1 > 0.72 && el < bH * 0.86 && el > bH * 0.20) {
            let stripX = abs(normX - 0.14);
            let strip = exp(-pow(stripX / 0.025, 2.0));
            let breathe = 0.80 + 0.20 * sin(time * 0.85 + id);
            rgb = rgb + neonTone * strip * breathe * 1.25;
        }
        if (h0 > 0.58 && h1 < 0.46 && el > bH * 0.44 && el < bH * 0.76 && abs(normX - 0.76) < 0.085) {
            let scan = 0.78 + 0.22 * sin(el * 520.0 - time * 5.0);
            let signCol = select(vec3<f32>(0.14, 1.45, 1.90), vec3<f32>(1.95, 0.22, 0.65), h2 > 0.5);
            rgb = rgb + signCol * scan * select(1.05, 0.65, softReflection) * mix(0.9, 0.45, fogAmt);
        }
    }

    let lowFog = exp(-max(el, 0.0) * 14.0);
    rgb = mix(rgb, fogCol, saturate(fogAmt * 0.62 + lowFog * (0.30 + 0.34 * fogAmt)));
    return vec4<f32>(rgb, body);
}

fn cp_sky_and_city(rd: vec3<f32>, pxRad: f32, time: f32, softReflection: bool) -> vec3<f32> {
    let el = asin(clamp(rd.y, -1.0, 1.0));
    let az = atan2(rd.x, -rd.z);
    let y = max(rd.y, 0.0);

    let zenith = vec3<f32>(0.004, 0.006, 0.020);
    let midNight = vec3<f32>(0.024, 0.014, 0.058);
    let smogMag = vec3<f32>(0.36, 0.055, 0.26);
    let smogCyan = vec3<f32>(0.035, 0.21, 0.34);

    let dMag = 0.5 + 0.5 * cos(az + 0.48);
    let dCyan = 0.5 + 0.5 * cos(az - 0.62);
    let districtGlow = mix(smogMag, smogCyan, saturate(dCyan * 0.65 - dMag * 0.35 + 0.45));

    var col = mix(midNight, zenith, smoothstep(0.08, 0.72, y));
    col = col + districtGlow * exp(-y * 5.8) * 0.90;

    if (rd.y > 0.015) {
        let cp = rd.xz / (rd.y + 0.19) * 0.65 + vec2<f32>(time * 0.014, -time * 0.008);
        let c1 = fbm2(cp);
        let c2 = fbm3_fast(cp * 2.1 - vec2<f32>(time * 0.01, 0.0));
        let cloud = smoothstep(0.34, 0.74, c1 * 0.65 + c2 * 0.38);
        let cVis = smoothstep(0.015, 0.18, rd.y) * smoothstep(0.95, 0.28, rd.y);
        let underLit = mix(vec3<f32>(0.010, 0.009, 0.026), districtGlow * 1.25, exp(-y * 2.8) * (0.45 + 0.55 * c2));
        col = mix(col, underLit, cloud * cVis * 0.76);
    }

    for (var b: i32 = 0; b < 2; b = b + 1) {
        let fb = f32(b);
        let baseAz = select(0.66, -0.52, b == 0);
        let tilt = sin(time * (0.26 + fb * 0.08) + fb * 2.1) * 0.22;
        let dx = wrap_angle(az - baseAz) - el * tilt;
        let beamW = 0.018 + max(el, 0.0) * 0.072;
        let beam = exp(-pow(dx / beamW, 2.0)) * smoothstep(0.02, 0.16, el) * exp(-max(el, 0.0) * 2.15);
        let bCol = select(vec3<f32>(0.10, 0.88, 1.22), vec3<f32>(1.10, 0.18, 0.62), b == 0);
        col = col + bCol * beam * 0.16;
    }

    if (!softReflection) {
        for (var lane: i32 = 0; lane < 2; lane = lane + 1) {
            let fl = f32(lane);
            let laneEl = 0.072 + fl * 0.056 + 0.008 * sin(az * 2.0 + fl * 2.5);
            let dy = abs(el - laneEl);
            if (dy < 0.006) {
                let dirSign = select(-1.0, 1.0, lane == 0);
                let tAz = fract((az / TAU) * 14.0 + time * 0.065 * dirSign + fl * 0.37);
                let car = exp(-pow((tAz - 0.5) / 0.042, 2.0)) * exp(-pow(dy / 0.0013, 2.0));
                let carCol = select(vec3<f32>(0.75, 1.35, 1.90), vec3<f32>(1.85, 0.24, 0.22), lane == 0);
                col = col + carCol * car * 0.85;
            }
        }
    }

    let fogFar = districtGlow * 0.72 + vec3<f32>(0.030, 0.018, 0.055);
    let fogMid = districtGlow * 0.46 + vec3<f32>(0.016, 0.011, 0.036);
    let fogNear = districtGlow * 0.24 + vec3<f32>(0.009, 0.007, 0.020);

    let farL = cp_tower_layer(az + 0.21, el, pxRad, time, 44.0, 5.1, 0.085, 0.285, 0.80, vec3<f32>(0.020, 0.015, 0.044), fogFar, true, softReflection);
    col = mix(col + farL.rgb * (1.0 - farL.a), farL.rgb, farL.a);

    let midL = cp_tower_layer(az - 0.11, el, pxRad, time, 32.0, 17.4, 0.048, 0.195, 0.44, vec3<f32>(0.011, 0.010, 0.024), fogMid, true, softReflection);
    col = mix(col + midL.rgb * (1.0 - midL.a), midL.rgb, midL.a);

    let nearL = cp_tower_layer(az + 0.47, el, pxRad, time, 26.0, 31.8, 0.016, 0.135, 0.16, vec3<f32>(0.004, 0.004, 0.011), fogNear, false, softReflection);
    col = mix(col + nearL.rgb * (1.0 - nearL.a), nearL.rgb, nearL.a);

    let streetGlow = exp(-max(el, 0.0) * 22.0);
    col = col + districtGlow * streetGlow * 0.34;
    return col;
}

fn cp_rain_layers(rd: vec3<f32>, time: f32) -> vec3<f32> {
    let az = atan2(rd.x, -rd.z);
    let horiz = length(rd.xz);
    let cylY = rd.y / max(horiz, 0.22);
    let fade = smoothstep(0.22, 0.56, horiz);

    var acc = 0.0;
    {
        let slanted = az + cylY * 0.045;
        let u = fract(slanted / TAU + 0.5) * 320.0;
        let colId = floor(u);
        let fx = abs(fract(u) - 0.5);
        let phase = fract(cylY * 3.0 + time * (1.55 + hash11(colId * 3.1) * 0.85) + hash11(colId * 7.3));
        let streak = smoothstep(0.11, 0.0, fx) * smoothstep(0.20, 0.0, abs(phase - 0.5)) * step(0.68, hash11(colId * 5.7 + 1.1));
        acc = acc + streak * 0.16;
    }
    {
        let slanted = az + cylY * 0.075;
        let u = fract(slanted / TAU + 0.5) * 185.0;
        let colId = floor(u);
        let fx = abs(fract(u) - 0.5);
        let phase = fract(cylY * 1.9 + time * (2.35 + hash11(colId * 4.3 + 9.0) * 1.1) + hash11(colId * 11.1));
        let streak = smoothstep(0.065, 0.0, fx) * smoothstep(0.15, 0.0, abs(phase - 0.5)) * step(0.80, hash11(colId * 8.9 + 3.2));
        acc = acc + streak * 0.34;
    }

    let dMag = 0.5 + 0.5 * cos(az + 0.48);
    let dCyan = 0.5 + 0.5 * cos(az - 0.62);
    let rainTint = vec3<f32>(0.10, 0.13, 0.24)
        + vec3<f32>(1.15, 0.20, 0.62) * pow(dMag, 2.2) * 0.65
        + vec3<f32>(0.12, 0.88, 1.20) * pow(dCyan, 2.2) * 0.65;
    return rainTint * acc * fade * select(0.22, 0.48, rd.y >= 0.0);
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let pxRad = max(length(fwidth(rd)), 0.0008);
    let time = sky.params.y;
    var col: vec3<f32>;

    if (rd.y >= 0.0) {
        col = cp_sky_and_city(rd, pxRad, time, false);
    } else {
        let dist = 2.4 / max(-rd.y, 0.005);
        let gp = rd.xz * dist;
        let atten = 1.0 / (1.0 + dist * 0.065);

        let puddle = smoothstep(0.38, 0.60, fbm3_fast(gp * 0.30 + vec2<f32>(4.1, 8.7)));
        let rCell = floor(gp * 1.65);
        let rLocal = fract(gp * 1.65) - vec2<f32>(0.5);
        let rRand = hash12(rCell);
        let rT = fract(time * (0.60 + rRand * 0.50) + rRand * 5.0);
        let rCenter = (hash22(rCell + vec2<f32>(3.7)) - vec2<f32>(0.5)) * 0.42;
        let rDist = length(rLocal - rCenter);
        let ring = sin((rDist - rT * 0.42) * 44.0) * exp(-abs(rDist - rT * 0.42) * 26.0) * (1.0 - rT) * puddle;

        let broadWav = vec2<f32>(vnoise2(gp * 2.4) - 0.5, vnoise2(gp * 2.4 + vec2<f32>(13.1, 7.7)) - 0.5);
        let rough = mix(0.032, 0.008, puddle) * atten;
        let N = normalize(vec3<f32>(
            broadWav.x * rough + (rLocal.x - rCenter.x) * ring * 0.065 * atten,
            1.0,
            broadWav.y * rough + (rLocal.y - rCenter.y) * ring * 0.065 * atten
        ));

        var refl = reflect(rd, N);
        refl.y = max(refl.y, 0.002);
        let cityRefl = cp_sky_and_city(normalize(refl), pxRad, time, true);

        let ndv = saturate(-rd.y);
        let f0 = mix(0.03, 0.14, puddle);
        let fresnel = f0 + (1.0 - f0) * pow(1.0 - ndv, 3.4);
        let grain = 0.80 + 0.35 * vnoise2(gp * 5.0);
        let asphalt = vec3<f32>(0.006, 0.006, 0.013) * grain;
        col = mix(asphalt, cityRefl * mix(0.28, 0.90, puddle), fresnel);

        let fw = max(vec2<f32>(dist * pxRad * 0.35 / max(-rd.y, 0.08)), vec2<f32>(0.004));
        let grid = abs(fract(gp * 0.35 - vec2<f32>(0.5)) - vec2<f32>(0.5)) / fw;
        let seam = (1.0 - saturate(min(grid.x, grid.y))) * exp(-dist * 0.10) * (1.0 - puddle * 0.65);
        col = col * (1.0 - seam * 0.32);

        let horBlend = exp(-abs(rd.y) * 55.0);
        col = mix(col, cityRefl * 0.62, horBlend);
    }

    col = col + cp_rain_layers(rd, time);
    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_FOREST: &str = r#"
fn fn_star_layer(rd: vec3<f32>, scale: f32, density: f32, minSig: f32, maxSig: f32, brightness: f32, withHalo: bool, time: f32, seed: f32) -> vec3<f32> {
    let p = rd * scale;
    let base = floor(p);
    let f = fract(p);
    var acc = vec3<f32>(0.0);

    let offs = step(vec3<f32>(0.5), f) - vec3<f32>(1.0);
    for (var iz: i32 = 0; iz <= 1; iz = iz + 1) {
        for (var iy: i32 = 0; iy <= 1; iy = iy + 1) {
            for (var ix: i32 = 0; ix <= 1; ix = ix + 1) {
                let cell = base + offs + vec3<f32>(f32(ix), f32(iy), f32(iz));
                let h = hash33(cell + vec3<f32>(seed));
                if (h.x > density) {
                    let starDir = normalize(cell + vec3<f32>(0.18) + 0.64 * h);
                    let d = length(rd - starDir);
                    let mag = pow(fract(h.y * 17.3), 3.4);
                    let sigma = mix(minSig, maxSig, mag);
                    let core = exp(-(d * d) / (2.0 * sigma * sigma));
                    var halo = 0.0;
                    if (withHalo && mag > 0.45) {
                        halo = exp(-(d * d) / (2.0 * 0.0040 * 0.0040)) * (mag - 0.45) * 0.24;
                    }
                    let airmass = 1.0 / max(rd.y, 0.14);
                    let twAmp = mix(0.05, 0.22, saturate((airmass - 1.0) / 4.5));
                    let tw = (1.0 - twAmp) + twAmp * (0.5 + 0.5 * sin(time * (2.2 + h.z * 3.5) + h.y * TAU));
                    let ext = exp(-0.22 * max(airmass - 1.0, 0.0));
                    let flux = mix(0.18, 2.40, mag) * brightness * tw * ext;
                    acc = acc + blackbody_star(h.z) * (core + halo) * flux;
                }
            }
        }
    }
    return acc;
}

fn fn_milky_way(rd: vec3<f32>) -> vec3<f32> {
    let pole = normalize(vec3<f32>(0.54, 0.42, 0.728));
    let lat = dot(rd, pole);
    let galX = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), pole));
    let galZ = cross(pole, galX);
    let along = atan2(dot(rd, galZ), dot(rd, galX));

    let gUv = vec2<f32>(along * 1.9, lat * 6.2);
    let band = exp(-lat * lat * 16.0);
    let coreBand = exp(-lat * lat * 52.0);
    let clouds = fbm2(gUv * 1.2 + vec2<f32>(2.4, 1.1));
    let fine = fbm3_fast(gUv * 3.8 - vec2<f32>(5.1, 2.8));

    let riftWarp = (fbm3_fast(vec2<f32>(along * 2.2, lat * 4.5) + vec2<f32>(7.3, 3.1)) - 0.5) * 0.10;
    let rift = exp(-pow((lat - riftWarp) / 0.052, 2.0)) * smoothstep(0.28, 0.84, fine);

    let lum = saturate(clouds * 0.72 + fine * 0.34 - rift * 0.62);
    let coreBoost = 0.62 + 0.52 * cos(along - 0.55);
    let outerCol = vec3<f32>(0.14, 0.24, 0.46);
    let coreCol = vec3<f32>(0.56, 0.45, 0.35);
    let mw = mix(outerCol, coreCol, coreBand * saturate(coreBoost));

    let elevFade = smoothstep(0.05, 0.28, rd.y);
    return mw * lum * band * elevFade * (0.30 + 0.16 * coreBoost);
}

fn fn_aurora(rd: vec3<f32>, time: f32) -> vec3<f32> {
    if (rd.y < 0.06) {
        return vec3<f32>(0.0);
    }
    let p = rd.xz / (rd.y + 0.24);
    let az = atan2(rd.x, -rd.z);
    let northFocus = exp(-pow(wrap_angle(az + 0.38) * 1.05, 2.0));

    var acc = vec3<f32>(0.0);
    for (var i: i32 = 0; i < 2; i = i + 1) {
        let fi = f32(i);
        let wave = sin(p.x * (0.90 + fi * 0.40) + time * (0.14 + fi * 0.05) + fi * 2.1) * 0.48
            + sin(p.x * 2.05 - time * 0.10 + fi) * 0.20;
        let ribbonDist = abs(p.y + 1.42 + fi * 0.58 - wave);
        let ribbon = exp(-ribbonDist * ribbonDist * (3.6 + fi * 1.5));

        let rays = fbm3_fast(vec2<f32>(p.x * 5.2 + wave * 1.5, time * 0.08 + fi * 3.7));
        let vert = smoothstep(0.08, 0.22, rd.y) * smoothstep(0.74, 0.20, rd.y);
        let hFrac = saturate((rd.y - 0.10) / 0.42);

        let lowCol = vec3<f32>(0.05, 0.92, 0.48);
        let midCol = vec3<f32>(0.07, 0.56, 0.74);
        let highCol = vec3<f32>(0.46, 0.12, 0.72);
        var bandCol = mix(lowCol, midCol, smoothstep(0.0, 0.44, hFrac));
        bandCol = mix(bandCol, highCol, smoothstep(0.36, 0.92, hFrac));

        acc = acc + bandCol * ribbon * (0.40 + 0.85 * rays) * vert * (1.0 - fi * 0.24);
    }
    return acc * northFocus * 0.36;
}

fn fn_pine_mask(az: f32, el: f32, pxRad: f32, freq: f32, seed: f32, baseH: f32, scaleH: f32) -> vec2<f32> {
    var rim = 0.0;
    if (el > baseH + scaleH * 1.15) {
        return vec2<f32>(0.0, 0.0);
    }
    let aa = max(pxRad * 0.9, 0.0010);
    var mask = smoothstep(baseH + aa, baseH - aa, el);
    let xAA = clamp(pxRad * freq / TAU * 0.9, 0.014, 0.075);

    let u = fract(az / TAU + 0.5) * freq;
    for (var k: i32 = -1; k <= 1; k = k + 1) {
        let id = floor(u) + f32(k);
        let wrapId = id - freq * floor(id / freq);
        let rH = hash11(wrapId * 3.71 + seed);
        let rW = mix(0.32, 0.64, hash11(wrapId * 7.13 + seed + 4.2));
        let jitter = (hash11(wrapId * 11.37 + seed + 1.9) - 0.5) * 0.72;
        let dx = abs(u - (id + 0.5 + jitter));

        let treeH = baseH + (0.28 + 0.72 * pow(rH, 1.35)) * scaleH;
        if (el < treeH + aa) {
            let t = saturate((el - baseH * 0.4) / max(treeH - baseH * 0.4, 0.005));
            let tierCount = mix(5.0, 8.0, hash11(wrapId * 5.9 + seed));
            let tier = fract(t * tierCount + rH * 1.7);
            let branchStep = 0.42 + 0.58 * pow(1.0 - tier, 0.72);
            let needleJag = 0.84 + 0.30 * hash11(floor(t * 26.0) * 13.7 + wrapId * 5.1 + seed);
            var halfW = rW * pow(1.0 - t, 0.88) * branchStep * needleJag;
            halfW = max(halfW, rW * 0.10 * (1.0 - t));

            let treeM = smoothstep(halfW + xAA, halfW - xAA, dx) * smoothstep(treeH + aa, treeH - aa, el);
            let edge = exp(-abs(dx - halfW) * 18.0) * treeM * smoothstep(0.15, 0.95, t);
            mask = max(mask, treeM);
            rim = max(rim, edge);
        }
    }
    return vec2<f32>(mask, rim);
}

fn fn_sky_and_forest(rd: vec3<f32>, moonDir: vec3<f32>, pxRad: f32, time: f32, drawFireflies: bool, isReflection: bool) -> vec3<f32> {
    let el = asin(clamp(rd.y, -1.0, 1.0));
    let az = atan2(rd.x, -rd.z);
    let y = max(rd.y, 0.0);

    let zenith = vec3<f32>(0.0022, 0.0052, 0.017);
    let horizon = vec3<f32>(0.015, 0.032, 0.062);
    var col = mix(horizon, zenith, smoothstep(0.0, 0.44, y));

    col = col + fn_milky_way(rd);
    col = col + fn_aurora(rd, time);

    let cosM = dot(rd, moonDir);
    let moonAng = acos(clamp(cosM, -1.0, 1.0));
    col = col + vec3<f32>(0.32, 0.44, 0.66) * exp(-moonAng * moonAng * 520.0) * 0.48;
    col = col + vec3<f32>(0.16, 0.28, 0.52) * exp(-moonAng * moonAng * 120.0) * 0.36;
    col = col + vec3<f32>(0.06, 0.12, 0.25) * exp(-moonAng * moonAng * 9.0) * 0.18;

    let moonCover = smoothstep(0.0365, 0.0338, moonAng);
    let starVis = (1.0 - exp(-moonAng * moonAng * 95.0) * 0.85) * (1.0 - moonCover) * smoothstep(0.02, 0.11, rd.y);
    if (starVis > 0.01 && !isReflection) {
        var stars = fn_star_layer(rd, 175.0, 0.964, 0.00050, 0.00095, 0.65, false, time, 11.3);
        stars = stars + fn_star_layer(rd, 84.0, 0.976, 0.00075, 0.00145, 1.55, true, time, 47.9);
        col = col + stars * starVis;
    }

    if (!isReflection) {
        let cycle = floor(time / 13.0);
        let localT = fract(time / 13.0);
        if (localT < 0.075 && rd.y > 0.18) {
            let pT = localT / 0.075;
            let sAz = (hash11(cycle * 9.7 + 1.3) - 0.5) * 1.4;
            let sEl = 0.46 + hash11(cycle * 5.3 + 4.1) * 0.28;
            let head = vec2<f32>(sAz + pT * 0.28, sEl - pT * 0.16);
            let tail = vec2<f32>(sAz + max(pT - 0.22, 0.0) * 0.28, sEl - max(pT - 0.22, 0.0) * 0.16);
            let q = vec2<f32>(wrap_angle(az - head.x) * cos(el), el - head.y);
            let dir2 = tail - head;
            let proj = saturate(dot(q, dir2) / max(dot(dir2, dir2), 1e-6));
            let dist = length(q - dir2 * proj);
            let streak = exp(-dist * dist * 420000.0) * (1.0 - proj) * sin(pT * PI);
            col = col + vec3<f32>(1.4, 1.6, 2.0) * streak * 1.6;
        }
    }

    if (moonCover > 0.001) {
        let mUp = normalize(cross(moonDir, vec3<f32>(0.0, 1.0, 0.0)));
        let mSide = cross(mUp, moonDir);
        let mLocal = vec2<f32>(dot(rd, mUp), dot(rd, mSide)) / 0.0355;
        let mz = sqrt(saturate(1.0 - dot(mLocal, mLocal)));
        let mNorm = normalize(vec3<f32>(mLocal.x, mLocal.y, mz));

        let maria = smoothstep(0.40, 0.68, fbm2(mLocal * 3.2 + vec2<f32>(2.8, 5.4)));
        let detail = fbm3_fast(mLocal * 10.5 + vec2<f32>(1.1, 3.7));
        var albedo = mix(vec3<f32>(0.92, 0.90, 0.84), vec3<f32>(0.36, 0.40, 0.48), maria * 0.88);
        albedo = albedo * (0.80 + 0.34 * detail);

        let moonSun = normalize(vec3<f32>(0.55, 0.24, 0.80));
        let ndl = saturate(dot(mNorm, moonSun));
        let limbDark = pow(max(mz, 0.02), 0.26);
        let phase = smoothstep(-0.08, 0.26, dot(mNorm, moonSun)) * (0.30 + 0.70 * pow(ndl, 0.65));
        let disk = albedo * (0.04 + phase * 1.02) * limbDark;
        col = mix(col, disk, moonCover);
    }

    let ring = normalize(rd.xz + vec2<f32>(1e-5, 0.0));
    let valleyOpen = 1.0 - 0.52 * exp(-pow(wrap_angle(az - 0.24) * 1.8, 2.0));
    let farMtn = (0.052 + ridge2(ring * 3.1 + vec2<f32>(8.1, 4.7)) * 0.115) * mix(0.48, 1.0, valleyOpen);
    let mFar = smoothstep(farMtn + 0.002, farMtn - 0.002, el);
    if (mFar > 0.001) {
        let rim = exp(-max(farMtn - el, 0.0) * 120.0) * (0.4 + 0.6 * pow(saturate(cosM * 0.5 + 0.5), 2.0));
        var mCol = vec3<f32>(0.010, 0.018, 0.035) + vec3<f32>(0.08, 0.14, 0.24) * rim * 0.55;
        let mist = exp(-max(el, 0.0) * 26.0);
        mCol = mix(mCol, vec3<f32>(0.024, 0.044, 0.072), mist * 0.62);
        col = mix(col, mCol, mFar);
    }

    let shoreLift = 0.52 + 0.78 * smoothstep(0.08, 0.72, abs(wrap_angle(az - 0.18)));
    let pineFar = fn_pine_mask(az + 0.12, el, pxRad, 108.0, 5.4, 0.012, 0.095 * shoreLift);
    let farMist = exp(-max(el, 0.0) * 32.0);
    col = mix(col, mix(vec3<f32>(0.005, 0.013, 0.020), vec3<f32>(0.018, 0.036, 0.052), farMist * 0.45), pineFar.x);

    let pineNear = fn_pine_mask(az - 0.07, el, pxRad, 62.0, 19.8, 0.005, 0.095 * shoreLift);
    let moonRim = 0.35 + 0.65 * pow(saturate(cosM * 0.5 + 0.5), 2.5);
    let treeCol = vec3<f32>(0.002, 0.006, 0.009) + vec3<f32>(0.026, 0.058, 0.092) * pineNear.y * moonRim * 0.42;
    col = mix(col, treeCol, pineNear.x);

    if (drawFireflies && el > -0.02 && el < 0.18) {
        for (var f: i32 = 0; f < 10; f = f + 1) {
            let ff = f32(f);
            let baseAz = (ff / 10.0 - 0.5) * 4.4 + (hash11(ff * 5.7 + 1.1) - 0.5) * 0.35;
            let fAz = wrap_angle(baseAz + sin(time * (0.14 + hash11(ff * 3.1) * 0.12) + ff * 1.9) * 0.06);
            let fEl = 0.022 + hash11(ff * 8.3 + 2.7) * 0.072
                + sin(time * (0.28 + hash11(ff * 4.9) * 0.22) + ff * 2.7) * 0.012;
            let daz = wrap_angle(az - fAz) * cos(el);
            let del = el - fEl;
            let d2 = daz * daz + del * del;
            let pulse = pow(0.5 + 0.5 * sin(time * (0.85 + hash11(ff * 6.1) * 0.65) + ff * 3.4), 2.2);
            let glow = exp(-d2 * 155000.0) + exp(-d2 * 16000.0) * 0.18;
            col = col + vec3<f32>(1.45, 1.24, 0.28) * glow * pulse * 1.05;
        }
    }

    return col;
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let pxRad = max(length(fwidth(rd)), 0.0008);
    let time = sky.params.y;
    let moonDir = normalize(vec3<f32>(0.50, 0.37, -0.783));
    var col: vec3<f32>;

    if (rd.y >= 0.0) {
        col = fn_sky_and_forest(rd, moonDir, pxRad, time, true, false);
    } else {
        let dist = 2.0 / max(-rd.y, 0.0045);
        let wp = rd.xz * dist;
        let atten = 1.0 / (1.0 + dist * 0.05);

        let r1 = wp * vec2<f32>(1.3, 3.0) + vec2<f32>(time * 0.11, -time * 0.17);
        let r2 = wp * vec2<f32>(2.8, 5.8) + vec2<f32>(-time * 0.14, time * 0.13);
        let nx = ((vnoise2(r1) - 0.5) * 0.65 + (vnoise2(r2) - 0.5) * 0.35) * 0.030 * atten;
        let nz = (vnoise2(r1 + vec2<f32>(4.7, 2.1)) - 0.5) * 0.042 * atten;
        let N = normalize(vec3<f32>(nx, 1.0, nz));

        var refl = reflect(rd, N);
        refl.y = max(refl.y, 0.0015);
        let envRefl = fn_sky_and_forest(normalize(refl), moonDir, pxRad, time, false, true);

        let ndv = saturate(-rd.y);
        let fresnel = 0.03 + 0.97 * pow(1.0 - ndv, 4.0);
        let deepWater = vec3<f32>(0.0022, 0.0055, 0.012);
        col = mix(deepWater, envRefl * 0.86, fresnel);

        let halfV = normalize(moonDir - rd);
        let specBroad = pow(saturate(dot(N, halfV)), 72.0);
        let specTight = pow(saturate(dot(N, halfV)), 520.0);
        let pathFade = smoothstep(0.0, 0.035, -rd.y);
        col = col + vec3<f32>(0.24, 0.38, 0.68) * specBroad * 0.22 * pathFade;
        col = col + vec3<f32>(1.05, 1.22, 1.50) * specTight * 0.95 * pathFade;

        let horBlend = exp(-abs(rd.y) * 90.0);
        col = mix(col, envRefl * 0.82, horBlend);
    }

    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_SPACE: &str = r#"
fn sp_star_layer(rd: vec3<f32>, scale: f32, density: f32, minSig: f32, maxSig: f32, brightness: f32, withHalo: bool, time: f32, seed: f32) -> vec3<f32> {
    let p = rd * scale;
    let base = floor(p);
    let f = fract(p);
    var acc = vec3<f32>(0.0);

    let offs = step(vec3<f32>(0.5), f) - vec3<f32>(1.0);
    for (var iz: i32 = 0; iz <= 1; iz = iz + 1) {
        for (var iy: i32 = 0; iy <= 1; iy = iy + 1) {
            for (var ix: i32 = 0; ix <= 1; ix = ix + 1) {
                let cell = base + offs + vec3<f32>(f32(ix), f32(iy), f32(iz));
                let h = hash33(cell + vec3<f32>(seed));
                if (h.x > density) {
                    let starDir = normalize(cell + vec3<f32>(0.18) + 0.64 * h);
                    let d = length(rd - starDir);
                    let mag = pow(fract(h.y * 17.3), 3.2);
                    let sigma = mix(minSig, maxSig, mag);
                    let core = exp(-(d * d) / (2.0 * sigma * sigma));
                    var halo = 0.0;
                    if (withHalo && mag > 0.42) {
                        halo = exp(-(d * d) / (2.0 * 0.0046 * 0.0046)) * (mag - 0.42) * 0.28;
                    }
                    let tw = 0.90 + 0.10 * sin(time * (1.2 + h.z * 2.4) + h.y * TAU);
                    let flux = mix(0.18, 2.50, mag) * brightness * tw;
                    acc = acc + blackbody_star(h.z) * (core + halo) * flux;
                }
            }
        }
    }
    return acc;
}

fn sp_nebula(rd: vec3<f32>, time: f32) -> vec3<f32> {
    let pole = normalize(vec3<f32>(-0.34, 0.66, 0.67));
    let lat = dot(rd, pole);
    let ax = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), pole));
    let azVec = cross(pole, ax);
    let g = vec3<f32>(dot(rd, ax), lat, dot(rd, azVec));

    let drift = time * 0.003;
    let pA = g.xz * 2.1 + vec2<f32>(g.y * 1.4 + drift, -g.y * 1.1);
    let pB = vec2<f32>(g.x + g.y * 1.2, g.z - g.y * 1.3) * 2.8 - vec2<f32>(drift * 0.7, 0.0);

    let w1 = fbm3_fast(pA + vec2<f32>(3.2, 1.7));
    let w2 = fbm2(pB + vec2<f32>(w1 * 1.15, -w1 * 0.90) + vec2<f32>(7.4, 5.1));
    let fine = fbm3_fast(pA * 2.4 + vec2<f32>(w2 * 0.85, -w1 * 0.65));

    let band = exp(-lat * lat * 5.0);
    let dustLane = exp(-pow((lat - (w1 - 0.5) * 0.28) / 0.10, 2.0)) * smoothstep(0.32, 0.78, fine);

    let tealMask = smoothstep(0.30, 0.78, w2) * band;
    let roseMask = smoothstep(0.46, 0.84, w1 * 0.62 + fine * 0.42) * exp(-lat * lat * 11.0);
    let violetMask = smoothstep(0.28, 0.75, 1.0 - w1 * 0.65 + w2 * 0.5) * exp(-lat * lat * 3.0);

    var col = vec3<f32>(0.018, 0.118, 0.190) * tealMask * 0.64;
    col = col + vec3<f32>(0.115, 0.042, 0.205) * violetMask * 0.42;
    col = col + vec3<f32>(0.440, 0.135, 0.170) * roseMask * 0.48;
    col = col + vec3<f32>(0.500, 0.350, 0.185) * pow(max(roseMask * fine, 0.0), 1.6) * 0.40;
    return col * saturate(1.0 - dustLane * 0.72);
}

fn sp_eval_ring(hitP: vec3<f32>, planetC: vec3<f32>, R: f32, sunDir: vec3<f32>) -> vec4<f32> {
    let rel = hitP - planetC;
    let r = length(rel) / R;
    if (r < 1.32 || r > 2.55) {
        return vec4<f32>(0.0);
    }
    let innerEdge = smoothstep(1.32, 1.40, r);
    let outerEdge = smoothstep(2.55, 2.46, r);
    let cRing = smoothstep(1.34, 1.56, r) * 0.35;
    let bRing = smoothstep(1.56, 1.62, r) * smoothstep(2.04, 1.98, r) * 0.95;
    let aRing = smoothstep(2.11, 2.16, r) * smoothstep(2.52, 2.46, r) * 0.76;
    let encke = 1.0 - 0.82 * exp(-pow((r - 2.34) / 0.014, 2.0));
    let fineStr = 0.78 + 0.22 * sin(r * 92.0) * sin(r * 27.0 + 1.2);
    let alpha = saturate((cRing + bRing + aRing) * encke * fineStr * innerEdge * outerEdge) * 0.86;

    let bProj = dot(rel, sunDir);
    let perp = rel - sunDir * bProj;
    let shadowDist = length(perp) / R;
    let inShadow = select(1.0, smoothstep(0.95, 1.04, shadowDist), bProj < 0.0);

    let warmIce = vec3<f32>(0.94, 0.85, 0.72);
    let coolIce = vec3<f32>(0.62, 0.74, 0.92);
    var ringCol = mix(coolIce, warmIce, smoothstep(1.55, 2.25, r));
    ringCol = ringCol * (0.82 + 0.30 * sin(r * 45.0 + 0.8));
    let lit = 0.045 + 0.955 * inShadow;
    return vec4<f32>(ringCol * lit * 1.15, alpha);
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let time = sky.params.y;
    var col = vec3<f32>(0.0012, 0.0018, 0.0042);

    let spin = time * 0.0022;
    let cs = cos(spin);
    let sn = sin(spin);
    let rdStar = vec3<f32>(rd.x * cs - rd.z * sn, rd.y, rd.x * sn + rd.z * cs);

    col = col + sp_nebula(rdStar, time);
    col = col + sp_star_layer(rdStar, 195.0, 0.956, 0.00048, 0.00095, 0.72, false, time, 17.1);
    col = col + sp_star_layer(rdStar, 92.0, 0.972, 0.00072, 0.00150, 1.65, true, time, 63.4);

    let sunDir = normalize(vec3<f32>(-0.68, 0.34, -0.65));
    let cosS = dot(rd, sunDir);
    if (cosS > 0.25) {
        let ang = acos(clamp(cosS, -1.0, 1.0));
        col = col + vec3<f32>(1.15, 0.86, 0.56) * exp(-ang * ang * 22.0) * 0.14;
        col = col + vec3<f32>(1.65, 1.28, 0.88) * exp(-ang * ang * 480.0) * 0.55;
        col = col + vec3<f32>(5.0, 4.4, 3.6) * exp(-ang * ang * 22000.0) * 1.35;

        let sUp = normalize(cross(sunDir, vec3<f32>(0.0, 1.0, 0.0)));
        let sSide = cross(sUp, sunDir);
        let sLoc = vec2<f32>(dot(rd, sUp), dot(rd, sSide));
        let spikeH = exp(-abs(sLoc.y) * 260.0) * exp(-abs(sLoc.x) * 14.0);
        let spikeV = exp(-abs(sLoc.x) * 260.0) * exp(-abs(sLoc.y) * 14.0);
        col = col + vec3<f32>(1.35, 1.18, 0.95) * (spikeH + spikeV) * 0.52;
    }

    let planetDir = normalize(vec3<f32>(0.45, 0.14, -0.882));
    let planetDist = 5.4;
    let R = 1.02;
    let P = planetDir * planetDist;
    let ringN = normalize(vec3<f32>(-0.24, 0.90, 0.36));

    let b = dot(rd, P);
    let c = dot(P, P) - R * R;
    let disc = b * b - c;
    let hitSphere = (disc > 0.0 && b > 0.0);
    let tSphere = select(1e9, b - sqrt(max(disc, 0.0)), hitSphere);

    let denom = dot(rd, ringN);
    let tRing = select(-1.0, dot(P, ringN) / denom, abs(denom) > 1e-4);
    var ringSample = vec4<f32>(0.0);
    if (tRing > 0.0) {
        ringSample = sp_eval_ring(rd * tRing, P, R, sunDir);
    }

    let perpDist = length(P - rd * max(b, 0.0)) / R;
    if (b > 0.0 && perpDist > 0.98 && perpDist < 1.38) {
        let limbVec = normalize((rd * b) - P);
        let sunSide = smoothstep(-0.25, 0.75, dot(limbVec, sunDir));
        let halo = exp(-(perpDist - 1.0) * 14.0) * sunSide;
        col = col + vec3<f32>(0.38, 0.64, 1.18) * halo * 0.36;
    }

    if (ringSample.a > 0.001 && (!hitSphere || tRing > tSphere)) {
        col = mix(col, ringSample.rgb, ringSample.a);
    }

    if (hitSphere) {
        let hitP = rd * tSphere;
        let N = normalize(hitP - P);

        let pY = ringN;
        let pX = normalize(cross(vec3<f32>(0.0, 0.0, 1.0), pY));
        let pZ = cross(pY, pX);
        let lat = dot(N, pY);
        let lon = atan2(dot(N, pZ), dot(N, pX)) + time * 0.008;

        let pOrb = vec2<f32>(cos(lon), sin(lon)) * (1.8 + abs(lat) * 0.6);
        let eddy = fbm2(vec2<f32>(pOrb.x * 1.4, lat * 7.5 + pOrb.y * 0.7));
        let fineBand = fbm3_fast(vec2<f32>(pOrb.x * 3.2 + eddy * 1.4, lat * 22.0));
        let bandCoord = lat * 16.0 + (eddy - 0.5) * 2.1;
        let bandWave = 0.5 + 0.5 * sin(bandCoord + sin(bandCoord * 0.45) * 0.9);
        let eqBelt = exp(-pow((lat - 0.16) / 0.11, 2.0));

        let cream = vec3<f32>(0.92, 0.82, 0.66);
        let ochre = vec3<f32>(0.72, 0.44, 0.26);
        let sienna = vec3<f32>(0.56, 0.28, 0.18);
        let slate = vec3<f32>(0.24, 0.36, 0.56);
        var albedo = mix(ochre, cream, bandWave);
        albedo = mix(albedo, sienna, eqBelt * (0.45 + 0.45 * fineBand));
        albedo = mix(albedo, slate, smoothstep(0.44, 0.92, abs(lat)) * 0.76);
        albedo = albedo * (0.80 + 0.34 * fineBand);

        let ndl = dot(N, sunDir);
        let diffuse = smoothstep(-0.08, 0.88, ndl);
        let ndv = saturate(dot(N, -rd));
        let fres = pow(1.0 - ndv, 3.2);

        var ringSh = 1.0;
        let sDen = dot(sunDir, ringN);
        if (abs(sDen) > 1e-4) {
            let ts = dot(P - hitP, ringN) / sDen;
            if (ts > 0.0) {
                let shRing = sp_eval_ring(hitP + sunDir * ts, P, R, sunDir);
                ringSh = 1.0 - shRing.a * 0.82;
            }
        }

        let litCol = albedo * (0.015 + diffuse * ringSh * 1.18);
        let atmo = vec3<f32>(0.36, 0.64, 1.25) * fres * smoothstep(-0.18, 0.65, ndl) * 0.92;
        let nightGlow = vec3<f32>(0.055, 0.065, 0.095) * (1.0 - diffuse) * (0.35 + 0.65 * abs(lat));
        let aa = smoothstep(0.0, 0.065, ndv);
        col = mix(col, litCol + atmo + nightGlow, aa);
    }

    if (ringSample.a > 0.001 && hitSphere && tRing < tSphere) {
        col = mix(col, ringSample.rgb, ringSample.a);
    }

    let moonDir = normalize(vec3<f32>(0.18, 0.33, -0.926));
    let moonAng = acos(clamp(dot(rd, moonDir), -1.0, 1.0));
    let moonMask = smoothstep(0.022, 0.020, moonAng);
    if (moonMask > 0.001) {
        let mU = normalize(cross(moonDir, vec3<f32>(0.0, 1.0, 0.0)));
        let mV = cross(mU, moonDir);
        let ml = vec2<f32>(dot(rd, mU), dot(rd, mV)) / 0.021;
        let mz = sqrt(saturate(1.0 - dot(ml, ml)));
        let mN = normalize(mU * ml.x + mV * ml.y - moonDir * mz);
        let mLit = smoothstep(-0.06, 0.72, dot(mN, sunDir));
        let craters = 0.76 + 0.34 * fbm3_fast(ml * 5.2 + vec2<f32>(4.1, 2.3));
        col = mix(col, vec3<f32>(0.76, 0.80, 0.88) * craters * (0.02 + mLit * 1.05), moonMask);
    }

    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_DEEP_SEA: &str = r#"
fn ds_caustic(p: vec2<f32>, time: f32) -> f32 {
    let q1 = p * 1.25 + vec2<f32>(time * 0.14, -time * 0.11);
    let q2 = rot2(p) * 1.95 + vec2<f32>(-time * 0.13, time * 0.16);
    let p3 = vec2<f32>(0.52 * p.x - 0.85 * p.y, 0.85 * p.x + 0.52 * p.y);
    let q3 = p3 * 2.85 + vec2<f32>(time * 0.10, time * 0.12);
    let n1 = abs(vnoise2(q1) * 2.0 - 1.0);
    let n2 = abs(vnoise2(q2) * 2.0 - 1.0);
    let n3 = abs(vnoise2(q3) * 2.0 - 1.0);
    let net = min(n1, n2 * 0.92) * 0.72 + n3 * 0.28;
    return pow(saturate(1.0 - net), 3.6);
}

fn ds_plankton(rd: vec3<f32>, scale: f32, density: f32, speed: f32, time: f32, seed: f32, tint: vec3<f32>) -> vec3<f32> {
    let p = rd * scale + vec3<f32>(0.0, -time * speed, 0.0);
    let base = floor(p);
    let f = fract(p);
    var acc = vec3<f32>(0.0);

    let offs = step(vec3<f32>(0.5), f) - vec3<f32>(1.0);
    for (var iz: i32 = 0; iz <= 1; iz = iz + 1) {
        for (var iy: i32 = 0; iy <= 1; iy = iy + 1) {
            for (var ix: i32 = 0; ix <= 1; ix = ix + 1) {
                let cell = base + offs + vec3<f32>(f32(ix), f32(iy), f32(iz));
                let h = hash33(cell + vec3<f32>(seed));
                if (h.x > density) {
                    let drift = vec3<f32>(
                        sin(time * (0.45 + h.y * 0.5) + h.z * TAU),
                        cos(time * (0.35 + h.z * 0.4) + h.y * TAU),
                        sin(time * (0.40 + h.x * 0.4) + h.y * 4.0)
                    ) * 0.16;
                    let pos = cell + vec3<f32>(0.25) + 0.50 * h + drift;
                    let d = length(p - pos);
                    let pulse = pow(0.5 + 0.5 * sin(time * (1.1 + h.y * 1.8) + h.z * TAU), 2.0);
                    let glow = exp(-d * d * 85.0) + exp(-d * d * 14.0) * 0.22;
                    acc = acc + tint * glow * (0.35 + 0.65 * pulse) * mix(0.4, 1.3, h.z);
                }
            }
        }
    }
    return acc;
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let time = sky.params.y;
    let el = asin(clamp(rd.y, -1.0, 1.0));
    let az = atan2(rd.x, -rd.z);

    let abyss = vec3<f32>(0.0012, 0.0075, 0.018);
    let midOcean = vec3<f32>(0.006, 0.044, 0.088);
    let upperTeal = vec3<f32>(0.020, 0.155, 0.240);
    var col = mix(abyss, midOcean, smoothstep(-0.75, 0.08, rd.y));
    col = mix(col, upperTeal, smoothstep(0.05, 0.72, rd.y));

    let sunDir = normalize(vec3<f32>(0.18, 0.95, -0.25));

    if (rd.y > 0.36) {
        let sp = rd.xz / max(rd.y, 0.12);
        let w1 = fbm3_fast(sp * 1.65 + vec2<f32>(time * 0.18, -time * 0.14));
        let w2 = fbm3_fast(sp * 4.20 + vec2<f32>(-time * 0.24, time * 0.18) + vec2<f32>(w1 * 1.1, -w1 * 0.8));
        let windowR = length(sp);
        let snell = smoothstep(1.22, 0.58, windowR + (w1 - 0.5) * 0.28);

        let cosS = saturate(dot(rd, sunDir));
        let skyThrough = mix(vec3<f32>(0.06, 0.34, 0.48), vec3<f32>(0.62, 1.02, 1.12), pow(cosS, 2.4));
        let caustNet = ds_caustic(sp * 1.85, time);
        let rippleMod = 0.52 + 0.55 * smoothstep(0.28, 0.78, w2) + caustNet * 0.95;
        let surfaceCol = skyThrough * rippleMod;
        col = mix(col, surfaceCol, snell * 0.84);

        let outerRipple = (1.0 - snell) * smoothstep(0.36, 0.65, rd.y);
        col = col + vec3<f32>(0.015, 0.085, 0.135) * pow(max(w2, 0.0), 2.0) * outerRipple * 0.55;
    }

    if (rd.y > -0.35) {
        let rayUv = vec2<f32>(az * 3.8 + rd.y * 0.45, rd.y * 1.4);
        let r1 = fbm3_fast(vec2<f32>(rayUv.x * 1.4 + time * 0.08, time * 0.04));
        let r2 = 0.5 + 0.5 * sin(az * 9.0 + sin(az * 4.0 - time * 0.25) * 1.4 + time * 0.18);
        let rays = pow(saturate(r1 * 0.65 + r2 * 0.45), 2.8);
        let vertMask = smoothstep(-0.32, 0.28, rd.y) * smoothstep(0.95, 0.42, rd.y);
        let sunBias = 0.42 + 0.58 * saturate(dot(normalize(rd.xz + vec2<f32>(1e-5, 0.0)), normalize(sunDir.xz)) * 0.5 + 0.5);
        col = col + vec3<f32>(0.06, 0.34, 0.46) * rays * vertMask * sunBias * 0.52;
    }

    let ring = normalize(rd.xz + vec2<f32>(1e-5, 0.0));
    let ridgeH = -0.06 + ridge2(ring * 2.8 + vec2<f32>(4.2, 9.1)) * 0.17;
    let ridgeMask = smoothstep(ridgeH + 0.008, ridgeH - 0.008, el) * smoothstep(-0.42, -0.08, el);
    if (ridgeMask > 0.001) {
        let reefCol = mix(vec3<f32>(0.002, 0.014, 0.028), vec3<f32>(0.005, 0.032, 0.056), smoothstep(-0.22, 0.08, el));
        col = mix(col, reefCol, ridgeMask * 0.72);
    }

    if (rd.y < -0.14) {
        let dist = 3.2 / max(-rd.y, 0.02);
        let gp = rd.xz * dist;
        let sandWave = 0.5 + 0.5 * sin(gp.x * 2.2 + vnoise2(gp * 0.6) * 2.4);
        let caust = ds_caustic(gp * 0.35, time);
        let floorFade = exp(-dist * 0.085) * smoothstep(-0.14, -0.34, rd.y);
        let sandCol = vec3<f32>(0.006, 0.024, 0.042) * (0.75 + 0.35 * sandWave)
            + vec3<f32>(0.035, 0.24, 0.32) * caust * 0.48;
        col = mix(col, sandCol, floorFade * 0.78);
    }

    col = col + ds_plankton(rd, 13.0, 0.89, 0.18, time, 11.7, vec3<f32>(0.12, 0.88, 1.05)) * 0.42;
    col = col + ds_plankton(rd, 7.5, 0.93, 0.12, time, 37.3, vec3<f32>(0.22, 1.05, 0.82)) * 0.58;

    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_LANTERNS: &str = r#"
fn ln_lantern_layer(
    az: f32,
    el: f32,
    time: f32,
    cols: f32,
    rows: f32,
    riseSpeed: f32,
    sizeScale: f32,
    seed: f32,
    gain: f32,
    sparseCut: f32,
    softReflection: bool
) -> vec3<f32> {
    if (el < -0.02 || el > 0.78) {
        return vec3<f32>(0.0);
    }
    let u = fract(az / TAU + 0.5) * cols;
    let v = el * rows - time * riseSpeed;
    let colId = floor(u);
    let rowId = floor(v);
    let cellF = vec2<f32>(fract(u), fract(v)) - vec2<f32>(0.5);

    var acc = vec3<f32>(0.0);
    for (var dy: i32 = -1; dy <= 1; dy = dy + 1) {
        for (var dx: i32 = -1; dx <= 1; dx = dx + 1) {
            let cId = colId + f32(dx);
            let wrapC = cId - cols * floor(cId / cols);
            let rId = rowId + f32(dy);

            let h0 = hash12(vec2<f32>(wrapC * 3.17 + seed, rId * 5.71 + seed));
            if (h0 < sparseCut) {
                continue;
            }
            let h1 = hash12(vec2<f32>(wrapC * 7.43 + seed, rId * 2.13 + 9.1));
            let h2 = hash12(vec2<f32>(wrapC * 11.9 + 4.3, rId * 8.27 + seed));

            let sway = sin(time * (0.42 + h1 * 0.35) + h2 * TAU) * 0.14;
            let center = vec2<f32>((h1 - 0.5) * 0.52 + sway, (h2 - 0.5) * 0.52);
            let q = cellF - vec2<f32>(f32(dx), f32(dy)) - center;

            var s = q / sizeScale;
            s.x = s.x * 1.52;

            let taper = mix(0.74, 1.06, saturate(s.y * 0.5 + 0.5));
            let bodyP = vec2<f32>(s.x / taper, s.y);
            let bodyD = length(max(abs(bodyP) - vec2<f32>(0.30, 0.46), vec2<f32>(0.0))) - 0.14;

            let flicker = 0.90 + 0.10 * sin(time * (3.1 + h2 * 4.2) + h0 * TAU);
            let elevFade = smoothstep(-0.01, 0.06, el) * smoothstep(0.76, 0.30, el);

            if (!softReflection) {
                let aa = 0.048;
                let mask = 1.0 - smoothstep(-aa, aa, bodyD);
                let flameGrad = saturate(1.0 - (s.y + 0.52) * 0.92);
                let rib = 0.92 + 0.08 * cos(bodyP.x * 16.0);
                let silkTop = vec3<f32>(1.18, 0.38, 0.08);
                let flameCore = vec3<f32>(3.05, 1.80, 0.64);
                let bodyCol = mix(silkTop, flameCore, pow(flameGrad, 1.65)) * rib;

                let r2 = dot(s, s);
                let halo = exp(-r2 * 1.45) * 0.24 + exp(-r2 * 0.28) * 0.055;
                let haloCol = vec3<f32>(1.40, 0.62, 0.16);
                acc = acc + (bodyCol * mask + haloCol * halo) * flicker * elevFade * gain;
            } else {
                let r2 = dot(s, s);
                let softGlow = exp(-r2 * 1.6) * 0.72 + exp(-r2 * 0.35) * 0.16;
                acc = acc + vec3<f32>(1.55, 0.72, 0.20) * softGlow * flicker * elevFade * gain;
            }
        }
    }
    return acc;
}

fn ln_sky_and_lanterns(rd: vec3<f32>, time: f32, isReflection: bool) -> vec3<f32> {
    let el = asin(clamp(rd.y, -1.0, 1.0));
    let az = atan2(rd.x, -rd.z);
    let y = max(rd.y, 0.0);

    let zenith = vec3<f32>(0.004, 0.004, 0.014);
    let midNight = vec3<f32>(0.016, 0.012, 0.028);
    let warmHor = vec3<f32>(0.095, 0.044, 0.030);
    var col = mix(midNight, zenith, smoothstep(0.08, 0.68, y));
    col = col + warmHor * exp(-y * 6.5) * 0.85;

    if (!isReflection && rd.y > 0.16) {
        let cell = floor(rd * 160.0);
        let h = hash33(cell + vec3<f32>(21.7));
        if (h.x > 0.986) {
            let sc = normalize(cell + vec3<f32>(0.20) + 0.60 * h);
            let d = length(rd - sc);
            let star = exp(-d * d * 480000.0);
            col = col + blackbody_star(h.z) * star * smoothstep(0.16, 0.52, rd.y) * 0.45;
        }
    }

    let ring = normalize(rd.xz + vec2<f32>(1e-5, 0.0));
    let valleyPass = 1.0 - 0.56 * exp(-pow(wrap_angle(az) * 1.9, 2.0));
    let hFar = (0.042 + fbm2(ring * 2.4 + vec2<f32>(3.1, 6.4)) * 0.105) * mix(0.45, 1.0, valleyPass);
    let mFar = smoothstep(hFar + 0.003, hFar - 0.003, el) * step(0.0, el);
    if (mFar > 0.001) {
        let mist = exp(-max(el, 0.0) * 28.0);
        let mCol = mix(vec3<f32>(0.012, 0.010, 0.020), vec3<f32>(0.055, 0.032, 0.028), mist * 0.55);
        col = mix(col, mCol, mFar);
    }

    let hNear = (0.018 + fbm3_fast(ring * 4.2 + vec2<f32>(14.7, 2.9)) * 0.058) * smoothstep(0.12, 0.65, abs(wrap_angle(az)));
    let mNear = smoothstep(hNear + 0.002, hNear - 0.002, el) * step(0.0, el);
    if (mNear > 0.001) {
        col = mix(col, vec3<f32>(0.005, 0.005, 0.010), mNear);
    }

    col = col + ln_lantern_layer(az + 0.17, el, time, 46.0, 20.0, 0.06, 0.13, 3.1, 0.42, 0.72, isReflection);
    col = col + ln_lantern_layer(az - 0.31, el, time, 28.0, 12.0, 0.09, 0.18, 17.4, 0.78, 0.78, isReflection);
    col = col + ln_lantern_layer(az + 0.62, el, time, 16.0, 7.0, 0.12, 0.24, 41.9, 1.05, 0.86, isReflection);

    return col;
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let time = sky.params.y;
    var col: vec3<f32>;

    if (rd.y >= 0.0) {
        col = ln_sky_and_lanterns(rd, time, false);
    } else {
        let dist = 2.0 / max(-rd.y, 0.005);
        let wp = rd.xz * dist;
        let atten = 1.0 / (1.0 + dist * 0.055);

        let r1 = wp * vec2<f32>(1.2, 2.8) + vec2<f32>(time * 0.09, -time * 0.14);
        let r2 = wp * vec2<f32>(2.6, 5.2) + vec2<f32>(-time * 0.11, time * 0.10);
        let nx = ((vnoise2(r1) - 0.5) * 0.65 + (vnoise2(r2) - 0.5) * 0.35) * 0.028 * atten;
        let nz = (vnoise2(r1 + vec2<f32>(6.3, 1.9)) - 0.5) * 0.038 * atten;
        let N = normalize(vec3<f32>(nx, 1.0, nz));

        var refl = reflect(rd, N);
        refl.y = max(refl.y, 0.002);
        let envRefl = ln_sky_and_lanterns(normalize(refl), time, true);

        let ndv = saturate(-rd.y);
        let fres = 0.035 + 0.965 * pow(1.0 - ndv, 3.8);
        let deepWater = vec3<f32>(0.0035, 0.003, 0.0075);
        col = mix(deepWater, envRefl * 0.88, fres);

        let horBlend = exp(-abs(rd.y) * 85.0);
        col = mix(col, envRefl * 0.84, horBlend);
    }

    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_CLOUD_SEA: &str = r#"
fn cs_sky(rd: vec3<f32>, sunDir: vec3<f32>, time: f32) -> vec3<f32> {
    let y = max(rd.y, 0.0);
    let cosS = dot(rd, sunDir);
    let sunAmt = saturate(cosS);

    let zenith = vec3<f32>(0.028, 0.052, 0.175);
    let midSky = vec3<f32>(0.145, 0.185, 0.380);
    let lavender = vec3<f32>(0.460, 0.340, 0.480);
    let peach = vec3<f32>(1.120, 0.540, 0.340);

    var col = mix(midSky, zenith, smoothstep(0.16, 0.82, y));
    let band = exp(-y * 6.8);
    let azWarm = pow(saturate(cosS * 0.5 + 0.5), 2.0);
    col = mix(col, mix(lavender, peach, azWarm), band * 0.86);

    col = col + vec3<f32>(1.15, 0.62, 0.36) * pow(sunAmt, 6.0) * 0.28;
    col = col + vec3<f32>(1.55, 0.92, 0.56) * pow(sunAmt, 48.0) * 0.46;

    if (rd.y > 0.28) {
        let cell = floor(rd * 155.0);
        let h = hash33(cell + vec3<f32>(31.4));
        if (h.x > 0.990) {
            let sc = normalize(cell + vec3<f32>(0.20) + 0.60 * h);
            let d = length(rd - sc);
            let s = exp(-d * d * 520000.0);
            let vis = smoothstep(0.28, 0.70, rd.y) * saturate(0.75 - cosS);
            col = col + vec3<f32>(0.84, 0.90, 1.06) * s * vis * 0.45;
        }
    }

    let moonDir = normalize(vec3<f32>(-0.48, 0.44, -0.759));
    let moonAng = acos(clamp(dot(rd, moonDir), -1.0, 1.0));
    col = col + vec3<f32>(0.24, 0.30, 0.52) * exp(-moonAng * moonAng * 260.0) * 0.22;
    if (moonAng < 0.032) {
        let mU = normalize(cross(moonDir, vec3<f32>(0.0, 1.0, 0.0)));
        let mV = cross(mU, moonDir);
        let ml = vec2<f32>(dot(rd, mU), dot(rd, mV)) / 0.028;
        let rOuter = length(ml);
        let rInner = length(ml - vec2<f32>(-0.42, 0.22));
        let cres = smoothstep(1.02, 0.92, rOuter) * smoothstep(0.84, 0.96, rInner);
        col = mix(col, vec3<f32>(1.45, 1.48, 1.62), cres);
    }

    if (rd.y > 0.02) {
        let p = rd.xz / (rd.y + 0.20);
        let cp = p * vec2<f32>(0.75, 1.55) + vec2<f32>(time * 0.006, -time * 0.002);
        let w = vnoise2(cp * 1.4 + vec2<f32>(2.3, 6.1));
        let c = fbm3_fast(cp * 2.1 + vec2<f32>(w * 1.1, 0.0));
        let mask = smoothstep(0.52, 0.82, c) * smoothstep(0.02, 0.20, rd.y) * smoothstep(0.85, 0.24, rd.y);
        let cCol = mix(vec3<f32>(0.54, 0.42, 0.62), vec3<f32>(1.52, 0.86, 0.58), saturate(0.32 + pow(sunAmt, 3.0) * 0.85));
        col = mix(col, cCol, mask * 0.42);
    }

    return col;
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let time = sky.params.y;
    let sunDir = normalize(vec3<f32>(0.42, 0.075, -0.904));
    var skyCol = cs_sky(rd, sunDir, time);

    let el = asin(clamp(rd.y, -1.0, 1.0));
    let ring = normalize(rd.xz + vec2<f32>(1e-5, 0.0));
    let az = atan2(rd.x, -rd.z);
    let peakMaskGate = smoothstep(0.35, 0.95, abs(wrap_angle(az - 0.15)));
    let peakH = (-0.015 + ridge2(ring * 3.8 + vec2<f32>(9.4, 2.7)) * 0.075) * peakMaskGate;
    if (el > 0.0 && el < peakH + 0.003) {
        let pm = smoothstep(peakH + 0.0025, peakH - 0.0025, el) * smoothstep(0.0, 0.016, el);
        let azWarm = pow(saturate(dot(ring, normalize(sunDir.xz)) * 0.5 + 0.5), 2.0);
        let pCol = mix(vec3<f32>(0.28, 0.26, 0.42), vec3<f32>(0.88, 0.56, 0.46), azWarm * 0.72);
        skyCol = mix(skyCol, pCol, pm * 0.68);
    }

    var col = skyCol;
    if (rd.y < 0.02) {
        let negY = max(-rd.y, 0.008);
        let sunStep = normalize(sunDir.xz) * 0.24;
        let cosS = dot(rd, sunDir);
        let azWarm = pow(saturate(cosS * 0.5 + 0.5), 1.8);
        let forwardMie = pow(saturate(cosS), 6.0);

        let horSky = cs_sky(normalize(vec3<f32>(rd.x, 0.015, rd.z)), sunDir, time);
        let deepTrough = mix(vec3<f32>(0.055, 0.068, 0.165), vec3<f32>(0.145, 0.105, 0.205), azWarm);
        let midBillow = mix(vec3<f32>(0.240, 0.235, 0.395), vec3<f32>(0.640, 0.375, 0.365), azWarm);
        let sunlitCrest = mix(vec3<f32>(0.740, 0.620, 0.740), vec3<f32>(1.720, 0.980, 0.600), azWarm);

        var deckCol = deepTrough;
        let wind = vec2<f32>(time * 0.032, time * 0.014);

        for (var i: i32 = 0; i < 3; i = i + 1) {
            let fi = f32(i);
            let alt = 2.8 - fi * 0.68;
            let p = rd.xz * (alt / negY) * (0.20 + fi * 0.055) + wind * (0.7 + fi * 0.28) + vec2<f32>(fi * 4.3, fi * 2.7);
            let baseN = fbm2(p);
            let detail = fbm3_fast(p * 2.35 + vec2<f32>(baseN * 0.65, -baseN * 0.55));
            let hVal = baseN * 0.65 + detail * 0.35;

            let hSun = fbm3_fast(p + sunStep) * 0.65 + fbm3_fast((p + sunStep) * 2.35) * 0.35;
            let lit = saturate((hVal - hSun) * 5.4 + 0.38);
            let puff = smoothstep(0.32 + fi * 0.06, 0.72, hVal);

            var layerCol = mix(deepTrough, midBillow, smoothstep(0.22, 0.68, hVal));
            layerCol = mix(layerCol, sunlitCrest, saturate(lit * smoothstep(0.36, 0.76, hVal) * (0.68 + 0.62 * azWarm)));
            layerCol = layerCol + vec3<f32>(1.50, 0.90, 0.52) * forwardMie * puff * 0.32;

            let layerAlpha = select(puff * (0.64 + fi * 0.14), 1.0, i == 0);
            deckCol = mix(deckCol, layerCol, layerAlpha);
        }

        let horFade = exp(-negY * 22.0);
        deckCol = mix(deckCol, horSky * 0.95, saturate(horFade * 0.90));
        let seaMask = smoothstep(0.02, -0.018, rd.y);
        col = mix(skyCol, deckCol, seaMask);
    }

    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

const THEME_ZEN_GARDEN: &str = r#"
fn zg_pagoda_mask(az: f32, el: f32) -> f32 {
    let dx = wrap_angle(az - 0.62);
    if (abs(dx) > 0.085 || el < 0.035 || el > 0.215) {
        return 0.0;
    }
    let baseY = 0.052;
    var m = 0.0;
    for (var t: i32 = 0; t < 5; t = t + 1) {
        let ft = f32(t);
        let y0 = baseY + ft * 0.023;
        let bodyW = mix(0.026, 0.015, ft / 4.0);
        let eaveW = mix(0.044, 0.024, ft / 4.0);
        let inWall = step(abs(dx), bodyW) * step(y0, el) * step(el, y0 + 0.018);
        let curveLift = pow(saturate(abs(dx) / max(eaveW, 0.001)), 2.2) * 0.0055;
        let roofTop = y0 + 0.019 + (1.0 - abs(dx) / max(eaveW, 0.001)) * 0.007 + curveLift;
        let roofBot = y0 + 0.015 + curveLift * 0.7;
        let inRoof = step(abs(dx), eaveW) * step(roofBot, el) * step(el, roofTop);
        m = max(m, max(inWall, inRoof));
    }
    let spire = step(abs(dx), 0.0022) * step(baseY + 0.115, el) * step(el, baseY + 0.155);
    return max(m, spire);
}

fn zg_bamboo_and_sakura(az: f32, el: f32, time: f32) -> vec3<f32> {
    var wood = 0.0;
    var blossomMask = 0.0;
    var blossomShade = 0.5;

    let sideGate = smoothstep(0.75, 1.18, abs(wrap_angle(az)));
    if (sideGate > 0.01 && el > -0.02 && el < 0.46) {
        let u = fract(az / TAU + 0.5) * 84.0;
        let id = floor(u);
        let fx = fract(u) - 0.5;
        let rExist = hash11(id * 4.71 + 2.3);
        if (rExist > 0.46) {
            let stalkH = 0.18 + hash11(id * 9.13 + 1.1) * 0.24;
            let sway = sin(time * 0.55 + id * 1.7) * 0.10 * saturate(el / max(stalkH, 0.05));
            let lean = (hash11(id * 3.31 + 5.7) - 0.5) * 0.26 * el * 5.0;
            let stalkD = abs(fx - sway - lean);
            let stalkW = mix(0.068, 0.032, saturate(el / max(stalkH, 0.05)));
            let stalk = smoothstep(stalkW + 0.02, stalkW - 0.01, stalkD) * smoothstep(stalkH + 0.01, stalkH - 0.01, el);
            wood = max(wood, stalk * sideGate);

            if (el > 0.06 && el < stalkH + 0.06) {
                let leafN = fbm3_fast(vec2<f32>((u - sway) * 1.6, el * 22.0 + id * 3.1));
                let crownEnv = smoothstep(0.06, 0.14, el) * smoothstep(stalkH + 0.05, stalkH * 0.55, el);
                let leaf = smoothstep(0.42, 0.68, leafN * (1.25 - stalkD * 1.4)) * crownEnv;
                wood = max(wood, leaf * sideGate * 0.92);
            }
        }
    }

    let sDx = wrap_angle(az + 1.02);
    if (abs(sDx) < 0.72 && el > 0.01 && el < 0.56) {
        let trunkX = -0.34 + smoothstep(0.01, 0.28, el) * 0.14 + sin(el * 18.0) * 0.012;
        let trunkW = mix(0.024, 0.011, saturate(el / 0.28));
        let trunk = smoothstep(trunkW + 0.005, trunkW - 0.003, abs(sDx - trunkX)) * smoothstep(0.28, 0.24, el);
        wood = max(wood, trunk * 0.96);

        let archY = 0.25 + 0.08 * sin((sDx + 0.20) * 3.0 + 0.5) - (sDx + 0.20) * 0.08;
        let subArchY = archY - 0.055 + 0.025 * cos((sDx + 0.12) * 6.0);
        let b1 = smoothstep(0.010, 0.004, abs(el - archY + sin(sDx * 14.0) * 0.006))
            * smoothstep(-0.36, -0.22, sDx) * smoothstep(0.46, 0.12, sDx);
        let b2 = smoothstep(0.008, 0.003, abs(el - subArchY + cos(sDx * 16.0) * 0.005))
            * smoothstep(-0.32, -0.18, sDx) * smoothstep(0.32, 0.06, sDx);
        wood = max(wood, max(b1, b2) * 0.94);

        let bUv = vec2<f32>((sDx + 0.04) * 6.4 + sin(time * 0.35) * 0.05, (el - archY) * 10.0);
        let canopy = exp(-(bUv.x * bUv.x * 0.14 + bUv.y * bUv.y * 0.62));
        let clus = fbm2(bUv * 2.4 + vec2<f32>(3.4, 7.1));
        let fine = fbm3_fast(bUv * 6.2 - vec2<f32>(1.9, 4.2));
        let density = (clus * 0.72 + fine * 0.36) * canopy * 1.55;
        blossomMask = smoothstep(0.36, 0.62, density);
        blossomShade = saturate(0.28 + 0.72 * smoothstep(-0.10, 0.10, el - archY) * (0.55 + 0.45 * fine));
    }

    return vec3<f32>(wood, blossomMask, blossomShade);
}

fn zg_stone_lantern(az: f32, el: f32, centerAz: f32) -> vec2<f32> {
    let dx = wrap_angle(az - centerAz);
    if (abs(dx) > 0.18 || el < -0.01 || el > 0.16) {
        return vec2<f32>(0.0, 0.0);
    }
    let fPos = vec2<f32>(dx, el - 0.050);
    let fDist = length(fPos * vec2<f32>(1.0, 1.4));
    let glow = exp(-fDist * fDist * 4600.0) * 1.4 + exp(-fDist * fDist * 180.0) * 0.22;

    let post = step(abs(dx), 0.0075) * step(0.0, el) * step(el, 0.044);
    let base = step(abs(dx), 0.018) * step(0.0, el) * step(el, 0.012);
    let tray = step(abs(dx), 0.016) * step(0.039, el) * step(el, 0.045);
    let capTop = 0.064 + max(0.0, 0.011 - abs(dx) * 0.42);
    let cap = step(abs(dx), 0.025) * step(0.057, el) * step(el, capTop);
    let finial = step(abs(dx), 0.0045) * step(0.072, el) * step(el, 0.080);
    let mask = max(max(post, base), max(tray, max(cap, finial)));
    return vec2<f32>(mask, glow);
}

fn zg_sakura_petals(rd: vec3<f32>, time: f32) -> vec3<f32> {
    let az = atan2(rd.x, -rd.z);
    let horiz = length(rd.xz);
    let cylY = rd.y / max(horiz, 0.25);
    let fade = smoothstep(0.25, 0.58, horiz) * smoothstep(-0.45, 0.05, rd.y);
    if (fade < 0.01) {
        return vec3<f32>(0.0);
    }

    var acc = 0.0;
    for (var l: i32 = 0; l < 2; l = l + 1) {
        let fl = f32(l);
        let cols = select(26.0, 44.0, l == 0);
        let rows = select(12.0, 20.0, l == 0);
        let u = fract((az - time * (0.022 + fl * 0.014)) / TAU + 0.5) * cols;
        let v = cylY * rows + time * (0.28 + fl * 0.16);
        let id = vec2<f32>(floor(u), floor(v));
        let f = fract(vec2<f32>(u, v)) - vec2<f32>(0.5);

        let h0 = hash12(id + vec2<f32>(fl * 13.7, 5.1));
        if (h0 > 0.86) {
            let h2 = hash22(id * 1.7 + vec2<f32>(fl * 7.3, 2.9));
            let off = (h2 - vec2<f32>(0.5)) * 0.48 + vec2<f32>(sin(time * 0.9 + h0 * TAU) * 0.12, cos(time * 0.7 + h2.x * TAU) * 0.08);
            let q = f - off;
            let ang = time * (0.8 + h2.y * 0.9) + h0 * TAU;
            let ca = cos(ang);
            let sa = sin(ang);
            let rq = vec2<f32>(q.x * ca - q.y * sa, q.x * sa + q.y * ca);
            let petalD = length(rq * vec2<f32>(1.0, 2.0));
            acc = acc + smoothstep(0.072, 0.028, petalD) * (0.45 + 0.40 * fl);
        }
    }
    return vec3<f32>(0.95, 0.54, 0.68) * acc * fade * 0.42;
}

fn zg_gravel_height(gp: vec2<f32>) -> f32 {
    let parallel = sin(gp.y * 10.5 + sin(gp.x * 0.48) * 1.35);
    let d1 = length(gp - vec2<f32>(-2.35, -3.55));
    let d2 = length(gp - vec2<f32>(2.70, -4.15));
    let d3 = length(gp - vec2<f32>(-1.60, 2.80));

    var h = parallel;
    h = mix(h, sin(d1 * 12.0), smoothstep(2.25, 1.05, d1));
    h = mix(h, sin(d2 * 12.0), smoothstep(2.40, 1.15, d2));
    h = mix(h, sin(d3 * 12.0), smoothstep(1.95, 0.95, d3));
    return h;
}

@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let rd = normalize(in.ray_dir);
    let time = sky.params.y;
    let el = asin(clamp(rd.y, -1.0, 1.0));
    let az = atan2(rd.x, -rd.z);
    let moonDir = normalize(vec3<f32>(-0.44, 0.35, -0.827));

    var col: vec3<f32>;
    if (rd.y >= 0.0) {
        let y = max(rd.y, 0.0);
        let zenith = vec3<f32>(0.016, 0.026, 0.056);
        let midSky = vec3<f32>(0.072, 0.088, 0.140);
        let lowMist = vec3<f32>(0.260, 0.215, 0.235);
        let warmEdge = vec3<f32>(0.420, 0.275, 0.245);

        col = mix(midSky, zenith, smoothstep(0.12, 0.72, y));
        let band = exp(-y * 6.8);
        let moonAz = 0.5 + 0.5 * cos(az + 0.50);
        col = mix(col, mix(lowMist, warmEdge, moonAz * 0.65), band * 0.82);

        let moonAng = acos(clamp(dot(rd, moonDir), -1.0, 1.0));
        col = col + vec3<f32>(0.30, 0.34, 0.42) * exp(-moonAng * moonAng * 120.0) * 0.36;
        col = col + vec3<f32>(0.14, 0.17, 0.24) * exp(-moonAng * moonAng * 16.0) * 0.22;
        let moonDisk = smoothstep(0.044, 0.040, moonAng);
        if (moonDisk > 0.001) {
            let mU = normalize(cross(moonDir, vec3<f32>(0.0, 1.0, 0.0)));
            let mV = cross(mU, moonDir);
            let ml = vec2<f32>(dot(rd, mU), dot(rd, mV)) / 0.042;
            let mTex = 0.86 + 0.18 * fbm3_fast(ml * 3.2 + vec2<f32>(1.4, 3.8));
            col = mix(col, vec3<f32>(1.18, 1.16, 1.08) * mTex, moonDisk);
        }

        if (rd.y > 0.02) {
            let cp = rd.xz / (rd.y + 0.22) * 0.52 + vec2<f32>(time * 0.006, -time * 0.002);
            let cn = fbm3_fast(cp * vec2<f32>(0.8, 1.6));
            let cm = smoothstep(0.45, 0.80, cn) * smoothstep(0.02, 0.18, rd.y) * smoothstep(0.80, 0.20, rd.y);
            let mistCol = mix(vec3<f32>(0.11, 0.12, 0.18), vec3<f32>(0.36, 0.32, 0.36), exp(-moonAng * 2.2));
            col = mix(col, mistCol, cm * 0.40);
        }

        let ring = normalize(rd.xz + vec2<f32>(1e-5, 0.0));
        let hFar = 0.055 + fbm2(ring * 2.2 + vec2<f32>(5.2, 8.7)) * 0.105;
        let mFar = smoothstep(hFar + 0.003, hFar - 0.003, el);
        if (mFar > 0.001) {
            let mist = exp(-max(el, 0.0) * 20.0);
            let farCol = mix(vec3<f32>(0.036, 0.045, 0.068), vec3<f32>(0.16, 0.15, 0.18), mist * 0.58);
            col = mix(col, farCol, mFar);
        }

        let pagoda = zg_pagoda_mask(az, el);
        if (pagoda > 0.001) {
            var pagCol = vec3<f32>(0.016, 0.020, 0.032);
            let winD = length(vec2<f32>(wrap_angle(az - 0.62), el - 0.132) * vec2<f32>(1.0, 1.5));
            pagCol = pagCol + vec3<f32>(1.45, 0.82, 0.28) * exp(-winD * winD * 42000.0) * 0.95;
            col = mix(col, pagCol, pagoda);
        }

        let hMid = 0.032 + fbm3_fast(ring * 4.5 + vec2<f32>(12.3, 4.1)) * 0.052;
        let mMid = smoothstep(hMid + 0.0025, hMid - 0.0025, el);
        if (mMid > 0.001) {
            let mist = exp(-max(el, 0.0) * 32.0);
            let midCol = mix(vec3<f32>(0.014, 0.022, 0.028), vec3<f32>(0.068, 0.072, 0.082), mist * 0.45);
            col = mix(col, midCol, mMid);
        }

        let wallH = 0.024;
        let wallMask = smoothstep(wallH + 0.0015, wallH - 0.0015, el);
        if (wallMask > 0.001) {
            let slat = 0.86 + 0.14 * sin(az * 240.0);
            let cap = smoothstep(0.021, 0.024, el);
            let wallCol = mix(vec3<f32>(0.032, 0.030, 0.028) * slat, vec3<f32>(0.016, 0.018, 0.022), cap);
            col = mix(col, wallCol, wallMask);
        }

        let foliage = zg_bamboo_and_sakura(az, el, time);
        if (foliage.x > 0.001) {
            col = mix(col, vec3<f32>(0.011, 0.016, 0.017), foliage.x);
        }
        if (foliage.y > 0.001) {
            let sakuraDark = vec3<f32>(0.11, 0.065, 0.095);
            let sakuraLit = vec3<f32>(0.42, 0.24, 0.32);
            let sakuraCol = mix(sakuraDark, sakuraLit, foliage.z * (0.55 + 0.45 * exp(-moonAng * 1.5)));
            col = mix(col, sakuraCol, foliage.y * 0.88);
        }

        let l1 = zg_stone_lantern(az, el, -0.44);
        let l2 = zg_stone_lantern(az, el, 0.46);
        let flicker = 0.94 + 0.06 * sin(time * 3.4);
        col = col + vec3<f32>(1.55, 0.84, 0.30) * (l1.y + l2.y) * flicker;
        col = mix(col, vec3<f32>(0.022, 0.024, 0.026), max(l1.x, l2.x));
    } else {
        let dist = 1.85 / max(-rd.y, 0.008);
        let gp = rd.xz * dist;
        let grooveFade = 1.0 / (1.0 + dist * dist * 0.042);

        let eps = 0.025;
        let hC = zg_gravel_height(gp);
        let hX = zg_gravel_height(gp + vec2<f32>(eps, 0.0));
        let hZ = zg_gravel_height(gp + vec2<f32>(0.0, eps));
        let slopeAmt = 0.115 * grooveFade;
        let N = normalize(vec3<f32>((hC - hX) * slopeAmt / eps, 1.0, (hC - hZ) * slopeAmt / eps));

        let grain = 0.92 + 0.16 * vnoise2(gp * 20.0) * grooveFade;
        let gravelAlbedo = vec3<f32>(0.24, 0.245, 0.235) * grain;

        let ndl = saturate(dot(N, moonDir));
        var light = vec3<f32>(0.18, 0.20, 0.25) + vec3<f32>(0.46, 0.47, 0.52) * ndl;

        let lan1 = vec2<f32>(-3.1, -6.4);
        let lan2 = vec2<f32>(3.3, -6.4);
        let lBounce = exp(-dot(gp - lan1, gp - lan1) * 0.085) + exp(-dot(gp - lan2, gp - lan2) * 0.085);
        light = light + vec3<f32>(0.62, 0.32, 0.10) * lBounce * (0.94 + 0.06 * sin(time * 3.4));

        var stones = array<vec2<f32>, 3>(
            vec2<f32>(-2.35, -3.55),
            vec2<f32>(2.70, -4.15),
            vec2<f32>(-1.60, 2.80)
        );
        var radii = array<f32, 3>(0.56, 0.66, 0.48);
        var rockHeights = array<f32, 3>(0.44, 0.56, 0.36);

        var sandAO = 1.0;
        for (var s0: i32 = 0; s0 < 3; s0 = s0 + 1) {
            let dSh = gp - (stones[s0] - moonDir.xz * 0.26);
            sandAO = sandAO * mix(0.42, 1.0, smoothstep(radii[s0] * 0.85, radii[s0] * 1.48, length(dSh)));
        }
        col = gravelAlbedo * light * sandAO;

        for (var s1: i32 = 0; s1 < 3; s1 = s1 + 1) {
            let rel = gp - stones[s1];
            let ang = atan2(rel.y, rel.x);
            let rad = radii[s1] * (0.86 + 0.22 * vnoise2(vec2<f32>(cos(ang) * 2.1 + f32(s1) * 5.0, sin(ang) * 2.1)));
            let d = length(rel) / rad;
            let mossRing = smoothstep(1.28, 0.92, d);
            if (mossRing > 0.001) {
                let mossCol = vec3<f32>(0.036, 0.072, 0.038) * (0.72 + 0.50 * vnoise2(gp * 9.0));
                col = mix(col, mossCol, mossRing * 0.88);
            }
        }

        let camPos = vec3<f32>(0.0, 1.85, 0.0);
        var bestT = 1e9;
        for (var s: i32 = 0; s < 3; s = s + 1) {
            let rockC = vec3<f32>(stones[s].x, rockHeights[s] * 0.38, stones[s].y);
            let rockR = vec3<f32>(radii[s], rockHeights[s], radii[s] * 0.86);
            let oc = (camPos - rockC) / rockR;
            let dirS = rd / rockR;
            let a = dot(dirS, dirS);
            let b = dot(oc, dirS);
            let c = dot(oc, oc) - 1.0;
            let disc = b * b - a * c;
            if (disc > 0.0) {
                let tHit = (-b - sqrt(disc)) / a;
                if (tHit > 0.0 && tHit < bestT) {
                    let hitW = camPos + rd * tHit;
                    if (hitW.y >= -0.02) {
                        bestT = tHit;
                        let localP = (hitW - rockC) / rockR;
                        let crag = fbm3_fast(hitW.xz * 4.2 + vec2<f32>(f32(s) * 4.1, hitW.y * 5.0));
                        let rN = normalize(localP / rockR + vec3<f32>(crag - 0.5, 0.15, (crag - 0.5) * 0.8) * 0.45);
                        let rLit = saturate(dot(rN, moonDir));
                        let rSky = saturate(rN.y * 0.5 + 0.5);
                        let rockBase = vec3<f32>(0.068, 0.072, 0.078) * (0.76 + 0.48 * crag);
                        var rockCol = rockBase * (vec3<f32>(0.18, 0.20, 0.26) * rSky + vec3<f32>(0.85, 0.86, 0.92) * rLit);
                        let mossM = smoothstep(0.46, 0.74, fbm3_fast(hitW.xz * 5.2 + vec2<f32>(2.3, f32(s))))
                            * smoothstep(-0.10, 0.65, rN.y);
                        let mossCol = vec3<f32>(0.036, 0.076, 0.038) * (0.28 + 0.72 * rLit);
                        rockCol = mix(rockCol, mossCol, mossM * 0.62);
                        let rim = pow(1.0 - saturate(dot(rN, -rd)), 3.0) * smoothstep(-0.1, 0.6, rLit);
                        rockCol = rockCol + vec3<f32>(0.18, 0.20, 0.26) * rim * 0.45;
                        col = rockCol;
                    }
                }
            }
        }

        let veranda = smoothstep(1.35, 0.95, length(gp));
        if (veranda > 0.001 && bestT > 1e8) {
            let plank = 0.85 + 0.15 * sin(gp.y * 26.0);
            let woodCol = vec3<f32>(0.026, 0.019, 0.014) * plank;
            col = mix(col, woodCol, veranda);
        }

        let horFade = exp(-abs(rd.y) * 26.0);
        col = mix(col, vec3<f32>(0.036, 0.038, 0.044), horFade * 0.82);
    }

    col = col + zg_sakura_petals(rd, time);
    return finish_hdr(col, in.pos.xy, sky.params.z);
}
"#;

pub(crate) const SKY_THEME_BODIES: [&str; SKY_SHADER_COUNT] = [
    THEME_SUNRISE,
    THEME_MATRIX,
    THEME_CYBERPUNK,
    THEME_FOREST,
    THEME_SPACE,
    THEME_DEEP_SEA,
    THEME_LANTERNS,
    THEME_CLOUD_SEA,
    THEME_ZEN_GARDEN,
];

/// Full WGSL module source for theme `theme` (`1..=SKY_SHADER_COUNT`).
pub(crate) fn sky_wgsl(theme: u8) -> Option<String> {
    let idx = (theme as usize).checked_sub(1)?;
    let body = *SKY_THEME_BODIES.get(idx)?;
    let mut out = String::with_capacity(SKY_COMMON_WGSL.len() + body.len() + 2);
    out.push_str(SKY_COMMON_WGSL);
    out.push('\n');
    out.push_str(body);
    Some(out)
}
