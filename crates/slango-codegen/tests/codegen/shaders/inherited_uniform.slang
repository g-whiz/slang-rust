struct Body
{
    float mass;
};

struct Particle : Body
{
    float speed;
};

uniform Particle particle;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void move()
{
    results[0] = particle.mass + particle.speed;
}
