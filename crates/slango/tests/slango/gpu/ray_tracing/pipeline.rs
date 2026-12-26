//! The tests of ray tracing pipelines and traces on the backend rhi, which
//! take their device through `ray_tracing_device` and skip, with one line,
//! on a device without the features that they need.
//!
//! The program traces one ray along +z from each origin with the miss
//! record of the parity of its index. Each ray writes four values: 1, the
//! identifier of the instance, and the barycentrics for a triangle, 2, the
//! identifier, the distance 2, and 57 from the attributes 5 and 7 for a box,
//! 10 for the first miss record, and 20 plus what the callable record that
//! the uniform `callable` selects adds, 5 or 10, for the second. The any-hit
//! entry point of the triangles ignores every hit of the instance 5, and the
//! closest-hit entry point of the hit group `recursive` traces one more ray
//! from its hit, which misses, and writes 30 plus the value of that ray and
//! the identifier.
//!
//! The tests of OptiX trace the same scene with the same program on a CUDA
//! device.

use slango::{
    Aabb, Blas, BlasGeometry, BlasOptions, Buffer, ColourFormat, Device, ErrorKind, HitGroup,
    Instance, Module, RayTracingPipeline, Sampler, SamplerOptions, Texture, Tlas, TlasOptions,
};

use super::{moved, refused, triangle};
use crate::common::{RayTracingFeature, load, ray_tracing_device, rhi_device_info};

const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    float4 value : read(caller) : write(caller, closesthit, miss);
};

struct BoxAttributes
{
    float2 corner;
};

struct CallableData
{
    float value;
};

StructuredBuffer<float4> origins;
RWStructuredBuffer<float4> results;
RaytracingAccelerationStructure scene;
uniform uint callable;

[shader("raygeneration")]
void rayGen()
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray;
    ray.Origin = origins[index].xyz;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    Payload payload;
    payload.value = float4(-1.0, -1.0, -1.0, -1.0);
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, index & 1, ray, payload);
    results[index] = payload.value;
}

[shader("raygeneration")]
void rayGenSecond()
{
    uint index = DispatchRaysIndex().x;
    results[index] = float4(77.0, float(index), 0.0, 0.0);
}

[shader("miss")]
void missPlain(inout Payload payload)
{
    payload.value = float4(10.0, 0.0, 0.0, 0.0);
}

[shader("miss")]
void missCallable(inout Payload payload)
{
    CallableData data;
    data.value = 20.0;
    CallShader(callable, data);
    payload.value = float4(data.value, 0.0, 0.0, 0.0);
}

[shader("callable")]
void addFive(inout CallableData data)
{
    data.value = data.value + 5.0;
}

[shader("callable")]
void addTen(inout CallableData data)
{
    data.value = data.value + 10.0;
}

[shader("closesthit")]
void triangleHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(1.0, float(InstanceID()), attributes.barycentrics.x, attributes.barycentrics.y);
}

[shader("anyhit")]
void skipFive(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    if (InstanceID() == 5)
    {
        IgnoreHit();
    }
}

[shader("intersection")]
void boxIntersect()
{
    BoxAttributes attributes;
    attributes.corner = float2(5.0, 7.0);
    ReportHit(2.0, 0, attributes);
}

[shader("closesthit")]
void boxHit(inout Payload payload, in BoxAttributes attributes)
{
    payload.value = float4(2.0, float(InstanceID()), RayTCurrent(), attributes.corner.x * 10.0 + attributes.corner.y);
}

[shader("closesthit")]
void recursiveHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    RayDesc ray;
    ray.Origin = WorldRayOrigin() + WorldRayDirection() * RayTCurrent();
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.001;
    ray.TMax = 100.0;
    Payload inner;
    inner.value = float4(-1.0, -1.0, -1.0, -1.0);
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, inner);
    payload.value = float4(30.0 + inner.value.x, float(InstanceID()), 0.0, 0.0);
}

