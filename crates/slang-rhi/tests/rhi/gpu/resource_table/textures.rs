//! The tests of the entries of a resource table that are views, cubes, and
//! volumes, and of the pairs of samplers and textures around handles.

use slang_rhi::{
    BindlessLimits, ColourLoadOp, ComparisonFunc, DescriptorHandle, DescriptorHandleKind, Device,
    ErrorKind, Format, Operation, RenderPassDesc, RenderPipelineDesc, SamplerDesc, Texture,
    TextureDesc, TextureFilteringMode, TextureUsage, TextureView, TextureViewDesc,
};

use super::{invalid, nearest, queue, refused, set_handle, table, texture};
use crate::common::{
    bindless_device, bindless_device_with, bytes, float_buffer, link_all, open, options, pipeline,
    read, record, record_run, set_buffer, submit,
};

/// The uses of a texture that kernels read and write.
const WRITTEN: TextureUsage = TextureUsage::SHADER_RESOURCE.union(TextureUsage::UNORDERED_ACCESS);

/// Creates a texture whose subresources hold `levels`, those of the first layer
/// first.
fn filled(device: &Device, desc: &TextureDesc, levels: &[Vec<f32>]) -> Texture {
    let data: Vec<Vec<u8>> = levels.iter().map(|level| bytes(level)).collect();
    let slices: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
    device
        .create_texture_with_data(desc, &slices)
        .unwrap_or_else(|error| panic!("{desc:?}: {error}"))
}

fn view(texture: &Texture, desc: &TextureViewDesc) -> TextureView {
    texture
        .view(desc)
        .unwrap_or_else(|error| panic!("{desc:?}: {error}"))
}

fn level(texture: &Texture, mip: u32) -> TextureView {
    view(texture, &TextureViewDesc::new().with_mips(mip..mip + 1))
}

/// A texture of 4 by 4 texels with 3 mip levels, which hold 0 to 15, 100 to
/// 103, and 200.
fn levels(device: &Device) -> Texture {
    filled(
        device,
        &TextureDesc::new([4, 4], Format::R32Float, WRITTEN).with_mip_count(3),
        &[
            (0..16_u8).map(f32::from).collect(),
            vec![100.0, 101.0, 102.0, 103.0],
            vec![200.0],
        ],
    )
}

#[test]
fn a_kernel_reads_a_view_of_one_mip_level_and_one_of_one_layer_through_their_handles() {
    const KERNEL: &str = r#"
uniform DescriptorHandle<Texture2D<float>> level;
uniform DescriptorHandle<Texture2DArray<float>> layer;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    int2 at = int2(thread.xy);
    uint index = thread.y * 2 + thread.x;
    results[index] = level.Load(int3(at, 0));
    results[4 + index] = layer.Load(int4(at, 0, 0));
    uint width, height, count;
    level.GetDimensions(0, width, height, count);
    results[8] = float(count);
}
"#;
    let Some((device, messages)) = bindless_device(
        "a_kernel_reads_a_view_of_one_mip_level_and_one_of_one_layer_through_their_handles",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let mips = levels(&device);
    let layers = filled(
        &device,
        &TextureDesc::new_2d_array([2, 2], 3, Format::R32Float, WRITTEN),
        &[vec![1.0; 4], vec![2.0, 3.0, 4.0, 5.0], vec![6.0; 4]],
    );
    let second = level(&mips, 1);
    let level = table
        .add_texture_view(&second)
        .expect("the view joins the table");
    assert_eq!(level.kind(), DescriptorHandleKind::Texture);
    let again = table
        .add_texture_view(&second)
        .expect("the view is in the table");
    assert_eq!(again, level);
    let layer = table
        .add_texture_view(&view(&layers, &TextureViewDesc::new().with_layers(1..2)))
        .expect("the view joins the table");
    let kernel = pipeline(&device, "views", KERNEL);
    let results = float_buffer(&device, &[-1.0; 9]);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        drop((table, mips, layers, second));
        record_run(encoder, &kernel, [2, 2, 1], |root| {
            set_handle(root, "level", &level)?;
            set_handle(root, "layer", &layer)?;
            set_buffer(root, "results", &results)
        });
    });
    assert_eq!(
        read(&device, &results),
        [100.0, 101.0, 102.0, 103.0, 2.0, 3.0, 4.0, 5.0, 1.0]
    );
    assert_eq!(messages.errors(), []);
}

