extern static const int COUNT = 2;

uniform DescriptorHandle<StructuredBuffer<float>> lists[COUNT];
RWStructuredBuffer<uint> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void readNumbers() { results[0] = bit_cast<uint2>(lists[1]).x; }

[shader("compute")]
[numthreads(1, 1, 1)]
void ignoreNumbers() { results[0] = 3; }
