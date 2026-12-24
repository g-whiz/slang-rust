RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void addPair(uniform Tuple<float, int> pair)
{
    values[0] = pair._0 + float(pair._1);
}
