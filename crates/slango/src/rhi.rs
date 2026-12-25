//! The boundary between this crate and [`slang_rhi`], the graphics library on
//! which it runs with the feature `rhi`.
//!
//! The module is available only with the Cargo feature `rhi`. Unlike the
//! module for wgpu, it is covered by the promise of semantic versioning,
//! because this crate and slang-rhi share one version.
//!
//! Go to this module to use this crate together with slang-rhi code of your
//! own:
//!
//! - [`device`] and [`queue`] return the slang-rhi objects of a [`Device`].
//! - [`buffer`] and [`texture`] return the slang-rhi object of a [`Buffer`]
//!   or a [`Texture`].
//! - [`buffer_from_rhi`] and [`texture_from_rhi`] make a [`Buffer`] or a
//!   [`Texture`] of a slang-rhi object of your own.
//!
//! What slang-rhi offers and this crate does not wrap reaches a program
//! through these functions:
//!
//! - Native handles: the methods `native_handle` of the objects of slang-rhi
//!   return the handles of the graphics API below it, such as a `VkBuffer`.
//! - Memory shared with another API, such as CUDA: a program creates a buffer
//!   with [`BufferUsage::SHARED`](slang_rhi::BufferUsage::SHARED), exports it
//!   with
//!   [`Buffer::export_shared_handle`](slang_rhi::Buffer::export_shared_handle),
//!   and wraps it for kernels, as the example of [`buffer_from_rhi`] shows.
//! - Windows:
//!   [`Device::create_surface`](slang_rhi::Device::create_surface) creates a
//!   surface, which presents the slang-rhi texture of a [`Texture`].
//!
//! The module re-exports slang-rhi as [`slang_rhi`], so a program needs no
//! dependency on it of its own, and its types always match those of the
//! functions here.

pub use ::slang_rhi;

use crate::backend;
use crate::error::Result;
use crate::{Buffer, BufferElement, Device, Texture};

/// Returns the slang-rhi device of a [`Device`].
///
/// Use it to create slang-rhi objects of your own on the same device, such as
/// a buffer whose memory another API shares.
///
/// # Examples
///
/// This example reads the name of the graphics API of the device:
///
/// ```
/// fn api_name(device: &slango::Device) -> &str {
///     slango::rhi::device(device).info().api_name()
/// }
/// # let _ = api_name;
/// ```
#[must_use]
pub fn device(device: &Device) -> &slang_rhi::Device {
    device.backend().rhi_device()
}

/// Returns the slang-rhi queue of a [`Device`], through which work is
/// submitted to the device.
///
/// Use it to submit work of your own to the same queue as this crate, so that
/// the device runs both in the order of submission.
///
/// # Examples
///
/// This example waits until the device has finished all submitted work, such
/// as before another API reads a buffer that a kernel wrote:
///
/// ```
/// use slango::rhi::{self, slang_rhi};
///
/// fn finish(device: &slango::Device) -> slang_rhi::Result<()> {
///     rhi::queue(device).wait_on_host()
/// }
/// # let _ = finish;
/// ```
#[must_use]
pub fn queue(device: &Device) -> &slang_rhi::CommandQueue {
    device.backend().queue()
}

/// Returns the slang-rhi buffer of a [`Buffer`], or `None` for a buffer of
/// length 0, which has none.
///
/// # Examples
///
/// This example returns the size in bytes of the slang-rhi buffer:
///
/// ```
/// fn size(buffer: &slango::Buffer<f32>) -> u64 {
///     slango::rhi::buffer(buffer).map_or(0, |buffer| buffer.size())
/// }
/// # let _ = size;
/// ```
#[must_use]
pub fn buffer<T: BufferElement>(buffer: &Buffer<T>) -> Option<&slang_rhi::Buffer> {
    buffer.backend().rhi_buffer()
}

/// Returns the slang-rhi texture of a [`Texture`].
///
/// # Examples
///
/// This example checks whether a render pass of slang-rhi can draw into a
/// texture:
///
/// ```
/// use slango::rhi::{self, slang_rhi::TextureUsage};
///
/// fn is_target(texture: &slango::Texture) -> bool {
///     rhi::texture(texture)
///         .usage()
///         .contains(TextureUsage::RENDER_TARGET)
/// }
/// # let _ = is_target;
/// ```
#[must_use]
pub fn texture(texture: &Texture) -> &slang_rhi::Texture {
    texture.backend().rhi_texture()
}

