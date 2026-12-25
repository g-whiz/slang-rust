//! The tests of the backward derivatives of functions, with the cases that
//! the tests of the other device types run on their devices.

use std::fs;

use slango::{AdapterSelection, Device, ErrorKind, Function, Tensor};

use super::function::{assert_invalid, counting, importing_module};
use crate::common::{buffer, device_on, load};

const BY_HAND: &str = r"
[Differentiable]
float polynomial(float x, no_diff float y)
{
    float result = 1.0;
    [MaxIters(3)]
    for (int i = 0; i < 3; i++) { result = result * x + y; }
    return result;
}
[Differentiable]
float[2] transform(float2x3 m, float3 v, float w[2])
{
    float result[2];
    result[0] = dot(m[0], v) * w[0];
    result[1] = dot(m[1], v) * w[1];
    return result;
}
[Differentiable]
void advance(float w, inout float y, out float2 s, out int n)
{
    s = float2(w * y, w);
    y = y * y * w;
    n = 3;
}
";

/// Returns a tensor of the elements `data` in the shape `shape` with a
/// gradient of zeros, and that gradient.
pub(super) fn with_gradient(
    device: &Device,
    shape: &[usize],
    data: &[f32],
) -> slango::Result<[Tensor<f32>; 2]> {
    let gradient = Tensor::zeroed(device, shape)?;
    let tensor = Tensor::from_slice(device, shape, data)?.attach_gradient(&gradient)?;
    Ok([tensor, gradient])
}

/// Checks on `device` the derivatives of functions with a loop, a `no_diff`
/// parameter, a vector, a matrix, arrays, and `out` and `inout` parameters
/// against values that were computed by hand.
pub(super) fn assert_gradients_match_values_by_hand(device: &Device) -> slango::Result<()> {
    let module = load(device, BY_HAND);

    let polynomial = module.function("polynomial")?;
    let [x, slope] = with_gradient(device, &[2], &[2.0, 1.0])?;
    let cotangent = Tensor::from_slice(device, &[2], &[1.0_f32, 10.0])?;
    let mut call = polynomial.call();
    call.tensor("x", &x).set("y", 0.5_f32).cotangent(&cotangent);
    call.backward()?;
    assert_eq!(slope.read()?, [14.5, 45.0]);
    call.backward()?;
    assert_eq!(slope.read()?, [29.0, 90.0]);
    assert_eq!(x.read()?, [2.0, 1.0]);

    let [m, of_m] = with_gradient(device, &[2, 3], &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0])?;
    let [v, of_v] = with_gradient(device, &[3], &[1.0, -1.0, 2.0])?;
    let [w, of_w] = with_gradient(device, &[2], &[3.0, 5.0])?;
    let cotangent = Tensor::from_slice(device, &[2], &[1.0_f32, 2.0])?;
    module
        .function("transform")?
        .call()
        .tensor("m", &m)
        .tensor("v", &v)
        .tensor("w", &w)
        .cotangent(&cotangent)
        .backward()?;
    assert_eq!(of_m.read()?, [3.0, -3.0, 6.0, 10.0, -10.0, 20.0]);
    assert_eq!(of_v.read()?, [43.0, 56.0, 69.0]);
    assert_eq!(of_w.read()?, [5.0, 22.0]);

    assert_gradients_of_outputs_match_values_by_hand(device, &module.function("advance")?)
}

