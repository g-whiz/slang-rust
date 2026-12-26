import link_tints;

public interface ISample { float sum(); }

public struct Pair : ISample
{
    public float first;
    public float second;

    public float sum() { return first + second; }
}

public extern struct Tint : ITint = Plain;
public extern struct Sample : ISample = Pair;

RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void tintValues(uint3 id : SV_DispatchThreadID)
{
    Tint tint = {};
    values[id.x] = tint.tint(values[id.x]);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void tintWith<T : ITint>(uint3 id : SV_DispatchThreadID)
{
    T tint = {};
    values[id.x] = tint.tint(values[id.x]);
}

RWStructuredBuffer<Sample> samples;
RWStructuredBuffer<float> sums;

[shader("compute")]
[numthreads(1, 1, 1)]
void addSamples(uint3 id : SV_DispatchThreadID)
{
    sums[id.x] = samples[id.x].sum();
}
