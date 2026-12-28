//! The places of values in the code for CUDA and the CPU where Slang reports others.
//!
//! CUDA code aligns some vectors of small floats like one of their numbers, but
//! Slang reports the alignment of the whole vector. Among the parameters of a
//! compute entry point, CUDA code also stores a matrix by rows that Slang lays out
//! by columns.
//!
//! Behind a pointer, Slang reports packed values for both: it aligns a vector like one
//! of its numbers, leaves out the padding at the end of a structure, gives a `bool` 4
//! bytes, and a handle none. Code for the CPU aligns a vector so too, and differs in
//! the others. Each of these can move the values behind it.

use std::fmt;

use slang_compiler::reflection::{
    LayoutSize, ResourceAccess, ResourceBaseShape, ScalarType, Type, TypeKind, TypeLayout, Variable,
};
use slang_compiler::{MatrixLayoutMode, ParameterCategory, Result};

use crate::parameters::length;

/// The processor that runs the code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Processor {
    Cuda,
    Cpu,
}

impl Processor {
    /// Returns the bytes of a vector of `count` of the numbers `number` in the code.
    fn vector(self, number: ScalarType, count: u64) -> Option<Extent> {
        match self {
            Self::Cuda => cuda_vector(number, count),
            Self::Cpu => cpu_vector(number, count),
        }
    }

    /// Returns the bytes of a handle to a resource of the type `ty` in the code, with
    /// what to declare instead behind a pointer.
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

impl fmt::Display for Processor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Cuda => "CUDA",
            Self::Cpu => "the CPU",
        })
    }
}

/// Where a value is in a program. The module compares the places outside the memory of
/// a pointer only for CUDA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    /// Among the parameters of a compute entry point.
    Kernel,
    /// In uniform data that a program sets, with one value after the other.
    Object,
    /// In the elements of a buffer.
    Memory,
    /// In memory behind a pointer, in the code for a processor.
    Pointee(Processor),
}

impl Holder {
    /// Returns the processor whose code the module compares in the holder.
    pub(crate) fn processor(self) -> Processor {
        match self {
            Self::Pointee(processor) => processor,
            Self::Kernel | Self::Object | Self::Memory => Processor::Cuda,
        }
    }
}

/// A value that the code reads from another place than Slang reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Moved {
    /// The path of the value, or no words for the values of the type itself, whose
    /// distance is another one.
    pub(crate) path: String,
    pub(crate) mover: Mover,
}

/// The type that moves a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mover {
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
    /// The name of a type behind a pointer that holds a structure that Slang still lays
    /// out, for which it counts no bytes.
    Inside(String),
    /// A `Tuple` or an `Optional` behind a pointer with a value at another place.
    Tuple,
}

const NO_BOOL: &str = "use a `uint8_t` or a `uint` in its place";
const NO_SHORT_VECTOR: &str = "use vectors of 4 numbers in its place";
const NO_HANDLE: &str = "pass the handles in a `StructuredBuffer` instead";
/// The advice for a handle whose size Slang reports wrongly in a buffer as well.
const OTHER_HANDLE: &str = "use a handle to a `StructuredBuffer` or an `RWStructuredBuffer` in its place, and pass the handles in a `StructuredBuffer`";
const FILL: &str =
    "add padding fields to its end, or pass the values in a `StructuredBuffer` instead";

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
        let LayoutSize::Finite(size) = layout.size(ParameterCategory::Uniform).amount else {
            return Ok(None);
        };
        let alignment = layout.alignment(ParameterCategory::Uniform)?.amount;
        Ok(match alignment {
            LayoutSize::Finite(alignment) if size > 0 && alignment > 0 => {
                Some(Self { size, alignment })
            }
            _ => None,
        })
    }

    /// Returns the distance between two such values.
    fn stride(self) -> u64 {
        round_up(self.size, self.alignment)
    }
}

/// Returns the smallest multiple of `alignment` from `value` on, or the largest number
/// when there is none.
fn round_up(value: u64, alignment: u64) -> u64 {
    value
        .checked_next_multiple_of(alignment)
        .unwrap_or(u64::MAX)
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
pub(crate) fn moved_value(layout: TypeLayout<'_>, holder: Holder) -> Result<Option<Moved>> {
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
    match (layout.kind().ok(), holder) {
        (
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix),
            Holder::Pointee(processor),
        ) => packed_numbers(layout, processor),
        (Some(kind), Holder::Pointee(processor)) if holds_handle(kind) => handle(layout, processor),
        (Some(TypeKind::Vector | TypeKind::Matrix), _) => numbers(layout, holder),
        (Some(TypeKind::Array), _) => array(layout, holder),
        (Some(TypeKind::Struct), _) => structure(layout, holder),
        _ => Ok(Code::Reported),
    }
}

