struct Ray
{
    float3 origin;
    uint missIndex;
    float3 direction;
};

struct Fade
{
    float near;
    float3 colour;
};

StructuredBuffer<Ray> rays;
RWStructuredBuffer<float4> results;
StructuredBuffer<uint> spare;
RaytracingAccelerationStructure scene;
Texture2D<float4> sky;
SamplerState linear;
uniform Fade fade;

[raypayload]
struct Payload
{
    float4 colour : read(caller) : write(caller, anyhit, miss);
};

void cast(uint flags)
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray;
    ray.Origin = rays[index].origin;
    ray.TMin = fade.near;
    ray.Direction = rays[index].direction;
    ray.TMax = 100.0;
    Payload payload;
    payload.colour = float4(0.0, 0.0, 0.0, 0.0);
    TraceRay(scene, flags, 0xFF, 0, 1, rays[index].missIndex, ray, payload);
    results[index] = payload.colour;
}

[shader("raygeneration")]
void castRays()
{
    cast(RAY_FLAG_NONE);
}

[shader("raygeneration")]
void castCulledRays()
{
    cast(RAY_FLAG_CULL_BACK_FACING_TRIANGLES);
}

[shader("miss")]
void missSky(inout Payload payload)
{
    payload.colour = sky.SampleLevel(linear, float2(0.5, 0.5), 0.0);
}

[shader("anyhit")]
void fadeHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.colour = float4(fade.colour, 1.0);
}
