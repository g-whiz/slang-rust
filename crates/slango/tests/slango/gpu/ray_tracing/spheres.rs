//! The tests that trace spheres and linear swept spheres through a ray tracing
//! pipeline, which the tests of OptiX share.
//!
//! Each ray along +z writes three vectors. The first holds the distance of its
//! hit, the index of the primitive, 1 when the intrinsic of the geometry
//! reports a hit on it, and 1 when the any-hit entry point ran, which happens
//! only for a geometry that is not opaque. The others hold the position and the radius of the
//! sphere, or of both vertices of the segment. A ray that misses writes the
//! distance -1 and zeros.

use slango::{
    Blas, BlasGeometry, BlasOptions, Buffer, BuildPreference, BuiltInIntersection, Device,
    ErrorKind, HitGroup, Instance, LinearSweptSpheresIndexing, RayTracingPipeline,
    RayTracingPipelineFlags, ResourceTable, Tlas, TlasOptions,
};

use super::{
    assert_data_refused, assert_gained_geometry_is_refused, refused, triangle,
    with_scene_behind_a_handle,
};
use crate::common::{RayTracingFeature, bindless_ray_tracing_device, load, ray_tracing_device};

pub(crate) const SPHERE_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructures,
    RayTracingFeature::Pipelines,
    RayTracingFeature::Spheres,
];

pub(crate) const SEGMENT_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructures,
    RayTracingFeature::Pipelines,
    RayTracingFeature::LinearSweptSpheres,
];

/// The entry points that both kinds of geometry share.
///
/// Their payload is padded to the 64 bytes that Slang passes to OptiX for a
/// payload of more than 32 bytes.
const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    float4 hit : read(caller) : write(caller, closesthit, miss);
    float4 first : read(caller) : write(caller, closesthit, miss);
    float4 second : read(caller) : write(caller, closesthit, miss);
    float candidate : read(caller) : write(caller, anyhit);
    float3 padding : read(caller) : write(caller);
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
    payload.hit = float4(0.0, 0.0, 0.0, 0.0);
    payload.first = float4(0.0, 0.0, 0.0, 0.0);
    payload.second = float4(0.0, 0.0, 0.0, 0.0);
    payload.candidate = 0.0;
    payload.padding = float3(0.0, 0.0, 0.0);
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    results[index * 3] = float4(payload.hit.xyz, payload.candidate);
    results[index * 3 + 1] = payload.first;
    results[index * 3 + 2] = payload.second;
}

[shader("miss")]
void miss(inout Payload payload)
{
    payload.hit = float4(-1.0, 0.0, 0.0, 0.0);
    payload.first = float4(0.0, 0.0, 0.0, 0.0);
    payload.second = float4(0.0, 0.0, 0.0, 0.0);
}

[shader("anyhit")]
void anyHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.candidate = 1.0;
}
"#;

const SPHERE_HIT: &str = r#"
[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.hit = float4(RayTCurrent(), float(PrimitiveIndex()), IsSphereHit() ? 1.0 : 0.0, 0.0);
    payload.first = GetSpherePositionAndRadius();
    payload.second = float4(0.0, 0.0, 0.0, 0.0);
}
"#;

const SEGMENT_HIT: &str = r#"
[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    float2x4 segment = GetLssPositionsAndRadii();
    payload.hit = float4(RayTCurrent(), float(PrimitiveIndex()), IsLssHit() ? 1.0 : 0.0, 0.0);
    payload.first = segment[0];
    payload.second = segment[1];
}
"#;

/// What one ray writes.
type Written = [[f32; 4]; 3];

const MISS: Written = [[-1.0, 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4]];

/// A device and the program that traces one kind of geometry on it.
struct Tracer<'d> {
    device: &'d Device,
    program: String,
    intersection: BuiltInIntersection,
    /// Whether the program reaches the structure through a handle of a
    /// resource table.
    in_table: bool,
}

