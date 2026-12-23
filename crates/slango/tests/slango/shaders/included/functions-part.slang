implementing field_functions;

public float included(float x) { return x; }

public struct PartShape
{
    public float side;
}

public extension PartShape
{
    public float area() { return side * side; }
    public static float unit(float x) { return x; }
}
