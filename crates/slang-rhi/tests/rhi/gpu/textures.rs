//! The tests of the shapes, formats, mip levels, views, and uploads of
//! textures, of read-write texture parameters, and of the settings of samplers
//! on an adapter of the graphics API of the platform, which check exact
//! values.

use std::io::Write as _;

use slang_rhi::{
    Buffer, ColourLoadOp, ComparisonFunc, ComputePipeline, DepthLoadOp, Device, ErrorKind, Format,
    FormatSupport, Operation, RenderPassDesc, RenderPipelineDesc, Sampler, SamplerDesc,
    ShaderObject, Texture, TextureDesc, TextureDimension, TextureFilteringMode, TextureUsage,
    TextureViewDesc,
};

use super::render::link_render;
use crate::common::{
    bytes, float_buffer, floats, open, options, pipeline, read, record_run, run, set_buffer, submit,
};

/// The uses of a texture that a shader reads and the test fills or reads back.
const READ: TextureUsage = TextureUsage::SHADER_RESOURCE
    .union(TextureUsage::COPY_SOURCE)
    .union(TextureUsage::COPY_DESTINATION);

/// The uses of a texture that a kernel writes and another one reads.
const WRITTEN: TextureUsage = READ.union(TextureUsage::UNORDERED_ACCESS);

fn create(device: &Device, desc: &TextureDesc) -> Texture {
    device
        .create_texture(desc, None)
        .unwrap_or_else(|error| panic!("{desc:?}: {error}"))
}

/// Creates a texture of `R32Float` whose mip levels of each layer hold
/// `levels`, one list of values for each subresource.
fn filled(device: &Device, desc: &TextureDesc, levels: &[Vec<f32>]) -> Texture {
    let data: Vec<Vec<u8>> = levels.iter().map(|level| bytes(level)).collect();
    let slices: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
    device
        .create_texture_with_data(desc, &slices)
        .unwrap_or_else(|error| panic!("{desc:?}: {error}"))
}

fn sampler(device: &Device, desc: SamplerDesc) -> Sampler {
    device
        .create_sampler(&desc)
        .expect("slang-rhi creates the sampler")
}

/// Reads the bytes of one mip level of one layer of a texture whose texels have
/// `texel` bytes.
fn read_level(device: &Device, texture: &Texture, (mip, layer): (u32, u32), texel: u32) -> Vec<u8> {
    let texels: u32 = texture
        .mip_extent(mip)
        .expect("the mip level exists")
        .into_iter()
        .product();
    let mut out = vec![0; usize::try_from(texels * texel).expect("the size fits")];
    device
        .read_texture_level(texture, mip, layer, &mut out)
        .expect("slang-rhi reads the mip level");
    out
}

fn read_floats(device: &Device, texture: &Texture, level: (u32, u32)) -> Vec<f32> {
    floats(&read_level(device, texture, level, 4))
}

fn set_texture(
    root: &mut ShaderObject<'_>,
    name: &str,
    texture: &Texture,
) -> slang_rhi::Result<()> {
    root.set_texture(root.offset_of(name)?, texture)
}

fn set_mip(
    root: &mut ShaderObject<'_>,
    name: &str,
    texture: &Texture,
    mip: u32,
) -> slang_rhi::Result<()> {
    let view = texture.view(&TextureViewDesc::new().with_mips(mip..mip + 1))?;
    root.set_texture_view(root.offset_of(name)?, &view)
}

fn assert_refused<T>(result: slang_rhi::Result<T>, kind: ErrorKind, operation: Operation) {
    let error = result.map(drop).expect_err("the call is refused");
    assert_eq!(error.kind(), kind, "{error}");
    assert_eq!(error.operation(), operation, "{error}");
}

fn assert_invalid<T>(result: slang_rhi::Result<T>, operation: Operation) {
    assert_refused(result, ErrorKind::InvalidArgument, operation);
}

/// Returns the bits of `value`, a number that a floating-point number of 16
/// bits represents exactly, as such a number.
fn half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = (bits >> 16) & 0x8000;
    let magnitude = bits & 0x7fff_ffff;
    let rebased = if magnitude == 0 {
        0
    } else {
        (magnitude >> 13) - (112 << 10)
    };
    u16::try_from(sign | rebased).expect("the number fits")
}

/// Returns the texel that a kernel writes at `x` and `y`, whose components are
/// exact in every format of the test and are not negative.
fn hdr_texel(x: u8, y: u8) -> [f32; 4] {
    let (x, y) = (f32::from(x), f32::from(y));
    [x * 0.5, y * 32.0, x + y, 1.0]
}

/// Returns the bytes of a texture of 5 by 3 texels, each of which `encode`
/// gives for its place.
fn encoded(encode: impl Fn([f32; 4]) -> Vec<u8>) -> Vec<u8> {
    (0..3)
        .flat_map(|y| (0..5).map(move |x| (x, y)))
        .flat_map(|(x, y)| encode(hdr_texel(x, y)))
        .collect()
}

fn hdr_kernel(attribute: &str) -> String {
    format!(
        r#"
{attribute} RWTexture2D<float4> image;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{{
    float2 at = float2(thread.xy);
    image[thread.xy] = float4(at.x * 0.5, at.y * 32.0, at.x + at.y, 1.0);
}}
"#
    )
}

#[test]
fn a_kernel_writes_floating_point_textures_with_and_without_a_declared_format() {
    let (options, messages) = options(false);
    let device = open(&options);
    let full = encoded(|texel| bytes(&texel));
    let halves = encoded(|texel| {
        texel
            .iter()
            .flat_map(|value| half(*value).to_le_bytes())
            .collect()
    });
    let packed = encoded(|[red, green, blue, _]| {
        let red = u32::from(half(red) >> 4);
        let green = u32::from(half(green) >> 4) << 11;
        let blue = u32::from(half(blue) >> 5) << 22;
        (red | green | blue).to_le_bytes().to_vec()
    });
    for (name, attribute) in [("undeclared", None), ("declared", Some(()))] {
        for (format, declared, texel, expected) in [
            (Format::Rgba32Float, "rgba32f", 16, &full),
            (Format::Rgba16Float, "rgba16f", 8, &halves),
            (Format::R11G11B10Float, "r11f_g11f_b10f", 4, &packed),
        ] {
            let support = device
                .format_support(format)
                .expect("slang-rhi reports the support");
            assert!(
                support.contains(FormatSupport::UNORDERED_ACCESS),
                "{format:?} {support:?}"
            );
            let attribute =
                attribute.map_or_else(String::new, |()| format!("[format(\"{declared}\")]"));
            let kernel = pipeline(
                &device,
                &format!("{name}_{declared}"),
                &hdr_kernel(&attribute),
            );
            let image = create(&device, &TextureDesc::new([5, 3], format, WRITTEN));
            run(&device, &kernel, [5, 3, 1], |root| {
                set_texture(root, "image", &image)
            });
            assert_eq!(
                &read_level(&device, &image, (0, 0), texel),
                expected,
                "{format:?} {name}"
            );
        }
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_writes_and_reads_a_texture_of_unsigned_integers() {
    const WRITE: &str = r#"
RWTexture2D<uint> image;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    image[thread.xy] = 0xfffffff0u + thread.x + 3 * thread.y;
}
"#;
    const COPY: &str = r#"
Texture2D<uint> source;
RWTexture2D<uint> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    target[thread.xy] = source.Load(int3(thread.xy, 0)) + 1;
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let desc = TextureDesc::new([3, 2], Format::R32Uint, WRITTEN);
    let (source, target) = (create(&device, &desc), create(&device, &desc));
    let write = pipeline(&device, "write_uint", WRITE);
    let copy = pipeline(&device, "copy_uint", COPY);
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        record_run(encoder, &write, [3, 2, 1], |root| {
            set_texture(root, "image", &source)
        });
        record_run(encoder, &copy, [3, 2, 1], |root| {
            set_texture(root, "source", &source)?;
            set_texture(root, "target", &target)
        });
    });
    let expected =
        |start: u32| -> Vec<u8> { (start..start + 6).flat_map(u32::to_le_bytes).collect() };
    assert_eq!(
        read_level(&device, &source, (0, 0), 4),
        expected(0xffff_fff0)
    );
    assert_eq!(
        read_level(&device, &target, (0, 0), 4),
        expected(0xffff_fff1)
    );
    assert_eq!(messages.errors(), []);
}

/// A kernel that samples a texture of the type `kind` at each of the
/// coordinates of `places`, whose first `components` components it uses, at the
/// level of detail of their fourth component.
fn sample_kernel(kind: &str, components: &str) -> String {
    format!(
        r#"
{kind} image;
SamplerState state;
StructuredBuffer<float4> places;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{{
    float4 at = places[thread.x];
    values[thread.x] = image.SampleLevel(state, at.{components}, at.w).x;
}}
"#
    )
}

/// Creates a buffer of `places` that a kernel reads.
fn places_buffer(device: &Device, places: &[[f32; 4]]) -> Buffer {
    let data = bytes(places.as_flattened());
    let desc = slang_rhi::BufferDesc::new(
        u64::try_from(data.len()).expect("the size fits"),
        slang_rhi::BufferUsage::SHADER_RESOURCE,
    )
    .with_element_size(16);
    device
        .create_buffer(&desc, Some(&data))
        .expect("slang-rhi creates the buffer")
}

