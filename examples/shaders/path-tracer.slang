static const float PI = 3.14159265;
static const uint MAX_BOUNCES = 4;
static const float SURFACE_OFFSET = 0.001;
static const float FAR = 100.0;
static const float3 CAMERA = float3(0.0, 0.0, 0.99);
static const float FIELD_OF_VIEW = 0.8;
static const float LIGHT_HALF_SIZE = 0.35;
static const float LIGHT_CENTRE_Z = -0.4;
static const uint ROOM = 0;

static const float3 ROOM_NORMALS[6] = {
    float3(0.0, 1.0, 0.0),
    float3(0.0, -1.0, 0.0),
    float3(0.0, 0.0, 1.0),
    float3(0.0, 0.0, -1.0),
    float3(1.0, 0.0, 0.0),
    float3(-1.0, 0.0, 0.0),
};

RWStructuredBuffer<float4> accumulation;
RaytracingAccelerationStructure scene;
uniform uint width;
uniform uint height;
uniform uint sampleIndex;
uniform float sphereRadius;

struct Hit
{
    bool found;
    float distance;
    float3 normal;
    uint instance;
    uint primitive;
};

struct Material
{
    float3 albedo;
    float emission;
};

[raypayload]
struct Payload
{
    float4 hit : read(caller) : write(closesthit, miss);
    uint2 id : read(caller) : write(closesthit);
};

struct SphereAttributes
{
    float3 normal;
};

struct MaterialQuery
{
    float3 position;
    uint instance;
    uint primitive;
    float3 albedo;
    float emission;
};

