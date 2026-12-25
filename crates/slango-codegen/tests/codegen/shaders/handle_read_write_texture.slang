uniform DescriptorHandle<RWTexture2D<float4>> choice;
RWStructuredBuffer<float4> image;

[shader("compute")]
[numthreads(8, 1, 1)]
void sampleImage(uint3 id : SV_DispatchThreadID)
{
    image[id.x] = choice[uint2(id.x, 0)];
}
