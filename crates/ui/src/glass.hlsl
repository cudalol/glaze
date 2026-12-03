// Liquid glass: panels that bend, frost and light whatever is behind them.
//
// The refraction field is adapted from liquid-glass-js by Armagan Amcalar (MIT) through the
// liquid-glass skill by Aref Azizian (MIT). See NOTICE.md.

cbuffer Panel : register(b0) {
    float4 area;   // x, y, width, height in pixels
    float4 tint;   // colour and strength laid over the glass
    float2 target; // pixels
    float radius;
    float frost;   // 0 clear, 1 fully blurred
    float smoke;   // how much the glass darkens what is behind it, so white text stays readable
    float lift;    // size of the shadow below, 0 for none
    float scale;   // pixels per unit of design
    float bend;    // strength of the refraction
};

Texture2D sharp : register(t0);
Texture2D blurred : register(t1);
SamplerState linear_clamp : register(s0);

struct Pixel {
    float4 position : SV_Position;
    float2 uv : UV;
};

// One triangle that covers everything.
Pixel full_vertex(uint corner : SV_VertexID) {
    float2 uv = float2((corner << 1) & 2, corner & 2);
    Pixel p;
    p.position = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    p.uv = uv;
    return p;
}

float4 copy_pixel(Pixel p) : SV_Target {
    return float4(sharp.Sample(linear_clamp, p.uv).rgb, 1);
}

// Separable Gaussian. `area.xy` is the step in texture coordinates.
float4 blur_pixel(Pixel p) : SV_Target {
    float3 sum = 0;
    float total = 0;
    for (int i = -12; i <= 12; i++) {
        float weight = exp(-i * i / 60.0);
        sum += sharp.SampleLevel(linear_clamp, p.uv + area.xy * i, 0).rgb * weight;
        total += weight;
    }
    return float4(sum / total, 1);
}

// Distance to the rounded edge: negative inside.
float edge(float2 at) {
    float2 half_size = area.zw / 2;
    float2 q = abs(at - area.xy - half_size) - half_size + radius;
    return length(max(q, 0)) + min(max(q.x, q.y), 0) - radius;
}

float4 glass_pixel(Pixel p) : SV_Target {
    float2 at = p.position.xy;
    float distance = edge(at);

    // Outside the panel there is only its soft shadow.
    float cover = saturate(0.5 - distance);
    if (cover <= 0) {
        if (lift <= 0)
            discard;
        float below = edge(at - float2(0, lift * 0.35));
        float shade = 0.17 * exp(-max(below, 0) * max(below, 0) / (lift * lift * 0.5));
        return float4(0, 0, 0, shade);
    }

    // Towards the outside, across the nearest edge.
    float2 outward = normalize(float2(edge(at + float2(1, 0)) - edge(at - float2(1, 0)),
                                      edge(at + float2(0, 1)) - edge(at - float2(0, 1))) + 1e-5);
    float inside = max(-distance, 0) / scale;

    // A wide, soft lens plus a strong thin one right at the rim. The middle stays undistorted, so
    // text above it has a calm background.
    float lens = exp(-inside * inside / 190) * 0.034 + exp(-inside * 0.45) * 0.030;
    float2 offset = -outward * lens * bend * target.x;
    float2 uv = (at + offset) / target;

    // Colours split slightly where the bending is strongest.
    float2 spread = outward * exp(-inside * 0.35) * 2.2 * bend * scale / target;
    float3 clear = float3(sharp.SampleLevel(linear_clamp, uv + spread, 0).r,
                          sharp.SampleLevel(linear_clamp, uv, 0).g,
                          sharp.SampleLevel(linear_clamp, uv - spread, 0).b);
    float3 soft = blurred.SampleLevel(linear_clamp, uv, 0).rgb;
    // The rim is clearer than the body, like a thick edge.
    float3 color = lerp(clear, soft, frost * (1 - 0.85 * exp(-inside * inside / 260)));

    // Glass makes colours a little richer.
    float grey = dot(color, float3(0.2126, 0.7152, 0.0722));
    color = saturate(lerp(grey, color, 1.22));
    // Bright backgrounds are darkened more than dark ones.
    color *= 1 - smoke * (0.15 + 0.85 * grey * grey);
    color = lerp(color, tint.rgb, tint.a);

    // Light from the upper left: a bright hairline there, a weaker one opposite.
    float2 light = normalize(float2(-0.55, -0.85));
    float facing = dot(outward, light);
    float line_width = exp(-pow(max(inside - 0.35, 0) / 0.85, 2));
    float rim = line_width * (0.16 + 0.62 * pow(saturate(facing), 1.6) + 0.34 * pow(saturate(-facing), 2.2));
    float glow = exp(-inside * 0.12) * (0.10 * saturate(facing) + 0.04 * saturate(-facing));
    color = color + (1 - color) * saturate(rim + glow);
    return float4(color, cover);
}
