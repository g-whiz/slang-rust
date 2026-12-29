//! The tests of textures that are entries of a table, with their mip levels.

use slango::{
    Buffer, DepthFormat, Device, RenderPipelineOptions, ResourceTable, Texture, TextureFormat,
    TextureOptions,
};

use super::refusals::INVALID;
use super::{PIPELINE, assert_refused};
use crate::common::{
    BLUE, FLAT, Triangles, bindless_device, buffer, load, render_pipeline, texture,
};

/// Reads the first texel and the width of a texture through a handle.
const FIRST_TEXEL: &str = r#"
uniform DescriptorHandle<Texture2D> image;
RWStructuredBuffer<float4> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void first()
{
    uint width, height;
    (*image).GetDimensions(width, height);
    output[0] = float4((*image).Load(int3(0, 0, 0)).rgb, width);
}
"#;

/// Returns a texture of 4 by 4 texels with three mip levels, of which each is
/// filled with its number plus 1.
fn mipped(device: &Device) -> slango::Result<Texture> {
    let options = TextureOptions::new_2d([4, 4], TextureFormat::Rgba32Float)
        .with_mip_levels(3)
        .with_storage();
    let texture = Texture::new(device, &options)?;
    for (level, value, texels) in [(0, 1.0_f32, 16), (1, 2.0, 4), (2, 3.0, 1)] {
        texture.write_level(level, 0, &vec![[value; 4]; texels])?;
    }
    Ok(texture)
}

#[test]
fn a_call_refuses_a_handle_of_a_texture_of_another_shape() -> slango::Result<()> {
    let name = "a_call_refuses_a_handle_of_a_texture_of_another_shape";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, FIRST_TEXEL);
    let kernel = module.kernel("first")?;
    let output = Buffer::<[f32; 4]>::zeroed(&device, 1)?;
    let mut table = ResourceTable::new(&device)?;
    let format = TextureFormat::Rgba8Unorm;
    for (options, shape) in [
        (TextureOptions::new_2d_array([4, 4], 2, format), "D2Array"),
        (TextureOptions::new_cube(4, format), "Cube"),
    ] {
        let handle = table.add_texture(&Texture::new(&device, &options)?)?;
        assert_refused(
            kernel
                .call()
                .resources(&table)
                .handle("image", handle)
                .bind("output", &output)
                .dispatch([1, 1, 1]),
            INVALID,
            &["`image`", "of the shape D2, ", shape],
        );
    }
    Ok(())
}

#[test]
fn an_entry_of_one_mip_level_is_that_level() -> slango::Result<()> {
    let name = "an_entry_of_one_mip_level_is_that_level";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, FIRST_TEXEL);
    let kernel = module.kernel("first")?;
    let output = Buffer::<[f32; 4]>::zeroed(&device, 1)?;
    let image = mipped(&device)?;
    let mut table = ResourceTable::new(&device)?;
    let whole = table.add_texture(&image)?;
    let mut levels = Vec::new();
    for level in 0..3 {
        levels.push(table.add_texture(&image.level(level)?)?);
    }
    assert_eq!(format!("{table:?}"), "ResourceTable { entries: 4, .. }");
    assert_eq!(table.add_texture(&image)?, whole);
    for (level, handle) in (0..3).zip(&levels) {
        assert_eq!(table.add_texture(&image.level(level)?)?, *handle);
    }
    assert_eq!(format!("{table:?}"), "ResourceTable { entries: 4, .. }");
    let expected = [
        (whole, [1.0, 1.0, 1.0, 4.0]),
        (levels[0], [1.0, 1.0, 1.0, 4.0]),
        (levels[1], [2.0, 2.0, 2.0, 2.0]),
        (levels[2], [3.0, 3.0, 3.0, 1.0]),
    ];
    for (handle, texel) in expected {
        kernel
            .call()
            .resources(&table)
            .handle("image", handle)
            .bind("output", &output)
            .dispatch([1, 1, 1])?;
        assert_eq!(output.read()?, [texel]);
    }
    Ok(())
}

#[test]
fn a_draw_writes_a_mip_level_beside_one_that_is_an_entry() -> slango::Result<()> {
    let name = "a_draw_writes_a_mip_level_beside_one_that_is_an_entry";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let pipeline = render_pipeline(&device, PIPELINE, &RenderPipelineOptions::default());
    let options = TextureOptions::new_2d([4, 4], TextureFormat::Rgba8Unorm).with_mip_levels(2);
    let image = Texture::new(&device, &options)?;
    let corners = buffer(
        &device,
        &[[-1.0_f32, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]],
    );
    let mut table = ResourceTable::new(&device)?;
    let colours = table.add_buffer(&buffer(&device, &[[0.0_f32; 4], [0.0, 1.0, 0.0, 1.0]]))?;
    table.add_texture(&image.level(0)?)?;
    let draw = |level| -> slango::Result<()> {
        pipeline
            .draw()
            .resources(&table)
            .handle("colours", colours)
            .vertex("position", &corners)
            .target(&image.level(level)?)
            .submit(3)
    };
    draw(1)?;
    assert_eq!(image.read_level::<[u8; 4]>(1, 0)?, [[0, 255, 0, 255]; 4]);
    assert_refused(draw(0), INVALID, &["the colour target", "the mip level 0"]);
    let other = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let mut second = ResourceTable::new(&device)?;
    second.add_texture(&other)?;
    second.add_texture(&image.level(1)?)?;
    assert_refused(
        pipeline
            .draw()
            .resources(&table)
            .resources(&second)
            .handle("colours", colours)
            .vertex("position", &corners)
            .target(&image.level(1)?)
            .submit(3),
        INVALID,
        &["the colour target", "the mip level 1"],
    );
    Ok(())
}

