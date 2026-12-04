//! Upgraded 3D ray-space sky-dome vertex & per-theme pixel shaders:
//! - `ps_sky_sunrise`   (theme 1: golden-hour alpine valley & mirror lake)
//! - `ps_sky_matrix`    (theme 2: 3D multi-depth katakana digital rain cathedral)
//! - `ps_sky_cyberpunk` (theme 3: neo-noir architectural megacity & rain-slicked deck)
//! - `ps_sky_forest`    (theme 4: pinpoint 3D starfield, Milky Way, aurora, moonlit pine lake)

pub(super) const SKY_VS_SOURCE: &str = r#"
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
    float3 dir : TEXCOORD1;
};

VsOut vs_sky(VsIn input)
{
    VsOut output;
    output.pos = mul(view_proj, float4(input.pos, 1));
    output.uv = input.uv;
    output.dir = input.pos;
    return output;
}
"#;

/// Shared HLSL source with dedicated per-theme entry points (`ps_sky_sunrise`,
/// `ps_sky_matrix`, `ps_sky_cyberpunk`, `ps_sky_forest`) so each theme keeps a
/// minimal GPU register footprint at 90-144 Hz stereo VR.
/// `params.y` is elapsed seconds for smooth ambient animation.
pub(super) const SKY_PS_SOURCE: &str = r#"
cbuffer Sharpen : register(b1)
{
    float4 params;
};

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
    float3 dir : TEXCOORD1;
};

static const float PI = 3.14159265;
static const float TAU = 6.28318530;

// ---------------------------------------------------------------------------
// Shared procedural noise, filmic tone mapping, and anti-banding dither
// ---------------------------------------------------------------------------

float hash11(float p)
{
    p = frac(p * 0.1031);
    p *= p + 33.33;
    p *= p + p;
    return frac(p);
}

float hash12(float2 p)
{
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float2 hash22(float2 p)
{
    float3 p3 = frac(float3(p.xyx) * float3(0.1031, 0.1030, 0.0973));
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.xx + p3.yz) * p3.zy);
}

float3 hash33(float3 p3)
{
    p3 = frac(p3 * float3(0.1031, 0.1030, 0.0973));
    p3 += dot(p3, p3.yxz + 33.33);
    return frac((p3.xxy + p3.yxx) * p3.zyx);
}

float vnoise2(float2 p)
{
    float2 i = floor(p);
    float2 f = frac(p);
    float2 u = f * f * (3.0 - 2.0 * f);
    float a = hash12(i);
    float b = hash12(i + float2(1.0, 0.0));
    float c = hash12(i + float2(0.0, 1.0));
    float d = hash12(i + float2(1.0, 1.0));
    return lerp(lerp(a, b, u.x), lerp(c, d, u.x), u.y);
}

float fbm2(float2 p)
{
    static const float2x2 rot = float2x2(0.80, -0.60, 0.60, 0.80);
    float sum = 0.0;
    float amp = 0.5;
    for (int i = 0; i < 4; i++)
    {
        sum += amp * vnoise2(p);
        p = mul(rot, p) * 2.04 + float2(17.1, 31.7);
        amp *= 0.5;
    }
    return sum;
}

float fbm3_fast(float2 p)
{
    static const float2x2 rot = float2x2(0.80, -0.60, 0.60, 0.80);
    float sum = 0.0;
    float amp = 0.52;
    for (int i = 0; i < 3; i++)
    {
        sum += amp * vnoise2(p);
        p = mul(rot, p) * 2.08 + float2(11.3, 23.9);
        amp *= 0.48;
    }
    return sum;
}

float ridge2(float2 p)
{
    static const float2x2 rot = float2x2(0.80, -0.60, 0.60, 0.80);
    float sum = 0.0;
    float amp = 0.55;
    float weight = 1.0;
    for (int i = 0; i < 4; i++)
    {
        float n = 1.0 - abs(vnoise2(p) * 2.0 - 1.0);
        n = n * n * weight;
        weight = saturate(n * 1.8);
        sum += n * amp;
        p = mul(rot, p) * 2.12 + float2(7.3, 19.4);
        amp *= 0.48;
    }
    return sum;
}

float wrap_angle(float a)
{
    return a - TAU * floor(a / TAU + 0.5);
}

// ACES fitted filmic tone map (linear -> display-referred [0, 1]).
float3 aces_film(float3 x)
{
    const float a = 2.51;
    const float b = 0.03;
    const float c = 2.43;
    const float d = 0.59;
    const float e = 0.14;
    return saturate((x * (a * x + b)) / (x * (c * x + d) + e));
}

float3 linear_to_srgb(float3 c)
{
    c = max(c, 0.0);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(c, 1.0 / 2.4) - 0.055;
    return lerp(hi, lo, step(c, 0.0031308));
}

// Interleaved Gradient Noise (Jimenez) eliminates 8-bit gradient banding in VR.
float ign_dither(float2 px)
{
    float n = frac(52.9829189 * frac(dot(px, float2(0.06711056, 0.00583715))));
    return (n - 0.5) / 255.0;
}

float4 finish_hdr(float3 linear_col, float2 px)
{
    float3 mapped = linear_to_srgb(aces_film(max(linear_col, 0.0)));
    mapped = saturate(mapped + ign_dither(px));
    return float4(mapped, 1.0);
}

// ===========================================================================
// Theme 1: SUNRISE - Golden-hour alpine valley & mirror lake
// ===========================================================================

float3 sun_atmosphere(float3 rd, float3 sunDir)
{
    float y = max(rd.y, 0.0);
    float cosS = dot(rd, sunDir);
    float sunAmt = saturate(cosS);

    float3 zenith = float3(0.020, 0.066, 0.230);
    float3 midSky = float3(0.110, 0.240, 0.445);
    float3 lowSky = float3(0.420, 0.355, 0.425);
    float3 horizonCool = float3(0.540, 0.330, 0.315);
    float3 horizonWarm = float3(1.220, 0.445, 0.160);

    float3 col = lerp(lowSky, midSky, smoothstep(0.03, 0.34, y));
    col = lerp(col, zenith, smoothstep(0.24, 0.85, y));

    float band = exp(-y * 9.2);
    float azWarm = pow(saturate(cosS * 0.5 + 0.5), 2.1);
    col = lerp(col, lerp(horizonCool, horizonWarm, azWarm), band * 0.87);

    float roseBand = exp(-pow((y - 0.115) / 0.115, 2.0)) * pow(saturate(cosS * 0.5 + 0.5), 2.5);
    col += float3(0.50, 0.155, 0.090) * roseBand;

    // Layered Mie forward-scattering glow + solar aureole + inner corona.
    col += float3(1.00, 0.50, 0.18) * pow(sunAmt, 7.0) * (0.28 + 0.36 * exp(-y * 5.0));
    col += float3(1.38, 0.78, 0.34) * pow(sunAmt, 42.0) * 0.65;
    col += float3(1.85, 1.18, 0.64) * pow(sunAmt, 380.0) * 1.40;
    return col;
}

