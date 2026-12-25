//! The tests of resource tables, whose entries shaders reach through
//! handles.

use slang_compiler::Session;
use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildFlags, AccelerationStructureInstanceDesc,
    BindlessLimits, Buffer, BufferDesc, BufferUsage, ColourLoadOp, CommandQueue, DescriptorHandle,
    DescriptorHandleKind, Device, Error, ErrorKind, Format, HitGroupDesc, Operation,
    RayTracingPipelineDesc, RayTracingSizes, RenderPassDesc, RenderPipeline, RenderPipelineDesc,
    ResourceTable, Sampler, SamplerDesc, ShaderObject, ShaderTableDesc, Texture, TextureDesc,
    TextureFilteringMode, TextureUsage,
};

use super::ray_tracing::{
    TRIANGLE, create, input_buffer, one_instance, top_level, translation, triangle,
};
use crate::common::{
    DOUBLE, RayTracingFeature, bindless_device, bindless_device_with, float_buffer,
    float_buffer_with, link_all, open, options, pipeline, read, record, record_run, run, run_rays,
    set_buffer, shader_buffer, submit,
};

/// The features of the tests of ray tracing pipelines.
const PIPELINE_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructure,
    RayTracingFeature::RayTracing,
];

/// The features of the tests that trace rays in a compute kernel.
const QUERY_NEEDS: &[RayTracingFeature] = &[
    RayTracingFeature::AccelerationStructure,
    RayTracingFeature::RayQuery,
];

/// A kernel that writes for each of 64 by 32 pixels the texel of the texture
/// that an index buffer names, at the texel that the pixel names.
const SAMPLE: &str = r#"
StructuredBuffer<DescriptorHandle<Texture2D<float4>>> textures;
StructuredBuffer<uint> indices;
RWStructuredBuffer<float> results;
uniform DescriptorHandle<SamplerState> nearest;

[shader("compute")]
[numthreads(8, 8, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    uint pixel = thread.y * 64 + thread.x;
    float2 at = (float2(pixel % 2, (pixel / 2) % 2) + 0.5) / 2.0;
    let texture = textures[indices[pixel]];
    float4 value = nonuniform(texture).SampleLevel(nearest, at, 0.0);
    for (uint channel = 0; channel < 4; channel++)
        results[pixel * 4 + channel] = value[channel];
}
"#;

/// A kernel that writes for each thread the value that a pair of a buffer and
/// an element names.
const GATHER: &str = r#"
StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>> buffers;
StructuredBuffer<uint> places;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    let buffer = buffers[places[thread.x * 2]];
    results[thread.x] = nonuniform(buffer)[places[thread.x * 2 + 1]];
}
"#;

/// A program whose rays hit one triangle for each buffer, and whose
/// closest-hit shader reads the element at the index of the ray along x from
/// the buffer that the instance names.
const TRACE: &str = r#"
[raypayload]
struct Payload
{
    float value : read(caller) : write(caller, closesthit, miss);
};

struct Record
{
    DescriptorHandle<StructuredBuffer<float>> values;
    uint count;
    uint unused;
};

StructuredBuffer<Record> records;
RWStructuredBuffer<float> results;
uniform DescriptorHandle<RaytracingAccelerationStructure> scene;

[shader("raygeneration")]
void rayGen()
{
    uint2 index = DispatchRaysIndex().xy;
    RayDesc ray;
    ray.Origin = float3(float(index.y) * 4.0 + 0.25, 0.25, -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    Payload payload;
    payload.value = -3.0;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    results[index.y * DispatchRaysDimensions().x + index.x] = payload.value;
}

[shader("miss")]
void miss(inout Payload payload)
{
    payload.value = -2.0;
}

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    Record record = records[InstanceID()];
    uint index = DispatchRaysIndex().x;
    payload.value = index < record.count ? nonuniform(record.values)[index] : -1.0;
}
"#;

/// A kernel that counts in a buffer that it reaches through a handle in a
/// block of parameters.
const COUNT: &str = r#"
struct Counters
{
    float step;
    DescriptorHandle<RWStructuredBuffer<float>> values;
    DescriptorHandle<StructuredBuffer<float>> unused;
};

ConstantBuffer<Counters> counters;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    counters.values[thread.x] = counters.values[thread.x] + counters.step;
}
"#;

/// A kernel that declares a handle and reaches no resource through it.
const UNUSED: &str = r#"
RWStructuredBuffer<float> values;
uniform DescriptorHandle<Texture2D<float4>> texture;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    values[0] = values[0] + 1.0;
}
"#;

/// A program that draws a triangle over the whole target in the first texel of
/// a texture that it reaches through a handle.
const DRAW: &str = r#"
uniform DescriptorHandle<Texture2D<float4>> texture;

