use std::fmt;
use std::marker::PhantomData;
use std::ops::{Bound, RangeBounds};
use std::rc::Rc;

use crate::Device;
use crate::buffer::Buffer;
use crate::error::{Error, ErrorKind, Result};
use crate::marshal::{TensorElement, bytes_of};

mod strided;

pub(crate) use strided::{Strided, kernel_uint};

const FILL: &str = "fill a tensor";
const ATTACH: &str = "attach a gradient to a tensor";
/// The number of bytes that [`Tensor::fill`] prepares on the host, which it
/// writes again and again over a larger tensor.
const FILL_BLOCK: usize = 1024 * 1024;

/// A multidimensional array of numbers in a [`Buffer`] on the GPU of a
/// [`Device`], which a call of a [`Function`](crate::Function) reads and
/// writes.
///
/// A tensor has a shape, the size of each of its dimensions, whose number is
/// its rank. The order of its elements is row-major, so that the last
/// dimension varies fastest. The empty shape is that of a tensor of rank 0,
/// which holds one element. A vector, a matrix, or an array of Slang is not
/// an element of a tensor but its last dimensions: a tensor of the shape
/// `[3]` holds one `float3`, and one of the shape `[5, 3]` holds five.
///
/// Create one from the elements of a slice with [`Tensor::from_slice`],
/// filled with zeros with [`Tensor::zeroed`], or over a whole buffer with
/// [`Tensor::from_buffer`], and copy its elements back with
/// [`Tensor::read`]. [`Tensor::write`] and [`Tensor::fill`] replace the
/// elements in place.
///
/// These methods return a view, which is another tensor over the same
/// elements, without a copy, so that a write to one is a write to the other:
///
/// - [`Tensor::slice`] keeps a range of the indexes of one dimension.
/// - [`Tensor::permute`] changes the order of the dimensions.
/// - [`Tensor::reshape`] gives the elements another shape.
/// - [`Tensor::broadcast_to`] repeats the elements along a dimension.
///
/// The gradient of a view is the same view of the gradient of the tensor.
///
/// [`Tensor::attach_gradient`] attaches a gradient to a tensor of `f32`, which
/// is a second tensor of the same shape. For a tensor that a function reads as
/// an `in` parameter, [`FunctionCall::backward`] adds the derivative with
/// respect to each element to the gradient.
///
/// **`backward` adds to the gradient of an `in` parameter and never clears
/// it.** Clear it with [`Tensor::fill`] before each round of a loop, or step
/// the tensor with [`Adam::step`](crate::Adam::step), which sets the gradient
/// to 0. Otherwise the derivatives of every earlier round stay in the sum.
///
/// Cloning a tensor is cheap and returns another handle to the same
/// elements and the same gradient. A tensor keeps its [`Device`] alive.
///
/// [`FunctionCall::backward`]: crate::FunctionCall::backward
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
#[must_use = "a method that returns a tensor leaves the tensor it was called on as it is, so use the returned one"]
pub struct Tensor<T> {
    buffer: Buffer<T>,
    strided: Strided,
    /// The gradient, a tensor of the same shape that has none itself.
    gradient: Option<Rc<Self>>,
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
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    /// [`ErrorKind::Backend`]: crate::ErrorKind::Backend
    pub fn from_slice(device: &Device, shape: &[usize], data: &[T]) -> Result<Self> {
        let strided = Strided::over(shape, data.len(), "the slice")?;
        Ok(Self::new(Buffer::from_slice(device, data)?, strided))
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
    ///
    /// [`Error`]: crate::Error
    pub fn zeroed(device: &Device, shape: &[usize]) -> Result<Self> {
        let strided = Strided::whole(shape)?;
        Ok(Self::new(Buffer::zeroed(device, strided.count())?, strided))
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
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    pub fn from_buffer(buffer: &Buffer<T>, shape: &[usize]) -> Result<Self> {
        let strided = Strided::over(shape, buffer.len(), "the buffer")?;
        Ok(Self::new(buffer.clone(), strided))
    }

    /// Wraps `buffer`, which holds every element of `strided`, without a
    /// gradient.
    fn new(buffer: Buffer<T>, strided: Strided) -> Self {
        Self {
            buffer,
            strided,
            gradient: None,
            thread_bound: PhantomData,
        }
    }

    /// Returns the view that `change` makes of the elements of the tensor,
    /// whose gradient is the same view of the gradient.
    fn view(&self, change: impl Fn(&Strided) -> Result<Strided>) -> Result<Self> {
        let strided = change(&self.strided)?;
        let gradient = self
            .gradient
            .as_ref()
            .map(|gradient| {
                change(&gradient.strided)
                    .map(|strided| Rc::new(Self::new(gradient.buffer.clone(), strided)))
                    .map_err(|error| {
                        error.during(strided::VIEW, "the view of the gradient fails".to_owned())
                    })
            })
            .transpose()?;
        Ok(Self {
            gradient,
            ..Self::new(self.buffer.clone(), strided)
        })
    }

    /// Returns a view that keeps the indexes `range` of the dimension `dim`,
    /// where the first dimension is 0.
    ///
    /// The range has any form that Rust offers, such as `1..3`, `1..`, `..=2`,
    /// or `..`.
    ///
    /// The view has the rank of the tensor, and its size in that dimension is
    /// the length of the range.
    ///
    /// # Examples
    ///
    /// This example clears the last two columns of a matrix. It needs a GPU
    /// driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let matrix = Tensor::from_slice(&device, &[2, 3], &[1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0])?;
    /// let columns = matrix.slice(1, 1..3)?;
    /// assert_eq!(columns.read()?, [2.0, 3.0, 5.0, 6.0]);
    /// columns.fill(0.0)?;
    /// assert_eq!(matrix.read()?, [1.0, 0.0, 0.0, 4.0, 0.0, 0.0]);
    /// assert_eq!(matrix.slice(0, 1..)?.read()?, [4.0, 0.0, 0.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// tensor has no dimension `dim`, or when the range is empty or ends past
    /// the size of the dimension.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    pub fn slice(&self, dim: usize, range: impl RangeBounds<usize>) -> Result<Self> {
        self.slice_bounds(
            dim,
            (range.start_bound().cloned(), range.end_bound().cloned()),
        )
    }

    fn slice_bounds(&self, dim: usize, range: (Bound<usize>, Bound<usize>)) -> Result<Self> {
        let size = self.shape().get(dim).copied().unwrap_or_default();
        let range = strided::range_within(size, range);
        self.view(|strided| strided.slice(dim, range.clone()))
    }

    /// Returns a view whose dimension at the position `i` is the dimension
    /// `dims[i]` of the tensor.
    ///
    /// # Examples
    ///
    /// This example transposes a matrix. It needs a GPU driver or a software
    /// driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let matrix = Tensor::from_slice(&device, &[2, 3], &[1_u32, 2, 3, 4, 5, 6])?;
    /// let transposed = matrix.permute(&[1, 0])?;
    /// assert_eq!(transposed.shape(), [3, 2]);
    /// assert_eq!(transposed.read()?, [1, 4, 2, 5, 3, 6]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when
    /// `dims` does not name each dimension of the tensor once.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    pub fn permute(&self, dims: &[usize]) -> Result<Self> {
        self.view(|strided| strided.permute(dims))
    }

