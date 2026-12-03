//! Desktop, flat color, cursor dot, and room shaders.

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
Texture2D ui_tex : register(t0);
SamplerState ui_samp : register(s0);

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float4 ps_ui(PsIn input) : SV_Target
{
    return ui_tex.Sample(ui_samp, input.uv);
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
    float3 col = lerp(float3(0.16, 0.48, 1.0), float3(0.86, 0.95, 1.0), core);
    return float4(col, 1.0);
}
"#;

/// `params.x` is the theme (1 sunrise, 2 matrix, 3 cyberpunk, 4 forest).
/// `params.y` is seconds, used by the animated themes.
pub(super) const SKY_PS_SOURCE: &str = r#"
cbuffer Sharpen : register(b1)
{
    float4 params;
};

struct PsIn
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

float hash11(float n)
{
    return frac(sin(n) * 43758.5453);
}

static const float WD_PI = 3.14159265;
static const float WD_TAU = 6.28318530;

float sun_wrap(float a)
{
    return (frac(a * 0.159155 + 0.5) - 0.5) * 6.28318;
}

float sun_ridge(float az)
{
    return 0.024
        + 0.011 * sin(az * 1.6 + 0.4)
        + 0.007 * sin(az * 3.3 + 1.8)
        + 0.0035 * sin(az * 5.1 + 0.7);
}

float sun_sep(float az, float el, float sun_az, float sun_el)
{
    float daz = sun_wrap(az - sun_az) * cos(el);
    float del = el - sun_el;
    return sqrt(daz * daz + del * del);
}

float3 sun_sky(float el, float az, float sun_az)
{
    float3 deep = float3(0.1098, 0.2392, 0.4510);
    float3 pale = float3(0.4980, 0.6510, 0.7882);
    float3 peach = float3(0.9569, 0.6078, 0.4784);
    float3 gold = float3(0.9490, 0.7529, 0.5373);
    float mu = saturate(el * 0.63662);
    float high = smoothstep(0.12, 0.82, mu);
    float3 col = lerp(pale, deep, high * high);
    float w = sun_wrap(az - sun_az);
    float toward = exp(-w * w * 0.40);
    float pe = (el - 0.108) / 0.042;
    float ge = el / 0.058;
    float p = exp(-pe * pe) * lerp(0.38, 1.0, toward);
    float g = exp(-ge * ge) * lerp(0.30, 1.0, toward);
    col = lerp(col, peach, saturate(p));
    col = lerp(col, gold, saturate(g));
    return col;
}

float3 sun_bloom(float d)
{
    float b = exp(-(d / 0.020) * (d / 0.020));
    float c = exp(-(d / 0.008) * (d / 0.008));
    return float3(1.0, 0.8353, 0.5804) * (b * 0.11 + c * 0.20);
}

float4 sun_disk(float d)
{
    float rad = d / 0.0095;
    float mask = smoothstep(1.0, 0.78, rad);
    float core_w = pow(saturate(1.0 - rad), 0.45);
    float3 limb = float3(0.9725, 0.8078, 0.5608);
    float3 core = float3(1.0, 0.9451, 0.8235);
    return float4(lerp(limb, core, core_w), mask);
}

float3 sun_clouds(float3 col, float az, float el, float sun_az)
{
    [unroll(3)]
    for (int i = 0; i < 3; i++)
    {
        float fi = (float)i;
        float c_az = sun_az - 0.15 + (fi - 1.0) * 0.62;
        float c_el = 0.120 + fi * 0.034;
        float half_len = 0.50 - fi * 0.10;
        float thick = 0.014 - fi * 0.0025;
        float daz = sun_wrap(az - c_az);
        float wobble = sin(daz * 4.2 + fi * 1.7) * 0.008 + sin(daz * 11.0 + fi * 2.3) * 0.003;
        float across = (el - c_el - wobble) / thick;
        float along = daz / half_len;
        float grain = 0.70 + 0.30 * sin(daz * 8.0 + fi * 1.6);
        float a = saturate(exp(-across * across) * exp(-along * along) * grain) * 0.78;
        float rel = sun_wrap(az - sun_az) / 0.90;
        float lit = exp(-rel * rel);
        float belly = saturate((c_el + wobble - el) / thick * 0.45 + 0.62);
        float3 pink = float3(0.9255, 0.5608, 0.5098);
        float3 shade = float3(0.4000, 0.3216, 0.3765);
        float3 tint = lerp(shade, pink, saturate(lit * belly));
        col = lerp(col, tint, a);
    }
    return col;
}

