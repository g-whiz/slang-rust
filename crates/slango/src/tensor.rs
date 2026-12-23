use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::Device;
use crate::buffer::Buffer;
use crate::error::{Error, ErrorKind, Result};
use crate::marshal::TensorElement;

const CREATE: &str = "create a tensor";

/// A multidimensional array of numbers in a [`Buffer`] on the GPU of a
/// [`Device`], which a call of a [`Function`](crate::Function) reads and
/// writes.
///
/// A tensor has a shape, the size of each of its dimensions, and stores its
/// elements in row-major order, so that the last dimension varies fastest.
/// The empty shape is that of a tensor of rank 0, which holds one element. A
/// vector, a matrix, or an array of Slang is not an element of a tensor but
/// its last dimensions: a tensor of the shape `[3]` holds one `float3`, and
/// one of the shape `[2, 3]` holds one `float2x3`.
///
/// Create one from the elements of a slice with [`Tensor::from_slice`],
/// filled with zeros with [`Tensor::zeroed`], or over a whole buffer with
/// [`Tensor::from_buffer`], and copy its elements back with
/// [`Tensor::read`].
///
/// Cloning a tensor is cheap and returns another handle to the same
/// elements. A tensor keeps its [`Device`] alive.
///
/// A tensor is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], as its [`Buffer`] does. This program does not
/// compile, because a tensor is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Tensor<f32>>();
/// ```
///
/// This program does not compile either, because a tensor is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Tensor<f32>>();
/// ```
///
/// # Examples
///
/// This example creates a tensor that holds a `float2x3` and reads it back.
/// It needs a GPU driver or a software driver at run time, so it is compiled
/// but not run:
///
/// ```no_run
/// use slango::{Device, DeviceOptions, Tensor};
///
/// let device = Device::new(&DeviceOptions::default())?;
/// let matrix = Tensor::from_slice(&device, &[2, 3], &[1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0])?;
/// assert_eq!(matrix.shape(), [2, 3]);
/// assert_eq!(matrix.strides(), [3, 1]);
/// assert_eq!(matrix.read()?, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
/// # Ok::<(), slango::Error>(())
/// ```
#[derive(Clone)]
pub struct Tensor<T> {
    buffer: Buffer<T>,
    shape: Rc<[usize]>,
    strides: Rc<[u32]>,
    offset: u32,
    thread_bound: PhantomData<*const ()>,
}

impl<T: TensorElement> Tensor<T> {
    /// Creates a tensor of the shape `shape` with the elements of `data` in
    /// row-major order, in a new buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when a
    /// size of the shape is 0, when the shape has more than 2^32 - 1
    /// elements, when the length of `data` is not the number of elements of
    /// the shape, or when the device allows no buffer of that size, and of
    /// kind [`ErrorKind::Backend`] when the backend reports another error,
    /// such as a lack of memory.
    pub fn from_slice(device: &Device, shape: &[usize], data: &[T]) -> Result<Self> {
        let strides = strides_over(shape, data.len(), "the slice")?;
        Ok(Self::over(
            Buffer::from_slice(device, data)?,
            shape,
            strides,
        ))
    }