/// Wraps a slang-rhi buffer of the slang-rhi device of a [`Device`] as a
/// [`Buffer`] of that device, which holds as many elements of type `T` as fit
/// its bytes.
///
/// The buffer needs these uses, which every [`Buffer`] has, and can have
/// others:
///
/// - [`BufferUsage::SHADER_RESOURCE`](slang_rhi::BufferUsage::SHADER_RESOURCE)
/// - [`BufferUsage::UNORDERED_ACCESS`](slang_rhi::BufferUsage::UNORDERED_ACCESS)
/// - [`BufferUsage::VERTEX_BUFFER`](slang_rhi::BufferUsage::VERTEX_BUFFER)
/// - [`BufferUsage::INDEX_BUFFER`](slang_rhi::BufferUsage::INDEX_BUFFER)
/// - [`BufferUsage::COPY_SOURCE`](slang_rhi::BufferUsage::COPY_SOURCE)
/// - [`BufferUsage::COPY_DESTINATION`](slang_rhi::BufferUsage::COPY_DESTINATION)
///
/// Give the description of the buffer the size of `T` with
/// [`BufferDesc::with_element_size`](slang_rhi::BufferDesc::with_element_size).
/// The function cannot check it, and on CUDA and on the CPU a shader that
/// asks for the number of elements computes it from that size.
///
/// Each call returns a new [`Buffer`]. A call or a draw refuses one
/// [`Buffer`] that a shader both reads and writes through two parameters, and
/// it does not notice two that wrap the same slang-rhi buffer. Wrap a buffer
/// once and clone the result.
///
/// # Examples
///
/// This example creates a buffer of 256 numbers whose memory another API can
/// import, wraps it for kernels, and exports the handle to import. It needs a
/// GPU driver at run time, so it is compiled but not run:
///
/// ```no_run
/// use slango::rhi::{self, slang_rhi::{BufferDesc, BufferUsage}};
/// use slango::{Buffer, Device, DeviceOptions};
///
/// let device = Device::new(&DeviceOptions::default())?;
/// let usage = BufferUsage::SHADER_RESOURCE
///     | BufferUsage::UNORDERED_ACCESS
///     | BufferUsage::VERTEX_BUFFER
///     | BufferUsage::INDEX_BUFFER
///     | BufferUsage::COPY_SOURCE
///     | BufferUsage::COPY_DESTINATION
///     | BufferUsage::SHARED;
/// let desc = BufferDesc::new(1024, usage).with_element_size(4);
/// let shared = rhi::device(&device).create_buffer(&desc, None)?;
/// let handle = shared.export_shared_handle()?;
/// let values: Buffer<f32> = rhi::buffer_from_rhi(&device, shared)?;
/// assert_eq!(values.len(), 256);
/// # drop(handle);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns an [`Error`](crate::Error) of kind
/// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when the
/// buffer belongs to another slang-rhi device, lacks one of the uses above,
/// or has a size that is not a multiple of the size of `T`.
pub fn buffer_from_rhi<T: BufferElement>(
    device: &Device,
    buffer: slang_rhi::Buffer,
) -> Result<Buffer<T>> {
    let size = buffer.size();
    let (inner, len) = backend::Buffer::from_rhi(device.backend(), buffer, T::STRIDE)?;
    Ok(Buffer::from_backend(device, inner, len, size))
}

/// Wraps a slang-rhi texture of the slang-rhi device of a [`Device`] as a
/// [`Texture`] of that device.
///
/// The texture takes its size and format from the slang-rhi texture, and can
/// do what the uses of that texture allow. A shader samples it only with the
/// use [`TextureUsage::SHADER_RESOURCE`](slang_rhi::TextureUsage::SHADER_RESOURCE),
/// a draw draws into it only with the use
/// [`TextureUsage::RENDER_TARGET`](slang_rhi::TextureUsage::RENDER_TARGET), or
/// [`TextureUsage::DEPTH_STENCIL`](slang_rhi::TextureUsage::DEPTH_STENCIL) for
/// a depth format, and [`Texture::read`](crate::Texture::read) reads it only
/// with the use
/// [`TextureUsage::COPY_SOURCE`](slang_rhi::TextureUsage::COPY_SOURCE).
///
/// # Examples
///
/// This example creates a texture that a draw can draw into and that no
/// shader samples:
///
/// ```
/// use slango::rhi::{self, slang_rhi::{Format, TextureDesc, TextureUsage}};
///
/// fn target(device: &slango::Device) -> Result<slango::Texture, Box<dyn std::error::Error>> {
///     let usage = TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE;
///     let desc = TextureDesc::new([64, 64], Format::Rgba8Unorm, usage);
///     let texture = rhi::device(device).create_texture(&desc, None)?;
///     Ok(rhi::texture_from_rhi(device, texture)?)
/// }
/// # let _ = target;
/// ```
///
/// # Errors
///
/// Returns an [`Error`](crate::Error) of kind
/// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when the
/// texture belongs to another slang-rhi device, or has a format that
/// [`TextureFormat`](crate::TextureFormat) lacks.
pub fn texture_from_rhi(device: &Device, texture: slang_rhi::Texture) -> Result<Texture> {
    let (inner, size, format) = backend::Texture::from_rhi(device.backend(), texture)?;
    Ok(Texture::from_backend(device, inner, size, format))
}
