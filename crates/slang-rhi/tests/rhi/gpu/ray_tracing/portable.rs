//! A ray tracing program that runs on every device with ray tracing
//! pipelines, OptiX on CUDA included, and the tests that run it on Vulkan
//! and Direct3D 12. The tests of OptiX run the same functions on a CUDA
//! device and expect the same results, so the instance record of each device
//! gives the same identifier, mask, offset of the hit group, and flags.
//!
//! The program names no entry point `main`, which slang-rhi does not find on
//! CUDA.
//!
//! Each ray writes six values: four values of its hit or miss, the facing of
//! a triangle hit, 1 for the front and -1 for the back, and 1 when an any-hit
//! entry point ran. A triangle hit writes 1, the instance identifier, and the
//! barycentrics. A box hit writes 2, the identifier, the distance 2, and 8
//! when the eight attributes of 32 bytes arrived in order. A miss writes 10
//! from the miss record of an even ray index and 20 from that of an odd one,
//! whose 15 the second of two callable records raises by 5, while the first
//! would raise it by 100.
//!
//! A second ray generation entry point traces nothing and writes the width of
//! the dispatch for the last ray of each row.

use std::io::Write as _;

use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputs,
    AccelerationStructureGeometryFlags, AccelerationStructureInstanceDesc,
    AccelerationStructureInstanceFlags, AccelerationStructureKind, Buffer, Device, ErrorKind,
    HitGroupDesc, Operation, RayTracingPipeline, RayTracingPipelineDesc, RayTracingPipelineFlags,
    RayTracingSizes, ShaderObject, ShaderTable, ShaderTableDesc,
};

use super::{
    IDENTITY, PIPELINE_NEEDS, TRIANGLE, assert_hits, assert_refused, boxes, build, input_buffer,
    set_scene, top_level, translation, triangle,
};
use crate::common::{
    float_buffer, link_all, ray_tracing_device, read, run_rays, set_buffer, shader_buffer,
};

const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    float4 value : read(caller) : write(caller, closesthit, miss);
    float face : read(caller, closesthit) : write(caller, closesthit);
    float anyHit : read(caller) : write(caller, anyhit);
};

struct BoxAttributes
{
    float4 first;
    float4 second;
};

struct CallableData
{
    float value;
};

StructuredBuffer<float> origins;
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;
uniform uint mask;
uniform uint flags;

[shader("raygeneration")]
void rayGen()
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray;
    ray.Origin = float3(origins[index * 3], origins[index * 3 + 1], origins[index * 3 + 2]);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    Payload payload;
    payload.value = float4(-1.0, -1.0, -1.0, -1.0);
    payload.face = 0.0;
    payload.anyHit = 0.0;
    TraceRay(scene, flags, mask, 0, 1, index & 1, ray, payload);
    results[index * 6] = payload.value.x;
    results[index * 6 + 1] = payload.value.y;
    results[index * 6 + 2] = payload.value.z;
    results[index * 6 + 3] = payload.value.w;
    results[index * 6 + 4] = payload.face;
    results[index * 6 + 5] = payload.anyHit;
}

[shader("raygeneration")]
void rayGenLaunch()
{
    uint2 index = DispatchRaysIndex().xy;
    uint2 size = DispatchRaysDimensions().xy;
    if (index.x == size.x - 1)
    {
        results[index.y] = float(size.x);
    }
}

[shader("miss")]
void missEven(inout Payload payload)
{
    payload.value = float4(10.0, 0.0, 0.0, 0.0);
}

[shader("miss")]
void missOdd(inout Payload payload)
{
    CallableData data;
    data.value = 15.0;
    CallShader(1, data);
    payload.value = float4(data.value, 0.0, 0.0, 0.0);
}

[shader("callable")]
void addHundred(inout CallableData data)
{
    data.value = data.value + 100.0;
}

[shader("callable")]
void addFive(inout CallableData data)
{
    data.value = data.value + 5.0;
}

[shader("closesthit")]
void triangleHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(1.0, float(InstanceID()), attributes.barycentrics.x, attributes.barycentrics.y);
    payload.face = HitKind() == HIT_KIND_TRIANGLE_FRONT_FACE ? 1.0 : -1.0;
}

[shader("anyhit")]
void triangleAnyHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.anyHit = 1.0;
}

[shader("intersection")]
void boxIntersect()
{
    BoxAttributes attributes;
    attributes.first = float4(1.0, 2.0, 3.0, 4.0);
    attributes.second = float4(5.0, 6.0, 7.0, 8.0);
    ReportHit(2.0, 0, attributes);
}

