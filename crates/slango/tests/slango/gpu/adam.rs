//! The tests of the optimizer Adam and of the gradient of a tensor as a
//! parameter of a kernel, with the cases that the tests of the other device
//! types run on their devices.

use slango::{Adam, AdamOptions, AdapterSelection, Device, Tensor};

use super::function::{assert_invalid, counting};
use super::gradient::with_gradient;
use crate::common::{device_on, kernel, load};

/// Adam for one tensor on the host, with numbers of twice the precision.
struct Reference {
    options: AdamOptions,
    steps: i32,
    values: Vec<f64>,
    means: Vec<[f64; 2]>,
}

impl Reference {
    fn new(options: AdamOptions, values: &[f32]) -> Self {
        Self {
            options,
            steps: 0,
            values: values.iter().copied().map(f64::from).collect(),
            means: vec![[0.0; 2]; values.len()],
        }
    }

    fn step(&mut self, rate: f32, gradient: &[f32]) {
        self.steps += 1;
        let [beta1, beta2] = [self.options.beta1, self.options.beta2].map(f64::from);
        let [first, second] = [beta1, beta2].map(|beta| 1.0 - beta.powi(self.steps));
        for ((value, [mean, variance]), &gradient) in
            self.values.iter_mut().zip(&mut self.means).zip(gradient)
        {
            let gradient = f64::from(gradient);
            *mean = beta1 * *mean + (1.0 - beta1) * gradient;
            *variance = beta2 * *variance + (1.0 - beta2) * gradient * gradient;
            let divisor = (*variance / second).sqrt() + f64::from(self.options.epsilon);
            *value -= f64::from(rate) * (*mean / first) / divisor;
        }
    }

    fn assert_matches(&self, found: &[f32]) {
        assert_eq!(found.len(), self.values.len());
        for (index, (&found, expected)) in found.iter().zip(&self.values).enumerate() {
            assert!(
                (f64::from(found) - expected).abs() < 2e-6,
                "step {}: the element {index} is {found}, and the host computes {expected}",
                self.steps
            );
        }
    }
}

/// Checks on `device` four steps on a matrix, a scalar, and a view with an
/// offset against the same rule on the host, with another rate for the last
/// two, and that each step clears the gradients and nothing outside the view.
pub(super) fn assert_steps_match_the_rule_on_the_host(device: &Device) -> slango::Result<()> {
    const RATES: [f32; 4] = [0.1, 0.1, 0.02, 0.02];
    let options = AdamOptions::default()
        .with_rate(RATES[0])
        .with_beta1(0.8)
        .with_beta2(0.95)
        .with_epsilon(1e-6);
    let start = [1.0, -2.0, 0.5, 3.0, 0.0, -0.25];
    let [matrix, of_matrix] = with_gradient(device, &[2, 3], &start)?;
    let [scalar, of_scalar] = with_gradient(device, &[], &[4.0])?;
    let rows = [10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0];
    let [whole, of_whole] = with_gradient(device, &[4, 2], &rows)?;
    let view = whole.slice(0, 1..3)?;
    let of_view = of_whole.slice(0, 1..3)?;

    let mut adam = Adam::new(device, &[&matrix, &scalar, &view], &options)?;
    let mut references =
        [&start[..], &[4.0], &rows[2..6]].map(|at| Reference::new(options.clone(), at));
    let gradients: [[&[f32]; 3]; 4] = [
        [&[0.5, -1.0, 2.0, 1e-3, 0.0, 100.0], &[3.0], &[1.0; 4]],
        [&[0.5, 1.0, -2.0, 1e-3, 0.0, 0.0], &[-1.0], &[-1.0; 4]],
        [&[0.0; 6], &[0.25], &[2.0, 0.0, -2.0, 0.5]],
        [&[-0.5, 1.0, 0.125, 5.0, 0.0, 1.0], &[0.0], &[1.0; 4]],
    ];
    for ((step, gradients), rate) in (1..).zip(gradients).zip(RATES) {
        of_whole.fill(9.0)?;
        for (tensor, gradient) in [&of_matrix, &of_scalar, &of_view].iter().zip(gradients) {
            tensor.write(gradient)?;
        }
        adam.set_rate(rate)?;
        adam.step()?;
        assert_eq!(adam.steps(), step);
        let tensors = [&matrix, &scalar, &view];
        for ((tensor, reference), gradient) in tensors.iter().zip(&mut references).zip(gradients) {
            reference.step(rate, gradient);
            reference.assert_matches(&tensor.read()?);
        }
        assert_eq!(of_matrix.read()?, [0.0; 6]);
        assert_eq!(of_scalar.read()?, [0.0]);
        assert_eq!(of_whole.read()?, [9.0, 9.0, 0.0, 0.0, 0.0, 0.0, 9.0, 9.0]);
    }
    let whole = whole.read()?;
    assert_eq!((&whole[..2], &whole[6..]), (&rows[..2], &rows[6..]));
    Ok(())
}

