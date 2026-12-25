use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;

use crate::buffer::{Buffer, byte_count};
use crate::call::{Subject, check_storage_size};
use crate::device::Device;
use crate::error::{Error, ErrorKind, Result};
use crate::function::Grid;
use crate::kernel::Kernel;
use crate::tensor::{Tensor, kernel_uint};

const CREATE: &str = "create an optimizer";
const SET_RATE: &str = "set the rate of an optimizer";
const STEP: &str = "step an optimizer";

const KERNEL: &str = "slango_adam";
const SOURCE: &str = r#"
struct AdamParams
{
    uint count, row, param_offset, grad_offset;
    float rate, beta1, beta2, epsilon, correct1, correct2;
};
ConstantBuffer<AdamParams> adam;
RWStructuredBuffer<float> param;
RWStructuredBuffer<float> grad;
RWStructuredBuffer<float> mean;
RWStructuredBuffer<float> variance;

[shader("compute")]
[numthreads(64, 1, 1)]
void slango_adam(uint3 id : SV_DispatchThreadID)
{
    uint i = id.y * adam.row + id.x;
    if (i >= adam.count) return;
    float g = grad[adam.grad_offset + i];
    float m = adam.beta1 * mean[i] + (1.0 - adam.beta1) * g;
    float v = adam.beta2 * variance[i] + (1.0 - adam.beta2) * g * g;
    mean[i] = m;
    variance[i] = v;
    param[adam.param_offset + i] -= adam.rate * (m * adam.correct1) / (sqrt(v * adam.correct2) + adam.epsilon);
    grad[adam.grad_offset + i] = 0.0;
}
"#;

/// The optimizer Adam, which moves the elements of tensors against their
/// gradients to make a loss smaller.
///
/// Adam keeps two running means for each element, one of its gradient and one
/// of the square of its gradient, which start at 0. A step moves the element
/// by the rate times the first mean divided by the square root of the second,
/// after it corrects both for their start at 0. The size of the move
/// therefore depends little on the scale of the gradient.
///
/// Create one with [`Adam::new`] from tensors that have a gradient. In each
/// round of a training loop, add to the gradients with
/// [`FunctionCall::backward`] or with a kernel of your own that
/// [`Call::gradient`] gives them, and then call [`Adam::step`], which also
/// sets the gradients to 0 for the next round.
///
/// **An optimizer keeps the gradient that each tensor had when [`Adam::new`]
/// created the optimizer.** [`Tensor::attach_gradient`] returns another
/// tensor, and an existing optimizer never reads the gradient of that one. It
/// ignores the derivatives there without an error, so attach every gradient
/// before you create the optimizer.
///
/// An optimizer keeps its tensors and its [`Device`] alive. It holds twice
/// the memory of the elements beside them. It is not [`Clone`], because two
/// copies would step the same tensors with means that differ.
///
/// An optimizer is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], as its tensors do. This program does not compile,
/// because an optimizer is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Adam>();
/// ```
///
/// This program does not compile either, because an optimizer is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Adam>();
/// ```
///
/// # Examples
///
/// This example fits a line to three points. The loss is the sum of the
/// squares of the errors. It needs a GPU driver or a software driver at run
/// time, so it is compiled but not run:
///
/// ```no_run
/// use slango::{Adam, AdamOptions, Device, DeviceOptions, Tensor};
///
/// let device = Device::new(&DeviceOptions::default())?;
/// let module = device.load_module_from_source(
///     "line",
///     r"
///         [Differentiable]
///         float loss(float slope, float start, float x, float y)
///         {
///             float error = slope * x + start - y;
///             return error * error;
///         }
///     ",
/// )?;
/// let loss = module.function("loss")?;
/// let x = Tensor::from_slice(&device, &[3], &[0.0_f32, 1.0, 2.0])?;
/// let y = Tensor::from_slice(&device, &[3], &[1.0_f32, 3.0, 5.0])?;
/// let one = Tensor::from_slice(&device, &[], &[1.0_f32])?;
/// let trained = || Tensor::zeroed(&device, &[])?.attach_gradient(&Tensor::zeroed(&device, &[])?);
/// let (slope, start) = (trained()?, trained()?);
///
/// let mut adam = Adam::new(&device, &[&slope, &start], &AdamOptions::default().with_rate(0.05))?;
/// for _ in 0..500 {
///     loss.call()
///         .tensor("slope", &slope)
///         .tensor("start", &start)
///         .tensor("x", &x)
///         .tensor("y", &y)
///         .cotangent(&one)
///         .backward()?;
///     adam.step()?;
/// }
/// assert!((slope.read()?[0] - 2.0).abs() < 0.01);
/// assert!((start.read()?[0] - 1.0).abs() < 0.01);
/// # Ok::<(), slango::Error>(())
/// ```
///
/// [`FunctionCall::backward`]: crate::FunctionCall::backward
/// [`Call::gradient`]: crate::Call::gradient
pub struct Adam {
    kernel: Kernel,
    parameters: Vec<Parameter>,
    options: AdamOptions,
    steps: u32,
    thread_bound: PhantomData<*const ()>,
}

