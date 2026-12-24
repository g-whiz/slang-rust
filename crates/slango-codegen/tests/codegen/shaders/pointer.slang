uniform float* values;

[shader("compute")]
[numthreads(1, 1, 1)]
void fillValues(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = 1.0;
}