#[test]
fn steps_match_the_rule_on_the_host() -> slango::Result<()> {
    assert_steps_match_the_rule_on_the_host(&device_on(AdapterSelection::Default))
}

/// With the correction, the first step moves each element by the rate against
/// the sign of its gradient. Without it, the first move would be about three
/// times as large with these options. A gradient of the opposite sign then
/// has the corrected means -1/19 and 1, so the second move is 1/19 of the
/// rate.
#[test]
fn the_first_steps_match_values_by_hand() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let [x, gradient] = with_gradient(device, &[4], &[1.0, 1.0, 1.0, 1.0])?;
    let options = AdamOptions::default().with_rate(0.19);
    let mut adam = Adam::new(device, &[&x], &options)?;
    let assert_near = |expected: [f32; 4]| -> slango::Result<()> {
        for (found, expected) in x.read()?.into_iter().zip(expected) {
            assert!((found - expected).abs() < 1e-5, "{found} is not {expected}");
        }
        Ok(())
    };
    gradient.write(&[1.0, -1.0, 1000.0, 0.0])?;
    adam.step()?;
    assert_near([0.81, 1.19, 0.81, 1.0])?;
    gradient.write(&[-1.0, 1.0, -1000.0, 0.0])?;
    adam.step()?;
    assert_near([0.82, 1.18, 0.82, 1.0])
}

/// The tensor has more elements than 65535 thread groups cover, the most that
/// many devices take along one axis of a dispatch.
#[test]
fn a_step_covers_more_elements_than_one_axis_holds() -> slango::Result<()> {
    const LEN: usize = 64 * 65_535 + 65;
    let device = &device_on(AdapterSelection::Default);
    let gradient = Tensor::zeroed(device, &[LEN])?;
    let x = Tensor::zeroed(device, &[LEN])?.attach_gradient(&gradient)?;
    let mut adam = Adam::new(device, &[&x], &AdamOptions::default().with_rate(0.5))?;
    gradient.fill(-2.0)?;
    adam.step()?;
    let near = |value: f32| (value - 0.5).abs() < 1e-5;
    assert_eq!(x.read()?.into_iter().position(|value| !near(value)), None);
    assert_eq!(
        gradient.read()?.into_iter().position(|value| value != 0.0),
        None
    );
    Ok(())
}

const LINE: &str = r"
[Differentiable]
float loss(float slope, float start, float x, float y)
{
    float error = slope * x + start - y;
    return error * error;
}
";

/// Checks on `device` that a loop of `backward` and `step` finds the line
/// through five points.
pub(super) fn assert_a_fit_reaches_its_known_minimum(device: &Device) -> slango::Result<()> {
    let loss = load(device, LINE).function("loss")?;
    let x = Tensor::from_slice(device, &[5], &[-1.0_f32, -0.5, 0.0, 0.5, 1.0])?;
    let y = Tensor::from_slice(device, &[5], &[-3.0_f32, -2.0, -1.0, 0.0, 1.0])?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;
    let [slope, _] = with_gradient(device, &[], &[0.0])?;
    let [start, _] = with_gradient(device, &[], &[0.0])?;
    let mut call = loss.call();
    call.tensor("slope", &slope)
        .tensor("start", &start)
        .tensor("x", &x)
        .tensor("y", &y);
    let total = || -> slango::Result<f32> { Ok(call.evaluate::<f32>()?.read()?.iter().sum()) };
    let before = total()?;
    let options = AdamOptions::default().with_rate(0.05);
    let mut adam = Adam::new(device, &[&slope, &start], &options)?;
    for _ in 0..400 {
        loss.call()
            .tensor("slope", &slope)
            .tensor("start", &start)
            .tensor("x", &x)
            .tensor("y", &y)
            .cotangent(&one)
            .backward()?;
        adam.step()?;
    }
    let after = total()?;
    assert!((before - 15.0).abs() < 1e-4, "the loss starts at {before}");
    assert!(after < 1e-4, "the loss falls from {before} to {after}");
    let [slope, start] = [slope.read()?[0], start.read()?[0]];
    assert!((slope - 2.0).abs() < 0.01, "the slope is {slope}");
    assert!((start + 1.0).abs() < 0.01, "the start is {start}");
    Ok(())
}

