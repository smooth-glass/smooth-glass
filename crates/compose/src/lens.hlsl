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
    float open;     // Above 0 there are places in the picture behind of which nothing is known: they are clear. For `ring`.
    float joins;    // Over how much of the edge it goes over into the middle. For `ring`.
    float shine_;   // How strong the light on the edge is, 1 for the usual.
    float4 frost;   // What Windows makes of the colours in the middle: how much livelier, and then a * v^e + o. For `ring`.
    float3 index;   // How much slower red, green and blue are in the glass than in the air.
    float soft_rim; // How soft the rim is already, 0-1.
    float even;     // Where the edge is as blurred as it gets, as part of its width.
    float whole;    // Above 0 the edge has the middle as well. For `ring`.
    float2 spare_;
};
cbuffer Blurring : register(b1) {
    float2 step_uv; // From one point to the next, along the line that is blurred.
    float2 sigma;   // In both, except for `desk`: the size of the screen.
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
    if (sigma.x == 1 && sigma.y == 1) return sharp.Load(int3((int2)floor(v.pos.xy) + (int2)step_uv, 0));
    // Windows shows it larger than its program draws it.
    float2 size;
    sharp.GetDimensions(size.x, size.y);
    return sharp.SampleLevel(tap, (v.pos.xy + step_uv) * sigma / size, 0);
}
// What nobody can know.
float4 blank(V v) : SV_Target {
    return 0;
}
// The desktop picture, of any size, where it belongs.
float4 desk(V v) : SV_Target {
    return float4(sharp.SampleLevel(tap, (v.pos.xy + step_uv) / sigma, 0).rgb, 1);
}
float4 blur(V v) : SV_Target {
    float4 sum = sharp.SampleLevel(tap, v.uv, 0);
    float total = 1;
    int n = min((int)ceil(sigma.x * 2.6), 48);
    [loop] for (int i = 1; i <= n; i += 2) {
        // Two neighbours with one look, at the place between them that weighs them right.
        float a = exp(-0.5 * i * i / (sigma.x * sigma.x)), b = exp(-0.5 * (i + 1) * (i + 1) / (sigma.x * sigma.x));
        float2 d = step_uv * (i + b / (a + b));
        sum += (a + b) * (sharp.SampleLevel(tap, v.uv + d, 0) + sharp.SampleLevel(tap, v.uv - d, 0));
        total += 2 * (a + b);
    }
    return sum / total;
}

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
    float3 bent = into.x / index, bent_cos = sqrt(1 - bent * bent);
    return (into.x * bent_cos - into.y * bent) / (into.y * bent_cos + into.x * bent) * (pow(1 - u * u * u * u, 0.25) + THICK);
}
float mirrored(float t) {
    float least = (index.g - 1) / (index.g + 1);
    least *= least;
    return least + (1 - least) * pow(max(1 - falls(t).y, 0), 5);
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
float blurred(float t) {
    return 1 - (1 - soft_rim) * pow(1 - saturate(t / even), 1.5);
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
    if (i == 3) return seen(soft.SampleLevel(tap, uv, 0).rgb);
    float4 c = i == 0 ? sharp.SampleLevel(tap, uv, 0) : i == 1 ? less.SampleLevel(tap, uv, 0) : more.SampleLevel(tap, uv, 0);
    // Only what is known of it counts.
    return open > 0 ? c.rgb / max(c.a, 0.004) : c.rgb;
}
// Each colour from its own place.
float3 apart(int i, float2 p, float2 n, float3 to) {
    return float3(look(i, p - n * to.r).r, look(i, p - n * to.g).g, look(i, p - n * to.b).b);
}

// The picture is squeezed together at the rim, so look at more than one point of it there.
float3 rim(float2 p, float2 n, float deep) {
    float3 sum = 0;
    [unroll] for (int i = -1; i <= 1; i++) {
        float o = i * 0.33;
        sum += apart(0, p, n, shift(max(deep + o, 0) / wide) * wide + o) / 3;
    }
    return sum;
}
// The glass is tinted through and through, up to its rim.
float4 body(float2 p) {
    float down = saturate((p.y - glass.y) / glass.w);
    return down < 0.35 ? lerp(sheen, top, down / 0.35) : lerp(top, bottom, (down - 0.35) / 0.65);
}
// With the light that strikes the edge from the upper left, and leaves it on the far side.
float3 lit(float3 c, float2 n, float t) {
    float near_ = exp(-pow(t * wide / (1.3 * k), 2));
    float3 gathered = exp(-pow((t - float3(0.24, 0.32, 0.40)) / 0.13, 2));
    float facing = -(n.x * 0.55 + n.y * 0.835);
    float struck = pow(max(facing, 0), 2), left = pow(max(-facing, 0), 2);
    float3 shine = shine_ * (dark > 0.5 ? 0.42 : 0.55) * (struck * (0.45 * near_ + 0.14 * gathered) + left * (0.28 * near_ + 0.44 * gathered));
    return c + (1 - c) * min(shine, 1);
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
    float4 tint = body(p);
    float3 flat_ = look(3, p);
    flat_ = lerp(flat_, tint.rgb, tint.a);
    float t = saturate(deep / wide);
    if (t >= 1) return float4(flat_ * cover, cover) * fade;

    float deep_as = blurred(t);
    float a = 1 - smoothstep(0.85, 1, t);
    float back = max(mirrored(t) - mirrored(1), 0);
    float at_step = deep_as * 3;
    int first = min((int)at_step, 2);
    float part = at_step - first;
    float3 low = first == 0 ? rim(p, n, deep) : apart(first, p, n, shift(t) * wide);
    float3 high = apart(first + 1, p, n, shift(t) * wide);
    float3 c = first < 2 ? seen(lerp(low, high, part)) : lerp(seen(low), high, part);
    c = lerp(c, tint.rgb, tint.a);
    c = lerp(c, look(3, p + n * wide), back * 0.8);
    c = lit(c, n, t);
    return float4(lerp(flat_, c, a) * cover, cover) * fade;
}

float3 frosted(float3 c) {
    float grey = dot(c, float3(0.213, 0.715, 0.072)); // As Windows has it.
    c = saturate(grey + (c - grey) * frost.x);
    return saturate(frost.y * pow(max(c, 0.0001), frost.z) + frost.w);
}
// Nothing but the light in the edge, as `optics::rim` has it.
float4 light(float2 n, float t) {
    float near_ = exp(-pow(t * wide / (1.3 * k), 2));
    float3 gathered = exp(-pow((t - float3(0.24, 0.32, 0.40)) / 0.13, 2));
    float facing = -(n.x * 0.55 + n.y * 0.835);
    float struck = pow(max(facing, 0), 2), left = pow(max(-facing, 0), 2);
    float3 shine = shine_ * (dark > 0.5 ? 0.42 : 0.55) * (struck * (0.45 * near_ + 0.24 * gathered) + left * (0.28 * near_ + 0.52 * gathered));
    shine = min((shine + max(mirrored(t) - mirrored(1), 0) * 0.25) * (1 - smoothstep(0.7, 1, t)), 1);
    return float4(shine, max(shine.r, max(shine.g, shine.b)));
}
// Only the edge, for glass in whose middle Windows shows what it blurs. It ends in that without a line. `optics::ring` is the same.
float4 ring(V v) : SV_Target {
    float2 p = v.pos.xy + origin;
    float2 half_size = glass.zw / 2;
    float3 e = inside(p - glass.xy - half_size, half_size, min(radius, min(half_size.x, half_size.y)));
    float deep = max(e.x, 0), t = deep / wide;
    float cover = saturate(e.x + over + 0.5);
    if (t >= 1 && whole <= 0 || cover <= 0) return 0;
    t = min(t, 1);
    float2 n = e.yz;
    float at_step = blurred(t) * 2;
    int first = min((int)at_step, 1);
    float3 low = first == 0 ? rim(p, n, deep) : apart(1, p, n, shift(t) * wide);
    float3 c = frosted(lerp(low, apart(first + 1, p, n, shift(t) * wide), at_step - first));
    float4 tint = body(p);
    c = lerp(c, tint.rgb, tint.a);
    // What stands beside the glass shows in its steep rim, and nowhere else.
    float back = mirrored(t) - mirrored(1);
    // Where nothing is known of that there is nothing to mirror.
    if (open > 0) back *= smoothstep(0.7, 0.98, more.SampleLevel(tap, (p + n * wide - at.xy) / at.zw, 0).a);
    [branch] if (back > 0.002) c = lerp(c, frosted(look(2, p + n * wide)), back * 0.8);
    float a = (whole > 0 ? 1 : 1 - smoothstep(1 - joins, 1, t)) * cover * fade;
    float4 all = float4(lit(c, n, t) * a, a);
    [branch] if (open > 0) {
        // Every colour has to be known, and they come from different places.
        float3 to = shift(t) * wide;
        float known = min(less.SampleLevel(tap, (p - n * to.r - at.xy) / at.zw, 0).a, less.SampleLevel(tap, (p - n * to.b - at.xy) / at.zw, 0).a);
        all = lerp(light(n, t) * cover * fade, all, smoothstep(0.7, 0.98, known));
    }
    return all;
}
