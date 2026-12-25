struct Light
{
    float3 position;
    float power;
};

struct Material
{
    uint flags;
    DescriptorHandle<Texture2D> colour;
    uint2 size;
    DescriptorHandle<StructuredBuffer<Light>> lights;
};

struct Frame
{
    float exposure;
    DescriptorHandle<SamplerState> point;
};

ConstantBuffer<Frame> frame;
StructuredBuffer<Material> materials;
StructuredBuffer<DescriptorHandle<Texture2D>> textures;
uniform uint2 extent;
uniform DescriptorHandle<RWStructuredBuffer<uint>> counts;
uniform DescriptorHandle<RaytracingAccelerationStructure> scene;
RWStructuredBuffer<float4> image;

[shader("compute")]
[numthreads(8, 8, 1)]
void shadeMaterials(uint3 id : SV_DispatchThreadID, uniform DescriptorHandle<Texture2D> overlay)
{
    Material material = materials[id.x];
    StructuredBuffer<Light> lights = nonuniform(material.lights);
    SamplerState point = frame.point;
    Texture2D colour = nonuniform(material.colour);
    Texture2D chosen = nonuniform(textures[id.y]);
    RWStructuredBuffer<uint> used = counts;
    used[id.x] = material.flags;
    float2 at = float2(id.xy) / float2(extent);
    image[id.y * extent.x + id.x] = frame.exposure * lights[0].power
        * (overlay.SampleLevel(point, at, 0) + colour.SampleLevel(point, at, 0) + chosen.SampleLevel(point, at, 0));
}

[shader("compute")]
[numthreads(64, 1, 1)]
void clearImage(uint3 id : SV_DispatchThreadID)
{
    image[id.x] = float4(frame.exposure);
}

struct Payload
{
    float3 colour;
};

[shader("raygeneration")]
void traceImage()
{
    RayDesc ray = { float3(0), 0, float3(0, 0, 1), 1000 };
    Payload payload = { float3(0) };
    RaytracingAccelerationStructure world = scene;
    TraceRay(world, RAY_FLAG_NONE, 0xff, 0, 0, 0, ray, payload);
    image[DispatchRaysIndex().x] = float4(payload.colour, 1);
}

[shader("miss")]
void missBlack(inout Payload payload)
{
    payload.colour = float3(0);
}
