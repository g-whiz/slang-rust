static const int H = 16;
static const CoopVecComponentType HALF = CoopVecComponentType.Float16;
static const CoopVecMatrixLayout TRAINING = CoopVecMatrixLayout.TrainingOptimal;

struct Vec<int N> : IDifferentiable { float v[N]; }
struct Batch { uint count; float scale; };

ConstantBuffer<Batch> batch;
StructuredBuffer<float> parameters;
RWStructuredBuffer<uint> gradients;
ByteAddressBuffer weights;
RWByteAddressBuffer weight_gradients;
StructuredBuffer<float> inputs;
StructuredBuffer<float> targets;
RWStructuredBuffer<float> losses;

void accumulate(int i, float scaled)
{
    float value = scaled / batch.scale;
    for (;;)
    {
        uint old, seen;
        InterlockedAdd(gradients[i], 0, old);
        InterlockedCompareExchange(gradients[i], old, asuint(asfloat(old) + value), seen);
        if (seen == old) break;
    }
}

[BackwardDerivative(linear_backward<N, M>)]
Vec<M> linear<int N, int M>(Vec<N> x, int offset)
{
    Vec<M> y;
    for (int i = 0; i < M; ++i)
    {
        float sum = parameters[offset + M * N + i];
        for (int j = 0; j < N; ++j) sum += parameters[offset + i * N + j] * x.v[j];
        y.v[i] = sum;
    }
    return y;
}

void linear_backward<int N, int M>(inout DifferentialPair<Vec<N>> x, int offset, Vec<M>.Differential d)
{
    Vec<N>.Differential dx;
    for (int j = 0; j < N; ++j) dx.v[j] = 0;
    for (int i = 0; i < M; ++i)
    {
        accumulate(offset + M * N + i, d.v[i]);
        for (int j = 0; j < N; ++j)
        {
            accumulate(offset + i * N + j, d.v[i] * x.p.v[j]);
            dx.v[j] += d.v[i] * parameters[offset + i * N + j];
        }
    }
    x = diffPair(x.p, dx);
}

CoopVec<half, H> pack(float v[H])
{
    var packed = CoopVec<half, H>();
    for (int i = 0; i < H; ++i) packed[i] = half(v[i]);
    return packed;
}

[BackwardDerivative(middle_backward)]
Vec<H> middle(Vec<H> x, int bias)
{
    let product = coopVecMatMul<half, H, H>(pack(x.v), HALF, weights, 0, HALF, TRAINING, false, 0);
    Vec<H> y;
    for (int i = 0; i < H; ++i) y.v[i] = float(product[i]) + parameters[bias + i];
    return y;
}

void middle_backward(inout DifferentialPair<Vec<H>> x, int bias, Vec<H>.Differential d)
{
    let gradient = pack(d.v);
    coopVecOuterProductAccumulate(gradient, pack(x.p.v), weight_gradients, 0, 0, TRAINING, HALF);
    for (int i = 0; i < H; ++i) accumulate(bias + i, d.v[i]);
    let product = coopVecMatMul<half, H, H>(gradient, HALF, weights, 0, HALF, TRAINING, true, 0);
    Vec<H>.Differential dx;
    for (int j = 0; j < H; ++j) dx.v[j] = float(product[j]);
    x = diffPair(x.p, dx);
}

[BackwardDerivative(activate_backward<N>)]
Vec<N> activate<int N>(Vec<N> x)
{
    Vec<N> y;
    for (int i = 0; i < N; ++i) y.v[i] = tanh(x.v[i]);
    return y;
}

void activate_backward<int N>(inout DifferentialPair<Vec<N>> x, Vec<N>.Differential d)
{
    Vec<N>.Differential dx;
    for (int i = 0; i < N; ++i)
    {
        float y = tanh(x.p.v[i]);
        dx.v[i] = d.v[i] * (1.0 - y * y);
    }
    x = diffPair(x.p, dx);
}

[Differentiable]
float loss(Vec<1> x, no_diff float target)
{
    let a = activate<H>(linear<1, H>(x, 0));
    let b = activate<H>(middle(a, 2 * H));
    let y = linear<H, 1>(b, 3 * H);
    float e = y.v[0] - target;
    return e * e;
}

[shader("compute")]
[numthreads(32, 1, 1)]
void gradient(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= batch.count) return;
    Vec<1> x;
    x.v[0] = inputs[id.x];
    losses[id.x] = loss(x, targets[id.x]);
    var pair = diffPair(x);
    bwd_diff(loss)(pair, targets[id.x], batch.scale / float(batch.count));
}
