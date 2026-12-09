//! The tests of ray tracing through OptiX on a device of the type
//! `DeviceType::Cuda`, which take their device through `optix_device`.
//!
//! The program traces one ray along +z from each origin, with the miss
//! record of the parity of its index. A triangle hit writes 1, the
//! identifier of the instance, and the barycentrics, a box hit writes 2, the
//! identifier, the distance 2, and 57 from the integer attributes 5 and 7
//! that its intersection entry point reports with `ReportHitOptix`, and a
//! miss writes 10 for an even index and 20 for an odd one.

use slango::{
    Aabb, Blas, BlasGeometry, BlasOptions, Buffer, Device, Instance, Module, RayTracingPipeline,
    Tlas, TlasOptions,
};

use crate::common::{RayTracingFeature, load, optix_device};

const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    float4 value : read(caller) : write(caller, closesthit, miss);
};

struct BoxAttributes
{
    uint first;
    uint second;
};

StructuredBuffer<float4> origins;
RWStructuredBuffer<float4> results;
RaytracingAccelerationStructure scene;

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

[shader("miss")]
void missEven(inout Payload payload)
{
    payload.value = float4(10.0, 0.0, 0.0, 0.0);
}

[shader("miss")]
void missOdd(inout Payload payload)
{
    payload.value = float4(20.0, 0.0, 0.0, 0.0);
}

[shader("closesthit")]
void triangleHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(1.0, float(InstanceID()), attributes.barycentrics.x, attributes.barycentrics.y);
}

[shader("intersection")]
void boxIntersect()
{
    ReportHitOptix(2.0, 0, 5u, 7u);
}

[shader("closesthit")]
void boxHit(inout Payload payload, in BoxAttributes attributes)
{
    payload.value = float4(2.0, float(InstanceID()), RayTCurrent(), float(attributes.first * 10 + attributes.second));
}
"#;

const NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructures,
    RayTracingFeature::Pipelines,
];

/// The origins of five rays: at the triangle of the instance 3, at the
/// triangle of the instance 5, at the box of the instance 9, and two past
/// everything, of which the first takes the odd miss record and the second
/// the even one.
const RAYS: [[f32; 4]; 5] = [
    [0.25, 0.25, -1.0, 1.0],
    [2.25, 0.25, -1.0, 1.0],
    [4.5, 0.5, -1.0, 1.0],
    [10.0, 10.0, -1.0, 1.0],
    [20.0, 20.0, -1.0, 1.0],
];

const MISS_ODD: [f32; 4] = [20.0, 0.0, 0.0, 0.0];
const MISS_EVEN: [f32; 4] = [10.0, 0.0, 0.0, 0.0];

/// The triangle at the depth 1 over the lower left half of the square from
/// (`x`, 0) to (`x` + 1, 1).
fn triangle(x: f32) -> [[f32; 3]; 3] {
    [[x, 0.0, 1.0], [x + 1.0, 0.0, 1.0], [x, 1.0, 1.0]]
}

/// The transform that moves by `x` along the x axis.
fn moved(x: f32) -> [[f32; 4]; 3] {
    [
        [1.0, 0.0, 0.0, x],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ]
}

