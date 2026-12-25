use std::panic::{AssertUnwindSafe, catch_unwind};

use slango::{AdapterSelection, Batch, Buffer, Device, DeviceOptions, ErrorKind, Result};

use super::{STEP, advance, assert_refused, device};
use crate::common::kernel;

const COLOUR: [f32; 3] = [0.0, 0.5, 1.0];

/// Runs nested groups whose closures return, fail, panic, or leave another
/// batch, and checks what the commands around them compute.
pub(in crate::gpu) fn assert_groups_end_however_their_closure_ends(device: &Device) -> Result<()> {
    let kernel = kernel(device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(device, 4)?;
    let mut batch = device.batch()?;
    let step = |batch: &mut Batch, step| advance(batch, &kernel, &data, step);
    let value = batch.debug_group("outer", COLOUR, |batch| {
        step(batch, 1)?;
        batch.debug_group("inner", COLOUR, |batch| step(batch, 2))?;
        assert_refused(
            batch.debug_group("fails", COLOUR, |batch| {
                step(batch, 3)?;
                kernel.call().bind("data", &data).record(batch, [4, 1, 1])
            }),
            ErrorKind::InvalidArgument,
            "the parameter `step` of the kernel `advance` is not set",
        );
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            batch.debug_group("panics", COLOUR, |batch| -> Result<()> {
                step(batch, 4)?;
                std::panic::resume_unwind(Box::new("a panic of the closure"))
            })
        }));
        let payload = panicked.expect_err("the closure panics");
        assert_eq!(payload.downcast_ref(), Some(&"a panic of the closure"));
        step(batch, 5)?;
        Ok("done")
    })?;
    assert_eq!(value, "done");
    let mut first = None;
    assert_refused(
        batch.debug_group("swaps", COLOUR, |batch| {
            step(batch, 6)?;
            first = Some(std::mem::replace(batch, device.batch()?));
            step(batch, 7)
        }),
        ErrorKind::InvalidArgument,
        "the closure left another batch in the place of the one that it received",
    );
    first.expect("the first batch").submit()?;
    batch.submit()?;
    let expected = (1..=7).fold(0, |value, step| value * 3 + step);
    assert_eq!(data.read()?, [expected; 4]);
    Ok(())
}

#[test]
fn groups_end_however_their_closure_ends() -> Result<()> {
    assert_groups_end_however_their_closure_ends(&device())
}

#[test]
fn groups_work_on_a_device_with_debug_labels() -> Result<()> {
    let options = DeviceOptions::default()
        .with_adapter(AdapterSelection::Default)
        .with_debug_labels(true);
    assert_groups_end_however_their_closure_ends(&Device::new(&options)?)
}

#[test]
fn a_refused_label_leaves_the_batch_usable_and_runs_nothing() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    advance(&mut batch, &kernel, &data, 1)?;
    for (name, colour, part) in [
        ("a\0b", COLOUR, "holds a NUL byte"),
        ("a", [0.0, 0.0, 2.0], "the colour holds 2.0"),
        ("a", [f32::NAN, 0.0, 0.0], "the colour holds NaN"),
    ] {
        let mut ran = false;
        let result = batch.debug_group(name, colour, |_batch| {
            ran = true;
            Ok(())
        });
        assert_refused(result, ErrorKind::InvalidArgument, part);
        assert!(!ran, "the closure of a refused group does not run");
    }
    batch.debug_group("fine", COLOUR, |batch| advance(batch, &kernel, &data, 2))?;
    batch.submit()?;
    assert_eq!(data.read()?, [5; 4]);
    Ok(())
}
