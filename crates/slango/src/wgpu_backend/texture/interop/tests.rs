use super::super::to_wgpu;
use super::{check_wrappable, from_wgpu};
use crate::error::ErrorKind;
use crate::texture::TextureFormat;

#[test]
fn only_a_single_sample_two_dimensional_texture_of_one_mip_level_and_layer_is_wrappable() {
    check_wrappable(::wgpu::TextureDimension::D2, 1, 1, 1).expect("one level, layer, and sample");
    let cases = [
        (
            (::wgpu::TextureDimension::D1, 1, 1, 1),
            "the viewed texture has the dimension D1, and slango supports only a two-dimensional texture",
        ),
        (
            (::wgpu::TextureDimension::D3, 1, 1, 1),
            "the viewed texture has the dimension D3, and slango supports only a two-dimensional texture",
        ),
        (
            (::wgpu::TextureDimension::D2, 1, 1, 4),
            "the viewed texture has 4 samples per pixel, and slango supports only one",
        ),
        (
            (::wgpu::TextureDimension::D2, 2, 1, 1),
            "the viewed texture has 2 mip levels, and slango supports only one",
        ),
        (
            (::wgpu::TextureDimension::D2, 1, 6, 1),
            "the viewed texture has 6 array layers, and slango supports only one",
        ),
    ];
    for ((dimension, mip_level_count, layers, sample_count), detail) in cases {
        let error = check_wrappable(dimension, mip_level_count, layers, sample_count)
            .expect_err("a texture that slango cannot wrap");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!("cannot wrap a texture view: {detail}")
        );
    }
}

#[test]
fn the_wgpu_format_of_each_format_maps_back_to_it_and_every_other_to_none() {
    for format in [
        TextureFormat::Rgba8Unorm,
        TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8Unorm,
        TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Depth32Float,
    ] {
        assert_eq!(from_wgpu(to_wgpu(format)), Some(format));
    }
    for other in [
        wgpu::TextureFormat::R8Unorm,
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureFormat::Depth24Plus,
    ] {
        assert_eq!(from_wgpu(other), None);
    }
}
