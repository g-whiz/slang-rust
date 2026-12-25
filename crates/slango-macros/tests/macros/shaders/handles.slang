struct Material
{
    uint index;
    DescriptorHandle<Texture2D> tint;
    float scale;
    DescriptorHandle<StructuredBuffer<float>> weights;
};

struct Frame
{
    float exposure;
    DescriptorHandle<SamplerState> point;
};

StructuredBuffer<Material> materials;
StructuredBuffer<DescriptorHandle<Texture2D>> textures;
RWStructuredBuffer<float4> results;
uniform Frame frame;
uniform DescriptorHandle<RWStructuredBuffer<uint>> totals;

float4 shade(uint index)
{
    Material material = materials[index];
    Texture2D tint = nonuniform(material.tint);
    Texture2D base = nonuniform(textures[index]);
    StructuredBuffer<float> weights = nonuniform(material.weights);
    SamplerState point = frame.point;
    float2 centre = float2(0.5, 0.5);
    float4 sum = tint.SampleLevel(point, centre, 0.0) + base.SampleLevel(point, centre, 0.0);
    return sum * material.scale * weights[material.index] * frame.exposure;
}

[shader("compute")]
[numthreads(4, 1, 1)]
void shadeMaterials(uint3 id : SV_DispatchThreadID)
{
    RWStructuredBuffer<uint> counts = totals;
    counts[id.x] = id.x * 3 + materials[id.x].index;
    results[id.x] = shade(id.x);
}

[shader("compute")]
[numthreads(4, 1, 1)]
void clearResults(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = float4(frame.exposure, 0.0, 0.0, 1.0);
}

[shader("raygeneration")]
void shadeRays()
{
    uint index = DispatchRaysIndex().x;
    results[index] = shade(index) + float4(1.0, 0.0, 0.0, 0.0);
}
