//! The tests of the formats of integers and of the views of some layers of a
//! texture, which kernels read on CUDA.

use std::ops::Range;

use slang_rhi::{
    BufferDesc, BufferUsage, ComputePipeline, Device, Format, FormatSupport, SamplerDesc,
    ShaderObject, ShaderOffset, Texture, TextureAddressingMode, TextureDesc, TextureFilteringMode,
    TextureUsage, TextureView, TextureViewDesc,
};

use crate::common::{cuda_device, pipeline_entry, read_bytes, run, set_buffer, submit};

const USAGE: TextureUsage = TextureUsage::SHADER_RESOURCE
    .union(TextureUsage::COPY_SOURCE)
    .union(TextureUsage::COPY_DESTINATION);

/// How the bytes of a component give the value that a shader reads.
#[derive(Clone, Copy)]
enum Encoding {
    Integer,
    Float,
    HalfFloat,
    Unorm,
    Srgb,
}

/// A format with the declaration of the elements of its parameter.
#[derive(Clone, Copy)]
struct Texel {
    format: Format,
    attribute: &'static str,
    element: &'static str,
    components: usize,
    /// The number of bytes of a component.
    size: usize,
    encoding: Encoding,
}

const fn integers(
    format: Format,
    attribute: &'static str,
    element: &'static str,
    components: usize,
    size: usize,
) -> Texel {
    Texel {
        format,
        attribute,
        element,
        components,
        size,
        encoding: Encoding::Integer,
    }
}

const R32_UINT: Texel = integers(Format::R32Uint, "[format(\"r32ui\")]", "uint", 1, 4);

const R16_UINT: Texel = integers(Format::R16Uint, "[format(\"r16ui\")]", "uint", 1, 2);

const R32_SINT: Texel = integers(Format::R32Sint, "[format(\"r32i\")]", "int", 1, 4);

const INTEGERS: [Texel; 8] = [
    integers(Format::R8Uint, "[format(\"r8ui\")]", "uint", 1, 1),
    integers(Format::Rgba8Uint, "[format(\"rgba8ui\")]", "uint4", 4, 1),
    R16_UINT,
    R32_UINT,
    integers(Format::Rg32Uint, "[format(\"rg32ui\")]", "uint2", 2, 4),
    integers(Format::Rgba32Uint, "[format(\"rgba32ui\")]", "uint4", 4, 4),
    R32_SINT,
    integers(Format::Rgba32Sint, "[format(\"rgba32i\")]", "int4", 4, 4),
];

const RGBA32_FLOAT: Texel = Texel {
    format: Format::Rgba32Float,
    attribute: "",
    element: "float4",
    components: 4,
    size: 4,
    encoding: Encoding::Float,
};

const RGBA8_UNORM: Texel = Texel {
    format: Format::Rgba8Unorm,
    size: 1,
    encoding: Encoding::Unorm,
    ..RGBA32_FLOAT
};

const RGBA8_UNORM_SRGB: Texel = Texel {
    format: Format::Rgba8UnormSrgb,
    encoding: Encoding::Srgb,
    ..RGBA8_UNORM
};

const VIEWED: [Texel; 9] = [
    RGBA32_FLOAT,
    Texel {
        format: Format::Rgba16Float,
        size: 2,
        encoding: Encoding::HalfFloat,
        ..RGBA32_FLOAT
    },
    Texel {
        format: Format::R8Unorm,
        element: "float",
        components: 1,
        ..RGBA8_UNORM
    },
    Texel {
        format: Format::Rg8Unorm,
        element: "float2",
        components: 2,
        ..RGBA8_UNORM
    },
    RGBA8_UNORM,
    RGBA8_UNORM_SRGB,
    R16_UINT,
    R32_UINT,
    R32_SINT,
];

const FILTERED: [Texel; 3] = [RGBA32_FLOAT, RGBA8_UNORM, RGBA8_UNORM_SRGB];

/// The largest error of a blend of values from 0 to 1. It leaves room for the
/// filter weights of CUDA, which have 8 bits after the point.
const FILTER_TOLERANCE: f32 = 0.01;

