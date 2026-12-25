public interface ITint { float tint(float value); }

public struct Plain : ITint { public float tint(float value) { return value; } }

public extern struct Tint : ITint = Plain;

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
