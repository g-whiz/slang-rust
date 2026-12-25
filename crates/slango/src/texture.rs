use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};

const CREATE: &str = "create a texture";
const READ: &str = "read a texture";
const CONVERT: &str = "convert a texture format";

/// A two-dimensional image on the GPU of a [`Device`], which a shader samples
/// as a `Texture2D` and a draw draws into.
///
/// Create one from pixels with [`Texture::from_pixels`], or filled with zeros
/// in a [`TextureFormat`] with [`Texture::zeroed`], and copy its pixels back
/// with [`Texture::read`]. A texture has one level of detail and one sample
/// per pixel, and keeps its size and format for its whole life. Its pixels
/// are in rows from the top, so the texture coordinates (0, 0) of a shader
/// address its top-left pixel.
///
/// A texture of a colour format can be sampled, read, and drawn into as the
/// colour target of a [`Draw`](crate::Draw). A texture of the depth format
/// [`TextureFormat::Depth32Float`] can only serve as the depth target of a
/// draw, so it is neither sampled nor read.
///
/// Cloning a texture is cheap and returns another handle to the same texture
/// on the GPU. A texture keeps its [`Device`] alive.
///
/// A texture is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], because the crate keeps all the GPU objects of a
/// device on one thread whatever graphics library runs them. A program sends
/// results to other threads as plain data, such as the vector that
/// [`Texture::read`] returns. This program does not compile, because a
/// texture is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Texture>();
/// ```
///
/// This program does not compile either, because a texture is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Texture>();
/// ```
///
/// # Examples
///
/// See the example of [`Texture::from_pixels`].
#[derive(Clone)]
pub struct Texture {
    device: Device,
    inner: backend::Texture,
    size: [u32; 2],
    format: TextureFormat,
    identity: Rc<()>,
    thread_bound: PhantomData<*const ()>,
}

impl Texture {
    /// Creates a texture of `[width, height]` pixels in a colour format on the
    /// device from its pixels, in rows from the top.
    ///
    /// Each pixel is its four bytes in the order of the format, as
    /// [`Texture::read`] returns them: `[red, green, blue, alpha]` for
    /// [`ColourFormat::Rgba8Unorm`] and [`ColourFormat::Rgba8UnormSrgb`], and
    /// `[blue, green, red, alpha]` for [`ColourFormat::Bgra8Unorm`] and
    /// [`ColourFormat::Bgra8UnormSrgb`]. The pixels of an image file are
    /// usually encoded in sRGB, so give them the format
    /// [`ColourFormat::Rgba8UnormSrgb`], with which a shader samples linear
    /// colours.
    ///
    /// # Examples
    ///
    /// This example creates a texture of two by one pixels, a red one on the
    /// left and a blue one on the right, and reads it back. It needs a GPU
    /// driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{ColourFormat, Device, DeviceOptions, Texture, TextureFormat};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let pixels = [[255, 0, 0, 255], [0, 0, 255, 255]];
    /// let image = Texture::from_pixels(&device, [2, 1], ColourFormat::Rgba8Unorm, &pixels)?;
    /// assert_eq!(image.size(), [2, 1]);
    /// assert_eq!(image.format(), TextureFormat::Rgba8Unorm);
    /// assert_eq!(image.read()?, pixels);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// width or the height is zero or exceeds the largest texture that the
    /// device allows, or when the number of pixels is not the width times the
    /// height, of kind [`ErrorKind::Unsupported`] on a device of the type
    /// `DeviceType::Cpu`, which has no textures, and of kind
    /// [`ErrorKind::Backend`] when the backend reports an error, such as a
    /// lack of memory, while it creates the texture.
    pub fn from_pixels(
        device: &Device,
        size: [u32; 2],
        format: ColourFormat,
        pixels: &[[u8; 4]],
    ) -> Result<Self> {
        check_size(size, device.backend().max_texture_dimension())?;
        check_pixel_count(size, pixels.len())?;
        device.backend().check_textures(CREATE)?;
        let bytes: Vec<u8> = pixels.iter().flatten().copied().collect();
        let format = format.into();
        let inner = backend::Texture::from_pixels(device.backend(), size, format, &bytes)?;
        Ok(Self::from_backend(device, inner, size, format))
    }

