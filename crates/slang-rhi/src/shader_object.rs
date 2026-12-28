use std::cell::RefCell;
use std::ffi::c_void;
use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;
use std::ptr::{self, NonNull};

use slang_compiler_sys::SlangImageFormat;
use slang_rhi_sys::{
    Binding, Binding_anon0, BindingType, BufferRange, IAccelerationStructure, IBuffer, IDevice,
    IResource, ISampler, IShaderObject, ITexture, ITextureView,
};

use crate::acceleration::{AccelerationStructure, Recording, Retained};
use crate::buffer::{Buffer, BufferUsage, Region, check_region};
use crate::buffer_handles::{HandleRecord, Reading};
use crate::device::DeviceType;
use crate::error::{self, Error, Operation, Result};
use crate::format::{Format, TexelKind};
use crate::guard;
use crate::lookup::{AddressAt, ElementLayout, Held, Pointee};
use crate::owned::Owned;
use crate::parameters::{ObjectRecord, Parameters, Record, Spot};
use crate::ray_tracing::RayTracingPipelineFlags;
use crate::resource_table::{Access, DescriptorHandle};
use crate::sampler::{Sampler, SamplerKind};
use crate::texture::{Texture, TextureDimension, TextureUsage};
use crate::texture_access::{PassTextures, Subresources, TextureAccess};
use crate::texture_view::TextureView;

/// The record of the textures that the successful binds of one render pass left
/// bound on their shader objects. Each draw reports the conflicts between them.
pub(crate) type TextureRecord = RefCell<PassTextures>;

/// The pass that a shader object belongs to, with what the pass records of
/// the bindings of its shader objects.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Pass<'p> {
    /// A compute pass, with the recording of its command encoder, which keeps
    /// the acceleration structures that its shader objects bind, and whether
    /// the device offers ray queries.
    Compute {
        recording: &'p RefCell<Recording>,
        ray_queries: bool,
    },
    /// A render pass, with the record of the textures that its binds left bound
    /// and the recording of its command encoder.
    Render {
        textures: &'p TextureRecord,
        recording: &'p RefCell<Recording>,
    },
    /// A ray tracing pass, with the recording of its command encoder, which
    /// keeps the acceleration structures that its shader objects bind, and
    /// the flags of the pipeline that its objects belong to.
    RayTracing {
        recording: &'p RefCell<Recording>,
        flags: RayTracingPipelineFlags,
    },
}

impl<'p> Pass<'p> {
    /// Returns the recording of the command encoder of the pass, which keeps
    /// what the shader objects of the pass name until the submission.
    pub(crate) fn recording(self) -> &'p RefCell<Recording> {
        match self {
            Self::Compute { recording, .. }
            | Self::Render { recording, .. }
            | Self::RayTracing { recording, .. } => recording,
        }
    }

    /// Returns the flags of the ray tracing pipeline that traces the
    /// structures that a shader object of the pass binds, or `None` in a pass
    /// without one.
    fn pipeline_flags(self) -> Option<RayTracingPipelineFlags> {
        match self {
            Self::RayTracing { flags, .. } => Some(flags),
            Self::Compute { .. } | Self::Render { .. } => None,
        }
    }
}

/// The position of a parameter in a shader object.
///
/// A shader object holds the values of the parameters of a shader program.
/// Its uniform data is a block of bytes, and its resources, such as buffers,
/// sit in binding ranges, each of which holds an array of bindings. An offset
/// names a byte position in the uniform data, a binding range, and a position
/// in the array of that range, and it records how many bytes of uniform data
/// and how many binding ranges its parameter has. Get one from
/// [`ShaderObject::offset_of`], and pass it to one of these methods:
///
/// - [`ShaderObject::set_data`] writes plain values.
/// - [`ShaderObject::set_buffer_address`] writes the address of a buffer into
///   a pointer.
/// - [`ShaderObject::set_descriptor_handle`] writes the handle of an entry of
///   a resource table.
/// - [`ShaderObject::set_buffer`], [`ShaderObject::set_texture`],
///   [`ShaderObject::set_sampler`], and
///   [`ShaderObject::set_acceleration_structure`] bind a resource.
/// - [`ShaderObject::object`] returns the object of a `ConstantBuffer`, a
///   `cbuffer`, or a `ParameterBlock`.
///
/// Only [`ShaderObject::offset_of`] creates an offset, and only the position
/// in the array of bindings can change, through
/// [`ShaderOffset::with_binding_array_index`], so that an offset always
/// describes a parameter that the layout of the program declares.
///
/// Use an offset only on the object that returned it, or on another object of
/// the same parameters. An object of other parameters checks the offset
/// against its own layout, and either refuses it or sets the parameter that
/// it has at that place.
///
/// # Examples
///
/// This example binds a buffer to the third element of an array of buffers
/// that a kernel declares as `RWStructuredBuffer<float> values[4];`:
///
/// ```
/// use slang_rhi::{Buffer, ShaderObject};
///
/// fn bind_third(root: &mut ShaderObject<'_>, buffer: &Buffer) -> slang_rhi::Result<()> {
///     let offset = root.offset_of("values")?;
///     root.set_buffer(offset.with_binding_array_index(2), buffer)
/// }
/// # let _ = bind_third;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ShaderOffset {
    uniform_offset: u32,
    uniform_size: u32,
    binding_range_index: u32,
    binding_range_count: u32,
    binding_array_index: u32,
    is_array: bool,
}

impl ShaderOffset {
    pub(crate) fn new(
        uniform_offset: u32,
        uniform_size: u32,
        binding_range_index: u32,
        binding_range_count: u32,
    ) -> Self {
        Self {
            uniform_offset,
            uniform_size,
            binding_range_index,
            binding_range_count,
            binding_array_index: 0,
            is_array: false,
        }
    }

    /// Returns the offset with the note whether its parameter is an array,
    /// whose elements have no path.
    pub(crate) fn array(self, is_array: bool) -> Self {
        Self { is_array, ..self }
    }

    /// Returns the offset in the object of this field of the structure at
    /// `outer`, or `None` when a sum does not fit a `u32`.
    pub(crate) fn within(self, outer: Self) -> Option<Self> {
        Some(Self {
            uniform_offset: outer.uniform_offset.checked_add(self.uniform_offset)?,
            binding_range_index: outer
                .binding_range_index
                .checked_add(self.binding_range_index)?,
            ..self
        })
    }

    /// Returns the byte offset of the parameter in the uniform data of the
    /// object.
    ///
    /// The offset is 0 for a parameter without uniform data, such as a
    /// buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`ShaderOffset::uniform_size`].
    #[must_use]
    pub fn uniform_offset(&self) -> u32 {
        self.uniform_offset
    }

    /// Returns the number of bytes of uniform data of the parameter, which is
    /// 0 for a parameter that holds only resources, such as a buffer, a
    /// `ConstantBuffer`, or a `ParameterBlock`.
    ///
    /// # Examples
    ///
    /// This example writes a value only when it fits the uniform data of the
    /// parameter:
    ///
    /// ```
    /// use slang_rhi::{ShaderObject, ShaderOffset};
    ///
    /// fn write(
    ///     root: &mut ShaderObject<'_>,
    ///     offset: ShaderOffset,
    ///     bytes: &[u8],
    /// ) -> slang_rhi::Result<bool> {
    ///     if usize::try_from(offset.uniform_size()).is_ok_and(|size| bytes.len() <= size) {
    ///         println!("writing at the byte {}", offset.uniform_offset());
    ///         root.set_data(offset, bytes)?;
    ///         return Ok(true);
    ///     }
    ///     Ok(false)
    /// }
    /// # let _ = write;
    /// ```
    #[must_use]
    pub fn uniform_size(&self) -> u32 {
        self.uniform_size
    }

    /// Returns the index of the first binding range of the parameter.
    ///
    /// # Examples
    ///
    /// See the example of [`ShaderOffset::with_binding_array_index`].
    #[must_use]
    pub fn binding_range_index(&self) -> u32 {
        self.binding_range_index
    }

    /// Returns the position in the array of bindings of the binding range,
    /// which is 0 for an offset that [`ShaderObject::offset_of`] returned.
    ///
    /// # Examples
    ///
    /// See the example of [`ShaderOffset::with_binding_array_index`].
    #[must_use]
    pub fn binding_array_index(&self) -> u32 {
        self.binding_array_index
    }

    /// Returns a copy at the position `index` in the array of bindings of the
    /// binding range, for a parameter that is an array of resources.
    ///
    /// In an array of arrays, the position counts through the elements of the
    /// innermost array first. [`ShaderOffset::uniform_offset`] stays that of
    /// the first element, also on a CUDA device and on the CPU device, where
    /// each element has uniform data of its own.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::ShaderObject;
    ///
    /// fn last(root: &ShaderObject<'_>) -> slang_rhi::Result<()> {
    ///     let offset = root.offset_of("values")?;
    ///     let last = offset.with_binding_array_index(3);
    ///     assert_eq!(last.binding_range_index(), offset.binding_range_index());
    ///     assert_eq!(last.binding_array_index(), 3);
    ///     Ok(())
    /// }
    /// # let _ = last;
    /// ```
    #[must_use]
    pub fn with_binding_array_index(self, index: u32) -> Self {
        Self {
            binding_array_index: index,
            ..self
        }
    }
}

/// What a binding range takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RangeKind {
    /// A raw buffer that shaders only read, such as a `StructuredBuffer`.
    ReadOnlyBuffer,
    /// A raw buffer that shaders read and write, such as a
    /// `RWStructuredBuffer`.
    MutableBuffer,
    /// A typed buffer, such as an `RWBuffer<float>`, which needs a buffer
    /// with a format.
    TypedBuffer,
    /// The objects of a `ConstantBuffer`, a `cbuffer`, or a `ParameterBlock`,
    /// which hold the fields of the parameter.
    SubObject,
    /// A texture that shaders only read, such as a `Texture2D`, of this
    /// type.
    ReadOnlyTexture(TextureType),
    /// A texture that shaders read and write, such as a `RWTexture2D`, of
    /// this type.
    MutableTexture(TextureType),
    /// A sampler, such as a `SamplerState`, or with `comparison` a
    /// `SamplerComparisonState`.
    Sampler {
        /// Whether the range takes comparison samplers.
        comparison: bool,
    },
    /// A texture combined with a sampler, such as a `Sampler2D`.
    CombinedTextureSampler,
    /// A top-level acceleration structure, such as a
    /// `RaytracingAccelerationStructure`.
    AccelerationStructure,
    /// Anything else, such as a push-constant buffer.
    Other,
}

/// What the reflection of a texture parameter says about the textures that
/// it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextureType {
    /// The shape of the textures, or `None` for a shape that this crate does
    /// not create, such as one with several samples.
    pub(crate) dimension: Option<TextureDimension>,
    /// The kind of the elements that a shader reads from the texture, or
    /// `None` for elements that no format of this crate gives.
    pub(crate) kind: Option<TexelKind>,
    /// The format that the code of the shader gives the texture, from a
    /// declaration or from elements that are `unorm` or `snorm`, or the
    /// unknown format when it gives none, or `None` when the reflection does
    /// not tell.
    ///
    /// The lookup asks for it only for a texture that a shader writes and for
    /// one whose elements are integers, because no check uses the format of
    /// another one. It gives the unknown format for the others.
    pub(crate) declared: Option<SlangImageFormat>,
}

impl TextureType {
    /// The type of a parameter that takes no texture of this crate.
    pub(crate) const UNKNOWN: Self = Self {
        dimension: None,
        kind: None,
        declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_unknown),
    };
}

/// What the layout of a shader object says about one binding range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BindingRange {
    /// The number of bindings in the range, which Slang reports as negative
    /// for an array without a fixed size.
    pub(crate) binding_count: isize,
    /// What the range takes.
    pub(crate) kind: RangeKind,
    /// The byte offset in the uniform data of the object of the binding that
    /// the caller asked for, by the layout of the object, or `None` when the
    /// layout gives none. slang-rhi reads it only on a device that keeps the
    /// address or a handle of a resource in the uniform data.
    pub(crate) uniform_offset: Option<u32>,
}

/// Checks that `offset` names a parameter with uniform data, and that `len`
/// bytes at its uniform offset lie inside both the uniform data of the
/// parameter and the uniform data of `uniform_size` bytes of the object.
fn check_data(
    operation: Operation,
    offset: ShaderOffset,
    len: usize,
    uniform_size: usize,
) -> Result<()> {
    if offset.uniform_size == 0 {
        return Err(Error::invalid(
            operation,
            "the parameter has no uniform data, as a buffer, a ConstantBuffer, or a ParameterBlock has none",
        ));
    }
    if usize::try_from(offset.uniform_size).map_or(true, |size| len > size) {
        return Err(Error::invalid(
            operation,
            format!(
                "{len} bytes do not fit the {} bytes of uniform data of the parameter",
                offset.uniform_size
            ),
        ));
    }
    let start = usize::try_from(offset.uniform_offset).ok();
    let end = start.and_then(|start| start.checked_add(len));
    match end {
        Some(end) if end <= uniform_size => Ok(()),
        _ => Err(Error::invalid(
            operation,
            format!(
                "{len} bytes at the offset {} do not fit the {uniform_size} bytes of uniform data of the object",
                offset.uniform_offset
            ),
        )),
    }
}

/// Returns the bytes of the uniform data of an object that the first `len`
/// bytes of the parameter of `offset` take, up to its last byte.
fn uniform_range(offset: ShaderOffset, len: usize) -> Range<usize> {
    let bytes = |number: u32| usize::try_from(number).unwrap_or(usize::MAX);
    let start = bytes(offset.uniform_offset);
    start..start.saturating_add(len.min(bytes(offset.uniform_size)))
}

/// Checks that no byte that a program writes as plain data belongs to
/// `address`, the first value among them that holds an address, or `None`
/// when they hold plain numbers only.
fn check_plain(address: Option<AddressAt>) -> Result<()> {
    let Some(AddressAt { offset, held, .. }) = address else {
        return Ok(());
    };
    let covered = match held {
        Held::Pointer(_) => format!(
            "the pointer at the offset {offset} of the object, which only the address of a buffer sets"
        ),
        Held::Resource => {
            format!("the resource at the offset {offset} of the object, which only a binding sets")
        }
        Held::Undescribed => format!(
            "a value at the offset {offset} of the object that Slang does not describe and no call sets, so declare a buffer or a pointer instead"
        ),
    };
    Err(Error::invalid(
        Operation::SetData,
        format!("the bytes cover {covered}"),
    ))
}

/// The size in bytes of a pointer in the uniform data of a shader.
const POINTER_SIZE: u32 = 8;

/// Checks that a shader object of the device `device` can take an address of
/// the buffer of `region`, a buffer of a device of the type `device_type`,
/// in the parameter of `offset`, where `address` is the first value of the
/// object that holds an address in the bytes of the parameter, and returns
/// what the pointer points to.
fn check_buffer_address(
    offset: ShaderOffset,
    address: Option<AddressAt>,
    device: NonNull<IDevice>,
    (region, device_type): (&Region, DeviceType),
) -> Result<Pointee> {
    let operation = Operation::SetBufferAddress;
    check_region(
        region,
        device,
        BufferUsage::UNORDERED_ACCESS,
        "the buffer",
        operation,
    )?;
    if device_type == DeviceType::D3d12 {
        return Err(Error::unsupported(
            operation,
            "Slang compiles no pointers for Direct3D 12",
        ));
    }
    match address {
        Some(AddressAt {
            offset: at,
            held: Held::Pointer(pointee),
            in_array: false,
        }) if offset.uniform_size == POINTER_SIZE
            && u32::try_from(at) == Ok(offset.uniform_offset) =>
        {
            Ok(pointee)
        }
        _ => Err(Error::invalid(
            operation,
            format!(
                "the {} bytes of uniform data at the offset {} of the object are not a pointer",
                offset.uniform_size, offset.uniform_offset
            ),
        )),
    }
}

/// Returns the address `byte_offset` bytes into a buffer of `size` bytes at
/// `address`, which is 0 when slang-rhi has none for the buffer, after the
/// checks that a value of `pointee` has a known size and fits the rest of the
/// buffer and that the result is a multiple of its alignment.
fn address_in_buffer(address: u64, size: u64, byte_offset: u64, pointee: Pointee) -> Result<u64> {
    let operation = Operation::SetBufferAddress;
    if address == 0 {
        return Err(Error::unsupported(
            operation,
            "slang-rhi has no device address of the buffer",
        ));
    }
    let Some(value) = pointee.size else {
        return Err(Error::unsupported(
            operation,
            "Slang does not know the size of the values of the pointer, because the length of an array in them is computed from a constant that the link gives",
        ));
    };
    if byte_offset.checked_add(value).is_none_or(|end| end > size) {
        return Err(Error::invalid(
            operation,
            format!(
                "a value of {value} bytes at the byte offset {byte_offset} does not fit the {size} bytes of the buffer"
            ),
        ));
    }
    let place = address + byte_offset;
    if !place.is_multiple_of(pointee.alignment) {
        return Err(Error::invalid(
            operation,
            format!(
                "the byte offset {byte_offset} gives an address that is not a multiple of {}, the alignment of the values of the pointer",
                pointee.alignment
            ),
        ));
    }
    Ok(place)
}