/// Checks the derivatives of `advance`, first with cotangents for both outputs
/// of type `float`, then without one for the `out` parameter and with a tensor
/// for that of type `int`, and then without one for the `inout` parameter.
fn assert_gradients_of_outputs_match_values_by_hand(
    device: &Device,
    advance: &Function,
) -> slango::Result<()> {
    let [w, of_w] = with_gradient(device, &[], &[3.0])?;
    let y = Tensor::from_slice(device, &[2], &[2.0_f32, 5.0])?;
    let of_y = Tensor::from_slice(device, &[2], &[1.0_f32, 10.0])?;
    let s = Tensor::<f32>::zeroed(device, &[2, 2])?;
    let of_s = Tensor::from_slice(device, &[2, 2], &[7.0_f32, 100.0, 0.0, 1000.0])?;
    let y_with_gradient = y.attach_gradient(&of_y)?;
    advance
        .call()
        .tensor("w", &w)
        .tensor("y", &y_with_gradient)
        .tensor("s", &s.attach_gradient(&of_s)?)
        .backward()?;
    assert_eq!(of_w.read()?, [7.0 * 2.0 + 100.0 + 4.0 + 1000.0 + 250.0]);
    assert_eq!(of_y.read()?, [7.0 * 3.0 + 12.0, 10.0 * 30.0]);
    assert_eq!(of_s.read()?, [7.0, 100.0, 0.0, 1000.0]);
    assert_eq!(y.read()?, [2.0, 5.0]);
    assert_eq!(s.read()?, [0.0; 4]);

    of_w.fill(0.0)?;
    of_y.write(&[1.0, 1.0])?;
    let n = Tensor::<i32>::zeroed(device, &[2])?;
    advance
        .call()
        .tensor("w", &w)
        .tensor("y", &y_with_gradient)
        .tensor("n", &n)
        .backward()?;
    assert_eq!(of_w.read()?, [29.0]);
    assert_eq!(of_y.read()?, [12.0, 30.0]);
    assert_eq!(n.read()?, [0, 0]);

    of_w.fill(0.0)?;
    advance
        .call()
        .tensor("w", &w)
        .tensor("y", &y)
        .tensor("s", &s.attach_gradient(&of_s)?)
        .backward()?;
    assert_eq!(of_w.read()?, [7.0 * 2.0 + 100.0 + 1000.0]);
    assert_eq!(y.read()?, [2.0, 5.0]);
    Ok(())
}

#[test]
fn gradients_match_values_by_hand() -> slango::Result<()> {
    assert_gradients_match_values_by_hand(&device_on(AdapterSelection::Default))
}

const GLOBALS: &str = r"
StructuredBuffer<float> table;
cbuffer settings { float scale; }
[Differentiable]
float looked_up(float x, int i) { return x * no_diff(table[i]) * scale; }
";

/// Checks on `device` the derivative of a function that reads a global buffer
/// and a field of a global `cbuffer`.
pub(super) fn assert_a_derivative_reads_global_parameters(device: &Device) -> slango::Result<()> {
    let looked_up = load(device, GLOBALS).function("looked_up")?;
    let [x, gradient] = with_gradient(device, &[3], &[1.0, 1.0, 1.0])?;
    let i = Tensor::from_slice(device, &[3], &[2_i32, 0, 1])?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    looked_up
        .call()
        .tensor("x", &x)
        .tensor("i", &i)
        .bind("table", &buffer(device, &[2.0_f32, 3.0, 4.0]))
        .set("settings.scale", 5.0_f32)
        .cotangent(&one)
        .backward()?;
    assert_eq!(gradient.read()?, [20.0, 10.0, 15.0]);
    Ok(())
}

#[test]
fn a_derivative_reads_global_parameters() -> slango::Result<()> {
    assert_a_derivative_reads_global_parameters(&device_on(AdapterSelection::Default))
}

const CONTENDED: &str = r"
[Differentiable] float scaled(float w, float x) { return w * x; }
[Differentiable] float weighed(float3 w, float3 x) { return dot(w, x); }
[Differentiable] float picked(float w[63], int i) { return w[i] * 2.0; }
[Differentiable] float picked_of_more(float w[64], int i) { return w[i] * 2.0; }
";

