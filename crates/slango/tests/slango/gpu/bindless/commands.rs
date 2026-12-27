//! The tests of the commands of a batch, the indirect commands, and the linked
//! kernels that reach resources through handles.

use slango::{
    Batch, Blas, BlasGeometry, BlasOptions, Buffer, BufferHandle, DispatchArguments, DrawArguments,
    DrawIndexedArguments, ErrorKind, HitGroup, Instance, LinkOptions, LinkSession,
    RayTracingPipeline, RenderPipelineOptions, ResourceTable, TextureFormat, Tlas, TlasOptions,
};

use super::super::batch::rhi::indirect::promise;
use super::super::link::{link, source};
use super::super::ray_tracing::triangle;
use super::entries::{QUERY, scene};
use super::refusals::INVALID;
use super::{PIPELINE, TWO_KERNELS, assert_refused};
use crate::common::{
    BLUE, BLUE_PIXEL, RayTracingFeature, bindless_device, bindless_ray_tracing_device, buffer,
    load, read, render_pipeline, texture,
};

/// The corners of a triangle that covers the whole target.
const CORNERS: [[f32; 3]; 3] = [[-1.0, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]];

#[test]
fn an_indirect_dispatch_reaches_a_buffer_through_a_handle() -> slango::Result<()> {
    let name = "an_indirect_dispatch_reaches_a_buffer_through_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, TWO_KERNELS);
    let kernel = module.kernel("through")?;
    let thread_groups = [1, 1, 1];
    let arguments = Buffer::from_slice(&device, &[DispatchArguments { thread_groups }])?;
    let mut table = ResourceTable::new(&device)?;
    table.add_buffer(&arguments)?;
    let input = table.add_buffer(&buffer(&device, &[4_u32, 5]))?;
    let outputs = [
        Buffer::<u32>::zeroed(&device, 1)?,
        Buffer::<u32>::zeroed(&device, 1)?,
    ];
    let mut call = kernel.call();
    call.resources(&table).handle("input", input);
    call.bind("output", &outputs[0])
        .dispatch_indirect(&arguments, 0, promise())?;
    let mut batch = device.batch()?;
    call.bind("output", &outputs[1])
        .record_indirect(&mut batch, &arguments, 0, promise())?;
    batch.submit()?;
    for output in &outputs {
        assert_eq!(output.read()?, [5]);
    }
    let mut writing = ResourceTable::new(&device)?;
    writing.add_read_write_buffer(&arguments)?;
    let plain = module.kernel("plain")?;
    let mut call = plain.call();
    call.resources(&writing).bind("output", &outputs[0]);
    let parts = [
        "holds the arguments of an indirect dispatch",
        "that shaders write",
    ];
    assert_refused(
        call.dispatch_indirect(&arguments, 0, promise()),
        INVALID,
        &parts,
    );
    let mut batch = device.batch()?;
    assert_refused(
        call.record_indirect(&mut batch, &arguments, 0, promise()),
        INVALID,
        &parts,
    );
    call.record(&mut batch, [1, 1, 1])?;
    batch.submit()?;
    assert_eq!(outputs[0].read()?, [9]);
    Ok(())
}

#[test]
fn each_indirect_draw_reaches_a_buffer_through_a_handle() -> slango::Result<()> {
    let name = "each_indirect_draw_reaches_a_buffer_through_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let pipeline = render_pipeline(&device, PIPELINE, &RenderPipelineOptions::default());
    let counts = Buffer::from_slice(
        &device,
        &[DrawArguments {
            vertex_count_per_instance: 3,
            instance_count: 1,
            start_vertex_location: 0,
            start_instance_location: 0,
        }],
    )?;
    let indexed = Buffer::from_slice(
        &device,
        &[DrawIndexedArguments {
            index_count_per_instance: 3,
            instance_count: 1,
            start_index_location: 0,
            base_vertex_location: 0,
            start_instance_location: 0,
        }],
    )?;
    let indices = buffer(&device, &[0_u32, 1, 2]);
    let corners = buffer(&device, &CORNERS);
    let mut table = ResourceTable::new(&device)?;
    let colours = table.add_buffer(&buffer(&device, &[[1.0_f32, 0.0, 0.0, 1.0], BLUE]))?;
    let mut commands = ResourceTable::new(&device)?;
    commands.add_buffer(&counts)?;
    commands.add_buffer(&indexed)?;
    let targets = [(); 4].map(|()| texture(&device, [2, 2], TextureFormat::Rgba8Unorm));
    let draw = |target| {
        let mut draw = pipeline.draw();
        draw.resources(&table)
            .handle("colours", colours)
            .vertex("position", &corners)
            .target(target);
        draw
    };
    draw(&targets[0])
        .resources(&commands)
        .submit_indirect(&counts, 0, promise())?;
    draw(&targets[1])
        .resources(&commands)
        .submit_indexed_indirect(&indices, &indexed, 0, promise())?;
    let mut batch = device.batch()?;
    draw(&targets[2])
        .resources(&commands)
        .record_indirect(&mut batch, &counts, 0, promise())?;
    draw(&targets[3])
        .resources(&commands)
        .record_indexed_indirect(&mut batch, &indices, &indexed, 0, promise())?;
    batch.submit()?;
    for target in &targets {
        assert_eq!(read(target), [BLUE_PIXEL; 4]);
    }
    let mut writing = ResourceTable::new(&device)?;
    writing.add_read_write_buffer(&counts)?;
    writing.add_read_write_buffer(&indexed)?;
    let mut refused = draw(&targets[0]);
    refused.resources(&writing);
    assert_refused(
        refused.submit_indirect(&counts, 0, promise()),
        INVALID,
        &[
            "holds the arguments of an indirect draw",
            "that shaders write",
        ],
    );
    let mut batch = device.batch()?;
    assert_refused(
        refused.record_indexed_indirect(&mut batch, &indices, &indexed, 0, promise()),
        INVALID,
        &[
            "holds the arguments of an indirect draw with indices",
            "that shaders write",
        ],
    );
    Ok(())
}

