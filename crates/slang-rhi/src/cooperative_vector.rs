use std::ffi::c_void;
use std::ptr::{self, NonNull};

use slang_rhi_sys::{IBuffer, ICommandEncoder, IDevice};

use crate::buffer::{Buffer, BufferUsage, Region, check_range, check_region};
use crate::command::CommandEncoder;
use crate::device::Device;
use crate::error::{self, Error, Operation, Result, check_feature};
use crate::guard;

/// The largest count of rows or columns of a matrix that slang-rhi accepts.
const MAX_COUNT: u32 = 128;

/// The multiple in bytes at which Vulkan requires each matrix of a
/// conversion on the device to start.
const MATRIX_ALIGNMENT: u64 = 64;

/// The type of the components of a cooperative vector or of a matrix that
/// multiplies one.
///
/// Each variant has the name of the case of `CoopVecComponentType` that a
/// Slang shader passes. The enumeration is non-exhaustive, so a later version
/// can add types, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Device::cooperative_vector_properties`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CooperativeVectorComponentType {
    /// A 16-bit floating-point number, `half` in Slang.
    Float16,
    /// A 32-bit floating-point number, `float` in Slang.
    Float32,
    /// A 64-bit floating-point number, `double` in Slang.
    Float64,
    /// An 8-bit signed integer.
    Sint8,
    /// A 16-bit signed integer.
    Sint16,
    /// A 32-bit signed integer.
    Sint32,
    /// A 64-bit signed integer.
    Sint64,
    /// An 8-bit unsigned integer.
    Uint8,
    /// A 16-bit unsigned integer.
    Uint16,
    /// A 32-bit unsigned integer.
    Uint32,
    /// A 64-bit unsigned integer.
    Uint64,
    /// Four 8-bit signed integers packed into each 32-bit component of a
    /// vector.
    Sint8Packed,
    /// Four 8-bit unsigned integers packed into each 32-bit component of a
    /// vector.
    Uint8Packed,
    /// An 8-bit floating-point number with 4 bits of exponent and 3 bits of
    /// mantissa.
    FloatE4M3,
    /// An 8-bit floating-point number with 5 bits of exponent and 2 bits of
    /// mantissa.
    FloatE5M2,
}

impl CooperativeVectorComponentType {
    fn to_raw(self) -> slang_rhi_sys::CooperativeVectorComponentType {
        match self {
            Self::Float16 => slang_rhi_sys::CooperativeVectorComponentType::Float16,
            Self::Float32 => slang_rhi_sys::CooperativeVectorComponentType::Float32,
            Self::Float64 => slang_rhi_sys::CooperativeVectorComponentType::Float64,
            Self::Sint8 => slang_rhi_sys::CooperativeVectorComponentType::Sint8,
            Self::Sint16 => slang_rhi_sys::CooperativeVectorComponentType::Sint16,
            Self::Sint32 => slang_rhi_sys::CooperativeVectorComponentType::Sint32,
            Self::Sint64 => slang_rhi_sys::CooperativeVectorComponentType::Sint64,
            Self::Uint8 => slang_rhi_sys::CooperativeVectorComponentType::Uint8,
            Self::Uint16 => slang_rhi_sys::CooperativeVectorComponentType::Uint16,
            Self::Uint32 => slang_rhi_sys::CooperativeVectorComponentType::Uint32,
            Self::Uint64 => slang_rhi_sys::CooperativeVectorComponentType::Uint64,
            Self::Sint8Packed => slang_rhi_sys::CooperativeVectorComponentType::Sint8Packed,
            Self::Uint8Packed => slang_rhi_sys::CooperativeVectorComponentType::Uint8Packed,
            Self::FloatE4M3 => slang_rhi_sys::CooperativeVectorComponentType::FloatE4M3,
            Self::FloatE5M2 => slang_rhi_sys::CooperativeVectorComponentType::FloatE5M2,
        }
    }

    fn from_raw(
        raw: slang_rhi_sys::CooperativeVectorComponentType,
        operation: Operation,
    ) -> Result<Self> {
        match raw {
            slang_rhi_sys::CooperativeVectorComponentType::Float16 => Ok(Self::Float16),
            slang_rhi_sys::CooperativeVectorComponentType::Float32 => Ok(Self::Float32),
            slang_rhi_sys::CooperativeVectorComponentType::Float64 => Ok(Self::Float64),
            slang_rhi_sys::CooperativeVectorComponentType::Sint8 => Ok(Self::Sint8),
            slang_rhi_sys::CooperativeVectorComponentType::Sint16 => Ok(Self::Sint16),
            slang_rhi_sys::CooperativeVectorComponentType::Sint32 => Ok(Self::Sint32),
            slang_rhi_sys::CooperativeVectorComponentType::Sint64 => Ok(Self::Sint64),
            slang_rhi_sys::CooperativeVectorComponentType::Uint8 => Ok(Self::Uint8),
            slang_rhi_sys::CooperativeVectorComponentType::Uint16 => Ok(Self::Uint16),
            slang_rhi_sys::CooperativeVectorComponentType::Uint32 => Ok(Self::Uint32),
            slang_rhi_sys::CooperativeVectorComponentType::Uint64 => Ok(Self::Uint64),
            slang_rhi_sys::CooperativeVectorComponentType::Sint8Packed => Ok(Self::Sint8Packed),
            slang_rhi_sys::CooperativeVectorComponentType::Uint8Packed => Ok(Self::Uint8Packed),
            slang_rhi_sys::CooperativeVectorComponentType::FloatE4M3 => Ok(Self::FloatE4M3),
            slang_rhi_sys::CooperativeVectorComponentType::FloatE5M2 => Ok(Self::FloatE5M2),
            other => Err(Error::unrecognized(
                operation,
                format!(
                    "slang-rhi reported the component type {} of a cooperative vector",
                    other.0
                ),
            )),
        }
    }

    /// Returns the size in bytes of one component of a matrix of this type.
    fn size(self) -> u64 {
        match self {
            Self::Sint8
            | Self::Uint8
            | Self::Sint8Packed
            | Self::Uint8Packed
            | Self::FloatE4M3
            | Self::FloatE5M2 => 1,
            Self::Float16 | Self::Sint16 | Self::Uint16 => 2,
            Self::Float32 | Self::Sint32 | Self::Uint32 => 4,
            Self::Float64 | Self::Sint64 | Self::Uint64 => 8,
        }
    }

    /// Returns whether a conversion between this type and `other` is one
    /// between `Float32` or `Float16` and a floating-point type of lower
    /// precision, in either direction.
    fn converts_to(self, other: Self) -> bool {
        let lowers = |high, low| {
            matches!(
                (high, low),
                (
                    Self::Float32,
                    Self::Float16 | Self::FloatE4M3 | Self::FloatE5M2
                ) | (Self::Float16, Self::FloatE4M3 | Self::FloatE5M2)
            )
        };
        lowers(self, other) || lowers(other, self)
    }
}

/// How the components of a matrix that multiplies a cooperative vector lie
/// in memory.
///
/// Each variant has the name of the case of `CoopVecMatrixLayout` that a
/// Slang shader passes. The enumeration is non-exhaustive, so a later version
/// can add layouts, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Device::convert_cooperative_vector_matrix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CooperativeVectorMatrixLayout {
    /// The rows lie one after another.
    RowMajor,
    /// The columns lie one after another.
    ColumnMajor,
    /// The layout of the driver in which a shader multiplies fastest.
    InferencingOptimal,
    /// The layout of the driver in which a shader accumulates into the
    /// matrix, which training needs.
    TrainingOptimal,
}

