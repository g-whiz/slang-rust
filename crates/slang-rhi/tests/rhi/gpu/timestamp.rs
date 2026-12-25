//! The tests of timestamps, which check the order of two timestamps and when a
//! pool has results, and that a far more costly pass takes longer.
//!
//! The test of the CPU device calls [`check_timestamps`]. The kernel does not
//! name its entry point `main`, which slang-rhi does not find on the CPU.

use slang_rhi::{CommandQueue, Device, ErrorKind, Operation, TimestampPool};

#[cfg(feature = "cuda")]
use crate::common::cuda_device;
use crate::common::{
    float_buffer, open, options, pipeline_entry, read, record, record_run, set_buffer,
};

/// A kernel that doubles each of four values.
const DOUBLE: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(4, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = values[thread.x] * 2.0;
}
"#;

/// A kernel that iterates [`last_iterate`] as often as `counts` says and adds
/// the result to each of four values.
const ITERATE: &str = r#"
RWStructuredBuffer<float> counts;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(4, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    uint x = thread.x + 1;
    uint count = uint(counts[0]);
    for (uint i = 0; i < count; i++)
        x = x * x + 12345;
    values[thread.x] = values[thread.x] + float(x & 0xFFFF);
}
"#;

/// Returns the value that the kernel [`ITERATE`] adds for `thread` after
/// `count` iterations.
fn last_iterate(thread: u16, count: u32) -> f32 {
    let last = (0..count).fold(u32::from(thread) + 1, |x, _| {
        x.wrapping_mul(x).wrapping_add(12345)
    });
    f32::from(u16::try_from(last & 0xFFFF).expect("the mask leaves 16 bits"))
}

fn queue(device: &Device) -> CommandQueue {
    device.queue().expect("the device has a queue")
}

fn pool(device: &Device, count: u32) -> TimestampPool {
    device
        .create_timestamp_pool(count)
        .expect("slang-rhi creates the pool")
}

fn results(pool: &TimestampPool) -> Option<Vec<u64>> {
    pool.read().expect("slang-rhi reads the pool")
}

/// Runs every check of this module that holds on every device.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn check_timestamps(device: &Device) {
    check_order_around_a_dispatch(device);
    check_two_costs(device);
    check_unsubmitted_and_dropped_pools(device);
}

/// Writes a timestamp before and after a dispatch, and checks that they have a
/// result only after the submission and are in order.
fn check_order_around_a_dispatch(device: &Device) {
    assert!(device.info().timestamp_frequency() > 0);
    let pipeline = pipeline_entry(device, "double", DOUBLE, "computeMain");
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = queue(device);
    let pool = pool(device, 2);
    let commands = record(&queue, |encoder| {
        encoder.write_timestamp(&pool, 0).expect("the slot is free");
        record_run(encoder, &pipeline, [1, 1, 1], |root| {
            set_buffer(root, "values", &values)
        });
        encoder.write_timestamp(&pool, 1).expect("the slot is free");
    });
    assert_eq!(results(&pool), None);
    queue
        .submit([commands])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    let ticks = results(&pool).expect("both slots have a result");
    assert_eq!(ticks.len(), 2);
    assert!(ticks[0] <= ticks[1], "{ticks:?}");
    assert_eq!(results(&pool), Some(ticks));
    assert_eq!(read(device, &values), [2.0, 4.0, 6.0, 8.0]);
}

/// Times a pass of one iteration and one of ten million on the same values,
/// and checks the values, that both take time, and that the second takes
/// longer.
///
/// A pass of one iteration runs before them, because llvmpipe compiles the
/// kernel when the first dispatch runs.
fn check_two_costs(device: &Device) {
    let pipeline = pipeline_entry(device, "iterate", ITERATE, "computeMain");
    let values = float_buffer(device, &[0.0; 4]);
    let few = float_buffer(device, &[1.0]);
    let many = float_buffer(device, &[10_000_000.0]);
    let queue = queue(device);
    let pool = pool(device, 3);
    let commands = record(&queue, |encoder| {
        for (slot, counts) in [(0, &few), (1, &few), (2, &many)] {
            record_run(encoder, &pipeline, [1, 1, 1], |root| {
                set_buffer(root, "counts", counts)?;
                set_buffer(root, "values", &values)
            });
            encoder
                .write_timestamp(&pool, slot)
                .expect("the slot is free");
        }
    });
    queue
        .submit([commands])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    let expected: Vec<f32> = (0..4)
        .map(|thread| 2.0 * last_iterate(thread, 1) + last_iterate(thread, 10_000_000))
        .collect();
    assert_eq!(read(device, &values), expected);
    let ticks = results(&pool).expect("every slot has a result");
    let [light, heavy] = [ticks[1] - ticks[0], ticks[2] - ticks[1]];
    eprintln!(
        "one iteration takes {light} ticks and ten million take {heavy} of {} in a second",
        device.info().timestamp_frequency()
    );
    assert!(light > 0 && heavy > light, "{ticks:?}");
}

/// Checks that a pool has no result while one of its slots is missing or when
/// its command buffer is dropped, and drops a pool right after its submission.
fn check_unsubmitted_and_dropped_pools(device: &Device) {
    let queue = queue(device);
    let partial = pool(device, 2);
    let abandoned = pool(device, 1);
    let dropped = pool(device, 1);
    drop(record(&queue, |encoder| {
        encoder
            .write_timestamp(&abandoned, 0)
            .expect("the slot is free");
    }));
    let commands = record(&queue, |encoder| {
        encoder
            .write_timestamp(&partial, 1)
            .expect("the slot is free");
        encoder
            .write_timestamp(&dropped, 0)
            .expect("the slot is free");
    });
    queue
        .submit([commands])
        .expect("the queue receives the work");
    drop(dropped);
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(results(&partial), None);
    assert_eq!(results(&abandoned), None);
}

#[test]
fn two_timestamps_around_a_dispatch_are_in_order_and_appear_after_the_submission() {
    let (options, messages) = options(true);
    check_order_around_a_dispatch(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_of_ten_million_iterations_takes_longer_than_a_pass_of_one() {
    let (options, messages) = options(true);
    check_two_costs(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pool_with_a_missing_timestamp_has_no_result_and_a_pool_can_be_dropped_in_use() {
    let (options, messages) = options(true);
    check_unsubmitted_and_dropped_pools(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_timestamp_in_a_foreign_pool_a_used_slot_or_past_the_pool_is_refused() {
    let (options, messages) = options(true);
    let device = open(&options);
    let other = open(&options);
    let error = device
        .create_timestamp_pool(0)
        .map(drop)
        .expect_err("a pool needs a slot");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), Operation::CreateTimestampPool);
    let queue = queue(&device);
    let foreign = pool(&other, 1);
    let pool = pool(&device, 1);
    let commands = record(&queue, |encoder| {
        encoder.write_timestamp(&pool, 0).expect("the slot is free");
        for (pool, index) in [(&foreign, 0), (&pool, 0), (&pool, 1)] {
            let error = encoder
                .write_timestamp(pool, index)
                .expect_err("the slot is refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
            assert_eq!(error.operation(), Operation::WriteTimestamp);
        }
    });
    queue
        .submit([commands])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(results(&pool).map(|ticks| ticks.len()), Some(1));
    assert_eq!(messages.errors(), []);
}

#[cfg(feature = "cuda")]
#[test]
fn timestamps_give_results_in_order_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::timestamp::timestamps_give_results_in_order_on_cuda")
    else {
        return;
    };
    check_timestamps(&device);
    assert_eq!(messages.errors(), []);
}
