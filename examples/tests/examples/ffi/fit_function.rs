use crate::common::{assert_fails_with, assert_prints_usage};

const BIN: &str = env!("CARGO_BIN_EXE_fit-function");

#[test]
fn fit_function_prints_its_usage_for_help() {
    assert_prints_usage(BIN, "Usage: fit-function [OPTIONS]\n");
}

#[test]
fn fit_function_rejects_a_wrong_mode_and_an_unknown_argument() {
    for args in [&["--mode"][..], &["--mode", "fancy"]] {
        assert_fails_with(BIN, args, "--mode needs plain or cooperative");
    }
    assert_fails_with(
        BIN,
        &["shader.slang"],
        "unknown argument `shader.slang`, see --help",
    );
}
