//! The tests of a CUDA device with the OptiX headers, whose directory
//! `SLANG_RUST_OPTIX_INCLUDE_DIR` names, and of ray tracing through OptiX.
//!
//! The tests of ray tracing run the portable program of the tests of ray
//! tracing pipelines and expect the results that Vulkan and Direct3D 12
//! give.

mod geometry;

use slang_rhi::{
    AccelerationStructureBuildFlags, AccelerationStructureBuildInputTriangles,
    AccelerationStructureBuildInputs, AccelerationStructureGeometryFlags,
    AccelerationStructureInstanceDesc, AccelerationStructureKind, CompileSessionDesc, Device,
    ErrorKind, Operation, RayTracingPipelineDesc, RayTracingSizes,
};

use super::{BACKEND, SCALE};
use crate::common::{
    Messages, bytes, compiled, cuda_device_with, float_buffer, link_entry, optix_include_dir,
    pipeline_entry, read, record, record_rays, run, run_rays, set_buffer, shader_buffer,
};
use crate::gpu::ray_tracing::portable::{
    assert_each_pipeline_flag_needs_its_feature, assert_empty_dispatches_trace_nothing,
    assert_flag_hits, assert_scene_hits, assert_unset_parameters_are_refused, flag_hits,
    pipeline_and_table, scene_hits, set_trace, trace,
};
use crate::gpu::ray_tracing::stale::{
    RecordTrace, check_a_change_after_the_trace, check_a_changed_bottom_level_structure,
    check_an_old_instance_buffer, check_an_update_of_the_references, check_frames,
    check_updates_of_compacted_structures,
};
use crate::gpu::ray_tracing::{
    IDENTITY, TRIANGLE, build_top, create, input_buffer, one_instance, submit_build, top_level,
    translation, triangle,
};

/// Opens the CUDA device of the test `test` with the OptiX headers, or
/// returns `None` to skip the test without a CUDA adapter.
fn optix_device(test: &str) -> Option<(Device, Messages)> {
    let dir = optix_include_dir();
    cuda_device_with(test, |desc| desc.with_optix_include_dir(&dir))
}

