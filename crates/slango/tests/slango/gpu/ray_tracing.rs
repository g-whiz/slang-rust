#[cfg(feature = "rhi")]
use slango::{
    Aabb, Batch, Buffer, BuildPreference, Device, Element, Instance, InstanceFlags, Kernel,
    RayTracingPipeline, ResourceTable,
};
use slango::{
    AdapterSelection, Blas, BlasGeometry, BlasOptions, ErrorKind, RenderPipeline,
    RenderPipelineOptions, Tlas, TlasOptions,
};

#[cfg(feature = "rhi")]
use crate::common::{RayTracingFeature, kernel, ray_tracing_device, rhi_device_info};
use crate::common::{device_on, load};

#[cfg(feature = "rhi")]
pub(super) mod micromap;
#[cfg(feature = "rhi")]
pub(super) mod pipeline;
#[cfg(feature = "rhi")]
pub(super) mod spheres;
mod unsupported;

/// A kernel that traces one ray along the z axis from each origin of
/// `origins` against `scene` with the mask `mask`, commits every box that a
/// ray enters at the distance 1, and writes the distance of each hit, or -1
/// for a miss, and the primitive, the geometry, the identifier of the
/// instance, and the offset of the hit group of each hit, or `0xFFFFFFFF`
/// for a miss.
#[cfg(feature = "rhi")]
const QUERY: &str = r#"
RaytracingAccelerationStructure scene;
StructuredBuffer<float4> origins;
RWStructuredBuffer<float> distances;
RWStructuredBuffer<uint4> ids;
uniform uint mask;

[shader("compute")]
[numthreads(1, 1, 1)]
void query(uint3 id : SV_DispatchThreadID)
{
    RayDesc ray;
    ray.Origin = origins[id.x].xyz;
    ray.TMin = 0.0;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, mask, ray);
    while (q.Proceed())
    {
        if (q.CandidateType() == CANDIDATE_PROCEDURAL_PRIMITIVE)
        {
            q.CommitProceduralPrimitiveHit(1.0);
        }
    }
    if (q.CommittedStatus() == COMMITTED_NOTHING)
    {
        distances[id.x] = -1.0;
        ids[id.x] = uint4(0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF);
        return;
    }
    distances[id.x] = q.CommittedRayT();
    ids[id.x] = uint4(
        q.CommittedPrimitiveIndex(),
        q.CommittedGeometryIndex(),
        q.CommittedInstanceID(),
        q.CommittedInstanceContributionToHitGroupIndex());
}
"#;

/// A kernel that uses an acceleration structure, beside a kernel that does
/// not.
const TWO_KERNELS: &str = r#"
RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void query()
{
    RayDesc ray = { float3(0.25, 0.25, 0.0), 0.0, float3(0.0, 0.0, 1.0), 10.0 };
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    q.Proceed();
    values[0] = q.CommittedStatus() == COMMITTED_NOTHING ? 0.0 : 1.0;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void fill() { values[0] = 7.0; }
"#;

/// A kernel that keeps the GPU busy, so that the commands submitted right
/// after it are still waiting when the host submits the next ones.
#[cfg(feature = "rhi")]
const BUSY: &str = r#"
RWStructuredBuffer<uint> values;

[shader("compute")]
[numthreads(64, 1, 1)]
void busy(uint3 id : SV_DispatchThreadID)
{
    uint value = id.x + 1;
    for (uint i = 0; i < 4000000; i++)
    {
        value ^= value << 13;
        value ^= value >> 17;
        value ^= value << 5;
    }
    values[id.x] = value;
}
"#;

/// The unit triangle at the depth `z`, over the lower left half of the
/// square from (0, 0) to (1, 1).
#[cfg(feature = "rhi")]
pub(super) fn triangle(x: f32, z: f32) -> [[f32; 3]; 3] {
    [[x, 0.0, z], [x + 1.0, 0.0, z], [x, 1.0, z]]
}

/// Returns `program`, whose ray generation entry point traces the parameter
/// `scene`, with a descriptor handle in the place of that parameter.
#[cfg(feature = "rhi")]
fn with_scene_behind_a_handle(program: &str) -> String {
    let replaced = |program: &str, from: &str, to: &str| {
        assert_eq!(program.matches(from).count(), 1, "{from}");
        program.replace(from, to)
    };
    let program = replaced(
        program,
        "RaytracingAccelerationStructure scene;",
        "uniform DescriptorHandle<RaytracingAccelerationStructure> scene;",
    );
    replaced(&program, "TraceRay(scene,", "TraceRay(*scene,")
}

/// Builds a bottom-level structure of a column of triangles and a top-level
/// structure of one instance of its compacted copy with the identifier 3, and
/// updates the compacted copies of both over some frames.
///
/// The triangles stand in a column along the y axis, whose lowest one is
/// [`triangle`] at the depth 1. `check` traces the top-level structure and
/// asserts that the lowest triangle is at the `x` that it gets, 0 or 2.
///
/// The column has 128 triangles, so that its compacted copy is smaller than
/// its build on an NVIDIA adapter. On Windows it has one, because WARP, the
/// software adapter of Direct3D 12, loses geometry of a structure with
/// several triangles or instances when the structure is updated after a copy.
/// The compacted copy of one triangle is smaller than its build there as
/// well.
#[cfg(feature = "rhi")]
pub(super) fn check_updates_of_compacted_structures(device: &Device, check: impl Fn(&Tlas, f32)) {
    let count: u8 = if cfg!(windows) { 1 } else { 128 };
    let column = |x: f32| -> Vec<[f32; 3]> {
        (0..count)
            .flat_map(|row| triangle(x, 1.0).map(|[x, y, z]| [x, y + 2.0 * f32::from(row), z]))
            .collect()
    };
    let options = BlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let blas = Blas::new(device, &[BlasGeometry::triangles(&column(0.0))], &options)
        .and_then(|blas| blas.compact())
        .expect("the bottom-level structure builds and compacts");
    let instances = [Instance::new(&blas).with_id(3)];
    let options = TlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let tlas = Tlas::new(device, &instances, &options)
        .and_then(|tlas| tlas.compact())
        .expect("the top-level structure builds and compacts");
    check(&tlas, 0.0);
    for x in [2.0, 0.0, 2.0] {
        blas.update(&[BlasGeometry::triangles(&column(x))])
            .expect("the compacted bottom-level structure updates");
        tlas.update(&instances)
            .expect("the compacted top-level structure updates");
        check(&tlas, x);
    }
    let again = tlas.compact().expect("the updated copy compacts again");
    check(&again, 2.0);
}

/// The transform that moves by `x` along the x axis and by `z` along the z
/// axis.
#[cfg(feature = "rhi")]
pub(super) fn moved(x: f32, z: f32) -> [[f32; 4]; 3] {
    [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, z]]
}