/// Replaces each element `x` of a buffer behind a handle by `3 * x + 1`, so
/// that the result depends on the order of the commands.
const NEXT: &str = r#"
uniform DescriptorHandle<StructuredBuffer<uint>> input;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(2, 1, 1)]
void next(uint3 id : SV_DispatchThreadID) { output[id.x] = (*input)[id.x] * 3 + 1; }
"#;

#[test]
fn a_kernel_of_a_batch_reads_through_a_handle_what_an_earlier_one_wrote() -> slango::Result<()> {
    let name = "a_kernel_of_a_batch_reads_through_a_handle_what_an_earlier_one_wrote";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, NEXT);
    let kernel = module.kernel("next")?;
    let buffers = [
        buffer(&device, &[4_u32, 5]),
        Buffer::<u32>::zeroed(&device, 2)?,
        Buffer::<u32>::zeroed(&device, 4)?,
    ];
    let mut batch = device.batch()?;
    {
        let mut last = ResourceTable::new(&device)?;
        let mut first = ResourceTable::new(&device)?;
        let input = first.add_buffer(&buffers[0])?;
        kernel
            .call()
            .resources(&first)
            .handle("input", input)
            .bind("output", &buffers[1])
            .record(&mut batch, [2, 1, 1])?;
        let input = last.add_buffer(&buffers[1])?;
        kernel
            .call()
            .resources(&last)
            .handle("input", input)
            .bind("output", &buffers[2])
            .record_groups(&mut batch, [1, 1, 1])?;
    }
    batch.submit()?;
    assert_eq!(buffers[1].read()?, [13, 16]);
    assert_eq!(buffers[2].read()?, [40, 49, 0, 0]);
    Ok(())
}

#[test]
fn a_table_stays_attached_for_the_later_commands_of_a_batch() -> slango::Result<()> {
    let name = "a_table_stays_attached_for_the_later_commands_of_a_batch";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, NEXT);
    let kernel = module.kernel("next")?;
    let source = buffer(&device, &[4_u32, 5]);
    let output = Buffer::<u32>::zeroed(&device, 2)?;
    let mut reading = ResourceTable::new(&device)?;
    let input = reading.add_buffer(&source)?;
    let mut other = ResourceTable::new(&device)?;
    let copy = other.add_buffer(&buffer(&device, &[1_u32, 2]))?;
    let mut first = kernel.call();
    first
        .resources(&reading)
        .handle("input", input)
        .bind("output", &output);
    let mut second = kernel.call();
    second
        .resources(&other)
        .handle("input", copy)
        .bind("output", &source);
    let mut batch = device.batch()?;
    first.record(&mut batch, [2, 1, 1])?;
    assert_refused(
        second.record(&mut batch, [2, 1, 1]),
        INVALID,
        &[
            "is a read-only entry of an attached resource table",
            "because of a resource table that an earlier command of the batch attached",
        ],
    );
    assert_refused(
        batch.submit(),
        ErrorKind::Backend,
        &["record the commands again in a new batch"],
    );
    let mut batch = device.batch()?;
    second.record(&mut batch, [2, 1, 1])?;
    first.record(&mut batch, [2, 1, 1])?;
    batch.submit()?;
    assert_eq!(source.read()?, [4, 7]);
    assert_eq!(output.read()?, [13, 22]);
    Ok(())
}