float3 sun_clouds_layer(float3 sky, float3 rd, float3 sunDir, float time)
{
    if (rd.y < 0.008)
        return sky;

    float2 p = rd.xz / (rd.y + 0.17);
    float cosS = dot(rd, sunDir);
    float mie = pow(saturate(cosS), 4.5);
    float silver = pow(saturate(cosS), 24.0);

    // Silky high-altitude cirrus wisps catching rose-gold dawn light.
    float2 cirrusP = p * float2(0.85, 1.75) + float2(time * 0.005, -time * 0.002);
    float cWarp = vnoise2(cirrusP * 1.35 + float2(3.1, 7.4));
    float cirrus = fbm3_fast(cirrusP * 2.0 + float2(cWarp * 1.15, 0.0));
    float cirrusMask = smoothstep(0.50, 0.80, cirrus) * smoothstep(0.03, 0.22, rd.y) * smoothstep(0.88, 0.22, rd.y);
    float3 cirrusLit = lerp(float3(0.62, 0.31, 0.34), float3(1.65, 0.80, 0.38), saturate(0.36 + mie * 0.85));
    sky = lerp(sky, cirrusLit, cirrusMask * 0.46);

    // Sculpted stratocumulus dawn deck with directional sun-side rim lighting.
    float2 wind = float2(time * 0.010, time * 0.004);
    float2 q = p * 0.62 + float2(1.4, -0.7) + wind;
    float baseN = fbm2(q);
    float detail = fbm3_fast(q * 2.35 - wind * 1.4 + float2(baseN * 0.65, -baseN * 0.45));
    float dens = smoothstep(0.41, 0.74, baseN * 0.66 + detail * 0.38);

    float2 stepSun = normalize(sunDir.xz) * 0.14;
    float towards = fbm3_fast((q + stepSun) * 1.15);
    float edgeLit = saturate((baseN - towards) * 2.7 + 0.44);
    float horizonFade = smoothstep(0.012, 0.15, rd.y) * smoothstep(0.92, 0.26, rd.y);
    float alpha = dens * horizonFade * 0.84;

    float3 cloudShade = lerp(float3(0.11, 0.11, 0.21), float3(0.30, 0.18, 0.26), saturate(cosS * 0.5 + 0.5));
    float3 cloudGold = float3(1.45, 0.56, 0.24);
    float3 cloudRim = float3(2.35, 1.32, 0.60);
    float3 cloudCol = lerp(cloudShade, cloudGold, saturate(edgeLit * (0.42 + 0.78 * pow(saturate(cosS * 0.5 + 0.5), 1.5))));
    cloudCol += cloudRim * silver * (1.0 - dens * 0.52) * 0.80;

    float distHaze = exp(-rd.y * 8.0);
    cloudCol = lerp(cloudCol, sky, distHaze * 0.42);
    return lerp(sky, cloudCol, alpha);
}

float sun_mountain_h(float2 ring, float freq, float offset, float amp, float base)
{
    float r = ridge2(ring * freq + float2(offset, offset * 0.71));
    float broad = vnoise2(ring * (freq * 0.38) + float2(offset * 1.3, 4.2));
    return base + (r * 0.74 + broad * 0.26) * amp;
}

float3 sun_sky_and_mountains(float3 rd, float3 sunDir, float time, bool includeSunDisk)
{
    float3 col = sun_atmosphere(rd, sunDir);

    // Sparse delicate fading morning stars only near deep twilight zenith opposite the sun.
    if (rd.y > 0.34)
    {
        float3 cell = floor(rd * 145.0);
        float3 h = hash33(cell);
        if (h.x > 0.992)
        {
            float3 center = normalize(cell + 0.20 + 0.60 * h);
            float d = length(rd - center);
            float s = exp(-d * d * 520000.0);
            float vis = smoothstep(0.34, 0.75, rd.y) * saturate(0.65 - dot(rd, sunDir));
            col += float3(0.75, 0.86, 1.0) * s * vis * 0.42;
        }
    }

    if (includeSunDisk)
    {
        float ang = acos(clamp(dot(rd, sunDir), -1.0, 1.0));
        float rNorm = ang / 0.0175;
        float diskMask = smoothstep(1.04, 0.82, rNorm);
        float mu = sqrt(saturate(1.0 - rNorm * rNorm));
        float3 limb = float3(2.8, 1.35, 0.42);
        float3 core = float3(6.5, 5.2, 3.3);
        col = lerp(col, lerp(limb, core, pow(mu, 0.55)), diskMask);
    }

    col = sun_clouds_layer(col, rd, sunDir, time);

    // Soft crepuscular sun shafts fanning gently above the mountain pass.
    float cosS = dot(rd, sunDir);
    if (cosS > 0.55 && rd.y > -0.02)
    {
        float2 sDelta = float2(wrap_angle(atan2(rd.x, -rd.z) - atan2(sunDir.x, -sunDir.z)), rd.y - sunDir.y);
        float rayAng = atan2(sDelta.y, sDelta.x);
        float shafts = 0.5 + 0.5 * sin(rayAng * 14.0 + time * 0.08) * sin(rayAng * 23.0 - 1.4);
        shafts = pow(saturate(shafts), 2.4);
        float radial = exp(-length(sDelta) * 3.8) * smoothstep(-0.01, 0.14, rd.y);
        col += float3(1.15, 0.62, 0.24) * shafts * radial * 0.14;
    }

    float el = asin(clamp(rd.y, -1.0, 1.0));
    float2 ring = normalize(rd.xz + float2(1e-5, 0.0));
    float azSun = pow(saturate(dot(ring, normalize(sunDir.xz)) * 0.5 + 0.5), 2.5);
    float sunPass = 1.0 - 0.58 * exp(-pow(wrap_angle(atan2(rd.x, -rd.z) - atan2(sunDir.x, -sunDir.z)) * 2.4, 2.0));

    // Far alpine range
    float hFar = sun_mountain_h(ring, 2.8, 3.7, 0.165, 0.012) * lerp(0.55, 1.0, sunPass);
    float mFar = smoothstep(hFar + 0.0022, hFar - 0.0022, el);
    if (mFar > 0.001)
    {
        float slope = saturate((hFar - el) * 14.0);
        float rim = exp(-max(hFar - el, 0.0) * 110.0) * (0.35 + 0.65 * azSun);
        float3 farCol = lerp(float3(0.14, 0.12, 0.21), float3(0.32, 0.19, 0.24), azSun * 0.72);
        farCol = lerp(farCol, float3(0.085, 0.085, 0.155), slope * 0.45);
        farCol += float3(1.05, 0.48, 0.20) * rim * 0.55;
        float mist = exp(-max(el, 0.0) * 36.0);
        farCol = lerp(farCol, lerp(float3(0.28, 0.22, 0.30), float3(0.85, 0.44, 0.24), azSun), mist * 0.55);
        col = lerp(col, farCol, mFar);
    }

    // Mid mountain range
    float hMid = sun_mountain_h(ring, 4.3, 14.2, 0.105, -0.002) * lerp(0.32, 1.0, sunPass);
    float mMid = smoothstep(hMid + 0.0018, hMid - 0.0018, el);
    if (mMid > 0.001)
    {
        float crest = exp(-max(hMid - el, 0.0) * 140.0) * azSun;
        float tex = fbm3_fast(float2(atan2(ring.x, -ring.y) * 9.0, el * 26.0));
        float3 midCol = lerp(float3(0.048, 0.052, 0.095), float3(0.115, 0.078, 0.098), azSun * 0.65);
        midCol *= 0.80 + 0.35 * tex;
        midCol += float3(0.90, 0.40, 0.16) * crest * 0.45;
        float mist = exp(-max(el, 0.0) * 48.0);
        midCol = lerp(midCol, lerp(float3(0.18, 0.15, 0.22), float3(0.55, 0.30, 0.19), azSun), mist * 0.42);
        col = lerp(col, midCol, mMid);
    }

    // Near lakeside headlands framing periphery
    float shoreGate = smoothstep(0.15, 0.68, abs(wrap_angle(atan2(rd.x, -rd.z) - 0.20)));
    float hNear = sun_mountain_h(ring, 6.2, 27.9, 0.058, 0.004) * shoreGate;
    float mNear = smoothstep(hNear + 0.0015, hNear - 0.0015, el);
    if (mNear > 0.001)
    {
        float rim = exp(-max(hNear - el, 0.0) * 180.0) * azSun;
        float3 nearCol = float3(0.018, 0.022, 0.036) + float3(0.32, 0.14, 0.06) * rim * 0.35;
        col = lerp(col, nearCol, mNear);
    }

    return col;
}

