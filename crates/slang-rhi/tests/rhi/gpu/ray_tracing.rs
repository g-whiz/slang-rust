//! The tests of acceleration structures and of the ray queries of a compute
//! kernel, which take their device through `ray_tracing_device` and skip,
//! with one line, on a device without the feature that they need.
//!
//! The scene of most tests has two bottom-level structures: one triangle with
//! the corners (0, 0, 0), (1, 0, 0), and (0, 1, 0), and one box from
//! (0, 0, 0.5) to (1, 1, 1.5). The kernel traces one ray along +z from each
//! origin and writes six values for each ray: the kind of the hit, 1 for a
//! triangle, 2 for a box, and 0 for none, the distance, the instance
//! identifier, the two barycentrics of a triangle, and the offset of the hit
//! group of the instance. A box hit is committed at the distance 2.
//!
//! The submodule `pipeline` holds the tests of ray tracing pipelines, shader
//! tables, and the ray tracing pass. The submodule `portable` holds a ray
//! tracing program that OptiX runs as well, with its tests, and the tests of
//! OptiX share the program. The submodule `stale` holds the tests of command
//! buffers that a program submits after it has changed a structure that they
//! read, and the tests of OptiX share some of its checks. The submodules
//! `spheres` and `micromap` hold the tests of spheres and linear swept spheres
//! and of opacity micromaps.

pub(crate) mod micromap;
mod pipeline;
pub(super) mod portable;
pub(crate) mod spheres;
pub(super) mod stale;

use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputProceduralPrimitives, AccelerationStructureBuildInputTriangles,
    AccelerationStructureBuildInputs, AccelerationStructureBuildMode,
    AccelerationStructureCopyMode, AccelerationStructureGeometryFlags,
    AccelerationStructureInstanceDesc, AccelerationStructureInstanceFlags,
    AccelerationStructureKind, AccelerationStructureSizes, Buffer, BufferDesc, BufferUsage,
    CommandQueue, ComputePipeline, Device, ErrorKind, InstanceBuffer, MemoryType, Operation,
    RayTracingPipeline, RayTracingPipelineDesc, ShaderObject, ShaderProgram, ShaderTable,
    ShaderTableDesc,
};

use crate::common::{
    Messages, RayTracingFeature, bytes, float_buffer, pipeline, ray_tracing_device, read, record,
    record_run, run, set_buffer, shader_buffer, submit,
};

const TRACE: &str = r#"
StructuredBuffer<float> origins;
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;
uniform uint mask;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    uint index = thread.x;
    RayDesc ray;
    ray.Origin = float3(origins[index * 3], origins[index * 3 + 1], origins[index * 3 + 2]);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, mask, ray);
    while (query.Proceed())
    {
        if (query.CandidateType() == CANDIDATE_PROCEDURAL_PRIMITIVE)
        {
            query.CommitProceduralPrimitiveHit(2.0);
        }
    }
    float kind = 0.0;
    float distance = -1.0;
    float id = -1.0;
    float2 barycentrics = float2(0.0, 0.0);
    float offset = -1.0;
    if (query.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
    {
        kind = 1.0;
        distance = query.CommittedRayT();
        id = float(query.CommittedInstanceID());
        barycentrics = query.CommittedTriangleBarycentrics();
        offset = float(query.CommittedInstanceContributionToHitGroupIndex());
    }
    else if (query.CommittedStatus() == COMMITTED_PROCEDURAL_PRIMITIVE_HIT)
    {
        kind = 2.0;
        distance = query.CommittedRayT();
        id = float(query.CommittedInstanceID());
        offset = float(query.CommittedInstanceContributionToHitGroupIndex());
    }
    results[index * 6] = kind;
    results[index * 6 + 1] = distance;
    results[index * 6 + 2] = id;
    results[index * 6 + 3] = barycentrics.x;
    results[index * 6 + 4] = barycentrics.y;
    results[index * 6 + 5] = offset;
}
"#;

pub(super) const TRIANGLE: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
const BOX: [f32; 6] = [0.0, 0.0, 0.5, 1.0, 1.0, 1.5];
pub(super) const IDENTITY: [[f32; 4]; 3] = translation(0.0);

/// The hit of a ray that missed every instance.
const MISS: [f32; 6] = [0.0, -1.0, -1.0, 0.0, 0.0, -1.0];

/// The features of every test of this module.
const NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructure,
    RayTracingFeature::RayQuery,
];

/// The features of the tests of ray tracing pipelines.
const PIPELINE_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructure,
    RayTracingFeature::RayTracing,
];

pub(super) const fn translation(x: f32) -> [[f32; 4]; 3] {
    [
        [1.0, 0.0, 0.0, x],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ]
}

/// The hit of a ray on a triangle at the distance 1 at the barycentrics
/// `(u, v)`.
fn triangle_hit(id: u32, u: f32, v: f32, offset: u32) -> [f32; 6] {
    [1.0, 1.0, float(id), u, v, float(offset)]
}

/// The hit of a ray on a box, which the kernel commits at the distance 2.
fn box_hit(id: u32, offset: u32) -> [f32; 6] {
    [2.0, 2.0, float(id), 0.0, 0.0, float(offset)]
}

fn float(value: u32) -> f32 {
    f32::from(u16::try_from(value).expect("a small value"))
}

/// A buffer that a build reads, holding `values`.
pub(super) fn input_buffer(device: &Device, values: &[f32]) -> Buffer {
    let data = bytes(values);
    let size = u64::try_from(data.len()).expect("the size fits");
    device
        .create_buffer(
            &BufferDesc::new(size, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT),
            Some(&data),
        )
        .expect("slang-rhi creates the input buffer")
}

/// A scratch buffer of `size` bytes, or 1 byte for a size of 0.
pub(super) fn scratch(device: &Device, size: u64) -> Buffer {
    device
        .create_buffer(
            &BufferDesc::new(size.max(1), BufferUsage::UNORDERED_ACCESS),
            None,
        )
        .expect("slang-rhi creates the scratch buffer")
}