[shader("vertex")]
float4 vertexMain(uint id : SV_VertexID) : SV_Position
{
    float2 corner = float2(float(id / 2), float(id % 2));
    return float4(corner * 4.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain() : SV_Target
{
    return texture.Load(int3(0, 0, 0));
}
"#;

/// A kernel that traces a ray against a structure that it reaches through a
/// handle.
const QUERY: &str = r#"
RWStructuredBuffer<float> results;
uniform DescriptorHandle<RaytracingAccelerationStructure> scene;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    RayDesc ray;
    ray.Origin = float3(0.25, 0.25, -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    query.Proceed();
    results[0] = query.CommittedStatus() == COMMITTED_TRIANGLE_HIT
        ? float(query.CommittedInstanceID())
        : -1.0;
}
"#;

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

fn table(device: &Device) -> ResourceTable {
    device
        .create_resource_table()
        .expect("the device creates a table")
}

/// A texture of `size` texels of `texels`, which a shader reads.
fn texture(device: &Device, size: [u32; 2], texels: &[u8]) -> Texture {
    device
        .create_texture(
            &TextureDesc::new(size, Format::Rgba8Unorm, TextureUsage::SHADER_RESOURCE),
            Some(texels),
        )
        .expect("slang-rhi creates the texture")
}

/// A texture of 4 by 4 texels that a render pass draws into and that a shader
/// reads.
fn target(device: &Device) -> Texture {
    device
        .create_texture(
            &TextureDesc::new(
                [4, 4],
                Format::Rgba8Unorm,
                TextureUsage::SHADER_RESOURCE | TextureUsage::RENDER_TARGET,
            ),
            None,
        )
        .expect("slang-rhi creates the target")
}

fn nearest(device: &Device) -> Sampler {
    device
        .create_sampler(
            &SamplerDesc::new()
                .with_min_filter(TextureFilteringMode::Point)
                .with_mag_filter(TextureFilteringMode::Point),
        )
        .expect("slang-rhi creates the sampler")
}

/// A buffer of `handles`, which a shader reads.
fn handle_buffer(device: &Device, handles: &[DescriptorHandle]) -> Buffer {
    let bytes: Vec<u8> = handles
        .iter()
        .flat_map(DescriptorHandle::to_bytes)
        .collect();
    structured(device, &bytes, 8)
}

/// A buffer of `bytes`, records of `stride` bytes, which a shader reads.
fn structured(device: &Device, bytes: &[u8], stride: u32) -> Buffer {
    let size = u64::try_from(bytes.len()).expect("the size fits");
    device
        .create_buffer(
            &BufferDesc::new(size, BufferUsage::SHADER_RESOURCE).with_element_size(stride),
            Some(bytes),
        )
        .expect("slang-rhi creates the buffer")
}

fn uints(device: &Device, values: impl IntoIterator<Item = u32>) -> Buffer {
    let bytes: Vec<u8> = values.into_iter().flat_map(u32::to_le_bytes).collect();
    shader_buffer(device, &bytes)
}

fn set_handle(
    object: &mut ShaderObject<'_>,
    name: &str,
    handle: &DescriptorHandle,
) -> slang_rhi::Result<()> {
    let offset = object.offset_of(name)?;
    object.set_descriptor_handle(offset, handle)
}

/// Binds `handles`, a buffer that [`handle_buffer`] made, to the parameter
/// `name` of `object`.
///
/// # Safety
///
/// Every handle of the buffer must be one of a table that was attached to the
/// command encoder after it joined, for the type that the shader declares.
unsafe fn set_handle_buffer(
    object: &mut ShaderObject<'_>,
    name: &str,
    handles: &Buffer,
) -> slang_rhi::Result<()> {
    // SAFETY: the caller guarantees each condition.
    unsafe { object.assume_buffer_handles() };
    set_buffer(object, name, handles)
}

fn queue(device: &Device) -> CommandQueue {
    device.queue().expect("the device has a queue")
}

#[track_caller]
fn refused<T>(result: slang_rhi::Result<T>, operation: Operation, kind: ErrorKind, text: &str) {
    let error = result.err().expect("the call is refused");
    assert_error(&error, operation, kind, text);
}

#[track_caller]
fn invalid<T>(result: slang_rhi::Result<T>, operation: Operation, text: &str) {
    refused(result, operation, ErrorKind::InvalidArgument, text);
}

#[track_caller]
fn assert_error(error: &Error, operation: Operation, kind: ErrorKind, text: &str) {
    assert_eq!(error.kind(), kind, "{error}");
    assert_eq!(error.operation(), operation, "{error}");
    assert!(error.to_string().contains(text), "{error}");
}

fn draw_pipeline(session: &Session, device: &Device) -> RenderPipeline {
    let linked = link_all(session, "draw", DRAW, &["vertexMain", "fragmentMain"]);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
        .expect("slang-rhi creates the render pipeline")
}

/// Asserts that `results` holds for each pixel of [`SAMPLE`] the texel of the
/// texture that `indices` names, whose channels [`texel`] gives.
fn assert_sampled(results: &[f32], indices: &[u32]) {
    assert_eq!(results.len(), indices.len() * 4);
    for (pixel, (values, texture)) in results.as_chunks::<4>().0.iter().zip(indices).enumerate() {
        let place = u32::try_from(pixel % 4).expect("a small number");
        let expected = texel(*texture, place);
        let actual = values.map(|value| (value * 255.0).round());
        assert_eq!(actual, expected.map(f32::from), "pixel {pixel}");
    }
}

/// The texel at the index `place` of the texture `texture`, which no other
/// texel of any texture equals.
fn texel(texture: u32, place: u32) -> [u8; 4] {
    let [low, high, ..] = texture.to_le_bytes();
    let place = u8::try_from(place).expect("a small number");
    [low, high, place * 60, 255 - low]
}

fn small_texture(device: &Device, index: u32) -> Texture {
    let texels: Vec<u8> = (0..4).flat_map(|place| texel(index, place)).collect();
    texture(device, [2, 2], &texels)
}

const TEXTURES: u32 = 320;
const PIXELS: u32 = 64 * 32;

/// The texture of each pixel, all of them in an order that changes from one
/// pixel to the next.
fn texture_indices() -> Vec<u32> {
    (0..PIXELS)
        .map(|pixel| (pixel * 131 + 7) % TEXTURES)
        .collect()
}

#[test]
fn one_dispatch_samples_320_textures_that_an_index_buffer_chooses_for_each_pixel() {
    let Some((device, messages)) = bindless_device(
        "one_dispatch_samples_320_textures_that_an_index_buffer_chooses_for_each_pixel",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let handles: Vec<DescriptorHandle> = (0..TEXTURES)
        .map(|index| {
            table
                .add_texture(&small_texture(&device, index))
                .expect("the texture joins the table")
        })
        .collect();
    assert!(
        handles
            .iter()
            .all(|handle| handle.kind() == DescriptorHandleKind::Texture)
    );
    let sampler = table
        .add_sampler(&nearest(&device))
        .expect("the sampler joins the table");
    let indices = texture_indices();
    let used: std::collections::HashSet<_> = indices.iter().collect();
    assert_eq!(used.len(), handles.len());
    let results = float_buffer(&device, &vec![-1.0; indices.len() * 4]);
    let kernel = pipeline(&device, "sample", SAMPLE);
    let (handles, places) = (
        handle_buffer(&device, &handles),
        uints(&device, indices.iter().copied()),
    );
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [8, 4, 1], |root| {
            // SAFETY: each handle is one of the attached table, for a
            // resource of the declared type.
            unsafe { set_handle_buffer(root, "textures", &handles) }?;
            set_buffer(root, "indices", &places)?;
            set_buffer(root, "results", &results)?;
            set_handle(root, "nearest", &sampler)
        });
    });
    assert_sampled(&read(&device, &results), &indices);
    assert_eq!(messages.errors(), []);
}

