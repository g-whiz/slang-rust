use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;
use std::rc::Rc;

use raw_window_handle::{
    HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};

use crate::command::CommandQueue;
use crate::device::{Device, DeviceType};
use crate::error::{self, Error, Operation, Result};
use crate::format::{Format, FormatSupport};
use crate::surface::blit::Blit;
use crate::surface::frame::NativeSurface;
use crate::texture::{Texture, TextureDesc, TextureDimension, TextureUsage};

mod blit;
mod frame;

/// What [`Surface::present`] did with the texture.
///
/// The enumeration is non-exhaustive, so a later version can add values, and
/// a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Surface`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[must_use = "an outdated surface shows nothing until the program configures it again"]
#[non_exhaustive]
pub enum PresentStatus {
    /// The device received the texture for the window. The window can still
    /// drop the image, such as when it changed its size at that moment, and
    /// the next call then returns [`PresentStatus::Outdated`].
    Presented,
    /// The surface has no image for the window, and nothing was drawn. The
    /// usual cause is that the window changed its size. Call
    /// [`Surface::configure`] with the current size of the window, and present
    /// again.
    ///
    /// slang-rhi reports a lost surface and a lost device in the same way.
    /// When [`Surface::configure`] then fails with the kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed), drop the surface and
    /// create it again.
    Outdated,
}

/// The configuration of a surface, which [`Surface::configure`] applies.
///
/// # Examples
///
/// This example describes images of 1280 by 720 pixels that do not wait for
/// the vertical synchronization of the display:
///
/// ```
/// use slang_rhi::SurfaceDesc;
///
/// let desc = SurfaceDesc::new([1280, 720]).with_vsync(false);
/// # let _ = desc;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceDesc {
    size: [u32; 2],
    format: Option<Format>,
    vsync: bool,
    image_count: u32,
}

impl SurfaceDesc {
    /// Creates the description of images of `size` pixels, the width and the
    /// height, in the preferred format of the surface, with vertical
    /// synchronization and three images.
    ///
    /// # Examples
    ///
    /// See the example of [`SurfaceDesc`].
    #[must_use]
    pub fn new(size: [u32; 2]) -> Self {
        Self {
            size,
            format: None,
            vsync: true,
            image_count: 3,
        }
    }

    /// Returns a copy whose images have the format `format`, one of
    /// [`Surface::formats`].
    ///
    /// The format does not change the colours that the window shows, apart
    /// from their precision, as [`Surface::present`] describes.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Format, SurfaceDesc};
    ///
    /// let desc = SurfaceDesc::new([640, 480]).with_format(Format::Bgra8UnormSrgb);
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn with_format(self, format: Format) -> Self {
        Self {
            format: Some(format),
            ..self
        }
    }

    /// Returns a copy that waits for the vertical synchronization of the
    /// display when `vsync` is true.
    ///
    /// Without it, an image can replace another one while the display shows
    /// it, which can tear the picture. A window system that offers no such
    /// mode waits all the same.
    ///
    /// # Examples
    ///
    /// See the example of [`SurfaceDesc`].
    #[must_use]
    pub fn with_vsync(self, vsync: bool) -> Self {
        Self { vsync, ..self }
    }

    /// Returns a copy that asks for `image_count` images, which the window
    /// system can raise or lower to a number that it supports.
    ///
    /// Fewer images shorten the time from a presentation to the display, and
    /// more images let the program run ahead of it. Direct3D 12 needs at
    /// least two.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::SurfaceDesc;
    ///
    /// let desc = SurfaceDesc::new([640, 480]).with_image_count(2);
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn with_image_count(self, image_count: u32) -> Self {
        Self {
            image_count,
            ..self
        }
    }
}

