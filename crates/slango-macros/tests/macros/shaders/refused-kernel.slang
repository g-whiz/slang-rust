struct Light
{
    float3 position;
    float power;
}

struct Material
{
    float factor;
    Texture2D<float4> image;
}

struct Scene
{
    float bias;
    Light sun;
    ConstantBuffer<Material> material;
}

struct Unnamed
{
    float value;
}

RaytracingAccelerationStructure world;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void shade(
    uint3 id : SV_DispatchThreadID,
    uniform Scene scene,
    uniform StructuredBuffer<Light> lights)
{
    RayQuery<RAY_FLAG_NONE> query;
    RayDesc ray = { lights[id.x].position, 0, float3(0, 0, 1), 1000 };
    query.TraceRayInline(world, RAY_FLAG_NONE, 0xff, ray);
    query.Proceed();
    Unnamed distance = { query.CommittedRayT() };
    values[id.x] = distance.value * scene.sun.power + scene.bias
        + scene.material.factor * scene.material.image.Load(int3(0, 0, 0)).x;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void clear(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = 0;
}