float4 sunrise(float3 rd, float time, float2 px)
{
    float3 sunDir = normalize(float3(0.46, 0.125, -0.879));
    float3 col;

    if (rd.y >= 0.0)
    {
        col = sun_sky_and_mountains(rd, sunDir, time, true);
    }
    else
    {
        float dist = 1.9 / max(-rd.y, 0.0045);
        float2 wp = rd.xz * dist;
        float atten = 1.0 / (1.0 + dist * 0.045);

        float2 r1 = wp * float2(1.4, 3.2) + float2(time * 0.16, -time * 0.24);
        float2 r2 = wp * float2(3.1, 6.5) + float2(-time * 0.21, time * 0.18);
        float nx = ((vnoise2(r1) - 0.5) * 0.65 + (vnoise2(r2) - 0.5) * 0.35) * 0.036 * atten;
        float nz = (vnoise2(r1 + float2(5.2, 1.3)) - 0.5) * 0.048 * atten;
        float3 N = normalize(float3(nx, 1.0, nz));

        float3 refl = reflect(rd, N);
        refl.y = max(refl.y, 0.0015);
        float3 envRefl = sun_sky_and_mountains(normalize(refl), sunDir, time, false);

        float ndv = saturate(-rd.y);
        float fresnel = 0.035 + 0.965 * pow(1.0 - ndv, 4.2);
        float3 waterBase = lerp(float3(0.010, 0.022, 0.042), float3(0.026, 0.036, 0.056), exp(-dist * 0.04));
        col = lerp(waterBase, envRefl * 0.84, fresnel);

        float3 halfV = normalize(sunDir - rd);
        float specBroad = pow(saturate(dot(N, halfV)), 28.0);
        float specTight = pow(saturate(dot(N, halfV)), 260.0);
        float specSparkle = pow(saturate(dot(N, halfV)), 1100.0);
        float pathFade = smoothstep(0.0, 0.03, -rd.y);
        col += float3(1.15, 0.52, 0.16) * specBroad * 0.30 * pathFade;
        col += float3(2.40, 1.25, 0.45) * specTight * 0.85 * pathFade;
        col += float3(4.50, 3.10, 1.65) * specSparkle * 1.40 * pathFade;

        float horBlend = exp(-abs(rd.y) * 95.0);
        col = lerp(col, envRefl * 0.90, horBlend);
    }

    return finish_hdr(col, px);
}

// ===========================================================================
// Theme 2: MATRIX - Deep 3D volumetric digital rain cathedral
// ===========================================================================

float mx_sd_seg(float2 p, float2 a, float2 b)
{
    float2 pa = p - a;
    float2 ba = b - a;
    float h = saturate(dot(pa, ba) / max(dot(ba, ba), 1e-6));
    return length(pa - ba * h);
}

float mx_glyph_sdf(float2 p, float seed)
{
    float h0 = hash11(seed * 13.7 + 1.1);
    float h1 = hash11(seed * 29.3 + 4.7);
    float h2 = hash11(seed * 47.9 + 9.3);
    float h3 = hash11(seed * 71.1 + 2.9);

    float d = 10.0;
    if (h0 < 0.72)
    {
        float y0 = lerp(0.42, 0.64, frac(h0 * 7.3));
        float xL = lerp(-0.56, -0.20, frac(h1 * 5.1));
        float xR = lerp(0.22, 0.58, frac(h2 * 6.7));
        float slant = (h0 > 0.52) ? 0.15 : 0.0;
        d = min(d, mx_sd_seg(p, float2(xL, y0 + slant), float2(xR, y0 - slant)));
    }
    if (h1 < 0.82)
    {
        float vx = (h1 < 0.28) ? -0.34 : ((h1 < 0.56) ? 0.0 : 0.34);
        float yTop = lerp(0.28, 0.66, frac(h2 * 4.3));
        float yBot = lerp(-0.66, -0.18, frac(h3 * 5.9));
        d = min(d, mx_sd_seg(p, float2(vx, yTop), float2(vx, yBot)));
        if (h1 > 0.64)
            d = min(d, mx_sd_seg(p, float2(-vx, yTop * 0.84), float2(-vx, yBot * 0.68)));
    }
    if (h2 < 0.78)
    {
        if (h2 < 0.42)
        {
            float ym = lerp(-0.14, 0.18, frac(h2 * 9.1));
            d = min(d, mx_sd_seg(p, float2(-0.46, ym), float2(0.46, ym)));
        }
        else
        {
            float flip = (h2 > 0.60) ? 1.0 : -1.0;
            d = min(d, mx_sd_seg(p, float2(-0.44 * flip, 0.42), float2(0.44 * flip, -0.52)));
        }
    }
    if (h3 < 0.75)
    {
        if (h3 < 0.35)
            d = min(d, mx_sd_seg(p, float2(-0.48, -0.56), float2(0.50, -0.56)));
        else if (h3 < 0.56)
            d = min(d, mx_sd_seg(p, float2(0.06, -0.05), float2(0.50, -0.58)));
        else
            d = min(d, mx_sd_seg(p, float2(-0.48, 0.24), float2(-0.16, -0.08)));
    }
    return d;
}

float3 mx_cyl_layer(
    float az,
    float cylY,
    float horizFade,
    float time,
    float cols,
    float rowsPerUnit,
    float speedLo,
    float speedHi,
    float seed,
    float gain,
    float strokeRad,
    float sparseCut,
    float3 trailTint,
    float3 headTint
)
{
    float u = frac(az / TAU + 0.5);
    float colF = u * cols;
    float colId = floor(colF);
    float cellX = frac(colF);

    float rSpd = hash11(colId * 1.13 + seed);
    float rPhase = hash11(colId * 2.71 + seed + 13.7);
    float rSparse = hash11(colId * 4.19 + seed + 29.3);
    if (rSparse < sparseCut)
        return float3(0.0, 0.0, 0.0);

    float spd = lerp(speedLo, speedHi, rSpd * rSpd);
    float scroll = cylY * rowsPerUnit + (time * spd + rPhase * 28.0);
    float rowId = floor(scroll);
    float cellY = frac(scroll);

    float dropLen = floor(lerp(11.0, 28.0, hash11(colId * 3.37 + seed + 5.1)));
    float gapLen = floor(lerp(10.0, 36.0, hash11(colId * 5.83 + seed + 8.9)));
    float period = dropLen + gapLen;
    float m = scroll - period * floor(scroll / period);
    float mCell = floor(m);
    if (mCell >= dropLen)
        return float3(0.0, 0.0, 0.0);

    float trailT = saturate(mCell / max(dropLen, 1.0));
    float mutSpeed = lerp(1.0, 5.5, hash11(colId * 7.1 + rowId * 0.31 + seed));
    float mutTick = floor(time * mutSpeed * step(0.58, hash11(rowId * 3.7 + colId + seed)));
    float glyphSeed = colId * 19.7 + rowId * 7.31 + mutTick * 3.17 + seed;

    float2 p = (float2(cellX, cellY) - 0.5) * float2(2.45, 2.22);
    if (abs(p.x) > 0.86 || abs(p.y) > 0.86)
        return float3(0.0, 0.0, 0.0);

    float d = mx_glyph_sdf(p, glyphSeed);
    float aa = clamp(fwidth(d) * 0.65, 0.006, strokeRad * 0.65);
    float core = 1.0 - smoothstep(strokeRad - aa, strokeRad + aa, d);
    float halo = exp(-(d * d) / max(strokeRad * strokeRad * 4.2, 0.0014)) * 0.34;

    float head = exp(-mCell * mCell * 1.10);
    float nearHead = exp(-mCell * 0.30);
    float tailFade = pow(saturate(1.0 - trailT), 1.55);
    float surge = 0.86 + 0.14 * sin(mCell * 0.42 - time * 2.8 + rPhase * TAU);

    float3 ink = lerp(trailTint, headTint, saturate(head * 1.15 + nearHead * 0.16));
    float intensity = (core + halo * (0.35 + 0.70 * head)) * max(tailFade * surge, head * 1.15) * gain * horizFade;
    return ink * intensity;
}

