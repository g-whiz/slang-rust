//! The tests of geometries of spheres and of linear swept spheres, with
//! checks that the tests of OptiX share.
//!
//! The scene has two spheres, at (0, 0, 3) with the radius 1 and at
//! (5, 0, 3) with the radius 2, and one strand of two segments through
//! (0, 5, 3), (4, 5, 3), and (8, 5, 3) with the radii 0.5, 0.5, and 1.5. The
//! pipeline traces one ray along +z from each origin at z = -1 and writes 12
//! values for each ray: the distance or -1 for a miss, the index of the
//! primitive, whether the shader sees a sphere, whether it sees a linear swept
//! sphere, and the centre and the radius of each end of the primitive, where a
//! sphere has only one.

use std::io::Write as _;

use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputLinearSweptSpheres, AccelerationStructureBuildInputSpheres,
    AccelerationStructureBuildInputs, AccelerationStructureInstanceDesc, AccelerationStructureKind,
    BuiltInIntersection, CommandEncoder, Device, ErrorKind, HitGroupDesc, LinearSweptSpheresData,
    LinearSweptSpheresIndexingMode, Operation, RayTracingPipeline, RayTracingPipelineDesc,
    RayTracingPipelineFlags, RayTracingSizes, ShaderObject, ShaderTable, ShaderTableDesc,
    SphereData, SphereVertices,
};

#[cfg(feature = "optix")]
use slang_rhi::{
    AccelerationStructureBuildDesc, AccelerationStructureCopyMode, LinearSweptSpheresEndCaps,
};

use super::{
    IDENTITY, PIPELINE_NEEDS, assert_refused, build, input_buffer, pipeline_and_table_of, portable,
    set_scene, top_level,
};
#[cfg(feature = "optix")]
use super::{create, scratch, update};
#[cfg(feature = "optix")]
use crate::common::submit;
use crate::common::{
    bindless_device, bytes, float_buffer, link_all, ray_tracing_device, read, record, record_rays,
    run_rays, set_buffer, shader_buffer,
};

/// The program that traces the scene.
///
/// Its payload is padded to the 64 bytes that Slang passes to OptiX for a
/// payload of more than 32 bytes.
pub(crate) const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    float4 hit : read(caller) : write(caller, closesthit);
    float4 first : read(caller) : write(caller, closesthit);
    float4 second : read(caller, closesthit) : write(caller, closesthit);
    float4 padding : read(caller) : write(caller);
};

StructuredBuffer<float> origins;
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;

[shader("raygeneration")]
void rayGen()
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray;
    ray.Origin = float3(origins[index * 2], origins[index * 2 + 1], -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    Payload payload;
    payload.hit = float4(-1.0, -1.0, 0.0, 0.0);
    payload.first = float4(0.0, 0.0, 0.0, 0.0);
    payload.second = float4(0.0, 0.0, 0.0, 0.0);
    payload.padding = float4(0.0, 0.0, 0.0, 0.0);
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    for (uint i = 0; i < 4; i++)
    {
        results[index * 12 + i] = payload.hit[i];
        results[index * 12 + 4 + i] = payload.first[i];
        results[index * 12 + 8 + i] = payload.second[i];
    }
}

[shader("miss")]
void miss(inout Payload payload)
{
}

float4 hitValues()
{
    return float4(RayTCurrent(), float(PrimitiveIndex()), IsSphereHit() ? 1.0 : 0.0, IsLssHit() ? 1.0 : 0.0);
}

[shader("closesthit")]
void sphereHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.hit = hitValues();
    payload.first = GetSpherePositionAndRadius();
}

[shader("closesthit")]
void strandHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.hit = hitValues();
    float2x4 ends = GetLssPositionsAndRadii();
    payload.first = ends[0];
    payload.second = ends[1];
}
"#;

/// The entry points of [`PROGRAM`].
pub(crate) const ENTRY_POINTS: [&str; 4] = ["rayGen", "miss", "sphereHit", "strandHit"];

const CENTRES: [[f32; 3]; 2] = [[0.0, 0.0, 3.0], [5.0, 0.0, 3.0]];
const RADII: [f32; 2] = [1.0, 2.0];
const STRAND: [[f32; 3]; 3] = [[0.0, 5.0, 3.0], [4.0, 5.0, 3.0], [8.0, 5.0, 3.0]];
const STRAND_RADII: [f32; 3] = [0.5, 0.5, 1.5];

