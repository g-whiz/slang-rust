use std::ops::Range;

use super::buffer::read_back;
use super::device::{Device, scoped};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{self, Access, Binding, Resource};
use crate::texture::{
    FormatSupport, TextureFormat, TextureLayout, TextureShape, TextureType, with_room,
};

const CREATE: &str = "create a texture";
const READ: &str = "read a texture";
const WRITE: &str = "write a texture";
const LEVEL: &str = "take a mip level of a texture";

/// The multiple of bytes at which each row of the copy of a texture into a
/// buffer starts.
const ROW_ALIGNMENT: u32 = ::wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

/// The usage that a shader needs to sample a texture, which the errors of
/// the checks name.
pub(crate) const SAMPLE_USAGE: &str = "TEXTURE_BINDING";

/// The usage that a draw needs to draw into a texture or to test and write
/// its depths, which the errors of the checks name.
pub(crate) const TARGET_USAGE: &str = "RENDER_ATTACHMENT";

/// The usage that a read needs, which the errors of the checks name.
pub(crate) const COPY_USAGE: &str = "COPY_SRC";

/// The usage that a write needs, which the errors of the checks name.
pub(crate) const WRITE_USAGE: &str = "COPY_DST";

/// A wgpu texture, which holds the texels of a [`crate::Texture`], with the
/// view of the part of it that the handle covers.
#[derive(Clone)]
pub(crate) struct Texture {
    inner: ::wgpu::Texture,
    view: ::wgpu::TextureView,
    filterable: bool,
}

impl Texture {
    /// Fails with [`ErrorKind::Unsupported`] when `storage` asks for a texture
    /// that a shader writes.
    pub(crate) fn check_storage(storage: bool) -> Result<()> {
        if !storage {
            return Ok(());
        }
        Err(Error::new(ErrorKind::Unsupported, CREATE).with_detail(
            "a texture that a shader writes needs the feature `rhi` of slango".to_owned(),
        ))
    }

    /// Creates the texture of `layout` on a device that supports `support` of
    /// its format, with `level_0` as the texels of level 0 of each layer and
    /// zeros everywhere else, which wgpu writes before the first use.
    pub(crate) fn create(
        device: &Device,
        layout: &TextureLayout,
        _storage: bool,
        support: FormatSupport,
        level_0: Option<&[u8]>,
    ) -> Result<Self> {
        let wgpu_device = device.wgpu_device();
        let (created, error) = scoped(wgpu_device, || {
            let inner = wgpu_device.create_texture(&descriptor(layout, support));
            if let Some(texels) = level_0 {
                write_level(device, &inner, layout, 0, 0, texels);
            }
            Self {
                view: inner.create_view(&view_descriptor(layout.shape, 0..layout.mip_levels, None)),
                inner,
                filterable: layout.format.is_filterable(support),
            }
        });
        match error {
            Some(error) => Err(Error::new(ErrorKind::Backend, CREATE).with_source(error)),
            None => Ok(created),
        }
    }

    /// Returns a handle to the mip level `level` of the texture, of the layer
    /// `layer` or of every layer, as a texture of the shape `shape`.
    pub(crate) fn part(
        &self,
        device: &Device,
        shape: TextureShape,
        level: u32,
        layer: Option<u32>,
    ) -> Result<Self> {
        let (view, error) = scoped(device.wgpu_device(), || {
            self.inner
                .create_view(&view_descriptor(shape, level..level + 1, layer))
        });
        match error {
            Some(error) => Err(Error::new(ErrorKind::Backend, LEVEL).with_source(error)),
            None => Ok(Self {
                view,
                ..self.clone()
            }),
        }
    }

    /// Replaces the texels of the mip level `level` of the layer `layer`, whose
    /// layout is `level_layout`, with `bytes`.
    pub(crate) fn write(
        &self,
        device: &Device,
        level_layout: &TextureLayout,
        level: u32,
        layer: u32,
        bytes: &[u8],
    ) -> Result<()> {
        let one_layer = TextureLayout {
            layers: 1,
            ..*level_layout
        };
        let ((), error) = scoped(device.wgpu_device(), || {
            write_level(device, &self.inner, &one_layer, level, layer, bytes);
        });
        match error {
            Some(error) => Err(Error::new(ErrorKind::Backend, WRITE).with_source(error)),
            None => Ok(()),
        }
    }

