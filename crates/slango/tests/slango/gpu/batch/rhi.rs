pub(in crate::gpu) mod group;
pub(in crate::gpu) mod indirect;
pub(in crate::gpu) mod readback;
mod texture;
pub(in crate::gpu) mod timer;

use std::time::Duration;

use slango::{
    AdapterSelection, Batch, Blas, BlasGeometry, BlasOptions, Buffer, Device, Error, ErrorKind,
    FilterMode, Instance, Kernel, RenderPipelineOptions, Result, Submission, TextureFormat, Tlas,
    TlasOptions,
};

use crate::common::{
    BLUE, BLUE_PIXEL, FLAT, GREEN, GREEN_PIXEL, RED, RED_PIXEL, RayTracingFeature, Triangles,
    buffer, device_on, kernel, load, pixel_at, quad_pipeline, ray_tracing_device, read,
    render_pipeline, sampler, texture,
};
use crate::gpu::ray_tracing::pipeline::{
    ADD_FIVE_MISS, NEEDS, PLAIN_MISS, RAYS, Scene, TRIANGLE_HIT, assert_results,
};
use crate::gpu::ray_tracing::triangle;

/// Long enough for every test, also on a software adapter.
const LONG: Duration = Duration::from_secs(60);

/// A kernel that replaces each element `x` by `3 * x + step`, so that the
/// result depends on the order of the steps.
const STEP: &str = r#"
RWStructuredBuffer<uint> data;
uniform uint step;

[shader("compute")]
[numthreads(4, 1, 1)]
void advance(uint3 id : SV_DispatchThreadID) { data[id.x] = data[id.x] * 3 + step; }
"#;

/// A kernel that writes the elements of `source` plus 1 to `target`.
const COPY: &str = r#"
StructuredBuffer<uint> source;
RWStructuredBuffer<uint> target;

[shader("compute")]
[numthreads(4, 1, 1)]
void copy(uint3 id : SV_DispatchThreadID) { target[id.x] = source[id.x] + 1; }
"#;

/// A part of the error of every call with a batch after slang-rhi failed while
/// a command was recorded.
const POISONED: &str = "slang-rhi failed while an earlier command of the batch was recorded";

fn device() -> Device {
    device_on(AdapterSelection::Default)
}

/// Asserts that `result` is an error of the kind `kind` whose text holds
/// `part`.
fn assert_refused<T>(result: Result<T>, kind: ErrorKind, part: &str) {
    let error: Error = result.err().expect("the call fails");
    let text = error.to_string();
    assert_eq!(error.kind(), kind, "{text}");
    assert!(text.contains(part), "`{text}` holds `{part}`");
}

fn assert_finishes(submission: &Submission) -> Result<()> {
    assert!(submission.wait(LONG)?, "the submission finishes");
    assert!(submission.is_complete()?);
    Ok(())
}

/// Records one step of the kernel `advance` of [`STEP`].
fn advance(batch: &mut Batch, kernel: &Kernel, data: &Buffer<u32>, step: u32) -> Result<()> {
    kernel
        .call()
        .bind("data", data)
        .set("step", step)
        .record(batch, [4, 1, 1])
}

/// Records a chain of commands that each write the buffer that the one before
/// wrote, checks the result, and returns the submission.
pub(in crate::gpu) fn assert_commands_run_in_the_order_of_their_recording(
    device: &Device,
) -> Result<Submission> {
    let kernel = kernel(device, STEP, "advance");
    let start = [0_u32, 1, 2, 3];
    let data = Buffer::from_slice(device, &start)?;
    let mut batch = device.batch()?;
    let mut call = kernel.call();
    call.bind("data", &data);
    let mut expected = start;
    for step in 1..=16_u32 {
        call.set("step", step);
        if step % 2 == 0 {
            call.record(&mut batch, [4, 1, 1])?;
        } else {
            call.record_groups(&mut batch, [1, 1, 1])?;
        }
        expected = expected.map(|value| value * 3 + step);
    }
    assert_eq!(data.read()?, start, "nothing runs before the submission");
    let submission = batch.submit()?;
    assert_eq!(data.read()?, expected);
    Ok(submission)
}