/// Checks on `device` that every element of a call, over many thread groups
/// and past the end of the last whole one, adds its derivative to the
/// gradients that all elements share, also for an array one element too large
/// for the merge of a group. Every sum is an integer that `f32` holds exactly.
pub(super) fn assert_a_gradient_is_the_sum_over_the_elements_that_read_it(
    device: &Device,
) -> slango::Result<()> {
    const COUNT: u16 = 64 * 500 + 7;
    let count = usize::from(COUNT);
    let module = load(device, CONTENDED);
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;

    let data: Vec<f32> = (0..COUNT).map(|i| f32::from(i % 8)).collect();
    let x = Tensor::from_slice(device, &[count], &data)?;
    let [w, of_w] = with_gradient(device, &[], &[3.0])?;
    module
        .function("scaled")?
        .call()
        .tensor("w", &w)
        .tensor("x", &x)
        .cotangent(&one)
        .backward()?;
    assert_eq!(of_w.read()?, [data.iter().sum::<f32>()]);

    let components: Vec<f32> = (0..7_u8).cycle().take(3 * count).map(f32::from).collect();
    let x = Tensor::from_slice(device, &[count, 3], &components)?;
    let [w, of_w] = with_gradient(device, &[3], &[1.0, 2.0, 3.0])?;
    module
        .function("weighed")?
        .call()
        .tensor("w", &w)
        .tensor("x", &x)
        .cotangent(&one)
        .backward()?;
    let sums = [0, 1, 2].map(|first| components.iter().skip(first).step_by(3).sum::<f32>());
    assert_eq!(of_w.read()?, sums);

    for (name, len) in [("picked", 63_u16), ("picked_of_more", 64)] {
        let indexes: Vec<i32> = (0..COUNT).map(|i| i32::from(i % len)).collect();
        let i = Tensor::from_slice(device, &[count], &indexes)?;
        let [w, of_w] = with_gradient(device, &[len.into()], &vec![1.0; len.into()])?;
        module
            .function(name)?
            .call()
            .tensor("w", &w)
            .tensor("i", &i)
            .cotangent(&one)
            .backward()?;
        let readers = |element| COUNT / len + u16::from(element < COUNT % len);
        let expected: Vec<f32> = (0..len)
            .map(|element| 2.0 * f32::from(readers(element)))
            .collect();
        assert_eq!(of_w.read()?, expected, "{name}");
    }
    Ok(())
}

#[test]
fn a_gradient_is_the_sum_over_the_elements_that_read_it() -> slango::Result<()> {
    assert_a_gradient_is_the_sum_over_the_elements_that_read_it(&device_on(
        AdapterSelection::Default,
    ))
}

/// The threads of one group add to several places here, because the shape of
/// the call is `[50, 3]` and `w` has a value for each column.
#[test]
fn a_broadcast_argument_gets_the_sum_along_each_stretched_dimension() -> slango::Result<()> {
    const ROWS: u8 = 50;
    let device = &device_on(AdapterSelection::Default);
    let scaled = load(device, CONTENDED).function("scaled")?;
    let shape = [ROWS.into(), 3];
    let [w, of_w] = with_gradient(device, &[3], &[1.0, 2.0, 3.0])?;
    let x = counting(device, &shape)?;
    let of_x = Tensor::zeroed(device, &shape)?;
    let rows: Vec<f32> = (0..ROWS).map(f32::from).collect();
    let cotangent = Tensor::from_slice(device, &[ROWS.into(), 1], &rows)?;
    scaled
        .call()
        .tensor("w", &w)
        .tensor("x", &x.attach_gradient(&of_x)?)
        .cotangent(&cotangent)
        .backward()?;
    let expected = [1.0, 2.0, 3.0].map(|first| {
        rows.iter()
            .map(|row| row * (3.0 * row + first))
            .sum::<f32>()
    });
    assert_eq!(of_w.read()?, expected);
    let expected: Vec<f32> = rows
        .iter()
        .flat_map(|row| [1.0, 2.0, 3.0].map(|w| w * row))
        .collect();
    assert_eq!(of_x.read()?, expected);
    Ok(())
}

