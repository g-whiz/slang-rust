use slang_compiler::reflection::{
    LayoutSize, ResourceAccess, ResourceBaseShape, ScalarType, Type, TypeKind, TypeLayout,
};
use slang_compiler::{MatrixLayoutMode, ParameterCategory};

use super::{is_tuple, join, name_of};
use crate::error::{Error, Result};

/// The processor that runs the code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Processor {
    Cuda,
    Cpu,
}

impl Processor {
    /// Returns the name of the type of its device.
    fn device_type(self) -> &'static str {
        match self {
            Self::Cuda => "Cuda",
            Self::Cpu => "Cpu",
        }
    }

    /// Returns the bytes of a vector of `count` of the numbers `number` in the code.
    fn vector(self, number: ScalarType, count: u64) -> Option<Extent> {
        match self {
            Self::Cuda => cuda_vector(number, count),
            Self::Cpu => cpu_vector(number, count),
        }
    }

    /// Returns the bytes of a handle to a resource of the type `ty` in the code, and
    /// what to declare instead of one behind a pointer.
    ///
    /// Slang shows the wrong bytes also in the elements of a buffer for a handle to an
    /// append or a consume buffer, and on the CPU for one to a `Buffer`.
    fn handle(self, ty: Type<'_>) -> (Extent, &'static str) {
        let (size, advice) = match (self, ty.resource_shape().base(), ty.resource_access()) {
            (
                _,
                Ok(ResourceBaseShape::StructuredBuffer),
                Ok(ResourceAccess::Append | ResourceAccess::Consume),
            ) => (32, OTHER_HANDLE),
            (Self::Cpu, Ok(ResourceBaseShape::TextureBuffer), _) => (16, OTHER_HANDLE),
            (
                _,
                Ok(ResourceBaseShape::StructuredBuffer | ResourceBaseShape::ByteAddressBuffer),
                _,
            ) => (16, NO_HANDLE),
            _ => (8, NO_HANDLE),
        };
        (Extent { size, alignment: 8 }, advice)
    }
}

/// Where a value is in a program. Only code for CUDA differs from what Slang shows
/// outside the memory of a pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Holder {
    /// Among the parameters of a compute entry point.
    Kernel,
    /// In uniform data that a program sets, with one value after the other.
    Object,
    /// In memory with several values of the type.
    Memory,
    /// Behind a pointer, where a program can have several values of the type, in the
    /// code for a processor.
    Pointee(Processor),
}

impl Holder {
    /// Returns the processor whose code has other places in the holder.
    pub(super) fn processor(self) -> Processor {
        match self {
            Self::Pointee(processor) => processor,
            Self::Kernel | Self::Object | Self::Memory => Processor::Cuda,
        }
    }
}

/// A value that the code reads from another place than Slang reports.
///
/// CUDA code aligns some vectors of small floats like one of their numbers, but
/// Slang reports the alignment of the whole vector. Among the parameters of a
/// compute entry point, CUDA code also stores a matrix by rows that Slang lays out
/// by columns. Behind a pointer, Slang reports the layout of a target with other
/// rules for both processors: a vector starts like one of its numbers, a `bool` has 4
/// bytes, a handle has none, and nothing fills the end of a structure. Code for the
/// CPU aligns a vector so too, and differs in the others. Each can move the values
/// behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Moved {
    /// The path of the value, or no words for the values of the type itself, whose
    /// distance is another one.
    pub(super) path: String,
    pub(super) mover: Mover,
}

/// The type that moves a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Mover {
    /// The name of a type of small floats with another alignment.
    SmallFloats(String),
    /// The name of a matrix that the code stores by rows.
    Columns(String),
    /// The name of a type behind a pointer that starts at multiples of more bytes
    /// than Slang reports, with the bytes in the code and those of Slang.
    Aligned(String, u64, u64),
    /// The name of a type behind a pointer that has other bytes than Slang reports,
    /// with the number in the code, that of Slang, and what to declare instead.
    Stored(String, u64, u64, &'static str),
    /// A `Tuple` or an `Optional` behind a pointer with a value at another place.
    Tuple,
    /// The name of a structure behind a pointer for which Slang leaves out bytes of an
    /// inner structure that leads back to it.
    Inside(String),
}