impl Tracer<'_> {
    /// Returns the tracer with a program that reaches the structure through a
    /// handle of a resource table.
    fn through_a_table(self) -> Self {
        Self {
            program: with_scene_behind_a_handle(&self.program),
            in_table: true,
            ..self
        }
    }

    /// Creates the pipeline of the program, with the built-in intersection and
    /// its flag `flags`, or with neither when `flags` is empty.
    fn pipeline(&self, flags: RayTracingPipelineFlags) -> RayTracingPipeline {
        let module = load(self.device, &self.program);
        let mut builder = RayTracingPipeline::builder(&module)
            .ray_generation("rayGen")
            .miss("miss")
            .hit_group(
                HitGroup::new("group")
                    .with_closest_hit("hit")
                    .with_any_hit("anyHit"),
            )
            .flags(flags)
            .max_payload_size(64)
            .max_attribute_size(8);
        if !flags.is_empty() {
            builder = builder.built_in_intersection("group", self.intersection);
        }
        builder.build().expect("the pipeline is created")
    }

    fn tlas(&self, blas: &Blas) -> Tlas {
        Tlas::new(
            self.device,
            &[Instance::new(blas)],
            &TlasOptions::default().with_allow_update(true),
        )
        .expect("the top-level structure builds")
    }

    /// Traces one ray from each `x` of `origins` at `z` = 0 through `pipeline`
    /// against `tlas`.
    fn trace(
        &self,
        pipeline: &RayTracingPipeline,
        tlas: &Tlas,
        origins: &[f32],
    ) -> slango::Result<Vec<Written>> {
        let origins: Vec<[f32; 4]> = origins.iter().map(|&x| [x, 0.0, 0.0, 1.0]).collect();
        let count = u32::try_from(origins.len()).expect("a count of rays");
        let results = Buffer::<[f32; 4]>::zeroed(self.device, origins.len() * 3)?;
        let origins = Buffer::from_slice(self.device, &origins)?;
        let mut table = None;
        let mut trace = pipeline.trace("rayGen");
        if self.in_table {
            let table = table.insert(ResourceTable::new(self.device)?);
            let handle = table.add_tlas(tlas)?;
            trace.resources(table).handle("scene", handle);
        } else {
            trace.tlas("scene", tlas);
        }
        trace
            .bind("origins", &origins)
            .bind("results", &results)
            .dispatch([count, 1, 1])?;
        let results = results.read()?;
        Ok(results.as_chunks::<3>().0.to_vec())
    }

    /// Checks that a trace of `tlas` through a pipeline without flags is
    /// refused for the flag named `name`.
    fn assert_needs(&self, tlas: &Tlas, name: &str) {
        let pipeline = self.pipeline(RayTracingPipelineFlags::empty());
        let text = refused(
            self.trace(&pipeline, tlas, &[0.0]),
            ErrorKind::InvalidArgument,
        );
        let place = if self.in_table {
            "in a resource table of the trace"
        } else {
            "bound to the parameter `scene`"
        };
        let problem = format!(
            "{place} of the ray tracing pipeline traced from `rayGen` holds geometry that needs {name} of"
        );
        assert!(text.contains(&problem), "{text}");
    }
}

/// Returns what the rays of `hits` write when the any-hit entry point runs for
/// each hit.
fn with_candidates(hits: &[Written]) -> Vec<Written> {
    let mut hits = hits.to_vec();
    for [[distance, _, _, candidate], ..] in &mut hits {
        if *distance >= 0.0 {
            *candidate = 1.0;
        }
    }
    hits
}

/// Asserts that each ray wrote the expected values within the error of an
/// intersection.
fn assert_written(written: &[Written], expected: &[Written]) {
    assert_eq!(written.len(), expected.len(), "{written:?}");
    let near = written
        .iter()
        .flatten()
        .flatten()
        .zip(expected.iter().flatten().flatten())
        .all(|(value, want)| (value - want).abs() < 1e-3);
    assert!(near, "{written:?} against {expected:?}");
}

const SPHERES: [[f32; 3]; 2] = [[0.0, 0.0, 3.0], [4.0, 0.0, 5.0]];
const SPHERE_RADII: [f32; 2] = [1.0, 2.0];
const SPHERE_ORIGINS: [f32; 4] = [0.0, 0.6, 4.0, 10.0];

