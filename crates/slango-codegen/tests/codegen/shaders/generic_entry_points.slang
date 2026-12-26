interface IMaterial
{
    float shade();
}

struct Payload
{
    float value;
};

RWStructuredBuffer<float> results;

[shader("raygeneration")]
void castRays()
{
    results[DispatchRaysIndex().x] = 1.0;
}

[shader("closesthit")]
void hitPlain(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = 1.0;
}

[shader("closesthit")]
void hitMaterial<M : IMaterial>(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    M material = {};
    payload.value = material.shade();
}

[shader("compute")]
[numthreads(1, 1, 1)]
void clearResults(uint3 id: SV_DispatchThreadID)
{
    results[id.x] = 0.0;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void shadeMaterial<M : IMaterial>(uint3 id: SV_DispatchThreadID)
{
    M material = {};
    results[id.x] = material.shade();
}