[shader("raygeneration")]
void withUniform(uniform float scale)
{
    results[DispatchRaysIndex().x] = float4(scale, 0.0, 0.0, 0.0);
}
"#;

/// The features of every test of this module.
pub(crate) const NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructures,
    RayTracingFeature::Pipelines,
];

/// The origins of six rays: at the triangle of the instance 3, at the
/// triangle of the instance 5, whose hit the any-hit entry point ignores, at
/// the box, at the triangle of the hit group `recursive`, and two past
/// everything, of which the first takes the first miss record and the
/// second the second.
pub(crate) const RAYS: [[f32; 4]; 6] = [
    [0.25, 0.25, -1.0, 1.0],
    [2.25, 0.25, -1.0, 1.0],
    [4.5, 0.5, -1.0, 1.0],
    [6.25, 0.25, -1.0, 1.0],
    [10.0, 10.0, -1.0, 1.0],
    [20.0, 20.0, -1.0, 1.0],
];

pub(crate) const TRIANGLE_HIT: [f32; 4] = [1.0, 3.0, 0.25, 0.25];
const BOX_HIT: [f32; 4] = [2.0, 9.0, 2.0, 57.0];
const RECURSIVE_HIT: [f32; 4] = [40.0, 7.0, 0.0, 0.0];
pub(crate) const PLAIN_MISS: [f32; 4] = [10.0, 0.0, 0.0, 0.0];
pub(crate) const ADD_FIVE_MISS: [f32; 4] = [25.0, 0.0, 0.0, 0.0];
const ADD_TEN_MISS: [f32; 4] = [30.0, 0.0, 0.0, 0.0];

/// Asserts that each result is the expected value within the error of the
/// barycentrics that the graphics API computes.
pub(crate) fn assert_results(results: &[[f32; 4]], expected: &[[f32; 4]]) {
    assert_eq!(results.len(), expected.len(), "{results:?}");
    for (result, want) in results.iter().zip(expected) {
        assert!(
            result
                .iter()
                .zip(want)
                .all(|(value, want)| (value - want).abs() < 1e-4),
            "{results:?} against {expected:?}"
        );
    }
}

/// The device, the module of [`PROGRAM`], and the scene of a test.
pub(crate) struct Scene {
    pub(crate) device: Device,
    module: Module,
    _triangle: Blas,
    _boxes: Blas,
    pub(crate) tlas: Tlas,
}

impl Scene {
    /// Returns the scene of the test `test`, or `None` when the test skips.
    fn new(test: &str) -> Option<Self> {
        ray_tracing_device(test, NEEDS).map(Self::on)
    }

    /// Loads the module and builds the scene on `device`.
    ///
    /// The scene has four instances: the triangle, which is not opaque, as
    /// the instance 3 at the offset 0 of the hit groups and as the instance 5
    /// moved by 2 along x, the box as the instance 9 at the offset 1, and the
    /// triangle as the instance 7 moved by 6 along x at the offset 2.
    pub(crate) fn on(device: Device) -> Self {
        let module = load(&device, PROGRAM);
        let corners = triangle(0.0, 1.0);
        let triangle = Blas::new(
            &device,
            &[BlasGeometry::triangles(&corners).with_opaque(false)],
            &BlasOptions::default(),
        )
        .expect("the structure of the triangle builds");
        let boxes = [Aabb::new([4.0, 0.0, 1.0], [5.0, 1.0, 2.0])];
        let boxes = Blas::new(
            &device,
            &[BlasGeometry::aabbs(&boxes).with_opaque(false)],
            &BlasOptions::default(),
        )
        .expect("the structure of the box builds");
        let tlas = Tlas::new(
            &device,
            &[
                Instance::new(&triangle).with_id(3),
                Instance::new(&triangle)
                    .with_transform(moved(2.0, 0.0))
                    .with_id(5),
                Instance::new(&boxes).with_id(9).with_hit_group_offset(1),
                Instance::new(&triangle)
                    .with_transform(moved(6.0, 0.0))
                    .with_id(7)
                    .with_hit_group_offset(2),
            ],
            &TlasOptions::default(),
        )
        .expect("the top-level structure builds");
        Self {
            device,
            module,
            _triangle: triangle,
            _boxes: boxes,
            tlas,
        }
    }