    /// Creates a texture of `[width, height]` pixels in a format on the
    /// device, whose bytes are all zero.
    ///
    /// # Examples
    ///
    /// This example creates a texture of four by four pixels and reads its
    /// zeros back. It needs a GPU driver or a software driver at run time, so
    /// it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Texture, TextureFormat};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let target = Texture::zeroed(&device, [4, 4], TextureFormat::Bgra8Unorm)?;
    /// assert_eq!(target.read()?, [[0; 4]; 16]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// width or the height is zero or exceeds the largest texture that the
    /// device allows, of kind [`ErrorKind::Unsupported`] on a device of the
    /// type `DeviceType::Cpu`, which has no textures, and of kind
    /// [`ErrorKind::Backend`] when the backend reports an error, such as a
    /// lack of memory, while it creates the texture.
    pub fn zeroed(device: &Device, size: [u32; 2], format: TextureFormat) -> Result<Self> {
        check_size(size, device.backend().max_texture_dimension())?;
        device.backend().check_textures(CREATE)?;
        let inner = backend::Texture::zeroed(device.backend(), size, format)?;
        Ok(Self::from_backend(device, inner, size, format))
    }

    /// Wraps a backend texture of `device` with its size and format.
    pub(crate) fn from_backend(
        device: &Device,
        inner: backend::Texture,
        size: [u32; 2],
        format: TextureFormat,
    ) -> Self {
        Self {
            device: device.clone(),
            inner,
            size,
            format,
            identity: Rc::new(()),
            thread_bound: PhantomData,
        }
    }

    /// Returns the size of the texture as `[width, height]` in pixels.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::from_pixels`].
    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Returns the format of the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::from_pixels`].
    #[must_use]
    pub fn format(&self) -> TextureFormat {
        self.format
    }

    /// Copies the pixels of a texture of a colour format back from the GPU,
    /// in rows from the top, each pixel as its four bytes in the order of its
    /// format.
    ///
    /// A pixel of [`TextureFormat::Rgba8Unorm`] is `[red, green, blue,
    /// alpha]`, and one of [`TextureFormat::Bgra8Unorm`] is `[blue, green,
    /// red, alpha]`. The call blocks until every kernel and draw that the
    /// device ran or queued before it has finished, as
    /// [`Buffer::read`](crate::Buffer::read) does.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::from_pixels`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// texture has the depth format [`TextureFormat::Depth32Float`], or was
    /// made from a wgpu texture view by `wgpu_30::texture_from_view` and its
    /// wgpu texture lacks the usage `COPY_SRC`, and of kind
    /// [`ErrorKind::Backend`] when wgpu, or slang-rhi with the feature `rhi`,
    /// reports an error while it copies the texture or reads the copy.
    pub fn read(&self) -> Result<Vec<[u8; 4]>> {
        check_readable(self.format, self.inner.can_copy_from())?;
        self.inner.read_pixels(self.device.backend(), self.size)
    }

    /// Returns the device of the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Returns whether the texture was created on `device` or a clone of it,
    /// and not on another [`Device`], even one built from the same wgpu
    /// device.
    /// Returns a number that this texture and its clones share and that no
    /// other texture that is alive at the same time has.
    pub(crate) fn identity(&self) -> usize {
        Rc::as_ptr(&self.identity).addr()
    }

    /// Returns the allocation whose address is the identity of the texture.
    pub(crate) fn shared_identity(&self) -> &Rc<()> {
        &self.identity
    }

    pub(crate) fn is_on(&self, device: &Device) -> bool {
        self.device == *device
    }

    /// Returns whether a shader can sample the texture.
    pub(crate) fn is_sampleable(&self) -> bool {
        self.inner.is_sampleable()
    }

    /// Returns whether a draw can draw into the texture or test and write
    /// its depths.
    pub(crate) fn is_attachable(&self) -> bool {
        self.inner.is_attachable()
    }

    pub(crate) fn backend(&self) -> &backend::Texture {
        &self.inner
    }
}

impl fmt::Debug for Texture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Texture")
            .field("size", &self.size)
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

/// The format of the pixels of a [`Texture`].
///
/// Each colour format has four channels of 8 bits, which a shader reads as
/// numbers from 0.0 to 1.0, in the channel order and byte order that its
/// name gives. A format whose name ends in `Srgb` stores its colour
/// channels in the sRGB encoding, which the GPU converts to linear values
/// when a shader samples it. The enumeration is non-exhaustive, so a later
/// version can add formats, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Texture::zeroed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextureFormat {
    /// Red, green, blue, and alpha, each a byte, in that byte order.
    Rgba8Unorm,
    /// Red, green, blue, and alpha, in that byte order, with the colour in
    /// the sRGB encoding.
    Rgba8UnormSrgb,
    /// Blue, green, red, and alpha, each a byte, in that byte order, which a
    /// shader still reads as red, green, blue, and alpha.
    Bgra8Unorm,
    /// Blue, green, red, and alpha, in that byte order, with the colour in
    /// the sRGB encoding.
    Bgra8UnormSrgb,
    /// One 32-bit floating-point depth per pixel, for a depth target.
    Depth32Float,
}