impl CooperativeVectorMatrixLayout {
    fn to_raw(self) -> slang_rhi_sys::CooperativeVectorMatrixLayout {
        match self {
            Self::RowMajor => slang_rhi_sys::CooperativeVectorMatrixLayout::RowMajor,
            Self::ColumnMajor => slang_rhi_sys::CooperativeVectorMatrixLayout::ColumnMajor,
            Self::InferencingOptimal => {
                slang_rhi_sys::CooperativeVectorMatrixLayout::InferencingOptimal
            }
            Self::TrainingOptimal => slang_rhi_sys::CooperativeVectorMatrixLayout::TrainingOptimal,
        }
    }
}

/// One combination of component types with which a device multiplies a matrix
/// and a cooperative vector, which
/// [`Device::cooperative_vector_properties`] lists.
///
/// The structure is non-exhaustive, so a later version can add fields, and a
/// pattern on it needs `..`.
///
/// # Examples
///
/// See the example of [`Device::cooperative_vector_properties`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CooperativeVectorProperties {
    /// The type of the components of the input vector.
    pub input_type: CooperativeVectorComponentType,
    /// The type as which the multiplication reads the input vector.
    pub input_interpretation: CooperativeVectorComponentType,
    /// The type of the components of the matrix.
    pub matrix_interpretation: CooperativeVectorComponentType,
    /// The type of the components of the bias, the vector that the
    /// multiplication adds.
    pub bias_interpretation: CooperativeVectorComponentType,
    /// The type of the components of the result.
    pub result_type: CooperativeVectorComponentType,
    /// Whether the combination also multiplies with the transposed matrix.
    pub transpose: bool,
}

impl CooperativeVectorProperties {
    fn from_raw(
        raw: &slang_rhi_sys::CooperativeVectorProperties,
        operation: Operation,
    ) -> Result<Self> {
        let component = |raw| CooperativeVectorComponentType::from_raw(raw, operation);
        Ok(Self {
            input_type: component(raw.inputType)?,
            input_interpretation: component(raw.inputInterpretation)?,
            matrix_interpretation: component(raw.matrixInterpretation)?,
            bias_interpretation: component(raw.biasInterpretation)?,
            result_type: component(raw.resultType)?,
            transpose: raw.transpose,
        })
    }
}

/// The description of one matrix in a buffer or in a slice of bytes, which a
/// shader multiplies with a cooperative vector.
///
/// The matrix starts at the offset 0 by default, and the rows of a
/// [`CooperativeVectorMatrixLayout::RowMajor`] matrix, or the columns of a
/// [`CooperativeVectorMatrixLayout::ColumnMajor`] one, follow each other
/// without padding.
///
/// # Examples
///
/// This example describes a matrix of 16 rows and 12 columns that starts at
/// byte 64 and whose rows are 32 bytes apart:
///
/// ```
/// use slang_rhi::{
///     CooperativeVectorComponentType, CooperativeVectorMatrixDesc, CooperativeVectorMatrixLayout,
/// };
///
/// let matrix = CooperativeVectorMatrixDesc::new(
///     16,
///     12,
///     CooperativeVectorComponentType::Float16,
///     CooperativeVectorMatrixLayout::RowMajor,
/// )
/// .with_offset(64)
/// .with_stride(32);
/// # let _ = matrix;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CooperativeVectorMatrixDesc {
    rows: u32,
    columns: u32,
    component_type: CooperativeVectorComponentType,
    layout: CooperativeVectorMatrixLayout,
    offset: u64,
    stride: Option<u64>,
}

impl CooperativeVectorMatrixDesc {
    /// Creates the description of a matrix of `rows` rows and `columns`
    /// columns at the offset 0, without padding between its rows or columns.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrixDesc`].
    #[must_use]
    pub fn new(
        rows: u32,
        columns: u32,
        component_type: CooperativeVectorComponentType,
        layout: CooperativeVectorMatrixLayout,
    ) -> Self {
        Self {
            rows,
            columns,
            component_type,
            layout,
            offset: 0,
            stride: None,
        }
    }

    /// Returns a copy that starts `offset` bytes into its buffer or slice.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrixDesc`].
    #[must_use]
    pub fn with_offset(self, offset: u64) -> Self {
        Self { offset, ..self }
    }

    /// Returns a copy with the distance in bytes from the start of one row
    /// to the next in the layout [`CooperativeVectorMatrixLayout::RowMajor`],
    /// or of one column to the next in
    /// [`CooperativeVectorMatrixLayout::ColumnMajor`].
    ///
    /// The other layouts take no stride, and a call with such a matrix that
    /// has one fails.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrixDesc`].
    #[must_use]
    pub fn with_stride(self, stride: u64) -> Self {
        Self {
            stride: Some(stride),
            ..self
        }
    }

    /// Checks the counts, the layout, and the stride, and returns the native
    /// descriptor with the size 0, which only the device knows.
    ///
    /// The native stride is that of the rows or columns, also when the caller
    /// gave none, because the conversions of slang-rhi pass it to Vulkan
    /// unchanged, and 0 in the layouts of the driver.
    fn to_raw(self, operation: Operation) -> Result<slang_rhi_sys::CooperativeVectorMatrixDesc> {
        let invalid = |detail: String| Err(Error::invalid(operation, detail));
        let counts = 1..=MAX_COUNT;
        if !counts.contains(&self.rows) || !counts.contains(&self.columns) {
            return invalid(format!(
                "a matrix of {} rows and {} columns is outside the 1 to {MAX_COUNT} of each",
                self.rows, self.columns
            ));
        }
        let lines = match self.layout {
            CooperativeVectorMatrixLayout::RowMajor => Some((self.rows, self.columns)),
            CooperativeVectorMatrixLayout::ColumnMajor => Some((self.columns, self.rows)),
            CooperativeVectorMatrixLayout::InferencingOptimal
            | CooperativeVectorMatrixLayout::TrainingOptimal => None,
        };
        let stride = match (lines, self.stride) {
            (None, None) => 0,
            (None, Some(_)) => {
                return invalid(format!(
                    "a matrix in the layout {:?} takes no stride",
                    self.layout
                ));
            }
            (Some((count, components)), stride) => {
                self.line_stride(count, components, stride, operation)?
            }
        };
        let native = |value: u64| {
            usize::try_from(value).map_err(|_overflow| {
                Error::invalid(operation, format!("{value} bytes do not fit slang-rhi"))
            })
        };
        Ok(slang_rhi_sys::CooperativeVectorMatrixDesc {
            rowCount: self.rows,
            colCount: self.columns,
            componentType: self.component_type.to_raw(),
            layout: self.layout.to_raw(),
            size: 0,
            offset: native(self.offset)?,
            rowColumnStride: native(stride)?,
        })
    }

    /// Checks the stride of a matrix of `count` rows or columns of
    /// `components` components each, and returns it, or their length when the
    /// caller gave none.
    ///
    /// The size of the matrix must not overflow, because slang-rhi hands the
    /// stride to the driver, which returns the size, without a check.
    fn line_stride(
        self,
        count: u32,
        components: u32,
        stride: Option<u64>,
        operation: Operation,
    ) -> Result<u64> {
        if matches!(
            self.component_type,
            CooperativeVectorComponentType::FloatE4M3 | CooperativeVectorComponentType::FloatE5M2
        ) {
            return Err(Error::invalid(
                operation,
                format!(
                    "a matrix of {:?} cannot have the layout {:?}",
                    self.component_type, self.layout
                ),
            ));
        }
        let size = self.component_type.size();
        let length = u64::from(components) * size;
        let stride = stride.unwrap_or(length);
        if stride < length || !stride.is_multiple_of(size) {
            return Err(Error::invalid(
                operation,
                format!(
                    "the stride {stride} is below the {length} bytes of a row or column or not a multiple of the {size} bytes of a component"
                ),
            ));
        }
        if stride.checked_mul(u64::from(count)).is_none() {
            return Err(Error::invalid(
                operation,
                format!("a matrix with the stride {stride} is larger than the address space"),
            ));
        }
        Ok(stride)
    }
}

