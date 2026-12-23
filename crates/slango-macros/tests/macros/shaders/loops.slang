StructuredBuffer<float> values;
RWStructuredBuffer<float> sums;
uniform uint count;

[shader("compute")]
[numthreads(1, 1, 1)]
void running_sum(uint3 id : SV_DispatchThreadID)
{
    float s = 0;
    for (uint i = 0; i < min(id.x + 1, count); ++i) s += values[i];
    sums[id.x] = s;
}
