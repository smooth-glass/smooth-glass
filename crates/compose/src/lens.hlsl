// What `optics.rs` in smooth-shapes works out point by point, on the graphics card. Keep the two in step: a test compares them.
cbuffer Job : register(b0) {
    float4 glass;   // On the screen, in pixels: x, y, w, h.
    float4 at;      // The part of the screen the picture shows.
    float4 hole;    // Left out of the glass, with round corners. Nothing is left out where w is 0.
    float4 sheen;   // The body of the glass: at its upper end, a third of the way down, and at its lower end.
    float4 top;
    float4 bottom;
    float2 origin;  // Where the target lies on the screen.
    float radius, hole_radius;
    float k, wide, dark;
    float fade;     // How much of what is there already it hides, 1 for all of it.
    float over;     // How far beyond its outline it goes on, for glass that somebody else cuts out.
    float3 unused_;
};
cbuffer Blurring : register(b1) {
    float2 step_uv; // From one point to the next, along the line that is blurred.
    float sigma, unused;
};
Texture2D sharp : register(t0);
Texture2D less : register(t1);
Texture2D more : register(t2);
Texture2D soft : register(t3);
SamplerState tap : register(s0);

struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V corners(uint i : SV_VertexID) {
    V o;
    o.uv = float2((i << 1) & 2, i & 2);
    o.pos = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}

// To a quarter of the size: sixteen points, four at a time.
float4 shrink(V v) : SV_Target {
    float2 d = step_uv;
    return (sharp.SampleLevel(tap, v.uv + d * float2(-1, -1), 0) + sharp.SampleLevel(tap, v.uv + d * float2(1, -1), 0)
          + sharp.SampleLevel(tap, v.uv + d * float2(-1, 1), 0) + sharp.SampleLevel(tap, v.uv + d * float2(1, 1), 0)) / 4;
}
// A window as it is, in its place. Its round corners are clear, and some windows are so altogether.
float4 lay(V v) : SV_Target {
    return sharp.Load(int3((int2)floor(v.pos.xy) + (int2)step_uv, 0));
}
float4 blur(V v) : SV_Target {
    float4 sum = sharp.SampleLevel(tap, v.uv, 0);
    float total = 1;
    int n = min((int)ceil(sigma * 2.6), 48);
    [loop] for (int i = 1; i <= n; i += 2) {
        // Two neighbours with one look, at the place between them that weighs them right.
        float a = exp(-0.5 * i * i / (sigma * sigma)), b = exp(-0.5 * (i + 1) * (i + 1) / (sigma * sigma));
        float2 d = step_uv * (i + b / (a + b));
        sum += (a + b) * (sharp.SampleLevel(tap, v.uv + d, 0) + sharp.SampleLevel(tap, v.uv - d, 0));
        total += 2 * (a + b);
    }
    return sum / total;
}

static const float3 INDEX = float3(1.36, 1.50, 1.66); // Red, green, blue.
static const float THICK = 1.5;

// Sine and cosine of the angle at which light from straight above meets the glass.
float2 falls(float t) {
    float u = 1 - clamp(t, 0.004, 1);
    float slope = u * u * u / pow(1 - u * u * u * u, 0.75);
    float c = 1 / sqrt(1 + slope * slope);
    return float2(slope * c, c);
}
// Snell's law, without a single angle: only their sines and cosines are needed.
float3 shift(float t) {
    float u = 1 - clamp(t, 0.004, 1);
    float2 into = falls(t);
    float3 bent = into.x / INDEX, bent_cos = sqrt(1 - bent * bent);
    return (into.x * bent_cos - into.y * bent) / (into.y * bent_cos + into.x * bent) * (pow(1 - u * u * u * u, 0.25) + THICK);
}
float mirrored(float t) {
    return 0.04 + 0.96 * pow(1 - falls(t).y, 5);
}
float3 seen(float3 c) {
    float grey = dot(c, float3(0.299, 0.587, 0.114));
    c = saturate(grey + (c - grey) * 1.25);
    float2 from = dark > 0.5 ? float2(0.55, 0.50) : float2(0.45, 0.42), rest = dark > 0.5 ? float2(0.3, 0.15) : float2(0.35, 0.22);
    c = dark > 0.5 ? c : 1 - c;
    float2 v = max(float2(max(c.r, max(c.g, c.b)), (c.r + c.g + c.b) / 3), 0.001);
    float2 held = v > from ? (from + (v - from) * rest) / v : 1;
    c = saturate(c * min(held.x, held.y));
    return dark > 0.5 ? c : 1 - c;
}
// How far inside a rounded rectangle, and which way is out.
float3 inside(float2 p, float2 half_size, float r) {
    float2 q = abs(p) - half_size + r;
    float2 s = float2(p.x < 0 ? -1 : 1, p.y < 0 ? -1 : 1);
    if (q.x > 0 && q.y > 0) { float d = length(q); return float3(r - d, q / d * s); }
    return q.x > q.y ? float3(r - q.x, s.x, 0) : float3(r - q.y, 0, s.y);
}
float3 look(int i, float2 p) {
    float2 uv = (p - at.xy) / at.zw;
    if (i == 0) return sharp.SampleLevel(tap, uv, 0).rgb;
    if (i == 1) return less.SampleLevel(tap, uv, 0).rgb;
    if (i == 2) return more.SampleLevel(tap, uv, 0).rgb;
    return seen(soft.SampleLevel(tap, uv, 0).rgb);
}
// Each colour from its own place.
float3 apart(int i, float2 p, float2 n, float3 to) {
    return float3(look(i, p - n * to.r).r, look(i, p - n * to.g).g, look(i, p - n * to.b).b);
}

