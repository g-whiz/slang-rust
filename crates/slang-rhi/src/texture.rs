use std::ffi::c_void;
use std::ptr::{self, NonNull};

use slang_rhi_sys::{IDevice, ITexture, ITextureView, SubresourceData};

use crate::device::{Device, DeviceType, TextureLimits, within_limit};
use crate::error::{self, Error, Operation, Result};
use crate::format::{Format, FormatSupport};
use crate::guard;
use crate::native::check_shares_memory;
use crate::owned::Owned;
use crate::texture_access::Subresources;

bitflags::bitflags! {
    /// The ways in which a texture is used, which a caller combines with `|`.
    ///
    /// slang-rhi creates the texture with the access that these uses need,
    /// and the crate checks each use of a texture against them. A texture
    /// needs at least one use. A texture of a colour format cannot have
    /// [`TextureUsage::DEPTH_STENCIL`], and a texture of
    /// [`Format::D32Float`] has that use, alone or with
    /// [`TextureUsage::SHADER_RESOURCE`].
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::TextureUsage;
    ///
    /// let usage = TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE;
    /// assert!(usage.contains(TextureUsage::COPY_SOURCE));
    /// ```
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct TextureUsage: u32 {
        /// A shader samples or reads the texture.
        const SHADER_RESOURCE = 1;
        /// A shader reads and writes the texture through a parameter such as
        /// a `RWTexture2D`.
        const UNORDERED_ACCESS = 1 << 1;
        /// A render pass draws into the texture as its colour target.
        const RENDER_TARGET = 1 << 2;
        /// A render pass uses the texture as its depth target.
        const DEPTH_STENCIL = 1 << 3;
        /// The texture is the source of a copy, such as that of
        /// [`Device::read_texture`].
        const COPY_SOURCE = 1 << 5;
        /// The texture is the destination of a copy, such as that of
        /// [`CommandEncoder::upload_texture`](crate::CommandEncoder::upload_texture).
        const COPY_DESTINATION = 1 << 6;
        /// Another graphics or compute API can use the memory of the texture
        /// through the handle that [`Texture::export_shared_handle`] returns.
        /// A device of the type [`DeviceType::Cuda`] creates no texture with
        /// this use.
        const SHARED = 1 << 10;
    }
}

/// The shape of a texture, which is also the shape of the shader parameter
/// that takes it.
///
/// The enumeration is non-exhaustive, so a later version can add shapes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Texture::dimension`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextureDimension {
    /// A two-dimensional texture, for a parameter such as a `Texture2D` or a
    /// `RWTexture2D`.
    D2,
    /// An array of two-dimensional layers, for a parameter such as a
    /// `Texture2DArray` or a `RWTexture2DArray`.
    D2Array,
    /// A three-dimensional texture, for a parameter such as a `Texture3D` or a
    /// `RWTexture3D`.
    D3,
    /// The six square faces of a cube, for a `TextureCube`.
    Cube,
    /// An array of cubes, for a `TextureCubeArray`.
    CubeArray,
}

/// The number of layers of one cube.
pub(crate) const CUBE_FACES: u32 = 6;

impl TextureDimension {
    /// Returns whether the texture consists of cubes.
    pub(crate) fn is_cube(self) -> bool {
        matches!(self, Self::Cube | Self::CubeArray)
    }

    fn to_raw(self) -> slang_rhi_sys::TextureType {
        match self {
            Self::D2 => slang_rhi_sys::TextureType::Texture2D,
            Self::D2Array => slang_rhi_sys::TextureType::Texture2DArray,
            Self::D3 => slang_rhi_sys::TextureType::Texture3D,
            Self::Cube => slang_rhi_sys::TextureType::TextureCube,
            Self::CubeArray => slang_rhi_sys::TextureType::TextureCubeArray,
        }
    }
}

/// The number of mip levels that a description asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MipCount {
    Exactly(u32),
    /// Every level down to one texel.
    Full,
}

/// The description of a texture that [`Device::create_texture`] and
/// [`Device::create_texture_with_data`] create, with one sample for each
/// texel.
///
/// [`TextureDesc::new`] describes a two-dimensional texture, and the other
/// constructors describe the other shapes of [`TextureDimension`]. A texture
/// has one mip level unless [`TextureDesc::with_mip_count`] or
/// [`TextureDesc::with_full_mip_chain`] asks for more. Each mip level has
/// half the size of the level before it along each axis, rounded down, and at
/// least one texel.
///
/// # Examples
///
/// This example describes a texture of 64 by 32 texels that a render pass
/// draws into and the program reads back, and a cube with all its mip levels
/// that a shader reads:
///
/// ```
/// use slang_rhi::{Format, TextureDesc, TextureUsage};
///
/// let target = TextureDesc::new(
///     [64, 32],
///     Format::Rgba8Unorm,
///     TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE,
/// );
/// let sky = TextureDesc::new_cube(256, Format::Rgba16Float, TextureUsage::SHADER_RESOURCE)
///     .with_full_mip_chain();
/// assert_ne!(target, sky);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureDesc {
    dimension: TextureDimension,
    extent: [u32; 3],
    /// The number of layers of an array, or of cubes of an array of cubes, and
    /// 1 for every other shape.
    array_length: u32,
    mips: MipCount,
    format: Format,
    usage: TextureUsage,
}

impl TextureDesc {
    /// Creates the description of a two-dimensional texture of `size` texels,
    /// the width and the height, of the format `format` with the uses
    /// `usage`.
    ///
    /// # Examples
    ///
    /// See the example of [`TextureDesc`].
    #[must_use]
    pub fn new(size: [u32; 2], format: Format, usage: TextureUsage) -> Self {
        let [width, height] = size;
        Self {
            dimension: TextureDimension::D2,
            extent: [width, height, 1],
            array_length: 1,
            mips: MipCount::Exactly(1),
            format,
            usage,
        }
    }

    /// Creates the description of an array of `layers` two-dimensional layers
    /// of `size` texels each.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Format, TextureDesc, TextureUsage};
    ///
    /// let desc = TextureDesc::new_2d_array(
    ///     [128, 128],
    ///     8,
    ///     Format::Rgba8UnormSrgb,
    ///     TextureUsage::SHADER_RESOURCE,
    /// );
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn new_2d_array(size: [u32; 2], layers: u32, format: Format, usage: TextureUsage) -> Self {
        Self {
            dimension: TextureDimension::D2Array,
            array_length: layers,
            ..Self::new(size, format, usage)
        }
    }

    /// Creates the description of a three-dimensional texture of `size`
    /// texels, the width, the height, and the depth.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Format, TextureDesc, TextureUsage};
    ///
    /// let desc = TextureDesc::new_3d(
    ///     [64, 64, 32],
    ///     Format::R16Float,
    ///     TextureUsage::SHADER_RESOURCE | TextureUsage::UNORDERED_ACCESS,
    /// );
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn new_3d(size: [u32; 3], format: Format, usage: TextureUsage) -> Self {
        Self {
            dimension: TextureDimension::D3,
            extent: size,
            ..Self::new([1, 1], format, usage)
        }
    }

    /// Creates the description of a cube, whose six faces have `edge` by
    /// `edge` texels each.
    ///
    /// The faces are the layers 0 to 5, in the order +x, -x, +y, -y, +z, and
    /// -z of the direction with which a shader samples the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`TextureDesc`].
    #[must_use]
    pub fn new_cube(edge: u32, format: Format, usage: TextureUsage) -> Self {
        Self {
            dimension: TextureDimension::Cube,
            ..Self::new([edge, edge], format, usage)
        }
    }