#[test]
fn a_fit_reaches_its_known_minimum() -> slango::Result<()> {
    assert_a_fit_reaches_its_known_minimum(&device_on(AdapterSelection::Default))
}

const BY_HAND: &str = r#"
StructuredBuffer<float> weights;
RWStructuredBuffer<uint> gradients;

void accumulate(uint i, float value)
{
    __target_switch
    {
    case cpp:
        gradients[i] = asuint(asfloat(gradients[i]) + value);
        return;
    default:
        for (;;)
        {
            uint old, seen;
            InterlockedAdd(gradients[i], 0, old);
            InterlockedCompareExchange(gradients[i], old, asuint(asfloat(old) + value), seen);
            if (seen == old) break;
        }
    }
}

[shader("compute")]
[numthreads(64, 1, 1)]
void squares(uint3 id : SV_DispatchThreadID, RWStructuredBuffer<uint> count)
{
    accumulate(id.x % 3, 2.0 * weights[id.x % 3]);
    if (id.x == 0) { count[0] = asuint(asfloat(count[0]) + 1.0); }
}
"#;

/// Checks on `device` that many threads add to the gradients of two tensors,
/// through a global parameter and one of the entry point, and that a step
/// reads what they added.
pub(super) fn assert_a_kernel_accumulates_into_a_gradient(device: &Device) -> slango::Result<()> {
    let squares = kernel(device, BY_HAND, "squares");
    let [weights, gradient] = with_gradient(device, &[3], &[1.0, -2.0, 0.5])?;
    let [counted, count] = with_gradient(device, &[1], &[0.0])?;
    let mut call = squares.call();
    call.bind("weights", weights.buffer())
        .gradient("gradients", &weights)
        .gradient("count", &counted);
    call.dispatch([192, 1, 1])?;
    assert_eq!(gradient.read()?, [128.0, -256.0, 64.0]);
    call.dispatch([192, 1, 1])?;
    assert_eq!(gradient.read()?, [256.0, -512.0, 128.0]);
    assert_eq!(count.read()?, [2.0]);

    let options = AdamOptions::default().with_rate(0.25);
    Adam::new(device, &[&weights], &options)?.step()?;
    let expected = [0.75, -1.75, 0.25];
    for (found, expected) in weights.read()?.into_iter().zip(expected) {
        assert!((found - expected).abs() < 1e-5, "{found} is not {expected}");
    }
    assert_eq!(gradient.read()?, [0.0; 3]);
    Ok(())
}

#[test]
fn a_kernel_accumulates_into_a_gradient() -> slango::Result<()> {
    assert_a_kernel_accumulates_into_a_gradient(&device_on(AdapterSelection::Default))
}

#[test]
fn a_gradient_that_a_kernel_cannot_take_is_refused() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let squares = kernel(device, BY_HAND, "squares");
    let [weights, gradient] = with_gradient(device, &[3], &[1.0; 3])?;
    let [longer, of_longer] = with_gradient(device, &[4, 2], &[1.0; 8])?;
    let [count, _] = with_gradient(device, &[1], &[0.0])?;
    let refused = |tensor: &Tensor<f32>, text| {
        let error = squares
            .call()
            .bind("weights", weights.buffer())
            .gradient("gradients", tensor)
            .gradient("count", &count)
            .dispatch([64, 1, 1])
            .expect_err("the gradient does not fit");
        assert_invalid(&error, text);
    };
    refused(&counting(device, &[3])?, "has no gradient");
    let gaps = "does not lie in its buffer in row-major order without gaps from the first element";
    refused(&longer.slice(0, 1..3)?, gaps);
    refused(&longer.slice(1, 0..1)?, gaps);
    refused(&longer.permute(&[1, 0])?, gaps);
    let elsewhere = device_on(AdapterSelection::Default);
    let [foreign, _] = with_gradient(&elsewhere, &[3], &[1.0; 3])?;
    refused(&foreign, "belongs to another device");

    let error = squares
        .call()
        .gradient("weights", &weights)
        .gradient("gradients", &weights)
        .gradient("count", &count)
        .dispatch([64, 1, 1])
        .expect_err("the weights are no buffer of uint");
    assert_invalid(&error, "is not an `RWStructuredBuffer<uint>`");
    assert_eq!(gradient.read()?, [0.0; 3]);

    squares
        .call()
        .bind("weights", weights.buffer())
        .gradient("gradients", &longer.slice(0, 0..2)?)
        .gradient("count", &count)
        .dispatch([64, 1, 1])?;
    assert_eq!(
        of_longer.read()?,
        [44.0, 42.0, 42.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    );
    Ok(())
}