/// Creates a structure of the kind `kind` that a build of `inputs` with
/// `flags` fits, and returns it with its sizes and a scratch buffer for that
/// build.
pub(super) fn create(
    device: &Device,
    inputs: &AccelerationStructureBuildInputs<'_>,
    kind: AccelerationStructureKind,
    flags: AccelerationStructureBuildFlags,
) -> (AccelerationStructure, AccelerationStructureSizes, Buffer) {
    let sizes = device
        .acceleration_structure_sizes(inputs, flags)
        .expect("slang-rhi reports the sizes");
    let structure = device
        .create_acceleration_structure(kind, sizes.acceleration_structure_size(), flags)
        .expect("slang-rhi creates the structure");
    let scratch = scratch(device, sizes.scratch_size());
    (structure, sizes, scratch)
}

/// Creates a structure as [`create`] does and submits its build without
/// waiting for it. The caller keeps the returned scratch buffer until the
/// build has run.
pub(super) fn submit_build(
    device: &Device,
    queue: &CommandQueue,
    inputs: AccelerationStructureBuildInputs<'_>,
    kind: AccelerationStructureKind,
    flags: AccelerationStructureBuildFlags,
) -> (AccelerationStructure, AccelerationStructureSizes, Buffer) {
    let (structure, sizes, scratch) = create(device, &inputs, kind, flags);
    let commands = record(queue, |encoder| {
        encoder
            .build_acceleration_structure(
                &AccelerationStructureBuildDesc::new(&structure, inputs, &scratch)
                    .with_flags(flags),
            )
            .expect("the build records");
    });
    queue
        .submit([commands])
        .expect("the queue receives the build");
    (structure, sizes, scratch)
}

/// Creates a structure of the kind `kind` for `inputs` with `flags`, builds
/// it, waits, and returns it with its sizes.
fn build(
    device: &Device,
    queue: &CommandQueue,
    inputs: AccelerationStructureBuildInputs<'_>,
    kind: AccelerationStructureKind,
    flags: AccelerationStructureBuildFlags,
) -> (AccelerationStructure, AccelerationStructureSizes) {
    let (structure, sizes, _scratch) = submit_build(device, queue, inputs, kind, flags);
    queue.wait_on_host().expect("the queue finishes the build");
    (structure, sizes)
}

/// Creates the ray tracing pipeline of `program` with `desc` and its shader
/// table with `table`.
fn pipeline_and_table_of(
    device: &Device,
    program: &ShaderProgram,
    desc: &RayTracingPipelineDesc<'_>,
    table: &ShaderTableDesc<'_>,
) -> (RayTracingPipeline, ShaderTable) {
    let pipeline = device
        .create_ray_tracing_pipeline(program, desc)
        .inspect_err(|error| eprintln!("{error}: {:?}", error.diagnostics()))
        .expect("slang-rhi creates the ray tracing pipeline");
    let table = device
        .create_shader_table(program, table)
        .expect("slang-rhi creates the shader table");
    (pipeline, table)
}

/// Builds the bottom-level structure of the triangle of `vertices`.
pub(super) fn triangle(
    device: &Device,
    queue: &CommandQueue,
    vertices: &Buffer,
    flags: AccelerationStructureBuildFlags,
) -> AccelerationStructure {
    let geometry = [AccelerationStructureBuildInputTriangles::new(vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    build(
        device,
        queue,
        AccelerationStructureBuildInputs::Triangles(&geometry),
        AccelerationStructureKind::BottomLevel,
        flags,
    )
    .0
}

/// Builds the bottom-level structure of the box.
fn boxes(device: &Device, queue: &CommandQueue) -> AccelerationStructure {
    let aabbs = input_buffer(device, &BOX);
    let geometry = [AccelerationStructureBuildInputProceduralPrimitives::new(
        &aabbs, 1,
    )];
    build(
        device,
        queue,
        AccelerationStructureBuildInputs::ProceduralPrimitives(&geometry),
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::empty(),
    )
    .0
}

/// Builds a top-level structure of all the instances of `instances`.
pub(super) fn top_level(
    device: &Device,
    queue: &CommandQueue,
    instances: &InstanceBuffer,
    flags: AccelerationStructureBuildFlags,
) -> AccelerationStructure {
    build(
        device,
        queue,
        AccelerationStructureBuildInputs::Instances {
            buffer: instances,
            count: instances.count(),
        },
        AccelerationStructureKind::TopLevel,
        flags,
    )
    .0
}

/// Creates an instance buffer of one instance of `bottom` with the identifier
/// `id`.
pub(super) fn one_instance(
    device: &Device,
    bottom: &AccelerationStructure,
    id: u32,
) -> InstanceBuffer {
    device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(bottom, IDENTITY).with_id(id)
        ])
        .expect("slang-rhi creates the instance buffer")
}

/// Builds the existing structure `top` over all the instances of `instances`
/// and waits.
pub(super) fn build_top(
    queue: &CommandQueue,
    top: &AccelerationStructure,
    instances: &InstanceBuffer,
    scratch: &Buffer,
) {
    let inputs = AccelerationStructureBuildInputs::Instances {
        buffer: instances,
        count: instances.count(),
    };
    submit(queue, |encoder| {
        encoder
            .build_acceleration_structure(&AccelerationStructureBuildDesc::new(
                top, inputs, scratch,
            ))
            .expect("the build records");
    });
}

/// Updates the existing structure `structure`, whose build had `ALLOW_UPDATE`
/// as its only flag, in place from `inputs`, with a global barrier after it,
/// and waits.
fn update(
    queue: &CommandQueue,
    structure: &AccelerationStructure,
    inputs: AccelerationStructureBuildInputs<'_>,
    scratch: &Buffer,
) {
    submit(queue, |encoder| {
        encoder
            .build_acceleration_structure(
                &AccelerationStructureBuildDesc::new(structure, inputs, scratch)
                    .with_flags(AccelerationStructureBuildFlags::ALLOW_UPDATE)
                    .with_mode(AccelerationStructureBuildMode::Update { source: structure }),
            )
            .expect("the update records");
        encoder.global_barrier();
    });
}