float3 sun_land(float el, float az, float ridge)
{
    float3 hill = float3(0.1647, 0.1490, 0.1412);
    float3 ground = float3(0.0706, 0.0549, 0.0471);
    float3 warm = float3(0.1020, 0.0667, 0.0471);
    float depth = saturate(-el) / 0.25;
    float3 dirt = lerp(ground, warm, exp(-depth * depth));
    float foot = min(-0.02, ridge - 0.035);
    float h = smoothstep(foot - 0.055, foot + 0.012, el);
    return lerp(dirt, hill, h);
}

float4 sunrise(float2 uv, float time)
{
    float el = (uv.x - 0.5) * 3.14159 + time * 0.0;
    float az = uv.y * 6.28318;
    float sun_az = 0.90;
    float ridge = sun_ridge(az);
    float sun_el = sun_ridge(sun_az) + 0.0155;
    float d = sun_sep(az, el, sun_az, sun_el);
    float3 sky = sun_sky(el, az, sun_az);
    sky += sun_bloom(d);
    sky = sun_clouds(sky, az, el, sun_az);
    float4 disk = sun_disk(d);
    sky = lerp(sky, disk.rgb, disk.a);
    float above = smoothstep(ridge - 0.0014, ridge + 0.0014, el);
    float3 col = saturate(lerp(sun_land(el, az, ridge), sky, above));
    return float4(col, 1.0);
}

float mx_sd_seg(float2 p, float2 a, float2 b)
{
    float2 pa = p - a;
    float2 ba = b - a;
    float d2 = dot(ba, ba);
    float h = d2 > 0.000001 ? saturate(dot(pa, ba) / d2) : 0.0;
    return length(pa - ba * h);
}

float4 mx_seg(int g, int s)
{
    int id = g * 4 + s;
    if (id == 0) return float4(-0.20, -0.70, -0.20, 0.70);
    if (id == 1) return float4(-0.20, 0.55, 0.58, 0.55);
    if (id == 2) return float4(-0.20, 0.00, 0.46, 0.00);
    if (id == 3) return float4(-0.20, -0.55, 0.58, -0.55);
    if (id == 4) return float4(-0.52, -0.58, 0.52, -0.58);
    if (id == 5) return float4(0.52, -0.58, 0.52, 0.58);
    if (id == 6) return float4(0.52, 0.58, -0.52, 0.58);
    if (id == 7) return float4(-0.52, 0.58, -0.52, -0.58);
    if (id == 8) return float4(-0.58, -0.62, 0.18, 0.08);
    if (id == 9) return float4(0.58, -0.55, -0.12, 0.12);
    if (id == 10) return float4(-0.08, 0.12, 0.16, 0.68);
    if (id == 11) return float4(0.10, 0.06, 0.55, 0.46);
    if (id == 12) return float4(0.28, 0.70, 0.28, -0.18);
    if (id == 13) return float4(0.28, -0.18, -0.22, -0.62);
    if (id == 14) return float4(-0.22, -0.62, -0.55, -0.28);
    if (id == 15) return float4(-0.08, 0.46, 0.28, 0.70);
    if (id == 16) return float4(-0.62, 0.55, 0.62, 0.55);
    if (id == 17) return float4(-0.32, 0.55, -0.50, -0.64);
    if (id == 18) return float4(0.32, 0.55, 0.54, -0.64);
    if (id == 19) return float4(-0.16, 0.06, 0.30, -0.22);
    if (id == 20) return float4(-0.55, 0.58, 0.58, 0.58);
    if (id == 21) return float4(0.58, 0.58, -0.55, -0.58);
    if (id == 22) return float4(-0.55, -0.58, 0.58, -0.58);
    if (id == 23) return float4(0.02, 0.14, 0.48, -0.10);
    if (id == 24) return float4(-0.48, -0.68, -0.48, 0.68);
    if (id == 25) return float4(0.48, -0.68, 0.48, 0.68);
    if (id == 26) return float4(-0.48, 0.02, 0.48, 0.02);
    if (id == 27) return float4(-0.48, 0.68, 0.12, 0.68);
    if (id == 28) return float4(0.42, 0.66, -0.42, 0.06);
    if (id == 29) return float4(-0.42, 0.06, 0.52, -0.66);
    if (id == 30) return float4(-0.16, 0.34, 0.30, 0.30);
    if (id == 31) return float4(-0.02, -0.16, 0.32, 0.04);
    return float4(-0.04, -0.04, 0.04, 0.04);
}

