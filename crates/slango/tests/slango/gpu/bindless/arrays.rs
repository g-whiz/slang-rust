//! The tests of parameters that are arrays of handles, which no request can
//! set, on every way to run a shader.

use std::io::Write as _;

use slango::{
    Buffer, DispatchArguments, DrawArguments, DrawIndexedArguments, RayTracingPipeline,
    RenderPipelineOptions, ResourceTable, TextureFormat,
};

use super::super::batch::rhi::indirect::promise;
use super::assert_refused;
use super::refusals::INVALID;
use crate::common::{
    RayTracingFeature, bindless_device, bindless_ray_tracing_device, buffer, load, render_pipeline,
    texture,
};

const LINK_TIME: &str = "extern static const int COUNT = 2;";

/// A module whose code uses an array of handles.
struct Case {
    source: String,
    /// The path of the array.
    path: &'static str,
    /// The path of a plain value beside the array, which needs a value.
    value: Option<&'static str>,
    /// A part of the text that refuses the array.
    reason: &'static str,
}

/// Returns modules whose code reads the bindless heap, and one whose code reads
/// only the numbers of a handle, which it leaves out with one line where Slang
/// cannot compile it.
fn cases() -> Vec<Case> {
    let ty = "DescriptorHandle<StructuredBuffer<float>>";
    let settings = format!("struct Settings {{ float scale; {ty} lists[COUNT]; }};");
    let nested = "settings.scale * (*settings.lists[1])[0]";
    let of_type = "is of the Slang type `DescriptorHandle<StructuredBuffer<float";
    let mut cases = vec![
        Case {
            source: program(&format!("uniform {ty} lists[2];"), "(*lists[1])[0]"),
            path: "lists",
            value: None,
            reason: of_type,
        },
        Case {
            source: program(
                &format!("{LINK_TIME} {settings} ConstantBuffer<Settings> settings;"),
                nested,
            ),
            path: "settings.lists",
            value: Some("settings.scale"),
            reason: of_type,
        },
        Case {
            source: program(
                &format!("{LINK_TIME} {settings} uniform Settings settings;"),
                nested,
            ),
            path: "settings.lists",
            value: Some("settings.scale"),
            reason: of_type,
        },
    ];
    if cfg!(target_os = "windows") {
        let _ignored = writeln!(
            std::io::stderr(),
            "skipped: the shader that casts a handle to its numbers with bit_cast, because Slang generates no HLSL for it"
        );
    } else {
        cases.push(Case {
            source: program(
                &format!("{LINK_TIME} uniform {ty} lists[COUNT];"),
                "float(bit_cast<uint2>(lists[1]).x)",
            ),
            path: "lists",
            value: None,
            reason: "is an array whose length is a link-time constant",
        });
    }
    cases
}

/// Returns a module that computes `value` in an entry point of each kind.
fn program(declarations: &str, value: &str) -> String {
    format!(
        r#"
{declarations}
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() {{ output[0] = {value}; }}

[shader("vertex")]
float4 vsMain(float3 position : POSITION) : SV_Position {{ return float4(position, 1.0); }}

[shader("fragment")]
float4 fsMain() : SV_Target {{ return {value}; }}

[shader("raygeneration")]
void rayGen() {{ output[0] = {value}; }}
"#
    )
}

/// Asserts that `result` refuses the array of `case`, which no `request` can
/// set.
fn assert_array_refused(result: slango::Result<()>, case: &Case, request: &str) {
    let path = format!("`{}`", case.path);
    let request = format!("which no {request} can set");
    assert_refused(result, INVALID, &[&path, case.reason, &request]);
}

