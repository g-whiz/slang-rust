use slang_rhi::{
    DepthLoadOp, Format, RenderPassDesc, TextureDesc, TextureUsage, TextureView, TextureViewDesc,
};

use super::device::Device;
use super::error::{Call, from_rhi};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::Binding;
use crate::texture::{FormatSupport, TextureFormat, TextureLayout, TextureShape, with_room};

const CREATE: &str = "create a texture";
const READ: &str = "read a texture";
const WRITE: &str = "write a texture";
const LEVEL: &str = "take a mip level of a texture";

/// The usage that a shader needs to sample a texture, which the errors of
/// the checks name.
pub(crate) const SAMPLE_USAGE: &str = "SHADER_RESOURCE";

/// The usage that a draw needs to draw into a texture or to test and write
/// its depths, which the errors of the checks name.
pub(crate) const TARGET_USAGE: &str = "RENDER_TARGET or DEPTH_STENCIL";

/// The usage that a read needs, which the errors of the checks name.
pub(crate) const COPY_USAGE: &str = "COPY_SOURCE";

/// The usage that a write needs, which the errors of the checks name.
pub(crate) const WRITE_USAGE: &str = "COPY_DESTINATION";

/// The texture of slang-rhi that holds the texels of a [`crate::Texture`].
#[derive(Clone)]
pub(crate) struct Texture {
    inner: slang_rhi::Texture,
    /// The view of the part of the texture that the handle covers, or `None`
    /// for the whole texture.
    view: Option<TextureView>,
    filterable: bool,
}

