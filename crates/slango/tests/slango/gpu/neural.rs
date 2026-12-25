//! The tests of the module `slang.neural` on a device with the option
//! `DeviceOptions::neural`, with a network of two layers.
//!
//! The network takes two numbers and gives one: a layer of two outputs with
//! the hyperbolic tangent as its activation, and a layer of one output. Its
//! nine parameters are the weights of each layer, row by row, before its
//! biases.
//!
//! The tests of the CPU and CUDA devices call the helpers of this module.

#[cfg(not(target_os = "windows"))]
use slango::ErrorKind;
#[cfg(any(not(target_os = "windows"), feature = "cuda"))]
use slango::{Adam, AdamOptions};
use slango::{Buffer, Device, Result};

#[cfg(not(target_os = "windows"))]
use super::adam::assert_steps_match_the_rule_on_the_host;
#[cfg(any(not(target_os = "windows"), feature = "cuda"))]
use super::gradient::with_gradient;
#[cfg(not(target_os = "windows"))]
use crate::common::device_with;
use crate::common::kernel;

const NETWORK: &str = r"
import slang.neural;

typealias Address = PointerAddress<float>;
typealias V2 = InlineVector<float, 2>;
typealias V1 = InlineVector<float, 1>;
typealias First = FFLayer<float, V2, V2, LinearLayout, TanhActivation<float>>;
typealias Second = FFLayer<float, V2, V1, LinearLayout, IdentityActivation<float>>;

[Differentiable]
V1 network(Address parameters, V2 input, First first, Second second)
{
    let hidden = first.eval<Address>(input, parameters.getOffset(0));
    return second.eval<Address>(hidden, parameters.getOffset(First::ParameterCount));
}

V2 point(StructuredBuffer<float> input)
{
    float values[2] = { input[0], input[1] };
    return V2(values);
}

StructuredBuffer<float> input;
";

const FORWARD: &str = r#"
uniform Address weights;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void forward()
{
    output[0] = network(weights, point(input), First(), Second())[0];
}
"#;

#[cfg(any(not(target_os = "windows"), feature = "cuda"))]
const BACKWARD: &str = r#"
uniform float* weights;
uniform float* gradients;

[shader("compute")]
[numthreads(1, 1, 1)]
void backward()
{
    let pair = DifferentialPtrPair<Address>(Address(weights), Address(gradients));
    var inputs = diffPair(point(input));
    bwd_diff(network)(pair, inputs, First(), Second(), V1(1.0));
}
"#;

/// Each of the four threads of a group adds the gradient of one point to the
/// same parameters.
#[cfg(any(not(target_os = "windows"), feature = "cuda"))]
const TRAIN: &str = r#"
uniform float* weights;
uniform float* gradients;
StructuredBuffer<float> targets;
RWStructuredBuffer<float> losses;

[shader("compute")]
[numthreads(4, 1, 1)]
void train(uint3 id : SV_DispatchThreadID)
{
    float values[2] = { input[2 * id.x], input[2 * id.x + 1] };
    let at = V2(values);
    float error = network(Address(weights), at, First(), Second())[0] - targets[id.x];
    losses[id.x] = error * error;
    let pair = DifferentialPtrPair<Address>(Address(weights), Address(gradients));
    var inputs = diffPair(at);
    bwd_diff(network)(pair, inputs, First(), Second(), V1(2.0 * error));
}
"#;

const PARAMETERS: [f32; 9] = [0.5, -0.25, 0.75, 0.3, 0.1, -0.2, -1.5, 0.8, 0.4];
const INPUT: [f32; 2] = [0.6, -0.9];

/// Returns the output of the network for `parameters`.
fn network(parameters: [f64; 9]) -> f64 {
    let [x, y] = INPUT.map(f64::from);
    let hidden = |row: usize| {
        (parameters[2 * row] * x + parameters[2 * row + 1] * y + parameters[4 + row]).tanh()
    };
    parameters[6] * hidden(0) + parameters[7] * hidden(1) + parameters[8]
}

/// Checks that the network that the shader builds from the layers of
/// `slang.neural` gives the output that the same network gives on the host.
pub(super) fn assert_a_network_of_two_layers_runs(device: &Device) -> Result<()> {
    let forward = kernel(device, &format!("{NETWORK}{FORWARD}"), "forward");
    let weights = Buffer::from_slice(device, &PARAMETERS)?;
    let input = Buffer::from_slice(device, &INPUT)?;
    let output = Buffer::<f32>::zeroed(device, 1)?;
    forward
        .call()
        .address("weights.ptr", &weights)
        .bind("input", &input)
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    let result = f64::from(output.read()?[0]);
    let expected = network(PARAMETERS.map(f64::from));
    assert!(
        (result - expected).abs() < 1e-5,
        "{result} against {expected}"
    );
    Ok(())
}

