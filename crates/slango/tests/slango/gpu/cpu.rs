//! The tests of the device type `DeviceType::Cpu`, which runs kernels on the
//! host through a C++ compiler of the system and offers no textures,
//! samplers, render pipelines, or ray tracing.

use slango::{
    Blas, BlasGeometry, BlasOptions, Buffer, ColourFormat, ErrorKind, LinkOptions, LinkSession,
    RayTracingPipeline, Sampler, SamplerOptions, Texture, TextureFormat,
};

use super::adam::{
    assert_a_fit_reaches_its_known_minimum, assert_a_kernel_accumulates_into_a_gradient,
    assert_steps_match_the_rule_on_the_host,
};
use super::address::assert_kernels_read_and_write_through_addresses;
use super::batch::rhi::group::assert_groups_end_however_their_closure_ends;
use super::batch::rhi::indirect::assert_the_device_refuses_indirect_dispatches;
use super::batch::rhi::readback::assert_submissions_are_read_back_out_of_order;
use super::batch::rhi::timer::assert_a_costly_pass_takes_longer;
use super::batch::rhi::{
    assert_a_batch_keeps_the_buffers_of_its_commands,
    assert_commands_run_in_the_order_of_their_recording,
};
use super::bindless::assert_unsupported;
use super::buffer_resources::{
    assert_a_computed_length_keeps_a_module_usable,
    assert_a_kernel_beside_one_with_deep_types_runs,
    assert_a_parameter_with_a_hidden_size_is_refused, assert_a_refused_kernel_needs_no_code,
    assert_an_optional_with_a_flag_too_many_is_refused,
    assert_an_optional_with_a_wrong_size_is_refused,
    assert_kernels_and_functions_refuse_a_resource_in_memory,
    assert_links_refuse_a_type_with_a_resource_in_memory, assert_resources_in_blocks_still_run,
    assert_separate_fields_make_a_pair,
};
use super::call::inheritance::{
    assert_an_inherited_buffer_is_refused_at_load,
    assert_buffers_beside_inherited_fields_are_bound, assert_inherited_fields_reach_the_kernel,
    assert_inherited_pointers_take_an_address,
};
use super::cooperative::{
    assert_a_byte_address_buffer_refuses_every_kernel_and_function,
    assert_vectors_without_a_matrix_run,
};
use super::function::{
    assert_a_call_runs_more_elements_than_one_axis_holds, assert_a_function_reads_and_writes_views,
    assert_a_function_uses_global_parameters, assert_a_function_writes_its_outputs,
    assert_every_type_passes_through_a_function, assert_functions_are_found_or_refused,
    assert_the_leading_dimensions_of_two_tensors_broadcast,
    assert_writes_change_only_the_elements_of_a_view,
};
use super::gradient::{
    assert_a_derivative_reads_global_parameters,
    assert_a_gradient_is_the_sum_over_the_elements_that_read_it,
    assert_a_loop_of_gradient_descent_matches_the_same_loop_on_the_host,
    assert_gradients_match_values_by_hand,
};
use super::link::{link, source};
use super::load::{
    assert_a_repeated_path_is_refused, assert_an_array_with_a_link_time_length_is_unsupported,
};
use crate::common::{
    assert_a_kernel_needs_a_parameter_that_it_does_not_read,
    assert_a_module_with_render_entry_points_loads_its_kernels,
    assert_every_kind_of_parameter_reaches_the_kernel, cpu_device, kernel, load,
};

/// Returns the kind and the message of the error of `result`.
fn refused<T>(result: slango::Result<T>) -> (ErrorKind, String) {
    let error = result.err().expect("the call fails");
    (error.kind(), error.to_string())
}

#[test]
fn every_kind_of_parameter_reaches_a_kernel_on_the_cpu() {
    assert_every_kind_of_parameter_reaches_the_kernel(&cpu_device());
}

#[test]
fn a_kernel_on_the_cpu_needs_a_parameter_that_it_does_not_read() {
    assert_a_kernel_needs_a_parameter_that_it_does_not_read(&cpu_device());
}