    /// Copies the texels of the mip level `level` of the layer `layer`, whose
    /// layout is `level_layout`, back from the GPU, each row without the
    /// padding of the copy.
    pub(crate) fn read(
        &self,
        device: &Device,
        level_layout: &TextureLayout,
        level: u32,
        layer: u32,
    ) -> Result<Vec<u8>> {
        let extent = level_layout.extent;
        let [width, height, depth] = extent;
        let texel = level_layout.format.data().size();
        let layout = ReadLayout::new(extent, texel, ROW_ALIGNMENT).ok_or_else(|| {
            Error::new(ErrorKind::InvalidArgument, READ).with_detail(format!(
                "a texture of {width} by {height} by {depth} texels is larger than a copy can hold"
            ))
        })?;
        let copy = |encoder: &mut ::wgpu::CommandEncoder, staging: &::wgpu::Buffer| {
            encoder.copy_texture_to_buffer(
                ::wgpu::TexelCopyTextureInfo {
                    texture: &self.inner,
                    mip_level: level,
                    origin: ::wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: ::wgpu::TextureAspect::All,
                },
                ::wgpu::TexelCopyBufferInfo {
                    buffer: staging,
                    layout: ::wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(layout.bytes_per_row),
                        rows_per_image: Some(height),
                    },
                },
                ::wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: depth,
                },
            );
        };
        read_back(device, READ, layout.size, copy, |bytes| layout.unpad(bytes))
    }

    /// Returns whether the texture has the usage `COPY_SRC`, which a read
    /// needs.
    pub(crate) fn can_copy_from(&self) -> bool {
        self.inner.usage().contains(::wgpu::TextureUsages::COPY_SRC)
    }

    /// Returns whether the texture has the usage `TEXTURE_BINDING`, which a
    /// shader needs to sample it.
    pub(crate) fn is_sampleable(&self) -> bool {
        self.inner
            .usage()
            .contains(::wgpu::TextureUsages::TEXTURE_BINDING)
    }

    /// Returns whether the texture has the usage `RENDER_ATTACHMENT`, which
    /// a draw needs to draw into it or to test and write its depths.
    pub(crate) fn is_attachable(&self) -> bool {
        self.inner
            .usage()
            .contains(::wgpu::TextureUsages::RENDER_ATTACHMENT)
    }

    /// Returns whether a shader can write the texture, which it never can.
    #[expect(
        clippy::unused_self,
        reason = "the texture of the backend rhi reads its usages, and shared code calls both"
    )]
    pub(crate) fn has_storage(&self) -> bool {
        false
    }

    /// Returns whether a sampler can filter the texels of the texture, or the
    /// results of the comparisons of its depths.
    pub(crate) fn is_filterable(&self) -> bool {
        self.filterable
    }

    /// Returns whether the texture has the usage `COPY_DST`, which a write
    /// needs.
    pub(crate) fn can_copy_to(&self) -> bool {
        self.inner.usage().contains(::wgpu::TextureUsages::COPY_DST)
    }

    pub(super) fn wgpu_view(&self) -> &::wgpu::TextureView {
        &self.view
    }
}

pub(super) fn to_wgpu(format: TextureFormat) -> ::wgpu::TextureFormat {
    match format {
        TextureFormat::Rgba8Unorm => ::wgpu::TextureFormat::Rgba8Unorm,
        TextureFormat::Rgba8UnormSrgb => ::wgpu::TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8Unorm => ::wgpu::TextureFormat::Bgra8Unorm,
        TextureFormat::Bgra8UnormSrgb => ::wgpu::TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Depth32Float => ::wgpu::TextureFormat::Depth32Float,
        TextureFormat::R8Unorm => ::wgpu::TextureFormat::R8Unorm,
        TextureFormat::Rg8Unorm => ::wgpu::TextureFormat::Rg8Unorm,
        TextureFormat::R16Float => ::wgpu::TextureFormat::R16Float,
        TextureFormat::Rg16Float => ::wgpu::TextureFormat::Rg16Float,
        TextureFormat::Rgba16Float => ::wgpu::TextureFormat::Rgba16Float,
        TextureFormat::R32Float => ::wgpu::TextureFormat::R32Float,
        TextureFormat::Rg32Float => ::wgpu::TextureFormat::Rg32Float,
        TextureFormat::Rgba32Float => ::wgpu::TextureFormat::Rgba32Float,
        TextureFormat::R11G11B10Float => ::wgpu::TextureFormat::Rg11b10Ufloat,
        TextureFormat::R8Uint => ::wgpu::TextureFormat::R8Uint,
        TextureFormat::Rgba8Uint => ::wgpu::TextureFormat::Rgba8Uint,
        TextureFormat::R16Uint => ::wgpu::TextureFormat::R16Uint,
        TextureFormat::R32Uint => ::wgpu::TextureFormat::R32Uint,
        TextureFormat::Rg32Uint => ::wgpu::TextureFormat::Rg32Uint,
        TextureFormat::Rgba32Uint => ::wgpu::TextureFormat::Rgba32Uint,
        TextureFormat::R32Sint => ::wgpu::TextureFormat::R32Sint,
        TextureFormat::Rgba32Sint => ::wgpu::TextureFormat::Rgba32Sint,
    }
}

