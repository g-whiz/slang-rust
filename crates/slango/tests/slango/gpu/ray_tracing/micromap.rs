//! The tests of opacity micromaps, through a ray query and through a ray
//! tracing pipeline, which the tests of OptiX share.
//!
//! Each ray along +z writes two bits. The bit 0 tells whether it hit a
//! triangle, and the bit 1 whether the any-hit entry point ran or the ray query
//! had a candidate, which happens for an unknown state only. Both accept every
//! candidate.

use std::error::Error;

use slango::{
    Blas, BlasGeometry, BlasOptions, Buffer, Device, ErrorKind, HitGroup, Instance, InstanceFlags,
    Kernel, OpacityMicromapEntry, OpacityMicromapIndex, RayTracingPipeline,
    RayTracingPipelineFlags, ResourceTable, Tlas, TlasOptions,
};

use super::{
    assert_data_refused, assert_gained_geometry_is_refused, refused, triangle,
    with_scene_behind_a_handle,
};
use crate::common::{
    RayTracingFeature, bindless_ray_tracing_device, kernel, load, ray_tracing_device,
};

const QUERY_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructures,
    RayTracingFeature::RayQueries,
    RayTracingFeature::OpacityMicromaps,
];

pub(crate) const PIPELINE_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructures,
    RayTracingFeature::Pipelines,
    RayTracingFeature::OpacityMicromaps,
];

const QUERY: &str = r#"
RaytracingAccelerationStructure scene;
StructuredBuffer<float4> origins;
RWStructuredBuffer<uint> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void query(uint3 id : SV_DispatchThreadID)
{
    uint index = id.x;
    RayDesc ray;
    ray.Origin = origins[index].xyz;
    ray.TMin = 0.0;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    uint candidate = 0;
    while (q.Proceed())
    {
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE)
        {
            candidate = 1;
            q.CommitNonOpaqueTriangleHit();
        }
    }
    uint hit = q.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? 1 : 0;
    results[index] = hit | candidate << 1;
}
"#;

/// The same rays from the ray generation entry point `rayGen`.
const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    uint hit : read(caller) : write(caller, closesthit, miss);
    uint candidate : read(caller) : write(caller, anyhit);
};

RaytracingAccelerationStructure scene;
StructuredBuffer<float4> origins;
RWStructuredBuffer<uint> results;

[shader("raygeneration")]
void rayGen()
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray;
    ray.Origin = origins[index].xyz;
    ray.TMin = 0.0;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMax = 100.0;
    Payload payload;
    payload.hit = 0;
    payload.candidate = 0;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    results[index] = payload.hit | payload.candidate << 1;
}

[shader("miss")]
void miss(inout Payload payload) { payload.hit = 0; }

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.hit = 1;
}

[shader("anyhit")]
void any(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.candidate = 1;
}
"#;

/// What the four rays of [`centres`] write.
type Rays = [u32; 4];

/// What a ray writes that misses, that hits an opaque part, and that hits an
/// unknown part.
const MISS: u32 = 0;
const OPAQUE: u32 = 1;
const UNKNOWN: u32 = 3;

/// Returns the origins of the rays at the centres of the micro-triangles 0 to
/// 3 of the level 1 of the triangle of [`triangle`] at `x`.
fn centres(x: f32) -> [[f32; 4]; 4] {
    [
        [1.0 / 6.0, 1.0 / 6.0],
        [1.0 / 3.0, 1.0 / 3.0],
        [2.0 / 3.0, 1.0 / 6.0],
        [1.0 / 6.0, 2.0 / 3.0],
    ]
    .map(|[u, v]| [x + u, v, 0.0, 1.0])
}

/// Returns the vertices of `count` triangles of [`triangle`], 2 apart along x.
fn row(count: u8) -> Vec<[f32; 3]> {
    (0..count)
        .flat_map(|column| triangle(2.0 * f32::from(column), 1.0))
        .collect()
}

/// The entries of [`mixed`]: a transparent and an opaque triangle, a triangle
/// whose micro-triangles alternate between transparent and opaque, and one
/// whose micro-triangles have the four states in their order.
const ENTRIES: [(u32, bool, &[u8]); 4] = [
    (0, false, &[0]),
    (0, false, &[1]),
    (1, false, &[0b1010]),
    (1, true, &[0b1110_0100]),
];

fn entries() -> [OpacityMicromapEntry<'static>; 4] {
    ENTRIES.map(|(level, four, states)| {
        if four {
            OpacityMicromapEntry::four_state(level, states)
        } else {
            OpacityMicromapEntry::two_state(level, states)
        }
    })
}

