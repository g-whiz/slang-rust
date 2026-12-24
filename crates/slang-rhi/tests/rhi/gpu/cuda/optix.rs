//! The tests of a CUDA device with the OptiX headers, whose directory
//! `SLANG_RUST_OPTIX_INCLUDE_DIR` names, and of ray tracing through OptiX.
//!
//! The tests of ray tracing run the portable program of the tests of ray
//! tracing pipelines and expect the results that Vulkan and Direct3D 12
//! give.

use std::path::Path;

use slang_rhi::{
    AccelerationStructureKind, Build, BuildFlags, BuildInputs, Device, ErrorKind, GeometryFlags,
    Instance, Operation, TriangleGeometry,
};

use super::{BACKEND, SCALE};
use crate::common::{
    Messages, bytes, compiled, cuda_device_with, float_buffer, link_entry, optix_include_dir,
    pipeline_entry, read, run, run_rays, set_buffer, shader_buffer, submit,
};
use crate::gpu::ray_tracing::portable::{
    assert_empty_dispatches_trace_nothing, assert_flag_hits, assert_scene_hits, flag_hits,
    pipeline_and_table, scene_hits, trace,
};
use crate::gpu::ray_tracing::{
    IDENTITY, TRIANGLE, input_buffer, scratch, set_scene, submit_build, top_level, translation,
    triangle,
};

/// Opens the CUDA device of the test `test` with the OptiX headers, or
/// returns `None` to skip the test without a CUDA adapter.
fn optix_device(test: &str) -> Option<(Device, Messages)> {
    let dir = optix_include_dir();
    cuda_device_with(test, |options| {
        options.optix_include_dir(&dir);
    })
}

#[test]
fn a_cuda_device_with_the_optix_headers_compiles_as_its_compile_session_does() {
    let dir = optix_include_dir();
    let Some((device, messages)) = cuda_device_with(
        "gpu::cuda::optix::a_cuda_device_with_the_optix_headers_compiles_as_its_compile_session_does",
        |options| {
            options.optix_include_dir(&dir);
        },
    ) else {
        return;
    };
    let compile_session = device
        .create_slang_session(std::iter::empty::<&Path>())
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
    let geometry = [TriangleGeometry::new(&vertices, 3).with_flags(GeometryFlags::OPAQUE)];
    let (triangle, _sizes, _scratch) = submit_build(
        &device,
        &queue,
        BuildInputs::Triangles(&geometry),
        AccelerationStructureKind::BottomLevel,
        BuildFlags::empty(),
    );
    let instances = device
        .create_instance_buffer(&[
            Instance::new(&triangle, IDENTITY).with_id(3),
            Instance::new(&triangle, translation(4.0)).with_id(5),
        ])
        .expect("slang-rhi creates the instance buffer after the wait");
    let top = top_level(&device, &queue, &instances, BuildFlags::empty());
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
fn a_dispatch_of_2_to_the_26_rays_runs_on_optix() {
    let Some((device, messages)) =
        optix_device("gpu::cuda::optix::a_dispatch_of_2_to_the_26_rays_runs_on_optix")
    else {
        return;
    };
    let (pipeline, table) = pipeline_and_table(&device);
    let side = 1_u32 << 13;
    let results = float_buffer(&device, &vec![0.0; 1 << 13]);
    let queue = device.queue().expect("the device has a queue");
    let encoder = queue.encoder().expect("slang-rhi creates an encoder");
    run_rays(
        &queue,
        encoder,
        (&pipeline, &table, 1),
        [side, side, 1],
        |root| set_buffer(root, "results", &results),
    );
    let rows = read(&device, &results);
    assert_eq!(rows, vec![8192.0; 1 << 13]);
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
    let triangle = triangle(&device, &queue, &vertices, BuildFlags::empty());
    let instances = device
        .create_instance_buffer(&[Instance::new(&triangle, IDENTITY)])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(&device, &queue, &instances, BuildFlags::empty());
    let pipeline = pipeline_entry(&device, "backend", BACKEND, "computeMain");
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    let refused = encoder
        .compute_pass(|pass| {
            let mut root = pass.bind_pipeline(&pipeline)?;
            let offset = root.offset_of("values")?.expect("values");
            Ok(root.set_acceleration_structure(offset, &top))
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
    let instances_of = |id| {
        let triangle = triangle(&device, &queue, &vertices, BuildFlags::empty());
        device
            .create_instance_buffer(&[Instance::new(&triangle, IDENTITY).with_id(id)])
            .expect("slang-rhi creates the instance buffer")
    };
    let first = instances_of(3);
    let top = top_level(&device, &queue, &first, BuildFlags::empty());
    let origins = shader_buffer(&device, &bytes(&[0.25, 0.25, -1.0]));
    let results = float_buffer(&device, &[7.0; 6]);
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    encoder
        .ray_tracing_pass(|pass| {
            let mut root = pass.bind_pipeline(&pipeline, &table)?;
            set_buffer(&mut root, "origins", &origins)?;
            set_buffer(&mut root, "results", &results)?;
            for (name, value) in [("mask", 0xFF_u32), ("flags", 0)] {
                let offset = root.offset_of(name)?.expect("the program has the uniform");
                root.set_data(offset, &value.to_le_bytes())?;
            }
            set_scene(&mut root, &top)?;
            drop(root);
            pass.dispatch_rays(0, [1, 1, 1])
        })
        .expect("the pass records");
    let commands = encoder.finish().expect("the encoder finishes");

    let second = instances_of(5);
    let inputs = BuildInputs::Instances {
        buffer: &second,
        count: 1,
    };
    let sizes = device
        .acceleration_structure_sizes(&inputs, BuildFlags::empty())
        .expect("slang-rhi reports the sizes");
    let scratch = scratch(&device, sizes.build_scratch_size());
    submit(&queue, |encoder| {
        encoder
            .build_acceleration_structure(&Build::new(&top, inputs, &scratch))
            .expect("the rebuild records");
    });
    drop((top, first, second));
    queue
        .submit([commands])
        .expect("the queue receives the pass");
    let hit = read(&device, &results);
    assert_eq!(hit[..2], [1.0, 5.0], "{hit:?}");
    assert_eq!(messages.errors(), []);
}