    /// Creates the pipeline of both ray generation entry points, both miss
    /// entry points, both callable entry points, and the hit groups
    /// `triangles`, `boxes`, and `recursive`, in that order, with a recursion
    /// of 2.
    pub(crate) fn pipeline(&self) -> RayTracingPipeline {
        RayTracingPipeline::builder(&self.module)
            .ray_generation("rayGen")
            .ray_generation("rayGenSecond")
            .miss("missPlain")
            .miss("missCallable")
            .callable("addFive")
            .callable("addTen")
            .hit_group(
                HitGroup::new("triangles")
                    .with_closest_hit("triangleHit")
                    .with_any_hit("skipFive"),
            )
            .hit_group(
                HitGroup::new("boxes")
                    .with_intersection("boxIntersect")
                    .with_closest_hit("boxHit"),
            )
            .hit_group(HitGroup::new("recursive").with_closest_hit("recursiveHit"))
            .max_payload_size(16)
            .max_attribute_size(8)
            .max_recursion(2)
            .build()
            .expect("the pipeline is created")
    }
}

/// Traces [`RAYS`] with each callable record of [`Scene::pipeline`] and
/// asserts that every record runs at its position in the shader table.
pub(crate) fn assert_each_record_runs(scene: &Scene) {
    let pipeline = scene.pipeline();
    assert_eq!(pipeline.device(), &scene.device);
    let origins = Buffer::from_slice(&scene.device, &RAYS).expect("the origins");
    let results = Buffer::<[f32; 4]>::zeroed(&scene.device, RAYS.len()).expect("the results");
    let mut trace = pipeline.trace("rayGen");
    trace
        .tlas("scene", &scene.tlas)
        .bind("origins", &origins)
        .bind("results", &results)
        .set("callable", 0_u32);
    trace.dispatch([6, 1, 1]).expect("the rays are traced");
    assert_results(
        &results.read().expect("the results"),
        &[
            TRIANGLE_HIT,
            ADD_FIVE_MISS,
            BOX_HIT,
            RECURSIVE_HIT,
            PLAIN_MISS,
            ADD_FIVE_MISS,
        ],
    );
    trace.set("callable", 1_u32);
    trace
        .dispatch([6, 1, 1])
        .expect("the rays are traced again");
    assert_results(
        &results.read().expect("the results"),
        &[
            TRIANGLE_HIT,
            ADD_TEN_MISS,
            BOX_HIT,
            RECURSIVE_HIT,
            PLAIN_MISS,
            ADD_TEN_MISS,
        ],
    );
}

#[test]
fn a_trace_runs_each_record_at_its_position_in_the_shader_table() {
    let Some(scene) = Scene::new("a_trace_runs_each_record_at_its_position_in_the_shader_table")
    else {
        return;
    };
    assert_each_record_runs(&scene);
}

#[test]
fn a_trace_from_the_second_ray_generation_record_runs_its_entry_point() {
    let Some(scene) = Scene::new("a_trace_from_the_second_ray_generation_record") else {
        return;
    };
    let pipeline = scene.pipeline();
    let origins = Buffer::from_slice(&scene.device, &RAYS).expect("the origins");
    let results = Buffer::<[f32; 4]>::zeroed(&scene.device, 3).expect("the results");
    let mut trace = pipeline.trace("rayGenSecond");
    trace.bind("results", &results);
    assert_eq!(
        refused(trace.dispatch([3, 1, 1]), ErrorKind::InvalidArgument),
        "cannot trace rays with a ray tracing pipeline: the parameter `callable` of the ray tracing pipeline traced from `rayGenSecond` is not set"
    );
    trace
        .tlas("scene", &scene.tlas)
        .bind("origins", &origins)
        .set("callable", 0_u32)
        .dispatch([3, 1, 1])
        .expect("the rays are traced");
    drop(trace);
    drop(pipeline);
    assert_results(
        &results.read().expect("the results"),
        &[
            [77.0, 0.0, 0.0, 0.0],
            [77.0, 1.0, 0.0, 0.0],
            [77.0, 2.0, 0.0, 0.0],
        ],
    );
}

