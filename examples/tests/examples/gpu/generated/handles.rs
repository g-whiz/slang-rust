//! The generated items that take descriptor handles, on the devices of the
//! backend `rhi`. The test binary of `slango-macros` runs on the backend
//! `wgpu`, which has none of these items.

use slango::{Buffer, ColourFormat, Device, ResourceTable, Sampler, SamplerOptions, Texture};

use crate::common::{RayTracingFeature, bindless_device, bindless_ray_tracing_device};

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps a private field of zero size"
)]
mod shading {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/handles.slang"
    );
}

#[expect(
    clippy::partial_pub_fields,
    reason = "each generated structure keeps a private field of zero size"
)]
mod ordered {
    slango_macros::shader!(
        "../../../../../crates/slango-codegen/tests/codegen/shaders/handle_order.slang"
    );
}

mod arrays {
    slango_macros::shader!(
        "../../../../../crates/slango-macros/tests/macros/shaders/handle-arrays.slang"
    );
}

use shading::{
    ClearResultsArgs, Frame, Material, RayGeneration, RayTracingArgs, RayTracingPipelineOptions,
    ShadeMaterialsArgs, Shader,
};

const COUNT: usize = 4;

const EXPOSURE: f32 = 2.0;

const SCALES: [f32; COUNT] = [1.0, 0.5, 2.0, 4.0];

const WEIGHTS: [f32; COUNT] = [1.0, 3.0, 5.0, 7.0];

/// The red, green, and blue bytes of the tints, each 0 or 255, which a shader
/// reads as exactly 0 or 1.
const TINTS: [[u8; 4]; COUNT] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 0, 255],
];

/// The resources of the shader, whose table keeps the ones that only a handle
/// names alive.
struct Inputs {
    table: ResourceTable,
    frame: Frame,
    materials: Buffer<Material>,
    textures: Buffer<slango::TextureHandle>,
    totals: Buffer<u32>,
    totals_handle: slango::RwBufferHandle<u32>,
    results: Buffer<[f32; 4]>,
}

fn inputs(device: &Device) -> slango::Result<Inputs> {
    let mut table = ResourceTable::new(device)?;
    let point = table.add_sampler(&Sampler::new(device, &SamplerOptions::default())?)?;
    let weights = table.add_buffer(&Buffer::from_slice(device, &WEIGHTS)?)?;
    let textures = TINTS
        .iter()
        .map(|tint| {
            let texture = Texture::from_pixels(device, [1, 1], ColourFormat::Rgba8Unorm, &[*tint])?;
            table.add_texture(&texture)
        })
        .collect::<slango::Result<Vec<_>>>()?;
    let materials: Vec<Material> = (0_u32..)
        .zip(&textures)
        .zip(SCALES)
        .map(|((index, tint), scale)| Material::new(index, *tint, scale, weights))
        .collect();
    let totals = Buffer::zeroed(device, COUNT)?;
    let totals_handle = table.add_read_write_buffer(&totals)?;
    let reversed: Vec<_> = textures.iter().rev().copied().collect();
    Ok(Inputs {
        frame: Frame::new(EXPOSURE, point),
        materials: Buffer::from_slice(device, &materials)?,
        textures: Buffer::from_slice(device, &reversed)?,
        totals,
        totals_handle,
        results: Buffer::zeroed(device, COUNT)?,
        table,
    })
}

/// Returns what the shader computes from the same numbers, plus `red` in the
/// red component.
fn expected(red: f32) -> Vec<[f32; 4]> {
    let unit = |byte: u8| if byte == 0 { 0.0_f32 } else { 1.0 };
    TINTS
        .iter()
        .zip(TINTS.iter().rev())
        .zip(SCALES.iter().zip(WEIGHTS))
        .map(|((tint, base), (scale, weight))| {
            let mut colour = [0.0; 4];
            for ((out, tint), base) in colour.iter_mut().zip(tint).zip(base) {
                *out = (unit(*tint) + unit(*base)) * scale * weight * EXPOSURE;
            }
            if let Some(out) = colour.first_mut() {
                *out += red;
            }
            colour
        })
        .collect()
}

#[test]
fn a_typed_kernel_reaches_textures_buffers_and_a_sampler_through_handles() -> slango::Result<()> {
    let Some(device) =
        bindless_device("a_typed_kernel_reaches_textures_buffers_and_a_sampler_through_handles")
    else {
        return Ok(());
    };
    let shader = Shader::load(&device)?;
    let inputs = inputs(&device)?;
    let args = ShadeMaterialsArgs {
        resources: &inputs.table,
        materials: &inputs.materials,
        textures: &inputs.textures,
        results: &inputs.results,
        frame: inputs.frame,
        totals: inputs.totals_handle,
    };
    shader.shade_materials()?.dispatch(&args, [4, 1, 1])?;
    assert_eq!(inputs.results.read()?, expected(0.0));
    assert_eq!(inputs.totals.read()?, [0, 4, 8, 12]);
    Ok(())
}

