use slango::{
    Buffer, CompareFunction, DepthFormat, Device, ErrorKind, FilterMode, FormatSupport,
    RenderPipelineOptions, Sampler, SamplerOptions, Texture, TextureFormat, TextureOptions,
    TextureShape,
};

use super::texture::device;
use crate::common::{
    BACKEND, BLUE, FLAT, RED, Triangles, kernel, load, render_pipeline, sampler, texture,
};

pub(in crate::gpu) const HDR: TextureFormat = TextureFormat::Rgba16Float;

/// Returns the bits of the 16-bit floating-point number `value`, a whole number
/// below 2048, which such a number holds exactly.
pub(in crate::gpu) fn half(value: u16) -> u16 {
    let Some(exponent) = value.checked_ilog2() else {
        return 0;
    };
    let exponent = u16::try_from(exponent).expect("an exponent below 11");
    ((exponent + 15) << 10) | ((value << (10 - exponent)) & 0x3ff)
}

/// Returns the texel of [`HDR`] with `value`, `value + 1`, 0, and 1.
pub(in crate::gpu) fn hdr(value: u16) -> [u16; 4] {
    [half(value), half(value + 1), 0, half(1)]
}

/// Returns what a shader reads of `hdr(value)`.
fn read_as(value: u16) -> [f32; 4] {
    [f32::from(value), f32::from(value) + 1.0, 0.0, 1.0]
}

/// Returns whether `device` supports `uses` of `format`, and prints the line of
/// a skipped case otherwise.
pub(in crate::gpu) fn offers(device: &Device, format: TextureFormat, uses: FormatSupport) -> bool {
    let support = device.format_support(format).expect("the support");
    let offered = support.contains(uses);
    if !offered {
        println!(
            "skipped: the backend {BACKEND} on the adapter {} does not offer {uses:?} of {format:?}",
            device.adapter_name()
        );
    }
    offered
}

