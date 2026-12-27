use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;
use std::rc::Rc;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};
use crate::marshal::{self, BufferElement, bytes_of};

const CREATE: &str = "create a buffer";
const READ: &str = "read a buffer";
const WRITE: &str = "write a buffer";

/// A buffer on the GPU of a [`Device`], which holds elements of type `T` for
/// kernels and draws to read and write.
///
/// A kernel reaches it as a `StructuredBuffer` or `RWStructuredBuffer` of
/// the matching Slang element type, which [`Element`](crate::Element) lists.
/// A buffer of any [`VertexElement`](crate::VertexElement) can also hold the values of a vertex
/// attribute of a draw, which [`Draw::vertex`](crate::Draw::vertex) gives,
/// and a `Buffer<u32>` the indices of the vertices of triangles, which
/// [`Draw::submit_indexed`](crate::Draw::submit_indexed) reads. Create one
/// from the elements of a slice with [`Buffer::from_slice`], or filled with
/// zeros with [`Buffer::zeroed`], and copy its elements back with
/// [`Buffer::read`]. A buffer keeps its length for its whole life. The
/// elements are stored in little-endian byte order, which is the byte order
/// of every platform that this crate supports.
///
/// Cloning a buffer is cheap and returns another handle to the same buffer
/// on the GPU. A buffer keeps its [`Device`] alive.
///
/// A buffer is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], because the crate keeps all the GPU objects of a
/// device on one thread whatever graphics library runs them. A program sends
/// results to other threads as plain data, such as the vector that
/// [`Buffer::read`] returns. This program does not compile, because a buffer
/// is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Buffer<f32>>();
/// ```
///
/// This program does not compile either, because a buffer is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Buffer<f32>>();
/// ```
///
/// # Examples
///
/// See the example of [`Buffer::from_slice`].
#[derive(Clone)]
pub struct Buffer<T> {
    device: Device,
    inner: backend::Buffer,
    len: usize,
    /// The size of all elements in bytes.
    size: u64,
    element: PhantomData<fn() -> T>,
    identity: Rc<()>,
    thread_bound: PhantomData<*const ()>,
}

impl<T: BufferElement> Buffer<T> {
    /// Creates a buffer on the device that holds a copy of the elements of a
    /// slice.
    ///
    /// # Examples
    ///
    /// This example creates a buffer of four numbers and reads them back. It
    /// needs a GPU driver or a software driver at run time, so it is compiled
    /// but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let data = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0, 4.0])?;
    /// assert_eq!(data.len(), 4);
    /// assert_eq!(data.read()?, [1.0, 2.0, 3.0, 4.0]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// element type has a size of zero bytes or the buffer would be larger
    /// than the device allows, or when an element holds a handle that was read
    /// back from a buffer or that belongs to a
    /// [`ResourceTable`](crate::ResourceTable) of another device, and of kind
    /// [`ErrorKind::Backend`] when the backend reports an error, such as a lack of memory, while it creates
    /// the buffer.
    pub fn from_slice(device: &Device, elements: &[T]) -> Result<Self> {
        let size = checked_size(device, elements.len(), T::STRIDE)?;
        if elements.is_empty() {
            return Self::zeroed(device, 0);
        }
        let inner = if marshal::holds_handles(&T::element_type()) {
            let handles = issued_handles(elements, CREATE)?;
            let bytes = bytes_of(elements);
            let stride = byte_count(T::STRIDE);
            backend::Buffer::with_handles(device.backend(), &bytes, stride, &handles)?
        } else {
            backend::Buffer::from_elements(device.backend(), elements, size)?
        };
        Ok(Self::created(device, inner, elements.len(), size))
    }

    /// Creates a buffer on the device that holds `len` elements whose bytes
    /// are all zero.
    ///
    /// # Examples
    ///
    /// This example creates a buffer of eight vectors of zeros. It needs a
    /// GPU driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let results = Buffer::<[f32; 4]>::zeroed(&device, 8)?;
    /// assert_eq!(results.read()?, [[0.0; 4]; 8]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Buffer::from_slice`]
    /// returns, including [`ErrorKind::InvalidArgument`] when the element
    /// type has a size of zero bytes.
    pub fn zeroed(device: &Device, len: usize) -> Result<Self> {
        let size = checked_size(device, len, T::STRIDE)?;
        let inner = backend::Buffer::zeroed(device.backend(), size, T::STRIDE)?;
        Ok(Self::created(device, inner, len, size))
    }

