// The interface's shaders for the Direct3D 11 renderer (see src/dx11.rs). The compiled files beside
// this one are what the app uses, so no shader compiler is needed on the user's PC. After a change:
//   fxc /T vs_4_0 /E vs /O3 /Qstrip_reflect /Qstrip_debug /Fo ui_vs.cso ui.hlsl
//   fxc /T ps_4_0 /E ps /O3 /Qstrip_reflect /Qstrip_debug /Fo ui_ps.cso ui.hlsl

cbuffer Locals : register(b0) {
    float2 screen_size; // in points
    float2 unused;
};
Texture2D tex : register(t0);
SamplerState smp : register(s0);

struct Corner {
    float4 position : SV_POSITION;
    float2 uv : TEXCOORD0;
    float4 color : COLOR0;
};

Corner vs(float2 pos : POSITION, float2 uv : TEXCOORD0, float4 color : COLOR0) {
    Corner o;
    o.position = float4(2.0 * pos.x / screen_size.x - 1.0, 1.0 - 2.0 * pos.y / screen_size.y, 0.0, 1.0);
    o.uv = uv;
    o.color = color;
    return o;
}

// Colors are premultiplied and blended as they are (gamma), as egui expects.
float4 ps(Corner i) : SV_TARGET {
    return i.color * tex.Sample(smp, i.uv);
}