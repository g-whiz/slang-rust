use slango::{
    AdapterSelection, Batch, Buffer, Device, DispatchArguments, DrawArguments,
    DrawIndexedArguments, ErrorKind, IndirectPromise, Kernel, RenderPipelineOptions, Result,
    TextureFormat,
};

use super::{STEP, advance, assert_finishes, assert_refused, device};
use crate::common::{
    FLAT, GREEN, GREEN_PIXEL, RED, RED_PIXEL, Triangles, buffer, device_on, kernel, pixel_at, read,
    render_pipeline, texture,
};

/// A kernel that writes the arguments of a dispatch to the element 1.
const PLAN: &str = r#"
struct Arguments { uint x; uint y; uint z; };

RWStructuredBuffer<Arguments> arguments;
uniform uint3 groups;

[shader("compute")]
[numthreads(1, 1, 1)]
void plan() { arguments[1] = { groups.x, groups.y, groups.z }; }
"#;

/// A kernel that counts its threads.
const COUNT: &str = r#"
RWStructuredBuffer<uint> threads;

[shader("compute")]
[numthreads(4, 2, 1)]
void count() { InterlockedAdd(threads[0], 1); }
"#;

/// A kernel that writes the arguments of a draw of one triangle.
const PLAN_DRAW: &str = r#"
struct Arguments { uint vertices; uint instances; uint first_vertex; uint first_instance; };

RWStructuredBuffer<Arguments> arguments;
uniform uint first;

[shader("compute")]
[numthreads(1, 1, 1)]
void plan() { arguments[0] = { 3, 1, first, 0 }; }
"#;

/// Returns the promise for one command of a test of batches.
#[expect(
    unsafe_code,
    reason = "only a promise of the program makes an indirect command, and a test has no other way to one"
)]
pub(in crate::gpu) fn promise() -> IndirectPromise {
    // SAFETY: every argument buffer of these tests that reaches a command
    // holds counts within the limits of every device and the first instance 0,
    // no shader of such a command uses the buffer, and each command gets a
    // promise of its own.
    unsafe { IndirectPromise::new() }
}

/// Records the kernel of [`PLAN`], then the one of [`COUNT`] with the
/// arguments that the first wrote.
fn plan_and_count(
    batch: &mut Batch,
    [plan, count]: [&Kernel; 2],
    arguments: &Buffer<DispatchArguments>,
    threads: &Buffer<u32>,
    groups: [u32; 3],
) -> Result<()> {
    plan.call()
        .bind("arguments", arguments)
        .set("groups", groups)
        .record(batch, [1, 1, 1])?;
    count
        .call()
        .bind("threads", threads)
        .record_indirect(batch, arguments, 1, promise())
}

/// Counts the threads of dispatches whose arguments a kernel wrote, in one
/// batch and in separate submissions.
pub(in crate::gpu) fn assert_a_kernel_writes_the_arguments_of_the_next(
    device: &Device,
) -> Result<()> {
    let (plan, count) = (kernel(device, PLAN, "plan"), kernel(device, COUNT, "count"));
    let arguments = Buffer::<DispatchArguments>::zeroed(device, 2)?;
    let threads = Buffer::<u32>::zeroed(device, 1)?;
    let mut batch = device.batch()?;
    plan_and_count(&mut batch, [&plan, &count], &arguments, &threads, [3, 2, 5])?;
    plan_and_count(&mut batch, [&plan, &count], &arguments, &threads, [1, 1, 2])?;
    batch.submit()?;
    let in_one_batch = (3 * 2 * 5 + 2) * 8;
    assert_eq!(threads.read()?, [in_one_batch]);
    assert_eq!(
        arguments.read()?,
        [[0; 3], [1, 1, 2]].map(|thread_groups| DispatchArguments { thread_groups })
    );
    plan.call()
        .bind("arguments", &arguments)
        .set("groups", [4_u32, 3, 1])
        .dispatch([1, 1, 1])?;
    count
        .call()
        .bind("threads", &threads)
        .dispatch_indirect(&arguments, 1, promise())?;
    assert_eq!(threads.read()?, [in_one_batch + 4 * 3 * 8]);
    count
        .call()
        .bind("threads", &threads)
        .dispatch_indirect(&arguments, 0, promise())?;
    assert_eq!(
        threads.read()?,
        [in_one_batch + 4 * 3 * 8],
        "no groups run no thread"
    );
    Ok(())
}

