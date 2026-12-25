uniform DescriptorHandle<SamplerComparisonState> choice;
Texture2D<float> depths;
RWStructuredBuffer<float4> image;

[shader("compute")]
[numthreads(8, 1, 1)]
void sampleImage(uint3 id : SV_DispatchThreadID)
{
    image[id.x] = float4(depths.SampleCmpLevelZero(choice, float2(0.5, 0.5), 0.5));
}