impl TextureFormat {
    pub(crate) fn is_depth(self) -> bool {
        match self {
            Self::Depth32Float => true,
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb | Self::Bgra8Unorm | Self::Bgra8UnormSrgb => {
                false
            }
        }
    }
}

/// A [`TextureFormat`] that holds colours, which a render pipeline draws
/// into.
///
/// Every value converts into the [`TextureFormat`] of the same name with
/// [`From`], and a colour format converts back with [`TryFrom`], such as that
/// of a texture that a program draws into. The enumeration is non-exhaustive,
/// so a later version can add formats, and a `match` on it needs a wildcard
/// arm.
///
/// # Examples
///
/// This example chooses the options of a render pipeline for the format of a
/// texture:
///
/// ```
/// use slango::{ColourFormat, RenderPipelineOptions, Texture, TextureFormat};
///
/// fn options_for(target: &Texture) -> slango::Result<RenderPipelineOptions> {
///     let format = ColourFormat::try_from(target.format())?;
///     Ok(RenderPipelineOptions::default().with_colour_format(format))
/// }
/// # let _ = options_for;
///
/// assert_eq!(TextureFormat::from(ColourFormat::Bgra8Unorm), TextureFormat::Bgra8Unorm);
/// assert!(ColourFormat::try_from(TextureFormat::Depth32Float).is_err());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ColourFormat {
    /// The format [`TextureFormat::Rgba8Unorm`].
    Rgba8Unorm,
    /// The format [`TextureFormat::Rgba8UnormSrgb`].
    Rgba8UnormSrgb,
    /// The format [`TextureFormat::Bgra8Unorm`].
    Bgra8Unorm,
    /// The format [`TextureFormat::Bgra8UnormSrgb`].
    Bgra8UnormSrgb,
}

impl From<ColourFormat> for TextureFormat {
    fn from(format: ColourFormat) -> Self {
        match format {
            ColourFormat::Rgba8Unorm => Self::Rgba8Unorm,
            ColourFormat::Rgba8UnormSrgb => Self::Rgba8UnormSrgb,
            ColourFormat::Bgra8Unorm => Self::Bgra8Unorm,
            ColourFormat::Bgra8UnormSrgb => Self::Bgra8UnormSrgb,
        }
    }
}

impl TryFrom<TextureFormat> for ColourFormat {
    type Error = Error;

