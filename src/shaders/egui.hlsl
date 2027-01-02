cbuffer EguiCb : register(b0) {
    float2 u_screen_size;
    float2 _pad;
};

struct VsIn {
    float2 pos   : POSITION;
    float2 uv    : TEXCOORD0;
    float4 color : COLOR0; // DXGI_FORMAT_R8G8B8A8_UNORM auto-normalizes 0..255 -> 0..1
};

struct VsOut {
    float4 pos   : SV_Position;
    float2 uv    : TEXCOORD0;
    float4 color : COLOR0;
};

VsOut vs_main(VsIn input) {
    VsOut o;
    o.pos = float4(
        2.0 * input.pos.x / max(u_screen_size.x, 1.0) - 1.0,
        1.0 - 2.0 * input.pos.y / max(u_screen_size.y, 1.0),
        0.0,
        1.0
    );
    o.uv = input.uv;
    o.color = input.color;
    return o;
}

Texture2D    egui_tex  : register(t0);
SamplerState egui_samp : register(s0);

float interleaved_gradient_noise(float2 n) {
    float f = 0.06711056 * n.x + 0.00583715 * n.y;
    return frac(52.9829189 * frac(f));
}

float3 dither_interleaved(float3 rgb, float2 frag_xy, float levels) {
    float noise = interleaved_gradient_noise(frag_xy);
    noise = (noise - 0.5) * 0.95;
    return rgb + noise / (levels - 1.0);
}

float4 ps_main(VsOut input) : SV_Target {
    // Textures and vertex colors are both premultiplied sRGB; multiply in gamma space to match egui_glow.
    float4 tex_gamma = egui_tex.Sample(egui_samp, input.uv);
    float4 frag_color = input.color * tex_gamma;
    frag_color.rgb = dither_interleaved(frag_color.rgb, input.pos.xy, 256.0);
    return frag_color;
}
