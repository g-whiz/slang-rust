//! The tests of the example `fit-function`, which run the built program and
//! check the losses that it prints. The output of a test holds the adapter
//! and the losses.

#[cfg(feature = "rhi")]
use crate::common::cooperative_training_device;
use crate::common::{device, run, run_on_adapter};

const BIN: &str = env!("CARGO_BIN_EXE_fit-function");

/// Returns the number after `label` on the line of `stdout` that starts
/// with it.
fn loss(stdout: &str, label: &str) -> f32 {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix(label))
        .unwrap_or_else(|| panic!("no line starts with `{label}`: {stdout}"))
        .parse()
        .unwrap_or_else(|error| panic!("`{label}` has no number: {error}: {stdout}"))
}

/// Runs the program with `args`, and checks that it prints every loss, that
/// the first is large, and that the last ones are small.
fn assert_fits(args: &[&str]) {
    let output = run_on_adapter(BIN, args);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    println!("{stderr}{stdout}");
    let first = loss(&stdout, "step   1: mean loss ");
    for step in [100, 200, 300, 400, 500] {
        loss(&stdout, &format!("step {step}: mean loss "));
    }
    let last = loss(&stdout, "lowest mean loss of the last 10 steps: ");
    assert!(first > 0.1, "the first loss {first:e} is already small");
    assert!(last <= 0.001, "the last loss {last:e} is above 0.001");
}

#[test]
fn fit_function_lowers_the_loss_of_the_plain_network_below_its_bound() {
    assert_fits(&[]);
}

#[cfg(feature = "rhi")]
#[test]
fn fit_function_lowers_the_loss_of_the_cooperative_network_below_its_bound() {
    let test = "gpu::fit_function::fit_function_lowers_the_loss_of_the_cooperative_network_below_its_bound";
    if cooperative_training_device(test).is_some() {
        assert_fits(&["--mode", "cooperative"]);
    }
}

#[test]
fn fit_function_names_the_missing_part_of_a_device_without_cooperative_training() {
    let device = device();
    let support = device.cooperative_vector_support();
    if support.training() {
        println!("the device trains with cooperative vectors, so no part is missing");
        return;
    }
    let output = run(BIN, &["--mode", "cooperative"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    let missing = if cfg!(feature = "wgpu") {
        "cooperative vectors need the feature `rhi` of slango"
    } else if support.inferencing() {
        "the layout Training needs the training feature of cooperative vectors"
    } else {
        "the layout Training needs the feature CooperativeVector of slang-rhi"
    };
    assert!(
        stderr.contains(&format!(
            "fit-function: cannot create a cooperative vector matrix: {missing}"
        )),
        "{stderr}"
    );
}
