struct Tint
{
    float3 colour;
    float weight;
};

StructuredBuffer<Tint> tints;

float3 tinted(uint index, float3 value)
{
    return value * tints[index].colour * tints[index].weight;
}