/// The origins of the rays in x and y, with the distance of the hit. The ray
/// at x = 0.6 hits its sphere where z = 3 - 0.8, the one at x = -0.3 hits the
/// cap of the strand where z = 3 - 0.4, and the one at x = 6 hits the cone
/// around the spheres of the second segment, whose radius grows by 1/4 for
/// each unit, at the distance 1 / sqrt(1 - 1/16) from the axis.
const RAYS: [([f32; 2], f32); 7] = [
    ([0.0, 0.0], 3.0),
    ([0.6, 0.0], 3.2),
    ([5.0, 0.0], 2.0),
    ([2.0, 5.0], 3.5),
    ([-0.3, 5.0], 3.6),
    ([6.0, 5.0], 2.967_204_4),
    ([100.0, 0.0], -1.0),
];

fn end(centre: [f32; 3], radius: f32) -> [f32; 4] {
    [centre[0], centre[1], centre[2], radius]
}

/// The values that each ray of [`RAYS`] writes.
fn expected() -> Vec<[f32; 12]> {
    let sphere = |primitive: u8| {
        let index = usize::from(primitive);
        (
            [f32::from(primitive), 1.0, 0.0],
            [end(CENTRES[index], RADII[index]), [0.0; 4]],
        )
    };
    let segment = |primitive: u8| {
        let index = usize::from(primitive);
        (
            [f32::from(primitive), 0.0, 1.0],
            [
                end(STRAND[index], STRAND_RADII[index]),
                end(STRAND[index + 1], STRAND_RADII[index + 1]),
            ],
        )
    };
    let hits = [
        sphere(0),
        sphere(0),
        sphere(1),
        segment(0),
        segment(0),
        segment(1),
        ([-1.0, 0.0, 0.0], [[0.0; 4]; 2]),
    ];
    RAYS.iter()
        .zip(hits)
        .map(|((_, distance), (hit, ends))| {
            let mut values = [0.0; 12];
            values[0] = *distance;
            values[1..4].copy_from_slice(&hit);
            values[4..].copy_from_slice(ends.as_flattened());
            values
        })
        .collect()
}

fn pipeline_and_table(device: &Device) -> (RayTracingPipeline, ShaderTable) {
    pipeline_and_table_from(
        device,
        ("spheres", PROGRAM),
        RayTracingPipelineFlags::SPHERES | RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
    )
}

/// The pipeline of the module `name` with the entry points of [`PROGRAM`] and
/// the flags `flags`, with its shader table.
fn pipeline_and_table_from(
    device: &Device,
    (name, source): (&str, &str),
    flags: RayTracingPipelineFlags,
) -> (RayTracingPipeline, ShaderTable) {
    let linked = link_all(device.slang_session(), name, source, &ENTRY_POINTS);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let groups = [
        HitGroupDesc::new("spheres")
            .with_closest_hit("sphereHit")
            .with_built_in_intersection(BuiltInIntersection::Spheres),
        HitGroupDesc::new("strands")
            .with_closest_hit("strandHit")
            .with_built_in_intersection(BuiltInIntersection::LinearSweptSpheres),
    ];
    let sizes = RayTracingSizes {
        max_payload_size: 64,
        max_attribute_size: 8,
    };
    pipeline_and_table_of(
        device,
        &program,
        &RayTracingPipelineDesc::new(&groups, sizes).with_flags(flags),
        &ShaderTableDesc::new(&["rayGen"])
            .with_miss(&["miss"])
            .with_hit_groups(&["spheres", "strands"]),
    )
}

/// Builds the bottom-level structure of `inputs`.
fn bottom(device: &Device, inputs: AccelerationStructureBuildInputs<'_>) -> AccelerationStructure {
    let queue = device.queue().expect("the device has a queue");
    build(
        device,
        &queue,
        inputs,
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::empty(),
    )
    .0
}