/// Fills a texture with the first texel of another one plus 4.
const FILL: &str = r#"
RWTexture2D<float4> target;
Texture2D<float4> source;

[shader("compute")]
[numthreads(4, 4, 1)]
void fill(uint3 id : SV_DispatchThreadID) { target[id.xy] = source.Load(int3(0, 0, 0)) + 4.0; }
"#;

#[test]
fn a_call_refuses_a_written_mip_level_that_is_an_entry() -> slango::Result<()> {
    let name = "a_call_refuses_a_written_mip_level_that_is_an_entry";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, FILL);
    let kernel = module.kernel("fill")?;
    let image = mipped(&device)?;
    let mut table = ResourceTable::new(&device)?;
    table.add_texture(&image.level(1)?)?;
    let source = image.level(1)?;
    let fill = |level| -> slango::Result<()> {
        kernel
            .call()
            .resources(&table)
            .texture("target", &image.level(level)?)
            .texture("source", &source)
            .dispatch([1, 1, 1])
    };
    fill(0)?;
    assert_eq!(image.read_level::<[f32; 4]>(0, 0)?, [[6.0; 4]; 16]);
    fill(2)?;
    let mut whole = ResourceTable::new(&device)?;
    whole.add_texture(&image)?;
    let target = image.level(2)?;
    assert_refused(
        kernel
            .call()
            .resources(&whole)
            .texture("target", &target)
            .texture("source", &source)
            .dispatch([1, 1, 1]),
        INVALID,
        &[
            "the mip level 2 of one texture",
            "the read-write parameter `target`",
            "a part of an entry of a resource table",
        ],
    );
    Ok(())
}

#[test]
fn a_command_refuses_a_written_mip_level_that_is_an_entry_of_an_earlier_table() -> slango::Result<()>
{
    let name = "a_command_refuses_a_written_mip_level_that_is_an_entry_of_an_earlier_table";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, FILL);
    let kernel = module.kernel("fill")?;
    let image = mipped(&device)?;
    let mut table = ResourceTable::new(&device)?;
    table.add_texture(&image.level(1)?)?;
    let source = image.level(1)?;
    let mut call = kernel.call();
    call.texture("source", &source);
    let mut batch = device.batch()?;
    call.resources(&table)
        .texture("target", &image.level(0)?)
        .record(&mut batch, [1, 1, 1])?;
    let other = texture(&device, [4, 4], TextureFormat::Rgba32Float);
    let mut later = kernel.call();
    later.texture("source", &other).texture("target", &source);
    assert_refused(
        later.record(&mut batch, [1, 1, 1]),
        INVALID,
        &[
            "bound to the parameter `target`",
            "is a read-only entry of an attached resource table",
            "because of a resource table that an earlier command of the batch attached",
        ],
    );
    let mut batch = device.batch()?;
    later.record(&mut batch, [1, 1, 1])?;
    batch.submit()?;
    assert_eq!(image.read_level::<[f32; 4]>(1, 0)?, [[4.0; 4]; 4]);
    Ok(())
}

/// Reads the first row of a depth texture behind a handle.
const DEPTHS: &str = r#"
uniform DescriptorHandle<Texture2D<float>> depths;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void row(uint3 id : SV_DispatchThreadID)
{
    output[id.x] = (*depths).Load(int3(id.x, 0, 0));
}
"#;

#[test]
fn a_kernel_reads_a_depth_texture_through_a_handle() -> slango::Result<()> {
    let name = "a_kernel_reads_a_depth_texture_through_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let options = RenderPipelineOptions::default().with_depth_format(DepthFormat::Depth32Float);
    let pipeline = render_pipeline(&device, FLAT, &options);
    let half = [[-1.0, -1.0, 0.25], [0.0, -1.0, 0.25], [0.0, 3.0, 0.25]];
    let rest = [[-1.0, -1.0, 0.25], [0.0, 3.0, 0.25], [-1.0, 3.0, 0.25]];
    let triangles = Triangles::new(&device, &[(half, BLUE), (rest, BLUE)]);
    let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let depth = texture(&device, [4, 4], TextureFormat::Depth32Float);
    pipeline
        .draw()
        .vertex("input.position", &triangles.positions)
        .vertex("input.colour", &triangles.colours)
        .target(&target)
        .depth(&depth)
        .clear_depth(1.0)
        .submit(6)?;
    let module = load(&device, DEPTHS);
    let kernel = module.kernel("row")?;
    let output = Buffer::<f32>::zeroed(&device, 4)?;
    let mut table = ResourceTable::new(&device)?;
    let depths = table.add_texture(&depth)?;
    kernel
        .call()
        .resources(&table)
        .handle("depths", depths)
        .bind("output", &output)
        .dispatch([4, 1, 1])?;
    assert_eq!(output.read()?, [0.25, 0.25, 1.0, 1.0]);
    Ok(())
}