impl Texel {
    /// Returns the bytes of the component `number` of a texture. In a format of
    /// integers or normalized numbers, the first two components hold the largest
    /// value and zero.
    fn component(&self, number: u32) -> Vec<u8> {
        let hash = number.wrapping_mul(0x9E37_79B1);
        let value = match (self.encoding, number) {
            (Encoding::Float, _) => {
                let whole = u16::try_from(number).expect("the texture is small");
                (f32::from(whole) + 0.25).to_bits()
            }
            (Encoding::HalfFloat, _) => 0x0400 + number * 7919 % 0x7800,
            (_, 0) => u32::MAX,
            (_, 1) => 0,
            _ => hash ^ (hash >> 16),
        };
        value.to_le_bytes()[..self.size].to_vec()
    }

    /// Returns `count` layers or slices of `texels` texels each, whose
    /// components count on from `first`.
    fn layers(&self, texels: usize, count: usize, first: u32) -> Vec<Vec<u8>> {
        let components: Vec<Vec<u8>> = (first..)
            .take(texels * count * self.components)
            .map(|number| self.component(number))
            .collect();
        components
            .chunks(texels * self.components)
            .map(<[Vec<u8>]>::concat)
            .collect()
    }

    /// Returns the bytes that hold the value closest to `value` in the component
    /// `component`, and the value that they hold.
    fn stored(&self, component: usize, value: f32) -> (Vec<u8>, f32) {
        if matches!(self.encoding, Encoding::Float) {
            return (value.to_le_bytes().to_vec(), value);
        }
        let decode = |code: u8| {
            let unorm = f32::from(code) / 255.0;
            if matches!(self.encoding, Encoding::Srgb) && component < 3 {
                linear(unorm)
            } else {
                unorm
            }
        };
        let code = (0..=u8::MAX)
            .min_by(|a, b| {
                let [a, b] = [a, b].map(|code| (decode(*code) - value).abs());
                a.total_cmp(&b)
            })
            .expect("there are codes");
        (vec![code], decode(code))
    }

    /// Asserts that a shader read the bits `actual` from the bytes `stored`.
    fn assert_read(&self, stored: &[u8], actual: &[u32], what: &str) {
        let name = format!("{:?} {what}", self.format);
        assert_eq!(stored.len(), actual.len() * self.size, "{name}");
        for (index, (stored, bits)) in stored.chunks(self.size).zip(actual).enumerate() {
            let mut wide = [0; 4];
            wide[..self.size].copy_from_slice(stored);
            let expected = u32::from_le_bytes(wide);
            let value = f32::from_bits(*bits);
            let (code, tolerance) = match self.encoding {
                Encoding::Integer | Encoding::Float => {
                    assert_eq!(*bits, expected, "{name}, the component {index}");
                    continue;
                }
                Encoding::HalfFloat => {
                    let expected = (expected + (112 << 10)) << 13;
                    assert_eq!(*bits, expected, "{name}, the component {index}");
                    continue;
                }
                Encoding::Srgb if index % self.components < 3 => (srgb(value) * 255.0, 0.5),
                Encoding::Unorm | Encoding::Srgb => (value * 255.0, 0.1),
            };
            assert!(
                (code - f32::from(stored[0])).abs() < tolerance,
                "{name}, the component {index}: {code} instead of {expected}"
            );
        }
    }
}

