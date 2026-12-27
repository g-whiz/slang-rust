RWStructuredBuffer<uint> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void record(uint3 id : SV_DispatchThreadID)
{
    values[id.x] += 1;
}

[shader("compute")]
[numthreads(2, 1, 1)]
void recordGroups(uint3 id : SV_DispatchThreadID)
{
    values[id.x] *= 2;
}

[shader("compute")]
[numthreads(2, 2, 1)]
void record_indirect(uint3 id : SV_DispatchThreadID)
{
    if (id.y == 0)
        values[id.x] += 3;
}

[shader("compute")]
[numthreads(1, 2, 1)]
void dispatchIndirect(uint3 id : SV_DispatchThreadID)
{
    if (id.y == 0)
        values[id.x] *= 10;
}

[shader("compute")]
[numthreads(4, 1, 1)]
void t(uint3 id : SV_DispatchThreadID)
{
    values[id.x] += 5;
}