/// The connection of a device to a window, in which it shows textures.
///
/// Create one with [`Device::create_surface`], give it the size of the window
/// with [`Surface::configure`], and show a texture with [`Surface::present`].
/// Configure it again whenever the window changes its size.
///
/// A surface holds the window value that it was created from and drops it
/// after the native surface. Pass an `Arc` or an `Rc` of a window to keep
/// using the window. Dropping or configuring a surface waits until the device
/// has finished all work that its queue received.
///
/// A surface never gives out the images of the window, because the next
/// submission of any kind to the queue consumes the synchronization of an
/// image. The program draws into a texture of its own, and the surface draws
/// that texture into the image, which costs one draw over the whole window.
///
/// A surface is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// This example shows a texture in a window of any library that implements
/// the traits of `raw-window-handle` 0.6, such as winit:
///
/// ```
/// use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
/// use slang_rhi::{Device, PresentStatus, Surface, SurfaceDesc, Texture};
///
/// fn open(
///     device: &Device,
///     window: impl HasWindowHandle + HasDisplayHandle + 'static,
///     size: [u32; 2],
/// ) -> slang_rhi::Result<Surface> {
///     let mut surface = device.create_surface(window)?;
///     surface.configure(&SurfaceDesc::new(size))?;
///     Ok(surface)
/// }
///
/// fn frame(surface: &mut Surface, picture: &Texture, size: [u32; 2]) -> slang_rhi::Result<()> {
///     if size == [0, 0] {
///         return Ok(());
///     }
///     if surface.present(picture)? == PresentStatus::Outdated {
///         surface.configure(&SurfaceDesc::new(size))?;
///     }
///     Ok(())
/// }
/// # let _ = frame;
/// ```
///
/// A surface cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Surface>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Surface>();
/// ```
///
/// # Platform support
///
/// A surface needs a device of the type
/// [`DeviceType::Vulkan`] and a window of Xlib or Wayland on Linux, and a
/// device of the type [`DeviceType::D3d12`] and a Win32 window on Windows.
pub struct Surface {
    native: NativeSurface,
    queue: CommandQueue,
    device: Device,
    formats: Vec<Format>,
    preferred_format: Format,
    blit: Option<Blit>,
    size: Option<[u32; 2]>,
}