#[test]
fn a_module_with_render_entry_points_loads_its_kernels_on_the_cpu() {
    assert_a_module_with_render_entry_points_loads_its_kernels(&cpu_device(), "CPU");
}

#[test]
fn an_array_with_a_link_time_length_is_unsupported_on_the_cpu() {
    assert_an_array_with_a_link_time_length_is_unsupported(&cpu_device());
}

#[test]
fn a_kernel_with_a_used_or_unused_global_of_the_name_of_its_uniform_is_refused_on_the_cpu() {
    let device = cpu_device();
    for (globals, other) in [
        ("uniform float x; float global() { return x; }", "global()"),
        ("uniform float x;", "2.0"),
        ("StructuredBuffer<float> x;", "2.0"),
    ] {
        assert_a_repeated_path_is_refused(&device, globals, other);
    }
}

#[test]
fn functions_are_found_or_refused_on_the_cpu() {
    assert_functions_are_found_or_refused(&cpu_device());
}

#[test]
fn functions_run_on_the_cpu() -> slango::Result<()> {
    let device = cpu_device();
    assert_every_type_passes_through_a_function(&device)?;
    assert_a_function_uses_global_parameters(&device)?;
    assert_a_function_writes_its_outputs(&device)?;
    assert_the_leading_dimensions_of_two_tensors_broadcast(&device)?;
    assert_a_function_reads_and_writes_views(&device)?;
    assert_writes_change_only_the_elements_of_a_view(&device)?;
    assert_a_call_runs_more_elements_than_one_axis_holds(&device)
}

#[test]
fn functions_run_backward_on_the_cpu() -> slango::Result<()> {
    let device = cpu_device();
    assert_gradients_match_values_by_hand(&device)?;
    assert_a_derivative_reads_global_parameters(&device)?;
    assert_a_loop_of_gradient_descent_matches_the_same_loop_on_the_host(&device)?;
    assert_a_gradient_is_the_sum_over_the_elements_that_read_it(&device)
}

#[test]
fn a_byte_address_buffer_refuses_every_kernel_and_function_on_the_cpu() {
    assert_a_byte_address_buffer_refuses_every_kernel_and_function(&cpu_device());
}

#[test]
fn cooperative_vectors_without_a_matrix_run_on_the_cpu() -> slango::Result<()> {
    assert_vectors_without_a_matrix_run(&cpu_device())
}

#[test]
fn adam_trains_on_the_cpu() -> slango::Result<()> {
    let device = cpu_device();
    assert_steps_match_the_rule_on_the_host(&device)?;
    assert_a_kernel_accumulates_into_a_gradient(&device)?;
    assert_a_fit_reaches_its_known_minimum(&device)
}

#[test]
fn kernels_read_and_write_through_addresses_on_the_cpu() -> slango::Result<()> {
    assert_kernels_read_and_write_through_addresses(&cpu_device())
}

#[test]
fn the_fields_of_a_structure_that_inherits_reach_the_kernel_on_the_cpu() -> slango::Result<()> {
    let device = cpu_device();
    assert_inherited_fields_reach_the_kernel(&device, &[None])?;
    assert_buffers_beside_inherited_fields_are_bound(&device)?;
    assert_an_inherited_buffer_is_refused_at_load(&device);
    assert_inherited_pointers_take_an_address(&device)
}

/// Kernels with pointers to a structure whose last field the code reads from another
/// place than Slang shows, and to one with padding.
const NESTED: &str = r#"
struct Short { uint a; uint8_t b; };
struct Filled { uint a; uint8_t b; uint8_t rest[3]; };
struct Moved { Short first; uint8_t last; };
struct Padded { Filled first; uint last; };

