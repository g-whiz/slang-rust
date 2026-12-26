Texture2D<float4> image;
Texture2DArray<float2> layers;
Texture3D<int4> volume;
TextureCube<float4> sky;
TextureCubeArray<float4> skies;
Texture2D<float> shadow;
RWTexture2D<float4> written;
RWTexture2DArray<uint> writtenLayers;
RWTexture3D<int> writtenVolume;
SamplerState smooth;
SamplerComparisonState nearer;

[shader("compute")]
[numthreads(4, 4, 1)]
void readAndWrite(uint3 id : SV_DispatchThreadID)
{
    float2 uv = float2(id.xy) / 4.0;
    float4 colour = image.SampleLevel(smooth, uv, 0.0);
    colour.xy += layers.SampleLevel(smooth, float3(uv, 1.0), 0.0);
    colour += sky.SampleLevel(smooth, float3(uv, 1.0), 0.0);
    colour += skies.SampleLevel(smooth, float4(uv, 1.0, 1.0), 0.0);
    colour *= shadow.SampleCmpLevelZero(nearer, uv, 0.5);
    written[id.xy] = colour;
    writtenLayers[id] = id.x;
    writtenVolume[id] = volume.Load(int4(id, 0)).x;
}