impl fmt::Debug for Surface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Surface")
            .field("native", &self.native)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Surface {
    /// Returns the formats that the images of the surface can have, among the
    /// formats of this crate.
    ///
    /// The list is never empty and names no format twice.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Format, Surface};
    ///
    /// fn offers_srgb(surface: &Surface) -> bool {
    ///     surface.formats().contains(&Format::Bgra8UnormSrgb)
    /// }
    /// # let _ = offers_srgb;
    /// ```
    #[must_use]
    pub fn formats(&self) -> &[Format] {
        &self.formats
    }

    /// Returns the format that the images have when a [`SurfaceDesc`] names
    /// none, which is an sRGB format when the surface offers one.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::Surface;
    ///
    /// fn describe(surface: &Surface) -> String {
    ///     format!("{:?} of {:?}", surface.preferred_format(), surface.formats())
    /// }
    /// # let _ = describe;
    /// ```
    #[must_use]
    pub fn preferred_format(&self) -> Format {
        self.preferred_format
    }

    /// Returns the width and the height of the images in pixels, or `None`
    /// before the first configuration and after a failed one.
    ///
    /// The size can differ from that of the [`SurfaceDesc`], because a window
    /// system that knows the size of the window decides it, as X11 does.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::{Surface, SurfaceDesc};
    ///
    /// fn resize(surface: &mut Surface, size: [u32; 2]) -> slang_rhi::Result<Option<[u32; 2]>> {
    ///     surface.configure(&SurfaceDesc::new(size))?;
    ///     Ok(surface.size())
    /// }
    /// # let _ = resize;
    /// ```
    #[must_use]
    pub fn size(&self) -> Option<[u32; 2]> {
        self.size
    }

    /// Gives the surface images of the description `desc`, which replace its
    /// earlier images.
    ///
    /// Call it once before the first [`Surface::present`], whenever the window
    /// changes its size, and after [`PresentStatus::Outdated`]. The call waits
    /// until the device has finished all work that its queue received. The
    /// first call, and each call that changes the format, also compiles the
    /// shader that draws into the images.
    ///
    /// A minimized window can have the size 0, which the call refuses, so a
    /// program skips the frames of such a window.
    ///
    /// # Examples
    ///
    /// See the example of [`Surface`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the width, the height, or the
    /// number of images is 0, or when [`Surface::formats`] does not list the
    /// format. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi cannot
    /// create the images, such as for a window that is gone or has the size 0
    /// by now, and when an earlier [`Surface::present`] failed in a way that left
    /// the surface unusable. In that last case, which follows a queue that
    /// refuses every submission, such as that of a lost device, the native
    /// surface and the window value stay alive until the process ends. The
    /// program may then need a new window as well as a new surface, because
    /// the old swapchain still holds this one. Returns
    /// the errors of [`CommandQueue::wait_on_host`] and, for the shader, of
    /// [`Device::create_slang_session`], [`Device::create_render_pipeline`],
    /// and [`Device::create_sampler`].
    ///
    /// The surface has no images after an error, until a later call succeeds.
    pub fn configure(&mut self, desc: &SurfaceDesc) -> Result<()> {
        self.size = None;
        let format = desc.format.unwrap_or(self.preferred_format);
        check_desc(desc, format, &self.formats)?;
        if self.blit.as_ref().map(Blit::format) != Some(format) {
            self.blit = Some(Blit::new(&self.device, format)?);
        }
        let [width, height] = desc.size;
        self.size = Some(self.native.configure(&slang_rhi_sys::SurfaceConfig {
            format: format.to_raw(),
            usage: slang_rhi_sys::TextureUsage(
                slang_rhi_sys::TextureUsage::Present.0
                    | slang_rhi_sys::TextureUsage::RenderTarget.0,
            ),
            width,
            height,
            desiredImageCount: desc.image_count,
            vsync: desc.vsync,
        })?);
        Ok(())
    }

    /// Shows `texture` in the window, scaled to the size of the surface.
    ///
    /// The call takes an image of the surface, draws the texture over the
    /// whole image, submits the draw to the queue of the device, and hands the
    /// image to the window. The draw runs after every command buffer that the
    /// queue received before, so submit the work that writes the texture
    /// first. A texture of another size than the surface is stretched with a
    /// linear filter, and only the first mip level is read. The window ignores
    /// the alpha of the texture.
    ///
    /// The colours of the texture are linear values, and the window shows them
    /// in the sRGB colour space whatever the format of the surface is. A
    /// texture of an sRGB format is decoded first, so its bytes reach the
    /// window unchanged when the sizes are equal. Values below 0 and above 1,
    /// which a floating-point format can hold, are shown as 0 and 1.
    ///
    /// The call can block until the window system releases an image. With
    /// vertical synchronization, that can last as long as the window is
    /// hidden, so a program does not present to a window that it knows to be
    /// hidden.
    ///
    /// # Examples
    ///
    /// See the example of [`Surface`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the surface was never configured
    /// or its last configuration or presentation failed, and when the texture
    /// belongs to another device, lacks the use
    /// [`TextureUsage::SHADER_RESOURCE`], has another shape than
    /// [`TextureDimension::D2`], or has a format of integers or of a depth.
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), also before
    /// any call into slang-rhi, when the format of the texture does not have
    /// [`FormatSupport::LINEAR_FILTER`] on the device. Returns the error that
    /// slang-rhi reports for the draw, the submission, or the presentation, and
    /// the surface then needs a new configuration.
    pub fn present(&mut self, texture: &Texture) -> Result<PresentStatus> {
        let (Some(size), Some(blit)) = (self.size, &self.blit) else {
            return Err(Error::invalid(
                Operation::Present,
                "the surface has no images, because it was never configured or its last configuration or presentation failed",
            ));
        };
        error::check_device(
            texture.device_ptr(),
            self.device.as_non_null(),
            "the texture",
            Operation::Present,
        )?;
        check_presentable(
            texture.dimension(),
            texture.format(),
            texture.usage(),
            texture.filterable(),
        )?;
        let desc = TextureDesc::new(size, blit.format(), TextureUsage::RENDER_TARGET);
        let (device, queue) = (&self.device, &self.queue);
        let outcome = self.native.present(|image| {
            let support = FormatSupport::empty();
            let target = Texture::of_image(image, device, desc, support, Operation::Present)?;
            let mut encoder = queue.create_command_encoder()?;
            blit.record(&mut encoder, texture, &target)?;
            queue.submit([encoder.finish()?])
        });
        if outcome.is_err() {
            self.size = None;
        }
        outcome
    }
}

