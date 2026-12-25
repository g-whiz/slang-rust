struct HDR_Cell
{
    float gHDRScale;
    float type;
};

RWStructuredBuffer<HDR_Cell> cellBuffer;
uniform float gHDRGain;

[shader("compute")]
[numthreads(4, 1, 1)]
void CSMain(uint3 id : SV_DispatchThreadID)
{
    cellBuffer[id.x].gHDRScale *= gHDRGain;
    cellBuffer[id.x].type += 1.0;
}
