static const int H = 16;

struct Vec<int N> : IDifferentiable { float v[N]; }
struct Batch { uint count; };

ConstantBuffer<Batch> batch;
StructuredBuffer<float> parameters;
RWStructuredBuffer<uint> gradients;
StructuredBuffer<float> inputs;
StructuredBuffer<float> targets;
RWStructuredBuffer<float> losses;

void accumulate(int i, float value)
{
    __target_switch
    {
    case cpp:
        gradients[i] = asuint(asfloat(gradients[i]) + value);
        return;
    default:
        uint old = gradients[i];
        for (;;)
        {
            uint seen;
            InterlockedCompareExchange(gradients[i], old, asuint(asfloat(old) + value), seen);
            if (seen == old) break;
            old = seen;
        }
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
    let b = activate<H>(linear<H, H>(a, 2 * H));
    let y = linear<H, 1>(b, 2 * H + H * H + H);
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
    bwd_diff(loss)(pair, targets[id.x], 1.0 / float(batch.count));
}
