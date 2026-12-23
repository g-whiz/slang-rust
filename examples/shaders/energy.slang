[Differentiable]
float energy(float3 v, float weight)
{
    return weight * dot(v, v);
}