const NO_BOOL: &str = "use a `uint8_t` or a `uint` in its place";
const NO_SHORT_VECTOR: &str = "use vectors of 4 numbers in its place";
const NO_HANDLE: &str = "pass the handles in a `StructuredBuffer`";
const OTHER_HANDLE: &str = "use a handle to a `StructuredBuffer` or an `RWStructuredBuffer` in its place, and pass the handles in a `StructuredBuffer`";
const FILL: &str = "add padding fields to its end, or pass the values in a `StructuredBuffer`";

impl Mover {
    /// Returns the words that tell of the other place of a value in the code for
    /// `processor`, its cause, and what to declare instead.
    pub(super) fn words(&self, processor: Processor) -> String {
        let (cause, advice) = match self {
            Self::SmallFloats(name) => (
                format!("aligns the type `{name}` like one of its numbers"),
                "use an array of the numbers, from which the shader sets each element".to_owned(),
            ),
            Self::Columns(name) => (
                format!("stores the `column_major` matrix `{name}` by rows"),
                "use a `row_major` matrix, or declare the matrix as a global parameter or in a `ConstantBuffer`".to_owned(),
            ),
            Self::Aligned(name, bytes, shown) => (
                format!("aligns the type `{name}` to {bytes} bytes, but Slang to {shown}"),
                format!(
                    "order the fields of the structure or add padding fields, so that each value of the type starts at a multiple of {bytes} bytes and the size of the structure is one as well, or pass the values in a `StructuredBuffer`"
                ),
            ),
            Self::Stored(name, bytes, shown, advice) => {
                let unit = if *bytes == 1 { "byte" } else { "bytes" };
                (
                    format!("stores the type `{name}` in {bytes} {unit}, but Slang shows {shown}"),
                    (*advice).to_owned(),
                )
            }
            Self::Tuple => (
                "lays out a `Tuple` or an `Optional` behind a pointer otherwise".to_owned(),
                "use a structure with fields of its own".to_owned(),
            ),
            Self::Inside(name) => (
                format!("lays out the type `{name}` with all bytes of its fields, but Slang does not"),
                "hold a pointer to a type that leads back to the structure instead of the type itself".to_owned(),
            ),
        };
        format!(
            "at another place in the code for a device of the type `{}` than Slang shows, because that code {cause}, so {advice}",
            processor.device_type()
        )
    }
}

/// The bytes of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Extent {
    size: u64,
    alignment: u64,
}

impl Extent {
    /// Returns what Slang reports for a value of the layout `layout`, or `None` when
    /// it has no bytes in memory.
    fn reported(layout: TypeLayout<'_>) -> Result<Option<Self>> {
        let size = layout.size(ParameterCategory::Uniform).amount.finite();
        Ok(match (size, alignment(layout)?) {
            (Some(size @ 1..), Some(alignment @ 1..)) => Some(Self { size, alignment }),
            _ => None,
        })
    }

    /// Returns the distance between two such values.
    fn stride(self) -> u64 {
        round_up(self.size, self.alignment)
    }
}

/// Returns the smallest multiple of `alignment` from `value` on, or the largest
/// number when there is none, as for an alignment of 0.
fn round_up(value: u64, alignment: u64) -> u64 {
    value
        .checked_next_multiple_of(alignment)
        .unwrap_or(u64::MAX)
}

/// Returns the alignment that Slang reports for a value of the layout `layout`, or
/// `None` when it knows no number.
pub(super) fn alignment(layout: TypeLayout<'_>) -> Result<Option<u64>> {
    let alignment = layout.alignment(ParameterCategory::Uniform);
    Ok(alignment.map_err(Error::compile)?.amount.finite())
}