[shader("compute")]
[numthreads(1, 1, 1)]
void moved(uniform Moved* items, uniform RWStructuredBuffer<uint> results)
{
    results[0] = items[0].last;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void padded(uniform Padded* items, uniform RWStructuredBuffer<uint> results)
{
    results[0] = items[1].last;
}
"#;

#[test]
fn a_moved_field_behind_a_pointer_is_refused_on_the_cpu() -> slango::Result<()> {
    let device = cpu_device();
    let module = load(&device, NESTED);
    let (kind, text) = refused(module.kernel("moved"));
    assert_eq!(kind, ErrorKind::UnsupportedParameter, "{text}");
    let words = "holds the field `last` of the type `Moved` at another place in the code for a device of the type `Cpu`";
    assert!(text.contains(words), "{text}");
    let items = Buffer::from_slice(&device, &[1_u32, 2, 3, 4, 5, 6])?;
    let results = Buffer::<u32>::zeroed(&device, 1)?;
    module
        .kernel("padded")?
        .call()
        .address("items", &items)
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [6]);
    Ok(())
}

#[test]
fn a_resource_in_the_memory_of_a_buffer_is_refused_on_the_cpu() {
    let device = cpu_device();
    assert_kernels_and_functions_refuse_a_resource_in_memory(&device);
    assert_links_refuse_a_type_with_a_resource_in_memory(&device);
}

/// A kernel with an array in memory whose length another module gives, and one
/// without memory of such a type.
const COUNTED: &str = r#"
extern static const int Count;
struct Layer { uint first; float weights[Count]; };

[shader("compute")]
[numthreads(1, 1, 1)]
void counted(uniform StructuredBuffer<Layer> layers) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void plain(uniform RWStructuredBuffer<float> results) { results[0] = 5.0; }
"#;

#[test]
fn a_kernel_beside_one_that_slang_rhi_alone_refuses_runs_on_the_cpu() -> slango::Result<()> {
    let device = cpu_device();
    let session = LinkSession::new(&device)?;
    let kernels = source(&session, "kernels", COUNTED);
    let empty = "export public static const int Count = 0;";
    let count = source(&session, "count", empty);
    let module = link(&session, &[&kernels, &count], &LinkOptions::new());
    let (kind, text) = refused(module.kernel("counted"));
    assert_eq!(kind, ErrorKind::Unsupported, "{text}");
    assert!(text.contains("slang-rhi cannot create"), "{text}");
    let results = Buffer::<f32>::zeroed(&device, 1)?;
    let plain = module.kernel("plain")?;
    plain.call().bind("results", &results).dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [5.0]);
    Ok(())
}

#[test]
fn a_kernel_that_the_cpu_refuses_for_a_stored_resource_needs_no_code() {
    assert_a_refused_kernel_needs_no_code(&cpu_device());
}

#[test]
fn a_parameter_with_a_hidden_size_is_refused_on_the_cpu() {
    assert_a_parameter_with_a_hidden_size_is_refused(&cpu_device());
}

#[test]
fn separate_fields_for_a_value_and_its_differential_make_a_pair_on_the_cpu() -> slango::Result<()> {
    assert_separate_fields_make_a_pair(&cpu_device())
}

const FILLED: &str = r#"
struct Item { float v[3]; float after; };
StructuredBuffer<Item> items;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    CoopVec<float, 3> v;
    for (int i = 0; i < 3; i++)
        v[i] = items[1].v[i];
    let sum = v + v;
    results[0] = sum[0];
    results[1] = sum[2];
    results[2] = items[1].after;
}
"#;

#[test]
fn an_array_in_an_element_fills_a_cooperative_vector_on_the_cpu() -> slango::Result<()> {
    let device = cpu_device();
    let items = [[1.0_f32, 2.0, 3.0, 4.0], [5.0, 6.0, 7.0, 8.0]];
    let items = Buffer::from_slice(&device, &items)?;
    let results = Buffer::from_slice(&device, &[0.0_f32; 3])?;
    kernel(&device, FILLED, "run")
        .call()
        .bind("items", &items)
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [10.0, 14.0, 8.0]);
    Ok(())
}

#[test]
fn resources_in_blocks_still_run_on_the_cpu() -> slango::Result<()> {
    assert_resources_in_blocks_still_run(&cpu_device())
}

#[cfg(feature = "neural")]
#[test]
fn a_network_of_two_layers_runs_forward_on_the_cpu() -> slango::Result<()> {
    let device = crate::common::device_with(|options| {
        options.device_type = slango::DeviceType::Cpu;
        options.neural = true;
    });
    super::neural::assert_a_network_of_two_layers_runs(&device)
}