uint hash(uint value)
{
    uint state = value * 747796405u + 2891336453u;
    uint word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

float random(inout uint state)
{
    state = hash(state);
    return float(state >> 8) * (1.0 / 16777216.0);
}

Material material(uint instance, uint primitive, float3 position)
{
    Material result;
    result.emission = 0.0;
    if (instance != ROOM)
    {
        result.albedo = float3(0.25, 0.45, 0.8);
        return result;
    }
    uint face = primitive / 2;
    result.albedo = float3(0.75, 0.75, 0.75);
    if (face == 4)
    {
        result.albedo = float3(0.75, 0.15, 0.15);
    }
    else if (face == 5)
    {
        result.albedo = float3(0.15, 0.75, 0.15);
    }
    else if (face == 1 && abs(position.x) < LIGHT_HALF_SIZE
        && abs(position.z - LIGHT_CENTRE_Z) < LIGHT_HALF_SIZE)
    {
        result.emission = 1.0;
    }
    return result;
}

bool sphereHit(float3 origin, float3 direction, float tMin, float tMax, out float distance)
{
    distance = 0.0;
    float a = dot(direction, direction);
    float b = dot(origin, direction);
    float c = dot(origin, origin) - sphereRadius * sphereRadius;
    float discriminant = b * b - a * c;
    if (discriminant < 0.0)
    {
        return false;
    }
    float root = sqrt(discriminant);
    float t = (-b - root) / a;
    if (t < tMin || t > tMax)
    {
        t = (-b + root) / a;
        if (t < tMin || t > tMax)
        {
            return false;
        }
    }
    distance = t;
    return true;
}

float3 cosineDirection(float3 normal, inout uint state)
{
    float u = random(state);
    float v = random(state);
    float radius = sqrt(u);
    float angle = 2.0 * PI * v;
    float3 helper = abs(normal.x) > 0.5 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
    float3 tangent = normalize(cross(helper, normal));
    float3 bitangent = cross(normal, tangent);
    return normalize(tangent * (radius * cos(angle)) + bitangent * (radius * sin(angle))
        + normal * sqrt(1.0 - u));
}

interface ITracer
{
    Hit closest(RayDesc ray);
    Material shade(Hit hit, float3 position);
}

struct PipelineTracer : ITracer
{
    Hit closest(RayDesc ray)
    {
        Payload payload;
        TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
        Hit hit;
        hit.found = payload.hit.w >= 0.0;
        hit.distance = payload.hit.w;
        hit.normal = payload.hit.xyz;
        hit.instance = payload.id.x;
        hit.primitive = payload.id.y;
        return hit;
    }

    Material shade(Hit hit, float3 position)
    {
        MaterialQuery query;
        query.position = position;
        query.instance = hit.instance;
        query.primitive = hit.primitive;
        query.albedo = float3(0.0, 0.0, 0.0);
        query.emission = 0.0;
        CallShader(0, query);
        Material result;
        result.albedo = query.albedo;
        result.emission = query.emission;
        return result;
    }
}

struct QueryTracer : ITracer
{
    Hit closest(RayDesc ray)
    {
        RayQuery<RAY_FLAG_NONE> query;
        query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
        float3 sphereNormal = float3(0.0, 0.0, 0.0);
        while (query.Proceed())
        {
            if (query.CandidateType() == CANDIDATE_PROCEDURAL_PRIMITIVE)
            {
                float3 origin = query.CandidateObjectRayOrigin();
                float3 direction = query.CandidateObjectRayDirection();
                float t;
                if (sphereHit(origin, direction, query.RayTMin(), query.CommittedRayT(), t))
                {
                    sphereNormal = normalize(origin + direction * t);
                    query.CommitProceduralPrimitiveHit(t);
                }
            }
        }
        Hit hit;
        hit.found = query.CommittedStatus() != COMMITTED_NOTHING;
        hit.distance = query.CommittedRayT();
        hit.instance = query.CommittedInstanceID();
        hit.primitive = query.CommittedPrimitiveIndex();
        hit.normal = query.CommittedStatus() == COMMITTED_TRIANGLE_HIT
            ? ROOM_NORMALS[hit.primitive / 2]
            : sphereNormal;
        return hit;
    }

    Material shade(Hit hit, float3 position)
    {
        return material(hit.instance, hit.primitive, position);
    }
}

float3 radiance<T : ITracer>(T tracer, RayDesc ray, inout uint state)
{
    float3 colour = float3(0.0, 0.0, 0.0);
    float3 throughput = float3(1.0, 1.0, 1.0);
    for (uint bounce = 0; bounce < MAX_BOUNCES; bounce++)
    {
        Hit hit = tracer.closest(ray);
        if (!hit.found)
        {
            break;
        }
        float3 position = ray.Origin + ray.Direction * hit.distance;
        Material surface = tracer.shade(hit, position);
        if (surface.emission > 0.0)
        {
            colour += throughput * surface.emission;
            break;
        }
        throughput *= surface.albedo;
        ray.Origin = position + hit.normal * SURFACE_OFFSET;
        ray.Direction = cosineDirection(hit.normal, state);
    }
    return colour;
}

void accumulate<T : ITracer>(uint2 pixel, T tracer)
{
    uint state = hash(pixel.x + hash(pixel.y + hash(sampleIndex)));
    float2 jitter = float2(random(state), random(state));
    float2 ndc = (float2(pixel) + jitter) / float2(width, height) * 2.0 - 1.0;
    float aspect = float(width) / float(height);
    RayDesc ray;
    ray.Origin = CAMERA;
    ray.Direction = normalize(float3(ndc.x * FIELD_OF_VIEW * aspect, -ndc.y * FIELD_OF_VIEW, -1.0));
    ray.TMin = 0.0;
    ray.TMax = FAR;
    float3 colour = radiance(tracer, ray, state);
    uint index = pixel.y * width + pixel.x;
    accumulation[index] = accumulation[index] + float4(colour, 1.0);
}

[shader("raygeneration")]
void tracePaths()
{
    PipelineTracer tracer;
    accumulate(DispatchRaysIndex().xy, tracer);
}

[shader("miss")]
void missBlack(inout Payload payload)
{
    payload.hit = float4(0.0, 0.0, 0.0, -1.0);
}

[shader("closesthit")]
void roomHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.hit = float4(ROOM_NORMALS[PrimitiveIndex() / 2], RayTCurrent());
    payload.id = uint2(InstanceID(), PrimitiveIndex());
}

[shader("intersection")]
void sphereIntersect()
{
    float3 origin = ObjectRayOrigin();
    float3 direction = ObjectRayDirection();
    float t;
    if (sphereHit(origin, direction, RayTMin(), RayTCurrent(), t))
    {
        SphereAttributes attributes;
        attributes.normal = normalize(origin + direction * t);
        ReportHit(t, 0, attributes);
    }
}

[shader("closesthit")]
void sphereClosestHit(inout Payload payload, in SphereAttributes attributes)
{
    payload.hit = float4(attributes.normal, RayTCurrent());
    payload.id = uint2(InstanceID(), PrimitiveIndex());
}

[shader("callable")]
void shadeSurface(inout MaterialQuery query)
{
    Material surface = material(query.instance, query.primitive, query.position);
    query.albedo = surface.albedo;
    query.emission = surface.emission;
}

[shader("compute")]
[numthreads(8, 8, 1)]
void traceQueries(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
    {
        return;
    }
    QueryTracer tracer;
    accumulate(id.xy, tracer);
}