/// What the code does with a value.
enum Code {
    /// It has the bytes that Slang reports.
    Reported,
    /// It has other bytes than Slang reports.
    Other(Extent, Mover),
    /// A value inside it is at another place.
    Moved(Moved),
}

/// Returns the first value that the code reads from another place than Slang
/// reports, if any, for a value of the layout `layout` in `holder`.
pub(super) fn moved_value(layout: TypeLayout<'_>, holder: Holder) -> Result<Option<Moved>> {
    Ok(match code(layout, holder)? {
        Code::Moved(moved) => Some(moved),
        Code::Other(extent, mover) if matches!(holder, Holder::Memory | Holder::Pointee(_)) => {
            let stride = layout.stride(ParameterCategory::Uniform).amount;
            (stride != LayoutSize::Finite(extent.stride())).then(|| Moved {
                path: String::new(),
                mover,
            })
        }
        Code::Reported | Code::Other(..) => None,
    })
}

/// Returns what the code does with a value of the layout `layout` in `holder`.
fn code(layout: TypeLayout<'_>, holder: Holder) -> Result<Code> {
    let kind = layout.kind().ok();
    match (kind, holder) {
        (Some(TypeKind::Array), _) => array(layout, holder),
        (Some(TypeKind::Struct), _) => structure(layout, holder),
        (
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix),
            Holder::Pointee(processor),
        ) => numbers_of_pointee(layout, processor),
        (Some(TypeKind::Vector | TypeKind::Matrix), _) => numbers(layout, holder),
        (
            Some(
                TypeKind::Resource
                | TypeKind::SamplerState
                | TypeKind::ConstantBuffer
                | TypeKind::ParameterBlock
                | TypeKind::TextureBuffer,
            ),
            Holder::Pointee(processor),
        ) => handle_of_pointee(layout, processor),
        _ => Ok(Code::Reported),
    }
}

/// Returns what [`code`] does for a number, a vector, or a matrix behind a pointer.
///
/// Slang shows the pointee of a structure that leads to itself with the rules of the
/// memory around it, in which a `bool` has 1 byte and not 4.
fn numbers_of_pointee(layout: TypeLayout<'_>, processor: Processor) -> Result<Code> {
    let (Some(ty), Some(reported)) = (layout.ty(), Extent::reported(layout)?) else {
        return Ok(Code::Reported);
    };
    let Ok(number) = ty.scalar_type() else {
        return Ok(Code::Reported);
    };
    let by_columns =
        layout.matrix_layout_mode().map_err(Error::compile)? == Some(MatrixLayoutMode::ColumnMajor);
    let (vectors, length) = match layout.kind().ok() {
        Some(TypeKind::Matrix) => {
            let (rows, columns) = counts_of_matrix(layout, ty)?;
            if by_columns {
                (columns, rows)
            } else {
                (rows, columns)
            }
        }
        Some(TypeKind::Vector) => (1, elements_shown(layout)?),
        _ => (1, 1),
    };
    let Some(one) = processor.vector(number, length) else {
        return Ok(Code::Reported);
    };
    let extent = Extent {
        size: one.size.saturating_mul(vectors),
        ..one
    };
    if extent == reported {
        return Ok(Code::Reported);
    }
    let name = ty.full_name().map_err(Error::compile)?;
    let mover = if extent.size == reported.size {
        Mover::Aligned(name, extent.alignment, reported.alignment)
    } else {
        let advice = if number == ScalarType::Bool {
            NO_BOOL
        } else {
            NO_SHORT_VECTOR
        };
        Mover::Stored(name, extent.size, reported.size, advice)
    };
    Ok(Code::Other(extent, mover))
}