    /// Returns a view of the shape `shape` with the same elements in the same
    /// row-major order.
    ///
    /// The method never copies, so the elements must lie in the buffer in
    /// that order without gaps. Those of a new tensor do, and those of a view
    /// from [`Tensor::permute`] or [`Tensor::broadcast_to`] usually do not.
    ///
    /// # Examples
    ///
    /// This example views six numbers as two rows of three. It needs a GPU
    /// driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let numbers = Tensor::from_slice(&device, &[6], &[1_i32, 2, 3, 4, 5, 6])?;
    /// let rows = numbers.reshape(&[2, 3])?;
    /// assert_eq!(rows.slice(0, 1..2)?.read()?, [4, 5, 6]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when a
    /// size of the shape is 0, when the shape has another number of elements
    /// than the tensor, or when the elements of the tensor or of its gradient
    /// do not lie in their buffer in row-major order without gaps.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    pub fn reshape(&self, shape: &[usize]) -> Result<Self> {
        self.view(|strided| strided.reshape(shape))
    }

    /// Returns a view of the shape `shape` that repeats the elements along
    /// each dimension of size 1 that `shape` makes larger, and along each
    /// first dimension that `shape` adds.
    ///
    /// The repeated elements are the same elements of the buffer, and the
    /// stride of the dimension is 0. A call reads such a view, and cannot
    /// write it.
    ///
    /// # Examples
    ///
    /// This example repeats a row of two numbers. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let row = Tensor::from_slice(&device, &[2], &[1.0_f32, 2.0])?;
    /// let rows = row.broadcast_to(&[3, 2])?;
    /// assert_eq!(rows.strides(), [0, 1]);
    /// assert_eq!(rows.read()?, [1.0, 2.0, 1.0, 2.0, 1.0, 2.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when a
    /// size of the shape is 0, when the shape has more than 2^32 - 1
    /// elements or fewer dimensions than the tensor, or when it changes the
    /// size of a dimension whose size is not 1. The last dimensions of the
    /// shape are those of the tensor.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    pub fn broadcast_to(&self, shape: &[usize]) -> Result<Self> {
        self.view(|strided| strided.broadcast_to(shape))
    }

    /// Copies the elements of the tensor back in row-major order, after every
    /// run submitted before.
    ///
    /// The call blocks the thread until the GPU has finished the work. It
    /// copies the part of the buffer from the first to the last element of the
    /// tensor, and then picks the elements when others lie between them. The
    /// vector has as many elements as the shape, so the read of a view from
    /// [`Tensor::broadcast_to`] repeats elements.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Buffer::read`] returns.
    ///
    /// [`Error`]: crate::Error
    pub fn read(&self) -> Result<Vec<T>> {
        let span = self.strided.span();
        let first = span.start;
        let elements = self.buffer.read_range(span)?;
        let runs = self.strided.runs();
        let count = self.strided.count();
        if runs.len == count {
            return Ok(elements);
        }
        let mut picked = Vec::with_capacity(count);
        for start in runs.starts() {
            let start = start - first;
            picked.extend_from_slice(&elements[start..start + runs.len]);
        }
        Ok(picked)
    }

    /// Replaces the elements of the tensor by those of `data`, in row-major
    /// order.
    ///
    /// The method creates no tensor and no buffer. Elements of the buffer
    /// that the tensor does not hold stay as they are. A run submitted before
    /// still uses the old elements, and a later one uses the new ones.
    ///
    /// The gradient of the tensor stays as it is.
    ///
    /// Elements that lie next to each other in the buffer are written at
    /// once. A view whose elements lie apart, such as a column of a matrix,
    /// takes one write for each piece, which can be one for each element.
    ///
    /// # Examples
    ///
    /// This example replaces the second row of a matrix. It needs a GPU
    /// driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let matrix = Tensor::from_slice(&device, &[2, 2], &[1.0_f32, 2.0, 3.0, 4.0])?;
    /// matrix.slice(0, 1..2)?.write(&[5.0, 6.0])?;
    /// assert_eq!(matrix.read()?, [1.0, 2.0, 5.0, 6.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// length of `data` is not the number of elements of the shape, or when
    /// the tensor repeats its elements along a dimension, as a view from
    /// [`Tensor::broadcast_to`] can, and of kind [`ErrorKind::Backend`] when
    /// the backend reports an error, such as a lack of memory.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    /// [`ErrorKind::Backend`]: crate::ErrorKind::Backend
    pub fn write(&self, data: &[T]) -> Result<()> {
        self.strided.check_write(data.len())?;
        let runs = self.strided.runs();
        let bytes = bytes_of(data);
        self.buffer.write_runs(
            strided::WRITE,
            runs.starts().zip(bytes.chunks_exact(runs.len * T::STRIDE)),
        )
    }

    /// Replaces every element of the tensor by `value`.
    ///
    /// The method creates no tensor and no buffer. Elements of the buffer
    /// that the tensor does not hold stay as they are. A run submitted before
    /// still uses the old elements, and a later one uses the new ones. The
    /// gradient of the tensor stays as it is.
    ///
    /// The method also works on a view that repeats its elements, such as one
    /// from [`Tensor::broadcast_to`], which [`Tensor::write`] refuses. It
    /// writes each repeated element once, so the tensor that the view came from
    /// has the new value too.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor::slice`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Backend`] when the backend
    /// reports an error, such as a lack of memory.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::Backend`]: crate::ErrorKind::Backend
    pub fn fill(&self, value: T) -> Result<()> {
        let runs = self.strided.distinct_runs();
        let most = runs.len.min(FILL_BLOCK / T::STRIDE);
        let block = bytes_of(&[value]).repeat(most);
        let pieces = runs
            .pieces(most)
            .map(|piece| (piece.start, &block[..piece.len() * T::STRIDE]));
        self.buffer.write_runs(FILL, pieces)
    }

    /// Returns where the elements of the tensor lie in its buffer.
    pub(crate) fn strided(&self) -> &Strided {
        &self.strided
    }

    /// Returns the gradient, which only a tensor of `f32` can have.
    pub(crate) fn attached(&self) -> Option<&Self> {
        self.gradient.as_deref()
    }
}

