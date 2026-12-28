//! The tests of the CPU device type, which runs compute kernels on the host
//! with code that Slang builds with a C++ compiler of the system.
//!
//! A CPU device needs no graphics processor, so these tests fail, and never
//! skip, when slang-rhi lists no CPU adapter or the device does not open. No
//! entry point here is named `main`, because slang-rhi does not find an entry
//! point of that name on the CPU. One test also opens a device of the graphics
//! API of the platform, for a texture that the CPU device cannot create.

use slang_rhi::{
    AccelerationStructureBuildFlags, AccelerationStructureKind, BufferDesc, BufferUsage,
    ColourLoadOp, CompileSessionDesc, Device, DeviceType, ErrorKind, Format, Operation,
    RayTracingPipelineDesc, RayTracingSizes, RenderPassDesc, RenderPipelineDesc, SamplerDesc,
    TextureDesc, TextureUsage,
};

use crate::common::{
    Messages, assert_empty_dispatches_run_nothing, compiled, float_buffer, link_entry, open,
    options, options_for, pipeline_entry, read, run, set_buffer, set_floats,
};
use crate::gpu::{
    address, compile_session, cooperative_vector, debug, elements, fence, indirect, places,
    readback, required, timestamp, upload,
};

#[cfg(test)]
mod names;
mod pairs;
#[cfg(test)]
mod pointers;
#[cfg(test)]
mod strings;
mod vectors;

/// Opens a CPU device and prints its adapter.
fn cpu_device() -> (Device, Messages) {
    let adapters = slang_rhi::adapters(DeviceType::Cpu).expect("slang-rhi lists the adapters");
    assert!(!adapters.is_empty(), "slang-rhi finds no CPU adapter");
    let (options, messages) = options_for(DeviceType::Cpu, false);
    let device = Device::new(&options).expect("slang-rhi opens a CPU device");
    eprintln!(
        "the test runs on the CPU adapter {}",
        device.info().adapter_name()
    );
    (device, messages)
}

/// A kernel of 64 threads in a group that multiplies each value by a global
/// `uniform`.
const SCALE: &str = r#"
RWStructuredBuffer<float> values;
uniform float factor;

[shader("compute")]
[numthreads(64, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = values[thread.x] * factor;
}
"#;

/// A kernel that writes a value that depends on the macro of the backend.
const BACKEND: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
#if defined(__CPU__)
    values[0] = 2.0;
#elif defined(__CUDA__)
    values[0] = 1.0;
#else
    values[0] = 3.0;
#endif
}
"#;

