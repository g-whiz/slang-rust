//! The tests of the parameters that a program has to set before a bind
//! succeeds.
//!
//! On the CPU and CUDA devices, code that runs with an unset resource reads
//! through a null address, so the tests of those devices call the checks of
//! this module, and no kernel names its entry point `main`, which slang-rhi
//! does not find on those devices.
//!
//! No kernel here has both a `ConstantBuffer` and plain data in a global
//! `uniform`, because that combination fails to create a compute pipeline on
//! Direct3D 12 through a defect of slang-rhi.

use slang_rhi::{
    ComputePipeline, Device, DeviceType, ErrorKind, Operation, Result, Sampler, SamplerDesc,
    ShaderObject,
};

use crate::common::{
    float_buffer, open, options, pipeline_entry, read, run, set_buffer, set_floats,
};

/// A kernel with a buffer at each place that a buffer can have, apart from a
/// field of a global structure, which [`check_field`] covers.
const PLACES: &str = r#"
struct Leaf { float gain; RWStructuredBuffer<float> output; };
struct Block { float gain; StructuredBuffer<float> input; ConstantBuffer<Leaf> leaf; };
RWStructuredBuffer<float> plain;
StructuredBuffer<float> table[2];
ConstantBuffer<Leaf> constants;
ParameterBlock<Block> block;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uniform StructuredBuffer<float> argument, uint3 thread : SV_DispatchThreadID)
{
    plain[0] = table[0][0] + table[1][0] + argument[0];
    constants.output[0] = constants.gain + 2.0;
    block.leaf.output[0] = block.leaf.gain + block.input[0];
}
"#;

/// The parameters of [`PLACES`], as the error of a bind names each.
const PATHS: [&str; 6] = [
    "`plain`",
    "`table[1]`",
    "`constants.output`",
    "`block.input`",
    "`block.leaf.output`",
    "`argument` of the entry point `computeMain`",
];

/// Whether the device `device` takes a resource as an address.
fn takes_addresses(device: &Device) -> bool {
    matches!(
        device.info().device_type(),
        DeviceType::Cpu | DeviceType::Cuda
    )
}

/// Binds `pipeline` with the parameters that `set` sets, dispatches one
/// group, and returns the text of the error of the bind, after which the pass
/// refuses the dispatch.
fn bind(
    device: &Device,
    pipeline: &ComputePipeline,
    set: impl FnOnce(&mut ShaderObject<'_>) -> Result<()>,
) -> Option<String> {
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let refused = encoder
        .compute_pass(|pass| {
            let Err(error) = pass.bind_pipeline(pipeline, |root| set(root)) else {
                pass.dispatch([1, 1, 1])?;
                return Ok(None);
            };
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
            assert_eq!(error.operation(), Operation::BindComputePipeline);
            pass.dispatch([1, 1, 1]).expect_err("nothing is bound");
            Result::Ok(Some(error.to_string()))
        })
        .expect("the pass records");
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    refused
}

fn assert_unset(refused: Option<String>, path: &str) {
    let text = refused.unwrap_or_else(|| panic!("the bind without {path} succeeded"));
    assert!(
        text.ends_with(&format!("the parameter {path} is not set")),
        "{text} for {path}"
    );
}

/// Checks that a bind without any one of the buffers of [`PLACES`] fails and
/// names it, and that one with all of them runs the kernel.
pub(super) fn check_buffers(device: &Device) {
    let pipeline = pipeline_entry(device, "places", PLACES, "computeMain");
    let input = float_buffer(device, &[4.0]);
    let output = [0.0; 3].map(|value| float_buffer(device, &[value]));
    let bind_without = |left_out: Option<&str>| {
        let sets = |path: &str| left_out != Some(path);
        bind(device, &pipeline, |root| {
            if sets("`plain`") {
                set_buffer(root, "plain", &output[0])?;
            }
            let table = root.offset_of("table")?;
            root.set_buffer(table, &input)?;
            if sets("`table[1]`") {
                root.set_buffer(table.with_binding_array_index(1), &input)?;
            }
            let place = root.offset_of("constants")?;
            if sets("`constants.output`") {
                set_buffer(&mut root.object(place)?, "output", &output[1])?;
            }
            let place = root.offset_of("block")?;
            let mut block = root.object(place)?;
            if sets("`block.input`") {
                set_buffer(&mut block, "input", &input)?;
            }
            let place = block.offset_of("leaf")?;
            if sets("`block.leaf.output`") {
                set_buffer(&mut block.object(place)?, "output", &output[2])?;
            }
            drop(block);
            if sets("`argument` of the entry point `computeMain`") {
                set_buffer(&mut root.entry_point(0)?, "argument", &input)?;
            }
            Ok(())
        })
    };
    for path in PATHS {
        let refused = bind_without(Some(path));
        if path == "`table[1]`" && !takes_addresses(device) {
            assert_eq!(refused, None, "one element sets an array of descriptors");
        } else {
            assert_unset(refused, path);
        }
    }
    assert_eq!(bind_without(None), None);
    assert_eq!(
        output.map(|buffer| read(device, &buffer)),
        [[12.0], [2.0], [4.0]]
    );
}

/// Checks that a kernel requires a buffer beside plain data in a global
/// structure.
pub(super) fn check_field(device: &Device) {
    const FIELD: &str = r#"
struct Leaf { float gain; RWStructuredBuffer<float> output; };
uniform Leaf field;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { field.output[0] = field.gain + 1.0; }
"#;
    let pipeline = pipeline_entry(device, "field", FIELD, "computeMain");
    let output = float_buffer(device, &[0.0]);
    let refused = bind(device, &pipeline, |_root| Ok(()));
    assert_unset(refused, "`field.output`");
    let refused = bind(device, &pipeline, |root| {
        set_floats(root, "field.gain", &[2.0])?;
        set_buffer(root, "field.output", &output)
    });
    assert_eq!(refused, None);
    assert_eq!(read(device, &output), [3.0]);
}

/// Checks that a second bind of a pipeline does not keep the parameters of
/// the first.
pub(super) fn check_second_bind(device: &Device) {
    const ONE: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { values[0] += 1.0; }
"#;
    let pipeline = pipeline_entry(device, "one", ONE, "computeMain");
    let values = float_buffer(device, &[0.0]);
    run(device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)
    });
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let refused = encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(&pipeline, |root| set_buffer(root, "values", &values))?;
            pass.bind_pipeline(&pipeline, |_root| Result::Ok(()))
        })
        .expect_err("the second bind sets nothing");
    assert_unset(Some(refused.to_string()), "`values`");
}

