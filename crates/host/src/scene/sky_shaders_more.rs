//! Additional 3D ray-space sky-dome pixel shaders:
//! - `ps_sky_space`      (theme 5: 360° deep space with ringed gas giant & volumetric nebula)
//! - `ps_sky_deep_sea`   (theme 6: 360° underwater abyss, Snell's window, caustic rays & bioluminescence)
//! - `ps_sky_lanterns`   (theme 7: warm floating paper sky lanterns over misty dark water)
//! - `ps_sky_cloud_sea`  (theme 8: high-altitude twilight above an endless sunlit cloud ocean)
//! - `ps_sky_zen_garden` (theme 9: Japanese karesansui raked gravel garden, sakura, pagoda & lanterns)

/// Shared HLSL source with dedicated per-theme entry points so each theme keeps
/// a minimal GPU register footprint at 90-144 Hz stereo VR.
/// `params.y` is elapsed seconds for smooth ambient animation.
pub(super) const SKY_PS_MORE_SOURCE: &str = r#"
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
// Shared procedural noise, tone mapping, and anti-banding dither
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

float3 blackbody_star(float h)
{
    if (h > 0.90) return float3(0.68, 0.84, 1.22);
    if (h > 0.68) return float3(0.94, 0.97, 1.06);
    if (h > 0.40) return float3(1.06, 0.97, 0.84);
    if (h > 0.16) return float3(1.14, 0.82, 0.54);
    return float3(1.16, 0.58, 0.36);
}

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
// Theme 5: DEEP SPACE - 360° cosmos, ringed gas giant & volumetric nebula
// ===========================================================================

float3 sp_star_layer(float3 rd, float scale, float density, float minSig, float maxSig, float brightness, bool withHalo, float time, float seed)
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
                    float mag = pow(frac(h.y * 17.3), 3.2);
                    float sigma = lerp(minSig, maxSig, mag);
                    float core = exp(-(d * d) / (2.0 * sigma * sigma));
                    float halo = 0.0;
                    if (withHalo && mag > 0.42)
                        halo = exp(-(d * d) / (2.0 * 0.0046 * 0.0046)) * (mag - 0.42) * 0.28;
                    float tw = 0.90 + 0.10 * sin(time * (1.2 + h.z * 2.4) + h.y * TAU);
                    float flux = lerp(0.18, 2.50, mag) * brightness * tw;
                    acc += blackbody_star(h.z) * (core + halo) * flux;
                }
            }
        }
    }
    return acc;
}

float3 sp_nebula(float3 rd, float time)
{
    // Seamless 3D spherical coordinates (no atan2 branch cut anywhere on the 360° dome).
    float3 pole = normalize(float3(-0.34, 0.66, 0.67));
    float lat = dot(rd, pole);
    float3 ax = normalize(cross(float3(0.0, 1.0, 0.0), pole));
    float3 azVec = cross(pole, ax);
    float3 g = float3(dot(rd, ax), lat, dot(rd, azVec));

    float drift = time * 0.003;
    float2 pA = g.xz * 2.1 + float2(g.y * 1.4 + drift, -g.y * 1.1);
    float2 pB = float2(g.x + g.y * 1.2, g.z - g.y * 1.3) * 2.8 - float2(drift * 0.7, 0.0);

    float w1 = fbm3_fast(pA + float2(3.2, 1.7));
    float w2 = fbm2(pB + float2(w1 * 1.15, -w1 * 0.90) + float2(7.4, 5.1));
    float fine = fbm3_fast(pA * 2.4 + float2(w2 * 0.85, -w1 * 0.65));

    float band = exp(-lat * lat * 5.0);
    float dustLane = exp(-pow((lat - (w1 - 0.5) * 0.28) / 0.10, 2.0)) * smoothstep(0.32, 0.78, fine);

    float tealMask = smoothstep(0.30, 0.78, w2) * band;
    float roseMask = smoothstep(0.46, 0.84, w1 * 0.62 + fine * 0.42) * exp(-lat * lat * 11.0);
    float violetMask = smoothstep(0.28, 0.75, 1.0 - w1 * 0.65 + w2 * 0.5) * exp(-lat * lat * 3.0);

    float3 col = float3(0.018, 0.118, 0.190) * tealMask * 0.64;
    col += float3(0.115, 0.042, 0.205) * violetMask * 0.42;
    col += float3(0.440, 0.135, 0.170) * roseMask * 0.48;
    col += float3(0.500, 0.350, 0.185) * pow(roseMask * fine, 1.6) * 0.40;

    // Dark interstellar dust lanes carving depth into the glowing gas.
    col *= saturate(1.0 - dustLane * 0.72);
    return col;
}

float4 sp_eval_ring(float3 hitP, float3 planetC, float R, float3 ringN, float3 sunDir)
{
    float3 rel = hitP - planetC;
    float r = length(rel) / R;
    if (r < 1.32 || r > 2.55)
        return float4(0.0, 0.0, 0.0, 0.0);

    // Sculpted ice ring bands + Cassini & Encke divisions.
    float innerEdge = smoothstep(1.32, 1.40, r);
    float outerEdge = smoothstep(2.55, 2.46, r);
    float cRing = smoothstep(1.34, 1.56, r) * 0.35;
    float bRing = smoothstep(1.56, 1.62, r) * smoothstep(2.04, 1.98, r) * 0.95;
    float aRing = smoothstep(2.11, 2.16, r) * smoothstep(2.52, 2.46, r) * 0.76;
    float encke = 1.0 - 0.82 * exp(-pow((r - 2.34) / 0.014, 2.0));
    float fineStr = 0.78 + 0.22 * sin(r * 92.0) * sin(r * 27.0 + 1.2);
    float alpha = saturate((cRing + bRing + aRing) * encke * fineStr * innerEdge * outerEdge) * 0.86;

    // Planet shadow cast cleanly across the rings.
    float bProj = dot(rel, sunDir);
    float3 perp = rel - sunDir * bProj;
    float shadowDist = length(perp) / R;
    float inShadow = (bProj < 0.0) ? smoothstep(0.95, 1.04, shadowDist) : 1.0;

    float3 warmIce = float3(0.94, 0.85, 0.72);
    float3 coolIce = float3(0.62, 0.74, 0.92);
    float3 ringCol = lerp(coolIce, warmIce, smoothstep(1.55, 2.25, r));
    ringCol *= 0.82 + 0.30 * sin(r * 45.0 + 0.8);
    float lit = 0.045 + 0.955 * inShadow;
    return float4(ringCol * lit * 1.15, alpha);
}

