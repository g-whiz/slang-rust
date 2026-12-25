use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::backend;
use crate::device::Device;
use crate::error::{Error, ErrorKind, Result};
use crate::tensor::{Strided, Tensor};

pub(crate) const CREATE: &str = "create a cooperative vector matrix";
pub(crate) const LOAD: &str = "load a cooperative vector matrix";
pub(crate) const STORE: &str = "store a cooperative vector matrix";

/// The largest count of rows or columns of a matrix.
const MAX_COUNT: u32 = 128;

/// The multiple, in elements of `f32`, at which the elements of a tensor
/// start in their buffer when a device converts them. It is 64 bytes.
const OFFSET_MULTIPLE: usize = 16;

/// How the elements of a [`CooperativeVectorMatrix`] lie in memory, which
/// decides what a kernel can do with the matrix.
///
/// The enumeration is non-exhaustive, so a later version can add layouts, and
/// a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`CooperativeVectorMatrix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CooperativeVectorMatrixLayout {
    /// The layout in which a kernel multiplies fastest. A shader names it
    /// `CoopVecMatrixLayout.InferencingOptimal`.
    Inferencing,
    /// The layout in which a kernel also accumulates into the matrix, which
    /// training needs. A shader names it
    /// `CoopVecMatrixLayout.TrainingOptimal`.
    Training,
}

/// What the device of a [`Device`] offers of cooperative vectors, which
/// [`Device::cooperative_vector_support`] returns.
///
/// The struct is non-exhaustive, so a later version can add parts, and a
/// program reads it through its methods.
///
/// # Examples
///
/// See the example of [`CooperativeVectorMatrix`].
///
/// # Platform support
///
/// Only a Vulkan device with the extension `VK_NV_cooperative_vector` offers
/// cooperative vectors, with the feature `rhi`. With the feature `wgpu`, and
/// on a CUDA, CPU, or Direct3D 12 device, both parts are absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CooperativeVectorSupport {
    inferencing: bool,
    training: bool,
}

impl CooperativeVectorSupport {
    pub(crate) fn new(inferencing: bool, training: bool) -> Self {
        Self {
            inferencing,
            training,
        }
    }

    /// Returns whether a kernel can multiply a [`CooperativeVectorMatrix`]
    /// with a cooperative vector.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix`].
    #[must_use]
    pub fn inferencing(self) -> bool {
        self.inferencing
    }

    /// Returns whether a kernel can also accumulate into a
    /// [`CooperativeVectorMatrix`] of the layout
    /// [`CooperativeVectorMatrixLayout::Training`].
    ///
    /// This is true only when [`CooperativeVectorSupport::inferencing`] is.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix`].
    #[must_use]
    pub fn training(self) -> bool {
        self.training
    }
}

/// A matrix of 16-bit floating-point numbers on the GPU that a kernel
/// multiplies with a cooperative vector.
///
/// A cooperative vector, `CoopVec` in Slang, is a vector that the GPU
/// multiplies with a whole matrix in one operation, on hardware made for
/// neural networks. The matrix lies in a layout that only the driver knows, so
/// a program fills it from a [`Tensor`] with [`CooperativeVectorMatrix::load`]
/// and copies it back with [`CooperativeVectorMatrix::store`]. A kernel takes
/// it through
/// [`Call::cooperative_vector_matrix`](crate::Call::cooperative_vector_matrix),
/// whose documentation states what the shader must hold to. It is not the type
/// `CoopMat` of Slang, a matrix that the threads of a group hold and compute
/// with together.
///
/// To train, keep the weights in a `Tensor<f32>` with a gradient under
/// [`Adam`](crate::Adam), because small steps vanish in the rounding of 16-bit
/// numbers. Each step then does this in order:
///
/// 1. Load the weights into a matrix of the layout
///    [`CooperativeVectorMatrixLayout::Training`].
/// 2. Clear a second matrix of that layout, for the gradient.
/// 3. Run the kernel, whose derivative accumulates into the second matrix.
/// 4. Store the second matrix into the gradient of the tensor.
/// 5. Run [`Adam::step`](crate::Adam::step).
///
/// A clone is a cheap handle to the same matrix. The matrix works on the
/// thread that created it only, because it is neither [`Send`] nor [`Sync`],
/// so this program does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::CooperativeVectorMatrix>();
/// ```
///
/// This program does not compile either, because a cooperative vector matrix
/// is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::CooperativeVectorMatrix>();
/// ```
///
/// # Examples
///
/// This example multiplies a matrix with a vector. It needs a device with
/// cooperative vectors at run time, so it is compiled but not run:
///
/// ```no_run
/// use slango::{
///     Buffer, CooperativeVectorMatrix, CooperativeVectorMatrixLayout, Device, DeviceOptions,
///     Tensor,
/// };
///
/// let device = Device::new(&DeviceOptions::default())?;
/// if !device.cooperative_vector_support().inferencing() {
///     println!("the device has no cooperative vectors");
///     return Ok(());
/// }
/// let weights = Tensor::from_slice(&device, &[2, 3], &[1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0])?;
/// let layout = CooperativeVectorMatrixLayout::Inferencing;
/// let matrix = CooperativeVectorMatrix::zeroed(&device, [2, 3], layout)?;
/// matrix.load(&weights)?;
///
/// let module = device.load_module_from_source(
///     "product",
///     r#"
///     ByteAddressBuffer weights;
///     RWStructuredBuffer<float> result;
///
///     [shader("compute")]
///     [numthreads(1, 1, 1)]
///     void product() {
///         let y = coopVecMatMul<half, 2, 3>(
///             CoopVec<half, 3>(1.0h, 1.0h, 1.0h),
///             CoopVecComponentType.Float16,
///             weights,
///             0,
///             CoopVecComponentType.Float16,
///             CoopVecMatrixLayout.InferencingOptimal,
///             false,
///             0);
///         result[0] = float(y[0]);
///         result[1] = float(y[1]);
///     }
///     "#,
/// )?;
/// let result = Buffer::<f32>::zeroed(&device, 2)?;
/// module
///     .kernel("product")?
///     .call()
///     .cooperative_vector_matrix("weights", &matrix)
///     .bind("result", &result)
///     .dispatch([1, 1, 1])?;
/// assert_eq!(result.read()?, [6.0, 15.0]);
/// # Ok::<(), slango::Error>(())
/// ```
///
/// # Platform support
///
/// A matrix exists only on a Vulkan device with the extension
/// `VK_NV_cooperative_vector`, with the feature `rhi`. With the feature
/// `wgpu`, and on a CUDA, CPU, or Direct3D 12 device,
/// [`CooperativeVectorMatrix::zeroed`] fails with [`ErrorKind::Unsupported`].
#[derive(Clone)]
pub struct CooperativeVectorMatrix {
    device: Device,
    inner: Rc<backend::CooperativeVectorMatrix>,
    rows: usize,
    columns: usize,
    layout: CooperativeVectorMatrixLayout,
    thread_bound: PhantomData<*const ()>,
}