#[test]
fn a_cuda_device_with_the_optix_headers_compiles_as_its_compile_session_does() {
    let dir = optix_include_dir();
    let Some((device, messages)) = cuda_device_with(
        "gpu::cuda::optix::a_cuda_device_with_the_optix_headers_compiles_as_its_compile_session_does",
        |desc| desc.with_optix_include_dir(&dir),
    ) else {
        return;
    };
    let compile_session = device
        .create_slang_session(&CompileSessionDesc::new())
        .expect("the crate creates a compile session");
    for (name, source) in [("scale", SCALE), ("backend", BACKEND)] {
        let of_device = compiled(device.slang_session(), name, source, "computeMain");
        let of_compile = compiled(compile_session.session(), name, source, "computeMain");
        assert_eq!(of_device.0, of_compile.0, "the layouts of {name} differ");
        assert_eq!(of_device.1, of_compile.1, "the code of {name} differs");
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
    assert_eq!(read(&device, &values), [1.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_cuda_device_with_optix_reports_acceleration_structures_and_ray_tracing_and_no_ray_queries() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::a_cuda_device_with_optix_reports_acceleration_structures_and_ray_tracing_and_no_ray_queries",
    ) else {
        return;
    };
    let info = device.info();
    assert!(info.acceleration_structures());
    assert!(info.ray_tracing());
    assert!(!info.ray_queries());
    assert_eq!(messages.errors(), []);
}

#[test]
fn the_portable_pipeline_reads_the_record_of_each_instance_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::the_portable_pipeline_reads_the_record_of_each_instance_on_optix",
    ) else {
        return;
    };
    assert_scene_hits(&scene_hits(&device));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pipeline_flag_needs_its_feature_and_leaves_triangles_and_boxes_as_they_are_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::a_pipeline_flag_needs_its_feature_and_leaves_triangles_and_boxes_as_they_are_on_optix",
    ) else {
        return;
    };
    assert_each_pipeline_flag_needs_its_feature(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn each_instance_flag_has_the_effect_on_optix_that_it_has_on_vulkan() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::each_instance_flag_has_the_effect_on_optix_that_it_has_on_vulkan",
    ) else {
        return;
    };
    assert_flag_hits(&flag_hits(&device));
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_instance_buffer_waits_for_a_build_that_has_not_run_and_reads_its_handle() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::an_instance_buffer_waits_for_a_build_that_has_not_run_and_reads_its_handle",
    ) else {
        return;
    };
    let queue = device.queue().expect("the device has a queue");
    let vertices = input_buffer(&device, &TRIANGLE);
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let (triangle, _sizes, _scratch) = submit_build(
        &device,
        &queue,
        AccelerationStructureBuildInputs::Triangles(&geometry),
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::empty(),
    );
    let instances = device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(&triangle, IDENTITY).with_id(3),
            AccelerationStructureInstanceDesc::new(&triangle, translation(4.0)).with_id(5),
        ])
        .expect("slang-rhi creates the instance buffer after the wait");
    let top = top_level(
        &device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    );
    let (pipeline, table) = pipeline_and_table(&device);
    let hits = trace(
        &device,
        (&pipeline, &table),
        &top,
        &[[0.25, 0.25, -1.0], [4.25, 0.25, -1.0]],
        (0xFF, 0),
    );
    assert_eq!(hits[0][..2], [1.0, 3.0], "{hits:?}");
    assert_eq!(hits[1][..2], [1.0, 5.0], "{hits:?}");
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_empty_dispatch_of_rays_runs_nothing_on_optix_and_the_next_one_runs() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::an_empty_dispatch_of_rays_runs_nothing_on_optix_and_the_next_one_runs",
    ) else {
        return;
    };
    assert_empty_dispatches_trace_nothing(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_bind_of_a_ray_tracing_pipeline_requires_its_structure_and_buffers_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::a_bind_of_a_ray_tracing_pipeline_requires_its_structure_and_buffers_on_optix",
    ) else {
        return;
    };
    assert_unset_parameters_are_refused(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_dispatch_of_2_to_the_26_rays_runs_on_optix() {
    let Some((device, messages)) =
        optix_device("gpu::cuda::optix::a_dispatch_of_2_to_the_26_rays_runs_on_optix")
    else {
        return;
    };
    let (pipeline, table) = pipeline_and_table(&device);
    let side = 1_u32 << 13;
    let results = float_buffer(&device, &vec![0.0; 1 << 13]);
    let origins = shader_buffer(&device, &[0; 12]);
    let queue = device.queue().expect("the device has a queue");
    let vertices = input_buffer(&device, &TRIANGLE);
    let flags = AccelerationStructureBuildFlags::empty();
    let triangle = triangle(&device, &queue, &vertices, flags);
    let instances = one_instance(&device, &triangle, 0);
    let top = top_level(&device, &queue, &instances, flags);
    let encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    run_rays(
        &queue,
        encoder,
        (&pipeline, &table, 1),
        [side, side, 1],
        |root| set_trace(root, (&origins, &results), &top, (0xFF, 0)),
    );
    let rows = read(&device, &results);
    assert_eq!(rows, vec![8192.0; 1 << 13]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_ray_tracing_pipeline_with_a_resource_in_the_element_of_a_buffer_is_refused_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::a_ray_tracing_pipeline_with_a_resource_in_the_element_of_a_buffer_is_refused_on_optix",
    ) else {
        return;
    };
    let source = "struct S { RWStructuredBuffer<float> b; };\n\
                  StructuredBuffer<S> s;\n\
                  [shader(\"raygeneration\")] void rayGen() { s[0].b[0] = 1.0; }\n";
    let linked = link_entry(device.slang_session(), "elements", source, "rayGen");
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let sizes = RayTracingSizes {
        max_payload_size: 4,
        max_attribute_size: 8,
    };
    let error = device
        .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&[], sizes))
        .expect_err("the shader would follow an address in the contents of a buffer");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::CreateRayTracingPipeline);
    assert!(error.to_string().contains("the parameter `s`"), "{error}");
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_cuda_device_with_optix_refuses_a_ray_query_as_unsupported() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::a_cuda_device_with_optix_refuses_a_ray_query_as_unsupported",
    ) else {
        return;
    };
    let queue = device.queue().expect("the device has a queue");
    let vertices = input_buffer(&device, &TRIANGLE);
    let triangle = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let instances = device
        .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(&triangle, IDENTITY)])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(
        &device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    );
    let pipeline = pipeline_entry(&device, "backend", BACKEND, "computeMain");
    let values = float_buffer(&device, &[0.0]);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let refused = encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(&pipeline, |root| {
                let offset = root.offset_of("values")?;
                let refused = root.set_acceleration_structure(offset, &top);
                root.set_buffer(offset, &values)?;
                slang_rhi::Result::Ok(refused)
            })
        })
        .expect("the pass records");
    let error = refused.expect_err("CUDA has no ray queries");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::SetAccelerationStructure);
    assert_eq!(messages.errors(), []);
}

