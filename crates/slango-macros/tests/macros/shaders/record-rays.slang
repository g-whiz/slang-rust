RWStructuredBuffer<uint> values;

[shader("raygeneration")]
void recordRays()
{
    values[DispatchRaysIndex().x] = 1;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void record(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = 2;
}
