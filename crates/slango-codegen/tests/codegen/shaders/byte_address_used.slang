ByteAddressBuffer weights;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(8, 1, 1)]
void copyWeights(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = weights.Load<float>(id.x * 4);
}
