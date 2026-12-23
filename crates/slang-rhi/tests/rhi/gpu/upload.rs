//! The tests of the upload into a buffer with a command encoder.
//!
//! The tests of the CPU and CUDA devices call [`check_uploads`], which runs
//! the functions of this module that hold on every device. No kernel names
//! its entry point `main`, which slang-rhi does not find on those devices.

use slang_compiler::Toggle;
use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, CommandEncoder, ComputePipeline, DebugMessageSource,
    DebugMessageType, Device, ErrorKind, MemoryType, Operation, Queue,
};

use crate::common::{
    bytes, float_buffer, float_buffer_with, open, options, pipeline_entry, read, set_buffer, submit,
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

/// A kernel that copies four values from one buffer to another.
const COPY: &str = r#"
RWStructuredBuffer<float> source;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(4, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = source[thread.x];
}
"#;

/// Creates a buffer of `values` that a kernel writes, an upload writes, and
/// the test reads back.
fn target(device: &Device, values: &[f32]) -> Buffer {
    float_buffer_with(device, values, BufferUsage::COPY_DESTINATION)
}

/// Returns the queue of `device`.
fn queue(device: &Device) -> Queue {
    device.queue().expect("the device has a queue")
}

/// Records an upload of `values` into `buffer`, starting `offset` bytes into
/// it.
fn upload(encoder: &mut CommandEncoder, buffer: &Buffer, offset: u64, values: &[f32]) {
    encoder
        .upload_buffer(buffer, offset, &bytes(values))
        .expect("the upload records");
}

/// Records a pass that doubles the four values of `values`.
fn double(encoder: &mut CommandEncoder, pipeline: &ComputePipeline, values: &Buffer) {
    encoder
        .compute_pass(|pass| {
            let mut root = pass.bind_pipeline(pipeline)?;
            set_buffer(&mut root, "values", values)?;
            drop(root);
            pass.dispatch([1, 1, 1])
        })
        .expect("the pass records");
}

/// Runs every check of this module that holds on every device.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn check_uploads(device: &Device) {
    check_upload_at_an_offset(device);
    check_uploads_around_a_dispatch(device);
    check_upload_into_a_dropped_buffer(device);
}

/// Uploads 20 and 30 over the third and fourth of the values 1 to 6, changes
/// the uploaded data before the submission, and checks the values.
fn check_upload_at_an_offset(device: &Device) {
    let values = target(device, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let mut data = bytes(&[20.0, 30.0]);
    submit(&queue(device), |encoder| {
        encoder
            .upload_buffer(&values, 8, &data)
            .expect("the upload records");
        data.fill(0);
    });
    assert_eq!(read(device, &values), [1.0, 2.0, 20.0, 30.0, 5.0, 6.0]);
}

/// Uploads the values 1 to 4, doubles them, uploads 10 and 20 over the second
/// and third, doubles all again, all in one encoder, and checks the values.
fn check_uploads_around_a_dispatch(device: &Device) {
    let pipeline = pipeline_entry(device, "double", DOUBLE, "computeMain");
    let values = target(device, &[0.0; 4]);
    submit(&queue(device), |encoder| {
        upload(encoder, &values, 0, &[1.0, 2.0, 3.0, 4.0]);
        double(encoder, &pipeline, &values);
        upload(encoder, &values, 4, &[10.0, 20.0]);
        double(encoder, &pipeline, &values);
    });
    assert_eq!(read(device, &values), [4.0, 20.0, 40.0, 16.0]);
}

/// Uploads the values 1 to 4 into a buffer, records a dispatch that copies
/// them to a second buffer, drops the first buffer before the submission, and
/// checks the values of the second.
fn check_upload_into_a_dropped_buffer(device: &Device) {
    let pipeline = pipeline_entry(device, "copy", COPY, "computeMain");
    let source = target(device, &[0.0; 4]);
    let values = float_buffer(device, &[0.0; 4]);
    submit(&queue(device), |encoder| {
        upload(encoder, &source, 0, &[1.0, 2.0, 3.0, 4.0]);
        encoder
            .compute_pass(|pass| {
                let mut root = pass.bind_pipeline(&pipeline)?;
                set_buffer(&mut root, "source", &source)?;
                set_buffer(&mut root, "values", &values)?;
                drop(root);
                pass.dispatch([1, 1, 1])
            })
            .expect("the pass records");
        drop(source);
    });
    assert_eq!(read(device, &values), [1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn an_upload_at_an_offset_copies_its_data_and_leaves_the_other_bytes_unchanged() {
    let (options, messages) = options(Toggle::On);
    check_upload_at_an_offset(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn two_uploads_and_the_dispatches_around_them_apply_in_the_order_of_one_encoder() {
    let (options, messages) = options(Toggle::Off);
    check_uploads_around_a_dispatch(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_upload_reaches_a_later_dispatch_after_its_buffer_is_dropped() {
    let (options, messages) = options(Toggle::Off);
    check_upload_into_a_dropped_buffer(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_empty_upload_is_refused_and_the_encoder_keeps_working() {
    let (options, messages) = options(Toggle::On);
    let device = open(&options);
    let values = target(&device, &[1.0, 2.0]);
    submit(&queue(&device), |encoder| {
        let error = encoder
            .upload_buffer(&values, 0, &[])
            .expect_err("the data is empty");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), Operation::UploadBuffer);
        upload(encoder, &values, 4, &[7.0]);
    });
    assert_eq!(read(&device, &values), [1.0, 7.0]);
    let warnings: Vec<_> = messages
        .all()
        .into_iter()
        .filter(|(kind, source, _)| {
            *kind != DebugMessageType::Info && *source == DebugMessageSource::Layer
        })
        .collect();
    assert_eq!(warnings, []);
}

#[test]
fn an_upload_into_a_buffer_of_another_device_or_without_the_use_or_memory_is_refused() {
    let (options, messages) = options(Toggle::Off);
    let device = open(&options);
    let other = open(&options);
    let foreign = target(&other, &[1.0]);
    let create = |desc: BufferDesc| {
        device
            .create_buffer(&desc, None)
            .expect("slang-rhi creates the buffer")
    };
    let no_use = create(BufferDesc::new(4, BufferUsage::COPY_SOURCE));
    let read_back =
        create(BufferDesc::new(4, BufferUsage::COPY_DESTINATION).with_memory(MemoryType::ReadBack));
    submit(&queue(&device), |encoder| {
        for buffer in [&foreign, &no_use, &read_back] {
            let error = encoder
                .upload_buffer(buffer, 0, &[0; 4])
                .expect_err("the buffer is refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
            assert_eq!(error.operation(), Operation::UploadBuffer);
        }
    });
    assert_eq!(read(&other, &foreign), [1.0]);
    assert_eq!(messages.errors(), []);
}