/// Builds the top-level structure of the spheres with the hit group 0 and of
/// the strand with the hit group 1.
fn scene(
    device: &Device,
    spheres: &AccelerationStructureBuildInputSpheres<'_>,
    strand: &AccelerationStructureBuildInputLinearSweptSpheres<'_>,
) -> AccelerationStructure {
    let spheres = bottom(
        device,
        AccelerationStructureBuildInputs::Spheres(std::slice::from_ref(spheres)),
    );
    let strand = bottom(
        device,
        AccelerationStructureBuildInputs::LinearSweptSpheres(std::slice::from_ref(strand)),
    );
    let instances = device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(&spheres, IDENTITY),
            AccelerationStructureInstanceDesc::new(&strand, IDENTITY).with_hit_group_offset(1),
        ])
        .expect("slang-rhi creates the instance buffer");
    let queue = device.queue().expect("the device has a queue");
    top_level(
        device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    )
}

fn sphere_data(device: &Device) -> SphereData {
    SphereData::new(device, &CENTRES, &RADII).expect("the crate creates the data")
}

fn strand_data(device: &Device, mode: LinearSweptSpheresIndexingMode) -> LinearSweptSpheresData {
    LinearSweptSpheresData::new(device, &STRAND, &STRAND_RADII, &[0, 1], mode)
        .expect("the crate creates the data")
}

/// Traces [`RAYS`] against `scene` and returns the values of each.
fn trace_rays(
    device: &Device,
    (pipeline, table): (&RayTracingPipeline, &ShaderTable),
    scene: &AccelerationStructure,
) -> Vec<[f32; 12]> {
    let queue = device.queue().expect("the device has a queue");
    let encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    trace_rays_with(device, encoder, (pipeline, table), |root| {
        set_scene(root, scene)
    })
}

/// Traces [`RAYS`] with `encoder` against the scene that `set` sets, and
/// returns the values of each.
fn trace_rays_with(
    device: &Device,
    encoder: CommandEncoder,
    (pipeline, table): (&RayTracingPipeline, &ShaderTable),
    set: impl FnOnce(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
) -> Vec<[f32; 12]> {
    let origins: Vec<f32> = RAYS.iter().flat_map(|(origin, _)| *origin).collect();
    let origins = shader_buffer(device, &bytes(&origins));
    let results = float_buffer(device, &[7.0; 12 * RAYS.len()]);
    let queue = device.queue().expect("the device has a queue");
    let count = u32::try_from(RAYS.len()).expect("a few rays");
    run_rays(
        &queue,
        encoder,
        (pipeline, table, 0),
        [count, 1, 1],
        |root| {
            set_buffer(root, "origins", &origins)?;
            set_buffer(root, "results", &results)?;
            set(root)
        },
    );
    let results = read(device, &results);
    let _ignored = writeln!(std::io::stderr(), "the rays wrote {results:?}");
    results.as_chunks::<12>().0.to_vec()
}

/// Traces [`RAYS`] against `scene` and asserts the values of each.
fn assert_rays(
    device: &Device,
    pipeline_and_table: (&RayTracingPipeline, &ShaderTable),
    scene: &AccelerationStructure,
) {
    assert_values(&trace_rays(device, pipeline_and_table, scene));
}

/// Asserts the values `results` of each of [`RAYS`].
fn assert_values(results: &[[f32; 12]]) {
    for (ray, (actual, expected)) in results.iter().zip(expected()).enumerate() {
        for (value, target) in actual.iter().zip(expected) {
            assert!(
                (value - target).abs() < 1e-3,
                "ray {ray}: {actual:?}, expected {expected:?}"
            );
        }
    }
}

/// Asserts the hits of the spheres and the strand from host data, and that
/// raw buffers with other layouts give the same.
#[expect(
    unsafe_code,
    reason = "the unsafe constructors take the raw buffers whose geometry the test traces"
)]
pub(crate) fn assert_geometry_hits(device: &Device) {
    let (pipeline, table) = pipeline_and_table(device);
    let spheres = sphere_data(device);
    let strand = strand_data(device, LinearSweptSpheresIndexingMode::Successive);
    let from_data = scene(
        device,
        &AccelerationStructureBuildInputSpheres::from_data(&spheres),
        &AccelerationStructureBuildInputLinearSweptSpheres::from_data(&strand),
    );
    drop((spheres, strand));
    assert_rays(device, (&pipeline, &table), &from_data);

    let interleaved: Vec<f32> = std::iter::once(9.0)
        .chain(
            CENTRES
                .iter()
                .zip(RADII)
                .flat_map(|(centre, radius)| end(*centre, radius)),
        )
        .collect();
    let interleaved = input_buffer(device, &interleaved);
    let positions = input_buffer(device, STRAND.as_flattened());
    let radii = input_buffer(device, &STRAND_RADII);
    let indices = input_buffer(device, &[f32::from_bits(0), f32::from_bits(1)]);
    // SAFETY: no build uses the spheres before they have both layouts below.
    let records = unsafe { SphereVertices::new(&interleaved, &interleaved, 2) };
    // SAFETY: a finite centre starts each of the two records of 16 bytes after
    // the first value, and nothing writes the buffer.
    let records = unsafe { records.with_position_layout(4, 16) };
    // SAFETY: a radius above 0 ends each of the two records, and nothing
    // writes the buffer.
    let records = unsafe { records.with_radius_layout(16, 16) };
    // SAFETY: the buffers hold the three finite centres and the three radii
    // above 0 of the strand, and nothing writes them.
    let vertices = unsafe { SphereVertices::new(&positions, &radii, 3) };
    // SAFETY: `indices` holds 0 and 1, and the vertices 1 and 2 follow them,
    // and nothing writes the buffer.
    let raw_strand = unsafe {
        AccelerationStructureBuildInputLinearSweptSpheres::new(
            vertices,
            &indices,
            2,
            LinearSweptSpheresIndexingMode::Successive,
        )
    };
    let from_buffers = scene(
        device,
        &AccelerationStructureBuildInputSpheres::new(records),
        &raw_strand,
    );
    assert_rays(device, (&pipeline, &table), &from_buffers);
}