/// Returns the number of elements, at least 1, that fit into the bytes that Slang
/// reports for the vector or the matrix with the layout `layout`.
fn elements_shown(layout: TypeLayout<'_>) -> Result<u64> {
    let element = layout.element_type_layout().map(Extent::reported);
    let (Some(whole), Some(element)) = (Extent::reported(layout)?, element.transpose()?.flatten())
    else {
        return Ok(1);
    };
    Ok((whole.size / element.size).max(1))
}

/// Returns the rows and the columns, each at least 1, of the matrix `ty` with the
/// layout `layout`.
///
/// They come from the name or, when a constant of the link gives one, from the
/// reported sizes, because the calls for them then abort the process. A row can fill
/// more bytes than its numbers, so that the sizes alone can show too many columns.
fn counts_of_matrix(layout: TypeLayout<'_>, ty: Type<'_>) -> Result<(u64, u64)> {
    if let Some(counts) = named_counts(ty)? {
        return Ok(counts);
    }
    let columns = layout.element_type_layout().map(elements_shown);
    Ok((elements_shown(layout)?, columns.transpose()?.unwrap_or(1)))
}

/// Returns the rows and the columns in the name of the matrix `ty`, or `None` when it
/// shows no numbers of at least 1.
fn named_counts(ty: Type<'_>) -> Result<Option<(u64, u64)>> {
    let name = ty.full_name().map_err(Error::compile)?;
    let mut counts = name
        .trim_end_matches('>')
        .split(',')
        .skip(1)
        .map(|count| count.trim().parse::<u64>().ok().filter(|count| *count > 0));
    Ok(counts.next().flatten().zip(counts.next().flatten()))
}

/// Returns what [`code`] does for a handle behind a pointer, which Slang lays out
/// as its resource.
fn handle_of_pointee(layout: TypeLayout<'_>, processor: Processor) -> Result<Code> {
    let Some(ty) = layout.ty() else {
        return Ok(Code::Reported);
    };
    let (extent, advice) = processor.handle(ty);
    let reported = Extent::reported(layout)?;
    if reported == Some(extent) {
        return Ok(Code::Reported);
    }
    let name = ty.full_name().map_err(Error::compile)?;
    let shown = reported.map_or(0, |reported| reported.size);
    let mover = Mover::Stored(name, extent.size, shown, advice);
    Ok(Code::Other(extent, mover))
}

/// Returns what [`code`] does for a vector or a matrix.
fn numbers(layout: TypeLayout<'_>, holder: Holder) -> Result<Code> {
    let (Some(ty), Some(reported)) = (layout.ty(), Extent::reported(layout)?) else {
        return Ok(Code::Reported);
    };
    let Ok(number) = ty.scalar_type() else {
        return Ok(Code::Reported);
    };
    let name = || ty.full_name().map_err(Error::compile);
    let stored = Extent {
        alignment: match number {
            ScalarType::Bfloat16 if reported.alignment == 8 => 2,
            ScalarType::FloatE4m3 | ScalarType::FloatE5m2 => 1,
            _ => reported.alignment,
        },
        ..reported
    };
    let by_columns = holder == Holder::Kernel
        && layout.kind().ok() == Some(TypeKind::Matrix)
        && layout.matrix_layout_mode().map_err(Error::compile)?
            == Some(MatrixLayoutMode::ColumnMajor);
    let extent = if by_columns {
        let Some(extent) = matrix_by_rows(ty, number)? else {
            return Ok(Code::Moved(Moved {
                path: String::new(),
                mover: Mover::Columns(name()?),
            }));
        };
        extent
    } else {
        stored
    };
    Ok(if extent == reported {
        Code::Reported
    } else if stored == reported {
        Code::Other(extent, Mover::Columns(name()?))
    } else {
        Code::Other(extent, Mover::SmallFloats(name()?))
    })
}