#[test]
fn a_command_without_handles_refuses_to_write_an_entry_of_an_earlier_table() -> slango::Result<()> {
    let name = "a_command_without_handles_refuses_to_write_an_entry_of_an_earlier_table";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, TWO_KERNELS);
    let source = buffer(&device, &[4_u32, 5]);
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    let mut table = ResourceTable::new(&device)?;
    let input = table.add_buffer(&source)?;
    let mut batch = device.batch()?;
    module
        .kernel("through")?
        .call()
        .resources(&table)
        .handle("input", input)
        .bind("output", &output)
        .record(&mut batch, [1, 1, 1])?;
    let plain = module.kernel("plain")?;
    let mut call = plain.call();
    call.bind("output", &source);
    let refused = call.record(&mut batch, [1, 1, 1]);
    let text = refused.as_ref().err().map_or_default(ToString::to_string);
    assert!(!text.contains("`Buffer::write`"), "{text}");
    assert_refused(
        refused,
        INVALID,
        &[
            "is a read-only entry of an attached resource table",
            "because of a resource table that an earlier command of the batch attached",
        ],
    );
    let mut batch = device.batch()?;
    call.record(&mut batch, [1, 1, 1])?;
    batch.submit()?;
    assert_eq!(source.read()?, [9, 5]);
    Ok(())
}

/// Writes blue to each element of a buffer.
const FILL: &str = r#"
RWStructuredBuffer<float4> colours;

[shader("compute")]
[numthreads(1, 1, 1)]
void fill(uint3 id : SV_DispatchThreadID) { colours[id.x] = float4(0.0, 0.0, 1.0, 1.0); }
"#;

#[test]
fn a_recorded_draw_reaches_a_buffer_that_a_kernel_of_the_batch_wrote() -> slango::Result<()> {
    let name = "a_recorded_draw_reaches_a_buffer_that_a_kernel_of_the_batch_wrote";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, FILL);
    let kernel = module.kernel("fill")?;
    let pipeline = render_pipeline(&device, PIPELINE, &RenderPipelineOptions::default());
    let colours = Buffer::<[f32; 4]>::zeroed(&device, 2)?;
    let targets = [(); 2].map(|()| texture(&device, [2, 2], TextureFormat::Rgba8Unorm));
    let corners = buffer(&device, &CORNERS);
    let indices = buffer(&device, &[0_u32, 1, 2]);
    let mut table = ResourceTable::new(&device)?;
    let handle = table.add_buffer(&colours)?;
    let mut batch = device.batch()?;
    kernel
        .call()
        .bind("colours", &colours)
        .record(&mut batch, [2, 1, 1])?;
    let draw = |target| {
        let mut draw = pipeline.draw();
        draw.resources(&table)
            .handle("colours", handle)
            .vertex("position", &corners)
            .target(target);
        draw
    };
    draw(&targets[0]).record(&mut batch, 3)?;
    draw(&targets[1]).record_indexed(&mut batch, &indices, 3)?;
    batch.submit()?;
    for target in &targets {
        assert_eq!(read(target), [BLUE_PIXEL; 4]);
    }
    Ok(())
}

/// Traces one ray against a structure behind a handle.
const TRACE: &str = r#"
struct Payload { float distance; };

uniform DescriptorHandle<RaytracingAccelerationStructure> scene;
RWStructuredBuffer<float> output;

[shader("raygeneration")]
void rayGen()
{
    float x = DispatchRaysIndex().x == 0 ? 0.25 : 9.0;
    RayDesc ray = { float3(x, 0.25, -1.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    Payload payload = { 0.0 };
    TraceRay(*scene, RAY_FLAG_NONE, 0xFF, 0, 0, 0, ray, payload);
    output[DispatchRaysIndex().x] = payload.distance;
}

[shader("miss")]
void miss(inout Payload payload) { payload.distance = -1.0; }

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.distance = RayTCurrent();
}
"#;

#[test]
fn a_recorded_trace_reaches_a_structure_through_a_handle() -> slango::Result<()> {
    let name = "a_recorded_trace_reaches_a_structure_through_a_handle";
    let needs = [
        RayTracingFeature::AccelerationStructures,
        RayTracingFeature::Pipelines,
    ];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    let pipeline = RayTracingPipeline::builder(&load(&device, TRACE))
        .ray_generation("rayGen")
        .miss("miss")
        .hit_group(HitGroup::new("triangles").with_closest_hit("hit"))
        .max_payload_size(4)
        .max_attribute_size(8)
        .build()?;
    let output = Buffer::<f32>::zeroed(&device, 2)?;
    let mut batch = device.batch()?;
    {
        let mut table = ResourceTable::new(&device)?;
        let handle = table.add_tlas(&scene(&device)?)?;
        pipeline
            .trace("rayGen")
            .resources(&table)
            .handle("scene", handle)
            .bind("output", &output)
            .record(&mut batch, [2, 1, 1])?;
    }
    batch.submit()?;
    assert_eq!(output.read()?, [2.0, -1.0]);
    Ok(())
}

/// A module that reads a buffer behind a handle with a function of another
/// module.
const LINKED: &str = r#"
import doubled;

uniform DescriptorHandle<StructuredBuffer<uint>> input;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void linked() { output[0] = doubled(input, 1); }
"#;

const DOUBLED: &str = r"
module doubled;

public uint doubled(DescriptorHandle<StructuredBuffer<uint>> input, uint index)
{
    return (*input)[index] * 2;
}
";

#[test]
fn a_linked_kernel_reaches_a_buffer_through_a_handle() -> slango::Result<()> {
    let name = "a_linked_kernel_reaches_a_buffer_through_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let session = LinkSession::new(&device)?;
    let doubled = source(&session, "doubled", DOUBLED);
    let entry = source(&session, "entry", LINKED);
    let module = link(&session, &[&entry, &doubled], &LinkOptions::new());
    let kernel = module.kernel("linked")?;
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    let mut table = ResourceTable::new(&device)?;
    let input = table.add_buffer(&buffer(&device, &[4_u32, 5]))?;
    kernel
        .call()
        .resources(&table)
        .handle("input", input)
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [10]);
    Ok(())
}

