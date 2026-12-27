struct Body
{
    float mass;
};

struct Particle : Body
{
    float speed;
};

StructuredBuffer<Particle> particles;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void move()
{
    results[0] = particles[0].mass + particles[0].speed;
}