[shader("closesthit")]
void boxHit(inout Payload payload, in BoxAttributes attributes)
{
    bool ordered = all(attributes.first == float4(1.0, 2.0, 3.0, 4.0))
        && all(attributes.second == float4(5.0, 6.0, 7.0, 8.0));
    payload.value = float4(2.0, float(InstanceID()), RayTCurrent(), ordered ? 8.0 : -1.0);
}
"#;

/// The entry points of [`PROGRAM`].
const ENTRY_POINTS: [&str; 10] = [
    "rayGen",
    "rayGenLaunch",
    "missEven",
    "missOdd",
    "addHundred",
    "addFive",
    "triangleHit",
    "triangleAnyHit",
    "boxIntersect",
    "boxHit",
];

/// The size in bytes of the payload of [`PROGRAM`], a `float4` and two
/// `float` values, which its `float4` field rounds up to a multiple of 16
/// bytes.
const PAYLOAD_SIZE: u32 = 32;

/// The size in bytes of the attributes of a box hit of [`PROGRAM`], the
/// largest that the crate accepts.
const ATTRIBUTE_SIZE: u32 = 32;

/// The ray flag that culls the triangles that face away from the ray.
const CULL_BACK_FACING: u32 = 0x10;

/// The ray flag that culls the triangles that face the ray.
const CULL_FRONT_FACING: u32 = 0x20;

/// The largest identifier of an instance, 2^24 - 1.
const LARGEST_ID: u32 = (1 << 24) - 1;

/// The values of a ray whose miss record is that of an even index.
const MISS_EVEN: [f32; 6] = [10.0, 0.0, 0.0, 0.0, 0.0, 0.0];

/// The values of a ray whose miss record is that of an odd index, which calls
/// the callable record `addFive`.
const MISS_ODD: [f32; 6] = [20.0, 0.0, 0.0, 0.0, 0.0, 0.0];

/// The pipeline and the shader table of [`PROGRAM`] on `device`, whose ray
/// generation records are `rayGen` and `rayGenLaunch`, in that order.
pub(crate) fn pipeline_and_table(device: &Device) -> (RayTracingPipeline, ShaderTable) {
    pipeline_and_table_with(device, RayTracingPipelineFlags::empty())
        .expect("slang-rhi creates the pipeline and the table")
}

/// As [`pipeline_and_table`], with the pipeline flags `flags`.
fn pipeline_and_table_with(
    device: &Device,
    flags: RayTracingPipelineFlags,
) -> slang_rhi::Result<(RayTracingPipeline, ShaderTable)> {
    let linked = link_all(device.slang_session(), "portable", PROGRAM, &ENTRY_POINTS);
    let program = device.create_shader_program(&linked)?;
    let groups = [
        HitGroupDesc::new("triangles")
            .with_closest_hit("triangleHit")
            .with_any_hit("triangleAnyHit"),
        HitGroupDesc::new("boxes")
            .with_intersection("boxIntersect")
            .with_closest_hit("boxHit"),
    ];
    let sizes = RayTracingSizes {
        max_payload_size: PAYLOAD_SIZE,
        max_attribute_size: ATTRIBUTE_SIZE,
    };
    let desc = RayTracingPipelineDesc::new(&groups, sizes).with_flags(flags);
    let pipeline = device.create_ray_tracing_pipeline(&program, &desc)?;
    let table = device.create_shader_table(
        &program,
        &ShaderTableDesc::new(&["rayGen", "rayGenLaunch"])
            .with_miss(&["missEven", "missOdd"])
            .with_hit_groups(&["triangles", "boxes"])
            .with_callable(&["addHundred", "addFive"]),
    )?;
    Ok((pipeline, table))
}

/// Dispatches one ray of `rayGen` along +z from each of `origins` against
/// `structure` with the mask `mask` and the ray flags `flags`, and returns
/// the six values of each ray.
pub(crate) fn trace(
    device: &Device,
    (pipeline, table): (&RayTracingPipeline, &ShaderTable),
    structure: &AccelerationStructure,
    origins: &[[f32; 3]],
    (mask, flags): (u32, u32),
) -> Vec<[f32; 6]> {
    let flat: Vec<u8> = origins
        .iter()
        .flatten()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let origin_buffer = shader_buffer(device, &flat);
    let results = float_buffer(device, &vec![7.0; origins.len() * 6]);
    let count = u32::try_from(origins.len()).expect("a few rays");
    let queue = device.queue().expect("the device has a queue");
    let encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    run_rays(
        &queue,
        encoder,
        (pipeline, table, 0),
        [count, 1, 1],
        |root| set_trace(root, (&origin_buffer, &results), structure, (mask, flags)),
    );
    read(device, &results).as_chunks::<6>().0.to_vec()
}

