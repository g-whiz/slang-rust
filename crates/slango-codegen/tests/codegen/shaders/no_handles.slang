namespace indices
{
    struct DescriptorHandle
    {
        uint2 index;
    };
}

StructuredBuffer<indices::DescriptorHandle> table;
RWStructuredBuffer<uint> sums;
uniform uint2 offset;

[shader("compute")]
[numthreads(64, 1, 1)]
void addPairs(uint3 id : SV_DispatchThreadID)
{
    uint2 index = table[id.x].index + offset;
    sums[id.x] = index.x + index.y;
}