const GLOBALS: &str = r#"
struct Params { float scale; uint count; };

StructuredBuffer<float> input;
RWStructuredBuffer<float> output;
ConstantBuffer<Params> params;
uniform float bias;
uniform bool negate;

[shader("compute")]
[numthreads(4, 1, 1)]
void offset(uint3 id : SV_DispatchThreadID)
{
    if (id.x < params.count)
    {
        float value = input[id.x] * params.scale + bias;
        output[id.x] = negate ? -value : value;
    }
}
"#;

#[test]
fn global_uniforms_beside_a_constant_buffer_reach_a_kernel_on_the_cpu() {
    let device = cpu_device();
    let kernel = kernel(&device, GLOBALS, "offset");
    let input = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0, 4.0, 5.0]).expect("the input");
    let output = Buffer::<f32>::zeroed(&device, 5).expect("the output");
    kernel
        .call()
        .bind("input", &input)
        .bind("output", &output)
        .set("params.scale", 2.0_f32)
        .set("params.count", 4_u32)
        .set("bias", 0.5_f32)
        .set("negate", true)
        .dispatch([5, 1, 1])
        .expect("the kernel runs");
    assert_eq!(
        output.read().expect("the output"),
        [-2.5, -4.5, -6.5, -8.5, 0.0]
    );
}

const ROWS: &str = r#"
RWStructuredBuffer<uint> rows;

[shader("compute")]
[numthreads(1, 1, 1)]
void mark(uint3 id : SV_DispatchThreadID)
{
    if (id.y == 69999) { rows[0] = id.y + 1; }
}
"#;

#[test]
fn a_dispatch_on_the_cpu_meets_no_limit_of_the_device() {
    let device = cpu_device();
    let kernel = kernel(&device, ROWS, "mark");
    let rows = Buffer::<u32>::zeroed(&device, 1).expect("the rows");
    kernel
        .call()
        .bind("rows", &rows)
        .dispatch_groups([1, 70_000, 1])
        .expect("the device reports no limit of a dispatch");
    assert_eq!(rows.read().expect("the rows"), [70_000]);
}

#[test]
fn the_cpu_refuses_every_use_of_a_handle_and_runs_the_other_kernels() -> slango::Result<()> {
    let device = cpu_device();
    assert!(!device.supports_bindless());
    assert_unsupported(&device, "the feature Bindless")
}

#[test]
fn the_cpu_refuses_textures_and_samplers_before_any_call_into_slang_rhi() {
    let device = cpu_device();
    let expected = |operation: &str| {
        (
            ErrorKind::Unsupported,
            format!("cannot {operation}: a device of the type CPU offers no textures or samplers"),
        )
    };
    assert_eq!(
        refused(Texture::zeroed(&device, [2, 2], TextureFormat::Rgba8Unorm)),
        expected("create a texture")
    );
    assert_eq!(
        refused(Texture::from_pixels(
            &device,
            [1, 1],
            ColourFormat::Rgba8Unorm,
            &[[1, 2, 3, 4]]
        )),
        expected("create a texture")
    );
    assert_eq!(
        refused(Sampler::new(&device, &SamplerOptions::default())),
        expected("create a sampler")
    );
    assert_eq!(
        refused(Texture::zeroed(&device, [0, 2], TextureFormat::Rgba8Unorm)).0,
        ErrorKind::InvalidArgument
    );
}

#[cfg(feature = "optix")]
#[test]
fn a_cpu_device_with_a_directory_of_the_optix_headers_is_an_invalid_argument() {
    let options = slango::DeviceOptions::default()
        .with_device_type(slango::DeviceType::Cpu)
        .with_optix_include_dir("/tmp/optix/include");
    let error =
        slango::Device::new(&options).expect_err("only a CUDA device takes the OptiX headers");
    assert_eq!(
        (error.kind(), error.to_string()),
        (
            ErrorKind::InvalidArgument,
            "cannot request a device".to_owned()
        )
    );
}

/// A module whose kernel declares an acceleration structure and traces no
/// ray.
const DECLARED_STRUCTURE: &str = r#"
RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void fill() { values[0] = 7.0; }
"#;

