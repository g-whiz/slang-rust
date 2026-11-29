//! The tests of ray tracing pipelines, shader tables, and the ray tracing
//! pass, which take their device through `ray_tracing_device` and skip, with
//! one line, on a device without the features that they need.
//!
//! The program has a ray generation entry point, which traces one ray along
//! +z from each origin with the miss record of the parity of its index, two
//! miss entry points, of which the second calls a callable entry point, and
//! the hit groups `triangles` and `boxes`. Each ray writes four values: 1 and
//! the instance identifier and the barycentrics for the triangle, 2 and the
//! identifier and the distance 2 for the box, 10 for the first miss record,
//! and 25 for the second, whose callable entry point adds 5 to 20.
//!
//! The program also has a second ray generation entry point, which writes 77
//! and the index of each ray, a second callable entry point, which adds 10,
//! and the closest-hit entry point of the hit group `recursive`, which traces
//! one more ray from its hit along +z, which misses, and writes 30 plus the
//! value of that ray and the instance identifier.

use std::io::Write as _;

use slang_compiler::{Component, LinkedProgram, Session};
use slang_rhi::{
    AccelerationStructure, AccelerationStructureKind, BufferDesc, BufferUsage, BuildFlags,
    CommandEncoder, Device, ErrorKind, HitGroupDesc, Instance, Operation, Queue,
    RayTracingPipeline, RayTracingPipelineDesc, ShaderProgram, ShaderTable, ShaderTableDesc,
};

use super::{
    IDENTITY, TRIANGLE, assert_hits, assert_refused, boxes, input_buffer, top_level, translation,
    triangle,
};
use crate::common::{DOUBLE, Messages, RayTracingFeature, bytes, float_buffer, link, read};

const PROGRAM: &str = r#"
[raypayload]
struct Payload
{
    float4 value : read(caller) : write(caller, closesthit, miss);
};

struct BoxAttributes
{
    float2 unused;
};

struct CallableData
{
    float value;
};

StructuredBuffer<float> origins;
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;
uniform uint mask;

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
    TraceRay(scene, RAY_FLAG_NONE, mask, 0, 1, index & 1, ray, payload);
    results[index * 4] = payload.value.x;
    results[index * 4 + 1] = payload.value.y;
    results[index * 4 + 2] = payload.value.z;
    results[index * 4 + 3] = payload.value.w;
}

[shader("raygeneration")]
void rayGenSecond()
{
    uint index = DispatchRaysIndex().x;
    results[index * 4] = 77.0;
    results[index * 4 + 1] = float(index);
    results[index * 4 + 2] = 0.0;
    results[index * 4 + 3] = 0.0;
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
    CallShader(0, data);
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
void recursiveHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    RayDesc ray;
    ray.Origin = WorldRayOrigin() + WorldRayDirection() * RayTCurrent();
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.001;
    ray.TMax = 100.0;
    Payload inner;
    inner.value = float4(-1.0, -1.0, -1.0, -1.0);
    TraceRay(scene, RAY_FLAG_NONE, mask, 0, 1, 0, ray, inner);
    payload.value = float4(30.0 + inner.value.x, float(InstanceID()), 0.0, 0.0);
}

[shader("closesthit")]
void triangleHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(1.0, float(InstanceID()), attributes.barycentrics.x, attributes.barycentrics.y);
}

[shader("intersection")]
void boxIntersect()
{
    BoxAttributes attributes;
    attributes.unused = float2(0.0, 0.0);
    ReportHit(2.0, 0, attributes);
}

[shader("closesthit")]
void boxHit(inout Payload payload, in BoxAttributes attributes)
{
    payload.value = float4(2.0, float(InstanceID()), RayTCurrent(), 0.0);
}
"#;

/// The entry points of [`PROGRAM`].
const ENTRY_POINTS: [&str; 10] = [
    "rayGen",
    "rayGenSecond",
    "missPlain",
    "missCallable",
    "addFive",
    "addTen",
    "recursiveHit",
    "triangleHit",
    "boxIntersect",
    "boxHit",
];