/// Returns what the range of `offset` takes and the native offset of the
/// binding, after the checks that the parameter has exactly one binding
/// range, that the object has a range at its binding range index, and that
/// the array index is below the binding count of that range, where `range` is
/// the range at that index, or `None` when the object has no range there.
///
/// The byte offset of the native offset comes from the layout of the object
/// and never from `offset`, because the CPU and CUDA devices write the
/// address of the resource there without a check, and `offset` can come from
/// an object with another layout.
fn existing_range(
    offset: ShaderOffset,
    range: Option<BindingRange>,
    operation: Operation,
) -> Result<(RangeKind, slang_rhi_sys::ShaderOffset)> {
    let invalid = |detail: String| Err(Error::invalid(operation, detail));
    if offset.binding_range_count == 0 {
        return invalid(String::from("the parameter has no binding range"));
    }
    if offset.binding_range_count > 1 && offset.is_array {
        return invalid(format!(
            "the parameter is an array whose elements hold several resources, with {} binding ranges, and an element of an array has no path, so declare an array of its own for each resource",
            offset.binding_range_count
        ));
    }
    if offset.binding_range_count > 1 {
        return invalid(format!(
            "the parameter is a structure of several resources, with {} binding ranges, so set each of its fields by the path of the field",
            offset.binding_range_count
        ));
    }
    let Some(range) = range else {
        return invalid(format!(
            "the object has no binding range {}",
            offset.binding_range_index
        ));
    };
    if isize::try_from(offset.binding_array_index)
        .map_or(true, |index| index >= range.binding_count)
    {
        return invalid(format!(
            "the binding range {} has no binding {}",
            offset.binding_range_index, offset.binding_array_index
        ));
    }
    let Some(uniform_offset) = range.uniform_offset else {
        return invalid(format!(
            "the layout of the object gives no place for the binding {} of the binding range {}",
            offset.binding_array_index, offset.binding_range_index
        ));
    };
    let place = slang_rhi_sys::ShaderOffset {
        uniformOffset: uniform_offset,
        bindingRangeIndex: offset.binding_range_index,
        bindingArrayIndex: offset.binding_array_index,
    };
    Ok((range.kind, place))
}

/// Returns the native offset of the binding that `offset` names, after the
/// checks that it is an existing binding of a range that takes a
/// raw buffer, and that a buffer with the uses `usage` suits the access of
/// that range, where `range` is the range at its binding range index, or
/// `None` when the object has no range there.
fn check_buffer_binding(
    offset: ShaderOffset,
    range: Option<BindingRange>,
    usage: BufferUsage,
) -> Result<slang_rhi_sys::ShaderOffset> {
    let invalid = |detail: String| Err(Error::invalid(Operation::SetBuffer, detail));
    let (kind, place) = existing_range(offset, range, Operation::SetBuffer)?;
    match kind {
        RangeKind::MutableBuffer if !usage.contains(BufferUsage::UNORDERED_ACCESS) => invalid(
            String::from("a buffer that the kernel writes needs the use UNORDERED_ACCESS"),
        ),
        RangeKind::ReadOnlyBuffer
            if !usage.intersects(BufferUsage::SHADER_RESOURCE | BufferUsage::UNORDERED_ACCESS) =>
        {
            invalid(String::from(
                "a buffer that the kernel reads needs the use SHADER_RESOURCE or UNORDERED_ACCESS",
            ))
        }
        RangeKind::MutableBuffer | RangeKind::ReadOnlyBuffer => Ok(place),
        RangeKind::TypedBuffer => invalid(format!(
            "the binding range {} is a typed buffer, which needs a buffer with a format, and this crate creates no buffer with a format",
            offset.binding_range_index
        )),
        RangeKind::SubObject => invalid(format!(
            "the binding range {} holds the object of a ConstantBuffer or a ParameterBlock, not a buffer",
            offset.binding_range_index
        )),
        RangeKind::ReadOnlyTexture(_)
        | RangeKind::MutableTexture(_)
        | RangeKind::Sampler { .. }
        | RangeKind::CombinedTextureSampler
        | RangeKind::AccelerationStructure
        | RangeKind::Other => invalid(format!(
            "the binding range {} does not take a buffer",
            offset.binding_range_index
        )),
    }
}

/// Returns the native offset of the binding that `offset` names, after the
/// checks that it is an existing binding of a range of the objects
/// of a `ConstantBuffer`, a `cbuffer`, or a `ParameterBlock`, where `range`
/// is the range at its binding range index, or `None` when the object has no
/// range there.
fn check_object(
    offset: ShaderOffset,
    range: Option<BindingRange>,
) -> Result<slang_rhi_sys::ShaderOffset> {
    let (kind, place) = existing_range(offset, range, Operation::GetObject)?;
    match kind {
        RangeKind::SubObject => Ok(place),
        RangeKind::ReadOnlyBuffer
        | RangeKind::MutableBuffer
        | RangeKind::TypedBuffer
        | RangeKind::ReadOnlyTexture(_)
        | RangeKind::MutableTexture(_)
        | RangeKind::Sampler { .. }
        | RangeKind::CombinedTextureSampler
        | RangeKind::AccelerationStructure
        | RangeKind::Other => Err(Error::invalid(
            Operation::GetObject,
            format!(
                "the binding range {} is not the object of a ConstantBuffer or a ParameterBlock",
                offset.binding_range_index
            ),
        )),
    }
}

/// Returns the binding of the whole of a buffer, which names the buffer as
/// its one resource.
fn buffer_binding(buffer: NonNull<IBuffer>) -> Binding {
    Binding {
        r#type: BindingType::Buffer,
        resource: buffer.as_ptr().cast::<IResource>(),
        resource2: ptr::null_mut(),
        anon0: Binding_anon0 {
            bufferRange: BufferRange {
                offset: 0,
                size: u64::MAX,
            },
        },
    }
}

/// Returns the native offset of the binding that `offset` names and whether
/// the shader can write the texture through it, after the checks that it is an
/// existing binding of a range that takes a texture, and that `texture` suits
/// the type and the access of that range, where `range` is the range at its
/// binding range index, or `None` when the object has no range there.
fn check_texture_binding(
    offset: ShaderOffset,
    range: Option<BindingRange>,
    texture: &BoundTexture,
    name: &dyn Fn() -> Option<String>,
) -> Result<(slang_rhi_sys::ShaderOffset, bool)> {
    let invalid = |detail: String| Err(Error::invalid(Operation::SetTexture, detail));
    let (kind, place) = existing_range(offset, range, Operation::SetTexture)?;
    let check_type = |declared| {
        check_texture_type(
            declared,
            (texture.dimension, texture.format),
            &format_args!(
                "the binding range {} takes a texture",
                offset.binding_range_index
            ),
            Operation::SetTexture,
        )
    };
    match kind {
        RangeKind::ReadOnlyTexture(declared) => {
            check_type(declared)?;
            check_readable_texture(texture.usage, Operation::SetTexture)?;
            if texture.format.is_integer() {
                check_declared_format(declared.declared, texture.format, name)?;
            }
            Ok((place, false))
        }
        RangeKind::MutableTexture(declared) => {
            check_type(declared)?;
            check_mutable_texture(
                texture.usage,
                texture.dimension,
                texture.range,
                Operation::SetTexture,
            )?;
            check_declared_format(declared.declared, texture.format, name)?;
            Ok((place, true))
        }
        RangeKind::CombinedTextureSampler => invalid(format!(
            "the binding range {} is a texture combined with a sampler, which this crate does not bind",
            offset.binding_range_index
        )),
        RangeKind::ReadOnlyBuffer
        | RangeKind::MutableBuffer
        | RangeKind::TypedBuffer
        | RangeKind::SubObject
        | RangeKind::Sampler { .. }
        | RangeKind::AccelerationStructure
        | RangeKind::Other => invalid(format!(
            "the binding range {} does not take a texture",
            offset.binding_range_index
        )),
    }
}

/// Checks that a texture of the shape `dimension` and the format `format` has the
/// shape and the kind of elements of `declared`, the type of a parameter that
/// `takes` a texture, as in "the binding range 0 takes a texture".
pub(crate) fn check_texture_type(
    declared: TextureType,
    (dimension, format): (TextureDimension, Format),
    takes: &dyn fmt::Display,
    operation: Operation,
) -> Result<()> {
    if declared.dimension != Some(dimension) {
        return Err(Error::invalid(
            operation,
            match declared.dimension {
                Some(declared) => format!(
                    "{takes} of the shape {declared:?}, and the texture has the shape {dimension:?}"
                ),
                None => format!("{takes} of a shape that this crate does not create"),
            },
        ));
    }
    let kind = format.kind();
    if declared.kind != Some(kind) {
        return Err(Error::invalid(
            operation,
            match declared.kind {
                Some(declared) => format!(
                    "{takes} whose elements are {}, and a shader reads the format {format:?} as {}",
                    declared.phrase(),
                    kind.phrase()
                ),
                None => format!(
                    "{takes} whose elements are neither floating-point numbers of 16 or 32 bits nor integers of 32 bits"
                ),
            },
        ));
    }
    Ok(())
}

/// Checks that a shader can write `range` of a texture with the uses `usage` and
/// the shape `dimension` through a parameter or a handle.
///
/// Every backend writes one mip level through one.
pub(crate) fn check_mutable_texture(
    usage: TextureUsage,
    dimension: TextureDimension,
    range: Subresources,
    operation: Operation,
) -> Result<()> {
    let invalid = |detail: String| Err(Error::invalid(operation, detail));
    if !usage.contains(TextureUsage::UNORDERED_ACCESS) {
        return invalid(String::from(
            "a texture that a shader writes needs the use UNORDERED_ACCESS",
        ));
    }
    if dimension.is_cube() {
        return invalid(String::from(
            "the texture is a cube, and this crate offers no cube that a shader writes",
        ));
    }
    if range.mip_count != 1 {
        return invalid(format!(
            "a shader writes one mip level of a texture, and this use covers {}, so use a view of one",
            range.mip_count
        ));
    }
    Ok(())
}

/// Checks that a shader can read a texture with the uses `usage`, for
/// `operation`.
pub(crate) fn check_readable_texture(usage: TextureUsage, operation: Operation) -> Result<()> {
    if usage.contains(TextureUsage::SHADER_RESOURCE) {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            "a texture that a shader reads needs the use SHADER_RESOURCE",
        ))
    }
}

/// Returns whether a texture of the format `bound` suits a shader that gives it
/// the format `declared`, where `None` means that the reflection does not tell
/// it, and the unknown format that the shader takes any.
pub(crate) fn is_format_suited(declared: Option<SlangImageFormat>, bound: Format) -> bool {
    declared.is_some_and(|format| {
        format == SlangImageFormat::SLANG_IMAGE_FORMAT_unknown
            || Some(format) == bound.image_format()
    })
}

/// Checks that the format `declared`, which the code of the shader gives a
/// texture, is the format `bound` of the texture, where `None`
/// means that the reflection does not tell it, and the unknown format that the
/// shader takes any. The name of the parameter is that of `name`, which only an
/// error asks for.
fn check_declared_format(
    declared: Option<SlangImageFormat>,
    bound: Format,
    name: &dyn Fn() -> Option<String>,
) -> Result<()> {
    if is_format_suited(declared, bound) {
        return Ok(());
    }
    let problem = if declared.is_some() {
        "has another format than"
    } else {
        "has a format that the reflection of Slang does not tell, and"
    };
    let parameter = name().map_or_else(
        || String::from("a parameter without a name"),
        |name| format!("the parameter `{name}`"),
    );
    let advice = bound.attribute().map_or_else(String::new, |attribute| {
        let place = if declared.is_some() {
            "declare the parameter"
        } else {
            "make the parameter a field of a structure and declare it"
        };
        format!(", so {place} with [format(\"{attribute}\")]")
    });
    let texture = if declared.is_some() {
        format!("the texture, whose format is {bound:?}")
    } else {
        format!("the texture has the format {bound:?}")
    };
    Err(Error::invalid(
        Operation::SetTexture,
        format!("{parameter} {problem} {texture}{advice}"),
    ))
}

/// Returns the native offset of the binding that `offset` names, after the
/// checks that it is an existing binding of a range that takes a
/// sampler, which compares when `compares` holds, where `range` is the range
/// at its binding range index, or `None` when the object has no range there.
fn check_sampler_binding(
    offset: ShaderOffset,
    range: Option<BindingRange>,
    compares: bool,
) -> Result<slang_rhi_sys::ShaderOffset> {
    let (kind, place) = existing_range(offset, range, Operation::SetSampler)?;
    match kind {
        RangeKind::Sampler { comparison } if comparison == compares => Ok(place),
        RangeKind::Sampler { comparison: true } => Err(Error::invalid(
            Operation::SetSampler,
            format!(
                "the binding range {} takes a comparison sampler, and the sampler does not compare",
                offset.binding_range_index
            ),
        )),
        RangeKind::Sampler { comparison: false } => Err(Error::invalid(
            Operation::SetSampler,
            format!(
                "the binding range {} takes a sampler that does not compare, and the sampler compares",
                offset.binding_range_index
            ),
        )),
        RangeKind::CombinedTextureSampler => Err(Error::invalid(
            Operation::SetSampler,
            format!(
                "the binding range {} is a texture combined with a sampler, which this crate does not bind",
                offset.binding_range_index
            ),
        )),
        RangeKind::ReadOnlyBuffer
        | RangeKind::MutableBuffer
        | RangeKind::TypedBuffer
        | RangeKind::SubObject
        | RangeKind::ReadOnlyTexture(_)
        | RangeKind::MutableTexture(_)
        | RangeKind::AccelerationStructure
        | RangeKind::Other => Err(Error::invalid(
            Operation::SetSampler,
            format!(
                "the binding range {} does not take a sampler",
                offset.binding_range_index
            ),
        )),
    }
}

/// Returns the native offset of the binding that `offset` names, after the
/// checks that it is an existing binding of a range that takes an
/// acceleration structure, where `range` is the range at its binding range
/// index, or `None` when the object has no range there.
fn check_structure_binding(
    offset: ShaderOffset,
    range: Option<BindingRange>,
) -> Result<slang_rhi_sys::ShaderOffset> {
    let (kind, place) = existing_range(offset, range, Operation::SetAccelerationStructure)?;
    match kind {
        RangeKind::AccelerationStructure => Ok(place),
        RangeKind::ReadOnlyBuffer
        | RangeKind::MutableBuffer
        | RangeKind::TypedBuffer
        | RangeKind::SubObject
        | RangeKind::ReadOnlyTexture(_)
        | RangeKind::MutableTexture(_)
        | RangeKind::Sampler { .. }
        | RangeKind::CombinedTextureSampler
        | RangeKind::Other => Err(Error::invalid(
            Operation::SetAccelerationStructure,
            format!(
                "the binding range {} does not take an acceleration structure",
                offset.binding_range_index
            ),
        )),
    }
}

/// Returns the recording of the command encoder of `pass` when it is a
/// compute pass on a device with ray queries or a ray tracing pass, the
/// passes in which the crate binds an acceleration structure.
fn structure_recording(pass: Pass<'_>) -> Result<&RefCell<Recording>> {
    let operation = Operation::SetAccelerationStructure;
    match pass {
        Pass::Compute {
            recording,
            ray_queries: true,
        }
        | Pass::RayTracing { recording, .. } => Ok(recording),
        Pass::Compute {
            ray_queries: false, ..
        } => Err(Error::unsupported(
            operation,
            "ray queries in a compute kernel need the feature RayQuery, which the device does not offer",
        )),
        Pass::Render { .. } => Err(Error::invalid(
            operation,
            "a shader object of a render pass binds no acceleration structure, because this crate offers ray tracing in compute kernels and ray tracing passes only",
        )),
    }
}

/// Returns the binding of the acceleration structure `structure`, which names
/// the structure as its one resource.
fn structure_binding(structure: NonNull<IAccelerationStructure>) -> Binding {
    Binding {
        r#type: BindingType::AccelerationStructure,
        resource: structure.as_ptr().cast::<IResource>(),
        resource2: ptr::null_mut(),
        anon0: Binding_anon0 {
            bufferRange: BufferRange { offset: 0, size: 0 },
        },
    }
}

/// Returns the binding of the view `view` of a texture, which names the view
/// as its one resource.
fn texture_binding(view: NonNull<ITextureView>) -> Binding {
    Binding {
        r#type: BindingType::Texture,
        resource: view.as_ptr().cast::<IResource>(),
        resource2: ptr::null_mut(),
        anon0: Binding_anon0 {
            bufferRange: BufferRange { offset: 0, size: 0 },
        },
    }
}

/// Returns the binding of the sampler `sampler`, which names the sampler as
/// its one resource.
fn sampler_binding(sampler: NonNull<ISampler>) -> Binding {
    Binding {
        r#type: BindingType::Sampler,
        resource: sampler.as_ptr().cast::<IResource>(),
        resource2: ptr::null_mut(),
        anon0: Binding_anon0 {
            bufferRange: BufferRange { offset: 0, size: 0 },
        },
    }
}

/// A shader object of a bound compute, render, or ray tracing pipeline, which
/// holds the values of the parameters of its program.
///
/// [`ComputePassEncoder::bind_pipeline`](crate::ComputePassEncoder::bind_pipeline),
/// [`RenderPassEncoder::bind_pipeline`](crate::RenderPassEncoder::bind_pipeline),
/// and
/// [`RayTracingPassEncoder::bind_pipeline`](crate::RayTracingPassEncoder::bind_pipeline)
/// pass the root shader object, which holds the global parameters of the
/// program, to a closure. [`ShaderObject::entry_point`] returns the shader
/// object of one entry point, which holds its `uniform` parameters, and
/// [`ShaderObject::object`] returns the shader object of a `ConstantBuffer`, a
/// `cbuffer`, or a `ParameterBlock` parameter, which holds its fields. A
/// shader object borrows the pass, or the object, that it came from, so it
/// cannot outlive them.
///
/// A shader object is neither [`Send`] nor [`Sync`], because slang-rhi
/// documents no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of the [crate documentation](crate).
///
/// A shader object cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::ShaderObject<'static>>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::ShaderObject<'static>>();
/// ```
#[derive(Debug)]
pub struct ShaderObject<'p> {
    raw: NonNull<IShaderObject>,
    _owned: Option<Owned<IShaderObject>>,
    device: NonNull<IDevice>,
    /// The pass of the object, with what it records of the bindings.
    pass: Pass<'p>,
    /// The record of the parameters of the object that are set.
    parameters: ObjectRecord<'p>,
    borrow: PhantomData<&'p mut ()>,
}

