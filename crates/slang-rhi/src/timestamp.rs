use std::cell::RefCell;
use std::ptr::{self, NonNull};

use slang_rhi_sys::{ICommandEncoder, IDevice, IQueryPool, QueryResultState};

use crate::command::CommandEncoder;
use crate::device::Device;
use crate::error::{self, Error, Operation, Result, check_device};
use crate::guard;
use crate::owned::Owned;

/// A pool of timestamps, counts of the clock of the device that a command
/// buffer writes when the device reaches them.
///
/// Create one with [`Device::create_timestamp_pool`], write each of its slots
/// with [`CommandEncoder::write_timestamp`], and read them all with
/// [`TimestampPool::read`]. A slot takes one timestamp in the life of the
/// pool, so a result never comes from an earlier use of the slot. Create
/// another pool to measure again.
///
/// A pool holds its [`Device`], so the device lives at least as long as the
/// pool. The pool can be dropped at any time, because slang-rhi keeps the
/// native pool until every submission that writes it has finished.
///
/// A pool is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`CommandEncoder::write_timestamp`].
///
/// A pool cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::TimestampPool>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::TimestampPool>();
/// ```
#[derive(Debug)]
pub struct TimestampPool {
    slots: Slots,
    device: Device,
}

impl Device {
    /// Creates a pool of `count` timestamps.
    ///
    /// The host keeps a record of each timestamp. A count whose memory cannot
    /// be allocated ends the process instead of returning an error.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::write_timestamp`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `count` is 0, and the error that
    /// slang-rhi reports for the creation.
    pub fn create_timestamp_pool(&self, count: u32) -> Result<TimestampPool> {
        // SAFETY: the device is live while `self` lives.
        let slots = unsafe { Slots::create(self.as_non_null(), count) }?;
        Ok(TimestampPool {
            slots,
            device: self.clone(),
        })
    }
}

impl CommandEncoder {
    /// Records a timestamp into the slot `index` of `pool`, which the device
    /// writes when it has finished the commands before it.
    ///
    /// The timestamp does not hold back the commands after it, so the times
    /// of two parts of a command buffer can overlap when no use of the same
    /// resource orders them.
    ///
    /// The slot counts as used once the call returns. When the encoder or its
    /// command buffer is dropped without a submission, the slot never gets a
    /// result. The same can happen when the submission fails.
    ///
    /// # Examples
    ///
    /// This example measures one upload. It needs a GPU driver at run time,
    /// so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{BufferDesc, BufferUsage, Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let desc = BufferDesc::new(16, BufferUsage::COPY_DESTINATION);
    /// let buffer = device.create_buffer(&desc, None)?;
    /// let pool = device.create_timestamp_pool(2)?;
    ///
    /// let queue = device.queue()?;
    /// let mut encoder = queue.create_command_encoder()?;
    /// encoder.write_timestamp(&pool, 0)?;
    /// encoder.upload_buffer(&buffer, 0, &[1; 16])?;
    /// encoder.write_timestamp(&pool, 1)?;
    /// queue.submit([encoder.finish()?])?;
    /// queue.wait_on_host()?;
    ///
    /// if let Some(ticks) = pool.read()? {
    ///     let elapsed = ticks[1].wrapping_sub(ticks[0]);
    ///     let frequency = device.info().timestamp_frequency();
    ///     println!("the upload took {elapsed} ticks of {frequency} in a second");
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the pool belongs to another
    /// device, when `index` is not below the count of the pool, or when a
    /// timestamp was already recorded into the slot.
    ///
    /// # Platform support
    ///
    /// On Vulkan, the queue of the device has to support timestamps, which
    /// slang-rhi does not check. This was read in the source of slang-rhi and
    /// not observed.
    pub fn write_timestamp(&mut self, pool: &TimestampPool, index: u32) -> Result<()> {
        check_device(
            pool.device.as_non_null(),
            self.device().as_non_null(),
            "the pool",
            Operation::WriteTimestamp,
        )?;
        // SAFETY: the encoder is live while `self` lives, it is not finished,
        // because `finish` consumes `self`, and no pass of it is open, because
        // every pass ends before its method returns or unwinds. The pool
        // belongs to its device by the check above.
        unsafe { pool.slots.write(self.as_non_null(), index) }
    }
}

impl TimestampPool {
    /// Returns the timestamps of all slots of the pool in their order, or
    /// `None` when the device has not finished every submission that writes
    /// one of them.
    ///
    /// The call never waits for the device. It returns `None` forever when a
    /// slot was never written, or when the command buffer that writes it was
    /// dropped without a submission, and it can do so when the submission
    /// failed. A loop that waits for a result therefore needs an end of its
    /// own.
    ///
    /// A timestamp is a count of ticks, of which
    /// [`DeviceInfo::timestamp_frequency`](crate::DeviceInfo::timestamp_frequency)
    /// pass in one second. The clock of a device can have fewer than 64 bits
    /// and start again at 0 between two timestamps. The later one is then the
    /// smaller one, and a plain subtraction overflows.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::write_timestamp`].
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the reading of the pool.
    pub fn read(&self) -> Result<Option<Vec<u64>>> {
        self.slots.read()
    }
}

