use std::ptr::NonNull;

use slang_compiler_sys::SlangImageFormat;
use slang_rhi_sys::IDevice;

use crate::device::{Device, DeviceType};
use crate::error::{self, Error, Operation, Result};
use crate::guard;

/// The format of the texels of a texture.
///
/// One type covers the formats of colours and of depths, as in the C++
/// library, so the compiler does not tell them apart.
/// [`RenderPipelineDesc::new`](crate::RenderPipelineDesc::new) takes a format
/// of a colour that is not of integers, and
/// [`RenderPipelineDesc::with_depth_format`](crate::RenderPipelineDesc::with_depth_format)
/// takes [`Format::D32Float`] only. The creation of a pipeline refuses any
/// other combination with
/// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument).
///
/// The name gives the channels with the number of bits of each and the kind of
/// their numbers:
///
/// - `Unorm` is an integer that a shader reads as a value from 0 to 1.
/// - `UnormSrgb` is one in the sRGB colour space, which a shader reads as a
///   linear value.
/// - `Float` is a floating-point number.
/// - `Uint` and `Sint` are an unsigned and a signed integer, which a shader
///   reads through a parameter of integers, such as a `Texture2D<uint4>`. Slang
///   gives such a parameter the format of its elements, here
///   [`Format::Rgba32Uint`]. For a texture of another format, declare that format
///   on the parameter, such as with `[format("rgba8ui")]` for
///   [`Format::Rgba8Uint`], or declare `[format("unknown")]`, as
///   [`ShaderObject::set_texture`](crate::ShaderObject::set_texture) states.
///
/// A device does not support every use of every format.
/// [`Device::format_support`] tells what it supports. The enumeration is
/// non-exhaustive, so a later version can add formats, and a `match` on it
/// needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`TextureDesc`](crate::TextureDesc).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Format {
    /// Red, green, blue, and alpha of 8 bits each, read as values from 0 to 1.
    Rgba8Unorm,
    /// Red, green, blue, and alpha of 8 bits each in the sRGB colour space,
    /// read as linear values from 0 to 1.
    Rgba8UnormSrgb,
    /// Blue, green, red, and alpha of 8 bits each, read as values from 0 to 1.
    Bgra8Unorm,
    /// Blue, green, red, and alpha of 8 bits each in the sRGB colour space,
    /// read as linear values from 0 to 1.
    Bgra8UnormSrgb,
    /// A depth of a 32-bit floating-point number, for a depth target.
    D32Float,
    /// Red of 8 bits, read as a value from 0 to 1.
    R8Unorm,
    /// Red of an unsigned integer of 8 bits.
    R8Uint,
    /// Red and green of 8 bits each, read as values from 0 to 1.
    Rg8Unorm,
    /// Red, green, blue, and alpha of unsigned integers of 8 bits each.
    Rgba8Uint,
    /// Red of an unsigned integer of 16 bits.
    R16Uint,
    /// Red of a floating-point number of 16 bits.
    R16Float,
    /// Red and green of floating-point numbers of 16 bits each.
    Rg16Float,
    /// Red, green, blue, and alpha of floating-point numbers of 16 bits each.
    Rgba16Float,
    /// Red of an unsigned integer of 32 bits.
    R32Uint,
    /// Red of a signed integer of 32 bits.
    R32Sint,
    /// Red of a floating-point number of 32 bits.
    R32Float,
    /// Red and green of unsigned integers of 32 bits each.
    Rg32Uint,
    /// Red and green of floating-point numbers of 32 bits each.
    Rg32Float,
    /// Red, green, blue, and alpha of unsigned integers of 32 bits each.
    Rgba32Uint,
    /// Red, green, blue, and alpha of signed integers of 32 bits each.
    Rgba32Sint,
    /// Red, green, blue, and alpha of floating-point numbers of 32 bits each.
    Rgba32Float,
    /// Red and green of 11 bits each and blue of 10 bits, floating-point
    /// numbers without a sign, in one 32-bit number with red in its lowest
    /// bits.
    R11G11B10Float,
}

