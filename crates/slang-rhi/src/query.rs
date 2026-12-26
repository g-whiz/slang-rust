use std::ptr::{self, NonNull};

use slang_rhi_sys::{IDevice, IQueryPool, QueryResultState, QueryType};

use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;

/// Creates a pool of `count` queries of the type `query_type` on the device
/// `device` for `operation`.
///
/// # Safety
///
/// `device` points to a live device that offers queries of the type, and
/// `count` is not 0. Breaking any of these is undefined behaviour.
pub(crate) unsafe fn create_pool(
    device: NonNull<IDevice>,
    query_type: QueryType,
    count: u32,
    operation: Operation,
) -> Result<Owned<IQueryPool>> {
    let desc = slang_rhi_sys::QueryPoolDesc {
        r#type: query_type,
        count,
        ..slang_rhi_sys::QueryPoolDesc::default()
    };
    let mut out: *mut IQueryPool = ptr::null_mut();
    let result = guard::call("IDevice::createQueryPool", || {
        // SAFETY: the caller guarantees that `device` is live and offers the
        // type. `desc` is a live descriptor of a count that is not 0, and
        // `out` is a live out-pointer.
        unsafe { IDevice::createQueryPool(device.as_ptr(), &raw const desc, &raw mut out) }
    });
    error::check(operation, result, None)?;
    // SAFETY: the call succeeded, and slang-rhi returns the pool with one
    // reference added for the caller.
    unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))
}

/// Returns whether the device has finished every submission that writes one of
/// the first `count` slots of the pool `pool`, and each of these slots is
/// written, without a wait.
///
/// slang-rhi reports a slot as resolved only once its own count of finished
/// submissions covers the whole submission that wrote the slot. No fence of
/// the program takes part.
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

/// Reads the results of the first `count` slots of the pool `pool` into
/// `results`, and waits for the device when a slot is not resolved.
///
/// # Safety
///
/// `pool` points to a live query pool with at least `count` slots, and
/// `results` holds at least `count` values. Breaking either is undefined
/// behaviour.
pub(crate) unsafe fn read_results(
    pool: NonNull<IQueryPool>,
    count: u32,
    results: &mut [u64],
    operation: Operation,
) -> Result<()> {
    let out = results.as_mut_ptr();
    let result = guard::call("IQueryPool::getResult", || {
        // SAFETY: the caller guarantees that `pool` is live and has the
        // slots, and that `out` points to one writable `u64` for each.
        unsafe { IQueryPool::getResult(pool.as_ptr(), 0, count, out) }
    });
    error::check(operation, result, None)
}

#[cfg(test)]
mod tests {
    use slang_rhi_sys::{QueryResultState, QueryType};

    use super::{create_pool, is_resolved, read_results};
    use crate::ErrorKind;
    use crate::error::Operation;
    use crate::fake::{Event, FakeDevice, FakeQueryPool, Log};

    const OPERATION: Operation = Operation::ReadCompactedSize;

    #[test]
    fn a_pool_has_the_type_and_count_and_every_call_covers_the_count() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        for (query_type, count, expected) in [
            (QueryType::Timestamp, 2, &[70, 90][..]),
            (QueryType::AccelerationStructureCompactedSize, 1, &[70]),
        ] {
            let before = log.events().len();
            // SAFETY: the fake device is live, and the count is not 0.
            let pool = unsafe { create_pool(device, query_type, count, OPERATION) }
                .expect("the device creates the pool");
            let raw = pool.as_non_null();
            FakeQueryPool::set_state(raw, QueryResultState::Resolved);
            FakeQueryPool::set_results(raw, expected);
            // SAFETY: the pool is live and has the slots.
            assert!(unsafe { is_resolved(raw, count, OPERATION) }.expect("the state is read"));
            let mut results = vec![0; expected.len()];
            // SAFETY: as above, and `results` holds `count` values.
            unsafe { read_results(raw, count, &mut results, OPERATION) }
                .expect("the results are read");
            assert_eq!(results, expected);
            assert_eq!(
                log.events()[before..],
                [
                    Event::create_query_pool("device", query_type, count),
                    Event::query("pool", "getResultState", 0, count),
                    Event::query("pool", "getResult", 0, count),
                ]
            );
        }
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failed_or_null_creation_and_a_failed_read_are_errors() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        // SAFETY: the fake device is live, and the count is not 0.
        let pool = unsafe { create_pool(device, QueryType::Timestamp, 1, OPERATION) }
            .expect("the device creates the pool");
        FakeQueryPool::answer_results_with_failure(pool.as_non_null());
        // SAFETY: the pool is live and has one slot, and the array holds one
        // value.
        let error = unsafe { read_results(pool.as_non_null(), 1, &mut [0], OPERATION) }
            .expect_err("the results are not read");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), OPERATION);
        for answer in [
            FakeDevice::answer_creations_with_failure,
            FakeDevice::answer_creations_with_null,
        ] {
            answer(device);
            // SAFETY: as for the first pool.
            let error = unsafe { create_pool(device, QueryType::Timestamp, 1, OPERATION) }
                .expect_err("no pool");
            assert_eq!(error.kind(), ErrorKind::Failed);
            assert_eq!(error.operation(), OPERATION);
        }
        drop(pool);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }
}