float4 deep_space(float3 rd, float time, float2 px)
{
    float3 col = float3(0.0012, 0.0018, 0.0042);

    // Subtle slow orbital rotation of the star/nebula backdrop.
    float spin = time * 0.0022;
    float cs = cos(spin), sn = sin(spin);
    float3 rdStar = float3(rd.x * cs - rd.z * sn, rd.y, rd.x * sn + rd.z * cs);

    col += sp_nebula(rdStar, time);
    col += sp_star_layer(rdStar, 195.0, 0.956, 0.00048, 0.00095, 0.72, false, time, 17.1);
    col += sp_star_layer(rdStar, 92.0, 0.972, 0.00072, 0.00150, 1.65, true, time, 63.4);

    // Off-axis distant sun star with soft corona and crisp 4-point diffraction spikes.
    float3 sunDir = normalize(float3(-0.68, 0.34, -0.65));
    float cosS = dot(rd, sunDir);
    if (cosS > 0.25)
    {
        float ang = acos(clamp(cosS, -1.0, 1.0));
        col += float3(1.15, 0.86, 0.56) * exp(-ang * ang * 22.0) * 0.14;
        col += float3(1.65, 1.28, 0.88) * exp(-ang * ang * 480.0) * 0.55;
        col += float3(5.0, 4.4, 3.6) * exp(-ang * ang * 22000.0) * 1.35;

        float3 sUp = normalize(cross(sunDir, float3(0.0, 1.0, 0.0)));
        float3 sSide = cross(sUp, sunDir);
        float2 sLoc = float2(dot(rd, sUp), dot(rd, sSide));
        float spikeH = exp(-abs(sLoc.y) * 260.0) * exp(-abs(sLoc.x) * 14.0);
        float spikeV = exp(-abs(sLoc.x) * 260.0) * exp(-abs(sLoc.y) * 14.0);
        col += float3(1.35, 1.18, 0.95) * (spikeH + spikeV) * 0.52;
    }

    // Hero ringed gas giant framed to the right-forward sky so desktop text stays unobstructed.
    float3 planetDir = normalize(float3(0.45, 0.14, -0.882));
    float planetDist = 5.4;
    float R = 1.02;
    float3 P = planetDir * planetDist;

    float3 ringN = normalize(float3(-0.24, 0.90, 0.36));

    // Ray-sphere intersection from origin.
    float b = dot(rd, P);
    float c = dot(P, P) - R * R;
    float disc = b * b - c;
    bool hitSphere = (disc > 0.0 && b > 0.0);
    float tSphere = hitSphere ? (b - sqrt(max(disc, 0.0))) : 1e9;

    // Ray-ring-plane intersection.
    float denom = dot(rd, ringN);
    float tRing = (abs(denom) > 1e-4) ? (dot(P, ringN) / denom) : -1.0;
    float4 ringSample = float4(0.0, 0.0, 0.0, 0.0);
    if (tRing > 0.0)
        ringSample = sp_eval_ring(rd * tRing, P, R, ringN, sunDir);

    // Subtle atmospheric outer glow around the gas giant silhouette.
    float perpDist = length(P - rd * max(b, 0.0)) / R;
    if (b > 0.0 && perpDist > 0.98 && perpDist < 1.38)
    {
        float3 limbVec = normalize((rd * b) - P);
        float sunSide = smoothstep(-0.25, 0.75, dot(limbVec, sunDir));
        float halo = exp(-(perpDist - 1.0) * 14.0) * sunSide;
        col += float3(0.38, 0.64, 1.18) * halo * 0.36;
    }

    // Far half of ring (behind planet).
    if (ringSample.a > 0.001 && (!hitSphere || tRing > tSphere))
        col = lerp(col, ringSample.rgb, ringSample.a);

    if (hitSphere)
    {
        float3 hitP = rd * tSphere;
        float3 N = normalize(hitP - P);

        // Local planet coordinates aligned with ring axis for zonal cloud bands.
        float3 pY = ringN;
        float3 pX = normalize(cross(float3(0.0, 0.0, 1.0), pY));
        float3 pZ = cross(pY, pX);
        float lat = dot(N, pY);
        float lon = atan2(dot(N, pZ), dot(N, pX)) + time * 0.008;

        // Seamless swirling gas-giant zonal bands & equatorial storm eddies.
        float2 pOrb = float2(cos(lon), sin(lon)) * (1.8 + abs(lat) * 0.6);
        float eddy = fbm2(float2(pOrb.x * 1.4, lat * 7.5 + pOrb.y * 0.7));
        float fineBand = fbm3_fast(float2(pOrb.x * 3.2 + eddy * 1.4, lat * 22.0));
        float bandCoord = lat * 16.0 + (eddy - 0.5) * 2.1;
        float bandWave = 0.5 + 0.5 * sin(bandCoord + sin(bandCoord * 0.45) * 0.9);
        float eqBelt = exp(-pow((lat - 0.16) / 0.11, 2.0));

        float3 cream = float3(0.92, 0.82, 0.66);
        float3 ochre = float3(0.72, 0.44, 0.26);
        float3 sienna = float3(0.56, 0.28, 0.18);
        float3 slate = float3(0.24, 0.36, 0.56);
        float3 albedo = lerp(ochre, cream, bandWave);
        albedo = lerp(albedo, sienna, eqBelt * (0.45 + 0.45 * fineBand));
        albedo = lerp(albedo, slate, smoothstep(0.44, 0.92, abs(lat)) * 0.76);
        albedo *= 0.80 + 0.34 * fineBand;

        float ndl = dot(N, sunDir);
        float diffuse = smoothstep(-0.08, 0.88, ndl);
        float ndv = saturate(dot(N, -rd));
        float fres = pow(1.0 - ndv, 3.2);

        // Ring shadow projected onto the gas giant atmosphere.
        float ringSh = 1.0;
        float sDen = dot(sunDir, ringN);
        if (abs(sDen) > 1e-4)
        {
            float ts = dot(P - hitP, ringN) / sDen;
            if (ts > 0.0)
            {
                float4 shRing = sp_eval_ring(hitP + sunDir * ts, P, R, ringN, sunDir);
                ringSh = 1.0 - shRing.a * 0.82;
            }
        }

        float3 litCol = albedo * (0.015 + diffuse * ringSh * 1.18);
        // Atmospheric Rayleigh rim along the sunlit crescent.
        float3 atmo = float3(0.36, 0.64, 1.25) * fres * smoothstep(-0.18, 0.65, ndl) * 0.92;
        // Soft warm ring-shine bouncing onto the night hemisphere.
        float3 nightGlow = float3(0.055, 0.065, 0.095) * (1.0 - diffuse) * (0.35 + 0.65 * abs(lat));
        float aa = smoothstep(0.0, 0.065, ndv);
        col = lerp(col, litCol + atmo + nightGlow, aa);
    }

    // Near half of ring (in front of planet).
    if (ringSample.a > 0.001 && hitSphere && tRing < tSphere)
        col = lerp(col, ringSample.rgb, ringSample.a);

    // Small sculpted icy companion moon near the upper-left edge of the rings.
    float3 moonDir = normalize(float3(0.18, 0.33, -0.926));
    float moonAng = acos(clamp(dot(rd, moonDir), -1.0, 1.0));
    float moonMask = smoothstep(0.022, 0.020, moonAng);
    if (moonMask > 0.001)
    {
        float3 mU = normalize(cross(moonDir, float3(0.0, 1.0, 0.0)));
        float3 mV = cross(mU, moonDir);
        float2 ml = float2(dot(rd, mU), dot(rd, mV)) / 0.021;
        float mz = sqrt(saturate(1.0 - dot(ml, ml)));
        float3 mN = normalize(mU * ml.x + mV * ml.y - moonDir * mz);
        float mLit = smoothstep(-0.06, 0.72, dot(mN, sunDir));
        float craters = 0.76 + 0.34 * fbm3_fast(ml * 5.2 + float2(4.1, 2.3));
        col = lerp(col, float3(0.76, 0.80, 0.88) * craters * (0.02 + mLit * 1.05), moonMask);
    }

    return finish_hdr(col, px);
}

// ===========================================================================
// Theme 6: DEEP SEA - 360° bioluminescent abyss, Snell's window & god rays
// ===========================================================================

float ds_caustic(float2 p, float time)
{
    // Rotated multi-octave interference wave net (zero axis-aligned grid artifacts).
    static const float2x2 r1 = float2x2(0.80, -0.60, 0.60, 0.80);
    static const float2x2 r2 = float2x2(0.52, -0.85, 0.85, 0.52);
    float2 q1 = p * 1.25 + float2(time * 0.14, -time * 0.11);
    float2 q2 = mul(r1, p) * 1.95 + float2(-time * 0.13, time * 0.16);
    float2 q3 = mul(r2, p) * 2.85 + float2(time * 0.10, time * 0.12);
    float n1 = abs(vnoise2(q1) * 2.0 - 1.0);
    float n2 = abs(vnoise2(q2) * 2.0 - 1.0);
    float n3 = abs(vnoise2(q3) * 2.0 - 1.0);
    float net = min(n1, n2 * 0.92) * 0.72 + n3 * 0.28;
    return pow(saturate(1.0 - net), 3.6);
}