float4 matrix_rain(float3 rd, float time, float2 px)
{
    float3 col = float3(0.0004, 0.0026, 0.0015);

    float az = atan2(rd.x, -rd.z);
    float horiz = length(rd.xz);
    float cylY = rd.y / max(horiz, 0.20);

    float glowBand = exp(-rd.y * rd.y * 8.5);
    float shaft = 0.55 + 0.45 * sin(az * 5.0 + time * 0.11) * sin(az * 9.0 - time * 0.06);
    col += float3(0.003, 0.024, 0.011) * glowBand * (0.55 + 0.45 * shaft);

    float zFadeFar = smoothstep(0.16, 0.46, horiz);
    float zFadeMid = smoothstep(0.20, 0.52, horiz);
    float zFadeNear = smoothstep(0.26, 0.60, horiz);

    // 4 finely-proportioned concentric cylindrical rain curtains (razor-sharp typography).
    col += mx_cyl_layer(
        az + 0.13, cylY * 1.45, zFadeFar, time,
        240.0, 32.0, 1.5, 3.2, 2.3, 0.18, 0.082, 0.24,
        float3(0.014, 0.24, 0.14), float3(0.28, 0.72, 0.46)
    );
    col += mx_cyl_layer(
        az - 0.37, cylY * 1.18, zFadeMid, time,
        172.0, 24.0, 2.6, 5.2, 11.7, 0.40, 0.066, 0.30,
        float3(0.020, 0.44, 0.17), float3(0.62, 1.15, 0.72)
    );
    col += mx_cyl_layer(
        az + 0.71, cylY * 0.96, zFadeMid, time,
        118.0, 17.5, 4.0, 7.6, 23.9, 0.70, 0.056, 0.40,
        float3(0.028, 0.62, 0.21), float3(1.10, 1.75, 1.15)
    );
    col += mx_cyl_layer(
        az - 1.19, cylY * 0.78, zFadeNear, time,
        78.0, 12.0, 5.2, 9.2, 41.3, 0.80, 0.048, 0.64,
        float3(0.038, 0.74, 0.25), float3(1.35, 2.05, 1.38)
    );

    // Subtle glassy perspective circuit floor far below you for 3D grounding.
    if (rd.y < -0.04)
    {
        float dist = 3.4 / max(-rd.y, 0.01);
        float2 gp = rd.xz * dist;
        float2 fw = max(fwidth(gp * 0.65), 0.0025);
        float2 cell = abs(frac(gp * 0.65 - 0.5) - 0.5) / (fw * 1.15);
        float lineMask = 1.0 - saturate(min(cell.x, cell.y));
        float radialFade = exp(-dist * 0.065) * smoothstep(-0.04, -0.22, rd.y);
        float pulse = 0.55 + 0.45 * sin(length(gp) * 0.40 - time * 1.4);
        col += float3(0.012, 0.13, 0.055) * lineMask * radialFade * (0.28 + 0.32 * pulse);

        float reflPool = exp(-dist * 0.04) * smoothstep(-0.04, -0.16, rd.y);
        col += float3(0.004, 0.028, 0.013) * reflPool * (0.5 + 0.5 * shaft);
    }

    return finish_hdr(col, px);
}

// ===========================================================================
// Theme 3: CYBERPUNK - Neo-noir architectural megacity & wet rooftop deck
// ===========================================================================

float4 cp_tower_layer(
    float az,
    float el,
    float time,
    float cols,
    float seed,
    float minH,
    float maxH,
    float fogAmt,
    float3 baseTint,
    float3 fogCol,
    bool drawBeacons,
    bool softReflection
)
{
    float u = frac(az / TAU + 0.5) * cols;
    float id = floor(u);
    float lx = frac(u);

    float h0 = hash11(id * 3.17 + seed);
    float h1 = hash11(id * 7.43 + seed + 11.2);
    float h2 = hash11(id * 13.89 + seed + 27.6);
    float h3 = hash11(id * 19.51 + seed + 43.1);

    float gapL = 0.04 + h1 * 0.08;
    float gapR = 0.96 - frac(h1 * 3.7) * 0.08;
    float widthMask = step(gapL, lx) * step(lx, gapR);

    float hero = pow(h0, 1.72);
    float bH = lerp(minH, maxH, hero);

    float inCore = step(gapL + 0.14, lx) * step(lx, gapR - 0.14);
    float setbackH = bH + (h2 > 0.42 ? (0.022 + h2 * 0.044) * inCore : 0.0);

    float spireX = abs(lx - 0.5);
    float hasSpire = step(0.64, h0) * step(spireX, 0.013);
    float spireTop = setbackH + hasSpire * (0.028 + h3 * 0.055);

    float topH = max(setbackH * widthMask, spireTop);
    float aa = softReflection ? 0.003 : max(fwidth(el) * 0.85, 0.0008);
    float body = smoothstep(topH + aa, topH - aa, el) * step(0.0, el);

    float3 rgb = baseTint;

    if (drawBeacons && !softReflection && hasSpire > 0.5)
    {
        float bx = (lx - 0.5) * (TAU / cols);
        float by = el - spireTop;
        float bd2 = bx * bx + by * by;
        float blink = smoothstep(0.1, 0.9, 0.5 + 0.5 * sin(time * 2.6 + id * 1.9));
        float beacon = exp(-bd2 * 160000.0) * (0.25 + 0.75 * blink);
        rgb += float3(3.4, 0.16, 0.22) * beacon;
    }

    if (body <= 0.001)
        return float4(rgb - baseTint, 0.0);

    float normX = saturate((lx - gapL) / max(gapR - gapL, 0.05));
    float sideShade = lerp(0.72, 1.18, smoothstep(0.0, 0.20, normX) * smoothstep(1.0, 0.80, normX));
    rgb *= sideShade;

    float inFacade = smoothstep(setbackH + aa, setbackH - aa, el) * widthMask;
    if (inFacade > 0.5 && el > 0.006)
    {
        float inset = step(0.07, normX) * step(normX, 0.93) * step(el, setbackH - 0.006);
        if (!softReflection)
        {
            float winCols = floor(lerp(5.0, 11.0, h2));
            float winRows = floor(lerp(20.0, 38.0, h3));
            float wx = normX * winCols;
            float wy = (el / max(maxH, 0.05)) * winRows;
            float2 wCell = floor(float2(wx, wy));
            float2 wFrac = frac(float2(wx, wy));

            float pane = step(0.20, wFrac.x) * step(wFrac.x, 0.80) * step(0.24, wFrac.y) * step(wFrac.y, 0.74);
            float floorLit = hash12(float2(id * 3.1, wCell.y + seed));
            float winRand = hash12(wCell + float2(id * 17.3, seed * 5.7));
            float lit = step(0.55, winRand * 0.65 + floorLit * 0.45) * pane * inset;

            float tintPick = hash12(wCell * 1.7 + float2(id, seed + 9.0));
            float3 wCol = float3(1.22, 0.70, 0.28);
            if (tintPick > 0.74)
                wCol = float3(0.22, 0.98, 1.24);
            else if (tintPick > 0.63)
                wCol = float3(1.30, 0.22, 0.68);
            else if (tintPick < 0.24)
                wCol = float3(1.35, 1.05, 0.70);

            float flicker = 0.88 + 0.12 * sin(time * (1.4 + tintPick * 3.8) + winRand * TAU);
            rgb += wCol * lit * flicker * lerp(0.85, 0.34, fogAmt);
        }
        else
        {
            // Smooth band-filtered glow in puddle reflections (prevents single-pixel shimmer aliasing).
            float floorGlow = vnoise2(float2(id * 2.1 + normX * 2.5, el * 65.0 + seed));
            float3 softCol = lerp(float3(0.85, 0.45, 0.22), float3(0.25, 0.82, 1.05), step(0.55, h2));
            rgb += softCol * smoothstep(0.42, 0.82, floorGlow) * inset * lerp(0.32, 0.14, fogAmt);
        }

        // Architectural neon crown trim, vertical strips, and glowing holo-billboard panels.
        float3 neonTone = (h3 > 0.5) ? float3(2.00, 0.16, 0.68) : float3(0.12, 1.50, 1.95);
        if (h2 > 0.74)
        {
            float crown = exp(-pow((el - (setbackH - 0.004)) / 0.0026, 2.0)) * inset;
            rgb += neonTone * crown * 1.40;
        }
        if (h1 > 0.72 && el < bH * 0.86 && el > bH * 0.20)
        {
            float stripX = abs(normX - 0.14);
            float strip = exp(-pow(stripX / 0.025, 2.0));
            float breathe = 0.80 + 0.20 * sin(time * 0.85 + id);
            rgb += neonTone * strip * breathe * 1.25;
        }
        // Vertical glowing cyberpunk signage panel on select mid/near towers.
        if (h0 > 0.58 && h1 < 0.46 && el > bH * 0.44 && el < bH * 0.76 && abs(normX - 0.76) < 0.085)
        {
            float scan = 0.78 + 0.22 * sin(el * 520.0 - time * 5.0);
            float3 signCol = (h2 > 0.5) ? float3(1.95, 0.22, 0.65) : float3(0.14, 1.45, 1.90);
            rgb += signCol * scan * (softReflection ? 0.65 : 1.05) * lerp(0.9, 0.45, fogAmt);
        }
    }

    float lowFog = exp(-max(el, 0.0) * 14.0);
    rgb = lerp(rgb, fogCol, saturate(fogAmt * 0.62 + lowFog * (0.30 + 0.34 * fogAmt)));
    return float4(rgb, body);
}

