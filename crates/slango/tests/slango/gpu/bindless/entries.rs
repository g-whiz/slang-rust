//! The tests of the resources that shaders reach through the entries of a
//! table.

use slango::{
    BindlessLimits, Blas, BlasGeometry, BlasOptions, Buffer, BufferHandle, ColourFormat, Device,
    DeviceOptions, ErrorKind, FilterMode, HitGroup, Instance, RayTracingPipeline,
    RenderPipelineOptions, ResourceTable, Texture, TextureFormat, TextureHandle, Tlas, TlasOptions,
};

use super::super::ray_tracing::triangle;
use super::{PIPELINE, assert_refused};
use crate::common::{
    BLUE, FLAT, RayTracingFeature, Triangles, bindless_device, bindless_ray_tracing_device, buffer,
    device_with, load, render_pipeline, sampler, skips_on_old_warp, texture,
    warp_reads_zeros_in_hit_and_miss_shaders, with_bindless,
};

/// The number of textures of one dispatch, each of [`SIDE`] by [`SIDE`]
/// pixels.
const TEXTURES: u32 = 320;
const SIDE: u32 = 4;
/// The width and the height of the image, whose pixels read every pixel of
/// every texture three times or more.
const WIDTH: u32 = 128;
const HEIGHT: u32 = 128;

const PICK: &str = r#"
StructuredBuffer<DescriptorHandle<Texture2D>> images;
StructuredBuffer<uint> choices;
uniform DescriptorHandle<SamplerState> nearest;
uniform uint width;
RWStructuredBuffer<float4> output;

[shader("compute")]
[numthreads(8, 8, 1)]
void pick(uint3 id : SV_DispatchThreadID)
{
    uint pixel = id.y * width + id.x;
    uint choice = choices[pixel];
    float2 at = (float2(choice & 3, (choice >> 2) & 3) + 0.5) / 4.0;
    DescriptorHandle<Texture2D> image = images[choice >> 4];
    output[pixel] = nonuniform(image).SampleLevel(nearest, at, 0.0);
}
"#;

fn colour(image: u32, texel: u32) -> [u8; 4] {
    let [low, high, ..] = image.to_le_bytes();
    let [texel, ..] = texel.to_le_bytes();
    [low, high, texel * 16, 255]
}

fn images(device: &Device, table: &mut ResourceTable) -> slango::Result<Vec<TextureHandle>> {
    (0..TEXTURES)
        .map(|image| {
            let pixels: Vec<[u8; 4]> = (0..SIDE * SIDE).map(|at| colour(image, at)).collect();
            table.add_texture(&Texture::from_pixels(
                device,
                [SIDE, SIDE],
                ColourFormat::Rgba8Unorm,
                &pixels,
            )?)
        })
        .collect()
}

fn indices(count: u32) -> impl Iterator<Item = u32> {
    (0..count).map(move |pixel| pixel.wrapping_mul(7919) % (TEXTURES * SIDE * SIDE))
}

#[test]
fn one_dispatch_samples_320_textures_that_the_program_dropped() -> slango::Result<()> {
    let name = "one_dispatch_samples_320_textures_that_the_program_dropped";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, PICK);
    let kernel = module.kernel("pick")?;
    let choices: Vec<u32> = indices(WIDTH * HEIGHT).collect();
    let output = Buffer::<[f32; 4]>::zeroed(&device, choices.len())?;
    {
        let mut table = ResourceTable::new(&device)?;
        let handles = Buffer::from_slice(&device, &images(&device, &mut table)?)?;
        let nearest = table.add_sampler(&sampler(&device, FilterMode::Nearest))?;
        kernel
            .call()
            .resources(&table)
            .bind("images", &handles)
            .bind("choices", &buffer(&device, &choices))
            .handle("nearest", nearest)
            .set("width", WIDTH)
            .bind("output", &output)
            .dispatch([WIDTH, HEIGHT, 1])?;
    }
    let expected: Vec<[f32; 4]> = choices
        .iter()
        .map(|choice| colour(choice >> 4, choice & 15).map(|value| f32::from(value) / 255.0))
        .collect();
    let seen: std::collections::HashSet<u32> = choices.iter().map(|choice| choice >> 4).collect();
    assert!(seen.len() >= 300, "{} textures", seen.len());
    for (pixel, (actual, expected)) in output.read()?.iter().zip(&expected).enumerate() {
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(actual, expected)| (actual - expected).abs() < 1e-5),
            "the pixel {pixel} is {actual:?} and not {expected:?}"
        );
    }
    Ok(())
}