float3 ds_plankton(float3 rd, float scale, float density, float speed, float time, float seed, float3 tint)
{
    float3 p = rd * scale + float3(0.0, -time * speed, 0.0);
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
                    float3 drift = float3(
                        sin(time * (0.45 + h.y * 0.5) + h.z * TAU),
                        cos(time * (0.35 + h.z * 0.4) + h.y * TAU),
                        sin(time * (0.40 + h.x * 0.4) + h.y * 4.0)
                    ) * 0.16;
                    float3 pos = cell + 0.25 + 0.50 * h + drift;
                    float d = length(p - pos);
                    float pulse = pow(0.5 + 0.5 * sin(time * (1.1 + h.y * 1.8) + h.z * TAU), 2.0);
                    float glow = exp(-d * d * 85.0) + exp(-d * d * 14.0) * 0.22;
                    acc += tint * glow * (0.35 + 0.65 * pulse) * lerp(0.4, 1.3, h.z);
                }
            }
        }
    }
    return acc;
}

float4 deep_sea(float3 rd, float time, float2 px)
{
    float el = asin(clamp(rd.y, -1.0, 1.0));
    float az = atan2(rd.x, -rd.z);

    // Beer-Lambert underwater depth absorption gradient.
    float3 abyss = float3(0.0012, 0.0075, 0.018);
    float3 midOcean = float3(0.006, 0.044, 0.088);
    float3 upperTeal = float3(0.020, 0.155, 0.240);
    float3 col = lerp(abyss, midOcean, smoothstep(-0.75, 0.08, rd.y));
    col = lerp(col, upperTeal, smoothstep(0.05, 0.72, rd.y));

    float3 sunDir = normalize(float3(0.18, 0.95, -0.25));

    // Overhead Snell's window shimmering ocean surface with crisp refracted wave facets.
    if (rd.y > 0.36)
    {
        float2 sp = rd.xz / max(rd.y, 0.12);
        float w1 = fbm3_fast(sp * 1.65 + float2(time * 0.18, -time * 0.14));
        float w2 = fbm3_fast(sp * 4.20 + float2(-time * 0.24, time * 0.18) + float2(w1 * 1.1, -w1 * 0.8));
        float windowR = length(sp);
        float snell = smoothstep(1.22, 0.58, windowR + (w1 - 0.5) * 0.28);

        float cosS = saturate(dot(rd, sunDir));
        float3 skyThrough = lerp(float3(0.06, 0.34, 0.48), float3(0.62, 1.02, 1.12), pow(cosS, 2.4));
        float caustNet = ds_caustic(sp * 1.85, time);
        float rippleMod = 0.52 + 0.55 * smoothstep(0.28, 0.78, w2) + caustNet * 0.95;
        float3 surfaceCol = skyThrough * rippleMod;
        col = lerp(col, surfaceCol, snell * 0.84);

        // Dark rippling underside outside Snell's window (total internal reflection).
        float outerRipple = (1.0 - snell) * smoothstep(0.36, 0.65, rd.y);
        col += float3(0.015, 0.085, 0.135) * pow(w2, 2.0) * outerRipple * 0.55;
    }

    // Swaying volumetric underwater god-rays descending from the sunlit surface.
    if (rd.y > -0.35)
    {
        float2 rayUv = float2(az * 3.8 + rd.y * 0.45, rd.y * 1.4);
        float r1 = fbm3_fast(float2(rayUv.x * 1.4 + time * 0.08, time * 0.04));
        float r2 = 0.5 + 0.5 * sin(az * 9.0 + sin(az * 4.0 - time * 0.25) * 1.4 + time * 0.18);
        float rays = pow(saturate(r1 * 0.65 + r2 * 0.45), 2.8);
        float vertMask = smoothstep(-0.32, 0.28, rd.y) * smoothstep(0.95, 0.42, rd.y);
        float sunBias = 0.42 + 0.58 * saturate(dot(normalize(rd.xz + float2(1e-5, 0.0)), normalize(sunDir.xz)) * 0.5 + 0.5);
        col += float3(0.06, 0.34, 0.46) * rays * vertMask * sunBias * 0.52;
    }

    // Distant murky abyssal sea-mounts & swaying kelp silhouettes framing the horizon.
    float2 ring = normalize(rd.xz + float2(1e-5, 0.0));
    float ridgeH = -0.06 + ridge2(ring * 2.8 + float2(4.2, 9.1)) * 0.17;
    float ridgeMask = smoothstep(ridgeH + 0.008, ridgeH - 0.008, el) * smoothstep(-0.42, -0.08, el);
    if (ridgeMask > 0.001)
    {
        float3 reefCol = lerp(float3(0.002, 0.014, 0.028), float3(0.005, 0.032, 0.056), smoothstep(-0.22, 0.08, el));
        col = lerp(col, reefCol, ridgeMask * 0.72);
    }

    // Gentle rippled abyssal seabed with animated underwater caustics below.
    if (rd.y < -0.14)
    {
        float dist = 3.2 / max(-rd.y, 0.02);
        float2 gp = rd.xz * dist;
        float sandWave = 0.5 + 0.5 * sin(gp.x * 2.2 + vnoise2(gp * 0.6) * 2.4);
        float caust = ds_caustic(gp * 0.35, time);
        float floorFade = exp(-dist * 0.085) * smoothstep(-0.14, -0.34, rd.y);
        float3 sandCol = float3(0.006, 0.024, 0.042) * (0.75 + 0.35 * sandWave)
            + float3(0.035, 0.24, 0.32) * caust * 0.48;
        col = lerp(col, sandCol, floorFade * 0.78);
    }

    // 360° drifting bioluminescent marine snow & glowing cyan-aqua plankton.
    col += ds_plankton(rd, 13.0, 0.89, 0.18, time, 11.7, float3(0.12, 0.88, 1.05)) * 0.42;
    col += ds_plankton(rd, 7.5, 0.93, 0.12, time, 37.3, float3(0.22, 1.05, 0.82)) * 0.58;

    return finish_hdr(col, px);
}

// ===========================================================================
// Theme 8: SKY LANTERNS - Warm floating paper lanterns & misty dark water
// ===========================================================================