impl Tensor<f32> {
    /// Returns a tensor of the same elements that has `gradient` as its
    /// gradient, in place of an earlier one.
    ///
    /// The gradient of a tensor holds, for each of its elements, a derivative
    /// with respect to that element. [`FunctionCall::backward`] states what
    /// it reads there and what it writes. The new tensor and `gradient` share
    /// the elements of the gradient, so that a program reads and clears them
    /// through `gradient`. A gradient that `gradient` has itself is ignored.
    ///
    /// # Examples
    ///
    /// This example computes the derivative of a square. It needs a GPU
    /// driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "square",
    ///     "[Differentiable] float square(float x) { return x * x; }",
    /// )?;
    /// let gradient = Tensor::zeroed(&device, &[3])?;
    /// let x = Tensor::from_slice(&device, &[3], &[1.0_f32, 2.0, 3.0])?.attach_gradient(&gradient)?;
    /// let one = Tensor::from_slice(&device, &[], &[1.0_f32])?;
    /// module.function("square")?.call().tensor("x", &x).cotangent(&one).backward()?;
    /// assert_eq!(gradient.read()?, [2.0, 4.0, 6.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// gradient has another shape, belongs to another device, or lies in the
    /// buffer of the tensor.
    ///
    /// [`FunctionCall::backward`]: crate::FunctionCall::backward
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    pub fn attach_gradient(&self, gradient: &Self) -> Result<Self> {
        let invalid = |detail| Error::new(ErrorKind::InvalidArgument, ATTACH).with_detail(detail);
        if gradient.shape() != self.shape() {
            return Err(invalid(format!(
                "the gradient has the shape {:?}, and the tensor has the shape {:?}",
                gradient.shape(),
                self.shape()
            )));
        }
        if !gradient.buffer.is_on(self.buffer.device()) {
            return Err(invalid("the gradient belongs to another device".to_owned()));
        }
        if gradient.buffer.identity() == self.buffer.identity() {
            return Err(invalid(
                "the gradient lies in the buffer of the tensor, so give it a buffer of its own"
                    .to_owned(),
            ));
        }
        let gradient = Self::new(gradient.buffer.clone(), gradient.strided.clone());
        Ok(Self {
            gradient: Some(Rc::new(gradient)),
            ..self.clone()
        })
    }