/// Samples with `kernel`, a pipeline of [`sample_kernel`], through the
/// parameters that `set` binds at `places`, and returns the values.
fn sample_with(
    device: &Device,
    kernel: &ComputePipeline,
    places: &[[f32; 4]],
    set: impl FnOnce(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
) -> Vec<f32> {
    let values = float_buffer(device, &vec![-1.0; places.len()]);
    let buffer = places_buffer(device, places);
    let count = u32::try_from(places.len()).expect("the count fits");
    run(device, kernel, [count, 1, 1], |root| {
        set_buffer(root, "places", &buffer)?;
        set_buffer(root, "values", &values)?;
        set(root)
    });
    read(device, &values)
}

/// Samples `texture` with the sampler of `desc` at `places`.
fn sample(
    device: &Device,
    kernel: &ComputePipeline,
    (texture, desc): (&Texture, SamplerDesc),
    places: &[[f32; 4]],
) -> Vec<f32> {
    let state = sampler(device, desc);
    sample_with(device, kernel, places, |root| {
        set_texture(root, "image", texture)?;
        root.set_sampler(root.offset_of("state")?, &state)
    })
}

/// The number of a texel in a texture of 4 by 2 by 3 texels.
fn volume_values() -> Vec<f32> {
    (0..24_u8).map(f32::from).collect()
}

#[test]
fn a_kernel_writes_a_volume_that_the_next_dispatch_samples_at_its_texel_centres() {
    const WRITE: &str = r#"
RWTexture3D<float> image;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    image[thread] = float(thread.x + 4 * thread.y + 8 * thread.z);
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let image = create(
        &device,
        &TextureDesc::new_3d([4, 2, 3], Format::R32Float, WRITTEN),
    );
    let write = pipeline(&device, "write_volume", WRITE);
    let read_back = pipeline(
        &device,
        "sample_volume",
        &sample_kernel("Texture3D<float>", "xyz"),
    );
    let places: Vec<[f32; 4]> = (0..3_u8)
        .flat_map(|z| (0..2_u8).flat_map(move |y| (0..4_u8).map(move |x| [x, y, z])))
        .map(|[x, y, z]| {
            [
                (f32::from(x) + 0.5) / 4.0,
                f32::from(y) * 0.5 + 0.25,
                (f32::from(z) + 0.5) / 3.0,
                0.0,
            ]
        })
        .collect();
    let buffer = places_buffer(&device, &places);
    let values = float_buffer(&device, &[-1.0; 24]);
    let state = sampler(&device, SamplerDesc::new());
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        record_run(encoder, &write, [4, 2, 3], |root| {
            set_texture(root, "image", &image)
        });
        record_run(encoder, &read_back, [24, 1, 1], |root| {
            set_texture(root, "image", &image)?;
            set_buffer(root, "places", &buffer)?;
            set_buffer(root, "values", &values)?;
            root.set_sampler(root.offset_of("state")?, &state)
        });
    });
    assert_eq!(read(&device, &values), volume_values());
    assert_eq!(read_floats(&device, &image, (0, 0)), volume_values());
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_volume_with_initial_data_reads_back_every_slice_of_each_mip_level() {
    let (options, messages) = options(false);
    let device = open(&options);
    let desc = TextureDesc::new_3d([4, 2, 3], Format::R32Float, READ).with_mip_count(2);
    let image = filled(&device, &desc, &[volume_values(), vec![50.0, 51.0]]);
    assert_eq!(image.dimension(), TextureDimension::D3);
    assert_eq!(image.extent(), [4, 2, 3]);
    assert_eq!(image.mip_extent(1), Some([2, 1, 1]));
    assert_eq!(image.mip_extent(2), None);
    assert_eq!((image.mip_count(), image.layer_count()), (2, 1));
    assert_eq!(read_floats(&device, &image, (0, 0)), volume_values());
    assert_eq!(read_floats(&device, &image, (1, 0)), [50.0, 51.0]);
    let single = TextureDesc::new_3d([4, 2, 3], Format::R32Float, READ);
    let image = device
        .create_texture(&single, Some(&bytes(&volume_values())))
        .expect("one slice of data holds every slice of the texture");
    let mut out = vec![0; 96];
    device
        .read_texture(&image, &mut out)
        .expect("slang-rhi reads the texture");
    assert_eq!(floats(&out), volume_values());
    assert_eq!(messages.errors(), []);
}

/// A kernel that writes the mean of each square of 2 by 2 texels of `source`
/// into `target`.
const HALVE: &str = r#"
Texture2D<float> source;
RWTexture2D<float> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    int3 at = int3(2 * thread.xy, 0);
    target[thread.xy] = 0.25 * (source.Load(at) + source.Load(at + int3(1, 0, 0))
        + source.Load(at + int3(0, 1, 0)) + source.Load(at + int3(1, 1, 0)));
}
"#;

