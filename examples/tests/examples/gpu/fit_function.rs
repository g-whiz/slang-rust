//! The test of the example `fit-function`, which runs the built program and
//! checks the losses that it prints. The output of the test holds the adapter
//! and the losses.

use crate::common::run;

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

#[test]
fn fit_function_lowers_the_loss_of_the_plain_network_below_its_bound() {
    let output = run(BIN, &["--mode", "plain"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    println!("{stderr}{stdout}");
    assert!(output.status.success(), "{}: {stderr}", output.status);
    assert!(stderr.starts_with("running on "), "{stderr}");
    let first = loss(&stdout, "step   1: mean loss ");
    let last = loss(&stdout, "lowest mean loss of the last 10 steps: ");
    assert!(first > 0.1, "the first loss {first:e} is already small");
    assert!(last <= 0.001, "the last loss {last:e} is above 0.001");
}
