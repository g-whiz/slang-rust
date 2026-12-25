use super::super::to_rhi;
use super::size_and_format;
use crate::texture::TextureFormat;

#[test]
fn each_format_survives_the_conversion_to_slang_rhi_and_back() {
    for format in [
        TextureFormat::Rgba8Unorm,
        TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8Unorm,
        TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Depth32Float,
    ] {
        let converted = size_and_format([3, 2], to_rhi(format)).expect("a supported format");
        assert_eq!(converted, ([3, 2], format));
    }
}