/// The lengths of the buffers of the tests that read several buffers.
const LENGTHS: [usize; 5] = [1, 3, 8, 64, 1000];

/// The value of the element `index` of the buffer `buffer`, which no other
/// element of any buffer equals.
fn element(buffer: usize, index: usize) -> f32 {
    f32::from(u16::try_from(buffer * 2000 + index).expect("a small number"))
}

fn value_buffers(device: &Device) -> Vec<Buffer> {
    LENGTHS
        .iter()
        .enumerate()
        .map(|(buffer, length)| {
            let values: Vec<f32> = (0..*length).map(|index| element(buffer, index)).collect();
            float_buffer_with(device, &values, BufferUsage::SHADER_RESOURCE)
        })
        .collect()
}

#[test]
fn a_kernel_reads_every_value_of_buffers_of_different_lengths_through_their_handles() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_reads_every_value_of_buffers_of_different_lengths_through_their_handles",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let handles: Vec<DescriptorHandle> = value_buffers(&device)
        .iter()
        .map(|buffer| {
            table
                .add_buffer(buffer)
                .expect("the buffer joins the table")
        })
        .collect();
    let mut places: Vec<[usize; 2]> = LENGTHS
        .iter()
        .enumerate()
        .flat_map(|(buffer, length)| (0..*length).map(move |index| [buffer, index]))
        .collect();
    places.reverse();
    let results = float_buffer(&device, &vec![-1.0; places.len()]);
    let kernel = pipeline(&device, "gather", GATHER);
    let handles = handle_buffer(&device, &handles);
    let pairs = uints(
        &device,
        places
            .iter()
            .flatten()
            .map(|number| u32::try_from(*number).expect("a small number")),
    );
    let groups = u32::try_from(places.len()).expect("a small number");
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [groups, 1, 1], |root| {
            // SAFETY: each handle is one of the attached table, for a
            // resource of the declared type.
            unsafe { set_handle_buffer(root, "buffers", &handles) }?;
            set_buffer(root, "places", &pairs)?;
            set_buffer(root, "results", &results)
        });
    });
    let expected: Vec<f32> = places
        .iter()
        .map(|[buffer, index]| element(*buffer, *index))
        .collect();
    assert_eq!(read(&device, &results), expected);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths_through_their_handles() {
    let Some((device, messages)) = bindless_device(
        "a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths_through_their_handles",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    let queue = queue(&device);
    let mut table = table(&device);
    let mut records = Vec::new();
    for (buffer, length) in value_buffers(&device).iter().zip(LENGTHS) {
        let handle = table
            .add_buffer(buffer)
            .expect("the buffer joins the table");
        records.extend(handle.to_bytes());
        records.extend(u32::try_from(length).expect("a small number").to_le_bytes());
        records.extend([0; 4]);
    }
    let vertices = input_buffer(&device, &TRIANGLE);
    let none = AccelerationStructureBuildFlags::empty();
    let bottom = triangle(&device, &queue, &vertices, none);
    let instances: Vec<_> = [0.0, 4.0, 8.0, 12.0, 16.0]
        .into_iter()
        .zip(0..)
        .map(|(x, id)| AccelerationStructureInstanceDesc::new(&bottom, translation(x)).with_id(id))
        .collect();
    let instances = device
        .create_instance_buffer(&instances)
        .expect("slang-rhi creates the instance buffer");
    let scene = table
        .add_acceleration_structure(&top_level(&device, &queue, &instances, none))
        .expect("the structure joins the table");
    assert_eq!(scene.kind(), DescriptorHandleKind::AccelerationStructure);

    let linked = link_all(
        device.slang_session(),
        "trace",
        TRACE,
        &["rayGen", "miss", "hit"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let groups = [HitGroupDesc::new("group").with_closest_hit("hit")];
    let sizes = RayTracingSizes {
        max_payload_size: 4,
        max_attribute_size: 8,
    };
    let pipeline = device
        .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&groups, sizes))
        .expect("slang-rhi creates the ray tracing pipeline");
    let shaders = device
        .create_shader_table(
            &program,
            &ShaderTableDesc::new(&["rayGen"])
                .with_miss(&["miss"])
                .with_hit_groups(&["group"]),
        )
        .expect("slang-rhi creates the shader table");

    let records = structured(&device, &records, 16);
    let results = float_buffer(&device, &[-4.0; 5000]);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(&table)
        .expect("the table attaches");
    run_rays(
        &queue,
        encoder,
        (&pipeline, &shaders, 0),
        [1000, 5, 1],
        |root| {
            // SAFETY: each record holds a handle of a read-only buffer of the
            // attached table.
            unsafe { set_handle_buffer(root, "records", &records) }?;
            set_buffer(root, "results", &results)?;
            set_handle(root, "scene", &scene)
        },
    );
    let expected: Vec<f32> = LENGTHS
        .iter()
        .enumerate()
        .flat_map(|(buffer, length)| {
            (0..1000).map(move |index| {
                if index < *length {
                    element(buffer, index)
                } else {
                    -1.0
                }
            })
        })
        .collect();
    assert_eq!(read(&device, &results), expected);
    assert_eq!(messages.errors(), []);
}

/// Builds the scene of one triangle whose instance has the identifier 7.
fn scene(device: &Device, queue: &CommandQueue) -> [AccelerationStructure; 2] {
    let vertices = input_buffer(device, &TRIANGLE);
    let none = AccelerationStructureBuildFlags::empty();
    let bottom = triangle(device, queue, &vertices, none);
    let instances = one_instance(device, &bottom, 7);
    let top = top_level(device, queue, &instances, none);
    [bottom, top]
}

#[test]
fn a_kernel_traces_a_structure_that_it_reaches_through_a_handle() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_traces_a_structure_that_it_reaches_through_a_handle",
        QUERY_NEEDS,
    ) else {
        return;
    };
    let queue = queue(&device);
    let mut table = table(&device);
    let [_, top] = scene(&device, &queue);
    let handle = table
        .add_acceleration_structure(&top)
        .expect("the structure joins the table");
    drop(top);
    let results = float_buffer(&device, &[0.0]);
    let kernel = pipeline(&device, "query", QUERY);
    submit(&queue, |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_buffer(root, "results", &results)?;
            set_handle(root, "scene", &handle)
        });
    });
    assert_eq!(read(&device, &results), [7.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_reads_a_texture_that_an_earlier_pass_of_the_encoder_drew() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_reads_a_texture_that_an_earlier_pass_of_the_encoder_drew",
        &[],
    ) else {
        return;
    };
    let mut sources = table(&device);
    let source = sources
        .add_texture(&texture(&device, [1, 1], &[10, 20, 30, 40]))
        .expect("the texture joins the table");
    let drawn = target(&device);
    let mut table = table(&device);
    let handle = table
        .add_texture(&drawn)
        .expect("the target joins the table");
    let sampler = table
        .add_sampler(&nearest(&device))
        .expect("the sampler joins the table");
    let draw = draw_pipeline(device.slang_session(), &device);
    let kernel = pipeline(&device, "sample", SAMPLE);
    let handles = handle_buffer(&device, &[handle]);
    let indices = uints(&device, vec![0; 64 * 32]);
    let results = float_buffer(&device, &vec![-1.0; 64 * 32 * 4]);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&sources)
            .expect("the table of the draw attaches");
        encoder
            .render_pass(
                &RenderPassDesc::colour(&drawn, ColourLoadOp::Clear(RED)),
                |pass| {
                    pass.bind_pipeline(&draw, |root| set_handle(root, "texture", &source))?;
                    pass.draw(3, 1)
                },
            )
            .expect("the draw records");
        encoder
            .attach_resource_table(&table)
            .expect("the table of the kernel attaches");
        for _ in 0..2 {
            record_run(encoder, &kernel, [8, 4, 1], |root| {
                // SAFETY: each handle is one of the attached table, for a
                // resource of the declared type.
                unsafe { set_handle_buffer(root, "textures", &handles) }?;
                set_buffer(root, "indices", &indices)?;
                set_buffer(root, "results", &results)?;
                set_handle(root, "nearest", &sampler)
            });
        }
    });
    for (pixel, value) in read(&device, &results)
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let actual = value.map(|channel| (channel * 255.0).round());
        assert_eq!(actual, [10.0, 20.0, 30.0, 40.0], "pixel {pixel}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_submission_outlives_the_table_and_every_resource_that_the_program_drops() {
    let Some((device, messages)) = bindless_device(
        "a_submission_outlives_the_table_and_every_resource_that_the_program_drops",
        &[],
    ) else {
        return;
    };
    let queue = queue(&device);
    let kernel = pipeline(&device, "sample", SAMPLE);
    let indices = texture_indices();
    let results: Vec<Buffer> = (0..3)
        .map(|_| {
            let mut table = table(&device);
            let handles: Vec<DescriptorHandle> = (0..TEXTURES)
                .map(|index| {
                    table
                        .add_texture(&small_texture(&device, index))
                        .expect("the texture joins the table")
                })
                .collect();
            let sampler = table
                .add_sampler(&nearest(&device))
                .expect("the sampler joins the table");
            let results = float_buffer(&device, &vec![-1.0; indices.len() * 4]);
            let commands = record(&queue, |encoder| {
                encoder
                    .attach_resource_table(&table)
                    .expect("the table attaches");
                drop(table);
                record_run(encoder, &kernel, [8, 4, 1], |root| {
                    // SAFETY: each handle is one of the attached table, for a
                    // resource of the declared type.
                    unsafe {
                        set_handle_buffer(root, "textures", &handle_buffer(&device, &handles))
                    }?;
                    set_buffer(root, "indices", &uints(&device, indices.iter().copied()))?;
                    set_buffer(root, "results", &results)?;
                    set_handle(root, "nearest", &sampler)
                });
            });
            queue
                .submit([commands])
                .expect("the queue receives the work");
            results
        })
        .collect();
    queue.wait_on_host().expect("the queue finishes the work");
    for results in &results {
        assert_sampled(&read(&device, results), &indices);
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_writes_a_buffer_through_a_handle_in_a_block_in_two_passes() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_writes_a_buffer_through_a_handle_in_a_block_in_two_passes",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let values = float_buffer(&device, &[1.0, 2.0, 3.0]);
    let handle = table
        .add_read_write_buffer(&values)
        .expect("the buffer joins the table");
    assert_eq!(handle.kind(), DescriptorHandleKind::ReadWriteBuffer);
    let other = shader_buffer(&device, &[0; 4]);
    let unused = table
        .add_buffer(&other)
        .expect("the buffer joins the table");
    let kernel = pipeline(&device, "count", COUNT);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        for step in [10.0_f32, 100.0] {
            record_run(encoder, &kernel, [3, 1, 1], |root| {
                let offset = root.offset_of("counters")?;
                let mut counters = root.object(offset)?;
                let offset = counters.offset_of("step")?;
                counters.set_data(offset, &step.to_le_bytes())?;
                let offset = counters.offset_of("values")?;
                invalid(
                    counters.set_data(offset, &handle.to_bytes()),
                    Operation::SetData,
                    "the DescriptorHandle `counters.values`",
                );
                set_handle(&mut counters, "values", &handle)?;
                set_handle(&mut counters, "unused", &unused)
            });
        }
    });
    assert_eq!(read(&device, &values), [111.0, 112.0, 113.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_table_refuses_a_resource_of_another_device_or_without_its_usage_and_a_second_access() {
    let Some((device, messages)) = bindless_device(
        "a_table_refuses_a_resource_of_another_device_or_without_its_usage_and_a_second_access",
        &[],
    ) else {
        return;
    };
    let operation = Operation::GetDescriptorHandle;
    let foreign = open(&options(false).0);
    let mut table = table(&device);
    let another = "belongs to another device";
    invalid(
        table.add_buffer(&shader_buffer(&foreign, &[0; 4])),
        operation,
        another,
    );
    invalid(
        table.add_texture(&small_texture(&foreign, 0)),
        operation,
        another,
    );
    invalid(table.add_sampler(&nearest(&foreign)), operation, another);

    let writable = float_buffer(&device, &[0.0]);
    invalid(
        table.add_buffer(&writable),
        operation,
        "does not have the use",
    );
    let readable = shader_buffer(&device, &[0; 4]);
    invalid(
        table.add_read_write_buffer(&readable),
        operation,
        "does not have the use",
    );
    let unreadable = device
        .create_texture(
            &TextureDesc::new([4, 4], Format::Rgba8Unorm, TextureUsage::RENDER_TARGET),
            None,
        )
        .expect("slang-rhi creates the texture");
    invalid(
        table.add_texture(&unreadable),
        operation,
        "lacks the usage SHADER_RESOURCE",
    );

    let both = float_buffer_with(&device, &[0.0], BufferUsage::SHADER_RESOURCE);
    let first = table.add_buffer(&both).expect("the buffer joins the table");
    let again = table.add_buffer(&both).expect("the buffer is in the table");
    assert_eq!(first, again);
    invalid(
        table.add_read_write_buffer(&both),
        operation,
        "is a read-only entry",
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_table_takes_only_a_built_top_level_structure() {
    let Some((device, messages)) = bindless_device(
        "a_table_takes_only_a_built_top_level_structure",
        QUERY_NEEDS,
    ) else {
        return;
    };
    let queue = queue(&device);
    let mut table = table(&device);
    let operation = Operation::GetDescriptorHandle;
    let [bottom, top] = scene(&device, &queue);
    invalid(
        table.add_acceleration_structure(&bottom),
        operation,
        "only a top-level acceleration structure",
    );
    let instances = one_instance(&device, &bottom, 0);
    let (unbuilt, _, _) = create(
        &device,
        &slang_rhi::AccelerationStructureBuildInputs::Instances {
            buffer: &instances,
            count: 1,
        },
        slang_rhi::AccelerationStructureKind::TopLevel,
        AccelerationStructureBuildFlags::empty(),
    );
    invalid(
        table.add_acceleration_structure(&unbuilt),
        operation,
        "is not built",
    );
    table
        .add_acceleration_structure(&top)
        .expect("the structure joins the table");
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_refuses_a_resource_that_an_attached_table_holds_with_another_use() {
    let Some((device, messages)) = bindless_device(
        "a_pass_refuses_a_resource_that_an_attached_table_holds_with_another_use",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let drawn = target(&device);
    table
        .add_texture(&drawn)
        .expect("the target joins the table");
    let uses =
        BufferUsage::SHADER_RESOURCE | BufferUsage::VERTEX_BUFFER | BufferUsage::INDEX_BUFFER;
    let read_only = float_buffer_with(&device, &[0.0; 4], uses);
    let read_write = float_buffer_with(&device, &[0.0; 4], uses);
    table
        .add_buffer(&read_only)
        .expect("the buffer joins the table");
    table
        .add_read_write_buffer(&read_write)
        .expect("the buffer joins the table");
    let other = target(&device);
    let kernel = pipeline(&device, "double", DOUBLE);
    let mut encoder = queue(&device)
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(&table)
        .expect("the table attaches");

    let desc = RenderPassDesc::colour(&drawn, ColourLoadOp::Clear(RED));
    invalid(
        encoder.render_pass(&desc, |_pass| slang_rhi::Result::Ok(())),
        Operation::BeginRenderPass,
        "a target of the pass is an entry",
    );
    let desc = RenderPassDesc::colour(&other, ColourLoadOp::Clear(RED));
    encoder
        .render_pass(&desc, |pass| {
            invalid(
                pass.set_vertex_buffers(&[&read_write]),
                Operation::SetVertexBuffers,
                "is a read-write entry",
            );
            invalid(
                pass.set_index_buffer(&read_write),
                Operation::SetIndexBuffer,
                "is a read-write entry",
            );
            pass.set_vertex_buffers(&[&read_only])?;
            pass.set_index_buffer(&read_only)
        })
        .expect("the pass takes the read-only entry");
    for (buffer, text) in [
        (&read_only, "is a read-only entry"),
        (&read_write, "is a read-write entry"),
    ] {
        invalid(
            encoder.compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| set_buffer(root, "values", buffer))
            }),
            Operation::SetBuffer,
            text,
        );
    }

    let mut second = device
        .create_resource_table()
        .expect("the device creates a table");
    second
        .add_buffer(&read_write)
        .expect("another table takes the buffer with another access");
    encoder
        .attach_resource_table(&second)
        .expect("the second table attaches");
    invalid(
        encoder.compute_pass(|_pass| slang_rhi::Result::Ok(())),
        Operation::BeginComputePass,
        "is a read-write entry",
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_refuses_an_entry_that_its_encoder_has_built() {
    let Some((device, messages)) = bindless_device(
        "a_pass_refuses_an_entry_that_its_encoder_has_built",
        QUERY_NEEDS,
    ) else {
        return;
    };
    let queue = queue(&device);
    let [bottom, top] = scene(&device, &queue);
    let mut table = table(&device);
    table
        .add_acceleration_structure(&top)
        .expect("the structure joins the table");
    let vertices = input_buffer(&device, &TRIANGLE);
    let geometry = [slang_rhi::AccelerationStructureBuildInputTriangles::new(
        &vertices, 3,
    )];
    let inputs = slang_rhi::AccelerationStructureBuildInputs::Triangles(&geometry);
    let scratch = super::ray_tracing::scratch(&device, 1 << 20);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(&table)
        .expect("the table attaches");
    encoder
        .compute_pass(|_pass| slang_rhi::Result::Ok(()))
        .expect("nothing is built yet");
    encoder
        .build_acceleration_structure(&slang_rhi::AccelerationStructureBuildDesc::new(
            &bottom, inputs, &scratch,
        ))
        .expect("the build records");
    invalid(
        encoder.compute_pass(|_pass| slang_rhi::Result::Ok(())),
        Operation::BeginComputePass,
        "a bottom-level structure",
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_dispatch_through_handles_needs_an_attached_table_and_a_draw_one_without_structures() {
    let Some((device, messages)) = bindless_device(
        "a_dispatch_through_handles_needs_an_attached_table_and_a_draw_one_without_structures",
        &[],
    ) else {
        return;
    };
    let queue = queue(&device);
    let mut table = table(&device);
    let buffers = value_buffers(&device);
    let handle = table
        .add_buffer(&buffers[0])
        .expect("the buffer joins the table");
    let handles = handle_buffer(&device, &[handle]);
    let places = uints(&device, [0, 0]);
    let results = float_buffer(&device, &[-1.0]);
    let kernel = pipeline(&device, "gather", GATHER);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    invalid(
        encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                // SAFETY: the dispatch is refused, so the device reads no
                // handle.
                unsafe { set_handle_buffer(root, "buffers", &handles) }?;
                set_buffer(root, "places", &places)?;
                set_buffer(root, "results", &results)
            })?;
            pass.dispatch([1, 1, 1])
        }),
        Operation::Dispatch,
        "no resource table is attached",
    );

    encoder
        .attach_resource_table(&table)
        .expect("the table attaches");
    invalid(
        encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                set_buffer(root, "buffers", &handles)?;
                set_buffer(root, "places", &places)?;
                set_buffer(root, "results", &results)
            })
        }),
        Operation::BindComputePipeline,
        "through the parameter `buffers`",
    );
    let source = table
        .add_texture(&small_texture(&device, 0))
        .expect("the texture joins the table");
    let draw = draw_pipeline(device.slang_session(), &device);
    let drawn = target(&device);
    let desc = RenderPassDesc::colour(&drawn, ColourLoadOp::Clear(RED));
    if device.info().ray_queries() || device.info().ray_tracing() {
        let [_, top] = scene(&device, &queue);
        table
            .add_acceleration_structure(&top)
            .expect("the structure joins the table");
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        invalid(
            encoder.render_pass(&desc, |pass| {
                pass.bind_pipeline(&draw, |root| set_handle(root, "texture", &source))?;
                pass.draw(3, 1)
            }),
            Operation::Draw,
            "which the shaders of a render pass cannot trace",
        );
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_handle_parameter_takes_only_a_handle_of_its_type_and_of_an_attached_table() {
    let Some((device, messages)) = bindless_device(
        "a_handle_parameter_takes_only_a_handle_of_its_type_and_of_an_attached_table",
        &[],
    ) else {
        return;
    };
    let operation = Operation::SetDescriptorHandle;
    let mut table = table(&device);
    let source = table
        .add_texture(&small_texture(&device, 0))
        .expect("the texture joins the table");
    let sampler = table
        .add_sampler(&nearest(&device))
        .expect("the sampler joins the table");
    let handles = handle_buffer(&device, &[source]);
    let results = float_buffer(&device, &[-1.0]);
    let kernel = pipeline(&device, "sample", SAMPLE);
    let mut encoder = queue(&device)
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let bind =
        |encoder: &mut slang_rhi::CommandEncoder,
         set: &mut dyn FnMut(&mut ShaderObject<'_>) -> slang_rhi::Result<()>| {
            encoder.compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    // SAFETY: each handle is one of the attached table, for a
                    // resource of the declared type.
                    unsafe { set_handle_buffer(root, "textures", &handles) }?;
                    set_buffer(root, "indices", &handles)?;
                    set_buffer(root, "results", &results)?;
                    set(root)
                })
            })
        };
    let detached = "is not attached to the command encoder";
    invalid(
        bind(&mut encoder, &mut |root| {
            set_handle(root, "nearest", &sampler)
        }),
        operation,
        detached,
    );
    encoder
        .attach_resource_table(&table)
        .expect("the table attaches");
    let late = table
        .add_texture(&small_texture(&device, 1))
        .expect("the texture joins the table");
    invalid(
        bind(&mut encoder, &mut |root| set_handle(root, "nearest", &late)),
        operation,
        detached,
    );
    invalid(
        bind(&mut encoder, &mut |root| {
            set_handle(root, "nearest", &source)
        }),
        operation,
        "`nearest` takes the handle of a sampler, and the handle is one of a read-only texture",
    );
    invalid(
        bind(&mut encoder, &mut |root| {
            set_handle(root, "results", &source)
        }),
        operation,
        "are not a DescriptorHandle",
    );
    invalid(
        bind(&mut encoder, &mut |_root| Ok(())),
        Operation::BindComputePipeline,
        "the parameter `nearest` is not set",
    );
    bind(&mut encoder, &mut |root| {
        set_handle(root, "nearest", &sampler)
    })
    .expect("the handle fits the parameter");
    invalid(
        open(&options(false).0)
            .queue()
            .and_then(|queue| queue.create_command_encoder())
            .and_then(|mut encoder| encoder.attach_resource_table(&table)),
        Operation::AttachResourceTable,
        "belongs to another device",
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pipeline_that_does_not_use_its_handle_needs_neither_the_handle_nor_a_table() {
    let Some((device, messages)) = bindless_device(
        "a_pipeline_that_does_not_use_its_handle_needs_neither_the_handle_nor_a_table",
        &[],
    ) else {
        return;
    };
    let values = float_buffer(&device, &[4.0]);
    let kernel = pipeline(&device, "unused", UNUSED);
    run(&device, &kernel, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [5.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_device_with_small_limits_runs_out_of_descriptors_and_names_the_limit() {
    let limits = BindlessLimits::new()
        .with_buffers(2)
        .with_textures(3)
        .with_samplers(1);
    let Some((device, _messages)) = bindless_device_with(
        "a_device_with_small_limits_runs_out_of_descriptors_and_names_the_limit",
        &[],
        |desc| desc.with_bindless_limits(limits),
    ) else {
        return;
    };
    let mut table = table(&device);
    let full = |added: &mut dyn FnMut() -> slang_rhi::Result<DescriptorHandle>, count| {
        for _ in 0..count {
            added().expect("a descriptor is left");
        }
        added().expect_err("no descriptor is left")
    };
    let operation = Operation::GetDescriptorHandle;
    let kind = ErrorKind::OutOfMemory;
    let error = full(
        &mut || table.add_buffer(&shader_buffer(&device, &[0; 4])),
        2,
    );
    assert_error(
        &error,
        operation,
        kind,
        "the 2 descriptors of the kind buffer",
    );
    let error = full(&mut || table.add_texture(&small_texture(&device, 0)), 3);
    assert_error(
        &error,
        operation,
        kind,
        "the 3 descriptors of the kind texture",
    );
    assert_error(&error, operation, kind, "CommandQueue::wait_on_host");
    let error = full(&mut || table.add_sampler(&nearest(&device)), 1);
    assert_error(
        &error,
        operation,
        kind,
        "the 1 descriptors of the kind sampler",
    );
}