#[test]
fn rays_recorded_before_a_rebuild_of_their_structure_trace_the_rebuilt_structure_on_optix() {
    let Some((device, messages)) = optix_device(
        "gpu::cuda::optix::rays_recorded_before_a_rebuild_of_their_structure_trace_the_rebuilt_structure_on_optix",
    ) else {
        return;
    };
    let queue = device.queue().expect("the device has a queue");
    let (pipeline, table) = pipeline_and_table(&device);
    let vertices = input_buffer(&device, &TRIANGLE);
    let first = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let second = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let of_first = one_instance(&device, &first, 3);
    let of_second = one_instance(&device, &second, 5);
    let inputs = AccelerationStructureBuildInputs::Instances {
        buffer: &of_first,
        count: 1,
    };
    let kind = AccelerationStructureKind::TopLevel;
    let (top, _sizes, build_scratch) = create(
        &device,
        &inputs,
        kind,
        AccelerationStructureBuildFlags::empty(),
    );
    build_top(&queue, &top, &of_first, &build_scratch);
    let origins = shader_buffer(&device, &bytes(&[0.25, 0.25, -1.0]));
    let results = float_buffer(&device, &[7.0; 6]);
    let commands = record(&queue, |encoder| {
        record_rays(encoder, (&pipeline, &table, 0), [1, 1, 1], |root| {
            set_trace(root, (&origins, &results), &top, (0xFF, 0))
        });
    });
    build_top(&queue, &top, &of_second, &build_scratch);
    drop((top, first, second, of_first, of_second));
    queue
        .submit([commands])
        .expect("the queue receives the pass");
    let hit = read(&device, &results);
    assert_eq!(hit[..2], [1.0, 5.0], "{hit:?}");
    assert_eq!(messages.errors(), []);
}

/// Runs `check` with the rays of the portable pipeline on the OptiX device of
/// the test `test`, and asserts that slang-rhi reported no error.
fn with_rays(test: &str, check: impl FnOnce(&Device, RecordTrace<'_>)) {
    let Some((device, messages)) = optix_device(test) else {
        return;
    };
    let (pipeline, table) = pipeline_and_table(&device);
    check(&device, &|encoder, buffers, top| {
        record_rays(encoder, (&pipeline, &table, 0), [2, 1, 1], |root| {
            set_trace(root, buffers, top, (0xFF, 0))
        });
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_top_level_structure_is_refused_after_a_change_of_its_bottom_level_structure_on_optix() {
    with_rays(
        "gpu::cuda::optix::a_top_level_structure_is_refused_after_a_change_of_its_bottom_level_structure_on_optix",
        check_a_changed_bottom_level_structure,
    );
}

#[test]
fn an_instance_buffer_older_than_a_build_or_a_copy_of_its_structure_is_refused_on_optix() {
    with_rays(
        "gpu::cuda::optix::an_instance_buffer_older_than_a_build_or_a_copy_of_its_structure_is_refused_on_optix",
        |device, record_trace| check_an_old_instance_buffer(device, record_trace, true),
    );
}

#[test]
fn a_frame_of_an_update_a_build_and_a_trace_runs_in_one_submission_and_in_three_on_optix() {
    with_rays(
        "gpu::cuda::optix::a_frame_of_an_update_a_build_and_a_trace_runs_in_one_submission_and_in_three_on_optix",
        |device, record_trace| check_frames(device, record_trace, true),
    );
}

#[test]
fn rays_before_a_change_of_a_bottom_level_structure_in_their_submission_are_valid_on_optix() {
    with_rays(
        "gpu::cuda::optix::rays_before_a_change_of_a_bottom_level_structure_in_their_submission_are_valid_on_optix",
        check_a_change_after_the_trace,
    );
}

#[test]
fn updates_of_compacted_structures_move_what_a_ray_hits_on_optix() {
    with_rays(
        "gpu::cuda::optix::updates_of_compacted_structures_move_what_a_ray_hits_on_optix",
        check_updates_of_compacted_structures,
    );
}

#[test]
fn an_update_that_changes_the_handle_of_an_instance_is_refused_on_optix() {
    with_rays(
        "gpu::cuda::optix::an_update_that_changes_the_handle_of_an_instance_is_refused_on_optix",
        |device, record_trace| check_an_update_of_the_references(device, record_trace, true),
    );
}