#[test]
fn a_trace_keeps_what_it_binds_until_the_read_after_every_handle_is_dropped() {
    let Some(scene) = Scene::new("a_trace_keeps_what_it_binds_until_the_read") else {
        return;
    };
    let pipeline = scene.pipeline();
    let origins = Buffer::from_slice(&scene.device, &RAYS[..1]).expect("the origins");
    let results = Buffer::<[f32; 4]>::zeroed(&scene.device, 1).expect("the results");
    pipeline
        .trace("rayGen")
        .tlas("scene", &scene.tlas)
        .bind("origins", &origins)
        .bind("results", &results)
        .set("callable", 0_u32)
        .dispatch([1, 1, 1])
        .expect("the ray is traced");
    let Scene {
        device,
        module,
        _triangle: triangle,
        _boxes: boxes,
        tlas,
    } = scene;
    drop((pipeline, origins, tlas, triangle, boxes, module, device));
    assert_results(&results.read().expect("the results"), &[TRIANGLE_HIT]);
}

#[test]
fn a_builder_refuses_bad_lists_and_entry_points_before_any_work_reaches_the_device() {
    let Some(scene) = Scene::new("a_builder_refuses_bad_lists_and_entry_points") else {
        return;
    };
    let builder = || {
        RayTracingPipeline::builder(&scene.module)
            .ray_generation("rayGen")
            .miss("missPlain")
            .max_payload_size(16)
            .max_attribute_size(8)
    };
    let cases = [
        (
            RayTracingPipeline::builder(&scene.module)
                .miss("missPlain")
                .max_payload_size(16)
                .max_attribute_size(8)
                .build(),
            "the builder has no ray generation entry point, so add one with `ray_generation`",
        ),
        (
            builder().miss("missPlain").build(),
            "`miss` names `missPlain` twice",
        ),
        (
            RayTracingPipeline::builder(&scene.module)
                .ray_generation("rayGen")
                .max_attribute_size(8)
                .build(),
            "the builder states no payload size, so call `max_payload_size`",
        ),
        (
            builder().max_attribute_size(36).build(),
            "`max_attribute_size` is 36, which is not a multiple of 4 from 4 to 32",
        ),
        (
            builder()
                .hit_group(HitGroup::new("missPlain").with_closest_hit("triangleHit"))
                .build(),
            "the hit group `missPlain` has the name of an entry point of the pipeline, so give it another name",
        ),
    ];
    let missing = [
        (
            builder().ray_generation("missing").build(),
            "the module has no ray generation entry point named `missing`",
        ),
        (
            builder().callable("missCallable").build(),
            "the module has no callable entry point named `missCallable`",
        ),
        (
            builder()
                .hit_group(HitGroup::new("group").with_closest_hit("skipFive"))
                .build(),
            "the module has no closest-hit entry point named `skipFive`",
        ),
    ];
    let cases = cases
        .into_iter()
        .map(|(result, problem)| (result, ErrorKind::InvalidArgument, problem))
        .chain(
            missing
                .into_iter()
                .map(|(result, problem)| (result, ErrorKind::NotFound, problem)),
        );
    for (result, kind, problem) in cases {
        assert_eq!(
            refused(result, kind),
            format!("cannot create a ray tracing pipeline: {problem}")
        );
    }
    assert_eq!(
        refused(
            builder().ray_generation("withUniform").build(),
            ErrorKind::UnsupportedParameter
        ),
        "cannot create a ray tracing pipeline: the parameter `scale` of the ray generation entry point `withUniform` is a `uniform` parameter of its own, which a ray tracing pipeline of slango does not support, so declare it as a global parameter and set it on the trace"
    );
}