/// The kind of the numbers that a shader reads from or writes to a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TexelKind {
    Float,
    Uint,
    Sint,
}

impl TexelKind {
    /// Returns the words that name the numbers in a message.
    pub(crate) fn phrase(self) -> &'static str {
        match self {
            Self::Float => "floating-point numbers",
            Self::Uint => "unsigned integers",
            Self::Sint => "signed integers",
        }
    }
}

impl Format {
    pub(crate) fn to_raw(self) -> slang_rhi_sys::Format {
        match self {
            Self::Rgba8Unorm => slang_rhi_sys::Format::RGBA8Unorm,
            Self::Rgba8UnormSrgb => slang_rhi_sys::Format::RGBA8UnormSrgb,
            Self::Bgra8Unorm => slang_rhi_sys::Format::BGRA8Unorm,
            Self::Bgra8UnormSrgb => slang_rhi_sys::Format::BGRA8UnormSrgb,
            Self::D32Float => slang_rhi_sys::Format::D32Float,
            Self::R8Unorm => slang_rhi_sys::Format::R8Unorm,
            Self::R8Uint => slang_rhi_sys::Format::R8Uint,
            Self::Rg8Unorm => slang_rhi_sys::Format::RG8Unorm,
            Self::Rgba8Uint => slang_rhi_sys::Format::RGBA8Uint,
            Self::R16Uint => slang_rhi_sys::Format::R16Uint,
            Self::R16Float => slang_rhi_sys::Format::R16Float,
            Self::Rg16Float => slang_rhi_sys::Format::RG16Float,
            Self::Rgba16Float => slang_rhi_sys::Format::RGBA16Float,
            Self::R32Uint => slang_rhi_sys::Format::R32Uint,
            Self::R32Sint => slang_rhi_sys::Format::R32Sint,
            Self::R32Float => slang_rhi_sys::Format::R32Float,
            Self::Rg32Uint => slang_rhi_sys::Format::RG32Uint,
            Self::Rg32Float => slang_rhi_sys::Format::RG32Float,
            Self::Rgba32Uint => slang_rhi_sys::Format::RGBA32Uint,
            Self::Rgba32Sint => slang_rhi_sys::Format::RGBA32Sint,
            Self::Rgba32Float => slang_rhi_sys::Format::RGBA32Float,
            Self::R11G11B10Float => slang_rhi_sys::Format::R11G11B10Float,
        }
    }

    /// Returns whether the format holds a depth instead of a colour.
    pub(crate) fn is_depth(self) -> bool {
        self == Self::D32Float
    }

    /// Returns whether a shader reads the format as integers.
    pub(crate) fn is_integer(self) -> bool {
        self.kind() != TexelKind::Float
    }

    /// Returns the kind of the numbers that a shader reads from the format.
    pub(crate) fn kind(self) -> TexelKind {
        match self {
            Self::R8Uint
            | Self::Rgba8Uint
            | Self::R16Uint
            | Self::R32Uint
            | Self::Rg32Uint
            | Self::Rgba32Uint => TexelKind::Uint,
            Self::R32Sint | Self::Rgba32Sint => TexelKind::Sint,
            Self::Rgba8Unorm
            | Self::Rgba8UnormSrgb
            | Self::Bgra8Unorm
            | Self::Bgra8UnormSrgb
            | Self::D32Float
            | Self::R8Unorm
            | Self::Rg8Unorm
            | Self::R16Float
            | Self::Rg16Float
            | Self::Rgba16Float
            | Self::R32Float
            | Self::Rg32Float
            | Self::Rgba32Float
            | Self::R11G11B10Float => TexelKind::Float,
        }
    }

