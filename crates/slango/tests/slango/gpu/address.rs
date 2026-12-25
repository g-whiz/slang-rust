//! The tests of pointer parameters and of `Call::address`.
//!
//! The tests of the CPU and CUDA devices call
//! [`assert_kernels_read_and_write_through_addresses`].

use std::fs;
use std::path::PathBuf;

use slango::{
    AdapterSelection, Buffer, Device, Error, ErrorKind, Module, RenderPipeline,
    RenderPipelineOptions, Result,
};

#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
use crate::common::kernel;
#[cfg(feature = "rhi")]
use crate::common::ray_tracing_device;
use crate::common::{device_on, load};

/// Whether the device of the default options has no pointers in shaders, so
/// that no entry point that declares one can run on it.
const REFUSES_DECLARED_POINTERS: bool = cfg!(all(feature = "rhi", target_os = "windows"));

fn device() -> Device {
    device_on(AdapterSelection::Default)
}

fn assert_refused<T>(result: Result<T>, kind: ErrorKind, parts: &[&str]) {
    let error: Error = result.err().expect("the call fails");
    assert_eq!(error.kind(), kind, "{error}");
    let text = error.to_string();
    for part in parts {
        assert!(text.contains(part), "`{text}` holds `{part}`");
    }
}

#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
const FILL: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(4, 1, 1)]
void fill(uint3 id : SV_DispatchThreadID) { values[id.x] = float(id.x + 1); }
"#;

#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
const DOUBLE: &str = r#"
struct Target { float* ptr; };
struct Places { uint count; Target target; };

uniform float* source;
ConstantBuffer<Places> places;

[shader("compute")]
[numthreads(4, 1, 1)]
void double_each(uint3 id : SV_DispatchThreadID)
{
    if (id.x < places.count) { places.target.ptr[id.x] = source[id.x] * 2.0; }
}
"#;

#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
const NEGATE: &str = r#"
[shader("compute")]
[numthreads(4, 1, 1)]
void negate(uint3 id : SV_DispatchThreadID, uniform float* values, uniform float offset)
{
    values[id.x] = offset - values[id.x];
}
"#;

#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
const SCALE: &str = r#"
struct Range { uint first; uint count; };
struct Places { Range range; float* source; float* target; float gain; };

[shader("compute")]
[numthreads(4, 1, 1)]
void scale(
    uint3 id : SV_DispatchThreadID,
    uniform ConstantBuffer<Places> places,
    uniform Places others)
{
    if (id.x >= places.range.first && id.x < places.range.count)
    {
        places.target[id.x] = places.source[id.x] * places.gain + others.source[id.x] * others.gain;
    }
    if (id.x < others.range.count) { others.target[id.x] = others.gain; }
}
"#;

#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
const COPY: &str = r#"
StructuredBuffer<float> source;
RWStructuredBuffer<float> target;

[shader("compute")]
[numthreads(4, 1, 1)]
void copy(uint3 id : SV_DispatchThreadID) { target[id.x] = source[id.x]; }
"#;

/// Checks that a kernel that reads one buffer and writes another through
/// addresses sees what the dispatches before it wrote, through a parameter
/// and through an address, and that a dispatch and a read after it see what
/// it wrote.
#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
pub(super) fn assert_kernels_read_and_write_through_addresses(device: &Device) -> Result<()> {
    let fill = kernel(device, FILL, "fill");
    let double = kernel(device, DOUBLE, "double_each");
    let negate = kernel(device, NEGATE, "negate");
    let copy = kernel(device, COPY, "copy");
    let output = Buffer::<f32>::zeroed(device, 4)?;
    let doubled = Buffer::<f32>::zeroed(device, 4)?;
    {
        let values = Buffer::<f32>::zeroed(device, 4)?;
        fill.call().bind("values", &values).dispatch([4, 1, 1])?;
        double
            .call()
            .address("source", &values)
            .set("places.count", 3_u32)
            .address("places.target.ptr", &doubled)
            .dispatch([4, 1, 1])?;
    }
    negate
        .call()
        .address("values", &doubled)
        .set("offset", 1.0_f32)
        .dispatch([4, 1, 1])?;
    copy.call()
        .bind("source", &doubled)
        .bind("target", &output)
        .dispatch([4, 1, 1])?;
    assert_eq!(output.read()?, [-1.0, -3.0, -5.0, 1.0]);
    negate
        .call()
        .address("values", &doubled)
        .set("offset", 0.0_f32)
        .dispatch([4, 1, 1])?;
    assert_eq!(doubled.read()?, [1.0, 3.0, 5.0, -1.0]);
    assert_pointers_in_structures_of_an_entry_point_are_set(device)
}