#[test]
fn a_builder_refuses_entry_points_that_slang_rhi_cannot_address() {
    let Some(scene) = Scene::new("a_builder_refuses_entry_points_that_slang_rhi_cannot_address")
    else {
        return;
    };
    let in_structure = load(
        &scene.device,
        r#"
struct Holder { RWStructuredBuffer<float> values; };
uniform Holder holder;

[shader("raygeneration")]
void inStructure() { holder.values[DispatchRaysIndex().x] = 1.0; }
"#,
    );
    assert_eq!(
        refused(
            RayTracingPipeline::builder(&in_structure)
                .ray_generation("inStructure")
                .max_payload_size(4)
                .max_attribute_size(8)
                .build(),
            ErrorKind::UnsupportedParameter
        ),
        "cannot create a ray tracing pipeline: the parameter `holder.values` of the entry point `inStructure` is a resource inside a structure that is not the element of a constant buffer or a parameter block, which slango with the feature `rhi` does not support"
    );
    let overloaded = load(
        &scene.device,
        r#"
[raypayload]
struct Payload { float value : read(caller) : write(closesthit, miss); };
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() { results[DispatchRaysIndex().x] = 0.0; }

[shader("miss")]
void shade(inout Payload payload) { payload.value = 10.0; }

[shader("closesthit")]
void shade(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = 1.0;
}
"#,
    );
    assert_eq!(
        refused(
            RayTracingPipeline::builder(&overloaded)
                .ray_generation("rayGen")
                .miss("shade")
                .hit_group(HitGroup::new("triangles").with_closest_hit("shade"))
                .max_payload_size(4)
                .max_attribute_size(8)
                .build(),
            ErrorKind::InvalidArgument
        ),
        "cannot create a ray tracing pipeline: the pipeline names `shade` as a miss entry point and as a closest-hit entry point, and a pipeline takes each name once, because Direct3D 12 and slang-rhi find an entry point by its name alone"
    );
}

#[test]
fn a_trace_refuses_bad_arguments_and_sizes_before_any_work_reaches_the_device() {
    let Some(scene) = Scene::new("a_trace_refuses_bad_arguments_and_sizes") else {
        return;
    };
    let pipeline = scene.pipeline();
    let origins = Buffer::from_slice(&scene.device, &RAYS).expect("the origins");
    let results = Buffer::<[f32; 4]>::zeroed(&scene.device, RAYS.len()).expect("the results");
    let prefix = "cannot trace rays with a ray tracing pipeline";
    assert_eq!(
        refused(
            pipeline.trace("missPlain").dispatch([1, 1, 1]),
            ErrorKind::NotFound
        ),
        format!("{prefix}: the pipeline has no ray generation entry point named `missPlain`")
    );
    assert_eq!(
        refused(
            pipeline
                .trace("rayGen")
                .bind("origins", &origins)
                .bind("results", &results)
                .set("callable", 0_u32)
                .dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument
        ),
        format!(
            "{prefix}: no acceleration structure is bound to the parameter `scene` of the ray tracing pipeline traced from `rayGen`"
        )
    );
    let other = Scene::new("a_trace_refuses_bad_arguments_and_sizes")
        .expect("a second device of the same adapter");
    let mut trace = pipeline.trace("rayGen");
    trace
        .tlas("scene", &other.tlas)
        .bind("origins", &origins)
        .bind("results", &results)
        .set("callable", 0_u32);
    assert_eq!(
        refused(trace.dispatch([1, 1, 1]), ErrorKind::InvalidArgument),
        format!(
            "{prefix}: the acceleration structure bound to the parameter `scene` of the ray tracing pipeline traced from `rayGen` belongs to another device"
        )
    );
    trace.tlas("scene", &scene.tlas);
    assert_eq!(
        refused(
            trace.dispatch([1 << 13, 1 << 13, 2]),
            ErrorKind::InvalidArgument
        ),
        format!(
            "{prefix}: the trace of the ray tracing pipeline traced from `rayGen` dispatches 8192 by 8192 by 2 rays, more than the 67108864 rays of one dispatch"
        )
    );
    let info = rhi_device_info();
    let groups = info
        .max_compute_dispatch_thread_groups()
        .expect("the device reports its thread groups");
    let sizes = info
        .max_compute_thread_group_size()
        .expect("the device reports its thread group size");
    for (axis, name) in ["x", "y", "z"].into_iter().enumerate() {
        let limit = u64::from(groups[axis]) * u64::from(sizes[axis]);
        let Ok(over) = u32::try_from(limit + 1) else {
            println!(
                "slango ray tracing test note: the limit {limit} along {name} exceeds a size of a dispatch, so no size along {name} is over it"
            );
            continue;
        };
        let mut size = [1, 1, 1];
        size[axis] = over;
        assert_eq!(
            refused(trace.dispatch(size), ErrorKind::InvalidArgument),
            format!(
                "{prefix}: the trace of the ray tracing pipeline traced from `rayGen` dispatches {over} rays along the {name} axis, and the device allows {limit}"
            )
        );
    }
}