    /// Creates a tensor of the shape `shape` that holds zeros, in a new
    /// buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`FunctionCall`](crate::FunctionCall).
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Tensor::from_slice`]
    /// returns.
    pub fn zeroed(device: &Device, shape: &[usize]) -> Result<Self> {
        let (count, strides) = row_major(shape)?;
        Ok(Self::over(Buffer::zeroed(device, count)?, shape, strides))
    }

    /// Creates a tensor of the shape `shape` over the whole of `buffer`,
    /// without a copy, so that a write to one is a write to the other.
    ///
    /// # Examples
    ///
    /// This example views a buffer of six numbers as a tensor of two rows.
    /// It needs a GPU driver or a software driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let buffer = Buffer::from_slice(&device, &[1_u32, 2, 3, 4, 5, 6])?;
    /// let rows = Tensor::from_buffer(&buffer, &[2, 3])?;
    /// assert_eq!(rows.buffer().len(), 6);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when a
    /// size of the shape is 0, when the shape has more than 2^32 - 1
    /// elements, or when the length of the buffer is not the number of
    /// elements of the shape.
    pub fn from_buffer(buffer: &Buffer<T>, shape: &[usize]) -> Result<Self> {
        let strides = strides_over(shape, buffer.len(), "the buffer")?;
        Ok(Self::over(buffer.clone(), shape, strides))
    }

    /// Wraps `buffer`, which holds exactly the elements of `shape`, whose
    /// row-major strides are `strides`.
    fn over(buffer: Buffer<T>, shape: &[usize], strides: Vec<u32>) -> Self {
        Self {
            buffer,
            shape: shape.into(),
            strides: strides.into(),
            offset: 0,
            thread_bound: PhantomData,
        }
    }

    /// Copies the elements of the tensor back in row-major order, after every
    /// run submitted before.
    ///
    /// The call blocks the thread until the GPU has finished the work.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Buffer::read`] returns.
    pub fn read(&self) -> Result<Vec<T>> {
        self.buffer.read()
    }
}

impl<T> Tensor<T> {
    /// Returns the size of each dimension.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor`].
    #[must_use]
    pub fn shape(&self) -> &[usize] {
        &self.shape
    }

    /// Returns, for each dimension, how many elements of the buffer lie
    /// between two elements of the tensor that are neighbours along it.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor`].
    #[must_use]
    pub fn strides(&self) -> &[u32] {
        &self.strides
    }

    /// Returns the position in the buffer of the first element of the
    /// tensor, counted in elements.
    ///
    /// # Examples
    ///
    /// This example shows that a tensor over a whole buffer starts at the
    /// first element of the buffer. It needs a GPU driver or a software driver
    /// at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// assert_eq!(Tensor::<f32>::zeroed(&device, &[4])?.offset(), 0);
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn offset(&self) -> u32 {
        self.offset
    }

    /// Returns the buffer that holds the elements, which a [`Call`] of a
    /// kernel can bind.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor::from_buffer`].
    ///
    /// [`Call`]: crate::Call
    #[must_use]
    pub fn buffer(&self) -> &Buffer<T> {
        &self.buffer
    }
}

impl<T> fmt::Debug for Tensor<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tensor")
            .field("element", &std::any::type_name::<T>())
            .field("shape", &self.shape)
            .field("strides", &self.strides)
            .field("offset", &self.offset)
            .finish_non_exhaustive()
    }
}

fn invalid(detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(detail)
}

/// Returns the number of elements of a tensor of the shape `shape`, which is
/// 1 for the empty shape, and the strides of one whose elements lie in
/// row-major order without gaps. A kernel counts the elements with a 32-bit
/// `uint`, so there are at most as many as it holds.
pub(crate) fn row_major(shape: &[usize]) -> Result<(usize, Vec<u32>)> {
    if shape.contains(&0) {
        return Err(invalid(format!(
            "the shape {shape:?} has a dimension of size 0"
        )));
    }
    let too_many = || {
        invalid(format!(
            "the shape {shape:?} has more than {} elements",
            u32::MAX
        ))
    };
    let mut strides = vec![1; shape.len()];
    let mut count = 1_u32;
    for (stride, &size) in strides.iter_mut().zip(shape).rev() {
        *stride = count;
        count = u32::try_from(size)
            .ok()
            .and_then(|size| count.checked_mul(size))
            .ok_or_else(too_many)?;
    }
    Ok((shape.iter().product(), strides))
}

/// Returns the row-major strides of `shape` once `storage`, which holds `len`
/// elements, holds exactly those of the shape.
fn strides_over(shape: &[usize], len: usize, storage: &str) -> Result<Vec<u32>> {
    let (count, strides) = row_major(shape)?;
    if count == len {
        return Ok(strides);
    }
    Err(invalid(format!(
        "the shape {shape:?} has {count} elements, and {storage} holds {len}"
    )))
}

#[cfg(test)]
mod tests;