/// Returns what [`code`] does for a vector or a matrix.
fn numbers(layout: TypeLayout<'_>, holder: Holder) -> Result<Code> {
    let (Some(ty), Some(reported)) = (layout.ty(), Extent::reported(layout)?) else {
        return Ok(Code::Reported);
    };
    let Ok(number) = ty.scalar_type() else {
        return Ok(Code::Reported);
    };
    let name = || ty.full_name();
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
        && layout.matrix_layout_mode()? == Some(MatrixLayoutMode::ColumnMajor);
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

/// Returns what [`code`] does for a number, a vector, or a matrix behind a pointer.
fn packed_numbers(layout: TypeLayout<'_>, processor: Processor) -> Result<Code> {
    let (Some(ty), Some(reported)) = (layout.ty(), Extent::reported(layout)?) else {
        return Ok(Code::Reported);
    };
    let Ok(number) = ty.scalar_type() else {
        return Ok(Code::Reported);
    };
    let [rows, columns] = counts_of(layout, ty, reported)?;
    let (count, length) = match layout.matrix_layout_mode()? {
        Some(MatrixLayoutMode::ColumnMajor) => (columns, rows),
        _ => (rows, columns),
    };
    let Some(part) = processor.vector(number, length) else {
        return Ok(Code::Reported);
    };
    let extent = Extent {
        size: part.size.saturating_mul(count),
        ..part
    };
    if extent == reported {
        return Ok(Code::Reported);
    }
    let name = ty.full_name()?;
    let mover = if extent.size == reported.size {
        Mover::Aligned(name, extent.alignment, reported.alignment)
    } else {
        let advice = match number {
            ScalarType::Bool => NO_BOOL,
            _ => NO_SHORT_VECTOR,
        };
        Mover::Stored(name, extent.size, reported.size, advice)
    };
    Ok(Code::Other(extent, mover))
}

/// Returns the rows and the columns of the number, the vector, or the matrix `ty` with
/// the layout `layout` and the bytes `reported`, neither of which is 0.
///
/// They come from the name, or from the reported sizes when a constant of the link gives
/// one, because the calls for them abort the process then.
fn counts_of(layout: TypeLayout<'_>, ty: Type<'_>, reported: Extent) -> Result<[u64; 2]> {
    let kind = layout.kind().ok();
    if kind == Some(TypeKind::Scalar) {
        return Ok([1, 1]);
    }
    let is_matrix = kind == Some(TypeKind::Matrix);
    match counts_in(&ty.full_name()?) {
        [Some(rows @ 1..), Some(columns @ 1..)] if is_matrix => return Ok([rows, columns]),
        [Some(count @ 1..), _] if !is_matrix => return Ok([1, count]),
        _ => {}
    }
    let size_of = |part: Option<TypeLayout<'_>>| -> Result<u64> {
        let extent = part.map(Extent::reported).transpose()?.flatten();
        Ok(extent.unwrap_or(reported).size)
    };
    let row = if is_matrix {
        layout.element_type_layout()
    } else {
        Some(layout)
    };
    let row_size = size_of(row)?;
    let number_size = size_of(row.and_then(TypeLayout::element_type_layout))?;
    Ok([reported.size / row_size, row_size / number_size].map(|count| count.max(1)))
}

/// Returns the counts in `name`, the name of a vector or a matrix, each of which is
/// `None` when it is no number.
fn counts_in(name: &str) -> [Option<u64>; 2] {
    let mut counts = name
        .trim_end_matches('>')
        .split(',')
        .skip(1)
        .map(|count| count.trim().parse().ok());
    [counts.next().flatten(), counts.next().flatten()]
}

/// Returns whether a value of the kind `kind` behind a pointer is a handle, which
/// Slang lays out as its resource.
fn holds_handle(kind: TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::Resource
            | TypeKind::SamplerState
            | TypeKind::ConstantBuffer
            | TypeKind::ParameterBlock
            | TypeKind::TextureBuffer
    )
}

/// Returns what [`code`] does for a handle behind a pointer.
fn handle(layout: TypeLayout<'_>, processor: Processor) -> Result<Code> {
    let Some(ty) = layout.ty() else {
        return Ok(Code::Reported);
    };
    let (extent, advice) = processor.handle(ty);
    let reported = Extent::reported(layout)?;
    if reported == Some(extent) {
        return Ok(Code::Reported);
    }
    let shown = reported.map_or(0, |reported| reported.size);
    let mover = Mover::Stored(ty.full_name()?, extent.size, shown, advice);
    Ok(Code::Other(extent, mover))
}

/// Returns the bytes of the matrix `ty` of the numbers `number` that CUDA code
/// stores as an array of its rows, or `None` when its counts are not known.
///
/// The counts come from the name, because the calls for them abort the process when
/// a constant of the link gives one.
fn matrix_by_rows(ty: Type<'_>, number: ScalarType) -> Result<Option<Extent>> {
    let [Some(rows), Some(columns)] = counts_in(&ty.full_name()?) else {
        return Ok(None);
    };
    Ok(cuda_vector(number, columns).map(|row| Extent {
        size: row.size.saturating_mul(rows),
        ..row
    }))
}

/// Returns the bytes of the number `number` in the code for each processor.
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