#[test]
fn a_kernel_reads_each_mip_level_while_it_writes_the_next_one() {
    let (options, messages) = options(false);
    let device = open(&options);
    let desc = TextureDesc::new([4, 4], Format::R32Float, WRITTEN).with_full_mip_chain();
    let image = create(&device, &desc);
    assert_eq!(image.mip_count(), 3);
    let first: Vec<f32> = (0..16_u8).map(f32::from).collect();
    let halve = pipeline(&device, "halve", HALVE);
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        encoder
            .upload_texture(&image, 0, 0, &bytes(&first))
            .expect("the upload records");
        for (mip, size) in [(1, 2), (2, 1)] {
            record_run(encoder, &halve, [size, size, 1], |root| {
                set_mip(root, "source", &image, mip - 1)?;
                set_mip(root, "target", &image, mip)
            });
        }
    });
    assert_eq!(read_floats(&device, &image, (0, 0)), first);
    assert_eq!(read_floats(&device, &image, (1, 0)), [2.5, 4.5, 10.5, 12.5]);
    assert_eq!(read_floats(&device, &image, (2, 0)), [7.5]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_sampler_picks_each_mip_level_blends_two_and_clamps_the_level_to_its_range() {
    let (options, messages) = options(false);
    let device = open(&options);
    let desc = TextureDesc::new([4, 4], Format::R32Float, READ).with_full_mip_chain();
    let image = filled(&device, &desc, &[vec![1.0; 16], vec![2.0; 4], vec![4.0; 1]]);
    let kernel = pipeline(
        &device,
        "sample_levels",
        &sample_kernel("Texture2D<float>", "xy"),
    );
    let levels = [0.0, 1.0, 2.0, 9.0].map(|level| [0.5, 0.5, 0.0, level]);
    let point = SamplerDesc::new();
    assert_eq!(
        sample(&device, &kernel, (&image, point), &levels),
        [1.0, 2.0, 4.0, 4.0]
    );
    let clamped = point.with_level_range(1.0, 1.0);
    assert_eq!(
        sample(&device, &kernel, (&image, clamped), &levels),
        [2.0; 4]
    );
    let blended = point.with_mip_filter(TextureFilteringMode::Linear);
    let between = [0.5, 1.5].map(|level| [0.5, 0.5, 0.0, level]);
    assert_eq!(
        sample(&device, &kernel, (&image, blended), &between),
        [1.5, 3.0]
    );
    let view = image
        .view(&TextureViewDesc::new().with_mips(1..3))
        .expect("the view exists");
    let state = sampler(&device, point);
    let from_view = sample_with(&device, &kernel, &levels, |root| {
        root.set_texture_view(root.offset_of("image")?, &view)?;
        root.set_sampler(root.offset_of("state")?, &state)
    });
    assert_eq!(from_view, [2.0, 4.0, 4.0, 4.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_comparison_sampler_compares_a_depth_that_a_pass_cleared() {
    const COMPARE: &str = r#"
Texture2D<float> depths;
SamplerComparisonState comparison;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = depths.SampleCmpLevelZero(comparison, float2(0.5, 0.5),
        0.25 * float(thread.x + 1));
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let depths = create(
        &device,
        &TextureDesc::new(
            [4, 4],
            Format::D32Float,
            TextureUsage::DEPTH_STENCIL | TextureUsage::SHADER_RESOURCE,
        ),
    );
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        encoder
            .render_pass(
                &RenderPassDesc::depth(&depths, DepthLoadOp::Clear(0.5)),
                |_pass| slang_rhi::Result::Ok(()),
            )
            .expect("the pass records");
    });
    let kernel = pipeline(&device, "compare", COMPARE);
    for (func, expected) in [
        (ComparisonFunc::Never, [0.0, 0.0, 0.0]),
        (ComparisonFunc::Less, [1.0, 0.0, 0.0]),
        (ComparisonFunc::Equal, [0.0, 1.0, 0.0]),
        (ComparisonFunc::LessEqual, [1.0, 1.0, 0.0]),
        (ComparisonFunc::Greater, [0.0, 0.0, 1.0]),
        (ComparisonFunc::NotEqual, [1.0, 0.0, 1.0]),
        (ComparisonFunc::GreaterEqual, [0.0, 1.0, 1.0]),
        (ComparisonFunc::Always, [1.0, 1.0, 1.0]),
    ] {
        let state = sampler(&device, SamplerDesc::new().with_comparison(func));
        let values = float_buffer(&device, &[-1.0; 3]);
        run(&device, &kernel, [3, 1, 1], |root| {
            set_texture(root, "depths", &depths)?;
            set_buffer(root, "values", &values)?;
            root.set_sampler(root.offset_of("comparison")?, &state)
        });
        assert_eq!(read(&device, &values), expected, "{func:?}");
    }
    assert_eq!(messages.errors(), []);
}

/// The directions of the faces of a cube in the order of its layers.
const DIRECTIONS: [[f32; 3]; 6] = [
    [1.0, 0.0, 0.0],
    [-1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, -1.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 0.0, -1.0],
];

#[test]
fn each_direction_samples_its_face_of_a_cube_and_of_each_cube_of_an_array() {
    const ARRAY: &str = r#"
TextureCubeArray<float> image;
SamplerState state;
StructuredBuffer<float4> places;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = image.SampleLevel(state, places[thread.x], 0.0).x;
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let faces: Vec<Vec<f32>> = (0..12_u8).map(|face| vec![f32::from(face); 4]).collect();
    let numbers = |range: std::ops::Range<u8>| -> Vec<f32> { range.map(f32::from).collect() };
    let cube = filled(
        &device,
        &TextureDesc::new_cube(2, Format::R32Float, READ),
        &faces[..6],
    );
    assert_eq!(cube.layer_count(), 6);
    let kernel = pipeline(
        &device,
        "sample_cube",
        &sample_kernel("TextureCube<float>", "xyz"),
    );
    let places = DIRECTIONS.map(|[x, y, z]| [x, y, z, 0.0]);
    let point = SamplerDesc::new();
    assert_eq!(
        sample(&device, &kernel, (&cube, point), &places),
        numbers(0..6)
    );
    let cubes = filled(
        &device,
        &TextureDesc::new_cube_array(2, 2, Format::R32Float, READ),
        &faces,
    );
    assert_eq!(cubes.layer_count(), 12);
    let kernel = pipeline(&device, "sample_cubes", ARRAY);
    let places: Vec<[f32; 4]> = [0.0, 1.0]
        .into_iter()
        .flat_map(|cube| DIRECTIONS.map(|[x, y, z]| [x, y, z, cube]))
        .collect();
    assert_eq!(
        sample(&device, &kernel, (&cubes, point), &places),
        numbers(0..12)
    );
    let second = cubes
        .view(&TextureViewDesc::new().with_layers(6..12))
        .expect("the view covers the second cube");
    let state = sampler(&device, point);
    let from_view = sample_with(&device, &kernel, &places[..6], |root| {
        root.set_texture_view(root.offset_of("image")?, &second)?;
        root.set_sampler(root.offset_of("state")?, &state)
    });
    assert_eq!(from_view, numbers(6..12));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_writes_one_layer_of_an_array_and_samples_each_layer() {
    const WRITE: &str = r#"
RWTexture2DArray<float> image;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    image[thread] = 20.0 + float(thread.x + 2 * thread.y);
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let desc = TextureDesc::new_2d_array([2, 2], 3, Format::R32Float, WRITTEN);
    let image = filled(&device, &desc, &[vec![1.0; 4], vec![2.0; 4], vec![3.0; 4]]);
    let kernel = pipeline(
        &device,
        "sample_layers",
        &sample_kernel("Texture2DArray<float>", "xyz"),
    );
    let places = [0.0, 1.0, 2.0].map(|layer| [0.25, 0.25, layer, 0.0]);
    assert_eq!(
        sample(&device, &kernel, (&image, SamplerDesc::new()), &places),
        [1.0, 2.0, 3.0]
    );
    let write = pipeline(&device, "write_layer", WRITE);
    let middle = image
        .view(&TextureViewDesc::new().with_layers(1..2))
        .expect("the view covers the middle layer");
    run(&device, &write, [2, 2, 1], |root| {
        root.set_texture_view(root.offset_of("image")?, &middle)
    });
    assert_eq!(read_floats(&device, &image, (0, 0)), [1.0; 4]);
    assert_eq!(
        read_floats(&device, &image, (0, 1)),
        [20.0, 21.0, 22.0, 23.0]
    );
    assert_eq!(read_floats(&device, &image, (0, 2)), [3.0; 4]);
    assert_eq!(messages.errors(), []);
}

/// A shader that covers its target with the texels of `source` that lie at
/// twice the position of each fragment, plus 0.5.
const DOWNSAMPLE: &str = r#"
Texture2D<float4> source;

[shader("vertex")]
float4 vertex_main(uint index : SV_VertexID) : SV_Position
{
    float2 corner = float2(index == 1 ? 3.0 : -1.0, index == 2 ? 3.0 : -1.0);
    return float4(corner, 0.0, 1.0);
}

[shader("fragment")]
float4 fragment_main(float4 position : SV_Position) : SV_Target
{
    return source.Load(int3(2 * int2(position.xy), 0)) + 0.5;
}
"#;

#[test]
fn a_draw_samples_the_first_mip_level_of_a_texture_into_its_second_one() {
    let (options, messages) = options(false);
    let device = open(&options);
    let usage = READ | TextureUsage::RENDER_TARGET;
    let desc = TextureDesc::new([4, 4], Format::R32Float, usage).with_mip_count(2);
    let first: Vec<f32> = (0..16_u8).map(f32::from).collect();
    let image = filled(&device, &desc, &[first.clone(), vec![-1.0; 4]]);
    let linked = link_render(device.slang_session(), "downsample", DOWNSAMPLE);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::R32Float))
        .expect("slang-rhi creates the render pipeline");
    let second = image
        .view(&TextureViewDesc::new().with_mips(1..2))
        .expect("the view covers the second level");
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        let pass = RenderPassDesc::colour_view(&second, ColourLoadOp::Load);
        encoder
            .render_pass(&pass, |pass| {
                pass.bind_pipeline(&pipeline, |root| set_mip(root, "source", &image, 0))?;
                pass.draw(3, 1)
            })
            .expect("the pass records");
    });
    assert_eq!(read_floats(&device, &image, (0, 0)), first);
    assert_eq!(read_floats(&device, &image, (1, 0)), [0.5, 2.5, 8.5, 10.5]);
    submit(&queue, |encoder| {
        let pass = RenderPassDesc::colour_view(&second, ColourLoadOp::Load);
        let refused = encoder.render_pass(&pass, |pass| {
            pass.bind_pipeline(&pipeline, |root| set_texture(root, "source", &image))?;
            pass.draw(3, 1)
        });
        assert_invalid(refused, Operation::Draw);
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_draw_samples_the_texels_that_a_dispatch_of_the_same_command_buffer_wrote() {
    const WRITE: &str = r#"
RWTexture2D<float> image;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    image[thread.xy] = 1.0 + float(thread.x + 4 * thread.y);
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let desc = TextureDesc::new([4, 4], Format::R32Float, WRITTEN);
    let image = filled(&device, &desc, &[vec![-1.0; 16]]);
    let target = create(
        &device,
        &TextureDesc::new([2, 2], Format::R32Float, READ | TextureUsage::RENDER_TARGET),
    );
    let write = pipeline(&device, "write_image", WRITE);
    let linked = link_render(device.slang_session(), "sample_written", DOWNSAMPLE);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let draw = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::R32Float))
        .expect("slang-rhi creates the render pipeline");
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        record_run(encoder, &write, [4, 4, 1], |root| {
            set_texture(root, "image", &image)
        });
        let pass = RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4]));
        encoder
            .render_pass(&pass, |pass| {
                pass.bind_pipeline(&draw, |root| set_texture(root, "source", &image))?;
                pass.draw(3, 1)
            })
            .expect("the pass records");
    });
    assert_eq!(read_floats(&device, &target, (0, 0)), [1.5, 3.5, 9.5, 11.5]);
    assert_eq!(messages.errors(), []);
}

/// Two triangles that cover the target, of which the second one lies behind the
/// first one and has another value.
const COVERED: &str = r#"
struct Corner
{
    float4 position : SV_Position;
    nointerpolation float value : VALUE;
};

[shader("vertex")]
Corner vertex_main(uint vertex : SV_VertexID)
{
    uint index = vertex % 3;
    bool behind = vertex >= 3;
    float2 corner = float2(index == 1 ? 3.0 : -1.0, index == 2 ? 3.0 : -1.0);
    Corner result;
    result.position = float4(corner, behind ? 0.75 : 0.25, 1.0);
    result.value = behind ? 2.0 : 1.0;
    return result;
}

[shader("fragment")]
float4 fragment_main(Corner corner) : SV_Target
{
    return float4(corner.value, 0.0, 0.0, 1.0);
}
"#;