#[test]
fn no_dispatch_runs_with_an_array_of_handles_that_the_kernel_uses() -> slango::Result<()> {
    let name = "no_dispatch_runs_with_an_array_of_handles_that_the_kernel_uses";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let thread_groups = [1, 1, 1];
    let arguments = Buffer::from_slice(&device, &[DispatchArguments { thread_groups }])?;
    let output = buffer(&device, &[7.0_f32]);
    let mut table = ResourceTable::new(&device)?;
    let list = table.add_buffer(&buffer(&device, &[1.0_f32]))?;
    for case in cases() {
        let module = load(&device, &case.source);
        let kernel = module.kernel("run")?;
        let mut call = kernel.call();
        call.resources(&table).bind("output", &output);
        if let Some(value) = case.value {
            call.set(value, 1.0_f32);
        }
        let mut batch = device.batch()?;
        for result in [
            call.dispatch([1, 1, 1]),
            call.dispatch_groups([1, 1, 1]),
            call.dispatch_indirect(&arguments, 0, promise()),
            call.record(&mut batch, [1, 1, 1]),
            call.record_groups(&mut batch, [1, 1, 1]),
            call.record_indirect(&mut batch, &arguments, 0, promise()),
        ] {
            assert_array_refused(result, &case, "call");
        }
        batch.submit()?;
        call.handle(case.path, list);
        assert_array_refused(call.dispatch([1, 1, 1]), &case, "call");
        call.set(case.path, [[0_u32; 2]; 2]);
        assert_array_refused(call.dispatch([1, 1, 1]), &case, "call");
    }
    assert_eq!(output.read()?, [7.0]);
    Ok(())
}

#[test]
fn no_draw_runs_with_an_array_of_handles_that_the_shader_uses() -> slango::Result<()> {
    let name = "no_draw_runs_with_an_array_of_handles_that_the_shader_uses";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let counts = Buffer::<DrawArguments>::zeroed(&device, 1)?;
    let indexed = Buffer::<DrawIndexedArguments>::zeroed(&device, 1)?;
    let indices = buffer(&device, &[0_u32, 1, 2]);
    let corners = buffer(&device, &[[0.0_f32; 3]; 3]);
    let target = texture(&device, [2, 2], TextureFormat::Rgba8Unorm);
    let table = ResourceTable::new(&device)?;
    for case in cases() {
        let pipeline = render_pipeline(&device, &case.source, &RenderPipelineOptions::default());
        let mut draw = pipeline.draw();
        draw.resources(&table)
            .vertex("position", &corners)
            .target(&target);
        if let Some(value) = case.value {
            draw.set(value, 1.0_f32);
        }
        let mut batch = device.batch()?;
        for result in [
            draw.submit(3),
            draw.submit_indexed(&indices, 3),
            draw.submit_indirect(&counts, 0, promise()),
            draw.submit_indexed_indirect(&indices, &indexed, 0, promise()),
            draw.record(&mut batch, 3),
            draw.record_indexed(&mut batch, &indices, 3),
            draw.record_indirect(&mut batch, &counts, 0, promise()),
            draw.record_indexed_indirect(&mut batch, &indices, &indexed, 0, promise()),
        ] {
            assert_array_refused(result, &case, "draw");
        }
        batch.submit()?;
    }
    Ok(())
}

#[test]
fn no_trace_runs_with_an_array_of_handles_that_the_shader_uses() -> slango::Result<()> {
    let name = "no_trace_runs_with_an_array_of_handles_that_the_shader_uses";
    let needs = [RayTracingFeature::Pipelines];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    let output = buffer(&device, &[7.0_f32]);
    let table = ResourceTable::new(&device)?;
    for case in cases() {
        let pipeline = RayTracingPipeline::builder(&load(&device, &case.source))
            .ray_generation("rayGen")
            .max_payload_size(4)
            .max_attribute_size(8)
            .build()?;
        let mut trace = pipeline.trace("rayGen");
        trace.resources(&table).bind("output", &output);
        if let Some(value) = case.value {
            trace.set(value, 1.0_f32);
        }
        assert_array_refused(trace.dispatch([1, 1, 1]), &case, "trace");
        let mut batch = device.batch()?;
        assert_array_refused(trace.record(&mut batch, [1, 1, 1]), &case, "trace");
        batch.submit()?;
    }
    assert_eq!(output.read()?, [7.0]);
    Ok(())
}

#[test]
fn a_kernel_runs_beside_an_array_of_handles_that_it_does_not_use() -> slango::Result<()> {
    let name = "a_kernel_runs_beside_an_array_of_handles_that_it_does_not_use";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let output = Buffer::<f32>::zeroed(&device, 1)?;
    for length in ["2", "COUNT"] {
        let list = format!("uniform DescriptorHandle<StructuredBuffer<float>> lists[{length}];");
        let module = load(&device, &program(&format!("{LINK_TIME} {list}"), "3.0"));
        output.write(&[0.0])?;
        module
            .kernel("run")?
            .call()
            .bind("output", &output)
            .dispatch([1, 1, 1])?;
        assert_eq!(output.read()?, [3.0], "{length}");
    }
    Ok(())
}
