use super::{AdamOptions, SOURCE, Written, check_disjoint, check_rate, check_sizes, correction};
use crate::call::Subject;
use crate::error::{ErrorKind, Result};
use crate::function::Grid;

fn assert_refused(result: Result<()>, text: &str) {
    let error = result.expect_err("the check fails");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.to_string(), text);
}

#[test]
fn options_at_the_ends_of_their_ranges_pass() -> Result<()> {
    AdamOptions::default().check()?;
    AdamOptions::default()
        .with_rate(0.0)
        .with_beta1(0.0)
        .with_beta2(0.0)
        .with_epsilon(f32::MIN_POSITIVE)
        .check()?;
    let below_one = 1.0_f32.next_down();
    AdamOptions::default()
        .with_beta1(below_one)
        .with_beta2(below_one)
        .check()
}

#[test]
fn options_outside_their_ranges_are_refused() {
    let options = AdamOptions::default();
    for rate in [-0.001, f32::NAN, f32::INFINITY] {
        let detail = format!("the rate is {rate}, and it must be finite and not negative");
        assert_refused(
            options.clone().with_rate(rate).check(),
            &format!("cannot create an optimizer: {detail}"),
        );
        assert_refused(check_rate("step", rate), &format!("cannot step: {detail}"));
    }
    for beta in [-0.1, 1.0, f32::NAN, f32::INFINITY] {
        for (name, options) in [
            ("beta1", options.clone().with_beta1(beta)),
            ("beta2", options.clone().with_beta2(beta)),
        ] {
            assert_refused(
                options.check(),
                &format!(
                    "cannot create an optimizer: `{name}` is {beta}, and it must be at least 0 and less than 1"
                ),
            );
        }
    }
    let subnormal = f32::MIN_POSITIVE.next_down();
    for epsilon in [0.0, subnormal, -1e-8, f32::NAN, f32::INFINITY] {
        assert_refused(
            options.clone().with_epsilon(epsilon).check(),
            &format!(
                "cannot create an optimizer: `epsilon` is {epsilon:e}, and it must be finite and at least 1.1754944e-38, because a device can round a smaller number to 0"
            ),
        );
    }
}

/// With the share 0.5, the mean of equal gradients is 1/2, 3/4, and 7/8 of
/// the gradient after one, two, and three steps.
#[test]
fn a_correction_undoes_the_start_of_a_mean_at_zero() {
    let bits = |factors: [f32; 3]| factors.map(f32::to_bits);
    assert_eq!(
        bits([1, 2, 3].map(|step| correction(0.5, step))),
        bits([2.0, 4.0 / 3.0, 8.0 / 7.0])
    );
    assert_eq!(correction(0.0, 1).to_bits(), 1.0_f32.to_bits());
    assert_eq!(correction(0.999, u32::MAX).to_bits(), 1.0_f32.to_bits());
}

fn written(position: usize, part: &'static str, buffer: usize, start: usize) -> Written {
    Written {
        position,
        part,
        buffer,
        range: start..start + 4,
    }
}

#[test]
fn elements_that_a_step_writes_once_pass() -> Result<()> {
    check_disjoint(&[
        written(0, "", 1, 4),
        written(0, "the gradient of ", 2, 0),
        written(1, "", 1, 0),
        written(1, "the gradient of ", 2, 4),
        written(2, "", 1, 8),
        written(2, "the gradient of ", 3, 8),
    ])
}

#[test]
fn elements_that_a_step_writes_twice_are_refused() {
    assert_refused(
        check_disjoint(&[
            written(0, "", 1, 7),
            written(1, "", 2, 4),
            written(2, "", 1, 4),
        ]),
        "cannot create an optimizer: the tensor `parameters[0]` and the tensor `parameters[2]` share elements",
    );
    let whole = Written {
        range: 0..100,
        ..written(0, "the gradient of ", 1, 0)
    };
    assert_refused(
        check_disjoint(&[whole, written(1, "", 1, 90), written(2, "", 1, 50)]),
        "cannot create an optimizer: the gradient of the tensor `parameters[0]` and the tensor `parameters[1]` share elements",
    );
}

#[test]
fn a_buffer_that_the_device_cannot_bind_is_refused() -> Result<()> {
    check_sizes(16, 16, 16, 16)?;
    for (name, [values, gradient, mean]) in [
        ("param", [20, 16, 16]),
        ("grad", [16, 20, 16]),
        ("mean", [16, 16, 20]),
    ] {
        assert_refused(
            check_sizes(values, gradient, mean, 16),
            &format!(
                "cannot call a kernel: the buffer for the parameter `{name}` of the kernel `slango_adam` has 20 bytes, and the device can bind at most 16 bytes"
            ),
        );
    }
    Ok(())
}

#[test]
fn the_kernel_runs_groups_of_the_size_that_its_grid_counts() {
    let grid = Grid::of(Subject::Kernel("k"), &[1], [u32::MAX; 3]).expect("one element fits");
    let attribute = format!("[numthreads({}, 1, 1)]", grid.row);
    assert!(SOURCE.contains(&attribute), "{attribute}");
}