#[test]
fn a_pass_draws_into_a_colour_view_beside_a_depth_target_of_the_size_of_its_mip_level() {
    let (options, messages) = options(false);
    let device = open(&options);
    let usage = READ | TextureUsage::RENDER_TARGET;
    let desc = TextureDesc::new_2d_array([8, 4], 2, Format::R32Float, usage).with_mip_count(2);
    let levels = [vec![5.0; 32], vec![6.0; 8], vec![7.0; 32], vec![8.0; 8]];
    let image = filled(&device, &desc, &levels);
    let part = image
        .view(&TextureViewDesc::new().with_mips(1..2).with_layers(1..2))
        .expect("the view covers one subresource");
    let linked = link_render(device.slang_session(), "covered", COVERED);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_render_pipeline(
            &program,
            &RenderPipelineDesc::new(Format::R32Float).with_depth_format(Format::D32Float),
        )
        .expect("slang-rhi creates the render pipeline");
    let depth = |size| {
        create(
            &device,
            &TextureDesc::new(size, Format::D32Float, TextureUsage::DEPTH_STENCIL),
        )
    };
    let (level, whole) = (depth([4, 2]), depth([8, 4]));
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        let of_size = |depth| {
            RenderPassDesc::depth(depth, DepthLoadOp::Clear(1.0))
                .with_colour_target_view(&part, ColourLoadOp::Clear([0.0; 4]))
        };
        assert_invalid(
            encoder.render_pass(&of_size(&whole), |_pass| slang_rhi::Result::Ok(())),
            Operation::BeginRenderPass,
        );
        encoder
            .render_pass(&of_size(&level), |pass| {
                pass.bind_pipeline(&pipeline, |_root| slang_rhi::Result::Ok(()))?;
                pass.draw(6, 1)
            })
            .expect("the pass records");
    });
    for (level, expected) in [
        ((0, 0), vec![5.0; 32]),
        ((1, 0), vec![6.0; 8]),
        ((0, 1), vec![7.0; 32]),
        ((1, 1), vec![1.0; 8]),
    ] {
        assert_eq!(read_floats(&device, &image, level), expected, "{level:?}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_clears_one_mip_level_of_one_layer_and_leaves_the_others() {
    let (options, messages) = options(false);
    let device = open(&options);
    let usage = READ | TextureUsage::RENDER_TARGET;
    let desc = TextureDesc::new_2d_array([4, 4], 3, Format::R32Float, usage).with_mip_count(2);
    let levels: Vec<Vec<f32>> = (0..3).flat_map(|_| [vec![1.0; 16], vec![2.0; 4]]).collect();
    let image = filled(&device, &desc, &levels);
    let part = image
        .view(&TextureViewDesc::new().with_mips(1..2).with_layers(1..2))
        .expect("the view covers one subresource");
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        encoder
            .render_pass(
                &RenderPassDesc::colour_view(&part, ColourLoadOp::Clear([0.75, 0.0, 0.0, 0.0])),
                |_pass| slang_rhi::Result::Ok(()),
            )
            .expect("the pass records");
    });
    for layer in 0..3 {
        assert_eq!(read_floats(&device, &image, (0, layer)), [1.0; 16]);
        let expected = if layer == 1 { 0.75 } else { 2.0 };
        assert_eq!(
            read_floats(&device, &image, (1, layer)),
            [expected; 4],
            "{layer}"
        );
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_upload_replaces_one_mip_level_of_one_layer_and_leaves_the_others() {
    let (options, messages) = options(false);
    let device = open(&options);
    let desc = TextureDesc::new_2d_array([5, 3], 2, Format::R8Unorm, READ).with_mip_count(2);
    let (large, small) = ([7_u8; 15], [9_u8; 2]);
    let image = device
        .create_texture_with_data(&desc, &[&large, &small, &large, &small])
        .expect("slang-rhi creates the texture");
    let queue = device.queue().expect("the device has a queue");
    let replacement: Vec<u8> = (100..115).collect();
    submit(&queue, |encoder| {
        encoder
            .upload_texture(&image, 0, 1, &replacement)
            .expect("the upload records");
        encoder
            .upload_texture(&image, 1, 0, &[200, 201])
            .expect("the upload records");
    });
    assert_eq!(read_level(&device, &image, (0, 0), 1), large);
    assert_eq!(read_level(&device, &image, (1, 0), 1), [200, 201]);
    assert_eq!(read_level(&device, &image, (0, 1), 1), replacement);
    assert_eq!(read_level(&device, &image, (1, 1), 1), small);
    let volume = create(
        &device,
        &TextureDesc::new_3d([4, 2, 3], Format::R32Float, READ),
    );
    submit(&queue, |encoder| {
        encoder
            .upload_texture(&volume, 0, 0, &bytes(&volume_values()))
            .expect("the upload records");
    });
    assert_eq!(read_floats(&device, &volume, (0, 0)), volume_values());
    assert_eq!(messages.errors(), []);
}

#[test]
fn textures_of_each_shape_that_break_a_rule_are_refused() {
    let (options, _messages) = options(false);
    let device = open(&options);
    let info = device.info();
    let limit = |limit: Option<u32>| limit.expect("the device reports the limit");
    let volume = limit(info.max_texture_dimension_3d());
    let cube = limit(info.max_texture_dimension_cube());
    let layers = limit(info.max_texture_layers());
    let format = Format::R32Float;
    let target = TextureUsage::RENDER_TARGET;
    let depth = TextureUsage::DEPTH_STENCIL;
    for desc in [
        TextureDesc::new_3d([1, 1, volume + 1], format, READ),
        TextureDesc::new_3d([4, 4, 0], format, READ),
        TextureDesc::new_cube(cube + 1, format, READ),
        TextureDesc::new_2d_array([1, 1], layers + 1, format, READ),
        TextureDesc::new_2d_array([1, 1], 0, format, READ),
        TextureDesc::new_cube_array(1, layers / 6 + 1, format, READ),
        TextureDesc::new([4, 4], format, READ).with_mip_count(4),
        TextureDesc::new([4, 4], format, READ).with_mip_count(0),
        TextureDesc::new_3d([4, 4, 4], format, target),
        TextureDesc::new_cube(4, format, target),
        TextureDesc::new_cube_array(4, 1, format, target),
        TextureDesc::new([4, 4], Format::R32Uint, target),
        TextureDesc::new([4, 4], Format::D32Float, depth).with_mip_count(2),
        TextureDesc::new_2d_array([4, 4], 2, Format::D32Float, depth),
        TextureDesc::new([4, 4], Format::D32Float, depth | READ),
    ] {
        assert_invalid(device.create_texture(&desc, None), Operation::CreateTexture);
    }
    let two = TextureDesc::new([2, 2], Format::R8Unorm, READ).with_mip_count(2);
    assert_invalid(
        device.create_texture(&two, Some(&[0; 4])),
        Operation::CreateTexture,
    );
    let cases: [&[&[u8]]; 4] = [&[], &[&[0; 4]], &[&[0; 1], &[0; 4]], &[&[0; 4], &[0; 2]]];
    for data in cases {
        assert_invalid(
            device.create_texture_with_data(&two, data),
            Operation::CreateTexture,
        );
    }
    let srgb = Format::Rgba8UnormSrgb;
    assert!(
        !device
            .format_support(srgb)
            .expect("slang-rhi reports the support")
            .contains(FormatSupport::UNORDERED_ACCESS)
    );
    assert_refused(
        device.create_texture(&TextureDesc::new([4, 4], srgb, WRITTEN), None),
        ErrorKind::Unsupported,
        Operation::CreateTexture,
    );
}

#[test]
fn reads_uploads_views_and_targets_that_break_a_rule_are_refused() {
    let (options, _messages) = options(false);
    let device = open(&options);
    let other = open(&options);
    let usage = READ | TextureUsage::RENDER_TARGET;
    let desc = TextureDesc::new_2d_array([4, 4], 2, Format::R8Unorm, usage).with_mip_count(2);
    let image = create(&device, &desc);
    let mut out = [0; 16];
    for (mip, layer, len) in [(2, 0, 1), (0, 2, 16), (1, 0, 16), (0, 0, 4)] {
        assert_invalid(
            device.read_texture_level(&image, mip, layer, &mut out[..len]),
            Operation::ReadTexture,
        );
    }
    device
        .read_texture(&image, &mut out)
        .expect("the first level of the first layer");
    let unread = create(
        &device,
        &TextureDesc::new([4, 4], Format::R8Unorm, TextureUsage::SHADER_RESOURCE),
    );
    let foreign = create(&other, &desc);
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        for (texture, mip, layer, len) in [
            (&image, 2, 0, 1),
            (&image, 0, 2, 16),
            (&image, 0, 0, 15),
            (&unread, 0, 0, 16),
            (&foreign, 0, 0, 16),
        ] {
            assert_invalid(
                encoder.upload_texture(texture, mip, layer, &[0; 16][..len]),
                Operation::UploadTexture,
            );
        }
        let layer = image
            .view(&TextureViewDesc::new().with_layers(0..1))
            .expect("the view covers two mip levels");
        let mip = image
            .view(&TextureViewDesc::new().with_mips(0..1))
            .expect("the view covers two layers");
        for pass in [
            RenderPassDesc::colour(&image, ColourLoadOp::Load),
            RenderPassDesc::colour_view(&layer, ColourLoadOp::Load),
            RenderPassDesc::colour_view(&mip, ColourLoadOp::Load),
        ] {
            assert_invalid(
                encoder.render_pass(&pass, |_pass| slang_rhi::Result::Ok(())),
                Operation::BeginRenderPass,
            );
        }
    });
    let cube = create(
        &device,
        &TextureDesc::new_cube_array(4, 2, Format::R8Unorm, READ),
    );
    let views = TextureViewDesc::new;
    for (texture, desc) in [
        (&image, views().with_mips(1..3)),
        (&image, views().with_mips(1..1)),
        (&image, views().with_layers(2..3)),
        (&cube, views().with_layers(0..1)),
        (&cube, views().with_layers(3..9)),
    ] {
        assert_invalid(texture.view(&desc), Operation::CreateTextureView);
    }
    let backwards = SamplerDesc::new().with_level_range(1.0, 0.0);
    assert_invalid(device.create_sampler(&backwards), Operation::CreateSampler);
}

/// A kernel with a parameter of each kind that takes a texture or a sampler.
const PARAMETERS: &str = r#"
Texture2D<float> plain;
Texture2DArray<float> layers;
Texture2D<uint> integers;
RWTexture2D<float> written;
[format("r16f")] RWTexture2D<float> declared;
RWTexture2D<uint4> wide;
RWTexture2DArray<float> written_layers;
SamplerComparisonState comparison;
SamplerState state;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    float2 at = float2(0.5, 0.5);
    written[thread.xy] = 1.0;
    declared[thread.xy] = 1.0;
    wide[thread.xy] = uint4(1, 1, 1, 1);
    written_layers[thread] = 1.0;
    values[0] = plain.SampleCmpLevelZero(comparison, at, 0.5)
        + layers.SampleLevel(state, float3(at, 0.0), 0.0)
        + float(integers.Load(int3(0, 0, 0)));
}
"#;

#[test]
fn textures_and_samplers_that_do_not_suit_the_type_of_their_parameter_are_refused() {
    let (options, _messages) = options(false);
    let device = open(&options);
    let kernel = pipeline(&device, "parameters", PARAMETERS);
    let size = [4, 4];
    let float = create(&device, &TextureDesc::new(size, Format::R32Float, WRITTEN));
    let read_only = create(&device, &TextureDesc::new(size, Format::R32Float, READ));
    let write_only = create(
        &device,
        &TextureDesc::new(size, Format::R32Float, TextureUsage::UNORDERED_ACCESS),
    );
    let levels = create(
        &device,
        &TextureDesc::new(size, Format::R32Float, WRITTEN).with_mip_count(2),
    );
    let array = create(
        &device,
        &TextureDesc::new_2d_array(size, 2, Format::R32Float, WRITTEN),
    );
    let uint = create(&device, &TextureDesc::new(size, Format::R32Uint, WRITTEN));
    let half = create(&device, &TextureDesc::new(size, Format::R16Float, WRITTEN));
    let wide = create(
        &device,
        &TextureDesc::new(size, Format::Rgba32Uint, WRITTEN),
    );
    let layer = array
        .view(&TextureViewDesc::new().with_layers(0..1))
        .expect("the view covers one layer");
    let compares = sampler(
        &device,
        SamplerDesc::new().with_comparison(ComparisonFunc::Less),
    );
    let plain = sampler(&device, SamplerDesc::new());
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        let unset = encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                for (name, texture) in [
                    ("plain", &array),
                    ("plain", &uint),
                    ("plain", &write_only),
                    ("layers", &float),
                    ("integers", &float),
                    ("written", &read_only),
                    ("written", &levels),
                    ("written", &uint),
                    ("written", &array),
                    ("declared", &float),
                    ("wide", &uint),
                    ("written_layers", &float),
                    ("state", &float),
                ] {
                    assert_invalid(set_texture(root, name, texture), Operation::SetTexture);
                }
                let offset = root.offset_of("plain")?;
                assert_invalid(root.set_texture_view(offset, &layer), Operation::SetTexture);
                for (name, sampler) in [("comparison", &plain), ("state", &compares)] {
                    let offset = root.offset_of(name)?;
                    assert_invalid(root.set_sampler(offset, sampler), Operation::SetSampler);
                }
                for (name, texture) in [
                    ("plain", &levels),
                    ("layers", &array),
                    ("integers", &uint),
                    ("written", &half),
                    ("written", &float),
                    ("declared", &half),
                    ("wide", &wide),
                ] {
                    set_texture(root, name, texture)?;
                }
                root.set_sampler(root.offset_of("comparison")?, &compares)?;
                root.set_sampler(root.offset_of("state")?, &plain)
            })
        });
        assert_invalid(unset, Operation::BindComputePipeline);
    });
}