/// Runs `f` with the root shader object `root`, which slang-rhi returned for
/// the bind `operation`, and returns the value of `f` once every parameter of
/// `parameters` is set. In a render pass, it then adds the textures that stayed
/// bound to the record of the pass.
///
/// `f` gets the object by a reference whose lifetimes it cannot name, so it
/// cannot keep the object.
///
/// # Safety
///
/// `root` is null, which this reports as an error, or it points to a live root
/// shader object of the device `device`, of the pass `pass`, and of the program
/// of `parameters`. The object stays alive and is not used in any other way
/// until this function returns. Breaking any of these is undefined behaviour.
pub(crate) unsafe fn set_parameters<R, E: From<Error>>(
    root: *mut IShaderObject,
    device: NonNull<IDevice>,
    pass: Pass<'_>,
    parameters: &Parameters,
    operation: Operation,
    f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>,
) -> std::result::Result<R, E> {
    let root = NonNull::new(root).ok_or_else(|| Error::null(operation))?;
    let record = Record::new(parameters);
    // SAFETY: the caller guarantees each condition of `borrowed` until this
    // function returns, and the object does not outlive it.
    let mut root = unsafe { ShaderObject::borrowed(root, device, pass, record.root()) };
    let value = f(&mut root)?;
    let accesses = record.check(operation)?;
    record.finish(pass, operation)?;
    if let Pass::Render { textures, .. } = pass {
        textures.borrow_mut().extend(&accesses);
    }
    Ok(value)
}

