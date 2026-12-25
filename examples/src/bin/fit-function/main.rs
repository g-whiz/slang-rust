//! Fits a small neural network to the function sin(3x) on the GPU with
//! `slango` and its optimizer `Adam`.
//!
//! The network takes one number, has two hidden layers of 16 values with
//! `tanh` after each, and returns one number, which makes 321 parameters. The
//! layers are functions of plain Slang in
//! `examples/shaders/fit-function.slang`, which the program embeds. Each has
//! a derivative written by hand, which adds the gradients of its weights and
//! biases to a buffer.
//!
//! Each step runs two dispatches. The first is the kernel `gradient` of the
//! shader over 256 points between -1 and 1. It writes the squared error of
//! each point and adds the gradients of the mean error to the gradient of the
//! parameter tensor, which the program binds with `Call::gradient`. The
//! second is that of `Adam::step`, which changes the parameters and sets the
//! gradient to zero for the next step.
//!
//! With `--mode cooperative`, the middle layer multiplies its 16 by 16 weights
//! with a cooperative vector, in one operation of the GPU. Its shader is
//! `examples/shaders/fit-function-cooperative.slang`. The program converts the
//! weights to a `CooperativeVectorMatrix` before each dispatch, and converts a
//! second one, into which the kernel accumulates the gradient, back after it.
//!
//! The initial parameters come from a generator with a fixed seed, so every
//! run starts with the same network. The last digits of the losses still vary
//! between two runs, because the threads of the kernel add to a gradient in
//! no fixed order. The program prints the adapter on standard error, and the
//! mean loss of the first step and of every 100th step on standard output.
//! It exits with a failure status when the lowest mean loss of the last 10
//! steps is above 0.001, or when one of them is not a number. On any error,
//! it prints the error and each error that caused it on standard error and
//! exits with a failure status.
//!
//! Run it from the root of the workspace:
//!
//! ```sh
//! cargo run -p slang-rust-examples --bin fit-function
//! ```
//!
//! The mode `cooperative` runs only with the feature `rhi` of the examples, on
//! a Vulkan device that offers the training of cooperative vectors, and
//! otherwise fails with an error that says so:
//!
//! ```sh
//! cargo run -p slang-rust-examples --no-default-features --features rhi,vendored --bin fit-function -- --mode cooperative
//! ```
//!
//! The program needs a GPU driver or a software driver, such as lavapipe on
//! Linux. It loads the Slang shared library of the Vulkan SDK when it starts,
//! so `$VULKAN_SDK/lib` has to be on `LD_LIBRARY_PATH` on Linux or on
//! `DYLD_LIBRARY_PATH` on macOS, and the SDK's `Bin` directory on `PATH` on
//! Windows.

#![expect(
    clippy::print_stdout,
    reason = "the example prints its usage and the losses on standard output"
)]
#![expect(
    clippy::print_stderr,
    reason = "the example prints the adapter and its errors on standard error"
)]

mod checks;
#[path = "../../shared/report.rs"]
mod report;

use std::error::Error;
use std::process::ExitCode;

use slango::{
    Adam, AdamOptions, Buffer, Call, CooperativeVectorMatrix, CooperativeVectorMatrixLayout,
    Device, DeviceOptions, Tensor,
};

use crate::checks::{Mode, check_fit, parse_args};
use crate::report::report;

const USAGE: &str = "\
Usage: fit-function [OPTIONS]

Fits a small neural network to the function sin(3x) on the GPU, prints the
mean loss every 100 steps, and fails when the last losses are too large.

Options:
      --mode MODE  plain, whose layers are plain Slang functions, or
                   cooperative, whose middle layer multiplies with
                   cooperative vectors [default: plain]
  -h, --help       Print this help
";

/// The count of inputs and of outputs of each layer, which the function
/// `loss` of the shader fixes as well.
const LAYERS: [(u16, u16); 3] = [(1, 16), (16, 16), (16, 1)];

/// The number of points that every step evaluates.
const POINTS: u16 = 256;

/// The learning rate of Adam.
const RATE: f32 = 0.01;

/// The number of steps of a run.
const STEPS: u32 = 500;

/// The number of steps between two printed losses.
const PRINT_INTERVAL: u32 = 100;

/// The number of steps at the end of a run whose lowest loss decides whether
/// the fit succeeded. One step alone can sit on a short spike of Adam.
const LAST_STEPS: u32 = 10;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report(&*error);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let Some(mode) = parse_args(std::env::args_os().skip(1))? else {
        print!("{USAGE}");
        return Ok(());
    };
    let device = Device::new(&DeviceOptions::default())?;
    eprintln!("running on {}", device.adapter_name());
    let last_losses = match mode {
        Mode::Plain => fit_plain(&device)?,
        Mode::Cooperative => fit_cooperative(&device)?,
    };
    let lowest = check_fit(&last_losses)?;
    println!("lowest mean loss of the last {LAST_STEPS} steps: {lowest:e}");
    Ok(())
}

/// The points that every step evaluates, with the squared error of the network
/// at each.
struct Points {
    inputs: Buffer<f32>,
    targets: Buffer<f32>,
    losses: Buffer<f32>,
}

impl Points {
    fn new(device: &Device) -> slango::Result<Self> {
        let x: Vec<f32> = (0..POINTS)
            .map(|i| 2.0 * f32::from(i) / f32::from(POINTS) - 1.0)
            .collect();
        let y: Vec<f32> = x.iter().map(|x| (3.0 * x).sin()).collect();
        Ok(Self {
            inputs: Buffer::from_slice(device, &x)?,
            targets: Buffer::from_slice(device, &y)?,
            losses: Buffer::zeroed(device, x.len())?,
        })
    }