/// A tensor that an optimizer steps, with its two running means.
struct Parameter {
    tensor: Tensor<f32>,
    gradient: Tensor<f32>,
    mean: Buffer<f32>,
    variance: Buffer<f32>,
    grid: Grid,
}

/// The options with which [`Adam::new`] creates an optimizer.
///
/// Start from [`AdamOptions::default`], which gives the values that most
/// programs start with, and change the options that matter with the methods
/// whose names start with `with_`, or through the fields. The rate is the one
/// that a program usually has to choose for its problem. The struct is
/// non-exhaustive, so a later version can add options, and a program cannot
/// write it as a struct literal.
///
/// # Examples
///
/// This example sets the rate and keeps the other defaults:
///
/// ```
/// let options = slango::AdamOptions::default().with_rate(0.01);
/// assert_eq!((options.rate, options.beta1, options.beta2), (0.01, 0.9, 0.999));
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct AdamOptions {
    /// The size of a step, 0.001 by default. It is not negative.
    pub rate: f32,
    /// The share of the mean of the gradient that a step keeps, 0.9 by
    /// default. It is at least 0 and less than 1.
    pub beta1: f32,
    /// The share of the mean of the square of the gradient that a step keeps,
    /// 0.999 by default. It is at least 0 and less than 1.
    pub beta2: f32,
    /// The number that a step adds to the divisor, 1e-8 by default, so that
    /// an element whose gradient is 0 divides by no zero.
    ///
    /// It is at least [`f32::MIN_POSITIVE`], because a device can round a
    /// smaller number to 0.
    pub epsilon: f32,
}

impl Default for AdamOptions {
    fn default() -> Self {
        Self {
            rate: 0.001,
            beta1: 0.9,
            beta2: 0.999,
            epsilon: 1e-8,
        }
    }
}

impl AdamOptions {
    /// Returns a copy with the size of a step `rate`.
    ///
    /// # Examples
    ///
    /// See the example of [`AdamOptions`].
    #[must_use]
    pub fn with_rate(mut self, rate: f32) -> Self {
        self.rate = rate;
        self
    }

    /// Returns a copy that keeps the share `beta1` of the mean of the
    /// gradient in each step.
    ///
    /// # Examples
    ///
    /// See the example of [`AdamOptions::with_epsilon`].
    #[must_use]
    pub fn with_beta1(mut self, beta1: f32) -> Self {
        self.beta1 = beta1;
        self
    }

    /// Returns a copy that keeps the share `beta2` of the mean of the square
    /// of the gradient in each step.
    ///
    /// # Examples
    ///
    /// See the example of [`AdamOptions::with_epsilon`].
    #[must_use]
    pub fn with_beta2(mut self, beta2: f32) -> Self {
        self.beta2 = beta2;
        self
    }

