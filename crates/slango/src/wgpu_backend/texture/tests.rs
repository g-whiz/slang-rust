use super::{ReadLayout, descriptor, support, to_wgpu, usages, view_descriptor};
use crate::texture::tests::FORMATS;
use crate::texture::{FormatSupport, TexelKind, TextureFormat, TextureLayout, TextureShape};

#[test]
fn each_format_maps_to_its_wgpu_format_with_texels_of_its_size() {
    let expected = [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Depth32Float,
        wgpu::TextureFormat::R8Unorm,
        wgpu::TextureFormat::Rg8Unorm,
        wgpu::TextureFormat::R16Float,
        wgpu::TextureFormat::Rg16Float,
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureFormat::R32Float,
        wgpu::TextureFormat::Rg32Float,
        wgpu::TextureFormat::Rgba32Float,
        wgpu::TextureFormat::Rg11b10Ufloat,
        wgpu::TextureFormat::R8Uint,
        wgpu::TextureFormat::Rgba8Uint,
        wgpu::TextureFormat::R16Uint,
        wgpu::TextureFormat::R32Uint,
        wgpu::TextureFormat::Rg32Uint,
        wgpu::TextureFormat::Rgba32Uint,
        wgpu::TextureFormat::R32Sint,
        wgpu::TextureFormat::Rgba32Sint,
    ];
    for (format, wgpu_format) in FORMATS.into_iter().zip(expected) {
        assert_eq!(to_wgpu(format), wgpu_format);
        assert_eq!(
            wgpu_format.block_copy_size(None),
            Some(format.data().size()),
            "{format:?}"
        );
        let sample_type = wgpu_format.sample_type(None, None);
        let kind = match sample_type {
            Some(wgpu::TextureSampleType::Sint) => TexelKind::Sint,
            Some(wgpu::TextureSampleType::Uint) => TexelKind::Uint,
            _ => TexelKind::Float,
        };
        assert_eq!(format.kind(), kind, "{format:?}");
    }
}

fn layout(shape: TextureShape, format: TextureFormat) -> TextureLayout {
    TextureLayout {
        shape,
        ..TextureLayout::plain([4, 4], format)
    }
}

#[test]
fn a_texture_has_only_the_usages_that_its_format_and_shape_allow() {
    let sampled = wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST;
    let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let all = FormatSupport::all();
    for (shape, format, support, expected) in [
        (
            TextureShape::D2,
            TextureFormat::Rgba8Unorm,
            FormatSupport::empty(),
            sampled | target,
        ),
        (
            TextureShape::D2Array,
            TextureFormat::Rgba16Float,
            all,
            sampled | target,
        ),
        (
            TextureShape::D2,
            TextureFormat::R11G11B10Float,
            FormatSupport::SAMPLED,
            sampled,
        ),
        (TextureShape::D2, TextureFormat::R32Uint, all, sampled),
        (TextureShape::D3, TextureFormat::Rgba16Float, all, sampled),
        (TextureShape::Cube, TextureFormat::Rgba8Unorm, all, sampled),
        (
            TextureShape::D2,
            TextureFormat::Depth32Float,
            all,
            target | wgpu::TextureUsages::TEXTURE_BINDING,
        ),
    ] {
        assert_eq!(
            usages(&layout(shape, format), support),
            expected,
            "{shape:?} {format:?}"
        );
    }
}

