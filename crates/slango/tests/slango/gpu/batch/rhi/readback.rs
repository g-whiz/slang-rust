use std::time::Instant;

use slango::{AdapterSelection, Buffer, Device, ErrorKind, Readback, Result};

use super::{LONG, STEP, advance, assert_finishes, assert_refused, device};
use crate::common::{device_on, kernel};

/// Asks `readback` until it has its elements.
fn elements(readback: &Readback<u32>) -> Result<Vec<u32>> {
    let start = Instant::now();
    loop {
        if let Some(elements) = readback.try_read()? {
            return Ok(elements);
        }
        assert!(start.elapsed() < LONG, "the read-back becomes ready");
        std::thread::yield_now();
    }
}

/// Reads two submissions back in the reverse order, and a third that depends
/// on the second.
pub(in crate::gpu) fn assert_submissions_are_read_back_out_of_order(device: &Device) -> Result<()> {
    let kernel = kernel(device, STEP, "advance");
    let first = Buffer::from_slice(device, &[1_u32, 2, 3, 4])?;
    let second = Buffer::from_slice(device, &[10_u32, 20, 30, 40])?;
    let submit = |data: &Buffer<u32>, step| {
        let mut batch = device.batch()?;
        advance(&mut batch, &kernel, data, step)?;
        let readback = batch.read_back(data)?;
        advance(&mut batch, &kernel, data, 0)?;
        batch.submit()?;
        Ok(readback)
    };
    let one = submit(&first, 1)?;
    let two = submit(&second, 2)?;
    assert_eq!(elements(&two)?, [32, 62, 92, 122]);
    assert_eq!(elements(&one)?, [4, 7, 10, 13]);
    let three = submit(&second, 3)?;
    drop((first, second));
    assert_eq!(elements(&three)?, [291, 561, 831, 1101]);
    assert_eq!(
        elements(&two)?,
        [32, 62, 92, 122],
        "a copy can be read again"
    );
    Ok(())
}

#[test]
fn two_submissions_in_flight_are_read_back_out_of_order() -> Result<()> {
    assert_submissions_are_read_back_out_of_order(&device())
}

#[test]
fn a_read_back_of_a_buffer_without_elements_is_ready_without_a_submission() -> Result<()> {
    let device = device();
    let mut batch = device.batch()?;
    let readback = batch.read_back(&Buffer::<f32>::zeroed(&device, 0)?)?;
    assert_eq!(readback.try_read()?, Some(Vec::new()));
    drop(batch);
    assert_eq!(readback.try_read()?, Some(Vec::new()));
    Ok(())
}

#[test]
fn a_read_back_of_a_dropped_batch_never_becomes_ready() -> Result<()> {
    let device = device();
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    let readback = batch.read_back(&data)?;
    assert_eq!(readback.try_read()?, None);
    drop(batch);
    assert_finishes(&device.batch()?.submit()?)?;
    assert_eq!(readback.try_read()?, None);
    Ok(())
}

#[test]
fn a_read_back_of_another_device_leaves_the_batch_usable() -> Result<()> {
    let (device, other) = (device(), device_on(AdapterSelection::Default));
    let data = Buffer::from_slice(&device, &[5_u32, 6])?;
    let mut batch = device.batch()?;
    for len in [0, 2] {
        assert_refused(
            batch.read_back(&Buffer::<u32>::zeroed(&other, len)?),
            ErrorKind::InvalidArgument,
            "the batch belongs to another device",
        );
    }
    let readback = batch.read_back(&data)?;
    assert_finishes(&batch.submit()?)?;
    assert_eq!(readback.try_read()?, Some(vec![5, 6]));
    Ok(())
}