/// What [`QUERY`] writes for one ray.
#[cfg(feature = "rhi")]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hit {
    distance: f32,
    primitive: u32,
    geometry: u32,
    instance: u32,
    offset: u32,
}

/// What [`QUERY`] writes for a ray that misses.
#[cfg(feature = "rhi")]
const MISS: Hit = Hit {
    distance: -1.0,
    primitive: u32::MAX,
    geometry: u32::MAX,
    instance: u32::MAX,
    offset: u32::MAX,
};

#[cfg(feature = "rhi")]
fn hit(distance: f32, primitive: u32, geometry: u32, instance: u32) -> Hit {
    Hit {
        distance,
        primitive,
        geometry,
        instance,
        offset: 0,
    }
}

/// The device of a test that builds structures, with the kernel of
/// [`QUERY`], which traces them.
#[cfg(feature = "rhi")]
struct Query {
    device: Device,
    kernel: Kernel,
}

#[cfg(feature = "rhi")]
impl Query {
    /// Returns the device and the kernel of the test `test`, or `None` when
    /// the test skips.
    fn new(test: &str) -> Option<Self> {
        let device = ray_tracing_device(
            test,
            &[
                RayTracingFeature::AccelerationStructures,
                RayTracingFeature::RayQueries,
            ],
        )?;
        let kernel = kernel(&device, QUERY, "query");
        Some(Self { device, kernel })
    }

