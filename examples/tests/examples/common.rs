use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use slango::{Device, DeviceOptions};

#[cfg(feature = "wgpu")]
use crate::frames::OPTIONS;

/// Runs the example binary at `bin` with `args` in the directory of the
/// examples package, where the paths of the shaders start.
pub(crate) fn run<S: AsRef<OsStr>>(bin: &str, args: &[S]) -> Output {
    Command::new(bin)
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("the example starts")
}

/// Runs the example as [`run`] does, asserts that it succeeds and first names
/// its adapter on standard error, and returns its output.
pub(crate) fn run_on_adapter<S: AsRef<OsStr>>(bin: &str, args: &[S]) -> Output {
    let output = run(bin, args);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stderr.starts_with("running on "),
        "{}: {stderr}{stdout}",
        output.status
    );
    output
}

/// Asserts that the example prints its usage, which starts with
/// `first_line`, for `--help` and `-h`, and nothing on standard error.
pub(crate) fn assert_prints_usage(bin: &str, first_line: &str) {
    for flag in ["--help", "-h"] {
        let output = run(bin, &[flag]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{}: {stderr}", output.status);
        assert_eq!(stderr, "");
        let stdout = String::from_utf8(output.stdout).expect("the usage is UTF-8");
        assert!(stdout.starts_with(first_line), "{stdout}");
    }
}

/// Asserts that the usage of a windowed example ends with the options that
/// both windowed examples share.
#[cfg(feature = "wgpu")]
pub(crate) fn assert_lists_the_windowed_options(bin: &str) {
    let output = run(bin, &["--help"]);
    let stdout = String::from_utf8(output.stdout).expect("the usage is UTF-8");
    assert!(stdout.ends_with(OPTIONS), "{stdout}");
}

/// Asserts that the example fails with exit status 1 for `args`, prints
/// nothing on standard output, and prints exactly `message` after its name
/// on standard error.
pub(crate) fn assert_fails_with(bin: &str, args: &[&str], message: &str) {
    let name = Path::new(bin)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .expect("the binary has a name");
    let output = run(bin, args);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(stderr, format!("{name}: {message}\n"));
}

/// Asserts that a windowed example rejects each wrong use of `--frames`
/// and of its file argument, with `shader` as a valid file.
#[cfg(feature = "wgpu")]
pub(crate) fn assert_rejects_bad_arguments(bin: &str, shader: &str) {
    assert_fails_with(bin, &[shader, "--frames"], "--frames needs a number");
    for value in ["many", "-1", "2.5"] {
        assert_fails_with(
            bin,
            &["--frames", value, shader],
            "--frames needs a whole number",
        );
    }
    assert_fails_with(
        bin,
        &["--frames", "0", shader],
        "--frames needs a number above zero",
    );
    let one_file = "expected one Slang file, see --help";
    assert_fails_with(bin, &[shader, "shaders/scale.slang"], one_file);
    assert_fails_with(bin, &[], one_file);
    assert_fails_with(bin, &["--frames", "3"], one_file);
}

/// The name of the backend of the build, which every device of the tests
/// runs on and the output of every test names.
#[cfg(feature = "wgpu")]
const BACKEND: &str = "wgpu";
#[cfg(feature = "rhi")]
const BACKEND: &str = "rhi";

/// Creates a device of the backend of the build on the adapter that the
/// backend chooses, as [`opened`] returns it.
pub(crate) fn device() -> Device {
    opened(Device::new(&DeviceOptions::default()), "platform")
}

/// Returns the device of `result`, whose device type `device_type` names,
/// and prints the backend, the device type, and the adapter, which the
/// output of a failed test then shows.
fn opened(result: slango::Result<Device>, device_type: &str) -> Device {
    let device = result.unwrap_or_else(|error| {
        panic!("a device of the backend {BACKEND} and the type {device_type}: {error:?}")
    });
    println!(
        "slango gpu test backend: {BACKEND}, device type: {device_type}, adapter: {}",
        device.adapter_name()
    );
    device
}

/// Prints `line`, the line of a skipped test, or fails the test with it when
/// the environment variable `require` is `1`.
#[cfg(feature = "rhi")]
fn skip_unless_required(require: &str, line: &str) {
    assert!(
        std::env::var_os(require).is_none_or(|value| value != "1"),
        "{line}, and {require} is 1"
    );
    println!("{line}");
}

/// The environment variable that makes a test of ray tracing fail instead of
/// skipping on a device that lacks a feature that it needs.
#[cfg(feature = "rhi")]
const REQUIRE_RAY_TRACING: &str = "SLANG_RUST_REQUIRE_RAY_TRACING";

/// A part of ray tracing that a test needs of its device.
#[cfg(feature = "rhi")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum RayTracingFeature {
    AccelerationStructures,
    Pipelines,
    RayQueries,
}

