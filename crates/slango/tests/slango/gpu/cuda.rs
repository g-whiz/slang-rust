//! The tests of the device type `DeviceType::Cuda`, which take their device
//! through `cuda_device` and skip, with one line, when slang-rhi lists no
//! CUDA adapter. Their shaders hold no entry point named `main`, which fails
//! on CUDA through a defect of slang-rhi.

use slango::{Buffer, ErrorKind, LinkSession, TypeConformance};

use super::adam::{
    assert_a_fit_reaches_its_known_minimum, assert_a_kernel_accumulates_into_a_gradient,
    assert_steps_match_the_rule_on_the_host,
};
use super::address::assert_kernels_read_and_write_through_addresses;
use super::batch::rhi::group::assert_groups_end_however_their_closure_ends;
use super::batch::rhi::indirect::assert_a_kernel_writes_the_arguments_of_the_next;
use super::batch::rhi::readback::assert_submissions_are_read_back_out_of_order;
use super::batch::rhi::timer::assert_a_costly_pass_takes_longer;
use super::batch::rhi::{
    assert_a_batch_keeps_the_buffers_of_its_commands,
    assert_commands_run_in_the_order_of_their_recording,
};
use super::buffer_resources::{
    assert_a_computed_length_keeps_a_module_usable,
    assert_a_kernel_beside_one_with_deep_types_runs,
    assert_a_moved_field_behind_a_pointer_is_refused,
    assert_a_parameter_with_a_hidden_size_is_refused, assert_a_refused_kernel_needs_no_code,
    assert_an_optional_with_a_flag_too_many_is_refused,
    assert_an_optional_with_a_wrong_size_is_refused,
    assert_kernels_and_functions_refuse_a_resource_in_memory,
    assert_links_refuse_a_type_with_a_resource_in_memory, assert_resources_in_blocks_still_run,
    assert_separate_fields_make_a_pair, assert_values_with_a_wrong_alignment_are_refused,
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
use super::link::{DOUBLED, DYNAMIC, EXPORTED, GENERIC, TEXTURES, link, run, source, specialized};
use crate::common::{
    assert_a_kernel_needs_a_parameter_that_it_does_not_read,
    assert_a_module_with_render_entry_points_loads_its_kernels,
    assert_every_kind_of_parameter_reaches_the_kernel, cuda_device, kernel, load,
};

#[cfg(feature = "optix")]
mod optix;
mod textures;

#[test]
fn every_kind_of_parameter_reaches_a_kernel_on_cuda() {
    let Some(device) = cuda_device("gpu::cuda::every_kind_of_parameter_reaches_a_kernel_on_cuda")
    else {
        return;
    };
    assert_every_kind_of_parameter_reaches_the_kernel(&device);
}

#[test]
fn a_kernel_on_cuda_needs_a_parameter_that_it_does_not_read() {
    let Some(device) =
        cuda_device("gpu::cuda::a_kernel_on_cuda_needs_a_parameter_that_it_does_not_read")
    else {
        return;
    };
    assert_a_kernel_needs_a_parameter_that_it_does_not_read(&device);
}

#[test]
fn a_module_with_render_entry_points_loads_its_kernels_on_cuda() {
    let Some(device) =
        cuda_device("gpu::cuda::a_module_with_render_entry_points_loads_its_kernels_on_cuda")
    else {
        return;
    };
    assert_a_module_with_render_entry_points_loads_its_kernels(&device, "CUDA");
}

#[test]
fn a_resource_in_the_memory_of_a_buffer_is_refused_on_cuda() {
    let Some(device) =
        cuda_device("gpu::cuda::a_resource_in_the_memory_of_a_buffer_is_refused_on_cuda")
    else {
        return;
    };
    assert_kernels_and_functions_refuse_a_resource_in_memory(&device);
    assert_links_refuse_a_type_with_a_resource_in_memory(&device);
}

#[test]
fn a_kernel_that_cuda_refuses_for_a_stored_resource_needs_no_code() {
    let Some(device) =
        cuda_device("gpu::cuda::a_kernel_that_cuda_refuses_for_a_stored_resource_needs_no_code")
    else {
        return;
    };
    assert_a_refused_kernel_needs_no_code(&device);
}

#[test]
fn a_parameter_with_a_hidden_size_is_refused_on_cuda() {
    let Some(device) = cuda_device("gpu::cuda::a_parameter_with_a_hidden_size_is_refused_on_cuda")
    else {
        return;
    };
    assert_a_parameter_with_a_hidden_size_is_refused(&device);
}

#[test]
fn a_kernel_beside_one_with_deep_types_runs_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::a_kernel_beside_one_with_deep_types_runs_on_cuda")
    else {
        return Ok(());
    };
    assert_a_kernel_beside_one_with_deep_types_runs(&device)
}

