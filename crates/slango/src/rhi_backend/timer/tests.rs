use std::num::NonZeroU64;
use std::time::Duration;

use super::elapsed;

#[test]
fn ticks_become_a_duration_without_an_overflow_of_the_product() {
    let time = |ticks: [u64; 2], frequency| elapsed(&ticks, NonZeroU64::new(frequency));
    assert_eq!(time([5, 5], 1), Ok(Duration::ZERO));
    assert_eq!(
        time([100, 350], 1_000_000_000),
        Ok(Duration::from_nanos(250))
    );
    assert_eq!(time([0, 3], 2_000_000_000), Ok(Duration::from_nanos(1)));
    assert_eq!(
        time([0, 31_250_000], 31_250_000),
        Ok(Duration::from_secs(1))
    );
    assert_eq!(
        time([0, u64::MAX], 1_000_000_000),
        Ok(Duration::from_nanos(u64::MAX)),
        "the product has more than 64 bits"
    );
    assert_eq!(
        time([0, u64::MAX], 1),
        Ok(Duration::from_secs(u64::MAX)),
        "the longest time that two timestamps can give"
    );
}

#[test]
fn a_clock_that_ran_backwards_or_has_no_frequency_gives_no_time() {
    let detail =
        |ticks: &[u64], frequency| elapsed(ticks, NonZeroU64::new(frequency)).expect_err("no time");
    assert_eq!(
        detail(&[8, 7], 1),
        "the timestamp 7 at the end is below the timestamp 8 at the start"
    );
    assert_eq!(
        detail(&[7, 8], 0),
        "the device reports no frequency for its timestamps"
    );
    assert_eq!(
        detail(&[1], 1),
        "slang-rhi returned 1 timestamps in place of 2"
    );
}