impl Texture {
    /// Succeeds, because the backend has textures that a shader writes.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the backend wgpu has no such texture and fails, and both backends offer the same function"
    )]
    pub(crate) fn check_storage(_storage: bool) -> Result<()> {
        Ok(())
    }

    /// Creates the texture of `layout`, which a shader can write when `storage`
    /// holds, on a device that supports `support` of its format, with `level_0`
    /// as the texels of level 0 of each layer and zeros everywhere else.
    ///
    /// slang-rhi leaves a texture without initial data undefined on Vulkan, so
    /// every texel of a colour texture is uploaded after the driver accepted
    /// the texture, and a depth texture, for which slang-rhi takes no data, is
    /// cleared by a render pass before the call returns.
    pub(crate) fn create(
        device: &Device,
        layout: &TextureLayout,
        storage: bool,
        support: FormatSupport,
        level_0: Option<&[u8]>,
    ) -> Result<Self> {
        let failed = |error| from_rhi(CREATE, Call::Other, error);
        let desc = descriptor(layout, usages(layout, storage, support));
        let filterable = layout.format.is_filterable(support);
        let created = |inner| Self {
            inner,
            view: None,
            filterable,
        };
        if layout.format.is_depth() {
            let inner = device.rhi_device().create_texture(&desc, None);
            let texture = created(inner.map_err(failed)?);
            texture.clear_depth(device)?;
            return Ok(texture);
        }
        let inner = device.rhi_device().create_texture(&desc, None);
        let texture = created(inner.map_err(failed)?);
        texture.fill(device, layout, level_0)?;
        Ok(texture)
    }

    /// Uploads `level_0` to level 0 of each layer and zeros to every other
    /// level, or zeros to every level without `level_0`.
    ///
    /// Each layer is a submission of its own, because slang-rhi copies the
    /// texels of each upload and keeps the copy until its submission has
    /// finished.
    fn fill(&self, device: &Device, layout: &TextureLayout, level_0: Option<&[u8]>) -> Result<()> {
        let failed = |error| from_rhi(CREATE, Call::Other, error);
        let sizes = (0..layout.mip_levels)
            .map(|level| level_size(layout, level, CREATE))
            .collect::<Result<Vec<usize>>>()?;
        let first_zero_level = usize::from(level_0.is_some());
        let largest = sizes.get(first_zero_level).copied().unwrap_or(0);
        let zeros = zeros(largest, CREATE)?;
        for (layer, index) in (0..layout.layers).zip(0_usize..) {
            let mut encoder = device.queue().create_command_encoder().map_err(failed)?;
            for (level, &size) in (0..).zip(&sizes) {
                let given = level_0.filter(|_| level == 0);
                let texels = match given {
                    Some(texels) => texels.chunks_exact(size).nth(index),
                    None => zeros.get(..size),
                };
                encoder
                    .upload_texture(&self.inner, level, layer, texels.unwrap_or_default())
                    .map_err(failed)?;
            }
            let commands = encoder.finish().map_err(failed)?;
            device.queue().submit([commands]).map_err(failed)?;
        }
        Ok(())
    }

    /// Records and submits one render pass that clears the depth texture to
    /// the depth 0 and draws nothing.
    fn clear_depth(&self, device: &Device) -> Result<()> {
        let failed = |error| from_rhi(CREATE, Call::Other, error);
        let mut encoder = device.queue().create_command_encoder().map_err(failed)?;
        let pass = RenderPassDesc::depth(&self.inner, DepthLoadOp::Clear(0.0));
        encoder.render_pass(&pass, |_| Ok(())).map_err(failed)?;
        let commands = encoder.finish().map_err(failed)?;
        device.queue().submit([commands]).map_err(failed)
    }

    /// Returns a handle to the mip level `level` of the texture, of the layer
    /// `layer` or of every layer.
    ///
    /// A view of slang-rhi keeps the shape of its texture, so the view of one
    /// layer of an array serves only as a target.
    pub(crate) fn part(
        &self,
        _device: &Device,
        _shape: TextureShape,
        level: u32,
        layer: Option<u32>,
    ) -> Result<Self> {
        let mut desc = TextureViewDesc::new().with_mips(level..level + 1);
        if let Some(layer) = layer {
            desc = desc.with_layers(layer..layer + 1);
        }
        let view = self
            .inner
            .view(&desc)
            .map_err(|error| from_rhi(LEVEL, Call::Other, error))?;
        Ok(Self {
            view: Some(view),
            ..self.clone()
        })
    }

    /// Replaces the texels of the mip level `level` of the layer `layer` with
    /// `bytes`, in a submission of its own.
    pub(crate) fn write(
        &self,
        device: &Device,
        _level_layout: &TextureLayout,
        level: u32,
        layer: u32,
        bytes: &[u8],
    ) -> Result<()> {
        let failed = |error| from_rhi(WRITE, Call::Other, error);
        let mut encoder = device.queue().create_command_encoder().map_err(failed)?;
        encoder
            .upload_texture(&self.inner, level, layer, bytes)
            .map_err(failed)?;
        let commands = encoder.finish().map_err(failed)?;
        device.queue().submit([commands]).map_err(failed)
    }

    /// Copies the texels of the mip level `level` of the layer `layer`, whose
    /// layout is `level_layout`, back from the GPU, after the device has
    /// finished every earlier submission.
    pub(crate) fn read(
        &self,
        device: &Device,
        level_layout: &TextureLayout,
        level: u32,
        layer: u32,
    ) -> Result<Vec<u8>> {
        let failed = |error| from_rhi(READ, Call::Other, error);
        let mut bytes = zeros(level_size(level_layout, 0, READ)?, READ)?;
        device.queue().wait_on_host().map_err(failed)?;
        device
            .rhi_device()
            .read_texture_level(&self.inner, level, layer, &mut bytes)
            .map_err(failed)?;
        Ok(bytes)
    }

    /// Returns whether the texture has the usage `COPY_SOURCE`, which a read
    /// needs.
    pub(crate) fn can_copy_from(&self) -> bool {
        self.inner.usage().contains(TextureUsage::COPY_SOURCE)
    }

    /// Returns whether the texture has the usage `SHADER_RESOURCE`, which a
    /// shader needs to sample it.
    pub(crate) fn is_sampleable(&self) -> bool {
        self.inner.usage().contains(TextureUsage::SHADER_RESOURCE)
    }

    /// Returns whether the texture has the usage `RENDER_TARGET` or
    /// `DEPTH_STENCIL`, which a draw needs to draw into it or to test and
    /// write its depths.
    pub(crate) fn is_attachable(&self) -> bool {
        self.inner
            .usage()
            .intersects(TextureUsage::RENDER_TARGET | TextureUsage::DEPTH_STENCIL)
    }

    /// Returns whether a shader can write the texture.
    pub(crate) fn has_storage(&self) -> bool {
        self.inner.usage().contains(TextureUsage::UNORDERED_ACCESS)
    }

    /// Returns whether a sampler can filter the texels of the texture.
    pub(crate) fn is_filterable(&self) -> bool {
        self.filterable
    }

    /// Returns whether [`Texture::write`] can write the texture.
    pub(crate) fn can_copy_to(&self) -> bool {
        self.inner.usage().contains(TextureUsage::COPY_DESTINATION)
    }

    /// Returns the texture that holds the part of the handle.
    pub(super) fn rhi_texture(&self) -> &slang_rhi::Texture {
        &self.inner
    }

    /// Returns the view of the part that the handle covers, or `None` for the
    /// whole texture.
    pub(super) fn rhi_view(&self) -> Option<&TextureView> {
        self.view.as_ref()
    }
}

pub(super) fn to_rhi(format: TextureFormat) -> Format {
    match format {
        TextureFormat::Rgba8Unorm => Format::Rgba8Unorm,
        TextureFormat::Rgba8UnormSrgb => Format::Rgba8UnormSrgb,
        TextureFormat::Bgra8Unorm => Format::Bgra8Unorm,
        TextureFormat::Bgra8UnormSrgb => Format::Bgra8UnormSrgb,
        TextureFormat::Depth32Float => Format::D32Float,
        TextureFormat::R8Unorm => Format::R8Unorm,
        TextureFormat::Rg8Unorm => Format::Rg8Unorm,
        TextureFormat::R16Float => Format::R16Float,
        TextureFormat::Rg16Float => Format::Rg16Float,
        TextureFormat::Rgba16Float => Format::Rgba16Float,
        TextureFormat::R32Float => Format::R32Float,
        TextureFormat::Rg32Float => Format::Rg32Float,
        TextureFormat::Rgba32Float => Format::Rgba32Float,
        TextureFormat::R11G11B10Float => Format::R11G11B10Float,
        TextureFormat::R8Uint => Format::R8Uint,
        TextureFormat::Rgba8Uint => Format::Rgba8Uint,
        TextureFormat::R16Uint => Format::R16Uint,
        TextureFormat::R32Uint => Format::R32Uint,
        TextureFormat::Rg32Uint => Format::Rg32Uint,
        TextureFormat::Rgba32Uint => Format::Rgba32Uint,
        TextureFormat::R32Sint => Format::R32Sint,
        TextureFormat::Rgba32Sint => Format::Rgba32Sint,
    }
}