/// A module with a ray generation entry point, which the target of the CPU
/// cannot compile.
const RAY_GENERATION: &str = r#"
[raypayload]
struct Payload { float value : read(caller) : write(caller, miss); };

RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> values;

[shader("raygeneration")]
void rayGen()
{
    RayDesc ray = { float3(0.0, 0.0, 0.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    Payload payload;
    payload.value = 0.0;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    values[DispatchRaysIndex().x] = payload.value;
}

[shader("miss")]
void miss(inout Payload payload) { payload.value = 3.0; }
"#;

#[test]
fn the_cpu_offers_no_ray_tracing() {
    let device = cpu_device();
    let support = device.ray_tracing_support();
    assert_eq!(
        (
            support.acceleration_structures(),
            support.pipelines(),
            support.ray_queries()
        ),
        (false, false, false)
    );
    let corners = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    assert_eq!(
        refused(Blas::new(
            &device,
            &[BlasGeometry::triangles(&corners)],
            &BlasOptions::default()
        ))
        .0,
        ErrorKind::Unsupported
    );
    let module = load(&device, DECLARED_STRUCTURE);
    assert_eq!(
        refused(module.kernel("fill")),
        (
            ErrorKind::Unsupported,
            format!(
                "cannot find a kernel: the kernel `fill` uses the acceleration structure `scene`, which needs the feature RayQuery of slang-rhi, and the device on {} lacks it",
                device.adapter_name()
            )
        )
    );
    assert_eq!(
        refused(
            RayTracingPipeline::builder(&module)
                .ray_generation("rayGen")
                .max_payload_size(4)
                .max_attribute_size(8)
                .build()
        ),
        (
            ErrorKind::Unsupported,
            format!(
                "cannot create a ray tracing pipeline: the device on {} lacks the feature RayTracing of slang-rhi",
                device.adapter_name()
            )
        )
    );
    assert_eq!(
        refused(device.load_module_from_source("kernels", RAY_GENERATION)).0,
        ErrorKind::Compile
    );
}

#[test]
fn a_batch_runs_on_the_cpu_and_finishes() -> slango::Result<()> {
    let device = cpu_device();
    let submission = assert_commands_run_in_the_order_of_their_recording(&device)?;
    assert!(submission.wait(std::time::Duration::from_secs(60))?);
    assert!(submission.is_complete()?);
    assert_a_batch_keeps_the_buffers_of_its_commands(&device)
}

#[test]
fn a_cpu_device_reads_back_times_and_groups_and_refuses_indirect_dispatches() -> slango::Result<()>
{
    let device = cpu_device();
    assert_submissions_are_read_back_out_of_order(&device)?;
    assert_a_costly_pass_takes_longer(&device)?;
    assert_groups_end_however_their_closure_ends(&device)?;
    assert_the_device_refuses_indirect_dispatches(&device)
}

#[test]
fn a_kernel_beside_one_with_deep_types_runs_on_the_cpu() -> slango::Result<()> {
    assert_a_kernel_beside_one_with_deep_types_runs(&cpu_device())
}

#[test]
fn an_optional_with_a_wrong_size_is_refused_on_the_cpu() -> slango::Result<()> {
    assert_an_optional_with_a_wrong_size_is_refused(&cpu_device())
}

#[test]
fn a_column_major_matrix_is_no_reason_to_refuse_a_kernel_on_the_cpu() -> slango::Result<()> {
    let module = load(
        &cpu_device(),
        "[shader(\"compute\")] [numthreads(1, 1, 1)] void run(uniform float weight, uniform column_major float3x4 pose, uniform RWStructuredBuffer<float> results) { results[0] = weight; }",
    );
    module.kernel("run").map(|_| ())
}

#[test]
fn a_computed_length_keeps_a_module_usable_on_the_cpu() -> slango::Result<()> {
    assert_a_computed_length_keeps_a_module_usable(&cpu_device())
}

#[test]
fn an_optional_with_a_flag_too_many_is_refused_on_the_cpu() -> slango::Result<()> {
    assert_an_optional_with_a_flag_too_many_is_refused(&cpu_device())
}