/// Checks that the gradient of each parameter of the network that the
/// backward pass of the layers accumulates equals its central difference on
/// the host.
#[cfg(any(not(target_os = "windows"), feature = "cuda"))]
pub(super) fn assert_the_gradients_of_a_network_match_central_differences(
    device: &Device,
) -> Result<()> {
    const STEP: f64 = 1e-4;
    let backward = kernel(device, &format!("{NETWORK}{BACKWARD}"), "backward");
    let weights = Buffer::from_slice(device, &PARAMETERS)?;
    let gradients = Buffer::<f32>::zeroed(device, PARAMETERS.len())?;
    let input = Buffer::from_slice(device, &INPUT)?;
    backward
        .call()
        .address("weights", &weights)
        .address("gradients", &gradients)
        .bind("input", &input)
        .dispatch([1, 1, 1])?;
    let gradients = gradients.read()?;
    for (index, gradient) in gradients.iter().enumerate() {
        let moved = |step: f64| {
            let mut parameters = PARAMETERS.map(f64::from);
            parameters[index] += step;
            network(parameters)
        };
        let expected = (moved(STEP) - moved(-STEP)) / (2.0 * STEP);
        assert!(
            (f64::from(*gradient) - expected).abs() < 1e-4,
            "the gradient {index} of {gradients:?} against {expected}"
        );
    }
    Ok(())
}

/// Checks that a loop of a backward pass, which writes the gradient of a
/// tensor through its address, and `Adam::step` fits the network to the
/// product of its two inputs at four points, which no single layer fits.
#[cfg(any(not(target_os = "windows"), feature = "cuda"))]
pub(super) fn assert_an_optimizer_trains_a_network(device: &Device) -> Result<()> {
    let train = kernel(device, &format!("{NETWORK}{TRAIN}"), "train");
    let [weights, gradient] = with_gradient(device, &[PARAMETERS.len()], &PARAMETERS)?;
    let input = Buffer::from_slice(device, &[-1.0_f32, -1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0])?;
    let targets = Buffer::from_slice(device, &[1.0_f32, -1.0, -1.0, 1.0])?;
    let losses = Buffer::<f32>::zeroed(device, 4)?;
    let options = AdamOptions::default().with_rate(0.1);
    let mut adam = Adam::new(device, &[&weights], &options)?;
    let mut totals = Vec::new();
    for _ in 0..100 {
        train
            .call()
            .address("weights", weights.buffer())
            .address("gradients", gradient.buffer())
            .bind("input", &input)
            .bind("targets", &targets)
            .bind("losses", &losses)
            .dispatch([4, 1, 1])?;
        totals.push(losses.read()?.iter().sum::<f32>());
        adam.step()?;
    }
    let [before, .., after] = totals.as_slice() else {
        panic!("a loss for each step in {totals:?}");
    };
    assert!(
        *before > 1.0 && *after < 0.01,
        "the loss falls from {before} to {after}"
    );
    Ok(())
}

#[cfg(not(target_os = "windows"))]
#[test]
fn a_network_of_two_layers_runs_forward_and_backward() -> Result<()> {
    let device = device_with(|options| options.neural = true);
    assert_a_network_of_two_layers_runs(&device)?;
    assert_the_gradients_of_a_network_match_central_differences(&device)
}

#[cfg(not(target_os = "windows"))]
#[test]
fn an_optimizer_trains_a_network() -> Result<()> {
    assert_an_optimizer_trains_a_network(&device_with(|options| options.neural = true))
}

#[cfg(not(target_os = "windows"))]
#[test]
fn an_optimizer_steps_on_a_device_with_the_option() -> Result<()> {
    assert_steps_match_the_rule_on_the_host(&device_with(|options| options.neural = true))
}

#[cfg(not(target_os = "windows"))]
#[test]
fn a_shader_on_a_device_without_the_option_does_not_find_the_module() {
    let error = device_with(|_| {})
        .load_module_from_source("import", "import slang.neural;")
        .expect_err("the device has no module slang.neural");
    assert_eq!(error.kind(), ErrorKind::Compile);
}
