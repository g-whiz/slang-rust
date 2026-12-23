#[path = "../../src/bin/fit-function/checks.rs"]
mod checks;

use std::ffi::OsString;

use checks::{LOSS_BOUND, Mode, check_fit, parse_args};

#[test]
fn parse_args_reads_the_mode_plain_and_takes_it_by_default() {
    for args in [&[][..], &["--mode", "plain"]] {
        let mode = parse_args(args.iter().map(OsString::from)).expect("the arguments are valid");
        assert!(matches!(mode, Some(Mode::Plain)), "{args:?}");
    }
}

#[test]
fn parse_args_reads_the_mode_cooperative() {
    let args = ["--mode", "cooperative"].map(OsString::from);
    let mode = parse_args(args).expect("the arguments are valid");
    assert!(matches!(mode, Some(Mode::Cooperative)));
}

#[test]
fn check_fit_returns_the_lowest_loss_up_to_the_bound() {
    assert_eq!(check_fit(&[0.5, LOSS_BOUND, 0.25]), Ok(LOSS_BOUND));
}

#[test]
fn check_fit_rejects_losses_above_the_bound() {
    for loss in [LOSS_BOUND.next_up(), f32::INFINITY] {
        let error = check_fit(&[loss, 0.5]).expect_err("the loss is above the bound");
        assert!(error.ends_with("is above 1e-3"), "{error}");
    }
}

#[test]
fn check_fit_rejects_a_loss_that_is_not_a_number_beside_a_low_loss() {
    for losses in [[f32::NAN, 0.0], [0.0, f32::NAN]] {
        let error = check_fit(&losses).expect_err("one loss is not a number");
        assert!(error.ends_with("a loss is not a number"), "{error}");
    }
}
