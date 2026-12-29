use std::time::Duration;

use slango::{Buffer, Device, Error, ErrorKind, Result};

use super::{LONG, STEP, advance, assert_finishes, assert_refused, device};
use crate::common::kernel;

/// A kernel whose cost grows with `rounds`.
pub(super) const WORK: &str = r#"
RWStructuredBuffer<uint> data;
uniform uint rounds;

[shader("compute")]
[numthreads(64, 1, 1)]
void work(uint3 id : SV_DispatchThreadID)
{
    uint value = data[id.x] + id.x;
    for (uint i = 0; i < rounds; ++i)
        value = value * 1664525 + 1013904223;
    data[id.x] = value;
}
"#;

/// Times a cheap pass several times and a costly one once, after a pass
/// without a timer that makes the driver compile the kernel. Other work on
/// the machine can only make a pass longer, so the shortest cheap one counts.
pub(in crate::gpu) fn assert_a_costly_pass_takes_longer(device: &Device) -> Result<()> {
    let kernel = kernel(device, WORK, "work");
    let data = Buffer::<u32>::zeroed(device, 64)?;
    let mut call = kernel.call();
    call.bind("data", &data);
    call.set("rounds", 1_u32).dispatch([64, 1, 1])?;
    data.read()?;
    let mut batch = device.batch()?;
    let mut timers = Vec::new();
    for rounds in [1_u32, 1, 1, 1, 1, 1_000_000] {
        call.set("rounds", rounds);
        let (value, timer) = batch.time(|batch| {
            call.record(batch, [64, 1, 1])?;
            Ok(rounds)
        })?;
        assert_eq!(value, rounds);
        assert_eq!(timer.elapsed()?, None, "the batch is not submitted");
        timers.push(timer);
    }
    batch.submit()?;
    data.read()?;
    let durations = timers
        .iter()
        .map(|timer| Ok(timer.elapsed()?.expect("the batch has finished")))
        .collect::<Result<Vec<Duration>>>()?;
    let (costly, cheap) = durations.split_last().expect("the costly pass");
    let shortest = cheap.iter().min().expect("a cheap pass");
    assert!(
        costly > shortest,
        "the cheap passes took {cheap:?} and the costly one {costly:?}"
    );
    Ok(())
}

#[test]
fn a_costly_pass_takes_longer_than_a_cheap_one() -> Result<()> {
    assert_a_costly_pass_takes_longer(&device())
}

#[test]
fn a_failure_of_the_timed_closure_is_returned_and_leaves_the_batch_usable() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    let result = batch.time(|batch| {
        advance(batch, &kernel, &data, 1)?;
        kernel.call().bind("data", &data).record(batch, [4, 1, 1])
    });
    assert_refused(
        result,
        ErrorKind::InvalidArgument,
        "the parameter `step` of the kernel `advance` is not set",
    );
    advance(&mut batch, &kernel, &data, 2)?;
    batch.submit()?;
    assert_eq!(data.read()?, [5; 4], "the commands before the failure stay");
    Ok(())
}

#[test]
fn a_timed_closure_that_leaves_another_batch_is_refused() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    let mut first = None;
    let result = batch.time(|batch| {
        first = Some(std::mem::replace(batch, device.batch()?));
        Ok(())
    });
    assert_refused(
        result,
        ErrorKind::InvalidArgument,
        "the closure left another batch in the place of the one that it received",
    );
    let mut first = first.expect("the first batch");
    advance(&mut first, &kernel, &data, 1)?;
    advance(&mut batch, &kernel, &data, 2)?;
    first.submit()?;
    batch.submit()?;
    assert_eq!(data.read()?, [5; 4]);
    let mut batch = device.batch()?;
    let failure: Result<((), _)> = batch.time(|batch| {
        *batch = device.batch()?;
        Err(kernel
            .call()
            .bind("data", &data)
            .dispatch([4, 1, 1])
            .expect_err("no step"))
    });
    assert_refused(
        failure,
        ErrorKind::InvalidArgument,
        "the parameter `step` of the kernel `advance` is not set",
    );
    Ok(())
}

#[test]
fn a_timer_of_a_dropped_batch_never_becomes_ready() -> Result<()> {
    let device = device();
    let mut batch = device.batch()?;
    let ((), timer) = batch.time(|_batch| Ok::<_, Error>(()))?;
    drop(batch);
    assert_finishes(&device.batch()?.submit()?)?;
    assert_eq!(timer.elapsed()?, None);
    let mut batch = device.batch()?;
    let ((), timer) = batch.time(|_batch| Ok(()))?;
    assert!(batch.submit()?.wait(LONG)?);
    assert!(timer.elapsed()?.is_some());
    Ok(())
}