/// The native pool of a [`TimestampPool`], with whether a timestamp was
/// recorded into each slot.
#[derive(Debug)]
struct Slots {
    raw: Owned<IQueryPool>,
    count: u32,
    used: RefCell<Vec<bool>>,
}

impl Slots {
    /// Creates a pool of `count` slots on the device `device`.
    ///
    /// # Safety
    ///
    /// `device` points to a live device. Breaking this is undefined
    /// behaviour.
    unsafe fn create(device: NonNull<IDevice>, count: u32) -> Result<Self> {
        let operation = Operation::CreateTimestampPool;
        if count == 0 {
            return Err(Error::invalid(operation, "the count of timestamps is 0"));
        }
        let len = usize::try_from(count).map_err(|_overflow| {
            Error::invalid(operation, format!("the count {count} does not fit memory"))
        })?;
        Ok(Self {
            // SAFETY: the caller guarantees that `device` is live, and the
            // count is not 0 by the check above.
            raw: unsafe { create_query_pool(device, count, operation) }?,
            count,
            used: RefCell::new(vec![false; len]),
        })
    }

    /// Checks that the slot `index` exists and is unused, records a timestamp
    /// into it with `encoder`, and marks it as used.
    ///
    /// # Safety
    ///
    /// `encoder` points to a live command encoder of the device of the pool
    /// that is not finished and has no open pass. Breaking any of these is
    /// undefined behaviour.
    unsafe fn write(&self, encoder: NonNull<ICommandEncoder>, index: u32) -> Result<()> {
        let operation = Operation::WriteTimestamp;
        let mut used = self.used.borrow_mut();
        let slot = usize::try_from(index)
            .ok()
            .and_then(|index| used.get_mut(index))
            .ok_or_else(|| {
                Error::invalid(
                    operation,
                    format!(
                        "the index {index} is not below the count {} of the pool",
                        self.count
                    ),
                )
            })?;
        if *slot {
            return Err(Error::invalid(
                operation,
                format!("a timestamp was already recorded into the slot {index}"),
            ));
        }
        // SAFETY: the caller guarantees the conditions on `encoder`, the pool
        // is live while `self` lives, and the slot lies inside it by the
        // check above.
        unsafe { record_timestamp(encoder, self.raw.as_non_null(), index) };
        *slot = true;
        Ok(())
    }

    /// Returns the results of all slots when every one of them is resolved.
    fn read(&self) -> Result<Option<Vec<u64>>> {
        let operation = Operation::ReadTimestamps;
        // SAFETY: the pool is live while `self` lives and has `count` slots.
        if !unsafe { is_resolved(self.raw.as_non_null(), self.count, operation) }? {
            return Ok(None);
        }
        let mut results = vec![0_u64; self.used.borrow().len()];
        let pool = self.raw.as_ptr();
        let count = self.count;
        let out = results.as_mut_ptr();
        let result = guard::call("IQueryPool::getResult", || {
            // SAFETY: `pool` is live while `self` lives and has `count` slots,
            // and `out` points to one writable `u64` for each of them. Every
            // slot is resolved, so the call does not wait.
            unsafe { IQueryPool::getResult(pool, 0, count, out) }
        });
        error::check(operation, result, None)?;
        Ok(Some(results))
    }
}

/// Creates a pool of `count` timestamps on the device `device` for
/// `operation`.
///
/// # Safety
///
/// `device` points to a live device, and `count` is not 0. Breaking either is
/// undefined behaviour.
pub(crate) unsafe fn create_query_pool(
    device: NonNull<IDevice>,
    count: u32,
    operation: Operation,
) -> Result<Owned<IQueryPool>> {
    let desc = slang_rhi_sys::QueryPoolDesc {
        r#type: slang_rhi_sys::QueryType::Timestamp,
        count,
        ..slang_rhi_sys::QueryPoolDesc::default()
    };
    let mut out: *mut IQueryPool = ptr::null_mut();
    let result = guard::call("IDevice::createQueryPool", || {
        // SAFETY: the caller guarantees that `device` is live. `desc` is a
        // live descriptor of a count that is not 0, and `out` is a live
        // out-pointer.
        unsafe { IDevice::createQueryPool(device.as_ptr(), &raw const desc, &raw mut out) }
    });
    error::check(operation, result, None)?;
    // SAFETY: the call succeeded, and slang-rhi returns the pool with one
    // reference added for the caller.
    unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))
}