/// One matrix that [`Device::convert_cooperative_vector_matrix`] or
/// [`CommandEncoder::convert_cooperative_vector_matrices`] converts: where
/// and how the conversion writes it, and where and how it reads it.
///
/// A program builds one with a struct literal, so that the name of each field
/// tells the two descriptions apart.
///
/// # Examples
///
/// This example describes the conversion of a matrix from rows into the
/// layout in which a shader accumulates into it:
///
/// ```
/// use slang_rhi::{
///     CooperativeVectorComponentType, CooperativeVectorConversionDesc,
///     CooperativeVectorMatrixDesc, CooperativeVectorMatrixLayout,
/// };
///
/// let matrix = |layout| {
///     CooperativeVectorMatrixDesc::new(16, 12, CooperativeVectorComponentType::Float16, layout)
/// };
/// let conversion = CooperativeVectorConversionDesc {
///     destination: matrix(CooperativeVectorMatrixLayout::TrainingOptimal),
///     source: matrix(CooperativeVectorMatrixLayout::RowMajor),
/// };
/// # let _ = conversion;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds a conversion with a struct literal, whose field names keep the destination and the source apart"
)]
pub struct CooperativeVectorConversionDesc {
    /// The matrix that the conversion writes, in the destination buffer or
    /// slice.
    pub destination: CooperativeVectorMatrixDesc,
    /// The matrix that the conversion reads, in the source buffer or slice.
    pub source: CooperativeVectorMatrixDesc,
}

/// Checks that the device converts between the types and shapes of
/// `destination` and `source`, given the combinations `offered` that it
/// lists.
fn check_pair(
    destination: &CooperativeVectorMatrixDesc,
    source: &CooperativeVectorMatrixDesc,
    offered: &[CooperativeVectorProperties],
) -> Result<()> {
    let operation = Operation::ConvertCooperativeVectorMatrix;
    if (destination.rows, destination.columns) != (source.rows, source.columns) {
        return Err(Error::invalid(
            operation,
            format!(
                "the destination matrix has {} rows and {} columns and the source {} and {}",
                destination.rows, destination.columns, source.rows, source.columns
            ),
        ));
    }
    let (to, from) = (destination.component_type, source.component_type);
    if to != from && !to.converts_to(from) {
        return Err(Error::invalid(
            operation,
            format!("no conversion from {from:?} to {to:?} exists"),
        ));
    }
    check_component_type(to, offered, operation)?;
    check_component_type(from, offered, operation)
}

/// Checks that a matrix of `component_type` can take part in a conversion,
/// which Vulkan allows for `Float32` and for the matrix types of the
/// combinations `offered` only.
fn check_component_type(
    component_type: CooperativeVectorComponentType,
    offered: &[CooperativeVectorProperties],
    operation: Operation,
) -> Result<()> {
    let listed = component_type == CooperativeVectorComponentType::Float32
        || offered
            .iter()
            .any(|properties| properties.matrix_interpretation == component_type);
    if listed {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            format!("the device takes no matrix of {component_type:?}"),
        ))
    }
}

/// Checks that `matrix`, the matrix `what` of a conversion, lies inside the
/// `size` bytes of its buffer or slice.
fn check_fits(
    matrix: &slang_rhi_sys::CooperativeVectorMatrixDesc,
    size: u64,
    what: &str,
) -> Result<()> {
    let operation = Operation::ConvertCooperativeVectorMatrix;
    u64::try_from(matrix.offset)
        .ok()
        .and_then(|offset| check_range(offset, matrix.size, size, operation).ok())
        .map(|_offset| ())
        .ok_or_else(|| {
            Error::invalid(
                operation,
                format!(
                    "the {what} matrix of {} bytes at the offset {} does not fit the {size} bytes of the {what}",
                    matrix.size, matrix.offset
                ),
            )
        })
}

/// A buffer of a conversion on the device: the native buffer with what the
/// checks read of it.
#[derive(Clone, Copy)]
struct Side {
    buffer: NonNull<IBuffer>,
    region: Region,
}

impl Side {
    fn of(buffer: &Buffer) -> Self {
        Self {
            buffer: buffer.as_non_null(),
            region: Region::of(buffer),
        }
    }
}

/// Checks the two buffers of a conversion that an encoder of `device`
/// records.
fn check_buffers(device: NonNull<IDevice>, destination: &Side, source: &Side) -> Result<()> {
    let operation = Operation::ConvertCooperativeVectorMatrix;
    for (side, usage, what) in [
        (
            destination,
            BufferUsage::UNORDERED_ACCESS,
            "the destination buffer",
        ),
        (source, BufferUsage::SHADER_RESOURCE, "the source buffer"),
    ] {
        check_region(&side.region, device, usage, what, operation)?;
    }
    if destination.buffer == source.buffer {
        return Err(Error::invalid(
            operation,
            "one buffer is both the source and the destination",
        ));
    }
    Ok(())
}

/// Checks that each matrix of `matrices` starts at a multiple of 64 bytes and
/// lies inside its buffer of `size` bytes at the device address `address`,
/// which is the `what` of the conversion.
fn check_places<'m>(
    matrices: impl Iterator<Item = &'m slang_rhi_sys::CooperativeVectorMatrixDesc>,
    address: u64,
    size: u64,
    what: &str,
) -> Result<()> {
    let operation = Operation::ConvertCooperativeVectorMatrix;
    if !address.is_multiple_of(MATRIX_ALIGNMENT) {
        return Err(Error::invalid(
            operation,
            format!(
                "the address {address:#x} of the {what} buffer is not a multiple of {MATRIX_ALIGNMENT}"
            ),
        ));
    }
    for matrix in matrices {
        check_fits(matrix, size, what)?;
        if !u64::try_from(matrix.offset).is_ok_and(|offset| offset.is_multiple_of(MATRIX_ALIGNMENT))
        {
            return Err(Error::invalid(
                operation,
                format!(
                    "the offset {} of the {what} matrix is not a multiple of {MATRIX_ALIGNMENT}",
                    matrix.offset
                ),
            ));
        }
    }
    Ok(())
}

/// Checks that no two of `matrices`, each of which lies inside its buffer,
/// the `what` of the conversion, overlap.
///
/// Vulkan forbids an overlap of any memory that the conversions of one
/// command access, so also one of two matrices that they only read.
fn check_disjoint(
    matrices: &[slang_rhi_sys::CooperativeVectorMatrixDesc],
    what: &str,
) -> Result<()> {
    let mut ranges: Vec<_> = matrices
        .iter()
        .map(|matrix| (matrix.offset, matrix.size))
        .collect();
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if let [(offset, size), (next, _)] = pair
            && next - offset < *size
        {
            return Err(Error::invalid(
                Operation::ConvertCooperativeVectorMatrix,
                format!("the {what} matrices at the offsets {offset} and {next} overlap"),
            ));
        }
    }
    Ok(())
}

