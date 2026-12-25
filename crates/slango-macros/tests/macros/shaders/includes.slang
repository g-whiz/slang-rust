module includes;

#include "included/textual.slang"
__include "included/part.slang";

RWStructuredBuffer<float> data;

[shader("compute")]
[numthreads(4, 1, 1)]
void raise(uint3 id : SV_DispatchThreadID)
{
    data[id.x] = partOffset(data[id.x]) * TEXTUAL_FACTOR;
}