#[test]
fn a_view_of_a_tensor_writes_into_the_same_view_of_its_gradient() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let weighed = load(device, CONTENDED).function("weighed")?;
    let [w, of_w] = with_gradient(device, &[4, 2], &[1.0; 8])?;
    let view = w.slice(0, 1..4)?.permute(&[1, 0])?.slice(0, 1..2)?;
    let x = counting(device, &[2, 3])?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    weighed
        .call()
        .tensor("w", &view)
        .tensor("x", &x)
        .cotangent(&one)
        .backward()?;
    assert_eq!(of_w.read()?, [0.0, 0.0, 0.0, 5.0, 0.0, 7.0, 0.0, 9.0]);
    let gradient = view.gradient().expect("a view keeps the gradient");
    assert_eq!(gradient.shape(), view.shape());
    assert_eq!(gradient.read()?, [5.0, 7.0, 9.0]);
    Ok(())
}

#[test]
fn a_gradient_of_another_layout_gets_each_derivative_at_its_own_place() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let weighed = load(device, CONTENDED).function("weighed")?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    let whole = Tensor::zeroed(device, &[4, 2])?;
    let transposed = whole.slice(0, 1..4)?.permute(&[1, 0])?;
    let w = counting(device, &[2, 3])?.attach_gradient(&transposed)?;
    weighed
        .call()
        .tensor("w", &w)
        .tensor("x", &counting(device, &[2, 3])?)
        .cotangent(&one)
        .backward()?;
    assert_eq!(whole.read()?, [0.0, 0.0, 1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
    Ok(())
}

#[test]
fn a_reshaped_or_stretched_view_writes_into_the_gradient_of_its_tensor() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let weighed = load(device, CONTENDED).function("weighed")?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    let x = counting(device, &[4, 3])?;
    let run = |w: &Tensor<f32>, x: &Tensor<f32>| {
        weighed
            .call()
            .tensor("w", w)
            .tensor("x", x)
            .cotangent(&one)
            .backward()
    };

    let whole = Tensor::zeroed(device, &[8])?;
    let flat = counting(device, &[6])?.attach_gradient(&whole.slice(0, 1..7)?)?;
    run(&flat.reshape(&[2, 3])?, &x.slice(0, 1..3)?)?;
    assert_eq!(whole.read()?, [0.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 0.0]);

    let whole = Tensor::zeroed(device, &[3, 2])?;
    let column = whole.permute(&[1, 0])?.slice(0, 1..2)?;
    let row = counting(device, &[1, 3])?.attach_gradient(&column)?;
    run(&row.broadcast_to(&[4, 3])?, &x)?;
    assert_eq!(whole.read()?, [0.0, 22.0, 0.0, 26.0, 0.0, 30.0]);
    Ok(())
}

const SMOOTH: &str = r"
[Differentiable]
float smooth(float3 x)
{
    float result = sin(x.x) * exp(0.5 * x.y);
    [MaxIters(4)]
    for (int i = 0; i < 4; i++)
    {
        if (i % 2 == 0) { result = result * x.z + x.x; }
        else { result = result / (1.0 + x.y * x.y); }
    }
    return result;
}
";

#[test]
fn gradients_match_finite_differences() -> slango::Result<()> {
    const STEP: f32 = 1.0 / 128.0;
    let device = &device_on(AdapterSelection::Default);
    let smooth = load(device, SMOOTH).function("smooth")?;
    let points = [
        [0.3_f32, 0.7, 1.1],
        [-1.2, 0.4, 0.6],
        [2.0, -0.9, -0.5],
        [0.0, 0.0, 1.5],
    ];
    let shape = [points.len(), 3];
    let [x, gradient] = with_gradient(device, &shape, points.as_flattened())?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    smooth.call().tensor("x", &x).cotangent(&one).backward()?;
    let gradient = gradient.read()?;
    for component in 0..3 {
        let [above, below] = [STEP, -STEP].map(|step| {
            let mut moved = points;
            for point in &mut moved {
                point[component] += step;
            }
            let x = Tensor::from_slice(device, &shape, moved.as_flattened())?;
            smooth.call().tensor("x", &x).evaluate::<f32>()?.read()
        });
        for (point, (above, below)) in above?.iter().zip(below?).enumerate() {
            let difference = (above - below) / (2.0 * STEP);
            let derivative = gradient[3 * point + component];
            assert!(
                (difference - derivative).abs() < 0.002,
                "the derivative with respect to the component {component} at the point {point} is {derivative}, and the difference gives {difference}"
            );
        }
    }
    Ok(())
}

