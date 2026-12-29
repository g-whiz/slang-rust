use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};

mod element;
mod format;
mod mips;
mod options;
mod parameter;

pub use element::TextureElement;
pub(crate) use element::with_room;
use element::{SealedTextureElement as _, TexelData, from_bytes, to_bytes};
pub use format::FormatSupport;
pub(crate) use format::TexelKind;
pub(crate) use mips::MipCache;
pub(crate) use options::{TextureLayout, TextureLimits};
pub use options::{TextureOptions, TextureShape};
pub(crate) use parameter::{
    SamplerFacts, TextureFacts, TextureType, UsedTexture, check_bound_sampler, check_bound_texture,
    check_pairs, check_shared_levels, shared_level,
};

const CREATE: &str = "create a texture";
const READ: &str = "read a texture";
const WRITE: &str = "write a texture";
const LEVEL: &str = "take a mip level of a texture";
const CONVERT: &str = "convert a texture format";

/// An image on the GPU of a [`Device`], which a shader reads, a kernel can
/// write, and a draw can draw into.
///
/// Create a two-dimensional image from pixels of four bytes with
/// [`Texture::from_pixels`], or filled with zeros in a [`TextureFormat`] with
/// [`Texture::zeroed`], and copy its pixels back with [`Texture::read`]. For
/// an array, a volume, a cube, mip levels, or a texture that a shader writes,
/// describe the texture with [`TextureOptions`] and create it with
/// [`Texture::new`] or [`Texture::from_data`].
///
/// A texture has one sample per pixel and keeps its shape, size, and format
/// for its whole life. Its texels are in rows from the top, so the texture
/// coordinates (0, 0) of a shader address its top-left pixel. Its memory never
/// holds undefined values: what a program does not give is zero.
///
/// A two-dimensional texture of a format of [`ColourFormat`] is also the colour
/// target of a [`Draw`](crate::Draw), one mip level at a time. A texture of the
/// depth format [`TextureFormat::Depth32Float`] is the depth target of a draw,
/// and a shader can read its depths afterwards, but a program cannot.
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
    /// The part of the texture that the handle covers.
    layout: TextureLayout,
    /// The mip level of the texture that is level 0 of the handle.
    first_level: u32,
    /// What every handle to one texture shares, so that a call finds two
    /// handles to it.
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
    /// device allows, when the number of pixels is not the width times the
    /// height, or when the format does not have four channels of 8 bits, of
    /// kind [`ErrorKind::Unsupported`] on a device of the type
    /// `DeviceType::Cpu`, which has no textures, and of kind
    /// [`ErrorKind::Backend`] when the backend reports an error, such as a
    /// lack of memory, while it creates the texture.
    pub fn from_pixels(
        device: &Device,
        size: [u32; 2],
        format: ColourFormat,
        pixels: &[[u8; 4]],
    ) -> Result<Self> {
        let format = TextureFormat::from(format);
        if format.data() != <[u8; 4]>::DATA {
            return Err(
                Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(format!(
                    "a pixel of the format {format:?} is not four bytes, so give its texels to `Texture::from_data`"
                )),
            );
        }
        let layout =
            TextureOptions::new_2d(size, format).layout(&device.backend().texture_limits())?;
        check_pixel_count(size, pixels.len())?;
        Self::create(device, layout, false, Some(pixels.as_flattened()))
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
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the width or the height is zero or
    ///   exceeds the largest texture that the device allows, or when the host
    ///   has no memory for the zeros of the texture, which only a build with
    ///   the feature `rhi` needs.
    /// - [`ErrorKind::Unsupported`] on a device of the type `DeviceType::Cpu`,
    ///   which has no textures.
    /// - [`ErrorKind::Backend`] when the backend reports an error, such as a
    ///   lack of memory, while it creates the texture.
    pub fn zeroed(device: &Device, size: [u32; 2], format: TextureFormat) -> Result<Self> {
        Self::new(device, &TextureOptions::new_2d(size, format))
    }

    /// Creates the texture that `options` describes on the device, whose
    /// texels are all zero in every mip level and layer.
    ///
    /// # Examples
    ///
    /// This example lets a kernel write an image of floating-point numbers and
    /// reads it back. It needs the feature `rhi` and a GPU driver at run time,
    /// so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Texture, TextureFormat, TextureOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "ramp",
    ///     r#"
    ///         [format("rgba32f")]
    ///         RWTexture2D<float4> image;
    ///
    ///         [shader("compute")]
    ///         [numthreads(1, 1, 1)]
    ///         void ramp(uint3 id : SV_DispatchThreadID) { image[id.xy] = float4(id.xy, 1000.0, 1.0); }
    ///     "#,
    /// )?;
    /// let options = TextureOptions::new_2d([2, 1], TextureFormat::Rgba32Float).with_storage();
    /// let image = Texture::new(&device, &options)?;
    /// module.kernel("ramp")?.call().texture("image", &image).dispatch([2, 1, 1])?;
    /// assert_eq!(
    ///     image.read_level::<[f32; 4]>(0, 0)?,
    ///     [[0.0, 0.0, 1000.0, 1.0], [1.0, 0.0, 1000.0, 1.0]]
    /// );
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the extent, the number of layers,
    ///   or the number of mip levels is zero or exceeds what the device or the
    ///   shape allows, when a texture of a depth format is not
    ///   two-dimensional, has several mip levels, or is one that a shader
    ///   writes, or when the host has no memory for the zeros of one mip level,
    ///   which only a build with the feature `rhi` needs.
    /// - [`ErrorKind::Unsupported`] when the device does not support the format
    ///   for a use that the options ask for, which the message names, for a
    ///   texture that a shader writes with the feature `wgpu`, for a texture
    ///   that a CUDA device does not offer, such as one that a shader writes,
    ///   and for every texture on a device of the type `DeviceType::Cpu`.
    /// - [`ErrorKind::Backend`] when the backend reports an error, such as a
    ///   lack of memory, while it creates the texture, or when a Vulkan device
    ///   does not support [`TextureFormat::Depth32Float`] as a depth target with
    ///   the feature `rhi`.
    pub fn new(device: &Device, options: &TextureOptions) -> Result<Self> {
        let layout = options.layout(&device.backend().texture_limits())?;
        Self::create(device, layout, options.has_storage(), None)
    }

    /// Creates the texture that `options` describes on the device, with
    /// `data` as mip level 0.
    ///
    /// The data holds the texels of one layer after the other, each in rows
    /// from the top, and for a three-dimensional texture slice after slice.
    /// The element `T` matches the format, as [`TextureElement`] states. Every
    /// other mip level is zero until [`Texture::generate_mip_levels`] or
    /// [`Texture::write_level`] fills it.
    ///
    /// # Examples
    ///
    /// This example creates a texture of two floating-point colours, one of
    /// them brighter than 1.0. It needs a GPU driver or a software driver at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Texture, TextureFormat, TextureOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let options = TextureOptions::new_2d([2, 1], TextureFormat::Rgba32Float);
    /// let colours = [[0.5_f32, 0.25, 0.0, 1.0], [90.0, 80.0, 70.0, 1.0]];
    /// let image = Texture::from_data(&device, &options, &colours)?;
    /// assert_eq!(image.read_level::<[f32; 4]>(0, 0)?, colours);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// element `T` does not match the format, when `data` does not hold every
    /// texel of level 0 of every layer, for a depth format, or when the host has
    /// no memory for a copy of `data`, and otherwise the errors of
    /// [`Texture::new`].
    pub fn from_data<T: TextureElement>(
        device: &Device,
        options: &TextureOptions,
        data: &[T],
    ) -> Result<Self> {
        let layout = options.layout(&device.backend().texture_limits())?;
        check_element(layout.format, T::DATA, CREATE)?;
        let needed = layout
            .level_texels(0)
            .and_then(|texels| texels.checked_mul(usize::try_from(layout.layers).ok()?));
        if needed != Some(data.len()) {
            let [width, height, depth] = layout.extent;
            return Err(
                Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(format!(
                    "{} layers of {width} by {height} by {depth} texels need {} texels, and {} are given",
                    layout.layers,
                    needed.map_or_else(|| "too many".to_owned(), |needed| needed.to_string()),
                    data.len()
                )),
            );
        }
        Self::create(
            device,
            layout,
            options.has_storage(),
            Some(&to_bytes(data, CREATE)?),
        )
    }

    /// Creates the texture of the valid `layout`, which a shader can write
    /// when `storage` holds, with `level_0` as the bytes of level 0 of each
    /// layer, or zeros.
    fn create(
        device: &Device,
        layout: TextureLayout,
        storage: bool,
        level_0: Option<&[u8]>,
    ) -> Result<Self> {
        let backend = device.backend();
        backend.check_textures(CREATE)?;
        let support = backend.format_support(CREATE, layout.format)?;
        backend::Texture::check_storage(storage)?;
        check_support(layout.format, storage, support)?;
        let inner = backend::Texture::create(backend, &layout, storage, support, level_0)?;
        Ok(Self::from_layout(device, inner, layout))
    }

    /// Wraps a backend texture of `device`, a two-dimensional one of one mip
    /// level, with its size and format.
    #[cfg(feature = "unstable-wgpu-30")]
    pub(crate) fn from_backend(
        device: &Device,
        inner: backend::Texture,
        size: [u32; 2],
        format: TextureFormat,
    ) -> Self {
        Self::from_layout(device, inner, TextureLayout::plain(size, format))
    }

    fn from_layout(device: &Device, inner: backend::Texture, layout: TextureLayout) -> Self {
        Self {
            device: device.clone(),
            inner,
            layout,
            first_level: 0,
            identity: Rc::new(()),
            thread_bound: PhantomData,
        }
    }

    /// Returns the width and the height of the texture as `[width, height]` in
    /// pixels, those of mip level 0.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::from_pixels`].
    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        let [width, height, _] = self.layout.extent;
        [width, height]
    }

    /// Returns the shape of the texture.
    ///
    /// # Examples
    ///
    /// This example describes a texture for a message:
    ///
    /// ```
    /// use slango::{Texture, TextureShape};
    ///
    /// fn describe(texture: &Texture) -> String {
    ///     let [width, height, depth] = texture.extent();
    ///     match texture.shape() {
    ///         TextureShape::D2 => format!("{width} by {height}"),
    ///         TextureShape::D3 => format!("{width} by {height} by {depth}"),
    ///         _ => format!("{} layers of {width} by {height}", texture.layers()),
    ///     }
    /// }
    /// # let _ = describe;
    /// ```
    #[must_use]
    pub fn shape(&self) -> TextureShape {
        self.layout.shape
    }

    /// Returns the extent of the texture as `[width, height, depth]` in
    /// texels, that of mip level 0, with the depth 1 unless the texture is
    /// three-dimensional.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::shape`].
    #[must_use]
    pub fn extent(&self) -> [u32; 3] {
        self.layout.extent
    }

    /// Returns the number of layers of the texture, which is 6 for each cube
    /// and 1 for a texture that is neither an array nor a cube.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::shape`].
    #[must_use]
    pub fn layers(&self) -> u32 {
        self.layout.layers
    }

    /// Returns the number of mip levels of the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::level`].
    #[must_use]
    pub fn mip_levels(&self) -> u32 {
        self.layout.mip_levels
    }

    /// Returns the format of the texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::from_pixels`].
    #[must_use]
    pub fn format(&self) -> TextureFormat {
        self.layout.format
    }

    /// Returns a handle to one mip level of the texture, with all its layers.
    ///
    /// The handle is a texture of one mip level with the extent of that level,
    /// so its level 0 is the level `level` of this texture. A call can bind it,
    /// and a draw can draw into it, like any other texture. A parameter such as
    /// a `RWTexture2D` takes one mip level only, so a kernel writes a texture
    /// of several levels through such handles.
    ///
    /// # Examples
    ///
    /// This example lets a kernel fill each level of a texture. It needs the
    /// feature `rhi` and a GPU driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Kernel, Texture};
    ///
    /// fn fill_levels(fill: &Kernel, texture: &Texture) -> slango::Result<()> {
    ///     for level in 0..texture.mip_levels() {
    ///         let target = texture.level(level)?;
    ///         fill.call().texture("target", &target).dispatch(target.extent())?;
    ///     }
    ///     Ok(())
    /// }
    /// # let _ = fill_levels;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// texture has no such level, of kind [`ErrorKind::Unsupported`] when the
    /// device offers no handle to one level of the texture, and of kind
    /// [`ErrorKind::Backend`] when the backend reports an error while it
    /// creates the handle.
    ///
    /// # Platform support
    ///
    /// A device of the type `DeviceType::Cuda` offers no handle to one level of
    /// a cube with several mip levels. To read one level there, bind the whole
    /// texture and name the level in the shader with `SampleLevel`. An array of
    /// cubes has no such limit, even with one cube.
    pub fn level(&self, level: u32) -> Result<Self> {
        self.check_level(level, LEVEL)?;
        if self.layout.mip_levels == 1 {
            return Ok(self.clone());
        }
        self.part(self.layout.level(level), level, None)
    }

    /// Returns a handle to the layer `layer` of the mip level `level`, both of
    /// which the texture has, as a two-dimensional texture. Only a draw may
    /// take it, as its target.
    fn target(&self, level: u32, layer: u32) -> Result<Self> {
        let [width, height, _] = self.layout.level_extent(level);
        let layout = TextureLayout::plain([width, height], self.layout.format);
        self.part(layout, level, Some(layer))
    }

    /// Returns a handle of the layout `layout` to the mip level `level` of
    /// every layer or of the layer `layer`.
    fn part(&self, layout: TextureLayout, level: u32, layer: Option<u32>) -> Result<Self> {
        let first_level = self.first_level + level;
        Ok(Self {
            device: self.device.clone(),
            inner: self
                .inner
                .part(self.device.backend(), layout.shape, first_level, layer)?,
            layout,
            first_level,
            identity: Rc::clone(&self.identity),
            thread_bound: PhantomData,
        })
    }

    /// Replaces every texel of one mip level of one layer.
    ///
    /// The data has the order and the element that [`Texture::from_data`]
    /// states. The layer is 0 for a texture that is neither an array nor a
    /// cube. The write takes place after every dispatch and draw submitted
    /// before it and before every later one.
    ///
    /// # Examples
    ///
    /// This example fills the second mip level of the third image of an array.
    /// It needs a GPU driver or a software driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Texture, TextureFormat, TextureOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let options =
    ///     TextureOptions::new_2d_array([4, 2], 3, TextureFormat::R8Unorm).with_mip_levels(2);
    /// let images = Texture::new(&device, &options)?;
    /// images.write_level(1, 2, &[10_u8, 20])?;
    /// assert_eq!(images.read_level::<u8>(1, 2)?, [10, 20]);
    /// assert_eq!(images.read_level::<u8>(1, 0)?, [0, 0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// texture has no such level or layer, when the element `T` does not match
    /// the format, when `data` does not hold every texel of the level, when the
    /// host has no memory for a copy of `data`, for a depth format, and for a
    /// texture made from a wgpu texture view by
    /// `wgpu_30::texture_from_view` whose wgpu texture lacks the usage
    /// `COPY_DST`, and of kind [`ErrorKind::Backend`] when the backend reports
    /// an error.
    pub fn write_level<T: TextureElement>(&self, level: u32, layer: u32, data: &[T]) -> Result<()> {
        self.check_part(level, layer, T::DATA, WRITE)?;
        if !self.inner.can_copy_to() {
            return Err(
                Error::new(ErrorKind::InvalidArgument, WRITE).with_detail(format!(
                    "the texture lacks the usage {}, which a write needs",
                    backend::WRITE_USAGE
                )),
            );
        }
        if self.layout.level_texels(level) != Some(data.len()) {
            let [width, height, depth] = self.layout.level_extent(level);
            return Err(
                Error::new(ErrorKind::InvalidArgument, WRITE).with_detail(format!(
                    "the mip level {level} has {width} by {height} by {depth} texels, and {} are given",
                    data.len()
                )),
            );
        }
        self.inner.write(
            self.device.backend(),
            &self.layout.level(level),
            self.first_level + level,
            layer,
            &to_bytes(data, WRITE)?,
        )
    }

    /// Copies one mip level of one layer back from the GPU.
    ///
    /// The texels have the order and the element that [`Texture::from_data`]
    /// states. The layer is 0 for a texture that is neither an array nor a
    /// cube. The call blocks as [`Texture::read`] does.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::write_level`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// texture has no such level or layer, when the element `T` does not match
    /// the format, when the host has no memory for the texels, for a depth
    /// format, and for a texture made from a wgpu texture view by
    /// `wgpu_30::texture_from_view` whose wgpu texture lacks the usage
    /// `COPY_SRC`, and of kind [`ErrorKind::Backend`] when the backend reports
    /// an error.
    pub fn read_level<T: TextureElement>(&self, level: u32, layer: u32) -> Result<Vec<T>> {
        self.check_part(level, layer, T::DATA, READ)?;
        check_copy_source(self.inner.can_copy_from())?;
        self.read_part(level, layer)
    }

    /// Reads the layer `layer` of the mip level `level`, whose texels are `T`.
    fn read_part<T: TextureElement>(&self, level: u32, layer: u32) -> Result<Vec<T>> {
        let bytes = self.inner.read(
            self.device.backend(),
            &self.layout.level(level),
            self.first_level + level,
            layer,
        )?;
        from_bytes(&bytes, READ)
    }

    fn check_level(&self, level: u32, operation: &'static str) -> Result<()> {
        let levels = self.layout.mip_levels;
        if level < levels {
            return Ok(());
        }
        Err(
            Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
                "the texture has {levels} mip levels, and no level {level}"
            )),
        )
    }

    /// Checks that the texture has the layer `layer` of the mip level `level`,
    /// and that the numbers `data` hold its texels.
    fn check_part(
        &self,
        level: u32,
        layer: u32,
        data: TexelData,
        operation: &'static str,
    ) -> Result<()> {
        self.check_level(level, operation)?;
        let layers = self.layout.layers;
        if layer >= layers {
            return Err(
                Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
                    "the texture has {layers} layers, and no layer {layer}"
                )),
            );
        }
        check_element(self.layout.format, data, operation)
    }

    /// Copies the pixels of a two-dimensional texture of four channels of 8
    /// bits back from the GPU, in rows from the top, each pixel as its four
    /// bytes in the order of its format.
    ///
    /// The pixels are those of mip level 0. [`Texture::read_level`] reads every
    /// other level, shape, and colour format.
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
    /// texture is not two-dimensional, has another format than one of four
    /// channels of 8 bits, such as the depth format
    /// [`TextureFormat::Depth32Float`], or was made from a wgpu texture view by
    /// `wgpu_30::texture_from_view` and its wgpu texture lacks the usage
    /// `COPY_SRC`, or when the host has no memory for the texels, and of kind
    /// [`ErrorKind::Backend`] when wgpu, or slang-rhi with the feature `rhi`,
    /// reports an error while it copies the texture or reads the copy.
    pub fn read(&self) -> Result<Vec<[u8; 4]>> {
        let TextureLayout { shape, format, .. } = self.layout;
        check_readable(shape, format, self.inner.can_copy_from())?;
        self.read_part(0, 0)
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

    pub(crate) fn is_on(&self, device: &Device) -> bool {
        self.device == *device
    }

    /// Returns the facts of the texture that the check of a parameter reads.
    pub(crate) fn facts(&self) -> TextureFacts {
        TextureFacts {
            shape: self.layout.shape,
            format: self.layout.format,
            sampleable: self.inner.is_sampleable(),
            storage: self.inner.has_storage(),
            filterable: self.inner.is_filterable(),
            first_level: self.first_level,
            levels: self.layout.mip_levels,
            identity: Rc::as_ptr(&self.identity).addr(),
        }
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
            .field("shape", &self.layout.shape)
            .field("extent", &self.layout.extent)
            .field("layers", &self.layout.layers)
            .field("mip_levels", &self.layout.mip_levels)
            .field("format", &self.layout.format)
            .finish_non_exhaustive()
    }
}