    /// Returns the buffer `inner` of `device`, which holds `len` elements.
    pub(crate) fn from_backend(
        device: &Device,
        inner: backend::Buffer,
        len: usize,
    ) -> Result<Self> {
        let size = checked_size(device, len, T::STRIDE)?;
        Ok(Self::created(device, inner, len, size))
    }

    fn created(device: &Device, inner: backend::Buffer, len: usize, size: u64) -> Self {
        Self {
            device: device.clone(),
            inner,
            len,
            size,
            element: PhantomData,
            identity: Rc::new(()),
            thread_bound: PhantomData,
        }
    }

    /// Copies the elements of the buffer back from the GPU into a vector.
    ///
    /// The call blocks until every kernel and draw that the device ran or
    /// queued before it has finished, so the vector holds all their results.
    /// It and [`Texture::read`](crate::Texture::read) are the ways in which a
    /// program waits for the GPU.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::from_slice`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Backend`] when the backend
    /// reports an error while it waits for the work of the device or copies
    /// the buffer for reading.
    pub fn read(&self) -> Result<Vec<T>> {
        self.read_range(0..self.len)
    }

    /// Copies the elements at the positions `range`, which lie in the buffer,
    /// back as [`Buffer::read`] does.
    pub(crate) fn read_range(&self, range: Range<usize>) -> Result<Vec<T>> {
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let bytes = self.inner.read_bytes(
            self.device.backend(),
            byte_count(range.start * T::STRIDE),
            byte_count(range.len() * T::STRIDE),
        )?;
        decode(READ, &bytes, range.len())
    }

    /// Replaces every element of the buffer by those of `elements`, in place.
    ///
    /// When the elements hold handles, a later call needs only the
    /// [`ResourceTable`](crate::ResourceTable)s of the new handles. Write the
    /// handles again after a call that can write the buffer, because the
    /// buffer then counts as one without handles.
    ///
    /// The method creates no buffer, so every argument that names this buffer
    /// or a clone of it stays valid. A run submitted before still uses the
    /// old elements, and a later one uses the new ones. To replace only some
    /// elements, write to a view of the buffer from
    /// [`Tensor::from_buffer`](crate::Tensor::from_buffer) and
    /// [`Tensor::slice`](crate::Tensor::slice).
    ///
    /// # Examples
    ///
    /// This example replaces the elements of a buffer. It needs a GPU driver
    /// or a software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let weights = Buffer::from_slice(&device, &[1.0_f32, 2.0])?;
    /// weights.write(&[3.0, 4.0])?;
    /// assert_eq!(weights.read()?, [3.0, 4.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// length of `elements` is not [`Buffer::len`], or an element holds a
    /// handle that [`Buffer::from_slice`] refuses, and of kind
    /// [`ErrorKind::Backend`] when the backend reports an error, such as a
    /// lack of memory.
    pub fn write(&self, elements: &[T]) -> Result<()> {
        if elements.len() != self.len {
            return Err(
                Error::new(ErrorKind::InvalidArgument, WRITE).with_detail(format!(
                    "the slice has {} elements, and the buffer has {}",
                    elements.len(),
                    self.len
                )),
            );
        }
        if elements.is_empty() {
            return Ok(());
        }
        let bytes = bytes_of(elements);
        if marshal::holds_handles(&T::element_type()) {
            let handles = issued_handles(elements, WRITE)?;
            let stride = byte_count(T::STRIDE);
            return self.inner.write_with_handles(
                self.device.backend(),
                WRITE,
                &bytes,
                stride,
                &handles,
            );
        }
        self.write_runs(WRITE, std::iter::once((0, bytes.as_slice())))
    }

    /// Replaces elements in place, after every submission made before and
    /// before every later one.
    ///
    /// Each run is the position of its first element and the bytes of its
    /// elements. The runs are not empty, lie in the buffer, and do not
    /// overlap. An error of the backend names `operation`.
    pub(crate) fn write_runs<'b>(
        &self,
        operation: &'static str,
        runs: impl Iterator<Item = (usize, &'b [u8])>,
    ) -> Result<()> {
        let runs = runs.map(|(start, bytes)| (byte_count(start * T::STRIDE), bytes));
        self.inner.write(self.device.backend(), operation, runs)
    }

