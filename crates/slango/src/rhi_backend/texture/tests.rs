use slang_rhi::TextureUsage;

use super::{descriptor, level_size, to_rhi, to_support, usages, zeros};
use crate::error::ErrorKind;
use crate::texture::tests::FORMATS;
use crate::texture::{FormatSupport, TextureFormat, TextureLayout, TextureShape};

const COPIED: TextureUsage = TextureUsage::COPY_SOURCE.union(TextureUsage::COPY_DESTINATION);

fn layout(shape: TextureShape, layers: u32, format: TextureFormat) -> TextureLayout {
    TextureLayout {
        shape,
        layers,
        mip_levels: 2,
        ..TextureLayout::plain([4, 4], format)
    }
}

#[test]
fn each_format_maps_to_the_format_of_its_texel_size() {
    let mut formats = Vec::new();
    for format in FORMATS {
        let rhi = to_rhi(format);
        assert!(!formats.contains(&rhi), "{format:?}");
        formats.push(rhi);
        let name = format!("{format:?}").replace("Depth32", "D32");
        assert_eq!(format!("{rhi:?}"), name);
    }
}

#[test]
fn each_use_of_a_format_maps_to_the_use_with_its_name_in_slango() {
    let all = slang_rhi::FormatSupport::all();
    assert_eq!(to_support(all), FormatSupport::all());
    for (name, flag) in all.iter_names() {
        let name = match name {
            "SHADER_RESOURCE" => "SAMPLED",
            "UNORDERED_ACCESS" => "STORAGE",
            same => same,
        };
        assert_eq!(
            to_support(flag),
            FormatSupport::from_name(name).expect("a use of slango")
        );
    }
}

#[test]
fn a_descriptor_has_the_shape_the_layers_and_the_levels_of_its_layout() {
    let desc = |layout: &TextureLayout| descriptor(layout, TextureUsage::SHADER_RESOURCE);
    let format = TextureFormat::Rgba16Float;
    let rhi = to_rhi(format);
    let usage = TextureUsage::SHADER_RESOURCE;
    for (shape, layers, expected) in [
        (
            TextureShape::D2,
            1,
            slang_rhi::TextureDesc::new([4, 4], rhi, usage),
        ),
        (
            TextureShape::D2Array,
            3,
            slang_rhi::TextureDesc::new_2d_array([4, 4], 3, rhi, usage),
        ),
        (
            TextureShape::D3,
            1,
            slang_rhi::TextureDesc::new_3d([4, 4, 1], rhi, usage),
        ),
        (
            TextureShape::Cube,
            6,
            slang_rhi::TextureDesc::new_cube(4, rhi, usage),
        ),
        (
            TextureShape::CubeArray,
            12,
            slang_rhi::TextureDesc::new_cube_array(4, 2, rhi, usage),
        ),
    ] {
        assert_eq!(
            format!("{:?}", desc(&layout(shape, layers, format))),
            format!("{:?}", expected.with_mip_count(2))
        );
    }
}

#[test]
fn a_texture_has_only_the_uses_that_its_format_shape_and_options_allow() {
    let sampled = TextureUsage::SHADER_RESOURCE | COPIED;
    let target = TextureUsage::RENDER_TARGET;
    let float = TextureFormat::Rgba16Float;
    let all = FormatSupport::all();
    for (shape, format, storage, support, expected) in [
        (TextureShape::D2, float, false, all, sampled | target),
        (TextureShape::D2Array, float, false, all, sampled | target),
        (TextureShape::D3, float, false, all, sampled),
        (TextureShape::Cube, float, false, all, sampled),
        (
            TextureShape::D2,
            float,
            false,
            FormatSupport::SAMPLED,
            sampled,
        ),
        (
            TextureShape::D2,
            float,
            true,
            FormatSupport::SAMPLED,
            sampled | TextureUsage::UNORDERED_ACCESS,
        ),
        (
            TextureShape::D2,
            TextureFormat::R32Uint,
            false,
            all,
            sampled,
        ),
        (
            TextureShape::D2,
            TextureFormat::Rgba8Unorm,
            false,
            FormatSupport::empty(),
            sampled | target,
        ),
        (
            TextureShape::D2,
            TextureFormat::Depth32Float,
            false,
            all,
            TextureUsage::DEPTH_STENCIL | TextureUsage::SHADER_RESOURCE,
        ),
        (
            TextureShape::D2,
            TextureFormat::Depth32Float,
            false,
            FormatSupport::empty(),
            TextureUsage::DEPTH_STENCIL,
        ),
    ] {
        assert_eq!(
            usages(&layout(shape, 1, format), storage, support),
            expected,
            "{shape:?} {format:?} {storage}"
        );
    }
}

#[test]
fn the_bytes_of_a_level_are_those_of_its_texels_and_none_beyond_the_host() {
    let two_levels = layout(TextureShape::D2, 1, TextureFormat::Rgba16Float);
    let sizes = [0, 1].map(|level| level_size(&two_levels, level, "test").expect("few bytes"));
    assert_eq!(sizes, [128, 32]);
    let huge = TextureLayout::plain([u32::MAX, u32::MAX], TextureFormat::Rgba32Float);
    let error = level_size(&huge, 0, "test").expect_err("no slice holds them");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
}

#[test]
fn zeros_beyond_the_memory_of_the_host_are_an_invalid_argument() {
    assert_eq!(zeros(3, "test").expect("three bytes"), [0; 3]);
    let error = zeros(isize::MAX.unsigned_abs(), "test").expect_err("no host has them");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
}
