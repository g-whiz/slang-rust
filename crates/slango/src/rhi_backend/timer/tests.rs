use super::nanoseconds;

#[test]
fn ticks_become_nanoseconds_without_an_overflow_of_the_product() {
    assert_eq!(nanoseconds(&[5, 5], 1), Ok(0));
    assert_eq!(nanoseconds(&[100, 350], 1_000_000_000), Ok(250));
    assert_eq!(nanoseconds(&[0, 3], 2_000_000_000), Ok(1));
    assert_eq!(nanoseconds(&[0, 31_250_000], 31_250_000), Ok(1_000_000_000));
    assert_eq!(
        nanoseconds(&[0, u64::MAX], 1_000_000_000),
        Ok(u64::MAX),
        "the product has more than 64 bits"
    );
}

#[test]
fn a_clock_that_ran_backwards_or_has_no_frequency_gives_no_time() {
    let detail = |ticks: &[u64], frequency| nanoseconds(ticks, frequency).expect_err("no time");
    assert_eq!(
        detail(&[8, 7], 1),
        "the timestamp 7 at the end is below the timestamp 8 at the start"
    );
    assert_eq!(
        detail(&[7, 8], 0),
        "the device reports no frequency for its timestamps"
    );
    assert_eq!(
        detail(&[0, u64::MAX], 999_999_999),
        "18446744073709551615 ticks at 999999999 ticks for each second do not fit in 64 bits of nanoseconds"
    );
    assert_eq!(
        detail(&[1], 1),
        "slang-rhi returned 1 timestamps in place of 2"
    );
}