    /// Returns a copy that adds `epsilon` to the divisor of each step.
    ///
    /// # Examples
    ///
    /// ```
    /// let options = slango::AdamOptions::default()
    ///     .with_beta1(0.8)
    ///     .with_beta2(0.99)
    ///     .with_epsilon(1e-6);
    /// assert_eq!((options.beta1, options.beta2, options.epsilon), (0.8, 0.99, 1e-6));
    /// ```
    #[must_use]
    pub fn with_epsilon(mut self, epsilon: f32) -> Self {
        self.epsilon = epsilon;
        self
    }

    /// Checks that a step with the options gives numbers.
    fn check(&self) -> Result<()> {
        check_rate(CREATE, self.rate)?;
        for (name, beta) in [("beta1", self.beta1), ("beta2", self.beta2)] {
            if !(0.0..1.0).contains(&beta) {
                return Err(invalid(
                    CREATE,
                    format!("`{name}` is {beta}, and it must be at least 0 and less than 1"),
                ));
            }
        }
        let epsilon = self.epsilon;
        if !epsilon.is_normal() || epsilon < 0.0 {
            return Err(invalid(
                CREATE,
                format!(
                    "`epsilon` is {epsilon:e}, and it must be finite and at least {:e}, because a device can round a smaller number to 0",
                    f32::MIN_POSITIVE
                ),
            ));
        }
        Ok(())
    }
}

impl Adam {
    /// Creates an optimizer on `device` that steps the tensors `parameters`.
    ///
    /// Each tensor has a gradient, which [`Tensor::attach_gradient`] attaches.
    /// The optimizer keeps the gradient that each tensor has at this call, and
    /// a later `attach_gradient` does not change which one it uses.
    ///
    /// A tensor can be a view, such as some rows of a matrix, and then
    /// [`Adam::step`] leaves the other elements of the buffer as they are.
    /// The elements of a tensor lie in its buffer in row-major order without
    /// gaps, and so do those of its gradient, so a view of some columns of a
    /// matrix does not work.
    ///
    /// The method loads one small Slang module.
    ///
    /// # Examples
    ///
    /// See the example of [`Adam`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when `parameters` is empty, when a
    ///   tensor belongs to another device, has no gradient, or does not lie
    ///   in its buffer in row-major order without gaps, when its gradient
    ///   does not, when two tensors, two gradients, or a tensor and a
    ///   gradient share an element, when a number of `options` is outside the
    ///   range that [`AdamOptions`] gives, when a tensor has more than 2^31
    ///   elements or more than the device allows in a dispatch or a buffer,
    ///   or when the whole buffer of a tensor or of its gradient is larger
    ///   than the device can bind to a kernel. The message names a tensor by
    ///   its index in `parameters`.
    /// - [`ErrorKind::Backend`] when the backend reports an error, such as a
    ///   lack of memory.
    ///
    /// With the feature `rhi`, the load of the module also returns these
    /// kinds:
    ///
    /// - [`ErrorKind::Compile`] when the code for the device cannot be
    ///   generated, such as DXIL without `dxcompiler.dll` on Windows.
    /// - [`ErrorKind::Unsupported`] on a Direct3D 12 device below shader
    ///   model 6.0.
    pub fn new(
        device: &Device,
        parameters: &[&Tensor<f32>],
        options: &AdamOptions,
    ) -> Result<Self> {
        options.check()?;
        if parameters.is_empty() {
            return Err(invalid(
                CREATE,
                "the list of parameters is empty".to_owned(),
            ));
        }
        let gradients = parameters
            .iter()
            .enumerate()
            .map(|(position, tensor)| gradient_of(device, position, tensor))
            .collect::<Result<Vec<_>>>()?;
        let written: Vec<Written> = parameters
            .iter()
            .zip(&gradients)
            .enumerate()
            .flat_map(|(position, (tensor, gradient))| {
                [("", *tensor), ("the gradient of ", *gradient)].map(|(part, tensor)| Written {
                    position,
                    part,
                    buffer: tensor.buffer().identity(),
                    range: tensor.strided().span(),
                })
            })
            .collect();
        check_disjoint(&written)?;
        let parameters = parameters
            .iter()
            .zip(gradients)
            .enumerate()
            .map(|(position, (tensor, gradient))| {
                Parameter::new(device, tensor, gradient)
                    .map_err(|error| error.during(CREATE, parameter(position)))
            })
            .collect::<Result<_>>()?;
        let kernel = device
            .load_own_module(KERNEL, SOURCE)
            .and_then(|module| module.kernel(KERNEL).cloned())
            .map_err(|error| error.during(CREATE, format!("the kernel `{KERNEL}`")))?;
        Ok(Self {
            kernel,
            parameters,
            options: options.clone(),
            steps: 0,
            thread_bound: PhantomData,
        })
    }