    fn bind<'a>(&'a self, call: &mut Call<'a>) {
        call.set("batch.count", u32::from(POINTS))
            .bind("inputs", &self.inputs)
            .bind("targets", &self.targets)
            .bind("losses", &self.losses);
    }

    /// Runs `step` for every step, prints the losses, and returns the mean
    /// losses of the last steps.
    fn train(&self, mut step: impl FnMut() -> slango::Result<()>) -> slango::Result<Vec<f32>> {
        let mut last_losses = Vec::new();
        for index in 1..=STEPS {
            step()?;
            let printed = index == 1 || index % PRINT_INTERVAL == 0;
            let last = index > STEPS - LAST_STEPS;
            if printed || last {
                let loss = self.losses.read()?.iter().sum::<f32>() / f32::from(POINTS);
                if printed {
                    println!("step {index:>3}: mean loss {loss:e}");
                }
                if last {
                    last_losses.push(loss);
                }
            }
        }
        Ok(last_losses)
    }
}

/// Trains the network with layers of plain Slang, prints its losses, and
/// returns the mean losses of the last steps.
fn fit_plain(device: &Device) -> Result<Vec<f32>, Box<dyn Error>> {
    let module = device.load_module_from_source(
        "fit-function",
        include_str!("../../../shaders/fit-function.slang"),
    )?;
    let gradient = module.kernel("gradient")?;
    let points = Points::new(device)?;

    let initial = initial_parameters();
    let parameters = trained(device, &[initial.len()], &initial)?;
    let options = AdamOptions::default().with_rate(RATE);
    let mut adam = Adam::new(device, &[&parameters], &options)?;

    let mut call = gradient.call();
    points.bind(&mut call);
    call.bind("parameters", parameters.buffer())
        .gradient("gradients", &parameters);
    let losses = points.train(|| {
        call.dispatch([u32::from(POINTS), 1, 1])?;
        adam.step()
    })?;
    Ok(losses)
}

/// Trains the network with a middle layer that multiplies with cooperative
/// vectors, prints its losses, and returns the mean losses of the last steps.
///
/// The weights of the middle layer stay a tensor of `f32` that Adam updates.
/// Each step converts them to the 16-bit matrix that the kernel multiplies
/// with, and converts the matrix into which the kernel accumulates back to
/// their gradient.
fn fit_cooperative(device: &Device) -> Result<Vec<f32>, Box<dyn Error>> {
    let (inputs, outputs) = LAYERS[1];
    let zeroed = || {
        CooperativeVectorMatrix::zeroed(
            device,
            [usize::from(outputs), usize::from(inputs)],
            CooperativeVectorMatrixLayout::Training,
        )
    };
    let (matrix, matrix_gradient) = (zeroed()?, zeroed()?);
    let module = device.load_module_from_source(
        "fit-function-cooperative",
        include_str!("../../../shaders/fit-function-cooperative.slang"),
    )?;
    let gradient = module.kernel("gradient")?;
    let points = Points::new(device)?;

    let mut others = initial_parameters();
    let start = usize::from((LAYERS[0].0 + 1) * LAYERS[0].1);
    let middle: Vec<f32> = others
        .drain(start..start + usize::from(inputs * outputs))
        .collect();
    let weight_gradient = Tensor::zeroed(device, &[outputs, inputs].map(usize::from))?;
    let weights = Tensor::from_slice(device, weight_gradient.shape(), &middle)?
        .attach_gradient(&weight_gradient)?;
    let parameters = trained(device, &[others.len()], &others)?;
    let options = AdamOptions::default().with_rate(RATE);
    let mut adam = Adam::new(device, &[&weights, &parameters], &options)?;

    let mut call = gradient.call();
    points.bind(&mut call);
    call.set("batch.scale", 1.0_f32)
        .bind("parameters", parameters.buffer())
        .gradient("gradients", &parameters)
        .cooperative_vector_matrix("weights", &matrix)
        .cooperative_vector_matrix("weight_gradients", &matrix_gradient);
    let losses = points.train(|| {
        matrix.load(&weights)?;
        matrix_gradient.clear()?;
        call.dispatch([u32::from(POINTS), 1, 1])?;
        matrix_gradient.store(&weight_gradient)?;
        adam.step()
    })?;
    Ok(losses)
}

/// Returns a tensor of `values` with a gradient of zeros.
fn trained(device: &Device, shape: &[usize], values: &[f32]) -> slango::Result<Tensor<f32>> {
    Tensor::from_slice(device, shape, values)?.attach_gradient(&Tensor::zeroed(device, shape)?)
}

/// Returns the initial parameters of every layer, its weights row by row and
/// then its biases.
///
/// Each is a uniform random number between -1 and 1, divided by the square
/// root of the count of inputs of its layer, so that the sums of a layer do
/// not grow with that count and `tanh` stays away from its flat ends.
fn initial_parameters() -> Vec<f32> {
    let mut state = 1_u64;
    let mut parameters = Vec::new();
    for (inputs, outputs) in LAYERS {
        let bound = 1.0 / f32::from(inputs).sqrt();
        for _ in 0..(inputs + 1) * outputs {
            parameters.push(bound * (2.0 * random(&mut state) - 1.0));
        }
    }
    parameters
}

/// Advances `state`, that of a linear congruential generator, and returns a
/// number from 0 to 1 from its highest 16 bits, which are its most random.
fn random(state: &mut u64) -> f32 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    let [high, low, ..] = state.to_be_bytes();
    f32::from(u16::from_be_bytes([high, low])) / f32::from(u16::MAX)
}
