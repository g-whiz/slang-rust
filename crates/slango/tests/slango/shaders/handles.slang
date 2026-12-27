struct Material
{
    uint count;
    DescriptorHandle<StructuredBuffer<float4>> values;
    DescriptorHandle<Texture2D> image;
    float3 tint;
};

struct Node
{
    DescriptorHandle<StructuredBuffer<Node>> next;
    uint value;
};

struct Settings
{
    float scale;
    DescriptorHandle<SamplerState> filter;
};

StructuredBuffer<Material> materials;
uniform DescriptorHandle<StructuredBuffer<Material>> others;
uniform DescriptorHandle<StructuredBuffer<Node>> nodes;
uniform DescriptorHandle<RWStructuredBuffer<uint>> counters;
uniform DescriptorHandle<StructuredBuffer<float2x2>> matrices;
uniform DescriptorHandle<RWStructuredBuffer<uint[4]>> groups;
uniform DescriptorHandle<StructuredBuffer<DescriptorHandle<Texture2D>[2]>> pairs;
uniform DescriptorHandle<SamplerComparisonState> comparison;
uniform DescriptorHandle<Texture2D> images[2];
uniform Settings settings;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void shade(uint3 id : SV_DispatchThreadID)
{
    Material material = materials[id.x];
    float4 colour = nonuniform(material.image).SampleLevel(settings.filter, float2(0.5), 0.0);
    output[id.x] = colour.x * settings.scale + nonuniform(material.values)[0].x;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void ignore(uint3 id : SV_DispatchThreadID)
{
    output[id.x] = settings.scale;
}