fn sphere_tracer(device: &Device) -> Tracer<'_> {
    Tracer {
        device,
        program: format!("{PROGRAM}{SPHERE_HIT}"),
        intersection: BuiltInIntersection::Spheres,
        in_table: false,
    }
}

/// Returns what a ray writes that hits the sphere `sphere`, its position and
/// radius, as the primitive `primitive` at `distance`.
fn sphere_hit(distance: f32, primitive: f32, sphere: [f32; 4]) -> Written {
    [[distance, primitive, 1.0, 0.0], sphere, [0.0; 4]]
}

/// Returns what the rays from [`SPHERE_ORIGINS`] write that trace [`SPHERES`].
fn sphere_hits() -> [Written; 4] {
    let near = [0.0, 0.0, 3.0, 1.0];
    [
        sphere_hit(2.0, 0.0, near),
        sphere_hit(2.2, 0.0, near),
        sphere_hit(3.0, 1.0, [4.0, 0.0, 5.0, 2.0]),
        MISS,
    ]
}

/// The spheres that an update moves [`SPHERES`] to, and their radii.
const MOVED_SPHERES: [[f32; 3]; 2] = [[10.0, 0.0, 3.0], [4.0, 0.0, 5.0]];
const MOVED_SPHERE_RADII: [f32; 2] = [1.0, 3.0];

/// Returns what the rays from [`SPHERE_ORIGINS`] write that trace
/// [`MOVED_SPHERES`].
fn moved_sphere_hits() -> [Written; 4] {
    [
        MISS,
        MISS,
        sphere_hit(2.0, 1.0, [4.0, 0.0, 5.0, 3.0]),
        sphere_hit(2.0, 0.0, [10.0, 0.0, 3.0, 1.0]),
    ]
}

/// Traces two spheres on `device`, first opaque and then not. Checks the
/// distance, the primitive, the position, and the radius of each hit, that the
/// any-hit entry point runs only for the spheres that are not opaque, and that
/// a pipeline without the flag is refused.
pub(crate) fn assert_spheres_are_hit(device: &Device) {
    assert_sphere_tracer_hits(&sphere_tracer(device));
}

/// Checks the same as [`assert_spheres_are_hit`] for spheres that the program
/// reaches only through a resource table.
pub(crate) fn assert_spheres_of_a_table_are_hit(device: &Device) {
    assert_sphere_tracer_hits(&sphere_tracer(device).through_a_table());
}

fn assert_sphere_tracer_hits(tracer: &Tracer<'_>) {
    let device = tracer.device;
    let pipeline = tracer.pipeline(RayTracingPipelineFlags::SPHERES);
    let hits = sphere_hits();
    for (opaque, expected) in [(true, hits.to_vec()), (false, with_candidates(&hits))] {
        let geometry = BlasGeometry::spheres(&SPHERES, &SPHERE_RADII).with_opaque(opaque);
        let options = BlasOptions::default().with_preference(BuildPreference::FastBuild);
        let blas =
            Blas::new(device, &[geometry], &options).expect("the bottom-level structure builds");
        let tlas = tracer.tlas(&blas);
        let written = tracer
            .trace(&pipeline, &tlas, &SPHERE_ORIGINS)
            .expect("the rays are traced");
        assert_written(&written, &expected);
        tracer.assert_needs(&tlas, "SPHERES");
    }
}

const VERTICES: [[f32; 3]; 4] = [
    [0.0, 0.0, 3.0],
    [2.0, 0.0, 3.0],
    [10.0, 0.0, 4.0],
    [12.0, 0.0, 4.0],
];

fn segment_tracer(device: &Device) -> Tracer<'_> {
    Tracer {
        device,
        program: format!("{PROGRAM}{SEGMENT_HIT}"),
        intersection: BuiltInIntersection::LinearSweptSpheres,
        in_table: false,
    }
}