const DESCENT: &str = r"
[Differentiable]
float error(float slope, float x, float y)
{
    float difference = slope * x - y;
    return difference * difference;
}
void descend(inout float value, float gradient, float rate) { value -= rate * gradient; }
";

/// Checks on `device` that repeated runs of `fill`, `backward`, and an update
/// in place over the same buffers reach the parameter that the host computes
/// in each step.
pub(super) fn assert_a_loop_of_gradient_descent_matches_the_same_loop_on_the_host(
    device: &Device,
) -> slango::Result<()> {
    const RATE: f32 = 1.0 / 64.0;
    let module = load(device, DESCENT);
    let [error, descend] = [module.function("error")?, module.function("descend")?];
    let points = [(1.0_f32, 2.0_f32), (2.0, 5.0), (3.0, 5.0)];
    let x = Tensor::from_slice(device, &[3], &points.map(|(x, _)| x))?;
    let y = Tensor::from_slice(device, &[3], &points.map(|(_, y)| y))?;
    let [slope, gradient] = with_gradient(device, &[], &[0.0])?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    let mut expected = 0.0_f32;
    for step in 0..10 {
        gradient.fill(0.0)?;
        error
            .call()
            .tensor("slope", &slope)
            .tensor("x", &x)
            .tensor("y", &y)
            .cotangent(&one)
            .backward()?;
        descend
            .call()
            .tensor("value", &slope)
            .tensor("gradient", &gradient)
            .set("rate", RATE)
            .run()?;
        let sum: f32 = points
            .iter()
            .map(|(x, y)| 2.0 * (expected * x - y) * x)
            .sum();
        expected -= RATE * sum;
        let found = slope.read()?[0];
        assert!(
            (found - expected).abs() < 1e-5,
            "step {step}: the slope is {found}, and the host computes {expected}"
        );
    }
    Ok(())
}

#[test]
fn a_loop_of_gradient_descent_matches_the_same_loop_on_the_host() -> slango::Result<()> {
    assert_a_loop_of_gradient_descent_matches_the_same_loop_on_the_host(&device_on(
        AdapterSelection::Default,
    ))
}

#[test]
fn a_gradient_that_does_not_fit_its_tensor_is_refused() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let x = counting(device, &[2, 3])?;
    let refused = |tensor: &Tensor<f32>, gradient: &Tensor<f32>, text| {
        let error = tensor.attach_gradient(gradient).expect_err("no fit");
        assert_invalid(&error, text);
    };
    refused(&x, &Tensor::zeroed(device, &[3, 2])?, "the shape [3, 2]");
    let elsewhere = Tensor::zeroed(&device_on(AdapterSelection::Default), &[2, 3])?;
    refused(&x, &elsewhere, "another device");
    refused(
        &x.slice(0, 0..1)?,
        &x.slice(0, 1..2)?,
        "the buffer of the tensor",
    );

    let transposed = Tensor::zeroed(device, &[3, 2])?.permute(&[1, 0])?;
    let error = x
        .attach_gradient(&transposed)?
        .reshape(&[6])
        .expect_err("the gradient has gaps");
    assert_invalid(&error, "the view of the gradient fails");
    Ok(())
}

#[test]
fn a_tensor_keeps_one_gradient_that_no_write_changes() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let [inner, _] = with_gradient(device, &[2], &[5.0, 6.0])?;
    let x = counting(device, &[2])?;
    assert!(x.gradient().is_none());
    let x = x.attach_gradient(&inner)?;
    x.write(&[7.0, 8.0])?;
    x.fill(9.0)?;
    let gradient = x.clone().gradient().cloned().expect("a gradient");
    assert_eq!(gradient.read()?, [5.0, 6.0]);
    assert!(gradient.gradient().is_none());
    Ok(())
}