/// Records the conversion of each of `sources` in the buffer `source` into
/// the matrix at the same position of `destinations` in `destination`.
///
/// # Safety
///
/// `encoder` points to a live command encoder that is not finished and has no
/// open pass, of a Vulkan device that offers cooperative vectors.
/// `destination` and `source` point to two live buffers of that device, with
/// the uses `UNORDERED_ACCESS` and `SHADER_RESOURCE`. Each matrix has passed
/// the checks of this module, with the size that the device gives it.
/// `destinations` and `sources` have the same length, which is not 0.
/// Breaking any of these is undefined behaviour.
unsafe fn record(
    encoder: *mut ICommandEncoder,
    destination: NonNull<IBuffer>,
    destinations: &[slang_rhi_sys::CooperativeVectorMatrixDesc],
    source: NonNull<IBuffer>,
    sources: &[slang_rhi_sys::CooperativeVectorMatrixDesc],
) -> Result<()> {
    let operation = Operation::ConvertCooperativeVectorMatrix;
    let count = u32::try_from(destinations.len())
        .map_err(|_overflow| Error::invalid(operation, "the list of matrices is too long"))?;
    let (destination, source) = (destination.as_ptr(), source.as_ptr());
    let (destinations, sources) = (destinations.as_ptr(), sources.as_ptr());
    guard::call("ICommandEncoder::convertCooperativeVectorMatrix", || {
        // SAFETY: the caller guarantees the encoder, the buffers, and the
        // matrices. Both lists hold `count` descriptors, which slang-rhi
        // copies before it returns, and slang-rhi keeps its own references
        // to the buffers until the command buffer completes.
        unsafe {
            ICommandEncoder::convertCooperativeVectorMatrix(
                encoder,
                destination,
                destinations,
                source,
                sources,
                count,
            );
        }
    });
    Ok(())
}

/// Returns `address`, which slang-rhi returned for a buffer and which is 0
/// only when the buffer has none.
fn check_address(address: u64) -> Result<u64> {
    if address == 0 {
        return Err(Error::failed(
            Operation::ConvertCooperativeVectorMatrix,
            "slang-rhi returned no device address of a buffer",
        ));
    }
    Ok(address)
}

impl Device {
    /// Returns the combinations of component types with which the device
    /// multiplies a matrix and a cooperative vector.
    ///
    /// A cooperative vector is a vector of a shader that the device
    /// multiplies with a matrix from a buffer in one operation, such as
    /// `coopVecMatMul` of Slang. A shader on a Vulkan device uses only the
    /// combinations of this list. Neither this crate nor slang-rhi compares a
    /// shader with the list, so a program does, before it creates a pipeline.
    /// The list leaves out a combination with a component type that this
    /// crate does not know.
    ///
    /// The list does not say in which shader stages the device supports
    /// cooperative vectors, because slang-rhi does not report them. Their use
    /// in another stage is not valid use of Vulkan. The driver reports the
    /// stages in the field `cooperativeVectorSupportedStages` of the Vulkan
    /// structure `VkPhysicalDeviceCooperativeVectorPropertiesNV`, which the
    /// tool `vulkaninfo` prints.
    ///
    /// # Examples
    ///
    /// This example checks for a product with a matrix of 16-bit
    /// floating-point numbers. It needs a GPU driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{CooperativeVectorComponentType, Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// if device.info().cooperative_vectors() {
    ///     let half = CooperativeVectorComponentType::Float16;
    ///     let offered = device.cooperative_vector_properties()?.iter().any(|entry| {
    ///         entry.input_type == half
    ///             && entry.input_interpretation == half
    ///             && entry.matrix_interpretation == half
    ///             && entry.bias_interpretation == half
    ///             && entry.result_type == half
    ///     });
    ///     println!("16-bit cooperative vectors: {offered}");
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when
    /// [`DeviceInfo::cooperative_vectors`](crate::DeviceInfo::cooperative_vectors)
    /// is false, and otherwise the error that slang-rhi reports.
    pub fn cooperative_vector_properties(&self) -> Result<Vec<CooperativeVectorProperties>> {
        self.offered_combinations(Operation::GetCooperativeVectorProperties)
    }

    /// Returns the size in bytes of `matrix` on the device, without its
    /// offset.
    ///
    /// The size in the layouts
    /// [`CooperativeVectorMatrixLayout::InferencingOptimal`] and
    /// [`CooperativeVectorMatrixLayout::TrainingOptimal`] depends on the
    /// device and is often larger than the components.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::convert_cooperative_vector_matrix`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when
    /// [`DeviceInfo::cooperative_vectors`](crate::DeviceInfo::cooperative_vectors)
    /// is false. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// one of these does not hold:
    ///
    /// - The matrix has 1 to 128 rows and 1 to 128 columns.
    /// - A matrix in a layout of the driver has no stride, and the stride of
    ///   another one is at least the length of a row or column and a multiple
    ///   of the size of a component.
    /// - A matrix of [`CooperativeVectorComponentType::FloatE4M3`] or
    ///   [`CooperativeVectorComponentType::FloatE5M2`] is in a layout of the
    ///   driver.
    /// - The component type is [`CooperativeVectorComponentType::Float32`] or
    ///   the type of the matrix of a combination that
    ///   [`Device::cooperative_vector_properties`] lists.
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns
    /// the size 0, and otherwise the error that slang-rhi reports.
    pub fn cooperative_vector_matrix_size(
        &self,
        matrix: &CooperativeVectorMatrixDesc,
    ) -> Result<u64> {
        let operation = Operation::GetCooperativeVectorMatrixSize;
        let offered = self.offered_combinations(operation)?;
        let raw = matrix.to_raw(operation)?;
        check_component_type(matrix.component_type, &offered, operation)?;
        let size = self.sized(raw, operation)?.size;
        u64::try_from(size)
            .map_err(|_overflow| Error::failed(operation, "the size does not fit 64 bits"))
    }

