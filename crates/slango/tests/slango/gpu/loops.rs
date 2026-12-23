//! The tests of the values that a loop carries from one round to the next.

use slango::{AdapterSelection, Buffer, RenderPipelineOptions, TextureFormat};

use crate::common::{Triangles, assert_near, buffer, device_on, load, render_pipeline, texture};

const FUNCTIONS: &str = r"
public float weighted(float4 v, int n)
{
    float s = 0;
    for (int i = 0; i < n; ++i) s += v[i];
    return s;
}

public float unrolled_squares(float4 v)
{
    float s = 0;
    [ForceUnroll] for (int i = 0; i < 4; ++i) s += v[i] * v[i];
    return s;
}

public float squares(float4 v)
{
    float s = 0;
    for (int i = 0; i < 4; ++i) s += v[i] * v[i];
    return s;
}

public float horner(float x, int n)
{
    float r = 1;
    for (int i = 0; i < n; ++i) r = r * x + 1;
    return r;
}

public float indexed(float x, int n)
{
    float r = 0;
    for (int i = 0; i < n; ++i) r += x * float(i);
    return r;
}

public int fibonacci(int n)
{
    int a = 0;
    int b = 1;
    for (int i = 0; i < n; ++i) { int t = a + b; a = b; b = t; }
    return a;
}

public int greatest_divisor(int a, int b)
{
    while (b != 0) { int t = a % b; a = b; b = t; }
    return a;
}

public float counter_first(float4 v, int n)
{
    int i = 0;
    float s = 0;
    while (i < n) { s += v[i]; i++; }
    return s;
}

public float in_an_array(float4 v, int n)
{
    float s[1];
    s[0] = 0;
    for (int i = 0; i < n; ++i) s[0] += v[i];
    return s[0];
}
";

#[test]
fn functions_with_a_loop_return_the_values_that_the_loop_computes() -> slango::Result<()> {
    let module = load(&device_on(AdapterSelection::Default), FUNCTIONS);
    let v = [1.0_f32, 10.0, 100.0, 1000.0];
    let mut results = Vec::new();
    for name in ["weighted", "counter_first", "in_an_array"] {
        let function = module.function(name)?;
        let result = function.call().set("v", v).set("n", 3_i32).evaluate()?;
        results.push((name, result.read()?));
    }
    for name in ["unrolled_squares", "squares"] {
        let result = module.function(name)?.call().set("v", v).evaluate()?;
        results.push((name, result.read()?));
    }
    for name in ["horner", "indexed"] {
        let function = module.function(name)?;
        let result = function
            .call()
            .set("x", 2.0_f32)
            .set("n", 3_i32)
            .evaluate()?;
        results.push((name, result.read()?));
    }
    let expected: [(&str, Vec<f32>); 7] = [
        ("weighted", vec![111.0]),
        ("counter_first", vec![111.0]),
        ("in_an_array", vec![111.0]),
        ("unrolled_squares", vec![1_010_101.0]),
        ("squares", vec![1_010_101.0]),
        ("horner", vec![15.0]),
        ("indexed", vec![6.0]),
    ];
    assert_eq!(results, expected);
    Ok(())
}

#[test]
fn functions_whose_loop_carries_two_values_return_the_right_one() -> slango::Result<()> {
    let module = load(&device_on(AdapterSelection::Default), FUNCTIONS);
    let fibonacci = module.function("fibonacci")?;
    let divisor = module.function("greatest_divisor")?;
    let results = [
        fibonacci.call().set("n", 6_i32).evaluate::<i32>()?.read()?,
        divisor
            .call()
            .set("a", 54_i32)
            .set("b", 24_i32)
            .evaluate::<i32>()?
            .read()?,
    ];
    assert_eq!(results, [[8], [6]]);
    Ok(())
}

/// Kernels whose loop carries one value, `s`, reads an element that holds 60
/// before the loop, and overwrites it with 0. The first round makes `s` 62,
/// which ends the loop. The element is one of a buffer, of a local array,
/// and of the memory of the thread group.
const OVERWRITTEN: &str = r#"
RWStructuredBuffer<float> values;
uniform int place;
groupshared float shared_value;

