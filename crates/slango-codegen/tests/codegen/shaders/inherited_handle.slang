struct Body
{
    float mass;
};

struct Particle : Body
{
    float speed;
};

uniform DescriptorHandle<StructuredBuffer<Particle>> entries;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void move()
{
    results[0] = (*entries)[0].mass + (*entries)[0].speed;
}