float3 cp_sky_and_city(float3 rd, float time, bool softReflection)
{
    float el = asin(clamp(rd.y, -1.0, 1.0));
    float az = atan2(rd.x, -rd.z);
    float y = max(rd.y, 0.0);

    float3 zenith = float3(0.004, 0.006, 0.020);
    float3 midNight = float3(0.024, 0.014, 0.058);
    float3 smogMag = float3(0.36, 0.055, 0.26);
    float3 smogCyan = float3(0.035, 0.21, 0.34);

    float dMag = 0.5 + 0.5 * cos(az + 0.48);
    float dCyan = 0.5 + 0.5 * cos(az - 0.62);
    float3 districtGlow = lerp(smogMag, smogCyan, saturate(dCyan * 0.65 - dMag * 0.35 + 0.45));

    float3 col = lerp(midNight, zenith, smoothstep(0.08, 0.72, y));
    col += districtGlow * exp(-y * 5.8) * 0.90;

    // Animated brooding storm clouds lit from below by neon city pollution.
    if (rd.y > 0.015)
    {
        float2 cp = rd.xz / (rd.y + 0.19) * 0.65 + float2(time * 0.014, -time * 0.008);
        float c1 = fbm2(cp);
        float c2 = fbm3_fast(cp * 2.1 - float2(time * 0.01, 0.0));
        float cloud = smoothstep(0.34, 0.74, c1 * 0.65 + c2 * 0.38);
        float cVis = smoothstep(0.015, 0.18, rd.y) * smoothstep(0.95, 0.28, rd.y);
        float3 underLit = lerp(float3(0.010, 0.009, 0.026), districtGlow * 1.25, exp(-y * 2.8) * (0.45 + 0.55 * c2));
        col = lerp(col, underLit, cloud * cVis * 0.76);
    }

    // Sweeping volumetric searchlights slicing gently through the rain haze.
    for (int b = 0; b < 2; b++)
    {
        float fb = (float)b;
        float baseAz = (b == 0) ? -0.52 : 0.66;
        float tilt = sin(time * (0.26 + fb * 0.08) + fb * 2.1) * 0.22;
        float dx = wrap_angle(az - baseAz) - el * tilt;
        float beamW = 0.018 + max(el, 0.0) * 0.072;
        float beam = exp(-pow(dx / beamW, 2.0)) * smoothstep(0.02, 0.16, el) * exp(-max(el, 0.0) * 2.15);
        float3 bCol = (b == 0) ? float3(1.10, 0.18, 0.62) : float3(0.10, 0.88, 1.22);
        col += bCol * beam * 0.16;
    }

    // Elevated aerial traffic streams gliding between the towers.
    if (!softReflection)
    {
        for (int lane = 0; lane < 2; lane++)
        {
            float fl = (float)lane;
            float laneEl = 0.072 + fl * 0.056 + 0.008 * sin(az * 2.0 + fl * 2.5);
            float dy = abs(el - laneEl);
            if (dy < 0.006)
            {
                float dirSign = (lane == 0) ? 1.0 : -1.0;
                float tAz = frac((az / TAU) * 14.0 + time * 0.065 * dirSign + fl * 0.37);
                float car = exp(-pow((tAz - 0.5) / 0.042, 2.0)) * exp(-pow(dy / 0.0013, 2.0));
                float3 carCol = (lane == 0) ? float3(1.85, 0.24, 0.22) : float3(0.75, 1.35, 1.90);
                col += carCol * car * 0.85;
            }
        }
    }

    float3 fogFar = districtGlow * 0.72 + float3(0.030, 0.018, 0.055);
    float3 fogMid = districtGlow * 0.46 + float3(0.016, 0.011, 0.036);
    float3 fogNear = districtGlow * 0.24 + float3(0.009, 0.007, 0.020);

    float4 farL = cp_tower_layer(az + 0.21, el, time, 44.0, 5.1, 0.085, 0.285, 0.80, float3(0.020, 0.015, 0.044), fogFar, true, softReflection);
    col = lerp(col + farL.rgb * (1.0 - farL.a), farL.rgb, farL.a);

    float4 midL = cp_tower_layer(az - 0.11, el, time, 32.0, 17.4, 0.048, 0.195, 0.44, float3(0.011, 0.010, 0.024), fogMid, true, softReflection);
    col = lerp(col + midL.rgb * (1.0 - midL.a), midL.rgb, midL.a);

    float4 nearL = cp_tower_layer(az + 0.47, el, time, 26.0, 31.8, 0.016, 0.135, 0.16, float3(0.004, 0.004, 0.011), fogNear, false, softReflection);
    col = lerp(col + nearL.rgb * (1.0 - nearL.a), nearL.rgb, nearL.a);

    // Warm/neon misty canyon glow softening the skyline base cleanly.
    float streetGlow = exp(-max(el, 0.0) * 22.0);
    col += districtGlow * streetGlow * 0.34;
    return col;
}