    /// Converts the matrix that `source_matrix` describes in `source` into
    /// the layout and component type of `destination_matrix`, and writes it
    /// into `destination`, on the host.
    ///
    /// A conversion from [`CooperativeVectorComponentType::Float32`] to a type
    /// of lower precision rounds each component. The bytes of `destination`
    /// before and after the matrix stay as they are, and the driver may
    /// overwrite the padding that a stride leaves between its rows or columns.
    ///
    /// # Examples
    ///
    /// This example converts a matrix of 2 rows and 3 columns into the layout
    /// in which a shader multiplies fastest. It needs a GPU driver at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{
    ///     CooperativeVectorComponentType, CooperativeVectorConversionDesc,
    ///     CooperativeVectorMatrixDesc, CooperativeVectorMatrixLayout, Device, DeviceDesc,
    /// };
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let weights: Vec<u8> = [1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]
    ///     .iter()
    ///     .flat_map(|value| value.to_le_bytes())
    ///     .collect();
    /// let source = CooperativeVectorMatrixDesc::new(
    ///     2,
    ///     3,
    ///     CooperativeVectorComponentType::Float32,
    ///     CooperativeVectorMatrixLayout::RowMajor,
    /// );
    /// let destination = CooperativeVectorMatrixDesc::new(
    ///     2,
    ///     3,
    ///     CooperativeVectorComponentType::Float16,
    ///     CooperativeVectorMatrixLayout::InferencingOptimal,
    /// );
    /// let size = device.cooperative_vector_matrix_size(&destination)?;
    /// let mut converted = vec![0; usize::try_from(size)?];
    /// let conversion = CooperativeVectorConversionDesc {
    ///     destination,
    ///     source,
    /// };
    /// device.convert_cooperative_vector_matrix(&mut converted, &weights, &conversion)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when
    /// [`DeviceInfo::cooperative_vectors`](crate::DeviceInfo::cooperative_vectors)
    /// is false. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before the conversion, when [`Device::cooperative_vector_matrix_size`]
    /// refuses one of the matrices, or when one of these does not hold:
    ///
    /// - Both matrices have the same rows and columns.
    /// - Their component types are equal, or one is
    ///   [`CooperativeVectorComponentType::Float32`] or
    ///   [`CooperativeVectorComponentType::Float16`] and the other a
    ///   floating-point type of lower precision.
    /// - Each matrix fits into its slice from its offset.
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns
    /// the size 0 for a matrix, and otherwise the error that slang-rhi
    /// reports. With
    /// [`DeviceDesc::with_validation`](crate::DeviceDesc::with_validation) on,
    /// slang-rhi also refuses a matrix in a layout of the driver whose offset
    /// is not a multiple of 64.
    pub fn convert_cooperative_vector_matrix(
        &self,
        destination: &mut [u8],
        source: &[u8],
        matrix: &CooperativeVectorConversionDesc,
    ) -> Result<()> {
        let operation = Operation::ConvertCooperativeVectorMatrix;
        let offered = self.offered_combinations(operation)?;
        let (mut to, from) = self.sized_pair(&matrix.destination, &matrix.source, &offered)?;
        for (sized, len, what) in [
            (&to, destination.len(), "destination"),
            (&from, source.len(), "source"),
        ] {
            let len = u64::try_from(len)
                .map_err(|_overflow| Error::invalid(operation, "a slice is too long"))?;
            check_fits(sized, len, what)?;
        }
        let device = self.as_ptr();
        let (to_bytes, to_len) = (destination.as_mut_ptr().cast::<c_void>(), destination.len());
        let (from_bytes, from_len) = (source.as_ptr().cast::<c_void>(), source.len());
        let to_matrix = (&raw mut to).cast_const();
        let result = guard::call("IDevice::convertCooperativeVectorMatrix", || {
            // SAFETY: the device is live while `self` lives and offers
            // cooperative vectors. The two pointers cover the live slices of
            // the given lengths, which cannot overlap, because one is
            // borrowed mutably, and each matrix lies inside its slice, with
            // the size that the device gives it, by the checks above. The two
            // descriptors are live during the call. slang-rhi lets the driver
            // write the size of the destination, whose pointer therefore
            // comes from a mutable local value.
            unsafe {
                IDevice::convertCooperativeVectorMatrix(
                    device,
                    to_bytes,
                    to_len,
                    to_matrix,
                    from_bytes,
                    from_len,
                    &raw const from,
                    1,
                )
            }
        });
        error::check(operation, result, None)
    }

    /// Checks that the device offers cooperative vectors, and returns the
    /// combinations that it lists.
    fn offered_combinations(
        &self,
        operation: Operation,
    ) -> Result<Vec<CooperativeVectorProperties>> {
        check_feature(
            self.info().cooperative_vectors(),
            "CooperativeVector",
            operation,
        )?;
        let device = self.as_ptr();
        let mut count = 0_u32;
        let result = guard::call("IDevice::getCooperativeVectorProperties", || {
            // SAFETY: the device is live while `self` lives, a null list asks
            // for the count only, and `count` is a live out-pointer.
            unsafe {
                IDevice::getCooperativeVectorProperties(device, ptr::null_mut(), &raw mut count)
            }
        });
        error::check(operation, result, None)?;
        let len = usize::try_from(count).map_err(|_overflow| {
            Error::failed(operation, "the count of combinations does not fit")
        })?;
        let empty = slang_rhi_sys::CooperativeVectorProperties {
            inputType: slang_rhi_sys::CooperativeVectorComponentType::Float16,
            inputInterpretation: slang_rhi_sys::CooperativeVectorComponentType::Float16,
            matrixInterpretation: slang_rhi_sys::CooperativeVectorComponentType::Float16,
            biasInterpretation: slang_rhi_sys::CooperativeVectorComponentType::Float16,
            resultType: slang_rhi_sys::CooperativeVectorComponentType::Float16,
            transpose: false,
        };
        let mut list = vec![empty; len];
        let entries = list.as_mut_ptr();
        let result = guard::call("IDevice::getCooperativeVectorProperties", || {
            // SAFETY: the device is live while `self` lives, `entries` points
            // to `count` writable entries, and `count` is a live pointer,
            // through which slang-rhi reads that count and writes the count
            // of the entries that it filled. It succeeds only when the two
            // are equal, so the check below leaves no entry unfilled.
            unsafe { IDevice::getCooperativeVectorProperties(device, entries, &raw mut count) }
        });
        error::check(operation, result, None)?;
        known_combinations(&list, operation)
    }

    /// Returns `matrix` with the size that the device gives it.
    fn sized(
        &self,
        matrix: slang_rhi_sys::CooperativeVectorMatrixDesc,
        operation: Operation,
    ) -> Result<slang_rhi_sys::CooperativeVectorMatrixDesc> {
        let device = self.as_ptr();
        let mut size = 0_usize;
        let result = guard::call("IDevice::getCooperativeVectorMatrixSize", || {
            // SAFETY: the device is live while `self` lives and offers
            // cooperative vectors, the values passed the checks of `to_raw`
            // and of the component type, and `size` is a live out-pointer.
            unsafe {
                IDevice::getCooperativeVectorMatrixSize(
                    device,
                    matrix.rowCount,
                    matrix.colCount,
                    matrix.componentType,
                    matrix.layout,
                    matrix.rowColumnStride,
                    &raw mut size,
                )
            }
        });
        error::check(operation, result, None)?;
        with_size(matrix, size, operation)
    }

    /// Checks one conversion, apart from the places of its matrices, and
    /// returns the native descriptors of its destination and its source with
    /// their sizes.
    fn sized_pair(
        &self,
        destination: &CooperativeVectorMatrixDesc,
        source: &CooperativeVectorMatrixDesc,
        offered: &[CooperativeVectorProperties],
    ) -> Result<(
        slang_rhi_sys::CooperativeVectorMatrixDesc,
        slang_rhi_sys::CooperativeVectorMatrixDesc,
    )> {
        let operation = Operation::ConvertCooperativeVectorMatrix;
        let (to, from) = (destination.to_raw(operation)?, source.to_raw(operation)?);
        check_pair(destination, source, offered)?;
        Ok((self.sized(to, operation)?, self.sized(from, operation)?))
    }
}

/// Returns the combinations of `list` whose component types this crate knows.
fn known_combinations(
    list: &[slang_rhi_sys::CooperativeVectorProperties],
    operation: Operation,
) -> Result<Vec<CooperativeVectorProperties>> {
    list.iter()
        .map(|raw| error::known(CooperativeVectorProperties::from_raw(raw, operation)))
        .filter_map(Result::transpose)
        .collect()
}

/// Returns `matrix` with the size `size` that slang-rhi returned, which is
/// never 0 for a matrix.
fn with_size(
    matrix: slang_rhi_sys::CooperativeVectorMatrixDesc,
    size: usize,
    operation: Operation,
) -> Result<slang_rhi_sys::CooperativeVectorMatrixDesc> {
    if size == 0 {
        return Err(Error::failed(
            operation,
            "slang-rhi returned the size 0 for a matrix",
        ));
    }
    Ok(slang_rhi_sys::CooperativeVectorMatrixDesc { size, ..matrix })
}