impl Device {
    /// Creates a surface that shows textures in `window`.
    ///
    /// The surface takes the window value and drops it after the native
    /// surface, so the window outlives every use of it. Pass a value that
    /// shares the window, such as an `Arc<Window>` of winit, to keep using it.
    /// The surface has no images until [`Surface::configure`].
    ///
    /// On Wayland, the surface and the display that `window` returns have to
    /// belong to the same connection to the compositor, as those of one window
    /// of winit do. The crate cannot check this, and the Wayland library ends
    /// the process or behaves in an undefined way when they do not.
    ///
    /// # Examples
    ///
    /// See the example of [`Surface`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) for a device
    /// of the type [`DeviceType::Cuda`] or [`DeviceType::Cpu`], for a window
    /// of a window system other than Xlib and Wayland on Linux and Win32 on
    /// Windows, when the driver offers no surface for that window system, and
    /// when the surface offers no format of this crate. Returns an error of
    /// kind [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
    /// when the window has no handle at the moment, names no Xlib display, or
    /// has the Xlib identifier 0.
    /// Returns the error that slang-rhi reports for the creation, which has
    /// the kind [`ErrorKind::Failed`](crate::ErrorKind::Failed) when the
    /// device cannot present to the window.
    pub fn create_surface(
        &self,
        window: impl HasWindowHandle + HasDisplayHandle + 'static,
    ) -> Result<Surface> {
        check_surfaces(self.info().device_type())?;
        let window = Rc::new(window);
        let display = window
            .display_handle()
            .map_err(|error| no_handle(&error))?
            .as_raw();
        let handle = window
            .window_handle()
            .map_err(|error| no_handle(&error))?
            .as_raw();
        let handle = native_window(handle, display)?;
        let queue = self.queue()?;
        // SAFETY: the device is live, and `queue` holds it. The handles come
        // from `window`, whose traits promise that the pointers in them are
        // valid while it is borrowed, and the surface keeps `window` in place,
        // shared and never borrowed mutably, as long as it lives. The traits
        // promise no live window for an identifier of Xlib or Win32, and the
        // window system reports a window that is gone as an error.
        let native = unsafe {
            NativeSurface::create(self.as_non_null(), handle, window, Rc::new(queue.clone()))
        }?;
        let (preferred, formats) = native.formats()?;
        let (preferred_format, formats) = known_formats(preferred, &formats)?;
        Ok(Surface {
            native,
            queue,
            device: self.clone(),
            formats,
            preferred_format,
            blit: None,
            size: None,
        })
    }
}

/// Checks that a device of the type `device_type` offers surfaces.
fn check_surfaces(device_type: DeviceType) -> Result<()> {
    match device_type {
        DeviceType::Vulkan | DeviceType::D3d12 => Ok(()),
        other => Err(Error::unsupported(
            Operation::CreateSurface,
            format!("a device of the type {other:?} offers no surfaces"),
        )),
    }
}

/// Checks a description against the formats of the surface, where `format` is
/// the format that the description chooses.
fn check_desc(desc: &SurfaceDesc, format: Format, formats: &[Format]) -> Result<()> {
    let invalid = |detail: String| Err(Error::invalid(Operation::ConfigureSurface, detail));
    let [width, height] = desc.size;
    if width == 0 || height == 0 {
        return invalid(format!(
            "the size of {width} by {height} pixels has no pixel"
        ));
    }
    if desc.image_count == 0 {
        return invalid(String::from("the number of images is 0"));
    }
    if !formats.contains(&format) {
        return invalid(format!(
            "the surface does not support the format {format:?}, only {formats:?}"
        ));
    }
    Ok(())
}

/// Checks that a texture of the shape `dimension` and the format `format` with
/// the uses `usage` can be presented, where `filterable` says whether the
/// device blends the texels of the format.
fn check_presentable(
    dimension: TextureDimension,
    format: Format,
    usage: TextureUsage,
    filterable: bool,
) -> Result<()> {
    let invalid = |detail: String| Err(Error::invalid(Operation::Present, detail));
    if dimension != TextureDimension::D2 {
        return invalid(format!(
            "a surface shows a two-dimensional texture, and not one of the shape {dimension:?}"
        ));
    }
    if format.is_integer() || format.is_depth() {
        return invalid(format!(
            "a surface shows colours of floating-point values, which the format {format:?} does not hold"
        ));
    }
    if !usage.contains(TextureUsage::SHADER_RESOURCE) {
        return invalid(String::from(
            "the texture does not have the use SHADER_RESOURCE",
        ));
    }
    if !filterable {
        return Err(Error::unsupported(
            Operation::Present,
            format!("the device does not filter the texels of the format {format:?}"),
        ));
    }
    Ok(())
}