/// The features of every test of this module.
const NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructure,
    RayTracingFeature::RayTracing,
];

/// The origins of four rays: one at the triangle, one at the box, and two
/// past both, of which the first takes the first miss record and the second
/// the second.
const RAYS: [[f32; 3]; 4] = [
    [0.25, 0.25, -1.0],
    [4.5, 0.5, -1.0],
    [10.0, 10.0, -1.0],
    [20.0, 20.0, -1.0],
];

const TRIANGLE_HIT: [f32; 4] = [1.0, 3.0, 0.25, 0.25];
const BOX_HIT: [f32; 4] = [2.0, 9.0, 2.0, 0.0];
const PLAIN_MISS: [f32; 4] = [10.0, 0.0, 0.0, 0.0];
const CALLABLE_MISS: [f32; 4] = [25.0, 0.0, 0.0, 0.0];

/// Links the module `source` of `session` with each of its entry points
/// `entry_points`.
fn link_all(session: &Session, source: &str, entry_points: &[&str]) -> LinkedProgram {
    let module = session
        .load_module_from_source("tracing", "tracing.slang", source)
        .expect("the source compiles")
        .into_value();
    let entry_points: Vec<_> = entry_points
        .iter()
        .map(|name| module.entry_point(name).expect("the entry point exists"))
        .collect();
    let mut parts = vec![Component::Module(&module)];
    parts.extend(entry_points.iter().map(Component::EntryPoint));
    session
        .compose(&parts)
        .expect("the parts compose")
        .into_value()
        .link()
        .expect("the program links")
        .into_value()
}

/// Creates the shader program of every entry point of [`PROGRAM`].
fn program(device: &Device) -> ShaderProgram {
    let linked = link_all(device.slang_session(), PROGRAM, &ENTRY_POINTS);
    device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program")
}

/// The hit groups of the pipeline of [`PROGRAM`].
fn hit_groups() -> [HitGroupDesc<'static>; 2] {
    [
        HitGroupDesc::new("triangles").with_closest_hit("triangleHit"),
        HitGroupDesc::new("boxes")
            .with_intersection("boxIntersect")
            .with_closest_hit("boxHit"),
    ]
}

/// The description of the shader table of [`PROGRAM`].
fn table_desc() -> ShaderTableDesc<'static> {
    ShaderTableDesc::new(&["rayGen"])
        .with_miss(&["missPlain", "missCallable"])
        .with_hit_groups(&["triangles", "boxes"])
        .with_callable(&["addFive"])
}

/// Creates the pipeline and the shader table of `program`.
fn pipeline_and_table(
    device: &Device,
    program: &ShaderProgram,
) -> (RayTracingPipeline, ShaderTable) {
    let groups = hit_groups();
    let pipeline = device
        .create_ray_tracing_pipeline(program, &RayTracingPipelineDesc::new(&groups, 16, 8))
        .inspect_err(|error| eprintln!("{error}: {:?}", error.diagnostics()))
        .expect("slang-rhi creates the ray tracing pipeline");
    let table = device
        .create_shader_table(program, &table_desc())
        .expect("slang-rhi creates the shader table");
    (pipeline, table)
}

/// The scene: the triangle at the origin with the identifier 3, the mask
/// 0x01, and the offset of the hit group 0, and the box at x = 4 with the
/// identifier 9, the mask 0x02, and the offset 1, so that each instance runs
/// the hit group of its own record.
fn scene(device: &Device, queue: &Queue) -> AccelerationStructure {
    let vertices = input_buffer(device, &TRIANGLE);
    let triangle = triangle(device, queue, &vertices, BuildFlags::empty());
    let boxes = boxes(device, queue);
    let instances = device
        .create_instance_buffer(&[
            Instance::new(&triangle, IDENTITY)
                .with_id(3)
                .with_mask(0x01),
            Instance::new(&boxes, translation(4.0))
                .with_id(9)
                .with_mask(0x02)
                .with_hit_group_offset(1),
        ])
        .expect("slang-rhi creates the instance buffer");
    top_level(device, queue, &instances, BuildFlags::empty())
}