impl ShaderObject<'_> {
    /// Wraps a shader object that its owner lends.
    ///
    /// # Safety
    ///
    /// `raw` points to a live shader object that stays alive and is not used
    /// in any other way for the lifetime of the returned value, which the
    /// caller ties to a mutable borrow of the owner. `device` is the device
    /// of the object, `pass` the pass of the object with its records, and
    /// `parameters` the record of the program of the object. Breaking any of
    /// these is undefined behaviour.
    pub(crate) unsafe fn borrowed<'p>(
        raw: NonNull<IShaderObject>,
        device: NonNull<IDevice>,
        pass: Pass<'p>,
        parameters: ObjectRecord<'p>,
    ) -> ShaderObject<'p> {
        ShaderObject {
            raw,
            _owned: None,
            device,
            pass,
            parameters,
            borrow: PhantomData,
        }
    }

    /// Returns the flags of the ray tracing pipeline of the object, or `None`
    /// for an object of another pass.
    #[cfg(test)]
    pub(crate) fn pipeline_flags(&self) -> Option<RayTracingPipelineFlags> {
        self.pass.pipeline_flags()
    }

    /// Returns the offset of a parameter of the object, which it finds by its
    /// name.
    ///
    /// For the root object, the parameters are the global parameters of the
    /// program, which a Slang module declares outside every function, such as
    /// `uniform float factor;` and `RWStructuredBuffer<float> values;`. For
    /// the object of an entry point, they are the `uniform` parameters of that
    /// function. Find a field of a structure parameter with a full stop
    /// between the names, such as `light.colour`. An element of an array is
    /// not found by name, and an offset of an array starts at its first
    /// element.
    ///
    /// The fields of a `ConstantBuffer`, a `cbuffer`, or a `ParameterBlock`
    /// parameter live in an object of their own. Find the parameter here,
    /// get its object with [`ShaderObject::object`], and find and set its
    /// fields on that object.
    ///
    /// The parts of a `Tuple` and of an `Optional` have no name, so none of them is
    /// found. Set such a parameter as a whole with [`ShaderObject::set_data`] at its
    /// own offset.
    ///
    /// The base of a structure that inherits is a field with the name `$base`. Find
    /// a field that `light` inherits as `light.$base.colour`, with one `$base` for
    /// each level of inheritance. Without it, a name finds only the fields that the
    /// structure declares itself, and the call fails for an inherited field.
    ///
    /// Use [`ShaderObject::find_offset`] for a parameter that a program may
    /// not declare.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) that
    /// names the parameter when the object has none of that name, or when a structure
    /// in the path inherits the field, with the path that finds it, and an error
    /// of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi
    /// returns no layout for the object.
    pub fn offset_of(&self, name: &str) -> Result<ShaderOffset> {
        self.find_offset(name)?.ok_or_else(|| {
            Error::invalid(
                Operation::FindOffset,
                format!("the object has no parameter `{name}`"),
            )
        })
    }

    /// Returns the offset of a parameter as [`ShaderObject::offset_of`] does,
    /// or `None` when the object has no parameter of that name, not even one that a
    /// structure inherits.
    ///
    /// # Examples
    ///
    /// This example sets a parameter that only some programs declare:
    ///
    /// ```
    /// use slang_rhi::ShaderObject;
    ///
    /// fn set_time(root: &mut ShaderObject<'_>, seconds: f32) -> slang_rhi::Result<()> {
    ///     if let Some(offset) = root.find_offset("time")? {
    ///         root.set_data(offset, &seconds.to_le_bytes())?;
    ///     }
    ///     Ok(())
    /// }
    /// # let _ = set_time;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) with the
    /// path that finds the field when a structure in the path inherits it, and an
    /// error of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi
    /// returns no layout for the object.
    pub fn find_offset(&self, name: &str) -> Result<Option<ShaderOffset>> {
        let layout = self.element_layout(Operation::FindOffset)?;
        let offset = layout.find_path(name);
        if offset.is_none()
            && let Some(path) = layout.inherited_path(name)
        {
            return Err(Error::invalid(
                Operation::FindOffset,
                format!("a structure inherits the field `{name}`, so find it as `{path}`"),
            ));
        }
        Ok(offset)
    }

    /// Writes `data` into the uniform data of the object at the uniform
    /// offset of `offset`.
    ///
    /// The bytes are the value of the parameter in the layout that Slang
    /// gives it, which for a `float` is the four bytes of
    /// [`f32::to_le_bytes`] on every platform that this crate supports. They
    /// start at the start of the parameter and fit its uniform data.
    ///
    /// The bytes cover no pointer, also not one inside a structure or an
    /// array, because a program could otherwise make any shader with a pointer
    /// read and write any address. Set a pointer with [`ShaderObject::set_buffer_address`],
    /// and set the other fields of its structure one by one, each by its
    /// path. The element of an array has no path, so a pointer in an array
    /// cannot be set.
    ///
    /// The bytes also cover no structure without fields that takes uniform data,
    /// because Slang shows a type of its own that holds an address so. Such a
    /// parameter, for example a `TensorView` on CUDA, cannot be set. Declare a
    /// buffer or a pointer instead.
    ///
    /// The crate knows a pointer by the type that Slang reports for it. It
    /// does not recognize an address that a shader computes from an integer
    /// parameter, or that a shader reads from the contents of a buffer. On the CPU
    /// and on CUDA, the section
    /// [CUDA and CPU devices](crate#cuda-and-cpu-devices) states who answers for
    /// the accesses of a shader.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the parameter has no uniform
    /// data, such as a buffer, a `ConstantBuffer`, or a `ParameterBlock`,
    /// when the bytes are more than the uniform data of the parameter, when
    /// they end past the uniform data of the object, such as for an offset of
    /// another object, or when they cover a pointer or a structure without fields.
    /// It also returns that error when they cover a `DescriptorHandle` in a program
    /// whose code reaches a resource through any handle. Set such a handle with
    /// [`ShaderObject::set_descriptor_handle`]. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi
    /// returns no layout for the object, and the error that slang-rhi reports
    /// for the write.
    ///
    /// # Platform support
    ///
    /// On a CUDA device and on the CPU device, a buffer, a texture, a
    /// `ConstantBuffer`, and every other resource also takes uniform data,
    /// which holds an address or a handle of the device. The method refuses
    /// bytes that cover it with the same kind of error. A plain value in an
    /// array of structures that also hold a resource can therefore not be set
    /// there, because the element of an array has no path. Declare an array of
    /// its own for the plain values, beside the array that holds the
    /// resources, which works on every device type. On Direct3D 12, a
    /// pointer takes no uniform data, so no bytes cover one.
    pub fn set_data(&mut self, offset: ShaderOffset, data: &[u8]) -> Result<()> {
        let layout = self.element_layout(Operation::SetData)?;
        let bytes = uniform_range(offset, data.len());
        if let Some((at, name)) = self.parameters.handle_in(&bytes) {
            return Err(Error::invalid(
                Operation::SetData,
                format!(
                    "the bytes cover the DescriptorHandle {name} at the offset {at} of the object, which only set_descriptor_handle sets"
                ),
            ));
        }
        check_plain(layout.address_in(bytes))?;
        self.write_data(Operation::SetData, offset, data, layout.uniform_size())
    }

    /// Writes the address of `buffer` on the device, plus `byte_offset`, into
    /// the pointer parameter at `offset`.
    ///
    /// The parameter is a pointer, such as `uniform float* values;`, or a
    /// field of a structure that is one, by its path. A structure whose only
    /// field is a pointer has the same offset as that field, so the method
    /// takes it as well. A pointer in an array is refused, also in an array of
    /// one element. The buffer needs the use
    /// [`BufferUsage::UNORDERED_ACCESS`](crate::BufferUsage::UNORDERED_ACCESS),
    /// because the type of a pointer does not say whether the shader writes
    /// through it.
    ///
    /// The address has to be a multiple of the alignment of the type that the
    /// pointer points to, and at least one value of that type has to fit the
    /// rest of the buffer after `byte_offset`, both in the layout that Slang
    /// reports. For a type without a size, such as that of a `void*`, both
    /// numbers are 16.
    ///
    /// The shader has to stay within the buffer. Neither this crate nor the
    /// device checks an access through a pointer.
    ///
    /// slang-rhi orders no access through an address with the commands before
    /// and after it. Record a
    /// [`CommandEncoder::global_barrier`](crate::CommandEncoder::global_barrier)
    /// between a command that writes the buffer and a pass that reads it
    /// through the address, and between a pass that writes through the address
    /// and a command that reads the buffer.
    ///
    /// The command encoder keeps the buffer until the queue has received its
    /// command buffer, so the program can drop its handles before.
    ///
    /// # Examples
    ///
    /// This example fills a buffer through a pointer that a kernel declares as
    /// `uniform float* output;`, and then runs a kernel that reads the buffer
    /// through a pointer that it declares as `uniform float* input;`:
    ///
    /// ```
    /// use slang_rhi::{Buffer, CommandEncoder, ComputePipeline};
    ///
    /// fn fill_and_read(
    ///     encoder: &mut CommandEncoder,
    ///     fill: &ComputePipeline,
    ///     read: &ComputePipeline,
    ///     values: &Buffer,
    /// ) -> slang_rhi::Result<()> {
    ///     for (pipeline, name) in [(fill, "output"), (read, "input")] {
    ///         encoder.compute_pass(|pass| {
    ///             pass.bind_pipeline(pipeline, |root| {
    ///                 root.set_buffer_address(root.offset_of(name)?, values, 0)
    ///             })?;
    ///             pass.dispatch([1, 1, 1])
    ///         })?;
    ///         encoder.global_barrier();
    ///     }
    ///     Ok(())
    /// }
    /// # let _ = fill_and_read;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the buffer belongs to another device or lacks the use
    /// [`BufferUsage::UNORDERED_ACCESS`](crate::BufferUsage::UNORDERED_ACCESS),
    /// when the parameter is not a pointer, or when `byte_offset` gives an
    /// address that is not a multiple of the alignment or leaves less than one
    /// value in the buffer. Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) on a device
    /// that offers no address of a buffer, as the next section states, when
    /// slang-rhi has no address for the buffer, and when Slang does not know the
    /// size of a value, because the length of an array in it is computed from a
    /// constant that the link gives, such as `Width * Width`. Returns an error
    /// of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi
    /// returns no layout for the object, and the error that slang-rhi reports for
    /// the write.
    ///
    /// # Platform support
    ///
    /// The method works on a Vulkan device whose driver offers the feature
    /// `bufferDeviceAddress`, on a CUDA device, and on the CPU device. It is
    /// unavailable on Direct3D 12, for which Slang compiles no pointers.
    ///
    /// On CUDA, the compiled code aligns a vector of 2 or 4 numbers, and a
    /// structure that holds one, to the size of the vector, up to 16 bytes. The
    /// method checks only the alignment that Slang reports, which is that of one
    /// number, so a `float4` has the alignment 16 in the code and 4 in the check.
    /// A program gives such a pointer an address that is a multiple of the larger
    /// one.
    ///
    /// On CUDA and on the CPU, the creation of a pipeline refuses a pointer to
    /// values that the code reads from other places than Slang reports, so the
    /// method checks the size that Slang reports. That size leaves out the padding
    /// at the end of a structure, which a copy of the whole value also reads, so
    /// leave room for the padding in the buffer.
    pub fn set_buffer_address(
        &mut self,
        offset: ShaderOffset,
        buffer: &Buffer,
        byte_offset: u64,
    ) -> Result<()> {
        let operation = Operation::SetBufferAddress;
        let layout = self.element_layout(operation)?;
        let pointee = check_buffer_address(
            offset,
            layout.address_in(uniform_range(offset, usize::MAX)),
            self.device,
            (&Region::of(buffer), buffer.device_type()),
        )?;
        let address = buffer.device_address(operation)?;
        let place = address_in_buffer(address, buffer.size(), byte_offset, pointee)?;
        self.write_address(
            offset,
            (buffer.owned(), buffer.handles()),
            place,
            layout.uniform_size(),
        )
    }

    /// Sets the parameter at `offset`, a `DescriptorHandle<T>`, to `handle`.
    ///
    /// The table that issued the handle must be attached to the command encoder
    /// of the pass, with
    /// [`CommandEncoder::attach_resource_table`](crate::CommandEncoder::attach_resource_table),
    /// after the entry of the handle joined it. When the code of the pipeline
    /// reaches a resource through a handle, a bind fails unless its closure
    /// sets every parameter of this type that the program declares, also one
    /// that the code does not use, because Slang does not report which of them
    /// it uses. An array of handles has no element that this method can set,
    /// so such a program cannot declare one as a parameter. It can declare a
    /// buffer of handles, whose contents
    /// [`Device::create_buffer_with_handles`](crate::Device::create_buffer_with_handles)
    /// writes.
    ///
    /// # Examples
    ///
    /// This example chooses the texture that a pipeline draws, which its
    /// shader declares as
    /// `uniform DescriptorHandle<Texture2D<float4>> albedo;`:
    ///
    /// ```
    /// use slang_rhi::{DescriptorHandle, RenderPassEncoder, RenderPipeline};
    ///
    /// fn draw_with(
    ///     pass: &mut RenderPassEncoder<'_>,
    ///     pipeline: &RenderPipeline,
    ///     albedo: &DescriptorHandle,
    /// ) -> slang_rhi::Result<()> {
    ///     pass.bind_pipeline(pipeline, |root| {
    ///         let offset = root.offset_of("albedo")?;
    ///         root.set_descriptor_handle(offset, albedo)
    ///     })?;
    ///     pass.draw(3, 1)
    /// }
    /// # let _ = draw_with;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) in
    /// these cases:
    ///
    /// - The table that issued the handle is not attached to the command
    ///   encoder, or the handle joined the table after it was attached.
    /// - The parameter is not a `DescriptorHandle`, or it is an array of them.
    /// - The parameter is a `DescriptorHandle` of another kind of resource, or
    ///   of a texture of another shape or with elements of another type.
    /// - The type of the texture gives another format than that of the texture of
    ///   the handle, either by an argument, such as the 2 of
    ///   `RWTexture2D<float4, 0, 2>`, or by elements that are `unorm` or `snorm`.
    /// - The handle names a structured buffer whose elements hold handles, and
    ///   the handles in it do not meet the conditions of
    ///   [`ShaderObject::set_buffer`].
    ///
    /// Returns an error that classifies the result code of slang-rhi when it
    /// refuses the handle.
    pub fn set_descriptor_handle(
        &mut self,
        offset: ShaderOffset,
        handle: &DescriptorHandle,
    ) -> Result<()> {
        let layout = self.element_layout(Operation::SetDescriptorHandle)?;
        self.write_handle(offset, handle, layout.uniform_size())
    }

    /// Binds the whole of `buffer` at `offset`.
    ///
    /// The shader object keeps its own reference to the buffer, so the
    /// buffer stays alive while the shader object or a command buffer that
    /// uses it needs it.
    ///
    /// The parameter is a raw buffer, such as a `StructuredBuffer`, a
    /// `RWStructuredBuffer`, or a `ByteAddressBuffer`. A buffer that the
    /// kernel writes needs the use
    /// [`BufferUsage::UNORDERED_ACCESS`](crate::BufferUsage::UNORDERED_ACCESS),
    /// and one that it only reads needs
    /// [`BufferUsage::SHADER_RESOURCE`](crate::BufferUsage::SHADER_RESOURCE)
    /// or
    /// [`BufferUsage::UNORDERED_ACCESS`](crate::BufferUsage::UNORDERED_ACCESS).
    /// A typed buffer, such as an `RWBuffer<float>`, needs a buffer with a
    /// format, which this crate does not create.
    ///
    /// In a render pass, the crate does not refuse a buffer that a draw both
    /// reads as a vertex or index buffer and writes through a read-write
    /// parameter, and the contents that such a draw reads from the buffer
    /// are undefined.
    ///
    /// The bind of the pipeline fails when a buffer that the program needs is
    /// left out, as the section
    /// [Unset parameters](crate#unset-parameters) states. Bind each element of
    /// an array of buffers with [`ShaderOffset::with_binding_array_index`].
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the buffer belongs to another
    /// device, when the parameter has no binding range, when it is a
    /// structure of several resources, whose fields are set one by one, each
    /// by its path, when the object has no binding range at the binding range
    /// index of `offset` or that range has no binding at its array index, when
    /// the range does not take a raw buffer, or when the buffer lacks the use
    /// that the range needs. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns
    /// no layout for the object, and the error that slang-rhi reports for the
    /// binding.
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) also
    /// when the buffer is a read-write entry of an attached
    /// [`ResourceTable`](crate::ResourceTable), or a read-only one and the
    /// shader writes the parameter. When the code of the pipeline reaches a
    /// resource through a handle and the parameter is a structured buffer whose
    /// elements hold handles, it returns such an error in these cases as well,
    /// also for each structured buffer with handles that a handle in the buffer
    /// names:
    ///
    /// - The handles in the buffer are not known, because neither
    ///   [`Device::create_buffer_with_handles`](crate::Device::create_buffer_with_handles)
    ///   nor a submitted
    ///   [`CommandEncoder::upload_buffer_with_handles`](crate::CommandEncoder::upload_buffer_with_handles)
    ///   wrote the buffer, or because another command wrote it later or let a
    ///   shader write it.
    /// - The elements of the buffer have another size than those that the shader
    ///   declares, or hold no handle where the shader declares one.
    /// - A handle in the buffer is no entry of an attached table, or it names a
    ///   resource of another type or a texture of another format than the shader
    ///   declares, as [`ShaderObject::set_descriptor_handle`] states.
    pub fn set_buffer(&mut self, offset: ShaderOffset, buffer: &Buffer) -> Result<()> {
        let range = self
            .element_layout(Operation::SetBuffer)?
            .binding_range(offset.binding_range_index, offset.binding_array_index);
        self.bind_buffer(
            offset,
            range,
            buffer.as_non_null(),
            buffer.device_ptr(),
            buffer.usage(),
            buffer.handles(),
        )
    }

    /// Binds every mip level and every layer of `texture` at `offset`.
    ///
    /// The shader object keeps its own reference to the view, so the texture
    /// stays alive while the shader object or a command buffer that uses it
    /// needs it. [`ShaderObject::set_texture_view`] binds a part of a texture.
    ///
    /// The parameter and the texture suit each other in these ways:
    ///
    /// - The parameter has the shape of the texture, as [`TextureDimension`]
    ///   names it. A parameter with several samples, such as a `Texture2DMS`,
    ///   takes no texture of this crate.
    /// - The elements of the parameter are floating-point numbers of 16 or 32
    ///   bits, unsigned integers of 32 bits, or signed integers of 32 bits, as
    ///   the format of the texture gives them to a shader.
    /// - A texture that shaders only read, such as a `Texture2D`, needs the use
    ///   [`TextureUsage::SHADER_RESOURCE`].
    /// - A texture that shaders read and write, such as a `RWTexture2D`, needs
    ///   the use [`TextureUsage::UNORDERED_ACCESS`] and one mip level.
    /// - When a parameter that shaders write, or one of integers that they only
    ///   read, declares a format, such as with `[format("rgba16f")]` or as an
    ///   argument of its type, the texture has that format. A parameter with
    ///   `[format("unknown")]` declares none.
    ///
    /// Slang gives a format to some parameters that declare none, and the texture
    /// then has that format too:
    ///
    /// | Elements without `[format(...)]` | The parameter takes |
    /// | --- | --- |
    /// | `half` and integers of 32 bits, with 1, 2, or 4 components | The format of those elements only, such as [`Format::Rgba32Uint`] for a `RWTexture2D<uint4>` or a `Texture2D<uint4>` |
    /// | Integers of 8, 16, or 64 bits | No texture of this crate |
    /// | `unorm` and `snorm` | The format of 8 bits for each component only, such as [`Format::Rgba8Unorm`] for a `RWTexture2D<unorm float4>` |
    /// | `float`, `half3`, `uint3`, `int3`, and elements that are a parameter of a generic structure | Any format of the kind of the elements |
    ///
    /// To use a texture of another format, declare that format, such as with
    /// `[format("r32ui")]` for a [`Format::R32Uint`]. The error of a format that
    /// does not suit names the parameter and the attribute that fits the texture.
    /// The shader of a parameter that it writes and that has no format needs a
    /// Vulkan device that reads and writes images without a format.
    ///
    /// The crate does not refuse a texture of another format for a parameter of
    /// `half`, `unorm`, or `snorm` elements that shaders only read, such as a
    /// [`Format::Rgba8Unorm`] for a `Texture2D<half4>`. Vulkan leaves the values
    /// that the shader reads undefined there. Declare the format of the texture,
    /// or read it through `float` elements. For `half` elements,
    /// `[format("unknown")]` works too, but `unorm` and `snorm` elements keep their
    /// format with it.
    ///
    /// A texture combined with a sampler, such as a `Sampler2D`, is refused.
    ///
    /// The bind of the pipeline fails when a read-only and a read-write
    /// parameter take one mip level of one layer of a texture, because the
    /// texture would have to be in two states. In a render pass, a draw refuses
    /// the same between the textures of all the successful binds of the pass,
    /// including those before the last one, because no state changes inside a
    /// pass. A texture that a later call replaced in the same bind does not
    /// count, nor does one of a bind that failed. The draw also refuses a
    /// texture of such a bind that shares a mip level of a layer with a target
    /// of the pass, because no graphics API lets a pass read what it draws into.
    ///
    /// # Examples
    ///
    /// This example binds a texture and a sampler that a fragment shader
    /// declares as `Texture2D colours;` and `SamplerState nearest;`:
    ///
    /// ```
    /// use slang_rhi::{Sampler, ShaderObject, Texture};
    ///
    /// fn bind(
    ///     root: &mut ShaderObject<'_>,
    ///     texture: &Texture,
    ///     sampler: &Sampler,
    /// ) -> slang_rhi::Result<()> {
    ///     root.set_texture(root.offset_of("colours")?, texture)?;
    ///     root.set_sampler(root.offset_of("nearest")?, sampler)
    /// }
    /// # let _ = bind;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the texture belongs to another
    /// device, when the parameter has no binding range or is a structure of
    /// several resources, when the object has no binding range at the binding
    /// range index of `offset` or that range has no binding at its array
    /// index, when the range does not take a texture, when the parameter and
    /// the texture do not suit each other as listed above, or when one of the
    /// parameter and an entry of an attached
    /// [`ResourceTable`](crate::ResourceTable) reads a mip level of a layer that
    /// the other one reads and writes.
    ///
    /// The kind is also `InvalidArgument` for a block whose element is itself a
    /// read-write texture, a read-only texture of integers, or an array of
    /// either, such as a `ParameterBlock<RWTexture2D<float4>>`, because the
    /// reflection of Slang does not tell the format of that texture. To avoid
    /// this error, declare a structure that has the texture as a field, and use
    /// it as the element of the block.
    ///
    /// Returns an error of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed)
    /// when slang-rhi returns no layout for the object, and the error that
    /// slang-rhi reports for the binding.
    pub fn set_texture(&mut self, offset: ShaderOffset, texture: &Texture) -> Result<()> {
        let layout = self.element_layout(Operation::SetTexture)?;
        let range = layout.binding_range(offset.binding_range_index, offset.binding_array_index);
        self.bind_texture(
            offset,
            range,
            BoundTexture::new(texture, texture.default_view(), texture.subresources()),
            &|| layout.parameter_name(offset.binding_range_index),
        )
    }

    /// Binds the mip levels and the layers of the texture that `view` covers
    /// at `offset`.
    ///
    /// The shader object keeps its own reference to the view, and the view
    /// keeps its texture. The parameter and the texture of the view suit each
    /// other as [`ShaderObject::set_texture`] describes, where a texture that
    /// shaders read and write needs a view of one mip level.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::view`].
    ///
    /// # Errors
    ///
    /// Returns the errors of [`ShaderObject::set_texture`].
    pub fn set_texture_view(&mut self, offset: ShaderOffset, view: &TextureView) -> Result<()> {
        let layout = self.element_layout(Operation::SetTexture)?;
        let range = layout.binding_range(offset.binding_range_index, offset.binding_array_index);
        self.bind_texture(
            offset,
            range,
            BoundTexture::new(view.texture(), view.as_non_null(), view.subresources()),
            &|| layout.parameter_name(offset.binding_range_index),
        )
    }

    /// Binds `sampler` at `offset`.
    ///
    /// The shader object keeps its own reference to the sampler. A
    /// `SamplerState` takes a sampler that does not compare, and a
    /// `SamplerComparisonState` takes one that
    /// [`SamplerDesc::with_comparison`](crate::SamplerDesc::with_comparison)
    /// described. A texture combined with a sampler, such as a `Sampler2D`, is
    /// refused.
    ///
    /// The shader decides which sampler reads which texture, and the crate does
    /// not see the pairs. So a shader must use a sampler with a linear filter or
    /// an anisotropy above 1 only with a texture whose format has
    /// [`FormatSupport::LINEAR_FILTER`](crate::FormatSupport::LINEAR_FILTER),
    /// and a comparison sampler only with a texture of a depth format. The bind
    /// of the pipeline fails with
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when it
    /// holds textures that a shader reads and none of them suits one of its
    /// samplers. A pipeline whose code reaches a resource through a handle gets
    /// no such check, because the handle can name the texture of the sampler.
    ///
    /// # Examples
    ///
    /// See the example of [`ShaderObject::set_texture`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the sampler belongs to another
    /// device, when the parameter has no binding range or is a structure of
    /// several resources, when the object has no binding range at the binding
    /// range index of `offset` or that range has no binding at its array
    /// index, when the range does not take a sampler, or when only one of the
    /// parameter and the sampler compares. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns no
    /// layout for the object, and the error that slang-rhi reports for the
    /// binding.
    ///
    /// # Platform support
    ///
    /// On CUDA, slang-rhi ignores the sampler, because the texture holds
    /// settings of its own. A shader reads textures of floating-point and
    /// normalized formats there with linear filters and repeating coordinates.
    /// For these formats, a level of detail between two mip levels gives a
    /// linear blend of both, whatever the filter between mip levels of the
    /// sampler is. The range of levels of the sampler limits no texture.
    ///
    /// The value of a sample of a texture of integers away from the texel
    /// centres is not specified there, even with the filter `Point`, because
    /// slang-rhi sets a linear filter, which CUDA allows only for textures that
    /// return floating-point numbers. Read integers with `Load`, or sample at
    /// the texel centres. For a cube, only the sample is possible, because Slang
    /// rejects `Load` of a cube for CUDA.
    pub fn set_sampler(&mut self, offset: ShaderOffset, sampler: &Sampler) -> Result<()> {
        let range = self
            .element_layout(Operation::SetSampler)?
            .binding_range(offset.binding_range_index, offset.binding_array_index);
        self.bind_sampler(
            offset,
            range,
            sampler.as_non_null(),
            sampler.device_ptr(),
            sampler.kind(),
        )
    }

    /// Binds the top-level acceleration structure `structure` at `offset`,
    /// for the ray queries of a compute kernel or the rays of a ray tracing
    /// pass.
    ///
    /// The parameter is an acceleration structure, such as a
    /// `RaytracingAccelerationStructure`. The structure is top-level, and a
    /// submitted command buffer has built it, so a build in the same command
    /// buffer does not count. A structure that a build or a copy of the same
    /// command encoder writes is refused, and so is one that names a
    /// bottom-level structure that such a build or copy writes, because
    /// slang-rhi orders no read of them after that write within one command
    /// buffer. Submit that command buffer first. A top-level structure that
    /// names the written bottom-level structure is then stale, so update or
    /// build it as well before the trace.
    ///
    /// The shader object keeps its own reference to the structure, and the
    /// command encoder keeps the structure and the bottom-level structures
    /// that it names until the queue has received its command buffer, so they
    /// stay alive while the device may read them. A command buffer that is
    /// submitted earlier may change the structure, and the pass then reads the
    /// changed structure.
    /// [`CommandQueue::submit`](crate::CommandQueue::submit) refuses the pass
    /// when the structure is stale, as
    /// [`AccelerationStructure`](crate::AccelerationStructure) describes.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`](crate::CommandEncoder::build_acceleration_structure).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the object belongs to a render
    /// pass, because the crate offers ray tracing in compute kernels and ray
    /// tracing passes only, when the structure belongs to another device, is
    /// bottom-level, is not built, or is written by this command encoder or
    /// names a structure that it writes, when the parameter has no binding
    /// range or is a structure of several resources, when the object has no
    /// binding range at the binding range index of `offset` or that range has
    /// no binding at its array index, or when the range does not take an
    /// acceleration structure.
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device of a compute pass offers no ray
    /// queries. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns
    /// no layout for the object, and the error that slang-rhi reports for the
    /// binding.
    pub fn set_acceleration_structure(
        &mut self,
        offset: ShaderOffset,
        structure: &AccelerationStructure,
    ) -> Result<()> {
        let operation = Operation::SetAccelerationStructure;
        let recording = structure_recording(self.pass)?;
        structure.check_bindable(self.device, &recording.borrow())?;
        let range = self
            .element_layout(operation)?
            .binding_range(offset.binding_range_index, offset.binding_array_index);
        self.bind_structure(
            offset,
            range,
            structure.as_non_null(),
            recording,
            structure.retained(),
        )
    }

    /// Returns the shader object of the entry point at `index` of the
    /// program of the bound pipeline, which holds the `uniform` parameters of
    /// that entry point.
    ///
    /// # Examples
    ///
    /// This example sets the `uniform float scale` parameter of the first
    /// entry point of a program:
    ///
    /// ```
    /// use slang_rhi::ShaderObject;
    ///
    /// fn set_scale(root: &mut ShaderObject<'_>, scale: f32) -> slang_rhi::Result<()> {
    ///     let mut entry = root.entry_point(0)?;
    ///     entry.set_data(entry.offset_of("scale")?, &scale.to_le_bytes())
    /// }
    /// # let _ = set_scale;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
    /// when the object has no entry point at `index`, and the error that
    /// slang-rhi reports for the lookup.
    pub fn entry_point(&mut self, index: usize) -> Result<ShaderObject<'_>> {
        let raw = self.raw.as_ptr();
        let count = guard::call("IShaderObject::getEntryPointCount", || {
            // SAFETY: the invariant of `ShaderObject` keeps `raw` live, and
            // the mutable borrow of `self` keeps every other use of it out.
            unsafe { IShaderObject::getEntryPointCount(raw) }
        });
        let position = u32::try_from(index)
            .ok()
            .filter(|position| *position < count)
            .ok_or_else(|| {
                Error::invalid(
                    Operation::GetEntryPoint,
                    format!("the object has {count} entry points and none at {index}"),
                )
            })?;
        let mut out: *mut IShaderObject = ptr::null_mut();
        let result = guard::call("IShaderObject::getEntryPoint", || {
            // SAFETY: `raw` is live, `position` is below the count that the
            // object reported, and `out` is a live out-pointer.
            unsafe { IShaderObject::getEntryPoint(raw, position, &raw mut out) }
        });
        error::check(Operation::GetEntryPoint, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the object of an
        // entry point with one reference added for the caller.
        let owned =
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::GetEntryPoint))?;
        Ok(ShaderObject {
            raw: owned.as_non_null(),
            _owned: Some(owned),
            device: self.device,
            pass: self.pass,
            parameters: self.parameters.entry_point(index),
            borrow: PhantomData,
        })
    }

    /// Returns the shader object of the `ConstantBuffer`, `cbuffer`, or
    /// `ParameterBlock` parameter at `offset`, which holds the fields of the
    /// parameter.
    ///
    /// Find the fields of the parameter with [`ShaderObject::offset_of`] on
    /// the returned object, and set them with its [`ShaderObject::set_data`]
    /// and [`ShaderObject::set_buffer`]. A parameter whose fields hold another
    /// `ConstantBuffer` or `ParameterBlock` is reached one object at a time.
    /// slang-rhi creates these objects when it binds the pipeline, so each
    /// one exists without a call that sets it.
    ///
    /// The elements of an array of such parameters sit in one binding range,
    /// and [`ShaderOffset::with_binding_array_index`] names the object of one
    /// element. On Vulkan, slang-rhi binds an array of `ConstantBuffer`
    /// parameters as if it had one element, so the values set on the object
    /// of any element after the first do not reach the kernel as set.
    ///
    /// A parameter that is a structure of several resources, such as a
    /// structure with a `ConstantBuffer` field and a buffer field, is
    /// refused. Find its field with the path of the field instead, such as
    /// `parameter.field`.
    ///
    /// # Examples
    ///
    /// This example sets the field `value` of a parameter that a kernel
    /// declares as `ConstantBuffer<Params> constants;`:
    ///
    /// ```
    /// use slang_rhi::ShaderObject;
    ///
    /// fn set_value(root: &mut ShaderObject<'_>, value: [f32; 4]) -> slang_rhi::Result<()> {
    ///     let mut constants = root.object(root.offset_of("constants")?)?;
    ///     let bytes: Vec<u8> = value.iter().flat_map(|v| v.to_le_bytes()).collect();
    ///     constants.set_data(constants.offset_of("value")?, &bytes)
    /// }
    /// # let _ = set_value;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the parameter has no binding
    /// range, when it is a structure of several resources, when the object
    /// has no binding range at the binding range index of `offset` or that
    /// range has no binding at its array index, or when the range is not that
    /// of a `ConstantBuffer`, a `cbuffer`, or a `ParameterBlock`. Returns an
    /// error of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed) when
    /// slang-rhi returns no layout for the object or no object for the
    /// parameter, and the error that slang-rhi reports for the lookup.
    ///
    /// slang-rhi returns no object only for a parameter whose element it has
    /// no layout for, because it creates every other object when it binds
    /// the pipeline, or fails the bind. With
    /// [`DeviceDesc::with_validation`](crate::DeviceDesc::with_validation) on,
    /// slang-rhi wraps the missing object in an object of its debug device,
    /// so this function returns that object instead of an error, and the
    /// next call on it crashes the process inside slang-rhi.
    pub fn object(&mut self, offset: ShaderOffset) -> Result<ShaderObject<'_>> {
        let range = self
            .element_layout(Operation::GetObject)?
            .binding_range(offset.binding_range_index, offset.binding_array_index);
        self.sub_object(offset, range)
    }

    /// Returns the object at `offset` after the checks against `range`, the
    /// binding range that the layout of the object reports at the binding
    /// range index of `offset`.
    fn sub_object(
        &mut self,
        offset: ShaderOffset,
        range: Option<BindingRange>,
    ) -> Result<ShaderObject<'_>> {
        let place = check_object(offset, range)?;
        let raw = self.raw.as_ptr();
        let mut out: *mut IShaderObject = ptr::null_mut();
        let result = guard::call("IShaderObject::getObject", || {
            // SAFETY: the invariant of `ShaderObject` keeps `raw` live, the
            // mutable borrow of `self` keeps every other use of it out,
            // `place` names an existing binding of a range of objects by
            // the checks above, so slang-rhi reads an entry of its array of
            // objects, and `out` is a live out-pointer.
            unsafe { IShaderObject::getObject(raw, &raw const place, &raw mut out) }
        });
        error::check(Operation::GetObject, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the object with
        // one reference added for the caller, or null for an entry without
        // an object. Its debug device instead returns a live object of its
        // own that wraps the null entry, which no call through the bindings
        // can tell apart without a call into the null entry. When slang-rhi
        // binds the pipeline, it fills every entry of a range of objects
        // whose element layout it knows, or fails the bind, so the entry is
        // null only for an element without a layout in slang-rhi.
        let owned =
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::GetObject))?;
        Ok(ShaderObject {
            raw: owned.as_non_null(),
            _owned: Some(owned),
            device: self.device,
            pass: self.pass,
            parameters: self.parameters.object(&place),
            borrow: PhantomData,
        })
    }

    fn element_layout(&self, operation: Operation) -> Result<ElementLayout> {
        let raw = self.raw.as_ptr();
        let layout = guard::call("IShaderObject::getElementTypeLayout", || {
            // SAFETY: the invariant of `ShaderObject` keeps `raw` live.
            unsafe { IShaderObject::getElementTypeLayout(raw) }
        });
        let layout = NonNull::new(layout).ok_or_else(|| Error::null(operation))?;
        // SAFETY: the object holds the layout of its program, which keeps the
        // Slang program that owns this type layout alive, and the returned
        // value lives only inside a method of a borrow of the object.
        Ok(unsafe { ElementLayout::new(layout) })
    }

    /// Writes `data` after the check against `uniform_size`, the size of the
    /// uniform data that the layout of the object reports.
    fn write_data(
        &mut self,
        operation: Operation,
        offset: ShaderOffset,
        data: &[u8],
        uniform_size: usize,
    ) -> Result<()> {
        check_data(operation, offset, data.len(), uniform_size)?;
        let raw = self.raw.as_ptr();
        let offset = slang_rhi_sys::ShaderOffset {
            uniformOffset: offset.uniform_offset,
            bindingRangeIndex: 0,
            bindingArrayIndex: 0,
        };
        let result = guard::call("IShaderObject::setData", || {
            // SAFETY: `raw` is live, `offset` is a live offset, and the
            // pointer and length describe `data`, which lie inside the
            // uniform data of the object by the check above and which
            // slang-rhi copies during the call.
            unsafe {
                IShaderObject::setData(
                    raw,
                    &raw const offset,
                    data.as_ptr().cast::<c_void>(),
                    data.len(),
                )
            }
        });
        error::check(operation, result, None)
    }

    /// Writes `handle` into the parameter of `offset`, after the checks of
    /// [`ShaderObject::set_descriptor_handle`], where the object has
    /// `uniform_size` bytes of uniform data.
    fn write_handle(
        &mut self,
        offset: ShaderOffset,
        handle: &DescriptorHandle,
        uniform_size: usize,
    ) -> Result<()> {
        let operation = Operation::SetDescriptorHandle;
        self.pass
            .recording()
            .borrow()
            .attachments()
            .check_handle(handle, operation)?;
        let bytes = handle.to_bytes();
        let declared = self
            .parameters
            .handle_at(offset.uniform_offset)
            .filter(|_| usize::try_from(offset.uniform_size) == Ok(bytes.len()));
        let Some((ty, name)) = declared else {
            return Err(Error::invalid(
                operation,
                format!(
                    "the {} bytes of uniform data at the offset {} of the object are not a DescriptorHandle",
                    offset.uniform_size, offset.uniform_offset
                ),
            ));
        };
        handle.check_type(ty, name, operation)?;
        check_data(operation, offset, bytes.len(), uniform_size)?;
        let reading = if let Some(element) = self.parameters.element_at(offset.uniform_offset) {
            let record = self
                .pass
                .recording()
                .borrow()
                .attachments()
                .handle_record(handle);
            let Some(record) = record else {
                return Err(Error::invalid(
                    operation,
                    format!("the handle for the parameter {name} names no buffer"),
                ));
            };
            let reading = self.check_handles(name, (&record, element), operation)?;
            Some(reading)
        } else {
            None
        };
        let raw = self.raw.as_ptr();
        let place = slang_rhi_sys::ShaderOffset {
            uniformOffset: offset.uniform_offset,
            bindingRangeIndex: offset.binding_range_index,
            bindingArrayIndex: 0,
        };
        let native = handle.to_raw();
        let result = guard::call("IShaderObject::setDescriptorHandle", || {
            // SAFETY: `raw` is live, `place` is a live offset at which the
            // object holds the 8 bytes of a handle by the checks above, and
            // `native` is a live handle, which slang-rhi copies.
            unsafe { IShaderObject::setDescriptorHandle(raw, &raw const place, &raw const native) }
        });
        error::check(operation, result, None)?;
        self.parameters.set_handle(offset.uniform_offset);
        if let Some(reading) = reading {
            let place = Spot::Bytes(offset.uniform_offset);
            self.parameters.set_reading(place, reading);
        }
        Ok(())
    }

    /// Checks the handles in a buffer that shaders reach through the parameter
    /// `name`, and returns the read for the record of the bind, where `element`
    /// is the index of the element that the parameter declares.
    fn check_handles(
        &self,
        name: &str,
        (buffer, element): (&HandleRecord, usize),
        operation: Operation,
    ) -> Result<Reading> {
        let reading = Reading {
            name: name.into(),
            buffer: buffer.clone(),
            elements: self.parameters.elements(),
            element,
            attachments: self.pass.recording().borrow().attachments().clone(),
        };
        self.pass
            .recording()
            .borrow_mut()
            .handles_mut()
            .check(&reading, operation)?;
        Ok(reading)
    }

    /// Writes `pointer`, an address inside `buffer`, with
    /// [`ShaderObject::write_data`], and gives `buffer` to the recording of
    /// the command encoder of the pass.
    fn write_address(
        &mut self,
        offset: ShaderOffset,
        (buffer, handles): (Owned<IBuffer>, &HandleRecord),
        pointer: u64,
        uniform_size: usize,
    ) -> Result<()> {
        self.write_data(
            Operation::SetBufferAddress,
            offset,
            &pointer.to_le_bytes(),
            uniform_size,
        )?;
        self.pass.recording().borrow_mut().retain_buffer(buffer);
        self.parameters.set_pointer(offset.uniform_offset);
        self.parameters
            .set_write(Spot::Bytes(offset.uniform_offset), handles);
        Ok(())
    }

    /// Binds the buffer `buffer` of the device `buffer_device` with the uses
    /// `usage` after the checks against `range`, the binding range that the
    /// layout of the object reports at the binding range index of `offset`.
    /// The caller keeps its own reference to the buffer through the call.
    fn bind_buffer(
        &mut self,
        offset: ShaderOffset,
        range: Option<BindingRange>,
        buffer: NonNull<IBuffer>,
        buffer_device: NonNull<IDevice>,
        usage: BufferUsage,
        handles: &HandleRecord,
    ) -> Result<()> {
        if buffer_device != self.device {
            return Err(Error::invalid(
                Operation::SetBuffer,
                "the buffer belongs to another device",
            ));
        }
        let place = check_buffer_binding(offset, range, usage)?;
        let access = match range.map(|range| range.kind) {
            Some(RangeKind::MutableBuffer) => Access::ReadWrite,
            _ => Access::ReadOnly,
        };
        self.pass.recording().borrow().attachments().check_buffer(
            buffer,
            access,
            "the buffer",
            Operation::SetBuffer,
        )?;
        let reading = match self.parameters.buffer_at(&place) {
            Some((name, element)) => {
                Some(self.check_handles(name, (handles, element), Operation::SetBuffer)?)
            }
            None => None,
        };
        let raw = self.raw.as_ptr();
        let binding = buffer_binding(buffer);
        let result = guard::call("IShaderObject::setBinding", || {
            // SAFETY: `raw` is live, `place` names an existing binding of a
            // range that takes a raw buffer by the checks above, the buffer
            // has the use that the access of the range needs, and `binding`
            // names the live buffer, whose interface derives from the
            // resource interface as its first and only base, so the cast
            // pointer is a valid resource pointer. The caller keeps its own
            // reference to the buffer through the call, and slang-rhi adds
            // its own.
            unsafe { IShaderObject::setBinding(raw, &raw const place, &raw const binding) }
        });
        error::check(Operation::SetBuffer, result, None)?;
        self.parameters.set(&place);
        if let Some(reading) = reading {
            self.parameters.set_reading(Spot::Binding(&place), reading);
        }
        if access == Access::ReadWrite {
            self.parameters.set_write(Spot::Binding(&place), handles);
        }
        Ok(())
    }

    /// Binds the view of `texture` after the checks against `range`, the
    /// binding range that the layout of the object reports at the binding range
    /// index of `offset`, and adds the texture to the record of the parameters
    /// and to that of the render pass of the object. An error of the format names
    /// the parameter as `name` does. The caller keeps its own reference to the
    /// texture and its view through the call.
    pub(crate) fn bind_texture(
        &mut self,
        offset: ShaderOffset,
        range: Option<BindingRange>,
        texture: BoundTexture,
        name: &dyn Fn() -> Option<String>,
    ) -> Result<()> {
        if texture.device != self.device {
            return Err(Error::invalid(
                Operation::SetTexture,
                "the texture belongs to another device",
            ));
        }
        let (place, writes) = check_texture_binding(offset, range, &texture, name)?;
        self.pass.recording().borrow().attachments().check_texture(
            texture.texture,
            texture.range,
            if writes {
                Access::ReadWrite
            } else {
                Access::ReadOnly
            },
        )?;
        let raw = self.raw.as_ptr();
        let binding = texture_binding(texture.view);
        let result = guard::call("IShaderObject::setBinding", || {
            // SAFETY: `raw` is live, `place` names an existing binding of a
            // range that takes a texture of the shape, the kind of elements,
            // and the access of the view by the checks above, and `binding`
            // names the live view, whose interface derives from the resource
            // interface as its first and only base, so the cast pointer is a
            // valid resource pointer. The caller keeps its own reference to the
            // view through the call, and slang-rhi adds its own.
            unsafe { IShaderObject::setBinding(raw, &raw const place, &raw const binding) }
        });
        error::check(Operation::SetTexture, result, None)?;
        let access = TextureAccess {
            texture: texture.texture,
            range: texture.range,
            writes,
            filterable: texture.filterable,
            depth: texture.format.is_depth(),
        };
        self.parameters.set_texture(&place, access);
        Ok(())
    }

    /// Binds the sampler `sampler` of the kind `kind` and of the device
    /// `sampler_device` after the checks against `range`, the binding range that
    /// the layout of the object reports at the binding range index of `offset`,
    /// and adds the sampler to the record of the parameters. The caller keeps
    /// its own reference to the sampler through the call.
    fn bind_sampler(
        &mut self,
        offset: ShaderOffset,
        range: Option<BindingRange>,
        sampler: NonNull<ISampler>,
        sampler_device: NonNull<IDevice>,
        kind: SamplerKind,
    ) -> Result<()> {
        if sampler_device != self.device {
            return Err(Error::invalid(
                Operation::SetSampler,
                "the sampler belongs to another device",
            ));
        }
        let place = check_sampler_binding(offset, range, kind.compares)?;
        let raw = self.raw.as_ptr();
        let binding = sampler_binding(sampler);
        let result = guard::call("IShaderObject::setBinding", || {
            // SAFETY: `raw` is live, `place` names an existing binding of a
            // range that takes a sampler by the checks above, and `binding`
            // names the live sampler, whose interface derives from the
            // resource interface as its first and only base, so the cast
            // pointer is a valid resource pointer. The caller keeps its own
            // reference to the sampler through the call, and slang-rhi adds
            // its own.
            unsafe { IShaderObject::setBinding(raw, &raw const place, &raw const binding) }
        });
        error::check(Operation::SetSampler, result, None)?;
        self.parameters.set_sampler(&place, kind);
        Ok(())
    }
}