fn swept<'a>(vertices: &'a [[f32; 3]; 4], indices: &'a [u32]) -> BlasGeometry<'a> {
    BlasGeometry::linear_swept_spheres(
        vertices,
        &[0.5, 0.5, 1.0, 1.0],
        indices,
        LinearSweptSpheresIndexing::Successive,
    )
}

const SEGMENT_ORIGINS: [f32; 3] = [1.0, 11.0, 6.0];

/// Returns what the rays from [`SEGMENT_ORIGINS`] write that trace the
/// segments from the vertices 0 and 2 of [`VERTICES`].
fn segment_hits() -> [Written; 3] {
    [
        [
            [2.5, 0.0, 1.0, 0.0],
            [0.0, 0.0, 3.0, 0.5],
            [2.0, 0.0, 3.0, 0.5],
        ],
        [
            [3.0, 1.0, 1.0, 0.0],
            [10.0, 0.0, 4.0, 1.0],
            [12.0, 0.0, 4.0, 1.0],
        ],
        MISS,
    ]
}

/// Returns [`VERTICES`] after an update that moves them away from the rays.
fn farther_vertices() -> [[f32; 3]; 4] {
    VERTICES.map(|[x, y, z]| [x, y, z + 1.0])
}

/// Returns what the rays from [`SEGMENT_ORIGINS`] write that trace the
/// segments from the vertices 0 and 2 of [`farther_vertices`].
fn farther_segment_hits() -> [Written; 3] {
    [
        [
            [3.5, 0.0, 1.0, 0.0],
            [0.0, 0.0, 4.0, 0.5],
            [2.0, 0.0, 4.0, 0.5],
        ],
        [
            [4.0, 1.0, 1.0, 0.0],
            [10.0, 0.0, 5.0, 1.0],
            [12.0, 0.0, 5.0, 1.0],
        ],
        MISS,
    ]
}

/// Traces two separate segments on `device`, first opaque and then not. Checks
/// the distance, the primitive, and both vertices of each hit, that the any-hit
/// entry point runs only for the segments that are not opaque, and that a
/// pipeline without the flag is refused.
pub(crate) fn assert_segments_are_hit(device: &Device) {
    assert_segment_tracer_hits(&segment_tracer(device));
}

/// Checks the same as [`assert_segments_are_hit`] for segments that the
/// program reaches only through a resource table.
pub(crate) fn assert_segments_of_a_table_are_hit(device: &Device) {
    assert_segment_tracer_hits(&segment_tracer(device).through_a_table());
}

fn assert_segment_tracer_hits(tracer: &Tracer<'_>) {
    let device = tracer.device;
    let pipeline = tracer.pipeline(RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES);
    let hits = segment_hits();
    for (opaque, expected) in [(true, hits.to_vec()), (false, with_candidates(&hits))] {
        let geometry = swept(&VERTICES, &[0, 2]).with_opaque(opaque);
        let options = BlasOptions::default();
        let blas =
            Blas::new(device, &[geometry], &options).expect("the bottom-level structure builds");
        let tlas = tracer.tlas(&blas);
        let written = tracer
            .trace(&pipeline, &tlas, &SEGMENT_ORIGINS)
            .expect("the rays are traced");
        assert_written(&written, &expected);
        tracer.assert_needs(&tlas, "LINEAR_SWEPT_SPHERES");
    }
}

/// Updates a structure of two spheres on `device`, and checks what the rays
/// hit after the update.
pub(crate) fn assert_updated_spheres_are_hit(device: &Device) {
    let tracer = sphere_tracer(device);
    let pipeline = tracer.pipeline(RayTracingPipelineFlags::SPHERES);
    let blas = Blas::new(
        device,
        &[BlasGeometry::spheres(&SPHERES, &SPHERE_RADII)],
        &BlasOptions::default().with_allow_update(true),
    )
    .expect("the bottom-level structure builds");
    let tlas = tracer.tlas(&blas);
    blas.update(&[BlasGeometry::spheres(&MOVED_SPHERES, &MOVED_SPHERE_RADII)])
        .expect("the structure updates");
    tlas.update(&[Instance::new(&blas)])
        .expect("the top-level structure updates");
    let written = tracer
        .trace(&pipeline, &tlas, &SPHERE_ORIGINS)
        .expect("the rays are traced");
    assert_written(&written, &moved_sphere_hits());
}