float3 mx_curtain(float2 uv, float time, float cols, float rows, float speedLo, float speedHi, float seed, float gain, float rad)
{
    const float3 trailC = float3(0.0431372549, 0.4196078431, 0.1960784314);
    const float3 leadC = float3(0.9137254902, 1.0, 0.8941176471);

    float ay = uv.y - floor(uv.y);
    float colId = floor(ay * cols);
    float spd = lerp(speedLo, speedHi, hash11(colId + seed));
    float phase = hash11(colId + seed + 8.91);
    float scroll = uv.x * rows + (time * spd + phase) * rows;
    float seq = floor(scroll);

    float dropLen = floor(lerp(rows * 0.28, rows * 0.62, hash11(colId + seed + 4.4)));
    float gapLen = floor(lerp(2.0, max(3.0, rows * 0.05), hash11(colId + seed + 6.6)));
    float period = dropLen + gapLen;
    float m = fmod(seq, period);
    if (m < 0.0)
        m += period;

    float alive = m < dropLen ? 1.0 : 0.0;
    float trailT = saturate(m / max(dropLen, 1.0));
    float rate = trailT * trailT * 6.5;
    float tick = floor(time * rate + hash11(seq * 0.17 + colId * 0.37 + seed));
    float gsel = hash11(colId * 19.17 + seq * 7.13 + tick * 2.71 + seed);
    int glyph = (int)floor(saturate(gsel) * 7.999);

    float2 p = (float2(frac(ay * cols), frac(scroll)) - 0.5) * 2.0;
    float d = 4.0;
    [unroll]
    for (int i = 0; i < 4; ++i)
    {
        float4 e = mx_seg(glyph, i);
        d = min(d, mx_sd_seg(p, e.xy, e.zw));
    }

    float aa = min(max(fwidth(d) * 0.45, 0.0015), rad * 0.65);
    float core = 1.0 - smoothstep(rad - aa, rad + aa, d);
    float halo = exp(-(d * d) / max(rad * rad * 8.0, 0.0008)) * (1.0 - saturate(core));
    float head = exp(-m * m * 0.85);
    float fade = pow(saturate(1.0 - trailT), 0.38);
    float3 ink = lerp(trailC, leadC, head);
    float lit = saturate(core) * alive * max(fade, head) * gain;

    float3 rgb = ink * lit;
    rgb += trailC * halo * alive * fade * 0.45 * gain;
    return rgb;
}

float4 matrix_rain(float2 uv, float time)
{
    const float3 voidC = float3(0.0, 0.0156862745, 0.0);
    float3 rgb = lerp(voidC, float3(0.0431372549, 0.4196078431, 0.1960784314), 0.07);
    rgb += mx_curtain(uv, time, 320.0, 160.0, 0.012, 0.045, 2.4, 0.55, 0.085);
    rgb += mx_curtain(uv, time, 168.0, 84.0, 0.035, 0.11, 11.7, 1.0, 0.062);
    return float4(saturate(rgb), 1.0);
}

float cp_wrap(float d)
{
    return d - 6.2831853 * floor(d * 0.15915494 + 0.5);
}

float cp_taz(float i)
{
    return i * 1.07 + (hash11(i * 3.17) - 0.5) * 0.48;
}

float cp_th(float i)
{
    return 0.05 + hash11(i * 5.91 + 1.7) * 0.15;
}

float cp_skyline(float az)
{
    float h = 0.0;
    [unroll]
    for (int i = 0; i < 6; i++)
    {
        float fi = (float)i;
        float d = cp_wrap(az - cp_taz(fi));
        float narrow = 120.0 + hash11(fi * 4.4 + 0.3) * 220.0;
        h += cp_th(fi) * exp(-d * d * narrow);
    }
    return h;
}