/// Dispatches one ray for each of [`RAYS`] with `pipeline` and `table`
/// against `structure` with the mask `mask` in a new command encoder, and
/// returns the four values of each ray.
fn trace(
    device: &Device,
    pipeline: &RayTracingPipeline,
    table: &ShaderTable,
    structure: &AccelerationStructure,
    mask: u32,
) -> Vec<[f32; 4]> {
    let queue = device.queue().expect("the device has a queue");
    let encoder = queue.encoder().expect("slang-rhi creates an encoder");
    trace_in(
        device,
        &queue,
        encoder,
        (pipeline, table, 0),
        structure,
        mask,
    )
}

/// Dispatches the rays of [`trace`] from the ray generation record
/// `ray_generation` in a ray tracing pass that `encoder` records, submits the
/// encoder to `queue`, and returns the four values of each ray.
fn trace_in(
    device: &Device,
    queue: &Queue,
    mut encoder: CommandEncoder,
    (pipeline, table, ray_generation): (&RayTracingPipeline, &ShaderTable, u32),
    structure: &AccelerationStructure,
    mask: u32,
) -> Vec<[f32; 4]> {
    let flat: Vec<f32> = RAYS.iter().flatten().copied().collect();
    let data = bytes(&flat);
    let origins = device
        .create_buffer(
            &BufferDesc::new(
                u64::try_from(data.len()).expect("the size fits"),
                BufferUsage::SHADER_RESOURCE,
            )
            .with_element_size(4),
            Some(&data),
        )
        .expect("slang-rhi creates the buffer of origins");
    let results = float_buffer(device, &[7.0; RAYS.len() * 4]);
    let count = u32::try_from(RAYS.len()).expect("a few rays");
    encoder
        .ray_tracing_pass(|pass| {
            let mut root = pass.bind_pipeline(pipeline, table)?;
            let offset = root.offset_of("origins")?.expect("origins");
            root.set_buffer(offset, &origins)?;
            let offset = root.offset_of("results")?.expect("results");
            root.set_buffer(offset, &results)?;
            let offset = root.offset_of("scene")?.expect("scene");
            root.set_acceleration_structure(offset, structure)?;
            let offset = root.offset_of("mask")?.expect("mask");
            root.set_data(offset, &mask.to_le_bytes())?;
            drop(root);
            pass.dispatch_rays(ray_generation, [count, 1, 1])
        })
        .expect("the pass records");
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    read(device, &results).as_chunks::<4>().0.to_vec()
}

/// The device, its queue, and the messages of its debug callback of a test,
/// or `None` to skip it.
fn setup(test: &str) -> Option<(Device, Queue, Messages)> {
    let (device, messages) = crate::common::ray_tracing_device(test, NEEDS)?;
    let queue = device.queue().expect("the device has a queue");
    Some((device, queue, messages))
}