/// Asserts that each result is the expected value within the error of the
/// barycentrics that OptiX computes.
fn assert_results(results: &[[f32; 4]], expected: &[[f32; 4]]) {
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

/// The device and the module of [`PROGRAM`] of a test.
struct Optix {
    device: Device,
    module: Module,
}

impl Optix {
    /// Returns the device and the module of the test `test`, or `None` when
    /// the test skips.
    fn new(test: &str) -> Option<Self> {
        let device = optix_device(test, NEEDS)?;
        let module = load(&device, PROGRAM);
        Some(Self { device, module })
    }

    /// Creates the pipeline of the ray generation entry point, both miss
    /// entry points, and the hit groups `triangles` and `boxes`, in that
    /// order.
    fn pipeline(&self) -> RayTracingPipeline {
        self.module
            .ray_tracing_pipeline()
            .ray_generation("rayGen")
            .miss("missEven")
            .miss("missOdd")
            .hit_group(slango::HitGroup::new("triangles").with_closest_hit("triangleHit"))
            .hit_group(
                slango::HitGroup::new("boxes")
                    .with_intersection("boxIntersect")
                    .with_closest_hit("boxHit"),
            )
            .max_payload_size(16)
            .max_attribute_size(8)
            .build()
            .expect("the pipeline is created")
    }

    /// Builds the structure of the triangle at `x` with `options`.
    fn triangle(&self, x: f32, options: &BlasOptions) -> Blas {
        self.device
            .build_blas(&[BlasGeometry::triangles(&triangle(x))], options)
            .expect("the structure of the triangle builds")
    }

    /// Traces [`RAYS`] through `pipeline` against `tlas` and returns what
    /// each ray wrote.
    fn trace(&self, pipeline: &RayTracingPipeline, tlas: &Tlas) -> Vec<[f32; 4]> {
        let origins = Buffer::from_slice(&self.device, &RAYS).expect("the origins");
        let results = Buffer::<[f32; 4]>::zeroed(&self.device, RAYS.len()).expect("the results");
        pipeline
            .trace("rayGen")
            .tlas("scene", tlas)
            .bind("origins", &origins)
            .bind("results", &results)
            .dispatch([5, 1, 1])
            .expect("the rays are traced");
        results.read().expect("the results")
    }
}

#[test]
fn a_ray_tracing_pipeline_on_optix_hits_triangles_and_boxes_and_misses() {
    let Some(optix) = Optix::new(
        "gpu::cuda::optix::a_ray_tracing_pipeline_on_optix_hits_triangles_and_boxes_and_misses",
    ) else {
        return;
    };
    let triangle = optix.triangle(0.0, &BlasOptions::default());
    let boxes = [Aabb::new([4.0, 0.0, 1.0], [5.0, 1.0, 2.0])];
    let boxes = optix
        .device
        .build_blas(
            &[BlasGeometry::aabbs(&boxes).with_opaque(false)],
            &BlasOptions::default(),
        )
        .expect("the structure of the box builds");
    let tlas = optix
        .device
        .build_tlas(
            &[
                Instance::new(&triangle).with_id(3),
                Instance::new(&triangle)
                    .with_transform(moved(2.0))
                    .with_id(5),
                Instance::new(&boxes).with_id(9).with_hit_group_offset(1),
            ],
            &TlasOptions::default(),
        )
        .expect("the top-level structure builds");
    assert_results(
        &optix.trace(&optix.pipeline(), &tlas),
        &[
            [1.0, 3.0, 0.25, 0.25],
            [1.0, 5.0, 0.25, 0.25],
            [2.0, 9.0, 2.0, 57.0],
            MISS_ODD,
            MISS_EVEN,
        ],
    );
}

#[test]
fn an_update_and_a_compaction_of_a_blas_on_optix_move_and_keep_its_hits() {
    let Some(optix) = Optix::new(
        "gpu::cuda::optix::an_update_and_a_compaction_of_a_blas_on_optix_move_and_keep_its_hits",
    ) else {
        return;
    };
    let pipeline = optix.pipeline();
    let options = BlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let blas = optix.triangle(0.0, &options);
    let updatable = TlasOptions::default().with_allow_update(true);
    let tlas = optix
        .device
        .build_tlas(&[Instance::new(&blas).with_id(3)], &updatable)
        .expect("the top-level structure builds");
    let first = [
        [1.0, 3.0, 0.25, 0.25],
        MISS_ODD,
        MISS_EVEN,
        MISS_ODD,
        MISS_EVEN,
    ];
    assert_results(&optix.trace(&pipeline, &tlas), &first);
    blas.update(&[BlasGeometry::triangles(&triangle(2.0))])
        .expect("the bottom-level structure updates");
    tlas.update(&[Instance::new(&blas).with_id(3)])
        .expect("the top-level structure updates");
    let moved_hit = [
        MISS_EVEN,
        [1.0, 3.0, 0.25, 0.25],
        MISS_EVEN,
        MISS_ODD,
        MISS_EVEN,
    ];
    assert_results(&optix.trace(&pipeline, &tlas), &moved_hit);
    let compact = blas.compact().expect("the bottom-level structure compacts");
    let compacted = optix
        .device
        .build_tlas(
            &[Instance::new(&compact).with_id(3)],
            &TlasOptions::default(),
        )
        .expect("the top-level structure of the compacted copy builds");
    drop((tlas, blas));
    assert_results(&optix.trace(&pipeline, &compacted), &moved_hit);
}
