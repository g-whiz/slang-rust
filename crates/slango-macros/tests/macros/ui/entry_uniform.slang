RWStructuredBuffer<float> results;

[shader("raygeneration")]
void castRays(uniform float scale)
{
    results[DispatchRaysIndex().x] = scale;
}
