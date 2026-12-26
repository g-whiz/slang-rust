public interface ITint { float tint(float value); }

public struct Plain : ITint { public float tint(float value) { return value; } }