/// Runs a chain of copies whose inner buffers the program drops, some before
/// the submission and one right after it.
pub(in crate::gpu) fn assert_a_batch_keeps_the_buffers_of_its_commands(
    device: &Device,
) -> Result<()> {
    let kernel = kernel(device, COPY, "copy");
    let target = Buffer::<u32>::zeroed(device, 4)?;
    let last = Buffer::<u32>::zeroed(device, 4)?;
    let mut batch = device.batch()?;
    {
        let source = Buffer::from_slice(device, &[10_u32, 20, 30, 40])?;
        let between = Buffer::<u32>::zeroed(device, 4)?;
        let mut copy = |from: &Buffer<u32>, to: &Buffer<u32>| {
            kernel
                .call()
                .bind("source", from)
                .bind("target", to)
                .record(&mut batch, [4, 1, 1])
        };
        copy(&source, &between)?;
        copy(&between, &last)?;
        copy(&last, &target)?;
    }
    drop(kernel);
    let replacement = Buffer::from_slice(device, &[7_u32; 4])?;
    batch.submit()?;
    drop(last);
    assert_eq!(target.read()?, [13, 23, 33, 43]);
    assert_eq!(replacement.read()?, [7; 4]);
    Ok(())
}

#[test]
fn the_commands_of_a_batch_run_in_the_order_of_their_recording() -> Result<()> {
    assert_finishes(&assert_commands_run_in_the_order_of_their_recording(
        &device(),
    )?)
}

#[test]
fn a_batch_keeps_the_buffers_that_its_commands_bind() -> Result<()> {
    assert_a_batch_keeps_the_buffers_of_its_commands(&device())
}

#[cfg(not(target_os = "windows"))]
#[test]
fn a_batch_keeps_the_buffer_whose_address_a_command_takes() -> Result<()> {
    let device = device();
    let kernel = kernel(
        &device,
        r#"
uniform uint* source;
uniform uint* target;

[shader("compute")]
[numthreads(4, 1, 1)]
void copy(uint3 id : SV_DispatchThreadID) { target[id.x] = source[id.x] + 1; }
"#,
        "copy",
    );
    let target = Buffer::<u32>::zeroed(&device, 4)?;
    let source = Buffer::from_slice(&device, &[1_u32, 2, 3, 4])?;
    let between = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    for (from, to) in [(&source, &between), (&between, &target)] {
        kernel
            .call()
            .address("source", from)
            .address("target", to)
            .record(&mut batch, [4, 1, 1])?;
    }
    drop((source, between));
    let replacement = Buffer::from_slice(&device, &[7_u32; 4])?;
    batch.submit()?;
    assert_eq!(target.read()?, [3, 4, 5, 6]);
    assert_eq!(replacement.read()?, [7; 4]);
    Ok(())
}

#[test]
fn a_later_submission_reads_what_an_earlier_one_wrote() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let submissions = (1..=3)
        .map(|step| {
            let mut batch = device.batch()?;
            advance(&mut batch, &kernel, &data, step)?;
            batch.submit()
        })
        .collect::<Result<Vec<_>>>()?;
    for submission in submissions.iter().rev() {
        assert_finishes(submission)?;
    }
    assert_eq!(data.read()?, [18; 4]);
    Ok(())
}

#[test]
fn two_open_batches_run_in_the_order_of_their_submission() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut second = device.batch()?;
    let mut first = device.batch()?;
    advance(&mut second, &kernel, &data, 5)?;
    advance(&mut first, &kernel, &data, 1)?;
    first.submit()?;
    second.submit()?;
    assert_eq!(data.read()?, [8; 4]);
    Ok(())
}

/// Asks for the end of a costly submission right after it started. A device
/// that is done already may say so, but a wait that ran out of time may not.
#[test]
fn a_wait_that_ends_before_the_submission_does_not_report_its_end() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, timer::WORK, "work");
    let data = Buffer::<u32>::zeroed(&device, 64)?;
    let mut batch = device.batch()?;
    kernel
        .call()
        .bind("data", &data)
        .set("rounds", 20_000_000_u32)
        .record(&mut batch, [64, 1, 1])?;
    let submission = batch.submit()?;
    for timeout in [Duration::ZERO, Duration::from_millis(1)] {
        let finished = submission.wait(timeout)?;
        assert!(
            !finished || submission.is_complete()?,
            "the wait of {timeout:?} reports the end of running work"
        );
    }
    assert_finishes(&submission)
}

#[test]
fn a_batch_without_commands_is_submitted_and_finishes() -> Result<()> {
    assert_finishes(&device().batch()?.submit()?)
}

#[test]
fn a_dropped_batch_runs_nothing() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    advance(&mut batch, &kernel, &data, 1)?;
    drop(batch);
    assert_finishes(&device.batch()?.submit()?)?;
    assert_eq!(data.read()?, [0; 4]);
    Ok(())
}

#[test]
fn a_call_outside_a_batch_runs_before_the_open_batch() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    advance(&mut batch, &kernel, &data, 1)?;
    data.write(&[10; 4])?;
    advance(&mut batch, &kernel, &data, 2)?;
    kernel
        .call()
        .bind("data", &data)
        .set("step", 5_u32)
        .dispatch([4, 1, 1])?;
    assert_eq!(data.read()?, [35; 4]);
    batch.submit()?;
    assert_eq!(data.read()?, [(35 * 3 + 1) * 3 + 2; 4]);
    Ok(())
}

