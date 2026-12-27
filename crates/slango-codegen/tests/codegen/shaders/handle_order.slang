struct View
{
    DescriptorHandle<StructuredBuffer<float>> weights;
    float scale;
    DescriptorHandle<Texture2D> image;
    DescriptorHandle<SamplerState> point;
    uint index;
};

ConstantBuffer<View> view;
StructuredBuffer<View> views;
RWStructuredBuffer<float4> output;

float4 weigh(View chosen)
{
    float4 colour = nonuniform(chosen.image).SampleLevel(nonuniform(chosen.point), float2(0.5), 0.0);
    return colour * nonuniform(chosen.weights)[chosen.index] * chosen.scale;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void weighViews(uint3 id : SV_DispatchThreadID)
{
    output[id.x] = weigh(views[id.x]) + weigh(view);
}
