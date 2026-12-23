module ray_tracing_globals;

public struct Wear
{
    public float3 colour;
    public float amount;
};

public StructuredBuffer<Wear> wears;

public float3 worn(float3 colour, uint index)
{
    return lerp(colour, wears[index].colour, wears[index].amount);
}