const LENGTHS: [u32; 5] = [1, 3, 17, 64, 1000];

/// Returns the value at `index` of the list `list`, which no other place
/// holds.
#[expect(
    clippy::cast_precision_loss,
    reason = "every value is below 2^24, up to which `f32` holds each integer"
)]
fn value(list: u32, index: u32) -> f32 {
    (list * 2000 + index) as f32
}

fn lists(device: &Device, table: &mut ResourceTable) -> slango::Result<Vec<BufferHandle<f32>>> {
    (0..)
        .zip(LENGTHS)
        .map(|(list, length)| {
            let values: Vec<f32> = (0..length).map(|index| value(list, index)).collect();
            table.add_buffer(&Buffer::from_slice(device, &values)?)
        })
        .collect()
}

/// Returns the list and the index of every value of every list, and the
/// values.
fn every_value() -> (Vec<[u32; 4]>, Vec<f32>) {
    (0..)
        .zip(LENGTHS)
        .flat_map(|(list, length)| {
            (0..length).map(move |index| ([list, index, 0, 0], value(list, index)))
        })
        .unzip()
}

const GATHER: &str = r#"
StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>> lists;
StructuredBuffer<uint4> places;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void gather(uint3 id : SV_DispatchThreadID)
{
    uint2 place = places[id.x].xy;
    output[id.x] = nonuniform(lists[place.x])[place.y];
}
"#;

#[test]
fn a_kernel_reads_every_value_of_buffers_of_different_lengths() -> slango::Result<()> {
    let name = "a_kernel_reads_every_value_of_buffers_of_different_lengths";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let (places, expected) = every_value();
    let output = Buffer::<f32>::zeroed(&device, places.len())?;
    let mut table = ResourceTable::new(&device)?;
    let handles = Buffer::from_slice(&device, &lists(&device, &mut table)?)?;
    let threads = u32::try_from(places.len()).expect("a number of threads");
    load(&device, GATHER)
        .kernel("gather")?
        .call()
        .resources(&table)
        .bind("lists", &handles)
        .bind("places", &buffer(&device, &places))
        .bind("output", &output)
        .dispatch([threads, 1, 1])?;
    assert_eq!(output.read()?, expected);
    Ok(())
}

const TRACE: &str = r#"
[raypayload]
struct Payload { float value : read(caller) : write(caller, closesthit, miss); };

uniform DescriptorHandle<RaytracingAccelerationStructure> scene;
StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>> lists;
StructuredBuffer<uint4> places;
RWStructuredBuffer<float> output;