    /// Creates the description of an array of `cubes` cubes, whose faces have
    /// `edge` by `edge` texels each.
    ///
    /// Each cube takes six layers in the order of [`TextureDesc::new_cube`].
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Format, TextureDesc, TextureUsage};
    ///
    /// let desc = TextureDesc::new_cube_array(
    ///     32,
    ///     4,
    ///     Format::R11G11B10Float,
    ///     TextureUsage::SHADER_RESOURCE,
    /// );
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn new_cube_array(edge: u32, cubes: u32, format: Format, usage: TextureUsage) -> Self {
        Self {
            dimension: TextureDimension::CubeArray,
            array_length: cubes,
            ..Self::new([edge, edge], format, usage)
        }
    }

    /// Returns a copy with `count` mip levels.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Format, TextureDesc, TextureUsage};
    ///
    /// let desc = TextureDesc::new([64, 64], Format::R32Float, TextureUsage::SHADER_RESOURCE)
    ///     .with_mip_count(3);
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn with_mip_count(self, count: u32) -> Self {
        Self {
            mips: MipCount::Exactly(count),
            ..self
        }
    }

    /// Returns a copy with every mip level down to the one of a single texel.
    ///
    /// # Examples
    ///
    /// See the example of [`TextureDesc`].
    #[must_use]
    pub fn with_full_mip_chain(self) -> Self {
        Self {
            mips: MipCount::Full,
            ..self
        }
    }

    /// Returns the number of mip levels down to the one of a single texel,
    /// which is 0 for a texture without a texel.
    fn full_mip_count(self) -> u32 {
        let largest = self.extent.into_iter().fold(0, u32::max);
        largest.bit_width()
    }

    fn mip_count(self) -> u32 {
        match self.mips {
            MipCount::Exactly(count) => count,
            MipCount::Full => self.full_mip_count(),
        }
    }

    /// Returns the number of layers, six for each cube, or `None` when it does
    /// not fit a `u32`.
    fn layer_count(self) -> Option<u32> {
        if self.dimension.is_cube() {
            self.array_length.checked_mul(CUBE_FACES)
        } else {
            Some(self.array_length)
        }
    }

    /// Returns the size in texels of the mip level `mip`, or `None` when the
    /// texture has no such level.
    fn mip_extent(self, mip: u32) -> Option<[u32; 3]> {
        (mip < self.mip_count()).then(|| {
            self.extent
                .map(|texels| texels.checked_shr(mip).unwrap_or(0).max(1))
        })
    }

    /// Returns the sizes of the data of one layer of the mip level `mip`, whose
    /// rows and slices follow each other without padding, or `None` when the
    /// texture has no such level or a size does not fit memory.
    fn packed(self, mip: u32) -> Option<PackedLayout> {
        let extent = self.mip_extent(mip)?;
        let [width, height, depth] = extent.map(usize::try_from);
        let texel = usize::try_from(self.format.texel_size()).ok()?;
        let row = width.ok()?.checked_mul(texel)?;
        let slice = row.checked_mul(height.ok()?)?;
        let size = slice.checked_mul(depth.ok()?)?;
        isize::try_from(size).ok()?;
        Some(PackedLayout {
            extent,
            row,
            slice,
            size,
        })
    }

    /// Returns the raw descriptor, with every field that this description
    /// does not choose at the default of the header.
    fn to_raw(self) -> Result<slang_rhi_sys::TextureDesc> {
        let usage = i32::try_from(self.usage.bits()).map_err(|_overflow| {
            Error::invalid(
                Operation::CreateTexture,
                "the usage flags do not fit slang-rhi",
            )
        })?;
        let [width, height, depth] = self.extent;
        Ok(slang_rhi_sys::TextureDesc {
            structType: slang_rhi_sys::StructType::TextureDesc,
            next: ptr::null(),
            r#type: self.dimension.to_raw(),
            size: slang_rhi_sys::Extent3D {
                width,
                height,
                depth,
            },
            arrayLength: self.array_length,
            mipCount: self.mip_count(),
            format: self.format.to_raw(),
            sampleCount: 1,
            sampleQuality: 0,
            memoryType: slang_rhi_sys::MemoryType::DeviceLocal,
            usage: slang_rhi_sys::TextureUsage(usage),
            defaultState: slang_rhi_sys::ResourceState::Undefined,
            optimalClearValue: ptr::null(),
            sampler: ptr::null_mut(),
            heap: ptr::null_mut(),
            heapOffset: 0,
            label: ptr::null(),
        })
    }
}

/// The sizes of the data of one layer of one mip level, whose rows and slices
/// follow each other without padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PackedLayout {
    pub(crate) extent: [u32; 3],
    /// The number of bytes of a row.
    pub(crate) row: usize,
    /// The number of bytes of the rows of one slice.
    slice: usize,
    /// The number of bytes of every slice.
    size: usize,
}

impl PackedLayout {
    /// Checks that `len` bytes, which `what` names, hold every texel of the
    /// layer.
    fn check_len(&self, len: usize, what: &str, operation: Operation) -> Result<()> {
        if len == self.size {
            return Ok(());
        }
        let [width, height, depth] = self.extent;
        Err(Error::invalid(
            operation,
            format!(
                "{what} has {len} bytes, and {width} by {height} by {depth} texels need {}",
                self.size
            ),
        ))
    }

    /// Returns the raw record of `data`, which has the length of the layout.
    pub(crate) fn subresource_data(&self, data: &[u8]) -> SubresourceData {
        SubresourceData {
            data: data.as_ptr().cast::<c_void>(),
            rowPitch: self.row,
            slicePitch: self.slice,
        }
    }
}

/// Checks that a description has a size and a number of layers within
/// `limits`, a number of mip levels that its size allows, at least one use, no
/// bit of a use that this crate does not define, and the uses that its format
/// and its shape allow.
fn check_desc(desc: &TextureDesc, limits: TextureLimits) -> Result<()> {
    let invalid = |detail: String| Err(Error::invalid(Operation::CreateTexture, detail));
    let [width, height, depth] = desc.extent;
    if desc.extent.contains(&0) {
        return invalid(format!(
            "the texture of {width} by {height} by {depth} texels has no texel"
        ));
    }
    let max_dimension = match desc.dimension {
        TextureDimension::D2 | TextureDimension::D2Array => limits.dimension_2d,
        TextureDimension::D3 => limits.dimension_3d,
        TextureDimension::Cube | TextureDimension::CubeArray => limits.dimension_cube,
    };
    if desc
        .extent
        .iter()
        .any(|texels| !within_limit(u64::from(*texels), u64::from(max_dimension)))
    {
        return invalid(format!(
            "the texture of {width} by {height} by {depth} texels is larger than the {max_dimension} texels along an axis that the device allows for the shape {:?}",
            desc.dimension
        ));
    }
    match desc.layer_count() {
        Some(0) => return invalid(String::from("the texture has no layer")),
        Some(layers) if within_limit(u64::from(layers), u64::from(limits.layers)) => {}
        _ => {
            return invalid(format!(
                "an array of the length {} has more than the {} layers that the device allows",
                desc.array_length, limits.layers
            ));
        }
    }
    let full = desc.full_mip_count();
    if !(1..=full).contains(&desc.mip_count()) {
        return invalid(format!(
            "the texture of {width} by {height} by {depth} texels has from 1 to {full} mip levels, and not {}",
            desc.mip_count()
        ));
    }
    check_usage(desc)
}