/// The indices of eight triangles: each entry in its order, and then each
/// state of a whole triangle.
const INDICES: [OpacityMicromapIndex; 8] = [
    OpacityMicromapIndex::Entry(0),
    OpacityMicromapIndex::Entry(1),
    OpacityMicromapIndex::Entry(2),
    OpacityMicromapIndex::Entry(3),
    OpacityMicromapIndex::Transparent,
    OpacityMicromapIndex::Opaque,
    OpacityMicromapIndex::UnknownTransparent,
    OpacityMicromapIndex::UnknownOpaque,
];

/// What the rays write at each triangle of [`INDICES`].
const STATES: [Rays; 8] = [
    [MISS; 4],
    [OPAQUE; 4],
    [MISS, OPAQUE, MISS, OPAQUE],
    [MISS, OPAQUE, UNKNOWN, UNKNOWN],
    [MISS; 4],
    [OPAQUE; 4],
    [UNKNOWN; 4],
    [UNKNOWN; 4],
];

/// What the same rays write when a flag turns each unknown state into
/// transparent or opaque.
const FORCED_STATES: [Rays; 8] = [
    [MISS; 4],
    [OPAQUE; 4],
    [MISS, OPAQUE, MISS, OPAQUE],
    [MISS, OPAQUE, MISS, OPAQUE],
    [MISS; 4],
    [OPAQUE; 4],
    [MISS; 4],
    [OPAQUE; 4],
];

/// Builds the structure of the eight triangles of [`INDICES`].
fn mixed(device: &Device, options: &BlasOptions) -> Blas {
    let (vertices, entries) = (row(8), entries());
    let geometry = BlasGeometry::triangles(&vertices).with_opacity_micromap(&entries, &INDICES);
    Blas::new(device, &[geometry], options).expect("the bottom-level structure builds")
}

/// Builds a top-level structure of one instance of `blas` with `flags`.
fn alone(device: &Device, blas: &Blas, flags: InstanceFlags) -> Tlas {
    Tlas::new(
        device,
        &[Instance::new(blas).with_flags(flags)],
        &TlasOptions::default().with_allow_update(true),
    )
    .expect("the top-level structure builds")
}

/// Dispatches with `dispatch` the rays at the four micro-triangles of each of
/// eight triangles, moved by `x` along the x axis, and returns what they wrote
/// for each triangle.
fn traced(
    device: &Device,
    x: f32,
    dispatch: impl FnOnce(&Buffer<[f32; 4]>, &Buffer<u32>, [u32; 3]) -> slango::Result<()>,
) -> slango::Result<Vec<Rays>> {
    let origins: Vec<[f32; 4]> = (0_u8..8)
        .flat_map(|column| centres(x + 2.0 * f32::from(column)))
        .collect();
    let count = u32::try_from(origins.len()).expect("a count of rays");
    let results = Buffer::<u32>::zeroed(device, origins.len())?;
    let origins = Buffer::from_slice(device, &origins)?;
    dispatch(&origins, &results, [count, 1, 1])?;
    let results = results.read()?;
    Ok(results.as_chunks::<4>().0.to_vec())
}

/// Traces the triangles of `tlas`, moved by `x`, with `kernel`.
fn queried(device: &Device, kernel: &Kernel, tlas: &Tlas, x: f32) -> Vec<Rays> {
    traced(device, x, |origins, results, size| {
        kernel
            .call()
            .tlas("scene", tlas)
            .bind("origins", origins)
            .bind("results", results)
            .dispatch(size)
    })
    .expect("the query runs")
}

/// Traces the triangles of `tlas` through `pipeline` from the ray generation
/// entry point `rayGen`.
fn cast(device: &Device, pipeline: &RayTracingPipeline, tlas: &Tlas) -> slango::Result<Vec<Rays>> {
    traced(device, 0.0, |origins, results, size| {
        pipeline
            .trace("rayGen")
            .tlas("scene", tlas)
            .bind("origins", origins)
            .bind("results", results)
            .dispatch(size)
    })
}

/// Creates the pipeline of [`PROGRAM`] with the flags `flags`.
fn pipeline(device: &Device, flags: RayTracingPipelineFlags) -> RayTracingPipeline {
    pipeline_of(device, PROGRAM, flags)
}