[shader("raygeneration")]
void rayGen()
{
    uint index = DispatchRaysIndex().x;
    RayDesc ray = { float3(0.25, 0.25, -1.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    Payload payload;
    payload.value = -2.0;
    TraceRay(*scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    output[index] = payload.value;
}

[shader("miss")]
void miss(inout Payload payload) { payload.value = -1.0; }

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    uint2 place = places[DispatchRaysIndex().x].xy;
    payload.value = nonuniform(lists[place.x])[place.y];
}
"#;

const COMPOSITES: &str = r#"
uniform DescriptorHandle<StructuredBuffer<float2x2>> matrices;
StructuredBuffer<DescriptorHandle<StructuredBuffer<uint[4]>>> groups;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void flatten(uint3 id : SV_DispatchThreadID)
{
    uint row = id.x;
    float2x2 value = (*matrices)[row / 4];
    output[row] = value[(row >> 1) & 1][row & 1];
    output[12 + row] = float((*groups[0])[row / 4][row & 3]);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void wide(uniform DescriptorHandle<StructuredBuffer<float4x4>> large) { output[0] = (*large)[0][0][0]; }
"#;

#[test]
fn a_kernel_reads_every_value_of_matrices_and_arrays_through_handles() -> slango::Result<()> {
    let name = "a_kernel_reads_every_value_of_matrices_and_arrays_through_handles";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let rows = [
        [1.0_f32, 2.0, 3.0, 4.0],
        [5.0, 6.0, 7.0, 8.0],
        [9.0, 10.0, 11.0, 12.0],
    ];
    let numbers = [[13_u32, 14, 15, 16], [17, 18, 19, 20], [21, 22, 23, 24]];
    let mut table = ResourceTable::new(&device)?;
    let matrices = table.add_buffer(&buffer(&device, &rows))?;
    let groups = Buffer::from_slice(&device, &[table.add_buffer(&buffer(&device, &numbers))?])?;
    let output = Buffer::<f32>::zeroed(&device, 24)?;
    let module = load(&device, COMPOSITES);
    let kernel = module.kernel("flatten")?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("matrices", matrices)
        .bind("groups", &groups)
        .bind("output", &output);
    call.dispatch([12, 1, 1])?;
    let expected: Vec<f32> = (1_u8..=24).map(f32::from).collect();
    assert_eq!(output.read()?, expected);

    let narrow = table.add_buffer(&buffer(&device, &[1.0_f32; 4]))?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("matrices", narrow)
        .bind("groups", &groups)
        .bind("output", &output);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`matrices`", "elements of 16 bytes", "elements of 4 bytes"],
    );
    let kernel = module.kernel("wide")?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("large", matrices)
        .bind("output", &output);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`large`", "elements of 64 bytes", "elements of 16 bytes"],
    );
    Ok(())
}

/// Returns a scene of one triangle, which holds its bottom-level structure.
pub(super) fn scene(device: &Device) -> slango::Result<Tlas> {
    let corners = triangle(0.0, 1.0);
    let geometry = [BlasGeometry::triangles(&corners)];
    let blas = Blas::new(device, &geometry, &BlasOptions::default())?;
    Tlas::new(device, &[Instance::new(&blas)], &TlasOptions::default())
}

#[test]
fn only_a_warp_of_windows_or_of_an_early_package_reads_zeros_in_hit_and_miss_shaders() {
    for version in [
        "1.0.13.0.20240822.1",
        "10.0.26100.33648 (WinBuild.160101.0800)",
    ] {
        assert!(
            warp_reads_zeros_in_hit_and_miss_shaders(version),
            "{version}"
        );
    }
    for version in [
        "1.0.14.0.20250425.7",
        "1.65535.23.0",
        "10.0.27000.1",
        "2.0",
        "",
    ] {
        assert!(
            !warp_reads_zeros_in_hit_and_miss_shaders(version),
            "{version}"
        );
    }
}

#[test]
fn a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths() -> slango::Result<()> {
    let name = "a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths";
    let needs = [
        RayTracingFeature::AccelerationStructures,
        RayTracingFeature::Pipelines,
    ];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    if skips_on_old_warp(&device, name) {
        return Ok(());
    }
    let (places, expected) = every_value();
    let output = Buffer::<f32>::zeroed(&device, places.len())?;
    let pipeline = RayTracingPipeline::builder(&load(&device, TRACE))
        .ray_generation("rayGen")
        .miss("miss")
        .hit_group(HitGroup::new("triangles").with_closest_hit("hit"))
        .max_payload_size(4)
        .max_attribute_size(8)
        .build()?;
    let rays = u32::try_from(places.len()).expect("a number of rays");
    {
        let mut table = ResourceTable::new(&device)?;
        let handles = Buffer::from_slice(&device, &lists(&device, &mut table)?)?;
        let scene = table.add_tlas(&scene(&device)?)?;
        pipeline
            .trace("rayGen")
            .resources(&table)
            .handle("scene", scene)
            .bind("lists", &handles)
            .bind("places", &buffer(&device, &places))
            .bind("output", &output)
            .dispatch([rays, 1, 1])?;
    }
    assert_eq!(output.read()?, expected);
    Ok(())
}

pub(super) const QUERY: &str = r#"
uniform DescriptorHandle<RaytracingAccelerationStructure> scene;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void query(uint3 id : SV_DispatchThreadID)
{
    RayDesc ray = { float3(id.x == 0 ? 0.25 : 9.0, 0.25, -1.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(*scene, RAY_FLAG_NONE, 0xFF, ray);
    query.Proceed();
    output[id.x] = query.CommittedStatus() == COMMITTED_TRIANGLE_HIT
        ? query.CommittedRayT()
        : -1.0;
}
"#;

#[test]
fn a_kernel_queries_a_structure_through_a_handle() -> slango::Result<()> {
    let name = "a_kernel_queries_a_structure_through_a_handle";
    let needs = [
        RayTracingFeature::AccelerationStructures,
        RayTracingFeature::RayQueries,
    ];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let scene = table.add_tlas(&scene(&device)?)?;
    let output = Buffer::<f32>::zeroed(&device, 2)?;
    load(&device, QUERY)
        .kernel("query")?
        .call()
        .resources(&table)
        .handle("scene", scene)
        .bind("output", &output)
        .dispatch([2, 1, 1])?;
    assert_eq!(output.read()?, [2.0, -1.0]);
    Ok(())
}

#[test]
fn a_table_refuses_a_structure_of_another_device() -> slango::Result<()> {
    let name = "a_table_refuses_a_structure_of_another_device";
    let needs = [RayTracingFeature::AccelerationStructures];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    let other = Device::new(&DeviceOptions::default())?;
    let mut table = ResourceTable::new(&device)?;
    assert_refused(
        table.add_tlas(&scene(&other)?),
        ErrorKind::InvalidArgument,
        &["the acceleration structure belongs to another device"],
    );
    Ok(())
}

const LOAD: &str = r#"
uniform DescriptorHandle<Texture2D> image;
uniform uint width;
RWStructuredBuffer<float4> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void load(uint3 id : SV_DispatchThreadID)
{
    output[id.x] = image.Load(int3(id.x % width, id.x / width, 0));
}
"#;

#[test]
fn a_call_refuses_a_table_with_a_stale_structure_until_the_structure_updates() -> slango::Result<()>
{
    let name = "a_call_refuses_a_table_with_a_stale_structure_until_the_structure_updates";
    let needs = [
        RayTracingFeature::AccelerationStructures,
        RayTracingFeature::RayQueries,
    ];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    let (near, far) = (triangle(0.0, 1.0), triangle(0.0, 2.0));
    let options = BlasOptions::default().with_allow_update(true);
    let blas = Blas::new(&device, &[BlasGeometry::triangles(&near)], &options)?;
    let options = TlasOptions::default().with_allow_update(true);
    let tlas = Tlas::new(&device, &[Instance::new(&blas)], &options)?;
    let mut table = ResourceTable::new(&device)?;
    let scene = table.add_tlas(&tlas)?;
    let output = Buffer::<f32>::zeroed(&device, 2)?;
    let module = load(&device, QUERY);
    let kernel = module.kernel("query")?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("scene", scene)
        .bind("output", &output);
    call.dispatch([2, 1, 1])?;
    assert_eq!(output.read()?, [2.0, -1.0]);
    blas.update(&[BlasGeometry::triangles(&far)])?;
    assert_refused(
        call.dispatch([2, 1, 1]),
        ErrorKind::InvalidArgument,
        &["resource table", "is stale"],
    );
    tlas.update(&[Instance::new(&blas)])?;
    call.dispatch([2, 1, 1])?;
    assert_eq!(output.read()?, [3.0, -1.0]);
    Ok(())
}

#[test]
fn a_kernel_reads_a_texture_drawn_before_through_a_handle() -> slango::Result<()> {
    let name = "a_kernel_reads_a_texture_drawn_before_through_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, LOAD);
    let kernel = module.kernel("load")?;
    let pipeline = render_pipeline(&device, FLAT, &RenderPipelineOptions::default());
    let left = [[-1.0, -1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
    let right = [[-1.0, -1.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 1.0, 0.0]];
    let half = Triangles::new(&device, &[(left, BLUE), (right, BLUE)]);
    let output = Buffer::<[f32; 4]>::zeroed(&device, 64)?;
    {
        let target = texture(&device, [8, 8], TextureFormat::Rgba8Unorm);
        let mut table = ResourceTable::new(&device)?;
        let image = table.add_texture(&target)?;
        half.draw(&pipeline, &target, Some([1.0, 0.0, 0.0, 1.0]))?;
        kernel
            .call()
            .resources(&table)
            .handle("image", image)
            .set("width", 8_u32)
            .bind("output", &output)
            .dispatch([64, 1, 1])?;
    }
    for (pixel, value) in output.read()?.into_iter().enumerate() {
        let expected = if pixel % 8 < 4 {
            BLUE
        } else {
            [1.0, 0.0, 0.0, 1.0]
        };
        assert_eq!(value, expected, "the pixel {pixel}");
    }
    Ok(())
}

#[test]
fn a_fragment_shader_reads_a_buffer_through_a_handle() -> slango::Result<()> {
    let name = "a_fragment_shader_reads_a_buffer_through_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let pipeline = render_pipeline(&device, PIPELINE, &RenderPipelineOptions::default());
    let corners = [[-1.0_f32, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]];
    let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let mut table = ResourceTable::new(&device)?;
    let colours = table.add_buffer(&buffer(&device, &[[1.0_f32, 0.0, 0.0, 1.0], BLUE]))?;
    pipeline
        .draw()
        .resources(&table)
        .handle("colours", colours)
        .vertex("position", &buffer(&device, &corners))
        .target(&target)
        .submit(3)?;
    assert_eq!(target.read()?, [[0, 0, 255, 255]; 16]);
    Ok(())
}

#[test]
fn a_kernel_writes_a_buffer_through_a_handle() -> slango::Result<()> {
    let name = "a_kernel_writes_a_buffer_through_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
            uniform DescriptorHandle<RWStructuredBuffer<uint>> output;

            [shader("compute")]
            [numthreads(4, 1, 1)]
            void fill(uint3 id : SV_DispatchThreadID) { (*output)[id.x] += id.x + 1; }
        "#,
    );
    let output = Buffer::<u32>::zeroed(&device, 4)?;
    let mut table = ResourceTable::new(&device)?;
    let handle = table.add_read_write_buffer(&output)?;
    let kernel = module.kernel("fill")?;
    for _ in 0..3 {
        kernel
            .call()
            .resources(&table)
            .handle("output", handle)
            .dispatch([4, 1, 1])?;
    }
    assert_eq!(output.read()?, [3, 6, 9, 12]);
    Ok(())
}

#[test]
fn a_resource_that_a_program_adds_again_keeps_its_handle_and_adds_no_entry() -> slango::Result<()> {
    let name = "a_resource_that_a_program_adds_again_keeps_its_handle_and_adds_no_entry";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let read = buffer(&device, &[1_u32]);
    let written = buffer(&device, &[1_u32]);
    let image = texture(&device, [1, 1], TextureFormat::Rgba8Unorm);
    let nearest = sampler(&device, FilterMode::Nearest);
    let mut table = ResourceTable::new(&device)?;
    let mut add = || -> slango::Result<_> {
        Ok((
            table.add_buffer(&read)?,
            table.add_read_write_buffer(&written)?,
            table.add_texture(&image)?,
            table.add_sampler(&nearest)?,
        ))
    };
    let first = add()?;
    assert_eq!(add()?, first);
    assert_eq!(format!("{table:?}"), "ResourceTable { entries: 4, .. }");
    Ok(())
}

#[test]
fn a_structure_that_a_program_adds_again_keeps_its_handle_and_adds_no_entry() -> slango::Result<()>
{
    let name = "a_structure_that_a_program_adds_again_keeps_its_handle_and_adds_no_entry";
    let needs = [RayTracingFeature::AccelerationStructures];
    let Some(device) = bindless_ray_tracing_device(name, &needs) else {
        return Ok(());
    };
    let scene = scene(&device)?;
    let mut table = ResourceTable::new(&device)?;
    let first = table.add_tlas(&scene)?;
    assert_eq!(table.add_tlas(&scene)?, first);
    assert_eq!(format!("{table:?}"), "ResourceTable { entries: 1, .. }");
    Ok(())
}

#[test]
fn a_table_past_the_limits_of_its_device_is_refused_and_a_dropped_one_frees_its_entries()
-> slango::Result<()> {
    let limits = BindlessLimits::new().with_samplers(4);
    let device = device_with(|options| options.bindless_limits = Some(limits));
    let name =
        "a_table_past_the_limits_of_its_device_is_refused_and_a_dropped_one_frees_its_entries";
    let Some(device) = with_bindless(name, device) else {
        return Ok(());
    };
    let nearest = || sampler(&device, FilterMode::Nearest);
    let any = buffer(&device, &[1_u32]);
    for _ in 0..3 {
        let mut table = ResourceTable::new(&device)?;
        for _ in 0..4 {
            table.add_sampler(&nearest())?;
        }
        assert_refused(
            table.add_sampler(&nearest()),
            ErrorKind::Backend,
            &["sampler"],
        );
        drop(table);
        assert_eq!(any.read()?, [1]);
    }
    Ok(())
}