float3 cp_rain_layers(float3 rd, float time)
{
    float az = atan2(rd.x, -rd.z);
    float horiz = length(rd.xz);
    float cylY = rd.y / max(horiz, 0.22);
    float fade = smoothstep(0.22, 0.56, horiz);

    float acc = 0.0;
    // Fine background rain mist
    {
        float slanted = az + cylY * 0.045;
        float u = frac(slanted / TAU + 0.5) * 320.0;
        float colId = floor(u);
        float fx = abs(frac(u) - 0.5);
        float phase = frac(cylY * 3.0 + time * (1.55 + hash11(colId * 3.1) * 0.85) + hash11(colId * 7.3));
        float streak = smoothstep(0.11, 0.0, fx) * smoothstep(0.20, 0.0, abs(phase - 0.5)) * step(0.68, hash11(colId * 5.7 + 1.1));
        acc += streak * 0.16;
    }
    // Crisp near slanted raindrops catching neon rim light
    {
        float slanted = az + cylY * 0.075;
        float u = frac(slanted / TAU + 0.5) * 185.0;
        float colId = floor(u);
        float fx = abs(frac(u) - 0.5);
        float phase = frac(cylY * 1.9 + time * (2.35 + hash11(colId * 4.3 + 9.0) * 1.1) + hash11(colId * 11.1));
        float streak = smoothstep(0.065, 0.0, fx) * smoothstep(0.15, 0.0, abs(phase - 0.5)) * step(0.80, hash11(colId * 8.9 + 3.2));
        acc += streak * 0.34;
    }

    float dMag = 0.5 + 0.5 * cos(az + 0.48);
    float dCyan = 0.5 + 0.5 * cos(az - 0.62);
    float3 rainTint = float3(0.10, 0.13, 0.24)
        + float3(1.15, 0.20, 0.62) * pow(dMag, 2.2) * 0.65
        + float3(0.12, 0.88, 1.20) * pow(dCyan, 2.2) * 0.65;
    return rainTint * acc * fade * (rd.y >= 0.0 ? 0.48 : 0.22);
}

float4 cyberpunk(float3 rd, float time, float2 px)
{
    float3 col;
    if (rd.y >= 0.0)
    {
        col = cp_sky_and_city(rd, time, false);
    }
    else
    {
        // Perspective rain-slicked rooftop/street deck with glossy wet puddles & smooth reflections.
        float dist = 2.4 / max(-rd.y, 0.005);
        float2 gp = rd.xz * dist;
        float atten = 1.0 / (1.0 + dist * 0.065);

        // Distinct organic puddles vs damp matte asphalt.
        float puddle = smoothstep(0.38, 0.60, fbm3_fast(gp * 0.30 + float2(4.1, 8.7)));

        // Subtle animated raindrop ripple rings inside puddles.
        float2 rCell = floor(gp * 1.65);
        float2 rLocal = frac(gp * 1.65) - 0.5;
        float rRand = hash12(rCell);
        float rT = frac(time * (0.60 + rRand * 0.50) + rRand * 5.0);
        float2 rCenter = (hash22(rCell + 3.7) - 0.5) * 0.42;
        float rDist = length(rLocal - rCenter);
        float ring = sin((rDist - rT * 0.42) * 44.0) * exp(-abs(rDist - rT * 0.42) * 26.0) * (1.0 - rT) * puddle;

        float2 broadWav = float2(vnoise2(gp * 2.4) - 0.5, vnoise2(gp * 2.4 + float2(13.1, 7.7)) - 0.5);
        float rough = lerp(0.032, 0.008, puddle) * atten;
        float3 N = normalize(float3(
            broadWav.x * rough + (rLocal.x - rCenter.x) * ring * 0.065 * atten,
            1.0,
            broadWav.y * rough + (rLocal.y - rCenter.y) * ring * 0.065 * atten
        ));

        float3 refl = reflect(rd, N);
        refl.y = max(refl.y, 0.002);
        float3 cityRefl = cp_sky_and_city(normalize(refl), time, true);

        float ndv = saturate(-rd.y);
        float fresnel = lerp(0.03, 0.14, puddle) + (1.0 - lerp(0.03, 0.14, puddle)) * pow(1.0 - ndv, 3.4);
        float grain = 0.80 + 0.35 * vnoise2(gp * 5.0);
        float3 asphalt = float3(0.006, 0.006, 0.013) * grain;
        col = lerp(asphalt, cityRefl * lerp(0.28, 0.90, puddle), fresnel);

        // Subtle concrete deck expansion seams receding in perspective.
        float2 fw = max(fwidth(gp * 0.35), 0.003);
        float2 grid = abs(frac(gp * 0.35 - 0.5) - 0.5) / fw;
        float seam = (1.0 - saturate(min(grid.x, grid.y))) * exp(-dist * 0.10) * (1.0 - puddle * 0.65);
        col *= 1.0 - seam * 0.32;

        float horBlend = exp(-abs(rd.y) * 55.0);
        col = lerp(col, cityRefl * 0.62, horBlend);
    }

    col += cp_rain_layers(rd, time);
    return finish_hdr(col, px);
}

// ===========================================================================
// Theme 4: FOREST NIGHT - Pinpoint 3D stars, Milky Way, aurora & pine lake
// ===========================================================================

float3 fn_blackbody_star(float h)
{
    if (h > 0.90) return float3(0.68, 0.82, 1.18); // O/B blue-white
    if (h > 0.68) return float3(0.94, 0.96, 1.04); // A/F crisp white
    if (h > 0.40) return float3(1.06, 0.96, 0.82); // G warm ivory
    if (h > 0.16) return float3(1.12, 0.80, 0.52); // K golden amber
    return float3(1.15, 0.58, 0.36);               // M orange-red
}

// Photographic pinpoint 3D spherical starfield: zero pole distortion, zero blobs.
float3 fn_star_layer(float3 rd, float scale, float density, float minSig, float maxSig, float brightness, bool withHalo, float time, float seed)
{
    float3 p = rd * scale;
    float3 base = floor(p);
    float3 f = frac(p);
    float3 acc = float3(0.0, 0.0, 0.0);

    float3 offs = step(0.5, f) - 1.0;
    for (int iz = 0; iz <= 1; iz++)
    {
        for (int iy = 0; iy <= 1; iy++)
        {
            for (int ix = 0; ix <= 1; ix++)
            {
                float3 cell = base + offs + float3((float)ix, (float)iy, (float)iz);
                float3 h = hash33(cell + seed);
                if (h.x > density)
                {
                    float3 starDir = normalize(cell + 0.18 + 0.64 * h);
                    float d = length(rd - starDir);
                    float mag = pow(frac(h.y * 17.3), 3.4);
                    float sigma = lerp(minSig, maxSig, mag);
                    float core = exp(-(d * d) / (2.0 * sigma * sigma));
                    float halo = 0.0;
                    if (withHalo && mag > 0.45)
                        halo = exp(-(d * d) / (2.0 * 0.0040 * 0.0040)) * (mag - 0.45) * 0.24;

                    float airmass = 1.0 / max(rd.y, 0.14);
                    float twAmp = lerp(0.05, 0.22, saturate((airmass - 1.0) / 4.5));
                    float tw = (1.0 - twAmp) + twAmp * (0.5 + 0.5 * sin(time * (2.2 + h.z * 3.5) + h.y * TAU));
                    float ext = exp(-0.22 * max(airmass - 1.0, 0.0));
                    float flux = lerp(0.18, 2.40, mag) * brightness * tw * ext;
                    acc += fn_blackbody_star(h.z) * (core + halo) * flux;
                }
            }
        }
    }
    return acc;
}

float3 fn_milky_way(float3 rd)
{
    float3 pole = normalize(float3(0.54, 0.42, 0.728));
    float lat = dot(rd, pole);
    float3 galX = normalize(cross(float3(0.0, 1.0, 0.0), pole));
    float3 galZ = cross(pole, galX);
    float along = atan2(dot(rd, galZ), dot(rd, galX));

    float2 gUv = float2(along * 1.9, lat * 6.2);
    float band = exp(-lat * lat * 16.0);
    float coreBand = exp(-lat * lat * 52.0);
    float clouds = fbm2(gUv * 1.2 + float2(2.4, 1.1));
    float fine = fbm3_fast(gUv * 3.8 - float2(5.1, 2.8));

    // Dark interstellar Great Rift carving organically down the galactic center.
    float riftWarp = (fbm3_fast(float2(along * 2.2, lat * 4.5) + float2(7.3, 3.1)) - 0.5) * 0.10;
    float rift = exp(-pow((lat - riftWarp) / 0.052, 2.0)) * smoothstep(0.28, 0.84, fine);

    float lum = saturate(clouds * 0.72 + fine * 0.34 - rift * 0.62);
    float coreBoost = 0.62 + 0.52 * cos(along - 0.55);
    float3 outerCol = float3(0.14, 0.24, 0.46);
    float3 coreCol = float3(0.56, 0.45, 0.35);
    float3 mw = lerp(outerCol, coreCol, coreBand * saturate(coreBoost));

    float elevFade = smoothstep(0.05, 0.28, rd.y);
    return mw * lum * band * elevFade * (0.30 + 0.16 * coreBoost);
}

