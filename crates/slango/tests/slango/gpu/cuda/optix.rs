//! The tests of ray tracing through OptiX on a device of the type
//! `DeviceType::Cuda`, which take their device through `optix_device` and
//! trace the scene of the tests of ray tracing pipelines with its program.

use slango::{
    Blas, BlasGeometry, BlasOptions, Buffer, ErrorKind, HitGroup, Instance,
    LinearSweptSpheresEndCaps, LinearSweptSpheresIndexing, LinkOptions, LinkSession,
    RayTracingPipeline, Tlas, TlasOptions,
};

use crate::common::{load, optix_device};
use crate::gpu::link::ray_tracing::{TRACER, scene as linked_scene};
use crate::gpu::link::{link, source};
use crate::gpu::ray_tracing::pipeline::{
    ADD_FIVE_MISS, NEEDS, PLAIN_MISS, RAYS, Scene, TRIANGLE_HIT, assert_each_record_runs,
    assert_results,
};
use crate::gpu::ray_tracing::{check_updates_of_compacted_structures, micromap, spheres, triangle};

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
fn an_entry_point_on_optix_with_a_resource_in_memory_is_refused_and_the_module_loads() {
    let Some(device) = optix_device(
        "gpu::cuda::optix::an_entry_point_on_optix_with_a_resource_in_memory_is_refused_and_the_module_loads",
        NEEDS,
    ) else {
        return;
    };
    let module = load(
        &device,
        r#"
struct Held { StructuredBuffer<float> values; };
StructuredBuffer<Held> held;
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() { results[0] = held[0].values[0]; }
"#,
    );
    let error = RayTracingPipeline::builder(&module)
        .ray_generation("rayGen")
        .max_payload_size(4)
        .max_attribute_size(8)
        .build()
        .expect_err("the entry point is refused");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    let text = error.to_string();
    let reason = "the parameter `held` of the ray generation entry point `rayGen` leads to memory that holds a structured buffer in the field `values` of the type `Held`";
    assert!(text.contains(reason), "{text}");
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
        Tlas::new(&scene.device, &[Instance::new(blas).with_id(3)], options)
            .expect("the top-level structure builds")
    };
    let hits = |tlas: &Tlas| trace(&scene, &pipeline, tlas, &[[2, 1, 1]]);
    let blas = Blas::new(
        &scene.device,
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

/// A module whose closest-hit entry point shades with a type that the module
/// of a user exports.
const SHADED: &str = r#"
import tracer;

public extern struct Chosen : IMaterial;

[raypayload]
struct Shade { float value : read(caller) : write(caller, closesthit, miss); };

[shader("closesthit")]
void hitLinked(inout Shade shade, in BuiltInTriangleIntersectionAttributes attributes)
{
    Chosen material = {};
    shade.value = material.shade(float(InstanceID()));
}
"#;

#[test]
fn a_closest_hit_shader_on_optix_shades_with_the_type_of_each_link() {
    let Some(device) = optix_device(
        "gpu::cuda::optix::a_closest_hit_shader_on_optix_shades_with_the_type_of_each_link",
        NEEDS,
    ) else {
        return;
    };
    let session = LinkSession::new(&device).expect("a link session");
    let tracer = source(&session, "tracer", TRACER);
    let shaded = source(&session, "shaded", SHADED);
    let (_blas, tlas) = linked_scene(&session);
    for (name, value, expected) in [
        ("scaled", "x * 10.0", [30.0, 40.0, -1.0]),
        ("shifted", "x + 0.5", [3.5, 4.5, -1.0]),
    ] {
        let text = format!(
            "import tracer;\nexport public struct Chosen : IMaterial {{ public float shade(float x) {{ return {value}; }} }}\n"
        );
        let user = source(&session, name, &text);
        let module = link(&session, &[&tracer, &shaded, &user], &LinkOptions::new());
        let pipeline = RayTracingPipeline::builder(&module)
            .ray_generation("castRays")
            .miss("missAll")
            .hit_group(HitGroup::new("first").with_closest_hit("hitLinked"))
            .hit_group(HitGroup::new("second").with_closest_hit("hitLinked"))
            .max_payload_size(4)
            .max_attribute_size(8)
            .build()
            .expect("the pipeline of a link");
        let results = Buffer::<f32>::zeroed(&device, 3).expect("the results");
        pipeline
            .trace("castRays")
            .tlas("scene", &tlas)
            .bind("results", &results)
            .dispatch([3, 1, 1])
            .expect("the rays are traced");
        assert_eq!(results.read().expect("the results"), expected, "{name}");
    }
}

#[test]
fn a_trace_on_optix_hits_spheres_and_needs_their_flag() {
    let Some(device) = optix_device(
        "gpu::cuda::optix::a_trace_on_optix_hits_spheres_and_needs_their_flag",
        spheres::SPHERE_NEEDS,
    ) else {
        return;
    };
    spheres::assert_spheres_are_hit(&device);
    spheres::assert_bad_spheres_are_refused(&device);
}

#[test]
fn a_trace_on_optix_hits_linear_swept_spheres_and_needs_their_flag() {
    let Some(device) = optix_device(
        "gpu::cuda::optix::a_trace_on_optix_hits_linear_swept_spheres_and_needs_their_flag",
        spheres::SEGMENT_NEEDS,
    ) else {
        return;
    };
    spheres::assert_segments_are_hit(&device);
    spheres::assert_bad_segments_are_refused(&device);
}

#[test]
fn optix_refuses_a_list_of_segments_and_segments_without_end_caps() {
    let Some(device) = optix_device(
        "gpu::cuda::optix::optix_refuses_a_list_of_segments_and_segments_without_end_caps",
        spheres::SEGMENT_NEEDS,
    ) else {
        return;
    };
    let segments = |indexing| {
        BlasGeometry::linear_swept_spheres(
            &[[0.0; 3], [1.0; 3], [2.0; 3]],
            &[1.0; 3],
            &[0, 1],
            indexing,
        )
    };
    for (geometry, problem) in [
        (
            segments(LinearSweptSpheresIndexing::List),
            "the indexing mode List",
        ),
        (
            segments(LinearSweptSpheresIndexing::Successive)
                .with_end_caps(LinearSweptSpheresEndCaps::None),
            "no end caps",
        ),
    ] {
        let error = Blas::new(&device, &[geometry], &BlasOptions::default())
            .expect_err("OptiX does not take the geometry");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.to_string().contains(problem), "{error}");
    }
}