float cp_rad2(float az, float elev, float az0, float el0, float ys)
{
    float dx = cp_wrap(az - az0) * cos(elev);
    float dy = (elev - el0) * ys;
    return dx * dx + dy * dy;
}

float3 cp_windows(float az, float elev, float sil)
{
    float3 acc = float3(0.0, 0.0, 0.0);
    [unroll]
    for (int i = 0; i < 6; i++)
    {
        float fi = (float)i;
        float taz = cp_taz(fi);
        float th = cp_th(fi);
        [unroll]
        for (int k = 0; k < 4; k++)
        {
            float s = fi * 13.0 + (float)k * 5.0 + 1.0;
            float jaz = (hash11(s) - 0.5) * 0.028;
            float jel = 0.014 + hash11(s + 2.0) * th * 0.55;
            float dx = cp_wrap(az - (taz + jaz)) * cos(elev);
            float dy = elev - jel;
            float g = exp(-(dx * dx + dy * dy) * 14000.0);
            float pick = hash11(s + 8.0);
            float on = step(0.42, pick);
            float3 amber = float3(1.0, 0.78824, 0.54118);
            float3 hot = float3(1.0, 0.91, 0.78);
            acc += lerp(amber, hot, pick) * g * on;
        }
    }
    return acc * sil;
}

float cp_rain(float2 uv, float az, float elev, float time, float magAz, float cyanAz)
{
    float acc = 0.0;
    float c = max(cos(clamp(elev, -1.1, 1.1)), 0.3);
    [unroll]
    for (int i = 0; i < 6; i++)
    {
        float fi = (float)i;
        float saz = hash11(fi * 8.0 + 3.0) * 6.2831853;
        saz = (i == 0) ? (magAz + (hash11(4.2) - 0.5) * 0.18) : saz;
        saz = (i == 1) ? (cyanAz + (hash11(6.4) - 0.5) * 0.16) : saz;
        float dx = cp_wrap(az - saz) * c;
        float axial = exp(-dx * dx * 18000.0);
        float phase = frac(uv.x * 0.75 + time * 0.026 + hash11(fi * 2.2 + 1.1));
        float dash = saturate(1.0 - abs(phase - 0.5) * 2.4);
        acc += axial * dash * dash;
    }
    return acc;
}

float4 cyberpunk(float2 uv, float time)
{
    float3 zenith = float3(0.02745, 0.01569, 0.07843);
    float3 hazeC = float3(0.22745, 0.07059, 0.21961);
    float3 magenta = float3(1.0, 0.30980, 0.63922);
    float3 cyan = float3(0.21569, 0.88627, 1.0);
    float3 asphalt = float3(0.02745, 0.02353, 0.03922);

    float elev = (uv.x - 0.5) * 3.14159265;
    float az = uv.y * 6.2831853;
    float skyW = step(0.0, elev);

    float band = exp(-elev * elev * 58.0) * skyW;
    float3 col = lerp(zenith, hazeC, band * 0.48);

    float h = cp_skyline(az);
    float sil = skyW * saturate((h - elev) * 160.0);
    col *= (1.0 - sil);

    float magAz = cp_taz(2.0);
    float cyanAz = magAz + 0.44;
    float magEl = cp_th(2.0) + 0.035;
    float cyanEl = 0.03 + cp_th(2.0) * 0.25;

    float breatheM = 0.70 + 0.30 * sin(time * 0.42);
    float breatheC = 0.72 + 0.28 * sin(time * 0.37 + 1.5);

    float dM = cp_rad2(az, elev, magAz, magEl, 1.0);
    float dC = cp_rad2(az, elev, cyanAz, cyanEl, 1.0);
    float bloomM = (exp(-dM * 130.0) * 0.72 + exp(-dM * 28.0) * 0.14) * breatheM;
    float bloomC = (exp(-dC * 140.0) * 0.68 + exp(-dC * 30.0) * 0.12) * breatheC;
    col += (magenta * bloomM + cyan * bloomC) * skyW * (1.0 - sil * 0.92);

    col += cp_windows(az, elev, sil);

    float elR = -elev;
    float rM = cp_rad2(az, elR, magAz, magEl, 0.38);
    float rC = cp_rad2(az, elR, cyanAz, cyanEl, 0.36);
    float reflM = (exp(-rM * 22.0) * 0.6 + exp(-rM * 6.5) * 0.22) * breatheM;
    float reflC = (exp(-rC * 24.0) * 0.55 + exp(-rC * 7.0) * 0.2) * breatheC;
    float3 gnd = asphalt;
    gnd += (magenta * reflM * 0.15 + cyan * reflC * 0.13) * exp(min(elev, 0.0) * 2.3);

    col = lerp(gnd, col, skyW);

    float dCatchM = cp_wrap(az - magAz);
    float dCatchC = cp_wrap(az - cyanAz);
    float catchM = exp(-dCatchM * dCatchM * 3.6);
    float catchC = exp(-dCatchC * dCatchC * 4.2);
    float streaks = cp_rain(uv, az, elev, time, magAz, cyanAz);
    float3 rainCol = magenta * catchM * breatheM + cyan * catchC * breatheC;
    rainCol += float3(0.025, 0.03, 0.045) * (1.0 - saturate(catchM + catchC));
    col += rainCol * streaks * lerp(0.16, 0.8, skyW);

    return float4(saturate(col), 1.0);
}