/// The scene: the triangle at the origin with the identifier 3, the mask
/// 0x01, and the offset of the hit group 5, and the box at x = 4 with the
/// identifier 9, the mask 0x02, and the offset 2.
fn scene(
    device: &Device,
    queue: &CommandQueue,
    flags: AccelerationStructureBuildFlags,
) -> AccelerationStructure {
    let vertices = input_buffer(device, &TRIANGLE);
    let triangle = triangle(
        device,
        queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let boxes = boxes(device, queue);
    let instances = device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(&triangle, IDENTITY)
                .with_id(3)
                .with_mask(0x01)
                .with_hit_group_offset(5),
            AccelerationStructureInstanceDesc::new(&boxes, translation(4.0))
                .with_id(9)
                .with_mask(0x02)
                .with_hit_group_offset(2)
                .with_flags(AccelerationStructureInstanceFlags::FORCE_OPAQUE),
        ])
        .expect("slang-rhi creates the instance buffer");
    top_level(device, queue, &instances, flags)
}

/// The origins of three rays: one at the triangle, one at the box, and one
/// past both.
const RAYS: [[f32; 3]; 3] = [[0.25, 0.25, -1.0], [4.5, 0.5, -1.0], [10.0, 10.0, -1.0]];

/// Traces one ray along +z from each of `origins` against `structure` with
/// the mask `mask` and returns the six values of each ray.
fn trace(
    device: &Device,
    kernel: &ComputePipeline,
    structure: &AccelerationStructure,
    origins: &[[f32; 3]],
    mask: u32,
) -> Vec<[f32; 6]> {
    let flat: Vec<f32> = origins.iter().flatten().copied().collect();
    let origin_buffer = shader_buffer(device, &bytes(&flat));
    let results = float_buffer(device, &vec![7.0; origins.len() * 6]);
    let count = u32::try_from(origins.len()).expect("a few rays");
    run(device, kernel, [count, 1, 1], |root| {
        set_trace(root, (&origin_buffer, &results), structure, mask)
    });
    read(device, &results).as_chunks::<6>().0.to_vec()
}

/// Sets every parameter of the kernel [`TRACE`].
fn set_trace(
    root: &mut ShaderObject<'_>,
    (origins, results): (&Buffer, &Buffer),
    structure: &AccelerationStructure,
    mask: u32,
) -> slang_rhi::Result<()> {
    set_buffer(root, "origins", origins)?;
    set_buffer(root, "results", results)?;
    set_scene(root, structure)?;
    let offset = root.offset_of("mask")?;
    root.set_data(offset, &mask.to_le_bytes())
}

/// Binds `structure` to the parameter `scene` of `object`.
pub(super) fn set_scene(
    object: &mut ShaderObject<'_>,
    structure: &AccelerationStructure,
) -> slang_rhi::Result<()> {
    let offset = object.offset_of("scene")?;
    object.set_acceleration_structure(offset, structure)
}

/// Asserts that each hit of `actual` equals that of `expected` within a small
/// tolerance for the distance and the barycentrics.
fn assert_hits<const N: usize>(actual: &[[f32; N]], expected: &[[f32; N]]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (ray, (hit, wanted)) in actual.iter().zip(expected).enumerate() {
        for (value, target) in hit.iter().zip(wanted) {
            assert!(
                (value - target).abs() < 1e-4,
                "ray {ray}: {hit:?}, expected {wanted:?}"
            );
        }
    }
}

/// The device, its queue, the messages of its debug callback, and the
/// tracing kernel of a test, or `None` to skip it.
fn setup(test: &str) -> Option<(Device, CommandQueue, Messages, ComputePipeline)> {
    let (device, messages) = ray_tracing_device(test, NEEDS)?;
    let queue = device.queue().expect("the device has a queue");
    let kernel = pipeline(&device, "trace", TRACE);
    Some((device, queue, messages, kernel))
}