/// Asserts that `device` refuses an indirect dispatch, alone and in a batch,
/// which still runs a direct one.
#[cfg(feature = "cpu")]
pub(in crate::gpu) fn assert_the_device_refuses_indirect_dispatches(device: &Device) -> Result<()> {
    let step = kernel(device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(device, 4)?;
    let arguments = Buffer::<DispatchArguments>::zeroed(device, 1)?;
    let mut call = step.call();
    call.bind("data", &data).set("step", 1_u32);
    let mut batch = device.batch()?;
    for result in [
        call.record_indirect(&mut batch, &arguments, 0, promise()),
        call.dispatch_indirect(&arguments, 0, promise()),
    ] {
        assert_refused(
            result,
            ErrorKind::Unsupported,
            "offers no indirect dispatches",
        );
    }
    advance(&mut batch, &step, &data, 2)?;
    batch.submit()?;
    assert_eq!(data.read()?, [2; 4]);
    Ok(())
}

#[test]
fn a_kernel_writes_the_arguments_of_the_next_dispatch() -> Result<()> {
    assert_a_kernel_writes_the_arguments_of_the_next(&device())
}

#[cfg(not(target_os = "windows"))]
#[test]
fn arguments_written_through_an_address_reach_the_next_dispatch() -> Result<()> {
    let device = device();
    let plan = kernel(
        &device,
        r#"
struct Arguments { uint x; uint y; uint z; };

uniform Arguments* arguments;

[shader("compute")]
[numthreads(1, 1, 1)]
void plan() { arguments[0] = { 1, 2, 3 }; }
"#,
        "plan",
    );
    let count = kernel(&device, COUNT, "count");
    let arguments = Buffer::<DispatchArguments>::zeroed(&device, 1)?;
    let threads = Buffer::<u32>::zeroed(&device, 1)?;
    let mut batch = device.batch()?;
    plan.call()
        .address("arguments", &arguments)
        .record(&mut batch, [1, 1, 1])?;
    let readback = batch.read_back(&arguments)?;
    count
        .call()
        .bind("threads", &threads)
        .record_indirect(&mut batch, &arguments, 0, promise())?;
    assert_finishes(&batch.submit()?)?;
    let written = DispatchArguments {
        thread_groups: [1, 2, 3],
    };
    assert_eq!(readback.try_read()?, Some(vec![written]));
    assert_eq!(threads.read()?, [6 * 8]);
    Ok(())
}

#[test]
fn a_kernel_writes_the_arguments_of_the_next_draw() -> Result<()> {
    const SIZE: u32 = 4;
    let device = device();
    let plan = kernel(&device, PLAN_DRAW, "plan");
    let pipeline = render_pipeline(&device, FLAT, &RenderPipelineOptions::default());
    let corners = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let triangles = Triangles::new(&device, &[(corners, RED), (corners, GREEN)]);
    let arguments = Buffer::<DrawArguments>::zeroed(&device, 1)?;
    let target = texture(&device, [SIZE, SIZE], TextureFormat::Rgba8Unorm);
    let mut draw = pipeline.draw();
    draw.vertex("input.position", &triangles.positions)
        .vertex("input.colour", &triangles.colours)
        .target(&target)
        .clear([0.0; 4])
        .instances(0);
    let mut call = plan.call();
    call.bind("arguments", &arguments);
    for (first, pixel) in [(3_u32, GREEN_PIXEL), (0, RED_PIXEL)] {
        call.set("first", first);
        let mut batch = device.batch()?;
        call.record(&mut batch, [1, 1, 1])?;
        draw.record_indirect(&mut batch, &arguments, 0, promise())?;
        batch.submit()?;
        assert_eq!(read(&target), [pixel; 16], "one batch from vertex {first}");
    }
    for (first, pixel) in [(3_u32, GREEN_PIXEL), (0, RED_PIXEL)] {
        call.set("first", first).dispatch([1, 1, 1])?;
        draw.submit_indirect(&arguments, 0, promise())?;
        assert_eq!(
            read(&target),
            [pixel; 16],
            "two submissions from vertex {first}"
        );
    }
    Ok(())
}

#[test]
fn an_indirect_draw_with_indices_takes_its_range_and_its_base_vertex() -> Result<()> {
    let device = device();
    let pipeline = render_pipeline(&device, FLAT, &RenderPipelineOptions::default());
    let left = [[-1.0, -1.0, 0.5], [0.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let everything = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let triangles = Triangles::new(&device, &[(left, GREEN), (everything, RED)]);
    let indices = buffer(&device, &[0_u32, 0, 0, 3, 4, 5]);
    let triangle = |base_vertex_location| DrawIndexedArguments {
        index_count_per_instance: 3,
        instance_count: 1,
        start_index_location: 3,
        base_vertex_location,
        start_instance_location: 0,
    };
    let arguments = Buffer::from_slice(&device, &[triangle(0), triangle(-3)])?;
    let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let mut draw = pipeline.draw();
    draw.vertex("input.position", &triangles.positions)
        .vertex("input.colour", &triangles.colours)
        .target(&target);
    let mut batch = device.batch()?;
    draw.record_indexed_indirect(&mut batch, &indices, &arguments, 0, promise())?;
    draw.record_indexed_indirect(&mut batch, &indices, &arguments, 1, promise())?;
    batch.submit()?;
    let pixels = read(&target);
    assert_eq!(pixel_at(&pixels, 4, 0, 3), GREEN_PIXEL);
    assert_eq!(pixel_at(&pixels, 4, 3, 0), RED_PIXEL);
    draw.submit_indexed_indirect(&indices, &arguments, 0, promise())?;
    assert_eq!(read(&target), [RED_PIXEL; 16]);
    Ok(())
}

#[test]
fn a_refused_indirect_dispatch_leaves_the_batch_usable() -> Result<()> {
    let (device, other) = (device(), device_on(AdapterSelection::Default));
    let step = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let good = Buffer::from_slice(
        &device,
        &[DispatchArguments {
            thread_groups: [1, 1, 1],
        }],
    )?;
    let mut batch = device.batch()?;
    advance(&mut batch, &step, &data, 1)?;
    let mut call = step.call();
    call.bind("data", &data);
    assert_refused(
        call.record_indirect(&mut batch, &good, 0, promise()),
        ErrorKind::InvalidArgument,
        "the parameter `step` of the kernel `advance` is not set",
    );
    call.set("step", 2_u32);
    let foreign = Buffer::<DispatchArguments>::zeroed(&other, 1)?;
    assert_refused(
        call.record_indirect(&mut batch, &foreign, 0, promise()),
        ErrorKind::InvalidArgument,
        "the argument buffer of the kernel `advance` belongs to another device",
    );
    assert_refused(
        call.record_indirect(&mut batch, &good, 1, promise()),
        ErrorKind::InvalidArgument,
        "the element 1 of a buffer of 1 elements",
    );
    let wide = Buffer::<[u32; 4]>::zeroed(&device, 1)?;
    assert_refused(
        call.dispatch_indirect(&wide, 0, promise()),
        ErrorKind::InvalidArgument,
        "elements of 16 bytes",
    );
    let mut elsewhere = other.batch()?;
    assert_refused(
        call.record_indirect(&mut elsewhere, &good, 0, promise()),
        ErrorKind::InvalidArgument,
        "the batch belongs to another device",
    );
    call.record_indirect(&mut batch, &good, 0, promise())?;
    batch.submit()?;
    assert_eq!(data.read()?, [5; 4]);
    Ok(())
}

#[test]
fn arguments_do_not_bind_to_a_structure_of_floats_or_to_a_matrix() -> Result<()> {
    let device = device();
    let arguments = Buffer::<DrawArguments>::zeroed(&device, 1)?;
    for (element, part) in [
        (
            "Floats",
            "without a value of the Slang type `uint` at byte 0",
        ),
        ("float2x2", "has elements that are not a structure"),
    ] {
        let source = format!(
            r#"
struct Floats {{ float x; float y; float z; float w; }};

RWStructuredBuffer<{element}> arguments;

[shader("compute")]
[numthreads(1, 1, 1)]
void clear() {{ arguments[0] = ({element})0; }}
"#
        );
        assert_refused(
            kernel(&device, &source, "clear")
                .call()
                .bind("arguments", &arguments)
                .dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument,
            part,
        );
    }
    Ok(())
}

#[test]
fn a_dispatch_that_binds_its_own_arguments_is_refused() -> Result<()> {
    let device = device();
    let arguments = Buffer::<DispatchArguments>::zeroed(&device, 2)?;
    let plan = kernel(&device, PLAN, "plan");
    let mut call = plan.call();
    call.bind("arguments", &arguments).set("groups", [1_u32; 3]);
    let mut batch = device.batch()?;
    for result in [
        call.record_indirect(&mut batch, &arguments, 0, promise()),
        call.dispatch_indirect(&arguments.clone(), 0, promise()),
    ] {
        assert_refused(
            result,
            ErrorKind::InvalidArgument,
            "holds the arguments of an indirect dispatch and is the argument of the parameter `arguments` of the kernel `plan`",
        );
    }
    call.record(&mut batch, [1, 1, 1])?;
    batch.submit()?;
    assert_eq!(arguments.read()?[1].thread_groups, [1; 3]);
    Ok(())
}

#[cfg(not(target_os = "windows"))]
#[test]
fn a_dispatch_that_takes_the_address_of_its_own_arguments_is_refused() -> Result<()> {
    let device = device();
    let kernel = kernel(
        &device,
        r#"
struct Arguments { uint x; uint y; uint z; };

uniform Arguments* arguments;

[shader("compute")]
[numthreads(1, 1, 1)]
void plan() { arguments[0].x = 1; }
"#,
        "plan",
    );
    let arguments = Buffer::<DispatchArguments>::zeroed(&device, 1)?;
    assert_refused(
        kernel
            .call()
            .address("arguments", &arguments)
            .dispatch_indirect(&arguments, 0, promise()),
        ErrorKind::InvalidArgument,
        "is the argument of the parameter `arguments` of the kernel `plan`",
    );
    Ok(())
}

#[test]
fn a_refused_indirect_draw_leaves_the_batch_usable() -> Result<()> {
    let (device, other) = (device(), device());
    let pipeline = render_pipeline(&device, FLAT, &RenderPipelineOptions::default());
    let corners = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let triangles = Triangles::new(&device, &[(corners, RED)]);
    let indices = buffer(&device, &[0_u32, 1, 2]);
    let arguments = buffer(
        &device,
        &[DrawArguments {
            vertex_count_per_instance: 3,
            instance_count: 1,
            ..DrawArguments::default()
        }],
    );
    let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let mut draw = pipeline.draw();
    draw.vertex("input.position", &triangles.positions)
        .vertex("input.colour", &triangles.colours)
        .target(&target);
    let mut batch = device.batch()?;
    assert_refused(
        draw.record_indirect(&mut batch, &triangles.colours, 0, promise()),
        ErrorKind::InvalidArgument,
        "without a 32-bit integer at byte 0",
    );
    assert_refused(
        draw.record_indexed_indirect(&mut batch, &indices, &arguments, 0, promise()),
        ErrorKind::InvalidArgument,
        "the arguments of an indirect draw with indices take 20 bytes",
    );
    let foreign = Buffer::<DrawArguments>::zeroed(&other, 1)?;
    let foreign_indexed = Buffer::<DrawIndexedArguments>::zeroed(&other, 1)?;
    for result in [
        draw.record_indirect(&mut batch, &foreign, 0, promise()),
        draw.record_indexed_indirect(&mut batch, &indices, &foreign_indexed, 0, promise()),
    ] {
        assert_refused(
            result,
            ErrorKind::InvalidArgument,
            "the argument buffer of the render pipeline of `vsMain` and `fsMain` belongs to another device",
        );
    }
    let mut elsewhere = other.batch()?;
    for result in [
        draw.record_indirect(&mut elsewhere, &arguments, 0, promise()),
        draw.record(&mut elsewhere, 3),
        draw.record_indexed(&mut elsewhere, &indices, 3),
    ] {
        assert_refused(
            result,
            ErrorKind::InvalidArgument,
            "the batch belongs to another device",
        );
    }
    draw.record_indirect(&mut batch, &arguments, 0, promise())?;
    assert_finishes(&batch.submit()?)?;
    assert_eq!(read(&target), [RED_PIXEL; 16]);
    Ok(())
}

#[test]
fn a_draw_that_uses_its_own_arguments_is_refused() -> Result<()> {
    let device = device();
    let pipeline = render_pipeline(
        &device,
        r#"
struct VIn { uint4 corner : CORNER; };

StructuredBuffer<uint4> tints;

[shader("vertex")]
float4 vsMain(VIn input) : SV_Position { return float4(input.corner); }

[shader("fragment")]
float4 fsMain() : SV_Target { return float4(tints[0]); }
"#,
        &RenderPipelineOptions::default(),
    );
    let corners = Buffer::<[u32; 4]>::zeroed(&device, 3)?;
    let tints = Buffer::<[u32; 4]>::zeroed(&device, 1)?;
    let indices = buffer(&device, &[0_u32; 5]);
    let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let mut draw = pipeline.draw();
    draw.vertex("input.corner", &corners)
        .bind("tints", &tints)
        .target(&target);
    let mut batch = device.batch()?;
    for (arguments, part) in [
        (
            &corners,
            "is the vertex buffer of the attribute `input.corner`",
        ),
        (&tints, "is the argument of the parameter `tints`"),
    ] {
        for result in [
            draw.record_indirect(&mut batch, arguments, 0, promise()),
            draw.submit_indirect(arguments, 0, promise()),
        ] {
            assert_refused(result, ErrorKind::InvalidArgument, part);
        }
    }
    assert_refused(
        draw.record_indexed_indirect(&mut batch, &indices, &indices, 0, promise()),
        ErrorKind::InvalidArgument,
        "elements of 4 bytes, and the arguments of an indirect draw with indices take 20 bytes",
    );
    Ok(())
}
