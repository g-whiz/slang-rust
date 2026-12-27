//! The generated items for ray tracing pipelines and the generated kernels
//! of files with an acceleration structure, on the devices of the backend
//! `rhi`. The test binary of `slango-macros` runs on the backend `wgpu`,
//! which has none of these items.

use slango::{
    Aabb, Batch, Blas, BlasGeometry, BlasOptions, Buffer, ColourFormat, Device, Instance, Sampler,
    SamplerOptions, Texture, Tlas, TlasOptions,
};

use crate::assert_not_impl::assert_not_impl;
use crate::common::{RayTracingFeature, ray_tracing_device};

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps a private field of zero size"
)]
mod hit_groups {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/hit-groups.slang"
    );
}

mod queries {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/ray-tracing.slang"
    );
}

mod kernel_named_as_the_method {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/pipeline-with-kernel.slang"
    );
}

mod record_rays {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/record-rays.slang"
    );
}

use hit_groups::{
    AnyHit, Callable, ClosestHit, Intersection, Miss, RayGeneration, RayInput, RayOutput,
    RayTracingArgs, RayTracingPipelineOptions, ShaderHitGroup, ShaderRayTracingPipeline, Tint,
};

assert_not_impl!(ShaderRayTracingPipeline: Send);
assert_not_impl!(ShaderRayTracingPipeline: Sync);
assert_not_impl!(RayTracingArgs<'static>: Send);
assert_not_impl!(RayTracingArgs<'static>: Sync);

/// The type of the method of the pipeline of `record-rays.slang` that records
/// into a batch.
type RecordRays = fn(
    &record_rays::ShaderRayTracingPipeline,
    &mut Batch,
    record_rays::RayGeneration,
    &record_rays::RayTracingArgs<'_>,
    [u32; 3],
) -> slango::Result<()>;

const _: RecordRays = record_rays::ShaderRayTracingPipeline::record;

/// The type of the method that returns the kernel `record` of the same file.
type RecordKernel = fn(&record_rays::Shader) -> slango::Result<record_rays::Record>;

const _: RecordKernel = record_rays::Shader::record;

/// The features that a trace through a pipeline needs.
const PIPELINE_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructures,
    RayTracingFeature::Pipelines,
];

/// The pipeline of `hit-groups.slang`, whose hit groups are in the order of
/// the offsets that [`scene`] gives its instances.
const OPTIONS: RayTracingPipelineOptions<'static> =
    RayTracingPipelineOptions::new(&[RayGeneration::CastRays])
        .with_miss(&[Miss::MissDark, Miss::MissSky])
        .with_callable(&[Callable::Brighten])
        .with_hit_groups(&[
            ShaderHitGroup::new("triangles")
                .with_closest_hit(ClosestHit::TriangleHit)
                .with_any_hit(AnyHit::IgnoreInstance),
            ShaderHitGroup::new("boxes")
                .with_closest_hit(ClosestHit::BoxHit)
                .with_intersection(Intersection::BoxIntersect),
        ])
        .with_max_payload_size(16)
        .with_max_attribute_size(8);

/// What each ray of [`rays`] writes: the triangle, the miss behind the
/// triangle that the any-hit entry point ignores, the box, and both misses.
const EXPECTED: [([f32; 3], u32); 5] = [
    ([105.0, 202.0, 304.0], 103),
    ([121.0, 200.0, 300.0], 0),
    ([105.0, 201.0, 300.5], 9),
    ([121.0, 200.0, 300.0], 7),
    ([103.0, 200.4, 300.0], 1),
];

/// Returns the rays along z, each with the index of its miss entry point and
/// the tag that it adds to the identifier of the instance that it hits.
fn rays() -> [RayInput; 5] {
    [
        (0.25, 0, 100),
        (2.25, 0, 0),
        (4.5, 0, 0),
        (10.0, 0, 7),
        (10.0, 1, 0),
    ]
    .map(|(x, miss, tag)| RayInput::new([x, 0.25, -1.0], miss, [0.0, 0.0, 1.0], tag))
}

/// Builds the scene of `hit-groups.slang`: a triangle, a triangle of the
/// identifier 4 beside it, and a box, each in front of one ray of [`rays`].
fn scene(device: &Device) -> slango::Result<Tlas> {
    let triangle = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    let triangle = Blas::new(
        device,
        &[BlasGeometry::triangles(&triangle).with_opaque(false)],
        &BlasOptions::default(),
    )?;
    let unit = [Aabb::new([0.0, 0.0, 1.0], [1.0, 1.0, 2.0])];
    let unit = Blas::new(
        device,
        &[BlasGeometry::aabbs(&unit)],
        &BlasOptions::default(),
    )?;
    let at = |x| {
        [
            [1.0, 0.0, 0.0, x],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ]
    };
    Tlas::new(
        device,
        &[
            Instance::new(&triangle).with_id(3),
            Instance::new(&triangle).with_id(4).with_transform(at(2.0)),
            Instance::new(&unit)
                .with_id(9)
                .with_transform(at(4.0))
                .with_hit_group_offset(1),
        ],
        &TlasOptions::default(),
    )
}

/// Traces [`rays`] on `device` through `pipeline`, which has the settings of
/// [`OPTIONS`], with the generated items and through the runtime API with the
/// same arguments, and checks that both write
/// [`EXPECTED`] and that they write the same bits, as the typed trace does
/// when a batch runs it.
fn assert_a_typed_trace_equals_the_runtime_api(
    device: &Device,
    shader: &hit_groups::Shader,
    pipeline: &ShaderRayTracingPipeline,
) -> slango::Result<()> {
    let scene = scene(device)?;
    let rays = Buffer::from_slice(device, &rays())?;
    let tints = [
        Tint::new([9.0, 9.0, 9.0], 9.0),
        Tint::new([1.0, 2.0, 4.0], 2.0),
    ];
    let tints = Buffer::from_slice(device, &tints)?;
    let sky = [[0, 0, 0, 255], [255, 51, 0, 255], [0; 4], [0; 4]];
    let sky = Texture::from_pixels(device, [2, 2], ColourFormat::Rgba8Unorm, &sky)?;
    let sampler = Sampler::new(device, &SamplerOptions::default())?;
    let typed = Buffer::<RayOutput>::zeroed(device, EXPECTED.len())?;
    let args = RayTracingArgs {
        rays: &rays,
        outputs: &typed,
        scene: &scene,
        sky: &sky,
        sky_sampler: &sampler,
        settings_gain: 2.0,
        settings_offset: [100.0, 200.0, 300.0],
        settings_ignored_id: 4,
        tints: &tints,
    };
    pipeline.trace(RayGeneration::CastRays, &args, [5, 1, 1])?;
    let typed = typed.read()?;
    for (output, (value, id)) in typed.iter().zip(EXPECTED) {
        let near = output
            .value
            .iter()
            .zip(value)
            .all(|(actual, expected)| (actual - expected).abs() < 0.01);
        assert!(
            near && output.id == id,
            "a ray wrote {output:?}, expected {value:?} and {id}"
        );
    }

    let recorded = Buffer::<RayOutput>::zeroed(device, EXPECTED.len())?;
    let args = RayTracingArgs {
        outputs: &recorded,
        ..args
    };
    let mut batch = device.batch()?;
    pipeline.record(&mut batch, RayGeneration::CastRays, &args, [5, 1, 1])?;
    batch.submit()?;
    assert_eq!(typed, recorded.read()?);

    let runtime = Buffer::<RayOutput>::zeroed(device, EXPECTED.len())?;
    slango::RayTracingPipeline::builder(shader.module())
        .ray_generation("castRays")
        .miss("missDark")
        .miss("missSky")
        .callable("brighten")
        .hit_group(
            slango::HitGroup::new("triangles")
                .with_closest_hit("triangleHit")
                .with_any_hit("ignoreInstance"),
        )
        .hit_group(
            slango::HitGroup::new("boxes")
                .with_closest_hit("boxHit")
                .with_intersection("boxIntersect"),
        )
        .max_payload_size(16)
        .max_attribute_size(8)
        .build()?
        .trace("castRays")
        .bind("rays", &rays)
        .bind("outputs", &runtime)
        .tlas("scene", &scene)
        .texture("sky", &sky)
        .sampler("skySampler", &sampler)
        .set("Settings.gain", 2.0_f32)
        .set("Settings.offset", [100.0_f32, 200.0, 300.0])
        .set("Settings.ignoredId", 4_u32)
        .bind("tints", &tints)
        .dispatch([5, 1, 1])?;
    assert_eq!(typed, runtime.read()?);
    Ok(())
}

#[test]
fn a_typed_trace_gives_the_values_of_the_same_trace_through_the_runtime_api() -> slango::Result<()>
{
    let Some(device) = ray_tracing_device(
        "gpu::generated::ray_tracing::a_typed_trace_gives_the_values_of_the_same_trace_through_the_runtime_api",
        PIPELINE_NEEDS,
    ) else {
        return Ok(());
    };
    let shader = hit_groups::Shader::load(&device)?;
    assert_a_typed_trace_equals_the_runtime_api(
        &device,
        &shader,
        &shader.ray_tracing_pipeline(&OPTIONS)?,
    )
}

#[test]
fn a_pipeline_has_what_a_closure_adds_to_the_builder_of_its_options() -> slango::Result<()> {
    let Some(device) = ray_tracing_device(
        "gpu::generated::ray_tracing::a_pipeline_has_what_a_closure_adds_to_the_builder_of_its_options",
        PIPELINE_NEEDS,
    ) else {
        return Ok(());
    };
    let shader = hit_groups::Shader::load(&device)?;
    let (triangles, _) = OPTIONS
        .hit_groups
        .split_at_checked(1)
        .expect("the options have the hit group of the triangles");
    let pipeline =
        shader.ray_tracing_pipeline_with(&OPTIONS.with_hit_groups(triangles), |builder| {
            builder.hit_group(
                slango::HitGroup::new("boxes")
                    .with_closest_hit("boxHit")
                    .with_intersection("boxIntersect"),
            )
        })?;
    assert_a_typed_trace_equals_the_runtime_api(&device, &shader, &pipeline)?;
    let error = shader
        .ray_tracing_pipeline_with(&OPTIONS, |builder| {
            builder.built_in_intersection("boxes", slango::BuiltInIntersection::Spheres)
        })
        .expect_err("the hit group has an intersection entry point");
    assert_eq!(error.kind(), slango::ErrorKind::InvalidArgument);
    Ok(())
}

#[test]
fn the_kernels_of_a_file_with_an_acceleration_structure_run_through_their_methods()
-> slango::Result<()> {
    let Some(device) = ray_tracing_device(
        "gpu::generated::ray_tracing::the_kernels_of_a_file_with_an_acceleration_structure_run_through_their_methods",
        &[
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::RayQueries,
        ],
    ) else {
        return Ok(());
    };
    let shader = queries::Shader::load(&device)?;
    let slope = [[-8.0, -8.0, -7.0], [8.0, -8.0, 9.0], [0.0, 16.0, 1.0]];
    let slope = Blas::new(
        &device,
        &[BlasGeometry::triangles(&slope)],
        &BlasOptions::default(),
    )?;
    let scene = Tlas::new(&device, &[Instance::new(&slope)], &TlasOptions::default())?;
    let results = Buffer::<f32>::zeroed(&device, 4)?;
    let trace = queries::TraceQueriesArgs {
        scene: &scene,
        results: &results,
        scale: 2.0,
    };
    shader.trace_queries()?.dispatch(&trace, [4, 1, 1])?;
    let scale = queries::ScaleResultsArgs {
        results: &results,
        scale: 10.0,
    };
    shader.scale_results()?.dispatch(&scale, [4, 1, 1])?;
    let results = results.read()?;
    let near = results
        .iter()
        .zip([40.0, 60.0, 80.0, 100.0])
        .all(|(actual, expected)| (actual - expected).abs() < 0.01);
    assert!(near, "{results:?}");
    Ok(())
}

#[cfg(feature = "optix")]
#[test]
fn a_typed_trace_runs_on_optix_beside_a_kernel_that_the_device_rejects() -> slango::Result<()> {
    let Some(device) = crate::common::optix_device(
        "gpu::generated::ray_tracing::a_typed_trace_runs_on_optix_beside_a_kernel_that_the_device_rejects",
        PIPELINE_NEEDS,
    ) else {
        return Ok(());
    };
    let shader = hit_groups::Shader::load(&device)?;
    let error = shader
        .tag_outputs()
        .expect_err("a CUDA device runs no kernel that declares an acceleration structure");
    assert_eq!(error.kind(), slango::ErrorKind::Unsupported);
    assert_a_typed_trace_equals_the_runtime_api(
        &device,
        &shader,
        &shader.ray_tracing_pipeline(&OPTIONS)?,
    )
}

#[cfg(feature = "optix")]
#[test]
fn a_buffer_of_a_structure_that_cuda_lays_out_differently_does_not_bind() -> slango::Result<()> {
    use super::layouts::{CombineArgs, Gap, Grid, Nested, Shader, Tail, Wide};

    let Some(device) = crate::common::optix_device(
        "gpu::generated::ray_tracing::a_buffer_of_a_structure_that_cuda_lays_out_differently_does_not_bind",
        &[],
    ) else {
        return Ok(());
    };
    let shader = Shader::load(&device)?;
    let args = CombineArgs {
        tails: &Buffer::<Tail>::zeroed(&device, 4)?,
        gaps: &Buffer::<Gap>::zeroed(&device, 4)?,
        grids: &Buffer::<Grid>::zeroed(&device, 4)?,
        nested: &Buffer::<Nested>::zeroed(&device, 4)?,
        wides: &Buffer::<Wide>::zeroed(&device, 4)?,
    };
    let error = shader
        .combine()?
        .dispatch(&args, [4, 1, 1])
        .expect_err("the vector of `Gap` starts at another offset on a CUDA device");
    assert_eq!(error.kind(), slango::ErrorKind::InvalidArgument);
    assert!(
        error.to_string().contains("the parameter `gaps`"),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_kernel_named_ray_tracing_pipeline_with_compiles_beside_the_pipeline_of_its_file() {
    use kernel_named_as_the_method as generated;

    let _: fn(&generated::Shader) -> slango::Result<generated::RayTracingPipelineWith> =
        generated::Shader::ray_tracing_pipeline_with;
    let _: fn(
        &generated::Shader,
        &generated::RayTracingPipelineOptions<'_>,
    ) -> slango::Result<generated::ShaderRayTracingPipeline> =
        generated::Shader::ray_tracing_pipeline;
    assert_eq!(
        generated::RayTracingPipelineWith::THREAD_GROUP_SIZE,
        [4, 2, 1]
    );
}