float4 tinted(float3 c, float2 p) {
    float down = saturate((p.y - glass.y) / glass.w);
    float4 body = down < 0.35 ? lerp(sheen, top, down / 0.35) : lerp(top, bottom, (down - 0.35) / 0.65);
    return float4(lerp(c, body.rgb, body.a), 1);
}
// Where the glass is flat. The same as `pane` does there, and nothing else.
float4 middle(V v) : SV_Target {
    float2 p = v.pos.xy + origin;
    return tinted(look(3, p), p) * fade;
}

float4 pane(V v) : SV_Target {
    float2 p = v.pos.xy + origin;
    float cover = 1;
    if (hole.z > 0) {
        cover = saturate(0.5 - inside(p - hole.xy - hole.zw / 2, hole.zw / 2, hole_radius).x);
        if (cover <= 0) return 0;
    }
    float2 half_size = glass.zw / 2;
    float3 e = inside(p - glass.xy - half_size, half_size, min(radius, min(half_size.x, half_size.y)));
    // Beyond the outline it goes on as it is right at it.
    float deep = over > 0 ? max(e.x, 0) : e.x;
    float2 n = e.yz;
    cover *= saturate(e.x + over + 0.5);
    if (cover <= 0) return 0;
    float down = saturate((p.y - glass.y) / glass.w);
    float4 body = down < 0.35 ? lerp(sheen, top, down / 0.35) : lerp(top, bottom, (down - 0.35) / 0.65);
    float3 flat_ = look(3, p);
    flat_ = lerp(flat_, body.rgb, body.a);
    float t = saturate(deep / wide);
    if (t >= 1) return float4(flat_ * cover, cover) * fade;

    float deep_as = 1 - pow(1 - t, 1.5);
    float a = 1 - smoothstep(0.85, 1, t);
    float back = max(mirrored(t) - mirrored(1), 0);
    float near_ = exp(-pow(t * wide / (1.3 * k), 2));
    float3 gathered = exp(-pow((t - float3(0.24, 0.32, 0.40)) / 0.13, 2));
    float at_step = deep_as * 3;
    int first = min((int)at_step, 2);
    float part = at_step - first;
    float3 low;
    if (first == 0) {
        // The picture is squeezed together at the rim, so look at more than one point of it there.
        low = 0;
        [unroll] for (int i = -1; i <= 1; i++) {
            float o = i * 0.33;
            low += apart(0, p, n, shift(max(deep + o, 0) / wide) * wide + o) / 3;
        }
    } else {
        low = apart(first, p, n, shift(t) * wide);
    }
    float3 high = apart(first + 1, p, n, shift(t) * wide);
    float3 c = first < 2 ? seen(lerp(low, high, part)) : lerp(seen(low), high, part);
    c = lerp(c, body.rgb, body.a);
    c = lerp(c, look(3, p + n * wide), back * 0.8);
    float facing = -(n.x * 0.55 + n.y * 0.835);
    float struck = pow(max(facing, 0), 2), left = pow(max(-facing, 0), 2);
    float3 shine = (dark > 0.5 ? 0.42 : 0.55) * (struck * (0.45 * near_ + 0.14 * gathered) + left * (0.28 * near_ + 0.44 * gathered));
    c += (1 - c) * min(shine, 1);
    return float4(lerp(flat_, c, a) * cover, cover) * fade;
}
