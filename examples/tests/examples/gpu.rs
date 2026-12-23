mod fit_function;
mod generated;
#[cfg(feature = "rhi")]
mod path_tracer;
mod shader_playground;
mod windowed_renderer;

use std::ffi::OsStr;
use std::fs;
use std::process::Output;

use crate::common::{rewrite, run, scratch_copy};

fn compute_kernel(file: impl AsRef<OsStr>) -> Output {
    run(env!("CARGO_BIN_EXE_compute-kernel"), &[file])
}

#[test]
fn compute_kernel_runs_a_kernel_and_a_function_and_prints_the_checked_results() {
    let output = compute_kernel("shaders/saxpy.slang");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {stderr}", output.status);
    assert!(stderr.starts_with("running on "), "{stderr}");
    let stdout = String::from_utf8(output.stdout).expect("the report is UTF-8");
    insta::assert_snapshot!("compute_kernel", stdout);
}

#[test]
fn compute_kernel_reports_a_compile_error_on_standard_error() {
    let output = compute_kernel("shaders/broken.slang");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert!(
        stderr.contains("compute-kernel: cannot compile a Slang module"),
        "{stderr}"
    );
    assert!(
        stderr.contains("undefined identifier 'undefinedValue'"),
        "{stderr}"
    );
}

#[test]
fn compute_kernel_reports_a_missing_file_on_standard_error() {
    let output = compute_kernel("shaders/missing.slang");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert!(
        stderr.contains("compute-kernel: cannot read a Slang file: `shaders/missing.slang`"),
        "{stderr}"
    );
    assert!(stderr.contains("  caused by: "), "{stderr}");
}

#[test]
fn compute_kernel_fails_when_the_gpu_and_the_cpu_disagree() {
    let path = scratch_copy("compute-kernel", "saxpy.slang", "wrong-formula");
    let source = fs::read_to_string(&path).expect("the copied shader is read");
    let wrong = source.replace("a * x[id.x] + y[id.x]", "a * x[id.x] - y[id.x]");
    assert_ne!(wrong, source);
    rewrite(&path, &wrong);

    let output = compute_kernel(&path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(
            "compute-kernel: the GPU computed the results \
             [-8.0, -4.5, -1.0, 2.5, 6.0, 9.5, 13.0, 16.5], but the CPU computes \
             [8.0, 9.5, 11.0, 12.5, 14.0, 15.5, 17.0, 18.5]"
        ),
        "{stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("every result"), "{stdout}");
}

#[test]
fn typed_kernel_advances_the_particles_and_prints_the_checked_results() {
    let output = run::<&str>(env!("CARGO_BIN_EXE_typed-kernel"), &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {stderr}", output.status);
    assert!(stderr.starts_with("running on "), "{stderr}");
    let stdout = String::from_utf8(output.stdout).expect("the report is UTF-8");
    insta::assert_snapshot!("particles", stdout);
}