float3 ln_lantern_layer(
    float az,
    float el,
    float time,
    float cols,
    float rows,
    float riseSpeed,
    float sizeScale,
    float seed,
    float gain,
    float sparseCut,
    bool softReflection
)
{
    if (el < -0.02 || el > 0.78)
        return float3(0.0, 0.0, 0.0);

    float u = frac(az / TAU + 0.5) * cols;
    float v = el * rows - time * riseSpeed;
    float colId = floor(u);
    float rowId = floor(v);
    float2 cellF = float2(frac(u), frac(v)) - 0.5;

    float3 acc = float3(0.0, 0.0, 0.0);
    for (int dy = -1; dy <= 1; dy++)
    {
        for (int dx = -1; dx <= 1; dx++)
        {
            float cId = colId + (float)dx;
            float wrapC = cId - cols * floor(cId / cols);
            float rId = rowId + (float)dy;

            float h0 = hash12(float2(wrapC * 3.17 + seed, rId * 5.71 + seed));
            if (h0 < sparseCut)
                continue;

            float h1 = hash12(float2(wrapC * 7.43 + seed, rId * 2.13 + 9.1));
            float h2 = hash12(float2(wrapC * 11.9 + 4.3, rId * 8.27 + seed));

            float sway = sin(time * (0.42 + h1 * 0.35) + h2 * TAU) * 0.14;
            float2 center = float2((h1 - 0.5) * 0.52 + sway, (h2 - 0.5) * 0.52);
            float2 q = cellF - float2((float)dx, (float)dy) - center;

            // Aspect-correct lantern proportion in angular space.
            float2 s = q / sizeScale;
            s.x *= 1.52;

            // Tapered rounded paper lantern body (slightly narrower at the open flame base).
            float taper = lerp(0.74, 1.06, saturate(s.y * 0.5 + 0.5));
            float2 bodyP = float2(s.x / taper, s.y);
            float bodyD = length(max(abs(bodyP) - float2(0.30, 0.46), 0.0)) - 0.14;

            float flicker = 0.90 + 0.10 * sin(time * (3.1 + h2 * 4.2) + h0 * TAU);
            float elevFade = smoothstep(-0.01, 0.06, el) * smoothstep(0.76, 0.30, el);

            if (!softReflection)
            {
                // Analytic AA width avoids fwidth discontinuities across cell boundaries.
                float aa = 0.048;
                float mask = 1.0 - smoothstep(-aa, aa, bodyD);
                float flameGrad = saturate(1.0 - (s.y + 0.52) * 0.92);
                float rib = 0.92 + 0.08 * cos(bodyP.x * 16.0);
                float3 silkTop = float3(1.18, 0.38, 0.08);
                float3 flameCore = float3(3.05, 1.80, 0.64);
                float3 bodyCol = lerp(silkTop, flameCore, pow(flameGrad, 1.65)) * rib;

                float r2 = dot(s, s);
                float halo = exp(-r2 * 1.45) * 0.24 + exp(-r2 * 0.28) * 0.055;
                float3 haloCol = float3(1.40, 0.62, 0.16);
                acc += (bodyCol * mask + haloCol * halo) * flicker * elevFade * gain;
            }
            else
            {
                float r2 = dot(s, s);
                float softGlow = exp(-r2 * 1.6) * 0.72 + exp(-r2 * 0.35) * 0.16;
                acc += float3(1.55, 0.72, 0.20) * softGlow * flicker * elevFade * gain;
            }
        }
    }
    return acc;
}

float3 ln_sky_and_lanterns(float3 rd, float time, bool isReflection)
{
    float el = asin(clamp(rd.y, -1.0, 1.0));
    float az = atan2(rd.x, -rd.z);
    float y = max(rd.y, 0.0);

    // Velvet warm-charcoal plum midnight sky.
    float3 zenith = float3(0.004, 0.004, 0.014);
    float3 midNight = float3(0.016, 0.012, 0.028);
    float3 warmHor = float3(0.095, 0.044, 0.030);
    float3 col = lerp(midNight, zenith, smoothstep(0.08, 0.68, y));
    col += warmHor * exp(-y * 6.5) * 0.85;

    // Delicate faint stars in the upper dark sky.
    if (!isReflection && rd.y > 0.16)
    {
        float3 cell = floor(rd * 160.0);
        float3 h = hash33(cell + 21.7);
        if (h.x > 0.986)
        {
            float3 sc = normalize(cell + 0.20 + 0.60 * h);
            float d = length(rd - sc);
            float star = exp(-d * d * 480000.0);
            col += blackbody_star(h.z) * star * smoothstep(0.16, 0.52, rd.y) * 0.45;
        }
    }

    // Soft misty ink-wash valley mountains framing the river.
    float2 ring = normalize(rd.xz + float2(1e-5, 0.0));
    float valleyPass = 1.0 - 0.56 * exp(-pow(wrap_angle(az) * 1.9, 2.0));
    float hFar = (0.042 + fbm2(ring * 2.4 + float2(3.1, 6.4)) * 0.105) * lerp(0.45, 1.0, valleyPass);
    float mFar = smoothstep(hFar + 0.003, hFar - 0.003, el) * step(0.0, el);
    if (mFar > 0.001)
    {
        float mist = exp(-max(el, 0.0) * 28.0);
        float3 mCol = lerp(float3(0.012, 0.010, 0.020), float3(0.055, 0.032, 0.028), mist * 0.55);
        col = lerp(col, mCol, mFar);
    }

    float hNear = (0.018 + fbm3_fast(ring * 4.2 + float2(14.7, 2.9)) * 0.058) * smoothstep(0.12, 0.65, abs(wrap_angle(az)));
    float mNear = smoothstep(hNear + 0.002, hNear - 0.002, el) * step(0.0, el);
    if (mNear > 0.001)
        col = lerp(col, float3(0.005, 0.005, 0.010), mNear);

    // 3 parallax depth layers of warm floating paper sky lanterns.
    col += ln_lantern_layer(az + 0.17, el, time, 46.0, 20.0, 0.06, 0.13, 3.1, 0.42, 0.72, isReflection);
    col += ln_lantern_layer(az - 0.31, el, time, 28.0, 12.0, 0.09, 0.18, 17.4, 0.78, 0.78, isReflection);
    col += ln_lantern_layer(az + 0.62, el, time, 16.0, 7.0, 0.12, 0.24, 41.9, 1.05, 0.86, isReflection);

    return col;
}

float4 sky_lanterns(float3 rd, float time, float2 px)
{
    float3 col;
    if (rd.y >= 0.0)
    {
        col = ln_sky_and_lanterns(rd, time, false);
    }
    else
    {
        float dist = 2.0 / max(-rd.y, 0.005);
        float2 wp = rd.xz * dist;
        float atten = 1.0 / (1.0 + dist * 0.055);

        float2 r1 = wp * float2(1.2, 2.8) + float2(time * 0.09, -time * 0.14);
        float2 r2 = wp * float2(2.6, 5.2) + float2(-time * 0.11, time * 0.10);
        float nx = ((vnoise2(r1) - 0.5) * 0.65 + (vnoise2(r2) - 0.5) * 0.35) * 0.028 * atten;
        float nz = (vnoise2(r1 + float2(6.3, 1.9)) - 0.5) * 0.038 * atten;
        float3 N = normalize(float3(nx, 1.0, nz));

        float3 refl = reflect(rd, N);
        refl.y = max(refl.y, 0.002);
        float3 envRefl = ln_sky_and_lanterns(normalize(refl), time, true);

        float ndv = saturate(-rd.y);
        float fres = 0.035 + 0.965 * pow(1.0 - ndv, 3.8);
        float3 deepWater = float3(0.0035, 0.003, 0.0075);
        col = lerp(deepWater, envRefl * 0.88, fres);

        float horBlend = exp(-abs(rd.y) * 85.0);
        col = lerp(col, envRefl * 0.84, horBlend);
    }

    return finish_hdr(col, px);
}

// ===========================================================================
// Theme 9: CLOUD SEA - High-altitude twilight above a sunlit rolling cloud deck
// ===========================================================================