    fn blas(&self, geometries: &[BlasGeometry<'_>], options: &BlasOptions) -> Blas {
        Blas::new(&self.device, geometries, options).expect("the bottom-level structure builds")
    }

    fn tlas(&self, instances: &[Instance<'_>], options: &TlasOptions) -> Tlas {
        Tlas::new(&self.device, instances, options).expect("the top-level structure builds")
    }

    /// Builds a top-level structure of one instance of `blas` where it is.
    fn alone(&self, blas: &Blas) -> Tlas {
        self.tlas(&[Instance::new(blas)], &TlasOptions::default())
    }

    /// Traces one ray from each of `origins` against `tlas` with the mask
    /// `mask`, and returns what each hit.
    fn trace(&self, tlas: &Tlas, origins: &[[f32; 2]], mask: u32) -> Vec<Hit> {
        let origins: Vec<[f32; 4]> = origins.iter().map(|&[x, y]| [x, y, 0.0, 1.0]).collect();
        let origins = Buffer::from_slice(&self.device, &origins).expect("the origins");
        let distances = Buffer::<f32>::zeroed(&self.device, origins.len()).expect("the distances");
        let ids = Buffer::<[u32; 4]>::zeroed(&self.device, origins.len()).expect("the ids");
        let count = u32::try_from(origins.len()).expect("a count of rays");
        self.kernel
            .call()
            .tlas("scene", tlas)
            .bind("origins", &origins)
            .bind("distances", &distances)
            .bind("ids", &ids)
            .set("mask", mask)
            .dispatch([count, 1, 1])
            .expect("the query runs");
        distances
            .read()
            .expect("the distances")
            .into_iter()
            .zip(ids.read().expect("the ids"))
            .map(|(distance, [primitive, geometry, instance, offset])| Hit {
                distance,
                primitive,
                geometry,
                instance,
                offset,
            })
            .collect()
    }
}

/// Asserts that a build of `geometry` behind `valid`, a geometry of the same
/// kind, fails with `kind` for the data of the geometry 1, and that the error
/// of slang-rhi is its source.
#[cfg(feature = "rhi")]
fn assert_data_refused(
    device: &Device,
    valid: BlasGeometry<'_>,
    geometry: BlasGeometry<'_>,
    kind: ErrorKind,
) {
    let error = Blas::new(device, &[valid, geometry], &BlasOptions::default())
        .expect_err("slang-rhi refuses the data");
    assert_eq!(error.kind(), kind, "{geometry:?}");
    assert_eq!(
        error.to_string(),
        "cannot build a bottom-level acceleration structure: slang-rhi cannot take the data of the geometry 1 of the bottom-level acceleration structure"
    );
    let source = std::error::Error::source(&error).expect("the error of slang-rhi");
    assert!(source.is::<slang_rhi::Error>(), "{source}");
}

/// Checks the traces of a top-level structure that a program reaches through a
/// resource table and that names `plain` when a batch records them and `blas`
/// when the batch is submitted.
///
/// `with_flag` and `without` are pipelines of one program with and without the
/// flag that `blas` needs. The program traces the handle `scene` from
/// `origins`, and writes to `results`. A batch is refused, and writes nothing,
/// when a trace through `without` is among its commands, whatever pipeline
/// traces the same table before or after it.
#[cfg(feature = "rhi")]
fn assert_gained_geometry_is_refused<T: Element + PartialEq + std::fmt::Debug>(
    device: &Device,
    [with_flag, without]: [&RayTracingPipeline; 2],
    [plain, blas]: [&Blas; 2],
    results: &Buffer<T>,
) -> slango::Result<()> {
    let options = TlasOptions::default().with_allow_update(true);
    let tlas = Tlas::new(device, &[Instance::new(plain)], &options)?;
    let mut table = ResourceTable::new(device)?;
    let scene = table.add_tlas(&tlas)?;
    let origins = Buffer::from_slice(device, &[[0.0_f32, 0.0, 0.0, 1.0]])?;
    let trace = |pipeline: &RayTracingPipeline, batch: &mut Batch| {
        pipeline
            .trace("rayGen")
            .resources(&table)
            .handle("scene", scene)
            .bind("origins", &origins)
            .bind("results", results)
            .record(batch, [1, 1, 1])
    };
    let recorded = |pipelines: &[&RayTracingPipeline]| {
        let mut batch = device.batch()?;
        for pipeline in pipelines {
            trace(pipeline, &mut batch)?;
        }
        Ok::<Batch, slango::Error>(batch)
    };
    let before = results.read()?;
    let allowed = recorded(&[with_flag, with_flag])?;
    let lacking = [
        recorded(&[without])?,
        recorded(&[with_flag, without])?,
        recorded(&[without, with_flag])?,
    ];

    tlas.update(&[Instance::new(blas)])?;
    for batch in lacking {
        let error = batch.submit().expect_err("a pipeline lacks the flag");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        let source = std::error::Error::source(&error).map(ToString::to_string);
        assert!(
            source.is_some_and(|text| text.contains("need the ray tracing pipeline flags")),
            "{error}"
        );
        assert_eq!(results.read()?, before);
    }
    allowed.submit()?;

    let mut batch = recorded(&[with_flag])?;
    let text = refused(trace(without, &mut batch), ErrorKind::InvalidArgument);
    assert!(
        text.contains("an acceleration structure in a resource table of the trace"),
        "{text}"
    );
    batch.submit()?;
    Ok(())
}

/// Returns the message of the error of `result`, after it checks that the
/// call failed with an error of the kind `kind`.
fn refused<T>(result: slango::Result<T>, kind: ErrorKind) -> String {
    let error = result.err();
    assert_eq!(error.as_ref().map(slango::Error::kind), Some(kind));
    error.map_or_else(String::new, |error| error.to_string())
}

#[cfg(feature = "rhi")]
#[test]
fn the_support_of_a_device_is_what_slang_rhi_reports_for_its_device() {
    let support = device_on(AdapterSelection::Default).ray_tracing_support();
    let info = rhi_device_info();
    assert_eq!(
        (
            support.acceleration_structures(),
            support.pipelines(),
            support.ray_queries()
        ),
        (
            info.acceleration_structures(),
            info.ray_tracing(),
            info.ray_queries()
        )
    );
}

#[cfg(feature = "rhi")]
#[test]
fn a_query_hits_each_geometry_of_triangles_without_indices_at_its_distance() {
    let Some(query) = Query::new("a_query_hits_each_geometry_of_triangles_without_indices") else {
        return;
    };
    let (near, far) = (triangle(0.0, 1.0), triangle(2.0, 3.0));
    let blas = query.blas(
        &[
            BlasGeometry::triangles(&near),
            BlasGeometry::triangles(&far),
        ],
        &BlasOptions::default(),
    );
    let tlas = query.alone(&blas);
    assert_eq!(blas.device(), &query.device);
    assert_eq!(tlas.device(), &query.device);
    assert_eq!(
        query.trace(
            &tlas,
            &[[0.25, 0.25], [2.25, 0.25], [0.75, 0.75], [5.0, 5.0]],
            0xFF
        ),
        [hit(1.0, 0, 0, 0), hit(3.0, 0, 1, 0), MISS, MISS]
    );
}

#[cfg(feature = "rhi")]
#[test]
fn a_query_hits_the_triangle_that_the_indices_name() {
    let Some(query) = Query::new("a_query_hits_the_triangle_that_the_indices_name") else {
        return;
    };
    let square = [
        [0.0, 0.0, 2.0],
        [1.0, 0.0, 2.0],
        [1.0, 1.0, 2.0],
        [0.0, 1.0, 2.0],
    ];
    let geometry = BlasGeometry::triangles(&square).with_indices(&[0, 1, 2, 0, 2, 3]);
    let blas = query.blas(&[geometry], &BlasOptions::default());
    let tlas = query.alone(&blas);
    assert_eq!(
        query.trace(&tlas, &[[0.75, 0.25], [0.25, 0.75], [1.5, 0.5]], 0xFF),
        [hit(2.0, 0, 0, 0), hit(2.0, 1, 0, 0), MISS]
    );
}

#[cfg(feature = "rhi")]
#[test]
fn a_query_enters_each_box_of_a_geometry_of_boxes() {
    let Some(query) = Query::new("a_query_enters_each_box_of_a_geometry_of_boxes") else {
        return;
    };
    let boxes = [
        Aabb::new([0.0, 0.0, 1.0], [1.0, 1.0, 2.0]),
        Aabb::new([2.0, 0.0, 1.0], [3.0, 1.0, 2.0]),
    ];
    let geometry = BlasGeometry::aabbs(&boxes).with_opaque(false);
    let blas = query.blas(&[geometry], &BlasOptions::default());
    let tlas = query.alone(&blas);
    assert_eq!(
        query.trace(&tlas, &[[0.5, 0.5], [2.5, 0.5], [5.0, 5.0]], 0xFF),
        [hit(1.0, 0, 0, 0), hit(1.0, 1, 0, 0), MISS]
    );
}

#[cfg(feature = "rhi")]
#[test]
fn each_instance_has_its_transform_identifier_mask_and_offset_of_a_hit_group() {
    let Some(query) = Query::new("each_instance_has_its_transform_identifier_mask_and_offset")
    else {
        return;
    };
    let (unit, deep) = (triangle(0.0, 1.0), triangle(0.0, 3.0));
    let near = query.blas(&[BlasGeometry::triangles(&unit)], &BlasOptions::default());
    let far = query.blas(
        &[BlasGeometry::triangles(&deep).with_opaque(false)],
        &BlasOptions::default(),
    );
    let tlas = query.tlas(
        &[
            Instance::new(&near).with_id(10).with_mask(0x01),
            Instance::new(&near)
                .with_transform(moved(2.0, 0.0))
                .with_id(20)
                .with_mask(0x02)
                .with_hit_group_offset(3),
            Instance::new(&far)
                .with_transform(moved(4.0, 1.0))
                .with_hit_group_offset(5)
                .with_flags(InstanceFlags::FORCE_OPAQUE),
        ],
        &TlasOptions::default(),
    );
    let rays = [[0.25, 0.25], [2.25, 0.25], [4.25, 0.25], [1.75, 0.25]];
    let offset = |hit: Hit, offset| Hit { offset, ..hit };
    assert_eq!(
        query.trace(&tlas, &rays, 0xFF),
        [
            hit(1.0, 0, 0, 10),
            offset(hit(1.0, 0, 0, 20), 3),
            offset(hit(4.0, 0, 0, 2), 5),
            MISS
        ]
    );
    assert_eq!(
        query.trace(&tlas, &rays, 0x02),
        [
            MISS,
            offset(hit(1.0, 0, 0, 20), 3),
            offset(hit(4.0, 0, 0, 2), 5),
            MISS
        ]
    );
}

#[cfg(feature = "rhi")]
#[test]
fn an_update_of_a_blas_and_of_a_tlas_moves_what_a_query_hits() {
    let Some(query) = Query::new("an_update_of_a_blas_and_of_a_tlas_moves_what_a_query_hits")
    else {
        return;
    };
    let updatable = BlasOptions::default()
        .with_allow_update(true)
        .with_preference(BuildPreference::FastBuild);
    let first = triangle(0.0, 1.0);
    let blas = query.blas(&[BlasGeometry::triangles(&first)], &updatable);
    let options = TlasOptions::default().with_allow_update(true);
    let tlas = query.tlas(&[Instance::new(&blas)], &options);
    let rays = [[0.25, 0.25], [2.25, 0.25], [2.25, 2.25]];
    assert_eq!(
        query.trace(&tlas, &rays, 0xFF),
        [hit(1.0, 0, 0, 0), MISS, MISS]
    );
    let second = triangle(2.0, 1.0);
    blas.update(&[BlasGeometry::triangles(&second)])
        .expect("the bottom-level structure updates");
    tlas.update(&[Instance::new(&blas)])
        .expect("the top-level structure updates");
    assert_eq!(
        query.trace(&tlas, &rays, 0xFF),
        [MISS, hit(1.0, 0, 0, 0), MISS]
    );
    let up = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 2.0],
        [0.0, 0.0, 1.0, 0.0],
    ];
    tlas.update(&[Instance::new(&blas).with_transform(up).with_id(4)])
        .expect("the top-level structure updates again");
    assert_eq!(
        query.trace(&tlas, &rays, 0xFF),
        [MISS, MISS, hit(1.0, 0, 0, 4)]
    );
}