    /// Moves every element of the tensors by one step of Adam and sets their
    /// gradients to 0.
    ///
    /// The step uses the gradients that the work submitted before left. The
    /// method submits work to the GPU and returns without waiting for it.
    ///
    /// # Examples
    ///
    /// See the example of [`Adam`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Backend`] when the backend
    /// reports an error while it prepares or submits the work. The tensors
    /// before the one that the message names have then made the step, and the
    /// others have not, so do not go on with the training. [`Adam::steps`]
    /// does not count such a step.
    pub fn step(&mut self) -> Result<()> {
        let step = self.steps.saturating_add(1);
        let AdamOptions {
            rate,
            beta1,
            beta2,
            epsilon,
        } = self.options;
        for (position, stepped) in self.parameters.iter().enumerate() {
            let Parameter {
                tensor,
                gradient,
                mean,
                variance,
                grid,
            } = stepped;
            let mut call = self.kernel.call();
            call.set("adam.count", grid.count)
                .set("adam.row", grid.row)
                .set("adam.param_offset", kernel_uint(tensor.offset()))
                .set("adam.grad_offset", kernel_uint(gradient.offset()))
                .set("adam.rate", rate)
                .set("adam.beta1", beta1)
                .set("adam.beta2", beta2)
                .set("adam.epsilon", epsilon)
                .set("adam.correct1", correction(beta1, step))
                .set("adam.correct2", correction(beta2, step))
                .bind("param", tensor.buffer())
                .bind("grad", gradient.buffer())
                .bind("mean", mean)
                .bind("variance", variance);
            call.dispatch_groups(grid.groups)
                .map_err(|error| error.during(STEP, parameter(position)))?;
        }
        self.steps = step;
        Ok(())
    }

    /// Returns the number of steps that the optimizer has made.
    ///
    /// # Examples
    ///
    /// See the example of [`Adam::set_rate`].
    #[must_use]
    pub fn steps(&self) -> u32 {
        self.steps
    }

    /// Returns the size of the next step.
    ///
    /// # Examples
    ///
    /// See the example of [`Adam::set_rate`].
    #[must_use]
    pub fn rate(&self) -> f32 {
        self.options.rate
    }

    /// Sets the size of every later step to `rate`.
    ///
    /// # Examples
    ///
    /// This example makes the steps smaller during a training loop. It needs
    /// a GPU driver or a software driver at run time, so it is compiled but
    /// not run:
    ///
    /// ```no_run
    /// use slango::{Adam, AdamOptions, Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let gradient = Tensor::zeroed(&device, &[8])?;
    /// let weights = Tensor::zeroed(&device, &[8])?.attach_gradient(&gradient)?;
    /// let mut adam = Adam::new(&device, &[&weights], &AdamOptions::default())?;
    /// for _ in 0..100 {
    ///     gradient.fill(1.0)?;
    ///     adam.step()?;
    ///     adam.set_rate(0.99 * adam.rate())?;
    /// }
    /// assert_eq!(adam.steps(), 100);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when `rate`
    /// is negative or not finite, and keeps the earlier rate.
    pub fn set_rate(&mut self, rate: f32) -> Result<()> {
        check_rate(SET_RATE, rate)?;
        self.options.rate = rate;
        Ok(())
    }
}

impl fmt::Debug for Adam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Adam")
            .field("parameters", &self.parameters.len())
            .field("options", &self.options)
            .field("steps", &self.steps)
            .finish_non_exhaustive()
    }
}

