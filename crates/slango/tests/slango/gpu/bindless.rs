//! The tests of resource tables and their handles, which skip, with one
//! line, on a device of the backend rhi without bindless resources, and the
//! tests of what a device without them refuses.

use std::error::Error as _;

use slango::{AdapterSelection, BindlessLimits, Device, DeviceOptions, ErrorKind, ResourceTable};

use crate::common::{device_on, load};

#[cfg(feature = "rhi")]
mod arrays;
#[cfg(feature = "rhi")]
mod commands;
#[cfg(feature = "rhi")]
mod entries;
#[cfg(feature = "rhi")]
mod handles;
#[cfg(feature = "rhi")]
mod refusals;
#[cfg(feature = "rhi")]
mod textures;

/// Asserts that `result` is an error of `kind` whose text, with that of its
/// source error, holds each of `parts`.
fn assert_refused<T>(result: slango::Result<T>, kind: ErrorKind, parts: &[&str]) {
    let error = result.err();
    assert_eq!(
        error.as_ref().map(slango::Error::kind),
        Some(kind),
        "{error:?}"
    );
    let text = error.map_or_else(String::new, |error| match error.source() {
        Some(source) => format!("{error}: {source}"),
        None => error.to_string(),
    });
    for part in parts {
        assert!(text.contains(part), "`{text}` lacks `{part}`");
    }
}

/// The kernel `through`, which reads a resource through a handle, and the
/// kernel `plain`, which declares the same handle and does not read it.
const TWO_KERNELS: &str = r#"
uniform DescriptorHandle<StructuredBuffer<uint>> input;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void through() { output[0] = (*input)[1]; }

[shader("compute")]
[numthreads(1, 1, 1)]
void plain() { output[0] = 9; }

uint fetched(uint at) { return (*input)[at]; }
"#;

/// Draws with a colour that the fragment entry point reads through a handle.
const PIPELINE: &str = r#"
uniform DescriptorHandle<StructuredBuffer<float4>> colours;

[shader("vertex")]
float4 vsMain(float3 position : POSITION) : SV_Position { return float4(position, 1.0); }

[shader("fragment")]
float4 fsMain() : SV_Target { return (*colours)[1]; }
"#;

/// Runs the kernel `plain` of [`TWO_KERNELS`] without a table.
fn assert_plain_runs(device: &Device, module: &slango::Module) -> slango::Result<()> {
    let output = slango::Buffer::<u32>::zeroed(device, 1)?;
    module
        .kernel("plain")?
        .call()
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [9]);
    Ok(())
}

/// A kernel that uses a plain value beside a handle in one block and reaches no
/// resource through the handle.
const SCALE: &str = r#"
struct Settings { uint scale; DescriptorHandle<Texture2D> image; uint offset; };

uniform Settings settings;
uniform DescriptorHandle<StructuredBuffer<uint>> extra;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void scale() { output[0] = 3 * settings.scale + settings.offset; }
"#;

#[test]
fn a_kernel_that_reaches_nothing_through_its_handles_takes_them_as_plain_values()
-> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let output = slango::Buffer::<u32>::zeroed(&device, 1)?;
    let module = load(&device, SCALE);
    let kernel = module.kernel("scale")?;
    let mut call = kernel.call();
    call.set("settings.scale", 5_u32)
        .set("settings.image", [0_u32; 2])
        .set("settings.offset", 2_u32)
        .bind("output", &output);
    call.dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [17]);
    call.set("settings.scale", 6_u32)
        .set("extra", [7_u32, 8])
        .dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [20]);
    call.set("extra", 7_u32);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`extra`"],
    );
    Ok(())
}

/// Asserts what a device without bindless resources refuses, where `need`
/// is part of each text.
pub(super) fn assert_unsupported(device: &Device, need: &str) -> slango::Result<()> {
    assert_refused(
        ResourceTable::new(device),
        ErrorKind::Unsupported,
        &[need, device.adapter_name()],
    );
    let module = load(device, TWO_KERNELS);
    assert_refused(
        module.kernel("through"),
        ErrorKind::Unsupported,
        &["`through` reaches a resource through a handle", need],
    );
    let fetched = module.function("fetched")?;
    assert_refused(
        fetched.call().set("at", 1_u32).evaluate::<u32>(),
        ErrorKind::Unsupported,
        &[
            "the function `fetched` reaches a resource through a handle",
            need,
        ],
    );
    assert_plain_runs(device, &module)
}

#[cfg(feature = "wgpu")]
#[test]
fn the_backend_wgpu_refuses_every_use_of_a_handle_and_runs_the_other_kernels() -> slango::Result<()>
{
    let device = device_on(AdapterSelection::Default);
    assert!(!device.supports_bindless());
    assert_unsupported(&device, "the feature `rhi`")?;
    let module = load(&device, PIPELINE);
    assert_refused(
        slango::RenderPipeline::new(
            &module,
            "vsMain",
            "fsMain",
            &slango::RenderPipelineOptions::default(),
        ),
        ErrorKind::UnsupportedParameter,
        &["the fragment entry point `fsMain`", "the feature `rhi`"],
    );
    let options = DeviceOptions::default().with_bindless_limits(BindlessLimits::new());
    assert_refused(
        Device::new(&options),
        ErrorKind::Unsupported,
        &["`bindless_limits`", "the feature `rhi`"],
    );
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_device_without_bindless_resources_refuses_every_use_of_a_handle() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    if device.supports_bindless() {
        println!(
            "slango bindless refusal test not run: {} offers bindless resources",
            device.adapter_name()
        );
        return Ok(());
    }
    assert_unsupported(&device, "the feature Bindless")?;
    let module = load(&device, PIPELINE);
    assert_refused(
        slango::RenderPipeline::new(
            &module,
            "vsMain",
            "fsMain",
            &slango::RenderPipelineOptions::default(),
        ),
        ErrorKind::Unsupported,
        &["the feature Bindless"],
    );
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn limits_outside_their_range_are_refused() {
    let limits = BindlessLimits::new();
    for (limits, text) in [
        (limits.with_buffers(0), "the bindless limit of buffers is 0"),
        (
            limits.with_textures(0),
            "the bindless limit of textures is 0",
        ),
        (
            limits.with_samplers(0),
            "the bindless limit of samplers is 0",
        ),
        (
            limits.with_combined_texture_samplers(0),
            "the bindless limit of combined texture-samplers is 0",
        ),
        (
            limits.with_acceleration_structures(0),
            "the bindless limit of acceleration structures is 0",
        ),
        (limits.with_buffers(262_144), "262144"),
    ] {
        let options = DeviceOptions::default().with_bindless_limits(limits);
        assert_refused(Device::new(&options), ErrorKind::InvalidArgument, &[text]);
    }
}