float wd_azdelta(float a, float b)
{
    return frac(a - b + 0.5) - 0.5;
}

float wd_hash(float a, float b)
{
    return hash11(hash11(a) * 173.7 + b);
}

float wd_daz(float el, float uvY, float az01)
{
    return wd_azdelta(uvY, az01) * WD_TAU * max(cos(el), 0.02);
}

int wd_wrap192(int v)
{
    v %= 192;
    if (v < 0)
        v += 192;
    return v;
}

float wd_airmass(float starEl)
{
    return 1.0 / max(sin(max(starEl, 0.0)), 0.10);
}

float3 wd_tint(float colH, float splitH, float airmass)
{
    float3 tint = float3(0.93, 0.95, 1.00);
    if (colH > 0.96)
    {
        if (splitH < 0.5)
            tint = float3(0.80, 0.88, 1.00);
        else
            tint = float3(1.00, 0.58, 0.36);
    }
    else if (colH >= 0.88)
        tint = float3(1.00, 0.79, 0.55);
    else if (colH >= 0.70)
        tint = float3(1.00, 0.96, 0.88);

    float am = max(airmass - 1.0, 0.0);
    tint.r *= exp(-0.020 * am);
    tint.g *= exp(-0.050 * am);
    tint.b *= exp(-0.110 * am);
    return tint;
}

float wd_scint(float time, float phase01, float mag, float airmass)
{
    float ph = phase01 * WD_TAU;
    float s1 = sin(frac(time * 1.7) * WD_TAU + ph);
    float s2 = sin(frac(time * 2.9) * WD_TAU + ph * 1.6180339 + 0.37);
    float scint = saturate(0.5 + 0.27 * s1 + 0.23 * s2);
    float ampH = lerp(0.065, 0.30, saturate(mag / 6.4));
    float amp = lerp(0.032, ampH, saturate((airmass - 1.0) / 5.5));
    return (1.0 - amp) + amp * scint;
}

float wd_canopy(float az)
{
    float h = 0.036;
    h += (0.5 + 0.5 * sin(az * 2.0 + 0.40)) * 0.011;
    h += (0.5 + 0.5 * sin(az * 5.3 + 1.70)) * 0.008;
    h += pow(0.5 + 0.5 * sin(az * 11.0 + 0.55), 3.0) * 0.010;
    h += pow(0.5 + 0.5 * sin(az * 19.0 + 2.25), 6.0) * 0.008;
    h += pow(0.5 + 0.5 * sin(az * 37.0 + 1.15), 11.0) * 0.006;
    h += pow(0.5 + 0.5 * sin(az * 61.0 + 0.30), 18.0) * 0.005;
    return 0.5 + h;
}

float wd_mare(float2 p, float2 c, float rad)
{
    float d = length(p - c);
    return 1.0 - smoothstep(rad * 0.22, rad, d);
}