/// Asserts that a submission refuses rays of a pipeline without flags against
/// spheres and against a strand, with the name of each flag.
pub(crate) fn assert_a_pipeline_without_the_flag_is_refused(device: &Device) {
    let queue = device.queue().expect("the device has a queue");
    let (pipeline, table) = portable::pipeline_and_table(device);
    let origins = shader_buffer(device, &[0; 12]);
    let results = float_buffer(device, &[7.0; 6]);
    let spheres = sphere_data(device);
    let strand = strand_data(device, LinearSweptSpheresIndexingMode::Successive);
    let geometry = [AccelerationStructureBuildInputSpheres::from_data(&spheres)];
    let strands = [AccelerationStructureBuildInputLinearSweptSpheres::from_data(&strand)];
    for (inputs, flag) in [
        (
            AccelerationStructureBuildInputs::Spheres(&geometry),
            "SPHERES",
        ),
        (
            AccelerationStructureBuildInputs::LinearSweptSpheres(&strands),
            "LINEAR_SWEPT_SPHERES",
        ),
    ] {
        let bottom = bottom(device, inputs);
        let instances = super::one_instance(device, &bottom, 0);
        let top = top_level(
            device,
            &queue,
            &instances,
            AccelerationStructureBuildFlags::empty(),
        );
        let commands = record(&queue, |encoder| {
            record_rays(encoder, (&pipeline, &table, 0), [1, 1, 1], |root| {
                portable::set_trace(root, (&origins, &results), &top, (0xFF, 0))
            });
        });
        let error = queue.submit([commands]).expect_err(flag);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), Operation::Submit, "{error}");
        assert!(error.to_string().contains(flag), "{error}");
    }
    assert_eq!(read(device, &results), [7.0; 6]);
}

/// Asserts that a size query on OptiX refuses the indexing mode and the end
/// caps that it does not take.
#[cfg(feature = "optix")]
pub(crate) fn assert_optix_refuses_the_other_forms(device: &Device) {
    let list = strand_data(device, LinearSweptSpheresIndexingMode::List);
    let successive = strand_data(device, LinearSweptSpheresIndexingMode::Successive);
    for (geometry, fragment) in [
        (
            AccelerationStructureBuildInputLinearSweptSpheres::from_data(&list),
            "Successive",
        ),
        (
            AccelerationStructureBuildInputLinearSweptSpheres::from_data(&successive)
                .with_end_caps(LinearSweptSpheresEndCaps::None),
            "Chained",
        ),
    ] {
        let error = assert_refused(
            device.acceleration_structure_sizes(
                &AccelerationStructureBuildInputs::LinearSweptSpheres(&[geometry]),
                AccelerationStructureBuildFlags::empty(),
            ),
            ErrorKind::Unsupported,
            Operation::GetAccelerationStructureSizes,
            fragment,
        );
        assert!(error.to_string().contains(fragment), "{error}");
    }
}

