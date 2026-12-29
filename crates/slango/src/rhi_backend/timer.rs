use std::num::NonZeroU64;
use std::time::Duration;

use slang_rhi::TimestampPool;

use super::batch::Batch;
use super::error::{Call, from_rhi};
use crate::error::{Error, ErrorKind, Result};

/// The two timestamps of a [`crate::GpuTimer`] with the frequency of their
/// clock in ticks for each second, or `None` when the device reports none.
pub(crate) struct GpuTimer {
    pool: TimestampPool,
    frequency: Option<NonZeroU64>,
}

impl Batch {
    /// Records the timestamp at the start of a range.
    pub(crate) fn start_timer(&mut self, operation: &'static str) -> Result<GpuTimer> {
        let device = self.device();
        let frequency = device.info().timestamp_frequency();
        let pool = device
            .rhi_device()
            .create_timestamp_pool(2)
            .map_err(|error| from_rhi(operation, Call::Other, error))?;
        self.attempt(operation, |encoder| encoder.write_timestamp(&pool, 0))?;
        Ok(GpuTimer { pool, frequency })
    }

    /// Records the timestamp at the end of the range of `timer`.
    pub(crate) fn stop_timer(&mut self, timer: &GpuTimer, operation: &'static str) -> Result<()> {
        self.attempt(operation, |encoder| encoder.write_timestamp(&timer.pool, 1))
    }
}

impl GpuTimer {
    pub(crate) fn elapsed(&self, operation: &'static str) -> Result<Option<Duration>> {
        let ticks = self
            .pool
            .read()
            .map_err(|error| from_rhi(operation, Call::Other, error))?;
        ticks
            .map(|ticks| {
                elapsed(&ticks, self.frequency)
                    .map_err(|detail| Error::new(ErrorKind::Backend, operation).with_detail(detail))
            })
            .transpose()
    }
}

/// Returns the time between the two timestamps `ticks` of a clock with
/// `frequency` ticks for each second, or the reason why there is none.
fn elapsed(ticks: &[u64], frequency: Option<NonZeroU64>) -> std::result::Result<Duration, String> {
    let &[start, end] = ticks else {
        return Err(format!(
            "slang-rhi returned {} timestamps in place of 2",
            ticks.len()
        ));
    };
    let elapsed = end.checked_sub(start).ok_or_else(|| {
        format!("the timestamp {end} at the end is below the timestamp {start} at the start")
    })?;
    let frequency =
        frequency.ok_or_else(|| "the device reports no frequency for its timestamps".to_owned())?;
    let nanoseconds = u128::from(elapsed) * Duration::from_secs(1).as_nanos();
    Ok(Duration::from_nanos_u128(
        nanoseconds / u128::from(frequency.get()),
    ))
}

#[cfg(test)]
mod tests;
