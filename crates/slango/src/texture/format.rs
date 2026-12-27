use super::TextureFormat;
use super::element::{TexelData, TexelScalar};
use crate::device::Device;
use crate::error::Result;

const SUPPORT: &str = "read what a device supports of a texture format";

/// The numbers that a shader reads from or writes to a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TexelKind {
    Float,
    Sint,
    Uint,
}

impl TexelKind {
    /// Returns the Slang name of the scalar type of the numbers.
    pub(crate) fn slang_name(self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::Sint => "int",
            Self::Uint => "uint",
        }
    }
}

impl TextureFormat {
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
            | Self::Depth32Float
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

    /// Returns the numbers that hold one texel of the format in memory.
    pub(crate) fn data(self) -> TexelData {
        let (scalar, channels) = match self {
            Self::R8Unorm | Self::R8Uint => (TexelScalar::U8, 1),
            Self::Rg8Unorm => (TexelScalar::U8, 2),
            Self::Rgba8Unorm
            | Self::Rgba8UnormSrgb
            | Self::Bgra8Unorm
            | Self::Bgra8UnormSrgb
            | Self::Rgba8Uint => (TexelScalar::U8, 4),
            Self::R16Uint | Self::R16Float => (TexelScalar::U16, 1),
            Self::Rg16Float => (TexelScalar::U16, 2),
            Self::Rgba16Float => (TexelScalar::U16, 4),
            Self::R32Uint | Self::R11G11B10Float => (TexelScalar::U32, 1),
            Self::Rg32Uint => (TexelScalar::U32, 2),
            Self::Rgba32Uint => (TexelScalar::U32, 4),
            Self::R32Sint => (TexelScalar::I32, 1),
            Self::Rgba32Sint => (TexelScalar::I32, 4),
            Self::R32Float | Self::Depth32Float => (TexelScalar::F32, 1),
            Self::Rg32Float => (TexelScalar::F32, 2),
            Self::Rgba32Float => (TexelScalar::F32, 4),
        };
        TexelData { scalar, channels }
    }

    /// Returns whether the format has four normalized channels of 8 bits,
    /// which every device with render pipelines samples, filters, draws into,
    /// and blends.
    ///
    /// A CUDA device has no render pipelines and lacks the formats that start
    /// with `Bgra`.
    pub(crate) fn is_universal(self) -> bool {
        matches!(
            self,
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb | Self::Bgra8Unorm | Self::Bgra8UnormSrgb
        )
    }

    /// Returns whether a sampler can filter the texels of a texture of the
    /// format on a device that supports `support` of it.
    pub(crate) fn is_filterable(self, support: FormatSupport) -> bool {
        self.is_universal() || support.contains(FormatSupport::LINEAR_FILTER)
    }

    /// Returns whether a draw can draw into a texture of the format on a
    /// device that supports `support` of it.
    pub(crate) fn is_drawable(self, support: FormatSupport) -> bool {
        self.is_universal()
            || (self.kind() == TexelKind::Float
                && !self.is_depth()
                && support.contains(FormatSupport::RENDER_TARGET))
    }
}

bitflags::bitflags! {
    /// What a device supports of a texture of one [`TextureFormat`], which
    /// [`Device::format_support`] returns.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::format_support`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct FormatSupport: u32 {
        /// A shader reads the texture through a parameter such as a
        /// `Texture2D`.
        const SAMPLED = 1;
        /// A sampler with [`FilterMode::Linear`](crate::FilterMode::Linear)
        /// filters the texels of the texture, or the results of its comparisons.
        const LINEAR_FILTER = 1 << 1;
        /// A draw draws into the texture as its colour target, which no
        /// format of integers can be.
        const RENDER_TARGET = 1 << 2;
        /// A render pipeline blends its colours over the texture with
        /// [`Blend::Alpha`](crate::Blend::Alpha).
        const BLEND = 1 << 3;
        /// A draw uses the texture as its depth target.
        const DEPTH_STENCIL = 1 << 4;
        /// A kernel reads and writes the texture through a parameter such as
        /// a `RWTexture2D`, which needs
        /// [`TextureOptions::with_storage`](crate::TextureOptions::with_storage).
        const STORAGE = 1 << 5;
    }
}

impl Device {
    /// Returns what the device supports of a texture of the format `format`.
    ///
    /// Every device with render pipelines samples, filters, draws into, and
    /// blends the formats of four normalized channels of 8 bits, such as
    /// [`TextureFormat::Rgba8Unorm`]. Ask before you use another format, and
    /// choose another one when the device lacks a use that you need.
    ///
    /// # Examples
    ///
    /// This example creates a high dynamic range image that a kernel writes
    /// when the device offers it. It needs a GPU driver or a software driver
    /// at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, FormatSupport, Texture, TextureFormat, TextureOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let format = TextureFormat::Rgba16Float;
    /// if device.format_support(format)?.contains(FormatSupport::STORAGE) {
    ///     let options = TextureOptions::new_2d([256, 256], format).with_storage();
    ///     let image = Texture::new(&device, &options)?;
    ///     assert_eq!(image.format(), format);
    /// }
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) on a device
    /// without textures, a CPU device, and of kind
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) when the backend
    /// reports an error.
    ///
    /// # Platform support
    ///
    /// No format has [`FormatSupport::STORAGE`] on the backend `wgpu`, which
    /// offers no read-write textures. A CUDA device draws into no texture, and
    /// no shader writes one there. It also lacks
    /// [`TextureFormat::R11G11B10Float`] and the formats that start with
    /// `Bgra`. A device of Direct3D 12 does not report
    /// [`FormatSupport::DEPTH_STENCIL`] for [`TextureFormat::Depth32Float`],
    /// although it offers the use.
    pub fn format_support(&self, format: TextureFormat) -> Result<FormatSupport> {
        self.backend().check_textures(SUPPORT)?;
        let support = self.backend().format_support(SUPPORT, format)?;
        if format.kind() == TexelKind::Float {
            return Ok(support);
        }
        Ok(support.difference(FormatSupport::RENDER_TARGET | FormatSupport::BLEND))
    }
}

#[cfg(test)]
mod tests {
    use super::{FormatSupport, TexelKind};
    use crate::texture::tests::FORMATS;
    use crate::texture::{ColourFormat, TextureFormat};

    #[test]
    fn the_universal_formats_need_no_report_of_the_device() {
        for format in FORMATS {
            let universal = format.is_universal();
            let none = FormatSupport::empty();
            assert_eq!(format.is_filterable(none), universal, "{format:?}");
            assert_eq!(format.is_drawable(none), universal, "{format:?}");
            assert_eq!(
                format.is_drawable(FormatSupport::all()),
                ColourFormat::try_from(format).is_ok(),
                "{format:?}"
            );
            assert!(format.is_filterable(FormatSupport::LINEAR_FILTER));
        }
    }

    #[test]
    fn a_shader_reads_only_the_formats_of_integers_as_integers() {
        for (format, kind) in [
            (TextureFormat::Rgba8Uint, TexelKind::Uint),
            (TextureFormat::R16Uint, TexelKind::Uint),
            (TextureFormat::Rgba32Sint, TexelKind::Sint),
            (TextureFormat::R8Unorm, TexelKind::Float),
            (TextureFormat::Rgba8UnormSrgb, TexelKind::Float),
            (TextureFormat::R11G11B10Float, TexelKind::Float),
            (TextureFormat::Depth32Float, TexelKind::Float),
        ] {
            assert_eq!(format.kind(), kind, "{format:?}");
        }
    }
}