#[test]
fn an_update_of_spheres_on_optix_moves_their_hits() {
    if let Some(device) = optix_device(
        "gpu::cuda::optix::an_update_of_spheres_on_optix_moves_their_hits",
        spheres::SPHERE_NEEDS,
    ) {
        spheres::assert_updated_spheres_are_hit(&device);
    }
}

#[test]
fn a_compaction_of_spheres_on_optix_keeps_their_hits() {
    if let Some(device) = optix_device(
        "gpu::cuda::optix::a_compaction_of_spheres_on_optix_keeps_their_hits",
        spheres::SPHERE_NEEDS,
    ) {
        spheres::assert_compacted_spheres_are_hit(&device);
    }
}

#[test]
fn an_update_of_linear_swept_spheres_on_optix_moves_their_hits() {
    if let Some(device) = optix_device(
        "gpu::cuda::optix::an_update_of_linear_swept_spheres_on_optix_moves_their_hits",
        spheres::SEGMENT_NEEDS,
    ) {
        spheres::assert_updated_segments_are_hit(&device);
    }
}

#[test]
fn a_compaction_of_linear_swept_spheres_on_optix_keeps_their_hits() {
    if let Some(device) = optix_device(
        "gpu::cuda::optix::a_compaction_of_linear_swept_spheres_on_optix_keeps_their_hits",
        spheres::SEGMENT_NEEDS,
    ) {
        spheres::assert_compacted_segments_are_hit(&device);
    }
}

#[test]
fn an_update_of_compacted_spheres_on_optix_leaves_the_hits_of_the_copy() {
    if let Some(device) = optix_device(
        "gpu::cuda::optix::an_update_of_compacted_spheres_on_optix_leaves_the_hits_of_the_copy",
        spheres::SPHERE_NEEDS,
    ) {
        spheres::assert_updated_spheres_leave_their_compacted_copy(&device);
    }
}

#[test]
fn an_update_of_compacted_linear_swept_spheres_on_optix_leaves_the_hits_of_the_copy() {
    if let Some(device) = optix_device(
        "gpu::cuda::optix::an_update_of_compacted_linear_swept_spheres_on_optix_leaves_the_hits_of_the_copy",
        spheres::SEGMENT_NEEDS,
    ) {
        spheres::assert_updated_segments_leave_their_compacted_copy(&device);
    }
}

#[test]
fn a_trace_on_optix_reads_each_state_of_a_micromap_and_needs_its_flag() {
    let Some(device) = optix_device(
        "gpu::cuda::optix::a_trace_on_optix_reads_each_state_of_a_micromap_and_needs_its_flag",
        micromap::PIPELINE_NEEDS,
    ) else {
        return;
    };
    micromap::assert_a_pipeline_reads_each_state(&device);
    micromap::assert_bad_micromaps_are_refused(&device, 12);
}