#[cfg(feature = "rhi")]
#[test]
fn a_batch_traces_what_the_updates_right_before_it_wrote() -> slango::Result<()> {
    let Some(query) = Query::new("a_batch_traces_what_the_updates_right_before_it_wrote") else {
        return Ok(());
    };
    let device = &query.device;
    let updatable = BlasOptions::default().with_allow_update(true);
    let blas = query.blas(&[BlasGeometry::triangles(&triangle(0.0, 1.0))], &updatable);
    let options = TlasOptions::default().with_allow_update(true);
    let tlas = query.tlas(&[Instance::new(&blas)], &options);
    let busy = kernel(device, BUSY, "busy");
    let values = Buffer::<u32>::zeroed(device, 64)?;
    let origins = Buffer::from_slice(device, &[[2.25, 0.25, 0.0, 1.0_f32]])?;
    let distances = Buffer::<f32>::zeroed(device, 1)?;
    let ids = Buffer::<[u32; 4]>::zeroed(device, 1)?;

    busy.call().bind("values", &values).dispatch([64, 1, 1])?;
    for x in [4.0, 2.0] {
        blas.update(&[BlasGeometry::triangles(&triangle(x, 1.0))])?;
    }
    for id in [5, 6] {
        tlas.update(&[Instance::new(&blas).with_id(id)])?;
    }
    let mut batch = device.batch()?;
    query
        .kernel
        .call()
        .tlas("scene", &tlas)
        .bind("origins", &origins)
        .bind("distances", &distances)
        .bind("ids", &ids)
        .set("mask", 0xFF_u32)
        .record(&mut batch, [1, 1, 1])?;
    batch.submit()?;
    assert_eq!(distances.read()?, [1.0]);
    assert_eq!(ids.read()?, [[0, 0, 6, 0]]);
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_compacted_blas_and_tlas_are_hit_as_the_originals_are_and_compact_again() {
    let Some(query) = Query::new("a_compacted_blas_and_tlas_are_hit_as_the_originals_are") else {
        return;
    };
    let compactable = BlasOptions::default().with_allow_compaction(true);
    let (near, far) = (triangle(0.0, 1.0), triangle(2.0, 3.0));
    let blas = query.blas(
        &[
            BlasGeometry::triangles(&near),
            BlasGeometry::triangles(&far),
        ],
        &compactable,
    );
    let rays = [[0.25, 0.25], [2.25, 0.25], [5.0, 5.0]];
    let expected = [hit(1.0, 0, 0, 0), hit(3.0, 0, 1, 0), MISS];
    let original = query.alone(&blas);
    let compact = blas.compact().expect("the bottom-level structure compacts");
    let twice = compact.compact().expect("a compacted copy compacts again");
    for blas in [&compact, &twice] {
        assert_eq!(query.trace(&query.alone(blas), &rays, 0xFF), expected);
    }
    assert_eq!(query.trace(&original, &rays, 0xFF), expected);
    let options = TlasOptions::default().with_allow_compaction(true);
    let tlas = query.tlas(&[Instance::new(&compact).with_id(6)], &options);
    let compact_tlas = tlas.compact().expect("the top-level structure compacts");
    drop((tlas, compact, twice, blas));
    let expected = [hit(1.0, 0, 0, 6), hit(3.0, 0, 1, 6), MISS];
    assert_eq!(query.trace(&compact_tlas, &rays, 0xFF), expected);
    let again = compact_tlas
        .compact()
        .expect("a compacted copy compacts again");
    assert_eq!(query.trace(&again, &rays, 0xFF), expected);
}

#[cfg(feature = "rhi")]
#[test]
fn updates_of_a_compacted_blas_and_tlas_move_what_a_query_hits() {
    let Some(query) = Query::new("updates_of_a_compacted_blas_and_tlas_move_what_a_query_hits")
    else {
        return;
    };
    check_updates_of_compacted_structures(&query.device, |tlas, x| {
        assert_eq!(
            query.trace(tlas, &[[x + 0.25, 0.25], [2.25 - x, 0.25]], 0xFF),
            [hit(1.0, 0, 0, 3), MISS]
        );
    });
}

#[cfg(feature = "rhi")]
#[test]
fn a_tlas_keeps_a_dropped_blas_and_a_call_keeps_what_it_binds_until_the_read() {
    let Some(query) = Query::new("a_tlas_keeps_a_dropped_blas_and_a_call_keeps_what_it_binds")
    else {
        return;
    };
    let near = triangle(0.0, 1.0);
    let blas = query.blas(&[BlasGeometry::triangles(&near)], &BlasOptions::default());
    let tlas = query.alone(&blas);
    drop(blas);
    assert_eq!(
        query.trace(&tlas, &[[0.25, 0.25]], 0xFF),
        [hit(1.0, 0, 0, 0)]
    );
    let module = load(&query.device, TWO_KERNELS);
    let values = Buffer::<f32>::zeroed(&query.device, 1).expect("the values");
    module
        .kernel("query")
        .expect("the kernel `query`")
        .call()
        .tlas("scene", &tlas)
        .bind("values", &values)
        .dispatch([1, 1, 1])
        .expect("the query runs");
    drop((tlas, module));
    assert_eq!(values.read().expect("the values"), [1.0]);
}

#[cfg(feature = "rhi")]
#[test]
fn an_update_and_a_compaction_need_the_options_and_an_update_needs_the_shape_of_the_build() {
    let Some(query) = Query::new("an_update_and_a_compaction_need_the_options") else {
        return;
    };
    let near = triangle(0.0, 1.0);
    let geometry = [BlasGeometry::triangles(&near)];
    let fixed = query.blas(&geometry, &BlasOptions::default());
    assert_eq!(
        refused(fixed.update(&geometry), ErrorKind::InvalidArgument),
        "cannot update an acceleration structure: the bottom-level acceleration structure was built without `allow_update`"
    );
    assert_eq!(
        refused(fixed.compact(), ErrorKind::InvalidArgument),
        "cannot compact an acceleration structure: the bottom-level acceleration structure was built without `allow_compaction`"
    );
    let updatable = query.blas(&geometry, &BlasOptions::default().with_allow_update(true));
    assert_eq!(
        refused(
            updatable.update(&[BlasGeometry::triangles(&near).with_opaque(false)]),
            ErrorKind::InvalidArgument
        ),
        "cannot update an acceleration structure: the geometry 0 of the update differs in its opacity from that of the build of the bottom-level acceleration structure, and an update keeps the shape of the build"
    );
    let tlas = query.alone(&fixed);
    assert_eq!(
        refused(tlas.update(&[]), ErrorKind::InvalidArgument),
        "cannot update an acceleration structure: the top-level acceleration structure was built without `allow_update`"
    );
    assert_eq!(
        refused(tlas.compact(), ErrorKind::InvalidArgument),
        "cannot compact an acceleration structure: the top-level acceleration structure was built without `allow_compaction`"
    );
    let options = TlasOptions::default().with_allow_update(true);
    let updatable_tlas = query.tlas(&[Instance::new(&fixed)], &options);
    assert_eq!(
        refused(
            updatable_tlas.update(&[Instance::new(&fixed), Instance::new(&fixed)]),
            ErrorKind::InvalidArgument
        ),
        "cannot update an acceleration structure: the update has 2 instances, and the build of the top-level acceleration structure had 1"
    );
}

#[cfg(feature = "rhi")]
#[test]
fn a_build_refuses_bad_geometries_and_instances_before_any_work_reaches_the_device() {
    let Some(query) = Query::new("a_build_refuses_bad_geometries_and_instances") else {
        return;
    };
    let near = triangle(0.0, 1.0);
    assert_eq!(
        refused(
            Blas::new(
                &query.device,
                &[BlasGeometry::triangles(&near).with_indices(&[0, 1, 3])],
                &BlasOptions::default()
            ),
            ErrorKind::InvalidArgument
        ),
        "cannot build a bottom-level acceleration structure: the geometry 0 of the bottom-level acceleration structure has the index 3 at the position 2, past its 3 vertices"
    );
    assert_eq!(
        refused(
            Tlas::new(&query.device, &[], &TlasOptions::default()),
            ErrorKind::InvalidArgument
        ),
        "cannot build a top-level acceleration structure: the top-level acceleration structure has no instance"
    );
    let blas = query.blas(&[BlasGeometry::triangles(&near)], &BlasOptions::default());
    assert_eq!(
        refused(
            Tlas::new(
                &query.device,
                &[Instance::new(&blas).with_id(1 << 24)],
                &TlasOptions::default()
            ),
            ErrorKind::InvalidArgument
        ),
        "cannot build a top-level acceleration structure: the instance 0 of the top-level acceleration structure has the identifier 16777216 that it was given, and an identifier is below 2^24"
    );
    let other = device_on(AdapterSelection::Default);
    assert_eq!(
        refused(
            Tlas::new(&other, &[Instance::new(&blas)], &TlasOptions::default()),
            ErrorKind::InvalidArgument
        ),
        "cannot build a top-level acceleration structure: the instance 0 of the top-level acceleration structure names a bottom-level acceleration structure of another device"
    );
}

#[cfg(feature = "rhi")]
#[test]
fn a_call_refuses_a_missing_tlas_and_one_of_another_device() {
    let Some(query) = Query::new("a_call_refuses_a_missing_tlas_and_one_of_another_device") else {
        return;
    };
    let module = load(&query.device, TWO_KERNELS);
    let kernel = module.kernel("query").expect("the kernel `query`");
    let values = Buffer::<f32>::zeroed(&query.device, 1).expect("the values");
    assert_eq!(
        refused(
            kernel.call().bind("values", &values).dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument
        ),
        "cannot call a kernel: no acceleration structure is bound to the parameter `scene` of the kernel `query`"
    );
    let other = Query::new("a_call_refuses_a_missing_tlas_and_one_of_another_device")
        .expect("a second device of the same adapter");
    let near = triangle(0.0, 1.0);
    let blas = other.blas(&[BlasGeometry::triangles(&near)], &BlasOptions::default());
    let foreign = other.alone(&blas);
    assert_eq!(
        refused(
            kernel
                .call()
                .tlas("scene", &foreign)
                .bind("values", &values)
                .dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument
        ),
        "cannot call a kernel: the acceleration structure bound to the parameter `scene` of the kernel `query` belongs to another device"
    );
}

#[test]
fn a_render_pipeline_that_uses_an_acceleration_structure_is_unsupported() {
    let module = load(
        &device_on(AdapterSelection::Default),
        r#"
RaytracingAccelerationStructure scene;

[shader("vertex")]
float4 vsMain(float3 position : POSITION) : SV_Position { return float4(position, 1.0); }

[shader("fragment")]
float4 fsMain(float4 position : SV_Position) : SV_Target
{
    RayDesc ray = { float3(position.xy, 0.0), 0.0, float3(0.0, 0.0, 1.0), 10.0 };
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    q.Proceed();
    return q.CommittedStatus() == COMMITTED_NOTHING ? float4(0.0) : float4(1.0);
}
"#,
    );
    assert_eq!(
        refused(
            RenderPipeline::new(
                &module,
                "vsMain",
                "fsMain",
                &RenderPipelineOptions::default()
            ),
            ErrorKind::UnsupportedParameter
        ),
        "cannot create a render pipeline: for `vsMain` and `fsMain`, the fragment entry point `fsMain` uses the acceleration structure `scene`, and slango runs ray queries in compute kernels only"
    );
}

#[cfg(feature = "wgpu")]
#[test]
fn the_backend_wgpu_reports_no_ray_tracing_and_refuses_to_build_a_structure() {
    let device = device_on(AdapterSelection::Default);
    let support = device.ray_tracing_support();
    assert_eq!(
        (
            support.acceleration_structures(),
            support.pipelines(),
            support.ray_queries()
        ),
        (false, false, false)
    );
    let near = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    assert_eq!(
        refused(
            Blas::new(
                &device,
                &[BlasGeometry::triangles(&near)],
                &BlasOptions::default()
            ),
            ErrorKind::Unsupported
        ),
        "cannot build a bottom-level acceleration structure: ray tracing needs the feature `rhi` of slango, and this build has the feature `wgpu`"
    );
    assert_eq!(
        refused(
            Blas::new(&device, &[], &BlasOptions::default()),
            ErrorKind::InvalidArgument
        ),
        "cannot build a bottom-level acceleration structure: the bottom-level acceleration structure has no geometry"
    );
    assert_eq!(
        refused(
            Tlas::new(&device, &[], &TlasOptions::default()),
            ErrorKind::InvalidArgument
        ),
        "cannot build a top-level acceleration structure: the top-level acceleration structure has no instance"
    );
}

#[cfg(feature = "wgpu")]
#[test]
fn the_backend_wgpu_refuses_a_kernel_that_uses_an_acceleration_structure_and_keeps_the_others() {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, TWO_KERNELS);
    assert_eq!(
        refused(module.kernel("query"), ErrorKind::Unsupported),
        "cannot find a kernel: the kernel `query` uses the acceleration structure `scene`, and ray tracing needs the feature `rhi` of slango"
    );
    let values = slango::Buffer::<f32>::zeroed(&device, 1).expect("the values");
    module
        .kernel("fill")
        .expect("the kernel `fill`")
        .call()
        .bind("values", &values)
        .dispatch([1, 1, 1])
        .expect("the other kernel runs");
    assert_eq!(values.read().expect("the values"), [7.0]);
}

