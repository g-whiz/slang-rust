RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> distances;

[shader("compute")]
[numthreads(8, 1, 1)]
void traceQueries(uint3 id : SV_DispatchThreadID)
{
    RayDesc ray;
    ray.Origin = float3(float(id.x), 0.0, -1.0);
    ray.TMin = 0.0;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMax = 10.0;
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    query.Proceed();
    distances[id.x] = query.CommittedRayT();
}

[shader("compute")]
[numthreads(8, 1, 1)]
void clearDistances(uint3 id : SV_DispatchThreadID)
{
    distances[id.x] = 0.0;
}