impl ShaderObject<'_> {
    /// Binds the acceleration structure `structure` after the checks against
    /// `range`, the binding range that the layout of the object reports at
    /// the binding range index of `offset`, and adds `retained`, which keeps
    /// the structure and the structures that it names, to `recording`. The
    /// caller keeps its own reference to the structure through the call.
    fn bind_structure(
        &mut self,
        offset: ShaderOffset,
        range: Option<BindingRange>,
        structure: NonNull<IAccelerationStructure>,
        recording: &RefCell<Recording>,
        retained: Retained,
    ) -> Result<()> {
        let place = check_structure_binding(offset, range)?;
        let raw = self.raw.as_ptr();
        let binding = structure_binding(structure);
        let result = guard::call("IShaderObject::setBinding", || {
            // SAFETY: `raw` is live, `place` names an existing binding of a
            // range that takes an acceleration structure by the checks above,
            // and `binding` names the live structure, whose interface derives
            // from the resource interface as its first and only base, so the
            // cast pointer is a valid resource pointer. The caller keeps its
            // own reference to the structure through the call, and slang-rhi
            // adds its own.
            unsafe { IShaderObject::setBinding(raw, &raw const place, &raw const binding) }
        });
        error::check(Operation::SetAccelerationStructure, result, None)?;
        self.parameters.set(&place);
        recording
            .borrow_mut()
            .retain(retained, self.pass.pipeline_flags());
        Ok(())
    }
}

/// A view of a texture that a shader object binds, with what the crate checks
/// against the parameter.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BoundTexture {
    pub(crate) texture: NonNull<ITexture>,
    pub(crate) view: NonNull<ITextureView>,
    pub(crate) device: NonNull<IDevice>,
    pub(crate) usage: TextureUsage,
    pub(crate) dimension: TextureDimension,
    pub(crate) format: Format,
    /// Whether the device blends the texels of the format.
    pub(crate) filterable: bool,
    /// The mip levels and the layers that the view covers.
    pub(crate) range: Subresources,
}

impl BoundTexture {
    /// Describes `view`, the view of `range` of `texture`.
    fn new(texture: &Texture, view: NonNull<ITextureView>, range: Subresources) -> Self {
        Self {
            texture: texture.as_non_null(),
            view,
            device: texture.device_ptr(),
            usage: texture.usage(),
            dimension: texture.dimension(),
            format: texture.format(),
            filterable: texture.filterable(),
            range,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::ptr::NonNull;

    use slang_compiler_sys::SlangImageFormat;
    use slang_rhi_sys::{BindingType, IDevice, ITextureView};

    use super::{
        BindingRange, BoundTexture, Pass, RangeKind, ShaderObject, ShaderOffset, TextureRecord,
        TextureType, address_in_buffer, buffer_binding, check_buffer_address, check_buffer_binding,
        check_data, check_declared_format, check_object, check_plain, check_sampler_binding,
        check_structure_binding, check_texture_binding, sampler_binding, structure_binding,
        structure_recording, texture_binding, uniform_range,
    };
    use crate::ErrorKind;
    use crate::acceleration::{Recording, Retained, StateProbe, check_reads};
    use crate::buffer::{BufferUsage, MemoryType, Region};
    use crate::buffer_handles::HandleRecord;
    use crate::device::DeviceType;
    use crate::error::Operation;
    use crate::fake::{Event, FakeAccelerationStructure, FakeBuffer, FakeShaderObject, Log};
    use crate::format::{Format, TexelKind};
    use crate::lookup::{AddressAt, Held, Pointee};
    use crate::owned::Owned;
    use crate::parameters::{Parameters, Record};
    use crate::ray_tracing::RayTracingPipelineFlags;
    use crate::resource_table::{Access, Attachments, DescriptorHandleKind, HandleType};
    use crate::sampler::SamplerKind;
    use crate::texture::{TextureDimension, TextureUsage};
    use crate::texture_access::{Subresources, TextureAccess};

    /// The pass of an object of a compute pass whose encoder holds
    /// `recording`, on a device with ray queries.
    fn compute(recording: &RefCell<Recording>) -> Pass<'_> {
        Pass::Compute {
            recording,
            ray_queries: true,
        }
    }

    /// The pass of an object of a pipeline with the flags `flags`, whose
    /// encoder holds `recording`.
    fn ray_tracing(recording: &RefCell<Recording>, flags: RayTracingPipelineFlags) -> Pass<'_> {
        Pass::RayTracing { recording, flags }
    }

    /// The offset of a parameter with 4 bytes of uniform data at `uniform`.
    fn uniform(uniform: u32) -> ShaderOffset {
        ShaderOffset::new(uniform, 4, 0, 0)
    }

    /// The byte offset that the layout of the object gives for every binding
    /// of the tests.
    const PLACE: u32 = 48;

    /// The offset of the binding `element` of a resource parameter whose one
    /// binding range is `range`, at a byte offset that is not the one of the
    /// object, as an offset of another object has.
    fn binding(range: u32, element: u32) -> ShaderOffset {
        ShaderOffset::new(65_536, 0, range, 1).with_binding_array_index(element)
    }

