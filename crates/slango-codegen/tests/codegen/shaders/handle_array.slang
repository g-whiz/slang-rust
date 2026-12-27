uniform DescriptorHandle<Texture2D> choices[3];
RWStructuredBuffer<float4> image;

[shader("compute")]
[numthreads(8, 1, 1)]
void sampleImage(uint3 id : SV_DispatchThreadID)
{
    image[id.x] = nonuniform(choices[id.x % 3]).Load(int3(0, 0, 0));
}