/// Returns the bytes of the matrix `ty` of the numbers `number` that CUDA code
/// stores as an array of its rows, or `None` when its counts are not known.
///
/// The counts come from the name, because the calls for them abort the process when
/// a constant of the link gives one.
fn matrix_by_rows(ty: Type<'_>, number: ScalarType) -> Result<Option<Extent>> {
    let Some((rows, columns)) = named_counts(ty)? else {
        return Ok(None);
    };
    Ok(cuda_vector(number, columns).map(|row| Extent {
        size: row.size.saturating_mul(rows),
        ..row
    }))
}

/// Returns the bytes of the number `number` in the code of every processor.
fn bytes_of(number: ScalarType) -> Option<u64> {
    Some(match number {
        ScalarType::Bool
        | ScalarType::Int8
        | ScalarType::Uint8
        | ScalarType::FloatE4m3
        | ScalarType::FloatE5m2 => 1,
        ScalarType::Int16 | ScalarType::Uint16 | ScalarType::Float16 | ScalarType::Bfloat16 => 2,
        ScalarType::Int32 | ScalarType::Uint32 | ScalarType::Float32 => 4,
        ScalarType::Int64
        | ScalarType::Uint64
        | ScalarType::Float64
        | ScalarType::Intptr
        | ScalarType::Uintptr => 8,
        _ => return None,
    })
}

/// Returns the bytes of a vector of `count` of the numbers `number` in code for the
/// CPU, which aligns it like one of its numbers.
fn cpu_vector(number: ScalarType, count: u64) -> Option<Extent> {
    let bytes = bytes_of(number)?;
    Some(Extent {
        size: count.checked_mul(bytes)?,
        alignment: bytes,
    })
}

/// Returns the bytes of a vector of `count` of the numbers `number` in CUDA code.
fn cuda_vector(number: ScalarType, count: u64) -> Option<Extent> {
    let bytes = bytes_of(number)?;
    let size = count.checked_mul(bytes)?;
    Some(match (number, count) {
        (ScalarType::Float16, 3 | 4) => Extent {
            size: 8,
            alignment: 4,
        },
        (ScalarType::Bfloat16, 4) | (ScalarType::FloatE4m3 | ScalarType::FloatE5m2, _) | (_, 3) => {
            Extent {
                size,
                alignment: bytes,
            }
        }
        _ => Extent {
            size,
            alignment: size.min(16),
        },
    })
}

/// Returns the number of elements, at least 1, of the array with the layout
/// `layout` and the stride `stride`, or `None` when it has no length.
///
/// Slang does not report the length that a constant of another module gives, but the
/// size of the layout takes it into account.
fn length(layout: TypeLayout<'_>, stride: u64) -> Option<u64> {
    match layout.ty()?.element_count() {
        LayoutSize::Finite(count @ 1..) => Some(count),
        LayoutSize::Unknown => {
            let size = layout.size(ParameterCategory::Uniform).amount.finite()?;
            (stride > 0).then(|| size.div_ceil(stride))
        }
        _ => None,
    }
}

/// Returns what [`code`] does for an array.
fn array(layout: TypeLayout<'_>, holder: Holder) -> Result<Code> {
    let stride = layout.element_stride(ParameterCategory::Uniform).amount;
    let (Some(element), Some(stride)) = (layout.element_type_layout(), stride.finite()) else {
        return Ok(Code::Reported);
    };
    let Some(count) = length(layout, stride) else {
        return Ok(Code::Reported);
    };
    let inner = match (code(element, holder)?, Extent::reported(element)?, holder) {
        (Code::Reported, Some(extent), Holder::Pointee(_)) if extent.stride() != stride => {
            Code::Other(extent, Mover::Inside(type_name(element)?))
        }
        (inner, ..) => inner,
    };
    Ok(match inner {
        Code::Reported => Code::Reported,
        Code::Moved(moved) => Code::Moved(Moved {
            path: join_inner("[0]", &moved.path),
            ..moved
        }),
        Code::Other(extent, mover) if count > 1 && extent.stride() != stride => {
            Code::Moved(Moved {
                path: "[1]".to_owned(),
                mover,
            })
        }
        Code::Other(extent, mover) => Code::Other(
            Extent {
                size: extent.stride().saturating_mul(count),
                ..extent
            },
            mover,
        ),
    })
}