/// Checks that a kernel gets the plain values and the pointers of a structure
/// in a constant buffer of its entry point and of a plain structure beside
/// it.
#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
fn assert_pointers_in_structures_of_an_entry_point_are_set(device: &Device) -> Result<()> {
    let source = Buffer::from_slice(device, &[1.0_f32, 2.0, 3.0, 4.0])?;
    let target = Buffer::<f32>::zeroed(device, 4)?;
    let gains = Buffer::<f32>::zeroed(device, 4)?;
    kernel(device, SCALE, "scale")
        .call()
        .set("places.range.first", 1_u32)
        .set("places.range.count", 3_u32)
        .address("places.source", &source)
        .address("places.target", &target)
        .set("places.gain", 10.0_f32)
        .set("others.range.first", 0_u32)
        .set("others.range.count", 2_u32)
        .address("others.source", &source)
        .address("others.target", &gains)
        .set("others.gain", 0.5_f32)
        .dispatch([4, 1, 1])?;
    assert_eq!(target.read()?, [0.0, 21.0, 31.5, 0.0]);
    assert_eq!(gains.read()?, [0.5, 0.5, 0.0, 0.0]);
    Ok(())
}

#[cfg(all(feature = "rhi", not(target_os = "windows")))]
#[test]
fn kernels_read_and_write_through_addresses() -> Result<()> {
    assert_kernels_read_and_write_through_addresses(&device())
}

#[cfg(all(feature = "rhi", not(target_os = "windows")))]
#[test]
fn a_buffer_that_a_call_also_binds_does_not_give_its_address() -> Result<()> {
    let device = device();
    let module = r#"
uniform float* source;
RWStructuredBuffer<float> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { target[0] = source[1]; }
"#;
    let values = Buffer::from_slice(&device, &[1.0_f32, 2.0])?;
    assert_refused(
        kernel(&device, module, "run")
            .call()
            .address("source", &values)
            .bind("target", &values)
            .dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["the pointer `source`", "the parameter `target`"],
    );
    assert_eq!(values.read()?, [1.0, 2.0]);
    Ok(())
}

#[cfg(all(feature = "rhi", not(target_os = "windows")))]
#[test]
fn a_buffer_smaller_than_one_value_of_a_pointer_does_not_give_its_address() -> Result<()> {
    let device = device();
    let module = r#"
struct Row { float4 first; float4 second; };
uniform Row* rows;
RWStructuredBuffer<float> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { target[0] = rows[0].second.w; }
"#;
    let run = kernel(&device, module, "run");
    let target = Buffer::<f32>::zeroed(&device, 1)?;
    let short = Buffer::from_slice(&device, &[1.0_f32; 7])?;
    let mut call = run.call();
    call.bind("target", &target);
    assert_refused(
        call.address("rows", &short).dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["the pointer `rows`", "28 bytes", "32 bytes"],
    );
    let exact = Buffer::from_slice(&device, &[7.0_f32; 8])?;
    call.address("rows", &exact).dispatch([1, 1, 1])?;
    assert_eq!(target.read()?, [7.0]);
    Ok(())
}

/// A kernel, a fragment entry point, and a function that use a global
/// pointer, beside a kernel and a vertex entry point that do not.
#[cfg(not(all(feature = "rhi", target_os = "windows")))]
const USED: &str = r#"
uniform float* values;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void with_pointer() { results[0] = values[0]; }

[shader("compute")]
[numthreads(1, 1, 1)]
void with_own_pointer(uniform float* own) { results[0] = own[0]; }

[shader("compute")]
[numthreads(1, 1, 1)]
void without_pointer() { results[0] = 3.0; }

[shader("vertex")]
float4 vsMain(float2 position : POSITION) : SV_Position { return float4(position, 0.0, 1.0); }

[shader("fragment")]
float4 fsMain() : SV_Target { return values[0]; }

public float first() { return values[0]; }
"#;

#[cfg(not(all(feature = "rhi", target_os = "windows")))]
#[test]
fn a_render_pipeline_that_uses_a_pointer_is_an_unsupported_parameter() {
    let module = load(&device(), USED);
    assert_refused(
        RenderPipeline::new(
            &module,
            "vsMain",
            "fsMain",
            &RenderPipelineOptions::default(),
        ),
        ErrorKind::UnsupportedParameter,
        &["`fsMain`", "the pointer `values`"],
    );
}

#[cfg(feature = "wgpu")]
#[test]
fn a_kernel_that_uses_a_pointer_is_refused_and_the_others_of_its_module_run() -> Result<()> {
    let device = device();
    let module = load(&device, USED);
    assert_refused(
        module.kernel("with_pointer"),
        ErrorKind::Unsupported,
        &["`with_pointer`", "the pointer `values`", "`rhi`"],
    );
    assert_refused(
        module.kernel("with_own_pointer"),
        ErrorKind::Unsupported,
        &["`with_own_pointer`", "the pointer `own`", "`rhi`"],
    );
    let results = Buffer::<f32>::zeroed(&device, 1)?;
    module
        .kernel("without_pointer")?
        .call()
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [3.0]);
    assert_refused(
        module.function("first")?.call().evaluate::<f32>(),
        ErrorKind::Unsupported,
        &["`first`", "the pointer `values`", "`rhi`"],
    );
    Ok(())
}