    /// Returns the number of elements of the buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::from_slice`].
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns whether the buffer has no elements.
    ///
    /// A call or a draw cannot use an empty buffer, but a program may create
    /// one, such as for a list of results that turned out empty.
    ///
    /// # Examples
    ///
    /// This example creates an empty buffer. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let empty = Buffer::<u32>::from_slice(&device, &[])?;
    /// assert!(empty.is_empty());
    /// assert_eq!(empty.read()?, []);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns whether the buffer was created on `device` or a clone of it,
    /// and not on another [`Device`], even one built from the same wgpu device.
    pub(crate) fn is_on(&self, device: &Device) -> bool {
        self.device == *device
    }

    /// Returns the device of the buffer.
    ///
    /// A function that takes a buffer can create what it needs beside it on
    /// the same device.
    ///
    /// # Examples
    ///
    /// This example creates a buffer of results beside a buffer of inputs. It
    /// needs a GPU driver or a software driver at run time, so it is compiled
    /// but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// fn results_for(inputs: &Buffer<f32>) -> slango::Result<Buffer<f32>> {
    ///     Buffer::zeroed(inputs.device(), inputs.len())
    /// }
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let results = results_for(&Buffer::from_slice(&device, &[1.0, 2.0])?)?;
    /// assert_eq!(*results.device(), device);
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Returns a number that this buffer and its clones share and that no
    /// other buffer that is alive at the same time has.
    pub(crate) fn identity(&self) -> usize {
        Rc::as_ptr(&self.identity).addr()
    }

    /// Returns the size of all elements in bytes.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn backend(&self) -> &backend::Buffer {
        &self.inner
    }
}

impl<T> fmt::Debug for Buffer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Buffer")
            .field("element", &std::any::type_name::<T>())
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

/// Returns each handle that `elements` hold, with its offset in their bytes,
/// and fails with [`ErrorKind::InvalidArgument`] for a handle that names no
/// table.
fn issued_handles<T: BufferElement>(
    elements: &[T],
    operation: &'static str,
) -> Result<Vec<(u64, backend::DescriptorHandle)>> {
    marshal::handles_of(elements)
        .into_iter()
        .map(|(offset, handle)| match handle.backend() {
            Some(handle) => Ok((byte_count(offset), *handle)),
            None => Err(Error::new(ErrorKind::InvalidArgument, operation).with_detail(format!(
                "the element {} holds a handle that was read back from a buffer and names no resource table, so use the one that the table returned",
                offset.checked_div(T::STRIDE).unwrap_or_default()
            ))),
        })
        .collect()
}

/// Returns the `len` elements whose bytes the backend read from a buffer for
/// `operation`.
pub(crate) fn decode<T: BufferElement>(
    operation: &'static str,
    bytes: &[u8],
    len: usize,
) -> Result<Vec<T>> {
    bytes
        .chunks_exact(T::STRIDE)
        .map(T::read_bytes)
        .collect::<Option<Vec<T>>>()
        .filter(|elements| elements.len() == len)
        .ok_or_else(|| {
            Error::new(ErrorKind::Backend, operation).with_detail(format!(
                "the backend read {} bytes, which are not {len} elements of {} bytes",
                bytes.len(),
                T::STRIDE
            ))
        })
}

/// Returns a number of bytes on the host as the type of the graphics
/// libraries.
#[expect(
    clippy::expect_used,
    reason = "slango builds for 64-bit targets only, where every usize fits in a u64"
)]
pub(crate) fn byte_count(bytes: usize) -> u64 {
    u64::try_from(bytes)
        .expect("internal error: a usize fits in a u64 on the 64-bit targets of slango")
}

/// Returns the size in bytes of `len` elements of `stride` bytes, and fails
/// with [`ErrorKind::InvalidArgument`] when it exceeds the largest buffer that
/// the device allows.
pub(crate) fn checked_size(device: &Device, len: usize, stride: usize) -> Result<u64> {
    let limit = device.backend().max_buffer_size();
    size_within(len, stride, limit)
}

fn size_within(len: usize, stride: usize, limit: u64) -> Result<u64> {
    if stride == 0 {
        return Err(Error::new(ErrorKind::InvalidArgument, CREATE)
            .with_detail("the elements have a size of 0 bytes".to_owned()));
    }
    match len
        .checked_mul(stride)
        .and_then(|size| u64::try_from(size).ok())
    {
        Some(size) if size <= limit => Ok(size),
        _ => Err(
            Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(format!(
                "{len} elements of {stride} bytes exceed the largest buffer that the device allows, {limit} bytes"
            )),
        ),
    }
}

#[cfg(test)]
mod tests;