impl CooperativeVectorMatrix {
    /// Creates a matrix of the shape `[rows, columns]`, with every element 0,
    /// in the layout `layout`.
    ///
    /// The shape has the order of [`Tensor::shape`] of the tensors that
    /// [`CooperativeVectorMatrix::load`] and
    /// [`CooperativeVectorMatrix::store`] take, and of Slang, whose
    /// `coopVecMatMul<half, 2, 3>` multiplies a matrix of the shape `[2, 3]`.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of one of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the number of rows or of
    ///   columns is outside 1 to 128.
    /// - [`ErrorKind::Unsupported`] with the feature `wgpu`, on a device
    ///   whose [`CooperativeVectorSupport::inferencing`] is false, and for
    ///   [`CooperativeVectorMatrixLayout::Training`] on a device whose
    ///   [`CooperativeVectorSupport::training`] is false.
    /// - [`ErrorKind::Backend`] when the backend reports another error, such
    ///   as a lack of memory.
    pub fn zeroed(
        device: &Device,
        shape: [usize; 2],
        layout: CooperativeVectorMatrixLayout,
    ) -> Result<Self> {
        let [rows, columns] = shape;
        let size = check_counts(rows, columns)?;
        let inner = backend::CooperativeVectorMatrix::zeroed(device.backend(), size, layout)?;
        Ok(Self {
            device: device.clone(),
            inner: Rc::new(inner),
            rows,
            columns,
            layout,
            thread_bound: PhantomData,
        })
    }

    /// Returns the number of rows, which is the length of a product of the
    /// matrix and a vector.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix::store`].
    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Returns the number of columns, which is the length of a vector that
    /// the matrix multiplies.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix::store`].
    #[must_use]
    pub fn columns(&self) -> usize {
        self.columns
    }

    /// Returns the layout that the matrix was created with.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix::store`].
    #[must_use]
    pub fn layout(&self) -> CooperativeVectorMatrixLayout {
        self.layout
    }

    /// Returns the device of the matrix.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Sets every element of the matrix to 0.
    ///
    /// A run submitted before still uses the old elements, and a later one
    /// uses the new ones.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix::store`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Backend`] when the backend
    /// reports an error, such as a lack of memory.
    pub fn clear(&self) -> Result<()> {
        self.inner.clear(self.device.backend())
    }

    /// Replaces the elements of the matrix by those of `source`, whose first
    /// dimension counts the rows and whose second counts the columns.
    ///
    /// The GPU converts the elements, with no copy through the host. Each is
    /// rounded to the nearest 16-bit number, so one of a magnitude of 65520
    /// or more becomes infinite, and the sign of a zero is lost. A run
    /// submitted before still uses the old elements, and a later one uses
    /// the new ones. The call does not read the gradient of the tensor.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] in these
    /// cases, and of kind [`ErrorKind::Backend`] when the backend reports an
    /// error:
    ///
    /// - The tensor belongs to another device, or its shape is not
    ///   `[rows, columns]`.
    /// - Its elements do not follow one another in row-major order without
    ///   gaps, as those of a view from [`Tensor::permute`] do not.
    /// - They start at an offset in their buffer that is not a multiple of 16
    ///   elements, as those of a view from [`Tensor::slice`] can.
    pub fn load(&self, source: &Tensor<f32>) -> Result<()> {
        self.check_tensor(LOAD, source)?;
        self.inner.load(self.device.backend(), source)
    }

