use crate::{Buffer, Device, DeviceOptions, Error, ErrorKind, Result};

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
    let failure = batch
        .for_command(&device, "read back a buffer")?
        .read_back(data.backend(), 0, "read back a buffer")
        .err()
        .expect("slang-rhi copies no 0 bytes");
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
    assert!(batch.submit()?.wait(std::time::Duration::from_secs(60))?);
    assert_eq!(readback.try_read()?, Some(vec![1, 2]));
    Ok(())
}
