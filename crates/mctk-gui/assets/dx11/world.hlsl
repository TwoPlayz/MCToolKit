// The world viewer's shaders for the Direct3D 11 renderer: SHADER in src/gpu_world.rs, line for line (a change to
// one goes in both). The compiled files beside this one are what the app uses. After a change, for the corners and
// then for each of solid, lod, lod_water, water, ghost and line_:
//   fxc /T vs_4_0 /E vs /O3 /Qstrip_reflect /Qstrip_debug /Fo world_vs.cso world.hlsl
//   fxc /T ps_4_0 /E solid /O3 /Qstrip_reflect /Qstrip_debug /Fo world_solid.cso world.hlsl

cbuffer U : register(b0) {
    float4x4 view_proj;
    float4 near_at;
    float4 look;
    float4 lay;
};
Texture2D pics : register(t0);
SamplerState pick : register(s0);

struct V {
    float4 pos : SV_POSITION;
    float2 uv : TEXCOORD0;
    float4 color : COLOR0;
    float3 world : TEXCOORD1;
    float bright : TEXCOORD2;
};

float3 laid(float3 p, float at) {
    uint k = (uint)round(at * 255.0);
    if (k == 0 || lay.y == 0.0) return p;
    float up = ((k - 1) % 21) / 16.0 - 0.75;
    uint part = (k - 1) / 21;
    float2 side = float2(part & 1, (part >> 1) & 1) * 0.5 - 0.25;
    float2 level = p.xz - floor(p.xz - side) - 0.5;
    float2 here = level;
    if (part >= 8) here = float2(level.x * look.z - level.y * look.w, level.x * look.w + level.y * look.z);
    float along = dot(here, lay.zw);
    float on = along * lay.x + up * lay.y - along + (part >= 4 ? lay.y : 0.0);
    float2 to = p.xz + (here - level) + lay.zw * on;
    return float3(to.x, p.y - up + up * lay.x - along * lay.y, to.y);
}

V vs(float3 corner : POSITION, float2 uv : TEXCOORD0, float4 color : COLOR0, float4 light : COLOR1) {
    float3 p = laid(corner, light.w);
    V o;
    o.pos = mul(view_proj, float4(p, 1.0));
    if (light.w * 255.0 > 84.5 && o.pos.w > 1.0) {
        float4 low = mul(view_proj, float4(p.x, p.y - 1.0 + lay.x, p.z, 1.0));
        o.pos.xy = low.xy / low.w * o.pos.w;
    }
    o.uv = uv;
    o.color = color;
    o.world = p;
    float lit = max(light.x * look.y, light.y);
    float level = look.x > 0.5 ? 1.0 : pow(0.8, (1.0 - lit) * 15.0);
    o.bright = max(level, 0.04) * (0.55 + 0.45 * light.z);
    return o;
}

float4 solid(V i) : SV_TARGET {
    float4 t = pics.Sample(pick, i.uv);
    if (t.a < 0.5) discard;
    return float4(t.rgb * i.color.rgb * i.bright, 1.0);
}

float4 line_(V i) : SV_TARGET {
    return float4(i.color.rgb * i.color.a, i.color.a);
}

void leave_out_near(V i) {
    float2 d = floor(i.world.xz / 16.0) - near_at.xy;
    if (dot(d, d) <= near_at.z * near_at.z) discard;
}

float4 lod(V i) : SV_TARGET {
    leave_out_near(i);
    return float4(i.color.rgb * i.bright, 1.0);
}

float4 lod_water(V i) : SV_TARGET {
    leave_out_near(i);
    float a = i.color.a;
    return float4(i.color.rgb * i.bright * a, a);
}

float4 ghost(V i) : SV_TARGET {
    float4 t = pics.Sample(pick, i.uv);
    if (t.a < 0.1) discard;
    float a = 0.55;
    return float4(lerp(t.rgb * i.color.rgb, float3(0.35, 0.85, 1.0), 0.3) * a, a);
}

float4 water(V i) : SV_TARGET {
    float4 t = pics.Sample(pick, i.uv);
    float a = i.color.a * t.a;
    return float4(t.rgb * i.color.rgb * i.bright * a, a);
}