/// A geometry of the scene in a bottom-level structure of its own.
#[cfg(feature = "optix")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Geometry {
    Spheres,
    Strand,
}

#[cfg(feature = "optix")]
impl Geometry {
    /// Calls `run` with the build inputs of the geometry, moved by `z` along
    /// +z.
    fn with_inputs<R>(
        self,
        device: &Device,
        z: f32,
        run: impl FnOnce(AccelerationStructureBuildInputs<'_>) -> R,
    ) -> R {
        let moved = |[x, y, depth]: [f32; 3]| [x, y, depth + z];
        match self {
            Self::Spheres => {
                let data = SphereData::new(device, &CENTRES.map(moved), &RADII)
                    .expect("the crate creates the data");
                run(AccelerationStructureBuildInputs::Spheres(&[
                    AccelerationStructureBuildInputSpheres::from_data(&data),
                ]))
            }
            Self::Strand => {
                let data = LinearSweptSpheresData::new(
                    device,
                    &STRAND.map(moved),
                    &STRAND_RADII,
                    &[0, 1],
                    LinearSweptSpheresIndexingMode::Successive,
                )
                .expect("the crate creates the data");
                run(AccelerationStructureBuildInputs::LinearSweptSpheres(&[
                    AccelerationStructureBuildInputLinearSweptSpheres::from_data(&data),
                ]))
            }
        }
    }

    /// Asserts the distance of each of [`RAYS`] against `bottom`, which holds
    /// only this geometry, at its place in the scene.
    fn assert_distances(self, device: &Device, bottom: &AccelerationStructure) {
        let (hit_group, rays) = match self {
            Self::Spheres => (0, 0..3),
            Self::Strand => (1, 3..6),
        };
        let instances = device
            .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(bottom, IDENTITY)
                .with_hit_group_offset(hit_group)])
            .expect("slang-rhi creates the instance buffer");
        let queue = device.queue().expect("the device has a queue");
        let top = top_level(
            device,
            &queue,
            &instances,
            AccelerationStructureBuildFlags::empty(),
        );
        let (pipeline, table) = pipeline_and_table(device);
        let results = trace_rays(device, (&pipeline, &table), &top);
        assert_eq!(results.len(), RAYS.len());
        for (ray, (values, (_, distance))) in results.iter().zip(RAYS).enumerate() {
            let expected = if rays.contains(&ray) { distance } else { -1.0 };
            assert!(
                (values[0] - expected).abs() < 1e-3,
                "ray {ray} of {self:?}: {values:?}, expected the distance {expected}"
            );
        }
    }
}

/// Asserts the distances of rays against `geometry` in a structure that was
/// built for a fast trace.
#[cfg(feature = "optix")]
pub(crate) fn assert_hits_after_a_build_for_fast_trace(device: &Device, geometry: Geometry) {
    let queue = device.queue().expect("the device has a queue");
    let (bottom, _) = geometry.with_inputs(device, 0.0, |inputs| {
        build(
            device,
            &queue,
            inputs,
            AccelerationStructureKind::BottomLevel,
            AccelerationStructureBuildFlags::PREFER_FAST_TRACE,
        )
    });
    geometry.assert_distances(device, &bottom);
}

/// Asserts the distances of rays against `geometry` in a structure that was
/// built 1 further along +z and then updated to the place of the scene.
#[cfg(feature = "optix")]
pub(crate) fn assert_hits_after_an_update(device: &Device, geometry: Geometry) {
    let queue = device.queue().expect("the device has a queue");
    let (bottom, sizes) = geometry.with_inputs(device, 1.0, |inputs| {
        build(
            device,
            &queue,
            inputs,
            AccelerationStructureKind::BottomLevel,
            AccelerationStructureBuildFlags::ALLOW_UPDATE,
        )
    });
    let update_scratch = scratch(device, sizes.update_scratch_size());
    geometry.with_inputs(device, 0.0, |inputs| {
        update(&queue, &bottom, inputs, &update_scratch);
    });
    geometry.assert_distances(device, &bottom);
}