/// A ray generation entry point that samples the pixel of `image` at the
/// centre of the pixel of each ray with `nearest`, and writes it.
pub(in crate::gpu) const SAMPLE: &str = r#"
Texture2D<float4> image;
SamplerState nearest;
RWStructuredBuffer<float4> output;

[shader("raygeneration")]
void sampleImage()
{
    uint index = DispatchRaysIndex().x;
    output[index] = image.SampleLevel(nearest, float2((float(index) + 0.5) / 2.0, 0.5), 0);
}
"#;

#[test]
fn a_trace_samples_a_texture_and_refuses_a_texture_or_sampler_of_another_device() {
    let test = "a_trace_samples_a_texture_and_refuses_a_texture_or_sampler";
    let Some(device) = ray_tracing_device(test, &[RayTracingFeature::Pipelines]) else {
        return;
    };
    let pipeline = RayTracingPipeline::builder(&load(&device, SAMPLE))
        .ray_generation("sampleImage")
        .max_payload_size(4)
        .max_attribute_size(8)
        .build()
        .expect("the pipeline is created");
    let image = Texture::from_pixels(
        &device,
        [2, 1],
        ColourFormat::Rgba8Unorm,
        &[[255, 0, 0, 255], [0, 0, 255, 255]],
    )
    .expect("the image");
    let nearest = Sampler::new(&device, &SamplerOptions::default()).expect("the sampler");
    let output = Buffer::<[f32; 4]>::zeroed(&device, 2).expect("the output");
    let mut trace = pipeline.trace("sampleImage");
    trace
        .texture("image", &image)
        .sampler("nearest", &nearest)
        .bind("output", &output);
    trace.dispatch([2, 1, 1]).expect("the rays are traced");
    assert_eq!(
        output.read().expect("the output"),
        [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]]
    );
    let other = ray_tracing_device(test, &[RayTracingFeature::Pipelines])
        .expect("a second device of the same adapter");
    let foreign_image =
        Texture::from_pixels(&other, [1, 1], ColourFormat::Rgba8Unorm, &[[0, 0, 0, 255]])
            .expect("the image of the other device");
    let foreign_sampler =
        Sampler::new(&other, &SamplerOptions::default()).expect("the sampler of the other device");
    let prefix = "cannot trace rays with a ray tracing pipeline";
    trace.texture("image", &foreign_image);
    assert_eq!(
        refused(trace.dispatch([2, 1, 1]), ErrorKind::InvalidArgument),
        format!(
            "{prefix}: the texture bound to the parameter `image` of the ray tracing pipeline traced from `sampleImage` belongs to another device"
        )
    );
    trace
        .texture("image", &image)
        .sampler("nearest", &foreign_sampler);
    assert_eq!(
        refused(trace.dispatch([2, 1, 1]), ErrorKind::InvalidArgument),
        format!(
            "{prefix}: the sampler bound to the parameter `nearest` of the ray tracing pipeline traced from `sampleImage` belongs to another device"
        )
    );
}