float3 fn_aurora(float3 rd, float time)
{
    if (rd.y < 0.06)
        return float3(0.0, 0.0, 0.0);

    float2 p = rd.xz / (rd.y + 0.24);
    float az = atan2(rd.x, -rd.z);
    float northFocus = exp(-pow(wrap_angle(az + 0.38) * 1.05, 2.0));

    float3 acc = float3(0.0, 0.0, 0.0);
    for (int i = 0; i < 2; i++)
    {
        float fi = (float)i;
        float wave = sin(p.x * (0.90 + fi * 0.40) + time * (0.14 + fi * 0.05) + fi * 2.1) * 0.48
            + sin(p.x * 2.05 - time * 0.10 + fi) * 0.20;
        float ribbonDist = abs(p.y + 1.42 + fi * 0.58 - wave);
        float ribbon = exp(-ribbonDist * ribbonDist * (3.6 + fi * 1.5));

        float rays = fbm3_fast(float2(p.x * 5.2 + wave * 1.5, time * 0.08 + fi * 3.7));
        float vert = smoothstep(0.08, 0.22, rd.y) * smoothstep(0.74, 0.20, rd.y);
        float hFrac = saturate((rd.y - 0.10) / 0.42);

        float3 lowCol = float3(0.05, 0.92, 0.48);
        float3 midCol = float3(0.07, 0.56, 0.74);
        float3 highCol = float3(0.46, 0.12, 0.72);
        float3 bandCol = lerp(lowCol, midCol, smoothstep(0.0, 0.44, hFrac));
        bandCol = lerp(bandCol, highCol, smoothstep(0.36, 0.92, hFrac));

        acc += bandCol * ribbon * (0.40 + 0.85 * rays) * vert * (1.0 - fi * 0.24);
    }

    return acc * northFocus * 0.36;
}

// True 2D boreal spruce / conifer forest mask with jittered spacing and tiered bough overhangs.
float fn_pine_mask(float az, float el, float freq, float seed, float baseH, float scaleH, out float rim)
{
    rim = 0.0;
    if (el > baseH + scaleH * 1.15)
        return 0.0;

    float aa = max(fwidth(el) * 0.9, 0.0010);
    // Solid mossy shoreline bank at the base so trees never float over the water.
    float mask = smoothstep(baseH + aa, baseH - aa, el);

    float u = frac(az / TAU + 0.5) * freq;
    for (int k = -1; k <= 1; k++)
    {
        float id = floor(u) + (float)k;
        float wrapId = id - freq * floor(id / freq);
        float rH = hash11(wrapId * 3.71 + seed);
        float rW = lerp(0.32, 0.64, hash11(wrapId * 7.13 + seed + 4.2));
        float jitter = (hash11(wrapId * 11.37 + seed + 1.9) - 0.5) * 0.72;
        float dx = abs(u - (id + 0.5 + jitter));

        float treeH = baseH + (0.28 + 0.72 * pow(rH, 1.35)) * scaleH;
        if (el < treeH + aa)
        {
            float t = saturate((el - baseH * 0.4) / max(treeH - baseH * 0.4, 0.005));
            // Classic layered spruce: narrow tip widening downward in serrated drooping branch tiers.
            float tierCount = lerp(5.0, 8.0, hash11(wrapId * 5.9 + seed));
            float tier = frac(t * tierCount + rH * 1.7);
            float branchStep = 0.42 + 0.58 * pow(1.0 - tier, 0.72);
            float needleJag = 0.84 + 0.30 * hash11(floor(t * 26.0) * 13.7 + wrapId * 5.1 + seed);
            float halfW = rW * pow(1.0 - t, 0.88) * branchStep * needleJag;
            // Keep a slender trunk/core at the bottom so branches never detach.
            halfW = max(halfW, rW * 0.10 * (1.0 - t));

            float xAA = clamp(fwidth(u) * 0.9, 0.014, 0.075);
            float treeM = smoothstep(halfW + xAA, halfW - xAA, dx) * smoothstep(treeH + aa, treeH - aa, el);
            float edge = exp(-abs(dx - halfW) * 18.0) * treeM * smoothstep(0.15, 0.95, t);
            mask = max(mask, treeM);
            rim = max(rim, edge);
        }
    }
    return mask;
}

