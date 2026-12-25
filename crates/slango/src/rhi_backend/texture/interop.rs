use slang_rhi::Format;

use super::super::device::Device;
use super::Texture;
use crate::error::{Error, ErrorKind, Result};
use crate::texture::TextureFormat;

const WRAP: &str = "wrap a texture of slang-rhi";

impl Texture {
    /// Wraps a texture of slang-rhi, and returns it with its size and format.
    pub(crate) fn from_rhi(
        device: &Device,
        texture: slang_rhi::Texture,
    ) -> Result<(Self, [u32; 2], TextureFormat)> {
        if !texture.is_of(device.rhi_device()) {
            return Err(Error::new(ErrorKind::InvalidArgument, WRAP)
                .with_detail("the texture belongs to another device".to_owned()));
        }
        let (size, format) = size_and_format(texture.size(), texture.format())?;
        Ok((Self { inner: texture }, size, format))
    }
}

/// Returns the size and the format of this crate for those of a texture of
/// slang-rhi, which has one level, one layer, and one sample, and fails with
/// [`ErrorKind::InvalidArgument`] for a format that this crate lacks.
fn size_and_format(size: [u32; 2], format: Format) -> Result<([u32; 2], TextureFormat)> {
    let format = match format {
        Format::Rgba8Unorm => TextureFormat::Rgba8Unorm,
        Format::Rgba8UnormSrgb => TextureFormat::Rgba8UnormSrgb,
        Format::Bgra8Unorm => TextureFormat::Bgra8Unorm,
        Format::Bgra8UnormSrgb => TextureFormat::Bgra8UnormSrgb,
        Format::D32Float => TextureFormat::Depth32Float,
        _ => {
            return Err(
                Error::new(ErrorKind::InvalidArgument, WRAP).with_detail(format!(
                    "the texture has the format {format:?}, which slango does not support"
                )),
            );
        }
    };
    Ok((size, format))
}

#[cfg(test)]
mod tests;