#[test]
fn a_refused_call_leaves_the_batch_usable() -> Result<()> {
    let (device, other) = (device(), device());
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut batch = device.batch()?;
    advance(&mut batch, &kernel, &data, 1)?;
    assert_refused(
        kernel
            .call()
            .bind("data", &data)
            .record(&mut batch, [4, 1, 1]),
        ErrorKind::InvalidArgument,
        "the parameter `step` of the kernel `advance` is not set",
    );
    assert_refused(
        kernel
            .call()
            .bind("data", &data)
            .set("step", 1_u32)
            .record_groups(&mut batch, [u32::MAX, 1, 1]),
        ErrorKind::InvalidArgument,
        "thread groups along the x axis",
    );
    let mut foreign = other.batch()?;
    assert_refused(
        advance(&mut foreign, &kernel, &data, 1),
        ErrorKind::InvalidArgument,
        "the batch belongs to another device",
    );
    assert_finishes(&foreign.submit()?)?;
    advance(&mut batch, &kernel, &data, 2)?;
    batch.submit()?;
    assert_eq!(data.read()?, [5; 4]);
    Ok(())
}

#[test]
fn recorded_draws_keep_the_pixels_of_the_draws_before_them() -> Result<()> {
    const SIZE: u32 = 4;
    let device = device();
    let pipeline = render_pipeline(&device, FLAT, &RenderPipelineOptions::default());
    let target = texture(&device, [SIZE, SIZE], TextureFormat::Rgba8Unorm);
    let everything = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let left = [[-1.0, -1.0, 0.5], [0.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let background = Triangles::new(&device, &[(everything, RED)]);
    let corners = Triangles::new(&device, &[(left, GREEN)]);
    let quad = [
        [0.0, -1.0, 0.5],
        [1.0, -1.0, 0.5],
        [1.0, 1.0, 0.5],
        [0.0, 1.0, 0.5_f32],
    ];
    let positions = buffer(&device, &quad);
    let colours = buffer(&device, &[BLUE; 4]);
    let indices = buffer(&device, &[0_u32, 1, 2, 0, 2, 3]);
    let mut batch = device.batch()?;
    for (triangles, clear) in [(&background, true), (&corners, false)] {
        let mut draw = pipeline.draw();
        draw.vertex("input.position", &triangles.positions)
            .vertex("input.colour", &triangles.colours)
            .target(&target);
        if clear {
            draw.clear([0.0; 4]);
        }
        draw.record(&mut batch, triangles.vertices)?;
    }
    let mut draw = pipeline.draw();
    draw.vertex("input.position", &positions)
        .vertex("input.colour", &colours)
        .target(&target);
    assert_refused(
        draw.record_indexed(&mut batch, &indices, 7),
        ErrorKind::InvalidArgument,
        "draws 7 indices, and the index buffer holds 6",
    );
    draw.record_indexed(&mut batch, &indices, 6)?;
    drop(draw);
    drop((positions, colours, indices, background, corners, pipeline));
    assert_eq!(read(&target), [[0; 4]; 16]);
    batch.submit()?;
    let pixels = read(&target);
    assert_eq!(pixel_at(&pixels, SIZE, 0, 3), GREEN_PIXEL);
    assert_eq!(pixel_at(&pixels, SIZE, 1, 0), RED_PIXEL);
    for y in 0..SIZE {
        assert_eq!(pixel_at(&pixels, SIZE, 3, y), BLUE_PIXEL);
    }
    Ok(())
}

#[test]
fn a_failure_of_slang_rhi_makes_every_later_call_on_the_batch_fail() -> Result<()> {
    let device = device();
    let kernel = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let pipeline = quad_pipeline(&device);
    let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let positions = buffer(&device, &[[-1.0_f32, -1.0], [3.0, -1.0], [-1.0, 3.0]]);
    let uvs = buffer(&device, &[[0.0_f32, 0.0]; 3]);
    let sampler = sampler(&device, FilterMode::Nearest);
    let identity: [[f32; 4]; 4] = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let mut batch = device.batch()?;
    advance(&mut batch, &kernel, &data, 1)?;
    assert_refused(
        pipeline
            .draw()
            .set("transform", identity)
            .texture("image", &target)
            .sampler("imageSampler", &sampler)
            .vertex("input.position", &positions)
            .vertex("input.uv", &uvs)
            .target(&target)
            .record(&mut batch, 3),
        ErrorKind::Backend,
        "slang-rhi rejected the draw",
    );
    assert_refused(
        advance(&mut batch, &kernel, &data, 2),
        ErrorKind::Backend,
        POISONED,
    );
    assert_refused(
        kernel.call().record(&mut batch, [4, 1, 1]),
        ErrorKind::Backend,
        POISONED,
    );
    assert_refused(batch.submit(), ErrorKind::Backend, POISONED);
    assert_eq!(data.read()?, [0; 4]);
    let mut batch = device.batch()?;
    advance(&mut batch, &kernel, &data, 4)?;
    assert_finishes(&batch.submit()?)?;
    assert_eq!(data.read()?, [4; 4]);
    Ok(())
}

#[test]
fn a_recorded_trace_gives_the_results_of_a_single_trace() -> Result<()> {
    let Some(scene) = ray_tracing_device(
        "gpu::batch::rhi::a_recorded_trace_gives_the_results_of_a_single_trace",
        NEEDS,
    )
    .map(Scene::on) else {
        return Ok(());
    };
    let pipeline = scene.pipeline();
    let rays = [RAYS[0], RAYS[5], RAYS[4]];
    let origins = Buffer::from_slice(&scene.device, &rays)?;
    let results = [
        Buffer::<[f32; 4]>::zeroed(&scene.device, 3)?,
        Buffer::<[f32; 4]>::zeroed(&scene.device, 3)?,
    ];
    let mut batch = scene.device.batch()?;
    let mut elsewhere = device().batch()?;
    for (ray_generation, results) in ["rayGen", "rayGenSecond"].into_iter().zip(&results) {
        let mut trace = pipeline.trace(ray_generation);
        trace
            .tlas("scene", &scene.tlas)
            .bind("origins", &origins)
            .bind("results", results)
            .set("callable", 0_u32);
        assert_refused(
            trace.record(&mut batch, [u32::MAX, u32::MAX, 1]),
            ErrorKind::InvalidArgument,
            "rays",
        );
        assert_refused(
            trace.record(&mut elsewhere, [3, 1, 1]),
            ErrorKind::InvalidArgument,
            "the batch belongs to another device",
        );
        trace.record(&mut batch, [3, 1, 1])?;
    }
    drop((pipeline, origins, scene));
    batch.submit()?;
    let [traced, second] = results;
    assert_results(&traced.read()?, &[TRIANGLE_HIT, ADD_FIVE_MISS, PLAIN_MISS]);
    assert_results(
        &second.read()?,
        &[
            [77.0, 0.0, 0.0, 0.0],
            [77.0, 1.0, 0.0, 0.0],
            [77.0, 2.0, 0.0, 0.0],
        ],
    );
    Ok(())
}

#[test]
fn a_submission_fails_when_a_structure_was_updated_after_the_recording() -> Result<()> {
    let Some(device) = ray_tracing_device(
        "gpu::batch::rhi::a_submission_fails_when_a_structure_was_updated_after_the_recording",
        &[
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::RayQueries,
        ],
    ) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
RaytracingAccelerationStructure scene;
RWStructuredBuffer<uint> hits;

[shader("compute")]
[numthreads(1, 1, 1)]
void query()
{
    RayDesc ray = { float3(0.25, 0.25, 0.0), 0.0, float3(0.0, 0.0, 1.0), 10.0 };
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    q.Proceed();
    hits[0] += q.CommittedStatus() == COMMITTED_NOTHING ? 100 : 1;
}
"#,
    );
    let query = module.kernel("query")?;
    let hits = Buffer::<u32>::zeroed(&device, 1)?;
    let corners = triangle(0.0, 1.0);
    let blas = Blas::new(
        &device,
        &[BlasGeometry::triangles(&corners)],
        &BlasOptions::default().with_allow_update(true),
    )?;
    let tlas = Tlas::new(
        &device,
        &[Instance::new(&blas)],
        &TlasOptions::default().with_allow_update(true),
    )?;
    let mut call = query.call();
    call.tlas("scene", &tlas).bind("hits", &hits);
    let mut batch = device.batch()?;
    call.record(&mut batch, [1, 1, 1])?;
    blas.update(&[BlasGeometry::triangles(&corners)])?;
    assert_refused(
        call.record(&mut batch, [1, 1, 1]),
        ErrorKind::InvalidArgument,
        "is stale",
    );
    assert_refused(
        batch.submit(),
        ErrorKind::InvalidArgument,
        "cannot submit a batch",
    );
    assert_eq!(hits.read()?, [0]);
    tlas.update(&[Instance::new(&blas)])?;
    let mut batch = device.batch()?;
    call.record(&mut batch, [1, 1, 1])?;
    assert_finishes(&batch.submit()?)?;
    assert_eq!(hits.read()?, [1]);
    Ok(())
}