    /// Replaces the elements of `target`, whose first dimension counts the
    /// rows and whose second counts the columns, by those of the matrix.
    ///
    /// The GPU converts the elements, with no copy through the host. The call
    /// replaces the elements and does not add to them, so a gradient that a
    /// kernel accumulates into a matrix needs a tensor of its own. A run
    /// submitted before still uses the old elements, and a later one uses the
    /// new ones. The gradient of `target` stays as it is.
    ///
    /// # Examples
    ///
    /// This example shows that a matrix holds 16-bit numbers. It needs a
    /// device with cooperative vectors at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{CooperativeVectorMatrixLayout, CooperativeVectorMatrix, Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let layout = CooperativeVectorMatrixLayout::Training;
    /// let matrix = CooperativeVectorMatrix::zeroed(&device, [1, 2], layout)?;
    /// assert_eq!((matrix.rows(), matrix.columns()), (1, 2));
    /// assert_eq!(matrix.layout(), CooperativeVectorMatrixLayout::Training);
    ///
    /// let tensor = Tensor::from_slice(&device, &[1, 2], &[0.5_f32, 2049.0])?;
    /// matrix.load(&tensor)?;
    /// matrix.store(&tensor)?;
    /// assert_eq!(tensor.read()?, [0.5, 2048.0]);
    ///
    /// matrix.clear()?;
    /// matrix.store(&tensor)?;
    /// assert_eq!(tensor.read()?, [0.0, 0.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`CooperativeVectorMatrix::load`]
    /// returns, for `target` in place of `source`.
    pub fn store(&self, target: &Tensor<f32>) -> Result<()> {
        self.check_tensor(STORE, target)?;
        self.inner.store(self.device.backend(), target)
    }

    /// Returns whether the matrix was created on `device` or a clone of it.
    pub(crate) fn is_on(&self, device: &Device) -> bool {
        self.device == *device
    }

    /// Returns a number that the clones of the matrix share and that no
    /// other living matrix or buffer has.
    pub(crate) fn identity(&self) -> usize {
        Rc::as_ptr(&self.inner).addr()
    }

    pub(crate) fn backend(&self) -> &backend::CooperativeVectorMatrix {
        &self.inner
    }

    fn check_tensor(&self, operation: &'static str, tensor: &Tensor<f32>) -> Result<()> {
        if !tensor.buffer().is_on(&self.device) {
            return Err(invalid(
                operation,
                "the tensor belongs to another device".to_owned(),
            ));
        }
        check_strided(operation, self.rows, self.columns, tensor.strided())
    }
}

impl fmt::Debug for CooperativeVectorMatrix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CooperativeVectorMatrix")
            .field("rows", &self.rows)
            .field("columns", &self.columns)
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

impl Device {
    /// Returns what the device offers of cooperative vectors.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix`].
    #[must_use]
    pub fn cooperative_vector_support(&self) -> CooperativeVectorSupport {
        self.backend().cooperative_vector_support()
    }
}

/// Returns `rows` and `columns` as the numbers that a device takes, or fails
/// with [`ErrorKind::InvalidArgument`] when no device takes a matrix of `rows`
/// rows and `columns` columns.
fn check_counts(rows: usize, columns: usize) -> Result<[u32; 2]> {
    let device_count = |count: usize| {
        u32::try_from(count)
            .ok()
            .filter(|count| (1..=MAX_COUNT).contains(count))
    };
    if let (Some(rows), Some(columns)) = (device_count(rows), device_count(columns)) {
        return Ok([rows, columns]);
    }
    Err(invalid(
        CREATE,
        format!(
            "a matrix of {rows} rows and {columns} columns is outside the 1 to {MAX_COUNT} of each"
        ),
    ))
}

/// Fails with [`ErrorKind::InvalidArgument`] when `operation` cannot convert
/// between a matrix of `rows` rows and `columns` columns and a tensor whose
/// elements lie at `strided`.
fn check_strided(
    operation: &'static str,
    rows: usize,
    columns: usize,
    strided: &Strided,
) -> Result<()> {
    let shape = &*strided.shape;
    let problem = if *shape != [rows, columns] {
        format!("the tensor has the shape {shape:?}, and the matrix [{rows}, {columns}]")
    } else if !strided.is_contiguous() {
        "the elements of the tensor do not follow one another in row-major order".to_owned()
    } else if !strided.offset.is_multiple_of(OFFSET_MULTIPLE) {
        format!(
            "the tensor starts at the element {} of its buffer, which is not a multiple of {OFFSET_MULTIPLE}",
            strided.offset
        )
    } else {
        return Ok(());
    };
    Err(invalid(operation, problem))
}

fn invalid(operation: &'static str, detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, operation).with_detail(detail)
}

#[cfg(test)]
mod tests;
