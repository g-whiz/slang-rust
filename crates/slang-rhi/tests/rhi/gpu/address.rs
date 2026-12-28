//! The tests of the address of a buffer in a pointer parameter and of the
//! global barrier.
//!
//! The tests of the CPU and CUDA devices call [`check_addresses`], so no
//! kernel names its entry point `main`, which slang-rhi does not find on those
//! devices.

#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
use slang_rhi::{Buffer, CommandEncoder, ComputePipeline, Device};
use slang_rhi::{ErrorKind, Operation};

#[cfg(windows)]
use crate::common::set_buffer;
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
use crate::common::submit;
use crate::common::{float_buffer, open, options, pipeline_entry, read, run};

/// A kernel that writes the doubles of four values through a pointer in a
/// structure.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
const DOUBLE_THROUGH_POINTERS: &str = r#"
struct Places
{
    uint count;
    float* target;
};
uniform float* source;
uniform Places places;

[shader("compute")]
[numthreads(4, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    if (thread.x < places.count) { places.target[thread.x] = source[thread.x] * 2.0; }
}
"#;

/// Records a pass that writes the doubles of the four values that start
/// `offset` bytes into `source` to `target`, both by address.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
fn double(
    encoder: &mut CommandEncoder,
    pipeline: &ComputePipeline,
    (source, offset): (&Buffer, u64),
    target: &Buffer,
) {
    encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(pipeline, |root| {
                let place = root.offset_of("source")?;
                root.set_buffer_address(place, source, offset)?;
                let place = root.offset_of("places.count")?;
                root.set_data(place, &4_u32.to_le_bytes())?;
                let place = root.offset_of("places.target")?;
                root.set_buffer_address(place, target, 0)
            })?;
            pass.dispatch([1, 1, 1])
        })
        .expect("the pass records");
}

/// Doubles four values from the second value of a buffer into a second
/// buffer and those into a third, all by address, with a global barrier after
/// each pass, drops the first two buffers before the submission, and checks
/// the values of the third.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
pub(super) fn check_addresses(device: &Device) {
    let pipeline = pipeline_entry(
        device,
        "double_through_pointers",
        DOUBLE_THROUGH_POINTERS,
        "computeMain",
    );
    let first = float_buffer(device, &[9.0, 1.0, 2.0, 3.0, 4.0]);
    let second = float_buffer(device, &[0.0; 4]);
    let third = float_buffer(device, &[0.0; 4]);
    submit(
        &device.queue().expect("the device has a queue"),
        |encoder| {
            double(encoder, &pipeline, (&first, 4), &second);
            encoder.global_barrier();
            double(encoder, &pipeline, (&second, 0), &third);
            encoder.global_barrier();
            drop((first, second));
        },
    );
    assert_eq!(read(device, &third), [4.0, 8.0, 12.0, 16.0]);
}

#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
const HOLDS_POINTERS: &str = r#"
struct Inner { uint count; float* values; };
struct Outer { float3 first; Inner inner; };
struct Single { float* values; };
uniform float* source;
uniform float3* triples;
uniform void* anything;
uniform uint2 pair;
uniform Outer outer;
uniform Single single;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    results[0] = pair.x + outer.inner.count + outer.first.y;
}
"#;

/// A kernel that declares pointers in arrays, which no program can set, and
/// does not use them.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
const POINTERS_IN_ARRAYS: &str = r#"
struct Inner { uint count; float* values; };
uniform Inner several[3];
uniform float* only[1];
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { results[0] = 1.0; }
"#;

/// Checks that both setters refuse the places of `pipeline` in the arrays of
/// [`POINTERS_IN_ARRAYS`], and returns the error of the bind, if it fails.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
fn refuse_pointers_in_arrays(device: &Device, values: &Buffer) -> Option<slang_rhi::Error> {
    let name = "pointers_in_arrays";
    let pipeline = pipeline_entry(device, name, POINTERS_IN_ARRAYS, "computeMain");
    let mut encoder = device
        .queue()
        .and_then(|queue| queue.create_command_encoder())
        .expect("slang-rhi creates an encoder");
    encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(&pipeline, |root| {
                let several = root.offset_of("several")?;
                let only = root.offset_of("only")?;
                for refused in [
                    root.set_data(several, &[0; 12]),
                    root.set_data(several, &[0; 48]),
                    root.set_buffer_address(several, values, 0),
                    root.set_buffer_address(only, values, 0),
                ] {
                    let error = refused.expect_err("the array holds pointers");
                    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                }
                let results = root.offset_of("results")?;
                root.set_buffer(results, values)
            })
        })
        .err()
}

