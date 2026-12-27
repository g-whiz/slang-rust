use std::collections::HashSet;

use crate::__private::{
    self, COMPOSITE, StructElement, StructField, StructFieldType, slang_layout_handle,
    slang_layout_type,
};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{
    Access, ElementType, FieldType, HandleType, PlainValue, Scalar, Shape, Structure,
};
use crate::resource_table::ResourceHandle;

const SET: &str = "set a plain value";

pub(crate) mod sealed {
    use crate::__private::StructField;
    use crate::layout::Scalar;
    use crate::resource_table::ResourceHandle;

    /// The Slang type of a plain value in Rust: the scalar type and the
    /// lengths of its nested arrays, from the outermost to the innermost,
    /// which are none for a scalar.
    #[expect(
        unnameable_types,
        reason = "it appears only in the methods of the supertrait that seals `Value`"
    )]
    #[expect(
        private_interfaces,
        reason = "no other crate can name the struct, so the crate-private scalar type of its field reaches none"
    )]
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlainType {
        pub scalar: Scalar,
        pub dims: Vec<usize>,
    }

    /// The Slang type of an element of a buffer.
    #[expect(
        private_interfaces,
        reason = "no other crate can name the enum, so the crate-private scalar type of its field reaches none"
    )]
    #[expect(
        unnameable_types,
        reason = "it appears only in the methods of the supertrait that seals `BufferElement`"
    )]
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum BufferElementType {
        Plain(PlainType),
        /// A generated struct, with the Slang name of its structure and the
        /// offset of each of its fields.
        Structure {
            name: &'static str,
            fields: &'static [StructField],
        },
        /// The arguments of an indirect command, with the name of their Rust
        /// type and its scalars of 32 bits, which follow each other without
        /// gaps.
        Arguments {
            name: &'static str,
            scalars: &'static [Scalar],
        },
        Handle(HandleValueType),
    }

    /// The type of a handle of a resource table.
    #[expect(
        unnameable_types,
        reason = "it appears only in the methods of the supertrait that seals `BufferElement`"
    )]
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum HandleValueType {
        /// The handle of a buffer, with the type and the stride of its
        /// elements.
        Buffer {
            read_write: bool,
            element: Box<BufferElementType>,
            stride: usize,
        },
        Texture,
        Sampler,
        AccelerationStructure,
    }

    #[expect(
        unnameable_types,
        reason = "the supertrait that seals `Value` is private so that no other crate implements it"
    )]
    pub trait SealedValue {
        fn value_type() -> PlainType;

        fn write_scalars(&self, out: &mut Vec<[u8; 4]>);
    }

    #[expect(
        unnameable_types,
        reason = "the supertrait that seals `BufferElement` is private so that no other crate implements it"
    )]
    pub trait SealedBufferElement: Sized {
        const STRIDE: usize;

        fn element_type() -> BufferElementType;

        fn write_bytes(&self, out: &mut Vec<u8>);

        fn read_bytes(bytes: &[u8]) -> Option<Self>;

        /// Appends each handle that the element holds, with `_base` plus its
        /// offset in the element.
        fn handles(&self, _base: usize, _out: &mut Vec<(usize, ResourceHandle)>) {}
    }

    #[expect(
        unnameable_types,
        reason = "the supertrait that seals `VertexElement` is private so that no other crate implements it"
    )]
    pub trait SealedVertexElement: SealedValue {}

    #[expect(
        unnameable_types,
        reason = "the supertrait that seals `Element` is private so that no other crate implements it"
    )]
    pub trait SealedElement {}

    #[expect(
        unnameable_types,
        reason = "the supertrait that seals `TensorElement` is private so that no other crate implements it"
    )]
    pub trait SealedTensorElement {}
}

pub(crate) use sealed::{
    BufferElementType, HandleValueType, PlainType, SealedBufferElement, SealedElement,
};

/// A Rust value that a kernel or a draw can receive as a plain value of
/// Slang: a scalar, a vector, a matrix, or an array of fixed length.
///
/// The scalars are [`bool`], [`i32`], [`u32`], and [`f32`], which stand for
/// the Slang types `bool`, `int`, `uint`, and `float`. An array of length `N`
/// of a value, `[T; N]`, stands for each Slang type of that structure:
///
/// - `[f32; 3]` is a vector `float3` or an array `float[3]`.
/// - `[[f32; 3]; 2]` is a matrix `float2x3` of two rows of three columns,
///   an array of vectors `float3[2]`, or an array of arrays `float[2][3]`.
///   The first index of a matrix selects its row, as `m[row][column]` does
///   in Slang.
///
/// A value is checked against the Slang type of its parameter before any
/// byte of it is written, and its scalars are written at the offsets that
/// Slang's layout gives them, so the layout of the Rust type does not
/// matter.
///
/// A structure is no plain value. Set each of its fields by its path, such as
/// `params.scale` for the field `scale` of the parameter `params`.
///
/// This trait is sealed, so code outside this crate cannot implement it. It is
/// used only as a generic bound, not as a trait object.
///
/// # Examples
///
/// This example passes a rotation as the parameter `rotation` of type
/// `float3x3`, which a nested array of three rows of three `f32` values
/// stands for:
///
/// ```
/// use slango::{Kernel, Value};
///
/// fn dispatch_with<V: Value>(kernel: &Kernel, path: &str, value: V) -> slango::Result<()> {
///     kernel.call().set(path, value).dispatch([1, 1, 1])
/// }
///
/// fn rotate(kernel: &Kernel) -> slango::Result<()> {
///     let rotation = [[0.0_f32, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
///     dispatch_with(kernel, "rotation", rotation)
/// }
/// # let _ = rotate;
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a plain value of Slang",
    label = "not a plain value",
    note = "the plain values are `bool`, `i32`, `u32`, `f32`, and nested arrays of them, such as `[f32; 3]` for a `float3`",
    note = "set a structure field by field, such as `params.scale`"
)]
pub trait Value: sealed::SealedValue + Copy {}