/// A kernel that writes each texel of `target` from the first of the four
/// texels of `source` that it covers.
const REDUCE: &str = r#"
uniform DescriptorHandle<Texture2D<float>> source;
uniform DescriptorHandle<RWTexture2D<float>> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    target[thread.xy] = source.Load(int3(2 * int2(thread.xy), 0)) + 1000.0;
}
"#;

/// A kernel that samples each texel of a texture of 2 by 2 texels.
const SAMPLED: &str = r#"
uniform DescriptorHandle<Texture2D<float>> image;
uniform DescriptorHandle<SamplerState> nearest;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    float2 at = (float2(thread.xy) + 0.5) / 2.0;
    results[thread.y * 2 + thread.x] = image.SampleLevel(nearest, at, 0.0);
}
"#;

#[test]
fn a_kernel_writes_a_mip_level_through_a_handle_and_the_next_one_samples_it() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_writes_a_mip_level_through_a_handle_and_the_next_one_samples_it",
        &[],
    ) else {
        return;
    };
    let image = levels(&device);
    let (mut writes, mut reads) = (table(&device), table(&device));
    let source = writes
        .add_texture_view(&level(&image, 0))
        .expect("the view joins the table");
    let target = writes
        .add_read_write_texture_view(&level(&image, 1))
        .expect("the view of another mip level joins the table");
    assert_eq!(target.kind(), DescriptorHandleKind::ReadWriteTexture);
    let written = reads
        .add_texture_view(&level(&image, 1))
        .expect("another table takes the mip level with another access");
    let sampler = reads
        .add_sampler(&nearest(&device))
        .expect("the sampler joins the table");
    let reduce = pipeline(&device, "reduce", REDUCE);
    let sample = pipeline(&device, "sampled", SAMPLED);
    let results = float_buffer(&device, &[-1.0; 4]);
    let queue = queue(&device);
    let first = record(&queue, |encoder| {
        encoder
            .attach_resource_table(&writes)
            .expect("the table attaches");
        record_run(encoder, &reduce, [2, 2, 1], |root| {
            set_handle(root, "source", &source)?;
            set_handle(root, "target", &target)
        });
    });
    let second = record(&queue, |encoder| {
        encoder
            .attach_resource_table(&reads)
            .expect("the table attaches");
        record_run(encoder, &sample, [2, 2, 1], |root| {
            set_handle(root, "image", &written)?;
            set_handle(root, "nearest", &sampler)?;
            set_buffer(root, "results", &results)
        });
    });
    queue
        .submit([first, second])
        .expect("the queue receives both");
    assert_eq!(read(&device, &results), [1000.0, 1002.0, 1008.0, 1010.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_samples_a_cube_an_array_of_cubes_and_a_volume_through_their_handles() {
    const KERNEL: &str = r#"
static const float3 DIRECTIONS[6] = {
    float3(1, 0, 0), float3(-1, 0, 0), float3(0, 1, 0),
    float3(0, -1, 0), float3(0, 0, 1), float3(0, 0, -1),
};
uniform DescriptorHandle<TextureCube<float>> cube;
uniform DescriptorHandle<TextureCubeArray<float>> cubes;
uniform DescriptorHandle<Texture3D<float>> volume;
uniform DescriptorHandle<SamplerState> nearest;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    uint index = thread.x;
    float3 direction = DIRECTIONS[index];
    results[index] = cube.SampleLevel(nearest, direction, 0.0);
    results[6 + index] = cubes.SampleLevel(nearest, float4(direction, 1.0), 0.0);
    float3 at = (float3(index % 2, (index / 2) % 2, index / 4) + 0.5) / 2.0;
    results[12 + index] = volume.SampleLevel(nearest, at, 0.0);
}
"#;
    let Some((device, messages)) = bindless_device(
        "a_kernel_samples_a_cube_an_array_of_cubes_and_a_volume_through_their_handles",
        &[],
    ) else {
        return;
    };
    let usage = TextureUsage::SHADER_RESOURCE;
    let faces: Vec<Vec<f32>> = (0..12_u8).map(|face| vec![f32::from(face); 4]).collect();
    let mut table = table(&device);
    let mut add = |desc: &TextureDesc, levels: &[Vec<f32>]| {
        table
            .add_texture(&filled(&device, desc, levels))
            .expect("the texture joins the table")
    };
    let cube = add(
        &TextureDesc::new_cube(2, Format::R32Float, usage),
        &faces[..6],
    );
    let cubes = add(
        &TextureDesc::new_cube_array(2, 2, Format::R32Float, usage),
        &faces,
    );
    let volume = add(
        &TextureDesc::new_3d([2, 2, 2], Format::R32Float, usage),
        &[(20..28_u8).map(f32::from).collect()],
    );
    let sampler = table
        .add_sampler(&nearest(&device))
        .expect("the sampler joins the table");
    let kernel = pipeline(&device, "shapes", KERNEL);
    let results = float_buffer(&device, &[-1.0; 18]);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [6, 1, 1], |root| {
            set_handle(root, "cube", &cube)?;
            set_handle(root, "cubes", &cubes)?;
            set_handle(root, "volume", &volume)?;
            set_handle(root, "nearest", &sampler)?;
            set_buffer(root, "results", &results)
        });
    });
    let expected: Vec<f32> = (0..12_u8).chain(20..26).map(f32::from).collect();
    assert_eq!(read(&device, &results), expected);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_table_refuses_a_view_that_no_parameter_of_its_access_takes_and_a_comparison_sampler() {
    let Some((device, messages)) = bindless_device(
        "a_table_refuses_a_view_that_no_parameter_of_its_access_takes_and_a_comparison_sampler",
        &[],
    ) else {
        return;
    };
    let operation = Operation::GetDescriptorHandle;
    let mut table = table(&device);
    let foreign = open(&options(false).0);
    for add in [
        slang_rhi::ResourceTable::add_texture_view,
        slang_rhi::ResourceTable::add_read_write_texture_view,
    ] {
        invalid(
            add(&mut table, &level(&levels(&foreign), 0)),
            operation,
            "belongs to another device",
        );
    }
    let read_only = texture(&device, [1, 1], &[0; 4]);
    invalid(
        table.add_read_write_texture_view(&level(&read_only, 0)),
        operation,
        "needs the use UNORDERED_ACCESS",
    );
    let mips = levels(&device);
    invalid(
        table.add_read_write_texture_view(&view(&mips, &TextureViewDesc::new().with_mips(1..3))),
        operation,
        "this use covers 2",
    );
    let comparison = device
        .create_sampler(&SamplerDesc::new().with_comparison(ComparisonFunc::Less))
        .expect("slang-rhi creates the sampler");
    invalid(
        table.add_sampler(&comparison),
        operation,
        "no handle of a comparison sampler",
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_refuses_a_mip_level_that_an_entry_and_another_use_need_in_two_states() {
    const KERNEL: &str = r#"
Texture2D<float> source;
RWTexture2D<float> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    target[thread.xy] = source.Load(int3(int2(thread.xy), 0));
}
"#;
    let Some((device, messages)) = bindless_device(
        "a_pass_refuses_a_mip_level_that_an_entry_and_another_use_need_in_two_states",
        &[],
    ) else {
        return;
    };
    let queue = queue(&device);
    let image = levels(&device);
    let mut entries = table(&device);
    entries
        .add_texture_view(&level(&image, 0))
        .expect("the view joins the table");
    entries
        .add_read_write_texture_view(&level(&image, 1))
        .expect("the view joins the table");
    let kernel = pipeline(&device, "copy", KERNEL);
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(&entries)
        .expect("the table attaches");
    for (name, mip, text) in [
        (
            "source",
            1,
            "the mip level 1 of the layer 0 of the texture is a read-write entry of an attached resource table, and one pass cannot use it both ways, so record the pass before the encoder attaches the table, or in another command encoder without the table",
        ),
        (
            "target",
            0,
            "the mip level 0 of the layer 0 of the texture is a read-only entry",
        ),
    ] {
        invalid(
            encoder.compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    root.set_texture_view(root.offset_of(name)?, &level(&image, mip))
                })
            }),
            Operation::SetTexture,
            text,
        );
    }
    encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                root.set_texture_view(root.offset_of("source")?, &level(&image, 0))?;
                root.set_texture_view(root.offset_of("target")?, &level(&image, 1))
            })
        })
        .expect("the parameters use the mip levels as the entries do");
    entries
        .add_texture(&image)
        .expect("the whole texture joins the table");
    encoder
        .attach_resource_table(&entries)
        .expect("the table attaches again");
    invalid(
        encoder.compute_pass(|_pass| slang_rhi::Result::Ok(())),
        Operation::BeginComputePass,
        "the mip level 1 of the layer 0 of one texture as a read-only and as a read-write entry",
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_handle_parameter_takes_only_a_texture_of_its_shape_numbers_and_format() {
    const KERNEL: &str = r#"
uniform DescriptorHandle<Texture2DArray<float>> layers;
uniform DescriptorHandle<Texture2D<uint>> numbers;
uniform DescriptorHandle<Texture2D<uint4, 0, 33>> tagged;
uniform DescriptorHandle<RWTexture2D<unorm float4>> normalized;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    results[0] = layers.Load(int4(0)) + float(numbers.Load(int3(0))) + normalized[uint2(0)].x;
    results[1] = float(tagged.Load(int3(0)).x);
}
"#;
    let Some((device, messages)) = bindless_device(
        "a_handle_parameter_takes_only_a_texture_of_its_shape_numbers_and_format",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let floats = table
        .add_texture(&levels(&device))
        .expect("the texture joins the table");
    let mut written = |format| {
        let desc = TextureDesc::new([2, 2], format, WRITTEN);
        let texture = device
            .create_texture(&desc, None)
            .expect("slang-rhi creates the texture");
        table
            .add_read_write_texture_view(&level(&texture, 0))
            .expect("the view joins the table")
    };
    let (bytes, halves) = (written(Format::Rgba8Unorm), written(Format::Rgba16Float));
    let mut read = |format| {
        let desc = TextureDesc::new([2, 2], format, TextureUsage::SHADER_RESOURCE);
        let texture = device
            .create_texture(&desc, None)
            .expect("slang-rhi creates the texture");
        table
            .add_texture(&texture)
            .expect("the texture joins the table")
    };
    let (byte_numbers, word_numbers) = (read(Format::Rgba8Uint), read(Format::Rgba32Uint));
    let kernel = pipeline(&device, "types", KERNEL);
    let mut encoder = queue(&device)
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(&table)
        .expect("the table attaches");
    let mut set = |name: &str, handle: &DescriptorHandle| {
        encoder
            .compute_pass(|pass| pass.bind_pipeline(&kernel, |root| set_handle(root, name, handle)))
    };
    let operation = Operation::SetDescriptorHandle;
    invalid(
        set("layers", &floats),
        operation,
        "of the shape D2Array, and the texture has the shape D2",
    );
    invalid(
        set("numbers", &floats),
        operation,
        "whose elements are unsigned integers",
    );
    invalid(
        set("normalized", &halves),
        operation,
        "another format than the format Rgba16Float",
    );
    invalid(
        set("tagged", &word_numbers),
        operation,
        "another format than the format Rgba32Uint",
    );
    for (name, handle) in [("normalized", &bytes), ("tagged", &byte_numbers)] {
        invalid(
            set(name, handle),
            Operation::BindComputePipeline,
            "the parameter `results` is not set",
        );
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_handle_of_a_read_only_texture_of_numbers_takes_another_format_than_its_type_gives() {
    const KERNEL: &str = r#"
uniform DescriptorHandle<Texture2D<unorm float4>> image;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(4, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    results[thread.x] = image.Load(int3(thread.x, 1, 0)).x;
}
"#;
    let Some((device, messages)) = bindless_device(
        "a_handle_of_a_read_only_texture_of_numbers_takes_another_format_than_its_type_gives",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let image = table
        .add_texture(&levels(&device))
        .expect("the texture joins the table");
    let kernel = pipeline(&device, "other_format", KERNEL);
    let results = float_buffer(&device, &[-1.0; 4]);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_handle(root, "image", &image)?;
            set_buffer(root, "results", &results)
        });
    });
    assert_eq!(read(&device, &results), [4.0, 5.0, 6.0, 7.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_sampler_and_a_texture_go_together_unchecked_when_a_handle_names_one_of_them() {
    const BOUND_SAMPLER: &str = r#"
Texture2D<uint> numbers;
SamplerState state;
uniform DescriptorHandle<Texture2D<float4>> image;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    float red = image.SampleLevel(state, float2(0.5), 0.0).x;
    results[0] = float(numbers.Load(int3(0))) + round(red * 255.0);
}
"#;
    const BOUND_TEXTURE: &str = r#"
Texture2D<float4> image;
SamplerState unused;
uniform DescriptorHandle<SamplerState> state;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    results[1] = round(image.SampleLevel(state, float2(0.5), 0.0).x * 255.0);
}
"#;
    let Some((device, messages)) = bindless_device(
        "a_sampler_and_a_texture_go_together_unchecked_when_a_handle_names_one_of_them",
        &[],
    ) else {
        return;
    };
    let linear = device
        .create_sampler(&SamplerDesc::new().with_min_filter(TextureFilteringMode::Linear))
        .expect("slang-rhi creates the sampler");
    let image = texture(&device, [1, 1], &[7, 0, 0, 0]);
    let numbers = device
        .create_texture(
            &TextureDesc::new([1, 1], Format::R32Uint, TextureUsage::SHADER_RESOURCE),
            Some(&1000_u32.to_le_bytes()),
        )
        .expect("slang-rhi creates the texture");
    let mut table = table(&device);
    let image_handle = table.add_texture(&image).expect("the texture joins");
    let state_handle = table.add_sampler(&linear).expect("the sampler joins");
    let results = float_buffer(&device, &[-1.0; 2]);
    let bound_sampler = pipeline(&device, "bound_sampler", BOUND_SAMPLER);
    let bound_texture = pipeline(&device, "bound_texture", BOUND_TEXTURE);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &bound_sampler, [1, 1, 1], |root| {
            root.set_texture(root.offset_of("numbers")?, &numbers)?;
            root.set_sampler(root.offset_of("state")?, &linear)?;
            set_handle(root, "image", &image_handle)?;
            set_buffer(root, "results", &results)
        });
        record_run(encoder, &bound_texture, [1, 1, 1], |root| {
            root.set_texture(root.offset_of("image")?, &image)?;
            set_handle(root, "state", &state_handle)?;
            set_buffer(root, "results", &results)
        });
    });
    assert_eq!(read(&device, &results), [1007.0, 7.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_dropped_view_keeps_its_descriptor_after_its_submission_until_a_wait() {
    let Some((device, _messages)) = bindless_device_with(
        "a_dropped_view_keeps_its_descriptor_after_its_submission_until_a_wait",
        &[],
        |desc| desc.with_bindless_limits(BindlessLimits::new().with_textures(1)),
    ) else {
        return;
    };
    let queue = queue(&device);
    let add = || {
        let mut table = table(&device);
        let handle = table.add_texture_view(&level(&levels(&device), 1));
        handle.map(|handle| (table, handle))
    };
    let unsubmitted = add().expect("the one descriptor is free");
    drop(unsubmitted);
    let (table, image) = add().expect("a view that no submission used frees its descriptor");
    let mut samplers = super::table(&device);
    let sampler = samplers
        .add_sampler(&nearest(&device))
        .expect("the sampler joins the table");
    let kernel = pipeline(&device, "sampled", SAMPLED);
    let results = float_buffer(&device, &[-1.0; 4]);
    let commands = record(&queue, |encoder| {
        for table in [&table, &samplers] {
            encoder
                .attach_resource_table(table)
                .expect("the table attaches");
        }
        drop(table);
        record_run(encoder, &kernel, [2, 2, 1], |root| {
            set_handle(root, "image", &image)?;
            set_handle(root, "nearest", &sampler)?;
            set_buffer(root, "results", &results)
        });
    });
    queue
        .submit([commands])
        .expect("the queue receives the work");
    refused(
        add(),
        Operation::GetDescriptorHandle,
        ErrorKind::OutOfMemory,
        "CommandQueue::wait_on_host",
    );
    queue.wait_on_host().expect("the queue finishes the work");
    add().expect("the wait frees the descriptor");
    assert_eq!(read(&device, &results), [100.0, 101.0, 102.0, 103.0]);
}

#[test]
fn a_draw_samples_one_mip_level_through_a_handle_into_the_next_one() {
    const SOURCE: &str = r#"
uniform DescriptorHandle<Texture2D<float4>> image;
uniform DescriptorHandle<SamplerState> nearest;

[shader("vertex")]
float4 vertexMain(uint id : SV_VertexID) : SV_Position
{
    return float4(float(id / 2) * 4.0 - 1.0, float(id % 2) * 4.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain(float4 position : SV_Position) : SV_Target
{
    return image.SampleLevel(nearest, (floor(position.xy) * 2.0 + 0.5) / 4.0, 0.0);
}
"#;
    let Some((device, messages)) = bindless_device(
        "a_draw_samples_one_mip_level_through_a_handle_into_the_next_one",
        &[],
    ) else {
        return;
    };
    let usage =
        TextureUsage::SHADER_RESOURCE | TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE;
    let texels: Vec<u8> = (0..64).collect();
    let image = device
        .create_texture_with_data(
            &TextureDesc::new([4, 4], Format::Rgba8Unorm, usage).with_mip_count(2),
            &[&texels, &[0; 16]],
        )
        .expect("slang-rhi creates the texture");
    let mut table = table(&device);
    let source = table
        .add_texture_view(&level(&image, 0))
        .expect("the view joins the table");
    let sampler = table
        .add_sampler(&nearest(&device))
        .expect("the sampler joins the table");
    let linked = link_all(
        device.slang_session(),
        "downsample",
        SOURCE,
        &["vertexMain", "fragmentMain"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
        .expect("slang-rhi creates the render pipeline");
    let target = level(&image, 1);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        let desc = RenderPassDesc::colour_view(&target, ColourLoadOp::Clear([0.0; 4]));
        encoder
            .render_pass(&desc, |pass| {
                pass.bind_pipeline(&pipeline, |root| {
                    set_handle(root, "image", &source)?;
                    set_handle(root, "nearest", &sampler)
                })?;
                pass.draw(3, 1)
            })
            .expect("the pass records");
    });
    let mut drawn = [0; 16];
    device
        .read_texture_level(&image, 1, 0, &mut drawn)
        .expect("the level reads back");
    let expected: Vec<u8> = [0, 8, 32, 40]
        .into_iter()
        .flat_map(|first| first..first + 4)
        .collect();
    assert_eq!(drawn.as_slice(), expected);
    assert_eq!(messages.errors(), []);
}