/// Reads the second element of the buffer behind each handle of a buffer.
const LISTS: &str = r#"
StructuredBuffer<DescriptorHandle<StructuredBuffer<uint>>> lists;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void second() { output[0] = (*lists[0])[1]; }
"#;

#[test]
fn a_submission_refuses_handles_that_were_written_after_the_recording() -> slango::Result<()> {
    let name = "a_submission_refuses_handles_that_were_written_after_the_recording";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, LISTS);
    let kernel = module.kernel("second")?;
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    let values = buffer(&device, &[4_u32, 5]);
    let mut table = ResourceTable::new(&device)?;
    let known = table.add_buffer(&values)?;
    let lists = buffer(&device, &[known]);
    let mut other = ResourceTable::new(&device)?;
    let foreign = other.add_buffer(&buffer(&device, &[6_u32, 7]))?;
    let record = |table: &ResourceTable| -> slango::Result<Batch> {
        let mut batch = device.batch()?;
        kernel
            .call()
            .resources(table)
            .bind("lists", &lists)
            .bind("output", &output)
            .record(&mut batch, [1, 1, 1])?;
        Ok(batch)
    };
    let batch = record(&table)?;
    lists.write(&[foreign])?;
    assert_refused(
        batch.submit(),
        INVALID,
        &["cannot submit a batch", "is not attached"],
    );
    lists.write(&[known])?;
    let batch = record(&table)?;
    let late = table.add_buffer(&buffer(&device, &[8_u32, 9]))?;
    lists.write(&[late])?;
    assert_refused(
        batch.submit(),
        INVALID,
        &["cannot submit a batch", "is not attached"],
    );
    assert_eq!(output.read()?, [0]);
    record(&table)?.submit()?;
    assert_eq!(output.read()?, [9]);
    let unknown = Buffer::<BufferHandle<u32>>::zeroed(&device, 1)?;
    let error = kernel
        .call()
        .resources(&table)
        .bind("lists", &unknown)
        .bind("output", &output)
        .dispatch([1, 1, 1])
        .err()
        .map_or_default(|error| error.to_string());
    assert!(error.contains("`Buffer::write`"), "{error}");
    assert!(!error.contains("earlier command"), "{error}");
    Ok(())
}

#[test]
fn a_submission_refuses_a_structure_behind_a_handle_that_became_stale() -> slango::Result<()> {
    let name = "a_submission_refuses_a_structure_behind_a_handle_that_became_stale";
    let needs = [
        RayTracingFeature::AccelerationStructures,
        RayTracingFeature::RayQueries,
    ];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    let module = load(&device, QUERY);
    let kernel = module.kernel("query")?;
    let corners = triangle(0.0, 1.0);
    let options = BlasOptions::default().with_allow_update(true);
    let blas = Blas::new(&device, &[BlasGeometry::triangles(&corners)], &options)?;
    let scene = Tlas::new(&device, &[Instance::new(&blas)], &TlasOptions::default())?;
    let output = Buffer::<f32>::zeroed(&device, 1)?;
    let mut table = ResourceTable::new(&device)?;
    let handle = table.add_tlas(&scene)?;
    let mut batch = device.batch()?;
    kernel
        .call()
        .resources(&table)
        .handle("scene", handle)
        .bind("output", &output)
        .record(&mut batch, [1, 1, 1])?;
    blas.update(&[BlasGeometry::triangles(&corners)])?;
    assert_refused(
        batch.submit(),
        INVALID,
        &["cannot submit a batch", "is stale"],
    );
    assert_eq!(output.read()?, [0.0]);
    Ok(())
}