/// A Rust type that a [`Buffer`](crate::Buffer) holds as its element, whose
/// bytes are those of the matching Slang type.
///
/// These are the buffer elements, and what a buffer of each can do:
///
/// | Element | Structured buffer | Vertex attribute |
/// | --- | --- | --- |
/// | [`f32`], [`i32`], [`u32`] | yes | yes |
/// | `[f32; 4]`, `[i32; 4]`, `[u32; 4]` | yes | yes |
/// | Arrays of 2 or 3 of these scalars | no | yes |
/// | A struct that `slango-macros` generates | yes | no |
/// | A handle, such as [`TextureHandle`](crate::TextureHandle) | yes | no |
/// | [`DispatchArguments`](crate::DispatchArguments), [`DrawArguments`](crate::DrawArguments), [`DrawIndexedArguments`](crate::DrawIndexedArguments) | yes | no |
///
/// [`Element`] marks the elements of a structured buffer, and
/// [`VertexElement`] those of a vertex attribute. The arrays of 2 and 3
/// scalars lie packed 8 or 12 bytes apart, as a vertex attribute reads them,
/// and a structured buffer of `float3` can lay its elements out further apart.
///
/// This trait is sealed, so code outside this crate cannot implement it. The
/// code that `slango-macros` generates implements it for its structs through
/// a hidden trait that is not part of the API. It is used only as a generic
/// bound, not as a trait object.
///
/// # Examples
///
/// This example writes a function that is generic over the element of a
/// buffer. It is compiled but not run:
///
/// ```no_run
/// use slango::{Buffer, BufferElement};
///
/// fn last<T: BufferElement>(buffer: &Buffer<T>) -> slango::Result<Option<T>> {
///     Ok(buffer.read()?.last().copied())
/// }
/// # let _ = last::<[f32; 3]>;
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an element of a buffer",
    label = "not an element of a `Buffer`",
    note = "the elements are `f32`, `i32`, `u32`, arrays of 2, 3, or 4 of them, the structs that `slango-macros` generates, the handles of a `ResourceTable`, and the arguments of indirect commands, such as `DispatchArguments`"
)]
pub trait BufferElement: SealedBufferElement + Copy + Send + Sync + 'static {}

/// A [`BufferElement`] that a vertex attribute reads: [`f32`], [`i32`],
/// [`u32`], and arrays of 2, 3, or 4 of them, such as `[f32; 3]`, which stand
/// for `float`, `int`, and `uint`, and for vectors such as `float3`.
///
/// A generated struct is no vertex element, because no vertex attribute holds
/// a structure. Give each attribute a buffer of its own.
///
/// This trait is sealed, so code outside this crate cannot implement it. It is
/// used only as a generic bound, not as a trait object.
///
/// # Examples
///
/// See the example of [`RenderPipeline::draw`](crate::RenderPipeline::draw),
/// which binds buffers of `[f32; 2]` to vertex attributes of type `float2`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not the value of a vertex attribute",
    label = "not a vertex element",
    note = "the vertex elements are `f32`, `i32`, `u32`, and arrays of 2, 3, or 4 of them, such as `[f32; 3]` for a `float3`",
    note = "give each attribute of a vertex structure a buffer of its own"
)]
pub trait VertexElement: BufferElement + sealed::SealedVertexElement {}

/// A [`BufferElement`] that a structured buffer holds, whose bytes equal the
/// layout of the matching Slang element type.
///
/// The elements are [`f32`], [`i32`], and [`u32`], which stand for `float`,
/// `int`, and `uint`, `[f32; 4]`, `[i32; 4]`, and `[u32; 4]`, which stand for
/// `float4`, `int4`, and `uint4`, the structs that `slango-macros` generates,
/// the handles of a [`ResourceTable`](crate::ResourceTable), such as
/// [`TextureHandle`](crate::TextureHandle), which stand for a
/// `DescriptorHandle`, and the arguments of indirect commands, such as
/// [`DispatchArguments`](crate::DispatchArguments), which stand for a structure
/// that holds integers of the same types at the same offsets, whatever its
/// fields are called.
///
/// This trait is sealed, so code outside this crate cannot implement it. The
/// code that `slango-macros` generates implements it for its structs through
/// a hidden trait that is not part of the API. It is used only as a generic
/// bound, not as a trait object.
///
/// # Examples
///
/// See the example of [`Buffer::from_slice`](crate::Buffer::from_slice).
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an element of a structured buffer",
    label = "not an element of a structured buffer",
    note = "the elements are `f32`, `i32`, `u32`, arrays of 4 of them, the structs that `slango-macros` generates, the handles of a `ResourceTable`, and the arguments of indirect commands, such as `DispatchArguments`",
    note = "a buffer of arrays of 2 or 3 numbers only serves as a vertex buffer, so use `[f32; 4]` with a `float4` in Slang, or a generated struct"
)]
pub trait Element: BufferElement + SealedElement {}

