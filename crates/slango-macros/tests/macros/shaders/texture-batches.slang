RWTexture2D<float4> written;
Texture2D<float4> image;
SamplerState smooth;
RWStructuredBuffer<float4> samples;
uniform float scale;

[shader("compute")]
[numthreads(1, 1, 1)]
void paint(uint3 id : SV_DispatchThreadID)
{
    written[id.xy] = float4(float2(id.xy) * scale, scale, 1.0);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void sampleImage()
{
    samples[0] = image.SampleLevel(smooth, float2(0.25, 0.25), 0.0);
    samples[1] = image.SampleLevel(smooth, float2(0.5, 0.5), 0.0);
}
