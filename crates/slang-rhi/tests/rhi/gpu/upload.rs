//! The tests of the upload into a buffer with a command encoder.
//!
//! The functions of this module run on any device, and the tests of the CPU
//! and CUDA devices call them as well. The kernel names no entry point
//! `main`, which slang-rhi does not find on those devices.

use slang_compiler::Toggle;
use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, CommandEncoder, ComputePipeline, DebugMessageSource,
    DebugMessageType, Device, ErrorKind, MemoryType, Operation,
};

use crate::common::{bytes, open, options, pipeline_entry, read, set_buffer};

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

/// Creates a buffer of `values` that a kernel writes, an upload writes, and
/// the test reads back.
fn target(device: &Device, values: &[f32]) -> Buffer {
    let data = bytes(values);
    let desc = BufferDesc::new(
        u64::try_from(data.len()).expect("the size fits"),
        BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE | BufferUsage::COPY_DESTINATION,
    )
    .with_element_size(4);
    device
        .create_buffer(&desc, Some(&data))
        .expect("slang-rhi creates the buffer")
}

/// Records commands with `record`, submits them, and waits for the queue.
fn submit(device: &Device, record: impl FnOnce(&mut CommandEncoder) -> slang_rhi::Result<()>) {
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    record(&mut encoder).expect("the encoder records the commands");
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
}

/// Records a pass that doubles the four values of `values`.
fn double(
    encoder: &mut CommandEncoder,
    pipeline: &ComputePipeline,
    values: &Buffer,
) -> slang_rhi::Result<()> {
    encoder.compute_pass(|pass| {
        let mut root = pass.bind_pipeline(pipeline)?;
        set_buffer(&mut root, "values", values)?;
        drop(root);
        pass.dispatch([1, 1, 1])
    })
}

/// Uploads 20 and 30 over the third and fourth of the values 1 to 6, changes
/// the uploaded data before the submission, and returns the values.
pub(super) fn upload_at_an_offset(device: &Device) -> Vec<f32> {
    let values = target(device, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let mut data = bytes(&[20.0, 30.0]);
    submit(device, |encoder| {
        encoder.upload_buffer(&values, 8, &data)?;
        data.fill(0);
        Ok(())
    });
    read(device, &values)
}

/// Uploads the values 1 to 4 over zeros, doubles them in the same encoder,
/// and returns the values.
pub(super) fn upload_before_a_dispatch(device: &Device) -> Vec<f32> {
    let pipeline = pipeline_entry(device, "double", DOUBLE, "computeMain");
    let values = target(device, &[0.0; 4]);
    submit(device, |encoder| {
        encoder.upload_buffer(&values, 0, &bytes(&[1.0, 2.0, 3.0, 4.0]))?;
        double(encoder, &pipeline, &values)
    });
    read(device, &values)
}

/// Uploads the values 1 to 4, doubles them, uploads 10 and 20 over the second
/// and third, doubles all again, all in one encoder, and returns the values.
pub(super) fn two_uploads_around_a_dispatch(device: &Device) -> Vec<f32> {
    let pipeline = pipeline_entry(device, "double", DOUBLE, "computeMain");
    let values = target(device, &[0.0; 4]);
    submit(device, |encoder| {
        encoder.upload_buffer(&values, 0, &bytes(&[1.0, 2.0, 3.0, 4.0]))?;
        double(encoder, &pipeline, &values)?;
        encoder.upload_buffer(&values, 4, &bytes(&[10.0, 20.0]))?;
        double(encoder, &pipeline, &values)
    });
    read(device, &values)
}

/// Checks that an empty upload is refused, and that the encoder then records
/// an upload whose value the function returns.
pub(super) fn upload_after_an_empty_one(device: &Device) -> Vec<f32> {
    let values = target(device, &[1.0, 2.0]);
    submit(device, |encoder| {
        let error = encoder
            .upload_buffer(&values, 0, &[])
            .expect_err("the data is empty");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), Operation::UploadBuffer);
        encoder.upload_buffer(&values, 4, &bytes(&[7.0]))
    });
    read(device, &values)
}

#[test]
fn an_upload_at_an_offset_copies_its_data_and_leaves_the_other_bytes_unchanged() {
    let (options, messages) = options(Toggle::On);
    let device = open(&options);
    assert_eq!(
        upload_at_an_offset(&device),
        [1.0, 2.0, 20.0, 30.0, 5.0, 6.0]
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_dispatch_sees_an_upload_that_its_encoder_recorded_before_it() {
    let (options, messages) = options(Toggle::Off);
    let device = open(&options);
    assert_eq!(upload_before_a_dispatch(&device), [2.0, 4.0, 6.0, 8.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn two_uploads_and_the_dispatches_around_them_apply_in_the_order_of_one_encoder() {
    let (options, messages) = options(Toggle::Off);
    let device = open(&options);
    assert_eq!(
        two_uploads_around_a_dispatch(&device),
        [4.0, 20.0, 40.0, 16.0]
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_empty_upload_is_refused_and_the_encoder_keeps_working() {
    let (options, messages) = options(Toggle::On);
    let device = open(&options);
    assert_eq!(upload_after_an_empty_one(&device), [1.0, 7.0]);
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
    submit(&device, |encoder| {
        for buffer in [&foreign, &no_use, &read_back] {
            let error = encoder
                .upload_buffer(buffer, 0, &[0; 4])
                .expect_err("the buffer is refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
            assert_eq!(error.operation(), Operation::UploadBuffer);
        }
        Ok(())
    });
    assert_eq!(read(&other, &foreign), [1.0]);
    assert_eq!(messages.errors(), []);
}