    /// Returns the number of bytes of one texel.
    pub(crate) fn texel_size(self) -> u32 {
        match self {
            Self::R8Unorm | Self::R8Uint => 1,
            Self::Rg8Unorm | Self::R16Uint | Self::R16Float => 2,
            Self::Rgba8Unorm
            | Self::Rgba8UnormSrgb
            | Self::Bgra8Unorm
            | Self::Bgra8UnormSrgb
            | Self::D32Float
            | Self::Rgba8Uint
            | Self::Rg16Float
            | Self::R32Uint
            | Self::R32Sint
            | Self::R32Float
            | Self::R11G11B10Float => 4,
            Self::Rgba16Float | Self::Rg32Uint | Self::Rg32Float => 8,
            Self::Rgba32Uint | Self::Rgba32Sint | Self::Rgba32Float => 16,
        }
    }

    /// Returns the text that a `[format(...)]` attribute of Slang gives this
    /// format, or `None` when a shader cannot write the format.
    pub(crate) fn attribute(self) -> Option<&'static str> {
        match self {
            Self::Rgba8UnormSrgb | Self::Bgra8UnormSrgb | Self::D32Float => None,
            Self::Rgba8Unorm => Some("rgba8"),
            Self::Bgra8Unorm => Some("bgra8"),
            Self::R8Unorm => Some("r8"),
            Self::R8Uint => Some("r8ui"),
            Self::Rg8Unorm => Some("rg8"),
            Self::Rgba8Uint => Some("rgba8ui"),
            Self::R16Uint => Some("r16ui"),
            Self::R16Float => Some("r16f"),
            Self::Rg16Float => Some("rg16f"),
            Self::Rgba16Float => Some("rgba16f"),
            Self::R32Uint => Some("r32ui"),
            Self::R32Sint => Some("r32i"),
            Self::R32Float => Some("r32f"),
            Self::Rg32Uint => Some("rg32ui"),
            Self::Rg32Float => Some("rg32f"),
            Self::Rgba32Uint => Some("rgba32ui"),
            Self::Rgba32Sint => Some("rgba32i"),
            Self::Rgba32Float => Some("rgba32f"),
            Self::R11G11B10Float => Some("r11f_g11f_b10f"),
        }
    }

    /// Returns the format that a `[format(...)]` attribute of Slang declares
    /// for a texture of this format that a shader writes, or `None` when a
    /// shader cannot write the format.
    pub(crate) fn image_format(self) -> Option<SlangImageFormat> {
        match self {
            Self::Rgba8UnormSrgb | Self::Bgra8UnormSrgb | Self::D32Float => None,
            Self::Rgba8Unorm => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8),
            Self::Bgra8Unorm => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_bgra8),
            Self::R8Unorm => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r8),
            Self::R8Uint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r8ui),
            Self::Rg8Unorm => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rg8),
            Self::Rgba8Uint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8ui),
            Self::R16Uint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r16ui),
            Self::R16Float => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r16f),
            Self::Rg16Float => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rg16f),
            Self::Rgba16Float => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba16f),
            Self::R32Uint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r32ui),
            Self::R32Sint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r32i),
            Self::R32Float => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r32f),
            Self::Rg32Uint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rg32ui),
            Self::Rg32Float => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rg32f),
            Self::Rgba32Uint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba32ui),
            Self::Rgba32Sint => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba32i),
            Self::Rgba32Float => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba32f),
            Self::R11G11B10Float => Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r11f_g11f_b10f),
        }
    }
}

bitflags::bitflags! {
    /// What a device supports of a texture of one [`Format`], which
    /// [`Device::format_support`] returns.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::format_support`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct FormatSupport: u32 {
        /// A shader reads the texture through a parameter such as a
        /// `Texture2D`, which needs
        /// [`TextureUsage::SHADER_RESOURCE`](crate::TextureUsage::SHADER_RESOURCE).
        const SAMPLED = 1;
        /// A sampler blends the texels of the texture with
        /// [`TextureFilteringMode::Linear`](crate::TextureFilteringMode::Linear).
        const LINEAR_FILTER = 1 << 1;
        /// A render pass draws into the texture as its colour target, which
        /// needs
        /// [`TextureUsage::RENDER_TARGET`](crate::TextureUsage::RENDER_TARGET).
        const RENDER_TARGET = 1 << 2;
        /// A render pipeline blends its colours over the texture with
        /// [`Blend::Alpha`](crate::Blend::Alpha).
        const BLEND = 1 << 3;
        /// A render pass uses the texture as its depth target, which needs
        /// [`TextureUsage::DEPTH_STENCIL`](crate::TextureUsage::DEPTH_STENCIL).
        const DEPTH_STENCIL = 1 << 4;
        /// A shader reads and writes the texture through a parameter such as
        /// a `RWTexture2D`, which needs
        /// [`TextureUsage::UNORDERED_ACCESS`](crate::TextureUsage::UNORDERED_ACCESS).
        const STORAGE = 1 << 5;
    }
}

