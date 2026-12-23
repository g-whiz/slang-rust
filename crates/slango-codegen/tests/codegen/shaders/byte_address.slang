ByteAddressBuffer weights;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(8, 1, 1)]
void doubleValues(uint3 id : SV_DispatchThreadID)
{
    values[id.x] *= 2.0;
}