/// Checks that a description has at least one use, no bit of a use that this
/// crate does not define, and the uses that its format and its shape allow.
fn check_usage(desc: &TextureDesc) -> Result<()> {
    let invalid = |detail: String| Err(Error::invalid(Operation::CreateTexture, detail));
    if desc.usage.is_empty() {
        return invalid(String::from("the texture has no use"));
    }
    let unknown = desc.usage.bits() & !TextureUsage::all().bits();
    if unknown != 0 {
        return invalid(format!(
            "the uses of the texture hold the unknown bits {unknown:#x}"
        ));
    }
    if desc.format.is_depth() {
        if desc.usage.difference(TextureUsage::SHADER_RESOURCE) != TextureUsage::DEPTH_STENCIL {
            return invalid(format!(
                "a texture of the depth format {:?} has the use DEPTH_STENCIL and no other than SHADER_RESOURCE beside it",
                desc.format
            ));
        }
        if desc.dimension != TextureDimension::D2 || desc.mip_count() != 1 {
            return invalid(format!(
                "a texture of the depth format {:?} is two-dimensional with one mip level",
                desc.format
            ));
        }
        return Ok(());
    }
    if desc.usage.contains(TextureUsage::DEPTH_STENCIL) {
        return invalid(format!(
            "a texture of the colour format {:?} cannot have the use DEPTH_STENCIL",
            desc.format
        ));
    }
    if desc.usage.contains(TextureUsage::RENDER_TARGET) {
        if desc.format.is_integer() {
            return invalid(format!(
                "a texture of the format {:?} of integers cannot have the use RENDER_TARGET",
                desc.format
            ));
        }
        if !matches!(
            desc.dimension,
            TextureDimension::D2 | TextureDimension::D2Array
        ) {
            return invalid(format!(
                "a texture of the shape {:?} cannot have the use RENDER_TARGET",
                desc.dimension
            ));
        }
    }
    Ok(())
}

/// Checks that a device of the type `device_type` offers the texture of the
/// description `desc`.
///
/// On CUDA, slang-rhi gives the texture object of a texture a largest level
/// of detail of 0, so a shader reads only the first mip level.
fn check_offered(desc: &TextureDesc, device_type: DeviceType) -> Result<()> {
    if device_type == DeviceType::Cuda && desc.mip_count() > 1 {
        Err(Error::unsupported(
            Operation::CreateTexture,
            "a device of the type Cuda offers no texture with more than one mip level",
        ))
    } else {
        Ok(())
    }
}

/// Checks that `data`, one entry for each mip level of each layer, holds every
/// texel of a texture of the valid description `desc`, and returns the raw
/// record of each entry.
///
/// The records point into the slices of `data`.
fn check_initial(desc: &TextureDesc, data: &[&[u8]]) -> Result<Vec<SubresourceData>> {
    let operation = Operation::CreateTexture;
    if desc.format.is_depth() {
        return Err(Error::invalid(
            operation,
            "a texture of a depth format takes no initial data",
        ));
    }
    let mips = desc.mip_count();
    let layers = desc.layer_count().unwrap_or(0);
    let count = u64::from(mips) * u64::from(layers);
    if u64::try_from(data.len()) != Ok(count) {
        return Err(Error::invalid(
            operation,
            format!(
                "the initial data has {} parts, and {mips} mip levels of {layers} layers need {count}",
                data.len()
            ),
        ));
    }
    (0..layers)
        .flat_map(|_| 0..mips)
        .zip(data)
        .map(|(mip, data)| {
            let layout = packed(desc, mip, operation)?;
            layout.check_len(
                data.len(),
                &format!("the initial data of the mip level {mip}"),
                operation,
            )?;
            Ok(layout.subresource_data(data))
        })
        .collect()
}

/// Returns the sizes of the data of one layer of the mip level `mip`, a level
/// that `desc` has.
fn packed(desc: &TextureDesc, mip: u32, operation: Operation) -> Result<PackedLayout> {
    desc.packed(mip).ok_or_else(|| {
        Error::invalid(
            operation,
            format!("the data of the mip level {mip} does not fit memory"),
        )
    })
}

/// Checks that a device whose support of the format `format` is `support` can
/// create a texture of that format with the uses `usage`, where `device_type`
/// is the type of the device.
///
/// Direct3D 12 requires every device to support the depth format, and slang-rhi
/// does not report it there. No format is a render target on CUDA, where no
/// call uses a texture as one.
fn check_support(
    device_type: DeviceType,
    format: Format,
    usage: TextureUsage,
    support: FormatSupport,
) -> Result<()> {
    if device_type == DeviceType::Vulkan
        && usage.contains(TextureUsage::DEPTH_STENCIL)
        && !support.contains(FormatSupport::DEPTH_STENCIL)
    {
        return Err(Error::invalid(
            Operation::CreateTexture,
            format!("the device does not support the format {format:?} as a depth target"),
        ));
    }
    let missing = [
        (TextureUsage::SHADER_RESOURCE, FormatSupport::SAMPLED),
        (TextureUsage::UNORDERED_ACCESS, FormatSupport::STORAGE),
        (TextureUsage::RENDER_TARGET, FormatSupport::RENDER_TARGET),
    ]
    .into_iter()
    .filter(|(used, _)| !(device_type == DeviceType::Cuda && *used == TextureUsage::RENDER_TARGET))
    .find(|(used, needed)| usage.contains(*used) && !support.contains(*needed));
    match missing {
        None => Ok(()),
        Some((used, _)) => Err(Error::unsupported(
            Operation::CreateTexture,
            format!(
                "the device does not support a texture of the format {format:?} with the use {used:?}"
            ),
        )),
    }
}

/// Checks that a texture of the description `desc` has the mip level `mip` and
/// the layer `layer`, and that `len` bytes, which `what` names, hold every
/// texel of them, and returns the sizes of the data.
pub(crate) fn check_level(
    desc: &TextureDesc,
    (mip, layer): (u32, u32),
    (len, what): (usize, &str),
    operation: Operation,
) -> Result<PackedLayout> {
    let layers = desc.layer_count().unwrap_or(0);
    if mip >= desc.mip_count() || layer >= layers {
        return Err(Error::invalid(
            operation,
            format!(
                "the texture has {} mip levels and {layers} layers, and not the mip level {mip} of the layer {layer}",
                desc.mip_count()
            ),
        ));
    }
    let layout = packed(desc, mip, operation)?;
    layout.check_len(len, what, operation)?;
    Ok(layout)
}

/// Checks that the texels of a texture of the description `desc` can be read
/// back.
fn check_readable(desc: &TextureDesc) -> Result<()> {
    let invalid = |detail: String| Err(Error::invalid(Operation::ReadTexture, detail));
    if desc.format.is_depth() {
        return invalid(format!(
            "a texture of the depth format {:?} cannot be read back",
            desc.format
        ));
    }
    if !desc.usage.contains(TextureUsage::COPY_SOURCE) {
        return invalid(String::from(
            "the texture does not have the use COPY_SOURCE",
        ));
    }
    Ok(())
}

/// Checks that a texture of the description `desc` has one mip level and one
/// layer, which one slice of initial data fills.
fn check_single(desc: &TextureDesc) -> Result<()> {
    if desc.mip_count() == 1 && desc.layer_count() == Some(1) {
        Ok(())
    } else {
        Err(Error::invalid(
            Operation::CreateTexture,
            format!(
                "the data covers one mip level of one layer, and the texture has {} mip levels of {} layers, which Device::create_texture_with_data fills",
                desc.mip_count(),
                desc.layer_count().unwrap_or(0)
            ),
        ))
    }
}

/// Copies the rows of one layer of a mip level with the sizes `packed` from
/// `staged`, whose rows and slices are `layout.rowPitch` and
/// `layout.slicePitch` bytes apart, into `out`, whose rows and slices follow
/// each other without padding.
///
/// Returns an error of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed)
/// when the layout that slang-rhi reported does not describe the texture or
/// does not fit `staged`.
fn copy_rows(
    layout: &slang_rhi_sys::SubresourceLayout,
    packed: &PackedLayout,
    staged: &[u8],
    out: &mut [u8],
) -> Result<()> {
    let failed = || {
        Error::failed(
            Operation::ReadTexture,
            "slang-rhi reported a layout that does not describe the texture",
        )
    };
    let size = &layout.size;
    if [size.width, size.height, size.depth] != packed.extent
        || layout.rowPitch < packed.row
        || layout.slicePitch < packed.slice
        || packed.row == 0
    {
        return Err(failed());
    }
    for (slice, target) in out.chunks_exact_mut(packed.slice).enumerate() {
        let slice = slice.checked_mul(layout.slicePitch).ok_or_else(failed)?;
        for (row, target) in target.chunks_exact_mut(packed.row).enumerate() {
            let source = row
                .checked_mul(layout.rowPitch)
                .and_then(|row| slice.checked_add(row))
                .and_then(|start| staged.get(start..start.checked_add(packed.row)?))
                .ok_or_else(failed)?;
            target.copy_from_slice(source);
        }
    }
    Ok(())
}