float3 cs_sky(float3 rd, float3 sunDir, float time)
{
    float y = max(rd.y, 0.0);
    float cosS = dot(rd, sunDir);
    float sunAmt = saturate(cosS);

    float3 zenith = float3(0.028, 0.052, 0.175);
    float3 midSky = float3(0.145, 0.185, 0.380);
    float3 lavender = float3(0.460, 0.340, 0.480);
    float3 peach = float3(1.120, 0.540, 0.340);

    float3 col = lerp(midSky, zenith, smoothstep(0.16, 0.82, y));
    float band = exp(-y * 6.8);
    float azWarm = pow(saturate(cosS * 0.5 + 0.5), 2.0);
    col = lerp(col, lerp(lavender, peach, azWarm), band * 0.86);

    // Soft pastel Mie glow toward the low horizon sun.
    col += float3(1.15, 0.62, 0.36) * pow(sunAmt, 6.0) * 0.28;
    col += float3(1.55, 0.92, 0.56) * pow(sunAmt, 48.0) * 0.46;

    // Delicate twilight stars near the upper cobalt dome.
    if (rd.y > 0.28)
    {
        float3 cell = floor(rd * 155.0);
        float3 h = hash33(cell + 31.4);
        if (h.x > 0.990)
        {
            float3 sc = normalize(cell + 0.20 + 0.60 * h);
            float d = length(rd - sc);
            float s = exp(-d * d * 520000.0);
            float vis = smoothstep(0.28, 0.70, rd.y) * saturate(0.75 - cosS);
            col += float3(0.84, 0.90, 1.06) * s * vis * 0.45;
        }
    }

    // Slender silver crescent moon high in the upper-left sky.
    float3 moonDir = normalize(float3(-0.48, 0.44, -0.759));
    float moonAng = acos(clamp(dot(rd, moonDir), -1.0, 1.0));
    col += float3(0.24, 0.30, 0.52) * exp(-moonAng * moonAng * 260.0) * 0.22;
    if (moonAng < 0.032)
    {
        float3 mU = normalize(cross(moonDir, float3(0.0, 1.0, 0.0)));
        float3 mV = cross(mU, moonDir);
        float2 ml = float2(dot(rd, mU), dot(rd, mV)) / 0.028;
        float rOuter = length(ml);
        float rInner = length(ml - float2(-0.42, 0.22));
        float cres = smoothstep(1.02, 0.92, rOuter) * smoothstep(0.84, 0.96, rInner);
        col = lerp(col, float3(1.45, 1.48, 1.62), cres);
    }

    // High airy cirrus wisps catching rose-peach dusk light.
    if (rd.y > 0.02)
    {
        float2 p = rd.xz / (rd.y + 0.20);
        float2 cp = p * float2(0.75, 1.55) + float2(time * 0.006, -time * 0.002);
        float w = vnoise2(cp * 1.4 + float2(2.3, 6.1));
        float c = fbm3_fast(cp * 2.1 + float2(w * 1.1, 0.0));
        float mask = smoothstep(0.52, 0.82, c) * smoothstep(0.02, 0.20, rd.y) * smoothstep(0.85, 0.24, rd.y);
        float3 cCol = lerp(float3(0.54, 0.42, 0.62), float3(1.52, 0.86, 0.58), saturate(0.32 + pow(sunAmt, 3.0) * 0.85));
        col = lerp(col, cCol, mask * 0.42);
    }

    return col;
}

float4 cloud_sea(float3 rd, float time, float2 px)
{
    float3 sunDir = normalize(float3(0.42, 0.075, -0.904));
    float3 skyCol = cs_sky(rd, sunDir, time);

    // Distant faint snow-covered peak tips poking softly through the far cloud ocean.
    float el = asin(clamp(rd.y, -1.0, 1.0));
    float2 ring = normalize(rd.xz + float2(1e-5, 0.0));
    float az = atan2(rd.x, -rd.z);
    float peakMaskGate = smoothstep(0.35, 0.95, abs(wrap_angle(az - 0.15)));
    float peakH = (-0.015 + ridge2(ring * 3.8 + float2(9.4, 2.7)) * 0.075) * peakMaskGate;
    if (el > 0.0 && el < peakH + 0.003)
    {
        float pm = smoothstep(peakH + 0.0025, peakH - 0.0025, el) * smoothstep(0.0, 0.016, el);
        float azWarm = pow(saturate(dot(ring, normalize(sunDir.xz)) * 0.5 + 0.5), 2.0);
        float3 pCol = lerp(float3(0.28, 0.26, 0.42), float3(0.88, 0.56, 0.46), azWarm * 0.72);
        skyCol = lerp(skyCol, pCol, pm * 0.68);
    }

    float3 col = skyCol;

    // Endless rolling sea of clouds below you (rd.y < 0.02).
    if (rd.y < 0.02)
    {
        float negY = max(-rd.y, 0.008);
        float2 sunStep = normalize(sunDir.xz) * 0.24;
        float cosS = dot(rd, sunDir);
        float azWarm = pow(saturate(cosS * 0.5 + 0.5), 1.8);
        float forwardMie = pow(saturate(cosS), 6.0);

        float3 horSky = cs_sky(normalize(float3(rd.x, 0.015, rd.z)), sunDir, time);
        float3 deepTrough = lerp(float3(0.055, 0.068, 0.165), float3(0.145, 0.105, 0.205), azWarm);
        float3 midBillow = lerp(float3(0.240, 0.235, 0.395), float3(0.640, 0.375, 0.365), azWarm);
        float3 sunlitCrest = lerp(float3(0.740, 0.620, 0.740), float3(1.720, 0.980, 0.600), azWarm);

        // 3 stacked parallax cumulus layers with sculpted sunlit tops and cool violet valleys.
        float3 deckCol = deepTrough;
        float2 wind = float2(time * 0.032, time * 0.014);

        for (int i = 0; i < 3; i++)
        {
            float fi = (float)i;
            float alt = 2.8 - fi * 0.68;
            float2 p = rd.xz * (alt / negY) * (0.20 + fi * 0.055) + wind * (0.7 + fi * 0.28) + float2(fi * 4.3, fi * 2.7);
            float baseN = fbm2(p);
            float detail = fbm3_fast(p * 2.35 + float2(baseN * 0.65, -baseN * 0.55));
            float hVal = baseN * 0.65 + detail * 0.35;

            float hSun = fbm3_fast(p + sunStep) * 0.65 + fbm3_fast((p + sunStep) * 2.35) * 0.35;
            float lit = saturate((hVal - hSun) * 5.4 + 0.38);
            float puff = smoothstep(0.32 + fi * 0.06, 0.72, hVal);

            float3 layerCol = lerp(deepTrough, midBillow, smoothstep(0.22, 0.68, hVal));
            layerCol = lerp(layerCol, sunlitCrest, saturate(lit * smoothstep(0.36, 0.76, hVal) * (0.68 + 0.62 * azWarm)));
            layerCol += float3(1.50, 0.90, 0.52) * forwardMie * puff * 0.32;

            float layerAlpha = (i == 0) ? 1.0 : (puff * (0.64 + fi * 0.14));
            deckCol = lerp(deckCol, layerCol, layerAlpha);
        }

        // Seamless atmospheric horizon mist blending only the distant cloud deck into the twilight sky.
        float horFade = exp(-negY * 22.0);
        deckCol = lerp(deckCol, horSky * 0.95, saturate(horFade * 0.90));

        float seaMask = smoothstep(0.02, -0.018, rd.y);
        col = lerp(skyCol, deckCol, seaMask);
    }

    return finish_hdr(col, px);
}

// ===========================================================================
// Theme 10: ZEN GARDEN - Japanese karesansui raked gravel, pagoda & sakura
// ===========================================================================