#[test]
fn a_ray_query_reports_the_closest_hit_the_barycentrics_and_the_instance_of_each_ray() {
    let Some((device, queue, messages, kernel)) =
        setup("a_ray_query_reports_the_closest_hit_the_barycentrics_and_the_instance_of_each_ray")
    else {
        return;
    };
    let top = scene(&device, &queue, AccelerationStructureBuildFlags::empty());
    assert_eq!(top.kind(), AccelerationStructureKind::TopLevel);
    assert!(top.size() > 0);
    assert_eq!(top.flags(), AccelerationStructureBuildFlags::empty());
    assert_hits(
        &trace(&device, &kernel, &top, &RAYS, 0xFF),
        &[triangle_hit(3, 0.25, 0.25, 5), box_hit(9, 2), MISS],
    );
    assert_hits(
        &trace(&device, &kernel, &top, &RAYS, 0x01),
        &[triangle_hit(3, 0.25, 0.25, 5), MISS, MISS],
    );
    assert_hits(
        &trace(&device, &kernel, &top, &RAYS, 0x02),
        &[MISS, box_hit(9, 2), MISS],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn the_record_of_an_instance_carries_the_largest_identifier_and_offset() {
    let Some((device, queue, messages, kernel)) =
        setup("the_record_of_an_instance_carries_the_largest_identifier_and_offset")
    else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let triangle = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let largest = (1 << 24) - 1;
    let instances = device
        .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(
            &triangle,
            translation(2.0),
        )
        .with_id(largest)
        .with_mask(0x80)
        .with_hit_group_offset(largest)])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(
        &device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    );
    let hits = trace(&device, &kernel, &top, &[[2.25, 0.5, -1.0]], 0x80);
    let expected = 16_777_215.0;
    assert_eq!(hits[0][0], 1.0, "{hits:?}");
    assert_eq!((hits[0][2], hits[0][5]), (expected, expected), "{hits:?}");
    assert_hits(
        &trace(&device, &kernel, &top, &[[2.25, 0.5, -1.0]], 0x7F),
        &[MISS],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_update_moves_the_vertices_and_the_instances_that_a_ray_query_hits() {
    let Some((device, queue, messages, kernel)) =
        setup("an_update_moves_the_vertices_and_the_instances_that_a_ray_query_hits")
    else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let (bottom, sizes) = build(
        &device,
        &queue,
        AccelerationStructureBuildInputs::Triangles(&geometry),
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::ALLOW_UPDATE,
    );
    let instances = one_instance(&device, &bottom, 1);
    let (top, top_sizes) = build(
        &device,
        &queue,
        AccelerationStructureBuildInputs::Instances {
            buffer: &instances,
            count: 1,
        },
        AccelerationStructureKind::TopLevel,
        AccelerationStructureBuildFlags::ALLOW_UPDATE,
    );
    let origins = [[0.25, 0.25, -1.0], [2.25, 0.25, -1.0], [2.25, 3.25, -1.0]];
    assert_hits(
        &trace(&device, &kernel, &top, &origins, 0xFF),
        &[triangle_hit(1, 0.25, 0.25, 0), MISS, MISS],
    );

    let moved: Vec<f32> = TRIANGLE
        .chunks(3)
        .flat_map(|vertex| [vertex[0] + 2.0, vertex[1], vertex[2]])
        .collect();
    let moved = input_buffer(&device, &moved);
    let geometry = [AccelerationStructureBuildInputTriangles::new(&moved, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let update_scratch = scratch(&device, sizes.update_scratch_size());
    update(
        &queue,
        &bottom,
        AccelerationStructureBuildInputs::Triangles(&geometry),
        &update_scratch,
    );
    let shifted = one_instance(&device, &bottom, 1);
    let top_scratch = scratch(&device, top_sizes.update_scratch_size());
    update(
        &queue,
        &top,
        AccelerationStructureBuildInputs::Instances {
            buffer: &shifted,
            count: 1,
        },
        &top_scratch,
    );
    assert_hits(
        &trace(&device, &kernel, &top, &origins, 0xFF),
        &[MISS, triangle_hit(1, 0.25, 0.25, 0), MISS],
    );

    let raised = device
        .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(
            &bottom,
            [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 3.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
        )
        .with_id(2)])
        .expect("slang-rhi creates the instance buffer");
    update(
        &queue,
        &top,
        AccelerationStructureBuildInputs::Instances {
            buffer: &raised,
            count: 1,
        },
        &top_scratch,
    );
    assert_hits(
        &trace(&device, &kernel, &top, &origins, 0xFF),
        &[MISS, MISS, triangle_hit(2, 0.25, 0.25, 0)],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_update_of_another_shape_or_flags_or_of_a_structure_without_allow_update_is_refused() {
    let Some((device, queue, messages, _kernel)) = setup(
        "an_update_of_another_shape_or_flags_or_of_a_structure_without_allow_update_is_refused",
    ) else {
        return;
    };
    let vertices = input_buffer(&device, &[TRIANGLE, TRIANGLE].concat());
    let one = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let (updatable, sizes) = build(
        &device,
        &queue,
        AccelerationStructureBuildInputs::Triangles(&one),
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::ALLOW_UPDATE,
    );
    let fixed = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let update_scratch = scratch(
        &device,
        sizes.scratch_size().max(sizes.update_scratch_size()),
    );
    let six = [AccelerationStructureBuildInputTriangles::new(&vertices, 6)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let not_opaque = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)];
    let two = [one[0], one[0]];
    let cases = [
        (
            &updatable,
            AccelerationStructureBuildInputs::Triangles(&six),
            AccelerationStructureBuildFlags::ALLOW_UPDATE,
        ),
        (
            &updatable,
            AccelerationStructureBuildInputs::Triangles(&not_opaque),
            AccelerationStructureBuildFlags::ALLOW_UPDATE,
        ),
        (
            &updatable,
            AccelerationStructureBuildInputs::Triangles(&two),
            AccelerationStructureBuildFlags::ALLOW_UPDATE,
        ),
        (
            &updatable,
            AccelerationStructureBuildInputs::Triangles(&one),
            AccelerationStructureBuildFlags::ALLOW_UPDATE
                | AccelerationStructureBuildFlags::PREFER_FAST_TRACE,
        ),
        (
            &fixed,
            AccelerationStructureBuildInputs::Triangles(&one),
            AccelerationStructureBuildFlags::empty(),
        ),
    ];
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    for (source, inputs, flags) in cases {
        let error = encoder
            .build_acceleration_structure(
                &AccelerationStructureBuildDesc::new(source, inputs, &update_scratch)
                    .with_flags(flags)
                    .with_mode(AccelerationStructureBuildMode::Update { source }),
            )
            .expect_err("the update is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), Operation::BuildAccelerationStructure);
    }
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the empty work");
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_compacted_copy_is_at_most_the_size_of_its_build_and_a_ray_query_hits_it() {
    let Some((device, queue, messages, kernel)) =
        setup("a_compacted_copy_is_at_most_the_size_of_its_build_and_a_ray_query_hits_it")
    else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
    let flags = AccelerationStructureBuildFlags::ALLOW_COMPACTION;
    let sizes = device
        .acceleration_structure_sizes(&inputs, flags)
        .expect("slang-rhi reports the sizes");
    let bottom = device
        .create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            sizes.acceleration_structure_size(),
            flags,
        )
        .expect("slang-rhi creates the structure");
    let query = device
        .create_compacted_size_query()
        .expect("slang-rhi creates the query");
    assert_eq!(query.read().expect("the query reads"), None);
    let build_scratch = scratch(&device, sizes.scratch_size());
    submit(&queue, |encoder| {
        encoder
            .build_acceleration_structure(
                &AccelerationStructureBuildDesc::new(&bottom, inputs, &build_scratch)
                    .with_flags(flags)
                    .with_compacted_size_query(&query.clone()),
            )
            .expect("the build records");
    });
    let size = query
        .read()
        .expect("the query reads")
        .expect("the device has run the build");
    assert!(
        size > 0 && size <= sizes.acceleration_structure_size(),
        "{size} {sizes:?}"
    );

    let too_small = device
        .create_acceleration_structure(AccelerationStructureKind::BottomLevel, size - 1, flags)
        .expect("slang-rhi creates the structure");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let error = encoder
        .copy_acceleration_structure(&too_small, &bottom, AccelerationStructureCopyMode::Compact)
        .expect_err("the destination is too small");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(error.operation(), Operation::CopyAccelerationStructure);
    drop(encoder);

    let compact = device
        .create_acceleration_structure(AccelerationStructureKind::BottomLevel, size, flags)
        .expect("slang-rhi creates the structure");
    submit(&queue, |encoder| {
        encoder
            .copy_acceleration_structure(&compact, &bottom, AccelerationStructureCopyMode::Compact)
            .expect("the copy records");
    });
    drop(bottom);
    let instances = one_instance(&device, &compact, 4);
    let top = top_level(
        &device,
        &queue,
        &instances,
        AccelerationStructureBuildFlags::empty(),
    );
    assert_hits(
        &trace(&device, &kernel, &top, &RAYS, 0xFF),
        &[triangle_hit(4, 0.25, 0.25, 0), MISS, MISS],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_clone_copy_of_a_top_level_structure_traces_like_its_source() {
    let Some((device, queue, messages, kernel)) =
        setup("a_clone_copy_of_a_top_level_structure_traces_like_its_source")
    else {
        return;
    };
    let top = scene(&device, &queue, AccelerationStructureBuildFlags::empty());
    let copy = device
        .create_acceleration_structure(
            AccelerationStructureKind::TopLevel,
            top.size(),
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    submit(&queue, |encoder| {
        encoder
            .copy_acceleration_structure(&copy, &top, AccelerationStructureCopyMode::Clone)
            .expect("the copy records");
    });
    assert_hits(
        &trace(&device, &kernel, &copy, &RAYS, 0xFF),
        &[triangle_hit(3, 0.25, 0.25, 5), box_hit(9, 2), MISS],
    );
    assert_eq!(messages.errors(), []);
}

/// How a test makes the top-level structure that it traces after it drops
/// every other handle.
#[derive(Clone, Copy, Debug)]
enum Made {
    Built,
    CloneCopy,
    CompactedCopy,
    Updated,
}

/// Makes a top-level structure as `made` says, drops the instance buffers and
/// every handle of the bottom-level structures and of the other top-level
/// structures, waits, and checks that rays still hit every instance.
fn check_kept(test: &str, made: Made) {
    let Some((device, queue, messages, kernel)) = setup(test) else {
        return;
    };
    let flags = match made {
        Made::Built | Made::CloneCopy => AccelerationStructureBuildFlags::empty(),
        Made::CompactedCopy => AccelerationStructureBuildFlags::ALLOW_COMPACTION,
        Made::Updated => AccelerationStructureBuildFlags::ALLOW_UPDATE,
    };
    let top = match made {
        Made::Built => scene(&device, &queue, flags),
        Made::CloneCopy => {
            let source = scene(&device, &queue, flags);
            let copy = device
                .create_acceleration_structure(
                    AccelerationStructureKind::TopLevel,
                    source.size(),
                    flags,
                )
                .expect("slang-rhi creates the structure");
            submit(&queue, |encoder| {
                encoder
                    .copy_acceleration_structure(
                        &copy,
                        &source,
                        AccelerationStructureCopyMode::Clone,
                    )
                    .expect("the copy records");
            });
            copy
        }
        Made::CompactedCopy => compacted_scene(&device, &queue),
        Made::Updated => {
            let vertices = input_buffer(&device, &TRIANGLE);
            let first = triangle(
                &device,
                &queue,
                &vertices,
                AccelerationStructureBuildFlags::empty(),
            );
            let instances = device
                .create_instance_buffer(&[
                    AccelerationStructureInstanceDesc::new(&first, IDENTITY)
                        .with_id(3)
                        .with_hit_group_offset(5),
                    AccelerationStructureInstanceDesc::new(&first, translation(4.0))
                        .with_id(9)
                        .with_hit_group_offset(2),
                ])
                .expect("slang-rhi creates the instance buffer");
            let (top, sizes) = build(
                &device,
                &queue,
                AccelerationStructureBuildInputs::Instances {
                    buffer: &instances,
                    count: 2,
                },
                AccelerationStructureKind::TopLevel,
                flags,
            );
            let triangle = triangle(
                &device,
                &queue,
                &vertices,
                AccelerationStructureBuildFlags::empty(),
            );
            let boxes = boxes(&device, &queue);
            let others = device
                .create_instance_buffer(&[
                    AccelerationStructureInstanceDesc::new(&triangle, IDENTITY)
                        .with_id(3)
                        .with_hit_group_offset(5),
                    AccelerationStructureInstanceDesc::new(&boxes, translation(4.0))
                        .with_id(9)
                        .with_hit_group_offset(2)
                        .with_flags(AccelerationStructureInstanceFlags::FORCE_OPAQUE),
                ])
                .expect("slang-rhi creates the instance buffer");
            let update_scratch = scratch(&device, sizes.update_scratch_size());
            update(
                &queue,
                &top,
                AccelerationStructureBuildInputs::Instances {
                    buffer: &others,
                    count: 2,
                },
                &update_scratch,
            );
            top
        }
    };
    queue.wait_on_host().expect("the queue finishes the work");
    assert_hits(
        &trace(&device, &kernel, &top, &RAYS, 0xFF),
        &[triangle_hit(3, 0.25, 0.25, 5), box_hit(9, 2), MISS],
    );
    assert_eq!(messages.errors(), [], "{made:?}");
}

/// The scene built with a query and compacted into a new structure, of which
/// only the compacted structure is returned.
fn compacted_scene(device: &Device, queue: &CommandQueue) -> AccelerationStructure {
    let flags = AccelerationStructureBuildFlags::ALLOW_COMPACTION;
    let vertices = input_buffer(device, &TRIANGLE);
    let bottom = triangle(
        device,
        queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let boxes = boxes(device, queue);
    let instances = device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(&bottom, IDENTITY)
                .with_id(3)
                .with_hit_group_offset(5),
            AccelerationStructureInstanceDesc::new(&boxes, translation(4.0))
                .with_id(9)
                .with_hit_group_offset(2)
                .with_flags(AccelerationStructureInstanceFlags::FORCE_OPAQUE),
        ])
        .expect("slang-rhi creates the instance buffer");
    let inputs = AccelerationStructureBuildInputs::Instances {
        buffer: &instances,
        count: 2,
    };
    let sizes = device
        .acceleration_structure_sizes(&inputs, flags)
        .expect("slang-rhi reports the sizes");
    let source = device
        .create_acceleration_structure(
            AccelerationStructureKind::TopLevel,
            sizes.acceleration_structure_size(),
            flags,
        )
        .expect("slang-rhi creates the structure");
    let query = device
        .create_compacted_size_query()
        .expect("slang-rhi creates the query");
    let build_scratch = scratch(device, sizes.scratch_size());
    submit(queue, |encoder| {
        encoder
            .build_acceleration_structure(
                &AccelerationStructureBuildDesc::new(&source, inputs, &build_scratch)
                    .with_flags(flags)
                    .with_compacted_size_query(&query),
            )
            .expect("the build with the query records");
    });
    let size = query
        .read()
        .expect("the query reads")
        .expect("the device has run the build");
    let compact = device
        .create_acceleration_structure(AccelerationStructureKind::TopLevel, size, flags)
        .expect("slang-rhi creates the structure");
    submit(queue, |encoder| {
        encoder
            .copy_acceleration_structure(&compact, &source, AccelerationStructureCopyMode::Compact)
            .expect("the copy records");
    });
    compact
}

#[test]
fn a_built_top_level_structure_keeps_its_bottom_level_structures_after_every_handle_is_dropped() {
    check_kept(
        "a_built_top_level_structure_keeps_its_bottom_level_structures_after_every_handle_is_dropped",
        Made::Built,
    );
}

#[test]
fn a_clone_copy_keeps_the_bottom_level_structures_of_its_source_after_every_handle_is_dropped() {
    check_kept(
        "a_clone_copy_keeps_the_bottom_level_structures_of_its_source_after_every_handle_is_dropped",
        Made::CloneCopy,
    );
}

#[test]
fn a_compacted_copy_keeps_the_bottom_level_structures_of_its_source_after_every_handle_is_dropped()
{
    check_kept(
        "a_compacted_copy_keeps_the_bottom_level_structures_of_its_source_after_every_handle_is_dropped",
        Made::CompactedCopy,
    );
}

#[test]
fn an_update_keeps_the_bottom_level_structures_that_it_names_after_every_handle_is_dropped() {
    check_kept(
        "an_update_keeps_the_bottom_level_structures_that_it_names_after_every_handle_is_dropped",
        Made::Updated,
    );
}

#[test]
fn objects_dropped_after_the_submission_and_before_the_wait_stay_alive_for_the_device() {
    let Some((device, queue, messages, kernel)) =
        setup("objects_dropped_after_the_submission_and_before_the_wait_stay_alive_for_the_device")
    else {
        return;
    };
    let results = float_buffer(&device, &[7.0; 18]);
    let origins: Vec<f32> = RAYS.iter().flatten().copied().collect();
    let data = bytes(&origins);
    {
        let origin_buffer = shader_buffer(&device, &data);
        let top = scene(&device, &queue, AccelerationStructureBuildFlags::empty());
        let commands = record(&queue, |encoder| {
            record_run(encoder, &kernel, [3, 1, 1], |root| {
                set_trace(root, (&origin_buffer, &results), &top, 0xFF)
            });
        });
        drop(top);
        drop(origin_buffer);
        drop(kernel);
        queue
            .submit([commands])
            .expect("the queue receives the work");
    }
    queue.wait_on_host().expect("the queue finishes the work");
    let hits = read(&device, &results);
    assert_hits(
        hits.as_chunks::<6>().0,
        &[triangle_hit(3, 0.25, 0.25, 5), box_hit(9, 2), MISS],
    );
    assert_eq!(messages.errors(), []);
}

/// Asserts that `result` failed with the kind `kind` and the operation
/// `operation`, and returns the error.
fn assert_refused<T: std::fmt::Debug>(
    result: slang_rhi::Result<T>,
    kind: ErrorKind,
    operation: Operation,
    what: &str,
) -> slang_rhi::Error {
    let error = result.expect_err(what);
    assert_eq!(error.kind(), kind, "{what}: {error}");
    assert_eq!(error.operation(), operation, "{what}: {error}");
    error
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the test asserts every refusal against the same structures and buffers of one device"
)]
fn each_refusal_of_a_structure_an_instance_a_build_and_a_copy_has_its_kind_and_operation() {
    let Some((device, queue, messages, _kernel)) = setup(
        "each_refusal_of_a_structure_an_instance_a_build_and_a_copy_has_its_kind_and_operation",
    ) else {
        return;
    };
    let invalid = ErrorKind::InvalidArgument;
    let vertices = input_buffer(&device, &TRIANGLE);
    let bottom = triangle(
        &device,
        &queue,
        &vertices,
        AccelerationStructureBuildFlags::empty(),
    );
    let create = Operation::CreateAccelerationStructure;
    assert_refused(
        device.create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            0,
            AccelerationStructureBuildFlags::empty(),
        ),
        invalid,
        create,
        "a size of 0",
    );
    assert_refused(
        device.create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            1024,
            AccelerationStructureBuildFlags::PREFER_FAST_TRACE
                | AccelerationStructureBuildFlags::PREFER_FAST_BUILD,
        ),
        invalid,
        create,
        "both preferences",
    );
    let unbuilt = device
        .create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            bottom.size(),
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    let instances = Operation::CreateInstanceBuffer;
    assert_refused(
        device.create_instance_buffer(&[]),
        invalid,
        instances,
        "no instance",
    );
    assert_refused(
        device
            .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(&unbuilt, IDENTITY)]),
        invalid,
        instances,
        "an unbuilt structure",
    );
    assert_refused(
        device.create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(&bottom, IDENTITY).with_id(1 << 24)
        ]),
        invalid,
        instances,
        "an identifier of 2^24",
    );
    assert_refused(
        device.create_instance_buffer(&[AccelerationStructureInstanceDesc::new(
            &bottom,
            translation(f32::NAN),
        )]),
        invalid,
        instances,
        "a transform that is not finite",
    );
    let instance_buffer = device
        .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(&bottom, IDENTITY)])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(
        &device,
        &queue,
        &instance_buffer,
        AccelerationStructureBuildFlags::empty(),
    );
    assert_refused(
        device.create_instance_buffer(&[AccelerationStructureInstanceDesc::new(&top, IDENTITY)]),
        invalid,
        instances,
        "a top-level structure",
    );

    let sizes = Operation::GetAccelerationStructureSizes;
    let plain = device
        .create_buffer(
            &BufferDesc::new(36, BufferUsage::SHADER_RESOURCE),
            Some(&bytes(&TRIANGLE)),
        )
        .expect("slang-rhi creates the buffer");
    let geometry = [AccelerationStructureBuildInputTriangles::new(&plain, 3)];
    assert_refused(
        device.acceleration_structure_sizes(
            &AccelerationStructureBuildInputs::Triangles(&geometry),
            AccelerationStructureBuildFlags::empty(),
        ),
        invalid,
        sizes,
        "vertices without the use of a build input",
    );
    let six = [AccelerationStructureBuildInputTriangles::new(&vertices, 6)];
    assert_refused(
        device.acceleration_structure_sizes(
            &AccelerationStructureBuildInputs::Triangles(&six),
            AccelerationStructureBuildFlags::empty(),
        ),
        invalid,
        sizes,
        "vertices past the end of the buffer",
    );
    let unindexed =
        [AccelerationStructureBuildInputTriangles::new(&vertices, 3).with_indices(&vertices, 4)];
    assert_refused(
        device.acceleration_structure_sizes(
            &AccelerationStructureBuildInputs::Triangles(&unindexed),
            AccelerationStructureBuildFlags::empty(),
        ),
        invalid,
        sizes,
        "an index count that is not a multiple of 3",
    );
    assert_refused(
        device.acceleration_structure_sizes(
            &AccelerationStructureBuildInputs::Triangles(&[]),
            AccelerationStructureBuildFlags::empty(),
        ),
        invalid,
        sizes,
        "no geometry",
    );
    assert_refused(
        device.acceleration_structure_sizes(
            &AccelerationStructureBuildInputs::Instances {
                buffer: &instance_buffer,
                count: 2,
            },
            AccelerationStructureBuildFlags::empty(),
        ),
        invalid,
        sizes,
        "more instances than the buffer holds",
    );

    let build = Operation::BuildAccelerationStructure;
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
    let needed = device
        .acceleration_structure_sizes(&inputs, AccelerationStructureBuildFlags::empty())
        .expect("slang-rhi reports the sizes");
    let fits = scratch(&device, needed.scratch_size());
    let second_fits = scratch(&device, needed.scratch_size());
    let small_scratch = device
        .create_buffer(&BufferDesc::new(1, BufferUsage::UNORDERED_ACCESS), None)
        .expect("slang-rhi creates the buffer");
    let read_only_scratch = device
        .create_buffer(
            &BufferDesc::new(needed.scratch_size().max(1), BufferUsage::SHADER_RESOURCE),
            None,
        )
        .expect("slang-rhi creates the buffer");
    let upload_scratch = device
        .create_buffer(
            &BufferDesc::new(needed.scratch_size().max(1), BufferUsage::SHADER_RESOURCE)
                .with_memory_type(MemoryType::Upload),
            None,
        )
        .expect("slang-rhi creates the buffer");
    let small = device
        .create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            1,
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    let top_kind = device
        .create_acceleration_structure(
            AccelerationStructureKind::TopLevel,
            needed.acceleration_structure_size(),
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    let query = device
        .create_compacted_size_query()
        .expect("slang-rhi creates the query");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    for (case, what) in [
        (
            AccelerationStructureBuildDesc::new(&small, inputs, &fits),
            "a destination that is too small",
        ),
        (
            AccelerationStructureBuildDesc::new(&unbuilt, inputs, &small_scratch),
            "a scratch buffer that is too small",
        ),
        (
            AccelerationStructureBuildDesc::new(&unbuilt, inputs, &read_only_scratch),
            "a scratch buffer without UNORDERED_ACCESS",
        ),
        (
            AccelerationStructureBuildDesc::new(&unbuilt, inputs, &upload_scratch),
            "a scratch buffer in Upload memory",
        ),
        (
            AccelerationStructureBuildDesc::new(&top_kind, inputs, &fits),
            "a top-level destination of triangles",
        ),
        (
            AccelerationStructureBuildDesc::new(&unbuilt, inputs, &fits)
                .with_compacted_size_query(&query),
            "a query without ALLOW_COMPACTION",
        ),
        (
            AccelerationStructureBuildDesc::new(&unbuilt, inputs, &fits)
                .with_mode(AccelerationStructureBuildMode::Update { source: &unbuilt }),
            "an update of an unbuilt source",
        ),
    ] {
        assert_refused(
            encoder.build_acceleration_structure(&case),
            invalid,
            build,
            what,
        );
    }
    encoder
        .build_acceleration_structure(&AccelerationStructureBuildDesc::new(
            &unbuilt, inputs, &fits,
        ))
        .expect("a valid build records");
    let copy_target = device
        .create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            unbuilt.size(),
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    let copy = Operation::CopyAccelerationStructure;
    assert_refused(
        encoder.copy_acceleration_structure(
            &copy_target,
            &bottom,
            AccelerationStructureCopyMode::Compact,
        ),
        invalid,
        copy,
        "a compacted copy without ALLOW_COMPACTION",
    );
    assert_refused(
        encoder.copy_acceleration_structure(
            &top_kind,
            &bottom,
            AccelerationStructureCopyMode::Clone,
        ),
        invalid,
        copy,
        "a copy into another kind",
    );
    assert_refused(
        encoder.copy_acceleration_structure(&bottom, &bottom, AccelerationStructureCopyMode::Clone),
        invalid,
        copy,
        "a copy into the source",
    );
    encoder
        .copy_acceleration_structure(&copy_target, &bottom, AccelerationStructureCopyMode::Clone)
        .expect("a valid copy records");
    encoder
        .build_acceleration_structure(&AccelerationStructureBuildDesc::new(
            &bottom,
            inputs,
            &second_fits,
        ))
        .expect("a rebuild of a built structure records");
    let second_target = device
        .create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            bottom.size(),
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    let error = encoder
        .copy_acceleration_structure(
            &second_target,
            &bottom,
            AccelerationStructureCopyMode::Clone,
        )
        .expect_err("the encoder writes the built source");
    assert_eq!(error.kind(), invalid, "{error}");
    assert_eq!(error.operation(), copy, "{error}");
    assert!(
        error
            .to_string()
            .contains("written by a build or a copy of the same command encoder"),
        "{error}"
    );
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_scratch_buffer_that_is_also_a_vertex_an_index_or_a_box_buffer_of_the_build_is_refused() {
    let Some((device, queue, messages, _kernel)) = setup(
        "a_scratch_buffer_that_is_also_a_vertex_an_index_or_a_box_buffer_of_the_build_is_refused",
    ) else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let shared = device
        .create_buffer(
            &BufferDesc::new(
                1 << 20,
                BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT | BufferUsage::UNORDERED_ACCESS,
            ),
            None,
        )
        .expect("slang-rhi creates the buffer");
    let of_vertices = [AccelerationStructureBuildInputTriangles::new(&shared, 3)];
    let of_indices =
        [AccelerationStructureBuildInputTriangles::new(&vertices, 3).with_indices(&shared, 3)];
    let of_boxes = [AccelerationStructureBuildInputProceduralPrimitives::new(
        &shared, 1,
    )];
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    for (inputs, what) in [
        (
            AccelerationStructureBuildInputs::Triangles(&of_vertices),
            "a vertex buffer",
        ),
        (
            AccelerationStructureBuildInputs::Triangles(&of_indices),
            "an index buffer",
        ),
        (
            AccelerationStructureBuildInputs::ProceduralPrimitives(&of_boxes),
            "a box buffer",
        ),
    ] {
        let sizes = device
            .acceleration_structure_sizes(&inputs, AccelerationStructureBuildFlags::empty())
            .expect("slang-rhi reports the sizes");
        let structure = device
            .create_acceleration_structure(
                AccelerationStructureKind::BottomLevel,
                sizes.acceleration_structure_size(),
                AccelerationStructureBuildFlags::empty(),
            )
            .expect("slang-rhi creates the structure");
        let error = assert_refused(
            encoder.build_acceleration_structure(&AccelerationStructureBuildDesc::new(
                &structure, inputs, &shared,
            )),
            ErrorKind::InvalidArgument,
            Operation::BuildAccelerationStructure,
            what,
        );
        assert!(
            error
                .to_string()
                .contains("the scratch buffer is also a buffer that the build reads"),
            "{what}: {error}"
        );
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_structure_that_the_encoder_writes_is_refused_as_an_instance_and_as_a_binding() {
    let Some((device, queue, messages, kernel)) =
        setup("a_structure_that_the_encoder_writes_is_refused_as_an_instance_and_as_a_binding")
    else {
        return;
    };
    let flags = AccelerationStructureBuildFlags::empty();
    let vertices = input_buffer(&device, &TRIANGLE);
    let bottom = triangle(&device, &queue, &vertices, flags);
    let instances = device
        .create_instance_buffer(&[AccelerationStructureInstanceDesc::new(&bottom, IDENTITY)])
        .expect("slang-rhi creates the instance buffer");
    let top = top_level(&device, &queue, &instances, flags);
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
        .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
    let sizes = device
        .acceleration_structure_sizes(&inputs, flags)
        .expect("slang-rhi reports the sizes");
    let scratch_buffer = scratch(&device, sizes.scratch_size());
    let instance_inputs = AccelerationStructureBuildInputs::Instances {
        buffer: &instances,
        count: 1,
    };
    let instance_sizes = device
        .acceleration_structure_sizes(&instance_inputs, flags)
        .expect("slang-rhi reports the sizes");
    let top_scratch = scratch(&device, instance_sizes.scratch_size());
    let results = float_buffer(&device, &[0.0; 6]);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .build_acceleration_structure(&AccelerationStructureBuildDesc::new(
            &bottom,
            inputs,
            &scratch_buffer,
        ))
        .expect("a rebuild of the bottom-level structure records");
    assert_refused(
        encoder.build_acceleration_structure(&AccelerationStructureBuildDesc::new(
            &top,
            instance_inputs,
            &top_scratch,
        )),
        ErrorKind::InvalidArgument,
        Operation::BuildAccelerationStructure,
        "instances of a structure that the encoder writes",
    );
    let mut errors = Vec::new();
    let outcome = encoder.compute_pass(|pass| {
        pass.bind_pipeline(&kernel, |root| {
            set_buffer(root, "origins", &shader_buffer(&device, &[0; 12]))?;
            set_buffer(root, "results", &results)?;
            let offset = root.offset_of("scene")?;
            let error = root
                .set_acceleration_structure(offset, &top)
                .expect_err("the scene names a structure that the encoder writes");
            assert!(
                error
                    .to_string()
                    .contains("and then update or build the top-level structure before the trace"),
                "{error}"
            );
            let unbuilt = device
                .create_acceleration_structure(
                    AccelerationStructureKind::TopLevel,
                    top.size(),
                    flags,
                )
                .expect("slang-rhi creates the structure");
            let unbuilt_error = root
                .set_acceleration_structure(offset, &unbuilt)
                .expect_err("the structure is not built");
            let bottom_error = root
                .set_acceleration_structure(offset, &bottom)
                .expect_err("the structure is bottom-level");
            let range_error = root
                .set_acceleration_structure(root.offset_of("mask")?, &top)
                .expect_err("the parameter is not an acceleration structure");
            errors.extend([error, unbuilt_error, bottom_error, range_error]);
            slang_rhi::Result::Ok(())
        })
    });
    let unset = outcome.expect_err("no structure is bound");
    assert_eq!(unset.operation(), Operation::BindComputePipeline);
    assert!(unset.to_string().contains("`scene` is not set"), "{unset}");
    assert_eq!(errors.len(), 4);
    for error in errors {
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(
            error.operation(),
            Operation::SetAccelerationStructure,
            "{error}"
        );
    }
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(messages.errors(), []);
}