/// A Rust type that a [`Tensor`](crate::Tensor) holds as its element: `f32`,
/// `i32`, or `u32`, which stand for the Slang types `float`, `int`, and
/// `uint`.
///
/// This trait is sealed, so code outside this crate cannot implement it. It
/// is used only as a generic bound, not as a trait object.
///
/// # Examples
///
/// This example writes a function that is generic over the element of a
/// tensor. It is compiled but not run:
///
/// ```no_run
/// use slango::{Tensor, TensorElement};
///
/// fn first<T: TensorElement>(tensor: &Tensor<T>) -> slango::Result<Option<T>> {
///     Ok(tensor.read()?.first().copied())
/// }
/// # let _ = first::<f32>;
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an element of a tensor",
    label = "not an element of a `Tensor`",
    note = "the elements are `f32`, `i32`, and `u32`, and a vector is one more dimension of the tensor, such as `[n, 3]` for `n` values of `float3`"
)]
pub trait TensorElement: Element + sealed::SealedTensorElement {}

impl sealed::SealedValue for bool {
    fn value_type() -> PlainType {
        scalar_type(Scalar::Bool)
    }

    fn write_scalars(&self, out: &mut Vec<[u8; 4]>) {
        out.push(u32::from(*self).to_le_bytes());
    }
}

impl Value for bool {}

impl sealed::SealedValue for i32 {
    fn value_type() -> PlainType {
        scalar_type(Scalar::Int32)
    }

    fn write_scalars(&self, out: &mut Vec<[u8; 4]>) {
        out.push(self.to_le_bytes());
    }
}

impl Value for i32 {}

impl sealed::SealedValue for u32 {
    fn value_type() -> PlainType {
        scalar_type(Scalar::Uint32)
    }

    fn write_scalars(&self, out: &mut Vec<[u8; 4]>) {
        out.push(self.to_le_bytes());
    }
}

impl Value for u32 {}

impl sealed::SealedValue for f32 {
    fn value_type() -> PlainType {
        scalar_type(Scalar::Float32)
    }

    fn write_scalars(&self, out: &mut Vec<[u8; 4]>) {
        out.push(self.to_le_bytes());
    }
}

impl Value for f32 {}

impl<T: Value, const N: usize> sealed::SealedValue for [T; N] {
    fn value_type() -> PlainType {
        let PlainType {
            scalar,
            dims: element,
        } = T::value_type();
        let mut dims = Vec::with_capacity(element.len().saturating_add(1));
        dims.push(N);
        dims.extend(element);
        PlainType { scalar, dims }
    }

    fn write_scalars(&self, out: &mut Vec<[u8; 4]>) {
        for element in self {
            element.write_scalars(out);
        }
    }
}

impl<T: Value, const N: usize> Value for [T; N] {}

impl SealedBufferElement for i32 {
    const STRIDE: usize = 4;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self::from_le_bytes(bytes.try_into().ok()?))
    }
}

impl BufferElement for i32 {}

impl sealed::SealedVertexElement for i32 {}

impl VertexElement for i32 {}

impl SealedElement for i32 {}

impl Element for i32 {}

impl sealed::SealedTensorElement for i32 {}

impl TensorElement for i32 {}

impl SealedBufferElement for u32 {
    const STRIDE: usize = 4;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self::from_le_bytes(bytes.try_into().ok()?))
    }
}

impl BufferElement for u32 {}

impl sealed::SealedVertexElement for u32 {}

impl VertexElement for u32 {}

impl SealedElement for u32 {}

impl Element for u32 {}

impl sealed::SealedTensorElement for u32 {}

impl TensorElement for u32 {}

impl SealedBufferElement for f32 {
    const STRIDE: usize = 4;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self::from_le_bytes(bytes.try_into().ok()?))
    }
}

impl BufferElement for f32 {}

impl sealed::SealedVertexElement for f32 {}

impl VertexElement for f32 {}

impl SealedElement for f32 {}

impl Element for f32 {}

impl sealed::SealedTensorElement for f32 {}

impl TensorElement for f32 {}