/// A texture of a device, of one of the shapes of [`TextureDimension`], with
/// one or more mip levels and one sample for each texel.
///
/// Create one with [`Device::create_texture`] or
/// [`Device::create_texture_with_data`], bind it to a shader with
/// [`ShaderObject::set_texture`](crate::ShaderObject::set_texture), draw into
/// it in a render pass with
/// [`CommandEncoder::render_pass`](crate::CommandEncoder::render_pass), fill
/// it with [`CommandEncoder::upload_texture`](crate::CommandEncoder::upload_texture),
/// and read it back with [`Device::read_texture`] or
/// [`Device::read_texture_level`]. [`Texture::view`] names a part of its mip
/// levels and layers. A texture holds its [`Device`], so the device lives at
/// least as long as the texture.
///
/// [`Clone`] returns another handle to the same texture, which adds a
/// reference to it in slang-rhi.
///
/// A texture is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`Device::create_texture`].
///
/// A texture cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Texture>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Texture>();
/// ```
#[derive(Clone, Debug)]
pub struct Texture {
    view: Owned<ITextureView>,
    raw: Owned<ITexture>,
    device: Device,
    desc: TextureDesc,
    has_initial_data: bool,
    /// Whether the device blends the texels of the format.
    filterable: bool,
}

impl Texture {
    /// Wraps the texture `raw` of the device `device`, which has the
    /// description `desc`, was created without initial data, and has a format
    /// of which the device supports `support`, with an error of the operation
    /// `operation` when slang-rhi creates no view of it.
    pub(crate) fn of_image(
        raw: Owned<ITexture>,
        device: &Device,
        desc: TextureDesc,
        support: FormatSupport,
        operation: Operation,
    ) -> Result<Self> {
        let texture = raw.as_ptr();
        let mut view: *mut ITextureView = ptr::null_mut();
        let result = guard::call("ITexture::getDefaultView", || {
            // SAFETY: `texture` is live while `raw` lives, and `view` is a
            // live out-pointer.
            unsafe { ITexture::getDefaultView(texture, &raw mut view) }
        });
        error::check(operation, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the default view
        // with one reference added for the caller.
        let view = unsafe { Owned::adopt(view) }.ok_or_else(|| Error::null(operation))?;
        Ok(Self {
            view,
            raw,
            device: device.clone(),
            desc,
            has_initial_data: false,
            filterable: support.contains(FormatSupport::LINEAR_FILTER),
        })
    }

    /// Returns the width and the height of the first mip level in texels.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_texture`].
    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        let [width, height, _] = self.desc.extent;
        [width, height]
    }

    /// Returns the shape of the texture.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Texture, TextureDimension};
    ///
    /// fn describe(texture: &Texture) -> String {
    ///     let [width, height, depth] = texture.extent();
    ///     match texture.dimension() {
    ///         TextureDimension::D3 => format!("{width} by {height} by {depth} texels"),
    ///         _ => format!(
    ///             "{} layers of {width} by {height} texels with {} mip levels",
    ///             texture.layer_count(),
    ///             texture.mip_count()
    ///         ),
    ///     }
    /// }
    /// # let _ = describe;
    /// ```
    #[must_use]
    pub fn dimension(&self) -> TextureDimension {
        self.desc.dimension
    }

    /// Returns the width, the height, and the depth of the first mip level in
    /// texels, where the depth is 1 for every shape but
    /// [`TextureDimension::D3`].
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::dimension`].
    #[must_use]
    pub fn extent(&self) -> [u32; 3] {
        self.desc.extent
    }

    /// Returns the number of layers of the texture, which is six for each cube
    /// and 1 for a texture that is neither an array nor a cube.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::dimension`].
    #[must_use]
    pub fn layer_count(&self) -> u32 {
        self.desc.layer_count().unwrap_or(0)
    }

    /// Returns the number of mip levels of the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::dimension`].
    #[must_use]
    pub fn mip_count(&self) -> u32 {
        self.desc.mip_count()
    }

    /// Returns the width, the height, and the depth in texels of the mip level
    /// `mip`, or `None` when the texture has no such level.
    ///
    /// # Examples
    ///
    /// This example prints the size of each mip level:
    ///
    /// ```
    /// use slang_rhi::Texture;
    ///
    /// fn print_levels(texture: &Texture) {
    ///     for (mip, extent) in (0..).map_while(|mip| Some((mip, texture.mip_extent(mip)?))) {
    ///         println!("level {mip}: {extent:?}");
    ///     }
    /// }
    /// # let _ = print_levels;
    /// ```
    #[must_use]
    pub fn mip_extent(&self, mip: u32) -> Option<[u32; 3]> {
        self.desc.mip_extent(mip)
    }

    /// Returns the format of the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_texture`].
    #[must_use]
    pub fn format(&self) -> Format {
        self.desc.format
    }

    /// Returns the uses of the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_texture`].
    #[must_use]
    pub fn usage(&self) -> TextureUsage {
        self.desc.usage
    }

    /// Returns whether the texture belongs to `device`, the same open device
    /// and not only another one on the same adapter.
    ///
    /// A device refuses every texture of another one.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::is_of`](crate::Buffer::is_of), which asks
    /// the same of a buffer.
    #[must_use]
    pub fn is_of(&self, device: &Device) -> bool {
        self.device_ptr() == device.as_non_null()
    }

    pub(crate) fn as_non_null(&self) -> NonNull<ITexture> {
        self.raw.as_non_null()
    }

    /// Returns the default view of the texture, which covers all of it.
    pub(crate) fn default_view(&self) -> NonNull<ITextureView> {
        self.view.as_non_null()
    }

    /// Returns every mip level and every layer of the texture.
    pub(crate) fn subresources(&self) -> Subresources {
        Subresources {
            mip: 0,
            mip_count: self.mip_count(),
            layer: 0,
            layer_count: self.layer_count(),
        }
    }

    pub(crate) fn desc(&self) -> &TextureDesc {
        &self.desc
    }

    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    /// Returns whether the device blends the texels of the format.
    pub(crate) fn filterable(&self) -> bool {
        self.filterable
    }

    pub(crate) fn device_ptr(&self) -> NonNull<IDevice> {
        self.device.as_non_null()
    }

    pub(crate) fn device_type(&self) -> DeviceType {
        self.device.info().device_type()
    }

    /// Returns the raw descriptor of the texture with every use that slang-rhi
    /// gave it, which includes that of a copy destination when the texture was
    /// created with initial data.
    pub(crate) fn raw_desc(&self) -> Result<slang_rhi_sys::TextureDesc> {
        let mut desc = self.desc.to_raw()?;
        if self.has_initial_data {
            desc.usage.0 |= slang_rhi_sys::TextureUsage::CopyDestination.0;
        }
        Ok(desc)
    }
}

