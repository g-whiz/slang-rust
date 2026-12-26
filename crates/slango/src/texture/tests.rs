use super::element::SealedTextureElement as _;
use super::{
    ColourFormat, DepthFormat, FormatSupport, TexelKind, Texture, TextureFormat, TextureOptions,
    TextureShape, check_element, check_pixel_count, check_readable, check_size, check_support,
};
use crate::error::ErrorKind;

/// Every format.
pub(crate) const FORMATS: [TextureFormat; 22] = [
    TextureFormat::Rgba8Unorm,
    TextureFormat::Rgba8UnormSrgb,
    TextureFormat::Bgra8Unorm,
    TextureFormat::Bgra8UnormSrgb,
    TextureFormat::Depth32Float,
    TextureFormat::R8Unorm,
    TextureFormat::Rg8Unorm,
    TextureFormat::R16Float,
    TextureFormat::Rg16Float,
    TextureFormat::Rgba16Float,
    TextureFormat::R32Float,
    TextureFormat::Rg32Float,
    TextureFormat::Rgba32Float,
    TextureFormat::R11G11B10Float,
    TextureFormat::R8Uint,
    TextureFormat::Rgba8Uint,
    TextureFormat::R16Uint,
    TextureFormat::R32Uint,
    TextureFormat::Rg32Uint,
    TextureFormat::Rgba32Uint,
    TextureFormat::R32Sint,
    TextureFormat::Rgba32Sint,
];

#[test]
fn a_size_within_the_limit_is_accepted() {
    check_size([1, 1], 8192).expect("one pixel fits");
    check_size([8192, 3], 8192).expect("the limit itself fits");
}

#[test]
fn a_width_or_height_of_zero_is_an_invalid_argument() {
    for size in [[0, 4], [4, 0], [0, 0]] {
        let error = check_size(size, 8192).expect_err("a texture without pixels");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot create a texture: a texture needs a width and a height of at least 1 pixel, and the size is {} by {}",
                size[0], size[1]
            )
        );
    }
}

#[test]
fn a_size_over_the_limit_is_an_invalid_argument() {
    for size in [[8193, 1], [1, 8193]] {
        let error = check_size(size, 8192).expect_err("a texture over the limit");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot create a texture: a texture of {} by {} pixels exceeds the largest texture that the device allows, 8192 by 8192 pixels",
                size[0], size[1]
            )
        );
    }
}

#[test]
fn the_pixels_must_number_the_width_times_the_height() {
    check_pixel_count([3, 2], 6).expect("six pixels fill three by two");
    for count in [0, 5, 7] {
        let error = check_pixel_count([3, 2], count).expect_err("the wrong number of pixels");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot create a texture: a texture of 3 by 2 pixels needs 6 pixels, and {count} are given"
            )
        );
    }
    check_pixel_count([u32::MAX, u32::MAX], usize::MAX).expect_err("no slice holds so many pixels");
}

#[test]
fn only_a_colour_texture_with_copy_src_is_readable() {
    check_readable(TextureShape::D2, TextureFormat::Bgra8Unorm, true)
        .expect("a colour texture with COPY_SRC");
    let error = check_readable(TextureShape::D2, TextureFormat::Rgba8Unorm, false)
        .expect_err("no COPY_SRC");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        format!(
            "cannot read a texture: the texture lacks the usage {}, which a read needs",
            crate::backend::COPY_USAGE
        )
    );
    let error = check_readable(TextureShape::D2, TextureFormat::Depth32Float, true)
        .expect_err("a depth texture");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot read a texture: the texture has the depth format Depth32Float, whose depths cannot be read as pixels"
    );
}

#[test]
fn only_a_two_dimensional_texture_of_four_channels_of_8_bits_has_pixels_to_read() {
    for (shape, format) in [
        (TextureShape::D2Array, TextureFormat::Rgba8Unorm),
        (TextureShape::D2, TextureFormat::Rgba16Float),
        (TextureShape::D2, TextureFormat::R8Unorm),
    ] {
        let error = check_readable(shape, format, true).expect_err("no pixels of four bytes");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let text = error.to_string();
        assert!(
            text.contains(shape.slang_name()) && text.contains("`read_level`"),
            "{text}"
        );
    }
}

