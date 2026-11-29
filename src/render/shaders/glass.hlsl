// SuiDock liquid glass.
// One full-window triangle; every glass capsule is a rounded-superellipse SDF, merged with a
// smooth minimum so neighbouring capsules melt together. The surface is a convex bezel:
// flat in the middle (no distortion) and curving down at the edge, where light is bent by
// Snell's law. Dispersion splits R/G/B with slightly different indices, frost comes from the
// backdrop mip chain, Fresnel mixes in a reflection, and a faint even rim outlines it.
// Output is premultiplied alpha for DirectComposition.

#define MAX_SHAPES 32

cbuffer Params : register(b0)
{
    float2 view_size;
    float2 tex_origin;   // where the window's (0,0) sits inside the backdrop texture, px
    float2 tex_size;     // backdrop texture size, px
    float  ior;
    float  thickness;    // glass height, px
    float  bezel;        // width of the curved edge, px
    float  dispersion;   // index spread between R and B
    float  frost;        // backdrop mip level
    float  rim;          // specular/rim strength
    float4 tint;         // rgb, a = mix amount (1 = solid)
    float2 light;        // screen-space direction towards the light
    float  saturation;
    float  smooth_k;     // smooth-min radius, px
    float  shadow;       // shadow opacity
    float  count;
    float  solid;        // 1 = no backdrop sampling
    float  shadow_reach; // how far past the glass the shadow fades out, px
    // Texture-coordinate box (min u, min v, max u, max v) that holds real picture. A live
    // capture has nothing beyond the screen edge, so samples are kept inside it.
    float4 valid;
    float  reflection;   // Fresnel reflection strength
    float  grain;        // frosted micro-noise amplitude
    float  prism;        // 1 = more colour fringing on a capsule as it swells
    float  _pad;
    float4 press;        // a dip in the glass: centre x, y and radius (px), strength
    float4 tint2;        // secondary gradient rgb, a = 1 when gradient active
    float4 tint3;        // 3rd gradient stop rgb, a = 1 when active
    float4 tint4;        // 4th gradient stop rgb, a = 1 when active
    float2 grad_dir;     // gradient direction unit vector
    float  grad_time;    // animated gradient phase
    float  grad_anim;    // > 0.5 when animated wave flow is enabled
    float2 grad_scale;   // horizontal/vertical gradient tightness multiplier
    float2 _pad3;
    float4 shapes[MAX_SHAPES];  // x, y, w, h (px)
    float4 shape_p[MAX_SHAPES]; // radius, lift, shoulder radius, edge (1 bottom, -1 top)
};

Texture2D    backdrop : register(t0);
SamplerState smp      : register(s0);

struct VSOut { float4 pos : SV_Position; };

// Six vertices per capsule: a quad around its rectangle grown by the shadow and merge
// reach, so only pixels near glass are shaded (matters on the CPU renderer).
VSOut vs_main(uint id : SV_VertexID)
{
    VSOut o;
    uint shape = id / 6;
    uint corner = id % 6;
    float2 c = float2(corner == 1 || corner == 2 || corner == 4 ? 1 : 0, corner == 2 || corner == 4 || corner == 5 ? 1 : 0);
    float grow = 22 + shadow_reach + shape_p[shape].z + smooth_k;
    float4 r = shapes[shape];
    float2 p = r.xy - grow + c * (r.zw + 2 * grow);
    float2 ndc = p / view_size * float2(2, -2) + float2(-1, 1);
    o.pos = float4(ndc, 0, 1);
    return o;
}

float sd_squircle(float2 p, float4 rect, float r)
{
    float2 c = rect.xy + rect.zw * 0.5;
    r = min(r, min(rect.z, rect.w) * 0.5);
    float2 q = abs(p - c) - (rect.zw * 0.5 - r);
    float2 m = max(q, 0);
    float2 m2 = m * m;
    return sqrt(sqrt(m2.x * m2.x + m2.y * m2.y)) + min(max(q.x, q.y), 0) - r;
}

// The two concave shoulders joining a docked shape's sides to the screen edge: on each side a
// square of side f with a quarter circle cut out, overlapping the shape by f to hide the seam.
float sd_shoulders(float2 p, float4 rect, float f, float edge)
{
    float out_x = abs(p.x - (rect.x + rect.z * 0.5)) - rect.z * 0.5;
    float in_y = edge > 0 ? view_size.y - p.y : p.y;
    float box = max(abs(out_x) - f, in_y - f);
    float hole = f - length(float2(out_x, in_y) - f);
    return max(box, hole);
}