#[test]
fn a_bind_refuses_a_subresource_that_is_read_and_written_and_accepts_disjoint_ones() {
    const BOTH: &str = r#"
Texture2DArray<float> source;
RWTexture2DArray<float> first;
RWTexture2DArray<float> second;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    float value = source.Load(int4(0, 0, 0, 0));
    first[uint3(0, 0, 0)] = value + 1.0;
    second[uint3(1, 0, 0)] = value + 2.0;
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let kernel = pipeline(&device, "both", BOTH);
    let desc = TextureDesc::new_2d_array([2, 1], 2, Format::R32Float, WRITTEN).with_mip_count(2);
    let image = filled(
        &device,
        &desc,
        &[vec![0.0; 2], vec![8.0], vec![0.0; 2], vec![9.0]],
    );
    let views = TextureViewDesc::new;
    let written = image
        .view(&views().with_mips(0..1).with_layers(0..1))
        .expect("the view covers one subresource");
    let overlapping = image.view(&views()).expect("the view covers the texture");
    let level = image
        .view(&views().with_mips(1..2))
        .expect("the view covers the second level");
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        encoder
            .compute_pass(|pass| {
                let conflict = pass.bind_pipeline(&kernel, |root| {
                    root.set_texture_view(root.offset_of("source")?, &overlapping)?;
                    root.set_texture_view(root.offset_of("first")?, &written)?;
                    root.set_texture_view(root.offset_of("second")?, &written)
                });
                let text = conflict
                    .as_ref()
                    .expect_err("one is read and written")
                    .to_string();
                assert!(text.contains("mip level 0 of the layer 0"), "{text}");
                assert_invalid(conflict, Operation::BindComputePipeline);
                assert_invalid(pass.dispatch([1, 1, 1]), Operation::Dispatch);
                pass.bind_pipeline(&kernel, |root| {
                    root.set_texture_view(root.offset_of("source")?, &overlapping)?;
                    root.set_texture_view(root.offset_of("source")?, &level)?;
                    root.set_texture_view(root.offset_of("first")?, &written)?;
                    root.set_texture_view(root.offset_of("second")?, &written)
                })?;
                pass.dispatch([1, 1, 1])
            })
            .expect("the pass records");
    });
    assert_eq!(read_floats(&device, &image, (0, 0)), [9.0, 10.0]);
    assert_eq!(read_floats(&device, &image, (0, 1)), [0.0, 0.0]);
    assert_eq!(messages.errors(), []);
}

/// Returns the image formats of the storage images that the SPIR-V code of the
/// kernel `source` declares, as the numbers of the specification of SPIR-V.
#[cfg(not(windows))]
fn image_formats(device: &Device, name: &str, source: &str) -> Vec<u32> {
    const STORAGE: u32 = 2;
    image_formats_of(device, name, source, STORAGE)
}

/// Returns the image format of each type of images whose operand `Sampled` is
/// `sampled` in the SPIR-V that Slang generates for `source`.
#[cfg(not(windows))]
fn image_formats_of(device: &Device, name: &str, source: &str, sampled: u32) -> Vec<u32> {
    const OP_TYPE_IMAGE: u32 = 25;
    let session = device.slang_session();
    let linked = crate::common::link(session, name, source);
    let target = session.target_index(0).expect("the session has a target");
    let code = linked
        .entry_point_code(0, target)
        .expect("Slang generates the code")
        .into_value();
    let words: Vec<u32> = code
        .as_bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word))
        .collect();
    let mut formats = Vec::new();
    let mut rest = words.get(5..).expect("the code has a header");
    while let Some(first) = rest.first() {
        let count = usize::try_from(first >> 16).expect("the count fits");
        let (instruction, next) = rest.split_at(count);
        if first & 0xffff == OP_TYPE_IMAGE && instruction[7] == sampled {
            formats.push(instruction[8]);
        }
        rest = next;
    }
    formats
}

#[cfg(not(windows))]
#[test]
fn slang_writes_the_declared_image_format_and_the_unknown_one_without_a_declaration() {
    const UNKNOWN: u32 = 0;
    const RGBA16F: u32 = 2;
    const RGBA8: u32 = 4;
    const RGBA8_SNORM: u32 = 5;
    let (options, _messages) = options(false);
    let device = open(&options);
    assert_eq!(
        image_formats(&device, "format_none", &hdr_kernel("")),
        [UNKNOWN]
    );
    assert_eq!(
        image_formats(
            &device,
            "format_rgba16f",
            &hdr_kernel("[format(\"rgba16f\")]")
        ),
        [RGBA16F]
    );
    for (element, format) in [
        ("unorm float4", RGBA8),
        ("snorm float4", RGBA8_SNORM),
        ("float", UNKNOWN),
        ("float2", UNKNOWN),
        ("float3", UNKNOWN),
        ("half", 9),
        ("half2", 7),
        ("half3", UNKNOWN),
        ("half4", RGBA16F),
        ("uint", 33),
        ("uint2", 35),
        ("uint3", UNKNOWN),
        ("uint4", 30),
        ("int", 24),
        ("int2", 25),
        ("int3", UNKNOWN),
        ("int4", 21),
        ("uint16_t", 38),
        ("uint16_t2", 36),
        ("uint16_t3", UNKNOWN),
        ("uint16_t4", 31),
        ("int16_t", 28),
        ("int16_t2", 26),
        ("int16_t3", UNKNOWN),
        ("int16_t4", 22),
        ("uint8_t", 39),
        ("uint8_t2", 37),
        ("uint8_t3", UNKNOWN),
        ("uint8_t4", 32),
        ("int8_t", 29),
        ("int8_t2", 27),
        ("int8_t3", UNKNOWN),
        ("int8_t4", 23),
        ("uint64_t", 40),
        ("int64_t", 41),
    ] {
        let source = hdr_kernel("")
            .replace("<float4>", &format!("<{element}>"))
            .replace(
                "float4(at.x * 0.5, at.y * 32.0, at.x + at.y, 1.0)",
                &format!(
                    "({})1",
                    element
                        .trim_start_matches("unorm ")
                        .trim_start_matches("snorm ")
                ),
            );
        assert_eq!(
            image_formats(&device, &element.replace(' ', "_"), &source),
            [format],
            "{element}"
        );
    }
}

#[test]
fn normalized_elements_take_a_texture_of_the_format_of_8_bits_only() {
    let (options, messages) = options(false);
    let device = open(&options);
    let texture = |format| create(&device, &TextureDesc::new([5, 3], format, WRITTEN));
    let (matching, wider) = (texture(Format::Rgba8Unorm), texture(Format::Rgba32Float));
    let queue = device.queue().expect("the device has a queue");
    for (name, element) in [("unorm", "unorm float4"), ("alias", "Element")] {
        let source = hdr_kernel("").replace("<float4>", &format!("<{element}>"));
        let source = format!("typedef unorm float4 Element;\n{source}");
        let kernel = pipeline(&device, name, &source);
        submit(&queue, |encoder| {
            encoder
                .compute_pass(|pass| {
                    pass.bind_pipeline(&kernel, |root| {
                        assert_invalid(set_texture(root, "image", &wider), Operation::SetTexture);
                        set_texture(root, "image", &matching)
                    })?;
                    pass.dispatch([5, 3, 1])
                })
                .expect("the pass records");
        });
        let texels = read_level(&device, &matching, (0, 0), 4);
        assert_eq!(texels[..4], [0, 0, 0, 255], "{name}");
        assert_eq!(texels[8..12], [255, 0, 255, 255], "{name}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_format_that_is_an_argument_of_the_type_takes_a_texture_of_that_format_only() {
    let (options, messages) = options(false);
    let device = open(&options);
    let texture = |format| create(&device, &TextureDesc::new([5, 3], format, WRITTEN));
    let (matching, wider) = (texture(Format::R16Float), texture(Format::R32Float));
    let source = r#"
static const int R16F = 7;
RWTexture2D<float, 0, R16F> image;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    image[thread.xy] = 0.5 * float(thread.x) + 32.0 * float(thread.y);
}
"#;
    let kernel = pipeline(&device, "argument", source);
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        encoder
            .compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    let refused =
                        set_texture(root, "image", &wider).map_err(|error| error.to_string());
                    let text = refused.expect_err("another format");
                    assert!(text.contains("the parameter `image`"), "{text}");
                    assert!(text.contains("[format(\"r32f\")]"), "{text}");
                    set_texture(root, "image", &matching)
                })?;
                pass.dispatch([5, 3, 1])
            })
            .expect("the pass records");
    });
    let expected: Vec<u8> = (0..3_u8)
        .flat_map(|y| (0..5_u8).map(move |x| 0.5 * f32::from(x) + 32.0 * f32::from(y)))
        .flat_map(|value| half(value).to_le_bytes())
        .collect();
    assert_eq!(read_level(&device, &matching, (0, 0), 2), expected);
    assert_eq!(messages.errors(), []);
}

/// The number of the texel at `place` in a texture of 3 by 2 by 2 texels.
fn texel_number([x, y, z]: [u16; 3]) -> u16 {
    x + 8 * y + 64 * z
}