    fn buffer_range(binding_count: isize) -> BindingRange {
        BindingRange {
            binding_count,
            kind: RangeKind::MutableBuffer,
            uniform_offset: Some(PLACE),
        }
    }

    const WRITABLE: BufferUsage = BufferUsage::UNORDERED_ACCESS;

    fn device(address: usize) -> NonNull<IDevice> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    #[test]
    fn check_data_accepts_data_inside_the_parameter_and_the_object() {
        check_data(Operation::SetData, uniform(12), 4, 16).expect("it fits");
        check_data(Operation::SetData, uniform(12), 2, 16).expect("a prefix fits");
        check_data(Operation::SetData, uniform(0), 0, 4).expect("nothing fits");
        check_data(Operation::SetData, ShaderOffset::new(0, 16, 0, 0), 16, 16)
            .expect("a vector fits");
    }

    #[test]
    fn check_data_rejects_a_parameter_without_uniform_data_and_data_past_either_end() {
        let cases = [
            (ShaderOffset::new(0, 0, 0, 1), 0, 16),
            (ShaderOffset::new(0, 0, 0, 1), 4, 16),
            (uniform(0), 5, 16),
            (uniform(13), 4, 16),
            (
                ShaderOffset::new(u32::MAX, u32::MAX, 0, 0),
                usize::MAX,
                usize::MAX,
            ),
        ];
        for (offset, len, size) in cases {
            let error =
                check_data(Operation::SetData, offset, len, size).expect_err("it does not fit");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{offset:?} {len}");
            assert_eq!(error.operation(), Operation::SetData);
            assert_eq!(error.code(), None);
        }
    }

    #[test]
    fn check_buffer_binding_accepts_an_existing_binding_of_a_raw_buffer_with_the_right_use() {
        check_buffer_binding(binding(1, 3), Some(buffer_range(4)), WRITABLE).expect("it exists");
        for usage in [BufferUsage::SHADER_RESOURCE, BufferUsage::UNORDERED_ACCESS] {
            let range = BindingRange {
                binding_count: 1,
                kind: RangeKind::ReadOnlyBuffer,
                uniform_offset: Some(PLACE),
            };
            check_buffer_binding(binding(0, 0), Some(range), usage).expect("it can be read");
        }
    }