const REFUSED: &str = r"
[Differentiable] float square(float x) { return x * x; }
float plain(float x) { return x; }
[Differentiable] float both(float x, float y) { return x * y; }
[ForwardDerivative(forward_d)] float forward_only(float x) { return x; }
DifferentialPair<float> forward_d(DifferentialPair<float> x) { return x; }
";

#[test]
fn a_derivative_that_no_call_can_compute_is_refused() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let module = load(device, REFUSED);
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    let [x, gradient] = with_gradient(device, &[], &[3.0])?;
    let square = module.function("square")?;

    let mut call = square.call();
    call.tensor("x", &x).cotangent(&one);
    let error = call.run().expect_err("a run takes no cotangent");
    assert_invalid(&error, "gives a cotangent, which only `backward` takes");
    let error = call
        .evaluate::<f32>()
        .expect_err("a run takes no cotangent");
    assert_invalid(&error, "gives a cotangent, which only `backward` takes");
    let result = Tensor::zeroed(device, &[])?;
    let error = call
        .result(&result)
        .backward()
        .expect_err("a derivative gives no result");
    assert_invalid(&error, "a tensor for the result, which `backward` does not");

    let error = module
        .function("plain")?
        .call()
        .tensor("x", &x)
        .cotangent(&one)
        .backward()
        .expect_err("no derivative");
    assert_invalid(&error, "has no attribute `[Differentiable]`");

    let y = one.attach_gradient(&gradient)?;
    let error = module
        .function("both")?
        .call()
        .tensor("x", &x)
        .tensor("y", &y)
        .cotangent(&result)
        .backward()
        .expect_err("two gradients share a buffer");
    assert_invalid(
        &error,
        "for the gradient of the parameter `x` and for the gradient of the parameter `y`",
    );

    let error = module
        .function("forward_only")?
        .call()
        .tensor("x", &x)
        .cotangent(&one)
        .backward()
        .expect_err("Slang generates no backward derivative");
    assert_eq!(error.kind(), ErrorKind::Compile, "{error}");
    assert_eq!(gradient.read()?, [0.0]);

    square.call().tensor("x", &x).cotangent(&one).backward()?;
    assert_eq!(gradient.read()?, [6.0]);
    Ok(())
}

/// A run of the function itself needs no import after the lookup, and neither
/// does a derivative after the first one, which the shape `[2]` gives a kernel
/// of its own.
#[test]
fn the_first_derivative_reads_the_imported_files_again_with_wgpu_only() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let [path, dependency] = importing_module("function_derivative_reads_again");
    fs::write(
        &path,
        "import dependency;\n[Differentiable] float outer(float x) { return inner(x); }\n",
    )
    .expect("the module is written");
    let inner = |body: &str| {
        let text = format!("[Differentiable] public float inner(float x) {{ return {body}; }}\n");
        fs::write(&dependency, text).expect("the import is written");
    };
    inner("3.0 * x");
    let outer = device.load_module(&path)?.function("outer")?;
    let [x, gradient] = with_gradient(device, &[], &[1.0])?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    let mut call = outer.call();
    call.tensor("x", &x).cotangent(&one);

    inner("missing");
    let outcome = call.backward();
    if cfg!(feature = "wgpu") {
        let error = outcome.expect_err("the imported file no longer compiles");
        assert_eq!(error.kind(), ErrorKind::Compile, "{error}");
        inner("3.0 * x");
        call.backward()?;
    } else {
        outcome?;
    }
    assert_eq!(gradient.read()?, [3.0]);

    fs::remove_file(&dependency).expect("the import is removed");
    let [x, gradient] = with_gradient(device, &[2], &[1.0, 2.0])?;
    outer.call().tensor("x", &x).cotangent(&one).backward()?;
    assert_eq!(gradient.read()?, [3.0, 3.0]);
    Ok(())
}