float wd_maria(float daz, float del)
{
    float2 p = float2(daz, del);
    float m = wd_mare(p, float2(0.012, 0.004), 0.020);
    m = max(m, wd_mare(p, float2(-0.011, 0.011), 0.017));
    m = max(m, wd_mare(p, float2(-0.009, -0.011), 0.015));
    m = max(m, wd_mare(p, float2(0.008, -0.014), 0.013));
    return saturate(m);
}

float3 wd_firefly(float el, float uvY, float time, float baseAz01, float phase)
{
    float wob = sin(frac(time * 0.041) * WD_TAU + phase);
    float az01 = frac(baseAz01 + time * 0.00035 + 0.005 * wob);
    float bob = 0.0048 + 0.0020 * sin(frac(time * 0.063) * WD_TAU + phase * 1.7);
    float fEl = (wd_canopy(az01 * WD_TAU) + bob - 0.5) * WD_PI;
    float daz = wd_daz(el, uvY, az01);
    float del = el - fEl;
    float d2 = daz * daz + del * del;
    float sig2 = 0.0014 * 0.0014;
    return float3(0.95, 0.78, 0.35) * exp(-d2 / (2.0 * sig2));
}

float4 forest_night(float2 uv, float time)
{
    float el = (uv.x - 0.5) * WD_PI;
    float az = uv.y * WD_TAU;
    float3 viewDir = float3(cos(el) * sin(az), sin(el), cos(el) * cos(az));

    float3 zenithCol = float3(0.010, 0.016, 0.038);
    float3 horizonCol = float3(0.028, 0.040, 0.062);
    float lift = 1.0 - smoothstep(0.0, 0.09, max(el, 0.0));
    float3 color = lerp(zenithCol, horizonCol, lift);

    float3 pole = normalize(float3(0.62, 0.34, -0.71));
    float lat = dot(viewDir, pole);
    float3 galX = normalize(cross(float3(0.0, 1.0, 0.0), pole));
    float3 galZ = cross(pole, galX);
    float along = atan2(dot(viewDir, galZ), dot(viewDir, galX));

    float s0 = sin(along * 1.00 + 0.40);
    float s1 = sin(along * 2.15 + 1.75);
    float s2 = sin(along * 0.57 + 2.55);
    float c0 = saturate(0.5 + 0.5 * s0);
    float c1 = saturate(0.5 + 0.5 * s1);
    float c2 = saturate(0.5 + 0.5 * s2);
    float clouds = saturate(c0 * 0.62 + c1 * 0.30 + c2 * 0.24);
    float dust = pow(c0, 8.0) * 0.55 + pow(c1, 12.0) * 0.36 + pow(c2, 7.0) * 0.30;
    float bright = saturate(clouds - dust * 0.70);
    float band = exp(-lat * lat * 22.0);
    float fade = smoothstep(0.56, 0.64, uv.x);
    float midplane = exp(-lat * lat * 70.0);
    float3 mwCol = lerp(float3(0.73, 0.82, 1.00), float3(0.97, 0.89, 0.76), midplane);
    mwCol = lerp(mwCol, float3(0.46, 0.30, 0.16), saturate(dust) * 0.80);
    color += mwCol * bright * band * fade * 0.11;

    float moonEl = 0.55;
    float moonAz = 0.27;
    float moonAz01 = moonAz / WD_TAU;
    float mdaz = wd_daz(el, uv.y, moonAz01);
    float mdel = el - moonEl;
    float dMoon2 = mdaz * mdaz + mdel * mdel;
    float moonD = sqrt(dMoon2);

    color += float3(0.46, 0.64, 1.00) * exp(-dMoon2 * 180.0) * 0.16;
    color += float3(0.58, 0.72, 0.96) * exp(-dMoon2 * 6.0) * 0.025;

    float3 stars = float3(0.0, 0.0, 0.0);
    int cellX = (int)floor(uv.y * 192.0);
    int cellY = (int)floor(uv.x * 96.0);

    [unroll] for (int j = -2; j <= 2; j++)
    {
        [unroll] for (int i = -2; i <= 2; i++)
        {
            int cy = cellY + j;
            int cx = wd_wrap192(cellX + i);
            if (cy >= 48 && cy < 96)
            {
                float fx = (float)cx;
                float fy = (float)cy;
                float exist = saturate(wd_hash(fx + 17.13, fy * 3.07 + 1.91));
                if (exist > 0.58)
                {
                    float pu = saturate(wd_hash(fx + 2.17, fy * 1.13 + 8.41));
                    float pv = saturate(wd_hash(fy + 6.61, fx * 0.79 + 3.29));
                    float starAz01 = (fx + pu) / 192.0;
                    float starUvX = (fy + pv) / 96.0;
                    float starEl = (starUvX - 0.5) * WD_PI;
                    if (starEl >= 0.02)
                    {
                        float magH = saturate(wd_hash(fx * 1.37 + 29.4, fy + 13.2));
                        float mag = 6.4 * pow(magH, 0.38);
                        float flux = exp(-0.921034 * mag);
                        float airmass = wd_airmass(starEl);
                        flux *= exp(-0.25 * (airmass - 1.0));
                        float phase01 = saturate(wd_hash(fx + 41.2, fy * 1.9 + 7.7));
                        flux *= wd_scint(time, phase01, mag, airmass);

                        float daz = wd_daz(el, uv.y, starAz01);
                        float del = el - starEl;
                        float d2 = daz * daz + del * del;

                        float sigma = lerp(0.0015, 0.0032, saturate((2.2 - mag) / 2.2));
                        float core = exp(-d2 / (2.0 * sigma * sigma)) * flux;
                        float halo = 0.0;
                        if (mag < 2.2)
                            halo = exp(-d2 / (2.0 * 0.012 * 0.012)) * flux * 0.07;

                        float colH = saturate(wd_hash(fx * 2.03 + 11.0, fy * 1.51 + 19.7));
                        float splitH = saturate(wd_hash(fy * 2.2 + 4.4, fx + 23.5));
                        stars += wd_tint(colH, splitH, airmass) * (core + halo);
                    }
                }
            }
        }
    }

    float moonCover = smoothstep(0.0456, 0.0442, moonD);
    float starVis = (1.0 - exp(-dMoon2 * 180.0)) * (1.0 - moonCover);
    color += stars * starVis;

    float rNorm = moonD / 0.045;
    float mu = sqrt(saturate(1.0 - rNorm * rNorm));
    float3 disk = lerp(float3(0.93, 0.91, 0.84), float3(0.98, 0.93, 0.78), mu * 0.40);
    disk *= (0.42 + 0.58 * mu);
    disk *= (1.0 - 0.28 * wd_maria(mdaz, mdel));
    color = lerp(color, disk, moonCover);

    float treeLine = wd_canopy(az);
    float trees = 1.0 - smoothstep(treeLine - 0.001, treeLine + 0.001, uv.x);
    color = lerp(color, float3(0.004, 0.011, 0.008), trees);

    float above = 1.0 - trees;
    color += wd_firefly(el, uv.y, time, 0.16, 0.40) * above;
    color += wd_firefly(el, uv.y, time, 0.47, 2.30) * above;
    color += wd_firefly(el, uv.y, time, 0.78, 4.10) * above;

    return float4(saturate(color), 1.0);
}

float4 ps_sky(PsIn input) : SV_Target
{
    float theme = params.x;
    if (theme < 1.5) return sunrise(input.uv, params.y);
    if (theme < 2.5) return matrix_rain(input.uv, params.y);
    if (theme < 3.5) return cyberpunk(input.uv, params.y);
    return forest_night(input.uv, params.y);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shader_keeps_its_entry_point() {
        assert!(VS_SOURCE.contains("vs_main"));
        assert!(PS_SOURCE.contains("ps_main"));
        assert!(FLAT_PS_SOURCE.contains("ps_flat"));
        assert!(DOT_PS_SOURCE.contains("ps_dot"));
        assert!(SKY_PS_SOURCE.contains("ps_sky"));
        assert!(SKY_PS_SOURCE.contains("matrix_rain"));
        assert!(SKY_PS_SOURCE.contains("forest_night"));
        assert!(PS_SOURCE.contains("1.0 / g"));
    }

    #[test]
    fn sky_pixel_shader_compiles() {
        super::super::gpu::compile_shader(
            SKY_PS_SOURCE,
            super::super::session::pcstr(b"ps_sky\0"),
            super::super::session::pcstr(b"ps_5_0\0"),
        )
        .expect("ps_sky");
    }
}
