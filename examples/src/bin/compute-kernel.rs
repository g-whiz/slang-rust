//! Runs a compute kernel of a Slang file and a plain Slang function on the
//! GPU with `slango` and checks their results.
//!
//! The example creates a device on the adapter that the backend of `slango`
//! chooses, and loads the Slang file as a module. It looks up the kernel
//! `saxpy` of the module, creates two input buffers and an output buffer,
//! sets the two `uniform` values of the kernel, binds the three buffers,
//! dispatches the kernel over every element, and reads the output back. The
//! kernel computes `result = a * x + y` for each element.
//!
//! The example then loads the module in `examples/shaders/energy.slang`,
//! which the program embeds, and calls its function `energy`, which returns
//! `weight * dot(v, v)`. The call gives the function two vectors `v` and three
//! weights, whose tensors have different shapes, so that it runs once for
//! each pair of a weight and a vector. The example also computes the
//! gradients of both tensors, the derivatives of the sum of all energies with
//! respect to each of their elements.
//!
//! The example prints the name of the adapter on standard error, and the
//! inputs and results on standard output. It computes the same values on the
//! central processing unit (CPU) and exits with a failure status when any
//! result differs. The inputs are small whole numbers and `a` is 2.5, so
//! every result is exact on every adapter. On any error, it prints the error
//! and each error that caused it on standard error and exits with a failure
//! status.
//!
//! Run it from the root of the workspace on the sample shader:
//!
//! ```sh
//! cargo run -p slang-rust-examples --bin compute-kernel -- examples/shaders/saxpy.slang
//! ```
//!
//! The program needs a GPU driver or a software driver, such as lavapipe on
//! Linux. It loads the Slang shared library of the Vulkan SDK when it starts,
//! so `$VULKAN_SDK/lib` has to be on `LD_LIBRARY_PATH` on Linux or on
//! `DYLD_LIBRARY_PATH` on macOS, and the SDK's `Bin` directory on `PATH` on
//! Windows.

#![expect(
    clippy::print_stdout,
    reason = "the example prints its inputs and results on standard output"
)]
#![expect(
    clippy::print_stderr,
    reason = "the example prints the adapter and its errors on standard error"
)]

#[path = "../shared/report.rs"]
mod report;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slango::{Buffer, Device, DeviceOptions, Tensor};

use crate::report::report;

const USAGE: &str = "\
Usage: compute-kernel <FILE>

Runs the kernel saxpy of the Slang file FILE on the GPU, which computes
result = a * x + y for each element. Then calls the function energy, which
the program embeds, with tensors of different shapes, and computes its
gradients. Prints all results and checks them against the same computation on
the CPU.

Options:
  -h, --help  Print this help
";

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
    let mut args = std::env::args_os().skip(1);
    let file = match (args.next(), args.next()) {
        (Some(arg), None) if arg == "-h" || arg == "--help" => {
            print!("{USAGE}");
            return Ok(());
        }
        (Some(file), None) => PathBuf::from(file),
        _ => return Err("expected one Slang file, see --help".into()),
    };

    let device = Device::new(&DeviceOptions::default())?;
    eprintln!("running on {}", device.adapter_name());
    run_kernel(&device, &file)?;
    println!();
    call_function(&device)
}

fn run_kernel(device: &Device, file: &Path) -> Result<(), Box<dyn Error>> {
    let module = device.load_module(file)?;
    let saxpy = module.kernel("saxpy")?;

    let a = 2.5_f32;
    let x: Vec<f32> = (0..8_u16).map(f32::from).collect();
    let y: Vec<f32> = (1..=8_u16).rev().map(f32::from).collect();
    let count = u32::try_from(x.len())?;

    let x_buffer = Buffer::from_slice(device, &x)?;
    let y_buffer = Buffer::from_slice(device, &y)?;
    let result_buffer = Buffer::<f32>::zeroed(device, x.len())?;
    saxpy
        .call()
        .set("a", a)
        .set("count", count)
        .bind("x", &x_buffer)
        .bind("y", &y_buffer)
        .bind("result", &result_buffer)
        .dispatch([count, 1, 1])?;
    let result = result_buffer.read()?;

    println!(
        "kernel {} with a = {a:?} over {count} elements",
        saxpy.name()
    );
    println!("x      = {x:?}");
    println!("y      = {y:?}");
    println!("result = {result:?}");

    let expected: Vec<f32> = x.iter().zip(&y).map(|(x, y)| a * x + y).collect();
    check("results", &result, &expected)?;
    println!("every result equals a * x + y as the CPU computes it");
    Ok(())
}

fn call_function(device: &Device) -> Result<(), Box<dyn Error>> {
    let module =
        device.load_module_from_source("energy", include_str!("../../shaders/energy.slang"))?;
    let energy = module.function("energy")?;

    let vectors = [[1.0_f32, 2.0, 3.0], [4.0, 5.0, 6.0]];
    let weights = [1.0_f32, 2.0, 3.0];
    let v_gradient = Tensor::zeroed(device, &[2, 3])?;
    let v = Tensor::from_slice(device, &[2, 3], vectors.as_flattened())?
        .attach_gradient(&v_gradient)?;
    let weight_gradient = Tensor::zeroed(device, &[3, 1])?;
    let weight =
        Tensor::from_slice(device, &[3, 1], &weights)?.attach_gradient(&weight_gradient)?;
    let one = Tensor::from_slice(device, &[], &[1.0_f32])?;

    let result = energy
        .call()
        .tensor("v", &v)
        .tensor("weight", &weight)
        .evaluate::<f32>()?;
    energy
        .call()
        .tensor("v", &v)
        .tensor("weight", &weight)
        .cotangent(&one)
        .backward()?;

    println!("function {} over tensors", energy.name());
    for (name, tensor) in [
        ("v", &v),
        ("weight", &weight),
        ("result", &result),
        ("gradient of v", &v_gradient),
        ("gradient of weight", &weight_gradient),
    ] {
        println!("{name:<18} {:?} = {:?}", tensor.shape(), tensor.read()?);
    }

    let squares = vectors.map(|v| v.iter().map(|x| x * x).sum::<f32>());
    let energies: Vec<f32> = weights
        .iter()
        .flat_map(|weight| squares.map(|square| weight * square))
        .collect();
    check("energies", &result.read()?, &energies)?;
    let weight_sum: f32 = weights.iter().sum();
    let by_v: Vec<f32> = vectors
        .as_flattened()
        .iter()
        .map(|x| 2.0 * weight_sum * x)
        .collect();
    check("gradient of v", &v_gradient.read()?, &by_v)?;
    let by_weight = [squares.iter().sum::<f32>(); 3];
    check("gradient of weight", &weight_gradient.read()?, &by_weight)?;
    println!("every result and every gradient equals the value that the CPU computes");
    Ok(())
}

/// Fails when the values `computed` of the GPU differ from `expected`, the
/// values of the CPU.
fn check(what: &str, computed: &[f32], expected: &[f32]) -> Result<(), Box<dyn Error>> {
    if computed == expected {
        return Ok(());
    }
    Err(
        format!("the GPU computed the {what} {computed:?}, but the CPU computes {expected:?}")
            .into(),
    )
}