#[test]
fn a_parameter_that_adam_cannot_step_is_refused() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let [good, _] = with_gradient(device, &[2], &[1.0; 2])?;
    let refused = |parameters: &[&Tensor<f32>], text: &str| {
        let error = Adam::new(device, parameters, &AdamOptions::default())
            .expect_err("the list is refused");
        assert_invalid(&error, text);
    };
    refused(&[], "the list of parameters is empty");
    refused(
        &[&good, &counting(device, &[2])?],
        "the tensor `parameters[1]` has no gradient",
    );
    let elsewhere = device_on(AdapterSelection::Default);
    let [foreign, _] = with_gradient(&elsewhere, &[2], &[1.0; 2])?;
    refused(
        &[&foreign],
        "the tensor `parameters[0]` belongs to another device",
    );

    let [matrix, of_matrix] = with_gradient(device, &[3, 2], &[1.0; 6])?;
    refused(
        &[&good, &matrix.slice(1, 0..1)?],
        "the tensor `parameters[1]` does not lie in its buffer",
    );
    let transposed = Tensor::zeroed(device, &[2, 3])?.permute(&[1, 0])?;
    refused(
        &[&counting(device, &[3, 2])?.attach_gradient(&transposed)?],
        "the tensor `parameters[0]` has a gradient that does not lie in its buffer",
    );
    refused(
        &[&matrix.slice(0, 0..2)?, &good, &matrix.slice(0, 1..3)?],
        "the tensor `parameters[0]` and the tensor `parameters[2]` share elements",
    );
    let same_gradient = counting(device, &[3, 2])?.attach_gradient(&of_matrix)?;
    refused(
        &[&matrix, &same_gradient],
        "the gradient of the tensor `parameters[0]` and the gradient of the tensor `parameters[1]` share elements",
    );
    let trained_gradient = of_matrix.attach_gradient(&Tensor::zeroed(device, &[3, 2])?)?;
    refused(
        &[&matrix, &trained_gradient],
        "the gradient of the tensor `parameters[0]` and the tensor `parameters[1]` share elements",
    );
    let error = Adam::new(device, &[&good], &AdamOptions::default().with_beta1(1.0))
        .expect_err("the options are refused");
    assert_invalid(&error, "`beta1` is 1");

    Adam::new(
        device,
        &[&matrix.slice(0, 0..1)?, &matrix.slice(0, 1..3)?],
        &AdamOptions::default(),
    )?
    .step()
}

#[cfg(feature = "unstable-wgpu-30")]
#[test]
fn a_failed_step_names_the_tensor_and_is_not_counted() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let [x, _] = with_gradient(&device, &[2], &[1.0; 2])?;
    let mut adam = Adam::new(&device, &[&x], &AdamOptions::default())?;
    adam.step()?;
    slango::wgpu_30::device(&device).destroy();
    let error = adam.step().expect_err("the device is destroyed");
    assert_eq!(error.kind(), slango::ErrorKind::Backend, "{error}");
    assert!(
        error
            .to_string()
            .starts_with("cannot step an optimizer: the tensor `parameters[0]`: "),
        "{error}"
    );
    assert_eq!(adam.steps(), 1);
    Ok(())
}

#[test]
fn a_refused_rate_leaves_the_earlier_one() -> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
    let [x, _] = with_gradient(device, &[2], &[1.0; 2])?;
    let mut adam = Adam::new(device, &[&x], &AdamOptions::default())?;
    let error = adam.set_rate(-1.0).expect_err("a negative rate");
    assert_invalid(&error, "the rate is -1");
    assert_eq!((adam.rate(), adam.steps()), (0.001, 0));
    Ok(())
}