/// Returns the preferred format and the formats of a surface that this crate
/// knows, each once, from those that slang-rhi lists.
///
/// The preferred format is that of slang-rhi, or else the first sRGB format,
/// or else the first format.
fn known_formats(
    preferred: slang_rhi_sys::Format,
    listed: &[slang_rhi_sys::Format],
) -> Result<(Format, Vec<Format>)> {
    const COLOURS: [Format; 4] = [
        Format::Rgba8Unorm,
        Format::Rgba8UnormSrgb,
        Format::Bgra8Unorm,
        Format::Bgra8UnormSrgb,
    ];
    let mut formats: Vec<Format> = Vec::new();
    for raw in listed {
        if let Some(format) = COLOURS.into_iter().find(|format| format.to_raw() == *raw)
            && !formats.contains(&format)
        {
            formats.push(format);
        }
    }
    let srgb = |format: &&Format| matches!(format, Format::Rgba8UnormSrgb | Format::Bgra8UnormSrgb);
    let chosen = formats
        .iter()
        .find(|format| format.to_raw() == preferred)
        .or_else(|| formats.iter().find(srgb))
        .or_else(|| formats.first())
        .copied()
        .ok_or_else(|| {
            Error::unsupported(
                Operation::CreateSurface,
                format!("the surface offers only formats that the crate does not know: {listed:?}"),
            )
        })?;
    Ok((chosen, formats))
}

/// Returns the error of a window without a handle.
fn no_handle(error: &HandleError) -> Error {
    let detail = format!("the window has no handle: {error}");
    match error {
        HandleError::Unavailable => Error::invalid(Operation::CreateSurface, detail),
        _ => Error::unsupported(Operation::CreateSurface, detail),
    }
}

/// Returns the address of `pointer` as slang-rhi takes it in a window handle.
fn address(pointer: NonNull<c_void>) -> Result<u64> {
    u64::try_from(pointer.as_ptr().expose_provenance()).map_err(|_overflow| {
        Error::invalid(
            Operation::CreateSurface,
            "a pointer of the window does not fit 64 bits",
        )
    })
}

/// Returns the handle of slang-rhi for a window of Xlib or Wayland.
#[cfg(not(windows))]
fn native_window(
    window: RawWindowHandle,
    display: RawDisplayHandle,
) -> Result<slang_rhi_sys::WindowHandle> {
    match (window, display) {
        (RawWindowHandle::Xlib(window), RawDisplayHandle::Xlib(display)) => {
            let display = display.display.ok_or_else(|| {
                Error::invalid(Operation::CreateSurface, "the window names no Xlib display")
            })?;
            if window.window == 0 {
                return Err(Error::invalid(
                    Operation::CreateSurface,
                    "the window has the Xlib identifier 0",
                ));
            }
            Ok(slang_rhi_sys::WindowHandle {
                r#type: slang_rhi_sys::WindowHandleType::XlibWindow,
                handleValues: [address(display)?, window.window],
            })
        }
        (RawWindowHandle::Wayland(window), RawDisplayHandle::Wayland(display)) => {
            Ok(slang_rhi_sys::WindowHandle {
                r#type: slang_rhi_sys::WindowHandleType::WaylandSurface,
                handleValues: [address(display.display)?, address(window.surface)?],
            })
        }
        (window, display) => Err(other_window(window, display, "Xlib and Wayland")),
    }
}