/// Returns the bytes of a vector of `count` of the numbers `number` in the code for the
/// CPU, or `None` for a type without numbers of known bytes.
fn cpu_vector(number: ScalarType, count: u64) -> Option<Extent> {
    let alignment = bytes_of(number).filter(|_| count > 0)?;
    Some(Extent {
        size: count.checked_mul(alignment)?,
        alignment,
    })
}

/// Returns the bytes of a vector of `count` of the numbers `number` in CUDA code, or
/// `None` for a type without numbers of known bytes.
fn cuda_vector(number: ScalarType, count: u64) -> Option<Extent> {
    let bytes = bytes_of(number).filter(|_| count > 0)?;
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

/// Returns what [`code`] does for an array.
fn array(layout: TypeLayout<'_>, holder: Holder) -> Result<Code> {
    let stride = layout.element_stride(ParameterCategory::Uniform).amount;
    let (Some(element), Some(stride)) = (layout.element_type_layout(), stride.finite()) else {
        return Ok(Code::Reported);
    };
    let Some(count) = length(layout, stride) else {
        return Ok(Code::Reported);
    };
    Ok(match code(element, holder)? {
        Code::Reported => match Extent::reported(element)? {
            Some(extent) if is_pointee(holder) && extent.stride() != stride => {
                let mover = Mover::Inside(type_name(layout)?);
                array_of(extent, count, stride, mover)
            }
            _ => Code::Reported,
        },
        Code::Moved(moved) => Code::Moved(Moved {
            path: join("[0]", &moved.path),
            ..moved
        }),
        Code::Other(extent, mover) => array_of(extent, count, stride, mover),
    })
}

/// Returns what the code does with `count` values of `extent`, whose distance Slang
/// reports as `stride`.
fn array_of(extent: Extent, count: u64, stride: u64, mover: Mover) -> Code {
    if count > 1 && extent.stride() != stride {
        return Code::Moved(Moved {
            path: "[1]".to_owned(),
            mover,
        });
    }
    let size = extent.stride().saturating_mul(count);
    Code::Other(Extent { size, ..extent }, mover)
}

fn is_pointee(holder: Holder) -> bool {
    matches!(holder, Holder::Pointee(_))
}

/// Returns the name of the type with the layout `layout`, or no words when Slang shows
/// none.
fn type_name(layout: TypeLayout<'_>) -> Result<String> {
    layout.ty().map_or(Ok(String::new()), Type::full_name)
}

/// Returns what [`code`] does for a structure.
///
/// Slang reports the right places up to the first value with other bytes. Behind a
/// pointer, a structure that Slang still lays out is such a value, although its own
/// layout has the right bytes.
fn structure(layout: TypeLayout<'_>, holder: Holder) -> Result<Code> {
    let outer = layout;
    let is_tuple = is_pointee(holder)
        && layout
            .field_layouts()
            .any(|field| field.variable().is_none());
    let cause = |mover| if is_tuple { Mover::Tuple } else { mover };
    let mut end = 0_u64;
    let mut alignment = 1;
    let mut mover = None;
    for (index, field) in layout.field_layouts().enumerate() {
        let name = field.variable().map(Variable::name).transpose()?.flatten();
        let name = match name {
            Some(name) if name.starts_with('$') => String::new(),
            Some(name) => name.to_owned(),
            None => index.to_string(),
        };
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
                    path: join(&name, &inner.path),
                    mover: cause(inner.mover),
                }));
            }
        };
        let place = field.offset(ParameterCategory::Uniform).amount.finite();
        let start = round_up(end, extent.alignment);
        let is_moved = place != Some(start)
            && (own.is_some() || mover.is_some() || (place.is_some() && is_pointee(holder)));
        let shown = reported.map_or(1, |reported| reported.alignment);
        mover = if is_moved && place == Some(round_up(end, shown)) {
            own.or(mover)
        } else {
            mover.or(own)
        };
        if is_moved {
            let mover = match mover {
                Some(mover) => mover,
                None => Mover::Inside(type_name(outer)?),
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
    let reported = Extent::reported(layout)?;
    if end == 0 || reported == Some(extent) {
        return Ok(Code::Reported);
    }
    if let Some(mover) = mover {
        return Ok(Code::Other(extent, cause(mover)));
    }
    let LayoutSize::Finite(shown) = layout.size(ParameterCategory::Uniform).amount else {
        return Ok(Code::Reported);
    };
    if !is_pointee(holder) {
        return Ok(Code::Reported);
    }
    let name = type_name(layout)?;
    let mover = if shown < end {
        Mover::Inside(name)
    } else {
        Mover::Stored(name, extent.size, shown, FILL)
    };
    Ok(Code::Other(extent, cause(mover)))
}

/// Returns the path of the value `inner` in the value `outer`.
pub(crate) fn join(outer: &str, inner: &str) -> String {
    if outer.is_empty() || inner.is_empty() || inner.starts_with('[') {
        format!("{outer}{inner}")
    } else {
        format!("{outer}.{inner}")
    }
}