/// Returns what slango offers of `support`.
fn to_support(support: slang_rhi::FormatSupport) -> FormatSupport {
    [
        (
            slang_rhi::FormatSupport::SHADER_RESOURCE,
            FormatSupport::SAMPLED,
        ),
        (
            slang_rhi::FormatSupport::LINEAR_FILTER,
            FormatSupport::LINEAR_FILTER,
        ),
        (
            slang_rhi::FormatSupport::RENDER_TARGET,
            FormatSupport::RENDER_TARGET,
        ),
        (slang_rhi::FormatSupport::BLEND, FormatSupport::BLEND),
        (
            slang_rhi::FormatSupport::DEPTH_STENCIL,
            FormatSupport::DEPTH_STENCIL,
        ),
        (
            slang_rhi::FormatSupport::UNORDERED_ACCESS,
            FormatSupport::STORAGE,
        ),
    ]
    .into_iter()
    .filter(|(theirs, _)| support.contains(*theirs))
    .map(|(_, ours)| ours)
    .collect()
}

impl Device {
    /// Returns what the device supports of `format`, for `operation`.
    pub(crate) fn format_support(
        &self,
        operation: &'static str,
        format: TextureFormat,
    ) -> Result<FormatSupport> {
        self.rhi_device()
            .format_support(to_rhi(format))
            .map(to_support)
            .map_err(|error| from_rhi(operation, Call::Other, error))
    }
}

fn descriptor(layout: &TextureLayout, usage: TextureUsage) -> TextureDesc {
    let [width, height, _] = layout.extent;
    let format = to_rhi(layout.format);
    match layout.shape {
        TextureShape::D2 => TextureDesc::new([width, height], format, usage),
        TextureShape::D2Array => {
            TextureDesc::new_2d_array([width, height], layout.layers, format, usage)
        }
        TextureShape::D3 => TextureDesc::new_3d(layout.extent, format, usage),
        TextureShape::Cube => TextureDesc::new_cube(width, format, usage),
        TextureShape::CubeArray => {
            TextureDesc::new_cube_array(width, layout.layers / 6, format, usage)
        }
    }
    .with_mip_count(layout.mip_levels)
}

/// Returns the usages of a texture that this crate creates on a device that
/// supports `support` of its format: a colour texture can be sampled and
/// copied in both directions, and drawn into when its shape and the device
/// allow it, and a depth texture is a depth target that a shader can read when
/// the device allows it.
fn usages(layout: &TextureLayout, storage: bool, support: FormatSupport) -> TextureUsage {
    let format = layout.format;
    if format.is_depth() {
        return if support.contains(FormatSupport::SAMPLED) {
            TextureUsage::DEPTH_STENCIL | TextureUsage::SHADER_RESOURCE
        } else {
            TextureUsage::DEPTH_STENCIL
        };
    }
    let mut usages =
        TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE | TextureUsage::COPY_DESTINATION;
    if layout.shape.is_drawable() && format.is_drawable(support) {
        usages |= TextureUsage::RENDER_TARGET;
    }
    if storage {
        usages |= TextureUsage::UNORDERED_ACCESS;
    }
    usages
}

/// Returns the number of bytes of one layer of the mip level `level`, or fails
/// with [`ErrorKind::InvalidArgument`] when the number does not fit a `usize`.
fn level_size(layout: &TextureLayout, level: u32, operation: &'static str) -> Result<usize> {
    let bytes = usize::try_from(layout.format.data().size())
        .ok()
        .and_then(|texel| layout.level_texels(level)?.checked_mul(texel));
    bytes.ok_or_else(|| {
        let [width, height, depth] = layout.level_extent(level);
        Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
            "the texels of a texture of {width} by {height} by {depth} texels do not fit in the memory of the host"
        ))
    })
}

/// Returns `len` bytes of zeros, and fails as [`with_room`] does.
///
/// A room that is dropped at once finds out whether the host has the memory,
/// because only `vec!` takes memory that the allocator already holds as zeros,
/// and it aborts the process when there is none.
fn zeros(len: usize, operation: &'static str) -> Result<Vec<u8>> {
    drop(with_room::<u8>(len, operation)?);
    Ok(vec![0; len])
}

/// Returns `None`, because the backend has every texture that a shader writes.
pub(crate) fn unsupported_storage_texture<P: AsRef<Binding>>(_bindings: &[P]) -> Option<&str> {
    None
}

#[cfg(test)]
mod tests;
