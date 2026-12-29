//! The tests of read-backs: copies that the host reads after the submission,
//! copies of command buffers that never run, and what the crate refuses.
//!
//! The test of the CPU device calls [`check_read_backs`]. The kernel does not
//! name its entry point `main`, which slang-rhi does not find on the CPU.

use std::time::{Duration, Instant};

use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, CommandBuffer, CommandQueue, ComputePipeline, Device,
    ErrorKind, Operation, Readback,
};

#[cfg(feature = "cuda")]
use crate::common::cuda_device;
use crate::common::{
    bytes, float_buffer, floats, open, options, pipeline_entry, record, record_run, set_buffer,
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

/// The time after which a poll fails, which only a test that fails reaches.
const TIMEOUT: Duration = Duration::from_secs(60);

fn double(device: &Device) -> ComputePipeline {
    pipeline_entry(device, "double", DOUBLE, "computeMain")
}

fn queue(device: &Device) -> CommandQueue {
    device.queue().expect("the device has a queue")
}

/// Records a dispatch that doubles the four values of `values`, and a
/// read-back of all of them.
fn doubling(
    queue: &CommandQueue,
    pipeline: &ComputePipeline,
    values: &Buffer,
) -> (CommandBuffer, Readback) {
    let mut readback = None;
    let commands = record(queue, |encoder| {
        record_run(encoder, pipeline, [1, 1, 1], |root| {
            set_buffer(root, "values", values)
        });
        readback = Some(
            encoder
                .read_back(values, 0, values.size())
                .expect("the read-back is recorded"),
        );
    });
    (commands, readback.expect("the read-back exists"))
}

/// Returns the four values of `readback`, or `None` when the device has not
/// finished their submission.
fn values_of(readback: &Readback) -> Option<Vec<f32>> {
    readback
        .read()
        .expect("slang-rhi reads the read-back")
        .map(|bytes| floats(&bytes))
}

fn is_ready(readback: &Readback) -> bool {
    readback.is_ready().expect("slang-rhi reads the state")
}

/// Asks for the four values of `readback` until the device has finished their
/// submission.
fn poll(readback: &Readback) -> Vec<f32> {
    let start = Instant::now();
    loop {
        if let Some(values) = values_of(readback) {
            return values;
        }
        assert!(start.elapsed() < TIMEOUT, "the read-back never finishes");
        std::thread::yield_now();
    }
}

/// Runs every check of this module that holds on every device.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn check_read_backs(device: &Device) {
    check_two_in_flight(device);
    check_range(device);
    check_dropped_objects(device);
}

/// Doubles the same values in two submissions, each with a read-back, and
/// polls the second one before the first one.
fn check_two_in_flight(device: &Device) {
    let pipeline = double(device);
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = queue(device);
    let [first, second] = [(); 2].map(|()| {
        let (commands, readback) = doubling(&queue, &pipeline, &values);
        assert!(!is_ready(&readback), "the copy is not submitted");
        assert_eq!(values_of(&readback), None);
        queue
            .submit([commands])
            .expect("the queue receives the work");
        readback
    });
    assert_eq!(poll(&second), [4.0, 8.0, 12.0, 16.0]);
    assert!(is_ready(&second), "the copy was read");
    assert_eq!(poll(&first), [2.0, 4.0, 6.0, 8.0]);
    assert_eq!(values_of(&second), Some(vec![4.0, 8.0, 12.0, 16.0]));
}

/// Reads back the middle of a buffer.
fn check_range(device: &Device) {
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = queue(device);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let readback = encoder
        .read_back(&values, 4, 8)
        .expect("the read-back is recorded");
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(readback.size(), 8);
    let mut out = vec![0; readback.size()];
    assert!(
        readback
            .read_into(&mut out)
            .expect("slang-rhi reads the bytes")
    );
    assert_eq!(out, bytes(&[2.0, 3.0]));
}

/// Checks that a read-back whose command buffer is dropped has no bytes, and
/// drops a read-back and its source right after their submission.
fn check_dropped_objects(device: &Device) {
    let pipeline = double(device);
    let queue = queue(device);
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let (commands, abandoned) = doubling(&queue, &pipeline, &values);
    drop(commands);
    let (commands, dropped) = doubling(&queue, &pipeline, &values);
    queue
        .submit([commands])
        .expect("the queue receives the work");
    drop(dropped);
    let (commands, kept) = doubling(&queue, &pipeline, &values);
    queue
        .submit([commands])
        .expect("the queue receives the work");
    drop(values);
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(values_of(&kept), Some(vec![4.0, 8.0, 12.0, 16.0]));
    assert!(!is_ready(&abandoned), "the copy never ran");
    assert_eq!(values_of(&abandoned), None);
}

#[test]
fn two_read_backs_in_flight_give_the_values_of_their_submissions_in_any_order() {
    let (options, messages) = options(true);
    check_two_in_flight(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_read_back_of_a_range_gives_the_bytes_of_the_range() {
    let (options, messages) = options(true);
    check_range(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_read_back_can_be_dropped_in_use_and_has_no_bytes_without_a_submission() {
    let (options, messages) = options(true);
    check_dropped_objects(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_read_back_of_an_unsuitable_buffer_or_range_and_an_output_of_another_length_are_refused() {
    let (options, messages) = options(true);
    let device = open(&options);
    let other = open(&options);
    let foreign = float_buffer(&other, &[1.0; 4]);
    let no_use = device
        .create_buffer(&BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS), None)
        .expect("slang-rhi creates the buffer");
    let values = float_buffer(&device, &[1.0; 4]);
    let queue = queue(&device);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    for (buffer, offset, size) in [
        (&foreign, 0, 16),
        (&no_use, 0, 16),
        (&values, 0, 0),
        (&values, 1, 16),
        (&values, u64::MAX, 2),
    ] {
        let error = encoder
            .read_back(buffer, offset, size)
            .map(drop)
            .expect_err("the read-back is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), Operation::RecordReadback);
    }
    let readback = encoder
        .read_back(&values, 0, 16)
        .expect("the encoder keeps working");
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    for len in [0, 15, 17] {
        let error = readback
            .read_into(&mut vec![0; len])
            .expect_err("the length is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), Operation::ReadReadback);
    }
    assert_eq!(values_of(&readback), Some(vec![1.0; 4]));
    assert_eq!(messages.errors(), []);
}

#[cfg(feature = "cuda")]
#[test]
fn read_backs_give_the_values_of_their_submissions_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::readback::read_backs_give_the_values_of_their_submissions_on_cuda")
    else {
        return;
    };
    check_read_backs(&device);
    assert_eq!(messages.errors(), []);
}