#[test]
fn a_ray_tracing_pipeline_runs_each_hit_group_miss_and_callable_record_of_its_table() {
    let Some((device, queue, messages)) =
        setup("a_ray_tracing_pipeline_runs_each_hit_group_miss_and_callable_record_of_its_table")
    else {
        return;
    };
    let program = program(&device);
    let (pipeline, table) = pipeline_and_table(&device, &program);
    let structure = scene(&device, &queue);
    assert_hits(
        &trace(&device, &pipeline, &table, &structure, 0xFF),
        &[TRIANGLE_HIT, BOX_HIT, PLAIN_MISS, CALLABLE_MISS],
    );
    assert_hits(
        &trace(&device, &pipeline, &table, &structure, 0x01),
        &[TRIANGLE_HIT, CALLABLE_MISS, PLAIN_MISS, CALLABLE_MISS],
    );
    assert_hits(
        &trace(&device, &pipeline, &table, &structure, 0x02),
        &[PLAIN_MISS, BOX_HIT, PLAIN_MISS, CALLABLE_MISS],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_dispatch_of_the_second_ray_generation_record_runs_its_entry_point() {
    let Some((device, queue, messages)) =
        setup("a_dispatch_of_the_second_ray_generation_record_runs_its_entry_point")
    else {
        return;
    };
    let program = program(&device);
    let (pipeline, _table) = pipeline_and_table(&device, &program);
    let table = device
        .create_shader_table(
            &program,
            &ShaderTableDesc::new(&["rayGen", "rayGenSecond"])
                .with_miss(&["missPlain", "missCallable"])
                .with_hit_groups(&["triangles", "boxes"])
                .with_callable(&["addFive"]),
        )
        .expect("slang-rhi creates the shader table");
    let structure = scene(&device, &queue);
    let encoder = queue.encoder().expect("slang-rhi creates an encoder");
    assert_hits(
        &trace_in(
            &device,
            &queue,
            encoder,
            (&pipeline, &table, 1),
            &structure,
            0xFF,
        ),
        &[
            [77.0, 0.0, 0.0, 0.0],
            [77.0, 1.0, 0.0, 0.0],
            [77.0, 2.0, 0.0, 0.0],
            [77.0, 3.0, 0.0, 0.0],
        ],
    );
    assert_hits(
        &trace(&device, &pipeline, &table, &structure, 0xFF),
        &[TRIANGLE_HIT, BOX_HIT, PLAIN_MISS, CALLABLE_MISS],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_closest_hit_traces_a_ray_at_the_depth_2_and_the_table_selects_the_callable_record() {
    let Some((device, queue, messages)) = setup(
        "a_closest_hit_traces_a_ray_at_the_depth_2_and_the_table_selects_the_callable_record",
    ) else {
        return;
    };
    let program = program(&device);
    let [_triangles, boxes] = hit_groups();
    let groups = [
        HitGroupDesc::new("recursive").with_closest_hit("recursiveHit"),
        boxes,
    ];
    let pipeline = device
        .create_ray_tracing_pipeline(
            &program,
            &RayTracingPipelineDesc::new(&groups, 16, 8).with_max_recursion(2),
        )
        .inspect_err(|error| eprintln!("{error}: {:?}", error.diagnostics()))
        .expect("slang-rhi creates the ray tracing pipeline");
    let table = device
        .create_shader_table(
            &program,
            &ShaderTableDesc::new(&["rayGen"])
                .with_miss(&["missPlain", "missCallable"])
                .with_hit_groups(&["recursive", "boxes"])
                .with_callable(&["addTen", "addFive"]),
        )
        .expect("slang-rhi creates the shader table");
    let structure = scene(&device, &queue);
    assert_hits(
        &trace(&device, &pipeline, &table, &structure, 0xFF),
        &[
            [40.0, 3.0, 0.0, 0.0],
            BOX_HIT,
            PLAIN_MISS,
            [30.0, 0.0, 0.0, 0.0],
        ],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn clones_of_a_pipeline_and_a_table_trace_after_their_originals_and_the_program_are_dropped() {
    let Some((device, queue, messages)) = setup(
        "clones_of_a_pipeline_and_a_table_trace_after_their_originals_and_the_program_are_dropped",
    ) else {
        return;
    };
    let program = program(&device);
    let (pipeline, table) = pipeline_and_table(&device, &program);
    let (pipeline_clone, table_clone) = (pipeline.clone(), table.clone());
    drop((pipeline, table, program));
    let structure = scene(&device, &queue);
    assert_hits(
        &trace(&device, &pipeline_clone, &table_clone, &structure, 0xFF),
        &[TRIANGLE_HIT, BOX_HIT, PLAIN_MISS, CALLABLE_MISS],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_panic_in_a_ray_tracing_pass_ends_the_pass_and_the_encoder_still_finishes() {
    let Some((device, queue, messages)) =
        setup("a_panic_in_a_ray_tracing_pass_ends_the_pass_and_the_encoder_still_finishes")
    else {
        return;
    };
    let program = program(&device);
    let (pipeline, table) = pipeline_and_table(&device, &program);
    let structure = scene(&device, &queue);
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        encoder.ray_tracing_pass(|pass| -> slang_rhi::Result<()> {
            let _root = pass.bind_pipeline(&pipeline, &table)?;
            panic!("a panic inside the pass");
        })
    }));
    assert!(outcome.is_err());
    assert_hits(
        &trace_in(
            &device,
            &queue,
            encoder,
            (&pipeline, &table, 0),
            &structure,
            0xFF,
        ),
        &[TRIANGLE_HIT, BOX_HIT, PLAIN_MISS, CALLABLE_MISS],
    );
    assert_eq!(messages.errors(), []);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the test asserts every refusal against the same pipeline, table, and pass of one device"
)]
fn each_refusal_of_a_pipeline_a_table_and_a_pass_has_its_kind_operation_and_reason() {
    let Some((device, queue, messages)) =
        setup("each_refusal_of_a_pipeline_a_table_and_a_pass_has_its_kind_operation_and_reason")
    else {
        return;
    };
    let Some((other_device, _other_queue, _other_messages)) =
        setup("each_refusal_of_a_pipeline_a_table_and_a_pass_has_its_kind_operation_and_reason")
    else {
        return;
    };
    let refused = |result: slang_rhi::Result<()>, operation: Operation, fragment: &str| {
        let error = assert_refused(result, ErrorKind::InvalidArgument, operation, fragment);
        assert!(error.to_string().contains(fragment), "{fragment}: {error}");
    };
    let other_program = program(&other_device);
    let second_program = program(&device);
    let program = program(&device);
    let groups = hit_groups();
    let desc = RayTracingPipelineDesc::new(&groups, 16, 8);
    let create = Operation::CreateRayTracingPipeline;

    refused(
        device
            .create_ray_tracing_pipeline(&other_program, &desc)
            .map(drop),
        create,
        "the shader program belongs to another device",
    );
    let compute = device
        .create_shader_program(&link(device.slang_session(), "double", DOUBLE))
        .expect("slang-rhi creates the compute program");
    refused(
        device
            .create_ray_tracing_pipeline(&compute, &desc)
            .map(drop),
        create,
        "has the stage Some(Compute), which a ray tracing pipeline does not take",
    );
    let only_hits = device
        .create_shader_program(&link_all(
            device.slang_session(),
            PROGRAM,
            &["triangleHit", "missPlain"],
        ))
        .expect("slang-rhi creates the program without a ray generation entry point");
    refused(
        device
            .create_ray_tracing_pipeline(&only_hits, &desc)
            .map(drop),
        create,
        "no entry point of the stage RayGeneration",
    );
    refused(
        device
            .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&groups, 6, 8))
            .map(drop),
        create,
        "the largest payload size 6 ",
    );
    refused(
        device
            .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&groups, 16, 36))
            .map(drop),
        create,
        "the largest attribute size 36 ",
    );
    let misnamed = [HitGroupDesc::new("triangles").with_closest_hit("missPlain")];
    refused(
        device
            .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&misnamed, 16, 8))
            .map(drop),
        create,
        "\"missPlain\", whose stage is [Some(Miss)] and not ClosestHit",
    );
    let shadowing = [HitGroupDesc::new("missPlain").with_closest_hit("triangleHit")];
    refused(
        device
            .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&shadowing, 16, 8))
            .map(drop),
        create,
        "the name \"missPlain\" of an entry point of the shader program",
    );

    let table = Operation::CreateShaderTable;
    refused(
        device
            .create_shader_table(&other_program, &table_desc())
            .map(drop),
        table,
        "the shader program belongs to another device",
    );
    refused(
        device
            .create_shader_table(&program, &ShaderTableDesc::new(&[]))
            .map(drop),
        table,
        "no ray generation entry point",
    );
    refused(
        device
            .create_shader_table(
                &program,
                &ShaderTableDesc::new(&["rayGen"]).with_miss(&["rayGen"]),
            )
            .map(drop),
        table,
        "the miss record 0 names the entry point \"rayGen\", whose stage is [Some(RayGeneration)] and not Miss",
    );

    let (pipeline, shader_table) = pipeline_and_table(&device, &program);
    let (other_pipeline, other_table) = pipeline_and_table(&other_device, &other_program);
    let second_table = device
        .create_shader_table(&second_program, &table_desc())
        .expect("slang-rhi creates the table of the second program");
    let foreign_groups = device
        .create_shader_table(
            &program,
            &ShaderTableDesc::new(&["rayGen"]).with_hit_groups(&["spheres"]),
        )
        .expect("slang-rhi creates a table that names an unknown hit group");
    let unbuilt = device
        .create_acceleration_structure(
            AccelerationStructureKind::TopLevel,
            4096,
            BuildFlags::empty(),
        )
        .expect("slang-rhi creates a structure");
    let bind = Operation::BindRayTracingPipeline;
    let dispatch = Operation::DispatchRays;
    let info = device.info();
    let groups = info.max_compute_dispatch_thread_groups();
    let sizes = info.max_compute_thread_group_size();
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    encoder
        .ray_tracing_pass(|pass| {
            refused(
                pass.dispatch_rays(0, [1, 1, 1]),
                dispatch,
                "no pipeline is bound in the pass",
            );
            refused(
                pass.bind_pipeline(&other_pipeline, &shader_table).map(drop),
                bind,
                "the pipeline belongs to another device",
            );
            refused(
                pass.bind_pipeline(&pipeline, &other_table).map(drop),
                bind,
                "the shader table belongs to another device",
            );
            refused(
                pass.bind_pipeline(&pipeline, &second_table).map(drop),
                bind,
                "the shader table was created from another shader program than the pipeline",
            );
            refused(
                pass.bind_pipeline(&pipeline, &foreign_groups).map(drop),
                bind,
                "the hit group \"spheres\", which the pipeline does not have",
            );
            let mut root = pass.bind_pipeline(&pipeline, &shader_table)?;
            let offset = root.offset_of("scene")?.expect("scene");
            refused(
                root.set_acceleration_structure(offset, &unbuilt),
                Operation::SetAccelerationStructure,
                "the acceleration structure is not built by a submitted command buffer",
            );
            drop(root);
            refused(
                pass.dispatch_rays(1, [1, 1, 1]),
                dispatch,
                "the ray generation record 1 is past the 1 records of the shader table",
            );
            refused(
                pass.dispatch_rays(0, [1 << 13, 1 << 13, 2]),
                dispatch,
                "8192 by 8192 by 2 rays exceed the 67108864 rays of one dispatch",
            );
            for (axis, name) in ["x", "y", "z"].into_iter().enumerate() {
                let limit = u64::from(groups[axis]) * u64::from(sizes[axis]);
                match u32::try_from(limit + 1) {
                    Ok(past) => {
                        let mut size = [1, 1, 1];
                        size[axis] = past;
                        refused(
                            pass.dispatch_rays(0, size),
                            dispatch,
                            &format!(
                                "{past} rays along {name} exceed the limit {limit} of the device"
                            ),
                        );
                    }
                    Err(_) => {
                        let _ignored = writeln!(
                            std::io::stderr(),
                            "the limit {limit} along {name} is past every extent that a dispatch takes, so no extent is refused along it"
                        );
                    }
                }
            }
            Ok(())
        })
        .expect("the pass records");
    drop(encoder);
    assert_eq!(messages.errors(), []);
}