impl SealedBufferElement for [f32; 2] {
    const STRIDE: usize = 8;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [f32; 2] {}

impl sealed::SealedVertexElement for [f32; 2] {}

impl VertexElement for [f32; 2] {}

impl SealedBufferElement for [i32; 2] {
    const STRIDE: usize = 8;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [i32; 2] {}

impl sealed::SealedVertexElement for [i32; 2] {}

impl VertexElement for [i32; 2] {}

impl SealedBufferElement for [u32; 2] {
    const STRIDE: usize = 8;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [u32; 2] {}

impl sealed::SealedVertexElement for [u32; 2] {}

impl VertexElement for [u32; 2] {}

impl SealedBufferElement for [f32; 3] {
    const STRIDE: usize = 12;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [f32; 3] {}

impl sealed::SealedVertexElement for [f32; 3] {}

impl VertexElement for [f32; 3] {}

impl SealedBufferElement for [i32; 3] {
    const STRIDE: usize = 12;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [i32; 3] {}

impl sealed::SealedVertexElement for [i32; 3] {}

impl VertexElement for [i32; 3] {}

impl SealedBufferElement for [u32; 3] {
    const STRIDE: usize = 12;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [u32; 3] {}

impl sealed::SealedVertexElement for [u32; 3] {}

impl VertexElement for [u32; 3] {}

impl SealedBufferElement for [f32; 4] {
    const STRIDE: usize = 16;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [f32; 4] {}

impl sealed::SealedVertexElement for [f32; 4] {}

impl VertexElement for [f32; 4] {}

impl SealedElement for [f32; 4] {}

impl Element for [f32; 4] {}

impl SealedBufferElement for [i32; 4] {
    const STRIDE: usize = 16;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [i32; 4] {}

impl sealed::SealedVertexElement for [i32; 4] {}

impl VertexElement for [i32; 4] {}

impl SealedElement for [i32; 4] {}

impl Element for [i32; 4] {}

impl SealedBufferElement for [u32; 4] {
    const STRIDE: usize = 16;