#[test]
fn a_typed_kernel_that_reaches_nothing_through_a_handle_runs_without_a_table() -> slango::Result<()>
{
    let device = crate::common::device();
    let results = Buffer::zeroed(&device, COUNT)?;
    let args = ClearResultsArgs {
        results: &results,
        frame_exposure: EXPOSURE,
    };
    Shader::load(&device)?
        .clear_results()?
        .dispatch(&args, [4, 1, 1])?;
    assert_eq!(results.read()?, [[EXPOSURE, 0.0, 0.0, 1.0]; COUNT]);
    Ok(())
}

#[test]
fn a_typed_trace_reaches_textures_buffers_and_a_sampler_through_handles() -> slango::Result<()> {
    let Some(device) = bindless_ray_tracing_device(
        "a_typed_trace_reaches_textures_buffers_and_a_sampler_through_handles",
        &[RayTracingFeature::Pipelines],
    ) else {
        return Ok(());
    };
    let inputs = inputs(&device)?;
    let pipeline = Shader::load(&device)?.ray_tracing_pipeline(
        &RayTracingPipelineOptions::new(&[RayGeneration::ShadeRays])
            .with_max_payload_size(4)
            .with_max_attribute_size(8),
    )?;
    let args = RayTracingArgs {
        resources: &inputs.table,
        materials: &inputs.materials,
        textures: &inputs.textures,
        results: &inputs.results,
        frame: inputs.frame,
        totals: inputs.totals_handle,
    };
    pipeline.trace(RayGeneration::ShadeRays, &args, [4, 1, 1])?;
    assert_eq!(inputs.results.read()?, expected(1.0));
    Ok(())
}

#[test]
fn a_generated_struct_with_handles_is_read_back_with_handles_that_no_call_takes()
-> slango::Result<()> {
    let Some(device) = bindless_device(
        "a_generated_struct_with_handles_is_read_back_with_handles_that_no_call_takes",
    ) else {
        return Ok(());
    };
    let inputs = inputs(&device)?;
    let read = inputs.materials.read()?;
    assert_eq!(
        read.iter()
            .map(|material| material.scale)
            .collect::<Vec<_>>(),
        SCALES
    );
    let error = Buffer::from_slice(&device, &read).err();
    assert_eq!(
        error.map(|error| error.kind()),
        Some(slango::ErrorKind::InvalidArgument)
    );
    Ok(())
}

#[test]
fn a_struct_with_a_handle_before_a_value_serves_as_a_uniform_and_as_an_element()
-> slango::Result<()> {
    let Some(device) = bindless_device(
        "a_struct_with_a_handle_before_a_value_serves_as_a_uniform_and_as_an_element",
    ) else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let point = table.add_sampler(&Sampler::new(&device, &SamplerOptions::default())?)?;
    let weights = table.add_buffer(&Buffer::from_slice(&device, &WEIGHTS)?)?;
    let mut views = Vec::new();
    for ((index, tint), scale) in (0_u32..).zip(TINTS).zip(SCALES) {
        let texture = Texture::from_pixels(&device, [1, 1], ColourFormat::Rgba8Unorm, &[tint])?;
        let image = table.add_texture(&texture)?;
        views.push(ordered::View::new(weights, scale, image, point, index));
    }
    let view = *views.last().expect("a view");
    let output = Buffer::zeroed(&device, COUNT)?;
    let args = ordered::WeighViewsArgs {
        resources: &table,
        view,
        views: &Buffer::from_slice(&device, &views)?,
        output: &output,
    };
    ordered::Shader::load(&device)?
        .weigh_views()?
        .dispatch(&args, [4, 1, 1])?;
    let expected = [
        [29.0, 28.0, 0.0, 29.0],
        [28.0, 29.5, 0.0, 29.5],
        [28.0, 28.0, 10.0, 38.0],
        [56.0, 56.0, 0.0, 56.0],
    ];
    assert_eq!(output.read()?, expected);
    Ok(())
}

#[test]
fn a_generated_kernel_refuses_an_array_of_handles_whose_numbers_no_call_can_set()
-> slango::Result<()> {
    let name = "a_generated_kernel_refuses_an_array_of_handles_whose_numbers_no_call_can_set";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    if cfg!(target_os = "windows") {
        println!(
            "generated kernel test skipped: {name} casts a handle to its numbers with bit_cast, for which Slang generates no HLSL"
        );
        return Ok(());
    }
    let shader = arrays::Shader::load(&device)?;
    let results = Buffer::from_slice(&device, &[7_u32])?;
    let error = shader
        .read_numbers()?
        .dispatch(&arrays::ReadNumbersArgs { results: &results }, [1, 1, 1])
        .expect_err("the kernel uses the array");
    assert_eq!(error.kind(), slango::ErrorKind::InvalidArgument);
    let text = error.to_string();
    for part in ["`lists`", "an array whose length is a link-time constant"] {
        assert!(text.contains(part), "`{text}` lacks `{part}`");
    }
    assert_eq!(results.read()?, [7]);
    shader
        .ignore_numbers()?
        .dispatch(&arrays::IgnoreNumbersArgs { results: &results }, [1, 1, 1])?;
    assert_eq!(results.read()?, [3]);
    Ok(())
}