impl Device {
    /// Creates a texture with the description `desc`, filled with `initial`
    /// when it is given.
    ///
    /// The initial data holds every texel of a texture with one mip level and
    /// one layer, in the order of the channels of the format and without
    /// padding: row after row from the top row, and for a three-dimensional
    /// texture slice after slice. [`Device::create_texture_with_data`] fills
    /// a texture with several mip levels or layers.
    ///
    /// A texture without initial data has undefined contents on Vulkan until a
    /// render pass, a shader, or an upload writes it. A texture of
    /// [`Format::D32Float`] takes no initial data, so clear it with a render
    /// pass that has it as its only target.
    ///
    /// # Examples
    ///
    /// This example creates a texture of 2 by 2 texels and reads it back. It
    /// needs a GPU driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, Format, TextureDesc, TextureUsage};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let texels: Vec<u8> = (0..16).collect();
    /// let desc = TextureDesc::new(
    ///     [2, 2],
    ///     Format::Rgba8Unorm,
    ///     TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE,
    /// );
    /// let texture = device.create_texture(&desc, Some(&texels))?;
    /// assert_eq!(texture.size(), [2, 2]);
    /// assert_eq!(texture.format(), Format::Rgba8Unorm);
    /// assert!(texture.usage().contains(TextureUsage::COPY_SOURCE));
    /// let mut out = vec![0_u8; 16];
    /// device.read_texture(&texture, &mut out)?;
    /// assert_eq!(out, texels);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before the
    /// call that creates the texture, on a device of the type
    /// [`DeviceType::Cpu`], on one of the type [`DeviceType::Cuda`] when the
    /// uses hold [`TextureUsage::SHARED`], or when the device does not support
    /// a use of the texture for its format, as [`Device::format_support`]
    /// tells. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before the call that creates the texture, when one of these holds:
    ///
    /// - The size along an axis is 0 or larger than
    ///   [`DeviceInfo::max_texture_dimension_2d`](crate::DeviceInfo::max_texture_dimension_2d),
    ///   [`DeviceInfo::max_texture_dimension_3d`](crate::DeviceInfo::max_texture_dimension_3d),
    ///   or
    ///   [`DeviceInfo::max_texture_dimension_cube`](crate::DeviceInfo::max_texture_dimension_cube),
    ///   as the shape asks.
    /// - The texture has no layer or more layers than
    ///   [`DeviceInfo::max_texture_layers`](crate::DeviceInfo::max_texture_layers).
    /// - The texture has no mip level or more than its size allows.
    /// - The uses are empty or hold a bit that [`TextureUsage`] does not
    ///   define.
    /// - A texture of a depth format lacks the use
    ///   [`TextureUsage::DEPTH_STENCIL`], has another one beside it than
    ///   [`TextureUsage::SHADER_RESOURCE`], or is not two-dimensional with one
    ///   mip level.
    /// - A texture of a colour format has the use
    ///   [`TextureUsage::DEPTH_STENCIL`].
    /// - A texture with the use [`TextureUsage::RENDER_TARGET`] has a format of
    ///   integers or another shape than [`TextureDimension::D2`] and
    ///   [`TextureDimension::D2Array`].
    /// - A Vulkan device does not support the depth format as a depth target.
    /// - `initial` is given for a depth format or for a texture with several
    ///   mip levels or layers, or it does not have the length of every texel.
    ///
    /// Returns the error that slang-rhi reports for the creation.
    ///
    /// # Platform support
    ///
    /// On CUDA, a texture has one mip level, no shader writes one, and no shader
    /// reads one of a format of integers. A description of another one is
    /// refused as unsupported.
    pub fn create_texture(&self, desc: &TextureDesc, initial: Option<&[u8]>) -> Result<Texture> {
        let support = self.check_texture(desc)?;
        let records = match initial {
            None => Vec::new(),
            Some(data) => {
                check_single(desc)?;
                check_initial(desc, &[data])?
            }
        };
        self.new_texture(desc, &records, support)
    }

    /// Creates a texture with the description `desc`, filled with `data`, one
    /// slice for each mip level of each layer.
    ///
    /// The slice of the mip level `mip` of the layer `layer` is at the index
    /// `mip + layer * mip_count`, so the mip levels of a layer follow each
    /// other. Each slice holds every texel of its mip level as
    /// [`Device::create_texture`] describes.
    ///
    /// # Examples
    ///
    /// This example creates a texture of 4 by 4 texels with three mip levels.
    /// It needs a GPU driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, Format, TextureDesc, TextureUsage};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let desc = TextureDesc::new(
    ///     [4, 4],
    ///     Format::R8Unorm,
    ///     TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE,
    /// )
    /// .with_full_mip_chain();
    /// let texture = device.create_texture_with_data(&desc, &[&[255; 16], &[128; 4], &[0]])?;
    /// let mut level = [0; 4];
    /// device.read_texture_level(&texture, 1, 0, &mut level)?;
    /// assert_eq!(level, [128; 4]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Device::create_texture`], and one of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before the call that creates the texture, when `data` does not have one
    /// slice for each mip level of each layer or a slice does not have the
    /// length of the texels of its mip level.
    pub fn create_texture_with_data(&self, desc: &TextureDesc, data: &[&[u8]]) -> Result<Texture> {
        let support = self.check_texture(desc)?;
        self.new_texture(desc, &check_initial(desc, data)?, support)
    }

    /// Checks that the device can create a texture of the description `desc`,
    /// and returns what it supports of its format.
    fn check_texture(&self, desc: &TextureDesc) -> Result<FormatSupport> {
        let operation = Operation::CreateTexture;
        let device_type = self.info().device_type();
        error::check_device_type(device_type, operation)?;
        check_desc(desc, self.texture_limits())?;
        if desc.usage.contains(TextureUsage::SHARED) {
            check_shares_memory(device_type, operation)?;
        }
        check_offered(desc, device_type)?;
        let support = self.supported(desc.format, operation)?;
        check_support(device_type, desc.format, desc.usage, support)?;
        Ok(support)
    }