float3 fn_sky_and_forest(float3 rd, float3 moonDir, float time, bool drawFireflies, bool isReflection)
{
    float el = asin(clamp(rd.y, -1.0, 1.0));
    float az = atan2(rd.x, -rd.z);
    float y = max(rd.y, 0.0);

    // Velvet deep-midnight indigo sky so Milky Way, aurora, and pinpoint stars pop cleanly.
    float3 zenith = float3(0.0022, 0.0052, 0.017);
    float3 horizon = float3(0.015, 0.032, 0.062);
    float3 col = lerp(horizon, zenith, smoothstep(0.0, 0.44, y));

    col += fn_milky_way(rd);
    col += fn_aurora(rd, time);

    float cosM = dot(rd, moonDir);
    float moonAng = acos(clamp(cosM, -1.0, 1.0));
    // Soft atmospheric lunar corona + wide night airglow halo around the moon.
    col += float3(0.32, 0.44, 0.66) * exp(-moonAng * moonAng * 520.0) * 0.48;
    col += float3(0.16, 0.28, 0.52) * exp(-moonAng * moonAng * 120.0) * 0.36;
    col += float3(0.06, 0.12, 0.25) * exp(-moonAng * moonAng * 9.0) * 0.18;

    float moonCover = smoothstep(0.0365, 0.0338, moonAng);
    float starVis = (1.0 - exp(-moonAng * moonAng * 95.0) * 0.85) * (1.0 - moonCover) * smoothstep(0.02, 0.11, rd.y);
    if (starVis > 0.01 && !isReflection)
    {
        // Razor-sharp pinpoint faint stars + sparse hero bright stars.
        float3 stars = fn_star_layer(rd, 175.0, 0.964, 0.00050, 0.00095, 0.65, false, time, 11.3);
        stars += fn_star_layer(rd, 84.0, 0.976, 0.00075, 0.00145, 1.55, true, time, 47.9);
        col += stars * starVis;
    }

    // Occasional serene shooting star streaking briefly across the upper sky.
    if (!isReflection)
    {
        float cycle = floor(time / 13.0);
        float localT = frac(time / 13.0);
        if (localT < 0.075 && rd.y > 0.18)
        {
            float pT = localT / 0.075;
            float sAz = (hash11(cycle * 9.7 + 1.3) - 0.5) * 1.4;
            float sEl = 0.46 + hash11(cycle * 5.3 + 4.1) * 0.28;
            float2 head = float2(sAz + pT * 0.28, sEl - pT * 0.16);
            float2 tail = float2(sAz + max(pT - 0.22, 0.0) * 0.28, sEl - max(pT - 0.22, 0.0) * 0.16);
            float2 q = float2(wrap_angle(az - head.x) * cos(el), el - head.y);
            float2 dir2 = tail - head;
            float proj = saturate(dot(q, dir2) / max(dot(dir2, dir2), 1e-6));
            float dist = length(q - dir2 * proj);
            float streak = exp(-dist * dist * 420000.0) * (1.0 - proj) * sin(pT * PI);
            col += float3(1.4, 1.6, 2.0) * streak * 1.6;
        }
    }

    // Sculptural waxing-gibbous moon with lunar maria & crater highlands.
    if (moonCover > 0.001)
    {
        float3 mUp = normalize(cross(moonDir, float3(0.0, 1.0, 0.0)));
        float3 mSide = cross(mUp, moonDir);
        float2 mLocal = float2(dot(rd, mUp), dot(rd, mSide)) / 0.0355;
        float mz = sqrt(saturate(1.0 - dot(mLocal, mLocal)));
        float3 mNorm = normalize(float3(mLocal.x, mLocal.y, mz));

        float maria = smoothstep(0.40, 0.68, fbm2(mLocal * 3.2 + float2(2.8, 5.4)));
        float detail = fbm3_fast(mLocal * 10.5 + float2(1.1, 3.7));
        float3 albedo = lerp(float3(0.92, 0.90, 0.84), float3(0.36, 0.40, 0.48), maria * 0.88);
        albedo *= 0.80 + 0.34 * detail;

        float3 moonSun = normalize(float3(0.55, 0.24, 0.80));
        float ndl = saturate(dot(mNorm, moonSun));
        float limbDark = pow(max(mz, 0.02), 0.26);
        float phase = smoothstep(-0.08, 0.26, dot(mNorm, moonSun)) * (0.30 + 0.70 * pow(ndl, 0.65));
        float3 disk = albedo * (0.04 + phase * 1.02) * limbDark;
        col = lerp(col, disk, moonCover);
    }

    // Distant moonlit alpine ridge behind the boreal valley.
    float2 ring = normalize(rd.xz + float2(1e-5, 0.0));
    float valleyOpen = 1.0 - 0.52 * exp(-pow(wrap_angle(az - 0.24) * 1.8, 2.0));
    float farMtn = (0.052 + ridge2(ring * 3.1 + float2(8.1, 4.7)) * 0.115) * lerp(0.48, 1.0, valleyOpen);
    float mFar = smoothstep(farMtn + 0.002, farMtn - 0.002, el);
    if (mFar > 0.001)
    {
        float rim = exp(-max(farMtn - el, 0.0) * 120.0) * (0.4 + 0.6 * pow(saturate(cosM * 0.5 + 0.5), 2.0));
        float3 mCol = float3(0.010, 0.018, 0.035) + float3(0.08, 0.14, 0.24) * rim * 0.55;
        float mist = exp(-max(el, 0.0) * 26.0);
        mCol = lerp(mCol, float3(0.024, 0.044, 0.072), mist * 0.62);
        col = lerp(col, mCol, mFar);
    }

    // Tall layered boreal conifer treeline framing the shoreline (2D bough overhangs).
    float shoreLift = 0.52 + 0.78 * smoothstep(0.08, 0.72, abs(wrap_angle(az - 0.18)));
    float rimFar = 0.0;
    float mPineFar = fn_pine_mask(az + 0.12, el, 108.0, 5.4, 0.012, 0.095 * shoreLift, rimFar);
    float farMist = exp(-max(el, 0.0) * 32.0);
    col = lerp(col, lerp(float3(0.005, 0.013, 0.020), float3(0.018, 0.036, 0.052), farMist * 0.45), mPineFar);

    float rimNear = 0.0;
    float mPineNear = fn_pine_mask(az - 0.07, el, 62.0, 19.8, 0.005, 0.095 * shoreLift, rimNear);
    float moonRim = 0.35 + 0.65 * pow(saturate(cosM * 0.5 + 0.5), 2.5);
    float3 treeCol = float3(0.002, 0.006, 0.009) + float3(0.026, 0.058, 0.092) * rimNear * moonRim * 0.42;
    col = lerp(col, treeCol, mPineNear);

    // Warm bioluminescent fireflies drifting along the dark pine forest edge.
    if (drawFireflies && el > -0.02 && el < 0.18)
    {
        for (int f = 0; f < 10; f++)
        {
            float ff = (float)f;
            float baseAz = (ff / 10.0 - 0.5) * 4.4 + (hash11(ff * 5.7 + 1.1) - 0.5) * 0.35;
            float fAz = wrap_angle(baseAz + sin(time * (0.14 + hash11(ff * 3.1) * 0.12) + ff * 1.9) * 0.06);
            float fEl = 0.022 + hash11(ff * 8.3 + 2.7) * 0.072
                + sin(time * (0.28 + hash11(ff * 4.9) * 0.22) + ff * 2.7) * 0.012;
            float daz = wrap_angle(az - fAz) * cos(el);
            float del = el - fEl;
            float d2 = daz * daz + del * del;
            float pulse = pow(0.5 + 0.5 * sin(time * (0.85 + hash11(ff * 6.1) * 0.65) + ff * 3.4), 2.2);
            float glow = exp(-d2 * 155000.0) + exp(-d2 * 16000.0) * 0.18;
            col += float3(1.45, 1.24, 0.28) * glow * pulse * 1.05;
        }
    }

    return col;
}

float4 forest_night(float3 rd, float time, float2 px)
{
    float3 moonDir = normalize(float3(0.50, 0.37, -0.783));
    float3 col;

    if (rd.y >= 0.0)
    {
        col = fn_sky_and_forest(rd, moonDir, time, true, false);
    }
    else
    {
        float dist = 2.0 / max(-rd.y, 0.0045);
        float2 wp = rd.xz * dist;
        float atten = 1.0 / (1.0 + dist * 0.05);

        float2 r1 = wp * float2(1.3, 3.0) + float2(time * 0.11, -time * 0.17);
        float2 r2 = wp * float2(2.8, 5.8) + float2(-time * 0.14, time * 0.13);
        float nx = ((vnoise2(r1) - 0.5) * 0.65 + (vnoise2(r2) - 0.5) * 0.35) * 0.030 * atten;
        float nz = (vnoise2(r1 + float2(4.7, 2.1)) - 0.5) * 0.042 * atten;
        float3 N = normalize(float3(nx, 1.0, nz));

        float3 refl = reflect(rd, N);
        refl.y = max(refl.y, 0.0015);
        float3 envRefl = fn_sky_and_forest(normalize(refl), moonDir, time, false, true);

        float ndv = saturate(-rd.y);
        float fresnel = 0.03 + 0.97 * pow(1.0 - ndv, 4.0);
        float3 deepWater = float3(0.0022, 0.0055, 0.012);
        col = lerp(deepWater, envRefl * 0.86, fresnel);

        // Sleek silver-blue moonlit shimmer path across the tranquil alpine lake.
        float3 halfV = normalize(moonDir - rd);
        float specBroad = pow(saturate(dot(N, halfV)), 72.0);
        float specTight = pow(saturate(dot(N, halfV)), 520.0);
        float pathFade = smoothstep(0.0, 0.035, -rd.y);
        col += float3(0.24, 0.38, 0.68) * specBroad * 0.22 * pathFade;
        col += float3(1.05, 1.22, 1.50) * specTight * 0.95 * pathFade;

        float horBlend = exp(-abs(rd.y) * 90.0);
        col = lerp(col, envRefl * 0.82, horBlend);
    }

    return finish_hdr(col, px);
}

// ===========================================================================
// Per-theme entry points (minimal register footprint per active theme)
// ===========================================================================

float4 ps_sky_sunrise(PsIn input) : SV_Target
{
    return sunrise(normalize(input.dir), params.y, input.pos.xy);
}

float4 ps_sky_matrix(PsIn input) : SV_Target
{
    return matrix_rain(normalize(input.dir), params.y, input.pos.xy);
}

float4 ps_sky_cyberpunk(PsIn input) : SV_Target
{
    return cyberpunk(normalize(input.dir), params.y, input.pos.xy);
}

float4 ps_sky_forest(PsIn input) : SV_Target
{
    return forest_night(normalize(input.dir), params.y, input.pos.xy);
}
"#;
