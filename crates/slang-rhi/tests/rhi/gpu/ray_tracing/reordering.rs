//! The tests of the reordering of the threads of a ray generation shader,
//! which take their device through `reordering_device` and skip, with one
//! line, on a device without it.
//!
//! The program traces a grid of rays along +z at a triangle and a box with one
//! hit group each, with a ray generation entry point that calls `TraceRay` and
//! with three that trace into a `HitObject`, call `ReorderThread` with a hint,
//! with the hit object, or with both, and then invoke the hit or miss shader.
//! Each ray writes four values: 1, the instance identifier, and the
//! barycentrics for the triangle, 2, the identifier, and the distance for the
//! box, and 10 and the index of the ray for a miss.
//!
//! Direct3D 12 invokes a hit object without an acceleration structure, unlike
//! this program, so this module does not compile on Windows.

use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildFlags, AccelerationStructureInstanceDesc,
    CommandQueue, Device, HitGroupDesc, RayTracingPipeline, RayTracingPipelineDesc,
    RayTracingSizes, ShaderTable, ShaderTableDesc,
};

use super::{
    IDENTITY, TRIANGLE, boxes, input_buffer, pipeline_and_table_of, set_scene, top_level,
    translation, triangle,
};
use crate::common::{
    DEVICE_TYPE, float_buffer, link_all, options, read, reordering_device, run_rays, set_buffer,
};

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

RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;

uint rayIndex()
{
    return DispatchRaysIndex().y * DispatchRaysDimensions().x + DispatchRaysIndex().x;
}

RayDesc rayOfThread()
{
    RayDesc ray;
    ray.Origin = float3(
        0.125 + 0.25 * float(DispatchRaysIndex().x),
        0.0625 + 0.25 * float(DispatchRaysIndex().y),
        -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    return ray;
}

Payload emptyPayload()
{
    Payload payload;
    payload.value = float4(-1.0, -1.0, -1.0, -1.0);
    return payload;
}

void writeResults(Payload payload)
{
    uint index = rayIndex() * 4;
    results[index] = payload.value.x;
    results[index + 1] = payload.value.y;
    results[index + 2] = payload.value.z;
    results[index + 3] = payload.value.w;
}

[shader("raygeneration")]
void rayGen()
{
    Payload payload = emptyPayload();
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, rayOfThread(), payload);
    writeResults(payload);
}

[shader("raygeneration")]
void rayGenHint()
{
    Payload payload = emptyPayload();
    HitObject hit = HitObject.TraceRay(
        scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, rayOfThread(), payload);
    ReorderThread(DispatchRaysIndex().x & 3, 2);
    HitObject.Invoke(scene, hit, payload);
    writeResults(payload);
}

[shader("raygeneration")]
void rayGenHitObject()
{
    Payload payload = emptyPayload();
    HitObject hit = HitObject.TraceRay(
        scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, rayOfThread(), payload);
    ReorderThread(hit);
    HitObject.Invoke(scene, hit, payload);
    writeResults(payload);
}

[shader("raygeneration")]
void rayGenHitObjectAndHint()
{
    Payload payload = emptyPayload();
    HitObject hit = HitObject.TraceRay(
        scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, rayOfThread(), payload);
    ReorderThread(hit, DispatchRaysIndex().x & 3, 2);
    HitObject.Invoke(scene, hit, payload);
    writeResults(payload);
}

[shader("miss")]
void missShader(inout Payload payload)
{
    payload.value = float4(10.0, float(rayIndex()), 0.0, 0.0);
}

[shader("closesthit")]
void triangleHit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(1.0, float(InstanceID()), attributes.barycentrics);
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

/// The ray generation entry points of [`PROGRAM`], first the plain one.
const RAY_GENERATION: [&str; 4] = [
    "rayGen",
    "rayGenHint",
    "rayGenHitObject",
    "rayGenHitObjectAndHint",
];

/// The rays along x and along y, whose origins are 0.25 apart and cover the
/// triangle, the box, and the gap between them.
const GRID: [u16; 2] = [24, 6];

