use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use super::super::Submission;
use crate::batch::Batch;
use crate::{Buffer, Device, DeviceOptions, Error, ErrorKind, Result};

/// Makes slang-rhi fail while it records into `batch`, and returns its error.
fn fail(batch: &mut Batch, data: &Buffer<u32>) -> Result<Error> {
    Ok(batch
        .for_command(data.device(), "read back a buffer")?
        .read_back(data.backend(), 0, "read back a buffer")
        .err()
        .expect("slang-rhi copies no 0 bytes"))
}

fn assert_broken<T>(result: Result<T>) {
    let error: Error = result.err().expect("the batch is broken");
    assert_eq!(error.kind(), ErrorKind::Backend, "{error}");
    assert!(
        error
            .to_string()
            .contains("slang-rhi failed while an earlier command of the batch was recorded"),
        "{error}"
    );
}

#[test]
fn a_batch_refuses_every_use_after_a_failure_of_slang_rhi() -> Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let data = Buffer::from_slice(&device, &[1_u32, 2])?;
    let mut batch = device.batch()?;
    let readback = batch.read_back(&data)?;
    let failure = fail(&mut batch, &data)?;
    assert_eq!(failure.kind(), ErrorKind::Backend);
    assert!(
        std::error::Error::source(&failure).is_some(),
        "the failure comes from slang-rhi"
    );
    let mut ran = false;
    assert_broken(batch.time(|_batch| {
        ran = true;
        Ok(())
    }));
    assert_broken(batch.debug_group("a", [0.0; 3], |_batch| {
        ran = true;
        Ok(())
    }));
    assert!(!ran, "no closure of a broken batch runs");
    assert_broken(batch.read_back(&data));
    assert_broken(batch.submit());
    assert_eq!(readback.try_read()?, None);
    let mut batch = device.batch()?;
    let readback = batch.read_back(&data)?;
    assert!(batch.submit()?.wait(Duration::from_secs(60))?);
    assert_eq!(readback.try_read()?, Some(vec![1, 2]));
    Ok(())
}

#[test]
fn a_timed_closure_that_hides_a_failure_of_slang_rhi_gives_no_timer() -> Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let data = Buffer::from_slice(&device, &[1_u32, 2])?;
    let mut batch = device.batch()?;
    assert_broken(batch.time(|batch| {
        fail(batch, &data)?;
        Ok(())
    }));
    assert_broken(batch.submit());
    Ok(())
}

#[test]
fn a_submission_is_incomplete_until_the_device_reaches_its_value() -> Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let first = device.batch()?.submit()?;
    assert!(first.wait(Duration::from_secs(60))?);
    let next = Submission {
        device: device.backend().clone(),
        value: Some(device.backend().timeline().last.get() + 1),
    };
    assert!(!next.is_complete()?);
    device.batch()?.submit()?;
    assert!(next.wait(Duration::from_secs(60))?);
    assert!(next.is_complete()?);
    Ok(())
}

#[test]
fn no_debug_group_stays_open_after_its_closure() -> Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let mut batch = device.batch()?;
    let is_open = |batch: &mut Batch| -> Result<bool> {
        let batch = batch.for_command(&device, "end a debug group")?;
        Ok(batch.encoder.pop_debug_group().is_ok())
    };
    batch.debug_group("returns", [0.0; 3], |_batch| Ok(()))?;
    assert!(!is_open(&mut batch)?, "after a value");
    let failed: Result<()> = batch.debug_group("fails", [0.0; 3], |_batch| {
        Err(Error::new(ErrorKind::InvalidArgument, "test a group"))
    });
    assert!(failed.is_err());
    assert!(!is_open(&mut batch)?, "after a failure");
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        batch.debug_group("panics", [0.0; 3], |_batch| -> Result<()> {
            std::panic::resume_unwind(Box::new("a panic of the closure"))
        })
    }));
    assert!(panicked.is_err());
    assert!(!is_open(&mut batch)?, "after a panic");
    batch.debug_group("is open", [0.0; 3], |batch| {
        assert!(is_open(batch)?, "inside the closure");
        Ok(())
    })?;
    Ok(())
}