/// Runs the kernel `main` of `source` once with `textures` and `samplers`, each
/// with its path, and returns the `count` elements of its buffer `output`.
fn outputs(
    device: &Device,
    source: &str,
    count: usize,
    textures: &[(&'static str, &Texture)],
    samplers: &[(&'static str, &Sampler)],
) -> slango::Result<Vec<[f32; 4]>> {
    let kernel = kernel(device, source, "main");
    let output = Buffer::zeroed(device, count)?;
    let mut call = kernel.call();
    call.bind("output", &output);
    for (path, texture) in textures {
        call.texture(*path, texture);
    }
    for (path, sampler) in samplers {
        call.sampler(*path, sampler);
    }
    call.dispatch([1, 1, 1])?;
    output.read()
}

fn refusal(result: slango::Result<impl Sized>, kind: ErrorKind, texts: &[&str]) {
    let error = result.err().expect("the call is refused");
    assert_eq!(error.kind(), kind, "{error}");
    for text in texts {
        assert!(error.to_string().contains(text), "{text}: {error}");
    }
}

#[test]
fn a_new_texture_of_each_shape_is_zero_and_a_write_changes_one_level_of_one_layer()
-> slango::Result<()> {
    let device = device();
    for (options, shape, extent, layers) in [
        (
            TextureOptions::new_2d([4, 2], HDR),
            TextureShape::D2,
            [4, 2, 1],
            1,
        ),
        (
            TextureOptions::new_2d_array([4, 2], 3, HDR),
            TextureShape::D2Array,
            [4, 2, 1],
            3,
        ),
        (
            TextureOptions::new_3d([4, 2, 2], HDR),
            TextureShape::D3,
            [4, 2, 2],
            1,
        ),
        (
            TextureOptions::new_cube(4, HDR),
            TextureShape::Cube,
            [4, 4, 1],
            6,
        ),
        (
            TextureOptions::new_cube_array(4, 2, HDR),
            TextureShape::CubeArray,
            [4, 4, 1],
            12,
        ),
    ] {
        let texture = Texture::new(&device, &options.with_mip_levels(2))?;
        assert_eq!(texture.shape(), shape);
        assert_eq!(texture.extent(), extent);
        assert_eq!(texture.layers(), layers);
        assert_eq!(texture.mip_levels(), 2);
        let texels = |level: u32| -> usize {
            extent
                .iter()
                .map(|axis| usize::try_from((axis >> level).max(1)).expect("an extent"))
                .product()
        };
        let written: Vec<[u16; 4]> = (1..).map(hdr).take(texels(1)).collect();
        texture.write_level(1, layers - 1, &written)?;
        for level in 0..2 {
            for layer in 0..layers {
                let expected = if (level, layer) == (1, layers - 1) {
                    written.clone()
                } else {
                    vec![[0; 4]; texels(level)]
                };
                assert_eq!(
                    texture.read_level::<[u16; 4]>(level, layer)?,
                    expected,
                    "{shape:?} level {level} layer {layer}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn data_of_each_element_reads_back_and_leaves_the_other_levels_zero() -> slango::Result<()> {
    let device = device();
    let mips = |format| TextureOptions::new_2d_array([3, 2], 2, format).with_all_mip_levels();
    let bytes: Vec<u8> = (1..=12).collect();
    let small = Texture::from_data(&device, &mips(TextureFormat::R8Unorm), &bytes)?;
    assert_eq!(small.mip_levels(), 2);
    assert_eq!(small.read_level::<u8>(0, 0)?, bytes[..6]);
    assert_eq!(small.read_level::<u8>(0, 1)?, bytes[6..]);
    assert_eq!(small.read_level::<u8>(1, 1)?, [0]);
    if offers(&device, TextureFormat::Rg32Uint, FormatSupport::SAMPLED) {
        let pairs: Vec<[u32; 2]> = (0..12).map(|index| [index, u32::MAX - index]).collect();
        let wide = Texture::from_data(&device, &mips(TextureFormat::Rg32Uint), &pairs)?;
        assert_eq!(wide.read_level::<[u32; 2]>(0, 1)?, pairs[6..]);
    }
    if offers(&device, TextureFormat::Rgba32Float, FormatSupport::SAMPLED) {
        let wide: Vec<[f32; 4]> = (0..12_u8)
            .map(|index| [f32::from(index) * 1000.5, -1.0, 0.25, 1.0])
            .collect();
        let texture = Texture::from_data(&device, &mips(TextureFormat::Rgba32Float), &wide)?;
        assert_eq!(texture.read_level::<[f32; 4]>(0, 0)?, wide[..6]);
    }
    Ok(())
}

/// Writes `texel` to every texel of `texture`.
fn paint(texture: &Texture, texel: [u16; 4]) -> slango::Result<()> {
    for level in 0..texture.mip_levels() {
        let texels = texture.level(level)?.extent().map(widen);
        for layer in 0..texture.layers() {
            texture.write_level(level, layer, &vec![texel; texels.iter().product()])?;
        }
    }
    Ok(())
}

fn widen(axis: u32) -> usize {
    usize::try_from(axis).expect("an extent")
}

#[test]
fn every_texel_without_data_is_zero_where_another_texture_was() -> slango::Result<()> {
    let device = device();
    for options in [
        TextureOptions::new_2d([8, 4], HDR),
        TextureOptions::new_2d_array([8, 4], 3, HDR),
        TextureOptions::new_3d([8, 4, 4], HDR),
        TextureOptions::new_cube(4, HDR),
    ] {
        let options = options.with_all_mip_levels();
        for with_data in [false, true] {
            let before = Texture::new(&device, &options)?;
            paint(&before, hdr(7))?;
            assert_eq!(before.read_level::<[u16; 4]>(1, 0)?[0], hdr(7));
            let texels: usize = before.extent().map(widen).iter().product();
            let layers = widen(before.layers());
            drop(before);
            let given: Vec<[u16; 4]> = (1..).map(hdr).take(texels * layers).collect();
            let texture = if with_data {
                Texture::from_data(&device, &options, &given)?
            } else {
                Texture::new(&device, &options)?
            };
            assert!(texture.mip_levels() >= 3);
            for level in 0..texture.mip_levels() {
                for (layer, given) in (0..).zip(given.chunks_exact(texels)) {
                    let read = texture.read_level::<[u16; 4]>(level, layer)?;
                    if with_data && level == 0 {
                        assert_eq!(read, given, "{options:?} layer {layer}");
                    } else {
                        assert!(
                            read.iter().all(|texel| *texel == [0; 4]),
                            "{options:?} level {level} layer {layer}: {read:?}"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

const LEVELS: &str = r#"
Texture2D<float4> image;
SamplerState pick;
RWStructuredBuffer<float4> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    for (uint level = 0; level < 3; level++)
        output[level] = image.SampleLevel(pick, float2(0.5, 0.5), float(level));
    output[3] = image.SampleLevel(pick, float2(0.5, 0.5), 0.5);
}
"#;

/// Returns a texture of 4 by 4 texels whose level `n` holds `hdr(10 * n + 10)`.
pub(in crate::gpu) fn levelled(device: &Device) -> slango::Result<Texture> {
    let options = TextureOptions::new_2d([4, 4], HDR).with_all_mip_levels();
    let image = Texture::from_data(device, &options, &[hdr(10); 16])?;
    image.write_level(1, 0, &[hdr(20); 4])?;
    image.write_level(2, 0, &[hdr(30)])?;
    Ok(image)
}

#[test]
fn each_mip_level_is_sampled_and_the_level_options_of_the_sampler_apply() -> slango::Result<()> {
    let device = device();
    let image = levelled(&device)?;
    let nearest = SamplerOptions::default();
    let filtered = nearest.clone().with_mip_filter(FilterMode::Linear);
    for (options, expected) in [
        (filtered.clone(), [10.0, 20.0, 30.0, 15.0]),
        (
            nearest.clone().with_level_range(1.0, 1.0),
            [20.0, 20.0, 20.0, 20.0],
        ),
        (nearest.with_level_range(1.0, 2.0), [20.0, 20.0, 30.0, 20.0]),
        (
            filtered.clone().with_level_range(0.0, 1.0),
            [10.0, 20.0, 20.0, 15.0],
        ),
        (
            filtered.with_level_range(0.25, 1.5),
            [12.5, 20.0, 25.0, 15.0],
        ),
    ] {
        let pick = Sampler::new(&device, &options)?;
        let read = outputs(&device, LEVELS, 4, &[("image", &image)], &[("pick", &pick)])?;
        let first: Vec<f32> = read.iter().map(|value| value[0]).collect();
        for (actual, expected) in first.iter().zip(expected) {
            assert!((actual - expected).abs() < 0.05, "{options:?}: {first:?}");
        }
    }
    let one = image.level(1)?;
    assert_eq!(one.extent(), [2, 2, 1]);
    assert_eq!(one.mip_levels(), 1);
    assert_eq!(one.read_level::<[u16; 4]>(0, 0)?, [hdr(20); 4]);
    refusal(image.level(3), ErrorKind::InvalidArgument, &["no level 3"]);
    Ok(())
}

#[test]
fn a_three_dimensional_texture_is_read_at_each_texel_centre() -> slango::Result<()> {
    let device = device();
    let texels: Vec<[u16; 4]> = (0..12).map(hdr).collect();
    let volume = Texture::from_data(&device, &TextureOptions::new_3d([2, 2, 3], HDR), &texels)?;
    let source = r#"
        Texture3D<float4> volume;
        SamplerState pick;
        RWStructuredBuffer<float4> output;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void main()
        {
            for (uint i = 0; i < 12; i++)
            {
                uint3 at = uint3(i % 2, (i / 2) % 2, i / 4);
                output[i] = volume.SampleLevel(pick, (float3(at) + 0.5) / float3(2.0, 2.0, 3.0), 0.0);
            }
        }
    "#;
    let pick = sampler(&device, FilterMode::Nearest);
    let read = outputs(
        &device,
        source,
        12,
        &[("volume", &volume)],
        &[("pick", &pick)],
    )?;
    assert_eq!(read, (0..12).map(read_as).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn each_face_of_a_cube_and_of_an_array_of_cubes_is_read_by_its_direction() -> slango::Result<()> {
    let device = device();
    let faces: Vec<[u16; 4]> = (0..12).map(hdr).collect();
    let cube = Texture::from_data(&device, &TextureOptions::new_cube(1, HDR), &faces[..6])?;
    let cubes = Texture::from_data(&device, &TextureOptions::new_cube_array(1, 2, HDR), &faces)?;
    let source = r#"
        TextureCube<float4> cube;
        TextureCubeArray<float4> cubes;
        SamplerState pick;
        RWStructuredBuffer<float4> output;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void main()
        {
            for (uint face = 0; face < 6; face++)
            {
                float3 direction = float3(0.0);
                direction[face / 2] = face % 2 == 0 ? 1.0 : -1.0;
                output[face] = cube.SampleLevel(pick, direction, 0.0);
                output[6 + face] = cubes.SampleLevel(pick, float4(direction, 1.0), 0.0);
            }
        }
    "#;
    let pick = sampler(&device, FilterMode::Nearest);
    let read = outputs(
        &device,
        source,
        12,
        &[("cube", &cube), ("cubes", &cubes)],
        &[("pick", &pick)],
    )?;
    assert_eq!(read, (0..12).map(read_as).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn each_layer_of_an_array_and_each_kind_of_number_is_loaded() -> slango::Result<()> {
    let device = device();
    if !offers(&device, TextureFormat::R32Sint, FormatSupport::SAMPLED) {
        return Ok(());
    }
    let layers: Vec<[u16; 4]> = (0..3).map(hdr).collect();
    let images = Texture::from_data(
        &device,
        &TextureOptions::new_2d_array([1, 1], 3, HDR),
        &layers,
    )?;
    let whole = TextureOptions::new_2d([1, 1], TextureFormat::R32Sint);
    let signed = Texture::from_data(&device, &whole, &[-70_000_i32])?;
    let bytes = TextureOptions::new_2d([1, 1], TextureFormat::Rgba8Uint);
    let unsigned = Texture::from_data(&device, &bytes, &[[1_u8, 2, 3, 255]])?;
    let source = r#"
        Texture2DArray<float4> images;
        Texture2D<int> whole;
        [format("rgba8ui")] Texture2D<uint4> bytes;
        RWStructuredBuffer<float4> output;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void main()
        {
            for (int layer = 0; layer < 3; layer++)
                output[layer] = images.Load(int4(0, 0, layer, 0));
            output[3] = float4(float(whole.Load(int3(0, 0, 0))), 0.0, 0.0, 0.0);
            output[4] = float4(bytes.Load(int3(0, 0, 0)));
        }
    "#;
    let read = outputs(
        &device,
        source,
        5,
        &[
            ("images", &images),
            ("whole", &signed),
            ("bytes", &unsigned),
        ],
        &[],
    )?;
    assert_eq!(read[..3], [read_as(0), read_as(1), read_as(2)]);
    assert_eq!(read[3], [-70_000.0, 0.0, 0.0, 0.0]);
    assert_eq!(read[4], [1.0, 2.0, 3.0, 255.0]);
    Ok(())
}

#[test]
fn a_kernel_loads_each_texel_of_an_array_at_its_thread_index() -> slango::Result<()> {
    let device = device();
    let texels: Vec<[u16; 4]> = (0..12).map(hdr).collect();
    let options = TextureOptions::new_2d_array([2, 2], 3, HDR);
    let image = Texture::from_data(&device, &options, &texels)?;
    let source = r#"
        Texture2DArray<float4> image;
        RWStructuredBuffer<float4> output;

        [shader("compute")]
        [numthreads(2, 2, 3)]
        void main(uint3 id : SV_DispatchThreadID)
        {
            output[id.z * 4 + id.y * 2 + id.x] = image.Load(int4(int2(id.xy), id.z, 0));
        }
    "#;
    let read = outputs(&device, source, 12, &[("image", &image)], &[])?;
    let expected: Vec<[f32; 4]> = (0..12).map(read_as).collect();
    assert_eq!(read, expected);
    Ok(())
}

/// Returns the two texels along an axis of `from` texels between which the centre
/// of the texel `at` of `to` texels lies, each with its weight in a linear filter
/// that clamps to the edges.
fn neighbours(from: u16, to: u16, at: u16) -> [(usize, f32); 2] {
    let centre = (f32::from(at) + 0.5) / f32::from(to) * f32::from(from) - 0.5;
    let low = (0..from)
        .rev()
        .find(|texel| f32::from(*texel) <= centre)
        .unwrap_or(0);
    let weight = (centre - f32::from(low)).clamp(0.0, 1.0);
    let high = (low + 1).min(from - 1);
    [(low.into(), 1.0 - weight), (high.into(), weight)]
}

/// Returns the level after one of `size` texels. Each texel is the level before,
/// sampled with a linear filter at the centre of the texel.
fn next_level(texels: &[f32], size: [u16; 3]) -> (Vec<f32>, [u16; 3]) {
    let next = size.map(|axis| (axis / 2).max(1));
    let [width, height, _] = size.map(usize::from);
    let mut out = Vec::new();
    for z in 0..next[2] {
        for y in 0..next[1] {
            for x in 0..next[0] {
                let mut sum = 0.0;
                for (z, along_z) in neighbours(size[2], next[2], z) {
                    for (y, along_y) in neighbours(size[1], next[1], y) {
                        for (x, along_x) in neighbours(size[0], next[0], x) {
                            let texel = texels[(z * height + y) * width + x];
                            sum += along_x * along_y * along_z * texel;
                        }
                    }
                }
                out.push(sum);
            }
        }
    }
    (out, next)
}

#[test]
fn the_expected_levels_are_means_on_even_extents_and_weigh_the_nearest_texels_on_odd_ones() {
    let (mean, size) = next_level(&[0.0, 4.0, 8.0, 12.0], [2, 2, 1]);
    assert_eq!((mean, size), (vec![6.0], [1, 1, 1]));
    let rows = [[9.0; 5], [0.0, 100.0, 50.0, 200.0, 40.0], [9.0; 5]];
    let (odd, size) = next_level(rows.as_flattened(), [5, 3, 1]);
    assert_eq!((odd, size), (vec![75.0, 160.0], [2, 1, 1]));
}

fn assert_generated(texture: &Texture, data: &[f32], size: [u16; 3]) -> slango::Result<()> {
    texture.generate_mip_levels()?;
    let texels = size.map(usize::from).iter().product::<usize>();
    for (layer, first) in (0..texture.layers()).zip(data.chunks_exact(texels)) {
        let (mut expected, mut size) = (first.to_vec(), size);
        assert_eq!(texture.read_level::<f32>(0, layer)?, expected);
        for level in 1..texture.mip_levels() {
            (expected, size) = next_level(&expected, size);
            let read = texture.read_level::<f32>(level, layer)?;
            assert_eq!(read.len(), expected.len());
            for (actual, expected) in read.iter().zip(&expected) {
                assert!(
                    (actual - expected).abs() <= 0.01,
                    "level {level} layer {layer}: {actual} for {expected}"
                );
            }
        }
    }
    Ok(())
}

/// Returns as many texels as `layers` layers of `size` hold, without an order
/// that a filter could hide, and others for another `seed`.
fn uneven(size: [u16; 3], layers: u16, seed: u32) -> Vec<f32> {
    let count = size.map(u32::from).iter().product::<u32>() * u32::from(layers);
    (0..count)
        .map(|index| u8::try_from((index * 37 + seed) % 101).expect("below 101"))
        .map(f32::from)
        .collect()
}

#[test]
fn generated_levels_are_the_linear_filter_of_the_level_before() -> slango::Result<()> {
    let device = device();
    let format = TextureFormat::R32Float;
    let filtered = FormatSupport::LINEAR_FILTER;
    let drawn = filtered | FormatSupport::RENDER_TARGET;
    let computed = filtered | FormatSupport::STORAGE;
    let flat = |width, height| TextureOptions::new_2d([width, height], format);
    let layered = |width, height| TextureOptions::new_2d_array([width, height], 3, format);
    let volume = |extent| TextureOptions::new_3d(extent, format).with_storage();
    for (options, size, layers, uses) in [
        (flat(8, 4), [8, 4, 1], 1, drawn),
        (flat(5, 3), [5, 3, 1], 1, drawn),
        (layered(4, 4), [4, 4, 1], 3, drawn),
        (layered(3, 5), [3, 5, 1], 3, drawn),
        (volume([4, 4, 4]), [4, 4, 4], 1, computed),
        (volume([5, 3, 3]), [5, 3, 3], 1, computed),
        (volume([16, 16, 16]), [16, 16, 16], 1, computed),
    ] {
        if !offers(&device, format, uses) {
            continue;
        }
        for seed in [0, 50] {
            let data = uneven(size, layers, seed);
            let texture =
                Texture::from_data(&device, &options.clone().with_all_mip_levels(), &data)?;
            assert_generated(&texture, &data, size)?;
        }
    }
    Ok(())
}

#[test]
fn generated_levels_of_bytes_are_means_of_the_linear_values() -> slango::Result<()> {
    let device = device();
    let normalized = TextureOptions::new_2d([2, 2], TextureFormat::Rgba8Unorm).with_mip_levels(2);
    let pixels = [
        [0_u8, 40, 0, 255],
        [100, 40, 0, 255],
        [0, 40, 0, 255],
        [100, 40, 0, 255],
    ];
    let image = Texture::from_data(&device, &normalized, &pixels)?;
    image.generate_mip_levels()?;
    let [mean] = image.read_level::<[u8; 4]>(1, 0)?[..] else {
        panic!("one texel");
    };
    crate::common::assert_near(mean, [50, 40, 0, 255], 1, "the mean");
    let encoded = TextureOptions::new_2d([2, 2], TextureFormat::Rgba8UnormSrgb).with_mip_levels(2);
    let pixels = [[0_u8, 255, 0, 255], [255, 255, 0, 255]].repeat(2);
    let image = Texture::from_data(&device, &encoded, &pixels)?;
    image.generate_mip_levels()?;
    let [mean] = image.read_level::<[u8; 4]>(1, 0)?[..] else {
        panic!("one texel");
    };
    crate::common::assert_near(mean, [188, 255, 0, 255], 1, "the mean of the linear values");
    Ok(())
}

#[test]
fn levels_that_nothing_generates_are_unsupported() -> slango::Result<()> {
    let device = device();
    let cube = Texture::new(
        &device,
        &TextureOptions::new_cube(4, HDR).with_mip_levels(2),
    )?;
    refusal(
        cube.generate_mip_levels(),
        ErrorKind::Unsupported,
        &["`TextureCube`"],
    );
    let volume = TextureOptions::new_3d([4, 4, 4], HDR).with_mip_levels(2);
    refusal(
        Texture::new(&device, &volume)?.generate_mip_levels(),
        ErrorKind::Unsupported,
        &["`TextureOptions::with_storage`"],
    );
    if offers(&device, TextureFormat::R32Uint, FormatSupport::SAMPLED) {
        let whole = TextureOptions::new_2d([4, 4], TextureFormat::R32Uint).with_mip_levels(2);
        refusal(
            Texture::new(&device, &whole)?.generate_mip_levels(),
            ErrorKind::Unsupported,
            &["R32Uint"],
        );
        let one = TextureOptions::new_2d([4, 4], TextureFormat::R32Uint);
        Texture::new(&device, &one)?.generate_mip_levels()?;
    }
    Texture::new(&device, &TextureOptions::new_cube(4, HDR))?.generate_mip_levels()
}

#[test]
fn a_draw_fills_one_level_of_a_texture() -> slango::Result<()> {
    let device = device();
    let image = levelled(&device)?;
    let options =
        RenderPipelineOptions::default().with_colour_format(slango::ColourFormat::Rgba16Float);
    let pipeline = render_pipeline(&device, FLAT, &options);
    let triangle = Triangles::new(
        &device,
        &[([[-1.0, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]], RED)],
    );
    triangle.draw(&pipeline, &image.level(1)?, Some(BLUE))?;
    let red = [half(1), 0, 0, half(1)];
    assert_eq!(image.read_level::<[u16; 4]>(1, 0)?, [red; 4]);
    assert_eq!(image.read_level::<[u16; 4]>(0, 0)?, [hdr(10); 16]);
    assert_eq!(image.read_level::<[u16; 4]>(2, 0)?, [hdr(30)]);
    refusal(
        triangle.draw(&pipeline, &image, None),
        ErrorKind::InvalidArgument,
        &["3 mip levels", "`Texture::level`"],
    );
    Ok(())
}

/// Returns a depth texture of 2 by 2 pixels whose depths are 0.5.
fn half_depth(device: &Device) -> slango::Result<Texture> {
    let options = RenderPipelineOptions::default().with_depth_format(DepthFormat::Depth32Float);
    let pipeline = render_pipeline(device, FLAT, &options);
    let triangle = Triangles::new(device, &[([[0.0; 3]; 3], RED)]);
    let colour = texture(device, [2, 2], TextureFormat::Rgba8Unorm);
    let depth = texture(device, [2, 2], TextureFormat::Depth32Float);
    pipeline
        .draw()
        .vertex("input.position", &triangle.positions)
        .vertex("input.colour", &triangle.colours)
        .target(&colour)
        .depth(&depth)
        .clear_depth(0.5)
        .submit(0)?;
    Ok(depth)
}

pub(in crate::gpu) const SHADE: &str = r#"
Texture2D<float4> albedo;
Texture2D<float> shadow;
SamplerState smooth;
SamplerComparisonState nearer;
RWStructuredBuffer<float4> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    float2 centre = float2(0.5, 0.5);
    output[0] = albedo.SampleLevel(smooth, centre, 0.0);
    output[1] = float4(
        shadow.SampleCmpLevelZero(nearer, centre, 0.25),
        shadow.SampleCmpLevelZero(nearer, centre, 0.5),
        shadow.SampleCmpLevelZero(nearer, centre, 0.75),
        0.0);
}
"#;

#[test]
fn a_shadow_map_is_compared_beside_a_colour_texture_that_is_filtered() -> slango::Result<()> {
    let device = device();
    let depth = half_depth(&device)?;
    let albedo = Texture::from_data(
        &device,
        &TextureOptions::new_2d([2, 2], HDR),
        &[hdr(0), hdr(4), hdr(8), hdr(12)],
    )?;
    let smooth = sampler(&device, FilterMode::Linear);
    let compare = |function| {
        SamplerOptions::default()
            .with_filter(FilterMode::Nearest)
            .with_compare(function)
    };
    for (function, expected) in [
        (CompareFunction::Never, [0.0, 0.0, 0.0, 0.0]),
        (CompareFunction::Less, [1.0, 0.0, 0.0, 0.0]),
        (CompareFunction::Equal, [0.0, 1.0, 0.0, 0.0]),
        (CompareFunction::LessEqual, [1.0, 1.0, 0.0, 0.0]),
        (CompareFunction::Greater, [0.0, 0.0, 1.0, 0.0]),
        (CompareFunction::NotEqual, [1.0, 0.0, 1.0, 0.0]),
        (CompareFunction::GreaterEqual, [0.0, 1.0, 1.0, 0.0]),
        (CompareFunction::Always, [1.0, 1.0, 1.0, 0.0]),
    ] {
        let nearer = Sampler::new(&device, &compare(function))?;
        let shade = kernel(&device, SHADE, "main");
        let output = Buffer::<[f32; 4]>::zeroed(&device, 2)?;
        shade
            .call()
            .texture("albedo", &albedo)
            .texture("shadow", &depth)
            .sampler("smooth", &smooth)
            .sampler("nearer", &nearer)
            .bind("output", &output)
            .dispatch([1, 1, 1])?;
        assert_eq!(output.read()?, [read_as(6), expected], "{function:?}");
    }
    Ok(())
}

/// Returns a sampler that compares whether the reference is at most the depth.
fn nearer(device: &Device) -> slango::Result<Sampler> {
    let options = SamplerOptions::default().with_compare(CompareFunction::LessEqual);
    Sampler::new(device, &options)
}

/// Returns the kinds of block that take the values of a structure beside global
/// uniforms, and prints the reason of the one that it leaves out.
fn blocks_beside_uniforms() -> &'static [&'static str] {
    if cfg!(all(feature = "rhi", target_os = "windows")) {
        println!(
            "skipped: the run with a constant buffer, because slang-rhi fails to create the pipeline of a shader with a constant buffer and a global uniform on Direct3D 12"
        );
        return &["ParameterBlock"];
    }
    &["ParameterBlock", "ConstantBuffer"]
}

#[test]
fn a_comparison_goes_with_values_unused_parameters_and_other_sets() -> slango::Result<()> {
    let device = device();
    let source = r#"
        struct Light { float bias; float4 tint; };
        struct Material { float4 colour; Texture2D<float4> albedo; };
        struct Spare { float4 colour; };

        uniform float reference;
        uniform float ignored;
        BLOCK<Light> light;
        Texture2D<float4> unread;
        Texture2D<float> shadow;
        SamplerState unused_sampler;
        SamplerComparisonState nearer;
        RWStructuredBuffer<float4> output;
        ParameterBlock<Spare> spare;
        ParameterBlock<Material> material;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void main()
        {
            float lit = shadow.SampleCmpLevelZero(nearer, float2(0.5, 0.5), reference + light.bias);
            output[0] = lit * light.tint;
            output[1] = material.colour + material.albedo.Load(int3(1, 0, 0));
        }
    "#;
    let depth = half_depth(&device)?;
    let albedo = Texture::from_data(
        &device,
        &TextureOptions::new_2d([2, 1], HDR),
        &[hdr(0), hdr(4)],
    )?;
    let (nearer, smooth) = (nearer(&device)?, sampler(&device, FilterMode::Linear));
    let output = Buffer::<[f32; 4]>::zeroed(&device, 2)?;
    for block in blocks_beside_uniforms() {
        let shade = kernel(&device, &source.replace("BLOCK", block), "main");
        for (reference, lit) in [(0.125_f32, 1.0_f32), (0.375, 0.0)] {
            shade
                .call()
                .set("reference", reference)
                .set("ignored", 9.0_f32)
                .set("light.bias", 0.25_f32)
                .set("light.tint", [1.0_f32, 2.0, 3.0, 4.0])
                .set("spare.colour", [9.0_f32; 4])
                .set("material.colour", [10.0_f32, 20.0, 30.0, 40.0])
                .texture("material.albedo", &albedo)
                .texture("unread", &albedo)
                .texture("shadow", &depth)
                .sampler("unused_sampler", &smooth)
                .sampler("nearer", &nearer)
                .bind("output", &output)
                .dispatch([1, 1, 1])?;
            assert_eq!(
                output.read()?,
                [
                    [lit, 2.0 * lit, 3.0 * lit, 4.0 * lit],
                    [14.0, 25.0, 30.0, 41.0]
                ],
                "{block} {reference}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_render_pipeline_compares_a_shadow_map_beside_values_and_other_sets() -> slango::Result<()> {
    let device = device();
    let source = r#"
        struct VIn { float3 position : POSITION; float4 colour : COLOR; };
        struct VOut { float4 position : SV_Position; float4 colour : COLOR; };
        struct Scene { float2 offset; };
        struct Material { float4 tint; Texture2D<float4> albedo; SamplerState smooth; };

        uniform float reference;
        uniform float2 size;
        BLOCK<Scene> scene;
        Texture2D<float4> unread;
        Texture2D<float> shadow;
        SamplerComparisonState nearer;
        ParameterBlock<Material> material;

        [shader("vertex")]
        VOut vsMain(VIn input)
        {
            VOut output;
            output.position = float4(input.position.xy + scene.offset, input.position.z, 1.0);
            output.colour = input.colour;
            return output;
        }

        [shader("fragment")]
        float4 fsMain(VOut input) : SV_Target
        {
            let place = input.position.xy / size;
            let lit = shadow.SampleCmpLevelZero(nearer, place, reference);
            let albedo = material.albedo.SampleLevel(material.smooth, place, 0.0);
            return float4(input.colour.r * lit, albedo.g * material.tint.g, 0.0, 1.0);
        }
    "#;
    let options =
        RenderPipelineOptions::default().with_colour_format(slango::ColourFormat::Rgba16Float);
    let triangle = Triangles::new(
        &device,
        &[([[-2.0, -1.0, 0.0], [2.0, -1.0, 0.0], [-2.0, 3.0, 0.0]], RED)],
    );
    let depth = half_depth(&device)?;
    let albedo = Texture::from_data(&device, &TextureOptions::new_2d([1, 1], HDR), &[hdr(3)])?;
    let (nearer, smooth) = (nearer(&device)?, sampler(&device, FilterMode::Linear));
    let target = Texture::new(&device, &TextureOptions::new_2d([2, 2], HDR))?;
    for block in blocks_beside_uniforms() {
        let pipeline = render_pipeline(&device, &source.replace("BLOCK", block), &options);
        for (reference, lit) in [(0.25_f32, 1), (0.75, 0)] {
            pipeline
                .draw()
                .vertex("input.position", &triangle.positions)
                .vertex("input.colour", &triangle.colours)
                .set("reference", reference)
                .set("size", [2.0_f32, 2.0])
                .set("scene.offset", [1.0_f32, 0.0])
                .set("material.tint", [0.0_f32, 2.0, 0.0, 0.0])
                .texture("material.albedo", &albedo)
                .sampler("material.smooth", &smooth)
                .texture("unread", &albedo)
                .texture("shadow", &depth)
                .sampler("nearer", &nearer)
                .target(&target)
                .clear(BLUE)
                .submit(3)?;
            assert_eq!(
                target.read_level::<[u16; 4]>(0, 0)?,
                [[half(lit), half(8), 0, half(1)]; 4],
                "{block} {reference}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_sampler_that_can_sample_no_texture_is_refused_and_one_without_a_texture_is_not()
-> slango::Result<()> {
    let device = device();
    let colour = Texture::new(&device, &TextureOptions::new_2d([2, 2], HDR))?;
    let nearest = sampler(&device, FilterMode::Nearest);
    let nearer = Sampler::new(
        &device,
        &SamplerOptions::default().with_compare(CompareFunction::Less),
    )?;
    let shade = kernel(&device, SHADE, "main");
    let output = Buffer::<[f32; 4]>::zeroed(&device, 2)?;
    let mut call = shade.call();
    call.texture("albedo", &colour)
        .texture("shadow", &colour)
        .sampler("smooth", &nearest)
        .sampler("nearer", &nearer)
        .bind("output", &output);
    refusal(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`nearer`", "compares depths"],
    );
    call.sampler("nearer", &nearest);
    refusal(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`nearer`", "`SamplerComparisonState`"],
    );
    let alone = r#"
        SamplerState smooth;
        SamplerComparisonState nearer;
        RWStructuredBuffer<float4> output;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void main() { output[0] = float4(1.0, 2.0, 3.0, 4.0); }
    "#;
    let linear = sampler(&device, FilterMode::Linear);
    let read = outputs(
        &device,
        alone,
        1,
        &[],
        &[("smooth", &linear), ("nearer", &nearer)],
    )?;
    assert_eq!(read, [[1.0, 2.0, 3.0, 4.0]]);
    Ok(())
}

#[test]
fn a_texture_of_another_shape_or_kind_than_its_parameter_is_refused() -> slango::Result<()> {
    let device = device();
    let pick = sampler(&device, FilterMode::Nearest);
    let output = Buffer::<[f32; 4]>::zeroed(&device, 4)?;
    let levels = kernel(&device, LEVELS, "main");
    let array = Texture::new(&device, &TextureOptions::new_2d_array([2, 2], 1, HDR))?;
    let mut call = levels.call();
    call.bind("output", &output)
        .sampler("pick", &pick)
        .texture("image", &array);
    refusal(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`image`", "`Texture2DArray`"],
    );
    if offers(&device, TextureFormat::R32Uint, FormatSupport::SAMPLED) {
        let whole = Texture::zeroed(&device, [2, 2], TextureFormat::R32Uint)?;
        let mut call = levels.call();
        call.bind("output", &output)
            .sampler("pick", &pick)
            .texture("image", &whole);
        refusal(
            call.dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument,
            &["`image`", "R32Uint", "`uint`"],
        );
    }
    Ok(())
}

#[test]
fn invalid_data_levels_layers_and_options_are_refused() -> slango::Result<()> {
    let device = device();
    let invalid = ErrorKind::InvalidArgument;
    let flat = TextureOptions::new_2d([2, 2], HDR);
    refusal(
        Texture::from_data(&device, &flat, &[1.0_f32; 4]),
        invalid,
        &["`[u16; 4]`", "`f32`"],
    );
    refusal(
        Texture::from_data(&device, &flat, &[[0_u16; 4]; 3]),
        invalid,
        &["need 4 texels, and 3 are given"],
    );
    let image = Texture::new(&device, &flat)?;
    refusal(
        image.write_level(0, 0, &[[0_u16; 4]; 5]),
        invalid,
        &["5 are given"],
    );
    refusal(
        image.write_level(1, 0, &[[0_u16; 4]]),
        invalid,
        &["no level 1"],
    );
    refusal(image.read_level::<[u16; 4]>(0, 1), invalid, &["no layer 1"]);
    refusal(image.read_level::<u16>(0, 0), invalid, &["`u16`"]);
    refusal(image.read(), invalid, &["`read_level`"]);
    let depth = texture(&device, [2, 2], TextureFormat::Depth32Float);
    refusal(
        depth.read_level::<f32>(0, 0),
        invalid,
        &["the depth format Depth32Float"],
    );
    refusal(
        Texture::new(
            &device,
            &TextureOptions::new_2d([2, 2], HDR).with_mip_levels(3),
        ),
        invalid,
        &["mip levels"],
    );
    refusal(
        Sampler::new(
            &device,
            &SamplerOptions::default().with_level_range(2.0, 1.0),
        ),
        invalid,
        &["2.0 to 1.0"],
    );
    let smooth = SamplerOptions::default()
        .with_filter(FilterMode::Linear)
        .with_mip_filter(FilterMode::Linear);
    let anisotropic = Sampler::new(&device, &smooth.with_max_anisotropy(4));
    #[cfg(feature = "wgpu")]
    anisotropic?;
    #[cfg(feature = "rhi")]
    refusal(anisotropic, ErrorKind::Unsupported, &["anisotropy"]);
    let distant = Sampler::new(
        &device,
        &SamplerOptions::default().with_level_range(1000.5, 2000.0),
    );
    #[cfg(feature = "wgpu")]
    distant?;
    #[cfg(feature = "rhi")]
    {
        let error = distant.expect_err("the sampler is refused");
        assert_eq!(error.kind(), invalid, "{error}");
        let source = std::error::Error::source(&error)
            .expect("slang-rhi refuses it")
            .to_string();
        assert!(source.contains("1000.5 must be at most 1000"), "{source}");
    }
    Ok(())
}

const WRITES: &str = r#"
RWTexture2D<float4> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    target[id.xy] = float4(float(id.x) * 100.0, float(id.y), 0.5, 1.0);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void nothing() {}
"#;

#[cfg(feature = "wgpu")]
#[test]
fn a_texture_that_a_shader_writes_is_unsupported_and_its_module_loads() -> slango::Result<()> {
    let device = device();
    let module = load(&device, WRITES);
    refusal(
        module.kernel("main"),
        ErrorKind::Unsupported,
        &["`target`", "`rhi`"],
    );
    module.kernel("nothing")?.call().dispatch([1, 1, 1])?;
    refusal(
        Texture::new(&device, &TextureOptions::new_2d([2, 2], HDR).with_storage()),
        ErrorKind::Unsupported,
        &["`rhi`"],
    );
    Ok(())
}

#[cfg(feature = "rhi")]
mod written {
    use slango::TextureElement;

    use super::{
        Device, ErrorKind, FormatSupport, HDR, Texture, TextureFormat, TextureOptions, WRITES,
        device, half, hdr, kernel, load, offers, outputs, refusal,
    };

    const HALF: u16 = 0x3800;

    #[test]
    fn a_kernel_writes_exact_high_dynamic_range_values() -> slango::Result<()> {
        let device = device();
        let write = kernel(&device, WRITES, "main");
        let size = [4, 2];
        if offers(&device, TextureFormat::Rgba32Float, FormatSupport::STORAGE) {
            let options = TextureOptions::new_2d(size, TextureFormat::Rgba32Float).with_storage();
            let image = Texture::new(&device, &options)?;
            write
                .call()
                .texture("target", &image)
                .dispatch(image.extent())?;
            let expected: Vec<[f32; 4]> = (0..2_u8)
                .flat_map(|y| (0..4_u8).map(move |x| (x, y)))
                .map(|(x, y)| [f32::from(x) * 100.0, f32::from(y), 0.5, 1.0])
                .collect();
            assert_eq!(image.read_level::<[f32; 4]>(0, 0)?, expected);
        }
        let image = Texture::new(&device, &TextureOptions::new_2d(size, HDR).with_storage())?;
        write
            .call()
            .texture("target", &image)
            .dispatch(image.extent())?;
        let expected: Vec<[u16; 4]> = (0..2_u16)
            .flat_map(|y| (0..4_u16).map(move |x| (x, y)))
            .map(|(x, y)| [half(x * 100), half(y), HALF, half(1)])
            .collect();
        assert_eq!(image.read_level::<[u16; 4]>(0, 0)?, expected);
        Ok(())
    }

    #[test]
    fn a_kernel_writes_integers_and_a_three_dimensional_texture() -> slango::Result<()> {
        let device = device();
        let source = r#"
            RWTexture3D<uint> volume;

            [shader("compute")]
            [numthreads(1, 1, 1)]
            void main(uint3 id : SV_DispatchThreadID)
            {
                volume[id] = 4000000000u + id.x + 2 * id.y + 4 * id.z;
            }
        "#;
        if !offers(&device, TextureFormat::R32Uint, FormatSupport::STORAGE) {
            return Ok(());
        }
        let options = TextureOptions::new_3d([2, 2, 2], TextureFormat::R32Uint).with_storage();
        let volume = Texture::new(&device, &options)?;
        kernel(&device, source, "main")
            .call()
            .texture("volume", &volume)
            .dispatch([2, 2, 2])?;
        let expected: Vec<u32> = (0..8).map(|index| 4_000_000_000 + index).collect();
        assert_eq!(volume.read_level::<u32>(0, 0)?, expected);
        Ok(())
    }

    const COPY: &str = r#"
        Texture2D<float4> source;
        RWTexture2D<float4> target;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void main(uint3 id : SV_DispatchThreadID)
        {
            target[id.xy] = source.Load(int3(int2(id.xy) * 2, 0)) + float4(1.0, 0.0, 0.0, 0.0);
        }
    "#;

    #[test]
    fn one_level_is_read_while_another_is_written_and_a_shared_level_is_refused()
    -> slango::Result<()> {
        let device = device();
        let options = TextureOptions::new_2d([4, 4], HDR)
            .with_all_mip_levels()
            .with_storage();
        let texels: Vec<[u16; 4]> = (0..16).map(hdr).collect();
        let image = Texture::from_data(&device, &options, &texels)?;
        let copy = kernel(&device, COPY, "main");
        for level in 1..3 {
            let (source, target) = (image.level(level - 1)?, image.level(level)?);
            copy.call()
                .texture("source", &source)
                .texture("target", &target)
                .dispatch(target.extent())?;
        }
        let moved = |value: u16| [half(value + 1), half(value + 1), 0, half(1)];
        assert_eq!(
            image.read_level::<[u16; 4]>(1, 0)?,
            [moved(0), moved(2), moved(8), moved(10)]
        );
        assert_eq!(
            image.read_level::<[u16; 4]>(2, 0)?,
            [[half(2), half(1), 0, half(1)]]
        );
        let target = image.level(1)?;
        refusal(
            copy.call()
                .texture("source", &image)
                .texture("target", &target)
                .dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument,
            &["the mip level 1", "`source`", "`target`"],
        );
        refusal(
            copy.call()
                .texture("source", &target)
                .texture("target", &image)
                .dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument,
            &["`target`", "3 mip levels"],
        );
        let read_only = Texture::new(&device, &TextureOptions::new_2d([4, 4], HDR))?;
        refusal(
            copy.call()
                .texture("source", &target)
                .texture("target", &read_only)
                .dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument,
            &["`target`", "`TextureOptions::with_storage`"],
        );
        Ok(())
    }

    #[test]
    fn a_texture_of_another_format_than_the_declared_one_is_refused() -> slango::Result<()> {
        let device = device();
        let declared = r#"
            [format("rgba8")]
            RWTexture2D<float4> target;

            [shader("compute")]
            [numthreads(1, 1, 1)]
            void main(uint3 id : SV_DispatchThreadID) { target[id.xy] = float4(1.0, 0.0, 0.0, 1.0); }
        "#;
        let fill = kernel(&device, declared, "main");
        let image = |format| {
            Texture::new(
                &device,
                &TextureOptions::new_2d([1, 1], format).with_storage(),
            )
        };
        let matching = image(TextureFormat::Rgba8Unorm)?;
        fill.call()
            .texture("target", &matching)
            .dispatch([1, 1, 1])?;
        assert_eq!(matching.read()?, [[255, 0, 0, 255]]);
        let other = image(HDR)?;
        refusal(
            fill.call().texture("target", &other).dispatch([1, 1, 1]),
            ErrorKind::InvalidArgument,
            &["`target`", "Rgba16Float", "[format(\"...\")]"],
        );
        Ok(())
    }

    /// Dispatches a kernel that adds `add` to each texel of a `RWTexture2D` of
    /// `element` without a declared format, over a texture of `format` that
    /// holds `data`, and returns what the texture holds afterwards.
    fn added<T: TextureElement>(
        device: &Device,
        [element, add]: [&str; 2],
        format: TextureFormat,
        data: &[T],
    ) -> slango::Result<Option<Vec<T>>> {
        if !offers(device, format, FormatSupport::STORAGE) {
            return Ok(None);
        }
        let source = r#"
            RWTexture2D<ELEMENT> image;

            [shader("compute")]
            [numthreads(1, 1, 1)]
            void main(uint3 id : SV_DispatchThreadID) { image[id.xy] = image[id.xy] + ADD; }
        "#
        .replace("ELEMENT", element)
        .replace("ADD", add);
        let options = TextureOptions::new_2d([2, 1], format).with_storage();
        let image = Texture::from_data(device, &options, data)?;
        kernel(device, &source, "main")
            .call()
            .texture("image", &image)
            .dispatch(image.extent())?;
        image.read_level::<T>(0, 0).map(Some)
    }

    #[test]
    fn a_parameter_without_a_declared_format_is_read_and_written() -> slango::Result<()> {
        let device = device();
        let float = added(
            &device,
            ["float", "0.5"],
            TextureFormat::R32Float,
            &[1.25_f32, -3.0],
        )?;
        assert!(float.is_none_or(|texels| texels == [1.75, -2.5]));
        let half_float = added(
            &device,
            ["float", "1.0"],
            TextureFormat::R16Float,
            &[half(1), half(6)],
        )?;
        assert!(half_float.is_none_or(|texels| texels == [half(2), half(7)]));
        let four = ["float4", "float4(1.0, 2.0, 3.0, 4.0)"];
        let floats = added(
            &device,
            four,
            TextureFormat::Rgba32Float,
            &[[0.5_f32, 0.25, 0.0, 1.0], [-1.0, 100.0, 7.0, 0.0]],
        )?;
        assert!(
            floats.is_none_or(|texels| {
                texels == [[1.5, 2.25, 3.0, 5.0], [0.0, 102.0, 10.0, 4.0]]
            })
        );
        let halves = added(&device, four, HDR, &[hdr(1), hdr(5)])?;
        assert!(halves.is_none_or(|texels| {
            texels
                == [
                    [half(2), half(4), half(3), half(5)],
                    [half(6), half(8), half(3), half(5)],
                ]
        }));
        let integer = added(
            &device,
            ["uint", "7"],
            TextureFormat::R32Uint,
            &[4_000_000_000_u32, 1],
        )?;
        assert!(integer.is_none_or(|texels| texels == [4_000_000_007, 8]));
        let integers = added(
            &device,
            ["uint4", "uint4(1, 2, 3, 4)"],
            TextureFormat::Rgba32Uint,
            &[[4_000_000_000_u32, 0, 1, 2], [9, 8, 7, 6]],
        )?;
        assert!(
            integers
                .is_none_or(|texels| { texels == [[4_000_000_001, 2, 4, 6], [10, 10, 10, 10]] })
        );
        Ok(())
    }

    #[test]
    fn a_format_that_slang_gives_the_elements_is_compared_with_the_texture() -> slango::Result<()> {
        let device = device();
        for (element, wrong) in [
            ("uint4", TextureFormat::Rgba8Uint),
            ("unorm float4", TextureFormat::Rgba32Float),
        ] {
            if !offers(&device, wrong, FormatSupport::STORAGE) {
                continue;
            }
            let source = r#"
                RWTexture2D<ELEMENT> image;

                [shader("compute")]
                [numthreads(1, 1, 1)]
                void main(uint3 id : SV_DispatchThreadID) { image[id.xy] = 1; }
            "#
            .replace("ELEMENT", element);
            let options = TextureOptions::new_2d([1, 1], wrong).with_storage();
            let image = Texture::new(&device, &options)?;
            refusal(
                kernel(&device, &source, "main")
                    .call()
                    .texture("image", &image)
                    .dispatch([1, 1, 1]),
                ErrorKind::InvalidArgument,
                &["`image`", &format!("{wrong:?}"), "[format(\"...\")]"],
            );
        }
        Ok(())
    }

    #[test]
    fn a_written_texture_is_sampled_by_the_next_dispatch() -> slango::Result<()> {
        let device = device();
        let options = TextureOptions::new_2d([2, 1], HDR).with_storage();
        let image = Texture::new(&device, &options)?;
        load(&device, WRITES)
            .kernel("main")?
            .call()
            .texture("target", &image)
            .dispatch([2, 1, 1])?;
        let source = r#"
            Texture2D<float4> image;
            RWStructuredBuffer<float4> output;

            [shader("compute")]
            [numthreads(1, 1, 1)]
            void main() { output[0] = image.Load(int3(1, 0, 0)); }
        "#;
        let read = outputs(&device, source, 1, &[("image", &image)], &[])?;
        assert_eq!(read, [[100.0, 0.0, 0.5, 1.0]]);
        Ok(())
    }
}