#[test]
fn a_cpu_device_opens_and_offers_no_ray_tracing() {
    let (device, messages) = cpu_device();
    let info = device.info();
    assert_eq!(info.device_type(), DeviceType::Cpu);
    assert!(!info.acceleration_structures());
    assert!(!info.ray_tracing());
    assert!(!info.ray_queries());
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_with_a_global_uniform_runs_and_no_limit_of_0_refuses_its_dispatch() {
    let (device, messages) = cpu_device();
    let pipeline = pipeline_entry(&device, "scale", SCALE, "computeMain");
    let input: Vec<f32> = (0_u16..256).map(f32::from).collect();
    let values = float_buffer(&device, &input);
    run(&device, &pipeline, [4, 1, 1], |root| {
        set_buffer(root, "values", &values)?;
        set_floats(root, "factor", &[3.0])
    });
    let expected: Vec<f32> = input.iter().map(|value| value * 3.0).collect();
    assert_eq!(read(&device, &values), expected);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_cpu_device_refuses_every_call_of_cooperative_vectors() {
    let (device, messages) = cpu_device();
    cooperative_vector::check_refusals(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_empty_dispatch_runs_nothing_on_the_cpu_and_the_next_one_runs() {
    let (device, messages) = cpu_device();
    assert_empty_dispatches_run_nothing(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn constant_buffers_parameter_blocks_and_nested_objects_are_set_through_their_objects() {
    const OBJECTS: &str = r#"
struct Inner
{
    float4 value;
};
struct Outer
{
    float factor;
    ConstantBuffer<Inner> inner;
    ParameterBlock<Inner> deep;
};
ConstantBuffer<Inner> constants;
ParameterBlock<Outer> outer;
uniform float bias;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = constants.value.x + bias;
    values[1] = outer.factor * outer.inner.value.y + outer.deep.value.z;
}
"#;
    let (device, messages) = cpu_device();
    let pipeline = pipeline_entry(&device, "objects", OBJECTS, "computeMain");
    let values = float_buffer(&device, &[0.0, 0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)?;
        set_floats(root, "bias", &[0.5])?;
        let constants = root.offset_of("constants")?;
        set_floats(&mut root.object(constants)?, "value", &[4.0, 0.0, 0.0, 0.0])?;
        let offset = root.offset_of("outer")?;
        let mut outer = root.object(offset)?;
        set_floats(&mut outer, "factor", &[2.0])?;
        let inner = outer.offset_of("inner")?;
        set_floats(&mut outer.object(inner)?, "value", &[0.0, 10.0, 0.0, 0.0])?;
        let deep = outer.offset_of("deep")?;
        set_floats(&mut outer.object(deep)?, "value", &[0.0, 0.0, 0.25, 0.0])
    });
    assert_eq!(read(&device, &values), [4.5, 20.25]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_compile_session_gives_the_layouts_of_the_device_session_and_defines_the_cpu_macro() {
    let (device, messages) = cpu_device();
    let compile_session = device
        .create_slang_session(&CompileSessionDesc::new())
        .expect("the crate creates a compile session");
    for (name, source) in [("scale", SCALE), ("backend", BACKEND)] {
        let (device_layout, device_code) =
            compiled(device.slang_session(), name, source, "computeMain");
        let (compile_layout, compile_code) =
            compiled(compile_session.session(), name, source, "computeMain");
        assert_eq!(
            device_layout, compile_layout,
            "the layouts of {name} differ"
        );
        assert!(
            !device_code.is_empty() && !compile_code.is_empty(),
            "{name}"
        );
    }
    let linked = link_entry(compile_session.session(), "marker", BACKEND, "computeMain");
    let program = compile_session
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_compute_pipeline(&program)
        .expect("slang-rhi creates the compute pipeline");
    let values = float_buffer(&device, &[0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [2.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_reads_and_writes_buffers_through_their_addresses_on_the_cpu() {
    let (device, messages) = cpu_device();
    address::check_addresses(&device);
    address::check_refusals(&device);
    address::check_unknown_size(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_bind_requires_every_parameter_that_the_program_declares_on_the_cpu() {
    let (device, messages) = cpu_device();
    required::check_buffers(&device);
    required::check_field(&device);
    required::check_second_bind(&device);
    required::check_unused(&device);
    required::check_unsettable(&device);
    required::check_pointers(&device);
    required::check_inherited(&device);
    required::check_link_time_length(&device);
    required::check_numbers_without_a_length(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_buffer_is_bound_only_at_its_place_in_the_object_on_the_cpu() {
    let (device, messages) = cpu_device();
    places::check_array_elements(&device);
    places::check_foreign_offsets(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_resource_in_the_element_of_a_buffer_is_refused_on_the_cpu() {
    let (device, messages) = cpu_device();
    elements::check_refused(&device);
    elements::check_interface(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_module_that_imports_an_experimental_one_loads_on_the_cpu_only_with_the_features() {
    let (device, messages) = cpu_device();
    compile_session::check_experimental_features(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn uploads_into_a_buffer_apply_in_order_on_the_cpu() {
    let (device, messages) = cpu_device();
    upload::check_uploads(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_cpu_device_refuses_textures_samplers_rendering_and_ray_tracing_as_unsupported() {
    let (device, messages) = cpu_device();
    let unsupported = |result: slang_rhi::Result<()>, operation: Operation| {
        let error = result.expect_err("the CPU device refuses the call");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
    };
    let texture = TextureDesc::new(
        [4, 4],
        Format::Rgba8Unorm,
        TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE,
    );
    unsupported(
        device.create_texture(&texture, None).map(drop),
        Operation::CreateTexture,
    );
    unsupported(
        device.format_support(Format::Rgba8Unorm).map(drop),
        Operation::GetFormatSupport,
    );
    unsupported(
        device.create_sampler(&SamplerDesc::new()).map(drop),
        Operation::CreateSampler,
    );
    let linked = link_entry(device.slang_session(), "backend", BACKEND, "computeMain");
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    unsupported(
        device
            .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
            .map(drop),
        Operation::CreateRenderPipeline,
    );
    let sizes = RayTracingSizes {
        max_payload_size: 4,
        max_attribute_size: 8,
    };
    unsupported(
        device
            .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&[], sizes))
            .map(drop),
        Operation::CreateRayTracingPipeline,
    );
    unsupported(
        device
            .create_acceleration_structure(
                AccelerationStructureKind::BottomLevel,
                256,
                AccelerationStructureBuildFlags::empty(),
            )
            .map(drop),
        Operation::CreateAccelerationStructure,
    );
    unsupported(
        device.create_compacted_size_query().map(drop),
        Operation::CreateCompactedSizeQuery,
    );
    unsupported(
        device
            .create_buffer(
                &BufferDesc::new(64, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT),
                None,
            )
            .map(drop),
        Operation::CreateBuffer,
    );
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let (options, _) = options(false);
    let target = open(&options)
        .create_texture(
            &TextureDesc::new([4, 4], Format::Rgba8Unorm, TextureUsage::RENDER_TARGET),
            None,
        )
        .expect("a device of the graphics API creates the texture");
    unsupported(
        encoder.render_pass(
            &RenderPassDesc::colour(&target, ColourLoadOp::Load),
            |_pass| Ok(()),
        ),
        Operation::BeginRenderPass,
    );
    unsupported(
        encoder.ray_tracing_pass(|_pass| Ok(())),
        Operation::BeginRayTracingPass,
    );
    assert_eq!(messages.errors(), []);
}

/// A kernel that declares a handle, and reads through it when `READ` is 1.
const HANDLE: &str = r#"
uniform DescriptorHandle<StructuredBuffer<float>> input;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain()
{
#if READ
    values[0] = input[0];
#else
    values[0] = 7.0;
#endif
}
"#;

#[test]
fn a_cpu_device_refuses_resource_tables_and_a_pipeline_that_reads_through_a_handle() {
    let (device, messages) = cpu_device();
    assert!(!device.info().bindless());
    let error = device
        .create_resource_table()
        .expect_err("the device offers no bindless resources");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.operation(), Operation::CreateResourceTable);
    let linked = link_entry(
        device.slang_session(),
        "reads",
        &format!("#define READ 1\n{HANDLE}"),
        "computeMain",
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let error = device
        .create_compute_pipeline(&program)
        .expect_err("the code reads through a handle");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::CreateComputePipeline);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_with_a_handle_that_its_code_does_not_use_runs_on_the_cpu() {
    let (device, messages) = cpu_device();
    let source = format!("#define READ 0\n{HANDLE}");
    let pipeline = pipeline_entry(&device, "unused", &source, "computeMain");
    let values = float_buffer(&device, &[0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [7.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn submissions_signal_and_wait_for_fences_on_the_cpu() {
    let (device, messages) = cpu_device();
    fence::check_fences(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_indirect_dispatch_is_unsupported_on_the_cpu() {
    let (device, messages) = cpu_device();
    indirect::check_refused_on_the_cpu(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn timestamps_give_results_in_order_on_the_cpu() {
    let (device, messages) = cpu_device();
    timestamp::check_timestamps(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn read_backs_give_the_values_of_their_submissions_on_the_cpu() {
    let (device, messages) = cpu_device();
    readback::check_read_backs(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_dispatch_in_debug_groups_runs_on_the_cpu() {
    let (device, messages) = cpu_device();
    debug::check_debug_groups(&device);
    assert_eq!(messages.errors(), []);
}