/// Creates the pipeline of [`PROGRAM`] and its shader table, with one record
/// for each entry point of [`RAY_GENERATION`].
fn pipeline_and_table(device: &Device) -> (RayTracingPipeline, ShaderTable) {
    let entry_points = [
        &RAY_GENERATION[..],
        &["missShader", "triangleHit", "boxIntersect", "boxHit"],
    ]
    .concat();
    let linked = link_all(device.slang_session(), "reordering", PROGRAM, &entry_points);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let groups = [
        HitGroupDesc::new("triangles").with_closest_hit("triangleHit"),
        HitGroupDesc::new("boxes")
            .with_intersection("boxIntersect")
            .with_closest_hit("boxHit"),
    ];
    let sizes = RayTracingSizes {
        max_payload_size: 16,
        max_attribute_size: 8,
    };
    pipeline_and_table_of(
        device,
        &program,
        &RayTracingPipelineDesc::new(&groups, sizes),
        &ShaderTableDesc::new(&RAY_GENERATION)
            .with_miss(&["missShader"])
            .with_hit_groups(&["triangles", "boxes"]),
    )
}

/// Builds the triangle at the origin with the identifier 3 and the box at
/// x = 4 with the identifier 9 and the second hit group.
fn scene(device: &Device, queue: &CommandQueue) -> AccelerationStructure {
    let flags = AccelerationStructureBuildFlags::empty();
    let vertices = input_buffer(device, &TRIANGLE);
    let triangle = triangle(device, queue, &vertices, flags);
    let boxes = boxes(device, queue);
    let instances = device
        .create_instance_buffer(&[
            AccelerationStructureInstanceDesc::new(&triangle, IDENTITY).with_id(3),
            AccelerationStructureInstanceDesc::new(&boxes, translation(4.0))
                .with_id(9)
                .with_hit_group_offset(1),
        ])
        .expect("slang-rhi creates the instance buffer");
    top_level(device, queue, &instances, flags)
}

/// Returns the first two values that each ray of [`GRID`] writes, from the
/// positions of the triangle and the box.
fn expected() -> Vec<[f32; 2]> {
    let [width, height] = GRID;
    (0..height)
        .flat_map(|row| (0..width).map(move |column| (row, column)))
        .map(|(row, column)| {
            let x = 0.125 + 0.25 * f32::from(column);
            let y = 0.0625 + 0.25 * f32::from(row);
            if x + y < 1.0 {
                [1.0, 3.0]
            } else if (4.0..5.0).contains(&x) && y < 1.0 {
                [2.0, 9.0]
            } else {
                [10.0, f32::from(row * width + column)]
            }
        })
        .collect()
}

#[test]
fn a_reordered_ray_generation_shader_writes_the_values_of_the_plain_one() {
    let Some((device, messages)) = reordering_device(
        "gpu::ray_tracing::reordering::a_reordered_ray_generation_shader_writes_the_values_of_the_plain_one",
    ) else {
        return;
    };
    let queue = device.queue().expect("the device has a queue");
    let (pipeline, table) = pipeline_and_table(&device);
    let scene = scene(&device, &queue);
    let [width, height] = GRID;
    let [plain, reordered @ ..] = [0, 1, 2, 3].map(|record| {
        let results = float_buffer(&device, &vec![7.0; usize::from(width * height) * 4]);
        let encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        run_rays(
            &queue,
            encoder,
            (&pipeline, &table, record),
            [width.into(), height.into(), 1],
            |root| {
                set_buffer(root, "results", &results)?;
                set_scene(root, &scene)
            },
        );
        read(&device, &results)
    });
    let hits: Vec<_> = plain
        .as_chunks::<4>()
        .0
        .iter()
        .map(|[kind, second, ..]| [*kind, *second])
        .collect();
    assert_eq!(hits, expected());
    for (values, name) in reordered.iter().zip(&RAY_GENERATION[1..]) {
        assert_eq!(*values, plain, "{name}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_adapter_that_offers_reordering_also_offers_ray_tracing_pipelines() {
    let adapters = slang_rhi::adapters(DEVICE_TYPE).expect("slang-rhi lists the adapters");
    assert!(!adapters.is_empty(), "slang-rhi finds no adapter");
    for adapter in &adapters {
        let (options, messages) = options(false);
        let device =
            Device::new(&options.with_adapter(adapter)).expect("a device opens on the adapter");
        let info = device.info();
        let offered = info.shader_execution_reordering();
        eprintln!("{} offers reordering: {offered}", adapter.name());
        assert!(info.ray_tracing() || !offered, "{info:?}");
        assert_eq!(messages.errors(), []);
    }
}
