//! The tests of the resources that shaders reach through the entries of a
//! table.

use slango::{
    BindlessLimits, Blas, BlasGeometry, BlasOptions, Buffer, BufferHandle, ColourFormat, Device,
    ErrorKind, FilterMode, HitGroup, Instance, RayTracingPipeline, RenderPipelineOptions,
    ResourceTable, Texture, TextureFormat, TextureHandle, Tlas, TlasOptions,
};

use super::super::ray_tracing::triangle;
use super::{PIPELINE, assert_refused};
use crate::common::{
    BLUE, FLAT, RayTracingFeature, Triangles, bindless_device, buffer, device_with, load,
    render_pipeline, sampler, texture, with_bindless, with_ray_tracing,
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

/// Returns a scene of one triangle, which holds its bottom-level structure.
fn scene(device: &Device) -> slango::Result<Tlas> {
    let corners = triangle(0.0, 1.0);
    let geometry = [BlasGeometry::triangles(&corners)];
    let blas = Blas::new(device, &geometry, &BlasOptions::default())?;
    Tlas::new(device, &[Instance::new(&blas)], &TlasOptions::default())
}

#[test]
fn a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths() -> slango::Result<()> {
    let name = "a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths";
    let needs = [
        RayTracingFeature::AccelerationStructures,
        RayTracingFeature::Pipelines,
    ];
    let Some(device) =
        bindless_device(name).and_then(|device| with_ray_tracing(name, device, &needs))
    else {
        return Ok(());
    };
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

const QUERY: &str = r#"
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
    let Some(device) =
        bindless_device(name).and_then(|device| with_ray_tracing(name, device, &needs))
    else {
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
    let Some(device) =
        bindless_device(name).and_then(|device| with_ray_tracing(name, device, &needs))
    else {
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