    /// Returns the gradient of the tensor, or `None` when it has none.
    ///
    /// The gradient is the tensor that [`Tensor::attach_gradient`] attached,
    /// or the same view of it when this tensor is a view. Use this method to
    /// read or clear the gradient of a view. The returned tensor shares its
    /// elements with the attached one, so [`Tensor::fill`] on it clears the
    /// gradient there too.
    ///
    /// The gradient of an `in` parameter holds the sum of the derivatives of
    /// every [`FunctionCall::backward`] since the program last cleared it,
    /// because `backward` adds to it and never clears it.
    ///
    /// # Examples
    ///
    /// This example shows that a view of a tensor has the same view of its
    /// gradient. It needs a GPU driver or a software driver at run time, so
    /// it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let gradient = Tensor::from_slice(&device, &[4], &[1.0_f32, 2.0, 3.0, 4.0])?;
    /// let x = Tensor::zeroed(&device, &[4])?;
    /// assert!(x.gradient().is_none());
    /// let end = x.attach_gradient(&gradient)?.slice(0, 2..4)?;
    /// let values = end.gradient().map(Tensor::read).transpose()?;
    /// assert_eq!(values, Some(vec![3.0, 4.0]));
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// [`FunctionCall::backward`]: crate::FunctionCall::backward
    #[must_use]
    pub fn gradient(&self) -> Option<&Self> {
        self.attached()
    }
}

impl<T: TensorElement> Tensor<T> {
    /// Returns the device of the tensor.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        self.buffer.device()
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
        &self.strided.shape
    }

    /// Returns, for each dimension, how many elements of the buffer lie
    /// between two elements of the tensor that are neighbours along it.
    ///
    /// The stride is 0 along a dimension that repeats the elements.
    ///
    /// # Examples
    ///
    /// See the example of [`Tensor`].
    #[must_use]
    pub fn strides(&self) -> &[usize] {
        &self.strided.strides
    }

    /// Returns the position in the buffer of the first element of the
    /// tensor, counted in elements.
    ///
    /// # Examples
    ///
    /// This example shows that a view of the last two of four elements starts
    /// at the third one. It needs a GPU driver or a software driver at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let zeros = Tensor::<f32>::zeroed(&device, &[4])?;
    /// assert_eq!(zeros.offset(), 0);
    /// assert_eq!(zeros.slice(0, 2..4)?.offset(), 2);
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn offset(&self) -> usize {
        self.strided.offset
    }

    /// Returns the buffer that holds the elements, which a [`Call`] of a
    /// kernel can bind.
    ///
    /// **A shader that gets the buffer of a view sees the whole buffer**, with
    /// the elements outside the view, and indexes from the start of the buffer.
    /// Pass [`Tensor::offset`] and [`Tensor::strides`] to the kernel as plain
    /// values, and compute the index of each element from them.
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
            .field("shape", &self.strided.shape)
            .field("strides", &self.strided.strides)
            .field("offset", &self.strided.offset)
            .field("gradient", &self.gradient.is_some())
            .finish_non_exhaustive()
    }
}