    /// Creates a texture of the checked description `desc`, whose initial data
    /// `records` describe, which are none or the records that
    /// [`check_initial`] returned for `desc` and slices that are still
    /// borrowed. The device supports `support` of its format.
    fn new_texture(
        &self,
        desc: &TextureDesc,
        records: &[SubresourceData],
        support: FormatSupport,
    ) -> Result<Texture> {
        let raw_desc = desc.to_raw()?;
        let data = if records.is_empty() {
            ptr::null()
        } else {
            records.as_ptr()
        };
        let device = self.as_ptr();
        let mut out: *mut ITexture = ptr::null_mut();
        let result = guard::call("IDevice::createTexture", || {
            // SAFETY: `device` is live while `self` lives, `raw_desc` is a
            // live descriptor of a texture that the device can create by the
            // checks of the callers, `data` is null or points to one live
            // record for each mip level of each layer, in the order that
            // slang-rhi reads, whose rows and slices cover exactly the bytes
            // of a slice that the callers borrow and that slang-rhi copies
            // before it returns, and `out` is a live out-pointer.
            unsafe { IDevice::createTexture(device, &raw const raw_desc, data, &raw mut out) }
        });
        error::check(Operation::CreateTexture, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the texture with
        // one reference added for the caller.
        let raw =
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::CreateTexture))?;
        let mut texture = Texture::of_image(raw, self, *desc, support, Operation::CreateTexture)?;
        texture.has_initial_data = !records.is_empty();
        Ok(texture)
    }

    /// Reads every texel of the first mip level of the first layer of `texture`
    /// into `out`, in the order of the channels of its format and without
    /// padding: row after row from the top row, and for a three-dimensional
    /// texture slice after slice.
    ///
    /// The call waits until the device has finished the copy and every
    /// command buffer that the queue of the device received before it. The
    /// texture needs a colour format and the use
    /// [`TextureUsage::COPY_SOURCE`]. [`Device::read_texture_level`] reads the
    /// other mip levels and layers.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_texture`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the texture belongs to another
    /// device, has a depth format, or does not have the use
    /// [`TextureUsage::COPY_SOURCE`], or when `out` does not have the length of
    /// every texel. Returns an error of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi
    /// reports a layout that does not describe the texture, and the error
    /// that slang-rhi reports for the layout or the read.
    pub fn read_texture(&self, texture: &Texture, out: &mut [u8]) -> Result<()> {
        self.read_texture_level(texture, 0, 0, out)
    }

    /// Reads the texels of the layer `layer` of the mip level `mip` of
    /// `texture` into `out`, as [`Device::read_texture`] reads a texture.
    ///
    /// The layer is 0 for a texture that is neither an array nor a cube. A
    /// three-dimensional texture gives every slice of the mip level.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_texture_with_data`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the texture belongs to another
    /// device, has a depth format, or does not have the use
    /// [`TextureUsage::COPY_SOURCE`], when it has no such mip level or layer,
    /// or when `out` does not have the length of the texels of the mip level.
    /// Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi reports
    /// a layout that does not describe the mip level, and the error that
    /// slang-rhi reports for the layout or the read.
    pub fn read_texture_level(
        &self,
        texture: &Texture,
        mip: u32,
        layer: u32,
        out: &mut [u8],
    ) -> Result<()> {
        let operation = Operation::ReadTexture;
        error::check_device(
            texture.device_ptr(),
            self.as_non_null(),
            "the texture",
            operation,
        )?;
        check_readable(&texture.desc)?;
        let packed = check_level(
            &texture.desc,
            (mip, layer),
            (out.len(), "the output"),
            operation,
        )?;
        let raw = texture.raw.as_ptr();
        let mut layout = slang_rhi_sys::SubresourceLayout {
            size: slang_rhi_sys::Extent3D::default(),
            colPitch: 0,
            rowPitch: 0,
            slicePitch: 0,
            sizeInBytes: 0,
            blockWidth: 0,
            blockHeight: 0,
            rowCount: 0,
        };
        let result = guard::call("ITexture::getSubresourceLayout", || {
            // SAFETY: `raw` is live while `texture` lives, the texture has the
            // mip level `mip` by the check above, and `layout` is a live
            // out-pointer.
            unsafe {
                ITexture::getSubresourceLayout(
                    raw,
                    mip,
                    slang_rhi_sys::kDefaultAlignment,
                    &raw mut layout,
                )
            }
        });
        error::check(operation, result, None)?;
        let mut staged = vec![0_u8; layout.sizeInBytes];
        let device = self.as_ptr();
        let destination = staged.as_mut_ptr().cast::<c_void>();
        let result = guard::call("IDevice::readTexture", || {
            // SAFETY: `device` and `raw` are live while `self` and `texture`
            // live, the texture belongs to the device and has the use of a
            // copy source, it has the layer and the mip level by the check
            // above, `layout` is the layout that slang-rhi reported for that
            // mip level, and `destination` points to the `sizeInBytes`
            // writable bytes of `staged`, which is as many as slang-rhi
            // copies.
            unsafe { IDevice::readTexture(device, raw, layer, mip, &raw const layout, destination) }
        });
        error::check(operation, result, None)?;
        copy_rows(&layout, &packed, &staged, out)
    }
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use super::{
        PackedLayout, TextureDesc, TextureDimension, TextureUsage, check_desc, check_initial,
        check_level, check_offered, check_readable, check_single, check_support, copy_rows,
    };
    use crate::ErrorKind;
    use crate::device::{DeviceType, TextureLimits};
    use crate::error::{Error, Operation};
    use crate::format::{Format, FormatSupport};

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_value_types_of_textures_are_send_and_sync() {
        assert_send_sync::<TextureUsage>();
        assert_send_sync::<TextureDimension>();
        assert_send_sync::<TextureDesc>();
    }

    const COLOUR: TextureUsage = TextureUsage::RENDER_TARGET.union(TextureUsage::COPY_SOURCE);

    const READ: TextureUsage = TextureUsage::SHADER_RESOURCE.union(TextureUsage::COPY_SOURCE);

    const LIMITS: TextureLimits = TextureLimits {
        dimension_2d: 16384,
        dimension_3d: 2048,
        dimension_cube: 8192,
        layers: 64,
    };

    fn assert_invalid(error: &Error, operation: Operation) {
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert_eq!(error.code(), None);
    }

    #[test]
    fn check_desc_accepts_sizes_up_to_the_limits_and_the_uses_of_each_format() {
        let depth = TextureUsage::DEPTH_STENCIL;
        for desc in [
            TextureDesc::new([1, 1], Format::Rgba8Unorm, COLOUR),
            TextureDesc::new(
                [16384, 3],
                Format::Bgra8UnormSrgb,
                TextureUsage::all().difference(depth),
            ),
            TextureDesc::new([4, 4], Format::D32Float, depth),
            TextureDesc::new(
                [4, 4],
                Format::D32Float,
                depth | TextureUsage::SHADER_RESOURCE,
            ),
            TextureDesc::new([16384, 1], Format::R32Uint, READ).with_mip_count(15),
            TextureDesc::new([5, 3], Format::R8Unorm, READ).with_full_mip_chain(),
            TextureDesc::new_2d_array([4, 4], 64, Format::Rgba16Float, COLOUR),
            TextureDesc::new_3d([2048, 1, 2048], Format::R16Float, READ).with_mip_count(12),
            TextureDesc::new_cube(8192, Format::Rgba32Float, READ).with_full_mip_chain(),
            TextureDesc::new_cube_array(2, 10, Format::R11G11B10Float, READ),
        ] {
            check_desc(&desc, LIMITS).unwrap_or_else(|error| panic!("{desc:?}: {error}"));
        }
    }

    #[test]
    fn check_desc_rejects_an_empty_or_oversized_texture_and_uses_the_format_does_not_allow() {
        let rgba = Format::Rgba8Unorm;
        let depth = TextureUsage::DEPTH_STENCIL;
        for desc in [
            TextureDesc::new([0, 4], rgba, COLOUR),
            TextureDesc::new([4, 0], rgba, COLOUR),
            TextureDesc::new([16385, 4], rgba, COLOUR),
            TextureDesc::new([4, 16385], rgba, COLOUR),
            TextureDesc::new_3d([4, 4, 0], rgba, READ),
            TextureDesc::new_3d([4, 4, 2049], rgba, READ),
            TextureDesc::new_cube(8193, rgba, READ),
            TextureDesc::new_2d_array([4, 4], 0, rgba, READ),
            TextureDesc::new_2d_array([4, 4], 65, rgba, READ),
            TextureDesc::new_cube_array(4, 0, rgba, READ),
            TextureDesc::new_cube_array(4, 11, rgba, READ),
            TextureDesc::new_cube_array(4, u32::MAX, rgba, READ),
            TextureDesc::new([4, 4], rgba, READ).with_mip_count(0),
            TextureDesc::new([4, 4], rgba, READ).with_mip_count(4),
            TextureDesc::new([4, 4], rgba, TextureUsage::empty()),
            TextureDesc::new([4, 4], rgba, TextureUsage::from_bits_retain(1 << 4)),
            TextureDesc::new(
                [4, 4],
                rgba,
                COLOUR | TextureUsage::from_bits_retain(1 << 9),
            ),
            TextureDesc::new([4, 4], rgba, COLOUR | depth),
            TextureDesc::new([4, 4], Format::R32Uint, COLOUR),
            TextureDesc::new_3d([4, 4, 4], rgba, COLOUR),
            TextureDesc::new_cube(4, rgba, COLOUR),
            TextureDesc::new_cube_array(4, 1, rgba, COLOUR),
            TextureDesc::new([4, 4], Format::D32Float, TextureUsage::SHADER_RESOURCE),
            TextureDesc::new([4, 4], Format::D32Float, TextureUsage::COPY_SOURCE),
            TextureDesc::new(
                [4, 4],
                Format::D32Float,
                depth | TextureUsage::UNORDERED_ACCESS,
            ),
            TextureDesc::new([4, 4], Format::D32Float, depth).with_mip_count(2),
            TextureDesc::new_2d_array([4, 4], 2, Format::D32Float, depth),
        ] {
            let error = check_desc(&desc, LIMITS).expect_err("the description is refused");
            assert_invalid(&error, Operation::CreateTexture);
        }
    }

    #[test]
    fn check_desc_checks_no_size_against_a_limit_of_0() {
        let none = TextureLimits::default();
        let desc = TextureDesc::new([u32::MAX, u32::MAX], Format::Rgba8Unorm, COLOUR);
        check_desc(&desc, none).expect("no limit");
        let layers = TextureDesc::new_2d_array([1, 1], u32::MAX, Format::Rgba8Unorm, COLOUR);
        check_desc(&layers, none).expect("no limit");
        let empty = TextureDesc::new([0, 4], Format::Rgba8Unorm, COLOUR);
        let error = check_desc(&empty, none).expect_err("no texel");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let cubes = TextureDesc::new_cube_array(1, u32::MAX, Format::Rgba8Unorm, READ);
        let error = check_desc(&cubes, none).expect_err("the layers do not fit");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    }

    #[test]
    fn each_mip_level_halves_the_size_down_to_one_texel() {
        let desc = TextureDesc::new_3d([9, 4, 2], Format::Rg32Float, READ).with_full_mip_chain();
        assert_eq!(desc.mip_count(), 4);
        let extents: Vec<_> = (0..5).map(|mip| desc.mip_extent(mip)).collect();
        assert_eq!(
            extents,
            [
                Some([9, 4, 2]),
                Some([4, 2, 1]),
                Some([2, 1, 1]),
                Some([1, 1, 1]),
                None
            ]
        );
        assert_eq!(
            desc.packed(0),
            Some(PackedLayout {
                extent: [9, 4, 2],
                row: 72,
                slice: 288,
                size: 576,
            })
        );
        assert_eq!(desc.packed(4), None);
        let huge = TextureDesc::new_3d([u32::MAX; 3], Format::Rgba32Float, READ);
        assert_eq!(huge.packed(0), None);
        let cubes = TextureDesc::new_cube_array(4, 3, Format::R8Unorm, READ);
        assert_eq!(cubes.layer_count(), Some(18));
    }

    #[test]
    fn check_offered_refuses_mip_levels_on_cuda_only() {
        let one = TextureDesc::new([4, 4], Format::Rgba8Unorm, READ);
        let two = one.with_mip_count(2);
        check_offered(&one, DeviceType::Cuda).expect("one level");
        check_offered(&two, DeviceType::Vulkan).expect("Vulkan samples each level");
        let error = check_offered(&two, DeviceType::Cuda).expect_err("two levels");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::CreateTexture);
    }

    #[test]
    fn check_initial_accepts_every_texel_of_each_mip_level_of_each_layer_in_order() {
        let desc = TextureDesc::new_2d_array([3, 2], 2, Format::Rg8Unorm, READ).with_mip_count(2);
        let (large, small) = ([0_u8; 12], [0_u8; 2]);
        let data: [&[u8]; 4] = [&large, &small, &large, &small];
        let records = check_initial(&desc, &data).expect("every texel");
        let sizes: Vec<_> = records
            .iter()
            .map(|record| (record.rowPitch, record.slicePitch))
            .collect();
        assert_eq!(sizes, [(6, 12), (2, 2), (6, 12), (2, 2)]);
        for (record, data) in records.iter().zip(data) {
            assert_eq!(record.data, data.as_ptr().cast());
        }
        let volume = TextureDesc::new_3d([3, 2, 4], Format::R32Float, READ);
        let records = check_initial(&volume, &[&[0; 96]]).expect("every slice");
        assert_eq!((records[0].rowPitch, records[0].slicePitch), (12, 24));
    }

    #[test]
    fn check_initial_refuses_another_number_of_slices_another_length_and_a_depth_texture() {
        let desc = TextureDesc::new([3, 2], Format::Rgba8Unorm, READ).with_mip_count(2);
        let depth = TextureDesc::new([3, 2], Format::D32Float, TextureUsage::DEPTH_STENCIL);
        let cases: [(TextureDesc, &[&[u8]]); 7] = [
            (desc, &[]),
            (desc, &[&[0; 24]]),
            (desc, &[&[0; 24], &[0; 4], &[0; 4]]),
            (desc, &[&[0; 4], &[0; 24]]),
            (desc, &[&[0; 23], &[0; 4]]),
            (desc, &[&[0; 24], &[0; 5]]),
            (depth, &[&[0; 24]]),
        ];
        for (desc, data) in cases {
            let error = check_initial(&desc, data).expect_err("refused");
            assert_invalid(&error, Operation::CreateTexture);
        }
    }

    #[test]
    fn check_single_accepts_one_mip_level_of_one_layer_only() {
        for desc in [
            TextureDesc::new([4, 4], Format::Rgba8Unorm, READ),
            TextureDesc::new_3d([4, 4, 4], Format::Rgba8Unorm, READ),
            TextureDesc::new_2d_array([4, 4], 1, Format::Rgba8Unorm, READ),
        ] {
            check_single(&desc).expect("one");
        }
        for desc in [
            TextureDesc::new([4, 4], Format::Rgba8Unorm, READ).with_mip_count(2),
            TextureDesc::new_2d_array([4, 4], 2, Format::Rgba8Unorm, READ),
            TextureDesc::new_cube(4, Format::Rgba8Unorm, READ),
        ] {
            let error = check_single(&desc).expect_err("several");
            assert_invalid(&error, Operation::CreateTexture);
        }
    }

    #[test]
    fn check_support_refuses_each_use_that_the_device_does_not_support_and_names_both() {
        let format = Format::Rgba16Float;
        let vulkan = DeviceType::Vulkan;
        let all = TextureUsage::all().difference(TextureUsage::DEPTH_STENCIL);
        check_support(vulkan, format, all, FormatSupport::all()).expect("supported");
        check_support(
            vulkan,
            format,
            TextureUsage::COPY_SOURCE,
            FormatSupport::empty(),
        )
        .expect("a copy needs no check");
        for (usage, support, name) in [
            (
                TextureUsage::SHADER_RESOURCE,
                FormatSupport::SAMPLED,
                "SHADER_RESOURCE",
            ),
            (
                TextureUsage::UNORDERED_ACCESS,
                FormatSupport::STORAGE,
                "UNORDERED_ACCESS",
            ),
            (
                TextureUsage::RENDER_TARGET,
                FormatSupport::RENDER_TARGET,
                "RENDER_TARGET",
            ),
        ] {
            check_support(vulkan, format, usage, support).expect("supported");
            let error = check_support(
                vulkan,
                format,
                all,
                FormatSupport::all().difference(support),
            )
            .expect_err("a use is missing");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), Operation::CreateTexture);
            let text = error.to_string();
            assert!(
                text.contains("Rgba16Float") && text.contains(name),
                "{text}"
            );
        }
        let target = TextureUsage::RENDER_TARGET;
        check_support(DeviceType::Cuda, format, target, FormatSupport::empty())
            .expect("no call uses the target on CUDA");
    }

    #[test]
    fn check_support_refuses_a_depth_target_that_the_device_does_not_support() {
        let usage = TextureUsage::DEPTH_STENCIL;
        let vulkan = DeviceType::Vulkan;
        let format = Format::D32Float;
        check_support(vulkan, format, usage, FormatSupport::DEPTH_STENCIL).expect("supported");
        check_support(DeviceType::D3d12, format, usage, FormatSupport::empty())
            .expect("every device of Direct3D 12 supports it");
        let error = check_support(vulkan, format, usage, FormatSupport::SAMPLED)
            .expect_err("no depth target");
        assert_invalid(&error, Operation::CreateTexture);
        let error = check_support(
            vulkan,
            format,
            usage | TextureUsage::SHADER_RESOURCE,
            FormatSupport::DEPTH_STENCIL,
        )
        .expect_err("no shader reads it");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }

    #[test]
    fn check_readable_requires_a_colour_format_and_the_use_copy_source() {
        check_readable(&TextureDesc::new([3, 2], Format::Rgba8Unorm, COLOUR)).expect("readable");
        for (format, usage) in [
            (Format::D32Float, TextureUsage::DEPTH_STENCIL),
            (Format::Rgba8Unorm, TextureUsage::RENDER_TARGET),
        ] {
            let error =
                check_readable(&TextureDesc::new([3, 2], format, usage)).expect_err("refused");
            assert_invalid(&error, Operation::ReadTexture);
        }
    }

    #[test]
    fn check_level_requires_an_existing_mip_level_and_layer_and_every_texel() {
        let operation = Operation::UploadTexture;
        let desc =
            TextureDesc::new_2d_array([6, 4], 3, Format::Rgba16Float, READ).with_mip_count(2);
        let layout = check_level(&desc, (1, 2), (48, "the data"), operation).expect("it exists");
        assert_eq!((layout.extent, layout.row), ([3, 2, 1], 24));
        for (level, len) in [
            ((2, 0), 8),
            ((0, 3), 192),
            ((u32::MAX, 0), 8),
            ((1, 2), 47),
            ((1, 2), 0),
            ((0, 0), 48),
        ] {
            let error =
                check_level(&desc, level, (len, "the data"), operation).expect_err("refused");
            assert_invalid(&error, operation);
        }
    }

    fn layout(
        [width, height, depth]: [u32; 3],
        row_pitch: usize,
    ) -> slang_rhi_sys::SubresourceLayout {
        let rows = usize::try_from(height).expect("small");
        let slices = usize::try_from(depth).expect("small");
        slang_rhi_sys::SubresourceLayout {
            size: slang_rhi_sys::Extent3D {
                width,
                height,
                depth,
            },
            colPitch: 4,
            rowPitch: row_pitch,
            slicePitch: row_pitch * rows,
            sizeInBytes: row_pitch * rows * slices,
            blockWidth: 1,
            blockHeight: 1,
            rowCount: rows,
        }
    }

    fn packed(size: [u32; 3]) -> PackedLayout {
        TextureDesc::new_3d(size, Format::Rgba8Unorm, READ)
            .packed(0)
            .expect("small")
    }

    #[test]
    fn copy_rows_drops_the_padding_of_each_row_of_each_slice() {
        let staged: Vec<u8> = (0..64).collect();
        let mut flat = vec![0_u8; 16];
        copy_rows(
            &layout([2, 2, 1], 16),
            &packed([2, 2, 1]),
            &staged,
            &mut flat,
        )
        .expect("the layout fits");
        let expected: Vec<u8> = (0..8).chain(16..24).collect();
        assert_eq!(flat, expected);
        let mut volume = vec![0_u8; 32];
        copy_rows(
            &layout([2, 2, 2], 16),
            &packed([2, 2, 2]),
            &staged,
            &mut volume,
        )
        .expect("the layout fits");
        let expected: Vec<u8> = [0..8, 16..24, 32..40, 48..56]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(volume, expected);
    }

    #[test]
    fn copy_rows_refuses_a_layout_that_does_not_describe_the_texture_or_fit_the_data() {
        let staged = [0_u8; 32];
        let mut out = vec![0_u8; 16];
        let overlapping = slang_rhi_sys::SubresourceLayout {
            slicePitch: 8,
            ..layout([2, 2, 1], 16)
        };
        for (layout, staged) in [
            (layout([2, 3, 1], 16), &staged[..]),
            (layout([3, 2, 1], 16), &staged[..]),
            (layout([2, 2, 2], 16), &staged[..]),
            (layout([2, 2, 1], 4), &staged[..]),
            (layout([2, 2, 1], 16), &staged[..20]),
            (overlapping, &staged[..]),
        ] {
            let error =
                copy_rows(&layout, &packed([2, 2, 1]), staged, &mut out).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::Failed);
            assert_eq!(error.operation(), Operation::ReadTexture);
        }
    }

    #[test]
    fn texture_desc_writes_every_field_with_the_defaults_of_the_header() {
        let raw = TextureDesc::new([5, 7], Format::Bgra8Unorm, COLOUR)
            .to_raw()
            .expect("the flags fit");
        assert_eq!(raw.structType, slang_rhi_sys::StructType::TextureDesc);
        assert!(raw.next.is_null());
        assert_eq!(raw.r#type, slang_rhi_sys::TextureType::Texture2D);
        assert_eq!((raw.size.width, raw.size.height, raw.size.depth), (5, 7, 1));
        assert_eq!(raw.arrayLength, 1);
        assert_eq!(raw.mipCount, 1);
        assert_eq!(raw.format, slang_rhi_sys::Format::BGRA8Unorm);
        assert_eq!(raw.sampleCount, 1);
        assert_eq!(raw.sampleQuality, 0);
        assert_eq!(raw.memoryType, slang_rhi_sys::MemoryType::DeviceLocal);
        assert_eq!(
            raw.usage,
            slang_rhi_sys::TextureUsage(
                slang_rhi_sys::TextureUsage::RenderTarget.0
                    | slang_rhi_sys::TextureUsage::CopySource.0
            )
        );
        assert_eq!(raw.defaultState, slang_rhi_sys::ResourceState::Undefined);
        assert_eq!(raw.optimalClearValue, ptr::null());
        assert!(raw.sampler.is_null());
        assert!(raw.label.is_null());
    }

    #[test]
    fn texture_desc_gives_each_shape_its_type_its_size_its_array_and_its_mip_levels() {
        let format = Format::R32Float;
        for (desc, raw_type, size, array_length, mips) in [
            (
                TextureDesc::new_2d_array([8, 4], 3, format, READ).with_full_mip_chain(),
                slang_rhi_sys::TextureType::Texture2DArray,
                (8, 4, 1),
                3,
                4,
            ),
            (
                TextureDesc::new_3d([2, 4, 16], format, READ).with_full_mip_chain(),
                slang_rhi_sys::TextureType::Texture3D,
                (2, 4, 16),
                1,
                5,
            ),
            (
                TextureDesc::new_cube(4, format, READ).with_mip_count(2),
                slang_rhi_sys::TextureType::TextureCube,
                (4, 4, 1),
                1,
                2,
            ),
            (
                TextureDesc::new_cube_array(4, 5, format, READ),
                slang_rhi_sys::TextureType::TextureCubeArray,
                (4, 4, 1),
                5,
                1,
            ),
        ] {
            let raw = desc.to_raw().expect("the flags fit");
            assert_eq!(raw.r#type, raw_type);
            assert_eq!((raw.size.width, raw.size.height, raw.size.depth), size);
            assert_eq!((raw.arrayLength, raw.mipCount), (array_length, mips));
        }
    }

    #[test]
    fn each_usage_flag_has_the_value_of_the_header() {
        for (flag, raw) in [
            (
                TextureUsage::SHADER_RESOURCE,
                slang_rhi_sys::TextureUsage::ShaderResource,
            ),
            (
                TextureUsage::UNORDERED_ACCESS,
                slang_rhi_sys::TextureUsage::UnorderedAccess,
            ),
            (
                TextureUsage::RENDER_TARGET,
                slang_rhi_sys::TextureUsage::RenderTarget,
            ),
            (
                TextureUsage::DEPTH_STENCIL,
                slang_rhi_sys::TextureUsage::DepthStencil,
            ),
            (
                TextureUsage::COPY_SOURCE,
                slang_rhi_sys::TextureUsage::CopySource,
            ),
            (
                TextureUsage::COPY_DESTINATION,
                slang_rhi_sys::TextureUsage::CopyDestination,
            ),
            (TextureUsage::SHARED, slang_rhi_sys::TextureUsage::Shared),
        ] {
            assert_eq!(i32::try_from(flag.bits()).ok(), Some(raw.0), "{flag:?}");
        }
        assert_eq!(TextureUsage::all().bits().count_ones(), 7);
    }
}
