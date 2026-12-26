use std::fmt;
use std::marker::PhantomData;

use super::Batch;
use crate::backend;
use crate::buffer::{Buffer, decode};
use crate::error::Result;
use crate::marshal::BufferElement;

const READ_BACK: &str = "read back a buffer in a batch";

/// A copy of the elements of a [`Buffer`] that a [`Batch`] makes, which the
/// program reads without waiting for the GPU.
///
/// [`Batch::read_back`] returns one. It keeps what it needs, so the program
/// can drop the buffer.
///
/// A read-back is neither [`Send`] nor [`Sync`], because it stays on the
/// thread that created its [`Device`](crate::Device). This program does not
/// compile, because a read-back is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Readback<f32>>();
/// ```
///
/// This program does not compile either, because a read-back is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Readback<f32>>();
/// ```
///
/// # Examples
///
/// See the example of [`Batch::read_back`].
pub struct Readback<T> {
    /// The copy, or `None` for a buffer without elements.
    inner: Option<backend::Readback>,
    len: usize,
    element: PhantomData<T>,
    thread_bound: PhantomData<*const ()>,
}

impl Batch {
    /// Adds a copy of every element of `buffer` to the batch, which
    /// [`Readback::try_read`] returns once the GPU has made it.
    ///
    /// The copy holds what the commands of the batch before it wrote, also
    /// through an address that [`Call::address`](crate::Call::address) gave,
    /// and nothing that a later command writes.
    ///
    /// A batch cannot read back a mip level of a texture. Submit the batch, and
    /// then call [`Texture::read_level`](crate::Texture::read_level), which
    /// waits for the GPU.
    ///
    /// # Examples
    ///
    /// This example runs a kernel and does other work on the host until its
    /// result is there. It is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Kernel, Result};
    ///
    /// fn run(kernel: &Kernel, data: &Buffer<f32>, work: fn()) -> Result<Vec<f32>> {
    ///     let mut batch = data.device().batch()?;
    ///     kernel.call().bind("data", data).record(&mut batch, [64, 1, 1])?;
    ///     let readback = batch.read_back(data)?;
    ///     batch.submit()?;
    ///     loop {
    ///         if let Some(elements) = readback.try_read()? {
    ///             return Ok(elements);
    ///         }
    ///         work();
    ///     }
    /// }
    /// # let _ = run;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the batch belongs to another device than the buffer. The kind is
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) when slang-rhi
    /// reports an error or failed while an earlier command of the batch was
    /// recorded. The kind is
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when
    /// slang-rhi reports that the device cannot read a buffer back.
    ///
    /// After every error that slang-rhi returns, that of the kind
    /// `Unsupported` included, each later call with the batch fails, as
    /// [`Batch`] describes.
    pub fn read_back<T: BufferElement>(&mut self, buffer: &Buffer<T>) -> Result<Readback<T>> {
        let batch = self.for_command(buffer.device(), READ_BACK)?;
        let inner = if buffer.is_empty() {
            None
        } else {
            Some(batch.read_back(buffer.backend(), buffer.len() * T::STRIDE, READ_BACK)?)
        };
        Ok(Readback {
            inner,
            len: buffer.len(),
            element: PhantomData,
            thread_bound: PhantomData,
        })
    }
}

impl<T: BufferElement> Readback<T> {
    /// Returns the elements of the copy, or `None` while the GPU has not
    /// finished the batch. It never waits.
    ///
    /// It can be called again and then returns the same elements. The
    /// read-back of a buffer without elements gives an empty vector at once.
    ///
    /// Every other read-back returns `None` forever when its batch was dropped,
    /// and can do so when [`Batch::submit`] failed, so a loop that waits for
    /// the elements needs an end of its own when either can happen.
    ///
    /// # Examples
    ///
    /// See the example of [`Batch::read_back`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of kind
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) when slang-rhi
    /// reports an error.
    ///
    /// # Platform support
    ///
    /// Vulkan requires a barrier, a command that makes earlier writes visible
    /// to later reads, before the host reads the copy. slang-rhi records none,
    /// so on Vulkan the elements could be older than the copy. This was read
    /// in the source of slang-rhi and not observed. [`Buffer::read`] does not
    /// take this path.
    ///
    /// On Direct3D 12, the device can be removed while the program runs, such
    /// as by a reset of the driver. The call can then return wrong elements,
    /// from a batch that never finished. This was read in the source of
    /// slang-rhi and not observed. To detect it, call
    /// [`Submission::is_complete`](crate::Submission::is_complete) after the
    /// read. That call returns an error once the device is removed.
    pub fn try_read(&self) -> Result<Option<Vec<T>>> {
        match &self.inner {
            None => Ok(Some(Vec::new())),
            Some(copy) => copy
                .try_read(READ_BACK)?
                .map(|bytes| decode(READ_BACK, &bytes, self.len))
                .transpose(),
        }
    }
}

impl<T> fmt::Debug for Readback<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Readback")
            .field("element", &std::any::type_name::<T>())
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}