#[cfg(feature = "wgpu")]
#[test]
fn the_backend_wgpu_refuses_a_ray_tracing_pipeline_after_the_checks_of_its_lists() {
    let module = load(
        &device_on(AdapterSelection::Default),
        r#"
RWStructuredBuffer<float> values;

[shader("raygeneration")]
void rayGen() { values[DispatchRaysIndex().x] = 1.0; }
"#,
    );
    assert_eq!(
        refused(
            slango::RayTracingPipeline::builder(&module)
                .ray_generation("rayGen")
                .max_payload_size(4)
                .build(),
            ErrorKind::InvalidArgument
        ),
        "cannot create a ray tracing pipeline: the builder states no size of hit attributes, so call `max_attribute_size`"
    );
    assert_eq!(
        refused(
            slango::RayTracingPipeline::builder(&module)
                .ray_generation("rayGen")
                .max_payload_size(4)
                .max_attribute_size(8)
                .build(),
            ErrorKind::Unsupported
        ),
        "cannot create a ray tracing pipeline: ray tracing needs the feature `rhi` of slango, and this build has the feature `wgpu`"
    );
}

#[cfg(feature = "rhi")]
#[test]
fn a_dispatch_refuses_a_tlas_after_an_update_of_its_blas_until_the_tlas_updates() {
    let Some(query) =
        Query::new("a_dispatch_refuses_a_tlas_after_an_update_of_its_blas_until_the_tlas_updates")
    else {
        return;
    };
    let device = &query.device;
    let here = triangle(0.0, 1.0);
    let there = triangle(2.0, 1.0);
    let updatable = BlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let blas = query.blas(&[BlasGeometry::triangles(&here)], &updatable);
    let options = TlasOptions::default()
        .with_allow_update(true)
        .with_allow_compaction(true);
    let tlas = query.tlas(&[Instance::new(&blas)], &options);
    let compacted_blas = blas.compact().expect("the bottom-level structure compacts");
    let over_compacted = query.alone(&compacted_blas);
    let compacted = tlas.compact().expect("the top-level structure compacts");

    let origins = Buffer::from_slice(device, &[[2.25, 0.25, 0.0, 1.0_f32]]).expect("the origins");
    let distances = Buffer::<f32>::zeroed(device, 1).expect("the distances");
    let ids = Buffer::<[u32; 4]>::zeroed(device, 1).expect("the ids");
    let mut call = query.kernel.call();
    call.tlas("scene", &tlas)
        .bind("origins", &origins)
        .bind("distances", &distances)
        .bind("ids", &ids)
        .set("mask", 0xFF_u32);
    call.dispatch([1, 1, 1]).expect("the structure is current");
    blas.clone()
        .update(&[BlasGeometry::triangles(&there)])
        .expect("the bottom-level structure updates");
    let stale =
        "the acceleration structure bound to the parameter `scene` of the kernel `query` is stale";
    let message = refused(call.dispatch([1, 1, 1]), ErrorKind::InvalidArgument);
    assert!(message.contains(stale), "{message}");

    tlas.update(&[Instance::new(&blas)])
        .expect("the top-level structure updates");
    call.dispatch([1, 1, 1]).expect("the structure is current");
    let rays = [[0.25, 0.25], [2.25, 0.25]];
    assert_eq!(query.trace(&tlas, &rays, 0xFF), [MISS, hit(1.0, 0, 0, 0)]);
    assert_eq!(
        query.trace(&over_compacted, &rays, 0xFF),
        [hit(1.0, 0, 0, 0), MISS]
    );
    call.tlas("scene", &compacted);
    let message = refused(call.dispatch([1, 1, 1]), ErrorKind::InvalidArgument);
    assert!(message.contains(stale), "{message}");

    tlas.update(&[Instance::new(&compacted_blas)])
        .expect("an update may name another bottom-level structure");
    assert_eq!(query.trace(&tlas, &rays, 0xFF), [hit(1.0, 0, 0, 0), MISS]);
}