/// Returns the bytes of the texels of a slice of 3 by 2 texels, where component
/// `c` of each texel is its number plus 100 times `c`.
fn numbered_slice(z: u16, components: u16, encode: fn(u16) -> Vec<u8>) -> Vec<u8> {
    (0..2)
        .flat_map(|y| (0..3).map(move |x| texel_number([x, y, z])))
        .flat_map(|number| (0..components).map(move |c| number + 100 * c))
        .flat_map(encode)
        .collect()
}

/// A type of elements, the count of its components, the format of a texture that
/// takes them, and the bytes of the number of one component in that format.
type Element = (&'static str, u16, Format, fn(u16) -> Vec<u8>);

/// Each type of elements without a declared format, the count of its
/// components, and the format whose texels hold them.
const ELEMENTS: [Element; 10] = {
    const FLOAT: fn(u16) -> Vec<u8> = |value| f32::from(value).to_le_bytes().to_vec();
    const HALF: fn(u16) -> Vec<u8> = |value| half(f32::from(value)).to_le_bytes().to_vec();
    const WORD: fn(u16) -> Vec<u8> = |value| u32::from(value).to_le_bytes().to_vec();
    [
        ("float", 1, Format::R32Float, FLOAT),
        ("float2", 2, Format::Rg32Float, FLOAT),
        ("float4", 4, Format::Rgba32Float, FLOAT),
        ("half4", 4, Format::Rgba16Float, HALF),
        ("float4", 4, Format::Rgba16Float, HALF),
        ("uint", 1, Format::R32Uint, WORD),
        ("uint2", 2, Format::Rg32Uint, WORD),
        ("uint4", 4, Format::Rgba32Uint, WORD),
        ("int", 1, Format::R32Sint, WORD),
        ("int4", 4, Format::Rgba32Sint, WORD),
    ]
};

#[test]
fn every_type_of_elements_without_a_declared_format_writes_a_texture_of_each_shape() {
    let (options, messages) = options(false);
    let device = open(&options);
    for (row, (element, components, format, encode)) in ELEMENTS.into_iter().enumerate() {
        let texel = numbered_slice(0, components, encode).len() / 6;
        let texel = u32::try_from(texel).expect("the size fits");
        for (shape, at, desc) in [
            ("2D", "thread.xy", TextureDesc::new([3, 2], format, WRITTEN)),
            (
                "2DArray",
                "thread",
                TextureDesc::new_2d_array([3, 2], 2, format, WRITTEN),
            ),
            (
                "3D",
                "thread",
                TextureDesc::new_3d([3, 2, 2], format, WRITTEN),
            ),
        ] {
            let values = ["number", "number + 100", "number + 200", "number + 300"]
                [..usize::from(components)]
                .join(", ");
            let source = format!(
                r#"
RWTexture{shape}<{element}> image;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{{
    uint number = thread.x + 8 * thread.y + 64 * thread.z;
    image[{at}] = {element}({values});
}}
"#
            );
            let depth = if shape == "2D" { 1 } else { 2 };
            let kernel = pipeline(&device, &format!("elements_{shape}_{row}"), &source);
            let image = create(&device, &desc);
            run(&device, &kernel, [3, 2, depth], |root| {
                set_texture(root, "image", &image)
            });
            let slices: Vec<u8> = (0..depth)
                .flat_map(|z| {
                    let z = u16::try_from(z).expect("the slice fits");
                    numbered_slice(z, components, encode)
                })
                .collect();
            let written: Vec<u8> = if shape == "2DArray" {
                (0..depth)
                    .flat_map(|layer| read_level(&device, &image, (0, layer), texel))
                    .collect()
            } else {
                read_level(&device, &image, (0, 0), texel)
            };
            assert_eq!(written, slices, "RWTexture{shape}<{element}> {format:?}");
        }
    }
    assert_eq!(messages.errors(), []);
}

/// Runs a kernel that the declarations `declarations` and the parameter `uniform`
/// of the entry point start, and whose `body` writes a texture that `set` binds
/// without a declared format, and checks what it wrote.
fn check_place(
    device: &Device,
    name: &str,
    [declarations, uniform, body]: [&str; 3],
    set: fn(&mut ShaderObject<'_>, &Texture) -> slang_rhi::Result<()>,
) {
    let source = format!(
        r#"
{declarations}

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID{uniform})
{{
    uint number = thread.x + 8 * thread.y;
    float4 value = float4(number, number + 100, number + 200, number + 300);
    {body}
}}
"#
    );
    let kernel = pipeline(device, name, &source);
    let image = create(
        device,
        &TextureDesc::new([3, 2], Format::Rgba32Float, WRITTEN),
    );
    run(device, &kernel, [3, 2, 1], |root| set(root, &image));
    assert_eq!(
        read_level(device, &image, (0, 0), 16),
        numbered_slice(0, 4, |value| f32::from(value).to_le_bytes().to_vec()),
        "{name}"
    );
}

#[test]
fn a_texture_without_a_declared_format_binds_at_each_place_of_a_parameter() {
    const WRITE: &str = "image[thread.xy] = value;";
    let (options, messages) = options(false);
    let device = open(&options);
    let check = |name: &str, parts, set| check_place(&device, name, parts, set);
    check(
        "entry_point_parameter",
        ["", ", uniform RWTexture2D<float4> image", WRITE],
        |root, image| set_texture(&mut root.entry_point(0)?, "image", image),
    );
    check(
        "structure_field",
        [
            "struct Targets { float scale; RWTexture2D<float4> image; };\nuniform Targets targets;",
            "",
            "targets.image[thread.xy] = value;",
        ],
        |root, image| set_texture(root, "targets.image", image),
    );
    check(
        "parameter_block_field",
        [
            "struct Targets { float scale; RWTexture2D<float4> image; };\nParameterBlock<Targets> block;",
            "",
            "block.image[thread.xy] = value;",
        ],
        |root, image| set_texture(&mut root.object(root.offset_of("block")?)?, "image", image),
    );
    check(
        "array_element",
        [
            "RWTexture2D<float4> images[2];",
            "",
            "images[0][thread.xy] = value; images[1][thread.xy] = value;",
        ],
        |root, image| {
            let images = root.offset_of("images")?;
            root.set_texture(images, image)?;
            root.set_texture(images.with_binding_array_index(1), image)
        },
    );
    check(
        "type_alias",
        [
            "typealias Image = RWTexture2D<float4>;\nImage image;",
            "",
            WRITE,
        ],
        |root, image| set_texture(root, "image", image),
    );
    check(
        "generic_function",
        [
            "void store<T : ITexelElement>(RWTexture2D<T> target, uint2 at, T value) { target[at] = value; }\nRWTexture2D<float4> image;",
            "",
            "store<float4>(image, thread.xy, value);",
        ],
        |root, image| set_texture(root, "image", image),
    );
    check(
        "generic_structure",
        [
            "struct Holder<T : ITexelElement> { RWTexture2D<T> image; };\nuniform Holder<float4> holder;",
            "",
            "holder.image[thread.xy] = value;",
        ],
        |root, image| set_texture(root, "holder.image", image),
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_field_of_a_generic_structure_has_no_format_and_takes_each_format_of_its_elements() {
    let (options, messages) = options(false);
    let device = open(&options);
    let source = |declarations: &str, image: &str| {
        format!(
            r#"
{declarations}

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{{
    uint number = thread.x + 8 * thread.y;
    {image}[thread.xy] = uint4(number, number + 100, number + 200, number + 300);
}}
"#
        )
    };
    let holder = source(
        "struct Holder<T : ITexelElement> { RWTexture2D<T> image; };\nuniform Holder<uint4> holder;",
        "holder.image",
    );
    #[cfg(not(windows))]
    {
        const UNKNOWN: u32 = 0;
        const RGBA32UI: u32 = 30;
        let plain = source("RWTexture2D<uint4> image;", "image");
        assert_eq!(image_formats(&device, "generic_code", &holder), [UNKNOWN]);
        assert_eq!(image_formats(&device, "plain_code", &plain), [RGBA32UI]);
    }

    let generic = pipeline(&device, "generic_uint", &holder);
    for (format, components) in [(Format::Rgba32Uint, 4), (Format::R32Uint, 1)] {
        let image = create(&device, &TextureDesc::new([3, 2], format, WRITTEN));
        run(&device, &generic, [3, 2, 1], |root| {
            set_texture(root, "holder.image", &image)
        });
        let word = |value| u32::from(value).to_le_bytes().to_vec();
        assert_eq!(
            read_level(&device, &image, (0, 0), 4 * u32::from(components)),
            numbered_slice(0, components, word),
            "{format:?}"
        );
    }
    assert_eq!(messages.errors(), []);
}

/// A kernel that writes the four numbers of the first texel of a `Texture2D` of
/// `element` elements, whose declaration `attribute` starts, as floating-point
/// numbers.
fn load_kernel(attribute: &str, element: &str) -> String {
    format!(
        r#"
{attribute} Texture2D<{element}> source;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{{
    float4 texel = float4(source.Load(int3(0, 0, 0)));
    for (uint i = 0; i < 4; i++)
        values[i] = texel[i];
}}
"#
    )
}

#[cfg(not(windows))]
#[test]
fn slang_writes_an_image_format_for_a_texture_that_a_shader_only_reads() {
    const SAMPLED: u32 = 1;
    let (options, _messages) = options(false);
    let device = open(&options);
    for (row, (attribute, element, format)) in [
        ("", "float4", 0),
        ("", "half4", 2),
        ("", "unorm float4", 4),
        ("", "uint4", 30),
        ("", "uint", 33),
        ("", "int", 24),
        ("[format(\"rgba8ui\")]", "uint4", 32),
        ("[format(\"rgba8\")]", "half4", 4),
        ("[format(\"rgba32f\")]", "unorm float4", 1),
        ("[format(\"unknown\")]", "uint4", 0),
        ("[format(\"unknown\")]", "half4", 0),
        ("[format(\"unknown\")]", "unorm float4", 4),
    ]
    .into_iter()
    .enumerate()
    {
        let source = load_kernel(attribute, element);
        assert_eq!(
            image_formats_of(&device, &format!("read_{row}"), &source, SAMPLED),
            [format],
            "{attribute} {element}"
        );
    }
}

#[test]
fn a_texture_of_integers_that_a_shader_reads_has_the_format_of_its_parameter() {
    let (options, messages) = options(false);
    let device = open(&options);
    let words = |values: [u32; 4]| values.into_iter().flat_map(u32::to_le_bytes).collect();
    let wide: Vec<u8> = words([1, 70_000, 3, 16_000_000]);
    let bind = |row: usize,
                attribute: &str,
                element: &str,
                (format, data): (Format, &[u8]),
                dispatches: bool| {
        let kernel = pipeline(
            &device,
            &format!("load_{row}"),
            &load_kernel(attribute, element),
        );
        let texture = device
            .create_texture(&TextureDesc::new([1, 1], format, READ), Some(data))
            .expect("slang-rhi creates the texture");
        let values = float_buffer(&device, &[-1.0; 4]);
        let mut refused = None;
        let queue = device.queue().expect("the device has a queue");
        let mut encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        let bound = encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                set_buffer(root, "values", &values)?;
                set_texture(root, "source", &texture)
                    .inspect_err(|error| refused = Some(error.to_string()))
            })?;
            if dispatches {
                pass.dispatch([1, 1, 1])?;
            }
            slang_rhi::Result::Ok(())
        });
        if let Some(refused) = refused {
            assert_invalid(bound, Operation::SetTexture);
            return Err(refused);
        }
        bound.expect("the pass records");
        queue
            .submit([encoder.finish().expect("the encoder finishes")])
            .expect("the queue receives the work");
        Ok(read(&device, &values))
    };
    let load = |row, attribute, element, texture| bind(row, attribute, element, texture, true);
    let bytes: (Format, &[u8]) = (Format::Rgba8Uint, &[1, 200, 3, 255]);
    let expected = vec![1.0, 200.0, 3.0, 255.0];
    let one = |value: f32| vec![value; 4];
    let large = 16_000_001_u32.to_le_bytes();
    let negative = (-70_000_i32).to_le_bytes();
    for (row, (attribute, element, texture, expected)) in [
        (
            "",
            "uint4",
            (Format::Rgba32Uint, wide.as_slice()),
            vec![1.0, 70_000.0, 3.0, 16_000_000.0],
        ),
        (
            "",
            "uint",
            (Format::R32Uint, large.as_slice()),
            one(16_000_001.0),
        ),
        (
            "",
            "int",
            (Format::R32Sint, negative.as_slice()),
            one(-70_000.0),
        ),
        ("[format(\"rgba8ui\")]", "uint4", bytes, expected.clone()),
        ("[format(\"unknown\")]", "uint4", bytes, expected),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            load(row, attribute, element, texture),
            Ok(expected),
            "{attribute} {element}"
        );
    }
    let refused = load(10, "", "uint4", bytes).expect_err("another format");
    assert!(refused.contains("the parameter `source`"), "{refused}");
    assert!(refused.contains("[format(\"rgba8ui\")]"), "{refused}");
    let normalized: (Format, &[u8]) = (Format::Rgba8Unorm, &[0, 255, 0, 255]);
    bind(11, "", "half4", normalized, false).expect("it is not refused");
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_draws_after_a_bind_that_replaced_a_texture_and_after_one_that_failed() {
    const SHADER: &str = r#"
Texture2D<float> source;
RWTexture2D<float> image;

[shader("vertex")]
float4 vertex_main(uint vertex : SV_VertexID) : SV_Position
{
    return float4(vertex == 1 ? 3.0 : -1.0, vertex == 2 ? 3.0 : -1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragment_main(float4 position : SV_Position) : SV_Target
{
    image[uint2(position.xy)] = SOURCE;
    return float4(0.0, 0.0, 0.0, 1.0);
}
"#;
    let (options, messages) = options(false);
    let device = open(&options);
    let kernel = |name, source: &str| {
        let shader = SHADER.replace("SOURCE", source);
        let shader = if source == "2.0" {
            shader.replace("Texture2D<float> source;\nRW", "RW")
        } else {
            shader
        };
        let linked = link_render(device.slang_session(), name, &shader);
        let program = device
            .create_shader_program(&linked)
            .expect("slang-rhi creates the shader program");
        device
            .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
            .expect("slang-rhi creates the pipeline")
    };
    let copy = kernel("copy_draw", "source.Load(int3(int2(position.xy), 0))");
    let write = kernel("write_draw", "2.0");
    let texture = |value: f32| {
        filled(
            &device,
            &TextureDesc::new([2, 2], Format::R32Float, WRITTEN),
            &[vec![value; 4]],
        )
    };
    let (first, second, third) = (texture(5.0), texture(6.0), texture(0.0));
    let target = create(
        &device,
        &TextureDesc::new([2, 2], Format::Rgba8Unorm, TextureUsage::RENDER_TARGET),
    );
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        encoder
            .render_pass(
                &RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4])),
                |pass| {
                    pass.bind_pipeline(&copy, |root| {
                        set_texture(root, "source", &first)?;
                        set_texture(root, "source", &second)?;
                        set_texture(root, "image", &third)
                    })?;
                    pass.draw(3, 1)?;
                    let failed = pass.bind_pipeline(&copy, |root| {
                        set_texture(root, "source", &first)?;
                        set_texture(root, "missing", &first)
                    });
                    assert_invalid(failed, Operation::FindOffset);
                    pass.bind_pipeline(&write, |root| set_texture(root, "image", &first))?;
                    pass.draw(3, 1)
                },
            )
            .expect("the pass records");
    });
    for (texture, value) in [(&first, 2.0), (&second, 6.0), (&third, 6.0)] {
        assert_eq!(read_floats(&device, texture, (0, 0)), [value; 4]);
    }
    assert_eq!(messages.errors(), []);
}