#[test]
fn an_element_must_hold_a_texel_of_the_format_and_no_element_holds_a_depth() {
    check_element(TextureFormat::Rgba32Float, <[f32; 4]>::DATA, "test").expect("it matches");
    for (format, text) in [
        (TextureFormat::Rgba16Float, "`[u16; 4]`"),
        (TextureFormat::Rgba32Uint, "`[u32; 4]`"),
        (TextureFormat::Depth32Float, "the depth format Depth32Float"),
    ] {
        let error = check_element(format, <[f32; 4]>::DATA, "test").expect_err("another element");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert!(error.to_string().contains(text), "{error}");
    }
}

#[test]
fn a_use_that_the_device_lacks_is_unsupported_and_named() {
    let none = FormatSupport::empty();
    let sampled = FormatSupport::SAMPLED;
    for (format, storage, support) in [
        (TextureFormat::Rgba8Unorm, false, none),
        (TextureFormat::Depth32Float, false, none),
        (TextureFormat::Rgba16Float, false, sampled),
        (
            TextureFormat::R32Uint,
            true,
            sampled | FormatSupport::STORAGE,
        ),
    ] {
        check_support(format, storage, support).expect("the device supports it");
    }
    for (format, storage, support, text) in [
        (TextureFormat::Rgba16Float, false, none, "a shader reads"),
        (
            TextureFormat::R8Uint,
            true,
            sampled,
            "a shader reads and writes",
        ),
        (
            TextureFormat::Bgra8Unorm,
            true,
            none,
            "a shader reads and writes",
        ),
    ] {
        let error = check_support(format, storage, support).expect_err("a use is missing");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        let message = error.to_string();
        assert!(
            message.ends_with(text) && message.contains(&format!("{format:?}")),
            "{message}"
        );
    }
}

#[test]
fn only_the_depth_format_is_a_depth_format() {
    for format in FORMATS {
        assert_eq!(format.is_depth(), format == TextureFormat::Depth32Float);
    }
}

#[test]
fn each_format_converts_to_the_colour_or_depth_format_that_holds_its_numbers_and_back() {
    for format in FORMATS {
        let kind = if format.is_depth() {
            "depth"
        } else if format.kind() == TexelKind::Float {
            "colour"
        } else {
            "integer"
        };
        let colour = ColourFormat::try_from(format);
        let depth = DepthFormat::try_from(format);
        let refused = |error: crate::Error, text: &str| {
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(
                error.to_string(),
                format!("cannot convert a texture format: {format:?} is {text}")
            );
        };
        match kind {
            "depth" => {
                let depth = depth.expect("a depth format");
                assert_eq!(TextureFormat::from(depth), format);
                refused(
                    colour.expect_err("no colour format"),
                    "a depth format and no colour format",
                );
            }
            "colour" => {
                let colour = colour.expect("a colour format");
                assert_eq!(TextureFormat::from(colour), format);
                refused(
                    depth.expect_err("no depth format"),
                    "a colour format and no depth format",
                );
            }
            _ => {
                refused(
                    colour.expect_err("no colour format"),
                    "a format of integers and no colour format",
                );
                refused(
                    depth.expect_err("no depth format"),
                    "a colour format and no depth format",
                );
            }
        }
    }
}

fn assert_clone<T: Clone + 'static>() {}

fn assert_send_sync_clone<T: Send + Sync + Clone + 'static>() {}

#[test]
fn textures_are_clone_and_formats_are_send_sync_and_clone() {
    assert_clone::<Texture>();
    assert_send_sync_clone::<TextureFormat>();
    assert_send_sync_clone::<ColourFormat>();
    assert_send_sync_clone::<DepthFormat>();
    assert_send_sync_clone::<FormatSupport>();
    assert_send_sync_clone::<TextureOptions>();
    assert_send_sync_clone::<TextureShape>();
}