float zg_pagoda_mask(float az, float el)
{
    // Refined 5-tiered Japanese pagoda silhouette perched on the right hill (az ~ +0.62).
    float dx = wrap_angle(az - 0.62);
    if (abs(dx) > 0.085 || el < 0.035 || el > 0.215)
        return 0.0;

    float baseY = 0.052;
    float m = 0.0;
    for (int t = 0; t < 5; t++)
    {
        float ft = (float)t;
        float y0 = baseY + ft * 0.023;
        float bodyW = lerp(0.026, 0.015, ft / 4.0);
        float eaveW = lerp(0.044, 0.024, ft / 4.0);
        // Core wall of this tier.
        float inWall = step(abs(dx), bodyW) * step(y0, el) * step(el, y0 + 0.018);
        // Gently upturned curved eaves.
        float curveLift = pow(saturate(abs(dx) / max(eaveW, 0.001)), 2.2) * 0.0055;
        float roofTop = y0 + 0.019 + (1.0 - abs(dx) / max(eaveW, 0.001)) * 0.007 + curveLift;
        float roofBot = y0 + 0.015 + curveLift * 0.7;
        float inRoof = step(abs(dx), eaveW) * step(roofBot, el) * step(el, roofTop);
        m = max(m, max(inWall, inRoof));
    }
    // Tall slender sorin spire at the apex.
    float spire = step(abs(dx), 0.0022) * step(baseY + 0.115, el) * step(el, baseY + 0.155);
    return max(m, spire);
}

float zg_bamboo_and_sakura(float az, float el, float time, out float blossomMask, out float blossomShade)
{
    blossomMask = 0.0;
    blossomShade = 0.5;
    float wood = 0.0;

    // Lush bamboo grove framing the far left and far right periphery with layered leaf crowns.
    float sideGate = smoothstep(0.75, 1.18, abs(wrap_angle(az)));
    if (sideGate > 0.01 && el > -0.02 && el < 0.46)
    {
        float u = frac(az / TAU + 0.5) * 84.0;
        float id = floor(u);
        float fx = frac(u) - 0.5;
        float rExist = hash11(id * 4.71 + 2.3);
        if (rExist > 0.46)
        {
            float stalkH = 0.18 + hash11(id * 9.13 + 1.1) * 0.24;
            float sway = sin(time * 0.55 + id * 1.7) * 0.10 * saturate(el / max(stalkH, 0.05));
            float lean = (hash11(id * 3.31 + 5.7) - 0.5) * 0.26 * el * 5.0;
            float stalkD = abs(fx - sway - lean);
            float stalkW = lerp(0.068, 0.032, saturate(el / max(stalkH, 0.05)));
            float stalk = smoothstep(stalkW + 0.02, stalkW - 0.01, stalkD) * smoothstep(stalkH + 0.01, stalkH - 0.01, el);
            wood = max(wood, stalk * sideGate);

            // Rich feathery bamboo leaf clusters arching off upper culm nodes.
            if (el > 0.06 && el < stalkH + 0.06)
            {
                float leafN = fbm3_fast(float2((u - sway) * 1.6, el * 22.0 + id * 3.1));
                float crownEnv = smoothstep(0.06, 0.14, el) * smoothstep(stalkH + 0.05, stalkH * 0.55, el);
                float leaf = smoothstep(0.42, 0.68, leafN * (1.25 - stalkD * 1.4)) * crownEnv;
                wood = max(wood, leaf * sideGate * 0.92);
            }
        }
    }

    // Gnarled sakura (cherry blossom) tree rising from behind the left courtyard wall.
    float sDx = wrap_angle(az + 1.02);
    if (abs(sDx) < 0.72 && el > 0.01 && el < 0.56)
    {
        // Curved trunk rising smoothly from wall level (el = 0.01) into the overhanging bough.
        float trunkX = -0.34 + smoothstep(0.01, 0.28, el) * 0.14 + sin(el * 18.0) * 0.012;
        float trunkW = lerp(0.024, 0.011, saturate(el / 0.28));
        float trunk = smoothstep(trunkW + 0.005, trunkW - 0.003, abs(sDx - trunkX)) * smoothstep(0.28, 0.24, el);
        wood = max(wood, trunk * 0.96);

        float archY = 0.25 + 0.08 * sin((sDx + 0.20) * 3.0 + 0.5) - (sDx + 0.20) * 0.08;
        float subArchY = archY - 0.055 + 0.025 * cos((sDx + 0.12) * 6.0);
        float b1 = smoothstep(0.010, 0.004, abs(el - archY + sin(sDx * 14.0) * 0.006))
            * smoothstep(-0.36, -0.22, sDx) * smoothstep(0.46, 0.12, sDx);
        float b2 = smoothstep(0.008, 0.003, abs(el - subArchY + cos(sDx * 16.0) * 0.005))
            * smoothstep(-0.32, -0.18, sDx) * smoothstep(0.32, 0.06, sDx);
        wood = max(wood, max(b1, b2) * 0.94);

        float2 bUv = float2((sDx + 0.04) * 6.4 + sin(time * 0.35) * 0.05, (el - archY) * 10.0);
        float canopy = exp(-(bUv.x * bUv.x * 0.14 + bUv.y * bUv.y * 0.62));
        float clus = fbm2(bUv * 2.4 + float2(3.4, 7.1));
        float fine = fbm3_fast(bUv * 6.2 - float2(1.9, 4.2));
        float density = (clus * 0.72 + fine * 0.36) * canopy * 1.55;
        blossomMask = smoothstep(0.36, 0.62, density);
        blossomShade = saturate(0.28 + 0.72 * smoothstep(-0.10, 0.10, el - archY) * (0.55 + 0.45 * fine));
    }

    return wood;
}

float zg_stone_lantern(float az, float el, float centerAz, out float glow)
{
    glow = 0.0;
    float dx = wrap_angle(az - centerAz);
    if (abs(dx) > 0.18 || el < -0.01 || el > 0.16)
        return 0.0;

    // Warm paper-screen fire-box glow inside the ishidoro stone lantern.
    float2 fPos = float2(dx, el - 0.050);
    float fDist = length(fPos * float2(1.0, 1.4));
    glow = exp(-fDist * fDist * 4600.0) * 1.4 + exp(-fDist * fDist * 180.0) * 0.22;

    // Pedestal, fire-box pillars, and broad curved stone cap.
    float post = step(abs(dx), 0.0075) * step(0.0, el) * step(el, 0.044);
    float base = step(abs(dx), 0.018) * step(0.0, el) * step(el, 0.012);
    float tray = step(abs(dx), 0.016) * step(0.039, el) * step(el, 0.045);
    float capTop = 0.064 + max(0.0, 0.011 - abs(dx) * 0.42);
    float cap = step(abs(dx), 0.025) * step(0.057, el) * step(el, capTop);
    float finial = step(abs(dx), 0.0045) * step(0.072, el) * step(el, 0.080);
    return max(max(post, base), max(tray, max(cap, finial)));
}

float3 zg_sakura_petals(float3 rd, float time)
{
    float az = atan2(rd.x, -rd.z);
    float horiz = length(rd.xz);
    float cylY = rd.y / max(horiz, 0.25);
    float fade = smoothstep(0.25, 0.58, horiz) * smoothstep(-0.45, 0.05, rd.y);
    if (fade < 0.01)
        return float3(0.0, 0.0, 0.0);

    float acc = 0.0;
    for (int l = 0; l < 2; l++)
    {
        float fl = (float)l;
        float cols = (l == 0) ? 44.0 : 26.0;
        float rows = (l == 0) ? 20.0 : 12.0;
        float u = frac((az - time * (0.022 + fl * 0.014)) / TAU + 0.5) * cols;
        float v = cylY * rows + time * (0.28 + fl * 0.16);
        float2 id = float2(floor(u), floor(v));
        float2 f = frac(float2(u, v)) - 0.5;

        float h0 = hash12(id + float2(fl * 13.7, 5.1));
        if (h0 > 0.86)
        {
            float2 h2 = hash22(id * 1.7 + float2(fl * 7.3, 2.9));
            float2 off = (h2 - 0.5) * 0.48 + float2(sin(time * 0.9 + h0 * TAU) * 0.12, cos(time * 0.7 + h2.x * TAU) * 0.08);
            float2 q = f - off;
            float ang = time * (0.8 + h2.y * 0.9) + h0 * TAU;
            float ca = cos(ang), sa = sin(ang);
            float2 rq = float2(q.x * ca - q.y * sa, q.x * sa + q.y * ca);
            float petalD = length(rq * float2(1.0, 2.0));
            acc += smoothstep(0.072, 0.028, petalD) * (0.45 + 0.40 * fl);
        }
    }
    return float3(0.95, 0.54, 0.68) * acc * fade * 0.42;
}