/// Asserts the distances of rays against `geometry` in the compacted copy of
/// its structure.
#[cfg(feature = "optix")]
pub(crate) fn assert_hits_after_a_compaction(device: &Device, geometry: Geometry) {
    let queue = device.queue().expect("the device has a queue");
    let kind = AccelerationStructureKind::BottomLevel;
    let flags = AccelerationStructureBuildFlags::ALLOW_COMPACTION;
    let query = device
        .create_compacted_size_query()
        .expect("slang-rhi creates the query");
    let source = geometry.with_inputs(device, 0.0, |inputs| {
        let (source, _, build_scratch) = create(device, &inputs, kind, flags);
        submit(&queue, |encoder| {
            encoder
                .build_acceleration_structure(
                    &AccelerationStructureBuildDesc::new(&source, inputs, &build_scratch)
                        .with_flags(flags)
                        .with_compacted_size_query(&query),
                )
                .expect("the build with the query records");
        });
        source
    });
    let size = query
        .read()
        .expect("the query reads")
        .expect("the device has run the build");
    let compact = device
        .create_acceleration_structure(kind, size, flags)
        .expect("slang-rhi creates the structure");
    submit(&queue, |encoder| {
        encoder
            .copy_acceleration_structure(&compact, &source, AccelerationStructureCopyMode::Compact)
            .expect("the copy records");
    });
    drop(source);
    geometry.assert_distances(device, &compact);
}

/// Prints that the test `test` skips without spheres, and returns whether
/// `device` has both kinds of geometry.
fn has_spheres(test: &str, device: &Device) -> bool {
    let offered = device.info().spheres() && device.info().linear_swept_spheres();
    if !offered {
        let _ignored = writeln!(
            std::io::stderr(),
            "slang-rhi test of spheres skipped: {test} needs spheres and linear swept spheres, which {} lacks",
            device.info().adapter_name()
        );
    }
    offered
}

#[test]
fn rays_hit_spheres_and_strands_at_the_computed_distances() {
    let test = "rays_hit_spheres_and_strands_at_the_computed_distances";
    let Some((device, messages)) = ray_tracing_device(test, PIPELINE_NEEDS) else {
        return;
    };
    if has_spheres(test, &device) {
        assert_geometry_hits(&device);
        assert_eq!(messages.errors(), []);
    }
}

#[test]
fn rays_hit_spheres_and_strands_of_a_structure_that_they_reach_through_a_handle() {
    let test = "rays_hit_spheres_and_strands_of_a_structure_that_they_reach_through_a_handle";
    let Some((device, messages)) = bindless_device(test, PIPELINE_NEEDS) else {
        return;
    };
    if !has_spheres(test, &device) {
        return;
    }
    let spheres = sphere_data(&device);
    let strand = strand_data(&device, LinearSweptSpheresIndexingMode::Successive);
    let scene = scene(
        &device,
        &AccelerationStructureBuildInputSpheres::from_data(&spheres),
        &AccelerationStructureBuildInputLinearSweptSpheres::from_data(&strand),
    );
    let mut table = device
        .create_resource_table()
        .expect("the device creates a table");
    let handle = table
        .add_acceleration_structure(&scene)
        .expect("the structure joins the table");
    let source = PROGRAM.replace(
        "RaytracingAccelerationStructure scene;",
        "uniform DescriptorHandle<RaytracingAccelerationStructure> scene;",
    );
    let queue = device.queue().expect("the device has a queue");
    let encoder = || {
        let mut encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        encoder
    };
    let set = |root: &mut ShaderObject<'_>| {
        let offset = root.offset_of("scene")?;
        root.set_descriptor_handle(offset, &handle)
    };
    let both = RayTracingPipelineFlags::SPHERES | RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES;
    let (pipeline, shaders) = pipeline_and_table_from(&device, ("spheresByHandle", &source), both);
    let results = trace_rays_with(&device, encoder(), (&pipeline, &shaders), set);
    assert_values(&results);

    let origins = shader_buffer(&device, &[0; 8]);
    let results = float_buffer(&device, &[7.0; 12]);
    let (pipeline, shaders) = pipeline_and_table_from(
        &device,
        ("spheresWithoutFlag", &source),
        RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
    );
    let mut encoder = encoder();
    record_rays(&mut encoder, (&pipeline, &shaders, 0), [1, 1, 1], |root| {
        set_buffer(root, "origins", &origins)?;
        set_buffer(root, "results", &results)?;
        set(root)
    });
    let error = assert_refused(
        queue.submit([encoder.finish().expect("the encoder finishes")]),
        ErrorKind::InvalidArgument,
        Operation::Submit,
        "a pipeline without the flag of spheres",
    );
    assert!(error.to_string().contains("flags SPHERES,"), "{error}");
    assert_eq!(messages.errors(), []);
}

