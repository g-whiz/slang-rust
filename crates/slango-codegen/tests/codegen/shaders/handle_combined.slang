uniform DescriptorHandle<Sampler2D> choice;
RWStructuredBuffer<float4> image;

[shader("compute")]
[numthreads(8, 1, 1)]
void sampleImage(uint3 id : SV_DispatchThreadID)
{
    image[id.x] = choice.SampleLevel(float2(0.5, 0.5), 0.0);
}
