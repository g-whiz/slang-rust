import ray_tracing_globals;

struct Ray
{
    float3 origin;
    float reach;
    float3 direction;
};

struct Lens
{
    float2 centre;
    float radius;
};

struct Camera
{
    float3 position;
    Lens lens;
};

struct Fog
{
    float density;
    float3 colour;
};

struct Surroundings
{
    float strength;
    Texture2D<float4> sky;
    SamplerState skySampler;
    ConstantBuffer<Fog> fog;
    RWStructuredBuffer<uint> visits;
};

StructuredBuffer<Ray> rays;
RWStructuredBuffer<float4> results;
RaytracingAccelerationStructure scene;
ParameterBlock<Surroundings> surroundings;
cbuffer Settings
{
    float gain;
    float2x3 turn;
    int4 modes[2];
    bool visible;
};
uniform Camera camera;
uniform uint mask;
StructuredBuffer<uint> spare;

[raypayload]
struct Payload
{
    float4 value : read(caller) : write(caller, closesthit, miss);
};

struct BoxAttributes
{
    uint face;
};

struct Shade
{
    float4 value;
};

RayDesc describe(Ray ray)
{
    RayDesc description;
    description.Origin = ray.origin + camera.position + float3(camera.lens.centre, camera.lens.radius);
    description.TMin = 0.0;
    description.Direction = ray.direction;
    description.TMax = ray.reach;
    return description;
}

[shader("raygeneration")]
void castRays()
{
    uint index = DispatchRaysIndex().x;
    Payload payload;
    payload.value = float4(0.0, 0.0, 0.0, 0.0);
    TraceRay(scene, RAY_FLAG_NONE, mask, 0, 1, 0, describe(rays[index]), payload);
    Shade shade;
    shade.value = payload.value * gain;
    CallShader(0, shade);
    results[index] = shade.value;
}

[shader("miss")]
void missSky(inout Payload payload)
{
    float4 sky = surroundings.sky.SampleLevel(surroundings.skySampler, float2(0.5, 0.5), 0.0);
    payload.value = sky * surroundings.strength + float4(surroundings.fog.colour, surroundings.fog.density);
}

[shader("closesthit")]
void hitTriangle(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(worn(float3(attributes.barycentrics, 1.0), PrimitiveIndex()), 1.0);
}

[shader("anyhit")]
void skipHidden(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    if (!visible)
    {
        IgnoreHit();
    }
}

[shader("intersection")]
void hitBox()
{
    BoxAttributes attributes;
    attributes.face = 0;
    ReportHit(1.0, 0, attributes);
}

[shader("callable")]
void brighten(inout Shade shade)
{
    shade.value.xy += mul(turn, float3(1.0, 1.0, 1.0)) + float(modes[1].x);
}

[shader("compute")]
[numthreads(4, 1, 1)]
void clearResults(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = float4(0.0, 0.0, 0.0, 0.0);
}