float smin(float a, float b, float k)
{
    float h = max(k - abs(a - b), 0) / k;
    return min(a, b) - h * h * k * 0.25;
}

// 1 for a shape at least as thick as the bezel on screen, less for a thinner one such as a
// minimal dock's line. Attached shapes run off screen, so only the visible height counts.
float body_of(float4 rect)
{
    float visible = min(rect.y + rect.w, view_size.y) - max(rect.y, 0);
    return saturate(min(visible, rect.z) / max(bezel, 1));
}

// Distance to the merged glass, and the lift and body of the nearest capsule.
float scene(float2 p, out float lift, out float body)
{
    float d = 1e5;
    float best = 1e5;
    lift = 1;
    body = 1;
    int n = (int)count;
    [loop] for (int i = 0; i < n; i++)
    {
        float di = sd_squircle(p, shapes[i], shape_p[i].x);
        if (shape_p[i].z > 0) di = min(di, sd_shoulders(p, shapes[i], shape_p[i].z, shape_p[i].w));
        if (di < best) { best = di; lift = shape_p[i].y; body = body_of(shapes[i]); }
        d = smin(d, di, smooth_k);
    }
    return d;
}

float3 sample_bd(float2 p, float2 off, float lod)
{
    float2 uv = clamp((p + tex_origin + off) / tex_size, valid.xy, valid.zw);
    return backdrop.SampleLevel(smp, uv, lod).rgb;
}