fn srgb(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

fn linear(srgb: f32) -> f32 {
    if srgb <= 0.040_45 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Flat,
    Array,
    Volume,
    Cube,
    CubeArray,
}

impl Shape {
    /// Returns the width, the height, and the number of layers or slices.
    fn size(self) -> [u32; 3] {
        match self {
            Self::Flat => [4, 2, 1],
            Self::Array | Self::Volume => [4, 2, 5],
            Self::Cube => [2, 2, 6],
            Self::CubeArray => [2, 2, 24],
        }
    }

    fn desc(self, format: Format) -> TextureDesc {
        let [width, height, layers] = self.size();
        match self {
            Self::Flat => TextureDesc::new([width, height], format, USAGE),
            Self::Array => TextureDesc::new_2d_array([width, height], layers, format, USAGE),
            Self::Volume => TextureDesc::new_3d([width, height, layers], format, USAGE),
            Self::Cube => TextureDesc::new_cube(width, format, USAGE),
            Self::CubeArray => TextureDesc::new_cube_array(width, layers / 6, format, USAGE),
        }
    }

    /// Returns the type of the parameter and the expression that reads the
    /// texel `thread.xy` of the layer or slice `thread.z`.
    fn access(self) -> (&'static str, &'static str) {
        match self {
            Self::Flat => ("Texture2D", "image.Load(int3(int2(thread.xy), 0))"),
            Self::Array => ("Texture2DArray", "image.Load(int4(int3(thread), 0))"),
            Self::Volume => ("Texture3D", "image.Load(int4(int3(thread), 0))"),
            Self::Cube => (
                "TextureCube",
                "image.SampleLevel(state, direction(thread), 0.0)",
            ),
            Self::CubeArray => (
                "TextureCubeArray",
                "image.SampleLevel(state, float4(direction(thread), thread.z / 6), 0.0)",
            ),
        }
    }

    /// Returns a texture of the shape and its layers, or the slices of a volume.
    fn filled(self, device: &Device, texel: &Texel) -> (Texture, Vec<Vec<u8>>) {
        let layers = texel.layers(self.texels(), length(self.size()[2]), 0);
        let volume = layers.concat();
        let data: Vec<&[u8]> = match self {
            Self::Volume => vec![&volume],
            _ => layers.iter().map(Vec::as_slice).collect(),
        };
        let texture = device
            .create_texture_with_data(&self.desc(texel.format), &data)
            .expect("slang-rhi creates the texture");
        (texture, layers)
    }

    /// Returns the number of texels of a layer or slice.
    fn texels(self) -> usize {
        let [width, height, _] = self.size();
        length(width * height)
    }
}

fn length(value: u32) -> usize {
    usize::try_from(value).expect("the texture is small")
}

fn view(texture: &Texture, layers: Range<u32>) -> TextureView {
    texture
        .view(&TextureViewDesc::new().with_layers(layers))
        .expect("slang-rhi creates the view")
}

/// Runs `pipeline` with the texture that `set_image` binds and a sampler that
/// `sampler` describes, and returns the `count` words that it writes.
fn run_reads(
    device: &Device,
    (pipeline, thread_groups): (&ComputePipeline, [u32; 3]),
    count: usize,
    sampler: &SamplerDesc,
    set_image: impl FnOnce(&mut ShaderObject<'_>, ShaderOffset) -> slang_rhi::Result<()>,
) -> Vec<u32> {
    let unwritten = 0xDEAD_BEEF_u32.to_le_bytes().repeat(count);
    let size = u64::try_from(unwritten.len()).expect("the size fits");
    let usage = BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE;
    let values = device
        .create_buffer(
            &BufferDesc::new(size, usage).with_element_size(4),
            Some(&unwritten),
        )
        .expect("slang-rhi creates the buffer");
    let sampler = device
        .create_sampler(sampler)
        .expect("slang-rhi creates the sampler");
    run(device, pipeline, thread_groups, |root| {
        set_buffer(root, "values", &values)?;
        root.set_sampler(root.offset_of("state")?, &sampler)?;
        let image = root.offset_of("image")?;
        set_image(root, image)
    });
    let bytes = read_bytes(device, &values);
    let (words, _) = bytes.as_chunks::<4>();
    words.iter().map(|word| u32::from_le_bytes(*word)).collect()
}

/// Returns the bits of each component that a kernel reads from `texture`, or
/// from the layers `layers` of it through `view`.
fn read_texels(
    device: &Device,
    (texel, shape): (&Texel, Shape),
    texture: &Texture,
    view: Option<(&TextureView, &Range<u32>)>,
) -> Vec<u32> {
    let [width, height, all] = shape.size();
    let count = view.map_or(all, |(_, layers)| layers.end - layers.start);
    let (parameter, access) = shape.access();
    let Texel {
        attribute,
        element,
        components,
        ..
    } = texel;
    let stores: Vec<String> = (0..*components)
        .map(|c| {
            let component = if *components == 1 {
                "texel".to_owned()
            } else {
                format!("texel[{c}]")
            };
            format!("    values[first + {c}] = asuint({component});")
        })
        .collect();
    let source = format!(
        r#"
{attribute} {parameter}<{element}> image;
SamplerState state;
RWStructuredBuffer<uint> values;

float3 direction(uint3 thread)
{{
    float u = 2.0 * (thread.x + 0.5) / {width}.0 - 1.0;
    float v = 2.0 * (thread.y + 0.5) / {height}.0 - 1.0;
    switch (thread.z % 6)
    {{
    case 0: return float3(1.0, -v, -u);
    case 1: return float3(-1.0, -v, u);
    case 2: return float3(u, 1.0, v);
    case 3: return float3(u, -1.0, -v);
    case 4: return float3(u, -v, 1.0);
    default: return float3(-u, -v, -1.0);
    }}
}}

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{{
    {element} texel = {access};
    uint first = ((thread.z * {height} + thread.y) * {width} + thread.x) * {components};
{stores}
}}
"#,
        stores = stores.join("\n"),
    );
    let name = format!("read_{:?}_{parameter}", texel.format);
    let pipeline = pipeline_entry(device, &name, &source, "computeMain");
    let point = SamplerDesc::new()
        .with_min_filter(TextureFilteringMode::Point)
        .with_mag_filter(TextureFilteringMode::Point);
    run_reads(
        device,
        (&pipeline, [width, height, count]),
        shape.texels() * length(count) * components,
        &point,
        |root, image| match view {
            Some((view, _)) => root.set_texture_view(image, view),
            None => root.set_texture(image, texture),
        },
    )
}

/// Asserts that views of `ranges` of the layers of a texture of the shape
/// `shape` read those layers, for each of the formats `VIEWED`.
fn assert_views_read_their_layers(device: &Device, shape: Shape, ranges: &[Range<u32>]) {
    for texel in &VIEWED {
        let (texture, layers) = shape.filled(device, texel);
        for range in ranges {
            let part = view(&texture, range.clone());
            let actual = read_texels(device, (texel, shape), &texture, Some((&part, range)));
            let expected = layers[length(range.start)..length(range.end)].concat();
            texel.assert_read(&expected, &actual, &format!("{shape:?} {range:?}"));
        }
    }
}

#[test]
fn a_kernel_reads_exact_texels_of_every_format_of_integers_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::textures::a_kernel_reads_exact_texels_of_every_format_of_integers_on_cuda",
    ) else {
        return;
    };
    for texel in &INTEGERS {
        let support = device
            .format_support(texel.format)
            .expect("the device reports its support");
        assert_eq!(support, FormatSupport::SAMPLED, "{:?}", texel.format);
        let (texture, layers) = Shape::Flat.filled(&device, texel);
        let actual = read_texels(&device, (texel, Shape::Flat), &texture, None);
        texel.assert_read(&layers.concat(), &actual, "in two dimensions");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_reads_integers_from_an_array_a_volume_and_cubes_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::textures::a_kernel_reads_integers_from_an_array_a_volume_and_cubes_on_cuda",
    ) else {
        return;
    };
    for shape in [Shape::Array, Shape::Volume, Shape::Cube, Shape::CubeArray] {
        let (texture, layers) = shape.filled(&device, &R32_UINT);
        let actual = read_texels(&device, (&R32_UINT, shape), &texture, None);
        R32_UINT.assert_read(&layers.concat(), &actual, &format!("{shape:?}"));
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_view_of_some_layers_of_an_array_reads_those_layers_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::textures::a_view_of_some_layers_of_an_array_reads_those_layers_on_cuda",
    ) else {
        return;
    };
    assert_views_read_their_layers(&device, Shape::Array, &[2..3, 1..4]);
    assert_eq!(messages.errors(), []);
}