/// Checks that a shader can write a texture on a device of the type
/// `device_type`.
///
/// On CUDA, slang-rhi creates every array without the flag for surface access,
/// and CUDA documents the writes of a shader only for an array with that flag.
pub(crate) fn check_written(device_type: DeviceType) -> Result<()> {
    if device_type == DeviceType::Cuda {
        Err(Error::unsupported(
            Operation::CreateTexture,
            "read-write textures are not supported on a device of the type Cuda, so write into a buffer instead of a texture with the use UNORDERED_ACCESS",
        ))
    } else {
        Ok(())
    }
}

impl FormatSupport {
    /// Returns what a device of the type `device_type` that reports `raw` for
    /// `format` supports of it in this crate.
    ///
    /// On CUDA, slang-rhi gives every texture a linear filter, which blends
    /// floating-point numbers only.
    fn from_raw(
        format: Format,
        device_type: DeviceType,
        raw: slang_rhi_sys::FormatSupport,
    ) -> Self {
        let has = |flag: slang_rhi_sys::FormatSupport| raw.0 & flag.0 == flag.0;
        let cuda = device_type == DeviceType::Cuda;
        let depth = format.is_depth();
        let integer = format.is_integer();
        let target = !depth && !integer;
        let stored = format.image_format().is_some() && check_written(device_type).is_ok();
        [
            (
                Self::SAMPLED,
                has(slang_rhi_sys::FormatSupport::Texture)
                    && has(slang_rhi_sys::FormatSupport::ShaderLoad)
                    && !(cuda && integer),
            ),
            (
                Self::LINEAR_FILTER,
                has(slang_rhi_sys::FormatSupport::ShaderSample) && !integer,
            ),
            (
                Self::RENDER_TARGET,
                has(slang_rhi_sys::FormatSupport::RenderTarget) && target,
            ),
            (
                Self::BLEND,
                has(slang_rhi_sys::FormatSupport::Blendable) && target,
            ),
            (
                Self::DEPTH_STENCIL,
                has(slang_rhi_sys::FormatSupport::DepthStencil) && depth,
            ),
            (
                Self::STORAGE,
                has(slang_rhi_sys::FormatSupport::Texture)
                    && has(slang_rhi_sys::FormatSupport::ShaderUavLoad)
                    && has(slang_rhi_sys::FormatSupport::ShaderUavStore)
                    && stored,
            ),
        ]
        .into_iter()
        .filter(|(_, supported)| *supported)
        .map(|(flag, _)| flag)
        .collect()
    }
}