#[test]
fn a_device_supports_a_format_as_its_features_say() {
    let none = wgpu::Features::empty();
    let normalized = FormatSupport::SAMPLED
        | FormatSupport::LINEAR_FILTER
        | FormatSupport::RENDER_TARGET
        | FormatSupport::BLEND;
    let sampled = FormatSupport::SAMPLED;
    for (format, features, expected) in [
        (TextureFormat::Rgba8Unorm, none, normalized),
        (TextureFormat::Rgba16Float, none, normalized),
        (
            TextureFormat::Rgba32Float,
            none,
            sampled | FormatSupport::RENDER_TARGET,
        ),
        (
            TextureFormat::Rgba32Float,
            wgpu::Features::FLOAT32_FILTERABLE | wgpu::Features::FLOAT32_BLENDABLE,
            normalized,
        ),
        (
            TextureFormat::R11G11B10Float,
            none,
            sampled | FormatSupport::LINEAR_FILTER,
        ),
        (
            TextureFormat::R11G11B10Float,
            wgpu::Features::RG11B10UFLOAT_RENDERABLE,
            normalized,
        ),
        (
            TextureFormat::R32Uint,
            none,
            sampled | FormatSupport::RENDER_TARGET,
        ),
        (
            TextureFormat::Depth32Float,
            none,
            sampled | FormatSupport::LINEAR_FILTER | FormatSupport::DEPTH_STENCIL,
        ),
    ] {
        assert_eq!(
            support(format, features),
            expected,
            "{format:?} {features:?}"
        );
    }
}

#[test]
fn the_descriptors_have_the_dimension_the_layers_and_the_levels_of_the_layout() {
    let format = TextureFormat::Rgba16Float;
    for (shape, extent, layers, dimension, depth_or_layers, view) in [
        (
            TextureShape::D2Array,
            [8, 4, 1],
            3,
            wgpu::TextureDimension::D2,
            3,
            wgpu::TextureViewDimension::D2Array,
        ),
        (
            TextureShape::D3,
            [8, 4, 2],
            1,
            wgpu::TextureDimension::D3,
            2,
            wgpu::TextureViewDimension::D3,
        ),
        (
            TextureShape::Cube,
            [8, 8, 1],
            6,
            wgpu::TextureDimension::D2,
            6,
            wgpu::TextureViewDimension::Cube,
        ),
    ] {
        let layout = TextureLayout {
            shape,
            extent,
            layers,
            mip_levels: 3,
            format,
        };
        let descriptor = descriptor(&layout, FormatSupport::all());
        assert_eq!(descriptor.dimension, dimension);
        assert_eq!(descriptor.size.width, 8);
        assert_eq!(descriptor.size.depth_or_array_layers, depth_or_layers);
        assert_eq!(descriptor.mip_level_count, 3);
        assert_eq!(view_descriptor(shape, 0..3, None).dimension, Some(view));
    }
    let one = view_descriptor(TextureShape::D2, 1..2, Some(4));
    assert_eq!((one.base_mip_level, one.mip_level_count), (1, Some(1)));
    assert_eq!((one.base_array_layer, one.array_layer_count), (4, Some(1)));
}

#[test]
fn each_row_of_a_read_is_padded_to_a_multiple_of_256_bytes() {
    let cases = [
        ([1, 1, 1], 4, 256, 256),
        ([3, 2, 1], 4, 256, 512),
        ([64, 3, 1], 4, 256, 768),
        ([65, 2, 1], 4, 512, 1024),
        ([8192, 8192, 1], 4, 32768, 32768 * 8192),
        ([17, 2, 3], 16, 512, 3072),
        ([3, 1, 1], 1, 256, 256),
    ];
    for (extent, texel, bytes_per_row, total) in cases {
        let layout = ReadLayout::new(extent, texel, 256).expect("the layout of a valid size");
        assert_eq!(layout.bytes_per_row, bytes_per_row, "{extent:?}");
        assert_eq!(layout.size, total, "{extent:?}");
    }
    assert_eq!(ReadLayout::new([u32::MAX, 1, 1], 4, 256), None);
}

#[test]
fn unpad_drops_the_padding_of_each_row_and_keeps_the_rows_in_order() {
    let layout = ReadLayout::new([3, 1, 2], 4, 256).expect("two slices of one row of three");
    let mut bytes = vec![0xee_u8; 512];
    let texels: Vec<u8> = (1..=24).collect();
    for (row, texels) in texels.as_chunks::<12>().0.iter().enumerate() {
        bytes[row * 256..row * 256 + 12].copy_from_slice(texels);
    }
    assert_eq!(layout.unpad(&bytes).expect("both rows"), texels);
}