    fn element_type() -> BufferElementType {
        BufferElementType::Plain(<Self as sealed::SealedValue>::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        write_vector(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        read_vector(bytes)
    }
}

impl BufferElement for [u32; 4] {}

impl sealed::SealedVertexElement for [u32; 4] {}

impl VertexElement for [u32; 4] {}

impl SealedElement for [u32; 4] {}

impl Element for [u32; 4] {}

impl<T: StructElement> SealedBufferElement for T {
    const STRIDE: usize = <T as StructElement>::STRIDE;

    fn element_type() -> BufferElementType {
        BufferElementType::Structure {
            name: T::SLANG_NAME,
            fields: T::FIELDS,
        }
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        StructElement::write_bytes(self, out);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        <T as StructElement>::read_bytes(bytes)
    }

    fn handles(&self, base: usize, out: &mut Vec<(usize, ResourceHandle)>) {
        StructElement::handles(self, base, out);
    }
}

impl<T: StructElement> BufferElement for T {}

impl<T: StructElement> SealedElement for T {}

impl<T: StructElement> Element for T {}

fn write_vector<S: SealedBufferElement, const N: usize>(vector: &[S; N], out: &mut Vec<u8>) {
    for scalar in vector {
        scalar.write_bytes(out);
    }
}

fn read_vector<S: SealedBufferElement + Copy + Default, const N: usize>(
    bytes: &[u8],
) -> Option<[S; N]> {
    if bytes.len() != N.checked_mul(S::STRIDE)? {
        return None;
    }
    let mut vector = [S::default(); N];
    for (slot, chunk) in vector.iter_mut().zip(bytes.chunks_exact(S::STRIDE)) {
        *slot = S::read_bytes(chunk)?;
    }
    Some(vector)
}

pub(crate) fn scalar_type(scalar: Scalar) -> PlainType {
    PlainType {
        scalar,
        dims: Vec::new(),
    }
}

/// Returns the bytes of `elements` as a buffer stores them.
pub(crate) fn bytes_of<T: BufferElement>(elements: &[T]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(elements.len() * T::STRIDE);
    for element in elements {
        element.write_bytes(&mut bytes);
    }
    bytes
}

/// Returns whether two element types are equal, also behind their handles.
///
/// It compares each pair of generated structs once, because many handles can
/// lead to one struct, and a struct can lead to itself.
pub(crate) fn same_type(left: &BufferElementType, right: &BufferElementType) -> bool {
    let mut met = HashSet::new();
    let mut open = vec![(left.clone(), right.clone())];
    while let Some(pair) = open.pop() {
        match pair {
            (
                BufferElementType::Structure { name, fields },
                BufferElementType::Structure {
                    name: other_name,
                    fields: others,
                },
            ) => {
                let pair = (fields.as_ptr().addr(), others.as_ptr().addr(), fields.len());
                if name != other_name
                    || (met.insert(pair) && !same_fields(fields, others, &mut open))
                {
                    return false;
                }
            }
            (
                BufferElementType::Handle(HandleValueType::Buffer {
                    read_write,
                    element,
                    stride,
                }),
                BufferElementType::Handle(HandleValueType::Buffer {
                    read_write: other_read_write,
                    element: other,
                    stride: other_stride,
                }),
            ) => {
                if read_write != other_read_write || stride != other_stride {
                    return false;
                }
                open.push((*element, *other));
            }
            (left, right) => {
                if left != right {
                    return false;
                }
            }
        }
    }
    true
}

/// Returns whether two generated structs have equal fields, apart from what
/// their handles lead to, and adds each pair of the Rust types of two handles
/// to `open`.
fn same_fields(
    fields: &[StructField],
    others: &[StructField],
    open: &mut Vec<(BufferElementType, BufferElementType)>,
) -> bool {
    fields.len() == others.len()
        && fields.iter().zip(others).all(|(field, other)| {
            let is_same_type = match (field.ty, other.ty) {
                (
                    StructFieldType::Handle(name, ty),
                    StructFieldType::Handle(other_name, other_ty),
                ) => {
                    open.push((ty.element_type(), other_ty.element_type()));
                    name == other_name
                }
                (ty, other_ty) => ty == other_ty,
            };
            is_same_type && field.name == other.name && field.offset == other.offset
        })
}

/// Returns whether an element of the type `ty` holds a handle.
pub(crate) fn holds_handles(ty: &BufferElementType) -> bool {
    match ty {
        BufferElementType::Plain(_) | BufferElementType::Arguments { .. } => false,
        BufferElementType::Structure { fields, .. } => fields
            .iter()
            .any(|field| matches!(field.ty, StructFieldType::Handle(..))),
        BufferElementType::Handle(_) => true,
    }
}

/// Returns each handle that `elements` hold, with its offset in their bytes.
pub(crate) fn handles_of<T: BufferElement>(elements: &[T]) -> Vec<(usize, ResourceHandle)> {
    let mut handles = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        element.handles(index * T::STRIDE, &mut handles);
    }
    handles
}

/// A value converted for a kernel: its Slang type and its scalars as bytes,
/// in the order of its indexes, the last index varying fastest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Marshalled {
    pub(crate) ty: PlainType,
    pub(crate) scalars: Vec<[u8; 4]>,
}

pub(crate) fn marshal<V: Value>(value: &V) -> Marshalled {
    let mut scalars = Vec::new();
    value.write_scalars(&mut scalars);
    Marshalled {
        ty: V::value_type(),
        scalars,
    }
}

/// Checks that a value of the Rust type `ty` matches the reflected plain
/// value at `path`, and fails with [`ErrorKind::InvalidArgument`] when its
/// scalar type or its structure differs.
pub(crate) fn check(path: &str, ty: &PlainType, plain: &PlainValue) -> Result<()> {
    if ty.scalar == plain.scalar && shape_matches(&plain.shape, &ty.dims) {
        return Ok(());
    }
    Err(
        Error::new(ErrorKind::InvalidArgument, SET).with_detail(format!(
            "the parameter `{path}` has the Slang type `{}`, and the value has the Rust type `{}`",
            slang_layout_type(plain.scalar, &plain.shape),
            plain_type_name(ty),
        )),
    )
}

/// Checks a value against the reflected plain value at `path` and writes
/// its scalars into `block`, the bytes of the uniform buffer or immediates
/// that hold the plain value, at their reflected offsets.
///
/// Each scalar takes the reflected size of the scalars of the plain value: 4
/// bytes, little-endian, or 1 byte, 0 or 1, for a `bool` that the target lays
/// out in one byte. No byte is written unless the value matches and every
/// scalar falls inside both the reflected size of the plain value and
/// `block`.
pub(crate) fn write(
    path: &str,
    value: &Marshalled,
    plain: &PlainValue,
    block: &mut [u8],
) -> Result<()> {
    check(path, &value.ty, plain)?;
    let width = plain.scalar_size;
    let mut offsets = Vec::with_capacity(value.scalars.len());
    let fits = scalar_offsets(&plain.shape, 0, width, &mut offsets).is_some()
        && offsets.iter().all(|offset| {
            offset
                .checked_add(width)
                .is_some_and(|end| end <= plain.size)
        });
    if !fits {
        return Err(outside(path, &format!("its {} bytes", plain.size)));
    }
    let ranges = offsets
        .iter()
        .map(|offset| {
            let start = usize::try_from(plain.offset.checked_add(*offset)?).ok()?;
            let end = start.checked_add(usize::try_from(width).ok()?)?;
            (end <= block.len()).then_some(start..end)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| outside(path, &format!("its block of {} bytes", block.len())))?;
    for (range, scalar) in ranges.into_iter().zip(&value.scalars) {
        let bytes = scalar.get(..range.len());
        if let (Some(slot), Some(bytes)) = (block.get_mut(range), bytes) {
            slot.copy_from_slice(bytes);
        }
    }
    Ok(())
}

fn outside(path: &str, what: &str) -> Error {
    Error::new(ErrorKind::UnsupportedParameter, SET).with_detail(format!(
        "the reflected layout of the parameter `{path}` places a scalar outside {what}"
    ))
}

/// Returns `None` when a buffer whose elements have the Rust type `ty` may
/// be bound to a structured buffer whose elements have the type `element`,
/// and otherwise the Slang name of `element`, such as `float4`.
///
/// A scalar or a vector of `bool`, `int`, `uint`, or `float` matches only
/// the Rust type of the same scalar type and number of components. A scalar
/// or a vector of another scalar type, such as `half2`, matches no Rust
/// type. A handle matches only the Rust handle of the same resource type. A
/// structure without a handle, or any other element type, matches every other
/// Rust type here, because the check of the stride covers it, and
/// [`field_mismatch`] then checks a generated struct field by field, and
/// [`arguments_mismatch`] the arguments of an indirect command.
///
/// `pointees` holds the element types that the handles in `element` lead to.
pub(crate) fn element_mismatch(
    ty: &BufferElementType,
    element: &ElementType,
    pointees: &[ElementType],
) -> Option<String> {
    Matcher::new(pointees).element_mismatch(ty, element)
}

/// Returns whether a field of `structure`, or of a structure inside it, is a
/// handle.
fn has_handle(structure: &Structure) -> bool {
    structure.fields.iter().any(|field| match &field.ty {
        FieldType::Handle(_) => true,
        FieldType::Structure(inner) => has_handle(inner),
        FieldType::Plain { .. } | FieldType::Other { .. } => false,
    })
}

/// Returns whether a handle of the Rust type `given` is one of the Slang type
/// `declared`, whose buffers have the element types `pointees`.
///
/// The elements of a buffer compare as those of a bound buffer do.
pub(crate) fn handle_matches(
    given: &HandleValueType,
    declared: &HandleType,
    pointees: &[ElementType],
) -> bool {
    Matcher::new(pointees).handle_matches(given, declared)
}

/// Returns how the fields of the generated struct `name`, whose fields are
/// `fields`, differ from those of `element`, the element type of a
/// parameter, or `None` when a buffer of the struct may be bound to it.
///
/// An element that is not a structure differs from every struct. Otherwise
/// the difference is the first field of either, in the order of the offsets,
/// whose path, offset, or type the other does not have. A plain field
/// matches only a field of the same Slang type, which has the same scalar
/// type, number of components, and array lengths, a handle matches only a
/// handle that [`handle_matches`] accepts, and a structure matches a
/// structure of any name, whose own fields follow it.
///
/// `pointees` holds the element types that the handles in `element` lead to.
pub(crate) fn field_mismatch(
    name: &str,
    fields: &[StructField],
    element: &ElementType,
    pointees: &[ElementType],
) -> Option<String> {
    Matcher::new(pointees).field_mismatch(name, fields, element)
}

/// The comparison of the Rust types of one argument with the Slang types of
/// its parameter.
struct Matcher<'l> {
    /// The element types that the handles of the parameter lead to.
    pointees: &'l [ElementType],
    /// The pairs of a generated struct, by the address and the number of its
    /// fields, and of a position in `pointees` that match, so that each is
    /// compared once, however many handles lead to it.
    same: HashSet<(usize, usize, usize)>,
}

impl<'l> Matcher<'l> {
    fn new(pointees: &'l [ElementType]) -> Self {
        Self {
            pointees,
            same: HashSet::new(),
        }
    }