impl Device {
    /// Returns what the device supports of a texture of the format `format`.
    ///
    /// [`Device::create_texture`] refuses a texture with a use that the device
    /// does not support for its format.
    ///
    /// The answer leaves out the uses that this crate does not offer for a
    /// format, even when slang-rhi reports them:
    ///
    /// - A format of integers never has [`FormatSupport::LINEAR_FILTER`],
    ///   [`FormatSupport::RENDER_TARGET`], or [`FormatSupport::BLEND`].
    /// - [`Format::Rgba8UnormSrgb`] and [`Format::Bgra8UnormSrgb`] never have
    ///   [`FormatSupport::STORAGE`], because Slang has no image format that a
    ///   shader could declare for them.
    /// - [`Format::D32Float`] never has [`FormatSupport::RENDER_TARGET`],
    ///   [`FormatSupport::BLEND`], or [`FormatSupport::STORAGE`].
    ///
    /// # Examples
    ///
    /// This example picks the format of a texture that a compute kernel writes.
    /// It needs a GPU driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, Format, FormatSupport};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let packed = device.format_support(Format::R11G11B10Float)?;
    /// let format = if packed.contains(FormatSupport::STORAGE) {
    ///     Format::R11G11B10Float
    /// } else {
    ///     Format::Rgba16Float
    /// };
    /// println!("the kernel writes {format:?}");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, on a device of the type [`DeviceType::Cpu`], which
    /// offers no textures, and the error that slang-rhi reports for the query.
    ///
    /// # Platform support
    ///
    /// On Vulkan, the answer is that for a two-dimensional texture, and
    /// [`FormatSupport::SAMPLED`] and [`FormatSupport::STORAGE`] can be set for
    /// a format that supports the use only in a typed buffer, because slang-rhi
    /// does not tell the two apart.
    ///
    /// On Direct3D 12, [`Format::D32Float`] does not have
    /// [`FormatSupport::DEPTH_STENCIL`], because slang-rhi asks for another
    /// format there. Every device of Direct3D 12 supports it as a depth target,
    /// and [`Device::create_texture`] creates one.
    ///
    /// On CUDA, no format has [`FormatSupport::RENDER_TARGET`] or
    /// [`FormatSupport::STORAGE`], and a format of integers has no support at
    /// all.
    pub fn format_support(&self, format: Format) -> Result<FormatSupport> {
        let device_type = self.info().device_type();
        error::check_device_type(device_type, Operation::GetFormatSupport)?;
        self.supported(format, Operation::GetFormatSupport)
    }

    /// Returns what the device supports of `format`, and reports a failure as
    /// one of `operation`.
    pub(crate) fn supported(&self, format: Format, operation: Operation) -> Result<FormatSupport> {
        // SAFETY: the device is live while `self` lives.
        let raw = unsafe { query(self.as_non_null(), format, operation) }?;
        Ok(FormatSupport::from_raw(
            format,
            self.info().device_type(),
            raw,
        ))
    }
}

