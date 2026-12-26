use super::super::device::Device;
use super::{Texture, support};
use crate::error::{Error, ErrorKind, Result};
use crate::texture::TextureFormat;

const WRAP: &str = "wrap a texture view";

impl Texture {
    /// Wraps a view of a wgpu texture as a texture, and returns it with the
    /// size and format of the viewed texture.
    pub(crate) fn from_view(
        device: &Device,
        view: &::wgpu::TextureView,
    ) -> Result<(Self, [u32; 2], TextureFormat)> {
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
            filterable: format.is_filterable(support(format, device.wgpu_device().features())),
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
        ::wgpu::TextureFormat::R8Unorm => Some(TextureFormat::R8Unorm),
        ::wgpu::TextureFormat::Rg8Unorm => Some(TextureFormat::Rg8Unorm),
        ::wgpu::TextureFormat::R16Float => Some(TextureFormat::R16Float),
        ::wgpu::TextureFormat::Rg16Float => Some(TextureFormat::Rg16Float),
        ::wgpu::TextureFormat::Rgba16Float => Some(TextureFormat::Rgba16Float),
        ::wgpu::TextureFormat::R32Float => Some(TextureFormat::R32Float),
        ::wgpu::TextureFormat::Rg32Float => Some(TextureFormat::Rg32Float),
        ::wgpu::TextureFormat::Rgba32Float => Some(TextureFormat::Rgba32Float),
        ::wgpu::TextureFormat::Rg11b10Ufloat => Some(TextureFormat::R11G11B10Float),
        ::wgpu::TextureFormat::R8Uint => Some(TextureFormat::R8Uint),
        ::wgpu::TextureFormat::Rgba8Uint => Some(TextureFormat::Rgba8Uint),
        ::wgpu::TextureFormat::R16Uint => Some(TextureFormat::R16Uint),
        ::wgpu::TextureFormat::R32Uint => Some(TextureFormat::R32Uint),
        ::wgpu::TextureFormat::Rg32Uint => Some(TextureFormat::Rg32Uint),
        ::wgpu::TextureFormat::Rgba32Uint => Some(TextureFormat::Rgba32Uint),
        ::wgpu::TextureFormat::R32Sint => Some(TextureFormat::R32Sint),
        ::wgpu::TextureFormat::Rgba32Sint => Some(TextureFormat::Rgba32Sint),
        _ => None,
    }
}

/// Fails with [`ErrorKind::InvalidArgument`] unless a wgpu texture with these
/// properties is two-dimensional, with one mip level, one array layer, and
/// one sample per pixel, so that its only view is the one that a shader
/// reads and that [`crate::Texture::size`] and [`crate::Texture::read`]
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