fn pipeline_of(
    device: &Device,
    program: &str,
    flags: RayTracingPipelineFlags,
) -> RayTracingPipeline {
    RayTracingPipeline::builder(&load(device, program))
        .ray_generation("rayGen")
        .miss("miss")
        .hit_group(
            HitGroup::new("triangles")
                .with_closest_hit("hit")
                .with_any_hit("any"),
        )
        .flags(flags)
        .max_payload_size(8)
        .max_attribute_size(8)
        .build()
        .expect("the pipeline is created")
}

/// Checks that a trace of `tlas` through `without`, a pipeline without flags,
/// is refused for the flag of opacity micromaps.
fn assert_needs_the_flag(device: &Device, without: &RayTracingPipeline, tlas: &Tlas) {
    let text = refused(cast(device, without, tlas), ErrorKind::InvalidArgument);
    assert!(
        text.contains(
            "the parameter `scene` of the ray tracing pipeline traced from `rayGen` holds geometry that needs OPACITY_MICROMAPS of"
        ),
        "{text}"
    );
}

#[test]
fn a_trace_reads_each_state_of_a_micromap_through_a_handle() {
    let name = "a_trace_reads_each_state_of_a_micromap_through_a_handle";
    let Some(device) = bindless_ray_tracing_device(name, PIPELINE_NEEDS) else {
        return;
    };
    let program = with_scene_behind_a_handle(PROGRAM);
    let blas = mixed(&device, &BlasOptions::default());
    let mut table = ResourceTable::new(&device).expect("the table is created");
    let [handle, forced] = [
        InstanceFlags::empty(),
        InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE,
    ]
    .map(|flags| {
        table
            .add_tlas(&alone(&device, &blas, flags))
            .expect("the table takes the structure")
    });
    let cast = |flags, handle| {
        let pipeline = pipeline_of(&device, &program, flags);
        traced(&device, 0.0, |origins, results, size| {
            pipeline
                .trace("rayGen")
                .resources(&table)
                .handle("scene", handle)
                .bind("origins", origins)
                .bind("results", results)
                .dispatch(size)
        })
    };
    let without = cast(RayTracingPipelineFlags::empty(), handle);
    let text = refused(without, ErrorKind::InvalidArgument);
    for part in ["in a resource table of the trace", "OPACITY_MICROMAPS of"] {
        assert!(text.contains(part), "`{text}` lacks `{part}`");
    }
    for (handle, expected) in [(handle, STATES), (forced, FORCED_STATES)] {
        let rays = cast(RayTracingPipelineFlags::OPACITY_MICROMAPS, handle);
        assert_eq!(rays.expect("the rays are traced"), expected);
    }
}

/// Traces every state of a micromap on `device` through a pipeline, with and
/// without the instance flag that resolves the unknown states, after the
/// handle of the bottom-level structure is dropped. Checks also that a
/// pipeline without the flag is refused.
pub(crate) fn assert_a_pipeline_reads_each_state(device: &Device) {
    let blas = mixed(device, &BlasOptions::default());
    let tlas = alone(device, &blas, InstanceFlags::empty());
    let forced = alone(device, &blas, InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE);
    drop(blas);
    let with_flag = pipeline(device, RayTracingPipelineFlags::OPACITY_MICROMAPS);
    for (tlas, expected) in [(&tlas, STATES), (&forced, FORCED_STATES)] {
        let rays = cast(device, &with_flag, tlas).expect("the rays are traced");
        assert_eq!(rays, expected);
    }

    let without = pipeline(device, RayTracingPipelineFlags::empty());
    assert_needs_the_flag(device, &without, &tlas);
}

/// Asserts that `device`, whose largest subdivision level is `largest`, takes
/// an entry of that level and refuses one above it, bits of another size than
/// that of their level, and an index past the entries.
pub(crate) fn assert_bad_micromaps_are_refused(device: &Device, largest: u32) {
    let size = |level: u32| 1_usize << (2 * level - 3);
    let (allowed, above) = (vec![0xFF; size(largest)], vec![0xFF; size(largest + 1)]);
    let vertices = row(1);
    let triangles = BlasGeometry::triangles(&vertices);
    let first = [OpacityMicromapIndex::Entry(0)];
    let entries = [OpacityMicromapEntry::two_state(largest, &allowed)];
    let valid = triangles.with_opacity_micromap(&entries, &first);
    Blas::new(device, &[valid], &BlasOptions::default()).expect("the device takes the level");
    assert_data_refused(
        device,
        valid,
        triangles.with_opacity_micromap(
            &[OpacityMicromapEntry::two_state(largest + 1, &above)],
            &first,
        ),
        ErrorKind::Unsupported,
    );
    for (entry, index) in [
        (OpacityMicromapEntry::two_state(1, &[0, 0]), 0),
        (OpacityMicromapEntry::four_state(2, &[0, 0]), 0),
        (OpacityMicromapEntry::two_state(1, &[0]), 1),
    ] {
        assert_data_refused(
            device,
            valid,
            triangles.with_opacity_micromap(&[entry], &[OpacityMicromapIndex::Entry(index)]),
            ErrorKind::InvalidArgument,
        );
    }
}

