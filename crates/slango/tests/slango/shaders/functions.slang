module field_functions;

__include "included/functions-part.slang";
import "functions-imported.slang";

StructuredBuffer<float> gain;
RWStructuredBuffer<float> output;

public float energy(float3 v, float weight) { return weight * dot(v, v); }

public float lerp(float x) { return 2.0 * x; }
public float shared(float x) { return gain[0] * x; }

namespace noise
{
    public float value(float2 at) { return at.x + at.y; }
}

public struct Shape
{
    public float side;
    public float area() { return side * side; }
    public static float unit(float x) { return 4.0 * x; }
}

public extension Shape
{
    public float perimeter() { return 4.0 * side; }
    public static float corner(float x) { return x; }
}

public T same<T>(T x) { return x; }

public float twice(float x) { return x * 2.0; }
public int twice(int x) { return x * 2; }

public float side_of(Shape shape) { return shape.side; }
public bool positive(float x) { return x > 0.0; }
public void flag(out bool set) { set = true; }
public float amplify(float gain) { return gain; }

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uint3 id : SV_DispatchThreadID)
{
    output[id.x] = gain[0] * imported_only(1.0);
}