/// Returns the usages of a texture that this crate creates on a device that
/// supports `support` of its format: a colour texture can be sampled and
/// copied in both directions, and drawn into when its shape and the device
/// allow it, and a depth texture is a depth target that a shader can read.
fn usages(layout: &TextureLayout, support: FormatSupport) -> ::wgpu::TextureUsages {
    if layout.format.is_depth() {
        return ::wgpu::TextureUsages::RENDER_ATTACHMENT | ::wgpu::TextureUsages::TEXTURE_BINDING;
    }
    let sampled = ::wgpu::TextureUsages::TEXTURE_BINDING
        | ::wgpu::TextureUsages::COPY_SRC
        | ::wgpu::TextureUsages::COPY_DST;
    if layout.shape.is_drawable() && layout.format.is_drawable(support) {
        sampled | ::wgpu::TextureUsages::RENDER_ATTACHMENT
    } else {
        sampled
    }
}

fn descriptor(
    layout: &TextureLayout,
    support: FormatSupport,
) -> ::wgpu::TextureDescriptor<'static> {
    ::wgpu::TextureDescriptor {
        label: Some("slango texture"),
        size: extent(layout),
        mip_level_count: layout.mip_levels,
        sample_count: 1,
        dimension: match layout.shape {
            TextureShape::D3 => ::wgpu::TextureDimension::D3,
            TextureShape::D2
            | TextureShape::D2Array
            | TextureShape::Cube
            | TextureShape::CubeArray => ::wgpu::TextureDimension::D2,
        },
        format: to_wgpu(layout.format),
        usage: usages(layout, support),
        view_formats: &[],
    }
}

/// Returns the extent of `layout` for wgpu, whose last number is the depth of
/// a three-dimensional texture and the number of layers of every other one.
fn extent(layout: &TextureLayout) -> ::wgpu::Extent3d {
    let [width, height, depth] = layout.extent;
    ::wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: depth * layout.layers,
    }
}

/// Returns the dimension of the view that a shader reads as a texture of the
/// shape `shape`.
pub(super) fn view_dimension(shape: TextureShape) -> ::wgpu::TextureViewDimension {
    match shape {
        TextureShape::D2 => ::wgpu::TextureViewDimension::D2,
        TextureShape::D2Array => ::wgpu::TextureViewDimension::D2Array,
        TextureShape::D3 => ::wgpu::TextureViewDimension::D3,
        TextureShape::Cube => ::wgpu::TextureViewDimension::Cube,
        TextureShape::CubeArray => ::wgpu::TextureViewDimension::CubeArray,
    }
}

fn view_descriptor(
    shape: TextureShape,
    levels: Range<u32>,
    layer: Option<u32>,
) -> ::wgpu::TextureViewDescriptor<'static> {
    ::wgpu::TextureViewDescriptor {
        label: Some("slango texture view"),
        dimension: Some(view_dimension(shape)),
        base_mip_level: levels.start,
        mip_level_count: Some(levels.end - levels.start),
        base_array_layer: layer.unwrap_or(0),
        array_layer_count: layer.map(|_| 1),
        ..::wgpu::TextureViewDescriptor::default()
    }
}