/// Sets every parameter of `rayGen`.
pub(crate) fn set_trace(
    root: &mut ShaderObject<'_>,
    (origins, results): (&Buffer, &Buffer),
    structure: &AccelerationStructure,
    (mask, flags): (u32, u32),
) -> slang_rhi::Result<()> {
    set_buffer(root, "origins", origins)?;
    set_buffer(root, "results", results)?;
    for (name, value) in [("mask", mask), ("flags", flags)] {
        let offset = root.offset_of(name)?;
        root.set_data(offset, &value.to_le_bytes())?;
    }
    set_scene(root, structure)
}

/// Asserts that a bind that leaves the structure or a buffer of the program
/// unset fails and names it.
pub(crate) fn assert_unset_parameters_are_refused(device: &Device) {
    let queue = device.queue().expect("the device has a queue");
    let (pipeline, table) = pipeline_and_table(device);
    let vertices = input_buffer(device, &TRIANGLE);
    let flags = AccelerationStructureBuildFlags::empty();
    let triangle = triangle(device, &queue, &vertices, flags);
    let instances = device
        .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(&triangle, IDENTITY)])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(device, &queue, &instances, flags);
    let origins = shader_buffer(device, &[0; 12]);
    let results = float_buffer(device, &[7.0; 6]);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    for left_out in ["origins", "results", "scene"] {
        let error = encoder
            .ray_tracing_pass(|pass| {
                pass.bind_pipeline(&pipeline, &table, |root| {
                    for (name, buffer) in [("origins", &origins), ("results", &results)] {
                        if name != left_out {
                            set_buffer(root, name, buffer)?;
                        }
                    }
                    if left_out == "scene" {
                        return Ok(());
                    }
                    set_scene(root, &top)
                })
            })
            .expect_err(left_out);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::BindRayTracingPipeline);
        assert!(
            error
                .to_string()
                .ends_with(&format!("the parameter `{left_out}` is not set")),
            "{error}"
        );
    }
}

/// Dispatches rays of `rayGenLaunch` with an extent of 0 along each axis in
/// turn and then 4 by 2 rays, and asserts that only the last dispatch wrote
/// its width to each of its rows.
pub(crate) fn assert_empty_dispatches_trace_nothing(device: &Device) {
    let queue = device.queue().expect("the device has a queue");
    let (pipeline, table) = pipeline_and_table(device);
    let vertices = input_buffer(device, &TRIANGLE);
    let triangle = triangle(
        device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let instances = device
        .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(&triangle, IDENTITY)])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(
        device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    );
    let origins = shader_buffer(device, &[0; 12]);
    let results = float_buffer(device, &[7.0; 3]);
    let dispatch = |extent| {
        let encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        run_rays(&queue, encoder, (&pipeline, &table, 1), extent, |root| {
            set_buffer(root, "origins", &origins)?;
            set_buffer(root, "results", &results)?;
            set_scene(root, &top)
        });
        read(device, &results)
    };
    for extent in [[0, 2, 1], [4, 0, 1], [4, 2, 0]] {
        assert_eq!(dispatch(extent), [7.0; 3], "{extent:?}");
    }
    assert_eq!(dispatch([4, 2, 1]), [4.0, 4.0, 7.0]);
}

/// The origins of the rays of [`scene_hits`]: one at each instance, then two
/// past every instance, one with an odd index and one with an even index.
const SCENE_RAYS: [[f32; 3]; 5] = [
    [0.25, 0.25, -1.0],
    [4.5, 0.5, -1.0],
    [8.25, 0.25, -1.0],
    [20.0, 20.0, -1.0],
    [30.0, 30.0, -1.0],
];

/// Builds a top-level structure of three instances and returns the values of
/// [`SCENE_RAYS`] traced with every mask and with each of the masks 0x01,
/// 0x02, and 0x04 alone. The instances are the triangle at the origin with
/// the identifier 3 and the mask 0x01, the box at x = 4 with the identifier
/// 9, the mask 0x02, and the offset of the hit group 1, and the triangle at
/// x = 8 with the identifier 2^24 - 1 and the mask 0x04.
pub(crate) fn scene_hits(device: &Device) -> [Vec<[f32; 6]>; 4] {
    let (pipeline, table) = pipeline_and_table(device);
    scene_hits_of(device, (&pipeline, &table))
}

