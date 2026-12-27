struct Material
{
    float factor;
    DescriptorHandle<Texture2D<float4>> image;
}

struct Scene
{
    float bias;
    ConstantBuffer<Material> material;
}

uniform Scene scene;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void shade(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = scene.bias + scene.material.factor * scene.material.image.Load(int3(0, 0, 0)).x;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void scale(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = scene.bias * scene.material.factor;
}