    #[test]
    fn check_buffer_binding_rejects_a_missing_range_a_missing_binding_and_another_type() {
        let range = |kind| {
            Some(BindingRange {
                binding_count: 1,
                kind,
                uniform_offset: Some(PLACE),
            })
        };
        let cases = [
            (
                ShaderOffset::new(0, 4, 0, 0),
                Some(buffer_range(1)),
                WRITABLE,
            ),
            (binding(5, 0), None, WRITABLE),
            (binding(0, 4), Some(buffer_range(4)), WRITABLE),
            (binding(0, 0), Some(buffer_range(-1)), WRITABLE),
            (binding(0, 0), range(RangeKind::Other), WRITABLE),
            (binding(0, 0), range(RangeKind::SubObject), WRITABLE),
            (
                ShaderOffset::new(0, 0, 0, 2),
                range(RangeKind::MutableBuffer),
                WRITABLE,
            ),
            (binding(0, 0), range(RangeKind::TypedBuffer), WRITABLE),
            (
                binding(0, 0),
                range(RangeKind::MutableBuffer),
                BufferUsage::SHADER_RESOURCE,
            ),
            (
                binding(0, 0),
                range(RangeKind::ReadOnlyBuffer),
                BufferUsage::VERTEX_BUFFER | BufferUsage::COPY_SOURCE,
            ),
        ];
        for (offset, range, usage) in cases {
            let error = check_buffer_binding(offset, range, usage).expect_err("it is refused");
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{offset:?} {range:?} {usage:?}"
            );
            assert_eq!(error.operation(), Operation::SetBuffer);
        }
    }

    #[test]
    fn every_binding_takes_the_place_that_the_layout_of_the_object_gives_or_is_refused() {
        let (buffer, texture) = (WRITABLE, bound_texture(SAMPLED));
        let plain = RangeKind::ReadOnlyTexture(PLAIN_2D);
        let check = |kind, uniform_offset| {
            let offset = binding(3, 1);
            let range = Some(BindingRange {
                uniform_offset,
                ..kind_range(kind)
            });
            match kind {
                RangeKind::MutableBuffer => check_buffer_binding(offset, range, buffer),
                RangeKind::ReadOnlyTexture(_) => {
                    check_texture_binding(offset, range, &texture, &unnamed).map(|(place, _)| place)
                }
                RangeKind::Sampler { comparison } => {
                    check_sampler_binding(offset, range, comparison)
                }
                RangeKind::AccelerationStructure => check_structure_binding(offset, range),
                _ => check_object(offset, range),
            }
        };
        for kind in [
            RangeKind::MutableBuffer,
            plain,
            RangeKind::Sampler { comparison: false },
            RangeKind::AccelerationStructure,
            RangeKind::SubObject,
        ] {
            let place = check(kind, Some(PLACE)).expect("the binding exists");
            assert_eq!(
                (
                    place.uniformOffset,
                    place.bindingRangeIndex,
                    place.bindingArrayIndex
                ),
                (PLACE, 3, 1),
                "{kind:?}"
            );
            let error = check(kind, None).map(drop).expect_err("no place");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{kind:?}");
        }
    }

    #[test]
    fn a_typed_buffer_range_is_refused_with_the_reason() {
        let range = Some(BindingRange {
            binding_count: 1,
            kind: RangeKind::TypedBuffer,
            uniform_offset: Some(PLACE),
        });
        let error = check_buffer_binding(binding(0, 0), range, WRITABLE).expect_err("typed");
        assert!(error.to_string().contains("format"), "{error}");
    }

    #[test]
    fn a_structure_of_several_resources_is_refused_with_the_reason() {
        let offset = ShaderOffset::new(0, 0, 3, 2);
        let buffer = check_buffer_binding(offset, Some(buffer_range(1)), WRITABLE)
            .expect_err("two binding ranges");
        let object = check_object(offset, Some(object_range(1))).expect_err("two binding ranges");
        let array = check_object(offset.array(true), Some(object_range(1)))
            .expect_err("two binding ranges in each element");
        for (error, reason) in [
            (buffer, "structure of several resources"),
            (object, "structure of several resources"),
            (array, "an element of an array has no path"),
        ] {
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert!(error.to_string().contains(reason), "{error}");
        }
    }

    #[test]
    fn buffer_binding_names_the_whole_buffer_as_its_one_resource() {
        let log = Log::new();
        let raw = FakeBuffer::create(&log, "buffer");
        let binding = buffer_binding(raw);
        assert_eq!(binding.r#type, BindingType::Buffer);
        assert_eq!(binding.resource.cast::<()>(), raw.as_ptr().cast::<()>());
        assert!(binding.resource2.is_null());
        // SAFETY: `buffer_binding` writes the field `bufferRange` of the
        // union, so reading it reads initialized memory.
        let range = unsafe { binding.anon0.bufferRange };
        assert_eq!((range.offset, range.size), (0, u64::MAX));
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeBuffer::release_raw(raw) };
    }

    /// The offset of a pointer parameter at `uniform`.
    fn pointer(uniform: u32) -> ShaderOffset {
        ShaderOffset::new(uniform, 8, 0, 0)
    }

    const FLOAT: Pointee = Pointee {
        size: Some(4),
        alignment: 4,
    };

    /// A pointer to floating-point numbers at `offset`.
    fn float_at(offset: usize) -> AddressAt {
        AddressAt {
            offset,
            held: Held::Pointer(FLOAT),
            in_array: false,
        }
    }

    fn resource_at(offset: usize) -> AddressAt {
        AddressAt {
            offset,
            held: Held::Resource,
            in_array: false,
        }
    }

    #[test]
    fn within_adds_the_offsets_of_a_field_and_its_structure() {
        let field = ShaderOffset::new(4, 8, 1, 2);
        let outer = ShaderOffset::new(16, 32, 3, 5);
        assert_eq!(field.within(outer), Some(ShaderOffset::new(20, 8, 4, 2)));
        assert_eq!(field.within(ShaderOffset::new(u32::MAX, 8, 0, 0)), None);
    }

    #[test]
    fn uniform_range_names_the_bytes_of_the_parameter_that_the_data_covers() {
        assert_eq!(uniform_range(pointer(4), 3), 4..7);
        assert_eq!(uniform_range(pointer(4), usize::MAX), 4..12);
        assert!(uniform_range(binding(0, 0), 8).is_empty());
    }

    #[test]
    fn check_plain_refuses_bytes_that_cover_an_address_or_an_undescribed_value() {
        check_plain(None).expect("plain numbers");
        let undescribed = AddressAt {
            held: Held::Undescribed,
            ..resource_at(16)
        };
        for (address, reason) in [
            (float_at(24), "cover the pointer at the offset 24"),
            (resource_at(8), "cover the resource at the offset 8"),
            (
                undescribed,
                "at the offset 16 of the object that Slang does not describe and no call sets, so declare a buffer or a pointer instead",
            ),
        ] {
            let error = check_plain(Some(address)).expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::SetData);
            assert!(error.to_string().contains(reason), "{error}");
        }
    }

    #[test]
    fn check_buffer_address_requires_a_pointer_and_a_writable_buffer_of_the_device() {
        let region = |address, usage| Region {
            device: device(address),
            size: 16,
            usage,
            memory: MemoryType::DeviceLocal,
        };
        let check = |offset, address, region: &Region, device_type| {
            check_buffer_address(offset, address, device(8), (region, device_type))
        };
        let valid = region(8, WRITABLE);
        for device_type in [DeviceType::Vulkan, DeviceType::Cuda, DeviceType::Cpu] {
            let pointee = check(pointer(4), Some(float_at(4)), &valid, device_type);
            assert_eq!(pointee.expect("valid"), FLOAT);
        }
        for (offset, address, reason) in [
            (
                pointer(4),
                None,
                "the 8 bytes of uniform data at the offset 4 of the object are not a pointer",
            ),
            (
                pointer(4),
                Some(float_at(8)),
                "the 8 bytes of uniform data at the offset 4 of the object are not a pointer",
            ),
            (
                pointer(4),
                Some(AddressAt {
                    in_array: true,
                    ..float_at(4)
                }),
                "the 8 bytes of uniform data at the offset 4 of the object are not a pointer",
            ),
            (
                pointer(4),
                Some(resource_at(4)),
                "the 8 bytes of uniform data at the offset 4 of the object are not a pointer",
            ),
            (
                ShaderOffset::new(0, 16, 0, 0),
                Some(float_at(0)),
                "the 16 bytes of uniform data at the offset 0 of the object are not a pointer",
            ),
        ] {
            let error = check(offset, address, &valid, DeviceType::Vulkan).expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{reason}");
            assert_eq!(error.operation(), Operation::SetBufferAddress);
            assert!(error.to_string().ends_with(reason), "{error}");
        }
        for (region, reason) in [
            (region(16, WRITABLE), "the buffer belongs to another device"),
            (
                region(8, BufferUsage::SHADER_RESOURCE),
                "the buffer does not have the use UNORDERED_ACCESS",
            ),
        ] {
            for device_type in [DeviceType::Vulkan, DeviceType::D3d12] {
                let error =
                    check(pointer(0), Some(float_at(0)), &region, device_type).expect_err(reason);
                assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{reason}");
                assert!(error.to_string().ends_with(reason), "{error}");
            }
        }
        let error = check(pointer(0), None, &valid, DeviceType::D3d12).expect_err("no pointers");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }

    #[test]
    fn address_in_buffer_requires_an_aligned_address_with_room_for_one_value() {
        let place = |byte_offset, pointee| address_in_buffer(0x1_0000, 16, byte_offset, pointee);
        for byte_offset in [0, 4, 12] {
            assert_eq!(
                place(byte_offset, FLOAT).expect("a float fits"),
                0x1_0000 + byte_offset
            );
        }
        let vector = Pointee {
            size: Some(12),
            alignment: 4,
        };
        assert_eq!(place(4, vector).expect("a float3 fits"), 0x1_0004);
        for (byte_offset, pointee, reason) in [
            (
                15,
                FLOAT,
                "a value of 4 bytes at the byte offset 15 does not fit the 16 bytes of the buffer",
            ),
            (
                16,
                FLOAT,
                "a value of 4 bytes at the byte offset 16 does not fit the 16 bytes of the buffer",
            ),
            (
                u64::MAX,
                FLOAT,
                "a value of 4 bytes at the byte offset 18446744073709551615 does not fit the 16 bytes of the buffer",
            ),
            (
                8,
                vector,
                "a value of 12 bytes at the byte offset 8 does not fit the 16 bytes of the buffer",
            ),
            (
                2,
                FLOAT,
                "the byte offset 2 gives an address that is not a multiple of 4, the alignment of the values of the pointer",
            ),
        ] {
            let error = place(byte_offset, pointee).expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{reason}");
            assert_eq!(error.operation(), Operation::SetBufferAddress);
            assert!(error.to_string().ends_with(reason), "{error}");
        }
        let error = address_in_buffer(2, 16, 0, FLOAT).expect_err("the buffer is misaligned");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let error = address_in_buffer(0, 16, 0, FLOAT).expect_err("no address");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        let unknown = Pointee {
            size: None,
            ..FLOAT
        };
        let error = place(0, unknown).expect_err("no size");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(
            error.to_string().contains("does not know the size"),
            "{error}"
        );
    }

    #[test]
    fn write_address_writes_the_address_and_keeps_the_buffer_until_the_recording_is_applied() {
        let textures = TextureRecord::default();
        for kind in ["compute", "render", "ray tracing"] {
            let log = Log::new();
            let root = FakeShaderObject::create(&log, "root");
            let raw = FakeBuffer::create(&log, "buffer");
            // SAFETY: the new fake buffer carries one reference, which
            // `adopt` takes.
            let buffer = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
            let recording = RefCell::default();
            let parameters = Parameters::default();
            let settings = Record::new(&parameters);
            let pass = match kind {
                "compute" => compute(&recording),
                "render" => Pass::Render {
                    textures: &textures,
                    recording: &recording,
                },
                _ => ray_tracing(&recording, RayTracingPipelineFlags::empty()),
            };
            // SAFETY: the fake object lives until the test releases it below,
            // and nothing else uses it while the wrapper lives.
            let mut object =
                unsafe { ShaderObject::borrowed(root, device(8), pass, settings.root()) };
            object
                .write_address(pointer(8), (buffer, &HandleRecord::default()), 0x1_0004, 16)
                .expect("the pointer fits");
            drop(object);
            assert_eq!(
                log.events(),
                [Event::set_data(
                    "root",
                    (8, 0, 0),
                    &[4, 0, 1, 0, 0, 0, 0, 0]
                )],
                "{kind}"
            );
            recording.into_inner().apply();
            assert_eq!(
                log.events()[1..],
                [Event::release("buffer", 0), Event::freed("buffer")],
                "{kind}"
            );
            // SAFETY: the test owns the reference of `create` and releases it
            // once.
            unsafe { FakeShaderObject::release_raw(root) };
        }
    }

    #[test]
    fn write_address_keeps_no_buffer_after_a_refusal() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let raw = FakeBuffer::create(&Log::new(), "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let buffer = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let outside = object
            .write_address(pointer(8), (buffer, &HandleRecord::default()), 64, 8)
            .expect_err("the object has 8 bytes");
        assert_eq!(outside.kind(), ErrorKind::InvalidArgument);
        assert_eq!(outside.operation(), Operation::SetBufferAddress);
        drop(object);
        assert_eq!(log.events(), []);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeShaderObject::release_raw(root) };
    }

    #[test]
    fn write_data_passes_the_offset_and_bytes_and_refuses_before_the_call() {
        let log = Log::new();
        let raw = FakeShaderObject::create(&log, "root");
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object =
            unsafe { ShaderObject::borrowed(raw, device(8), compute(&recording), settings.root()) };
        object
            .write_data(Operation::SetData, uniform(4), &[1, 2, 3, 4], 8)
            .expect("the data fits");
        let error = object
            .write_data(Operation::SetData, uniform(6), &[1, 2, 3, 4], 8)
            .expect_err("the data does not fit");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        drop(object);
        assert_eq!(
            log.events(),
            [Event::set_data("root", (4, 0, 0), &[1, 2, 3, 4])]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeShaderObject::release_raw(raw) };
    }

    #[test]
    fn bind_buffer_passes_a_binding_while_the_caller_keeps_its_reference() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let buffer = FakeBuffer::create(&log, "buffer");
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        object
            .bind_buffer(
                binding(1, 2),
                Some(buffer_range(3)),
                buffer,
                device(8),
                WRITABLE,
                &HandleRecord::default(),
            )
            .expect("the binding exists");
        drop(object);
        assert_eq!(
            log.events(),
            [
                Event::add_ref("buffer", 2),
                Event::set_binding("root", (PLACE, 1, 2), "buffer", 2),
            ]
        );
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The fake object releases the reference that it
        // added to the buffer when it is freed.
        unsafe { FakeShaderObject::release_raw(root) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(buffer) };
        assert_eq!(
            log.events()[2..],
            [
                Event::release("root", 0),
                Event::freed("root"),
                Event::release("buffer", 1),
                Event::release("buffer", 0),
                Event::freed("buffer"),
            ]
        );
    }

    #[test]
    fn bind_buffer_refuses_an_entry_of_an_attached_table_that_the_parameter_uses_otherwise() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let raw = FakeBuffer::create(&log, "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let buffer = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let parameters = Parameters::default();
        for (entry, kind, allowed) in [
            (Access::ReadOnly, RangeKind::ReadOnlyBuffer, true),
            (Access::ReadOnly, RangeKind::MutableBuffer, false),
            (Access::ReadWrite, RangeKind::ReadOnlyBuffer, false),
            (Access::ReadWrite, RangeKind::MutableBuffer, false),
        ] {
            let mut recording = Recording::default();
            *recording.attachments_mut() = Attachments::of_buffer(buffer.clone(), entry).0;
            let recording = RefCell::new(recording);
            let settings = Record::new(&parameters);
            let range = BindingRange {
                kind,
                ..buffer_range(3)
            };
            // SAFETY: the fake object lives until the test releases it below,
            // and nothing else uses it while the wrapper lives.
            let mut object = unsafe {
                ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
            };
            let usage = BufferUsage::SHADER_RESOURCE | BufferUsage::UNORDERED_ACCESS;
            let result = object.bind_buffer(
                binding(1, 2),
                Some(range),
                raw,
                device(8),
                usage,
                &HandleRecord::default(),
            );
            assert_eq!(result.is_ok(), allowed, "{entry:?} {kind:?}");
            if let Err(error) = result {
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                assert_eq!(error.operation(), Operation::SetBuffer);
                assert!(
                    error.to_string().contains("entry of an attached"),
                    "{error}"
                );
            }
        }
        // SAFETY: the test owns the reference of `create` and releases it
        // once.
        unsafe { FakeShaderObject::release_raw(root) };
    }

    #[test]
    fn write_handle_writes_a_handle_of_an_attached_table_into_a_parameter_of_its_type_only() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let raw = FakeBuffer::create(&log, "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let buffer = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let (attachments, handle) = Attachments::of_buffer(buffer, Access::ReadOnly);
        let of = |kind| HandleType::Resource {
            kind,
            texture: None,
        };
        let parameters = Parameters::default().with_heap(&[
            (0, 8, of(DescriptorHandleKind::Buffer), "`values`"),
            (0, 24, of(DescriptorHandleKind::Sampler), "`sampler`"),
        ]);
        let settings = Record::new(&parameters);
        let recording = RefCell::new(Recording::default());
        // SAFETY: the fake object lives until the test releases it below, and
        // nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let mut refused = |offset, uniform_size, text: &str| {
            let error = object
                .write_handle(offset, &handle, uniform_size)
                .expect_err("the handle is refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::SetDescriptorHandle);
            assert!(error.to_string().contains(text), "{error}");
        };
        refused(pointer(8), 32, "is not attached to the command encoder");
        *recording.borrow_mut().attachments_mut() = attachments;
        refused(pointer(16), 32, "are not a DescriptorHandle");
        refused(
            ShaderOffset::new(8, 24, 0, 0),
            32,
            "are not a DescriptorHandle",
        );
        refused(pointer(24), 32, "`sampler` takes the handle of a sampler");
        refused(pointer(8), 12, "do not fit the 12 bytes");
        let error = settings
            .check(Operation::BindComputePipeline)
            .expect_err("no handle is set");
        assert!(error.to_string().contains("`values` is not set"), "{error}");
        object
            .write_handle(pointer(8), &handle, 32)
            .expect("the parameter takes the handle");
        let error = settings
            .check(Operation::BindComputePipeline)
            .expect_err("one handle is not set");
        assert!(
            error.to_string().contains("`sampler` is not set"),
            "{error}"
        );
        assert_eq!(
            log.events(),
            [Event::set_descriptor_handle("root", (8, 0, 0), 77)]
        );
        // SAFETY: the test owns the reference of `create` and releases it
        // once.
        unsafe { FakeShaderObject::release_raw(root) };
    }

    #[test]
    fn bind_buffer_refuses_a_buffer_of_another_device_and_a_bad_offset_before_the_call() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let buffer = FakeBuffer::create(&log, "buffer");
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let other = object
            .bind_buffer(
                binding(0, 0),
                Some(buffer_range(1)),
                buffer,
                device(16),
                WRITABLE,
                &HandleRecord::default(),
            )
            .expect_err("another device");
        assert_eq!(other.kind(), ErrorKind::InvalidArgument);
        let past = object
            .bind_buffer(
                binding(7, 0),
                None,
                buffer,
                device(8),
                WRITABLE,
                &HandleRecord::default(),
            )
            .expect_err("no such range");
        assert_eq!(past.kind(), ErrorKind::InvalidArgument);
        drop(object);
        assert_eq!(log.events(), []);
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once.
        unsafe { FakeShaderObject::release_raw(root) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(buffer) };
    }

    fn object_range(binding_count: isize) -> BindingRange {
        BindingRange {
            binding_count,
            kind: RangeKind::SubObject,
            uniform_offset: Some(PLACE),
        }
    }

    #[test]
    fn check_object_accepts_an_existing_binding_of_a_range_of_objects() {
        check_object(binding(0, 0), Some(object_range(1))).expect("it exists");
        check_object(binding(2, 3), Some(object_range(4))).expect("the last element exists");
    }

    #[test]
    fn check_object_rejects_a_missing_range_a_missing_binding_and_every_other_kind() {
        let kind = |kind| {
            Some(BindingRange {
                binding_count: 1,
                kind,
                uniform_offset: Some(PLACE),
            })
        };
        let cases = [
            (ShaderOffset::new(0, 4, 0, 0), Some(object_range(1))),
            (binding(5, 0), None),
            (binding(0, 1), Some(object_range(1))),
            (binding(0, 0), Some(object_range(-1))),
            (binding(0, 0), kind(RangeKind::ReadOnlyBuffer)),
            (binding(0, 0), kind(RangeKind::MutableBuffer)),
            (binding(0, 0), kind(RangeKind::TypedBuffer)),
            (binding(0, 0), kind(RangeKind::Other)),
            (ShaderOffset::new(0, 0, 0, 2), Some(object_range(1))),
        ];
        for (offset, range) in cases {
            let error = check_object(offset, range).expect_err("it is refused");
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{offset:?} {range:?}"
            );
            assert_eq!(error.operation(), Operation::GetObject);
            assert_eq!(error.code(), None);
        }
    }

    #[test]
    fn sub_object_owns_a_reference_until_it_is_dropped_and_its_data_reaches_it() {
        let log = Log::new();
        let constants = FakeShaderObject::create(&log, "constants");
        let root = FakeShaderObject::create(&log, "root");
        FakeShaderObject::add_object(root, (1, 2), constants);
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let mut found = object
            .sub_object(binding(1, 2), Some(object_range(3)))
            .expect("the object exists");
        found
            .write_data(Operation::SetData, uniform(0), &[7, 7], 4)
            .expect("the data fits");
        drop(found);
        drop(object);
        assert_eq!(
            log.events(),
            [
                Event::add_ref("constants", 2),
                Event::add_ref("constants", 3),
                Event::set_data("constants", (0, 0, 0), &[7, 7]),
                Event::release("constants", 2),
            ]
        );
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The root releases the reference that it holds
        // to the object of its parameter when it is freed.
        unsafe { FakeShaderObject::release_raw(root) };
        // SAFETY: as above.
        unsafe { FakeShaderObject::release_raw(constants) };
        assert_eq!(
            log.events()[4..],
            [
                Event::release("root", 0),
                Event::freed("root"),
                Event::release("constants", 1),
                Event::release("constants", 0),
                Event::freed("constants"),
            ]
        );
    }

    #[test]
    fn sub_object_turns_a_null_object_into_an_error_and_refuses_a_bad_offset_before_the_call() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let null = object
            .sub_object(binding(0, 0), Some(object_range(1)))
            .map(drop)
            .expect_err("the parameter has no object");
        assert_eq!(null.kind(), ErrorKind::Failed);
        assert_eq!(null.operation(), Operation::GetObject);
        let buffer = object
            .sub_object(binding(0, 0), Some(buffer_range(1)))
            .map(drop)
            .expect_err("the range takes a buffer");
        assert_eq!(buffer.kind(), ErrorKind::InvalidArgument);
        let past = object
            .sub_object(binding(0, 1), Some(object_range(1)))
            .map(drop)
            .expect_err("the range has one binding");
        assert_eq!(past.kind(), ErrorKind::InvalidArgument);
        drop(object);
        assert_eq!(log.events(), []);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeShaderObject::release_raw(root) };
    }

    #[test]
    fn entry_point_owns_a_reference_until_it_is_dropped_and_checks_the_index() {
        let log = Log::new();
        let entry = FakeShaderObject::create(&log, "entry");
        let root = FakeShaderObject::create(&log, "root");
        FakeShaderObject::add_entry_point(root, entry);
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let missing = object.entry_point(1).expect_err("one entry point only");
        assert_eq!(missing.kind(), ErrorKind::InvalidArgument);
        assert_eq!(missing.operation(), Operation::GetEntryPoint);
        let mut first = object.entry_point(0).expect("the entry point exists");
        first
            .write_data(Operation::SetData, uniform(0), &[9], 4)
            .expect("the data fits");
        drop(first);
        drop(object);
        assert_eq!(
            log.events(),
            [
                Event::add_ref("entry", 2),
                Event::add_ref("entry", 3),
                Event::set_data("entry", (0, 0, 0), &[9]),
                Event::release("entry", 2),
            ]
        );
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The root releases the reference that it holds
        // to its entry point when it is freed.
        unsafe { FakeShaderObject::release_raw(root) };
        // SAFETY: as above.
        unsafe { FakeShaderObject::release_raw(entry) };
        assert_eq!(
            log.events()[4..],
            [
                Event::release("root", 0),
                Event::freed("root"),
                Event::release("entry", 1),
                Event::release("entry", 0),
                Event::freed("entry"),
            ]
        );
    }

    fn kind_range(kind: RangeKind) -> BindingRange {
        BindingRange {
            binding_count: 2,
            kind,
            uniform_offset: Some(PLACE),
        }
    }

    const SAMPLED: TextureUsage = TextureUsage::SHADER_RESOURCE.union(TextureUsage::COPY_SOURCE);

    pub(crate) const PLAIN_2D: TextureType = TextureType {
        dimension: Some(TextureDimension::D2),
        kind: Some(TexelKind::Float),
        declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_unknown),
    };

    /// The name of a parameter that has none.
    pub(crate) fn unnamed() -> Option<String> {
        None
    }

    /// A sampler with point filters that does not compare.
    const POINT: SamplerKind = SamplerKind {
        linear: false,
        compares: false,
    };

    /// The whole of a two-dimensional texture of `Rgba8Unorm` with one mip
    /// level and the uses `usage`, of the device at the address 8.
    pub(crate) fn bound_texture(usage: TextureUsage) -> BoundTexture {
        BoundTexture {
            texture: NonNull::new(std::ptr::without_provenance_mut(64)).expect("non-zero"),
            view: NonNull::<ITextureView>::dangling(),
            device: device(8),
            usage,
            dimension: TextureDimension::D2,
            format: Format::Rgba8Unorm,
            filterable: true,
            range: Subresources {
                mip: 0,
                mip_count: 1,
                layer: 0,
                layer_count: 1,
            },
        }
    }

    fn of(dimension: TextureDimension, kind: TexelKind) -> TextureType {
        TextureType {
            dimension: Some(dimension),
            kind: Some(kind),
            ..PLAIN_2D
        }
    }

    fn declared(format: SlangImageFormat) -> TextureType {
        TextureType {
            declared: Some(format),
            ..PLAIN_2D
        }
    }

    #[test]
    fn an_error_of_the_format_names_the_parameter_and_the_attribute_that_fits() {
        let image = || Some(String::from("image"));
        let rgba32f = Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba32f);
        let unknown = Some(SlangImageFormat::SLANG_IMAGE_FORMAT_unknown);
        for (declared, bound) in [
            (rgba32f, Format::Rgba32Float),
            (unknown, Format::Rgba16Float),
        ] {
            check_declared_format(declared, bound, &image).expect("the format suits");
        }
        let refusals: [(_, _, &dyn Fn() -> Option<String>, _); 4] = [
            (
                rgba32f,
                Format::Rgba16Float,
                &image,
                "the parameter `image` has another format than the texture, whose format is Rgba16Float, so declare the parameter with [format(\"rgba16f\")]",
            ),
            (
                None,
                Format::R11G11B10Float,
                &image,
                "the parameter `image` has a format that the reflection of Slang does not tell, and the texture has the format R11G11B10Float, so make the parameter a field of a structure and declare it with [format(\"r11f_g11f_b10f\")]",
            ),
            (
                None,
                Format::Rgba8Unorm,
                &unnamed,
                "a parameter without a name has a format that the reflection of Slang does not tell, and the texture has the format Rgba8Unorm, so make the parameter a field of a structure and declare it with [format(\"rgba8\")]",
            ),
            (
                rgba32f,
                Format::Rgba8UnormSrgb,
                &image,
                "the parameter `image` has another format than the texture, whose format is Rgba8UnormSrgb",
            ),
        ];
        for (declared, bound, name, expected) in refusals {
            let error = check_declared_format(declared, bound, name).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::SetTexture);
            assert!(error.to_string().ends_with(expected), "{error}");
        }
    }

    #[test]
    fn check_texture_binding_accepts_a_texture_of_the_type_and_the_access_of_the_range() {
        let read = bound_texture(SAMPLED);
        let written = bound_texture(TextureUsage::UNORDERED_ACCESS);
        let mips = BoundTexture {
            range: Subresources {
                mip_count: 4,
                ..read.range
            },
            ..read
        };
        let cubes = BoundTexture {
            dimension: TextureDimension::CubeArray,
            ..read
        };
        let integers = BoundTexture {
            format: Format::R32Uint,
            ..read
        };
        let volume = BoundTexture {
            dimension: TextureDimension::D3,
            ..written
        };
        let float_cubes = of(TextureDimension::CubeArray, TexelKind::Float);
        let uint = of(TextureDimension::D2, TexelKind::Uint);
        let float_volume = of(TextureDimension::D3, TexelKind::Float);
        let rgba8 = declared(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8);
        let rgba16f = declared(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba16f);
        let r32ui = TextureType {
            declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r32ui),
            ..uint
        };
        for (kind, texture, writes) in [
            (RangeKind::ReadOnlyTexture(PLAIN_2D), read, false),
            (RangeKind::ReadOnlyTexture(PLAIN_2D), mips, false),
            (RangeKind::ReadOnlyTexture(float_cubes), cubes, false),
            (RangeKind::ReadOnlyTexture(uint), integers, false),
            (RangeKind::ReadOnlyTexture(r32ui), integers, false),
            (RangeKind::ReadOnlyTexture(rgba16f), read, false),
            (RangeKind::MutableTexture(PLAIN_2D), written, true),
            (RangeKind::MutableTexture(float_volume), volume, true),
            (RangeKind::MutableTexture(rgba8), written, true),
        ] {
            let (place, bound_writes) =
                check_texture_binding(binding(0, 1), Some(kind_range(kind)), &texture, &unnamed)
                    .unwrap_or_else(|error| panic!("{kind:?}: {error}"));
            assert_eq!(place.bindingArrayIndex, 1);
            assert_eq!(bound_writes, writes, "{kind:?}");
        }
    }

    #[test]
    fn check_texture_binding_rejects_a_texture_of_another_type_or_without_the_access() {
        let read = bound_texture(SAMPLED);
        let written = bound_texture(TextureUsage::UNORDERED_ACCESS);
        let array = BoundTexture {
            dimension: TextureDimension::D2Array,
            ..read
        };
        let integers = BoundTexture {
            format: Format::R32Uint,
            ..read
        };
        let written_cube = BoundTexture {
            dimension: TextureDimension::Cube,
            ..written
        };
        let written_mips = BoundTexture {
            range: Subresources {
                mip_count: 2,
                ..written.range
            },
            ..written
        };
        let plain = RangeKind::ReadOnlyTexture(PLAIN_2D);
        let cube = of(TextureDimension::Cube, TexelKind::Float);
        let sint = of(TextureDimension::D2, TexelKind::Sint);
        let rgba16f = declared(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba16f);
        let rgba32ui = TextureType {
            declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba32ui),
            ..of(TextureDimension::D2, TexelKind::Uint)
        };
        let untold = TextureType {
            declared: None,
            ..rgba32ui
        };
        for (kind, texture, reason) in [
            (
                RangeKind::ReadOnlyTexture(untold),
                integers,
                "a format that the reflection of Slang does not tell",
            ),
            (
                RangeKind::ReadOnlyTexture(rgba32ui),
                integers,
                "whose format is R32Uint, so declare the parameter with [format(\"r32ui\")]",
            ),
            (
                RangeKind::ReadOnlyTexture(cube),
                read,
                "of the shape Cube, and the texture has the shape D2",
            ),
            (plain, array, "the texture has the shape D2Array"),
            (plain, integers, "a shader reads the format R32Uint as"),
            (
                RangeKind::ReadOnlyTexture(sint),
                integers,
                "a shader reads the format R32Uint as",
            ),
            (plain, written, "needs the use SHADER_RESOURCE"),
            (
                RangeKind::MutableTexture(PLAIN_2D),
                read,
                "needs the use UNORDERED_ACCESS",
            ),
            (
                RangeKind::MutableTexture(cube),
                written_cube,
                "no cube that a shader writes",
            ),
            (
                RangeKind::MutableTexture(PLAIN_2D),
                written_mips,
                "use a view of one",
            ),
            (
                RangeKind::MutableTexture(rgba16f),
                written,
                "has another format than the texture",
            ),
            (
                RangeKind::MutableTexture(TextureType {
                    declared: None,
                    ..PLAIN_2D
                }),
                written,
                "a format that the reflection of Slang does not tell",
            ),
        ] {
            let error =
                check_texture_binding(binding(0, 0), Some(kind_range(kind)), &texture, &unnamed)
                    .expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::SetTexture);
            assert!(error.to_string().contains(reason), "{error}");
        }
    }

    #[test]
    fn check_texture_binding_rejects_every_other_range_and_a_texture_without_the_use() {
        let cases = [
            (
                binding(0, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
                TextureUsage::RENDER_TARGET,
            ),
            (
                binding(0, 2),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
                SAMPLED,
            ),
            (binding(3, 0), None, SAMPLED),
            (
                ShaderOffset::new(0, 4, 0, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
                SAMPLED,
            ),
            (
                ShaderOffset::new(0, 0, 0, 2),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
                SAMPLED,
            ),
            (
                binding(0, 0),
                Some(kind_range(RangeKind::MutableTexture(PLAIN_2D))),
                SAMPLED,
            ),
            (
                binding(0, 0),
                Some(kind_range(RangeKind::CombinedTextureSampler)),
                SAMPLED,
            ),
            (
                binding(0, 0),
                Some(kind_range(RangeKind::Sampler { comparison: false })),
                SAMPLED,
            ),
            (
                binding(0, 0),
                Some(kind_range(RangeKind::ReadOnlyBuffer)),
                SAMPLED,
            ),
            (
                binding(0, 0),
                Some(kind_range(RangeKind::SubObject)),
                SAMPLED,
            ),
            (binding(0, 0), Some(kind_range(RangeKind::Other)), SAMPLED),
            (
                binding(0, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(TextureType {
                    dimension: None,
                    ..PLAIN_2D
                }))),
                SAMPLED,
            ),
            (
                binding(0, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(TextureType {
                    kind: None,
                    ..PLAIN_2D
                }))),
                SAMPLED,
            ),
        ];
        for (offset, range, usage) in cases {
            let error = check_texture_binding(offset, range, &bound_texture(usage), &unnamed)
                .expect_err("it is refused");
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{offset:?} {range:?}"
            );
            assert_eq!(error.operation(), Operation::SetTexture);
        }
    }

    #[test]
    fn check_sampler_binding_accepts_only_an_existing_binding_of_a_sampler_range() {
        for comparison in [false, true] {
            let range = Some(kind_range(RangeKind::Sampler { comparison }));
            check_sampler_binding(binding(1, 1), range, comparison).expect("it exists");
            let error = check_sampler_binding(binding(1, 1), range, !comparison)
                .expect_err("only one of them compares");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::SetSampler);
        }
        for (offset, range) in [
            (
                binding(1, 2),
                Some(kind_range(RangeKind::Sampler { comparison: false })),
            ),
            (binding(1, 0), None),
            (
                binding(1, 0),
                Some(kind_range(RangeKind::CombinedTextureSampler)),
            ),
            (
                binding(1, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
            ),
            (binding(1, 0), Some(kind_range(RangeKind::MutableBuffer))),
            (
                binding(1, 0),
                Some(kind_range(RangeKind::Sampler { comparison: true })),
            ),
        ] {
            let error = check_sampler_binding(offset, range, false).expect_err("it is refused");
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{offset:?} {range:?}"
            );
            assert_eq!(error.operation(), Operation::SetSampler);
        }
    }

    #[test]
    fn check_structure_binding_accepts_only_an_existing_binding_of_an_acceleration_structure_range()
    {
        check_structure_binding(
            binding(1, 1),
            Some(kind_range(RangeKind::AccelerationStructure)),
        )
        .expect("it exists");
        for (offset, range) in [
            (
                binding(1, 2),
                Some(kind_range(RangeKind::AccelerationStructure)),
            ),
            (binding(1, 0), None),
            (binding(1, 0), Some(kind_range(RangeKind::ReadOnlyBuffer))),
            (binding(1, 0), Some(kind_range(RangeKind::SubObject))),
            (binding(1, 0), Some(kind_range(RangeKind::Other))),
            (
                uniform(0),
                Some(kind_range(RangeKind::AccelerationStructure)),
            ),
        ] {
            let error = check_structure_binding(offset, range).expect_err("it is refused");
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{offset:?} {range:?}"
            );
            assert_eq!(error.operation(), Operation::SetAccelerationStructure);
        }
    }

    #[test]
    fn only_a_compute_pass_with_ray_queries_or_a_ray_tracing_pass_binds_an_acceleration_structure()
    {
        let recording = RefCell::default();
        let found = structure_recording(compute(&recording)).expect("ray queries");
        assert!(std::ptr::eq(found, &raw const recording));
        let found = structure_recording(ray_tracing(&recording, RayTracingPipelineFlags::empty()))
            .expect("a ray tracing pass");
        assert!(std::ptr::eq(found, &raw const recording));
        let error = structure_recording(Pass::Compute {
            recording: &recording,
            ray_queries: false,
        })
        .expect_err("no ray queries");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::SetAccelerationStructure);
        let record = TextureRecord::default();
        let error = structure_recording(Pass::Render {
            textures: &record,
            recording: &recording,
        })
        .expect_err("a render pass");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::SetAccelerationStructure);
    }

    #[test]
    fn bind_structure_passes_the_structure_and_keeps_it_in_the_recording_until_it_is_applied() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let raw = FakeAccelerationStructure::create(&log, "structure");
        // SAFETY: the new fake structure carries one reference, which `adopt`
        // takes.
        let structure = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        object
            .bind_structure(
                binding(1, 0),
                Some(kind_range(RangeKind::AccelerationStructure)),
                raw,
                &recording,
                Retained::of(structure.clone()),
            )
            .expect("the binding exists");
        object
            .bind_structure(
                binding(1, 0),
                Some(kind_range(RangeKind::ReadOnlyBuffer)),
                raw,
                &recording,
                Retained::of(structure.clone()),
            )
            .map(drop)
            .expect_err("the range takes a buffer");
        drop(object);
        drop(structure);
        assert_eq!(
            log.events(),
            [
                Event::add_ref("structure", 2),
                Event::add_ref("structure", 3),
                Event::set_binding("root", (PLACE, 1, 0), "structure", 3),
                Event::add_ref("structure", 4),
                Event::release("structure", 3),
                Event::release("structure", 2),
            ]
        );
        recording.into_inner().apply();
        // SAFETY: the test owns the reference of `create` of the fake object
        // and releases it once. The object releases the reference that it
        // added to the structure when it is freed.
        unsafe { FakeShaderObject::release_raw(root) };
        assert_eq!(
            log.events()[6..],
            [
                Event::release("structure", 1),
                Event::release("root", 0),
                Event::freed("root"),
                Event::release("structure", 0),
                Event::freed("structure"),
            ]
        );
    }

    #[test]
    fn a_binding_records_the_flags_of_the_pipeline_and_a_compute_pass_records_none() {
        type PassOf = fn(&RefCell<Recording>) -> Pass<'_>;

        const SPHERES: RayTracingPipelineFlags = RayTracingPipelineFlags::SPHERES;
        let probe = StateProbe::default();
        probe.build_with(SPHERES, &[]).apply();
        let passes: [(PassOf, bool); 3] = [
            (compute, true),
            (|recording| ray_tracing(recording, SPHERES), true),
            (
                |recording| ray_tracing(recording, RayTracingPipelineFlags::empty()),
                false,
            ),
        ];
        for ((pass, accepted), nested) in passes
            .into_iter()
            .flat_map(|case| [(case, false), (case, true)])
        {
            let log = Log::new();
            let root = FakeShaderObject::create(&log, "root");
            let entry = FakeShaderObject::create(&log, "entry");
            FakeShaderObject::add_entry_point(root, entry);
            let raw = FakeAccelerationStructure::create(&log, "structure");
            // SAFETY: the new fake structure carries one reference, which
            // `adopt` takes.
            let structure = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
            let recording = RefCell::default();
            let parameters = Parameters::default();
            let settings = Record::new(&parameters);
            // SAFETY: the fake object lives until the test releases it below,
            // and nothing else uses it while the wrapper lives.
            let mut object = unsafe {
                ShaderObject::borrowed(root, device(8), pass(&recording), settings.root())
            };
            let bind = |object: &mut ShaderObject<'_>| {
                object
                    .bind_structure(
                        binding(1, 0),
                        Some(kind_range(RangeKind::AccelerationStructure)),
                        raw,
                        &recording,
                        probe.retained(structure),
                    )
                    .expect("the binding exists");
            };
            if nested {
                bind(&mut object.entry_point(0).expect("the entry point exists"));
            } else {
                bind(&mut object);
            }
            drop(object);
            let mut recording = recording.into_inner();
            recording.mark_traced(0..recording.bindings());
            let checked = check_reads(std::slice::from_ref(&recording));
            assert_eq!(checked.is_ok(), accepted, "nested: {nested}, {checked:?}");
            drop(recording);
            // SAFETY: the test owns the reference of `create` of each fake and
            // releases each once.
            unsafe { FakeShaderObject::release_raw(root) };
            // SAFETY: as above.
            unsafe { FakeShaderObject::release_raw(entry) };
        }
    }

    #[test]
    fn a_structure_binding_names_the_structure_as_its_one_resource() {
        let log = Log::new();
        let raw = FakeAccelerationStructure::create(&log, "structure");
        let binding = structure_binding(raw);
        assert_eq!(binding.r#type, BindingType::AccelerationStructure);
        assert_eq!(binding.resource, raw.as_ptr().cast());
        assert!(binding.resource2.is_null());
        // SAFETY: the new fake structure carries one reference, which the
        // owning pointer takes and releases.
        drop(unsafe { Owned::adopt(raw.as_ptr()) });
    }

    #[test]
    fn texture_and_sampler_bindings_name_their_one_resource() {
        let log = Log::new();
        let raw = FakeBuffer::create(&log, "resource");
        let texture = texture_binding(raw.cast());
        assert_eq!(texture.r#type, BindingType::Texture);
        assert_eq!(texture.resource.cast::<()>(), raw.as_ptr().cast::<()>());
        assert!(texture.resource2.is_null());
        let sampler = sampler_binding(raw.cast());
        assert_eq!(sampler.r#type, BindingType::Sampler);
        assert_eq!(sampler.resource.cast::<()>(), raw.as_ptr().cast::<()>());
        assert!(sampler.resource2.is_null());
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeBuffer::release_raw(raw) };
    }

    #[test]
    fn bind_texture_passes_the_view_and_records_the_texture_that_stays_bound() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let view = FakeBuffer::create(&log, "view");
        let record = TextureRecord::default();
        let texture = BoundTexture {
            view: view.cast(),
            ..bound_texture(SAMPLED)
        };
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(
                root,
                device(8),
                Pass::Render {
                    textures: &record,
                    recording: &recording,
                },
                settings.root(),
            )
        };
        object
            .bind_texture(
                binding(2, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
                texture,
                &unnamed,
            )
            .expect("the binding exists");
        let other = object
            .bind_texture(
                binding(2, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
                BoundTexture {
                    device: device(16),
                    ..texture
                },
                &unnamed,
            )
            .expect_err("another device");
        assert_eq!(other.kind(), ErrorKind::InvalidArgument);
        let sampler = object
            .bind_sampler(
                binding(3, 0),
                Some(kind_range(RangeKind::Sampler { comparison: false })),
                view.cast(),
                device(8),
                POINT,
            )
            .map(drop);
        sampler.expect("the sampler binding exists");
        let wrong = object
            .bind_sampler(
                binding(2, 0),
                Some(kind_range(RangeKind::ReadOnlyTexture(PLAIN_2D))),
                view.cast(),
                device(8),
                POINT,
            )
            .expect_err("a texture range");
        assert_eq!(wrong.operation(), Operation::SetSampler);
        drop(object);
        assert_eq!(
            settings
                .check(Operation::BindRenderPipeline)
                .expect("the bind is valid"),
            [TextureAccess {
                texture: texture.texture,
                range: texture.range,
                writes: false,
                filterable: true,
                depth: false,
            }]
        );
        assert_eq!(
            log.events(),
            [
                Event::add_ref("view", 2),
                Event::set_binding("root", (PLACE, 2, 0), "view", 2),
                Event::add_ref("view", 3),
                Event::set_binding("root", (PLACE, 3, 0), "view", 3),
            ]
        );
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The fake object releases the references that
        // it added to the view when it is freed.
        unsafe { FakeShaderObject::release_raw(root) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(view) };
    }

    #[test]
    fn bind_texture_binds_a_texture_that_a_shader_writes_in_a_compute_pass() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let view = FakeBuffer::create(&log, "view");
        let recording = RefCell::default();
        let parameters = Parameters::default();
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        object
            .bind_texture(
                binding(0, 0),
                Some(kind_range(RangeKind::MutableTexture(PLAIN_2D))),
                BoundTexture {
                    view: view.cast(),
                    ..bound_texture(TextureUsage::UNORDERED_ACCESS)
                },
                &unnamed,
            )
            .expect("the binding exists");
        drop(object);
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once.
        unsafe { FakeShaderObject::release_raw(root) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(view) };
    }

    #[test]
    fn each_setter_records_the_parameter_only_when_it_succeeds() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let raw = FakeBuffer::create(&log, "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let buffer = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let recording = RefCell::default();
        let parameters = Parameters::fake(
            true,
            &[
                (0, 0, "buffer"),
                (0, 16, "texture"),
                (0, 24, "sampler"),
                (0, 32, "structure"),
                (0, 40, "pointer"),
            ],
            64,
        );
        let settings = Record::new(&parameters);
        let assert_missing = |name: &str| {
            let error = settings
                .check(Operation::BindComputePipeline)
                .expect_err("a parameter is missing");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert!(error.to_string().contains(name), "{error} for {name}");
        };
        let at = |kind, place| {
            Some(BindingRange {
                uniform_offset: Some(place),
                ..kind_range(kind)
            })
        };
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let mutable = at(RangeKind::MutableBuffer, 0);
        let handles = HandleRecord::default();
        let mut bind =
            |usage| object.bind_buffer(binding(0, 0), mutable, raw, device(8), usage, &handles);
        bind(BufferUsage::SHADER_RESOURCE).expect_err("the buffer cannot be written");
        assert_missing("buffer");
        bind(WRITABLE).expect("the buffer is bound");
        assert_missing("texture");
        let texture = BoundTexture {
            view: raw.cast(),
            ..bound_texture(SAMPLED)
        };
        let assert_set_on_success =
            |object: &mut ShaderObject<'_>,
             name: &str,
             bind: &dyn Fn(&mut ShaderObject<'_>) -> crate::Result<()>| {
                FakeShaderObject::fail_bindings(root, true);
                bind(object).expect_err("slang-rhi refuses the binding");
                assert_missing(name);
                FakeShaderObject::fail_bindings(root, false);
                bind(object).expect("the resource is bound");
            };
        let plain = at(RangeKind::ReadOnlyTexture(PLAIN_2D), 16);
        assert_set_on_success(&mut object, "texture", &|object| {
            object.bind_texture(binding(1, 0), plain, texture, &unnamed)
        });
        assert_missing("sampler");
        let sampler = at(RangeKind::Sampler { comparison: false }, 24);
        assert_set_on_success(&mut object, "sampler", &|object| {
            object.bind_sampler(binding(2, 0), sampler, raw.cast(), device(8), POINT)
        });
        assert_missing("structure");
        let structure = FakeAccelerationStructure::create(&log, "structure");
        // SAFETY: the new fake structure carries one reference, which `adopt`
        // takes.
        let retained = Retained::of(unsafe { Owned::adopt(structure.as_ptr()) }.expect("non-null"));
        let scene = at(RangeKind::AccelerationStructure, 32);
        assert_set_on_success(&mut object, "structure", &|object| {
            let retained = retained.clone();
            object.bind_structure(binding(3, 0), scene, structure, &recording, retained)
        });
        assert_missing("pointer");
        object
            .write_address(
                pointer(40),
                (buffer.clone(), &HandleRecord::default()),
                64,
                40,
            )
            .expect_err("the pointer is outside the object");
        assert_missing("pointer");
        object
            .write_address(pointer(40), (buffer, &HandleRecord::default()), 64, 48)
            .expect("the pointer fits");
        settings
            .check(Operation::BindComputePipeline)
            .expect("every parameter is set");
        drop(object);
        recording.into_inner().apply();
        // SAFETY: the test owns the reference of `create` of the fake object
        // and releases it once.
        unsafe { FakeShaderObject::release_raw(root) };
    }

    #[test]
    fn the_objects_of_an_entry_point_and_of_a_block_record_their_own_parameters() {
        let log = Log::new();
        let root = FakeShaderObject::create(&log, "root");
        let entry = FakeShaderObject::create(&log, "entry");
        let block = FakeShaderObject::create(&log, "block");
        FakeShaderObject::add_entry_point(root, entry);
        FakeShaderObject::add_object(root, (1, 0), block);
        let buffer = FakeBuffer::create(&log, "buffer");
        let recording = RefCell::default();
        let parameters = Parameters::fake(false, &[(1, 0, "entry"), (2, 0, "block")], 1);
        let settings = Record::new(&parameters);
        // SAFETY: the fake object lives until the test releases it below,
        // and nothing else uses it while the wrapper lives.
        let mut object = unsafe {
            ShaderObject::borrowed(root, device(8), compute(&recording), settings.root())
        };
        let set = |object: &mut ShaderObject<'_>| {
            object
                .bind_buffer(
                    binding(0, 0),
                    Some(buffer_range(1)),
                    buffer,
                    device(8),
                    WRITABLE,
                    &HandleRecord::default(),
                )
                .expect("the buffer is bound");
        };
        set(&mut object);
        set(&mut object.entry_point(0).expect("the entry point"));
        let error = settings
            .check(Operation::BindComputePipeline)
            .expect_err("the parameter of the block is missing");
        assert!(error.to_string().contains("block"), "{error}");
        set(&mut object
            .sub_object(binding(1, 0), Some(object_range(1)))
            .expect("the object of the block"));
        settings
            .check(Operation::BindComputePipeline)
            .expect("every parameter is set");
        drop(object);
        for fake in [root, entry, block] {
            // SAFETY: the test owns the reference of `create` of each fake
            // and releases each once.
            unsafe { FakeShaderObject::release_raw(fake) };
        }
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(buffer) };
    }
}
