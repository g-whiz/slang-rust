RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(4, 2, 1)]
void linkModules(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = 2.0;
}

[shader("compute")]
[numthreads(8, 1, 1)]
void from_module(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = 1.0;
}
