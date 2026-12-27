RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> results;

[raypayload]
struct Payload
{
    float distance : read(caller) : write(caller, closesthit, miss);
};

[shader("raygeneration")]
void castRay()
{
    RayDesc ray;
    ray.Origin = float3(0.0, 0.0, -1.0);
    ray.TMin = 0.0;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMax = 10.0;
    Payload payload;
    payload.distance = 0.0;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    results[DispatchRaysIndex().x] = payload.distance;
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
[numthreads(4, 2, 1)]
void ray_tracing_pipeline_with(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = float(id.y);
}
