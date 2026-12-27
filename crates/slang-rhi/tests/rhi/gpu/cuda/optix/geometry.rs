//! The tests of spheres, linear swept spheres, and opacity micromaps through
//! OptiX, which share their checks with the tests of the graphics API of the
//! platform.

use slang_rhi::Device;

use super::optix_device;
use crate::gpu::ray_tracing::micromap::{
    Trace, check_a_pipeline_without_the_flag, check_indexed_states, check_lifetime,
    check_linear_states, check_raw_buffers, check_refusals, with_pipeline,
};
use crate::gpu::ray_tracing::spheres::{
    Geometry, assert_a_pipeline_without_the_flag_is_refused, assert_geometry_hits,
    assert_hits_after_a_build_for_fast_trace, assert_hits_after_a_compaction,
    assert_hits_after_an_update, assert_optix_refuses_the_other_forms,
};

#[test]
fn rays_hit_spheres_and_strands_at_the_computed_distances_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::geometry::rays_hit_spheres_and_strands_at_the_computed_distances_on_optix",
    ) else {
        return;
    };
    assert_geometry_hits(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn rays_of_a_pipeline_without_the_flag_of_spheres_or_strands_are_refused_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::geometry::rays_of_a_pipeline_without_the_flag_of_spheres_or_strands_are_refused_on_optix",
    ) else {
        return;
    };
    assert_a_pipeline_without_the_flag_is_refused(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn the_other_forms_of_strands_are_unsupported_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::geometry::the_other_forms_of_strands_are_unsupported_on_optix",
    ) else {
        return;
    };
    assert_optix_refuses_the_other_forms(&device);
    assert_eq!(messages.errors(), []);
}

/// Runs `check` with `geometry` on the OptiX device of the test `test`.
fn with_geometry(test: &str, geometry: Geometry, check: impl FnOnce(&Device, Geometry)) {
    if let Some((device, messages)) = optix_device(test) {
        check(&device, geometry);
        assert_eq!(messages.errors(), []);
    }
}

#[test]
fn rays_hit_spheres_built_for_fast_trace_on_optix() {
    with_geometry(
        "gpu::cuda::optix::geometry::rays_hit_spheres_built_for_fast_trace_on_optix",
        Geometry::Spheres,
        assert_hits_after_a_build_for_fast_trace,
    );
}

#[test]
fn rays_hit_updated_spheres_on_optix() {
    with_geometry(
        "gpu::cuda::optix::geometry::rays_hit_updated_spheres_on_optix",
        Geometry::Spheres,
        assert_hits_after_an_update,
    );
}

#[test]
fn rays_hit_compacted_spheres_on_optix() {
    with_geometry(
        "gpu::cuda::optix::geometry::rays_hit_compacted_spheres_on_optix",
        Geometry::Spheres,
        assert_hits_after_a_compaction,
    );
}

#[test]
fn rays_hit_strands_built_for_fast_trace_on_optix() {
    with_geometry(
        "gpu::cuda::optix::geometry::rays_hit_strands_built_for_fast_trace_on_optix",
        Geometry::Strand,
        assert_hits_after_a_build_for_fast_trace,
    );
}

#[test]
fn rays_hit_updated_strands_on_optix() {
    with_geometry(
        "gpu::cuda::optix::geometry::rays_hit_updated_strands_on_optix",
        Geometry::Strand,
        assert_hits_after_an_update,
    );
}

#[test]
fn rays_hit_compacted_strands_on_optix() {
    with_geometry(
        "gpu::cuda::optix::geometry::rays_hit_compacted_strands_on_optix",
        Geometry::Strand,
        assert_hits_after_a_compaction,
    );
}

/// Runs `check` with the rays of the micromap pipeline on the OptiX device of
/// the test `test`.
fn with_micromaps(test: &str, check: impl FnOnce(&Device, Trace<'_>)) {
    if let Some((device, messages)) = optix_device(test) {
        with_pipeline(&device, check);
        assert_eq!(messages.errors(), []);
    }
}

#[test]
fn a_pipeline_meets_each_state_of_a_linear_link_on_optix() {
    with_micromaps(
        "gpu::cuda::optix::geometry::a_pipeline_meets_each_state_of_a_linear_link_on_optix",
        check_linear_states,
    );
}

#[test]
fn a_pipeline_meets_each_state_of_an_indexed_link_on_optix() {
    with_micromaps(
        "gpu::cuda::optix::geometry::a_pipeline_meets_each_state_of_an_indexed_link_on_optix",
        check_indexed_states,
    );
}

#[test]
fn a_pipeline_meets_the_states_of_raw_buffers_on_optix() {
    with_micromaps(
        "gpu::cuda::optix::geometry::a_pipeline_meets_the_states_of_raw_buffers_on_optix",
        check_raw_buffers,
    );
}

#[test]
fn a_pipeline_meets_the_micromap_of_an_updated_copy_without_handles_on_optix() {
    with_micromaps(
        "gpu::cuda::optix::geometry::a_pipeline_meets_the_micromap_of_an_updated_copy_without_handles_on_optix",
        check_lifetime,
    );
}

#[test]
fn each_invalid_use_of_a_micromap_is_refused_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::geometry::each_invalid_use_of_a_micromap_is_refused_on_optix",
    ) else {
        return;
    };
    check_refusals(&device);
    check_a_pipeline_without_the_flag(&device);
    assert_eq!(messages.errors(), []);
}