/// Writes `bytes`, the texels of every layer of `layout`, into the mip level
/// `level` of `texture`, from the layer `layer`.
fn write_level(
    device: &Device,
    texture: &::wgpu::Texture,
    layout: &TextureLayout,
    level: u32,
    layer: u32,
    bytes: &[u8],
) {
    let [width, height, _] = layout.extent;
    device.wgpu_queue().write_texture(
        ::wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: level,
            origin: ::wgpu::Origin3d {
                x: 0,
                y: 0,
                z: layer,
            },
            aspect: ::wgpu::TextureAspect::All,
        },
        bytes,
        ::wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * layout.format.data().size()),
            rows_per_image: Some(height),
        },
        extent(layout),
    );
}

impl Device {
    /// Returns what the device supports of `format`, which wgpu knows without
    /// a call that can fail.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "slang-rhi can fail to answer, and shared code calls both backends"
    )]
    pub(crate) fn format_support(
        &self,
        _operation: &'static str,
        format: TextureFormat,
    ) -> Result<FormatSupport> {
        Ok(support(format, self.wgpu_device().features()))
    }
}

/// Returns what a device with `features` supports of `format`, without the use
/// as a texture that a shader writes, which the backend does not offer. wgpu
/// reads a depth format with a comparison, and filters the results for every
/// depth format.
fn support(format: TextureFormat, features: ::wgpu::Features) -> FormatSupport {
    let ::wgpu::TextureFormatFeatures {
        allowed_usages,
        flags,
    } = to_wgpu(format).guaranteed_format_features(features);
    let attachment = allowed_usages.contains(::wgpu::TextureUsages::RENDER_ATTACHMENT);
    [
        (
            FormatSupport::SAMPLED,
            allowed_usages.contains(::wgpu::TextureUsages::TEXTURE_BINDING),
        ),
        (
            FormatSupport::LINEAR_FILTER,
            format.is_depth() || flags.contains(::wgpu::TextureFormatFeatureFlags::FILTERABLE),
        ),
        (
            FormatSupport::RENDER_TARGET,
            attachment && !format.is_depth(),
        ),
        (
            FormatSupport::BLEND,
            attachment && flags.contains(::wgpu::TextureFormatFeatureFlags::BLENDABLE),
        ),
        (FormatSupport::DEPTH_STENCIL, format.is_depth()),
    ]
    .into_iter()
    .filter(|(_, supported)| *supported)
    .map(|(flag, _)| flag)
    .collect()
}

/// The layout of the copy of one mip level of one layer of a texture into a
/// buffer: the backend needs each row of the copy to start at a multiple of an
/// alignment, so a row of the copy is the row of the texture padded to that
/// multiple.
#[derive(Debug, PartialEq, Eq)]
struct ReadLayout {
    /// The bytes of the texels of one row.
    row: usize,
    /// The bytes of one row of the copy, which are `bytes_per_row`.
    padded_row: usize,
    /// The bytes of the texels of every row.
    texels: usize,
    bytes_per_row: u32,
    size: u64,
}

impl ReadLayout {
    /// Returns the layout of `extent` texels of `texel` bytes each.
    fn new(extent: [u32; 3], texel: u32, alignment: u32) -> Option<Self> {
        let [width, height, depth] = extent;
        let row = width.checked_mul(texel)?;
        let rows = height.checked_mul(depth)?;
        let bytes_per_row = row.checked_next_multiple_of(alignment)?;
        let row = usize::try_from(row).ok()?;
        Some(Self {
            row,
            padded_row: usize::try_from(bytes_per_row).ok()?,
            texels: row.checked_mul(usize::try_from(rows).ok()?)?,
            bytes_per_row,
            size: u64::from(bytes_per_row).checked_mul(u64::from(rows))?,
        })
    }

    /// Returns the bytes of the texels of a copy, without the padding of each
    /// row, and fails when the host has no memory for the texels.
    fn unpad(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let mut texels = with_room(self.texels, READ)?;
        for padded in bytes.chunks_exact(self.padded_row) {
            texels.extend_from_slice(&padded[..self.row]);
        }
        Ok(texels)
    }
}

/// Returns the path of the first texture of `bindings` that its entry point
/// uses and that the shader can write, which the backend does not offer, or
/// `None` when it uses none.
pub(crate) fn unsupported_storage_texture<P: AsRef<Binding>>(bindings: &[P]) -> Option<&str> {
    layout::used(bindings, |resource| {
        matches!(
            resource,
            Resource::Texture(TextureType {
                access: Access::ReadWrite,
                ..
            })
        )
    })
}

#[cfg(feature = "unstable-wgpu-30")]
mod interop;
#[cfg(test)]
mod tests;