#[test]
fn a_micromap_with_bad_data_or_too_high_a_level_is_refused_with_its_geometry() {
    let Some(device) = ray_tracing_device(
        "a_micromap_with_bad_data_or_too_high_a_level_is_refused_with_its_geometry",
        &[
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::OpacityMicromaps,
        ],
    ) else {
        return;
    };
    assert_bad_micromaps_are_refused(&device, 3);
}

#[test]
fn a_pipeline_reads_each_state_of_a_micromap_and_needs_its_flag() {
    if let Some(device) = ray_tracing_device(
        "a_pipeline_reads_each_state_of_a_micromap_and_needs_its_flag",
        PIPELINE_NEEDS,
    ) {
        assert_a_pipeline_reads_each_state(&device);
    }
}

#[test]
fn an_update_and_a_compaction_carry_the_flag_that_a_micromap_needs() {
    let Some(device) = ray_tracing_device(
        "an_update_and_a_compaction_carry_the_flag_that_a_micromap_needs",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    let without = pipeline(&device, RayTracingPipelineFlags::empty());
    let compactable = BlasOptions::default().with_allow_compaction(true);
    let plain = Blas::new(
        &device,
        &[BlasGeometry::triangles(&row(8))],
        &BlasOptions::default(),
    )
    .expect("the bottom-level structure builds");
    let blas = mixed(&device, &compactable);
    let options = TlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let tlas = Tlas::new(&device, &[Instance::new(&plain)], &options)
        .expect("the top-level structure builds");
    let assert_traced = |tlas: &Tlas| {
        let rays = cast(&device, &without, tlas).expect("no geometry needs a flag");
        assert_eq!(rays, [[OPAQUE; 4]; 8]);
    };
    assert_traced(&tlas);

    tlas.update(&[Instance::new(&blas)])
        .expect("the top-level structure updates");
    assert_needs_the_flag(&device, &without, &tlas);
    let compact = tlas.compact().expect("the top-level structure compacts");
    tlas.update(&[Instance::new(&plain)])
        .expect("the top-level structure updates");
    assert_traced(&tlas);
    assert_needs_the_flag(&device, &without, &compact);

    let compact = blas.compact().expect("the bottom-level structure compacts");
    let tlas = alone(&device, &compact, InstanceFlags::empty());
    assert_needs_the_flag(&device, &without, &tlas);
}

#[test]
fn a_submission_fails_when_an_update_adds_a_micromap_after_the_recording() -> slango::Result<()> {
    let Some(device) = ray_tracing_device(
        "a_submission_fails_when_an_update_adds_a_micromap_after_the_recording",
        PIPELINE_NEEDS,
    ) else {
        return Ok(());
    };
    let without = pipeline(&device, RayTracingPipelineFlags::empty());
    let plain = Blas::new(
        &device,
        &[BlasGeometry::triangles(&row(8))],
        &BlasOptions::default(),
    )?;
    let blas = mixed(&device, &BlasOptions::default());
    let tlas = alone(&device, &plain, InstanceFlags::empty());
    let origins = Buffer::from_slice(&device, &centres(0.0))?;
    let results = Buffer::from_slice(&device, &[7_u32; 4])?;
    let mut trace = without.trace("rayGen");
    trace
        .tlas("scene", &tlas)
        .bind("origins", &origins)
        .bind("results", &results);
    let mut batch = device.batch()?;
    trace.record(&mut batch, [4, 1, 1])?;

    tlas.update(&[Instance::new(&blas)])?;
    let error = batch
        .submit()
        .expect_err("the pipeline of the recorded trace lacks the flag");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    let source = error.source().expect("the error of slang-rhi").to_string();
    assert!(
        source.contains(
            "need the ray tracing pipeline flags OPACITY_MICROMAPS, which the pipeline that traces it does not have"
        ),
        "{source}"
    );
    assert_eq!(results.read()?, [7; 4]);

    let text = refused(
        trace.record(&mut device.batch()?, [4, 1, 1]),
        ErrorKind::InvalidArgument,
    );
    assert!(
        text.contains("holds geometry that needs OPACITY_MICROMAPS of"),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_submission_fails_when_a_structure_of_a_table_gains_a_micromap_after_the_recording()
-> slango::Result<()> {
    let Some(device) = bindless_ray_tracing_device(
        "a_submission_fails_when_a_structure_of_a_table_gains_a_micromap_after_the_recording",
        PIPELINE_NEEDS,
    ) else {
        return Ok(());
    };
    let program = with_scene_behind_a_handle(PROGRAM);
    let [with_flag, without] = [
        RayTracingPipelineFlags::OPACITY_MICROMAPS,
        RayTracingPipelineFlags::empty(),
    ]
    .map(|flags| pipeline_of(&device, &program, flags));
    let plain = Blas::new(
        &device,
        &[BlasGeometry::triangles(&row(8))],
        &BlasOptions::default(),
    )?;
    let blas = mixed(&device, &BlasOptions::default());
    assert_gained_geometry_is_refused(
        &device,
        [&with_flag, &without],
        [&plain, &blas],
        &Buffer::from_slice(&device, &[7_u32])?,
    )
}

#[test]
fn a_query_reads_each_state_of_a_micromap_and_an_instance_forces_two_states() {
    let Some(device) = ray_tracing_device(
        "a_query_reads_each_state_of_a_micromap_and_an_instance_forces_two_states",
        QUERY_NEEDS,
    ) else {
        return;
    };
    let query = kernel(&device, QUERY, "query");
    let blas = mixed(&device, &BlasOptions::default());
    let tlas = alone(&device, &blas, InstanceFlags::empty());
    let forced = alone(
        &device,
        &blas,
        InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE,
    );
    assert_eq!(queried(&device, &query, &tlas, 0.0), STATES);
    assert_eq!(queried(&device, &query, &forced, 0.0), FORCED_STATES);
}

#[test]
fn an_update_and_a_compaction_keep_the_micromap_of_the_build() {
    let Some(device) = ray_tracing_device(
        "an_update_and_a_compaction_keep_the_micromap_of_the_build",
        QUERY_NEEDS,
    ) else {
        return;
    };
    let query = kernel(&device, QUERY, "query");
    let options = BlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let blas = mixed(&device, &options);
    let compact = blas.compact().expect("the structure compacts");
    let tlas = alone(&device, &compact, InstanceFlags::empty());
    drop(blas);
    assert_eq!(queried(&device, &query, &tlas, 0.0), STATES);

    let moved: Vec<[f32; 3]> = row(8)
        .into_iter()
        .map(|[x, y, z]| [x + 0.5, y, z])
        .collect();
    let geometry = BlasGeometry::triangles(&moved).with_opaque(false);
    compact
        .update(&[geometry])
        .expect("the compacted copy updates");
    tlas.update(&[Instance::new(&compact)])
        .expect("the top-level structure updates");
    let entries = entries();
    let text = refused(
        compact.update(&[geometry.with_opacity_micromap(&entries, &INDICES)]),
        ErrorKind::InvalidArgument,
    );
    assert!(
        text.contains("an update keeps the micromap of the build"),
        "{text}"
    );
    drop(compact);
    assert_eq!(queried(&device, &query, &tlas, 0.5), STATES);
}

#[test]
fn a_geometry_without_a_micromap_and_one_with_indices_share_a_structure() {
    let Some(device) = ray_tracing_device(
        "a_geometry_without_a_micromap_and_one_with_indices_share_a_structure",
        QUERY_NEEDS,
    ) else {
        return;
    };
    let vertices = row(2);
    let (plain, corners) = vertices.split_at(3);
    let entries = [OpacityMicromapEntry::two_state(1, &[0b1010])];
    let blas = Blas::new(
        &device,
        &[
            BlasGeometry::triangles(plain),
            BlasGeometry::triangles(corners)
                .with_indices(&[0, 1, 2])
                .with_opacity_micromap(&entries, &[OpacityMicromapIndex::Entry(0)]),
        ],
        &BlasOptions::default(),
    )
    .expect("the bottom-level structure builds");
    let tlas = alone(&device, &blas, InstanceFlags::empty());
    let mut expected = [[MISS; 4]; 8];
    expected[0] = [OPAQUE; 4];
    expected[1] = [MISS, OPAQUE, MISS, OPAQUE];
    assert_eq!(
        queried(&device, &kernel(&device, QUERY, "query"), &tlas, 0.0),
        expected
    );
}
