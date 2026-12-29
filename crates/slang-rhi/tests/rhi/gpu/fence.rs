//! The tests of fences: submissions that signal and wait for them, waits on
//! the host, what the crate refuses, and the drop of a fence in use.
//!
//! The test of the CPU device calls [`check_fences`], which runs the functions
//! of this module that hold on every device that offers fences. The kernel
//! does not name its entry point `main`, which slang-rhi does not find on the
//! CPU.

use std::time::Duration;

use slang_rhi::{
    Buffer, CommandBuffer, CommandQueue, ComputePipeline, Device, DeviceType, ErrorKind, Fence,
    FenceDesc, Operation, SubmitDesc,
};

#[cfg(feature = "cuda")]
use crate::common::cuda_device;
use crate::common::{
    ITERATE, float_buffer, floats, last_iterate, open, options, pipeline_entry, read, record,
    record_run, set_buffer,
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

/// The timeout of every wait, which only a test that fails reaches.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The largest difference that the crate allows on Vulkan between the current
/// value of a fence and a value of a submission.
const LIMIT: u64 = 1_073_741_823;

fn double(device: &Device) -> ComputePipeline {
    pipeline_entry(device, "double", DOUBLE, "computeMain")
}

fn queue(device: &Device) -> CommandQueue {
    device.queue().expect("the device has a queue")
}

fn fence(device: &Device, initial_value: u64) -> Fence {
    device
        .create_fence(&FenceDesc::new().with_initial_value(initial_value))
        .expect("slang-rhi creates the fence")
}

/// Records a dispatch that doubles the four values of `values`.
fn doubling(queue: &CommandQueue, pipeline: &ComputePipeline, values: &Buffer) -> CommandBuffer {
    record(queue, |encoder| {
        record_run(encoder, pipeline, [1, 1, 1], |root| {
            set_buffer(root, "values", values)
        });
    })
}

/// Waits on the host until `fence` has reached `value`.
fn wait(fence: &Fence, value: u64) {
    assert!(
        fence.wait(value, TIMEOUT).expect("the wait succeeds"),
        "the fence does not reach {value}"
    );
    assert!(current(fence) >= value);
}

fn current(fence: &Fence) -> u64 {
    fence.current_value().expect("the fence has a value")
}

fn assert_refused<T>(result: slang_rhi::Result<T>, operation: Operation) {
    let error = result.map(drop).expect_err("the call is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), operation, "{error}");
}

/// Runs every check of this module that holds on every device that offers
/// fences.
#[cfg(feature = "cpu")]
pub(super) fn check_fences(device: &Device) {
    check_initial_value_and_empty_submission(device);
    check_signal_and_wait(device);
    check_two_signals(device);
    check_wait_of_a_submission(device);
    check_drop_after_submission(device);
    check_rise_past_a_wait(device);
    check_distant_values(device);
}

/// Creates a fence at the value 5 and raises it to 6 with a submission without
/// command buffers.
fn check_initial_value_and_empty_submission(device: &Device) {
    let fence = fence(device, 5);
    assert_eq!(current(&fence), 5);
    wait(&fence, 5);
    queue(device)
        .submit_with([], &SubmitDesc::new().with_signal(&fence, 6))
        .expect("the queue receives the submission");
    wait(&fence, 6);
    assert_eq!(current(&fence), 6);
}

/// Waits for the signal of one dispatch and checks its values.
fn check_signal_and_wait(device: &Device) {
    let pipeline = double(device);
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = queue(device);
    let fence = fence(device, 0);
    queue
        .submit_with(
            [doubling(&queue, &pipeline, &values)],
            &SubmitDesc::new().with_signal(&fence, 1),
        )
        .expect("the queue receives the work");
    wait(&fence, 1);
    assert_eq!(read(device, &values), [2.0, 4.0, 6.0, 8.0]);
    assert_eq!(current(&fence), 1);
}

/// Signals 1 and 2 with two submissions, waits for 2, and checks both results
/// and that 1 is reached.
fn check_two_signals(device: &Device) {
    let pipeline = double(device);
    let first = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let second = float_buffer(device, &[5.0, 6.0, 7.0, 8.0]);
    let queue = queue(device);
    let fence = fence(device, 0);
    for (value, buffer) in [(1, &first), (2, &second)] {
        queue
            .submit_with(
                [doubling(&queue, &pipeline, buffer)],
                &SubmitDesc::new().with_signal(&fence, value),
            )
            .expect("the queue receives the work");
    }
    wait(&fence, 2);
    wait(&fence, 1);
    assert_eq!(read(device, &first), [2.0, 4.0, 6.0, 8.0]);
    assert_eq!(read(device, &second), [10.0, 12.0, 14.0, 16.0]);
}

/// Doubles the same values in two submissions, of which the second waits for
/// the signal of the first, and checks that both complete.
///
/// The values do not show that the wait has an effect, because slang-rhi
/// orders the two dispatches with a barrier on their buffer as well.
fn check_wait_of_a_submission(device: &Device) {
    let pipeline = double(device);
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = queue(device);
    let fence = fence(device, 0);
    queue
        .submit_with(
            [doubling(&queue, &pipeline, &values)],
            &SubmitDesc::new().with_signal(&fence, 1),
        )
        .expect("the queue receives the first submission");
    queue
        .submit_with(
            [doubling(&queue, &pipeline, &values)],
            &SubmitDesc::new()
                .with_wait(&fence, 1)
                .with_signal(&fence, 2),
        )
        .expect("the queue receives the second submission");
    wait(&fence, 2);
    assert_eq!(read(device, &values), [4.0, 8.0, 12.0, 16.0]);
}

/// Drops a fence right after the submission that signals it, and checks that
/// the drop waited for the submission and that its values are right.
///
/// The submission runs ten million iterations, so it does not finish by itself
/// between the submission and the check. The read-back never waits.
fn check_drop_after_submission(device: &Device) {
    let pipeline = pipeline_entry(device, "iterate", ITERATE, "computeMain");
    let values = float_buffer(device, &[0.0; 4]);
    let counts = float_buffer(device, &[10_000_000.0]);
    let queue = queue(device);
    let fence = fence(device, 0);
    let mut readback = None;
    let commands = record(&queue, |encoder| {
        record_run(encoder, &pipeline, [1, 1, 1], |root| {
            set_buffer(root, "counts", &counts)?;
            set_buffer(root, "values", &values)
        });
        readback = Some(
            encoder
                .read_back(&values, 0, values.size())
                .expect("the read-back is recorded"),
        );
    });
    queue
        .submit_with([commands], &SubmitDesc::new().with_signal(&fence, 1))
        .expect("the queue receives the work");
    drop(fence);
    let mut out = [0; 16];
    assert!(
        readback
            .expect("the read-back exists")
            .read_into(&mut out)
            .expect("slang-rhi reads the read-back"),
        "the drop returned before the submission finished"
    );
    let expected: Vec<f32> = (0..4)
        .map(|thread| last_iterate(thread, 10_000_000))
        .collect();
    assert_eq!(floats(&out), expected);
}

/// Raises a fence by more than 2^31 above a value that a submission waited
/// for, doubles the same values in each submission, and checks the values.
fn check_rise_past_a_wait(device: &Device) {
    let pipeline = double(device);
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = queue(device);
    let fence = fence(device, 0);
    queue
        .submit_with(
            [doubling(&queue, &pipeline, &values)],
            &SubmitDesc::new().with_wait(&fence, 0),
        )
        .expect("the queue receives the first submission");
    for value in [LIMIT, 2 * LIMIT, 3 * LIMIT] {
        queue
            .submit_with(
                [doubling(&queue, &pipeline, &values)],
                &SubmitDesc::new().with_signal(&fence, value),
            )
            .expect("the queue receives the work");
        wait(&fence, value);
    }
    assert_eq!(current(&fence), 3 * LIMIT);
    assert_eq!(read(device, &values), [16.0, 32.0, 48.0, 64.0]);
}

/// Signals and waits for values that are further than [`LIMIT`] from the
/// current value of their fence, which only Vulkan refuses, and gives fences
/// the value `u64::MAX`, which only Direct3D 12 refuses.
fn check_distant_values(device: &Device) {
    let queue = queue(device);
    let device_type = device.info().device_type();
    let rising = fence(device, 3);
    let risen = fence(device, LIMIT + 1);
    let signal = 3 + LIMIT + 1;
    for desc in [
        SubmitDesc::new().with_signal(&rising, signal),
        SubmitDesc::new().with_wait(&risen, 0),
    ] {
        let result = queue.submit_with([], &desc);
        if device_type == DeviceType::Vulkan {
            assert_refused(result, Operation::Submit);
        } else {
            result.expect("only Vulkan limits the distance");
        }
    }
    if device_type != DeviceType::Vulkan {
        wait(&rising, signal);
    }

    let last = fence(device, u64::MAX - 1);
    let result = queue.submit_with([], &SubmitDesc::new().with_signal(&last, u64::MAX));
    let created = device.create_fence(&FenceDesc::new().with_initial_value(u64::MAX));
    if device_type == DeviceType::D3d12 {
        assert_refused(result, Operation::Submit);
        assert_refused(created, Operation::CreateFence);
    } else {
        result.expect("the value has no other meaning");
        wait(&last, u64::MAX);
        assert_eq!(current(&created.expect("slang-rhi creates it")), u64::MAX);
    }
}

#[test]
fn only_vulkan_limits_the_distance_of_values_and_only_direct3d_12_refuses_the_largest_one() {
    let (options, messages) = options(true);
    check_distant_values(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_fence_starts_at_its_initial_value_and_an_empty_submission_raises_it() {
    let (options, messages) = options(true);
    check_initial_value_and_empty_submission(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_wait_for_the_signal_of_a_dispatch_makes_its_values_readable() {
    let (options, messages) = options(false);
    check_signal_and_wait(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_wait_for_the_second_of_two_signals_covers_the_first() {
    let (options, messages) = options(false);
    check_two_signals(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_submission_that_waits_for_the_signal_of_another_is_accepted_and_completes() {
    let (options, messages) = options(false);
    check_wait_of_a_submission(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_fence_can_be_dropped_right_after_the_submission_that_signals_it() {
    let (options, messages) = options(true);
    check_drop_after_submission(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_fence_can_rise_by_more_than_the_limit_of_vulkan_above_a_value_that_a_submission_waited_for() {
    let (options, messages) = options(true);
    check_rise_past_a_wait(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_submission_or_wait_with_an_invalid_fence_or_value_is_refused_and_the_fence_keeps_working() {
    let (options, messages) = options(true);
    let device = open(&options);
    let other = open(&options);
    let queue = queue(&device);
    let foreign = fence(&other, 0);
    let far = fence(&device, LIMIT + 1);
    let fence = fence(&device, 3);
    for desc in [
        SubmitDesc::new().with_signal(&foreign, 1),
        SubmitDesc::new().with_wait(&foreign, 0),
        SubmitDesc::new()
            .with_signal(&fence, 4)
            .with_signal(&fence, 5),
        SubmitDesc::new().with_signal(&fence, 3),
        SubmitDesc::new().with_wait(&fence, 4),
        SubmitDesc::new()
            .with_wait(&fence, 4)
            .with_signal(&fence, 4),
    ] {
        assert_refused(queue.submit_with([], &desc), Operation::Submit);
    }
    assert_refused(fence.wait(4, Duration::ZERO), Operation::WaitForFence);

    queue
        .submit_with([], &SubmitDesc::new().with_signal(&fence, 4))
        .expect("a refused value stays free");
    assert_refused(
        queue.submit_with([], &SubmitDesc::new().with_signal(&fence, 4)),
        Operation::Submit,
    );
    wait(&fence, 4);
    queue
        .submit_with(
            [],
            &SubmitDesc::new()
                .with_wait(&far, 1)
                .with_signal(&fence, 4 + LIMIT),
        )
        .expect("both values are at the limit");
    wait(&fence, 4 + LIMIT);
    assert_eq!(messages.errors(), []);
}

#[cfg(feature = "cuda")]
#[test]
fn a_cuda_device_refuses_to_create_a_fence() {
    let Some((device, messages)) =
        cuda_device("gpu::fence::a_cuda_device_refuses_to_create_a_fence")
    else {
        return;
    };
    let error = device
        .create_fence(&FenceDesc::new())
        .map(drop)
        .expect_err("CUDA has no fences");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::CreateFence);
    assert_eq!(messages.errors(), []);
}