/// Traces the scene of [`scene_hits`] with `pipeline` and `table`.
fn scene_hits_of(
    device: &Device,
    (pipeline, table): (&RayTracingPipeline, &ShaderTable),
) -> [Vec<[f32; 6]>; 4] {
    let queue = device.queue().expect("the device has a queue");
    let vertices = input_buffer(device, &TRIANGLE);
    let triangle = triangle(
        device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let boxes = boxes(device, &queue);
    let instances = device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(&triangle, IDENTITY)
                .with_id(3)
                .with_mask(0x01),
            AccelerationStructureInstanceDesc::new(&boxes, translation(4.0))
                .with_id(9)
                .with_mask(0x02)
                .with_hit_group_offset(1),
            AccelerationStructureInstanceDesc::new(&triangle, translation(8.0))
                .with_id(LARGEST_ID)
                .with_mask(0x04),
        ])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(
        device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    );
    [0xFF, 0x01, 0x02, 0x04]
        .map(|mask| trace(device, (pipeline, table), &top, &SCENE_RAYS, (mask, 0)))
}

/// Asserts the values that [`scene_hits`] returns. The triangle faces away
/// from a ray along +z, so each triangle hit reports the back.
pub(crate) fn assert_scene_hits(hits: &[Vec<[f32; 6]>; 4]) {
    let first = [1.0, 3.0, 0.25, 0.25, -1.0, 0.0];
    let box_hit = [2.0, 9.0, 2.0, 8.0, 0.0, 0.0];
    let third = [1.0, 16_777_215.0, 0.25, 0.25, -1.0, 0.0];
    assert_hits(&hits[0], &[first, box_hit, third, MISS_ODD, MISS_EVEN]);
    assert_hits(&hits[1], &[first, MISS_ODD, MISS_EVEN, MISS_ODD, MISS_EVEN]);
    assert_hits(
        &hits[2],
        &[MISS_EVEN, box_hit, MISS_EVEN, MISS_ODD, MISS_EVEN],
    );
    assert_hits(&hits[3], &[MISS_EVEN, MISS_ODD, third, MISS_ODD, MISS_EVEN]);
}

/// Asserts that a pipeline with each flag whose feature the device offers
/// traces the triangles and boxes of [`scene_hits`] as one without flags does,
/// and that each other flag is refused as unsupported and names its feature.
pub(crate) fn assert_each_pipeline_flag_needs_its_feature(device: &Device) {
    let info = device.info();
    for (flag, offered, feature) in [
        (
            RayTracingPipelineFlags::SPHERES,
            info.spheres(),
            "AccelerationStructureSpheres",
        ),
        (
            RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
            info.linear_swept_spheres(),
            "AccelerationStructureLinearSweptSpheres",
        ),
        (
            RayTracingPipelineFlags::OPACITY_MICROMAPS,
            info.opacity_micromaps(),
            "OpacityMicromap",
        ),
    ] {
        let _ignored = writeln!(
            std::io::stderr(),
            "{} offers {feature}: {offered}",
            info.adapter_name()
        );
        let created = pipeline_and_table_with(device, flag);
        if offered {
            let (pipeline, table) = created.expect("the device offers the feature of the flag");
            assert_scene_hits(&scene_hits_of(device, (&pipeline, &table)));
        } else {
            let error = assert_refused(
                created,
                ErrorKind::Unsupported,
                Operation::CreateRayTracingPipeline,
                feature,
            );
            assert!(
                error.to_string().contains(&format!("feature {feature},")),
                "{error}"
            );
        }
    }
}

/// The flags of the six instances of [`flag_hits`], with whether the
/// geometry of the instance is opaque.
const FLAGGED: [(AccelerationStructureInstanceFlags, bool); 6] = [
    (AccelerationStructureInstanceFlags::empty(), false),
    (
        AccelerationStructureInstanceFlags::TRIANGLE_FRONT_COUNTER_CLOCKWISE,
        false,
    ),
    (
        AccelerationStructureInstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
        false,
    ),
    (AccelerationStructureInstanceFlags::FORCE_OPAQUE, false),
    (AccelerationStructureInstanceFlags::empty(), true),
    (AccelerationStructureInstanceFlags::NO_OPAQUE, true),
];