#[cfg(feature = "rhi")]
impl RayTracingFeature {
    fn offered_by(self, support: slango::RayTracingSupport) -> bool {
        match self {
            Self::AccelerationStructures => support.acceleration_structures(),
            Self::Pipelines => support.pipelines(),
            Self::RayQueries => support.ray_queries(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::AccelerationStructures => "acceleration structures",
            Self::Pipelines => "ray tracing pipelines",
            Self::RayQueries => "ray queries",
        }
    }
}

/// Creates the device of the tests for the test of ray tracing `test`, or
/// prints the line of a skip and returns `None` when the device lacks a
/// feature of `needs`.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_RAY_TRACING`
/// is `1`, as it is in continuous integration, and it fails as every test of
/// the tier does when it finds no adapter or the device does not open.
#[cfg(feature = "rhi")]
pub(crate) fn ray_tracing_device(test: &str, needs: &[RayTracingFeature]) -> Option<Device> {
    with_ray_tracing(test, device(), needs)
}

/// Returns `device` for the test of ray tracing `test`, or prints the line
/// of a skip and returns `None` when the device lacks a feature of `needs`,
/// as [`ray_tracing_device`] does.
#[cfg(feature = "rhi")]
fn with_ray_tracing(test: &str, device: Device, needs: &[RayTracingFeature]) -> Option<Device> {
    let support = device.ray_tracing_support();
    let Some(missing) = needs.iter().find(|feature| !feature.offered_by(support)) else {
        return Some(device);
    };
    skip_unless_required(
        REQUIRE_RAY_TRACING,
        &format!(
            "slango ray tracing test skipped: {test} needs {}, which {} lacks",
            missing.name(),
            device.adapter_name()
        ),
    );
    None
}

/// The environment variable that makes a test of bindless resources fail
/// instead of skipping on a device that lacks them.
#[cfg(feature = "rhi")]
const REQUIRE_BINDLESS: &str = "SLANG_RUST_REQUIRE_BINDLESS";

/// Creates the device of the tests for the test of bindless resources `test`,
/// or prints the line of a skip and returns `None` when the device does not
/// offer them.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_BINDLESS` is
/// `1`, and it fails as every test of the tier does when it finds no adapter
/// or the device does not open.
#[cfg(feature = "rhi")]
pub(crate) fn bindless_device(test: &str) -> Option<Device> {
    with_bindless(test, device())
}

/// Creates the device of the tests for the test `test` of ray tracing with
/// bindless resources, or prints the line of a skip and returns `None` when
/// the device lacks one of them, as [`ray_tracing_device`] and
/// [`bindless_device`] do.
#[cfg(feature = "rhi")]
pub(crate) fn bindless_ray_tracing_device(
    test: &str,
    needs: &[RayTracingFeature],
) -> Option<Device> {
    with_bindless(test, ray_tracing_device(test, needs)?)
}

#[cfg(feature = "rhi")]
fn with_bindless(test: &str, device: Device) -> Option<Device> {
    if device.supports_bindless() {
        return Some(device);
    }
    skip_unless_required(
        REQUIRE_BINDLESS,
        &format!(
            "slango bindless test skipped: {test} needs bindless resources, which {} lacks",
            device.adapter_name()
        ),
    );
    None
}

/// The environment variable that makes a test of cooperative vectors fail
/// instead of skipping on a device that lacks a part that it needs.
#[cfg(feature = "rhi")]
const REQUIRE_COOPERATIVE_VECTORS: &str = "SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS";

/// Creates the device of the tests for the test `test`, which trains with
/// cooperative vectors, or prints the line of a skip and returns `None` when
/// the device does not offer that.
///
/// The test fails instead of skipping when
/// `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is `1`, and it fails as every
/// test of the tier does when it finds no adapter or the device does not
/// open.
#[cfg(feature = "rhi")]
pub(crate) fn cooperative_training_device(test: &str) -> Option<Device> {
    let device = device();
    if device.cooperative_vector_support().training() {
        return Some(device);
    }
    skip_unless_required(
        REQUIRE_COOPERATIVE_VECTORS,
        &format!(
            "slango cooperative vector test skipped: {test} needs training with cooperative vectors, which {} lacks",
            device.adapter_name()
        ),
    );
    None
}

/// The environment variable that makes a test of the CUDA device fail
/// instead of skipping when slang-rhi lists no CUDA adapter.
#[cfg(feature = "optix")]
const REQUIRE_CUDA: &str = "SLANG_RUST_REQUIRE_CUDA";

/// The environment variable that names the directory of the OptiX headers
/// of the tests of OptiX, which the recipe `test-rhi` sets.
#[cfg(feature = "optix")]
const OPTIX_INCLUDE_DIR: &str = "SLANG_RUST_OPTIX_INCLUDE_DIR";

/// Creates a device of the type `DeviceType::Cuda` with the OptiX headers
/// that `SLANG_RUST_OPTIX_INCLUDE_DIR` names for the test `test`, or prints
/// the line of a skip and returns `None` when slang-rhi lists no CUDA
/// adapter, or when the device lacks a feature of `needs`, as
/// [`ray_tracing_device`] does.
///
/// Without a CUDA adapter, the test fails instead of skipping when
/// `SLANG_RUST_REQUIRE_CUDA` is `1`. The device is selected by an empty
/// name, which the first adapter of the list matches, so an empty list is
/// the only error of the kind `NoAdapter` that has no source. The test fails
/// when slang-rhi cannot list the adapters, when the device of a listed
/// adapter does not open, and when slang-rhi lists a CUDA adapter and
/// `SLANG_RUST_OPTIX_INCLUDE_DIR` is unset.
#[cfg(feature = "optix")]
pub(crate) fn optix_device(test: &str, needs: &[RayTracingFeature]) -> Option<Device> {
    let mut options = DeviceOptions::default();
    options.device_type = slango::DeviceType::Cuda;
    options.adapter = slango::AdapterSelection::Name(String::new());
    options.optix_include_dir = std::env::var_os(OPTIX_INCLUDE_DIR).map(PathBuf::from);
    let result = Device::new(&options);
    if result.as_ref().is_err_and(|error| {
        error.kind() == slango::ErrorKind::NoAdapter && std::error::Error::source(error).is_none()
    }) {
        skip_unless_required(
            REQUIRE_CUDA,
            &format!("slango CUDA test skipped: {test} found no CUDA adapter"),
        );
        return None;
    }
    let device = opened(result, "CUDA");
    assert!(
        options.optix_include_dir.is_some(),
        "{OPTIX_INCLUDE_DIR} is not set, so the test has no directory of the OptiX headers"
    );
    with_ray_tracing(test, device, needs)
}

/// Returns the path of the shader `file` under `examples/shaders/`.
pub(crate) fn shader(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("shaders")
        .join(file)
}

/// Copies the shader `file` into the empty directory `example/name` under
/// the scratch directory of the tests, and returns the path of the copy.
pub(crate) fn scratch_copy(example: &str, file: &str, name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(example)
        .join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("the old scratch directory is removed");
    }
    fs::create_dir_all(&dir).expect("the scratch directory is created");
    let path = dir.join(file);
    fs::copy(shader(file), &path).expect("the shader is copied");
    path
}

/// Writes `source` to the file at `path` and moves its modification time
/// 10 seconds past the old one, so that a reload sees the change on a file
/// system with coarse timestamps.
pub(crate) fn rewrite(path: &Path, source: &str) {
    let modified = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .expect("the modification time is read");
    fs::write(path, source).expect("the shader is written");
    fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(modified + Duration::from_secs(10)))
        .expect("the modification time is set");
}