#[test]
fn a_computed_length_keeps_a_module_usable_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::a_computed_length_keeps_a_module_usable_on_cuda")
    else {
        return Ok(());
    };
    assert_a_computed_length_keeps_a_module_usable(&device)
}

#[test]
fn an_optional_with_a_flag_too_many_is_refused_on_cuda() -> slango::Result<()> {
    let Some(device) =
        cuda_device("gpu::cuda::an_optional_with_a_flag_too_many_is_refused_on_cuda")
    else {
        return Ok(());
    };
    assert_an_optional_with_a_flag_too_many_is_refused(&device)
}

#[test]
fn a_moved_field_behind_a_pointer_is_refused_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::a_moved_field_behind_a_pointer_is_refused_on_cuda")
    else {
        return Ok(());
    };
    assert_a_moved_field_behind_a_pointer_is_refused(&device)
}

#[test]
fn values_with_a_wrong_alignment_are_refused_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::values_with_a_wrong_alignment_are_refused_on_cuda")
    else {
        return Ok(());
    };
    assert_values_with_a_wrong_alignment_are_refused(&device)
}

#[test]
fn an_optional_with_a_wrong_size_is_refused_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::an_optional_with_a_wrong_size_is_refused_on_cuda")
    else {
        return Ok(());
    };
    assert_an_optional_with_a_wrong_size_is_refused(&device)
}

#[test]
fn separate_fields_for_a_value_and_its_differential_make_a_pair_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device(
        "gpu::cuda::separate_fields_for_a_value_and_its_differential_make_a_pair_on_cuda",
    ) else {
        return Ok(());
    };
    assert_separate_fields_make_a_pair(&device)
}

#[test]
fn resources_in_blocks_still_run_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::resources_in_blocks_still_run_on_cuda") else {
        return Ok(());
    };
    assert_resources_in_blocks_still_run(&device)
}

#[test]
fn functions_are_found_or_refused_on_cuda() {
    let Some(device) = cuda_device("gpu::cuda::functions_are_found_or_refused_on_cuda") else {
        return;
    };
    assert_functions_are_found_or_refused(&device);
}

#[test]
fn a_byte_address_buffer_refuses_every_kernel_and_function_on_cuda() {
    let Some(device) =
        cuda_device("gpu::cuda::a_byte_address_buffer_refuses_every_kernel_and_function_on_cuda")
    else {
        return;
    };
    assert_a_byte_address_buffer_refuses_every_kernel_and_function(&device);
}

#[test]
fn cooperative_vectors_without_a_matrix_run_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::cooperative_vectors_without_a_matrix_run_on_cuda")
    else {
        return Ok(());
    };
    assert_vectors_without_a_matrix_run(&device)
}

#[test]
fn functions_run_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::functions_run_on_cuda") else {
        return Ok(());
    };
    assert_every_type_passes_through_a_function(&device)?;
    assert_a_function_uses_global_parameters(&device)?;
    assert_a_function_writes_its_outputs(&device)?;
    assert_the_leading_dimensions_of_two_tensors_broadcast(&device)?;
    assert_a_function_reads_and_writes_views(&device)?;
    assert_writes_change_only_the_elements_of_a_view(&device)?;
    assert_a_call_runs_more_elements_than_one_axis_holds(&device)
}

#[test]
fn functions_run_backward_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::functions_run_backward_on_cuda") else {
        return Ok(());
    };
    assert_gradients_match_values_by_hand(&device)?;
    assert_a_derivative_reads_global_parameters(&device)?;
    assert_a_loop_of_gradient_descent_matches_the_same_loop_on_the_host(&device)?;
    assert_a_gradient_is_the_sum_over_the_elements_that_read_it(&device)
}

#[test]
fn adam_trains_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::adam_trains_on_cuda") else {
        return Ok(());
    };
    assert_steps_match_the_rule_on_the_host(&device)?;
    assert_a_kernel_accumulates_into_a_gradient(&device)?;
    assert_a_fit_reaches_its_known_minimum(&device)
}

#[test]
fn kernels_read_and_write_through_addresses_on_cuda() -> slango::Result<()> {
    let Some(device) = cuda_device("gpu::cuda::kernels_read_and_write_through_addresses_on_cuda")
    else {
        return Ok(());
    };
    assert_kernels_read_and_write_through_addresses(&device)
}

#[cfg(feature = "neural")]
#[test]
fn a_network_of_two_layers_runs_forward_and_backward_on_cuda() -> slango::Result<()> {
    let Some(device) = crate::common::cuda_device_with(
        "gpu::cuda::a_network_of_two_layers_runs_forward_and_backward_on_cuda",
        |options| options.neural = true,
    ) else {
        return Ok(());
    };
    super::neural::assert_a_network_of_two_layers_runs(&device)?;
    super::neural::assert_the_gradients_of_a_network_match_central_differences(&device)?;
    super::neural::assert_an_optimizer_trains_a_network(&device)
}

