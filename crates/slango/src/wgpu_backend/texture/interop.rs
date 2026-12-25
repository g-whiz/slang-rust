use super::Texture;
use crate::error::{Error, ErrorKind, Result};
use crate::texture::TextureFormat;

const WRAP: &str = "wrap a texture view";

impl Texture {
    /// Wraps a view of a wgpu texture as a texture, and returns it with the
    /// size and format of the viewed texture.
    pub(crate) fn from_view(view: &::wgpu::TextureView) -> Result<(Self, [u32; 2], TextureFormat)> {
        let texture = view.texture();
        let format = from_wgpu(texture.format()).ok_or_else(|| {
            Error::new(ErrorKind::InvalidArgument, WRAP).with_detail(format!(
                "the viewed texture has the format {:?}, which slango does not support",
                texture.format()
            ))
        })?;
        check_wrappable(
            texture.dimension(),
            texture.mip_level_count(),
            texture.depth_or_array_layers(),
            texture.sample_count(),
        )?;
        let wrapped = Self {
            inner: texture.clone(),
            view: view.clone(),
        };
        Ok((wrapped, [texture.width(), texture.height()], format))
    }

    pub(crate) fn wgpu_texture(&self) -> &::wgpu::Texture {
        &self.inner
    }
}

fn from_wgpu(format: ::wgpu::TextureFormat) -> Option<TextureFormat> {
    match format {
        ::wgpu::TextureFormat::Rgba8Unorm => Some(TextureFormat::Rgba8Unorm),
        ::wgpu::TextureFormat::Rgba8UnormSrgb => Some(TextureFormat::Rgba8UnormSrgb),
        ::wgpu::TextureFormat::Bgra8Unorm => Some(TextureFormat::Bgra8Unorm),
        ::wgpu::TextureFormat::Bgra8UnormSrgb => Some(TextureFormat::Bgra8UnormSrgb),
        ::wgpu::TextureFormat::Depth32Float => Some(TextureFormat::Depth32Float),
        _ => None,
    }
}

/// Fails with [`ErrorKind::InvalidArgument`] unless a wgpu texture with these
/// properties is two-dimensional, with one mip level, one array layer, and
/// one sample per pixel, so that its only view is the one that a kernel
/// samples and that [`crate::Texture::size`] and [`crate::Texture::read`]
/// describe.
fn check_wrappable(
    dimension: ::wgpu::TextureDimension,
    mip_level_count: u32,
    depth_or_array_layers: u32,
    sample_count: u32,
) -> Result<()> {
    let detail = if dimension != ::wgpu::TextureDimension::D2 {
        format!(
            "the viewed texture has the dimension {dimension:?}, and slango supports only a two-dimensional texture"
        )
    } else if sample_count != 1 {
        format!(
            "the viewed texture has {sample_count} samples per pixel, and slango supports only one"
        )
    } else if mip_level_count != 1 {
        format!("the viewed texture has {mip_level_count} mip levels, and slango supports only one")
    } else if depth_or_array_layers != 1 {
        format!(
            "the viewed texture has {depth_or_array_layers} array layers, and slango supports only one"
        )
    } else {
        return Ok(());
    };
    Err(Error::new(ErrorKind::InvalidArgument, WRAP).with_detail(detail))
}

#[cfg(test)]
mod tests;
