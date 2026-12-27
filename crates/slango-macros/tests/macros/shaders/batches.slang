struct GroupCounts
{
    uint x;
    uint y;
    uint z;
};

RWStructuredBuffer<uint> values;
RWStructuredBuffer<GroupCounts> groupCounts;
uniform uint amount;

[shader("compute")]
[numthreads(4, 1, 1)]
void addAmount(uint3 id : SV_DispatchThreadID)
{
    values[id.x] += amount;
}

[shader("compute")]
[numthreads(4, 1, 1)]
void doubleValues(uint3 id : SV_DispatchThreadID)
{
    values[id.x] *= 2;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void writeGroupCounts()
{
    groupCounts[1].x = amount;
    groupCounts[1].y = 1;
    groupCounts[1].z = 1;
}
