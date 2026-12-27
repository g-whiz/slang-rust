struct Material
{
    float factor;
    Texture2D<float4> image;
}

struct Scene
{
    ConstantBuffer<Material> material;
}

uniform Scene scene;
uniform float bias;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void shade(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = bias + scene.material.factor * scene.material.image.Load(int3(0, 0, 0)).x;
}