impl Parameter {
    /// Prepares the steps of `tensor` with its gradient `gradient`.
    fn new(device: &Device, tensor: &Tensor<f32>, gradient: &Tensor<f32>) -> Result<Self> {
        let limits = device.backend();
        let grid = Grid::of(
            Subject::Kernel(KERNEL),
            tensor.shape(),
            limits.max_workgroups(),
        )?;
        let count = tensor.strided().count();
        check_sizes(
            tensor.buffer().size(),
            gradient.buffer().size(),
            byte_count(count * size_of::<f32>()),
            limits.max_storage_buffer_size(),
        )?;
        Ok(Self {
            tensor: tensor.clone(),
            gradient: gradient.clone(),
            mean: Buffer::zeroed(device, count)?,
            variance: Buffer::zeroed(device, count)?,
            grid,
        })
    }
}

/// Checks that a device that binds storage buffers of at most `max_size` bytes
/// can bind those of one parameter: the whole buffers of its values and of its
/// gradient, and the buffer of each running mean, with their sizes in bytes.
fn check_sizes(values: u64, gradient: u64, mean: u64, max_size: u64) -> Result<()> {
    for (name, size) in [("param", values), ("grad", gradient), ("mean", mean)] {
        let place = format_args!("the parameter `{name}`");
        check_storage_size(Subject::Kernel(KERNEL), place, size, max_size)?;
    }
    Ok(())
}

/// Returns the gradient of `tensor`, the parameter at `position`, once an
/// optimizer on `device` can step it.
fn gradient_of<'t>(
    device: &Device,
    position: usize,
    tensor: &'t Tensor<f32>,
) -> Result<&'t Tensor<f32>> {
    let refused = |reason| invalid(CREATE, format!("{} {reason}", parameter(position)));
    if !tensor.buffer().is_on(device) {
        return Err(refused("belongs to another device"));
    }
    let gradient = tensor
        .gradient()
        .ok_or_else(|| refused("has no gradient, which `Tensor::attach_gradient` attaches"))?;
    if !tensor.strided().is_contiguous() {
        return Err(refused(
            "does not lie in its buffer in row-major order without gaps",
        ));
    }
    if !gradient.strided().is_contiguous() {
        return Err(refused(
            "has a gradient that does not lie in its buffer in row-major order without gaps",
        ));
    }
    Ok(gradient)
}

/// The elements of a buffer that a step writes for one parameter.
#[derive(Clone, Debug)]
struct Written {
    position: usize,
    /// What the elements are of the parameter, for an error.
    part: &'static str,
    /// The identity of the buffer.
    buffer: usize,
    range: Range<usize>,
}

impl fmt::Display for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.part, parameter(self.position))
    }
}

/// Checks that a step writes no element twice, which would step it twice or
/// clear a gradient before its second use.
fn check_disjoint(written: &[Written]) -> Result<()> {
    for (index, second) in written.iter().enumerate() {
        let shared = written[..index].iter().find(|first| {
            first.buffer == second.buffer
                && first.range.start < second.range.end
                && second.range.start < first.range.end
        });
        if let Some(first) = shared {
            return Err(invalid(
                CREATE,
                format!("{first} and {second} share elements"),
            ));
        }
    }
    Ok(())
}

/// Names the parameter at `position` of the list for an error.
fn parameter(position: usize) -> String {
    format!("the tensor `parameters[{position}]`")
}

fn check_rate(operation: &'static str, rate: f32) -> Result<()> {
    if rate.is_finite() && rate >= 0.0 {
        return Ok(());
    }
    Err(invalid(
        operation,
        format!("the rate is {rate}, and it must be finite and not negative"),
    ))
}

/// Returns the factor that corrects a running mean that keeps the share `beta`
/// in each step for its start at 0, after `step` steps.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the kernel takes the factor as an f32, and the cast rounds to the nearest one"
)]
fn correction(beta: f32, step: u32) -> f32 {
    (1.0 / (1.0 - f64::from(beta).powf(f64::from(step)))) as f32
}

fn invalid(operation: &'static str, detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, operation).with_detail(detail)
}

#[cfg(test)]
mod tests;
