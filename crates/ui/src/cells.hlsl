// Draws every cell as one instance of a quad. Pixels are copied one to one from the atlas.

struct Instance {
    float2 position; // pixels
    uint glyph;
    uint ink;   // 0xRRGGBB
    uint paper; // 0xAARRGGBB, alpha 0 means no background
};

cbuffer Frame : register(b0) {
    float2 target;
    float2 cell;
    uint columns;
    float3 unused;
};

StructuredBuffer<Instance> instances : register(t0);
Texture2D<float> atlas : register(t1);

struct Pixel {
    float4 position : SV_Position;
    float2 texel : TEXEL;
    nointerpolation uint ink : INK;
    nointerpolation uint paper : PAPER;
};

Pixel vertex(uint corner : SV_VertexID, uint number : SV_InstanceID) {
    Instance i = instances[number];
    float2 unit = float2(corner & 1, corner >> 1);
    float2 at = i.position + unit * cell;
    Pixel p;
    p.position = float4(at.x / target.x * 2 - 1, 1 - at.y / target.y * 2, 0, 1);
    p.texel = (float2(i.glyph % columns, i.glyph / columns) + unit) * cell;
    p.ink = i.ink;
    p.paper = i.paper;
    return p;
}

float3 rgb(uint c) {
    return float3((c >> 16) & 255, (c >> 8) & 255, c & 255) / 255.0;
}

// Premultiplied alpha.
float4 pixel(Pixel p) : SV_Target {
    float coverage = atlas.Load(int3(p.texel, 0));
    float alpha = (p.paper >> 24) / 255.0;
    return lerp(float4(rgb(p.paper) * alpha, alpha), float4(rgb(p.ink), 1), coverage);
}

// Pictures: thumbnails and the optional real preview.
cbuffer Placement : register(b1) {
    float4 place; // x, y, width, height in pixels
};
Texture2D picture : register(t2);
SamplerState smooth : register(s0);

struct PicturePixel {
    float4 position : SV_Position;
    float2 uv : UV;
};

PicturePixel picture_vertex(uint corner : SV_VertexID) {
    float2 unit = float2(corner & 1, corner >> 1);
    float2 at = place.xy + unit * place.zw;
    PicturePixel p;
    p.position = float4(at.x / target.x * 2 - 1, 1 - at.y / target.y * 2, 0, 1);
    p.uv = unit;
    return p;
}

float4 picture_pixel(PicturePixel p) : SV_Target {
    return float4(picture.Sample(smooth, p.uv).rgb, 1);
}