/// Builds a top-level structure of the six instances of [`FLAGGED`], each a
/// triangle at x = 2 times its index with that index as its identifier, and
/// returns the values of one ray at each instance traced with no ray flag,
/// with the flag that culls back-facing triangles, and with the flag that
/// culls front-facing triangles.
pub(crate) fn flag_hits(device: &Device) -> [Vec<[f32; 6]>; 3] {
    let queue = device.queue().expect("the device has a queue");
    let (pipeline, table) = pipeline_and_table(device);
    let vertices = input_buffer(device, &TRIANGLE);
    let opaque = triangle(
        device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::NO_DUPLICATE_ANY_HIT_INVOCATION)];
    let not_opaque = build(
        device,
        &queue,
        AccelerationStructureBuildInputs::Triangles(&geometry),
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::empty(),
    )
    .0;
    let mut instances = Vec::new();
    let mut origins = Vec::new();
    for (index, (flags, is_opaque)) in (0_u16..).zip(FLAGGED) {
        let x = f32::from(index) * 2.0;
        let structure = if is_opaque { &opaque } else { &not_opaque };
        instances.push(
            AccelerationStructureInstanceDesc::new(structure, translation(x))
                .with_id(u32::from(index))
                .with_flags(flags),
        );
        origins.push([x + 0.25, 0.25, -1.0]);
    }
    let instances = device
        .create_instance_buffer(&instances)
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(
        device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    );
    [0, CULL_BACK_FACING, CULL_FRONT_FACING]
        .map(|flags| trace(device, (&pipeline, &table), &top, &origins, (0xFF, flags)))
}

/// Asserts the values that [`flag_hits`] returns. The triangle faces away
/// from a ray along +z, so the flag `TRIANGLE_FRONT_COUNTER_CLOCKWISE` turns
/// it to the front, the flag that culls back-facing triangles misses every
/// instance but that one and the one with `TRIANGLE_FACING_CULL_DISABLE`,
/// and the flag that culls front-facing triangles misses that one only. The
/// any-hit entry point runs for the geometry that is not opaque, except
/// under `FORCE_OPAQUE`, and for the opaque geometry under `NO_OPAQUE`.
pub(crate) fn assert_flag_hits(hits: &[Vec<[f32; 6]>; 3]) {
    let hit = |id: f32, face: f32, any_hit: f32| [1.0, id, 0.25, 0.25, face, any_hit];
    assert_hits(
        &hits[0],
        &[
            hit(0.0, -1.0, 1.0),
            hit(1.0, 1.0, 1.0),
            hit(2.0, -1.0, 1.0),
            hit(3.0, -1.0, 0.0),
            hit(4.0, -1.0, 0.0),
            hit(5.0, -1.0, 1.0),
        ],
    );
    assert_hits(
        &hits[1],
        &[
            MISS_EVEN,
            hit(1.0, 1.0, 1.0),
            hit(2.0, -1.0, 1.0),
            MISS_ODD,
            MISS_EVEN,
            MISS_ODD,
        ],
    );
    assert_hits(
        &hits[2],
        &[
            hit(0.0, -1.0, 1.0),
            MISS_ODD,
            hit(2.0, -1.0, 1.0),
            hit(3.0, -1.0, 0.0),
            hit(4.0, -1.0, 0.0),
            hit(5.0, -1.0, 1.0),
        ],
    );
}

#[test]
fn a_portable_pipeline_reads_the_identifier_mask_offset_and_attributes_of_each_instance() {
    let Some((device, messages)) = ray_tracing_device(
        "a_portable_pipeline_reads_the_identifier_mask_offset_and_attributes_of_each_instance",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    assert_scene_hits(&scene_hits(&device));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pipeline_flag_needs_its_feature_and_leaves_triangles_and_boxes_as_they_are() {
    let Some((device, messages)) = ray_tracing_device(
        "a_pipeline_flag_needs_its_feature_and_leaves_triangles_and_boxes_as_they_are",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    assert_each_pipeline_flag_needs_its_feature(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_empty_dispatch_of_rays_runs_nothing_and_the_next_one_runs() {
    let Some((device, messages)) = ray_tracing_device(
        "an_empty_dispatch_of_rays_runs_nothing_and_the_next_one_runs",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    assert_empty_dispatches_trace_nothing(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn each_instance_flag_changes_the_facing_culling_and_any_hit_of_its_triangles() {
    let Some((device, messages)) = ray_tracing_device(
        "each_instance_flag_changes_the_facing_culling_and_any_hit_of_its_triangles",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    assert_flag_hits(&flag_hits(&device));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_bind_of_a_ray_tracing_pipeline_requires_its_structure_and_buffers() {
    let Some((device, messages)) = ray_tracing_device(
        "a_bind_of_a_ray_tracing_pipeline_requires_its_structure_and_buffers",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    assert_unset_parameters_are_refused(&device);
    assert_eq!(messages.errors(), []);
}
