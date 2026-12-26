uniform float factor;
RWStructuredBuffer<float> values;

float readGlobal() { return factor; }

[shader("compute")]
[numthreads(1, 1, 1)]
void addFactors(uint3 id : SV_DispatchThreadID, uniform float factor)
{
    values[id.x] = factor + readGlobal();
}