impl CommandEncoder {
    /// Records the conversion of matrices in `source` into matrices in
    /// `destination`, on the device.
    ///
    /// Each conversion of `matrices` reads the matrix that its `source`
    /// describes in the buffer `source`, and writes the one that its
    /// `destination` describes in the buffer `destination`. It gives the same
    /// bytes as [`Device::convert_cooperative_vector_matrix`]. The bytes of
    /// `destination` before, between, and after the matrices stay as they are,
    /// and the driver may overwrite the padding inside a matrix.
    ///
    /// One call reads each matrix in `source` once, because Vulkan forbids any
    /// overlap of the memory of one call. To convert one matrix into two
    /// layouts, record two calls.
    ///
    /// `destination` needs the use [`BufferUsage::UNORDERED_ACCESS`], and
    /// `source` the use [`BufferUsage::SHADER_RESOURCE`].
    ///
    /// # Examples
    ///
    /// This example converts a matrix of 2 rows and 3 columns into the layout
    /// in which a shader accumulates into it. It needs a GPU driver at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{
    ///     BufferDesc, BufferUsage, CooperativeVectorComponentType,
    ///     CooperativeVectorConversionDesc, CooperativeVectorMatrixDesc,
    ///     CooperativeVectorMatrixLayout, Device, DeviceDesc,
    /// };
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let weights: Vec<u8> = [1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]
    ///     .iter()
    ///     .flat_map(|value| value.to_le_bytes())
    ///     .collect();
    /// let source = CooperativeVectorMatrixDesc::new(
    ///     2,
    ///     3,
    ///     CooperativeVectorComponentType::Float32,
    ///     CooperativeVectorMatrixLayout::RowMajor,
    /// );
    /// let destination = CooperativeVectorMatrixDesc::new(
    ///     2,
    ///     3,
    ///     CooperativeVectorComponentType::Float16,
    ///     CooperativeVectorMatrixLayout::TrainingOptimal,
    /// );
    ///
    /// let size = device.cooperative_vector_matrix_size(&destination)?;
    /// let input = device.create_buffer(
    ///     &BufferDesc::new(24, BufferUsage::SHADER_RESOURCE),
    ///     Some(&weights),
    /// )?;
    /// let output =
    ///     device.create_buffer(&BufferDesc::new(size, BufferUsage::UNORDERED_ACCESS), None)?;
    ///
    /// let queue = device.queue()?;
    /// let mut encoder = queue.create_command_encoder()?;
    /// encoder.convert_cooperative_vector_matrices(
    ///     &output,
    ///     &input,
    ///     &[CooperativeVectorConversionDesc {
    ///         destination,
    ///         source,
    ///     }],
    /// )?;
    /// queue.submit([encoder.finish()?])?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when
    /// [`DeviceInfo::cooperative_vectors`](crate::DeviceInfo::cooperative_vectors)
    /// is false. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before it records anything, when a conversion breaks a rule of
    /// [`Device::convert_cooperative_vector_matrix`], with the buffers in
    /// place of the slices, or when one of these does not hold:
    ///
    /// - `matrices` is not empty.
    /// - The two buffers belong to the device of the encoder, are not the
    ///   same buffer, and have the uses that this method needs.
    /// - Each matrix has an offset and a device address that are multiples of
    ///   64.
    /// - No two matrices in `destination` overlap, and no two matrices in
    ///   `source` do.
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns
    /// the size 0 for a matrix or no device address for a buffer, and
    /// otherwise the error that slang-rhi reports for a size.
    ///
    /// # Platform support
    ///
    /// On Vulkan, slang-rhi records barriers for a conversion that do not name
    /// the stage in which Vulkan runs it. Vulkan therefore does not guarantee
    /// the order of a conversion and the commands around it that write the
    /// source or read the destination, although the NVIDIA driver was observed
    /// to keep it.
    pub fn convert_cooperative_vector_matrices(
        &mut self,
        destination: &Buffer,
        source: &Buffer,
        matrices: &[CooperativeVectorConversionDesc],
    ) -> Result<()> {
        let operation = Operation::ConvertCooperativeVectorMatrix;
        let device = self.device();
        let offered = device.offered_combinations(operation)?;
        if matrices.is_empty() {
            return Err(Error::invalid(operation, "the list of matrices is empty"));
        }
        let (to, from) = (Side::of(destination), Side::of(source));
        check_buffers(device.as_non_null(), &to, &from)?;
        let (destinations, sources): (Vec<_>, Vec<_>) = matrices
            .iter()
            .map(|matrix| device.sized_pair(&matrix.destination, &matrix.source, &offered))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        check_places(
            destinations.iter(),
            check_address(destination.device_address(operation)?)?,
            to.region.size,
            "destination",
        )?;
        check_places(
            sources.iter(),
            check_address(source.device_address(operation)?)?,
            from.region.size,
            "source",
        )?;
        check_disjoint(&destinations, "destination")?;
        check_disjoint(&sources, "source")?;
        // SAFETY: the encoder is live while `self` lives, and no pass of it is
        // open, because every pass ends before its method returns or unwinds.
        // Its device offers cooperative vectors, which only a Vulkan device
        // does. The two buffers are live during the call, and they, their
        // uses, and the matrices passed the checks above.
        unsafe {
            record(
                self.as_ptr(),
                to.buffer,
                &destinations,
                from.buffer,
                &sources,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use slang_rhi_sys::{CooperativeVectorMatrixLayout as RawLayout, IDevice};

    use super::{
        CooperativeVectorComponentType as Component, CooperativeVectorMatrixDesc as Matrix,
        CooperativeVectorMatrixLayout as Layout, CooperativeVectorProperties, Side, check_address,
        check_buffers, check_disjoint, check_fits, check_pair, check_places, known_combinations,
        record, with_size,
    };
    use crate::buffer::{BufferUsage, MemoryType, Region};
    use crate::error::{Error, ErrorKind, Operation};
    use crate::fake::{Event, FakeBuffer, FakeEncoder, Log, NativeMatrix};

    const OPERATION: Operation = Operation::ConvertCooperativeVectorMatrix;

    fn device() -> NonNull<IDevice> {
        NonNull::new(std::ptr::without_provenance_mut(8)).expect("non-zero")
    }

    /// Checks that `error` is a refusal of an argument of [`OPERATION`] with
    /// the reason `reason`.
    fn assert_refused(error: &Error, reason: &str) {
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{reason}");
        assert_eq!(error.operation(), OPERATION, "{reason}");
        assert_eq!(
            error.to_string(),
            format!("cannot convert a cooperative vector matrix: {reason}")
        );
    }

    fn half(rows: u32, columns: u32, layout: Layout) -> Matrix {
        Matrix::new(rows, columns, Component::Float16, layout)
    }

    /// Returns a combination whose matrix has the type `matrix` and whose
    /// other types are `Float16`.
    fn combination(matrix: Component) -> CooperativeVectorProperties {
        CooperativeVectorProperties {
            input_type: Component::Float16,
            input_interpretation: Component::Float16,
            matrix_interpretation: matrix,
            bias_interpretation: Component::Float16,
            result_type: Component::Float16,
            transpose: false,
        }
    }

    /// Returns the native descriptor of a `Float16` matrix in a layout of the
    /// driver at `offset` with `size` bytes.
    fn placed(offset: u64, size: usize) -> slang_rhi_sys::CooperativeVectorMatrixDesc {
        let raw = half(4, 4, Layout::InferencingOptimal)
            .with_offset(offset)
            .to_raw(OPERATION)
            .expect("the matrix is valid");
        with_size(raw, size, OPERATION).expect("the size is not 0")
    }

    #[test]
    fn every_component_type_survives_the_way_to_slang_rhi_and_back() {
        for raw in 0..15 {
            let raw = slang_rhi_sys::CooperativeVectorComponentType(raw);
            let component = Component::from_raw(raw, OPERATION).expect("the type is known");
            assert_eq!(component.to_raw(), raw, "{component:?}");
        }
        let error = Component::from_raw(
            slang_rhi_sys::CooperativeVectorComponentType(15),
            Operation::GetCooperativeVectorProperties,
        )
        .expect_err("the type is not known");
        assert_eq!(error.kind(), ErrorKind::Unrecognized);
        assert_eq!(error.operation(), Operation::GetCooperativeVectorProperties);
    }

    #[test]
    fn a_combination_keeps_the_place_of_each_type() {
        let raw = slang_rhi_sys::CooperativeVectorProperties {
            inputType: slang_rhi_sys::CooperativeVectorComponentType::Float16,
            inputInterpretation: slang_rhi_sys::CooperativeVectorComponentType::Uint8Packed,
            matrixInterpretation: slang_rhi_sys::CooperativeVectorComponentType::FloatE4M3,
            biasInterpretation: slang_rhi_sys::CooperativeVectorComponentType::Sint32,
            resultType: slang_rhi_sys::CooperativeVectorComponentType::Float32,
            transpose: true,
        };
        assert_eq!(
            CooperativeVectorProperties::from_raw(&raw, OPERATION).expect("each type is known"),
            CooperativeVectorProperties {
                input_type: Component::Float16,
                input_interpretation: Component::Uint8Packed,
                matrix_interpretation: Component::FloatE4M3,
                bias_interpretation: Component::Sint32,
                result_type: Component::Float32,
                transpose: true,
            }
        );
    }

    #[test]
    fn a_combination_with_an_unknown_type_is_left_out() {
        let float = slang_rhi_sys::CooperativeVectorComponentType::Float16;
        let raw = |result_type| slang_rhi_sys::CooperativeVectorProperties {
            inputType: float,
            inputInterpretation: float,
            matrixInterpretation: float,
            biasInterpretation: float,
            resultType: result_type,
            transpose: false,
        };
        let known = known_combinations(
            &[
                raw(slang_rhi_sys::CooperativeVectorComponentType::Sint32),
                raw(slang_rhi_sys::CooperativeVectorComponentType(15)),
                raw(float),
            ],
            OPERATION,
        )
        .expect("an unknown type is no error");
        assert_eq!(
            known
                .iter()
                .map(|properties| properties.result_type)
                .collect::<Vec<_>>(),
            [Component::Sint32, Component::Float16]
        );
    }

    #[test]
    fn a_matrix_gets_the_stride_of_its_rows_or_columns_and_none_in_a_layout_of_the_driver() {
        for (matrix, layout, stride) in [
            (half(16, 12, Layout::RowMajor), RawLayout::RowMajor, 24),
            (
                half(16, 12, Layout::ColumnMajor),
                RawLayout::ColumnMajor,
                32,
            ),
            (
                half(16, 12, Layout::RowMajor).with_stride(26),
                RawLayout::RowMajor,
                26,
            ),
            (
                half(16, 12, Layout::ColumnMajor).with_stride(64),
                RawLayout::ColumnMajor,
                64,
            ),
            (
                half(1, 128, Layout::InferencingOptimal),
                RawLayout::InferencingOptimal,
                0,
            ),
            (
                half(128, 1, Layout::TrainingOptimal),
                RawLayout::TrainingOptimal,
                0,
            ),
            (
                Matrix::new(3, 5, Component::Sint8, Layout::RowMajor),
                RawLayout::RowMajor,
                5,
            ),
            (
                Matrix::new(3, 5, Component::Uint8Packed, Layout::ColumnMajor),
                RawLayout::ColumnMajor,
                3,
            ),
            (
                Matrix::new(2, 3, Component::Float32, Layout::RowMajor),
                RawLayout::RowMajor,
                12,
            ),
            (
                Matrix::new(3, 5, Component::Float64, Layout::ColumnMajor),
                RawLayout::ColumnMajor,
                24,
            ),
            (
                Matrix::new(2, 3, Component::FloatE4M3, Layout::InferencingOptimal),
                RawLayout::InferencingOptimal,
                0,
            ),
        ] {
            let raw = matrix
                .with_offset(192)
                .to_raw(OPERATION)
                .expect("the matrix is valid");
            assert_eq!(raw.rowColumnStride, stride, "{matrix:?}");
            assert_eq!([raw.rowCount, raw.colCount], [matrix.rows, matrix.columns]);
            assert_eq!(raw.componentType, matrix.component_type.to_raw());
            assert_eq!(raw.layout, layout, "{matrix:?}");
            assert_eq!(raw.offset, 192);
        }
    }

    #[test]
    fn a_matrix_with_a_wrong_shape_or_stride_is_refused_with_the_reason() {
        let cases = [
            (
                half(0, 4, Layout::RowMajor),
                "a matrix of 0 rows and 4 columns is outside the 1 to 128 of each",
            ),
            (
                half(4, 129, Layout::TrainingOptimal),
                "a matrix of 4 rows and 129 columns is outside the 1 to 128 of each",
            ),
            (
                half(4, 4, Layout::InferencingOptimal).with_stride(8),
                "a matrix in the layout InferencingOptimal takes no stride",
            ),
            (
                half(4, 4, Layout::TrainingOptimal).with_stride(0),
                "a matrix in the layout TrainingOptimal takes no stride",
            ),
            (
                half(2, 4, Layout::RowMajor).with_stride(6),
                "the stride 6 is below the 8 bytes of a row or column or not a multiple of the 2 bytes of a component",
            ),
            (
                half(4, 2, Layout::ColumnMajor).with_stride(9),
                "the stride 9 is below the 8 bytes of a row or column or not a multiple of the 2 bytes of a component",
            ),
            (
                half(2, 4, Layout::RowMajor).with_stride(0),
                "the stride 0 is below the 8 bytes of a row or column or not a multiple of the 2 bytes of a component",
            ),
            (
                half(2, 4, Layout::RowMajor).with_stride(1 << 63),
                "a matrix with the stride 9223372036854775808 is larger than the address space",
            ),
            (
                Matrix::new(4, 4, Component::FloatE4M3, Layout::RowMajor),
                "a matrix of FloatE4M3 cannot have the layout RowMajor",
            ),
            (
                Matrix::new(4, 4, Component::FloatE5M2, Layout::ColumnMajor),
                "a matrix of FloatE5M2 cannot have the layout ColumnMajor",
            ),
        ];
        for (matrix, reason) in cases {
            let error = matrix.to_raw(OPERATION).expect_err(reason);
            assert_refused(&error, reason);
        }
    }

    #[test]
    fn a_size_of_0_is_a_failure() {
        let raw = half(4, 4, Layout::RowMajor)
            .to_raw(OPERATION)
            .expect("the matrix is valid");
        let error = with_size(raw, 0, OPERATION).expect_err("no matrix has the size 0");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), OPERATION);
    }

    #[test]
    fn a_device_address_of_0_is_a_failure() {
        assert_eq!(check_address(64).expect("the buffer has an address"), 64);
        let error = check_address(0).expect_err("no buffer has the address 0");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), OPERATION);
    }

    #[test]
    fn a_pair_converts_between_equal_types_and_from_or_to_one_of_lower_precision() {
        let offered = [
            Component::Float16,
            Component::FloatE4M3,
            Component::FloatE5M2,
            Component::Sint8,
        ]
        .map(combination);
        let matrix = |component| Matrix::new(4, 4, component, Layout::TrainingOptimal);
        for (one, other) in [
            (Component::Float32, Component::Float32),
            (Component::Sint8, Component::Sint8),
            (Component::Float32, Component::Float16),
            (Component::Float32, Component::FloatE4M3),
            (Component::Float32, Component::FloatE5M2),
            (Component::Float16, Component::FloatE4M3),
            (Component::Float16, Component::FloatE5M2),
        ] {
            for (to, from) in [(one, other), (other, one)] {
                check_pair(&matrix(to), &matrix(from), &offered)
                    .unwrap_or_else(|error| panic!("{from:?} to {to:?}: {error}"));
            }
        }
    }

    #[test]
    fn a_pair_of_other_shapes_or_types_is_refused_with_the_reason() {
        let offered = [Component::Float16, Component::FloatE4M3, Component::Sint8].map(combination);
        let matrix = |component| Matrix::new(4, 8, component, Layout::TrainingOptimal);
        let cases = [
            (
                Matrix::new(8, 4, Component::Float16, Layout::RowMajor),
                matrix(Component::Float16),
                "the destination matrix has 8 rows and 4 columns and the source 4 and 8",
            ),
            (
                matrix(Component::Float16),
                matrix(Component::Sint8),
                "no conversion from Sint8 to Float16 exists",
            ),
            (
                matrix(Component::Float64),
                matrix(Component::Float32),
                "no conversion from Float32 to Float64 exists",
            ),
            (
                matrix(Component::FloatE4M3),
                matrix(Component::FloatE5M2),
                "no conversion from FloatE5M2 to FloatE4M3 exists",
            ),
            (
                matrix(Component::FloatE5M2),
                matrix(Component::Float16),
                "the device takes no matrix of FloatE5M2",
            ),
            (
                matrix(Component::Float32),
                matrix(Component::FloatE5M2),
                "the device takes no matrix of FloatE5M2",
            ),
            (
                matrix(Component::Uint32),
                matrix(Component::Uint32),
                "the device takes no matrix of Uint32",
            ),
        ];
        for (to, from, reason) in cases {
            let error = check_pair(&to, &from, &offered).expect_err(reason);
            assert_refused(&error, reason);
        }
    }

    #[test]
    fn a_matrix_fits_up_to_the_last_byte_and_not_past_it() {
        check_fits(&placed(64, 128), 192, "source").expect("it fits");
        for (offset, size, reason) in [
            (
                64,
                191,
                "the source matrix of 128 bytes at the offset 64 does not fit the 191 bytes of the source",
            ),
            (
                u64::MAX - 63,
                192,
                "the source matrix of 128 bytes at the offset 18446744073709551552 does not fit the 192 bytes of the source",
            ),
        ] {
            let error =
                check_fits(&placed(offset, 128), size, "source").expect_err("it does not fit");
            assert_refused(&error, reason);
        }
    }

    #[test]
    fn a_matrix_of_a_buffer_starts_at_a_multiple_of_64_bytes() {
        let matrices = [placed(0, 128), placed(128, 128)];
        check_places(matrices.iter(), 0x1_0040, 256, "source").expect("each place is valid");
        for (matrix, address, reason) in [
            (
                placed(0, 128),
                0x1_0010,
                "the address 0x10010 of the source buffer is not a multiple of 64",
            ),
            (
                placed(32, 128),
                0x1_0020,
                "the address 0x10020 of the source buffer is not a multiple of 64",
            ),
            (
                placed(32, 128),
                0x1_0000,
                "the offset 32 of the source matrix is not a multiple of 64",
            ),
            (
                placed(192, 128),
                0x1_0000,
                "the source matrix of 128 bytes at the offset 192 does not fit the 256 bytes of the source",
            ),
        ] {
            let matrices = [placed(0, 64), matrix];
            let error =
                check_places(matrices.iter(), address, 256, "source").expect_err("it is refused");
            assert_refused(&error, reason);
        }
    }

    #[test]
    fn matrices_of_one_side_may_touch_and_not_overlap_in_any_order() {
        check_disjoint(
            &[placed(256, 64), placed(0, 128), placed(128, 128)],
            "destination",
        )
        .expect("the matrices only touch");
        for matrices in [
            [placed(128, 64), placed(0, 192), placed(256, 64)],
            [placed(256, 64), placed(128, 64), placed(0, 129)],
        ] {
            let error = check_disjoint(&matrices, "destination").expect_err("two matrices overlap");
            assert_refused(
                &error,
                "the destination matrices at the offsets 0 and 128 overlap",
            );
        }
        let error =
            check_disjoint(&[placed(64, 64), placed(64, 64)], "source").expect_err("they are one");
        assert_refused(
            &error,
            "the source matrices at the offsets 64 and 64 overlap",
        );
    }

    #[test]
    fn the_buffers_of_a_conversion_are_two_of_the_device_with_their_uses() {
        let side = |address, device, usage| Side {
            buffer: NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero"),
            region: Region {
                device,
                size: 256,
                usage,
                memory: MemoryType::DeviceLocal,
            },
        };
        let other = NonNull::new(std::ptr::without_provenance_mut(16)).expect("non-zero");
        let both = BufferUsage::UNORDERED_ACCESS | BufferUsage::SHADER_RESOURCE;
        let valid = (
            side(64, device(), BufferUsage::UNORDERED_ACCESS),
            side(128, device(), BufferUsage::SHADER_RESOURCE),
        );
        check_buffers(device(), &valid.0, &valid.1).expect("both buffers are valid");
        let cases = [
            (
                side(64, other, both),
                valid.1,
                "the destination buffer belongs to another device",
            ),
            (
                valid.0,
                side(128, other, both),
                "the source buffer belongs to another device",
            ),
            (
                side(
                    64,
                    device(),
                    BufferUsage::all() - BufferUsage::UNORDERED_ACCESS,
                ),
                valid.1,
                "the destination buffer does not have the use UNORDERED_ACCESS",
            ),
            (
                valid.0,
                side(
                    128,
                    device(),
                    BufferUsage::all() - BufferUsage::SHADER_RESOURCE,
                ),
                "the source buffer does not have the use SHADER_RESOURCE",
            ),
            (
                side(64, device(), both),
                side(64, device(), both),
                "one buffer is both the source and the destination",
            ),
        ];
        for (to, from, reason) in cases {
            let error = check_buffers(device(), &to, &from).expect_err(reason);
            assert_refused(&error, reason);
        }
    }

    #[test]
    fn a_conversion_passes_both_buffers_and_every_pair_to_the_encoder() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let destination = FakeBuffer::create(&log, "destination");
        let source = FakeBuffer::create(&log, "source");
        let destinations = [placed(0, 128), placed(128, 64)];
        let sources = [placed(64, 32), placed(0, 32)];
        // SAFETY: the fake encoder and buffers are live, no pass is open, and
        // both lists have two matrices.
        unsafe {
            record(
                encoder.as_ptr(),
                destination,
                &destinations,
                source,
                &sources,
            )
        }
        .expect("the conversion is recorded");
        let native = |matrix| NativeMatrix::of(matrix);
        assert_eq!(
            log.events(),
            [Event::convert_matrices(
                "encoder",
                "destination",
                "source",
                destinations
                    .iter()
                    .map(native)
                    .zip(sources.iter().map(native))
                    .collect(),
            )]
        );
        // SAFETY: the test owns the reference of each `create` and releases it
        // once.
        unsafe { FakeBuffer::release_raw(source) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(destination) };
        // SAFETY: as above.
        unsafe { FakeEncoder::release_raw(encoder) };
    }
}