/// The format of the pixels of a [`Texture`].
///
/// The name gives the channels in their order in memory, each with its number
/// of bits, and the kind of their numbers:
///
/// - `Unorm` is an integer without a sign that a shader reads as a number from
///   0.0 to 1.0.
/// - `UnormSrgb` stores its colour channels in the sRGB encoding, which the
///   GPU converts to linear values when a shader reads them.
/// - `Float` is a floating-point number, which can exceed 1.0.
/// - `Uint` and `Sint` are integers without and with a sign, which a shader
///   reads through a parameter of integers, such as a `Texture2D<uint4>`.
///
/// Every device that has textures offers the formats of four normalized
/// channels of 8 bits, except that CUDA lacks the two that start with `Bgra`.
/// [`Device::format_support`] tells what a device supports of the others. The
/// enumeration is non-exhaustive, so a later version can add formats, and a
/// `match` on it needs a wildcard arm.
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
    /// Red of 8 bits, read as a number from 0.0 to 1.0.
    R8Unorm,
    /// Red and green of 8 bits each, read as numbers from 0.0 to 1.0.
    Rg8Unorm,
    /// Red, a 16-bit floating-point number.
    R16Float,
    /// Red and green, each a 16-bit floating-point number.
    Rg16Float,
    /// Red, green, blue, and alpha, each a 16-bit floating-point number, the
    /// common format of a high dynamic range image.
    Rgba16Float,
    /// Red, a 32-bit floating-point number.
    R32Float,
    /// Red and green, each a 32-bit floating-point number.
    Rg32Float,
    /// Red, green, blue, and alpha, each a 32-bit floating-point number.
    Rgba32Float,
    /// Red and green of 11 bits each and blue of 10 bits, floating-point numbers
    /// without a sign, in one 32-bit number with red in its lowest bits.
    R11G11B10Float,
    /// Red, an integer of 8 bits without a sign.
    R8Uint,
    /// Red, green, blue, and alpha, each an integer of 8 bits without a sign.
    Rgba8Uint,
    /// Red, an integer of 16 bits without a sign.
    R16Uint,
    /// Red, an integer of 32 bits without a sign.
    R32Uint,
    /// Red and green, each an integer of 32 bits without a sign.
    Rg32Uint,
    /// Red, green, blue, and alpha, each an integer of 32 bits without a sign.
    Rgba32Uint,
    /// Red, an integer of 32 bits with a sign.
    R32Sint,
    /// Red, green, blue, and alpha, each an integer of 32 bits with a sign.
    Rgba32Sint,
}

