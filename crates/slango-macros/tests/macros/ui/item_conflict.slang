RWStructuredBuffer<float> results;

[raypayload]
struct Payload
{
    float distance : read(caller) : write(caller, miss);
};

[shader("raygeneration")]
void castRays()
{
    results[DispatchRaysIndex().x] = 1.0;
}

[shader("miss")]
void missAll(inout Payload payload)
{
    payload.distance = -1.0;
}

[shader("compute")]
[numthreads(4, 1, 1)]
void miss(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = 0.0;
}