float4 ps_main(VSOut i) : SV_Target
{
    float2 p = i.pos.xy;
    float lift, body;
    float d = scene(p, lift, body);
    float2 g = float2(ddx(d), ddy(d));
    float gl = length(g);
    g = gl > 1e-4 ? g / gl : float2(0, -1);

    float a = saturate(0.5 - d);
    // Soft drop shadow below the glass; not needed where the glass is fully opaque.
    float sh = 0;
    if (a < 1 && shadow > 0)
    {
        float ldummy, shadow_body;
        // Dropped by 3 parts in 19 of its reach, and gone where the reach ends.
        float part = shadow_reach / 19;
        float ds = scene(p - float2(0, 3 * part), ldummy, shadow_body);
        // Lines cast none: their window region leaves no room for it.
        float cast = saturate(shadow_body * 2 - 1);
        sh = shadow * cast * (1 - smoothstep(-4 * part, 16 * part, ds));
    }
    if (a <= 0)
        return float4(0, 0, 0, sh);

    // Bezel height profile: convex squircle h = (1 - (1 - t)^4)^(1/4).
    // A thin shape gets a bezel and height to match, so it bends light no further than it is
    // thick, and a denser tint and brighter rim so it can still be seen and found.
    float curve = max(bezel * body, 1);
    float tint_mix = lerp(max(tint.a, 0.5), tint.a, body);
    float rim_gain = lerp(max(rim, 0.9), rim, body);
    float t = saturate(-d / curve);

    // A dip magnifies what is behind it and shades its slope; it fades out at its radius.
    float2 dip = float2(0, 0);
    float dip_shade = 0;
    if (press.w != 0)
    {
        float2 q = p - press.xy;
        float f = saturate(1 - dot(q, q) / max(press.z * press.z, 1));
        dip = -q * press.w * f * f;
        dip_shade = press.w * f * f * 0.3;
    }
    float2 uv = (p / max(view_size, 1) - 0.5) * grad_scale;
    float gt;
    float w1 = 0.0;
    if (grad_anim > 0.5)
    {
        float ph = grad_time;
        w1 = sin(uv.x * 4.2 + ph * 0.9 + cos(uv.y * 3.1 - ph * 0.6));
        float w2 = cos(uv.y * 5.0 - ph * 0.75 + sin(uv.x * 3.7 + ph * 0.85));
        float2 warped = uv + float2(w1, w2) * 0.18;
        gt = saturate(dot(warped, grad_dir) + 0.5 + 0.14 * sin(ph * 0.6 + w1 - w2));
    }
    else
    {
        gt = saturate(dot(uv, grad_dir) + 0.5);
    }
    float3 tint_rgb = tint.rgb;
    if (tint4.a > 0.5)
    {
        float s = gt * 3.0;
        tint_rgb = s < 1.0 ? lerp(tint.rgb, tint2.rgb, smoothstep(0.0, 1.0, s))
                 : s < 2.0 ? lerp(tint2.rgb, tint3.rgb, smoothstep(0.0, 1.0, s - 1.0))
                           : lerp(tint3.rgb, tint4.rgb, smoothstep(0.0, 1.0, s - 2.0));
    }
    else if (tint3.a > 0.5)
    {
        float s = gt * 2.0;
        tint_rgb = s < 1.0 ? lerp(tint.rgb, tint2.rgb, smoothstep(0.0, 1.0, s))
                           : lerp(tint2.rgb, tint3.rgb, smoothstep(0.0, 1.0, s - 1.0));
    }
    else if (tint2.a > 0.5)
    {
        tint_rgb = lerp(tint.rgb, tint2.rgb, gt);
    }
    else if (grad_anim > 0.5)
    {
        float wave = 0.5 + 0.5 * sin(grad_time + w1);
        tint_rgb = saturate(tint.rgb * (0.90 + 0.18 * wave));
    }

    float3 col;
    if (solid > 0.5)
    {
        col = tint_rgb * (1 - dip_shade);
    }
    else if (t >= 1)
    {
        // Flat centre: the normal is straight up, so no refraction and Fresnel is just F0.
        col = sample_bd(p, dip, frost);
        float lum = dot(col, float3(0.2126, 0.7152, 0.0722));
        col = lerp(lum.xxx, col, saturation);
        col = lerp(col, tint_rgb, tint_mix) * (1 - dip_shade);
        float alpha = a + (1 - a) * sh;
        return float4(saturate(col) * a, alpha);
    }
    else
    {
        float u = 1 - t;
        float u4 = u * u * u * u;
        float h = sqrt(sqrt(max(1 - u4, 0)));
        float dh = min(u * u * u * pow(max(1 - u4, 1e-3), -0.75), 6);
        float th = thickness * lift * body;
        float slope = th * dh / curve;
        float3 n = normalize(float3(slope * g, 1));
        // How far this capsule has swollen under the pointer, 0..1.
        float spread = dispersion + prism * saturate((lift - 1) * 9) * 0.035;
        float depth = th * h + th * 0.5;
        float3 I = float3(0, 0, -1);
        float3 rg = refract(I, n, 1 / ior);
        float2 offg = rg.xy / max(-rg.z, 0.15) * depth + dip;
        if (spread > 0)
        {
            float3 rr = refract(I, n, 1 / (ior - spread));
            float3 rb = refract(I, n, 1 / (ior + spread));
            float2 offr = rr.xy / max(-rr.z, 0.15) * depth + dip;
            float2 offb = rb.xy / max(-rb.z, 0.15) * depth + dip;
            col = float3(sample_bd(p, offr, frost).r, sample_bd(p, offg, frost).g, sample_bd(p, offb, frost).b);
        }
        else
        {
            col = sample_bd(p, offg, frost);
        }

        // Fresnel reflection (Schlick).
        float f0 = (ior - 1) / (ior + 1);
        f0 *= f0;
        float fr = f0 + (1 - f0) * pow(1 - saturate(n.z), 5);
        float3 refl = sample_bd(p, -offg * 0.5, frost + 3) * 1.15 + 0.06;
        col = lerp(col, refl, saturate(fr * reflection));

        // Vibrancy: lift saturation so colour glows through, then tint.
        float lum = dot(col, float3(0.2126, 0.7152, 0.0722));
        col = lerp(lum.xxx, col, saturation);
        col = lerp(col, tint_rgb, tint_mix) * (1 - dip_shade);
    }

    if (grain > 0 && solid < 0.5)
    {
        float n_hash = frac(sin(dot(p, float2(12.9898, 78.233))) * 43758.5453);
        col += (n_hash - 0.5) * grain;
    }

    // A faint, even rim, a little shaded on the side away from the light. Nothing brightens
    // towards the light: on a thin bar that reads as a stray shine in one corner.
    float edge = saturate(1 - (-d) / 1.5);
    float facing = dot(g, light);
    float hl = edge * 0.28 * rim_gain * 0.85;
    float dark = edge * saturate(-facing) * rim * 0.22;
    float glow = (1 - t) * 0.05 * rim;
    col = (col + hl + glow) * (1 - dark);
    col = saturate(col);

    float alpha = a + (1 - a) * sh;
    return float4(col * a, alpha);
}