impl TextureFormat {
    pub(crate) fn is_depth(self) -> bool {
        self == Self::Depth32Float
    }
}

/// A [`TextureFormat`] that holds normalized or floating-point colours, which
/// a render pipeline draws into.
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
    /// The format [`TextureFormat::R8Unorm`].
    R8Unorm,
    /// The format [`TextureFormat::Rg8Unorm`].
    Rg8Unorm,
    /// The format [`TextureFormat::R16Float`].
    R16Float,
    /// The format [`TextureFormat::Rg16Float`].
    Rg16Float,
    /// The format [`TextureFormat::Rgba16Float`].
    Rgba16Float,
    /// The format [`TextureFormat::R32Float`].
    R32Float,
    /// The format [`TextureFormat::Rg32Float`].
    Rg32Float,
    /// The format [`TextureFormat::Rgba32Float`].
    Rgba32Float,
    /// The format [`TextureFormat::R11G11B10Float`].
    R11G11B10Float,
}

impl From<ColourFormat> for TextureFormat {
    fn from(format: ColourFormat) -> Self {
        match format {
            ColourFormat::Rgba8Unorm => Self::Rgba8Unorm,
            ColourFormat::Rgba8UnormSrgb => Self::Rgba8UnormSrgb,
            ColourFormat::Bgra8Unorm => Self::Bgra8Unorm,
            ColourFormat::Bgra8UnormSrgb => Self::Bgra8UnormSrgb,
            ColourFormat::R8Unorm => Self::R8Unorm,
            ColourFormat::Rg8Unorm => Self::Rg8Unorm,
            ColourFormat::R16Float => Self::R16Float,
            ColourFormat::Rg16Float => Self::Rg16Float,
            ColourFormat::Rgba16Float => Self::Rgba16Float,
            ColourFormat::R32Float => Self::R32Float,
            ColourFormat::Rg32Float => Self::Rg32Float,
            ColourFormat::Rgba32Float => Self::Rgba32Float,
            ColourFormat::R11G11B10Float => Self::R11G11B10Float,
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
    /// format and for a format of integers, which a draw cannot draw into.
    fn try_from(format: TextureFormat) -> Result<Self> {
        match format {
            TextureFormat::Rgba8Unorm => Ok(Self::Rgba8Unorm),
            TextureFormat::Rgba8UnormSrgb => Ok(Self::Rgba8UnormSrgb),
            TextureFormat::Bgra8Unorm => Ok(Self::Bgra8Unorm),
            TextureFormat::Bgra8UnormSrgb => Ok(Self::Bgra8UnormSrgb),
            TextureFormat::R8Unorm => Ok(Self::R8Unorm),
            TextureFormat::Rg8Unorm => Ok(Self::Rg8Unorm),
            TextureFormat::R16Float => Ok(Self::R16Float),
            TextureFormat::Rg16Float => Ok(Self::Rg16Float),
            TextureFormat::Rgba16Float => Ok(Self::Rgba16Float),
            TextureFormat::R32Float => Ok(Self::R32Float),
            TextureFormat::Rg32Float => Ok(Self::Rg32Float),
            TextureFormat::Rgba32Float => Ok(Self::Rgba32Float),
            TextureFormat::R11G11B10Float => Ok(Self::R11G11B10Float),
            TextureFormat::Depth32Float => Err(Error::new(ErrorKind::InvalidArgument, CONVERT)
                .with_detail(format!("{format:?} is a depth format and no colour format"))),
            TextureFormat::R8Uint
            | TextureFormat::Rgba8Uint
            | TextureFormat::R16Uint
            | TextureFormat::R32Uint
            | TextureFormat::Rg32Uint
            | TextureFormat::Rgba32Uint
            | TextureFormat::R32Sint
            | TextureFormat::Rgba32Sint => Err(Error::new(ErrorKind::InvalidArgument, CONVERT)
                .with_detail(format!(
                    "{format:?} is a format of integers and no colour format"
                ))),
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
        if format.is_depth() {
            return Ok(Self::Depth32Float);
        }
        Err(Error::new(ErrorKind::InvalidArgument, CONVERT)
            .with_detail(format!("{format:?} is a colour format and no depth format")))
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

/// Fails with [`ErrorKind::InvalidArgument`] when [`Texture::read`] cannot read
/// a texture of `shape` and `format`, which a copy can or cannot read as
/// `copy_source` says.
fn check_readable(shape: TextureShape, format: TextureFormat, copy_source: bool) -> Result<()> {
    let invalid =
        |detail: String| Err(Error::new(ErrorKind::InvalidArgument, READ).with_detail(detail));
    if format.is_depth() {
        return invalid(format!(
            "the texture has the depth format {format:?}, whose depths cannot be read as pixels"
        ));
    }
    if shape != TextureShape::D2 || format.data() != <[u8; 4]>::DATA {
        return invalid(format!(
            "the texture is a `{}` of the format {format:?}, and only a `Texture2D` of a format with four channels of 8 bits has pixels of four bytes, so read its texels with `read_level`",
            shape.slang_name()
        ));
    }
    check_copy_source(copy_source)
}

fn check_copy_source(copy_source: bool) -> Result<()> {
    if copy_source {
        return Ok(());
    }
    Err(
        Error::new(ErrorKind::InvalidArgument, READ).with_detail(format!(
            "the texture lacks the usage {}, which a read needs",
            backend::COPY_USAGE
        )),
    )
}

/// Fails with [`ErrorKind::InvalidArgument`] when the numbers `data` do not
/// hold a texel of `format`, or when the format holds depths, which no program
/// gives or reads.
fn check_element(format: TextureFormat, data: TexelData, operation: &'static str) -> Result<()> {
    let detail = if format.is_depth() {
        format!("the texels of the depth format {format:?} cannot be written or read")
    } else if format.data() != data {
        format!(
            "a texel of the format {format:?} is a `{}`, and the data has elements of the type `{data}`",
            format.data()
        )
    } else {
        return Ok(());
    };
    Err(Error::new(ErrorKind::InvalidArgument, operation).with_detail(detail))
}

/// Fails with [`ErrorKind::Unsupported`] when a device that supports `support`
/// of `format` lacks a use of a texture that a shader reads, and also writes
/// when `storage` holds.
fn check_support(format: TextureFormat, storage: bool, support: FormatSupport) -> Result<()> {
    let lacks = |uses| !support.contains(uses);
    let what = if !format.is_universal() && !format.is_depth() && lacks(FormatSupport::SAMPLED) {
        "reads"
    } else if storage && lacks(FormatSupport::STORAGE) {
        "reads and writes"
    } else {
        return Ok(());
    };
    Err(
        Error::new(ErrorKind::Unsupported, CREATE).with_detail(format!(
            "the device does not support the format {format:?} for a texture that a shader {what}"
        )),
    )
}

#[cfg(test)]
pub(crate) mod tests;