/// Updates a structure of two segments on `device`, and checks that an update
/// with other indices is refused and what the rays hit after the update.
pub(crate) fn assert_updated_segments_are_hit(device: &Device) {
    let tracer = segment_tracer(device);
    let pipeline = tracer.pipeline(RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES);
    let blas = Blas::new(
        device,
        &[swept(&VERTICES, &[0, 2])],
        &BlasOptions::default().with_allow_update(true),
    )
    .expect("the bottom-level structure builds");
    let tlas = tracer.tlas(&blas);
    let farther = farther_vertices();
    let text = refused(
        blas.update(&[swept(&farther, &[0, 1])]),
        ErrorKind::InvalidArgument,
    );
    assert!(
        text.contains("the geometry 0 of the update differs in its indices"),
        "{text}"
    );
    blas.update(&[swept(&farther, &[0, 2])])
        .expect("the structure updates");
    tlas.update(&[Instance::new(&blas)])
        .expect("the top-level structure updates");
    let written = tracer
        .trace(&pipeline, &tlas, &SEGMENT_ORIGINS)
        .expect("the rays are traced");
    assert_written(&written, &farther_segment_hits());
}

/// Compacts a structure of `geometry` with `tracer`, and checks that the rays
/// from `origins` write `expected` when they trace the copy after the original
/// is dropped.
fn assert_compacted(
    tracer: &Tracer<'_>,
    flags: RayTracingPipelineFlags,
    geometry: BlasGeometry<'_>,
    origins: &[f32],
    expected: &[Written],
) {
    let pipeline = tracer.pipeline(flags);
    let options = BlasOptions::default().with_allow_compaction(true);
    let blas =
        Blas::new(tracer.device, &[geometry], &options).expect("the bottom-level structure builds");
    let compact = blas.compact().expect("the structure compacts");
    drop(blas);
    let written = tracer
        .trace(&pipeline, &tracer.tlas(&compact), origins)
        .expect("the rays are traced");
    assert_written(&written, expected);
}

/// Compacts a structure of two spheres on `device`, and checks what the rays
/// hit in the copy.
pub(crate) fn assert_compacted_spheres_are_hit(device: &Device) {
    assert_compacted(
        &sphere_tracer(device),
        RayTracingPipelineFlags::SPHERES,
        BlasGeometry::spheres(&SPHERES, &SPHERE_RADII),
        &SPHERE_ORIGINS,
        &sphere_hits(),
    );
}

/// Compacts a structure of two segments on `device`, and checks what the rays
/// hit in the copy.
pub(crate) fn assert_compacted_segments_are_hit(device: &Device) {
    assert_compacted(
        &segment_tracer(device),
        RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        swept(&VERTICES, &[0, 2]),
        &SEGMENT_ORIGINS,
        &segment_hits(),
    );
}