    fn element_mismatch(
        &mut self,
        ty: &BufferElementType,
        element: &ElementType,
    ) -> Option<String> {
        match element {
            ElementType::Plain { scalar, components } => {
                let shape = if *components == 1 {
                    Shape::Scalar
                } else {
                    Shape::Vector {
                        length: *components,
                    }
                };
                let same = match ty {
                    BufferElementType::Plain(ty) => {
                        ty.scalar == *scalar && shape_matches(&shape, &ty.dims)
                    }
                    BufferElementType::Structure { .. }
                    | BufferElementType::Arguments { .. }
                    | BufferElementType::Handle(_) => false,
                };
                (!same).then(|| slang_layout_type(*scalar, &shape))
            }
            ElementType::OtherPlain { name } => Some(name.clone()),
            ElementType::Handle(declared) => {
                let same = matches!(ty, BufferElementType::Handle(given) if self.handle_matches(given, declared));
                (!same).then(|| slang_layout_handle(declared, self.pointees))
            }
            ElementType::Structure(structure) => {
                let differs = match ty {
                    BufferElementType::Plain(_) => has_handle(structure),
                    BufferElementType::Structure { .. } | BufferElementType::Arguments { .. } => {
                        false
                    }
                    BufferElementType::Handle(_) => true,
                };
                differs.then(|| structure.name.clone())
            }
            ElementType::Composite => {
                matches!(ty, BufferElementType::Handle(_)).then(|| COMPOSITE.to_owned())
            }
        }
    }

    fn handle_matches(&mut self, given: &HandleValueType, declared: &HandleType) -> bool {
        match (given, declared) {
            (
                HandleValueType::Buffer {
                    read_write,
                    element: given,
                    stride: given_stride,
                },
                HandleType::Buffer {
                    access,
                    stride,
                    pointee,
                },
            ) => {
                *read_write == (*access == Access::ReadWrite)
                    && u64::try_from(*given_stride).is_ok_and(|given| given == *stride)
                    && self.pointee_matches(given, *pointee)
            }
            (HandleValueType::Texture, HandleType::Texture)
            | (HandleValueType::Sampler, HandleType::Sampler)
            | (HandleValueType::AccelerationStructure, HandleType::AccelerationStructure) => true,
            (
                HandleValueType::Buffer { .. }
                | HandleValueType::Texture
                | HandleValueType::Sampler
                | HandleValueType::AccelerationStructure,
                _,
            ) => false,
        }
    }

    /// Returns whether the elements of the Rust type `given` match the type at
    /// the position `pointee` of the pointees.
    fn pointee_matches(&mut self, given: &BufferElementType, pointee: usize) -> bool {
        let element = __private::pointee(self.pointees, pointee);
        if self.element_mismatch(given, element).is_some() {
            return false;
        }
        let BufferElementType::Structure { name, fields } = given else {
            return true;
        };
        let pair = (fields.as_ptr().addr(), fields.len(), pointee);
        if self.same.contains(&pair) {
            return true;
        }
        let is_same = self.field_mismatch(name, fields, element).is_none();
        if is_same {
            self.same.insert(pair);
        }
        is_same
    }