/// Returns the handle of slang-rhi for a Win32 window.
#[cfg(windows)]
fn native_window(
    window: RawWindowHandle,
    display: RawDisplayHandle,
) -> Result<slang_rhi_sys::WindowHandle> {
    match (window, display) {
        (RawWindowHandle::Win32(window), RawDisplayHandle::Windows(_)) => {
            let pointer =
                std::ptr::with_exposed_provenance_mut::<c_void>(window.hwnd.get().cast_unsigned());
            let pointer = NonNull::new(pointer).ok_or_else(|| {
                Error::invalid(Operation::CreateSurface, "the window has a null handle")
            })?;
            Ok(slang_rhi_sys::WindowHandle {
                r#type: slang_rhi_sys::WindowHandleType::HWND,
                handleValues: [address(pointer)?, 0],
            })
        }
        (window, display) => Err(other_window(window, display, "Win32")),
    }
}

/// Returns the error of a window of a window system that the platform does
/// not support, where `supported` names those that it does.
fn other_window(window: RawWindowHandle, display: RawDisplayHandle, supported: &str) -> Error {
    Error::unsupported(
        Operation::CreateSurface,
        format!(
            "the crate supports windows of {supported} on this platform, not {window:?} on {display:?}"
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::num::{NonZeroIsize, NonZeroU32};
    use std::ptr::NonNull;

    use raw_window_handle::{
        HandleError, RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
        Win32WindowHandle, WindowsDisplayHandle, XcbDisplayHandle, XcbWindowHandle,
        XlibDisplayHandle, XlibWindowHandle,
    };

    use super::{
        PresentStatus, SurfaceDesc, check_desc, check_presentable, check_surfaces, known_formats,
        native_window, no_handle,
    };
    use crate::ErrorKind;
    use crate::device::DeviceType;
    use crate::error::Operation;
    use crate::format::Format;
    use crate::format::tests::FORMATS;
    use crate::texture::{TextureDimension, TextureUsage};

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    fn pointer(value: &mut u64) -> NonNull<c_void> {
        NonNull::from(value).cast()
    }

    #[test]
    fn the_value_types_of_surfaces_are_send_and_sync() {
        assert_send_sync::<PresentStatus>();
        assert_send_sync::<SurfaceDesc>();
    }

    #[test]
    fn only_a_vulkan_or_direct3d_12_device_offers_surfaces() {
        for device_type in [DeviceType::Vulkan, DeviceType::D3d12] {
            check_surfaces(device_type).expect("offered");
        }
        for device_type in [DeviceType::Cuda, DeviceType::Cpu] {
            let error = check_surfaces(device_type).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), Operation::CreateSurface);
        }
    }

    #[test]
    fn check_desc_refuses_an_empty_size_no_images_and_a_format_that_is_not_listed() {
        let formats = [Format::Bgra8UnormSrgb];
        let check = |desc: SurfaceDesc, format| check_desc(&desc, format, &formats);
        check(SurfaceDesc::new([1, 1]), Format::Bgra8UnormSrgb).expect("a valid description");
        for (desc, format) in [
            (SurfaceDesc::new([0, 4]), Format::Bgra8UnormSrgb),
            (SurfaceDesc::new([4, 0]), Format::Bgra8UnormSrgb),
            (
                SurfaceDesc::new([4, 4]).with_image_count(0),
                Format::Bgra8UnormSrgb,
            ),
            (SurfaceDesc::new([4, 4]), Format::Rgba8Unorm),
        ] {
            let error = check(desc, format).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{desc:?}");
            assert_eq!(error.operation(), Operation::ConfigureSurface);
        }
    }

    #[test]
    fn check_presentable_needs_filterable_colours_of_one_plain_image_that_a_shader_reads() {
        let plain = TextureDimension::D2;
        let read = TextureUsage::SHADER_RESOURCE;
        for (format, ..) in FORMATS {
            let result = check_presentable(plain, format, read, true);
            if format.is_integer() || format.is_depth() {
                let error = result.expect_err("no colour");
                assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{format:?}");
                assert_eq!(error.operation(), Operation::Present);
            } else {
                result.expect("a colour");
            }
        }
        let format = Format::Rgba32Float;
        for (dimension, usage) in [
            (TextureDimension::D2Array, read),
            (TextureDimension::D3, read),
            (TextureDimension::Cube, read),
            (TextureDimension::CubeArray, read),
            (plain, TextureUsage::RENDER_TARGET),
        ] {
            let error = check_presentable(dimension, format, usage, true).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{dimension:?}");
            assert_eq!(error.operation(), Operation::Present);
        }
        let error = check_presentable(plain, format, read, false).expect_err("no filter");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::Present);
    }

    #[test]
    fn known_formats_keeps_the_order_and_drops_unknown_and_repeated_formats() {
        let raw = [
            slang_rhi_sys::Format::RGBA16Float,
            slang_rhi_sys::Format::BGRA8Unorm,
            slang_rhi_sys::Format::BGRA8UnormSrgb,
            slang_rhi_sys::Format::BGRA8Unorm,
        ];
        let expected = vec![Format::Bgra8Unorm, Format::Bgra8UnormSrgb];
        assert_eq!(
            known_formats(slang_rhi_sys::Format::BGRA8Unorm, &raw).expect("known formats"),
            (Format::Bgra8Unorm, expected.clone())
        );
        assert_eq!(
            known_formats(slang_rhi_sys::Format::RGBA16Float, &raw).expect("known formats"),
            (Format::Bgra8UnormSrgb, expected)
        );
        assert_eq!(
            known_formats(
                slang_rhi_sys::Format::Undefined,
                &[slang_rhi_sys::Format::RGBA8Unorm]
            )
            .expect("a known format"),
            (Format::Rgba8Unorm, vec![Format::Rgba8Unorm])
        );
        for raw in [&[][..], &[slang_rhi_sys::Format::RGBA16Float][..]] {
            let error =
                known_formats(slang_rhi_sys::Format::RGBA16Float, raw).expect_err("none is known");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
        }
    }

    #[test]
    fn a_window_without_a_handle_is_an_invalid_argument_only_for_the_moment() {
        assert_eq!(
            no_handle(&HandleError::Unavailable).kind(),
            ErrorKind::InvalidArgument
        );
        assert_eq!(
            no_handle(&HandleError::NotSupported).kind(),
            ErrorKind::Unsupported
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn native_window_converts_xlib_and_wayland_handles() {
        let (mut display, mut surface) = (0_u64, 0_u64);
        let display = pointer(&mut display);
        let surface = pointer(&mut surface);
        let address = |pointer: NonNull<c_void>| pointer.as_ptr().addr() as u64;

        let xlib = native_window(
            RawWindowHandle::Xlib(XlibWindowHandle::new(77)),
            RawDisplayHandle::Xlib(XlibDisplayHandle::new(Some(display), 0)),
        )
        .expect("a window of Xlib");
        assert_eq!(xlib.r#type, slang_rhi_sys::WindowHandleType::XlibWindow);
        assert_eq!(xlib.handleValues, [address(display), 77]);

        let wayland = native_window(
            RawWindowHandle::Wayland(WaylandWindowHandle::new(surface)),
            RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display)),
        )
        .expect("a window of Wayland");
        assert_eq!(
            wayland.r#type,
            slang_rhi_sys::WindowHandleType::WaylandSurface
        );
        assert_eq!(wayland.handleValues, [address(display), address(surface)]);

        let error = native_window(
            RawWindowHandle::Xlib(XlibWindowHandle::new(77)),
            RawDisplayHandle::Xlib(XlibDisplayHandle::new(None, 0)),
        )
        .expect_err("no display");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let error = native_window(
            RawWindowHandle::Xlib(XlibWindowHandle::new(0)),
            RawDisplayHandle::Xlib(XlibDisplayHandle::new(Some(display), 0)),
        )
        .expect_err("no window has the identifier 0");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    }

    #[test]
    fn native_window_refuses_other_window_systems_and_mixed_handles() {
        let mut display = 0_u64;
        let display = pointer(&mut display);
        let xcb = RawWindowHandle::Xcb(XcbWindowHandle::new(NonZeroU32::MIN));
        let win32 = RawWindowHandle::Win32(Win32WindowHandle::new(NonZeroIsize::MIN));
        let xlib = RawWindowHandle::Xlib(XlibWindowHandle::new(7));
        for (window, display) in [
            (
                xcb,
                RawDisplayHandle::Xcb(XcbDisplayHandle::new(Some(display), 0)),
            ),
            (
                win32,
                RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display)),
            ),
            (xlib, RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
        ] {
            let error = native_window(window, display).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::Unsupported, "{window:?}");
            assert_eq!(error.operation(), Operation::CreateSurface);
        }
    }
}