/// Returns what [`code`] does for a structure.
///
/// Slang reports the right places up to the first value with other bytes. Behind a
/// pointer it can also leave out the bytes of an inner structure that leads back to
/// this one, whose layout was not finished when it placed the fields.
fn structure(whole: TypeLayout<'_>, holder: Holder) -> Result<Code> {
    let is_pointee = matches!(holder, Holder::Pointee(_));
    let is_tuple = is_pointee && is_tuple(whole)?;
    let cause = |mover| if is_tuple { Mover::Tuple } else { mover };
    let mut end = 0_u64;
    let mut alignment = 1;
    let mut mover = None;
    for (index, field) in whole.field_layouts().enumerate() {
        let mut name = name_of(field)?;
        if name.starts_with('$') {
            name.clear();
        } else if name.is_empty() {
            name = index.to_string();
        }
        let Some(layout) = field.type_layout() else {
            continue;
        };
        let reported = Extent::reported(layout)?;
        let (extent, own) = match (code(layout, holder)?, reported) {
            (Code::Reported, Some(reported)) => (reported, None),
            (Code::Reported, None) => continue,
            (Code::Other(extent, own), _) => (extent, Some(own)),
            (Code::Moved(inner), _) => {
                return Ok(Code::Moved(Moved {
                    path: join_inner(&name, &inner.path),
                    mover: cause(inner.mover),
                }));
            }
        };
        let place = field.offset(ParameterCategory::Uniform).amount.finite();
        let start = round_up(end, extent.alignment);
        let has_cause = own.is_some() || mover.is_some();
        let is_moved = place != Some(start) && (has_cause || (is_pointee && place.is_some()));
        let shown = reported.map_or(1, |reported| reported.alignment);
        mover = if is_moved && place == Some(round_up(end, shown)) {
            own.or(mover)
        } else {
            mover.or(own)
        };
        if is_moved {
            let mover = match mover {
                Some(mover) => mover,
                None => Mover::Inside(type_name(whole)?),
            };
            return Ok(Code::Moved(Moved {
                path: name,
                mover: cause(mover),
            }));
        }
        end = place.unwrap_or(start).saturating_add(extent.size);
        alignment = alignment.max(extent.alignment);
    }
    let extent = Extent {
        size: round_up(end, alignment),
        alignment,
    };
    let reported = Extent::reported(whole)?;
    if end == 0 || reported == Some(extent) {
        return Ok(Code::Reported);
    }
    if let Some(mover) = mover {
        return Ok(Code::Other(extent, cause(mover)));
    }
    let shown = whole.size(ParameterCategory::Uniform).amount.finite();
    let Some(shown) = shown.filter(|_| is_pointee) else {
        return Ok(Code::Reported);
    };
    let name = type_name(whole)?;
    let mover = if shown < end {
        Mover::Inside(name)
    } else {
        Mover::Stored(name, extent.size, shown, FILL)
    };
    Ok(Code::Other(extent, cause(mover)))
}

/// Returns the name of the type of the layout `layout`, or no words without one.
fn type_name(layout: TypeLayout<'_>) -> Result<String> {
    let name = layout.ty().map(Type::name).transpose();
    let name = name.map_err(Error::compile)?.flatten();
    Ok(name.unwrap_or_default().to_owned())
}

/// Returns the path of the value `inner`, which can be an element, in the value
/// `outer`.
pub(super) fn join_inner(outer: &str, inner: &str) -> String {
    if outer.is_empty() || inner.is_empty() || inner.starts_with('[') {
        format!("{outer}{inner}")
    } else {
        join(outer, inner)
    }
}