float zg_gravel_height(float2 gp)
{
    // Classic karesansui raked sand: calm flowing parallel waves + concentric ripples around 3 stones.
    float parallel = sin(gp.y * 10.5 + sin(gp.x * 0.48) * 1.35);

    float2 s1 = float2(-2.35, -3.55);
    float2 s2 = float2(2.70, -4.15);
    float2 s3 = float2(-1.60, 2.80);

    float d1 = length(gp - s1);
    float d2 = length(gp - s2);
    float d3 = length(gp - s3);

    float ring1 = sin(d1 * 12.0);
    float ring2 = sin(d2 * 12.0);
    float ring3 = sin(d3 * 12.0);

    float w1 = smoothstep(2.25, 1.05, d1);
    float w2 = smoothstep(2.40, 1.15, d2);
    float w3 = smoothstep(1.95, 0.95, d3);

    float h = parallel;
    h = lerp(h, ring1, w1);
    h = lerp(h, ring2, w2);
    h = lerp(h, ring3, w3);
    return h;
}

float4 zen_garden(float3 rd, float time, float2 px)
{
    float el = asin(clamp(rd.y, -1.0, 1.0));
    float az = atan2(rd.x, -rd.z);
    float3 moonDir = normalize(float3(-0.44, 0.35, -0.827));

    float3 col;
    if (rd.y >= 0.0)
    {
        float y = max(rd.y, 0.0);
        // Tranquil Kyoto evening twilight sky: misty slate-indigo to warm pale dusk horizon.
        float3 zenith = float3(0.016, 0.026, 0.056);
        float3 midSky = float3(0.072, 0.088, 0.140);
        float3 lowMist = float3(0.260, 0.215, 0.235);
        float3 warmEdge = float3(0.420, 0.275, 0.245);

        col = lerp(midSky, zenith, smoothstep(0.12, 0.72, y));
        float band = exp(-y * 6.8);
        float moonAz = 0.5 + 0.5 * cos(az + 0.50);
        col = lerp(col, lerp(lowMist, warmEdge, moonAz * 0.65), band * 0.82);

        // Pale luminous moon veiled softly by drifting evening mist.
        float moonAng = acos(clamp(dot(rd, moonDir), -1.0, 1.0));
        col += float3(0.30, 0.34, 0.42) * exp(-moonAng * moonAng * 120.0) * 0.36;
        col += float3(0.14, 0.17, 0.24) * exp(-moonAng * moonAng * 16.0) * 0.22;
        float moonDisk = smoothstep(0.044, 0.040, moonAng);
        if (moonDisk > 0.001)
        {
            float3 mU = normalize(cross(moonDir, float3(0.0, 1.0, 0.0)));
            float3 mV = cross(mU, moonDir);
            float2 ml = float2(dot(rd, mU), dot(rd, mV)) / 0.042;
            float mTex = 0.86 + 0.18 * fbm3_fast(ml * 3.2 + float2(1.4, 3.8));
            col = lerp(col, float3(1.18, 1.16, 1.08) * mTex, moonDisk);
        }

        // Soft drifting evening mist clouds.
        if (rd.y > 0.02)
        {
            float2 cp = rd.xz / (rd.y + 0.22) * 0.52 + float2(time * 0.006, -time * 0.002);
            float cn = fbm3_fast(cp * float2(0.8, 1.6));
            float cm = smoothstep(0.45, 0.80, cn) * smoothstep(0.02, 0.18, rd.y) * smoothstep(0.80, 0.20, rd.y);
            float3 mistCol = lerp(float3(0.11, 0.12, 0.18), float3(0.36, 0.32, 0.36), exp(-moonAng * 2.2));
            col = lerp(col, mistCol, cm * 0.40);
        }

        // Distant layered Kyoto hills in misty ink-wash depth.
        float2 ring = normalize(rd.xz + float2(1e-5, 0.0));
        float hFar = 0.055 + fbm2(ring * 2.2 + float2(5.2, 8.7)) * 0.105;
        float mFar = smoothstep(hFar + 0.003, hFar - 0.003, el);
        if (mFar > 0.001)
        {
            float mist = exp(-max(el, 0.0) * 20.0);
            float3 farCol = lerp(float3(0.036, 0.045, 0.068), float3(0.16, 0.15, 0.18), mist * 0.58);
            col = lerp(col, farCol, mFar);
        }

        // 5-tiered Japanese pagoda silhouette on the distant wooded ridge.
        float pagoda = zg_pagoda_mask(az, el);
        if (pagoda > 0.001)
        {
            float3 pagCol = float3(0.016, 0.020, 0.032);
            // Warm glowing paper window inside the top pagoda chamber.
            float winD = length(float2(wrap_angle(az - 0.62), el - 0.132) * float2(1.0, 1.5));
            pagCol += float3(1.45, 0.82, 0.28) * exp(-winD * winD * 42000.0) * 0.95;
            col = lerp(col, pagCol, pagoda);
        }

        // Mid wooded garden hill & dark low bamboo/timber perimeter wall (takegaki).
        float hMid = 0.032 + fbm3_fast(ring * 4.5 + float2(12.3, 4.1)) * 0.052;
        float mMid = smoothstep(hMid + 0.0025, hMid - 0.0025, el);
        if (mMid > 0.001)
        {
            float mist = exp(-max(el, 0.0) * 32.0);
            float3 midCol = lerp(float3(0.014, 0.022, 0.028), float3(0.068, 0.072, 0.082), mist * 0.45);
            col = lerp(col, midCol, mMid);
        }

        // Low courtyard wall with subtle tiled coping edge.
        float wallH = 0.024;
        float wallMask = smoothstep(wallH + 0.0015, wallH - 0.0015, el);
        if (wallMask > 0.001)
        {
            float slat = 0.86 + 0.14 * sin(az * 240.0);
            float cap = smoothstep(0.021, 0.024, el);
            float3 wallCol = lerp(float3(0.032, 0.030, 0.028) * slat, float3(0.016, 0.018, 0.022), cap);
            col = lerp(col, wallCol, wallMask);
        }

        // Bamboo grove & overhanging cherry blossom (sakura) branches.
        float blossom = 0.0;
        float bShade = 0.5;
        float wood = zg_bamboo_and_sakura(az, el, time, blossom, bShade);
        if (wood > 0.001)
            col = lerp(col, float3(0.011, 0.016, 0.017), wood);
        if (blossom > 0.001)
        {
            float3 sakuraDark = float3(0.11, 0.065, 0.095);
            float3 sakuraLit = float3(0.42, 0.24, 0.32);
            float3 sakuraCol = lerp(sakuraDark, sakuraLit, bShade * (0.55 + 0.45 * exp(-moonAng * 1.5)));
            col = lerp(col, sakuraCol, blossom * 0.88);
        }

        // Warm stone garden lanterns (ishidoro) along the courtyard edge.
        float g1 = 0.0, g2 = 0.0;
        float l1 = zg_stone_lantern(az, el, -0.44, g1);
        float l2 = zg_stone_lantern(az, el, 0.46, g2);
        float flicker = 0.94 + 0.06 * sin(time * 3.4);
        col += float3(1.55, 0.84, 0.30) * (g1 + g2) * flicker;
        col = lerp(col, float3(0.022, 0.024, 0.026), max(l1, l2));
    }
    else
    {
        // Karesansui (raked white Zen gravel garden) receding in smooth anti-aliased perspective.
        float dist = 1.85 / max(-rd.y, 0.008);
        float2 gp = rd.xz * dist;
        // Distance-damped groove relief prevents moire aliasing on far parallel lines.
        float grooveFade = 1.0 / (1.0 + dist * dist * 0.042);

        float eps = 0.025;
        float hC = zg_gravel_height(gp);
        float hX = zg_gravel_height(gp + float2(eps, 0.0));
        float hZ = zg_gravel_height(gp + float2(0.0, eps));
        float slopeAmt = 0.115 * grooveFade;
        float3 N = normalize(float3((hC - hX) * slopeAmt / eps, 1.0, (hC - hZ) * slopeAmt / eps));

        float grain = 0.92 + 0.16 * vnoise2(gp * 20.0) * grooveFade;
        float3 gravelAlbedo = float3(0.24, 0.245, 0.235) * grain;

        // Soft dusk moonlight + sky ambient across the sculpted raked ridges.
        float ndl = saturate(dot(N, moonDir));
        float3 light = float3(0.18, 0.20, 0.25) + float3(0.46, 0.47, 0.52) * ndl;

        // Warm amber bounce light spilling onto the gravel from the two perimeter stone lanterns.
        float2 lan1 = float2(-3.1, -6.4);
        float2 lan2 = float2(3.3, -6.4);
        float lBounce = exp(-dot(gp - lan1, gp - lan1) * 0.085) + exp(-dot(gp - lan2, gp - lan2) * 0.085);
        light += float3(0.62, 0.32, 0.10) * lBounce * (0.94 + 0.06 * sin(time * 3.4));

        // Soft grounded shadow cast onto the sand right around each boulder.
        float2 stones[3] = { float2(-2.35, -3.55), float2(2.70, -4.15), float2(-1.60, 2.80) };
        float radii[3] = { 0.56, 0.66, 0.48 };
        float rockHeights[3] = { 0.44, 0.56, 0.36 };
        float sandAO = 1.0;
        for (int s0 = 0; s0 < 3; s0++)
        {
            float2 dSh = gp - (stones[s0] - moonDir.xz * 0.26);
            sandAO *= lerp(0.42, 1.0, smoothstep(radii[s0] * 0.85, radii[s0] * 1.48, length(dSh)));
        }
        col = gravelAlbedo * light * sandAO;

        // Soft emerald moss collar encircling each stone base on the gravel.
        for (int s1 = 0; s1 < 3; s1++)
        {
            float2 rel = gp - stones[s1];
            float ang = atan2(rel.y, rel.x);
            float rad = radii[s1] * (0.86 + 0.22 * vnoise2(float2(cos(ang) * 2.1 + (float)s1 * 5.0, sin(ang) * 2.1)));
            float d = length(rel) / rad;
            float mossRing = smoothstep(1.28, 0.92, d);
            if (mossRing > 0.001)
            {
                float3 mossCol = float3(0.036, 0.072, 0.038) * (0.72 + 0.50 * vnoise2(gp * 9.0));
                col = lerp(col, mossCol, mossRing * 0.88);
            }
        }

        // True 3D ray-ellipsoid intersection for sculptural mossy Zen boulders (iwakura) rising above the gravel!
        float3 camPos = float3(0.0, 1.85, 0.0);
        float bestT = 1e9;
        for (int s = 0; s < 3; s++)
        {
            float3 rockC = float3(stones[s].x, rockHeights[s] * 0.38, stones[s].y);
            float3 rockR = float3(radii[s], rockHeights[s], radii[s] * 0.86);
            float3 oc = (camPos - rockC) / rockR;
            float3 dirS = rd / rockR;
            float a = dot(dirS, dirS);
            float b = dot(oc, dirS);
            float c = dot(oc, oc) - 1.0;
            float disc = b * b - a * c;
            if (disc > 0.0)
            {
                float tHit = (-b - sqrt(disc)) / a;
                if (tHit > 0.0 && tHit < bestT)
                {
                    float3 hitW = camPos + rd * tHit;
                    if (hitW.y >= -0.02)
                    {
                        bestT = tHit;
                        float3 localP = (hitW - rockC) / rockR;
                        float crag = fbm3_fast(hitW.xz * 4.2 + float2((float)s * 4.1, hitW.y * 5.0));
                        float3 rN = normalize(localP / rockR + float3(crag - 0.5, 0.15, (crag - 0.5) * 0.8) * 0.45);
                        float rLit = saturate(dot(rN, moonDir));
                        float rSky = saturate(rN.y * 0.5 + 0.5);
                        float3 rockBase = float3(0.068, 0.072, 0.078) * (0.76 + 0.48 * crag);
                        float3 rockCol = rockBase * (float3(0.18, 0.20, 0.26) * rSky + float3(0.85, 0.86, 0.92) * rLit);
                        // Soft emerald moss clinging to the boulder shoulders and base.
                        float mossM = smoothstep(0.46, 0.74, fbm3_fast(hitW.xz * 5.2 + float2(2.3, (float)s)))
                            * smoothstep(-0.10, 0.65, rN.y);
                        float3 mossCol = float3(0.036, 0.076, 0.038) * (0.28 + 0.72 * rLit);
                        rockCol = lerp(rockCol, mossCol, mossM * 0.62);
                        // Rim moonlight highlight along the boulder crest.
                        float rim = pow(1.0 - saturate(dot(rN, -rd)), 3.0) * smoothstep(-0.1, 0.6, rLit);
                        rockCol += float3(0.18, 0.20, 0.26) * rim * 0.45;
                        col = rockCol;
                    }
                }
            }
        }

        // Subtle dark timber engawa (veranda) edge right under the viewer for grounding.
        float veranda = smoothstep(1.35, 0.95, length(gp));
        if (veranda > 0.001 && bestT > 1e8)
        {
            float plank = 0.85 + 0.15 * sin(gp.y * 26.0);
            float3 woodCol = float3(0.026, 0.019, 0.014) * plank;
            col = lerp(col, woodCol, veranda);
        }

        // Soft courtyard mist fading into the perimeter wall at the horizon.
        float horFade = exp(-abs(rd.y) * 26.0);
        col = lerp(col, float3(0.036, 0.038, 0.044), horFade * 0.82);
    }

    // Gentle drifting sakura petals floating across the garden breeze.
    col += zg_sakura_petals(rd, time);
    return finish_hdr(col, px);
}

// ===========================================================================
// Per-theme entry points (minimal register footprint per active theme)
// ===========================================================================

float4 ps_sky_space(PsIn input) : SV_Target
{
    return deep_space(normalize(input.dir), params.y, input.pos.xy);
}

float4 ps_sky_deep_sea(PsIn input) : SV_Target
{
    return deep_sea(normalize(input.dir), params.y, input.pos.xy);
}

float4 ps_sky_lanterns(PsIn input) : SV_Target
{
    return sky_lanterns(normalize(input.dir), params.y, input.pos.xy);
}

float4 ps_sky_cloud_sea(PsIn input) : SV_Target
{
    return cloud_sea(normalize(input.dir), params.y, input.pos.xy);
}

float4 ps_sky_zen_garden(PsIn input) : SV_Target
{
    return zen_garden(normalize(input.dir), params.y, input.pos.xy);
}
"#;
