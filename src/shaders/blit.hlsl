struct VsOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VsOut vs_main(uint id : SV_VertexID) {
    VsOut o;
    // TRIANGLESTRIP with CullMode = NONE:
    // 0: (-1,  1) -> (0, 0)
    // 1: ( 1,  1) -> (1, 0)
    // 2: (-1, -1) -> (0, 1)
    // 3: ( 1, -1) -> (1, 1)
    float u = ((id & 1u) == 0u) ? 0.0 : 1.0;
    float v = ((id & 2u) == 0u) ? 0.0 : 1.0;
    o.pos = float4(u * 2.0 - 1.0, 1.0 - v * 2.0, 0.0, 1.0);
    o.uv = float2(u, v);
    return o;
}

Texture2D    u_tex   : register(t0);
SamplerState s_point : register(s0);

float4 ps_main(VsOut input) : SV_Target {
    return u_tex.Sample(s_point, input.uv);
}