/// Checks a parameter that the kernel declares and does not use: the CPU and
/// CUDA devices require it, and the other ones do not.
pub(super) fn check_unused(device: &Device) {
    const UNUSED: &str = r#"
StructuredBuffer<float> idle;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { values[0] = 1.0; }
"#;
    let pipeline = pipeline_entry(device, "unused", UNUSED, "computeMain");
    let values = float_buffer(device, &[0.0]);
    let refused = bind(device, &pipeline, |root| {
        set_buffer(root, "values", &values)
    });
    if takes_addresses(device) {
        assert_unset(refused, "`idle`");
    } else {
        assert_eq!(refused, None);
        assert_eq!(read(device, &values), [1.0]);
    }
}

/// Checks that a kernel with a parameter that no program can set never
/// binds. CUDA has no typed buffers, so Slang refuses the kernel there.
///
/// The kernel reads the parameter only where a bind requires just the used
/// ones. For the CPU, Slang writes that read as a C++ function that returns
/// no value, which the Microsoft compiler refuses.
pub(super) fn check_unsettable(device: &Device) {
    let value = if takes_addresses(device) {
        "1.0"
    } else {
        "typed[0]"
    };
    let source = format!(
        r#"
Buffer<float> typed;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) {{ values[0] = {value}; }}
"#
    );
    let pipeline = pipeline_entry(device, "typed", &source, "computeMain");
    let values = float_buffer(device, &[0.0]);
    let refused = bind(device, &pipeline, |root| {
        let typed = root.offset_of("typed")?;
        root.set_buffer(typed, &values)
            .expect_err("a typed buffer needs a format");
        set_buffer(root, "values", &values)
    });
    assert_unset(refused, "`typed`");
}

/// Checks that a device that takes pointers requires those of a kernel where
/// an unset one is null and unseen by its driver.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn check_pointers(device: &Device) {
    const POINTERS: &str = r#"
struct Inner { uint count; float* source; };
uniform Inner inner;
uniform float* target;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { target[0] = inner.source[0] + 1.0; }
"#;
    let pipeline = pipeline_entry(device, "pointers", POINTERS, "computeMain");
    let values = float_buffer(device, &[2.0]);
    for (paths, unset) in [
        (&["target"][..], Some("`inner.source`")),
        (&["inner.source"], Some("`target`")),
        (&["inner.source", "target"], None),
    ] {
        let refused = bind(device, &pipeline, |root| {
            for path in paths {
                let place = root.offset_of(path)?;
                root.set_buffer_address(place, &values, 0)?;
            }
            Ok(())
        });
        match unset {
            Some(path) => assert_unset(refused, path),
            None => assert_eq!(refused, None),
        }
    }
    assert_eq!(read(device, &values), [3.0]);
}