    /// Returns the colour format of the same name.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] for a depth
    /// format.
    fn try_from(format: TextureFormat) -> Result<Self> {
        match format {
            TextureFormat::Rgba8Unorm => Ok(Self::Rgba8Unorm),
            TextureFormat::Rgba8UnormSrgb => Ok(Self::Rgba8UnormSrgb),
            TextureFormat::Bgra8Unorm => Ok(Self::Bgra8Unorm),
            TextureFormat::Bgra8UnormSrgb => Ok(Self::Bgra8UnormSrgb),
            TextureFormat::Depth32Float => Err(Error::new(ErrorKind::InvalidArgument, CONVERT)
                .with_detail(format!("{format:?} is a depth format and no colour format"))),
        }
    }
}

/// A [`TextureFormat`] that holds depths, which the depth target of a render
/// pipeline has.
///
/// Every value converts into the [`TextureFormat`] of the same name with
/// [`From`], and a depth format converts back with [`TryFrom`]. The
/// enumeration is non-exhaustive, so a later version can add formats, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// ```
/// use slango::{DepthFormat, TextureFormat};
///
/// assert_eq!(TextureFormat::from(DepthFormat::Depth32Float), TextureFormat::Depth32Float);
/// assert_eq!(DepthFormat::try_from(TextureFormat::Depth32Float)?, DepthFormat::Depth32Float);
/// assert!(DepthFormat::try_from(TextureFormat::Rgba8Unorm).is_err());
/// # Ok::<(), slango::Error>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DepthFormat {
    /// The format [`TextureFormat::Depth32Float`].
    Depth32Float,
}

impl From<DepthFormat> for TextureFormat {
    fn from(format: DepthFormat) -> Self {
        match format {
            DepthFormat::Depth32Float => Self::Depth32Float,
        }
    }
}

impl TryFrom<TextureFormat> for DepthFormat {
    type Error = Error;

    /// Returns the depth format of the same name.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] for a
    /// colour format.
    fn try_from(format: TextureFormat) -> Result<Self> {
        match format {
            TextureFormat::Depth32Float => Ok(Self::Depth32Float),
            TextureFormat::Rgba8Unorm
            | TextureFormat::Rgba8UnormSrgb
            | TextureFormat::Bgra8Unorm
            | TextureFormat::Bgra8UnormSrgb => Err(Error::new(ErrorKind::InvalidArgument, CONVERT)
                .with_detail(format!("{format:?} is a colour format and no depth format"))),
        }
    }
}

/// Fails with [`ErrorKind::InvalidArgument`] when a width or height is zero
/// or exceeds the device's `limit`.
fn check_size(size: [u32; 2], limit: u32) -> Result<()> {
    let [width, height] = size;
    if width == 0 || height == 0 {
        return Err(
            Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(format!(
                "a texture needs a width and a height of at least 1 pixel, and the size is {width} by {height}"
            )),
        );
    }
    if width > limit || height > limit {
        return Err(
            Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(format!(
                "a texture of {width} by {height} pixels exceeds the largest texture that the device allows, {limit} by {limit} pixels"
            )),
        );
    }
    Ok(())
}

/// Fails with [`ErrorKind::InvalidArgument`] when `count` pixels are not the
/// width times the height of `size`.
fn check_pixel_count(size: [u32; 2], count: usize) -> Result<()> {
    let [width, height] = size;
    let needed = u64::from(width) * u64::from(height);
    if u64::try_from(count).is_ok_and(|count| count == needed) {
        return Ok(());
    }
    Err(
        Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(format!(
            "a texture of {width} by {height} pixels needs {needed} pixels, and {count} are given"
        )),
    )
}

/// Fails with [`ErrorKind::InvalidArgument`] when a texture of `format`,
/// which a copy can or cannot read as `copy_source` says, cannot be read.
fn check_readable(format: TextureFormat, copy_source: bool) -> Result<()> {
    if format.is_depth() {
        return Err(
            Error::new(ErrorKind::InvalidArgument, READ).with_detail(format!(
                "the texture has the depth format {format:?}, whose depths cannot be read as pixels"
            )),
        );
    }
    if !copy_source {
        return Err(
            Error::new(ErrorKind::InvalidArgument, READ).with_detail(format!(
                "the texture lacks the usage {}, which a read needs",
                backend::COPY_USAGE
            )),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