/// Checks that `ShaderObject::set_data` refuses bytes that cover a pointer or
/// a buffer and takes those beside them, and that
/// `ShaderObject::set_buffer_address` refuses a parameter that is no pointer
/// and a place that suits no value of the pointer.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
pub(super) fn check_refusals(device: &Device) {
    let pipeline = pipeline_entry(device, "holds_pointers", HOLDS_POINTERS, "computeMain");
    let values = float_buffer(device, &[0.0; 5]);
    run(device, &pipeline, [1, 1, 1], |root| {
        for (path, len) in [
            ("source", 8),
            ("source", 1),
            ("outer", 32),
            ("outer.inner", 16),
            ("outer.inner.values", 4),
            ("results", 8),
        ] {
            let place = root.offset_of(path)?;
            let error = root.set_data(place, &vec![0; len]).expect_err(path);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{path} {len}");
            assert_eq!(error.operation(), Operation::SetData);
        }
        for (path, byte_offset) in [
            ("source", 2),
            ("source", 17),
            ("source", 20),
            ("triples", 12),
            ("anything", 8),
            ("pair", 0),
            ("outer.inner", 0),
            ("results", 0),
        ] {
            let place = root.offset_of(path)?;
            let error = root
                .set_buffer_address(place, &values, byte_offset)
                .expect_err(path);
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{path} {byte_offset}"
            );
            assert_eq!(error.operation(), Operation::SetBufferAddress);
        }
        for (path, byte_offset) in [
            ("source", 16),
            ("triples", 8),
            ("anything", 0),
            ("single", 0),
            ("single.values", 4),
            ("outer.inner.values", 0),
        ] {
            let place = root.offset_of(path)?;
            root.set_buffer_address(place, &values, byte_offset)?;
        }
        let place = root.offset_of("pair")?;
        root.set_data(place, &[3, 0, 0, 0, 0, 0, 0, 0])?;
        let place = root.offset_of("outer.inner.count")?;
        root.set_data(place, &[2, 0, 0, 0])?;
        let place = root.offset_of("outer")?;
        let first: Vec<u8> = [0.0_f32, 1.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        root.set_data(place, &first)?;
        let place = root.offset_of("results")?;
        root.set_buffer(place, &values)
    });
    assert_eq!(read(device, &values)[0].to_bits(), 6.0_f32.to_bits());
    let refused = refuse_pointers_in_arrays(device, &values);
    if matches!(
        device.info().device_type(),
        slang_rhi::DeviceType::Cpu | slang_rhi::DeviceType::Cuda
    ) {
        let error = refused
            .expect("no program can set the pointers")
            .to_string();
        assert!(
            error.ends_with("the parameter `several[0].values` is not set"),
            "{error}"
        );
    } else {
        assert!(refused.is_none(), "{refused:?}");
    }
}

/// A kernel with a pointer to a structure whose size Slang does not know,
/// because the length of an array in it is a product with a constant of the
/// link. It does not use the pointer.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
const UNKNOWN_SIZE: &str = r#"
extern static const int Width = 4;
struct Layer { float weights[Width * Width]; float bias; };
uniform Layer* layer;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { results[0] = 1.0; }
"#;

/// Checks that `ShaderObject::set_buffer_address` refuses the pointer of
/// [`UNKNOWN_SIZE`], also with a buffer that has room for a value.
#[cfg(any(not(windows), feature = "cpu", feature = "cuda"))]
pub(super) fn check_unknown_size(device: &Device) {
    let pipeline = pipeline_entry(device, "unknown_size", UNKNOWN_SIZE, "computeMain");
    let values = float_buffer(device, &[0.0; 32]);
    let mut encoder = device
        .queue()
        .expect("the device has a queue")
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let mut refused = None;
    let bound = encoder.compute_pass(|pass| {
        pass.bind_pipeline(&pipeline, |root| {
            let place = root.offset_of("layer")?;
            let set = root.set_buffer_address(place, &values, 0);
            refused = set
                .as_ref()
                .err()
                .map(|error| (error.kind(), error.operation(), error.to_string()));
            set
        })
    });
    bound.expect_err("the bind passes the error of its closure on");
    let (kind, operation, text) = refused.expect("the size of a value is unknown");
    assert_eq!(kind, ErrorKind::Unsupported, "{text}");
    assert_eq!(operation, Operation::SetBufferAddress);
    assert!(text.contains("does not know the size"), "{text}");
}

#[cfg(not(windows))]
#[test]
fn a_program_sets_a_pointer_only_with_the_address_of_a_buffer_that_suits_it() {
    let (options, messages) = options(true);
    let device = open(&options);
    check_refusals(&device);
    check_unknown_size(&device);
    assert_eq!(messages.errors(), []);
}

#[cfg(not(windows))]
#[test]
fn a_kernel_reads_and_writes_buffers_through_their_addresses_in_the_order_of_the_barriers() {
    let (options, messages) = options(true);
    check_addresses(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[cfg(windows)]
#[test]
fn a_direct3d_12_device_refuses_the_address_of_a_buffer_and_the_pass_stays_usable() {
    const PAIR: &str = r#"
uniform uint2 address;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = address.x + address.y;
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let pipeline = pipeline_entry(&device, "pair", PAIR, "computeMain");
    let values = float_buffer(&device, &[5.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        let place = root.offset_of("address")?;
        let error = root
            .set_buffer_address(place, &values, 0)
            .expect_err("Direct3D 12 has no pointers");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::SetBufferAddress);
        root.set_data(place, &[3, 0, 0, 0, 4, 0, 0, 0])?;
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [7.0]);
    assert_eq!(messages.errors(), []);
}