/// Returns the values from 0 to 1 of a texel of an array with 5 layers. The first
/// value differs by 1 between neighbours, also across the edges, and the second
/// one by at least 0.25 between layers.
fn filtered_texel([x, y]: [u16; 2], layer: u16) -> [f32; 4] {
    [
        f32::from((x + y) % 2),
        f32::from(layer) / 4.0,
        f32::from(x) / 4.0,
        f32::from(y),
    ]
}

#[test]
fn a_view_of_some_layers_blends_the_texels_of_those_layers_on_cuda() {
    const BLEND: &str = r#"
Texture2DArray<float4> image;
SamplerState state;
RWStructuredBuffer<uint> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    float2 offset = thread.z % 2 == 0 ? float2(1.0, 0.5) : float2(0.5, 1.0);
    float2 place = (float2(thread.xy) + offset) / float2(4.0, 2.0);
    float4 texel = image.SampleLevel(state, float3(place, float(thread.z / 2)), 0.0);
    uint first = ((thread.z * 2 + thread.y) * 4 + thread.x) * 4;
    values[first + 0] = asuint(texel[0]);
    values[first + 1] = asuint(texel[1]);
    values[first + 2] = asuint(texel[2]);
    values[first + 3] = asuint(texel[3]);
}
"#;
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::textures::a_view_of_some_layers_blends_the_texels_of_those_layers_on_cuda",
    ) else {
        return;
    };
    let pipeline = pipeline_entry(&device, "blend", BLEND, "computeMain");
    let sampler = SamplerDesc::new()
        .with_min_filter(TextureFilteringMode::Linear)
        .with_mag_filter(TextureFilteringMode::Linear)
        .with_address_modes([TextureAddressingMode::Wrap; 3]);
    for texel in &FILTERED {
        let stored = |place: [u16; 2], layer: u16| {
            let values = filtered_texel(place, layer);
            [0, 1, 2, 3].map(|c| texel.stored(c, values[c]))
        };
        let layers: Vec<Vec<u8>> = (0..5)
            .map(|layer| {
                (0..2)
                    .flat_map(|y| (0..4).map(move |x| [x, y]))
                    .flat_map(|place| stored(place, layer))
                    .flat_map(|(bytes, _)| bytes)
                    .collect()
            })
            .collect();
        let data: Vec<&[u8]> = layers.iter().map(Vec::as_slice).collect();
        let texture = device
            .create_texture_with_data(&Shape::Array.desc(texel.format), &data)
            .expect("slang-rhi creates the texture");
        for range in [2..3_u16, 1..4] {
            let part = view(&texture, u32::from(range.start)..u32::from(range.end));
            let mut expected = Vec::new();
            for layer in range.clone() {
                for [right, down] in [[1, 0], [0, 1]] {
                    for [x, y] in (0..2).flat_map(|y| (0..4).map(move |x| [x, y])) {
                        let near = stored([x, y], layer);
                        let far = stored([(x + right) % 4, (y + down) % 2], layer);
                        for c in 0..4 {
                            let what = format!(
                                "the component {c} from {x}, {y} towards {right}, {down} in the layer {layer}"
                            );
                            expected.push((what, f32::midpoint(near[c].1, far[c].1)));
                        }
                    }
                }
            }
            let groups = [4, 2, 2 * u32::from(range.end - range.start)];
            let actual = run_reads(
                &device,
                (&pipeline, groups),
                expected.len(),
                &sampler,
                |root, image| root.set_texture_view(image, &part),
            );
            for ((what, expected), bits) in expected.iter().zip(actual) {
                let actual = f32::from_bits(bits);
                assert!(
                    (actual - expected).abs() < FILTER_TOLERANCE,
                    "{:?} {range:?}, {what}: {actual} instead of {expected}",
                    texel.format
                );
            }
        }
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_view_of_some_cubes_of_an_array_reads_those_cubes_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::textures::a_view_of_some_cubes_of_an_array_reads_those_cubes_on_cuda",
    ) else {
        return;
    };
    assert_views_read_their_layers(&device, Shape::CubeArray, &[12..18, 6..18]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_upload_into_one_layer_reaches_the_texture_and_its_views_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::textures::an_upload_into_one_layer_reaches_the_texture_and_its_views_on_cuda",
    ) else {
        return;
    };
    let shape = Shape::Array;
    let queue = device.queue().expect("the device has a queue");
    for texel in [&R32_UINT, &RGBA32_FLOAT] {
        let (texture, mut layers) = shape.filled(&device, texel);
        let views = [2..3, 1..4, 3..4].map(|range| (view(&texture, range.clone()), range));
        let assert_layers = |layers: &[Vec<u8>], when: &str| {
            let actual = read_texels(&device, (texel, shape), &texture, None);
            texel.assert_read(&layers.concat(), &actual, when);
            for (view, range) in &views {
                let actual = read_texels(&device, (texel, shape), &texture, Some((view, range)));
                let expected = layers[length(range.start)..length(range.end)].concat();
                texel.assert_read(&expected, &actual, &format!("{when}, {range:?}"));
            }
        };
        assert_layers(&layers, "before the upload");
        layers[2] = texel.layers(shape.texels(), 1, 1000).concat();
        submit(&queue, |encoder| {
            encoder
                .upload_texture(&texture, 0, 2, &layers[2])
                .expect("the upload records");
        });
        assert_layers(&layers, "after the upload");
    }
    assert_eq!(messages.errors(), []);
}
