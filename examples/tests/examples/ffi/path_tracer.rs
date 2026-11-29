use std::ffi::OsStr;
use std::path::PathBuf;

use crate::common::{assert_fails_with, assert_prints_usage, run};

const BIN: &str = env!("CARGO_BIN_EXE_path-tracer");

#[test]
fn path_tracer_prints_its_usage_for_help() {
    assert_prints_usage(BIN, "Usage: path-tracer [OPTIONS]\n");
}

#[test]
fn path_tracer_rejects_each_wrong_number() {
    for option in ["--width", "--height", "--samples"] {
        assert_fails_with(BIN, &[option], &format!("{option} needs a number"));
        for value in ["many", "-1", "2.5"] {
            assert_fails_with(
                BIN,
                &[option, value],
                &format!("{option} needs a whole number"),
            );
        }
        assert_fails_with(
            BIN,
            &[option, "0"],
            &format!("{option} needs a number above zero"),
        );
    }
}

#[test]
fn path_tracer_rejects_a_wrong_mode_a_missing_path_and_an_unknown_argument() {
    for args in [&["--mode"][..], &["--mode", "raster"]] {
        assert_fails_with(BIN, args, "--mode needs pipeline or query");
    }
    assert_fails_with(BIN, &["--output"], "--output needs a path");
    assert_fails_with(
        BIN,
        &["scene.slang"],
        "unknown argument `scene.slang`, see --help",
    );
}

#[test]
fn path_tracer_reports_a_file_that_it_cannot_create_before_it_opens_a_device() {
    let output = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("path-tracer")
        .join("missing")
        .join("image.png");
    let result = run(BIN, &[OsStr::new("--output"), output.as_os_str()]);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&result.stdout), "");
    assert!(
        stderr.starts_with(&format!(
            "path-tracer: cannot write `{}`: ",
            output.display()
        )),
        "{stderr}"
    );
    assert!(!stderr.contains("running on"), "{stderr}");
}