/// Compacts a structure of `geometry` with `tracer`, and then updates the
/// original to `moved`. Checks that the rays from `origins` write `moved_hits`
/// when they trace the original and still write `hits` when they trace the
/// copy.
fn assert_updated_after_compaction(
    tracer: &Tracer<'_>,
    flags: RayTracingPipelineFlags,
    [geometry, moved]: [BlasGeometry<'_>; 2],
    origins: &[f32],
    [hits, moved_hits]: [&[Written]; 2],
) {
    let pipeline = tracer.pipeline(flags);
    let options = BlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let blas =
        Blas::new(tracer.device, &[geometry], &options).expect("the bottom-level structure builds");
    let compact = blas.compact().expect("the structure compacts");
    let over_compact = tracer.tlas(&compact);
    blas.update(&[moved]).expect("the structure updates");
    for (tlas, expected) in [(tracer.tlas(&blas), moved_hits), (over_compact, hits)] {
        let written = tracer
            .trace(&pipeline, &tlas, origins)
            .expect("the rays are traced");
        assert_written(&written, expected);
    }
}

/// Compacts a structure of two spheres on `device`, updates the original, and
/// checks what the rays hit in both.
pub(crate) fn assert_updated_spheres_leave_their_compacted_copy(device: &Device) {
    assert_updated_after_compaction(
        &sphere_tracer(device),
        RayTracingPipelineFlags::SPHERES,
        [
            BlasGeometry::spheres(&SPHERES, &SPHERE_RADII),
            BlasGeometry::spheres(&MOVED_SPHERES, &MOVED_SPHERE_RADII),
        ],
        &SPHERE_ORIGINS,
        [&sphere_hits(), &moved_sphere_hits()],
    );
}

/// Compacts a structure of two segments on `device`, updates the original,
/// and checks what the rays hit in both.
pub(crate) fn assert_updated_segments_leave_their_compacted_copy(device: &Device) {
    assert_updated_after_compaction(
        &segment_tracer(device),
        RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        [
            swept(&VERTICES, &[0, 2]),
            swept(&farther_vertices(), &[0, 2]),
        ],
        &SEGMENT_ORIGINS,
        [&segment_hits(), &farther_segment_hits()],
    );
}

/// Asserts that `device` refuses spheres with bad data.
pub(crate) fn assert_bad_spheres_are_refused(device: &Device) {
    let centres = [[0.0, 0.0, 3.0], [4.0, 0.0, 5.0]];
    let valid = BlasGeometry::spheres(&centres, &[1.0, 0.0]);
    for bad in [
        BlasGeometry::spheres(&[], &[]),
        BlasGeometry::spheres(&centres, &[1.0]),
        BlasGeometry::spheres(&centres, &[1.0, -0.5]),
        BlasGeometry::spheres(&centres, &[1.0, f32::NAN]),
        BlasGeometry::spheres(&[[0.0; 3], [0.0, f32::INFINITY, 0.0]], &[1.0, 1.0]),
    ] {
        assert_data_refused(device, valid, bad, ErrorKind::InvalidArgument);
    }
}

/// Asserts that `device` refuses linear swept spheres with bad data in the
/// mode that every device takes.
pub(crate) fn assert_bad_segments_are_refused(device: &Device) {
    let vertices = [[0.0, 0.0, 3.0], [2.0, 0.0, 3.0]];
    let swept = |radii, indices| {
        BlasGeometry::linear_swept_spheres(
            &vertices,
            radii,
            indices,
            LinearSweptSpheresIndexing::Successive,
        )
    };
    let valid = swept(&[0.5, 0.0], &[0]);
    for bad in [
        swept(&[0.5], &[0]),
        swept(&[0.5, -0.5], &[0]),
        swept(&[0.5, 0.5], &[]),
        swept(&[0.5, 0.5], &[0, 1]),
        swept(&[0.5, 0.5], &[u32::MAX]),
    ] {
        assert_data_refused(device, valid, bad, ErrorKind::InvalidArgument);
    }
}

#[test]
fn spheres_and_segments_with_bad_data_are_refused_with_their_geometry() {
    let test = "spheres_and_segments_with_bad_data_are_refused_with_their_geometry";
    if let Some(device) = ray_tracing_device(test, SPHERE_NEEDS) {
        assert_bad_spheres_are_refused(&device);
    }
    if let Some(device) = ray_tracing_device(test, SEGMENT_NEEDS) {
        assert_bad_segments_are_refused(&device);
    }
}

#[test]
fn a_trace_hits_spheres_and_needs_their_flag() {
    if let Some(device) =
        ray_tracing_device("a_trace_hits_spheres_and_needs_their_flag", SPHERE_NEEDS)
    {
        assert_spheres_are_hit(&device);
    }
}

#[test]
fn a_trace_hits_linear_swept_spheres_and_needs_their_flag() {
    if let Some(device) = ray_tracing_device(
        "a_trace_hits_linear_swept_spheres_and_needs_their_flag",
        SEGMENT_NEEDS,
    ) {
        assert_segments_are_hit(&device);
    }
}

#[test]
fn a_trace_hits_spheres_of_a_table_and_needs_their_flag() {
    if let Some(device) = bindless_ray_tracing_device(
        "a_trace_hits_spheres_of_a_table_and_needs_their_flag",
        SPHERE_NEEDS,
    ) {
        assert_spheres_of_a_table_are_hit(&device);
    }
}

#[test]
fn a_trace_hits_linear_swept_spheres_of_a_table_and_needs_their_flag() {
    if let Some(device) = bindless_ray_tracing_device(
        "a_trace_hits_linear_swept_spheres_of_a_table_and_needs_their_flag",
        SEGMENT_NEEDS,
    ) {
        assert_segments_of_a_table_are_hit(&device);
    }
}

#[test]
fn a_submission_fails_when_a_structure_of_a_table_gains_spheres_after_the_recording()
-> slango::Result<()> {
    let Some(device) = bindless_ray_tracing_device(
        "a_submission_fails_when_a_structure_of_a_table_gains_spheres_after_the_recording",
        SPHERE_NEEDS,
    ) else {
        return Ok(());
    };
    let tracer = sphere_tracer(&device).through_a_table();
    let with_flag = tracer.pipeline(RayTracingPipelineFlags::SPHERES);
    let without = tracer.pipeline(RayTracingPipelineFlags::empty());
    let plain = Blas::new(
        &device,
        &[BlasGeometry::triangles(&triangle(20.0, 1.0))],
        &BlasOptions::default(),
    )?;
    let spheres = Blas::new(
        &device,
        &[BlasGeometry::spheres(&SPHERES, &SPHERE_RADII)],
        &BlasOptions::default(),
    )?;
    assert_gained_geometry_is_refused(
        &device,
        [&with_flag, &without],
        [&plain, &spheres],
        &Buffer::<[f32; 4]>::from_slice(&device, &[[7.0; 4]; 3])?,
    )
}

#[test]
fn an_update_of_spheres_moves_their_hits() {
    if let Some(device) = ray_tracing_device("an_update_of_spheres_moves_their_hits", SPHERE_NEEDS)
    {
        assert_updated_spheres_are_hit(&device);
    }
}

#[test]
fn a_compaction_of_spheres_keeps_their_hits() {
    if let Some(device) =
        ray_tracing_device("a_compaction_of_spheres_keeps_their_hits", SPHERE_NEEDS)
    {
        assert_compacted_spheres_are_hit(&device);
    }
}

#[test]
fn an_update_of_linear_swept_spheres_moves_their_vertices_and_keeps_their_indices() {
    if let Some(device) = ray_tracing_device(
        "an_update_of_linear_swept_spheres_moves_their_vertices_and_keeps_their_indices",
        SEGMENT_NEEDS,
    ) {
        assert_updated_segments_are_hit(&device);
    }
}

#[test]
fn a_compaction_of_linear_swept_spheres_keeps_their_hits() {
    if let Some(device) = ray_tracing_device(
        "a_compaction_of_linear_swept_spheres_keeps_their_hits",
        SEGMENT_NEEDS,
    ) {
        assert_compacted_segments_are_hit(&device);
    }
}

#[test]
fn an_update_of_compacted_spheres_leaves_the_hits_of_the_copy() {
    if let Some(device) = ray_tracing_device(
        "an_update_of_compacted_spheres_leaves_the_hits_of_the_copy",
        SPHERE_NEEDS,
    ) {
        assert_updated_spheres_leave_their_compacted_copy(&device);
    }
}

#[test]
fn an_update_of_compacted_linear_swept_spheres_leaves_the_hits_of_the_copy() {
    if let Some(device) = ray_tracing_device(
        "an_update_of_compacted_linear_swept_spheres_leaves_the_hits_of_the_copy",
        SEGMENT_NEEDS,
    ) {
        assert_updated_segments_leave_their_compacted_copy(&device);
    }
}