/// Returns what slang-rhi reports of the format `format` on the device
/// `device`.
///
/// # Safety
///
/// `device` points to a live device. Breaking this is undefined behaviour.
unsafe fn query(
    device: NonNull<IDevice>,
    format: Format,
    operation: Operation,
) -> Result<slang_rhi_sys::FormatSupport> {
    let device = device.as_ptr();
    let raw_format = format.to_raw();
    let mut support = slang_rhi_sys::FormatSupport::None;
    let result = guard::call("IDevice::getFormatSupport", || {
        // SAFETY: the caller guarantees that `device` is live, and `support`
        // is a live out-pointer.
        unsafe { IDevice::getFormatSupport(device, raw_format, &raw mut support) }
    });
    error::check(operation, result, None)?;
    Ok(support)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashSet;

    use super::{Format, FormatSupport, TexelKind, check_written};
    use crate::device::DeviceType;
    use crate::error::{ErrorKind, Operation};

    /// Every format with the raw format, the bytes of a texel, and the kind of
    /// its numbers.
    pub(crate) const FORMATS: [(Format, slang_rhi_sys::Format, u32, TexelKind); 22] = [
        (
            Format::Rgba8Unorm,
            slang_rhi_sys::Format::RGBA8Unorm,
            4,
            TexelKind::Float,
        ),
        (
            Format::Rgba8UnormSrgb,
            slang_rhi_sys::Format::RGBA8UnormSrgb,
            4,
            TexelKind::Float,
        ),
        (
            Format::Bgra8Unorm,
            slang_rhi_sys::Format::BGRA8Unorm,
            4,
            TexelKind::Float,
        ),
        (
            Format::Bgra8UnormSrgb,
            slang_rhi_sys::Format::BGRA8UnormSrgb,
            4,
            TexelKind::Float,
        ),
        (
            Format::D32Float,
            slang_rhi_sys::Format::D32Float,
            4,
            TexelKind::Float,
        ),
        (
            Format::R8Unorm,
            slang_rhi_sys::Format::R8Unorm,
            1,
            TexelKind::Float,
        ),
        (
            Format::R8Uint,
            slang_rhi_sys::Format::R8Uint,
            1,
            TexelKind::Uint,
        ),
        (
            Format::Rg8Unorm,
            slang_rhi_sys::Format::RG8Unorm,
            2,
            TexelKind::Float,
        ),
        (
            Format::Rgba8Uint,
            slang_rhi_sys::Format::RGBA8Uint,
            4,
            TexelKind::Uint,
        ),
        (
            Format::R16Uint,
            slang_rhi_sys::Format::R16Uint,
            2,
            TexelKind::Uint,
        ),
        (
            Format::R16Float,
            slang_rhi_sys::Format::R16Float,
            2,
            TexelKind::Float,
        ),
        (
            Format::Rg16Float,
            slang_rhi_sys::Format::RG16Float,
            4,
            TexelKind::Float,
        ),
        (
            Format::Rgba16Float,
            slang_rhi_sys::Format::RGBA16Float,
            8,
            TexelKind::Float,
        ),
        (
            Format::R32Uint,
            slang_rhi_sys::Format::R32Uint,
            4,
            TexelKind::Uint,
        ),
        (
            Format::R32Sint,
            slang_rhi_sys::Format::R32Sint,
            4,
            TexelKind::Sint,
        ),
        (
            Format::R32Float,
            slang_rhi_sys::Format::R32Float,
            4,
            TexelKind::Float,
        ),
        (
            Format::Rg32Uint,
            slang_rhi_sys::Format::RG32Uint,
            8,
            TexelKind::Uint,
        ),
        (
            Format::Rg32Float,
            slang_rhi_sys::Format::RG32Float,
            8,
            TexelKind::Float,
        ),
        (
            Format::Rgba32Uint,
            slang_rhi_sys::Format::RGBA32Uint,
            16,
            TexelKind::Uint,
        ),
        (
            Format::Rgba32Sint,
            slang_rhi_sys::Format::RGBA32Sint,
            16,
            TexelKind::Sint,
        ),
        (
            Format::Rgba32Float,
            slang_rhi_sys::Format::RGBA32Float,
            16,
            TexelKind::Float,
        ),
        (
            Format::R11G11B10Float,
            slang_rhi_sys::Format::R11G11B10Float,
            4,
            TexelKind::Float,
        ),
    ];

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_value_types_of_formats_are_send_and_sync() {
        assert_send_sync::<Format>();
        assert_send_sync::<FormatSupport>();
    }

    #[test]
    fn each_format_has_the_raw_value_the_size_and_the_kind_of_its_name() {
        for (format, raw, size, kind) in FORMATS {
            assert_eq!(format.to_raw(), raw);
            assert_eq!(format.texel_size(), size, "{format:?}");
            assert_eq!(format.kind(), kind, "{format:?}");
            assert_eq!(format.is_integer(), kind != TexelKind::Float, "{format:?}");
            assert_eq!(format.is_depth(), format == Format::D32Float);
        }
    }

    #[test]
    fn every_format_but_the_srgb_ones_and_the_depth_has_an_image_format_of_its_own() {
        let declared: Vec<_> = FORMATS
            .iter()
            .filter_map(|(format, ..)| format.image_format())
            .collect();
        assert_eq!(declared.len(), FORMATS.len() - 3);
        let names: HashSet<_> = FORMATS
            .iter()
            .filter_map(|(format, ..)| format.attribute())
            .collect();
        assert_eq!(names.len(), declared.len());
        let distinct: HashSet<u32> = declared.iter().map(|format| format.0).collect();
        assert_eq!(distinct.len(), declared.len());
        assert!(
            !distinct.contains(&slang_compiler_sys::SlangImageFormat::SLANG_IMAGE_FORMAT_unknown.0)
        );
        for format in [
            Format::Rgba8UnormSrgb,
            Format::Bgra8UnormSrgb,
            Format::D32Float,
        ] {
            assert_eq!(format.image_format(), None);
            assert_eq!(format.attribute(), None);
        }
    }

    const EVERYTHING: slang_rhi_sys::FormatSupport = slang_rhi_sys::FormatSupport(-1);

    fn support(format: Format, device_type: DeviceType) -> FormatSupport {
        FormatSupport::from_raw(format, device_type, EVERYTHING)
    }

    #[test]
    fn the_support_of_a_format_leaves_out_what_the_crate_does_not_offer() {
        let sampled = FormatSupport::SAMPLED;
        let filtered = sampled | FormatSupport::LINEAR_FILTER;
        let drawn = FormatSupport::RENDER_TARGET | FormatSupport::BLEND;
        for (format, device_type, expected) in [
            (
                Format::Rgba16Float,
                DeviceType::Vulkan,
                filtered | drawn | FormatSupport::STORAGE,
            ),
            (Format::Rgba8UnormSrgb, DeviceType::Vulkan, filtered | drawn),
            (
                Format::R32Uint,
                DeviceType::Vulkan,
                sampled | FormatSupport::STORAGE,
            ),
            (
                Format::D32Float,
                DeviceType::Vulkan,
                filtered | FormatSupport::DEPTH_STENCIL,
            ),
        ] {
            assert_eq!(
                support(format, device_type),
                expected,
                "{format:?} {device_type:?}"
            );
        }
    }

    #[test]
    fn a_format_of_integers_has_no_use_that_a_shader_reads_on_cuda() {
        let read = FormatSupport::SAMPLED | FormatSupport::LINEAR_FILTER;
        assert!(support(Format::Rgba16Float, DeviceType::Cuda).contains(read));
        assert!(!support(Format::R32Uint, DeviceType::Cuda).intersects(read));
    }

    #[test]
    fn no_shader_writes_a_texture_on_cuda() {
        check_written(DeviceType::Vulkan).expect("Vulkan writes it");
        let error = check_written(DeviceType::Cuda).expect_err("CUDA does not");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::CreateTexture);
        assert!(
            error.to_string().contains("write into a buffer instead"),
            "{error}"
        );
        for format in [Format::Rgba16Float, Format::R32Uint] {
            assert!(!support(format, DeviceType::Cuda).contains(FormatSupport::STORAGE));
        }
    }

    #[test]
    fn each_flag_of_the_support_comes_from_the_flags_of_the_header() {
        let raw = |flags: &[slang_rhi_sys::FormatSupport]| {
            slang_rhi_sys::FormatSupport(flags.iter().fold(0, |bits, flag| bits | flag.0))
        };
        for (flags, expected) in [
            (
                raw(&[slang_rhi_sys::FormatSupport::ShaderLoad]),
                FormatSupport::empty(),
            ),
            (
                raw(&[
                    slang_rhi_sys::FormatSupport::Texture,
                    slang_rhi_sys::FormatSupport::ShaderLoad,
                ]),
                FormatSupport::SAMPLED,
            ),
            (
                raw(&[slang_rhi_sys::FormatSupport::ShaderSample]),
                FormatSupport::LINEAR_FILTER,
            ),
            (
                raw(&[slang_rhi_sys::FormatSupport::RenderTarget]),
                FormatSupport::RENDER_TARGET,
            ),
            (
                raw(&[slang_rhi_sys::FormatSupport::Blendable]),
                FormatSupport::BLEND,
            ),
            (
                raw(&[slang_rhi_sys::FormatSupport::ShaderUavLoad]),
                FormatSupport::empty(),
            ),
            (
                raw(&[slang_rhi_sys::FormatSupport::ShaderUavStore]),
                FormatSupport::empty(),
            ),
            (
                raw(&[
                    slang_rhi_sys::FormatSupport::Texture,
                    slang_rhi_sys::FormatSupport::ShaderUavLoad,
                    slang_rhi_sys::FormatSupport::ShaderUavStore,
                ]),
                FormatSupport::STORAGE,
            ),
        ] {
            assert_eq!(
                FormatSupport::from_raw(Format::Rgba16Float, DeviceType::Vulkan, flags),
                expected,
                "{flags:?}"
            );
        }
    }
}
