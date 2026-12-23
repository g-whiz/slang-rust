import surface_tints;

struct RayInput
{
    float3 origin;
    uint missIndex;
    float3 direction;
    uint tag;
};

struct RayOutput
{
    float3 value;
    uint id;
};

[raypayload]
struct Payload
{
    float4 value : read(caller) : write(caller, closesthit, miss);
};

struct BoxAttributes
{
    float2 position;
};

struct Shade
{
    float4 value;
};

StructuredBuffer<RayInput> rays;
RWStructuredBuffer<RayOutput> outputs;
RaytracingAccelerationStructure scene;
Texture2D<float4> sky;
SamplerState skySampler;

cbuffer Settings
{
    float gain;
    float3 offset;
    uint ignoredId;
};

[shader("raygeneration")]
void castRays()
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray;
    ray.Origin = rays[index].origin;
    ray.TMin = 0.0;
    ray.Direction = rays[index].direction;
    ray.TMax = 100.0;
    Payload payload;
    payload.value = float4(-1.0, -1.0, -1.0, 0.0);
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, rays[index].missIndex, ray, payload);
    Shade shade;
    shade.value = payload.value;
    CallShader(0, shade);
    outputs[index].value = shade.value.xyz * gain + offset;
    outputs[index].id = uint(shade.value.w) + rays[index].tag;
}

[shader("miss")]
void missDark(inout Payload payload)
{
    payload.value = float4(10.0, 0.0, 0.0, 0.0);
}

[shader("miss")]
void missSky(inout Payload payload)
{
    payload.value = sky.SampleLevel(skySampler, float2(0.75, 0.25), 0.0);
}

[shader("closesthit")]
void triangleHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    float3 value = tinted(1, float3(1.0, attributes.barycentrics));
    payload.value = float4(value, float(InstanceID()));
}

[shader("closesthit")]
void boxHit(inout Payload payload, in BoxAttributes attributes)
{
    payload.value = float4(RayTCurrent(), attributes.position, float(InstanceID()));
}

[shader("anyhit")]
void ignoreInstance(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    if (InstanceID() == ignoredId)
    {
        IgnoreHit();
    }
}

[shader("intersection")]
void boxIntersect()
{
    BoxAttributes attributes;
    attributes.position = ObjectRayOrigin().xy;
    ReportHit(2.0, 0, attributes);
}

[shader("callable")]
void brighten(inout Shade shade)
{
    shade.value.x += 0.5;
}

[shader("compute")]
[numthreads(4, 1, 1)]
void tagOutputs(uint3 id : SV_DispatchThreadID)
{
    outputs[id.x].id = rays[id.x].tag;
}