/// The formats that a shader writes, with a type of elements of their kind.
const STORED: [(&str, Format); 17] = [
    ("float4", Format::Rgba8Unorm),
    ("float4", Format::Bgra8Unorm),
    ("float4", Format::R8Unorm),
    ("uint4", Format::R8Uint),
    ("float4", Format::Rg8Unorm),
    ("uint4", Format::Rgba8Uint),
    ("uint4", Format::R16Uint),
    ("float4", Format::R16Float),
    ("float4", Format::Rg16Float),
    ("float4", Format::Rgba16Float),
    ("uint4", Format::R32Uint),
    ("float4", Format::R32Float),
    ("uint4", Format::Rg32Uint),
    ("float4", Format::Rg32Float),
    ("uint4", Format::Rgba32Uint),
    ("int4", Format::R32Sint),
    ("float4", Format::R11G11B10Float),
];

#[test]
fn an_error_of_the_format_names_the_parameter_and_a_declaration_that_works() {
    let (options, messages) = options(false);
    let device = open(&options);
    let bind = |name: &str, element: &str, attribute: &str, image: &Texture| {
        let source = format!(
            r#"
struct Targets {{ [format("{attribute}")] RWTexture2D<{element}> image; }};
uniform Targets targets;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{{
    targets.image[thread.xy] = {element}(1);
}}
"#
        );
        let kernel = pipeline(&device, name, &source);
        let mut result = None;
        let queue = device.queue().expect("the device has a queue");
        let mut encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        let bound = encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                result = Some(set_texture(root, "targets.image", image));
                slang_rhi::Result::Ok(())
            })
        });
        let result = result.expect("the bind calls the closure");
        assert_eq!(bound.is_ok(), result.is_ok(), "{bound:?}");
        result
    };
    let mut accepted = 0;
    for (element, format) in STORED {
        let support = device
            .format_support(format)
            .expect("slang-rhi reports the support");
        if !support.contains(FormatSupport::UNORDERED_ACCESS) {
            let _ignored = writeln!(
                std::io::stderr(),
                "slang-rhi skips the format {format:?}, which a shader cannot write on {}",
                device.info().adapter_name()
            );
            continue;
        }
        let image = create(&device, &TextureDesc::new([2, 2], format, WRITTEN));
        let wrong = match element {
            "float4" => "rgba16_snorm",
            "uint4" => "rg16ui",
            _ => "rg16i",
        };
        let error =
            bind(&format!("wrong_{format:?}"), element, wrong, &image).expect_err("another format");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), Operation::SetTexture, "{error}");
        let text = error.to_string();
        assert!(text.contains("the parameter `image`"), "{text}");
        let attribute = text
            .split_once("[format(\"")
            .and_then(|(_, rest)| rest.split_once("\")]"))
            .map_or_else(
                || panic!("no attribute in {text}"),
                |(attribute, _)| attribute,
            );
        bind(&format!("right_{format:?}"), element, attribute, &image)
            .unwrap_or_else(|error| panic!("{format:?} {attribute}: {error}"));
        accepted += 1;
    }
    assert!(accepted >= 12, "only {accepted} formats");
    assert_eq!(messages.errors(), []);
}

/// Runs a kernel of the body `body` with the global parameters `globals` and the
/// entry point parameters `parameters`, whose texture `set` sets, and returns the
/// numbers that it writes into `values`, or the error of `set`.
fn run_set(
    device: &Device,
    name: &str,
    [globals, parameters, body]: [&str; 3],
    set: impl Fn(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
) -> slang_rhi::Result<Vec<f32>> {
    let source = format!(
        r#"
{globals}
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID{parameters})
{{
    {body}
}}
"#
    );
    let kernel = pipeline(device, name, &source);
    let values = float_buffer(device, &[-1.0; 4]);
    let mut result = Ok(());
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let bound = encoder.compute_pass(|pass| {
        pass.bind_pipeline(&kernel, |root| {
            set_buffer(root, "values", &values)?;
            result = set(root);
            slang_rhi::Result::Ok(())
        })?;
        pass.dispatch([1, 1, 1])
    });
    result?;
    bound.expect("the pass records");
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    Ok(read(device, &values))
}