/// Checks that a kernel requires its texture and its sampler, on a device
/// that offers both.
pub(super) fn check_texture_and_sampler(device: &Device) {
    const SAMPLED: &str = r#"
Texture2D<float4> image;
SamplerState point;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = image.SampleLevel(point, float2(0.5, 0.5), 0.0).x;
}
"#;
    let pipeline = pipeline_entry(device, "sampled", SAMPLED, "computeMain");
    let values = float_buffer(device, &[0.0]);
    let desc = slang_rhi::TextureDesc::new(
        [1, 1],
        slang_rhi::Format::Rgba8Unorm,
        slang_rhi::TextureUsage::SHADER_RESOURCE,
    );
    let texture = device
        .create_texture(&desc, Some(&[255; 4]))
        .expect("slang-rhi creates the texture");
    let sampler: Sampler = device
        .create_sampler(&SamplerDesc::new())
        .expect("slang-rhi creates the sampler");
    for (image, point, unset) in [
        (false, true, Some("`image`")),
        (true, false, Some("`point`")),
        (true, true, None),
    ] {
        let refused = bind(device, &pipeline, |root| {
            set_buffer(root, "values", &values)?;
            if image {
                let place = root.offset_of("image")?;
                root.set_texture(place, &texture)?;
            }
            if point {
                let place = root.offset_of("point")?;
                root.set_sampler(place, &sampler)?;
            }
            Ok(())
        });
        match unset {
            Some(path) => assert_unset(refused, path),
            None => assert_eq!(refused, None),
        }
    }
    assert_eq!(read(device, &values), [1.0]);
}

/// Checks a structure that inherits a buffer from another one.
pub(super) fn check_inherited(device: &Device) {
    const INHERITED: &str = r#"
struct Base { RWStructuredBuffer<float> values; };
struct Derived : Base { float gain; };
ConstantBuffer<Derived> derived;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { derived.values[0] = derived.gain; }
"#;
    let pipeline = pipeline_entry(device, "inherited", INHERITED, "computeMain");
    let refused = bind(device, &pipeline, |_root| Ok(()));
    let text = refused.expect("the inherited buffer is not set");
    assert!(text.contains("the parameter `derived."), "{text}");
    assert!(text.ends_with("values` is not set"), "{text}");
    let values = float_buffer(device, &[0.0]);
    let refused = bind(device, &pipeline, |root| {
        let place = root.offset_of("derived")?;
        let mut derived = root.object(place)?;
        let gain = derived.offset_of("gain")?;
        derived.set_data(gain, &7.0_f32.to_le_bytes())?;
        let inherited = derived.offset_of("$base.values")?;
        derived.set_buffer(inherited, &values)
    });
    assert_eq!(refused, None);
    assert_eq!(read(device, &values), [7.0]);
}

/// Checks that an array of numbers whose length is a link-time constant
/// requires nothing, and that the parameter after it is at its place.
pub(super) fn check_link_time_length(device: &Device) {
    const LINK_TIME: &str = r#"
extern static const int COUNT = 3;
uniform int numbers[COUNT];
uniform int last;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = float(numbers[COUNT - 1] * 10 + last);
}
"#;
    let pipeline = pipeline_entry(device, "link-time", LINK_TIME, "computeMain");
    let values = float_buffer(device, &[0.0]);
    let refused = bind(device, &pipeline, |_root| Ok(()));
    assert_unset(refused, "`values`");
    let refused = bind(device, &pipeline, |root| {
        let numbers = root.offset_of("numbers")?;
        let size = usize::try_from(numbers.uniform_size()).expect("the size fits");
        let mut bytes = vec![0; size];
        bytes[size - 4..].copy_from_slice(&3_i32.to_le_bytes());
        root.set_data(numbers, &bytes)?;
        let last = root.offset_of("last")?;
        root.set_data(last, &7_i32.to_le_bytes())?;
        set_buffer(root, "values", &values)
    });
    assert_eq!(refused, None);
    assert_eq!(read(device, &values), [37.0]);
}

/// Checks that a device that takes an array without a length as a pointer to
/// its elements never binds a program that declares one, even of numbers.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn check_numbers_without_a_length(device: &Device) {
    const UNSIZED: &str = r#"
uniform float numbers[];
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) { values[0] = numbers[1]; }
"#;
    let pipeline = pipeline_entry(device, "unsized", UNSIZED, "computeMain");
    let values = float_buffer(device, &[0.0]);
    let refused = bind(device, &pipeline, |root| {
        set_buffer(root, "values", &values)
    });
    assert_unset(refused, "`numbers[]`");
}

#[test]
fn a_bind_requires_each_parameter_that_the_kernel_uses() {
    let (options, messages) = options(true);
    let device = open(&options);
    check_buffers(&device);
    check_field(&device);
    check_second_bind(&device);
    check_unused(&device);
    check_unsettable(&device);
    check_texture_and_sampler(&device);
    check_inherited(&device);
    check_link_time_length(&device);
    assert_eq!(messages.errors(), []);
}