#[cfg(all(feature = "rhi", not(target_os = "windows")))]
#[test]
fn a_function_whose_module_reads_a_global_pointer_needs_a_value_that_no_call_gives() -> Result<()> {
    let module = load(&device(), USED);
    assert_refused(
        module.function("first")?.call().evaluate::<f32>(),
        ErrorKind::InvalidArgument,
        &["`first`", "`values`", "is not set"],
    );
    Ok(())
}

/// Entry points and a function that do not use the global pointer of their
/// module.
const UNUSED: &str = r#"
uniform float* unused;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { results[0] = 1.0; }

[shader("vertex")]
float4 vsMain(float2 position : POSITION) : SV_Position { return float4(position, 0.0, 1.0); }

[shader("fragment")]
float4 fsMain() : SV_Target { return float4(1.0, 1.0, 1.0, 1.0); }

public float twice(float x) { return 2.0 * x; }
"#;

/// Checks that the kernel `run` and the function `twice` of `module` run, or
/// that both are refused for the pointer `unused` on a device that refuses
/// each entry point that declares one, the function before its arguments are
/// checked.
fn assert_an_unused_pointer_matters_only_without_pointers(
    device: &Device,
    module: &Module,
) -> Result<()> {
    let twice = module.function("twice")?;
    if REFUSES_DECLARED_POINTERS {
        assert_refused(
            module.kernel("run"),
            ErrorKind::Unsupported,
            &["`run`", "the pointer `unused`"],
        );
        let parts = ["`twice`", "the global pointer `unused`"];
        assert_refused(
            twice.call().set("x", 4.0_f32).evaluate::<f32>(),
            ErrorKind::Unsupported,
            &parts,
        );
        assert_refused(
            twice.call().evaluate::<f32>(),
            ErrorKind::Unsupported,
            &parts,
        );
        assert_refused(twice.call().run(), ErrorKind::Unsupported, &parts);
        assert_refused(twice.call().backward(), ErrorKind::Unsupported, &parts);
        return Ok(());
    }
    let results = Buffer::<f32>::zeroed(device, 1)?;
    module
        .kernel("run")?
        .call()
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [1.0]);
    let doubled = twice.call().set("x", 4.0_f32).evaluate::<f32>()?;
    assert_eq!(doubled.read()?, [8.0]);
    assert_refused(
        twice.call().evaluate::<f32>(),
        ErrorKind::InvalidArgument,
        &["`x`"],
    );
    Ok(())
}

#[test]
fn a_pointer_that_no_code_uses_matters_only_on_a_device_without_pointers() -> Result<()> {
    let device = device();
    let module = load(&device, UNUSED);
    assert_an_unused_pointer_matters_only_without_pointers(&device, &module)?;
    let pipeline = RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    );
    if REFUSES_DECLARED_POINTERS {
        assert_refused(
            pipeline,
            ErrorKind::UnsupportedParameter,
            &["`vsMain`", "the pointer `unused`"],
        );
    } else {
        pipeline?;
    }
    Ok(())
}

#[test]
fn a_pointer_of_an_imported_module_matters_only_on_a_device_without_pointers() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("address_imported");
    fs::create_dir_all(&directory).expect("the directory is created");
    fs::write(
        directory.join("pointing.slang"),
        "uniform float* unused;\nfloat one() { return 1.0; }\n",
    )
    .expect("the import is written");
    let path = directory.join("importing.slang");
    fs::write(
        &path,
        r#"
import pointing;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { results[0] = one(); }

public float twice(float x) { return 2.0 * x; }
"#,
    )
    .expect("the module is written");
    let device = device();
    let module = device.load_module(&path)?;
    assert_an_unused_pointer_matters_only_without_pointers(&device, &module)
}

#[cfg(feature = "rhi")]
#[test]
fn a_ray_tracing_pipeline_refuses_a_pointer_that_its_device_cannot_leave_unused() -> Result<()> {
    let Some(device) = ray_tracing_device(
        "gpu::address::a_ray_tracing_pipeline_refuses_a_pointer_that_its_device_cannot_leave_unused",
        super::ray_tracing::pipeline::NEEDS,
    ) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
uniform float* unused;
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() { results[0] = 1.0; }
"#,
    );
    let pipeline = slango::RayTracingPipeline::builder(&module)
        .ray_generation("rayGen")
        .max_payload_size(4)
        .max_attribute_size(8)
        .build();
    if REFUSES_DECLARED_POINTERS {
        assert_refused(
            pipeline,
            ErrorKind::UnsupportedParameter,
            &["`rayGen`", "the pointer `unused`"],
        );
        return Ok(());
    }
    let results = Buffer::<f32>::zeroed(&device, 1)?;
    pipeline?
        .trace("rayGen")
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [1.0]);
    Ok(())
}
