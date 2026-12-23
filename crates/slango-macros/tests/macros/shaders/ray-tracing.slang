RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> results;
uniform float scale;

[raypayload]
struct Payload
{
    float distance : read(caller) : write(caller, closesthit, miss);
};

RayDesc ray(uint index)
{
    RayDesc description;
    description.Origin = float3(float(index), 0.0, -1.0);
    description.TMin = 0.0;
    description.Direction = float3(0.0, 0.0, 1.0);
    description.TMax = 10.0;
    return description;
}

[shader("raygeneration")]
void castRays()
{
    uint index = DispatchRaysIndex().x;
    Payload payload;
    payload.distance = 0.0;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray(index), payload);
    results[index] = payload.distance * scale;
}

[shader("miss")]
void missAll(inout Payload payload)
{
    payload.distance = -1.0;
}

[shader("closesthit")]
void hitTriangle(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.distance = RayTCurrent();
}

[shader("compute")]
[numthreads(4, 1, 1)]
void traceQueries(uint3 id : SV_DispatchThreadID)
{
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray(id.x));
    query.Proceed();
    results[id.x] = query.CommittedRayT() * scale;
}

[shader("compute")]
[numthreads(4, 1, 1)]
void scaleResults(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = results[id.x] * scale;
}