const ROWS: &str = r#"
RWStructuredBuffer<uint> rows;

[shader("compute")]
[numthreads(1, 1, 1)]
void mark(uint3 id : SV_DispatchThreadID)
{
    if (id.y == 64) { rows[0] = id.y + 1; }
}
"#;

#[test]
fn a_dispatch_on_cuda_is_checked_against_the_limits_of_the_device() {
    let Some(device) =
        cuda_device("gpu::cuda::a_dispatch_on_cuda_is_checked_against_the_limits_of_the_device")
    else {
        return;
    };
    let kernel = kernel(&device, ROWS, "mark");
    let rows = Buffer::<u32>::zeroed(&device, 1).expect("the rows");
    let mut call = kernel.call();
    call.bind("rows", &rows);
    call.dispatch_groups([1, 65, 1])
        .expect("a dispatch within the limits runs");
    assert_eq!(rows.read().expect("the rows"), [65]);
    let error = call
        .dispatch_groups([1, 70_000, 1])
        .expect_err("the device allows fewer thread groups along y");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(error.to_string().contains("65535"), "{error}");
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

/// A module whose kernel traces a ray query, which the target of CUDA cannot
/// compile.
const RAY_QUERY: &str = r#"
RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void query()
{
    RayDesc ray = { float3(0.0, 0.0, 0.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    RayQuery<RAY_FLAG_NONE> rays;
    rays.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    rays.Proceed();
    values[0] = rays.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? 1.0 : 0.0;
}
"#;

#[test]
fn cuda_has_no_ray_queries() {
    let Some(device) = cuda_device("gpu::cuda::cuda_has_no_ray_queries") else {
        return;
    };
    assert!(!device.ray_tracing_support().ray_queries());
    let error = load(&device, DECLARED_STRUCTURE)
        .kernel("fill")
        .expect_err("CUDA has no ray queries");
    assert_eq!(
        (error.kind(), error.to_string()),
        (
            ErrorKind::Unsupported,
            format!(
                "cannot find a kernel: the kernel `fill` uses the acceleration structure `scene`, which needs the feature RayQuery of slang-rhi, and the device on {} lacks it",
                device.adapter_name()
            )
        )
    );
    let error = device
        .load_module_from_source("kernels", RAY_QUERY)
        .expect_err("Slang cannot compile a ray query for CUDA");
    assert_eq!(error.kind(), ErrorKind::Compile);
}

#[test]
fn a_link_chooses_a_type_in_three_ways_on_cuda() {
    let Some(device) = cuda_device("gpu::cuda::a_link_chooses_a_type_in_three_ways_on_cuda") else {
        return;
    };
    let session = LinkSession::new(&device).expect("a link session");
    let modules = [
        ("textures", TEXTURES),
        ("generic", GENERIC),
        ("dynamic", DYNAMIC),
        ("doubled", DOUBLED),
        ("exported", EXPORTED),
    ]
    .map(|(name, text)| source(&session, name, text));
    let options = specialized("evalGeneric", "Doubled")
        .with_type_conformance(TypeConformance::new("Flat", "ITexture").with_id(0))
        .with_type_conformance(TypeConformance::new("Doubled", "ITexture").with_id(1));
    let module = link(&session, &modules.each_ref(), &options);
    assert_eq!(run(&module, "evalLinked"), [0.0, 1.0, 4.0, 9.0]);
    assert_eq!(run(&module, "evalGeneric"), [0.0, 2.0, 4.0, 6.0]);
    assert_eq!(run(&module, "evalDynamic"), [100.0, 2.0, 100.0, 6.0]);
}

#[test]
fn a_batch_runs_on_cuda_and_its_submission_reports_no_progress() -> slango::Result<()> {
    let Some(device) =
        cuda_device("gpu::cuda::a_batch_runs_on_cuda_and_its_submission_reports_no_progress")
    else {
        return Ok(());
    };
    let submission = assert_commands_run_in_the_order_of_their_recording(&device)?;
    for result in [
        submission.is_complete(),
        submission.wait(std::time::Duration::ZERO),
    ] {
        let error = result.expect_err("a CUDA device has no fences");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot follow a submission: the device on {} offers no fences, which report the progress of a submission",
                device.adapter_name()
            )
        );
    }
    assert_a_batch_keeps_the_buffers_of_its_commands(&device)
}

#[test]
fn a_cuda_device_reads_back_times_groups_and_dispatches_indirectly() -> slango::Result<()> {
    let Some(device) =
        cuda_device("gpu::cuda::a_cuda_device_reads_back_times_groups_and_dispatches_indirectly")
    else {
        return Ok(());
    };
    assert_submissions_are_read_back_out_of_order(&device)?;
    assert_a_costly_pass_takes_longer(&device)?;
    assert_groups_end_however_their_closure_ends(&device)?;
    assert_a_kernel_writes_the_arguments_of_the_next(&device)
}
