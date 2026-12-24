//! The tests of ray tracing through OptiX on a device of the type
//! `DeviceType::Cuda`, which take their device through `optix_device` and
//! trace the scene of the tests of ray tracing pipelines with its program.

use slango::{
    Blas, BlasGeometry, BlasOptions, Buffer, ErrorKind, Instance, RayTracingPipeline, Tlas,
    TlasOptions,
};

use crate::common::optix_device;
use crate::gpu::ray_tracing::pipeline::{
    ADD_FIVE_MISS, NEEDS, PLAIN_MISS, RAYS, Scene, TRIANGLE_HIT, assert_each_record_runs,
    assert_results,
};
use crate::gpu::ray_tracing::{check_updates_of_compacted_structures, triangle};

/// Returns the scene of the test `test` on a CUDA device with OptiX, or
/// `None` when the test skips.
fn optix_scene(test: &str) -> Option<Scene> {
    optix_device(test, NEEDS).map(Scene::on)
}

/// Dispatches each of `sizes` in turn through `pipeline` against `tlas`, with
/// the origins of the first two of [`RAYS`], and returns what each ray wrote
/// to results that start as zeros.
fn trace(
    scene: &Scene,
    pipeline: &RayTracingPipeline,
    tlas: &Tlas,
    sizes: &[[u32; 3]],
) -> Vec<[f32; 4]> {
    let origins = Buffer::from_slice(&scene.device, &RAYS[..2]).expect("the origins");
    let results = Buffer::<[f32; 4]>::zeroed(&scene.device, 2).expect("the results");
    let mut trace = pipeline.trace("rayGen");
    trace
        .tlas("scene", tlas)
        .bind("origins", &origins)
        .bind("results", &results)
        .set("callable", 0_u32);
    for size in sizes {
        trace.dispatch(*size).expect("the rays are traced");
    }
    results.read().expect("the results")
}

#[test]
fn a_trace_on_optix_runs_each_record_at_its_position_in_the_shader_table() {
    let Some(scene) = optix_scene(
        "gpu::cuda::optix::a_trace_on_optix_runs_each_record_at_its_position_in_the_shader_table",
    ) else {
        return;
    };
    assert_each_record_runs(&scene);
}

#[test]
fn an_empty_trace_on_optix_runs_nothing_and_the_next_one_runs() {
    let Some(scene) =
        optix_scene("gpu::cuda::optix::an_empty_trace_on_optix_runs_nothing_and_the_next_one_runs")
    else {
        return;
    };
    let pipeline = scene.pipeline();
    let trace = |sizes: &[[u32; 3]]| trace(&scene, &pipeline, &scene.tlas, sizes);
    assert_eq!(trace(&[[0, 1, 1]]), [[0.0; 4]; 2]);
    assert_results(
        &trace(&[[0, 1, 1], [2, 1, 1]]),
        &[TRIANGLE_HIT, ADD_FIVE_MISS],
    );
}

#[test]
fn an_update_and_a_compaction_of_a_blas_on_optix_move_and_keep_its_hits() {
    let Some(scene) = optix_scene(
        "gpu::cuda::optix::an_update_and_a_compaction_of_a_blas_on_optix_move_and_keep_its_hits",
    ) else {
        return;
    };
    let pipeline = scene.pipeline();
    let build = |blas: &Blas, options: &TlasOptions| {
        scene
            .device
            .build_tlas(&[Instance::new(blas).with_id(3)], options)
            .expect("the top-level structure builds")
    };
    let hits = |tlas: &Tlas| trace(&scene, &pipeline, tlas, &[[2, 1, 1]]);
    let blas = scene
        .device
        .build_blas(
            &[BlasGeometry::triangles(&triangle(0.0, 1.0))],
            &BlasOptions::default()
                .with_allow_update(true)
                .with_allow_compaction(true),
        )
        .expect("the bottom-level structure builds");
    let tlas = build(&blas, &TlasOptions::default().with_allow_update(true));
    assert_results(&hits(&tlas), &[TRIANGLE_HIT, ADD_FIVE_MISS]);
    blas.update(&[BlasGeometry::triangles(&triangle(2.0, 1.0))])
        .expect("the bottom-level structure updates");
    let origins = Buffer::from_slice(&scene.device, &RAYS[..2]).expect("the origins");
    let results = Buffer::<[f32; 4]>::zeroed(&scene.device, 2).expect("the results");
    let error = pipeline
        .trace("rayGen")
        .tlas("scene", &tlas)
        .bind("origins", &origins)
        .bind("results", &results)
        .set("callable", 0_u32)
        .dispatch([2, 1, 1])
        .expect_err("the top-level structure is stale");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(error.to_string().contains("is stale"), "{error}");
    tlas.update(&[Instance::new(&blas).with_id(3)])
        .expect("the top-level structure updates");
    assert_results(&hits(&tlas), &[PLAIN_MISS, TRIANGLE_HIT]);
    let compact = blas.compact().expect("the bottom-level structure compacts");
    let error = tlas
        .update(&[Instance::new(&compact).with_id(3)])
        .expect_err("the compacted copy is another structure");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(
        error
            .to_string()
            .contains("the instance 0 names another bottom-level acceleration structure"),
        "{error}"
    );
    assert_results(&hits(&tlas), &[PLAIN_MISS, TRIANGLE_HIT]);
    tlas.update(&[Instance::new(&blas.clone()).with_id(3)])
        .expect("a clone is the same structure");
    let compacted = build(&compact, &TlasOptions::default());
    drop((tlas, blas));
    assert_results(&hits(&compacted), &[PLAIN_MISS, TRIANGLE_HIT]);
}

#[test]
fn updates_of_a_compacted_blas_and_tlas_on_optix_move_what_a_ray_hits() {
    let Some(scene) = optix_scene(
        "gpu::cuda::optix::updates_of_a_compacted_blas_and_tlas_on_optix_move_what_a_ray_hits",
    ) else {
        return;
    };
    let pipeline = scene.pipeline();
    check_updates_of_compacted_structures(&scene.device, |tlas, x| {
        let expected = if x < 1.0 {
            [TRIANGLE_HIT, ADD_FIVE_MISS]
        } else {
            [PLAIN_MISS, TRIANGLE_HIT]
        };
        assert_results(&trace(&scene, &pipeline, tlas, &[[2, 1, 1]]), &expected);
    });
}
