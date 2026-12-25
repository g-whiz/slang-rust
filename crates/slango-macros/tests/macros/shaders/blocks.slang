struct Range
{
    uint first;
    uint count;
};

struct Settings
{
    float scale;
    Range range;
    float3 offset;
};

struct Lookup
{
    float gain;
    Range range;
    StructuredBuffer<float> table;
};

RWStructuredBuffer<float> data;
ConstantBuffer<Settings> settings;
ParameterBlock<Settings> second;
ParameterBlock<Lookup> lookup;
cbuffer Limits
{
    float highest;
    Range skipped;
};

bool contains(Range range, uint index)
{
    return index >= range.first && index < range.first + range.count;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void adjust(uint3 id : SV_DispatchThreadID)
{
    uint index = id.x;
    if (contains(skipped, index)) { return; }
    float value = data[index];
    if (contains(settings.range, index)) { value = value * settings.scale + settings.offset.z; }
    if (contains(second.range, index)) { value = value * second.scale + second.offset.x; }
    if (contains(lookup.range, index)) { value += lookup.gain * lookup.table[index]; }
    data[index] = min(value, highest);
}