    fn field_mismatch(
        &mut self,
        name: &str,
        fields: &[StructField],
        element: &ElementType,
    ) -> Option<String> {
        let ElementType::Structure(structure) = element else {
            return Some(format!(
                "has elements that are not a structure, and the bound buffer has elements of the Rust struct `{name}`"
            ));
        };
        let mut reflected = Vec::new();
        flatten(structure, "", 0, &mut reflected);
        let slang = &structure.name;
        let count = reflected.len().max(fields.len());
        (0..count).find_map(|index| match (reflected.get(index), fields.get(index)) {
            (Some(field), Some(given)) if given.name == field.path => {
                if !u64::try_from(given.offset).is_ok_and(|offset| offset == field.offset) {
                    return Some(format!(
                        "has elements of the structure `{slang}` with the field `{}` at byte {}, and the bound buffer has elements of the Rust struct `{name}` with that field at byte {}",
                        field.path, field.offset, given.offset
                    ));
                }
                let same = match (&field.ty, given.ty) {
                    (Leaf::Plain(reflected), StructFieldType::Plain(given)) => reflected == given,
                    (Leaf::Handle(declared), StructFieldType::Handle(_, given)) => {
                        matches!(given.element_type(), BufferElementType::Handle(given) if self.handle_matches(&given, declared))
                    }
                    (Leaf::Structure(_), StructFieldType::Structure(_)) => true,
                    _ => false,
                };
                (!same).then(|| {
                    let (declared, given) = (field.ty.describe(self.pointees), describe_given(given.ty));
                    let note = if declared == given {
                        " whose elements have another layout"
                    } else {
                        ""
                    };
                    format!(
                        "has elements of the structure `{slang}` with the field `{}` of {declared}, and the bound buffer has elements of the Rust struct `{name}` with that field of {given}{note}",
                        field.path
                    )
                })
            }
            (Some(field), _) => Some(format!(
                "has elements of the structure `{slang}` with the field `{}` at byte {}, and the bound buffer has elements of the Rust struct `{name}` without that field there",
                field.path, field.offset
            )),
            (None, Some(given)) => Some(format!(
                "has elements of the structure `{slang}`, and the bound buffer has elements of the Rust struct `{name}` with the field `{}` at byte {}, which the structure lacks",
                given.name, given.offset
            )),
            (None, None) => None,
        })
    }
}

/// Returns how the scalars of the arguments of an indirect command, whose Rust
/// type is `name` and whose scalars are `scalars`, differ from `element`, the
/// element type of a parameter, or `None` when a buffer of the arguments may
/// be bound to it.
///
/// An element that is not a structure differs from every type of arguments.
/// Otherwise the difference is the first scalar at whose offset the structure
/// has no scalar of the same type. The names and the nesting of the fields do
/// not matter, so a vector can stand for several scalars.
pub(crate) fn arguments_mismatch(
    name: &str,
    scalars: &[Scalar],
    element: &ElementType,
) -> Option<String> {
    let ElementType::Structure(structure) = element else {
        return Some(format!(
            "has elements that are not a structure, and the bound buffer has elements of the Rust type `{name}`"
        ));
    };
    (0..).step_by(4).zip(scalars).find_map(|(offset, &scalar)| {
        (!holds_scalar(structure, offset, scalar)).then(|| {
            format!(
                "has elements of the structure `{}` without a value of the Slang type `{}` at byte {offset}, where the bound buffer of the Rust type `{name}` holds one",
                structure.name,
                slang_layout_type(scalar, &Shape::Scalar)
            )
        })
    })
}

/// Returns whether `structure` holds a scalar of 32 bits of the type `scalar`
/// at the byte `offset`, in one of its fields or of the structures in it.
fn holds_scalar(structure: &Structure, offset: u64, scalar: Scalar) -> bool {
    structure.fields.iter().any(|field| match &field.ty {
        FieldType::Plain {
            scalar: given,
            shape,
        } => {
            let mut offsets = Vec::new();
            *given == scalar
                && scalar_offsets(shape, field.offset, 4, &mut offsets).is_some()
                && offsets.contains(&offset)
        }
        FieldType::Structure(inner) => offset
            .checked_sub(field.offset)
            .is_some_and(|within| holds_scalar(inner, within, scalar)),
        FieldType::Handle(_) | FieldType::Other { .. } => false,
    })
}

/// A field of a reflected structure, by its path and its offset from the
/// start of the outermost structure.
struct Flat<'s> {
    path: String,
    offset: u64,
    ty: Leaf<'s>,
}

/// The type of a [`Flat`] field.
enum Leaf<'s> {
    /// A plain value, with the name of its Slang type.
    Plain(String),
    /// A structure, with its Slang name.
    Structure(String),
    Handle(&'s HandleType),
    /// Any other type, which no generated struct holds, with its Slang name.
    Other(String),
}

impl Leaf<'_> {
    fn describe(&self, pointees: &[ElementType]) -> String {
        match self {
            Self::Plain(name) | Self::Other(name) => format!("the Slang type `{name}`"),
            Self::Handle(handle) => {
                format!("the Slang type `{}`", slang_layout_handle(handle, pointees))
            }
            Self::Structure(name) => format!("the structure `{name}`"),
        }
    }
}

fn describe_given(ty: StructFieldType) -> String {
    match ty {
        StructFieldType::Plain(name) | StructFieldType::Handle(name, _) => {
            format!("the Slang type `{name}`")
        }
        StructFieldType::Structure(name) => format!("the structure `{name}`"),
    }
}

/// Appends every field of `structure`, which starts at `base` under the path
/// `prefix`, with each field of a nested structure after the field that
/// holds it.
fn flatten<'s>(structure: &'s Structure, prefix: &str, base: u64, out: &mut Vec<Flat<'s>>) {
    for field in &structure.fields {
        let path = if prefix.is_empty() {
            field.name.clone()
        } else {
            format!("{prefix}.{}", field.name)
        };
        let offset = base.saturating_add(field.offset);
        let ty = match &field.ty {
            FieldType::Plain { scalar, shape } => Leaf::Plain(slang_layout_type(*scalar, shape)),
            FieldType::Structure(inner) => Leaf::Structure(inner.name.clone()),
            FieldType::Handle(handle) => Leaf::Handle(handle),
            FieldType::Other { name } => Leaf::Other(name.clone()),
        };
        out.push(Flat {
            path: path.clone(),
            offset,
            ty,
        });
        if let FieldType::Structure(inner) = &field.ty {
            flatten(inner, &path, offset, out);
        }
    }
}

fn shape_matches(shape: &Shape, dims: &[usize]) -> bool {
    let same = |length: u64, dim: usize| u64::try_from(dim).is_ok_and(|dim| dim == length);
    match shape {
        Shape::Scalar => dims.is_empty(),
        Shape::Vector { length } => matches!(dims, [n] if same(u64::from(*length), *n)),
        Shape::Matrix { rows, columns, .. } => {
            matches!(dims, [r, c] if same(u64::from(*rows), *r) && same(u64::from(*columns), *c))
        }
        Shape::Array {
            length, element, ..
        } => match dims.split_first() {
            Some((first, rest)) => same(*length, *first) && shape_matches(element, rest),
            None => false,
        },
    }
}

/// Appends the byte offset of each scalar of a value of `shape` that starts
/// at `base`, whose scalars take `width` bytes each, in the order of its
/// indexes, the last index varying fastest, and returns `None` when an offset
/// overflows.
///
/// A matrix is a sequence of rows, each a vector of its columns, because
/// the session of a load keeps Slang's default row-major layout, in which
/// the rows of a Slang matrix are its contiguous vectors. Its rows are the
/// row stride that reflection reports apart, which depends on the target
/// and the layout: 16 bytes in a uniform buffer of SPIR-V, the size of a row
/// rounded up to 8 or 16 bytes in the immediates, and the size of a row in
/// a scalar layout. The last row is not always padded to the stride, so the
/// stride cannot be derived from the size of the matrix.
fn scalar_offsets(shape: &Shape, base: u64, width: u64, out: &mut Vec<u64>) -> Option<()> {
    match shape {
        Shape::Scalar => out.push(base),
        Shape::Vector { length } => {
            for index in 0..u64::from(*length) {
                out.push(base.checked_add(index.checked_mul(width)?)?);
            }
        }
        Shape::Matrix {
            rows,
            columns,
            row_stride,
        } => {
            for row in 0..u64::from(*rows) {
                let row_base = base.checked_add(row.checked_mul(*row_stride)?)?;
                for column in 0..u64::from(*columns) {
                    out.push(row_base.checked_add(column.checked_mul(width)?)?);
                }
            }
        }
        Shape::Array {
            length,
            stride,
            element,
        } => {
            for index in 0..*length {
                let element_base = base.checked_add(index.checked_mul(*stride)?)?;
                scalar_offsets(element, element_base, width, out)?;
            }
        }
    }
    Some(())
}

fn rust_scalar_name(scalar: Scalar) -> &'static str {
    match scalar {
        Scalar::Bool => "bool",
        Scalar::Int32 => "i32",
        Scalar::Uint32 => "u32",
        Scalar::Float32 => "f32",
    }
}

/// Returns the Rust name of a value type, such as `[[f32; 3]; 2]`, or the
/// Slang name of the structure of a generated struct.
pub(crate) fn rust_type_name(ty: &BufferElementType) -> String {
    match ty {
        BufferElementType::Plain(ty) => plain_type_name(ty),
        BufferElementType::Structure { name, .. } | BufferElementType::Arguments { name, .. } => {
            (*name).to_owned()
        }
        BufferElementType::Handle(ty) => handle_type_name(ty),
    }
}

/// Returns the name of the Rust type of a handle, such as
/// `BufferHandle<f32>`.
pub(crate) fn handle_type_name(ty: &HandleValueType) -> String {
    match ty {
        HandleValueType::Buffer {
            read_write,
            element,
            ..
        } => {
            let name = if *read_write {
                "RwBufferHandle"
            } else {
                "BufferHandle"
            };
            format!("{name}<{}>", rust_type_name(element))
        }
        HandleValueType::Texture => "TextureHandle".to_owned(),
        HandleValueType::Sampler => "SamplerHandle".to_owned(),
        HandleValueType::AccelerationStructure => "TlasHandle".to_owned(),
    }
}

/// Returns the name of the Rust type of a plain value, such as `[f32; 3]`.
pub(crate) fn plain_type_name(ty: &PlainType) -> String {
    ty.dims
        .iter()
        .rev()
        .fold(rust_scalar_name(ty.scalar).to_owned(), |inner, dim| {
            format!("[{inner}; {dim}]")
        })
}

#[cfg(test)]
mod tests;