#[test]
fn a_texture_of_integers_without_an_attribute_is_checked_at_each_place_of_a_parameter() {
    type Set = fn(&mut ShaderObject<'_>, &Texture) -> slang_rhi::Result<()>;
    let (options, messages) = options(false);
    let device = open(&options);
    let rows: [(&str, [&str; 2], &str, Set, bool); 5] = [
        (
            "global",
            ["Texture2D<uint4> image;", ""],
            "image",
            |root, image| set_texture(root, "image", image),
            false,
        ),
        (
            "entry_point_parameter",
            ["", ", uniform Texture2D<uint4> image"],
            "image",
            |root, image| set_texture(&mut root.entry_point(0)?, "image", image),
            false,
        ),
        (
            "parameter_block_field",
            [
                "struct Images { Texture2D<uint4> image; };\nParameterBlock<Images> block;",
                "",
            ],
            "block.image",
            |root, image| set_texture(&mut root.object(root.offset_of("block")?)?, "image", image),
            false,
        ),
        (
            "array_element",
            ["Texture2D<uint4> images[2];", ""],
            "images[1]",
            |root, image| {
                let images = root.offset_of("images")?;
                root.set_texture(images, image)?;
                root.set_texture(images.with_binding_array_index(1), image)
            },
            false,
        ),
        (
            "generic_structure",
            [
                "struct Holder<T : ITexelElement> { Texture2D<T> image; };\nuniform Holder<uint4> holder;",
                "",
            ],
            "holder.image",
            |root, image| set_texture(root, "holder.image", image),
            true,
        ),
    ];
    let texel = [1_u8, 200, 3, 255];
    let words: Vec<u8> = texel
        .into_iter()
        .flat_map(|value| u32::from(value).to_le_bytes())
        .collect();
    let create = |format, data: &[u8]| {
        device
            .create_texture(&TextureDesc::new([1, 1], format, READ), Some(data))
            .expect("slang-rhi creates the texture")
    };
    let wide = create(Format::Rgba32Uint, &words);
    let narrow = create(Format::Rgba8Uint, &texel);
    let expected = texel.map(f32::from);
    for (name, [globals, parameters], image, set, takes_each_format) in rows {
        let body = format!(
            "uint4 texel = {image}.Load(int3(0, 0, 0)); for (uint i = 0; i < 4; i++) values[i] = float(texel[i]);"
        );
        let read = |kernel: &str, texture: &Texture| {
            run_set(&device, kernel, [globals, parameters, &body], |root| {
                set(root, texture)
            })
        };
        let accepted =
            read(&format!("{name}_wide"), &wide).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(accepted, expected, "{name}");
        let result = read(&format!("{name}_narrow"), &narrow);
        if takes_each_format {
            let accepted = result.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(accepted, expected, "{name}");
        } else {
            let refused = result.expect_err("another format");
            assert_eq!(refused.kind(), ErrorKind::InvalidArgument, "{refused}");
            let text = refused.to_string();
            assert!(
                text.contains("has another format than the texture"),
                "{name}: {text}"
            );
            assert!(text.contains("[format(\"rgba8ui\")]"), "{name}: {text}");
        }
    }
    assert_eq!(messages.errors(), []);
}

/// Sets the texture that is itself the element of the block `block`.
fn set_element(root: &mut ShaderObject<'_>, texture: &Texture) -> slang_rhi::Result<()> {
    let block = root.offset_of("block")?;
    root.object(block)?.set_texture(block, texture)
}

const BLOCKS: [&str; 2] = ["ParameterBlock", "ConstantBuffer"];

#[test]
fn a_block_whose_element_is_a_texture_reads_the_texels_of_that_texture() {
    let (options, messages) = options(false);
    let device = open(&options);
    let texels = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    let texture = device
        .create_texture(
            &TextureDesc::new([2, 1], Format::Rgba32Float, READ),
            Some(&bytes(&texels)),
        )
        .expect("slang-rhi creates the texture");
    for block in BLOCKS {
        let element = format!("{block}<Texture2D<float4>> block;");
        let body = "float4 texel = block.Load(int3(1, 0, 0)); for (uint i = 0; i < 4; i++) values[i] = texel[i];";
        let read = run_set(&device, block, [&element, "", body], |root| {
            set_element(root, &texture)
        });
        assert_eq!(read.expect("the texture suits"), texels[4..], "{block}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_block_whose_element_is_a_texture_of_an_untold_format_is_refused_and_a_field_works() {
    let (options, messages) = options(false);
    let device = open(&options);
    let written = "block[uint2(0, 0)] = float4(0.0, 1.0, 0.0, 1.0); values[0] = 1.0;";
    let loaded = "values[0] = float(block.Load(int3(0, 0, 0)).y);";
    let rows: [(&str, &str, Format, [u8; 4], &str); 2] = [
        (
            "RWTexture2D<float4>",
            written,
            Format::Rgba8Unorm,
            [0, 255, 0, 255],
            "[format(\"rgba8\")]",
        ),
        (
            "Texture2D<uint4>",
            loaded,
            Format::Rgba8Uint,
            [0, 1, 0, 0],
            "[format(\"rgba8ui\")]",
        ),
    ];
    for (row, (element, body, format, texel, attribute)) in rows.into_iter().enumerate() {
        for block in BLOCKS {
            let data = if element.starts_with("RW") {
                [0; 4]
            } else {
                texel
            };
            let texture = device
                .create_texture(&TextureDesc::new([1, 1], format, WRITTEN), Some(&data))
                .expect("slang-rhi creates the texture");
            let array = body.replace("block", "block[0]");
            let elements = [("element", "", body), ("array", "[2]", array.as_str())]
                .into_iter()
                .filter(|(kind, ..)| *kind == "element" || block == "ConstantBuffer");
            for (kind, count, body) in elements {
                let refused = run_set(
                    &device,
                    &format!("{kind}_{row}_{block}"),
                    [&format!("{block}<{element}{count}> block;"), "", body],
                    |root| set_element(root, &texture),
                )
                .expect_err("the reflection does not tell the format");
                assert_eq!(refused.kind(), ErrorKind::InvalidArgument, "{refused}");
                assert_eq!(refused.operation(), Operation::SetTexture, "{refused}");
                let text = refused.to_string();
                let advice = format!("a field of a structure and declare it with {attribute}");
                assert!(text.contains(&advice), "{text}");
            }

            let values = run_set(
                &device,
                &format!("field_{row}_{block}"),
                [
                    &format!(
                        "struct Images {{ {attribute} {element} image; }};\n{block}<Images> block;"
                    ),
                    "",
                    &body.replace("block", "block.image"),
                ],
                |root| {
                    let at = root.offset_of("block")?;
                    set_texture(&mut root.object(at)?, "image", &texture)
                },
            )
            .unwrap_or_else(|error| panic!("{block} {element}: {error}"));
            assert_eq!(values.first(), Some(&1.0), "{block} {element}");
            assert_eq!(
                read_level(&device, &texture, (0, 0), 4),
                texel,
                "{block} {element}"
            );
        }
    }
    assert_eq!(messages.errors(), []);
}

/// A kernel that samples a depth texture with a comparison sampler and a texture
/// of colours with another sampler.
const LIT: &str = r#"
Texture2D<float> shadows;
Texture2D<float> colours;
SamplerComparisonState comparison;
SamplerState state;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    float2 at = float2(0.5, 0.5);
    values[0] = shadows.SampleCmpLevelZero(comparison, at, 0.25);
    values[1] = shadows.SampleCmpLevelZero(comparison, at, 0.75);
    values[2] = colours.SampleLevel(state, at, 0.0);
}
"#;

#[test]
fn a_shadow_map_and_a_filtered_texture_go_together_and_a_sampler_without_a_match_is_refused() {
    let (options, messages) = options(false);
    let device = open(&options);
    let depth = TextureUsage::DEPTH_STENCIL | TextureUsage::SHADER_RESOURCE;
    let shadows = create(&device, &TextureDesc::new([4, 4], Format::D32Float, depth));
    let colours = filled(
        &device,
        &TextureDesc::new([2, 2], Format::R32Float, READ),
        &[vec![1.0, 2.0, 3.0, 6.0]],
    );
    let queue = device.queue().expect("the device has a queue");
    submit(&queue, |encoder| {
        encoder
            .render_pass(
                &RenderPassDesc::depth(&shadows, DepthLoadOp::Clear(0.5)),
                |_pass| slang_rhi::Result::Ok(()),
            )
            .expect("the pass records");
    });
    let linear = SamplerDesc::new()
        .with_min_filter(TextureFilteringMode::Linear)
        .with_mag_filter(TextureFilteringMode::Linear);
    let blends = sampler(&device, linear);
    let compares = sampler(
        &device,
        SamplerDesc::new().with_comparison(ComparisonFunc::Less),
    );
    let kernel = pipeline(&device, "lit", LIT);
    let values = float_buffer(&device, &[-1.0; 3]);
    let bind = |root: &mut ShaderObject<'_>, shadows: &Texture| {
        set_texture(root, "shadows", shadows)?;
        set_texture(root, "colours", &colours)?;
        set_buffer(root, "values", &values)?;
        root.set_sampler(root.offset_of("comparison")?, &compares)?;
        root.set_sampler(root.offset_of("state")?, &blends)
    };
    run(&device, &kernel, [1, 1, 1], |root| bind(root, &shadows));
    assert_eq!(read(&device, &values), [1.0, 0.0, 3.0]);

    let integers = create(&device, &TextureDesc::new([2, 2], Format::R32Uint, READ));
    let load = pipeline(
        &device,
        "load_integers",
        r#"
Texture2D<uint> integers;
SamplerState state;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    values[0] = float(integers.Load(int3(0, 0, 0)));
}
"#,
    );
    submit(&queue, |encoder| {
        let refused =
            encoder.compute_pass(|pass| pass.bind_pipeline(&kernel, |root| bind(root, &colours)));
        assert_invalid(refused, Operation::BindComputePipeline);
        let refused = encoder.compute_pass(|pass| {
            pass.bind_pipeline(&load, |root| {
                set_texture(root, "integers", &integers)?;
                set_buffer(root, "values", &values)?;
                root.set_sampler(root.offset_of("state")?, &blends)
            })
        });
        assert_invalid(refused, Operation::BindComputePipeline);
    });
    assert_eq!(messages.errors(), []);
}