[shader("compute")]
[numthreads(1, 1, 1)]
void in_a_buffer()
{
    float s = 1;
    while (s < 50) { float old = values[1]; values[1] = 0; s = s + old + 1; }
    values[0] = s;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void in_an_array()
{
    float t[2] = { 0, values[1] };
    float s = 1;
    while (s < 50) { float old = t[place]; t[place] = 0; s = s + old + 1; }
    values[0] = s;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void in_the_group()
{
    shared_value = values[1];
    float s = 1;
    while (s < 50) { float old = shared_value; shared_value = 0; s = s + old + 1; }
    values[0] = s;
}
"#;

#[test]
fn a_loop_that_overwrites_the_element_it_read_keeps_the_value_it_read() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let module = load(device, OVERWRITTEN);
    let mut results = Vec::new();
    for name in ["in_a_buffer", "in_an_array", "in_the_group"] {
        let values = buffer(device, &[0.0_f32, 60.0]);
        let mut call = module.kernel(name)?.call();
        call.bind("values", &values);
        if name == "in_an_array" {
            call.set("place", 1_i32);
        }
        call.dispatch([1, 1, 1])?;
        results.push((name, values.read()?[0]));
    }
    assert_eq!(
        results,
        [
            ("in_a_buffer", 62.0),
            ("in_an_array", 62.0),
            ("in_the_group", 62.0)
        ]
    );
    Ok(())
}

/// A kernel in which each thread adds its value to one sum. The loop carries
/// the value that the last exchange found, and starts from a wrong guess.
const EXCHANGE: &str = r#"
StructuredBuffer<float> values;
RWStructuredBuffer<uint> total;

[shader("compute")]
[numthreads(8, 1, 1)]
void add(uint3 id : SV_DispatchThreadID)
{
    uint old = 0;
    for (;;)
    {
        uint seen;
        InterlockedCompareExchange(total[0], old, asuint(asfloat(old) + values[id.x]), seen);
        if (seen == old) break;
        old = seen;
    }
}
"#;

#[test]
fn a_loop_that_carries_the_result_of_a_compare_exchange_adds_every_value() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let values: Vec<f32> = (1_u8..=64).map(f32::from).collect();
    let values = Buffer::from_slice(device, &values)?;
    let total = buffer(device, &[1000.0_f32.to_bits()]);
    load(device, EXCHANGE)
        .kernel("add")?
        .call()
        .bind("values", &values)
        .bind("total", &total)
        .dispatch([64, 1, 1])?;
    let total: Vec<f32> = total.read()?.into_iter().map(f32::from_bits).collect();
    assert_eq!(total, [3080.0]);
    Ok(())
}

/// Both entry points add up the numbers below `count`, the vertex entry
/// point in quarters for the red channel and the fragment entry point in
/// halves for the green one.
const STAGES: &str = r#"
struct VIn { float3 position : POSITION; float4 colour : COLOR; };
struct VOut { float4 position : SV_Position; float4 colour : COLOR; };
uniform int count;

[shader("vertex")]
VOut vsMain(VIn input)
{
    float s = 0;
    for (int i = 0; i < count; ++i) s += input.colour.x * float(i);
    VOut output;
    output.position = float4(input.position, 1.0);
    output.colour = float4(s, input.colour.yzw);
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    float s = 0;
    for (int i = 0; i < count; ++i) s += input.colour.y * float(i);
    return float4(input.colour.x, s, input.colour.zw);
}
"#;

#[test]
fn a_loop_in_each_render_stage_gives_the_right_colour() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let pipeline = render_pipeline(device, STAGES, &RenderPipelineOptions::default());
    let corners = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let triangle = Triangles::new(device, &[(corners, [0.25, 0.5, 0.0, 1.0])]);
    let target = texture(device, [4, 4], TextureFormat::Rgba8Unorm);
    pipeline
        .draw()
        .set("count", 2_i32)
        .vertex("input.position", &triangle.positions)
        .vertex("input.colour", &triangle.colours)
        .target(&target)
        .clear([0.0, 0.0, 1.0, 1.0])
        .submit(triangle.vertices, 1)?;
    for pixel in target.read()? {
        assert_near(pixel, [64, 128, 0, 255], 1, "a pixel of the triangle");
    }
    Ok(())
}