#[test]
fn rays_of_a_pipeline_without_the_flag_of_spheres_or_strands_are_refused() {
    let test = "rays_of_a_pipeline_without_the_flag_of_spheres_or_strands_are_refused";
    let Some((device, messages)) = ray_tracing_device(test, PIPELINE_NEEDS) else {
        return;
    };
    if has_spheres(test, &device) {
        assert_a_pipeline_without_the_flag_is_refused(&device);
        assert_eq!(messages.errors(), []);
    }
}

#[test]
#[expect(
    unsafe_code,
    reason = "the unsafe constructors take the raw buffers whose geometry the test sizes"
)]
fn each_use_of_spheres_and_strands_without_their_feature_is_unsupported() {
    let test = "each_use_of_spheres_and_strands_without_their_feature_is_unsupported";
    let Some((device, messages)) = ray_tracing_device(test, PIPELINE_NEEDS) else {
        return;
    };
    let info = device.info();
    let buffer = input_buffer(&device, &[0.0; 12]);
    // SAFETY: `buffer` holds a finite centre and a radius of 0 at the offset
    // 0, and nothing writes it.
    let vertices = unsafe { SphereVertices::new(&buffer, &buffer, 1) };
    let spheres = [AccelerationStructureBuildInputSpheres::new(vertices)];
    // SAFETY: `buffer` holds two finite centres and two radii of 0, and
    // nothing writes it.
    let ends = unsafe { SphereVertices::new(&buffer, &buffer, 2) };
    // SAFETY: the first four bytes of `buffer` are the index 0, which the
    // vertex 1 follows, and nothing writes it.
    let strands = unsafe {
        [AccelerationStructureBuildInputLinearSweptSpheres::new(
            ends,
            &buffer,
            1,
            LinearSweptSpheresIndexingMode::Successive,
        )]
    };
    let sizes = |inputs| {
        device
            .acceleration_structure_sizes(&inputs, AccelerationStructureBuildFlags::empty())
            .map(drop)
    };
    for (offered, feature, created, creation, sized) in [
        (
            info.spheres(),
            "AccelerationStructureSpheres",
            SphereData::new(&device, &CENTRES, &RADII).map(drop),
            Operation::CreateSphereData,
            sizes(AccelerationStructureBuildInputs::Spheres(&spheres)),
        ),
        (
            info.linear_swept_spheres(),
            "AccelerationStructureLinearSweptSpheres",
            LinearSweptSpheresData::new(
                &device,
                &STRAND,
                &STRAND_RADII,
                &[0, 1],
                LinearSweptSpheresIndexingMode::Successive,
            )
            .map(drop),
            Operation::CreateLinearSweptSpheresData,
            sizes(AccelerationStructureBuildInputs::LinearSweptSpheres(
                &strands,
            )),
        ),
    ] {
        if offered {
            created.expect(feature);
            sized.expect(feature);
            continue;
        }
        for (result, operation) in [
            (created, creation),
            (sized, Operation::GetAccelerationStructureSizes),
        ] {
            let error = assert_refused(result, ErrorKind::Unsupported, operation, feature);
            assert!(
                error.to_string().contains(&format!("feature {feature},")),
                "{error}"
            );
        }
    }
    assert_eq!(messages.errors(), []);
}