/// Records a timestamp into the slot `index` of the pool `pool` with the
/// encoder `encoder`.
///
/// # Safety
///
/// `encoder` points to a live command encoder that is not finished and has no
/// open pass, and `pool` to a live pool of timestamps of the same device with
/// a slot `index`. Breaking any of these is undefined behaviour.
pub(crate) unsafe fn record_timestamp(
    encoder: NonNull<ICommandEncoder>,
    pool: NonNull<IQueryPool>,
    index: u32,
) {
    guard::call("ICommandEncoder::writeTimestamp", || {
        // SAFETY: the caller guarantees that `encoder` and `pool` are live,
        // that no pass is open, and that the slot exists. slang-rhi keeps its
        // own reference to the pool until the command buffer completes.
        unsafe { ICommandEncoder::writeTimestamp(encoder.as_ptr(), pool.as_ptr(), index) }
    });
}

/// Returns whether the device has finished every submission that writes one of
/// the first `count` slots of the pool `pool`, and each of these slots is
/// written, without a wait.
///
/// slang-rhi reports a slot as resolved only once its own count of finished
/// submissions covers the whole submission that wrote the slot. No fence takes
/// part.
///
/// # Safety
///
/// `pool` points to a live query pool with at least `count` slots. Breaking
/// this is undefined behaviour.
pub(crate) unsafe fn is_resolved(
    pool: NonNull<IQueryPool>,
    count: u32,
    operation: Operation,
) -> Result<bool> {
    let mut state = QueryResultState::Reset;
    let result = guard::call("IQueryPool::getResultState", || {
        // SAFETY: the caller guarantees that `pool` is live and has the
        // slots, and `state` is a live out-pointer.
        unsafe { IQueryPool::getResultState(pool.as_ptr(), 0, count, &raw mut state) }
    });
    error::check(operation, result, None)?;
    Ok(state == QueryResultState::Resolved)
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use slang_rhi_sys::{IDevice, IQueryPool, QueryResultState};

    use super::Slots;
    use crate::ErrorKind;
    use crate::error::Operation;
    use crate::fake::{Event, FakeDevice, FakeEncoder, FakeQueryPool, Log};

    /// Creates a pool of `count` slots on a fake device, and returns the
    /// device, the native pool, and the pool.
    fn slots(log: &Log, count: u32) -> (NonNull<IDevice>, NonNull<IQueryPool>, Slots) {
        let device = FakeDevice::create(log, "device");
        // SAFETY: the fake device is live.
        let slots = unsafe { Slots::create(device, count) }.expect("the device creates the pool");
        (device, slots.raw.as_non_null(), slots)
    }

    #[test]
    fn a_pool_without_slots_is_refused_before_any_call() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        // SAFETY: the fake device is live.
        let error = unsafe { Slots::create(device, 0) }.expect_err("no slot");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::CreateTimestampPool);
        assert_eq!(log.events(), []);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn each_slot_takes_one_timestamp_and_an_index_past_the_pool_is_refused() {
        let log = Log::new();
        let (device, _, slots) = slots(&log, 2);
        let encoder = FakeEncoder::create(&log, "encoder");
        for index in [1, 0] {
            // SAFETY: the fake encoder is live and has no open pass.
            unsafe { slots.write(encoder, index) }.expect("the slot is free");
        }
        for (index, reason) in [
            (0, "a timestamp was already recorded into the slot 0"),
            (1, "a timestamp was already recorded into the slot 1"),
            (2, "the index 2 is not below the count 2 of the pool"),
            (
                u32::MAX,
                "the index 4294967295 is not below the count 2 of the pool",
            ),
        ] {
            // SAFETY: as above.
            let error = unsafe { slots.write(encoder, index) }.expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::WriteTimestamp);
            assert!(error.to_string().ends_with(reason), "{error}");
        }
        drop(slots);
        assert_eq!(
            log.events(),
            [
                Event::create_query_pool("device", 2),
                Event::write_timestamp("encoder", "pool", 1),
                Event::write_timestamp("encoder", "pool", 0),
                Event::release("pool", 0),
                Event::freed("pool"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
        // SAFETY: as above.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn read_asks_for_the_results_only_once_every_slot_is_resolved() {
        let log = Log::new();
        let (device, pool, slots) = slots(&log, 2);
        for state in [QueryResultState::Reset, QueryResultState::Pending] {
            FakeQueryPool::set_state(pool, state);
            assert_eq!(slots.read().expect("the state is read"), None);
        }
        FakeQueryPool::set_state(pool, QueryResultState::Resolved);
        FakeQueryPool::set_results(pool, &[70, 90]);
        assert_eq!(
            slots.read().expect("the results are read"),
            Some(vec![70, 90])
        );
        let state = Event::call("pool", "getResultState");
        assert_eq!(
            log.events(),
            [
                Event::create_query_pool("device", 2),
                state.clone(),
                state.clone(),
                state,
                Event::call("pool", "getResult"),
            ]
        );
        drop(slots);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failed_read_of_the_state_is_an_error_and_not_a_missing_result() {
        let log = Log::new();
        let (device, pool, slots) = slots(&log, 1);
        FakeQueryPool::answer_states_with_failure(pool);
        let error = slots.read().expect_err("the state is not read");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::ReadTimestamps);
        drop(slots);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }
}
