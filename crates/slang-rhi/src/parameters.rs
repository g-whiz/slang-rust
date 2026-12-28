use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::mem;
use std::ops::Range;
use std::ptr::NonNull;
use std::rc::Rc;

use slang_compiler::reflection::{
    LayoutSize, ModifierId, ProgramLayout, ResourceAccess, ResourceBaseShape, Type, TypeKind,
    TypeLayout, Variable, VariableLayout,
};
use slang_compiler::{
    BindingIndex, BindingSpace, LinkedProgram, Metadata, ParameterCategory, Stage,
};
use slang_compiler_sys::{SlangReflectionTypeLayout, TypeReflection};

use crate::buffer_handles::{Element, HANDLE_SIZE, HandleRecord, Reading, Slot, WritePath};
use crate::code_layout::{self, Moved, Mover, Processor, moved_value};
use crate::device::DeviceType;
use crate::error::{Error, Operation, Result};
use crate::lookup::texture_type_of;
use crate::resource_table::{DescriptorHandleKind, HandleType, HeapUse};
use crate::sampler::SamplerKind;
use crate::shader_object::Pass;
use crate::texture_access::{TextureAccess, check_accesses, check_samplers};

/// The index of the root object among the objects of a program. The objects of
/// the entry points follow it in their order.
const ROOT: usize = 0;

/// The number of the root object among those of a record.
const ROOT_NODE: usize = 0;

/// The parameter categories that name the place of a resource on a device
/// with descriptors: the bindings of Vulkan and the register classes of
/// Direct3D 12 that hold no constant buffers.
const CATEGORIES: [ParameterCategory; 4] = [
    ParameterCategory::DescriptorTableSlot,
    ParameterCategory::ShaderResource,
    ParameterCategory::UnorderedAccess,
    ParameterCategory::SamplerState,
];

/// How a device takes the resources of a program, which decides what counts
/// as one parameter that a program has to set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Storage {
    /// In descriptors. The key of a parameter is its binding range, so one
    /// set element of an array sets the array, because a shader may leave
    /// elements of an array of descriptors alone.
    #[default]
    Descriptors,
    /// As addresses and handles in the uniform data. The key of a parameter
    /// is its byte offset, so each element of an array is a parameter of its
    /// own, and so is each pointer.
    Addresses,
}

impl Storage {
    fn of(device_type: DeviceType) -> Self {
        match device_type {
            DeviceType::Default | DeviceType::Vulkan | DeviceType::D3d12 => Self::Descriptors,
            DeviceType::Cuda | DeviceType::Cpu => Self::Addresses,
        }
    }

    /// Returns the key of the parameter at the binding range `range` and the
    /// byte offset `byte` of an object.
    fn key(self, range: u64, byte: u64) -> u64 {
        match self {
            Self::Descriptors => range,
            Self::Addresses => byte,
        }
    }

    fn key_of(self, place: &slang_rhi_sys::ShaderOffset) -> u64 {
        self.key(
            u64::from(place.bindingRangeIndex),
            u64::from(place.uniformOffset),
        )
    }
}

/// The place of a parameter: the index of its object among the objects of the
/// program, and its key in that object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    object: usize,
    key: u64,
}

/// A parameter that a program sets before the pipeline is bound.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Parameter {
    place: Place,
    /// The path of the parameter in backquotes, with the entry point that
    /// declares it.
    name: String,
    /// Where the metadata of the generated code reports whether the code uses
    /// the parameter, on a device with descriptors.
    location: Option<Location>,
}

/// A place that the metadata of generated code reports on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Location {
    category: ParameterCategory,
    space: BindingSpace,
    index: BindingIndex,
}

/// The elements of an array around a value in the uniform data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Elements {
    /// The number of elements, or `None` for an array without a length.
    count: Option<u64>,
    stride: u64,
}

/// A parameter that is a `DescriptorHandle`, or every element of an array of
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Handle {
    object: usize,
    /// The byte offset of the first handle in the uniform data of the object.
    byte: u64,
    /// The arrays around the handle, from the outermost one.
    arrays: Vec<Elements>,
    ty: HandleType,
    /// The index of the element of the buffer that the handle names, when its
    /// contents hold handles as well.
    element: Option<usize>,
    /// The name as in [`Parameter`].
    name: String,
}

impl Handle {
    /// Returns whether a byte of `range` belongs to a handle.
    fn overlaps(&self, range: &Range<u64>) -> bool {
        fn any(byte: u64, arrays: &[Elements], range: &Range<u64>) -> bool {
            if byte >= range.end {
                return false;
            }
            let Some((elements, inner)) = arrays.split_first() else {
                return range.start < byte.saturating_add(HANDLE_SIZE);
            };
            (0..elements.count.unwrap_or(u64::MAX))
                .map(|index| byte.saturating_add(index.saturating_mul(elements.stride)))
                .take(if elements.stride == 0 { 1 } else { usize::MAX })
                .take_while(|byte| *byte < range.end)
                .any(|byte| any(byte, inner, range))
        }
        !range.is_empty() && any(self.byte, &self.arrays, range)
    }
}

/// The `T` of a `DescriptorHandle<T>`, if Slang gives it.
#[derive(Clone, Copy)]
struct HandleOf<'t>(Option<Type<'t>>);

/// Returns the `T` of the parameter whose declared type is `declared`, a
/// `DescriptorHandle<T>`, if Slang gives it, or `None` when it is no handle.
///
/// The layout of a handle is that of the numbers that represent it, so only
/// the declared type of a parameter tells the two apart.
fn declared_handle(declared: Option<Type<'_>>) -> slang_compiler::Result<Option<HandleOf<'_>>> {
    declared.map_or(Ok(None), handle_resource)
}

/// Returns the `T` of the type `ty`, a `DescriptorHandle<T>`, if Slang gives
/// it, or `None` when `ty` is any other type.
fn handle_resource(ty: Type<'_>) -> slang_compiler::Result<Option<HandleOf<'_>>> {
    if ty.is_descriptor_handle()? {
        Ok(Some(HandleOf(ty.first_type_argument()?)))
    } else {
        Ok(None)
    }
}

/// A type with how much of it Slang shows.
#[derive(Clone, Copy)]
struct Shown<'t> {
    ty: Type<'t>,
    origin: Origin,
    /// The layout of a value of the type in the program, which gives the parts
    /// of a type that only the program knows, or `None` where none is known.
    layout: Option<TypeLayout<'t>>,
    /// The name of the field that has the type, if it is a field.
    field: Option<&'t str>,
    /// Whether the program gives the type as the argument of a type parameter.
    argument: bool,
}

/// What tells a type with its layout from any other.
type LaidOutKey = (
    (NonNull<TypeReflection>, bool),
    NonNull<SlangReflectionTypeLayout>,
);

/// Where a [`Shown`] type comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// The source declares the type.
    Declared,
    /// The type is that of a layout without a declaration, such as that of a
    /// part of a `Tuple`, in which a `DescriptorHandle` looks like the numbers
    /// that represent it.
    Lowered,
}

impl<'t> Shown<'t> {
    fn declared(ty: Type<'t>) -> Self {
        Self {
            ty,
            origin: Origin::Declared,
            layout: None,
            field: None,
            argument: false,
        }
    }

    /// Returns the type of a value with the layout `layout` and the declared
    /// type `declared`, or `None` when Slang shows neither type.
    ///
    /// The type of the layout counts where the declared one only stands for it,
    /// as a type parameter does.
    fn value(layout: TypeLayout<'t>, declared: Option<Type<'t>>) -> Option<Self> {
        let kind = layout.kind().ok();
        let argument = declared.and_then(|ty| ty.kind().ok())
            == Some(TypeKind::GenericTypeParameter)
            && kind != Some(TypeKind::GenericTypeParameter);
        let declared = declared
            .filter(|ty| {
                let declared = ty.kind().ok();
                declared == kind || matches!(declared, Some(TypeKind::Struct | TypeKind::Enum))
            })
            .map(Self::declared);
        let shown = declared.or_else(|| {
            Some(Self {
                origin: Origin::Lowered,
                ..Self::declared(layout.ty()?)
            })
        })?;
        Some(Self {
            layout: Some(layout),
            argument,
            ..shown
        })
    }

    /// Returns `ty`, a part of this type with the layout `layout`, if Slang
    /// gives one, as Slang shows this type.
    fn part(self, ty: Type<'t>, layout: Option<TypeLayout<'t>>) -> Option<Self> {
        let declared = (self.origin == Origin::Declared).then_some(ty);
        match layout {
            Some(layout) => Self::value(layout, declared),
            None => Some(Self {
                ty,
                layout: None,
                field: None,
                ..self
            }),
        }
    }

    /// Returns what tells this type from any other.
    fn key(self) -> (NonNull<TypeReflection>, bool) {
        (self.ty.as_raw(), self.origin == Origin::Lowered)
    }

    /// Returns what tells this type with its layout from any other, or `None` without a
    /// layout.
    fn laid_out_key(self) -> Option<LaidOutKey> {
        Some((self.key(), self.layout?.as_raw()))
    }
}

/// Returns the name in Slang of `ty`, the type of a layout, when it has the
/// representation of a `DescriptorHandle`.
fn looks_like_handle(ty: Type<'_>) -> Option<&'static str> {
    ty.represents_descriptor_handle().then(|| {
        if ty.kind().ok() == Some(TypeKind::Scalar) {
            "uint64_t"
        } else {
            "uint2"
        }
    })
}

/// What the walk of [`reads_stored_handles`] finds in one type.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Node<T> {
    /// A `DescriptorHandle` of a type, if Slang gives it.
    Handle(Option<T>),
    /// The memory of a buffer with elements of a type, if Slang gives it. The
    /// walk takes an unknown one for a holder of handles.
    Buffer(Option<T>),
    /// A value of other parts, which is none for a number.
    Parts(Vec<T>),
    /// A type that can hold a handle for all that Slang shows of it.
    Unknown(Doubt),
}

/// Why a type can hold a handle that the crate does not find.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doubt {
    /// It holds one at a place that Slang does not give, or Slang does not show
    /// what it holds, as with an interface.
    Hidden,
    /// It has a part of the named type of numbers, which represents a handle as
    /// well, and Slang does not show what the source declares there.
    Number(&'static str),
    /// It nests deeper than the walk goes.
    Deep,
}

/// How deep a type can nest before the walk takes it for one that holds a
/// handle, because a generic type can name an unlimited number of types.
const MAX_DEPTH: usize = 64;

/// The largest number of handles in an element of a structured buffer that
/// the crate checks.
const MAX_PLACES: usize = 4096;

/// Why the crate cannot check a handle whose offset, or the stride of whose array,
/// Slang reports as unknown or unbounded.
const NO_PLACE: &str = "Slang gives no number for the place of a handle in it";

/// Why the crate cannot check the handles of a type that nests deeper than
/// [`MAX_DEPTH`].
const TOO_DEEP: &str =
    "its types nest deeper than the 64 levels in which the crate looks for handles";

/// Why the crate cannot check the handles in the element of a structured buffer
/// with an array whose length Slang does not give.
const NO_LENGTH: &str = "an element holds an array whose length Slang does not give, such as an array without a length or one whose length another module sets";

/// What [`search`] does at one type.
enum Visit<T, F> {
    /// It ends with a result.
    Found(F),
    /// It goes on with these types.
    Into(Vec<T>),
}

/// Visits the type `start` and the types that `visit` gives, each once by its
/// identity `key`, and returns what `visit` finds first, or `deep` when a type
/// nests deeper than [`MAX_DEPTH`].
fn search<T, K: PartialEq, F>(
    start: T,
    deep: impl Fn(T) -> F,
    key: impl Fn(&T) -> K,
    visit: impl Fn(T) -> slang_compiler::Result<Visit<T, F>>,
) -> slang_compiler::Result<Option<F>> {
    let mut seen = Vec::new();
    let mut open = vec![(start, 0)];
    while let Some((ty, depth)) = open.pop() {
        if depth > MAX_DEPTH {
            return Ok(Some(deep(ty)));
        }
        let entry = key(&ty);
        if seen.contains(&entry) {
            continue;
        }
        seen.push(entry);
        match visit(ty)? {
            Visit::Found(found) => return Ok(Some(found)),
            Visit::Into(parts) => open.extend(parts.into_iter().map(|part| (part, depth + 1))),
        }
    }
    Ok(None)
}

/// Returns why a shader can read a `DescriptorHandle` from the contents of a
/// buffer that it reaches from a value of the type `ty`, at any depth, or from
/// the value itself when it is `stored` in such a buffer, or `None` when it
/// cannot, where `node` gives the parts of a type and `key` its identity.
fn reads_stored_handles<T: Copy, K: PartialEq>(
    start: (T, bool),
    key: &impl Fn(T) -> K,
    node: &impl Fn(T) -> slang_compiler::Result<Node<T>>,
) -> slang_compiler::Result<Option<Doubt>> {
    search(
        start,
        |_| Doubt::Deep,
        |&(ty, stored)| (key(ty), stored),
        |(ty, stored)| {
            let (parts, stored) = match node(ty)? {
                Node::Handle(_) if stored => return Ok(Visit::Found(Doubt::Hidden)),
                Node::Handle(resource) => (resource.into_iter().collect(), false),
                Node::Buffer(None) => return Ok(Visit::Found(Doubt::Hidden)),
                Node::Unknown(doubt) => return Ok(Visit::Found(doubt)),
                Node::Buffer(Some(element)) => (vec![element], true),
                Node::Parts(parts) => (parts, stored),
            };
            Ok(Visit::Into(
                parts.into_iter().map(|part| (part, stored)).collect(),
            ))
        },
    )
}

/// A type that a value reaches, with the memory that holds it.
#[derive(Clone)]
struct Reached<'t> {
    shown: Shown<'t>,
    /// The type of the elements of the memory that holds it, or `None` for a
    /// part of the value itself, which a program sets as a parameter.
    element: Option<Type<'t>>,
    /// The path of the type in the element, or no words for the element itself.
    path: String,
    /// The number of buffers, pointers, and handles that lead to it.
    links: usize,
    /// Whether it is in a `Tuple` or a `Conditional` of the memory that can hold a
    /// handle, which Slang shows as its resource there.
    wrapped: bool,
}

/// The number of links behind which the crate still reads the name of a type with
/// its arguments, which can double with each link.
const NAMED_LINKS: usize = 8;

/// What a value whose size Slang does not report rightly does to a shader.
const SHIFTED: &str =
    "so that the shader reads what follows it from another place than reflection shows";

/// Why the crate creates no pipeline whose shaders reach a type, and what a
/// program does instead.
#[derive(Clone, Debug)]
struct Refusal {
    reason: String,
    advice: &'static str,
}

/// What a program does instead of a resource in memory.
const NO_STORED_RESOURCE: &str =
    "declare the resource as a parameter or in a parameter block instead";

/// What a program does instead of a handle that Slang shows as its resource, which
/// the crate cannot tell from a resource.
const NO_WRAPPED_HANDLE: &str = "declare a `DescriptorHandle` as a field of a structure instead of a part of a `Tuple` or a `Conditional` or the argument of a type parameter, and any other resource as a parameter or in a parameter block";

/// What a program does instead of a value that Slang does not describe.
const NO_STORED_UNDESCRIBED: &str =
    "use a type that Slang describes, such as a structure of numbers, instead";

/// What a program does instead of a pair of a value and its differential.
const NO_STORED_PAIR: &str = "use a structure with separate fields for the value of the type `T` and the differential of the type `T.Differential` instead, from which the shader makes the pair with `diffPair`";

/// What a program does instead of a `DifferentialPtrPair`.
const NO_STORED_POINTER_PAIR: &str = "use a structure with separate fields for the value of the type `T` and the differential of the type `T.Differential` instead, from which the shader makes the pair with its constructor";

/// What a program does instead of a cooperative vector.
const NO_STORED_VECTOR: &str = "use a structure with an array of the numbers instead, from which the shader sets each element of the `CoopVec`";

/// What a program does instead of an `Optional` of another `Optional`.
const NO_NESTED_OPTIONAL: &str =
    "use one `Optional`, or a structure with a flag of its own for each level, instead";

/// What a program does instead of an `Optional` of a type that stands for a
/// pointer.
const NO_STAND_IN_POINTER: &str = "use the pointer without the `Optional`, because it can be null, or name the pointer type itself in the `Optional`, as in `Optional<float*>`, instead";

/// What a program does instead of a vector or a matrix of small floats that CUDA
/// code aligns in another way.
const NO_SMALL_FLOATS: &str = "use an array of the numbers instead";

/// What a program does instead of a matrix by columns among the parameters of a
/// compute entry point.
const NO_COLUMNS: &str =
    "declare the matrix `row_major`, or make it a global parameter or a part of one, instead";

/// What a program does instead of a pointer to a structure whose values CUDA code
/// aligns to more bytes.
const NO_GAPS: &str = "order the fields of the structure or add padding fields, so that each value of the type starts at a multiple of the larger number and the size of the structure is one as well, or pass the values in a `StructuredBuffer` instead";

/// What a program does instead of a structure inside its own pointee, for which Slang
/// leaves out the bytes.
const NO_INNER: &str =
    "hold a pointer to a type that leads back to the structure instead of the type itself";

/// What a program does instead of a pointer to a `Tuple` or an `Optional` with
/// another layout in CUDA code.
const NO_TUPLE: &str = "use a structure with fields of its own instead";

/// What a program does instead of an array without a length in memory.
const NO_STORED_ARRAY: &str = "pass the items through a pointer or a `StructuredBuffer` that is a parameter of its own, or give the array a fixed length";

/// What a program does instead of an interface in memory.
const NO_STORED_INTERFACE: &str = "use a concrete element type, a generic parameter that the program specializes, or an `extern struct` that the link replaces by a concrete type";

/// Returns why a device that takes resources as addresses runs no shader that
/// reaches the value of the type `shown`: a resource, an interface whose
/// implementations can hold one, an array without a length, which is an address
/// there, or a value that Slang does not describe, in the memory that a buffer, a
/// pointer, or a handle in it leads to, or `None` when that memory holds none of
/// them. An `Optional` for which Slang reports a wrong size counts too. A value
/// outside memory, in the parameter itself, counts only for its size, when Slang
/// hides it with the contents, reports it wrongly, or reports none for a value that it
/// does not describe, such as the output of a mesh shader.
///
/// A value in the memory counts as well when the code for `processor` reads it from
/// another place than Slang reports, on the CPU only behind a pointer.
///
/// The layout of the value shows every type that it reaches, because a handle has
/// the layout of its resource on such a device. A type without a layout counts as
/// one that Slang does not describe.
fn find_stored_resource(
    shown: Shown<'_>,
    processor: Option<Processor>,
) -> slang_compiler::Result<Option<Refusal>> {
    let packed = std::cell::OnceCell::new();
    let found = search(
        Reached::parameter(shown),
        |_| {
            Ok(Refusal {
                reason: format!(
                    "its types nest deeper than the {MAX_DEPTH} levels in which the crate looks for resources"
                ),
                advice: NO_STORED_RESOURCE,
            })
        },
        |reached| (reached.shown.key(), reached.element.is_some()),
        |mut reached| {
            if hides_contents(reached.shown)? {
                match reached.element {
                    Some(element) => {
                        return Ok(Visit::Found(undescribed(&reached, Holder::Element(element))));
                    }
                    None if reached.shown.layout.is_some_and(is_empty) => {
                        return Ok(Visit::Found(undescribed(&reached, Holder::Parameter)));
                    }
                    None => {}
                }
            }
            if let Some(element) = reached.element
                && lacks_length(reached.shown)
            {
                return Ok(Visit::Found(stored_array(&reached, element)));
            }
            if let Some(refusal) = misreported(&reached)? {
                return Ok(Visit::Found(Ok(refusal)));
            }
            reached.wrapped |= reached.wraps_handle()?;
            let (part, element) = match node_of(None, reached.shown)? {
                Node::Handle(resource) => match behind_handle(reached.shown, resource) {
                    Some(behind) => behind,
                    None => return Ok(Visit::Found(undescribed(&reached, Holder::Memory))),
                },
                _ if let Some(element) = reached.element
                    && holds_address(reached.shown.ty) =>
                {
                    return Ok(Visit::Found(stored_resource(&reached, element)));
                }
                _ if let Some(element) = reached.element
                    && reached.shown.ty.kind().ok() == Some(TypeKind::Interface) =>
                {
                    return Ok(Visit::Found(stored_interface(&reached, element)));
                }
                Node::Buffer(Some(element)) => (element, Some(element.ty)),
                Node::Buffer(None) => return Ok(Visit::Found(undescribed(&reached, Holder::Memory))),
                Node::Unknown(Doubt::Hidden) if let Some(element) = reached.element => {
                    return Ok(Visit::Found(undescribed(&reached, Holder::Element(element))));
                }
                Node::Unknown(_) if reached.shown.layout.is_none() => {
                    return Ok(Visit::Found(undescribed(&reached, Holder::Memory)));
                }
                Node::Unknown(_) if reached.shown.layout.is_some_and(is_empty) => {
                    return Ok(Visit::Found(undescribed(&reached, Holder::Parameter)));
                }
                Node::Unknown(_) => return Ok(Visit::Into(Vec::new())),
                Node::Parts(parts) => {
                    let parts = parts.into_iter().rev();
                    return Ok(Visit::Into(parts.map(|part| reached.part(part)).collect()));
                }
            };
            let holder = holder_in(reached.shown.ty, processor)?;
            let next = reached.behind(part, element);
            if let Some(holder) = holder
                && let Some(refusal) = moved_in_memory(&next, holder)?
            {
                if !matches!(holder, code_layout::Holder::Pointee(_)) {
                    return Ok(Visit::Found(Ok(refusal)));
                }
                packed.get_or_init(|| refusal);
            }
            Ok(Visit::Into(vec![next]))
        },
    )?
    .transpose()?;
    Ok(found.or(packed.into_inner()))
}

/// Returns the refusal of a value of the type `shown` when it leads to memory from which
/// the code for `processor` reads a value at another place than Slang reports, in any
/// layout of a type that is not in `compared`, to which it adds those that it visits.
///
/// Slang gives a structure that leads to itself several layouts with other places, and
/// [`find_stored_resource`] looks only into the first one. Their number is finite but can
/// be large, and one can lead to the next in a long chain, so the depth has no limit.
fn find_moved_behind(
    shown: Shown<'_>,
    processor: Processor,
    compared: &mut HashSet<LaidOutKey>,
) -> slang_compiler::Result<Option<Refusal>> {
    let mut open = vec![Reached::parameter(shown)];
    while let Some(reached) = open.pop() {
        let Some(key) = reached.shown.laid_out_key() else {
            continue;
        };
        if !compared.insert(key) {
            continue;
        }
        let (part, element) = match node_of(None, reached.shown)? {
            Node::Parts(parts) => {
                open.extend(parts.into_iter().map(|part| reached.part(part)));
                continue;
            }
            Node::Buffer(Some(element)) => (element, Some(element.ty)),
            Node::Handle(resource) => match behind_handle(reached.shown, resource) {
                Some(behind) => behind,
                None => continue,
            },
            Node::Buffer(None) | Node::Unknown(_) => continue,
        };
        let next = reached.behind(part, element);
        if let Some(holder) = holder_in(reached.shown.ty, Some(processor))?
            && let Some(refusal) = moved_in_memory(&next, holder)?
        {
            return Ok(Some(refusal));
        }
        open.push(next);
    }
    Ok(None)
}

/// Returns whether Slang shows an empty structure for the type `shown`, one of its
/// own, although a value can hold an address. The layout also shows the type in
/// place of a `Conditional` or a type parameter.
fn hides_contents(shown: Shown<'_>) -> slang_compiler::Result<bool> {
    if shown.ty.kind().ok() != Some(TypeKind::Struct) {
        return Ok(false);
    }
    shown.layout.map_or(Ok(false), TypeLayout::hides_contents)
}

/// Returns what the handle `handle` of `resource` leads to on a device that
/// takes resources as addresses, with the type of the elements when it is in
/// memory, or `None` when Slang does not show it.
///
/// The contents of a constant buffer or a parameter block are in memory behind
/// a handle, because no program sets them as parameters. The layout of the
/// handle is that of its resource there, and it gives the types that the program
/// puts in place of type parameters.
fn behind_handle<'t>(
    handle: Shown<'t>,
    resource: Option<Shown<'t>>,
) -> Option<(Shown<'t>, Option<Type<'t>>)> {
    let resource = match handle.layout {
        Some(layout) => Shown::value(layout, resource.map(|resource| resource.ty)),
        None => resource,
    }?;
    if !matches!(
        resource.ty.kind().ok(),
        Some(TypeKind::ConstantBuffer | TypeKind::ParameterBlock)
    ) {
        return Some((resource, None));
    }
    let layout = resource.layout.and_then(TypeLayout::element_type_layout);
    let contents = resource.part(resource.ty.element_type()?, layout)?;
    Some((contents, Some(contents.ty)))
}

impl<'t> Reached<'t> {
    /// Returns the value of a parameter of the type `shown`.
    fn parameter(shown: Shown<'t>) -> Self {
        Self {
            shown,
            element: None,
            path: String::new(),
            links: 0,
            wrapped: false,
        }
    }

    /// Returns `shown`, to which an address in this type leads, in memory with elements
    /// of the type `element`.
    fn behind(&self, shown: Shown<'t>, element: Option<Type<'t>>) -> Self {
        Self {
            element,
            links: self.links + 1,
            ..Self::parameter(shown)
        }
    }

    /// Returns `shown`, a part of this type.
    ///
    /// The path leaves out the name `$base` that Slang gives the structure that
    /// a structure extends, because a shader reads its fields without it.
    fn part(&self, shown: Shown<'t>) -> Self {
        let path = match shown.field.filter(|field| !field.starts_with('$')) {
            Some(field) if self.path.is_empty() => field.to_owned(),
            Some(field) => format!("{}.{field}", self.path),
            None => self.path.clone(),
        };
        Self {
            shown,
            path,
            ..self.clone()
        }
    }

    /// Returns whether this type is a `Tuple` or a `Conditional` that can hold a
    /// handle. It counts as one behind many links, where its name can be too long
    /// to read.
    fn wraps_handle(&self) -> slang_compiler::Result<bool> {
        let laid_out = self.shown.layout.and_then(TypeLayout::ty);
        for ty in [Some(self.shown.ty), laid_out].into_iter().flatten() {
            if matches!(ty.name()?, Some("Tuple" | "Conditional"))
                && (self.links > NAMED_LINKS || ty.full_name()?.contains("DescriptorHandle<"))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns the name of `ty`, this type or the one of the elements around it,
    /// with its type arguments only where few links lead to it, because the
    /// arguments can double with each link.
    fn name(&self, ty: Type<'_>) -> slang_compiler::Result<String> {
        if self.links <= 1 {
            ty.full_name()
        } else {
            Ok(ty.name()?.unwrap_or_default().to_owned())
        }
    }

    /// Returns the name of `ty` with its type arguments where at most
    /// [`NAMED_LINKS`] links lead to it, for a type that its arguments tell from
    /// others.
    fn readable_name(&self, ty: Type<'_>) -> slang_compiler::Result<String> {
        if self.links <= NAMED_LINKS {
            ty.full_name()
        } else {
            self.name(ty)
        }
    }

    /// Returns words for the field of the element that has this type, or no words
    /// when Slang names no field.
    fn field(&self) -> String {
        if self.path.is_empty() {
            String::new()
        } else {
            format!(" in the field `{}`", self.path)
        }
    }
}

/// Returns whether a value of the type `ty` in memory is an address that a
/// shader follows, which a device that takes resources as addresses reads
/// from there.
///
/// A pointer is one too, but a program that declares it says that it holds an
/// address.
fn holds_address(ty: Type<'_>) -> bool {
    matches!(
        ty.kind().ok(),
        Some(
            TypeKind::Resource
                | TypeKind::SamplerState
                | TypeKind::ConstantBuffer
                | TypeKind::ParameterBlock
                | TypeKind::TextureBuffer
                | TypeKind::ShaderStorageBuffer
                | TypeKind::Feedback
                | TypeKind::DynamicResource
        )
    )
}

/// Returns the refusal of the resource `reached` in memory with elements of the
/// type `element`.
fn stored_resource(reached: &Reached<'_>, element: Type<'_>) -> slang_compiler::Result<Refusal> {
    let resource = reached.name(reached.shown.ty)?;
    let reason = if element.as_raw() == reached.shown.ty.as_raw() {
        format!("the elements of its memory are resources of the type `{resource}`")
    } else {
        format!(
            "the element type `{}` of its memory holds a resource of the type `{resource}`{}",
            reached.name(element)?,
            reached.field()
        )
    };
    Ok(Refusal {
        reason,
        advice: if reached.wrapped || reached.shown.argument {
            NO_WRAPPED_HANDLE
        } else {
            NO_STORED_RESOURCE
        },
    })
}

/// Returns whether `shown` is an array without a length or with the length 0,
/// which Slang does not tell apart.
///
/// Slang does not report a length that a constant of the link gives, but the size
/// of the layout shows whether that length is 0 or has no end. The size shows
/// neither for a length that Slang cannot compute, nor for items without a size.
/// Such an array counts as one with a length, because the code holds an address
/// only for an array whose declaration has no length.
fn lacks_length(shown: Shown<'_>) -> bool {
    if shown.ty.kind().ok() != Some(TypeKind::Array) {
        return false;
    }
    match shown.ty.element_count() {
        LayoutSize::Finite(count) => count == 0,
        LayoutSize::Unknown => shown.layout.is_some_and(|layout| {
            let stride = layout.element_stride(ParameterCategory::Uniform).amount;
            match layout.size(ParameterCategory::Uniform).amount {
                LayoutSize::Finite(size) => size == 0 && stride != LayoutSize::Finite(0),
                LayoutSize::Unknown => false,
                _ => true,
            }
        }),
        _ => true,
    }
}

/// Returns the refusal of the array without a length `reached` in memory with
/// elements of the type `element`.
///
/// The code for a device that takes resources as addresses holds such an array as
/// the address and the count of its items.
fn stored_array(reached: &Reached<'_>, element: Type<'_>) -> slang_compiler::Result<Refusal> {
    let array = reached.name(reached.shown.ty)?;
    let place = if element.as_raw() == reached.shown.ty.as_raw() {
        format!("the elements of its memory are arrays of the type `{array}`")
    } else {
        format!(
            "the element type `{}` of its memory holds an array of the type `{array}`{}",
            reached.name(element)?,
            reached.field()
        )
    };
    Ok(Refusal {
        reason: format!(
            "{place} without a length above 0, for which the shader reads an address there"
        ),
        advice: NO_STORED_ARRAY,
    })
}

/// An `Optional` for which Slang reports a wrong size.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Misreported {
    /// The name of its type, and what a program does instead.
    Named(String, &'static str),
    /// In a part of a `Tuple` whose name the crate does not read, so that the part
    /// can also be an `Optional` or a `Tuple` with the right size.
    Unread,
}

/// Returns the refusal of `reached` when it is an `Optional` for which Slang
/// reports a wrong size, or shows one only here, as [`misreported_optional`] says.
fn misreported(reached: &Reached<'_>) -> slang_compiler::Result<Option<Refusal>> {
    let shown = reached.shown;
    let own = misreported_optional(reached, shown.ty, shown.layout)?
        .map(|optional| (optional, reached.element));
    let found = match own {
        None if shown.origin == Origin::Lowered => match memory_of(shown.ty)? {
            Some(element) => {
                let layout = shown.layout.and_then(TypeLayout::element_type_layout);
                misreported_optional(reached, element, layout)?
                    .map(|optional| (optional, Some(element)))
            }
            None => None,
        },
        own => own,
    };
    let Some((optional, element)) = found else {
        return Ok(None);
    };
    let (optional, advice) = match optional {
        Misreported::Named(name, advice) => (Some(name), advice),
        Misreported::Unread => (None, NO_NESTED_OPTIONAL),
    };
    let place = match (optional, element) {
        (None, _) => format!(
            "it leads to a `Tuple` behind more than {NAMED_LINKS} links with a part that can be an `Optional` of an `Optional`"
        ),
        (Some(optional), Some(element)) if reached.readable_name(element)? == optional => {
            format!("the elements of its memory have the type `{optional}`")
        }
        (Some(optional), Some(element)) => format!(
            "the element type `{}` of its memory holds a value of the type `{optional}`{}",
            reached.name(element)?,
            reached.field()
        ),
        (Some(optional), None) => format!(
            "it holds a value of the type `{optional}`{}",
            reached.field()
        ),
    };
    Ok(Some(Refusal {
        reason: format!("{place}, for which Slang reports a wrong size, {SHIFTED}"),
        advice,
    }))
}

/// Returns where the values are to which the handle, the pointer, or the buffer `ty`
/// leads, or `None` when the crate does not compare the places of such values with the
/// code for `processor`.
fn holder_in(
    ty: Type<'_>,
    processor: Option<Processor>,
) -> slang_compiler::Result<Option<code_layout::Holder>> {
    let is_handle = ty.is_descriptor_handle()?;
    Ok(match processor {
        Some(processor) if !is_handle && ty.kind().ok() == Some(TypeKind::Pointer) => {
            Some(code_layout::Holder::Pointee(processor))
        }
        Some(Processor::Cuda) if is_handle => Some(code_layout::Holder::Object),
        Some(Processor::Cuda) => Some(code_layout::Holder::Memory),
        Some(Processor::Cpu) | None => None,
    })
}

/// Returns the refusal of `reached`, the elements of memory in `holder`, when the code
/// reads a value in them from another place than Slang reports.
fn moved_in_memory(
    reached: &Reached<'_>,
    holder: code_layout::Holder,
) -> slang_compiler::Result<Option<Refusal>> {
    let (Some(element), Some(layout)) = (reached.element, reached.shown.layout) else {
        return Ok(None);
    };
    let Some(Moved { path, mover }) = moved_value(layout, holder)? else {
        return Ok(None);
    };
    let element = reached.name(element)?;
    let value = if path.is_empty() {
        format!("the elements of the type `{element}` of its memory")
    } else {
        format!("the field `{path}` of the element type `{element}` of its memory")
    };
    Ok(Some(moved(&value, mover, holder.processor())))
}

/// Returns the refusal of `value`, which the code for `processor` reads from another
/// place than Slang reports because of `mover`.
fn moved(value: &str, mover: Mover, processor: Processor) -> Refusal {
    let (cause, advice) = match mover {
        Mover::SmallFloats(name) => (
            format!("aligns the type `{name}` like one of its numbers"),
            NO_SMALL_FLOATS,
        ),
        Mover::Columns(name) => (
            format!("stores the `column_major` matrix `{name}` by rows there"),
            NO_COLUMNS,
        ),
        Mover::Aligned(name, bytes, shown) => (
            format!("aligns the type `{name}` to {bytes} bytes, but Slang to {shown}"),
            NO_GAPS,
        ),
        Mover::Stored(name, bytes, shown, advice) => {
            let unit = if bytes == 1 { "byte" } else { "bytes" };
            (
                format!("stores the type `{name}` in {bytes} {unit}, but Slang reports {shown}"),
                advice,
            )
        }
        Mover::Inside(name) => (
            format!("lays out the type `{name}` with all bytes of its fields, but Slang does not"),
            NO_INNER,
        ),
        Mover::Tuple => (
            "lays out a `Tuple` or an `Optional` behind a pointer otherwise".to_owned(),
            NO_TUPLE,
        ),
    };
    Refusal {
        reason: format!(
            "the code for {processor} reads {value} from another place than Slang reports, because it {cause}"
        ),
        advice,
    }
}

/// Returns the type of the values in the memory of the pointer or the buffer `ty`,
/// or `None` for any other type.
fn memory_of(ty: Type<'_>) -> slang_compiler::Result<Option<Type<'_>>> {
    Ok(match ty.kind().ok() {
        Some(TypeKind::Pointer | TypeKind::ShaderStorageBuffer) => ty.first_type_argument()?,
        Some(TypeKind::TextureBuffer) => ty.element_type(),
        Some(TypeKind::Resource) => ty.structured_buffer_element(),
        _ => None,
    })
}

/// Returns the `Optional` for which Slang reports a wrong size that the value
/// `reached` of the type `ty` with the layout `layout` is, or that it holds as an
/// item of an array, as the contents of a constant buffer or a parameter block, or
/// in a `Conditional` or a `Tuple`.
///
/// Slang decides the layout from the declared type of the value and the code from
/// the type that the link or the program puts in its place. [`advice_for_optional`]
/// tells the wrong sizes from the right ones.
fn misreported_optional<'t>(
    reached: &Reached<'t>,
    mut ty: Type<'t>,
    mut layout: Option<TypeLayout<'t>>,
) -> slang_compiler::Result<Option<Misreported>> {
    loop {
        if let Some(value) = ty.optional_value()? {
            let advice = advice_for_optional(value.optional_value()?.is_some(), layout)?;
            return advice
                .map(|advice| Ok(Misreported::Named(reached.readable_name(ty)?, advice)))
                .transpose();
        }
        let inner = match (ty.kind().ok(), ty.name()?) {
            (Some(TypeKind::Array | TypeKind::ConstantBuffer | TypeKind::ParameterBlock), _) => {
                layout = layout.and_then(TypeLayout::element_type_layout);
                ty.element_type()
            }
            (Some(TypeKind::Struct), Some("Conditional")) => ty.first_type_argument()?,
            (Some(TypeKind::Struct), Some("Tuple")) => {
                return misreported_in_tuple(reached, ty, layout);
            }
            _ => None,
        };
        let Some(inner) = inner else {
            return Ok(None);
        };
        ty = inner;
    }
}

/// Returns the `Optional` for which Slang reports a wrong size among the parts of
/// `ty`, a `Tuple` with the layout `layout`.
///
/// Only the name of a `Tuple` gives the types of its parts. The name can double
/// with each link, so the crate reads it behind few links only.
fn misreported_in_tuple<'t>(
    reached: &Reached<'t>,
    ty: Type<'t>,
    layout: Option<TypeLayout<'t>>,
) -> slang_compiler::Result<Option<Misreported>> {
    let parts = layout.into_iter().flat_map(TypeLayout::field_layouts);
    let parts = parts.map(VariableLayout::type_layout);
    if reached.links > NAMED_LINKS {
        for mut part in parts {
            while part.is_some_and(|part| part.kind().ok() == Some(TypeKind::Array)) {
                part = part.and_then(TypeLayout::element_type_layout);
            }
            if part.is_some() && is_tuple(part)? {
                return Ok(Some(Misreported::Unread));
            }
        }
        return Ok(None);
    }
    let name = ty.full_name()?;
    for (mut part, mut layout) in type_arguments(&name).into_iter().zip(parts) {
        loop {
            if let Some(array) = part.strip_suffix(']') {
                part = array.rsplit_once('[').map_or("", |(item, _)| item);
                layout = layout.and_then(TypeLayout::element_type_layout);
            } else if part.starts_with("Conditional<") {
                part = type_arguments(part).first().copied().unwrap_or_default();
            } else {
                break;
            }
        }
        if let Some(value) = part.strip_prefix("Optional<")
            && let Some(advice) = advice_for_optional(value.starts_with("Optional<"), layout)?
        {
            return Ok(Some(Misreported::Named(part.to_owned(), advice)));
        }
    }
    Ok(None)
}

/// Returns what a program does instead of an `Optional` with the layout `layout`,
/// whose value the source declares as another `Optional` or not, as `nested` says,
/// or `None` when the layout has the size that the code gives the `Optional`.
///
/// Slang lays out an `Optional` of another `Optional` as the inner one, but the
/// code adds a flag for each. The code adds no flag for a pointer, but the layout
/// has one when the source names a type that only stands for the pointer, such as a
/// type parameter. A layout that is no `Tuple` has no flag, and is right for the
/// pointers, interfaces, and `Optional` types of these that the source names.
fn advice_for_optional(
    nested: bool,
    layout: Option<TypeLayout<'_>>,
) -> slang_compiler::Result<Option<&'static str>> {
    if !is_tuple(layout)? {
        return Ok(None);
    }
    let value = layout
        .and_then(|layout| layout.field_layouts().next())
        .and_then(VariableLayout::type_layout);
    Ok(if nested {
        Some(NO_NESTED_OPTIONAL)
    } else if value.is_some_and(|value| value.kind().ok() == Some(TypeKind::Pointer)) {
        Some(NO_STAND_IN_POINTER)
    } else {
        None
    })
}

/// Returns the names of the type arguments in the name `name` of a type.
fn type_arguments(name: &str) -> Vec<&str> {
    let inside = name
        .split_once('<')
        .and_then(|(_, rest)| rest.rsplit_once('>'))
        .map_or("", |(inside, _)| inside);
    let mut depth = 0_usize;
    inside
        .split(|letter| {
            match letter {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            letter == ',' && depth == 0
        })
        .map(str::trim)
        .collect()
}

/// Returns the refusal of the interface `reached` in memory with elements of the
/// type `element`.
///
/// Reflection does not show which types implement the interface.
fn stored_interface(reached: &Reached<'_>, element: Type<'_>) -> slang_compiler::Result<Refusal> {
    let interface = reached.name(reached.shown.ty)?;
    let place = if element.as_raw() == reached.shown.ty.as_raw() {
        format!("the elements of its memory have the interface `{interface}` as their type")
    } else {
        format!(
            "the element type `{}` of its memory holds a value of the interface `{interface}`{}",
            reached.name(element)?,
            reached.field()
        )
    };
    Ok(Refusal {
        reason: format!(
            "{place}, which a type with a resource can implement without the crate seeing it"
        ),
        advice: NO_STORED_INTERFACE,
    })
}

/// Where a value that Slang does not describe is.
#[derive(Clone, Copy, Debug)]
enum Holder<'t> {
    /// In the parameter itself.
    Parameter,
    /// In memory with elements of this type.
    Element(Type<'t>),
    /// Anywhere in the memory that the value leads to.
    Memory,
}

/// Returns the refusal of the value `reached` in `holder`, whose parts Slang does
/// not show.
fn undescribed(reached: &Reached<'_>, holder: Holder<'_>) -> slang_compiler::Result<Refusal> {
    const HOLDS: &str = "so that it can hold a resource";
    let place = match holder {
        Holder::Parameter => format!(
            "it holds a value of the type `{}`{}, which Slang does not describe",
            reached.name(reached.shown.ty)?,
            reached.field()
        ),
        Holder::Memory => "Slang does not describe what its memory holds".to_owned(),
        Holder::Element(element) if element.as_raw() == reached.shown.ty.as_raw() => format!(
            "Slang does not describe the type `{}` of the elements of its memory",
            reached.name(element)?
        ),
        Holder::Element(element) => format!(
            "the element type `{}` of its memory holds a value of the type `{}`{}, which Slang does not describe",
            reached.name(element)?,
            reached.name(reached.shown.ty)?,
            reached.field()
        ),
    };
    let laid_out = reached.shown.layout.and_then(TypeLayout::ty);
    let hidden = laid_out.unwrap_or(reached.shown.ty);
    let (effect, advice) = match hidden.name()? {
        Some("CoopVec") => (SHIFTED, NO_STORED_VECTOR),
        Some("DifferentialPair") => (HOLDS, NO_STORED_PAIR),
        Some("DifferentialPtrPair") => (HOLDS, NO_STORED_POINTER_PAIR),
        _ => (HOLDS, NO_STORED_UNDESCRIBED),
    };
    Ok(Refusal {
        reason: format!("{place}, {effect}"),
        advice,
    })
}

/// Returns what the type `shown` is to [`reads_stored_handles`], where `program`
/// lays out a structure without a layout, as [`parts_of`] says.
fn node_of<'t>(
    program: Option<ProgramLayout<'t>>,
    shown: Shown<'t>,
) -> slang_compiler::Result<Node<Shown<'t>>> {
    let ty = shown.ty;
    if let Some(resource) = handle_resource(ty)? {
        return Ok(Node::Handle(resource.0.map(Shown::declared)));
    }
    let element_layout = || shown.layout.and_then(TypeLayout::element_type_layout);
    let buffer = |element: Option<Type<'t>>| {
        Node::Buffer(element.and_then(|ty| shown.part(ty, element_layout())))
    };
    Ok(match ty.kind().ok() {
        Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum) => {
            match looks_like_handle(ty) {
                Some(number) if shown.origin == Origin::Lowered => {
                    Node::Unknown(Doubt::Number(number))
                }
                _ => Node::Parts(Vec::new()),
            }
        }
        Some(TypeKind::Struct) => parts_of(program, shown)?,
        Some(TypeKind::Array | TypeKind::ConstantBuffer | TypeKind::ParameterBlock) => ty
            .element_type()
            .and_then(|ty| shown.part(ty, element_layout()))
            .map_or(Node::Unknown(Doubt::Hidden), |part| Node::Parts(vec![part])),
        Some(TypeKind::TextureBuffer) => buffer(ty.element_type()),
        Some(TypeKind::Pointer | TypeKind::ShaderStorageBuffer) => {
            buffer(ty.first_type_argument()?)
        }
        Some(TypeKind::Resource) if ty.is_structured_buffer() => {
            buffer(ty.structured_buffer_element())
        }
        Some(TypeKind::Resource) => match ty.resource_shape().base().ok() {
            Some(
                ResourceBaseShape::Texture1d
                | ResourceBaseShape::Texture2d
                | ResourceBaseShape::Texture3d
                | ResourceBaseShape::TextureCube
                | ResourceBaseShape::TextureBuffer
                | ResourceBaseShape::TextureSubpass
                | ResourceBaseShape::ByteAddressBuffer
                | ResourceBaseShape::AccelerationStructure,
            ) => Node::Parts(Vec::new()),
            _ => Node::Unknown(Doubt::Hidden),
        },
        Some(TypeKind::SamplerState | TypeKind::Feedback) => Node::Parts(Vec::new()),
        _ => Node::Unknown(Doubt::Hidden),
    })
}

/// Returns the parts of the structure `shown`.
///
/// They come from the layout of the structure, because its declaration leaves
/// out the fields of the structure that it extends and has none for a `Tuple`.
/// Without a layout, `program` lays out the structure. That can end the process
/// for a type that names an `extern` type or a global type parameter, so only the
/// target of a handle, whose layout is that of a number, takes this way.
fn parts_of<'t>(
    program: Option<ProgramLayout<'t>>,
    shown: Shown<'t>,
) -> slang_compiler::Result<Node<Shown<'t>>> {
    let hidden = Node::Unknown(Doubt::Hidden);
    if let Some(value) = shown.ty.optional_value()? {
        let part = match shown.layout {
            Some(layout) => {
                value_layout(layout, value)?.and_then(|layout| Shown::value(layout, Some(value)))
            }
            None => Some(Shown::declared(value)),
        };
        return Ok(part.map_or(hidden, |part| Node::Parts(vec![part])));
    }
    let laid_out = shown
        .layout
        .or_else(|| program?.type_layout(shown.ty).ok().flatten());
    let Some(laid_out) = laid_out else {
        return Ok(hidden);
    };
    if laid_out.kind().ok() != Some(TypeKind::Struct) {
        return Ok(Shown::value(laid_out, None)
            .filter(|part| part.ty.kind().ok() != Some(TypeKind::Struct))
            .map_or(hidden, |part| Node::Parts(vec![part])));
    }
    let mut parts = Vec::new();
    for field in laid_out.field_layouts() {
        let declared = field.variable().and_then(Variable::ty);
        let part = match field.type_layout() {
            Some(layout) => Shown::value(layout, declared),
            None => declared.map(Shown::declared),
        };
        let field = match field.variable() {
            Some(variable) => variable.name()?,
            None => None,
        };
        match part {
            Some(part) => parts.push(Shown { field, ..part }),
            None => return Ok(hidden),
        }
    }
    Ok(if parts.is_empty() && !is_empty(laid_out) {
        hidden
    } else {
        Node::Parts(parts)
    })
}

/// Returns the layout of the value of an `Optional` with the layout `layout` and
/// values of the declared type `value`.
///
/// Slang lays out an `Optional` as a `Tuple` of the value and a flag, or as the
/// value alone when it takes the type for one with a bit pattern for no value: a
/// pointer, an interface, or another `Optional`. The declared type decides, also
/// when it stands for another one.
fn value_layout<'t>(
    layout: TypeLayout<'t>,
    value: Type<'t>,
) -> slang_compiler::Result<Option<TypeLayout<'t>>> {
    let alone = matches!(
        value.kind().ok(),
        Some(TypeKind::Pointer | TypeKind::Interface)
    ) || value.optional_value()?.is_some()
        || !is_tuple(Some(layout))?;
    Ok(if alone {
        Some(layout)
    } else {
        layout
            .field_layouts()
            .next()
            .and_then(VariableLayout::type_layout)
    })
}

/// Returns whether the layout `layout` is that of a `Tuple`, as which Slang also
/// lays out an `Optional` with a flag, or not known.
fn is_tuple(layout: Option<TypeLayout<'_>>) -> slang_compiler::Result<bool> {
    let Some(layout) = layout else {
        return Ok(true);
    };
    let name = layout.ty().map(Type::name).transpose()?.flatten();
    Ok(name == Some("Tuple"))
}

/// Returns the type of the handle of a resource of the type `ty`.
fn resource_type(ty: Type<'_>) -> slang_compiler::Result<HandleType> {
    let of = |kind| HandleType::Resource {
        kind,
        texture: None,
    };
    let kind = ty.kind().ok();
    if kind == Some(TypeKind::SamplerState) {
        return Ok(if ty.name()? == Some("SamplerComparisonState") {
            HandleType::Other
        } else {
            of(DescriptorHandleKind::Sampler)
        });
    }
    if kind != Some(TypeKind::Resource) {
        return Ok(HandleType::Other);
    }
    let shape = ty.resource_shape();
    let access = ty.resource_access().ok();
    let base = shape.base().ok();
    Ok(match (base, access) {
        (
            Some(ResourceBaseShape::StructuredBuffer | ResourceBaseShape::ByteAddressBuffer),
            Some(ResourceAccess::Read),
        ) => of(DescriptorHandleKind::Buffer),
        (
            Some(ResourceBaseShape::StructuredBuffer | ResourceBaseShape::ByteAddressBuffer),
            Some(ResourceAccess::ReadWrite),
        ) => of(DescriptorHandleKind::ReadWriteBuffer),
        (Some(ResourceBaseShape::AccelerationStructure), _) => {
            of(DescriptorHandleKind::AccelerationStructure)
        }
        (
            Some(
                ResourceBaseShape::Texture1d
                | ResourceBaseShape::Texture2d
                | ResourceBaseShape::Texture3d
                | ResourceBaseShape::TextureCube,
            ),
            Some(access @ (ResourceAccess::Read | ResourceAccess::ReadWrite)),
        ) if !shape.is_combined() => HandleType::Resource {
            kind: if access == ResourceAccess::Read {
                DescriptorHandleKind::Texture
            } else {
                DescriptorHandleKind::ReadWriteTexture
            },
            texture: Some(texture_type_of(ty)),
        },
        _ => HandleType::Other,
    })
}

/// A parameter whose handles the crate cannot check, so that it refuses code
/// that uses the heap.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Unchecked {
    /// The name as in [`Parameter`].
    name: String,
    reason: String,
}

/// A parameter that is a `ConstantBuffer` or a `ParameterBlock`, or every
/// element of an array of them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Block {
    place: Place,
    /// The index of its object, which the elements of an array share.
    object: usize,
    /// The name as in [`Parameter`].
    name: String,
    /// The number of elements, or `None` for an array without a known length.
    count: Option<u64>,
}

/// A parameter that is a structured buffer with handles in its contents, or every
/// element of an array of them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HandleBuffer {
    place: Place,
    /// The name as in [`Parameter`].
    name: String,
    /// The index of the element of the buffer.
    element: usize,
    /// The number of elements as in [`Block`].
    count: Option<u64>,
}

/// The parameters that a program has to set before its pipeline is bound,
/// computed once from the layout of the program, and its objects.
///
/// On the CPU and on CUDA, these are every resource and every pointer that the
/// program declares, because the code reads the address of each from the
/// uniform data, where an unset one is null. On a device with descriptors,
/// they are the resources that the generated code uses.
#[derive(Clone, Debug, Default)]
pub(crate) struct Parameters {
    storage: Storage,
    /// The parameters in the order of their places.
    required: Vec<Parameter>,
    /// Every `ConstantBuffer` and every `ParameterBlock`, in the order of the
    /// places.
    objects: Vec<Block>,
    entry_points: usize,
    /// Every parameter that is a `DescriptorHandle`, which a program has to
    /// set only when `heap` says that the code reads the heap.
    handles: Vec<Handle>,
    heap: HeapUse,
    /// The parameters that are structured buffers with handles in their
    /// contents.
    buffers: Vec<HandleBuffer>,
    /// The elements with handles of the structured buffers.
    elements: Rc<[Element]>,
    /// The first parameter through which a shader can read a handle that the
    /// crate cannot check, such as behind a pointer.
    unchecked: Option<Unchecked>,
    /// The name of the first parameter that leads to memory with a resource or an
    /// interface in it, or that holds or leads to a value whose size or place Slang
    /// hides or reports wrongly, on a device that takes resources as addresses.
    stored_resource: Option<(String, Refusal)>,
}

impl Parameters {
    /// Reads the parameters of the program of `layout` for a device of the
    /// type `device_type`, those that the code does not use included, without
    /// the handles in the contents of buffers.
    pub(crate) fn of(
        layout: ProgramLayout<'_>,
        device_type: DeviceType,
    ) -> slang_compiler::Result<Self> {
        let processor = match device_type {
            DeviceType::Cuda => Some(Processor::Cuda),
            DeviceType::Cpu => Some(Processor::Cpu),
            _ => None,
        };
        Self::read(
            layout,
            Storage::of(device_type),
            Contents::LeftOut,
            processor,
        )
    }

    /// Returns the parameters of `program`, whose parameters these are, with the
    /// handles in the contents of buffers, which a device that takes resources
    /// as addresses does not have.
    fn with_contents(&self, program: &LinkedProgram) -> slang_compiler::Result<Self> {
        if self.storage == Storage::Addresses {
            return Ok(self.clone());
        }
        let target = program.session().target_index(0)?;
        let layout = program.layout(target)?.into_value();
        Self::read(layout, self.storage, Contents::Read, None)
    }

    fn read(
        layout: ProgramLayout<'_>,
        storage: Storage,
        contents: Contents,
        processor: Option<Processor>,
    ) -> slang_compiler::Result<Self> {
        let mut walk = Walk {
            found: Self {
                storage,
                entry_points: layout.entry_point_layouts().count(),
                ..Self::default()
            },
            object_count: 1,
            owner: String::new(),
            arrays: Vec::new(),
            layout,
            contents,
            processor,
            holder: code_layout::Holder::Object,
            elements: Vec::new(),
            known: Vec::new(),
            depth: 0,
            decided: false,
            searched: Vec::new(),
            compared: HashSet::new(),
        };
        walk.object_count += walk.found.entry_points;
        if let Some(globals) = layout.global_params_var_layout() {
            walk.object(globals, ROOT)?;
        }
        for (index, entry_point) in layout.entry_point_layouts().enumerate() {
            walk.owner = format!(
                " of the entry point `{}`",
                entry_point.name()?.unwrap_or_default()
            );
            walk.holder = if entry_point.stage()? == Some(Stage::Compute) {
                code_layout::Holder::Kernel
            } else {
                code_layout::Holder::Object
            };
            if let Some(parameters) = entry_point.var_layout() {
                walk.object(parameters, ROOT + 1 + index)?;
            }
        }
        let mut found = walk.found;
        found.elements = walk.elements.into();
        found.required.sort_by_key(|parameter| parameter.place);
        found.objects.sort_unstable();
        Ok(found)
    }

    /// Returns an error of `operation` when a parameter, whether or not the code
    /// uses it, leads to memory with a resource or an interface in it, or holds or
    /// leads to a value whose size or place Slang hides or reports wrongly, on a
    /// device that takes resources as addresses.
    ///
    /// The address is data of a buffer there, so a shader could follow any
    /// number that a program writes into the buffer. Behind a value of a hidden or
    /// wrong size, a shader reads the other values from other places than
    /// reflection shows.
    pub(crate) fn check_stored_resources(&self, operation: Operation) -> Result<()> {
        let Some((name, Refusal { reason, advice })) = &self.stored_resource else {
            return Ok(());
        };
        Err(Error::unsupported(
            operation,
            format!(
                "shaders can follow an address that the crate cannot check through the parameter {name}, because {reason}, and a device of the type CPU or CUDA stores a resource as an address, so {advice}"
            ),
        ))
    }

    /// Returns whether the code of the program reads the bindless heap.
    pub(crate) fn heap(&self) -> HeapUse {
        self.heap
    }

    /// Returns whether [`Parameters::used_by`] can drop a parameter.
    pub(crate) fn depend_on_usage(&self) -> bool {
        self.storage == Storage::Descriptors && !self.required.is_empty()
    }

    /// Returns the parameters without those that no entry point of `program`
    /// uses in its generated code, which has been generated before, and with
    /// the use of the bindless heap by that code.
    ///
    /// The caller checks [`Parameters::depend_on_usage`] first, because the
    /// metadata reports no usage on the CPU and on CUDA, where every parameter
    /// is required.
    pub(crate) fn used_by(&self, program: &LinkedProgram) -> slang_compiler::Result<Self> {
        let metadata = self.metadata(program)?;
        let (heap, declared) = self.heap_of(&metadata, program)?;
        let mut required = Vec::new();
        for parameter in &declared.required {
            if let Some(location) = parameter.location
                && is_used(&metadata, location)?
            {
                required.push(parameter.clone());
            }
        }
        Ok(Self {
            required,
            heap,
            ..declared
        })
    }

    /// Returns whether the generated code of `program` reads the bindless
    /// heap.
    pub(crate) fn heap_use(&self, program: &LinkedProgram) -> slang_compiler::Result<HeapUse> {
        let (heap, _) = self.heap_of(&self.metadata(program)?, program)?;
        Ok(heap)
    }

    /// Returns whether the code of `metadata` reads the bindless heap, and the
    /// parameters, with the handles in the contents of buffers unless Slang
    /// reports that the code does not read the heap.
    fn heap_of(
        &self,
        metadata: &[Metadata],
        program: &LinkedProgram,
    ) -> slang_compiler::Result<(HeapUse, Self)> {
        let uses: Vec<_> = metadata
            .iter()
            .map(Metadata::uses_bindless_resource_heap)
            .collect();
        if uses.iter().all(|uses| *uses == Some(false)) {
            return Ok((HeapUse::None, self.clone()));
        }
        let found = self.with_contents(program)?;
        let declares =
            !found.handles.is_empty() || !found.elements.is_empty() || found.unchecked.is_some();
        Ok((heap_use(uses, declares), found))
    }

    /// Returns whether a program has to set the parameter at `place`.
    fn requires(&self, place: Place) -> bool {
        self.required
            .binary_search_by_key(&place, |parameter| parameter.place)
            .is_ok()
    }

    /// Returns whether the object of the index `object`, or one inside it, has a
    /// handle, or a buffer with handles in its contents that the code uses.
    fn leads_to_handles(&self, object: usize) -> bool {
        self.handles.iter().any(|handle| handle.object == object)
            || self
                .buffers
                .iter()
                .any(|buffer| buffer.place.object == object && self.requires(buffer.place))
            || self
                .objects
                .iter()
                .any(|block| block.place.object == object && self.leads_to_handles(block.object))
    }

    /// Returns the metadata of the code of each entry point of `program`.
    fn metadata(&self, program: &LinkedProgram) -> slang_compiler::Result<Vec<Metadata>> {
        let target = program.session().target_index(0)?;
        (0..self.entry_points)
            .map(|index| Ok(program.entry_point_metadata(index, target)?.into_value()))
            .collect()
    }
}

/// Returns whether code reads the bindless heap, where `uses` says for each
/// entry point what Slang reports, if anything. Code without a report counts as
/// code that reads it when the program `declares` a handle.
fn heap_use(uses: impl IntoIterator<Item = Option<bool>>, declares: bool) -> HeapUse {
    if uses.into_iter().any(|uses| uses.unwrap_or(declares)) {
        HeapUse::Reads
    } else {
        HeapUse::None
    }
}

/// Returns whether the code of any of `metadata` uses `location`.
fn is_used(metadata: &[Metadata], location: Location) -> slang_compiler::Result<bool> {
    for metadata in metadata {
        if metadata.is_parameter_location_used(location.category, location.space, location.index)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The sums of the offsets of the variables around a value in each category of
/// [`CATEGORIES`].
#[derive(Clone, Copy, Debug, Default)]
struct Position {
    index: [u64; CATEGORIES.len()],
    space: [u64; CATEGORIES.len()],
    /// The space that the next parameter block starts at.
    block_space: u64,
}

impl Position {
    /// Returns the position of the value of `variable`, a variable at this
    /// position.
    fn descend(self, variable: VariableLayout<'_>) -> Self {
        let offset = |category| variable.offset(category).amount.finite().unwrap_or(0);
        let mut position = self;
        for (sum, category) in position.index.iter_mut().zip(CATEGORIES) {
            *sum = sum.saturating_add(offset(category));
        }
        for (sum, category) in position.space.iter_mut().zip(CATEGORIES) {
            let space = variable
                .binding_space(category)
                .map_or(0, BindingSpace::get);
            *sum = sum.saturating_add(space);
        }
        position.block_space = position
            .block_space
            .saturating_add(offset(ParameterCategory::SubElementRegisterSpace));
        position
    }

    /// Returns the position inside the constant buffer or, with `block`, the
    /// parameter block at this position. A parameter block has spaces of its
    /// own, in which the indexes start at 0.
    fn inside(self, block: bool) -> Self {
        if block {
            Self {
                index: [0; CATEGORIES.len()],
                space: [self.block_space; CATEGORIES.len()],
                block_space: self.block_space,
            }
        } else {
            self
        }
    }

    /// Returns the location of a resource with the layout `layout` at this
    /// position, or `None` when it takes no descriptor.
    fn location(self, layout: TypeLayout<'_>) -> Option<Location> {
        let categories: Vec<_> = layout
            .categories()
            .filter_map(std::result::Result::ok)
            .collect();
        CATEGORIES
            .into_iter()
            .zip(self.space)
            .zip(self.index)
            .find(|((category, _), _)| categories.contains(category))
            .map(|((category, space), index)| Location {
                category,
                space: BindingSpace::new(space),
                index: BindingIndex::new(index),
            })
    }
}

/// The cursor of a walk: the object, the byte offset and the binding range
/// inside it, and the position.
#[derive(Clone, Copy, Debug)]
struct Cursor {
    object: usize,
    byte: u64,
    range: u64,
    position: Position,
}

/// Whether a walk looks for the handles in the contents of buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Contents {
    Read,
    LeftOut,
}

/// A walk through the parameters of a program.
struct Walk<'l> {
    found: Parameters,
    object_count: usize,
    /// The words that name the entry point whose parameters the walk is at,
    /// or no words at the global parameters.
    owner: String,
    /// The arrays of the object around the value that the walk is at, from the
    /// outermost one, on a device with descriptors.
    arrays: Vec<Elements>,
    layout: ProgramLayout<'l>,
    contents: Contents,
    /// The processor whose code can read values from other places than Slang reports.
    processor: Option<Processor>,
    /// Where the values of the object are that the walk is at.
    holder: code_layout::Holder,
    elements: Vec<Element>,
    /// The declared elements of structured buffers that the walk has read, each
    /// with its index in `elements` when it holds handles.
    known: Vec<(NonNull<TypeReflection>, Option<usize>)>,
    /// The number of handles that the walk followed to the element that it reads.
    depth: usize,
    /// Whether the walk is inside a type of which it knows already whether it
    /// can hold a handle.
    decided: bool,
    /// The types of parameters in which the search for a refusal found none.
    searched: Vec<(NonNull<TypeReflection>, bool)>,
    /// The types with their layouts behind which the walk compared all places.
    compared: HashSet<LaidOutKey>,
}

impl<'l> Walk<'l> {
    /// Walks the parameters that `variable` holds, which are the object at the
    /// index `object`. slang-rhi drops each buffer around them.
    fn object(
        &mut self,
        mut variable: VariableLayout<'l>,
        object: usize,
    ) -> slang_compiler::Result<()> {
        let mut position = Position::default();
        while let Some(layout) = variable.type_layout() {
            position = position.descend(variable);
            let kind = layout.kind().ok();
            let element = match kind {
                Some(TypeKind::ConstantBuffer | TypeKind::ParameterBlock) => {
                    layout.element_var_layout()
                }
                _ => None,
            };
            let Some(element) = element else {
                let cursor = Cursor {
                    object,
                    byte: 0,
                    range: 0,
                    position,
                };
                self.value((layout, None), "", cursor)?;
                return self.find_moved(layout, "");
            };
            position = position.inside(kind == Some(TypeKind::ParameterBlock));
            variable = element;
        }
        Ok(())
    }

    /// Walks a value with the layout `layout` and the declared type `declared`
    /// at `cursor`.
    fn value(
        &mut self,
        (layout, declared): (TypeLayout<'l>, Option<Type<'l>>),
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        if let Some(resource) = declared_handle(declared)? {
            let HandleOf(resource) = resource;
            self.find_stored(Shown::value(layout, declared), path)?;
            let ty = resource.map_or(Ok(HandleType::Other), resource_type)?;
            let element = match resource {
                Some(resource) => self.element_of((resource, None), path)?,
                None => None,
            };
            self.found.handles.push(Handle {
                object: cursor.object,
                byte: cursor.byte,
                arrays: self.arrays.clone(),
                ty,
                element,
                name: self.name(path),
            });
            return Ok(());
        }
        if self.found.storage == Storage::Addresses && is_empty(layout) {
            if path.is_empty() && layout.kind().ok() == Some(TypeKind::Struct) {
                return self.fields(layout, path, cursor);
            }
            return self.find_stored(Shown::value(layout, declared), path);
        }
        let kind = layout.kind().ok();
        let stands_for_another = declared.is_some_and(|ty| ty.kind().ok() != kind);
        if stands_for_another
            && matches!(
                kind,
                Some(TypeKind::Array | TypeKind::ConstantBuffer | TypeKind::ParameterBlock)
            )
        {
            self.find_stored(Shown::value(layout, declared), path)?;
        }
        match kind {
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum) => {
                self.find_hidden((layout, declared), path)
            }
            Some(TypeKind::Struct) => {
                let decided = self.decided;
                if declared.is_some() && hides_parts(layout) {
                    self.find_stored(Shown::value(layout, declared), path)?;
                    self.find_hidden((layout, declared), path)?;
                    self.decided = true;
                }
                let walked = self.fields(layout, path, cursor);
                self.decided = decided;
                walked
            }
            Some(TypeKind::OutputStream | TypeKind::MeshOutput) => Ok(()),
            Some(TypeKind::Array) => self.elements((layout, declared), path, cursor),
            Some(kind @ (TypeKind::ConstantBuffer | TypeKind::ParameterBlock)) => {
                self.block((layout, declared), kind, path, cursor)
            }
            _ => {
                self.find_stored(Shown::value(layout, declared), path)?;
                match declared {
                    Some(declared) => self.contents((layout, declared), path, cursor)?,
                    None => self.find_hidden((layout, None), path)?,
                }
                self.require(path, cursor, cursor.position.location(layout));
                Ok(())
            }
        }
    }

    /// Walks the fields of a structure. The path leaves out the name `$base` that
    /// Slang gives the structure that a structure extends.
    fn fields(
        &mut self,
        layout: TypeLayout<'l>,
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        for (index, field) in layout.field_layouts().enumerate() {
            let of_entry_point = self.found.storage == Storage::Addresses
                && path.is_empty()
                && !self.owner.is_empty();
            if field.type_layout().is_some_and(passes_between_stages)
                || of_entry_point && passes_hidden_value(field)
            {
                continue;
            }
            let name = match field.variable() {
                Some(variable) => variable.name()?,
                None => None,
            };
            let name = name.map_or_else(|| index.to_string(), str::to_owned);
            let path = if name.starts_with('$') {
                path.to_owned()
            } else if path.is_empty() {
                name
            } else {
                format!("{path}.{name}")
            };
            let range = u64::try_from(layout.field_binding_range_offset(index)?).unwrap_or(0);
            let byte = field.offset(ParameterCategory::Uniform).amount.finite();
            let handles = self.found.handles.len();
            let cursor = Cursor {
                byte: cursor.byte.saturating_add(byte.unwrap_or(0)),
                range: cursor.range.saturating_add(range),
                position: cursor.position.descend(field),
                ..cursor
            };
            match field.type_layout() {
                Some(layout) => {
                    let declared = field.variable().and_then(Variable::ty);
                    self.value((layout, declared), &path, cursor)?;
                }
                None => self.require(&path, cursor, None),
            }
            if byte.is_none() && self.found.handles.len() > handles {
                self.refuse(&path, NO_PLACE.to_owned());
            }
        }
        Ok(())
    }

    /// Walks the elements of an array. With descriptors, they share one
    /// binding range for each resource. With addresses, an array without a
    /// length is itself a pointer to its elements with their count, whatever
    /// their type, and no call can set it.
    fn elements(
        &mut self,
        (layout, declared): (TypeLayout<'l>, Option<Type<'l>>),
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        let element = layout.element_type_layout();
        let array = declared;
        let declared = declared.and_then(Type::element_type);
        let stride = layout
            .element_stride(ParameterCategory::Uniform)
            .amount
            .finite()
            .unwrap_or(0);
        if self.found.storage == Storage::Descriptors {
            let Some(element) = element else {
                return Ok(());
            };
            self.arrays.push(Elements {
                count: length(layout, stride),
                stride,
            });
            let walked = self.value((element, declared), path, cursor);
            self.arrays.pop();
            return walked;
        }
        let (Some(element), Some(count)) = (element, length(layout, stride)) else {
            self.find_stored(Shown::value(layout, array), path)?;
            self.require(&format!("{path}[]"), cursor, None);
            return Ok(());
        };
        for index in 0..count {
            let before = self.found_count();
            let cursor = Cursor {
                byte: cursor.byte.saturating_add(index.saturating_mul(stride)),
                ..cursor
            };
            self.value((element, declared), &format!("{path}[{index}]"), cursor)?;
            if before == self.found_count() {
                break;
            }
        }
        Ok(())
    }

    /// Walks the fields of a constant buffer or a parameter block, which are
    /// in an object of their own.
    fn block(
        &mut self,
        (layout, declared): (TypeLayout<'l>, Option<Type<'l>>),
        kind: TypeKind,
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        let element = layout
            .element_var_layout()
            .and_then(|element| Some((element, element.type_layout()?)));
        let Some((element, contents)) = element else {
            self.require(path, cursor, None);
            return Ok(());
        };
        let object = self.object_count;
        self.object_count += 1;
        self.found.objects.push(Block {
            place: self.place(cursor),
            object,
            name: self.name(path),
            count: self.count(),
        });
        let inside = cursor.position.inside(kind == TypeKind::ParameterBlock);
        let cursor = Cursor {
            object,
            byte: 0,
            range: 0,
            position: inside.descend(element),
        };
        let inner = declared.and_then(Type::element_type);
        let arrays = mem::take(&mut self.arrays);
        let walked = self.value((contents, inner), path, cursor);
        self.arrays = arrays;
        walked?;
        let holder = mem::replace(&mut self.holder, code_layout::Holder::Object);
        let found = self.find_moved(contents, path);
        self.holder = holder;
        found
    }

    /// Returns the number of elements in the arrays around the value that the
    /// walk is at, or `None` when one of them has no known length.
    fn count(&self) -> Option<u64> {
        self.arrays.iter().try_fold(1_u64, |count, elements| {
            Some(count.saturating_mul(elements.count?))
        })
    }

    /// Records the handles that a shader can read from the memory of the
    /// resource or the pointer at `path` with the layout `layout` and the declared
    /// type `declared`.
    fn contents(
        &mut self,
        (layout, declared): (TypeLayout<'l>, Type<'l>),
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        let buffer = [Some(declared), layout.ty()]
            .into_iter()
            .flatten()
            .find(|ty| ty.is_structured_buffer());
        let Some(buffer) = buffer else {
            let shown = Shown::value(layout, Some(declared));
            return self.find_unchecked((shown, Some(declared), false), path);
        };
        if let Some(element) = self.element_of((buffer, Some(layout)), path)? {
            let parameter = HandleBuffer {
                place: self.place(cursor),
                name: self.name(path),
                element,
                count: self.count(),
            };
            self.found.buffers.push(parameter);
        }
        Ok(())
    }

    /// Records the parameter at `path` of the type `shown` when it leads to memory
    /// with a resource or an interface in it or has a value whose size Slang hides
    /// or reports wrongly, on a device that takes resources as addresses, unless
    /// another one is recorded.
    fn find_stored(&mut self, shown: Option<Shown<'l>>, path: &str) -> slang_compiler::Result<()> {
        let Some(shown) = shown else {
            return Ok(());
        };
        if self.found.storage == Storage::Descriptors || self.found.stored_resource.is_some() {
            return Ok(());
        }
        let mut refusal = None;
        if !self.searched.contains(&shown.key()) {
            refusal = find_stored_resource(shown, self.processor)?;
            self.searched.push(shown.key());
        }
        if let (None, Some(processor)) = (&refusal, self.processor) {
            refusal = find_moved_behind(shown, processor, &mut self.compared)?;
        }
        if let Some(refusal) = refusal {
            self.found.stored_resource = Some((self.name(path), refusal));
        }
        Ok(())
    }

    /// Records the first value in the object at `path` with the layout `layout` that
    /// CUDA code reads from another place than Slang reports, on a device of that
    /// type, unless another parameter is recorded.
    fn find_moved(&mut self, layout: TypeLayout<'l>, path: &str) -> slang_compiler::Result<()> {
        if self.processor != Some(Processor::Cuda) || self.found.stored_resource.is_some() {
            return Ok(());
        }
        if let Some(Moved { path: inner, mover }) = moved_value(layout, self.holder)? {
            let name = self.name(&code_layout::join(path, &inner));
            self.found.stored_resource = Some((name, moved("it", mover, Processor::Cuda)));
        }
        Ok(())
    }

    /// Records the parameter at `path` as one that leads to a handle that the
    /// crate cannot check, for the reason `reason`, unless another one is
    /// recorded.
    fn refuse(&mut self, path: &str, reason: String) {
        let name = self.name(path);
        self.found
            .unchecked
            .get_or_insert(Unchecked { name, reason });
    }

    /// Records the parameter at `path` when a shader can read a handle that the
    /// crate cannot check from the contents of a buffer that it reaches from a
    /// value of the type `shown`, which the source declares as `named`, or from
    /// the value itself when it is `stored` in such a buffer.
    ///
    /// The walk takes a type that Slang does not show for one that holds a handle.
    /// Reflection does not show the handles in a `Tuple`, an `Optional`, an
    /// interface, or a type of an unknown kind, so the crate has nothing to check
    /// there.
    fn find_unchecked(
        &mut self,
        (shown, named, stored): (Option<Shown<'l>>, Option<Type<'l>>, bool),
        path: &str,
    ) -> slang_compiler::Result<()> {
        if self.contents == Contents::LeftOut || self.found.unchecked.is_some() {
            return Ok(());
        }
        let layout = self.layout;
        let doubt = match shown {
            Some(shown) => reads_stored_handles((shown, stored), &Shown::key, &|shown| {
                node_of(Some(layout), shown)
            })?,
            None => Some(Doubt::Hidden),
        };
        let Some(doubt) = doubt else {
            return Ok(());
        };
        let ty = named.or(shown.map(|shown| shown.ty));
        let reason = match doubt {
            _ if self.depth >= MAX_DEPTH => TOO_DEEP.to_owned(),
            Doubt::Deep => TOO_DEEP.to_owned(),
            Doubt::Hidden => format!(
                "{} can hold one where the crate does not find it, such as behind a pointer or in an interface, an Optional, or a Tuple",
                self.type_name(ty)?
            ),
            Doubt::Number(number) => format!(
                "{} can hold one in its part of the type `{number}`, which looks like a DescriptorHandle because Slang does not show the declared type of the part",
                self.type_name(ty)?
            ),
        };
        self.refuse(path, reason);
        Ok(())
    }

    /// Returns words for the type `ty`, with its type arguments only where few
    /// handles lead to it.
    ///
    /// Each handle can lead to a type whose arguments name those of the previous
    /// type twice, so the full name can grow exponentially with the depth.
    fn type_name(&self, ty: Option<Type<'l>>) -> slang_compiler::Result<String> {
        let name = match ty {
            Some(ty) if self.depth <= 1 => Some(ty.full_name()?),
            Some(ty) => ty.name()?.map(str::to_owned),
            None => None,
        };
        Ok(name.map_or_else(
            || "a type that Slang does not name".to_owned(),
            |name| format!("the type `{name}`"),
        ))
    }

    /// Records the parameter at `path` when a value with the layout `layout` and
    /// the declared type `declared`, whose parts have no place that the crate can
    /// take from the reflection of Slang, can hold a handle.
    fn find_hidden(
        &mut self,
        (layout, declared): (TypeLayout<'l>, Option<Type<'l>>),
        path: &str,
    ) -> slang_compiler::Result<()> {
        if self.decided {
            return Ok(());
        }
        self.find_unchecked((Shown::value(layout, declared), declared, true), path)
    }

    /// Returns the index of the element of `buffer`, with its layout when it is a
    /// parameter, as [`Walk::known_element`] does, after a record of the
    /// parameter at `path` when the crate cannot check the handles in the
    /// elements.
    fn element_of(
        &mut self,
        (buffer, layout): (Type<'l>, Option<TypeLayout<'l>>),
        path: &str,
    ) -> slang_compiler::Result<Option<usize>> {
        let element = self.known_element((buffer, layout), path)?;
        if element.is_some() && buffer.resource_access().ok() != Some(ResourceAccess::Read) {
            self.refuse(
                path,
                format!(
                    "a shader can write the handles in {}, which is read-write",
                    self.type_name(Some(buffer))?
                ),
            );
        }
        Ok(element)
    }

    /// Returns the index of the element of `buffer`, the type of a resource
    /// that the parameter at `path` leads to, with its layout when it is the
    /// parameter itself, or `None` when it is no structured buffer with handles in
    /// its element.
    fn known_element(
        &mut self,
        (buffer, layout): (Type<'l>, Option<TypeLayout<'l>>),
        path: &str,
    ) -> slang_compiler::Result<Option<usize>> {
        if self.contents == Contents::LeftOut || self.found.unchecked.is_some() {
            return Ok(None);
        }
        let Some(element) = buffer.structured_buffer_element() else {
            return Ok(None);
        };
        let key = element.as_raw();
        if let Some((_, index)) = self.known.iter().find(|(known, _)| *known == key) {
            return Ok(*index);
        }
        let layout = match layout.and_then(TypeLayout::element_type_layout) {
            Some(element) => Some(element),
            None => self
                .layout
                .type_layout(buffer)?
                .and_then(TypeLayout::element_type_layout),
        };
        let Some(layout) = layout.filter(|_| self.depth < MAX_DEPTH) else {
            let shown = Some(Shown::declared(buffer));
            self.find_unchecked((shown, Some(buffer), false), path)?;
            return Ok(None);
        };
        let mut places = Vec::new();
        self.places((layout, Some(element)), path, 0, &mut places)?;
        if places.is_empty() {
            self.known.push((key, None));
            return Ok(None);
        }
        let Some(stride) = layout.stride(ParameterCategory::Uniform).amount.finite() else {
            self.refuse(path, NO_PLACE.to_owned());
            return Ok(None);
        };
        let index = self.elements.len();
        self.known.push((key, Some(index)));
        self.elements.push(Element {
            stride,
            slots: Vec::new(),
        });
        let mut slots = Vec::with_capacity(places.len());
        self.depth += 1;
        for (offset, resource) in places {
            slots.push(Slot {
                offset,
                ty: resource.map_or(Ok(HandleType::Other), resource_type)?,
                element: match resource {
                    Some(resource) => self.element_of((resource, None), path)?,
                    None => None,
                },
            });
        }
        self.depth -= 1;
        if let Some(element) = self.elements.get_mut(index) {
            element.slots = slots;
        }
        Ok(Some(index))
    }

    /// Adds the byte offset and the resource of each handle in a value of the
    /// element of a structured buffer to `places`, where the value has the
    /// layout `layout` and the declared type `declared` and lies `byte` bytes
    /// into the element.
    ///
    /// A part whose offset or stride Slang does not give counts as one at the
    /// start of the value. The element then has no known size either, for which
    /// [`Walk::known_element`] refuses the parameter.
    fn places(
        &mut self,
        (layout, declared): (TypeLayout<'l>, Option<Type<'l>>),
        path: &str,
        byte: u64,
        places: &mut Vec<(u64, Option<Type<'l>>)>,
    ) -> slang_compiler::Result<()> {
        let Some(declared) = declared else {
            return self.find_hidden((layout, None), path);
        };
        if let Some(resource) = handle_resource(declared)? {
            places.push((byte, resource.0));
            return Ok(());
        }
        if declared.kind().ok() == Some(TypeKind::Struct) && hides_parts(layout) {
            return self.find_hidden((layout, Some(declared)), path);
        }
        match layout.kind().ok() {
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum) => {
                self.find_hidden((layout, Some(declared)), path)
            }
            Some(TypeKind::Struct) => {
                for field in layout.field_layouts() {
                    let Some(layout) = field.type_layout() else {
                        continue;
                    };
                    let declared = field.variable().and_then(Variable::ty);
                    let offset = field.offset(ParameterCategory::Uniform).amount.finite();
                    let byte = byte.saturating_add(offset.unwrap_or(0));
                    self.places((layout, declared), path, byte, places)?;
                }
                Ok(())
            }
            Some(TypeKind::Array) => {
                let stride = layout
                    .element_stride(ParameterCategory::Uniform)
                    .amount
                    .finite()
                    .unwrap_or(0);
                let (Some(element), Some(count)) =
                    (layout.element_type_layout(), length(layout, stride))
                else {
                    self.refuse(path, NO_LENGTH.to_owned());
                    return Ok(());
                };
                for index in 0..count {
                    let before = places.len();
                    let byte = byte.saturating_add(index.saturating_mul(stride));
                    self.places((element, declared.element_type()), path, byte, places)?;
                    if places.len() == before {
                        break;
                    }
                    if places.len() > MAX_PLACES {
                        self.refuse(
                            path,
                            format!("an element holds more than {MAX_PLACES} handles"),
                        );
                        return Ok(());
                    }
                }
                Ok(())
            }
            _ => {
                let shown = Shown::value(layout, Some(declared));
                self.find_unchecked((shown, Some(declared), true), path)
            }
        }
    }

    /// Returns the numbers of the parameters and objects that the walk found.
    fn found_count(&self) -> [usize; 3] {
        [
            self.found.required.len(),
            self.found.objects.len(),
            self.found.handles.len(),
        ]
    }

    /// Returns the path in backquotes with the words of the entry point.
    fn name(&self, path: &str) -> String {
        format!("`{path}`{}", self.owner)
    }

    fn place(&self, cursor: Cursor) -> Place {
        Place {
            object: cursor.object,
            key: self.found.storage.key(cursor.range, cursor.byte),
        }
    }

    fn require(&mut self, path: &str, cursor: Cursor, location: Option<Location>) {
        self.found.required.push(Parameter {
            place: self.place(cursor),
            name: self.name(path),
            location,
        });
    }
}

/// Returns whether Slang shows no declared type for a part of the structure of
/// the layout `layout`, such as an `Optional` or a `Tuple`.
fn hides_parts(layout: TypeLayout<'_>) -> bool {
    layout.kind().ok() != Some(TypeKind::Struct)
        || layout
            .field_layouts()
            .any(|field| field.variable().and_then(Variable::ty).is_none())
}

/// Returns whether a value of the layout `layout` has no uniform data according to
/// Slang.
fn is_empty(layout: TypeLayout<'_>) -> bool {
    layout.size(ParameterCategory::Uniform).amount == LayoutSize::Finite(0)
}

/// Returns whether only the stages of a pipeline pass values of the layout
/// `layout` to each other, so that no program sets them.
fn passes_between_stages(layout: TypeLayout<'_>) -> bool {
    let mut categories = layout
        .categories()
        .filter_map(std::result::Result::ok)
        .peekable();
    categories.peek().is_some()
        && categories.all(|category| {
            matches!(
                category,
                ParameterCategory::VaryingInput
                    | ParameterCategory::VaryingOutput
                    | ParameterCategory::RayPayload
                    | ParameterCategory::HitAttributes
                    | ParameterCategory::CallablePayload
            )
        })
}

/// Returns whether only the stages of a pipeline pass the value of `parameter`, a
/// parameter of an entry point, to each other, where Slang hides the size of the
/// value.
///
/// The layout of such a value has no category that tells a payload from a
/// parameter of the program, so the direction of the parameter decides. A
/// `uniform` parameter with a direction looks the same, but no code for a device
/// that takes resources as addresses reads it from the program: Slang generates
/// none, or passes it as the payload of a callable shader.
fn passes_hidden_value(parameter: VariableLayout<'_>) -> bool {
    let without_category = parameter
        .type_layout()
        .is_some_and(|layout| layout.categories().next().is_none());
    without_category
        && parameter.variable().is_some_and(|variable| {
            [ModifierId::In, ModifierId::Out, ModifierId::InOut]
                .into_iter()
                .any(|direction| variable.has_modifier(direction))
        })
}

/// Returns the number of elements, at least 1, of the array with the layout
/// `layout` and the stride `stride` in its uniform data, or `None` when the
/// array has no length or Slang does not know it.
///
/// Slang does not report the length that a constant of another module gives
/// when it links the program, but the size of the layout takes it into
/// account.
pub(crate) fn length(layout: TypeLayout<'_>, stride: u64) -> Option<u64> {
    match layout.ty()?.element_count() {
        LayoutSize::Finite(count @ 1..) => Some(count),
        LayoutSize::Unknown => {
            let size = layout.size(ParameterCategory::Uniform).amount.finite()?;
            (stride > 0).then(|| size.div_ceil(stride))
        }
        _ => None,
    }
}

/// The place of a resource that a program bound: the number of its object among
/// those of the record, its binding range, and its position in the array of the
/// range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BindingSlot {
    node: usize,
    range: u32,
    element: u32,
}

/// The way from a shader object to one of the objects that it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    EntryPoint(usize),
    /// The object of one element of a binding range of constant buffers or
    /// parameter blocks.
    Element {
        range: u32,
        element: u32,
    },
}

/// What is bound at each place, in the order in which the places were first bound.
#[derive(Debug)]
struct Bound<K, T> {
    positions: BTreeMap<K, usize>,
    values: Vec<T>,
}

impl<K, T> Default for Bound<K, T> {
    fn default() -> Self {
        Self {
            positions: BTreeMap::new(),
            values: Vec::new(),
        }
    }
}

impl<K: Ord, T> Bound<K, T> {
    /// Puts `value` at `place`, in place of what was bound there before.
    fn set(&mut self, place: K, value: T) {
        let position = *self.positions.entry(place).or_insert(self.values.len());
        match self.values.get_mut(position) {
            Some(bound) => *bound = value,
            None => self.values.push(value),
        }
    }
}

/// The record of the parameters that a program has set since it bound a
/// pipeline.
#[derive(Debug)]
pub(crate) struct Record<'r> {
    parameters: &'r Parameters,
    /// Whether each of the required parameters is set, in their order.
    set: RefCell<Vec<bool>>,
    /// The handles that are set, each by the number of its object among those of
    /// the record and its index in the layout.
    set_handles: RefCell<HashSet<(usize, usize)>>,
    /// The number of each object below the root object that the program has
    /// asked for, by the number of the object that holds it and the step from
    /// there. The root object has the number [`ROOT_NODE`].
    ///
    /// The elements of an array of constant buffers share one index in the
    /// layout, but each is an object with bindings of its own.
    nodes: RefCell<BTreeMap<(usize, Step), usize>>,
    textures: RefCell<Bound<BindingSlot, TextureAccess>>,
    samplers: RefCell<Bound<BindingSlot, SamplerKind>>,
    /// The buffers from which the shaders read handles, each at the place of
    /// the parameter that reaches it.
    readings: RefCell<Bound<Held, Reading>>,
    /// The records of the handles in the buffers that the shaders can write.
    writes: RefCell<Bound<Held, (HandleRecord, WritePath)>>,
}

/// The place of what an object of a program holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Held {
    Binding(BindingSlot),
    /// The bytes from an offset of the uniform data of the object with the number
    /// `node`.
    Bytes {
        node: usize,
        offset: u32,
    },
}

/// The parameter of an object: a binding, or a handle or a pointer in the uniform
/// data from an offset.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Spot<'p> {
    Binding(&'p slang_rhi_sys::ShaderOffset),
    Bytes(u32),
}

impl<'r> Record<'r> {
    pub(crate) fn new(parameters: &'r Parameters) -> Self {
        Self {
            parameters,
            set: RefCell::new(vec![false; parameters.required.len()]),
            set_handles: RefCell::default(),
            nodes: RefCell::default(),
            textures: RefCell::default(),
            samplers: RefCell::default(),
            readings: RefCell::default(),
            writes: RefCell::default(),
        }
    }

    /// Gives the reads and the writes of buffers that the bind `operation` left
    /// to `recording`, the recording of the command encoder of `pass`, or
    /// returns an error and changes nothing.
    ///
    /// Code that reads the heap can also write each read-write entry of an
    /// attached table.
    pub(crate) fn finish(&self, pass: Pass<'_>, operation: Operation) -> Result<()> {
        let writes = self.writes.borrow().values.clone();
        let readings = self.readings.borrow().values.clone();
        let mut recording = pass.recording().borrow_mut();
        let tables = recording.attachments().clone();
        let events = recording.handles_mut();
        events.bind(readings, writes, pass, operation)?;
        if self.parameters.heap == HeapUse::Reads {
            events.write_tables(&tables);
        }
        Ok(())
    }

    /// Returns the part of the record of the root object.
    pub(crate) fn root(&self) -> ObjectRecord<'_> {
        ObjectRecord {
            record: self,
            object: Some(ROOT),
            node: ROOT_NODE,
        }
    }

    /// Returns the number of the object that `step` leads to from the object
    /// with the number `parent`.
    fn node(&self, parent: usize, step: Step) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        let next = nodes.len() + 1;
        *nodes.entry((parent, step)).or_insert(next)
    }

    /// Returns the number of the object that `step` leads to from the object
    /// with the number `parent`, or `None` when the program has not asked for it.
    fn reached(&self, parent: usize, step: Step) -> Option<usize> {
        self.nodes.borrow().get(&(parent, step)).copied()
    }

    /// Returns a message on the first handle, or the first buffer with handles in
    /// its contents, that is not set in an object that code reads, if any.
    ///
    /// The code of a program does not say which elements of an array it reads,
    /// and an element that is not set reads as the handle zero, which names an
    /// entry of the heap, so every element has to be set.
    fn missing_handle(&self) -> Option<String> {
        let entry_points = (0..self.parameters.entry_points).map(|index| {
            let node = self.reached(ROOT_NODE, Step::EntryPoint(index));
            (ROOT + 1 + index, node)
        });
        std::iter::once((ROOT, Some(ROOT_NODE)))
            .chain(entry_points)
            .find_map(|(object, node)| self.missing_in(object, node))
    }

    /// Returns what [`Record::missing_handle`] does for the object of the index
    /// `object` in the layout, which has the number `node` among those of the
    /// record, or none when the program has not asked for it.
    fn missing_in(&self, object: usize, node: Option<usize>) -> Option<String> {
        let parameters = self.parameters;
        let set_handles = self.set_handles.borrow();
        let is_set = |index| node.is_some_and(|node| set_handles.contains(&(node, index)));
        let handle = parameters
            .handles
            .iter()
            .enumerate()
            .find(|(index, handle)| handle.object == object && !is_set(*index));
        if let Some((_, handle)) = handle {
            return Some(format!("the parameter {} is not set", handle.name));
        }
        let slot = |place: Place, element: u64| {
            Some(BindingSlot {
                node: node?,
                range: u32::try_from(place.key).ok()?,
                element: u32::try_from(element).ok()?,
            })
        };
        let readings = self.readings.borrow();
        let is_bound = |slot| readings.positions.contains_key(&Held::Binding(slot));
        for buffer in &parameters.buffers {
            if buffer.place.object != object || !parameters.requires(buffer.place) {
                continue;
            }
            let Some(count) = buffer.count else {
                return Some(without_length(&buffer.name));
            };
            let unset =
                (0..count).find(|element| !slot(buffer.place, *element).is_some_and(is_bound));
            if let Some(element) = unset {
                return Some(if count == 1 {
                    format!("the parameter {} is not set", buffer.name)
                } else {
                    in_element("no buffer is set", &buffer.name, element)
                });
            }
        }
        for block in &parameters.objects {
            if block.place.object != object || !parameters.leads_to_handles(block.object) {
                continue;
            }
            let Some(count) = block.count else {
                return Some(without_length(&block.name));
            };
            for element in 0..count {
                let inner = slot(block.place, element).and_then(|slot| {
                    let BindingSlot {
                        node,
                        range,
                        element,
                    } = slot;
                    self.reached(node, Step::Element { range, element })
                });
                if let Some(missing) = self.missing_in(block.object, inner) {
                    return Some(if count == 1 {
                        missing
                    } else {
                        in_element(&missing, &block.name, element)
                    });
                }
            }
        }
        None
    }

    /// Checks that every required parameter is set and that the bound textures
    /// and samplers go together, and returns the textures that are bound.
    /// Otherwise returns an error of `operation`, which names the first parameter
    /// that is not set.
    ///
    /// The samplers and the textures get no check when shaders reach resources
    /// by handles, because a handle can name the partner of either.
    pub(crate) fn check(&self, operation: Operation) -> Result<Vec<TextureAccess>> {
        if let (Some(Unchecked { name, reason }), HeapUse::Reads) =
            (&self.parameters.unchecked, self.parameters.heap)
        {
            return Err(Error::invalid(
                operation,
                format!(
                    "shaders can read handles through the parameter {name} that the crate does not check, because {reason}, so keep handles in parameters and in read-only structured buffers"
                ),
            ));
        }
        let set = self.set.borrow();
        let required = self.parameters.required.iter().zip(set.iter());
        let required = required
            .filter(|(_, set)| !**set)
            .map(|(parameter, _)| format!("the parameter {} is not set", parameter.name))
            .next();
        let missing = required.or_else(|| match self.parameters.heap {
            HeapUse::None => None,
            HeapUse::Reads => self.missing_handle(),
        });
        if let Some(missing) = missing {
            return Err(Error::invalid(operation, missing));
        }
        let accesses = &self.textures.borrow().values;
        check_accesses(accesses, operation)?;
        if self.parameters.heap == HeapUse::None {
            check_samplers(&self.samplers.borrow().values, accesses, operation)?;
        }
        Ok(accesses.clone())
    }
}

/// Returns the message on the parameter `name`, an array that holds handles and
/// has no known length.
///
/// Reflection does not show how many elements the program has to set, so the
/// crate has nothing to compare the set ones with.
fn without_length(name: &str) -> String {
    format!(
        "the parameter {name} is an array that can hold handles and whose length Slang does not give, so the crate cannot check that every element is set"
    )
}

/// Returns the message `missing` on the element `element` of the array `name`.
fn in_element(missing: &str, name: &str, element: u64) -> String {
    format!(
        "{missing} in the element {element} of the array {name}, and shaders that read the heap need every element that can hold a handle"
    )
}

/// The part of a [`Record`] of one shader object.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ObjectRecord<'r> {
    record: &'r Record<'r>,
    /// The index of the object in the layout, or `None` for an object that the
    /// layout of the program does not name, whose required parameters the record
    /// does not hold.
    object: Option<usize>,
    /// The number of the object among those of the record.
    node: usize,
}

impl ObjectRecord<'_> {
    /// Records that a resource is bound at `place`.
    pub(crate) fn set(self, place: &slang_rhi_sys::ShaderOffset) {
        self.set_key(self.record.parameters.storage.key_of(place));
    }

    /// Records that the texture of `access` is bound at `place`, in place of
    /// one that was bound there before.
    pub(crate) fn set_texture(self, place: &slang_rhi_sys::ShaderOffset, access: TextureAccess) {
        self.set(place);
        let mut textures = self.record.textures.borrow_mut();
        textures.set(self.slot(place), access);
    }

    /// Records that a sampler of the kind `kind` is bound at `place`, in place of
    /// one that was bound there before.
    pub(crate) fn set_sampler(self, place: &slang_rhi_sys::ShaderOffset, kind: SamplerKind) {
        self.set(place);
        let mut samplers = self.record.samplers.borrow_mut();
        samplers.set(self.slot(place), kind);
    }

    /// Records that the shaders read handles through the parameter at `place`, in
    /// place of an earlier `reading` there.
    pub(crate) fn set_reading(self, place: Spot<'_>, reading: Reading) {
        let mut readings = self.record.readings.borrow_mut();
        readings.set(self.held(place), reading);
    }

    /// Records that the shaders can write the buffer of `handles` through the
    /// parameter at `place`, in place of an earlier one there.
    pub(crate) fn set_write(self, place: Spot<'_>, handles: &HandleRecord) {
        let path = match place {
            Spot::Binding(_) => WritePath::Binding,
            Spot::Bytes(_) => WritePath::Address,
        };
        let mut writes = self.record.writes.borrow_mut();
        writes.set(self.held(place), (handles.clone(), path));
    }

    fn held(self, place: Spot<'_>) -> Held {
        match place {
            Spot::Binding(place) => Held::Binding(self.slot(place)),
            Spot::Bytes(offset) => Held::Bytes {
                node: self.node,
                offset,
            },
        }
    }

    /// Returns the slot of the binding at `place`.
    ///
    /// The layout of an object gives a binding range and an element one byte
    /// offset, so the slot tells the bindings of every device apart.
    fn slot(self, place: &slang_rhi_sys::ShaderOffset) -> BindingSlot {
        BindingSlot {
            node: self.node,
            range: place.bindingRangeIndex,
            element: place.bindingArrayIndex,
        }
    }

    /// Records that the pointer at the byte offset `offset` holds an address,
    /// which only a device that takes resources as addresses requires.
    pub(crate) fn set_pointer(self, offset: u32) {
        if self.record.parameters.storage == Storage::Addresses {
            self.set_key(u64::from(offset));
        }
    }

    /// Returns the first handle of the object that has a byte of `bytes`, by
    /// its byte offset and its name, when the code of the program reads the heap.
    /// Other code reaches no resource through the bytes of a handle.
    pub(crate) fn handle_in(&self, bytes: &Range<usize>) -> Option<(u64, &str)> {
        let bytes = u64::try_from(bytes.start).ok()?..u64::try_from(bytes.end).unwrap_or(u64::MAX);
        self.handles()
            .filter(|_| self.record.parameters.heap == HeapUse::Reads)
            .filter(|(_, handle)| handle.overlaps(&bytes))
            .map(|(_, handle)| (handle.byte, handle.name.as_str()))
            .min()
    }

    /// Returns the type and the name of the handle at the byte offset `offset`
    /// of the object, which is no element of an array.
    pub(crate) fn handle_at(&self, offset: u32) -> Option<(HandleType, &str)> {
        self.single_handle(offset)
            .map(|(_, handle)| (handle.ty, handle.name.as_str()))
    }

    /// Returns the name and the index of the element of the structured buffer at
    /// `place`, when the code of the program reads the heap and the buffer has
    /// handles in its contents.
    pub(crate) fn buffer_at(&self, place: &slang_rhi_sys::ShaderOffset) -> Option<(&str, usize)> {
        let parameters = self.record.parameters;
        let place = Place {
            object: self.object?,
            key: parameters.storage.key_of(place),
        };
        parameters
            .buffers
            .iter()
            .filter(|_| parameters.heap == HeapUse::Reads)
            .find(|buffer| buffer.place == place)
            .map(|buffer| (buffer.name.as_str(), buffer.element))
    }

    /// Returns the index of the element of the buffer that the handle at the
    /// byte offset `offset` names, when the code of the program reads the heap
    /// and the buffer has handles in its contents.
    pub(crate) fn element_at(&self, offset: u32) -> Option<usize> {
        let (_, handle) = self.single_handle(offset)?;
        handle
            .element
            .filter(|_| self.record.parameters.heap == HeapUse::Reads)
    }

    /// Returns the elements of the structured buffers of the program.
    pub(crate) fn elements(&self) -> Rc<[Element]> {
        Rc::clone(&self.record.parameters.elements)
    }

    /// Records that the handle at the byte offset `offset` is set.
    pub(crate) fn set_handle(self, offset: u32) {
        if let Some((index, _)) = self.single_handle(offset) {
            let mut set_handles = self.record.set_handles.borrow_mut();
            set_handles.insert((self.node, index));
        }
    }

    fn single_handle(&self, offset: u32) -> Option<(usize, &Handle)> {
        self.handles()
            .find(|(_, handle)| handle.byte == u64::from(offset) && handle.arrays.is_empty())
    }

    /// Returns the handles of the object with their positions in the record.
    fn handles(&self) -> impl Iterator<Item = (usize, &Handle)> {
        self.record
            .parameters
            .handles
            .iter()
            .enumerate()
            .filter(|(_, handle)| self.object == Some(handle.object))
    }

    fn set_key(self, key: u64) {
        let Some(object) = self.object else {
            return;
        };
        let place = Place { object, key };
        let required = &self.record.parameters.required;
        let start = required.partition_point(|parameter| parameter.place < place);
        let mut set = self.record.set.borrow_mut();
        for (parameter, set) in required.iter().zip(set.iter_mut()).skip(start) {
            if parameter.place != place {
                break;
            }
            *set = true;
        }
    }

    /// Returns the part of the entry point at `index`.
    pub(crate) fn entry_point(self, index: usize) -> Self {
        let object = (self.object == Some(ROOT) && index < self.record.parameters.entry_points)
            .then_some(ROOT + 1 + index);
        Self {
            object,
            node: self.record.node(self.node, Step::EntryPoint(index)),
            ..self
        }
    }

    /// Returns the part of the object of the constant buffer or the parameter
    /// block at `place`.
    pub(crate) fn object(self, place: &slang_rhi_sys::ShaderOffset) -> Self {
        let parameters = self.record.parameters;
        let object = self.object.and_then(|object| {
            let key = parameters.storage.key_of(place);
            let place = Place { object, key };
            let found = parameters
                .objects
                .binary_search_by_key(&place, |block| block.place)
                .ok()?;
            parameters.objects.get(found).map(|block| block.object)
        });
        let step = Step::Element {
            range: place.bindingRangeIndex,
            element: place.bindingArrayIndex,
        };
        Self {
            object,
            node: self.record.node(self.node, step),
            ..self
        }
    }
}

#[cfg(test)]
impl Parameters {
    /// Returns the parameters of a program with one entry point, whose root
    /// object holds at `block` an object, and of which each of `required` is
    /// the index of an object, a key, and a name. The object at `block` has
    /// the index 2.
    pub(crate) fn fake(addresses: bool, required: &[(usize, u64, &str)], block: u64) -> Self {
        let mut required: Vec<_> = required
            .iter()
            .map(|&(object, key, name)| Parameter {
                place: Place { object, key },
                name: name.to_owned(),
                location: None,
            })
            .collect();
        required.sort_by_key(|parameter| parameter.place);
        Self {
            storage: if addresses {
                Storage::Addresses
            } else {
                Storage::Descriptors
            },
            required,
            objects: vec![Block {
                place: Place {
                    object: ROOT,
                    key: block,
                },
                object: 2,
                name: "`block`".to_owned(),
                count: Some(1),
            }],
            entry_points: 1,
            ..Self::default()
        }
    }

    /// Returns the parameters with the structured buffer `name` at the key
    /// `key` of the root object, whose element is the first of `elements`.
    pub(crate) fn with_buffer(self, key: u64, name: &str, elements: Vec<Element>) -> Self {
        let place = Place { object: ROOT, key };
        Self {
            buffers: vec![HandleBuffer {
                place,
                name: name.to_owned(),
                element: 0,
                count: Some(1),
            }],
            elements: elements.into(),
            ..self
        }
    }

    /// Returns the parameters with code that reads the bindless heap and with
    /// `handles`, of which each is the index of an object, a byte offset, a
    /// type, and a name.
    pub(crate) fn with_heap(self, handles: &[(usize, u64, HandleType, &str)]) -> Self {
        Self {
            handles: handles
                .iter()
                .map(|&(object, byte, ty, name)| Handle {
                    object,
                    byte,
                    arrays: Vec::new(),
                    ty,
                    element: None,
                    name: name.to_owned(),
                })
                .collect(),
            heap: HeapUse::Reads,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use super::{
        Doubt, Elements, Handle, Node, Parameters, Record, Unchecked, heap_use,
        reads_stored_handles,
    };
    use crate::ErrorKind;
    use crate::buffer_handles::Element;
    use crate::error::Operation;
    use crate::resource_table::{DescriptorHandleKind, HandleType, HeapUse};
    use crate::sampler::SamplerKind;
    use crate::texture_access::{Subresources, TextureAccess};

    /// The native offset at `byte` in the uniform data, of the binding
    /// `element` of the binding range `range`.
    fn place(byte: u32, range: u32, element: u32) -> slang_rhi_sys::ShaderOffset {
        slang_rhi_sys::ShaderOffset {
            uniformOffset: byte,
            bindingRangeIndex: range,
            bindingArrayIndex: element,
        }
    }

    /// The name of the first parameter that the record misses, if any.
    fn missing(record: &Record<'_>) -> Option<String> {
        let error = record.check(Operation::BindComputePipeline).err()?;
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::BindComputePipeline);
        Some(error.to_string())
    }

    fn assert_missing(record: &Record<'_>, name: &str) {
        let text = missing(record).expect("a parameter is missing");
        assert!(
            text.ends_with(&format!(": the parameter {name} is not set")),
            "{text}"
        );
    }

    #[test]
    fn a_program_without_required_parameters_misses_none() {
        assert_eq!(missing(&Record::new(&Parameters::default())), None);
    }

    #[test]
    fn with_addresses_every_element_and_every_pointer_is_a_parameter_of_its_own() {
        let parameters = Parameters::fake(
            true,
            &[
                (0, 0, "values[0]"),
                (0, 16, "values[1]"),
                (0, 32, "pointer"),
            ],
            64,
        );
        let record = Record::new(&parameters);
        assert_missing(&record, "values[0]");
        record.root().set(&place(0, 0, 0));
        assert_missing(&record, "values[1]");
        record.root().set(&place(16, 0, 1));
        assert_missing(&record, "pointer");
        record.root().set_pointer(32);
        assert_eq!(missing(&record), None);
        assert_missing(&Record::new(&parameters), "values[0]");
    }

    #[test]
    fn with_descriptors_one_element_sets_an_array_and_a_pointer_sets_nothing() {
        let parameters = Parameters::fake(false, &[(0, 0, "values"), (0, 1, "colours")], 2);
        let record = Record::new(&parameters);
        record.root().set_pointer(1);
        record.root().set(&place(0, 0, 3));
        assert_missing(&record, "colours");
        record.root().set(&place(0, 1, 0));
        assert_eq!(missing(&record), None);
    }

    #[test]
    fn each_object_records_its_own_parameters() {
        let parameters = Parameters::fake(
            true,
            &[(0, 0, "root"), (1, 0, "entry"), (2, 0, "block.field")],
            64,
        );
        let record = Record::new(&parameters);
        record.root().set(&place(0, 0, 0));
        assert_missing(&record, "entry");
        record.root().entry_point(0).set(&place(0, 0, 0));
        assert_missing(&record, "block.field");
        record.root().object(&place(64, 1, 0)).set(&place(0, 0, 0));
        assert_eq!(missing(&record), None);
    }

    #[test]
    fn a_place_or_an_object_that_the_program_does_not_have_sets_nothing() {
        let parameters = Parameters::fake(true, &[(0, 0, "root"), (2, 0, "block.field")], 64);
        let record = Record::new(&parameters);
        record.root().set(&place(8, 0, 0));
        record.root().entry_point(1).set(&place(0, 0, 0));
        record
            .root()
            .entry_point(0)
            .entry_point(0)
            .set(&place(0, 0, 0));
        record.root().object(&place(72, 1, 0)).set(&place(0, 0, 0));
        assert_missing(&record, "root");
        record.root().set(&place(0, 0, 0));
        assert_missing(&record, "block.field");
    }

    const SAMPLER: HandleType = HandleType::Resource {
        kind: DescriptorHandleKind::Sampler,
        texture: None,
    };

    #[test]
    fn code_without_a_report_of_the_heap_reads_it_when_the_program_declares_a_handle() {
        for (uses, declares, expected) in [
            (vec![], true, HeapUse::None),
            (vec![Some(false), Some(true)], false, HeapUse::Reads),
            (vec![Some(false)], true, HeapUse::None),
            (vec![Some(false), None], true, HeapUse::Reads),
            (vec![None], false, HeapUse::None),
        ] {
            assert_eq!(heap_use(uses.clone(), declares), expected, "{uses:?}");
        }
    }

    #[test]
    fn a_handle_is_required_only_in_code_that_reads_the_heap() {
        let declared = Parameters::fake(false, &[(0, 0, "`values`")], 64).with_heap(&[
            (0, 8, SAMPLER, "`sampler`"),
            (2, 0, SAMPLER, "`block.sampler`"),
        ]);
        let unused = Parameters {
            heap: HeapUse::None,
            ..declared.clone()
        };
        for (parameters, expected) in [(unused, None), (declared, Some("`sampler`"))] {
            let record = Record::new(&parameters);
            assert_missing(&record, "`values`");
            record.root().set(&place(0, 0, 0));
            if let Some(name) = expected {
                assert_missing(&record, name);
                record.root().set_handle(0);
                assert_missing(&record, name);
                record.root().set_handle(8);
                assert_missing(&record, "`block.sampler`");
                record.root().object(&place(0, 64, 0)).set_handle(0);
            }
            assert_eq!(missing(&record), None);
        }
    }

    #[test]
    fn handles_in_unchecked_memory_are_refused_only_in_code_that_reads_the_heap() {
        let parameters = Parameters {
            unchecked: Some(Unchecked {
                name: "`materials`".to_owned(),
                reason: "it is behind a pointer".to_owned(),
            }),
            ..Parameters::default()
        };
        assert_eq!(missing(&Record::new(&parameters)), None);
        let parameters = parameters.with_heap(&[]);
        let text = missing(&Record::new(&parameters)).expect("the bind is refused");
        assert!(
            text.contains(
                "the parameter `materials` that the crate does not check, because it is behind a pointer"
            ),
            "{text}"
        );
    }

    #[test]
    fn a_buffer_with_handles_is_found_only_in_code_that_reads_the_heap() {
        let parameters = Parameters::default().with_buffer(3, "`materials`", Vec::new());
        assert_eq!(
            Record::new(&parameters).root().buffer_at(&place(0, 3, 0)),
            None
        );
        let parameters = parameters.with_heap(&[]);
        let record = Record::new(&parameters);
        assert_eq!(
            record.root().buffer_at(&place(0, 3, 0)),
            Some(("`materials`", 0))
        );
        assert_eq!(record.root().buffer_at(&place(0, 2, 0)), None);
        assert_eq!(
            record.root().entry_point(0).buffer_at(&place(0, 3, 0)),
            None
        );
    }

    #[test]
    fn an_array_that_can_hold_handles_without_a_length_is_refused_as_one() {
        let element = Element {
            stride: 8,
            slots: Vec::new(),
        };
        let mut buffers = Parameters::fake(false, &[(0, 3, "`materials`")], 7)
            .with_buffer(3, "`materials`", vec![element])
            .with_heap(&[]);
        let mut blocks = Parameters::fake(false, &[], 7).with_heap(&[(
            2,
            0,
            HandleType::Other,
            "`block.handle`",
        )]);
        for buffer in &mut buffers.buffers {
            buffer.count = None;
        }
        for block in &mut blocks.objects {
            block.count = None;
        }
        for (parameters, name) in [(buffers, "`materials`"), (blocks, "`block`")] {
            let text = Record::new(&parameters)
                .missing_handle()
                .expect("the bind is refused");
            assert!(
                text.contains(&format!(
                    "the parameter {name} is an array that can hold handles and whose length Slang does not give"
                )),
                "{text}"
            );
        }
    }

    /// Returns whether the type 0 of `types` leads to a stored handle, where
    /// each type names its parts by their indexes.
    fn stored(types: &[Node<usize>]) -> bool {
        reads_stored_handles((0, false), &|ty| ty, &|ty: usize| {
            Ok(types.get(ty).cloned().unwrap_or(Node::Parts(Vec::new())))
        })
        .expect("no type fails")
        .is_some()
    }

    #[test]
    fn the_walk_finds_a_handle_only_in_the_contents_of_a_buffer() {
        use Node::{Buffer, Handle, Parts, Unknown};
        for (types, expected) in [
            (vec![Parts(vec![])], false),
            (vec![Parts(vec![1]), Unknown(Doubt::Hidden)], true),
            (vec![Handle(None)], false),
            (vec![Parts(vec![1, 2]), Handle(None)], false),
            (vec![Buffer(Some(1)), Handle(None)], true),
            (vec![Buffer(None)], true),
            (
                vec![
                    Buffer(Some(1)),
                    Parts(vec![2, 3]),
                    Parts(vec![]),
                    Handle(None),
                ],
                true,
            ),
            (vec![Handle(Some(1)), Buffer(Some(2)), Parts(vec![])], false),
            (vec![Handle(Some(1)), Buffer(Some(2)), Handle(None)], true),
            (vec![Buffer(Some(1)), Buffer(Some(2)), Handle(None)], true),
        ] {
            assert_eq!(stored(&types), expected, "{types:?}");
        }
    }

    #[test]
    fn the_walk_ends_at_a_cycle_and_reads_a_type_without_end_as_one_with_a_handle() {
        use Node::{Buffer, Handle, Parts};
        assert!(!stored(&[Buffer(Some(1)), Parts(vec![0, 1, 2])]));
        assert!(stored(&[
            Parts(vec![1, 0]),
            Buffer(Some(2)),
            Parts(vec![1, 2, 3]),
            Handle(None)
        ]));
        assert!(stored(&[Parts(vec![1, 2]), Handle(None), Buffer(Some(1))]));
        let endless =
            reads_stored_handles((0_usize, false), &|ty| ty, &|ty| Ok(Parts(vec![ty + 1])));
        assert_eq!(endless.expect("no type fails"), Some(Doubt::Deep));
    }

    #[test]
    fn bytes_overlap_a_handle_in_any_element_of_the_arrays_around_it() {
        let handle = |byte, arrays: &[(Option<u64>, u64)]| Handle {
            object: 0,
            byte,
            arrays: arrays
                .iter()
                .map(|&(count, stride)| Elements { count, stride })
                .collect(),
            ty: HandleType::Other,
            element: None,
            name: String::new(),
        };
        let single = handle(8, &[]);
        let array = handle(4, &[(Some(3), 16)]);
        let nested = handle(4, &[(Some(2), 64), (Some(2), 16)]);
        let unsized_array = handle(0, &[(None, 8)]);
        let empty_stride = handle(8, &[(None, 0)]);
        for (handle, bytes, expected) in [
            (&single, 0..8, false),
            (&single, 7..9, true),
            (&single, 15..16, true),
            (&single, 16..20, false),
            (&single, 12..12, false),
            (&array, 0..4, false),
            (&array, 12..20, false),
            (&array, 28..36, false),
            (&array, 36..37, true),
            (&array, 44..1000, false),
            (&nested, 28..68, false),
            (&nested, 84..85, true),
            (&nested, 92..200, false),
            (&unsized_array, 8_000..8_001, true),
            (&empty_stride, 0..8, false),
            (&empty_stride, 0..9, true),
        ] {
            assert_eq!(handle.overlaps(&bytes), expected, "{handle:?} {bytes:?}");
        }
    }

    #[test]
    fn a_texture_that_another_one_replaces_takes_part_in_no_conflict() {
        let access = |mip, writes| TextureAccess {
            texture: NonNull::new(std::ptr::without_provenance_mut(64)).expect("non-zero"),
            range: Subresources {
                mip,
                mip_count: 1,
                layer: 0,
                layer_count: 1,
            },
            writes,
            filterable: false,
            depth: false,
        };
        let parameters = Parameters::fake(false, &[], 1);
        let record = Record::new(&parameters);
        let conflicts = || {
            let error = record.check(Operation::BindComputePipeline).err();
            error.map(|error| assert_eq!(error.kind(), ErrorKind::InvalidArgument))
        };
        record.root().set_texture(&place(0, 0, 0), access(0, false));
        record.root().set_texture(&place(0, 1, 0), access(1, true));
        assert_eq!(conflicts(), None);
        record.root().set_texture(&place(0, 1, 1), access(0, true));
        assert_eq!(conflicts(), Some(()));
        record.root().set_texture(&place(0, 1, 1), access(1, true));
        assert_eq!(conflicts(), None);
        let entry = record.root().entry_point(0);
        entry.set_texture(&place(0, 0, 0), access(1, false));
        assert_eq!(conflicts(), Some(()));
        entry.set_texture(&place(0, 0, 0), access(0, false));
        assert_eq!(conflicts(), None);
        let unnamed = record.root().entry_point(1);
        unnamed.set_texture(&place(0, 0, 0), access(1, false));
        assert_eq!(conflicts(), Some(()));
        unnamed.set_texture(&place(0, 0, 0), access(0, false));
        assert_eq!(conflicts(), None);
    }

    #[test]
    fn each_element_of_an_array_of_blocks_keeps_its_own_textures() {
        let access = |address, writes| TextureAccess {
            texture: NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero"),
            range: Subresources {
                mip: 0,
                mip_count: 1,
                layer: 0,
                layer_count: 1,
            },
            writes,
            filterable: false,
            depth: false,
        };
        for addresses in [false, true] {
            let parameters = Parameters::fake(addresses, &[], 1);
            let record = Record::new(&parameters);
            let bound = || record.check(Operation::BindComputePipeline);
            let block = |element| record.root().object(&place(1, 1, element));
            block(0).set_texture(&place(0, 0, 0), access(64, false));
            block(1).set_texture(&place(0, 0, 0), access(128, false));
            assert_eq!(
                bound().expect("two textures"),
                [access(64, false), access(128, false)]
            );
            block(1).set_texture(&place(0, 0, 0), access(64, true));
            let error = bound().expect_err("one element reads and one writes");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            block(0).set_texture(&place(0, 0, 0), access(256, false));
            assert_eq!(
                bound().expect("the first element has another texture"),
                [access(256, false), access(64, true)]
            );
            let inner = |outer, element| block(outer).object(&place(3, 3, element));
            for (index, address) in [(0, 512), (1, 1024), (2, 2048), (3, 4096)] {
                inner(index / 2, index % 2).set_texture(&place(0, 0, 0), access(address, false));
            }
            inner(1, 0).set_texture(&place(0, 0, 0), access(8192, false));
            assert_eq!(
                bound().expect("the textures differ"),
                [
                    access(256, false),
                    access(64, true),
                    access(512, false),
                    access(1024, false),
                    access(8192, false),
                    access(4096, false),
                ]
            );
        }
    }

    #[test]
    fn each_element_of_an_array_of_blocks_keeps_its_own_samplers() {
        let texture = TextureAccess {
            texture: NonNull::new(std::ptr::without_provenance_mut(64)).expect("non-zero"),
            range: Subresources {
                mip: 0,
                mip_count: 1,
                layer: 0,
                layer_count: 1,
            },
            writes: false,
            filterable: false,
            depth: false,
        };
        let sampler = |linear| SamplerKind {
            linear,
            compares: false,
        };
        let parameters = Parameters::fake(false, &[], 1);
        let record = Record::new(&parameters);
        let refused = || record.check(Operation::BindComputePipeline).is_err();
        let block = |element| record.root().object(&place(0, 1, element));
        record.root().set_texture(&place(0, 0, 0), texture);
        block(0).set_sampler(&place(0, 1, 0), sampler(true));
        block(1).set_sampler(&place(0, 1, 0), sampler(false));
        assert!(refused());
        block(0).set_sampler(&place(0, 1, 0), sampler(false));
        assert!(!refused());
        let unnamed = record.root().entry_point(1);
        unnamed.set_sampler(&place(0, 1, 0), sampler(true));
        assert!(refused());
        unnamed.set_sampler(&place(0, 1, 0), sampler(false));
        assert!(!refused());
    }

    #[test]
    fn a_sampler_that_another_one_replaces_asks_nothing_of_the_textures() {
        let texture = TextureAccess {
            texture: NonNull::new(std::ptr::without_provenance_mut(64)).expect("non-zero"),
            range: Subresources {
                mip: 0,
                mip_count: 1,
                layer: 0,
                layer_count: 1,
            },
            writes: false,
            filterable: false,
            depth: false,
        };
        let sampler = |linear| SamplerKind {
            linear,
            compares: false,
        };
        let parameters = Parameters::fake(false, &[], 1);
        let record = Record::new(&parameters);
        let refused = || record.check(Operation::BindComputePipeline).is_err();
        record.root().set_sampler(&place(0, 1, 0), sampler(true));
        assert!(!refused());
        record.root().set_texture(&place(0, 0, 0), texture);
        assert!(refused());
        let through_handles = parameters.clone().with_heap(&[]);
        let unchecked = Record::new(&through_handles);
        unchecked.root().set_sampler(&place(0, 1, 0), sampler(true));
        unchecked.root().set_texture(&place(0, 0, 0), texture);
        unchecked
            .check(Operation::BindComputePipeline)
            .expect("a handle can name the texture of the sampler");
        record.root().set_sampler(&place(0, 1, 0), sampler(false));
        assert!(!refused());
        record.root().set_sampler(&place(0, 1, 1), sampler(true));
        assert!(refused());
        record.root().set_texture(
            &place(0, 0, 1),
            TextureAccess {
                filterable: true,
                ..texture
            },
        );
        assert!(!refused());
    }

    mod ffi {
        use std::rc::Rc;

        use slang_compiler::{
            CompileTarget, Component, GlobalSession, LinkedProgram, MatrixLayoutMode, Session,
            SpecializationArg, Target,
        };
        use slang_compiler_sys::SlangImageFormat;

        use super::place;
        use crate::ErrorKind;
        use crate::buffer_handles::{Element, HandleRecord, Reading, Slot};
        use crate::device::DeviceType;
        use crate::error::Operation;
        use crate::format::TexelKind;
        use crate::parameters::{
            NO_COLUMNS, NO_GAPS, NO_INNER, NO_NESTED_OPTIONAL, NO_PLACE, NO_SMALL_FLOATS,
            NO_STAND_IN_POINTER, NO_STORED_ARRAY, NO_STORED_INTERFACE, NO_STORED_PAIR,
            NO_STORED_POINTER_PAIR, NO_STORED_RESOURCE, NO_STORED_UNDESCRIBED, NO_STORED_VECTOR,
            NO_TUPLE, NO_WRAPPED_HANDLE, Parameters, Record, Spot, TOO_DEEP,
        };
        use crate::resource_table::{Attachments, DescriptorHandleKind, HandleType, HeapUse};
        use crate::shader_object::TextureType;
        use crate::texture::TextureDimension;

        /// A kernel that uses its parameters `used`, `block.used`,
        /// `block.inner.used`, `second.used`, and `table`, and none of the
        /// others.
        const KERNEL: &str = r#"
struct Inner { float gain; StructuredBuffer<float> idle; StructuredBuffer<float> used; };
struct Outer
{
    float gain;
    Texture2D<float4> idle;
    StructuredBuffer<float> used;
    ParameterBlock<Inner> inner;
};
StructuredBuffer<float> idle;
SamplerState sleepy;
ParameterBlock<Outer> block;
StructuredBuffer<float> table[3];
RWStructuredBuffer<float> used;
ParameterBlock<Inner> second;
uniform float factor;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID, uniform StructuredBuffer<float> argument)
{
    used[0] = factor * block.used[0] * block.inner.gain + block.inner.used[0]
        + second.used[0] + table[thread.x + 1][0];
}
"#;

        /// A kernel whose arrays have the length `N`, which another module
        /// defines.
        const LINK_TIME: &str = r#"
extern static const int N;
struct Item { float gain; StructuredBuffer<float> input; };
uniform float numbers[N];
uniform float3 vectors[N];
uniform Item items[N];
StructuredBuffer<float> table[N];
RWStructuredBuffer<float> used;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain()
{
    used[0] = numbers[N - 1] + vectors[N - 1].z + items[N - 1].input[0] + table[N - 1][0];
}
"#;

        const UNSIZED: &str = r#"
StructuredBuffer<float> table[];
uniform float numbers[];
RWStructuredBuffer<float> used;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain() { used[0] = table[1][0] + numbers[1]; }
"#;

        fn link(target: Target) -> LinkedProgram {
            link_with(target, KERNEL, "")
        }

        /// Links the entry point of `kernel` with a module of the source
        /// `constants`.
        fn link_with(target: Target, kernel: &str, constants: &str) -> LinkedProgram {
            link_in(MatrixLayoutMode::RowMajor, target, kernel, constants)
        }

        /// Links as [`link_with`] does, in a session with the layout `mode` for each
        /// matrix that declares none.
        fn link_in(
            mode: MatrixLayoutMode,
            target: Target,
            kernel: &str,
            constants: &str,
        ) -> LinkedProgram {
            let global = GlobalSession::new().expect("Slang creates a global session");
            let session = Session::builder(&global)
                .target(target)
                .matrix_layout_mode(mode)
                .build()
                .expect("Slang creates a session");
            let module = session
                .load_module_from_source("kernel", "kernel.slang", kernel)
                .expect("the source compiles")
                .into_value();
            let constants = session
                .load_module_from_source("constants", "constants.slang", constants)
                .expect("the constants compile")
                .into_value();
            let entry_point = module.entry_point("computeMain").expect("it exists");
            session
                .compose(&[
                    Component::Module(&module),
                    Component::Module(&constants),
                    Component::EntryPoint(&entry_point),
                ])
                .and_then(|program| program.into_value().link())
                .expect("the program links")
                .into_value()
        }

        fn parameters(program: &LinkedProgram, device_type: DeviceType) -> Parameters {
            let target = program.session().target_index(0).expect("one target");
            let layout = program.layout(target).expect("a layout").into_value();
            Parameters::of(layout, device_type).expect("the walk")
        }

        /// Returns the parameters as code that reads the heap needs them.
        fn contents(program: &LinkedProgram) -> Parameters {
            parameters(program, DeviceType::Vulkan)
                .with_contents(program)
                .expect("the walk")
        }

        fn names(parameters: &Parameters) -> Vec<&str> {
            let mut names: Vec<&str> = parameters
                .required
                .iter()
                .map(|parameter| parameter.name.as_str())
                .collect();
            names.sort_unstable();
            names
        }

        const USED: [&str; 5] = [
            "`block.inner.used`",
            "`block.used`",
            "`second.used`",
            "`table`",
            "`used`",
        ];

        /// A kernel that declares handles in every place that a parameter can
        /// have. `READ` says whether its code reads through one.
        const HANDLES: &str = r#"
typealias Alias = DescriptorHandle<Texture2D<uint4>>;
struct Inner { float gain; RWStructuredBuffer<float>.Handle written; };
struct Outer { uint2 plain; Inner items[2]; Inner inner; };
struct Generic<T : IOpaqueDescriptor> { float gain; DescriptorHandle<T> handle; };

uniform DescriptorHandle<Texture2D<float4>> colour;
uniform Alias numbers;
uniform DescriptorHandle<Texture2DArray<float4>> layers;
uniform DescriptorHandle<RWTexture2D<float4>> written;
uniform DescriptorHandle<RWTexture3D<uint>> counts;
uniform DescriptorHandle<RWTexture2D<unorm float4>> normalized;
uniform DescriptorHandle<Texture2D<snorm float2>> signed;
uniform DescriptorHandle<ByteAddressBuffer> bytes;
uniform DescriptorHandle<SamplerState> sampler;
uniform DescriptorHandle<SamplerComparisonState> comparison;
uniform DescriptorHandle<RaytracingAccelerationStructure> scene;
uniform DescriptorHandle<Texture2D<uint4, 0, 33>> tagged;
uniform DescriptorHandle<StructuredBuffer<float>> several[3];
ConstantBuffer<Outer> block;
uniform Generic<SamplerState> generic;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uniform DescriptorHandle<StructuredBuffer<float>> argument)
{
#if READ
    results[0] = argument[0];
#else
    results[0] = 1.0;
#endif
}
"#;

        fn read_handles(target: Target, read: bool) -> LinkedProgram {
            let define = format!("#define READ {}\n", u8::from(read));
            link_with(target, &(define + HANDLES), "")
        }

        #[test]
        fn the_walk_finds_the_type_of_each_declared_handle() {
            let program = read_handles(Target::new(CompileTarget::Spirv), true);
            let declared = parameters(&program, DeviceType::Vulkan);
            let of = |kind| HandleType::Resource {
                kind,
                texture: None,
            };
            let image = |kind, dimension, texels| HandleType::Resource {
                kind,
                texture: Some(TextureType {
                    dimension: Some(dimension),
                    kind: Some(texels),
                    ..TextureType::UNKNOWN
                }),
            };
            let types: Vec<_> = declared
                .handles
                .iter()
                .map(|handle| (handle.name.as_str(), handle.ty))
                .collect();
            let texture = DescriptorHandleKind::Texture;
            let written = of(DescriptorHandleKind::ReadWriteBuffer);
            assert_eq!(
                types,
                [
                    (
                        "`colour`",
                        image(texture, TextureDimension::D2, TexelKind::Float)
                    ),
                    (
                        "`numbers`",
                        image(texture, TextureDimension::D2, TexelKind::Uint)
                    ),
                    (
                        "`layers`",
                        image(texture, TextureDimension::D2Array, TexelKind::Float)
                    ),
                    (
                        "`written`",
                        image(
                            DescriptorHandleKind::ReadWriteTexture,
                            TextureDimension::D2,
                            TexelKind::Float
                        )
                    ),
                    (
                        "`counts`",
                        image(
                            DescriptorHandleKind::ReadWriteTexture,
                            TextureDimension::D3,
                            TexelKind::Uint
                        )
                    ),
                    (
                        "`normalized`",
                        HandleType::Resource {
                            kind: DescriptorHandleKind::ReadWriteTexture,
                            texture: Some(TextureType {
                                dimension: Some(TextureDimension::D2),
                                kind: Some(TexelKind::Float),
                                declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8),
                            }),
                        }
                    ),
                    (
                        "`signed`",
                        image(texture, TextureDimension::D2, TexelKind::Float)
                    ),
                    ("`bytes`", of(DescriptorHandleKind::Buffer)),
                    ("`sampler`", of(DescriptorHandleKind::Sampler)),
                    ("`comparison`", HandleType::Other),
                    ("`scene`", of(DescriptorHandleKind::AccelerationStructure)),
                    (
                        "`tagged`",
                        HandleType::Resource {
                            kind: texture,
                            texture: Some(TextureType {
                                dimension: Some(TextureDimension::D2),
                                kind: Some(TexelKind::Uint),
                                declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8ui),
                            }),
                        }
                    ),
                    ("`several`", of(DescriptorHandleKind::Buffer)),
                    ("`block.items.written`", written),
                    ("`block.inner.written`", written),
                    ("`generic.handle`", of(DescriptorHandleKind::Sampler)),
                    (
                        "`argument` of the entry point `computeMain`",
                        of(DescriptorHandleKind::Buffer)
                    ),
                ]
            );
        }

        #[test]
        fn the_walk_finds_the_place_of_each_declared_handle() {
            let program = read_handles(Target::new(CompileTarget::Spirv), true);
            let declared = parameters(&program, DeviceType::Vulkan);
            let places: Vec<_> = declared
                .handles
                .iter()
                .map(|handle| {
                    let arrays: Vec<_> = handle
                        .arrays
                        .iter()
                        .map(|elements| (elements.count, elements.stride))
                        .collect();
                    (handle.name.as_str(), handle.object, handle.byte, arrays)
                })
                .collect();
            assert_eq!(
                places,
                [
                    ("`colour`", 0, 0, vec![]),
                    ("`numbers`", 0, 8, vec![]),
                    ("`layers`", 0, 16, vec![]),
                    ("`written`", 0, 24, vec![]),
                    ("`counts`", 0, 32, vec![]),
                    ("`normalized`", 0, 40, vec![]),
                    ("`signed`", 0, 48, vec![]),
                    ("`bytes`", 0, 56, vec![]),
                    ("`sampler`", 0, 64, vec![]),
                    ("`comparison`", 0, 72, vec![]),
                    ("`scene`", 0, 80, vec![]),
                    ("`tagged`", 0, 88, vec![]),
                    ("`several`", 0, 96, vec![(Some(3), 16)]),
                    ("`block.items.written`", 2, 24, vec![(Some(2), 16)]),
                    ("`block.inner.written`", 2, 56, vec![]),
                    ("`generic.handle`", 0, 152, vec![]),
                    ("`argument` of the entry point `computeMain`", 1, 0, vec![]),
                ]
            );
        }

        const STORED: &str = r#"
struct Leaf { DescriptorHandle<Texture2D<float4>> image; };
struct Node { float value; Node* next; };
struct Plain { float value; uint2 numbers; };
struct Pointed { Leaf* leaf; };
struct Outer { float gain; Leaf leaves[2]; float3 colour; DescriptorHandle<StructuredBuffer<Leaf>> more; };
struct Cycle { DescriptorHandle<StructuredBuffer<Cycle>> next; float value; };
RWStructuredBuffer<float> results;
#if CASE == 0
StructuredBuffer<Plain> subject;
uniform DescriptorHandle<StructuredBuffer<Plain>> direct;
uniform DescriptorHandle<Texture2D<float4>> image;
uniform Node* list;
StructuredBuffer<Node> nodes;
#elif CASE == 1
StructuredBuffer<DescriptorHandle<Texture2D<float4>>> subject;
#elif CASE == 2
StructuredBuffer<Outer> subject;
#elif CASE == 3
uniform DescriptorHandle<StructuredBuffer<Leaf>> subject;
#elif CASE == 4
struct Block { float gain; StructuredBuffer<Leaf> table[2]; };
ParameterBlock<Block> subject;
#elif CASE == 5
StructuredBuffer<Cycle> subject;
#elif CASE == 6
uniform Pointed subject;
#else
StructuredBuffer<Pointed> subject;
#endif

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain() { results[0] = 1.0; }
"#;

        fn stored(case: u32) -> Parameters {
            let source = format!("#define CASE {case}\n{STORED}");
            contents(&link_with(Target::new(CompileTarget::Spirv), &source, ""))
        }

        #[test]
        fn the_walk_finds_the_elements_with_handles_of_each_structured_buffer() {
            let texture = |offset| Slot {
                offset,
                ty: HandleType::Resource {
                    kind: DescriptorHandleKind::Texture,
                    texture: Some(TextureType {
                        dimension: Some(TextureDimension::D2),
                        kind: Some(TexelKind::Float),
                        ..TextureType::UNKNOWN
                    }),
                },
                element: None,
            };
            let buffer = |offset, element| Slot {
                offset,
                ty: HandleType::Resource {
                    kind: DescriptorHandleKind::Buffer,
                    texture: None,
                },
                element: Some(element),
            };
            let element = |stride, slots| Element { stride, slots };
            let leaf = element(8, vec![texture(0)]);
            for (case, expected, name) in [
                (0, vec![], None),
                (1, vec![leaf.clone()], Some("`subject`")),
                (
                    2,
                    vec![
                        element(64, vec![texture(8), texture(16), buffer(48, 1)]),
                        leaf.clone(),
                    ],
                    Some("`subject`"),
                ),
                (3, vec![leaf.clone()], None),
                (4, vec![leaf], Some("`subject.table`")),
                (5, vec![element(16, vec![buffer(0, 0)])], Some("`subject`")),
            ] {
                let declared = stored(case);
                assert_eq!(declared.elements.to_vec(), expected, "case {case}");
                assert_eq!(declared.unchecked, None, "case {case}");
                let buffers: Vec<_> = declared
                    .buffers
                    .iter()
                    .map(|buffer| (buffer.name.as_str(), buffer.element))
                    .collect();
                let expected: Vec<_> = name.map(|name| (name, 0)).into_iter().collect();
                assert_eq!(buffers, expected, "case {case}");
            }
            assert_eq!(stored(3).handles[0].element, Some(0));
        }

        #[test]
        fn the_handles_in_each_element_of_an_array_of_blocks_are_required() {
            for (field, value) in [
                ("H field;", "subject[1].field[0]"),
                ("StructuredBuffer<H> field;", "subject[1].field[1][0]"),
            ] {
                let source = format!(
                    "typealias H = DescriptorHandle<StructuredBuffer<float>>;\n\
                     struct S {{ float a; {field} }};\n\
                     ConstantBuffer<S> subject[2];\n\
                     RWStructuredBuffer<float> results;\n\
                     [shader(\"compute\")]\n[numthreads(1, 1, 1)]\n\
                     void computeMain() {{ results[0] = {value}; }}\n"
                );
                let program = link_with(Target::new(CompileTarget::Spirv), &source, "");
                let used = parameters(&program, DeviceType::Vulkan)
                    .used_by(&program)
                    .expect("the code generates");
                let [block] = used.objects.as_slice() else {
                    panic!("the program has one array of blocks");
                };
                let range = u32::try_from(block.place.key).expect("a binding range");
                let missing_after = |elements: &[u32]| {
                    let record = Record::new(&used);
                    for &element in elements {
                        let object = record.root().object(&place(0, range, element));
                        for handle in &used.handles {
                            object.set_handle(u32::try_from(handle.byte).expect("a small offset"));
                        }
                        for buffer in &used.buffers {
                            let range = u32::try_from(buffer.place.key).expect("a binding range");
                            object.set_reading(
                                Spot::Binding(&place(0, range, 0)),
                                Reading {
                                    name: buffer.name.as_str().into(),
                                    buffer: HandleRecord::default(),
                                    elements: Rc::clone(&used.elements),
                                    element: buffer.element,
                                    attachments: Attachments::default(),
                                },
                            );
                        }
                    }
                    record.missing_handle()
                };
                for (set, unset) in [(&[][..], 0), (&[0, 0], 1), (&[1, 1], 0)] {
                    let text = missing_after(set).expect("an element is not set");
                    assert!(
                        text.starts_with(&format!(
                            "the parameter `subject.field` is not set in the element {unset} of the array `subject`,"
                        )),
                        "{text}"
                    );
                }
                assert_eq!(missing_after(&[1, 0]), None, "{field}");
            }
        }

        #[test]
        fn the_walk_names_a_parameter_that_leads_to_handles_behind_a_pointer() {
            for (case, expected) in [(6, "`subject.leaf`"), (7, "`subject`")] {
                let unchecked = stored(case).unchecked.expect("a pointer leads to one");
                assert_eq!(unchecked.name, expected);
            }
        }

        /// Returns why the crate refuses code that uses the heap in a program with
        /// the parameter that `declaration` declares, or `None` when it checks
        /// every handle.
        fn refusal(declaration: &str) -> Option<String> {
            const START: &str = r"
typealias H = DescriptorHandle<StructuredBuffer<float>>;
RWStructuredBuffer<float> results;
interface I { float get(); };
struct A : I { H h; float get() { return h[0]; } };
struct S { float a; H h; float b; };
struct F { Optional<H> h; float b; };
struct Base { H h; };
struct Derived : Base { float b; };
struct Plain { float a; uint2 b; };
struct Bools { bool a; bool b; H t; };
";
            const END: &str = r#"
[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain() { results[0] = 1.0; }
"#;
            let source = format!("{START}{declaration}{END}");
            let program = link_with(Target::new(CompileTarget::Spirv), &source, "");
            contents(&program).unchecked.map(|unchecked| {
                assert!(unchecked.name.contains("subject"), "{unchecked:?}");
                unchecked.reason
            })
        }

        #[test]
        fn the_walk_refuses_an_element_with_more_handles_than_it_checks() {
            let reason = refusal("struct Many { H h[4097]; }; StructuredBuffer<Many> subject;")
                .expect("the parameter is refused");
            assert!(reason.contains("more than 4096 handles"), "{reason}");
            let allowed = "struct Many { H h[4096]; }; StructuredBuffer<Many> subject;";
            assert_eq!(refusal(allowed), None);
        }

        #[test]
        fn the_walk_refuses_an_array_behind_a_handle_whose_length_another_module_sets() {
            for fields in [
                "float values[N];",
                "float values[N]; H handle;",
                "H handle; float values[N];",
            ] {
                let source = format!(
                    r#"
extern static const int N;
typealias H = DescriptorHandle<StructuredBuffer<float>>;
struct Item {{ {fields} }};
StructuredBuffer<DescriptorHandle<StructuredBuffer<Item>>> subject;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain() {{ results[0] = 1.0; }}
"#
                );
                let program = link_with(
                    Target::new(CompileTarget::Spirv),
                    &source,
                    "export public static const int N = 3;",
                );
                let unchecked = contents(&program).unchecked.expect("it is refused");
                assert_eq!(unchecked.name, "`subject`");
                assert!(
                    unchecked
                        .reason
                        .contains("an array whose length Slang does not give"),
                    "{fields}: {}",
                    unchecked.reason
                );
            }
        }

        #[test]
        fn the_walk_refuses_types_whose_names_double_without_writing_a_name() {
            for access in ["", "RW"] {
                let declaration = format!(
                    "struct Two<T, U> {{ int a; }};
struct N<T> {{ DescriptorHandle<{access}StructuredBuffer<N<Two<T, T>>>> a; float v; }};
StructuredBuffer<N<float>> subject;"
                );
                let reason = refusal(&declaration).expect("the types nest too deep");
                assert_eq!(reason, TOO_DEEP);
            }
        }

        #[test]
        fn the_walk_refuses_a_handle_that_a_long_chain_of_types_hides_in_an_optional() {
            let chain = (0..40)
                .map(|index| {
                    format!(
                        "struct N{index}<T> {{ DescriptorHandle<StructuredBuffer<N{}<Two<T, T>>>> a; }};\n",
                        index + 1
                    )
                })
                .collect::<Vec<_>>()
                .concat();
            for end in [
                "Optional<Both<T>> a;",
                "DescriptorHandle<RWStructuredBuffer<Both<T>>> a;",
            ] {
                let reason = refusal(&format!(
                    "struct Two<T, U> {{ int a; }};\nstruct Both<T> {{ T a; H h; }};\nstruct N40<T> {{ {end} }};\n{chain}StructuredBuffer<N0<float>> subject;"
                ))
                .expect("the handle is hidden or writable");
                assert!(
                    reason.contains("the type `Optional`")
                        || reason.contains("the type `RWStructuredBuffer`"),
                    "{reason}"
                );
            }
        }

        #[test]
        fn the_walk_reads_a_structure_with_the_name_of_a_handle_as_a_structure() {
            let walk = |fields: &str| {
                let source = format!(
                    r#"
typealias RW = DescriptorHandle<RWStructuredBuffer<float>>;
namespace U
{{
    struct Base {{ {fields} }};
    struct DescriptorHandle<T> : Base {{}};
}}
StructuredBuffer<U.DescriptorHandle<StructuredBuffer<float>>> subject;
uniform U.DescriptorHandle<StructuredBuffer<float>> direct;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain() {{ results[0] = 1.0; }}
"#
                );
                contents(&link_with(Target::new(CompileTarget::Spirv), &source, ""))
            };
            let writable = HandleType::Resource {
                kind: DescriptorHandleKind::ReadWriteBuffer,
                texture: None,
            };
            let declared = walk("float a; RW v;");
            assert_eq!(declared.unchecked, None);
            assert_eq!(declared.handles.len(), 1);
            assert_eq!(
                (declared.handles[0].ty, declared.handles[0].byte),
                (writable, 8)
            );
            assert_eq!(declared.elements.len(), 1);
            assert_eq!(declared.elements[0].stride, 16);
            let slots: Vec<_> = declared.elements[0]
                .slots
                .iter()
                .map(|slot| (slot.offset, slot.ty))
                .collect();
            assert_eq!(slots, [(8, writable)]);

            for plain in ["", "float a;"] {
                let declared = walk(plain);
                assert_eq!(declared.unchecked, None, "{plain}");
                assert!(declared.handles.is_empty(), "{plain}");
                assert!(declared.buffers.is_empty(), "{plain}");
            }
        }

        #[test]
        fn the_walk_refuses_a_handle_whose_offset_slang_gives_no_number_for() {
            let declaration = "uniform float numbers[]; uniform H subject;";
            assert_eq!(refusal(declaration).as_deref(), Some(NO_PLACE));
        }

        #[test]
        fn the_walk_refuses_each_type_in_which_it_does_not_find_the_place_of_a_handle() {
            for (declaration, ty) in [
                ("StructuredBuffer<Optional<H>> subject;", "Optional<"),
                ("StructuredBuffer<F> subject;", "Optional<"),
                ("StructuredBuffer<Tuple<float, H>> subject;", "Tuple<float"),
                ("StructuredBuffer<Tuple<float, S>> subject;", "Tuple<float"),
                (
                    "StructuredBuffer<Tuple<float, H[2]>> subject;",
                    "Tuple<float",
                ),
                ("StructuredBuffer<I> subject;", "`I`"),
                (
                    "GLSLShaderStorageBuffer<S> subject;",
                    "GLSLShaderStorageBuffer<S",
                ),
                ("TextureBuffer<S> subject;", "TextureBuffer<S"),
                ("uniform Optional<H> subject;", "Optional<"),
                ("uniform Tuple<float, H> subject;", "Tuple<float"),
                ("uniform Tuple<H, H> subject[2];", "Tuple<Desc"),
                ("uniform F subject;", "Optional<"),
                ("uniform Conditional<H, true> subject;", "Conditional<"),
                (
                    "StructuredBuffer<Conditional<H, true>> subject;",
                    "Conditional<",
                ),
                ("uniform I subject;", "`I`"),
                ("ConstantBuffer<F> subject;", "Optional<"),
                ("ConstantBuffer<I> subject;", "`I`"),
                ("ParameterBlock<I> subject;", "`I`"),
                ("uniform Derived* subject;", "Derived"),
                (
                    "StructuredBuffer<DescriptorHandle<StructuredBuffer<Tuple<float, H>>>> subject;",
                    "Tuple<float",
                ),
                (
                    "uniform DescriptorHandle<StructuredBuffer<Optional<H>>> subject;",
                    "Optional<",
                ),
            ] {
                let reason = refusal(declaration).unwrap_or_else(|| panic!("{declaration}"));
                assert!(reason.contains(ty), "{declaration}: {reason}");
                assert!(reason.contains("can hold one"), "{declaration}: {reason}");
            }
        }

        #[test]
        fn the_walk_refuses_handles_that_a_shader_writes() {
            for (declaration, text) in [
                ("RWStructuredBuffer<S> subject;", "can write the handles"),
                (
                    "uniform DescriptorHandle<RWStructuredBuffer<H>> subject;",
                    "can write the handles",
                ),
                (
                    "AppendStructuredBuffer<H> subject;",
                    "can write the handles",
                ),
            ] {
                let reason = refusal(declaration).unwrap_or_else(|| panic!("{declaration}"));
                assert!(reason.contains(text), "{declaration}: {reason}");
            }
        }

        #[test]
        fn the_walk_accepts_types_without_a_handle_and_handles_whose_places_slang_shows() {
            for declaration in [
                "StructuredBuffer<Optional<float>> subject;",
                "StructuredBuffer<Optional<uint2>> subject;",
                "StructuredBuffer<Tuple<float, uint>> subject;",
                "uniform Optional<float> subject;",
                "uniform Tuple<float, uint> subject;",
                "ConstantBuffer<Plain, Std140DataLayout> subject;",
                "StructuredBuffer<Plain, Std430DataLayout> subject;",
                "RWStructuredBuffer<Plain> subject;",
                "GLSLShaderStorageBuffer<Plain> subject;",
                "TextureBuffer<Plain> subject;",
                "uniform Plain* subject;",
                "ByteAddressBuffer subject;",
                "Sampler2D subject;",
                "RaytracingAccelerationStructure subject;",
                "StructuredBuffer<S, ScalarDataLayout> subject;",
                "StructuredBuffer<S, Std430DataLayout> subject;",
                "uniform DescriptorHandle<StructuredBuffer<S, Std140DataLayout>> subject;",
                "ConstantBuffer<S, Std140DataLayout> subject;",
                "ConstantBuffer<Bools, CDataLayout> subject;",
                "StructuredBuffer<Bools> subject;",
                "StructuredBuffer<Derived> subject;",
                "uniform Derived subject;",
            ] {
                assert_eq!(refusal(declaration), None, "{declaration}");
            }
        }

        #[test]
        fn the_walk_limits_how_deep_handles_nest_and_not_how_many_element_types_there_are() {
            let flat = (0..100)
                .map(|index| {
                    format!(
                        "struct E{index} {{ H handle; float value{index}; }}; StructuredBuffer<E{index}> buffer{index};\n"
                    )
                })
                .collect::<Vec<_>>()
                .concat();
            assert_eq!(
                refusal(&format!("{flat}StructuredBuffer<S> subject;")),
                None
            );

            let nested = |levels| {
                let last = levels - 1;
                let types = (1..levels)
                    .map(|index| {
                        format!(
                            "struct N{index} {{ DescriptorHandle<StructuredBuffer<N{}>> next; }};\n",
                            index - 1
                        )
                    })
                    .collect::<Vec<_>>()
                    .concat();
                refusal(&format!(
                    "struct N0 {{ H handle; }};\n{types}StructuredBuffer<N{last}> subject;"
                ))
            };
            assert_eq!(nested(64), None);
            assert_eq!(nested(65).as_deref(), Some(TOO_DEEP));
        }

        const SHARED: &str = "module shared;
public typealias H = DescriptorHandle<StructuredBuffer<float>>;
public interface I { float get(); }
public struct Pair<T> { public T value; public float b; }
public struct Number : I { public float x; public float get() { return x; } }
";

        /// Links a program with the parameter that `declaration` declares, where
        /// the module `other` defines the type `E` that the kernel leaves open,
        /// or, with `argument`, the program gives its type parameter `T` that
        /// type. The declaration can hold the entry point `computeMain` itself.
        fn open_program(
            target: CompileTarget,
            declaration: &str,
            other: &str,
            argument: Option<&str>,
        ) -> LinkedProgram {
            let global = GlobalSession::new().expect("Slang creates a global session");
            let session = Session::builder(&global)
                .target(Target::new(target))
                .build()
                .expect("Slang creates a session");
            let load = |name: &str, source: &str| {
                session
                    .load_module_from_source(name, format!("{name}.slang"), source)
                    .unwrap_or_else(|error| panic!("{declaration}: {error}"))
                    .into_value()
            };
            let shared = load("shared", SHARED);
            let other = load("other", &format!("import shared;\n{other}"));
            let entry_point = if declaration.contains("computeMain") {
                ""
            } else {
                "[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() { results[0] = 1.0; }"
            };
            let kernel = load(
                "kernel",
                &format!(
                    "import shared;\nRWStructuredBuffer<float> results;\n{declaration}\n{entry_point}"
                ),
            );
            let entry_point = kernel.entry_point("computeMain").expect("it exists");
            let mut program = session
                .compose(&[
                    Component::Module(&shared),
                    Component::Module(&other),
                    Component::Module(&kernel),
                    Component::EntryPoint(&entry_point),
                ])
                .expect("the program composes")
                .into_value();
            if let Some(argument) = argument {
                let target = session.target_index(0).expect("one target");
                let specialized = {
                    let layout = program.layout(target).expect("a layout").into_value();
                    let ty = layout.find_type_by_name(argument).expect("a type");
                    program
                        .specialize(&[SpecializationArg::Type(ty.expect("it exists"))])
                        .expect("the program specializes")
                        .into_value()
                };
                program = specialized;
            }
            program.link().expect("the program links").into_value()
        }

        /// Returns why the crate refuses code that uses the heap in the program
        /// of [`open_program`] with these arguments.
        fn open_refusal(declaration: &str, other: &str, argument: Option<&str>) -> Option<String> {
            contents(&open_program(
                CompileTarget::Spirv,
                declaration,
                other,
                argument,
            ))
            .unchecked
            .map(|unchecked| unchecked.reason)
        }

        const DEFINED: &str =
            "public struct B : I { public float x; public float get() { return x; } }
export struct E : I = B;";
        const WITH_HANDLE: &str =
            "public struct B : I { public H h; public float get() { return 1.0; } }
export struct E : I = B;";

        #[test]
        fn the_walk_reads_a_type_that_another_module_gives_from_the_layout_of_its_parameter() {
            for declaration in [
                "extern struct E : I; StructuredBuffer<E> subject;",
                "extern struct E : I; RWStructuredBuffer<E> subject;",
                "extern struct E : I; StructuredBuffer<Pair<E>> subject;",
                "extern struct E : I; struct S { float a; E e[2]; }; StructuredBuffer<S> subject;",
                "extern struct E : I; ConstantBuffer<E> subject;",
                "extern struct E : I; uniform E subject;",
            ] {
                assert_eq!(
                    open_refusal(declaration, DEFINED, None),
                    None,
                    "{declaration}"
                );
            }
            for declaration in [
                "extern struct E : I; StructuredBuffer<E> subject;",
                "extern struct E : I; StructuredBuffer<Pair<E>> subject;",
            ] {
                assert_eq!(
                    open_refusal(declaration, WITH_HANDLE, None),
                    None,
                    "{declaration}"
                );
            }
            let written = "extern struct E : I; RWStructuredBuffer<E> subject;";
            let reason = open_refusal(written, WITH_HANDLE, None).expect("a shader can write it");
            assert!(reason.contains("can write the handles"), "{reason}");
            let default = "struct A : I { float x; float get() { return x; } }
extern struct E : I = A; StructuredBuffer<E> subject;";
            assert_eq!(open_refusal(default, "", None), None);
        }

        #[test]
        fn the_walk_reads_a_type_parameter_from_the_layout_of_its_parameter() {
            for declaration in [
                "StructuredBuffer<T> subject;",
                "StructuredBuffer<Pair<T>> subject;",
                "uniform T subject;",
            ] {
                let source = format!("type_param T : I;\n{declaration}");
                assert_eq!(
                    open_refusal(&source, "", Some("Number")),
                    None,
                    "{declaration}"
                );
            }
        }

        #[test]
        fn the_walk_reads_an_optional_type_parameter_and_finds_each_handle_in_it() {
            const HOLDERS: &str = "public struct Direct : I { public H h; public float get() { return 1.0; } }
public struct Nested : I { public Pair<H> pair; public float get() { return 1.0; } }
public struct Hidden : I { public Tuple<float, H> pair; public float get() { return 1.0; } }
public struct Inner : I { public Optional<H> h; public float get() { return 1.0; } }
public struct Behind : I { public StructuredBuffer<Optional<H>> b; public float get() { return 1.0; } }";
            for declaration in [
                "StructuredBuffer<Optional<T>> subject;",
                "StructuredBuffer<Pair<Optional<T>>> subject;",
                "uniform Optional<T>* subject;",
                "uniform Optional<T> subject;",
                "ConstantBuffer<Optional<T>> subject;",
            ] {
                let source = format!("type_param T : I;\n{declaration}");
                assert_eq!(
                    open_refusal(&source, "", Some("Number")),
                    None,
                    "{declaration}"
                );
                for argument in ["Direct", "Nested", "Hidden", "Inner"] {
                    let reason = open_refusal(&source, HOLDERS, Some(argument))
                        .unwrap_or_else(|| panic!("{declaration} with {argument}"));
                    assert!(
                        reason.contains("can hold one"),
                        "{declaration} with {argument}: {reason}"
                    );
                }
            }
            let behind = "type_param T : I; uniform Optional<T> subject;";
            open_refusal(behind, HOLDERS, Some("Behind")).expect("the buffer holds a handle");
        }

        /// The device types that take resources as addresses, with the targets
        /// of their code.
        const WITH_ADDRESSES: [(CompileTarget, DeviceType); 3] = [
            (CompileTarget::ShaderHostCallable, DeviceType::Cpu),
            (CompileTarget::CudaSource, DeviceType::Cuda),
            (CompileTarget::Ptx, DeviceType::Cuda),
        ];

        /// Types with a resource that the shader could reach in memory.
        const HOLDERS: &str = "struct S { float a; RWStructuredBuffer<float> b; };
struct Nested { float a; S items[2]; };
struct Base : S { float c; };
struct List { List* next; S* last; };
struct Pointing { float a; S* p; };
struct Block { float a; StructuredBuffer<S> s; };
struct Outer { Block blocks[2]; };
struct Box<T> { float a; T value; };
struct HandleTo { DescriptorHandle<StructuredBuffer<S>> h; };
interface Shape { float area(); };
struct Circle : Shape { float r; float area() { return r; } };
struct Scene { float a; Shape shapes[2]; };
";

        /// Returns the message of the refusal of `program` for a resource in
        /// memory.
        fn stored_resource(program: &LinkedProgram, device_type: DeviceType) -> Option<String> {
            let error = parameters(program, device_type)
                .check_stored_resources(Operation::CreateComputePipeline)
                .err()?;
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), Operation::CreateComputePipeline);
            Some(error.to_string())
        }

        /// Returns the message of the refusal of a kernel that does not use the
        /// parameter of `declaration`.
        fn stored_in(
            (target, device_type): (CompileTarget, DeviceType),
            declaration: &str,
        ) -> Option<String> {
            let source = format!(
                "{HOLDERS}{declaration}\n[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() {{}}"
            );
            stored_resource(&link_with(Target::new(target), &source, ""), device_type)
        }

        /// Asserts that a kernel with the parameter of `declaration` is refused
        /// with words for the parameter and with `reason` on each device that
        /// takes resources as addresses.
        #[track_caller]
        fn assert_stored(declaration: &str, parameter: &str, reason: &str) {
            for device in WITH_ADDRESSES {
                let text = stored_in(device, declaration)
                    .unwrap_or_else(|| panic!("{declaration} on {device:?}"));
                assert!(
                    text.contains(&format!(
                        "through the parameter {parameter}, because {reason}"
                    )),
                    "{declaration} on {device:?}: {text}"
                );
            }
        }

        const FLOATS: &str = "RWStructuredBuffer<float, DefaultDataLayout>";

        #[test]
        fn a_resource_in_the_elements_of_each_kind_of_buffer_is_refused() {
            let reason = format!(
                "the element type `S` of its memory holds a resource of the type `{FLOATS}` in the field `b`"
            );
            for buffer in [
                "StructuredBuffer",
                "RWStructuredBuffer",
                "AppendStructuredBuffer",
                "ConsumeStructuredBuffer",
                "RasterizerOrderedStructuredBuffer",
                "TextureBuffer",
            ] {
                assert_stored(&format!("{buffer}<S> subject;"), "`subject`", &reason);
            }
            assert_stored(
                &format!("StructuredBuffer<{FLOATS}> subject;"),
                "`subject`",
                &format!("the elements of its memory are resources of the type `{FLOATS}`"),
            );
        }

        #[test]
        fn each_kind_of_resource_in_an_element_is_refused() {
            for resource in [
                "StructuredBuffer<float>",
                "RWStructuredBuffer<float>",
                "ByteAddressBuffer",
                "Buffer<float>",
                "TextureBuffer<float4>",
                "Texture2D<float4>",
                "RWTexture2D<float4>",
                "SamplerState",
                "SamplerComparisonState",
                "RaytracingAccelerationStructure",
                "ConstantBuffer<float4>",
                "__DynamicResource",
            ] {
                let (name, _) = resource.split_once('<').unwrap_or((resource, ""));
                assert_stored(
                    &format!("struct R {{ float a; {resource} r; }}; StructuredBuffer<R> subject;"),
                    "`subject`",
                    &format!(
                        "the element type `R` of its memory holds a resource of the type `{name}"
                    ),
                );
            }
        }

        #[test]
        fn a_resource_at_any_depth_of_an_element_is_refused() {
            for (element, field) in [
                ("Nested", " in the field `items.b`"),
                ("Base", " in the field `b`"),
                ("Box<S>", " in the field `value.b`"),
                ("Tuple<float, RWStructuredBuffer<float>>", ""),
                ("Optional<RWStructuredBuffer<float>>", ""),
            ] {
                let declaration = format!("StructuredBuffer<{element}> subject;");
                assert_stored(&declaration, "`subject`", "the element type `");
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, &declaration).expect("it is refused");
                    let end = format!("holds a resource of the type `{FLOATS}`{field}, and");
                    assert!(text.contains(&end), "{element}: {text}");
                }
            }
        }

        #[test]
        fn a_buffer_with_resources_is_refused_wherever_it_is_declared() {
            for (declaration, parameter) in [
                ("uniform Block subject;", "`subject.s`"),
                ("ConstantBuffer<Block> subject;", "`subject.s`"),
                ("ParameterBlock<Block> subject;", "`subject.s`"),
                ("ParameterBlock<Outer> subject;", "`subject.blocks[0].s`"),
                (
                    "struct Extends : Block { float y; }; ConstantBuffer<Extends> subject;",
                    "`subject.s`",
                ),
                ("StructuredBuffer<S> subject[2];", "`subject[0]`"),
                ("StructuredBuffer<S> subject[];", "`subject`"),
                (
                    "struct D { ParameterBlock<Block> i; }; ParameterBlock<D> subject;",
                    "`subject.i.s`",
                ),
                (
                    "[[vk::shader_record]] ConstantBuffer<Block> subject;",
                    "`subject.s`",
                ),
            ] {
                assert_stored(declaration, parameter, "the element type `S` of its memory");
            }
            for (stage, (target, device_type)) in [
                (
                    "[shader(\"compute\")][numthreads(1, 1, 1)]",
                    WITH_ADDRESSES[0],
                ),
                (
                    "[shader(\"compute\")][numthreads(1, 1, 1)]",
                    WITH_ADDRESSES[1],
                ),
                ("[shader(\"raygeneration\")]", WITH_ADDRESSES[1]),
                ("[shader(\"callable\")]", WITH_ADDRESSES[1]),
            ] {
                let payload = if stage.contains("callable") {
                    "inout float4 payload, "
                } else {
                    ""
                };
                let source = format!(
                    "{HOLDERS}{stage} void computeMain({payload}uniform StructuredBuffer<S> subject) {{}}"
                );
                let program = link_with(Target::new(target), &source, "");
                let text = stored_resource(&program, device_type).expect(stage);
                assert!(
                    text.contains("`subject` of the entry point `computeMain`"),
                    "{stage}: {text}"
                );
            }
        }

        #[test]
        fn a_resource_behind_a_pointer_or_a_handle_is_refused() {
            for (declaration, element) in [
                ("uniform S* subject;", "S"),
                ("uniform Pointing* subject;", "S"),
                ("uniform List* subject;", "S"),
                ("StructuredBuffer<Pointing> subject;", "S"),
                (
                    "uniform DescriptorHandle<StructuredBuffer<S>> subject;",
                    "S",
                ),
                ("StructuredBuffer<HandleTo> subject;", "S"),
                ("uniform HandleTo* subject;", "S"),
                ("uniform DescriptorHandle<ConstantBuffer<S>> subject;", "S"),
                (
                    "struct D { DescriptorHandle<ConstantBuffer<S>> h; }; StructuredBuffer<D> subject;",
                    "S",
                ),
                (
                    "uniform Optional<DescriptorHandle<ConstantBuffer<S>>> subject;",
                    "S",
                ),
            ] {
                assert_stored(
                    declaration,
                    "`subject`",
                    &format!("the element type `{element}` of its memory holds a resource"),
                );
            }
            assert_stored(
                "struct Both { DescriptorHandle<StructuredBuffer<float>> h; StructuredBuffer<float> b; };
StructuredBuffer<Both> subject;",
                "`subject`",
                "the element type `Both` of its memory holds a resource",
            );
            assert_stored(
                "uniform RWStructuredBuffer<float>* subject;",
                "`subject`",
                "the elements of its memory are resources",
            );
        }

        #[test]
        fn an_interface_in_memory_is_refused_with_the_types_to_use_instead() {
            let unseen = "which a type with a resource can implement without the crate seeing it, and a device";
            for (declaration, reason) in [
                (
                    "StructuredBuffer<Shape> subject;",
                    "the elements of its memory have the interface `Shape` as their type",
                ),
                (
                    "RWStructuredBuffer<Shape> subject;",
                    "the elements of its memory have the interface `Shape` as their type",
                ),
                (
                    "StructuredBuffer<Scene> subject;",
                    "the element type `Scene` of its memory holds a value of the interface `Shape` in the field `shapes`",
                ),
                (
                    "StructuredBuffer<Box<Scene>> subject;",
                    "the element type `Box<Scene>` of its memory holds a value of the interface `Shape` in the field `value.shapes`",
                ),
                (
                    "StructuredBuffer<Optional<Shape>> subject;",
                    "the element type `Optional<Shape>` of its memory holds a value of the interface `Shape`",
                ),
                (
                    "StructuredBuffer<Tuple<float, Shape>> subject;",
                    "the element type `Tuple<float, Shape>` of its memory holds a value of the interface `Shape`",
                ),
                (
                    "uniform Scene* subject;",
                    "the element type `Scene` of its memory holds a value of the interface `Shape` in the field `shapes`",
                ),
                (
                    "struct P { Scene* scene; }; StructuredBuffer<P> subject;",
                    "the element type `Scene` of its memory holds a value of the interface `Shape` in the field `shapes`",
                ),
                (
                    "uniform DescriptorHandle<ConstantBuffer<Shape>> subject;",
                    "the elements of its memory have the interface `Shape` as their type",
                ),
                (
                    "uniform DescriptorHandle<ConstantBuffer<Scene>> subject;",
                    "the element type `Scene` of its memory holds a value of the interface `Shape` in the field `shapes`",
                ),
                (
                    "uniform DescriptorHandle<StructuredBuffer<Scene>> subject;",
                    "the element type `Scene` of its memory holds a value of the interface `Shape` in the field `shapes`",
                ),
            ] {
                assert_stored(declaration, "`subject`", reason);
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, declaration).expect("it is refused");
                    assert!(text.contains(unseen), "{declaration}: {text}");
                    assert!(text.ends_with(NO_STORED_INTERFACE), "{declaration}: {text}");
                }
            }
            for declaration in [
                "ParameterBlock<Shape> subject;",
                "ConstantBuffer<Shape> subject;",
                "ConstantBuffer<Scene> subject;",
                "uniform Shape subject;",
                "StructuredBuffer<Circle> subject;",
            ] {
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, declaration), None, "{declaration}");
                }
            }
        }

        #[test]
        fn a_value_in_memory_that_slang_does_not_describe_is_refused() {
            const OPEN: &str = "Slang does not describe the type `T` of the elements of its memory, so that it can hold a resource";
            for (target, device_type) in WITH_ADDRESSES {
                for (declaration, reason) in [
                    ("type_param T : I; StructuredBuffer<T> subject;", OPEN),
                    ("type_param T : I; uniform T* subject;", OPEN),
                    (
                        "type_param T : I; uniform DescriptorHandle<ConstantBuffer<T>> subject;",
                        OPEN,
                    ),
                    (
                        "type_param T : I; StructuredBuffer<Pair<T>> subject;",
                        "holds a value of the type `T` in the field `value`, which Slang does not describe",
                    ),
                    (
                        "struct V { float a; TensorView<float> view; }; StructuredBuffer<V> subject;",
                        "the element type `V` of its memory holds a value of the type `TensorView<float>` in the field `view`, which Slang does not describe",
                    ),
                ] {
                    let program = open_program(target, declaration, "", None);
                    let text = stored_resource(&program, device_type).expect(declaration);
                    assert!(text.contains(reason), "{declaration}: {text}");
                    assert!(
                        text.ends_with(NO_STORED_UNDESCRIBED),
                        "{declaration}: {text}"
                    );
                }
            }
        }

        #[test]
        fn a_string_or_a_reference_of_the_host_in_memory_is_refused() {
            for (declaration, reason) in [
                (
                    "StructuredBuffer<NativeString> subject;",
                    "Slang does not describe the type `NativeString` of the elements of its memory",
                ),
                (
                    "StructuredBuffer<NativeRef<float>> subject;",
                    "Slang does not describe the type `NativeRef<float>` of the elements of its memory",
                ),
                (
                    "StructuredBuffer<Box<NativeString>> subject;",
                    "the element type `Box<NativeString>` of its memory holds a value of the type `NativeString` in the field `value`, which Slang does not describe",
                ),
                (
                    "struct In { NativeString s[2]; }; struct Out { In inner; }; StructuredBuffer<Out> subject;",
                    "the element type `Out` of its memory holds a value of the type `NativeString` in the field `inner.s`, which Slang does not describe",
                ),
                (
                    "struct P { float a; NativeString s; }; uniform P* subject;",
                    "the element type `P` of its memory holds a value of the type `NativeString` in the field `s`, which Slang does not describe",
                ),
                (
                    "StructuredBuffer<Conditional<NativeString, true>> subject;",
                    "Slang does not describe the type `Conditional<NativeString, 1>` of the elements of its memory",
                ),
                (
                    "StructuredBuffer<Optional<NativeString>> subject;",
                    "Slang does not describe the type `Optional<NativeString>` of the elements of its memory",
                ),
                (
                    "StructuredBuffer<Tuple<float, NativeString>> subject;",
                    "the element type `Tuple<float, NativeString>` of its memory holds a value of the type `NativeString`",
                ),
                (
                    "uniform DescriptorHandle<ConstantBuffer<Box<NativeString>>> subject;",
                    "the element type `Box<NativeString>` of its memory holds a value of the type `NativeString`",
                ),
            ] {
                assert_stored(declaration, "`subject`", reason);
            }
            for declaration in [
                "namespace Own { struct NativeString {}; struct NativeRef<T> {}; struct DifferentialPair<T> {}; }; StructuredBuffer<Own::NativeString> text; StructuredBuffer<Box<Own::NativeRef<float>>> reference; StructuredBuffer<Own::DifferentialPair<S>> pair;",
                "namespace Own { struct NativeString {}; struct TensorView<T> {}; }; uniform Own::NativeString text; ConstantBuffer<Own::TensorView<float>> view; uniform Optional<Own::NativeString> maybe;",
            ] {
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, declaration), None, "{declaration}");
                }
            }
        }

        #[test]
        fn a_type_that_hides_its_contents_is_refused_anywhere_in_a_parameter() {
            for (declaration, parameter, place) in [
                (
                    "uniform NativeString subject;",
                    "`subject`",
                    "`NativeString`",
                ),
                (
                    "struct Held { NativeString s; }; uniform Held subject;",
                    "`subject`",
                    "`NativeString` in the field `s`",
                ),
                (
                    "struct Held { float a; NativeString s; }; uniform Held subject;",
                    "`subject.s`",
                    "`NativeString`",
                ),
                (
                    "struct In { NativeString s[2]; }; struct Out { float a; In inner[3]; }; uniform Out subject[2];",
                    "`subject[0].inner`",
                    "`NativeString` in the field `s`",
                ),
                (
                    "struct Held { NativeString s; }; struct More : Held { float a; }; uniform More subject;",
                    "`subject`",
                    "`NativeString` in the field `s`",
                ),
                (
                    "uniform NativeString subject[2];",
                    "`subject`",
                    "`NativeString`",
                ),
                (
                    "uniform NativeString subject[];",
                    "`subject`",
                    "`NativeString`",
                ),
                (
                    "uniform Optional<NativeString> subject;",
                    "`subject`",
                    "`Optional<NativeString>`",
                ),
                (
                    "uniform Optional<Box<NativeString>> subject;",
                    "`subject`",
                    "`NativeString` in the field `value`",
                ),
                (
                    "uniform Tuple<float, NativeString> subject;",
                    "`subject`",
                    "`NativeString`",
                ),
                (
                    "uniform Conditional<NativeString, true> subject;",
                    "`subject`",
                    "`Conditional<NativeString, 1>`",
                ),
                (
                    "ConstantBuffer<NativeString> subject;",
                    "`subject`",
                    "`NativeString`",
                ),
                (
                    "ConstantBuffer<Box<NativeString>> subject;",
                    "`subject.value`",
                    "`NativeString`",
                ),
                (
                    "ParameterBlock<Box<NativeString>> subject;",
                    "`subject.value`",
                    "`NativeString`",
                ),
                (
                    "struct Held { ParameterBlock<Box<NativeString>> block; }; ConstantBuffer<Held> subject;",
                    "`subject.block.value`",
                    "`NativeString`",
                ),
                (
                    "struct Held { ConstantBuffer<NativeString> c; }; uniform Tuple<float, Held> subject;",
                    "`subject`",
                    "`NativeString` in the field `c`",
                ),
                (
                    "cbuffer Constants { float a; NativeString subject; };",
                    "`Constants.subject`",
                    "`NativeString`",
                ),
            ] {
                let reason = format!(
                    "it holds a value of the type {place}, which Slang does not describe, so that"
                );
                assert_stored(declaration, parameter, &reason);
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, declaration).expect("it is refused");
                    assert!(!text.contains("memory"), "{declaration}: {text}");
                }
            }
        }

        #[test]
        fn each_type_that_hides_its_contents_is_refused_as_a_parameter_with_its_advice() {
            for (name, advice) in [
                ("NativeString", NO_STORED_UNDESCRIBED),
                ("NativeRef<float>", NO_STORED_UNDESCRIBED),
                ("NullPtr", NO_STORED_UNDESCRIBED),
                ("HitObject", NO_STORED_UNDESCRIBED),
                ("UntypedResourceHandle", NO_STORED_UNDESCRIBED),
                ("DifferentialPair<float>", NO_STORED_PAIR),
                ("DifferentialPtrPair<Q>", NO_STORED_POINTER_PAIR),
                ("CoopVec<float, 4>", NO_STORED_VECTOR),
            ] {
                let declaration = format!(
                    "struct Q : IDifferentiablePtrType {{ typealias Differential = Q; S* p; }}; uniform {name} subject;"
                );
                let reason =
                    format!("it holds a value of the type `{name}`, which Slang does not describe");
                assert_stored(&declaration, "`subject`", &reason);
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, &declaration).expect("it is refused");
                    assert!(text.ends_with(advice), "{name}: {text}");
                    assert!(!text.contains("memory"), "{name}: {text}");
                }
            }
        }

        #[test]
        fn a_type_that_hides_its_contents_is_refused_as_a_parameter_of_an_entry_point() {
            for ((target, device_type), stage) in [
                (
                    WITH_ADDRESSES[0],
                    "[shader(\"compute\")][numthreads(1, 1, 1)]",
                ),
                (
                    WITH_ADDRESSES[1],
                    "[shader(\"compute\")][numthreads(1, 1, 1)]",
                ),
                (WITH_ADDRESSES[1], "[shader(\"raygeneration\")]"),
            ] {
                for parameters in [
                    "uniform NativeString subject",
                    "uniform float before, uniform NativeString subject",
                ] {
                    let source = format!("{stage} void computeMain({parameters}) {{}}");
                    let program = link_with(Target::new(target), &source, "");
                    let text = stored_resource(&program, device_type).expect(parameters);
                    assert!(
                        text.contains("`subject` of the entry point `computeMain`, because it holds a value of the type `NativeString`"),
                        "{stage}, {parameters}: {text}"
                    );
                }
            }
        }

        /// Returns the message of the refusal of an entry point of the stage
        /// `stage` with the parameters `parameters` on each CUDA target.
        fn stored_in_stage(stage: &str, parameters: &str) -> [Option<String>; 2] {
            [WITH_ADDRESSES[1], WITH_ADDRESSES[2]].map(|(target, device_type)| {
                let source = format!(
                    "struct Q {{ CoopVec<float, 4> c; }}; struct Mixed {{ float x; CoopVec<float, 4> c; }};
[shader(\"{stage}\")] void computeMain({parameters}) {{}}"
                );
                stored_resource(&link_with(Target::new(target), &source, ""), device_type)
            })
        }

        #[test]
        fn a_value_between_stages_that_hides_its_size_is_accepted() {
            for (stage, parameters) in [
                ("miss", "inout Q q"),
                ("miss", "inout CoopVec<float, 4> q"),
                ("closesthit", "inout Q q"),
                ("closesthit", "inout CoopVec<float, 4> q"),
                (
                    "closesthit",
                    "inout Q q, in BuiltInTriangleIntersectionAttributes a",
                ),
                ("closesthit", "inout Mixed m, in Q q"),
                ("anyhit", "inout Q q"),
                ("anyhit", "inout CoopVec<float, 4> q"),
                ("callable", "inout Q q"),
                ("callable", "inout CoopVec<float, 4> q"),
                ("callable", "out Q q"),
                ("miss", "inout Mixed q"),
            ] {
                assert_eq!(
                    stored_in_stage(stage, parameters),
                    [None, None],
                    "{stage}: {parameters}"
                );
            }
        }

        #[test]
        fn a_parameter_of_a_ray_tracing_entry_point_that_hides_its_size_is_refused() {
            for (stage, parameters) in [
                ("raygeneration", "uniform Q q"),
                ("miss", "inout Q p, uniform Q q"),
                ("miss", "inout Q p, uniform CoopVec<float, 4> q"),
                ("closesthit", "inout Q p, uniform Q q"),
                ("callable", "inout Q p, uniform Q q"),
                ("miss", "inout Q p, uniform Mixed q"),
                ("miss", "inout Q p, uniform inout Mixed q"),
                ("closesthit", "inout Q p, uniform in Mixed q"),
                ("miss", "inout Q p, ConstantBuffer<Q> q"),
            ] {
                for text in stored_in_stage(stage, parameters) {
                    let text = text.unwrap_or_else(|| panic!("{stage}: {parameters}"));
                    assert!(
                        text.contains("through the parameter `q"),
                        "{stage}, {parameters}: {text}"
                    );
                }
            }
        }

        #[test]
        fn a_type_argument_that_hides_its_contents_is_refused_as_a_parameter() {
            const TEXT: &str = "public struct Text : I { public NativeString s; public float get() { return 1.0; } }";
            for (target, device_type) in WITH_ADDRESSES {
                for declaration in [
                    "type_param T : I; uniform T subject;",
                    "type_param T : I; uniform Pair<T> subject;",
                    "type_param T : I; ConstantBuffer<T> subject;",
                ] {
                    let program = open_program(target, declaration, TEXT, Some("Text"));
                    let text = stored_resource(&program, device_type).expect(declaration);
                    assert!(text.contains("`NativeString`"), "{declaration}: {text}");
                    let program = open_program(target, declaration, "", Some("Number"));
                    assert_eq!(
                        stored_resource(&program, device_type),
                        None,
                        "{declaration}"
                    );
                }
            }
        }

        /// The outputs of a mesh shader, which hold their elements in the code.
        const MESH_OUTPUTS: [&str; 3] = [
            "OutputVertices<Corner, 3>",
            "OutputIndices<uint3, 3>",
            "OutputPrimitives<Corner, 3>",
        ];

        #[test]
        fn a_uniform_value_of_a_mesh_output_without_a_size_is_refused() {
            const HELD: &str =
                "struct Corner { float a; }; struct Held { OUTPUT r; float* p; uint2 n; };";
            for output in MESH_OUTPUTS {
                let held = HELD.replace("OUTPUT", output);
                for parameter in [
                    "uniform Held subject; uniform uint2 after;".to_owned(),
                    "ConstantBuffer<Held> subject;".to_owned(),
                    "ParameterBlock<Held> subject;".to_owned(),
                    "uniform Held subject[2];".to_owned(),
                    format!("uniform {output} subject;"),
                    format!("uniform {output} subject[2];"),
                    format!("struct Many {{ {output} r[2]; float* p; }}; uniform Many subject;"),
                    format!(
                        "struct Many {{ {output} r[2]; float* p; }}; ConstantBuffer<Many> subject;"
                    ),
                ] {
                    for device in WITH_ADDRESSES {
                        let declaration = format!("{held} {parameter}");
                        let text = stored_in(device, &declaration).expect(&declaration);
                        assert!(text.contains("which Slang does not describe"), "{text}");
                    }
                }
            }
        }

        #[test]
        fn a_mesh_output_of_an_entry_point_and_an_empty_structure_are_accepted() {
            const MESH: &str = "struct Corner { float4 place : SV_Position; }; struct Face { uint id : SV_PrimitiveID; }; struct Held { float gain; float* p; }; uniform Held held;
[shader(\"mesh\")][outputtopology(\"triangle\")][numthreads(1, 1, 1)]
void computeMain(OutputVertices<Corner, 3> corners, OutputIndices<uint3, 1> indices, OutputPrimitives<Face, 1> faces) { SetMeshOutputCounts(0, 0); }";
            let program = link_with(Target::new(CompileTarget::Spirv), MESH, "");
            assert_eq!(stored_resource(&program, DeviceType::Vulkan), None);
            let empty = "struct Empty {}; struct Held { Empty e; Empty many[2]; float* p; }; uniform Empty alone; uniform Held held; ConstantBuffer<Held> constants; ConstantBuffer<Empty> none;";
            for device in WITH_ADDRESSES {
                assert_eq!(stored_in(device, empty), None);
            }
            let vulkan = (CompileTarget::Spirv, DeviceType::Vulkan);
            assert_eq!(stored_in(vulkan, empty), None);
        }

        #[test]
        fn a_parameter_without_a_type_that_hides_its_contents_is_accepted() {
            const LOCALS: &str = "[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() { CoopVec<float, 4> v; v[0] = subject; let pair = diffPair(subject, 1.0); let both = makeTuple(subject, pair); subject2[0] = v[0] + both._1.d; }";
            for declaration in [
                "struct Empty {}; struct Held { Empty e; }; uniform Empty empty; uniform Held held; uniform Empty many[2]; ConstantBuffer<Held> constants; ParameterBlock<Empty> block; uniform Optional<Empty> maybe;",
                "uniform Conditional<NativeString, false> absent; ConstantBuffer<Conditional<NativeString, false>> constants;",
                "uniform Tuple<> nothing; ConstantBuffer<Tuple<>> constants;",
            ] {
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, declaration), None, "{declaration}");
                }
            }
            for (target, device_type) in WITH_ADDRESSES {
                let source =
                    format!("uniform float subject; RWStructuredBuffer<float> subject2; {LOCALS}");
                let program = link_with(Target::new(target), &source, "");
                assert_eq!(stored_resource(&program, device_type), None, "{target:?}");
            }
        }

        #[test]
        fn a_view_of_a_tensor_whose_size_slang_gives_is_refused_only_in_memory() {
            for device in WITH_ADDRESSES {
                for declaration in [
                    "uniform TensorView<float> subject;",
                    "uniform TensorView<float> subject[2];",
                    "uniform Optional<TensorView<float>> subject;",
                    "ConstantBuffer<TensorView<float>> subject;",
                    "struct Held { float a; TensorView<float> view; }; ParameterBlock<Held> subject;",
                ] {
                    assert_eq!(stored_in(device, declaration), None, "{declaration}");
                }
                let text = stored_in(device, "StructuredBuffer<TensorView<float>> subject;")
                    .expect("a shader could follow any address in the buffer");
                assert!(
                    text.contains("Slang does not describe the type `TensorView<float>` of the elements of its memory"),
                    "{text}"
                );
            }
        }

        #[test]
        fn a_type_that_hides_its_contents_is_accepted_on_a_device_with_descriptors() {
            for declaration in [
                "uniform NativeString text;",
                "uniform DifferentialPair<float> pair; ConstantBuffer<Box<NativeString>> boxed;",
                "uniform CoopVec<float, 4> vector;",
            ] {
                let device = (CompileTarget::Spirv, DeviceType::Vulkan);
                assert_eq!(stored_in(device, declaration), None, "{declaration}");
            }
        }

        #[test]
        fn a_type_of_slang_that_reflection_shows_as_empty_is_refused_in_memory() {
            const TYPES: &str =
                "struct R : IDifferentiable { float a; no_diff StructuredBuffer<float> s; };
struct T1 : IDifferentiable { float a; no_diff NativeString s; };
struct T2 : IDifferentiable { float a; no_diff NativeRef<int> s; };
struct T3 : IDifferentiable { float a; no_diff Shape s; };
struct T4 : IDifferentiable { float a; no_diff S* s; };
struct Q : IDifferentiablePtrType { typealias Differential = Q; S* p; };
";
            for (declaration, advice) in [
                (
                    "StructuredBuffer<DifferentialPair<R>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<DifferentialPair<T1>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<DifferentialPair<T2>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<DifferentialPair<T3>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<DifferentialPair<T4>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<DifferentialPair<float>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<Box<DifferentialPair<R>>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<DifferentialPair<R>[2]> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<Optional<DifferentialPair<R>>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<Tuple<float, DifferentialPair<R>>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<Conditional<DifferentialPair<R>, true>> subject;",
                    NO_STORED_PAIR,
                ),
                ("uniform DifferentialPair<R>* subject;", NO_STORED_PAIR),
                (
                    "uniform DescriptorHandle<StructuredBuffer<DifferentialPair<R>>> subject;",
                    NO_STORED_PAIR,
                ),
                (
                    "StructuredBuffer<DifferentialPtrPair<Q>> subject;",
                    NO_STORED_POINTER_PAIR,
                ),
                ("StructuredBuffer<NullPtr> subject;", NO_STORED_UNDESCRIBED),
                (
                    "StructuredBuffer<HitObject> subject;",
                    NO_STORED_UNDESCRIBED,
                ),
                (
                    "StructuredBuffer<UntypedResourceHandle> subject;",
                    NO_STORED_UNDESCRIBED,
                ),
            ] {
                let declaration = format!("{TYPES}{declaration}");
                assert_stored(&declaration, "`subject`", "");
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, &declaration).expect("it is refused");
                    assert!(
                        text.contains("Slang does not describe"),
                        "{declaration}: {text}"
                    );
                    assert!(text.ends_with(advice), "{declaration}: {text}");
                }
            }
        }

        #[test]
        fn a_cooperative_vector_in_memory_is_refused_with_advice_for_an_array() {
            const EFFECT: &str =
                "so that the shader reads what follows it from another place than reflection shows";
            for (declaration, place) in [
                (
                    "struct E { CoopVec<float, 2> v; float* p; uint2 b; }; StructuredBuffer<E> subject;",
                    "the element type `E` of its memory holds a value of the type `CoopVec<float, 2>` in the field `v`, which Slang does not describe",
                ),
                (
                    "struct E { CoopVec<float, 4> v; uint4 a; }; StructuredBuffer<E> subject;",
                    "the element type `E` of its memory holds a value of the type `CoopVec<float, 4>` in the field `v`, which Slang does not describe",
                ),
                (
                    "StructuredBuffer<CoopVec<float, 4>> subject;",
                    "Slang does not describe the type `CoopVec<float, 4>` of the elements of its memory",
                ),
                (
                    "uniform CoopVec<half, 8>* subject;",
                    "Slang does not describe the type `CoopVec<half, 8>` of the elements of its memory",
                ),
            ] {
                assert_stored(declaration, "`subject`", &format!("{place}, {EFFECT}"));
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, declaration).expect("it is refused");
                    assert!(text.ends_with(NO_STORED_VECTOR), "{declaration}: {text}");
                }
            }
        }

        #[test]
        fn a_tuple_behind_more_than_eight_links_gets_the_advice_for_a_handle() {
            let chain = |links: usize| {
                let types = (1..links)
                    .map(|index| format!("struct N{index} {{ N{}* next; }};\n", index - 1))
                    .collect::<Vec<_>>()
                    .concat();
                format!(
                    "struct N0 {{ Tuple<float, S> both; }};\n{types}uniform N{}* subject;",
                    links - 1
                )
            };
            for (links, advice) in [(8, NO_STORED_RESOURCE), (9, NO_WRAPPED_HANDLE)] {
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, &chain(links)).expect("it is refused");
                    assert!(text.ends_with(advice), "{links}: {text}");
                }
            }
        }

        #[test]
        fn an_array_without_a_length_in_memory_is_refused() {
            const TYPES: &str = "struct H { uint count; float x[]; };
struct Vec<T> { uint n; T d[]; };
struct Extends : H {};
";
            for declaration in [
                "uniform H* subject;",
                "uniform Ptr<float[]> subject;",
                "StructuredBuffer<H*> subject;",
                "uniform Box<float[]>* subject;",
                "uniform Extends* subject;",
                "StructuredBuffer<Tuple<uint, float[]>> subject;",
                "StructuredBuffer<Optional<float[]>> subject;",
                "StructuredBuffer<Conditional<float[], true>> subject;",
                "uniform Vec<float3>* subject;",
                "uniform DescriptorHandle<StructuredBuffer<H*>> subject;",
                "uniform DescriptorHandle<ConstantBuffer<H>> subject;",
                "struct Zero { uint n; float x[0]; }; uniform Zero* subject;",
                "struct Rows { uint n; float x[][4]; }; uniform Rows* subject;",
            ] {
                let declaration = format!("{TYPES}{declaration}");
                assert_stored(&declaration, "`subject`", "the element");
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, &declaration).expect("it is refused");
                    assert!(
                        text.contains("without a length above 0, for which"),
                        "{declaration}: {text}"
                    );
                    assert!(text.ends_with(NO_STORED_ARRAY), "{declaration}: {text}");
                }
            }
            assert_stored(
                &format!("{TYPES}uniform Box<H>* subject;"),
                "`subject`",
                "the element type `Box<H>` of its memory holds an array of the type `float[]` in the field `value.x` without a length",
            );
        }

        #[test]
        fn an_array_whose_length_slang_does_not_give_is_accepted_in_memory() {
            const LINKED: &str =
                "extern static const int N = 3; struct Em {}; struct K { Em x[N]; float a; };
struct Lay { float w[N * N]; float b[N]; };
";
            for declaration in [
                "uniform Lay* subject;",
                "StructuredBuffer<Lay> subject;",
                "uniform K* subject;",
                "StructuredBuffer<K> subject;",
                "struct Three { Em x[3]; float a; }; StructuredBuffer<Three> subject;",
            ] {
                let declaration = format!("{LINKED}{declaration}");
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, &declaration), None, "{declaration}");
                }
            }
        }

        #[test]
        fn an_array_that_the_link_leaves_without_items_or_without_an_end_is_refused_in_memory() {
            for declaration in [
                "extern static const int N = 0; struct Z { uint n; float x[N]; }; uniform Z* subject;",
                "extern static const int N = 0x7FFFFFFF; struct Z { uint n; float x[N]; }; uniform Z* subject;",
                "struct Em {}; struct Z { uint n; Em x[]; }; uniform Z* subject;",
                "struct Em {}; struct Z { uint n; Em x[0]; }; uniform Z* subject;",
            ] {
                assert_stored(
                    declaration,
                    "`subject`",
                    "the element type `Z` of its memory holds an array",
                );
            }
        }

        #[test]
        fn an_array_with_a_length_in_memory_or_without_one_as_a_parameter_is_accepted() {
            for declaration in [
                "struct F { uint n; float x[4]; float3 y[2][3]; }; uniform F* subject; StructuredBuffer<F> elements;",
                "static const int N = 3; struct F { float x[N]; }; StructuredBuffer<F> subject;",
                "uniform float subject[];",
                "uniform Ptr<float> items; uniform uint count;",
            ] {
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, declaration), None, "{declaration}");
                }
            }
            for (target, device_type) in WITH_ADDRESSES {
                let program = open_program(
                    target,
                    "extern static const int N; struct F { float x[N]; }; StructuredBuffer<F> subject;",
                    "export static const int N = 3;",
                    None,
                );
                assert_eq!(stored_resource(&program, device_type), None, "{target:?}");
            }
            let declaration = "struct H { uint count; float x[]; }; uniform H* subject;";
            let device = (CompileTarget::Spirv, DeviceType::Vulkan);
            assert_eq!(stored_in(device, declaration), None);
        }

        #[test]
        fn a_generic_type_behind_two_links_is_named_without_its_arguments() {
            for (declaration, reason) in [
                (
                    "StructuredBuffer<Box<S>> subject;",
                    "the element type `Box<S>` of its memory holds a resource of the type `RWStructuredBuffer<float, DefaultDataLayout>`",
                ),
                (
                    "struct L { Box<S>* p; }; StructuredBuffer<L> subject;",
                    "the element type `Box` of its memory holds a resource of the type `RWStructuredBuffer` in the field `value.b`",
                ),
            ] {
                assert_stored(declaration, "`subject`", reason);
            }
        }

        #[test]
        fn a_handle_that_slang_shows_as_its_resource_is_refused_with_advice_for_the_handle() {
            for (declaration, advice) in [
                (
                    "StructuredBuffer<Tuple<float, DescriptorHandle<StructuredBuffer<float>>>> subject;",
                    NO_WRAPPED_HANDLE,
                ),
                (
                    "StructuredBuffer<Conditional<DescriptorHandle<StructuredBuffer<float>>, true>> subject;",
                    NO_WRAPPED_HANDLE,
                ),
                (
                    "StructuredBuffer<Box<Tuple<float, DescriptorHandle<StructuredBuffer<float>>>>> subject;",
                    NO_WRAPPED_HANDLE,
                ),
                (
                    "StructuredBuffer<Tuple<float, StructuredBuffer<float>>> subject;",
                    NO_STORED_RESOURCE,
                ),
                (
                    "StructuredBuffer<Conditional<StructuredBuffer<float>, true>> subject;",
                    NO_STORED_RESOURCE,
                ),
                ("StructuredBuffer<S> subject;", NO_STORED_RESOURCE),
                (
                    "struct L { Tuple<float, S>* t; }; StructuredBuffer<L> subject;",
                    NO_STORED_RESOURCE,
                ),
                (
                    "struct L { Tuple<float, DescriptorHandle<StructuredBuffer<float>>>* t; }; StructuredBuffer<L> subject;",
                    NO_WRAPPED_HANDLE,
                ),
            ] {
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, declaration).expect("it is refused");
                    assert!(text.ends_with(advice), "{declaration}: {text}");
                }
            }
        }

        #[test]
        fn a_handle_as_a_type_argument_is_refused_with_advice_for_the_handle() {
            const HANDLE: &str = "DescriptorHandle<StructuredBuffer<float>>";
            for (target, device_type) in WITH_ADDRESSES {
                for declaration in [
                    "type_param T; StructuredBuffer<T> subject;",
                    "struct Any<U> { U value; }; type_param T; StructuredBuffer<Any<T>> subject;",
                    "type_param T; uniform T* subject;",
                ] {
                    let program = open_program(target, declaration, "", Some(HANDLE));
                    let text = stored_resource(&program, device_type).expect(declaration);
                    assert!(text.contains("StructuredBuffer<float"), "{text}");
                    assert!(text.ends_with(NO_WRAPPED_HANDLE), "{declaration}: {text}");
                }
                let program = open_program(
                    target,
                    "type_param T : I; StructuredBuffer<T> subject;",
                    WITH_RESOURCE,
                    Some("B"),
                );
                let text = stored_resource(&program, device_type).expect("it is refused");
                assert!(text.ends_with(NO_STORED_RESOURCE), "{text}");
            }
        }

        #[test]
        fn a_conditional_with_a_handle_in_an_element_is_refused_as_its_resource() {
            for declaration in [
                "StructuredBuffer<Conditional<DescriptorHandle<StructuredBuffer<float>>, true>> subject;",
                "struct C { float a; Conditional<DescriptorHandle<StructuredBuffer<float>>, true> h; }; StructuredBuffer<C> subject;",
            ] {
                assert_stored(declaration, "`subject`", "the element type `");
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, declaration).expect("it is refused");
                    assert!(
                        text.contains("holds a resource of the type `StructuredBuffer<float"),
                        "{declaration}: {text}"
                    );
                }
            }
        }

        /// A module that gives the type `E` a buffer as a field.
        const WITH_RESOURCE: &str =
            "public struct B : I { public StructuredBuffer<float> b; public float get() { return b[0]; } }
export struct E : I = B;";

        /// A generic entry point with a buffer of the type that the program gives.
        const GENERIC_ENTRY: &str = "[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain<T : I>(uniform StructuredBuffer<T> subject) { results[0] = subject[0].get(); }";

        #[test]
        fn a_resource_in_a_type_that_the_link_or_the_program_gives_is_refused() {
            for (target, device_type) in WITH_ADDRESSES {
                for (declaration, other, argument) in [
                    (
                        "extern struct E : I; StructuredBuffer<E> subject;",
                        WITH_RESOURCE,
                        None,
                    ),
                    (
                        "extern struct E : I; StructuredBuffer<Pair<E>> subject;",
                        WITH_RESOURCE,
                        None,
                    ),
                    (
                        "type_param T : I; StructuredBuffer<T> subject;",
                        WITH_RESOURCE,
                        Some("B"),
                    ),
                    (
                        "type_param T : I; StructuredBuffer<Pair<T>> subject;",
                        WITH_RESOURCE,
                        Some("B"),
                    ),
                    (
                        "type_param T : I; StructuredBuffer<Optional<T>> subject;",
                        WITH_RESOURCE,
                        Some("B"),
                    ),
                    (
                        "type_param T : I; uniform DescriptorHandle<StructuredBuffer<T>> subject;",
                        WITH_RESOURCE,
                        Some("B"),
                    ),
                    (
                        "type_param T : I; uniform DescriptorHandle<ConstantBuffer<T>> subject;",
                        WITH_RESOURCE,
                        Some("B"),
                    ),
                    (GENERIC_ENTRY, WITH_RESOURCE, Some("B")),
                ] {
                    let program = open_program(target, declaration, other, argument);
                    let text = stored_resource(&program, device_type).expect(declaration);
                    assert!(
                        text.contains("holds a resource of the type `StructuredBuffer"),
                        "{declaration}: {text}"
                    );
                }
            }
        }

        /// Asserts that a parameter with an `Optional` of a type that the link or
        /// the program gives is accepted when that type holds a number, and refused
        /// when it holds a resource and the parameter is `stored`.
        #[track_caller]
        fn assert_optional(declaration: &str, argument: Option<(&str, &str)>, stored: bool) {
            for (target, device_type) in WITH_ADDRESSES {
                let (number, resource) = argument.unzip();
                let program = open_program(target, declaration, DEFINED, number);
                let refused = stored_resource(&program, device_type);
                assert_eq!(refused, None, "{declaration}");
                let program = open_program(target, declaration, WITH_RESOURCE, resource);
                let refused = stored_resource(&program, device_type);
                if stored {
                    let text = refused.expect(declaration);
                    assert!(
                        text.contains("holds a resource of the type `StructuredBuffer"),
                        "{declaration}: {text}"
                    );
                } else {
                    assert_eq!(refused, None, "{declaration}");
                }
            }
        }

        #[test]
        fn an_optional_of_a_linked_type_in_a_buffer_shows_that_type() {
            let declaration = "extern struct E : I; StructuredBuffer<Optional<E>> subject;";
            assert_optional(declaration, None, true);
        }

        #[test]
        fn an_optional_parameter_of_a_linked_type_shows_that_type() {
            let declaration = "extern struct E : I; uniform Optional<E> subject;";
            assert_optional(declaration, None, false);
        }

        #[test]
        fn an_optional_pointer_to_a_linked_type_shows_that_type() {
            let declaration = "extern struct E : I; uniform Optional<E*> subject;";
            assert_optional(declaration, None, true);
            let declaration = "extern struct E : I; StructuredBuffer<Optional<E*>> subject;";
            assert_optional(declaration, None, true);
        }

        const WRONG: &str = ", for which Slang reports a wrong size, so that the shader reads what follows it from another place than reflection shows";

        /// Asserts that the program of [`open_program`] with these arguments is
        /// refused with the words `place` for a value whose size Slang reports
        /// wrongly, and advised to use one `Optional`.
        #[track_caller]
        fn assert_misreported(declaration: &str, argument: Option<&str>, place: &str) {
            assert_advised(declaration, argument, (place, NO_NESTED_OPTIONAL));
        }

        /// Asserts what [`assert_misreported`] does, with `advice` at the end.
        #[track_caller]
        fn assert_advised(
            declaration: &str,
            argument: Option<&str>,
            (place, advice): (&str, &str),
        ) {
            for (target, device_type) in WITH_ADDRESSES {
                let program = open_program(target, declaration, DEFINED, argument);
                let text = stored_resource(&program, device_type).expect(declaration);
                assert!(text.contains(place), "{declaration}: {text}");
                assert!(text.contains(WRONG), "{declaration}: {text}");
                assert!(text.ends_with(advice), "{declaration}: {text}");
            }
        }

        #[test]
        fn an_optional_of_an_optional_is_refused_wherever_it_is() {
            const HOLDS: &str = "through the parameter `subject`, because it holds a value of the type `Optional<Optional<float>>`";
            const FIELD: &str = "through the parameter `subject.o`, because it holds a value of the type `Optional<Optional<float>>`";
            const MEMORY: &str = "through the parameter `subject`, because the element type `W` of its memory holds a value of the type `Optional<Optional<float>>` in the field `o`";
            const ELEMENTS: &str = "through the parameter `subject`, because the elements of its memory have the type `Optional<Optional<float>>`";
            for (declaration, place) in [
                ("uniform Optional<Optional<float>> subject;", HOLDS),
                ("ConstantBuffer<Optional<Optional<float>>> subject;", HOLDS),
                ("ParameterBlock<Optional<Optional<float>>> subject;", HOLDS),
                ("uniform W subject;", FIELD),
                ("ConstantBuffer<W> subject;", FIELD),
                ("ParameterBlock<W> subject;", FIELD),
                ("uniform D subject;", FIELD),
                (
                    "uniform W subject[2];",
                    "through the parameter `subject[0].o`, because it holds a value",
                ),
                (
                    "uniform Optional<Optional<float>> subject[2];",
                    "through the parameter `subject[0]`, because it holds a value",
                ),
                ("uniform Optional<Optional<float>>* subject;", ELEMENTS),
                (
                    "StructuredBuffer<Optional<Optional<float>>> subject;",
                    ELEMENTS,
                ),
                (
                    "uniform DescriptorHandle<StructuredBuffer<Optional<Optional<float>>>> subject;",
                    ELEMENTS,
                ),
                ("uniform W* subject;", MEMORY),
                ("StructuredBuffer<W> subject;", MEMORY),
                ("RWStructuredBuffer<W> subject;", MEMORY),
                (
                    "uniform DescriptorHandle<ConstantBuffer<W>> subject;",
                    MEMORY,
                ),
                (
                    "StructuredBuffer<D> subject;",
                    "the element type `D` of its memory holds a value of the type `Optional<Optional<float>>` in the field `o`",
                ),
                (
                    "[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain(uniform W subject) {}",
                    "through the parameter `subject.o` of the entry point `computeMain`, because it holds",
                ),
            ] {
                let declaration = format!(
                    "struct W {{ Optional<Optional<float>> o; float after; }}; struct D : W {{ float z; }};\n{declaration}"
                );
                assert_misreported(&declaration, None, place);
            }
        }

        #[test]
        fn an_optional_of_an_optional_is_refused_as_a_parameter_of_a_shader_record_only() {
            const NESTED: &str = "Optional<Optional<float>>";
            for stage in ["raygeneration", "miss", "closesthit", "callable"] {
                let payload = format!("inout {NESTED} p");
                let parameters = if stage == "raygeneration" {
                    format!("uniform {NESTED} q")
                } else {
                    assert_eq!(stored_in_stage(stage, &payload), [None, None], "{stage}");
                    format!("{payload}, uniform {NESTED} q")
                };
                for text in stored_in_stage(stage, &parameters) {
                    let text = text.expect(stage);
                    assert!(text.contains("through the parameter `q`"), "{text}");
                    assert!(text.contains(WRONG), "{text}");
                }
            }
        }

        #[test]
        fn an_optional_of_an_optional_is_refused_inside_a_type_that_shows_no_fields() {
            for element in [
                "Conditional<Optional<Optional<float>>, true>",
                "Conditional<Optional<Optional<float>>[2], true>",
                "Conditional<Tuple<uint, Optional<Optional<float>>>, true>",
                "Tuple<uint, Optional<Optional<float>>>",
                "Tuple<uint, Optional<Optional<float>>[2][3]>",
                "Tuple<uint, Tuple<uint, Optional<Optional<float>>>>",
                "Tuple<uint, Conditional<Optional<Optional<float>>, true>>",
                "Tuple<uint, Conditional<Optional<Optional<float>>[2], true>>",
                "Tuple<vector<float, 3>, uint2, Optional<Optional<float>>>",
                "Optional<Tuple<uint, Optional<Optional<float>>>>",
                "Optional<Conditional<Optional<Optional<float>>, true>>",
                "Optional<Optional<Optional<float>>[2]>",
                "Tuple<uint, Optional<Optional<float>>*>",
                "Tuple<uint, StructuredBuffer<Optional<Optional<float>>>*>",
            ] {
                for declaration in [
                    format!("uniform {element} subject;"),
                    format!("StructuredBuffer<{element}> subject;"),
                ] {
                    assert_misreported(&declaration, None, "the type `Optional<Optional<float>>`");
                }
            }
            assert_misreported(
                "uniform Conditional<ConstantBuffer<Optional<Optional<float>>>, true> subject;",
                None,
                "it holds a value of the type `Optional<Optional<float>>`",
            );
        }

        #[test]
        fn an_optional_of_an_optional_is_refused_whatever_its_value_is() {
            for (value, argument) in [
                ("Optional<float>", None),
                ("bool", None),
                ("float3", None),
                ("Empty", None),
                ("Kind", None),
                ("DescriptorHandle<StructuredBuffer<float>>", None),
                ("E", None),
                ("Pair<E>", None),
                ("Conditional<float*, true>", None),
                ("T", Some("Number")),
                ("T", Some("Optional<float>")),
                ("Pair<T>", Some("Number")),
            ] {
                let parameter = argument.map_or("", |_| "type_param T;");
                for holder in [
                    "uniform Subject subject;",
                    "StructuredBuffer<Subject> subject;",
                ] {
                    let declaration = format!(
                        "extern struct E : I; {parameter} struct Empty {{}}; enum Kind {{ One }}; struct Subject {{ Optional<Optional<{value}>> o; }}; {holder}"
                    );
                    assert_misreported(
                        &declaration,
                        argument,
                        "holds a value of the type `Optional<Optional<",
                    );
                }
            }
        }

        #[test]
        fn an_optional_of_an_optional_is_refused_in_a_generic_type_and_behind_an_alias() {
            for declaration in [
                "struct Box<T> { Optional<T> o; float b; }; uniform Box<Optional<uint>> subject;",
                "struct Box<T> { Optional<T> o; float b; }; StructuredBuffer<Box<Optional<uint>>> subject;",
                "typealias Flagged = Optional<uint>; struct W { Optional<Flagged> o; }; StructuredBuffer<W> subject;",
                "typealias Twice = Optional<Optional<uint>>; uniform Twice subject;",
            ] {
                assert_misreported(
                    declaration,
                    None,
                    "a value of the type `Optional<Optional<uint>>`",
                );
            }
        }

        #[test]
        fn an_optional_whose_size_slang_reports_rightly_is_accepted() {
            const TYPES: &str =
                "extern struct Linked = Optional<float>; struct S { Optional<float> a; float b; };
struct Empty {}; struct Box<T> { Optional<T> o; float b; }; interface J { float get(); };
struct Own<T> { T value; }; namespace User { struct Optional<T> { T value; float w; }; }
";
            let parameters = [
                "Optional<float>",
                "Optional<Empty>",
                "Optional<S>",
                "Optional<Optional<float>[2]>",
                "Optional<Tuple<float, Optional<float>>>",
                "Optional<Optional<float*>>",
                "Optional<Optional<Optional<float*>>>",
                "Box<float*>",
                "Box<Optional<float*>>",
                "Tuple<float, Optional<Optional<float*>>, Optional<float>>",
                "Conditional<Optional<Optional<float*>>, true>",
                "Conditional<Optional<Optional<float>>, false>",
                "Optional<Linked>",
                "Optional<Conditional<Optional<float>, true>>",
                "Own<Optional<float>>",
                "User.Optional<User.Optional<float>>",
                "Tuple<float, User.Optional<User.Optional<float>>>",
            ]
            .into_iter()
            .enumerate()
            .map(|(index, element)| {
                let pointer = if element == "Optional<Empty>" {
                    String::new()
                } else {
                    format!("uniform {element}* pointer{index};")
                };
                format!(
                    "uniform {element} direct{index}; ConstantBuffer<{element}> constants{index}; StructuredBuffer<{element}> elements{index}; {pointer}\n"
                )
            })
            .collect::<Vec<_>>()
            .concat();
            let declaration = format!("{TYPES}{parameters}");
            for (target, device_type) in WITH_ADDRESSES {
                let program = open_program(target, &declaration, "", None);
                assert_eq!(stored_resource(&program, device_type), None, "{target:?}");
            }
            for argument in ["Optional<float>", "Number"] {
                for declaration in [
                    "type_param T; uniform Optional<T> subject;",
                    "type_param T; StructuredBuffer<Optional<T>> subject;",
                ] {
                    for (target, device_type) in WITH_ADDRESSES {
                        let program = open_program(target, declaration, "", Some(argument));
                        assert_eq!(
                            stored_resource(&program, device_type),
                            None,
                            "{declaration}"
                        );
                    }
                }
            }
            for (target, device_type) in WITH_ADDRESSES {
                let declaration =
                    "interface J { float get(); }; uniform Optional<Optional<J>> subject;";
                let program = open_program(target, declaration, "", None);
                assert_eq!(stored_resource(&program, device_type), None);
            }
            let declaration = "StructuredBuffer<Optional<Optional<float>>> subject;";
            let program = open_program(CompileTarget::Spirv, declaration, "", None);
            assert_eq!(stored_resource(&program, DeviceType::Vulkan), None);
        }

        #[test]
        fn an_optional_of_a_type_that_stands_for_a_pointer_is_refused() {
            const CONDITIONAL: &str = "Optional<Conditional<Ptr<uint";
            for (types, optional, argument) in [
                ("type_param T;", "Optional<T>", Some("Ptr<uint>")),
                ("type_param T;", "Optional<T>", Some("Ptr<void>")),
                ("type_param T;", "Optional<T>", Some("Optional<Ptr<uint>>")),
                ("extern struct Link = uint*;", "Optional<Link>", None),
                (
                    "extern struct Link = Optional<uint*>;",
                    "Optional<Link>",
                    None,
                ),
                ("", "Optional<Conditional<uint*, true>>", None),
            ] {
                let named = if types.is_empty() {
                    CONDITIONAL
                } else {
                    optional
                };
                for (subject, place) in [
                    (
                        format!("uniform {optional} subject;"),
                        "it holds a value of the type",
                    ),
                    (
                        format!("ConstantBuffer<{optional}> subject;"),
                        "it holds a value of the type",
                    ),
                    (
                        format!("StructuredBuffer<{optional}> subject;"),
                        "the elements of its memory have the type",
                    ),
                    (
                        format!("struct W {{ {optional} o; float after; }}; uniform W* subject;"),
                        "the element type `W` of its memory holds a value of the type",
                    ),
                    (
                        format!("StructuredBuffer<Tuple<float, {optional}>> subject;"),
                        "of its memory holds a value of the type",
                    ),
                    (
                        format!("uniform Optional<{optional}> subject;"),
                        "it holds a value of the type",
                    ),
                ] {
                    let declaration = format!("{types} {subject}");
                    let (named, advice) = if subject.starts_with("uniform Optional<Optional<") {
                        (format!("Optional<{named}"), NO_NESTED_OPTIONAL)
                    } else {
                        (named.to_owned(), NO_STAND_IN_POINTER)
                    };
                    let place = format!("{place} `{named}");
                    assert_advised(&declaration, argument, (&place, advice));
                }
            }
        }

        #[test]
        fn an_optional_of_a_type_that_holds_a_pointer_is_accepted() {
            const TYPES: &str = "extern struct Linked = Tuple<uint*, bool>; struct P { uint* p; }; struct Box<T> { Optional<T> o; float b; };
[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() {}
";
            for (types, optional, argument) in [
                ("type_param T;", "Optional<T>", Some("P")),
                ("type_param T;", "Optional<T>", Some("Ptr<uint>[2]")),
                (
                    "type_param T;",
                    "Optional<T>",
                    Some("Tuple<Ptr<uint>, bool>"),
                ),
                ("type_param T;", "T", Some("Ptr<uint>")),
                ("type_param T;", "T", Some("Optional<Ptr<uint>>")),
                ("", "Optional<Linked>", None),
                ("", "Optional<uint*>", None),
                ("", "Box<uint*>", None),
                ("", "Tuple<uint*, bool>", None),
                (
                    "",
                    "Tuple<float, Tuple<uint*, bool>, Optional<uint*>>",
                    None,
                ),
                (
                    "",
                    "Optional<DescriptorHandle<ConstantBuffer<float4>>>",
                    None,
                ),
            ] {
                let declaration = format!(
                    "{TYPES}{types} uniform {optional} direct; StructuredBuffer<{optional}> elements;"
                );
                for (target, device_type) in WITH_ADDRESSES {
                    let program = open_program(target, &declaration, "", argument);
                    assert_eq!(
                        stored_resource(&program, device_type),
                        None,
                        "{optional} with {argument:?}"
                    );
                }
            }
        }

        const CUDA: [(CompileTarget, DeviceType); 2] = [WITH_ADDRESSES[1], WITH_ADDRESSES[2]];

        /// Returns the message of the refusal of a compute kernel with the parameters
        /// `parameters` of its own after the declarations `types`.
        fn stored_in_kernel(
            (target, device_type): (CompileTarget, DeviceType),
            types: &str,
            parameters: &str,
        ) -> Option<String> {
            let source = format!(
                "{types}\n[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain({parameters}) {{}}"
            );
            stored_resource(&link_with(Target::new(target), &source, ""), device_type)
        }

        /// The vectors and matrices of `number` whose alignment CUDA code lowers,
        /// where `sizes` are the lengths of the vectors that it lowers.
        fn lowered(number: &str, sizes: &[usize]) -> Vec<String> {
            let mut types: Vec<_> = sizes
                .iter()
                .map(|size| format!("vector<{number}, {size}>"))
                .collect();
            for size in sizes {
                for count in 2..=4 {
                    types.push(format!("row_major matrix<{number}, {count}, {size}>"));
                    types.push(format!("column_major matrix<{number}, {size}, {count}>"));
                }
            }
            types
        }

        #[test]
        fn a_value_behind_a_vector_of_small_floats_is_refused_on_cuda() {
            let types = [
                lowered("BFloat16", &[4]),
                lowered("FloatE4M3", &[2, 4]),
                lowered("FloatE5M2", &[2, 4]),
            ];
            for ty in types.concat() {
                let declaration =
                    format!("struct V {{ uint8_t p; {ty} a; uint8_t b; }}; uniform V subject;");
                let text = stored_in(CUDA[0], &declaration).unwrap_or_else(|| panic!("{ty}"));
                assert!(text.contains("the parameter `subject.a`"), "{ty}: {text}");
                assert!(text.contains("aligns the type"), "{ty}: {text}");
                assert!(text.ends_with(NO_SMALL_FLOATS), "{ty}: {text}");
                assert_eq!(stored_in(WITH_ADDRESSES[0], &declaration), None, "{ty}");
            }
        }

        #[test]
        fn a_moved_value_is_refused_wherever_it_is_on_cuda() {
            const TYPES: &str = "typealias Small = vector<BFloat16, 4>; struct V { Small a; uint8_t b; }; struct W { V v; uint8_t c; };
struct M { uint8_t b; Small a; }; struct D : V { uint8_t d; };
";
            for (declaration, parameter, place) in [
                ("uniform W subject;", "`subject.c`", "it from"),
                ("uniform D subject;", "`subject.d`", "it from"),
                ("uniform V subject[2];", "`subject[1]`", "it from"),
                ("uniform M subject[2];", "`subject[0].a`", "it from"),
                (
                    "uniform Small subject; uniform uint8_t c; uniform M last;",
                    "`last.a`",
                    "it from",
                ),
                ("ConstantBuffer<M> subject;", "`subject.a`", "it from"),
                ("ParameterBlock<W> subject;", "`subject.c`", "it from"),
                ("uniform Optional<M> subject;", "`subject.0.a`", "it from"),
                (
                    "uniform Tuple<uint8_t, Small> subject;",
                    "`subject.1`",
                    "it from",
                ),
                (
                    "StructuredBuffer<M> subject;",
                    "`subject`",
                    "the field `a` of the element type `M`",
                ),
                (
                    "RWStructuredBuffer<W> subject;",
                    "`subject`",
                    "the field `c` of the element type `W`",
                ),
                (
                    "uniform DescriptorHandle<StructuredBuffer<M>> subject;",
                    "`subject`",
                    "the field `a` of the element type `M`",
                ),
                (
                    "uniform DescriptorHandle<ConstantBuffer<M>> subject;",
                    "`subject`",
                    "the field `a` of the element type `M`",
                ),
                (
                    "StructuredBuffer<V> subject;",
                    "`subject`",
                    "the elements of the type `V`",
                ),
            ] {
                for device in CUDA {
                    let text = stored_in(device, &format!("{TYPES}{declaration}"))
                        .unwrap_or_else(|| panic!("{declaration}"));
                    let parameter = format!("through the parameter {parameter}, because");
                    assert!(text.contains(&parameter), "{declaration}: {text}");
                    let place = format!("CUDA reads {place}");
                    assert!(text.contains(&place), "{declaration}: {text}");
                    assert!(text.ends_with(NO_SMALL_FLOATS), "{declaration}: {text}");
                }
            }
            for stage in ["compute", "raygeneration"] {
                let source = format!(
                    "{TYPES}[shader(\"{stage}\")][numthreads(1, 1, 1)] void computeMain(uniform M m) {{}}"
                );
                let program = link_with(Target::new(CompileTarget::CudaSource), &source, "");
                let text = stored_resource(&program, DeviceType::Cuda).expect(stage);
                assert!(text.contains("`m.a` of the entry point"), "{stage}: {text}");
            }
        }

        const FLOAT2: &str = "aligns the type `vector<float,2>` to 8 bytes, but Slang to 4, and";
        const FLOAT4: &str = "aligns the type `vector<float,4>` to 16 bytes, but Slang to 4, and";
        const BOOL: &str = "stores the type `bool` in 1 byte, but Slang reports 4, and";
        const HALF3: &str = "stores the type `vector<half,3>` in 8 bytes, but Slang reports 6, and";

        /// Structures that the tests of pointers use as fields.
        const PARTS: &str = "enum E { A, B }; struct Tail { float x; uint8_t y; }; struct Wide { float* x; uint y; }; struct Two { float2 x; float y; };
struct Mesh { float* vertices; uint count; uint padding; };
";

        /// Returns the refusal of a pointer to `struct Row { fields };`.
        fn row_refusal(device: (CompileTarget, DeviceType), fields: &str) -> Option<String> {
            let row = format!("{PARTS}struct Row {{ {fields} }}; uniform Row* subject;");
            stored_in(device, &row)
        }

        #[test]
        fn a_pointer_to_fields_that_cuda_code_reads_from_other_places_is_refused() {
            for (fields, field, words) in [
                ("float r; float4 c;", "c", FLOAT4),
                ("uint id; float2 uv;", "uv", FLOAT2),
                ("float3 position; float2 uv; float3 normal;", "uv", FLOAT2),
                (
                    "float a; double2 b;",
                    "b",
                    "aligns the type `vector<double,2>` to 16 bytes, but Slang to 8",
                ),
                ("float3 a; double b; float4 c;", "c", FLOAT4),
                ("float3 a[2]; float4 b;", "b", FLOAT4),
                (
                    "uint8_t p; half2 a;",
                    "a",
                    "aligns the type `vector<half,2>` to 4 bytes, but Slang to 2",
                ),
                (
                    "uint8_t p; int8_t4 a;",
                    "a",
                    "aligns the type `vector<int8_t,4>` to 4 bytes, but Slang to 1",
                ),
                ("uint n; Two pairs[2];", "pairs[1]", FLOAT2),
                ("Two v[2];", "v[1]", FLOAT2),
                ("Two v; float b;", "b", FLOAT2),
                (
                    "float f; row_major float3x4 m;",
                    "m",
                    "RowMajor>` to 16 bytes, but Slang to 4",
                ),
                (
                    "Tail tail; uint8_t m;",
                    "m",
                    "stores the type `Tail` in 8 bytes, but Slang reports 5",
                ),
                (
                    "Wide i[2]; uint m;",
                    "m",
                    "stores the type `Wide` in 16 bytes, but Slang reports 12",
                ),
                ("Tuple<float, float2> t; float b;", "t.1", NO_TUPLE),
                ("Optional<uint8_t> o; uint8_t b;", "o.1", NO_TUPLE),
                ("bool a; bool b;", "b", BOOL),
                (
                    "bool4 a; float b;",
                    "b",
                    "stores the type `vector<bool,4>` in 4 bytes, but Slang reports 16",
                ),
                ("half3 a; half b;", "b", HALF3),
            ] {
                let text = row_refusal(CUDA[0], fields).expect(fields);
                let place = format!("reads the field `{field}` of the element type `Row`");
                assert!(text.contains(&place), "{fields}: {text}");
                assert!(text.contains(words), "{fields}: {text}");
            }
        }

        #[test]
        fn a_pointer_to_elements_that_cuda_code_reads_from_other_places_is_refused() {
            for (fields, words) in [
                ("float4 c; float r;", FLOAT4),
                ("float2 uv; float w;", FLOAT2),
                (
                    "float4x4 m; uint id;",
                    "aligns the type `matrix<float,4,4>` to 16 bytes, but Slang to 4",
                ),
                ("row_major float3x4 m; uint id;", NO_GAPS),
                ("column_major float4x3 m; uint id;", NO_GAPS),
                ("float2 a[4]; uint n;", FLOAT2),
                ("double4 a; double b;", NO_GAPS),
                ("half3 a;", HALF3),
                ("bool a;", BOOL),
            ] {
                let text = row_refusal(CUDA[0], fields).expect(fields);
                assert!(
                    text.contains("reads the elements of the type `Row`"),
                    "{text}"
                );
                assert!(text.contains(words), "{fields}: {text}");
            }
        }

        #[test]
        fn a_pointer_to_a_value_of_another_size_is_refused_with_a_type_that_agrees() {
            for (element, name, words, rights) in [
                ("bool", "bool", BOOL, ["uint8_t", "uint"]),
                (
                    "bool4",
                    "vector<bool,4>",
                    "stores the type `vector<bool,4>` in 4 bytes, but Slang reports 16, and",
                    ["uint8_t4", "uint4"],
                ),
                ("half3", "vector<half,3>", HALF3, ["half4", "half"]),
            ] {
                let text = stored_in(CUDA[0], &format!("uniform {element}* subject;"));
                let text = text.expect(element);
                let place = format!("reads the elements of the type `{name}`");
                assert!(text.contains(&place), "{element}: {text}");
                assert!(text.contains(words), "{element}: {text}");
                assert!(text.ends_with("in its place"), "{element}: {text}");
                for right in rights {
                    let declaration = format!("uniform {right}* subject;");
                    assert_eq!(stored_in(CUDA[0], &declaration), None, "{right}");
                }
            }
        }

        #[test]
        fn a_handle_behind_a_pointer_that_slang_gives_no_bytes_is_refused() {
            for (resource, on_cuda, on_cpu) in [
                ("StructuredBuffer<float>", 16, 16),
                ("RWStructuredBuffer<float>", 16, 16),
                ("AppendStructuredBuffer<float>", 32, 32),
                ("ConsumeStructuredBuffer<float>", 32, 32),
                ("ByteAddressBuffer", 16, 16),
                ("RWByteAddressBuffer", 16, 16),
                ("Buffer<float>", 8, 16),
                ("RWBuffer<float>", 8, 16),
                ("Texture2D<float4>", 8, 8),
                ("RWTexture2D<float4>", 8, 8),
                ("Sampler2D", 8, 8),
                ("SamplerState", 8, 8),
                ("RaytracingAccelerationStructure", 8, 8),
                ("ConstantBuffer<Tail>", 8, 8),
            ] {
                let fields = format!("uint8_t p; DescriptorHandle<{resource}> h; uint8_t b;");
                for (device, bytes) in [(CUDA[0], on_cuda), (CPU, on_cpu)] {
                    let text = row_refusal(device, &fields).expect(resource);
                    assert!(
                        text.contains("reads the field `h` of the element"),
                        "{text}"
                    );
                    let words = format!("in {bytes} bytes, but Slang reports 0");
                    assert!(text.contains(&words), "{resource}: {text}");
                    let is_wrong_in_a_buffer = bytes == 32 || bytes != on_cuda;
                    if is_wrong_in_a_buffer {
                        assert!(
                            text.ends_with("so use a handle to a `StructuredBuffer` or an `RWStructuredBuffer` in its place, and pass the handles in a `StructuredBuffer`"),
                            "{text}"
                        );
                        continue;
                    }
                    assert!(
                        text.ends_with("so pass the handles in a `StructuredBuffer` instead"),
                        "{text}"
                    );
                    let buffer =
                        format!("{PARTS}struct Row {{ {fields} }}; StructuredBuffer<Row> subject;");
                    assert_eq!(stored_in(device, &buffer), None, "{resource}");
                }
            }
        }

        #[test]
        fn a_pointer_to_a_matrix_whose_counts_the_link_gives_is_compared_by_its_size() {
            let refused = |columns: &str, declaration: &str| {
                let constants = format!(
                    "export public static const int R = 3; export public static const int C = {columns};"
                );
                let source = format!(
                    "extern static const int R; extern static const int C; {declaration}\n[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() {{}}"
                );
                let program =
                    link_with(Target::new(CompileTarget::CudaSource), &source, &constants);
                stored_resource(&program, DeviceType::Cuda)
            };
            let row =
                "struct Row { float x; row_major matrix<float, R, C> m; }; uniform Row* subject;";
            assert_eq!(refused("3", row), None);
            assert_eq!(refused("4", "uniform matrix<float, R, C>* subject;"), None);
            let node = "struct Node { vector<bool, C> v; matrix<bool, R, C> m; Node* next; }; StructuredBuffer<Node> subject;";
            for columns in ["2", "3", "4"] {
                assert_eq!(refused(columns, node), None, "{columns}");
            }
            let text = refused("4", row).expect("the matrix starts at another place");
            assert!(
                text.contains("reads the field `m` of the element"),
                "{text}"
            );
            assert!(text.contains("to 16 bytes, but Slang to 4"), "{text}");
        }

        #[test]
        fn a_value_between_two_bytes_behind_a_pointer_is_compared_with_cuda_code() {
            const TYPES: &str =
                "struct Narrow { uint a; uint8_t b; }; struct Long { float4 a; uint8_t b; };
struct Rows { column_major float3x4 m; }; struct Columns { column_major half4x3 m; };
struct Derived : Narrow { uint8_t d; }; enum Kind { A, B }; enum Small : uint8_t { C, D };
struct Nothing {};";
            let refused = |ty: &str| {
                let item =
                    format!("struct Item {{ uint8_t before; {ty} value; uint8_t behind; }};");
                let declaration = format!("{TYPES} {item} uniform Item* subject;");
                stored_in(CUDA[0], &declaration).is_some()
            };
            for ty in [
                "float2",
                "float4",
                "half3",
                "half3[2]",
                "float2[2][3]",
                "float4[2]",
                "float2x2",
                "float3x4",
                "Columns",
                "Conditional<float4, true>",
                "Optional<uint8_t>",
                "Optional<double>",
                "Optional<float4>",
                "Tuple<uint8_t, float2>",
                "bool",
                "bool[3]",
                "Narrow",
                "Narrow[2]",
                "Long",
                "Derived",
            ] {
                assert!(refused(ty), "{ty}");
            }
            for ty in [
                "float",
                "half",
                "uint16_t",
                "int64_t",
                "float1",
                "float3",
                "float3[2]",
                "Rows",
                "vector<BFloat16, 4>[2]",
                "Optional<float>",
                "Optional<Narrow>",
                "Tuple<float, bool>",
                "float4*",
                "Kind",
                "Small",
                "Nothing",
            ] {
                assert!(!refused(ty), "{ty}");
            }
        }

        #[test]
        fn a_pointer_with_another_layout_is_refused_wherever_it_is() {
            for holder in [
                "struct Holds { uint n; Row* s; }; uniform Holds subject;",
                "struct Holds { Row* s; }; StructuredBuffer<Holds> subject;",
                "struct Holds { Row* s; }; ParameterBlock<Holds> subject;",
                "uniform Optional<Row*> subject;",
                "struct Link { Link* next; uint n; }; struct Holds { Link* l; Row* s; }; uniform Holds* subject;",
                "uniform Row* subject[2];",
            ] {
                let declaration = format!("struct Row {{ bool a; bool b; }}; {holder}");
                for device in WITH_ADDRESSES {
                    let text = stored_in(device, &declaration).expect(holder);
                    assert!(text.ends_with("in its place"), "{holder}: {text}");
                }
            }
        }

        /// The CPU device with the target of its code.
        const CPU: (CompileTarget, DeviceType) = WITH_ADDRESSES[0];

        #[test]
        fn a_pointer_to_values_that_cpu_code_reads_from_other_places_is_refused() {
            const INSTANCE: &str = "stores the type `Wide` in 16 bytes, but Slang reports 12, and";
            for (fields, place, words) in [
                ("bool a; bool b;", "the field `b`", BOOL),
                (
                    "Wide mesh; uint material;",
                    "the field `material`",
                    INSTANCE,
                ),
                ("Wide i[2]; uint m;", "the field `m`", INSTANCE),
                (
                    "Tail t; uint8_t c;",
                    "the field `c`",
                    "stores the type `Tail` in 8 bytes, but Slang reports 5, and",
                ),
                (
                    "bool4 a; float b;",
                    "the field `b`",
                    "stores the type `vector<bool,4>` in 4 bytes, but Slang reports 16, and",
                ),
                ("bool a[3]; float b;", "the field `a[1]`", BOOL),
                (
                    "Optional<uint8_t> o; uint8_t b;",
                    "the field `o.1`",
                    NO_TUPLE,
                ),
                ("Tuple<bool, bool> t; float b;", "the field `t.1`", NO_TUPLE),
                ("bool a;", "the elements", BOOL),
                ("float a; bool b[4];", "the field `b[1]`", BOOL),
            ] {
                let text = row_refusal(CPU, fields).expect(fields);
                let place = format!("the code for the CPU reads {place} of the ");
                assert!(text.contains(&place), "{fields}: {text}");
                assert!(text.contains(words), "{fields}: {text}");
            }
            for ty in ["bool", "bool2", "bool2x2"] {
                let text = stored_in(CPU, &format!("uniform {ty}* subject;")).expect(ty);
                assert!(
                    text.ends_with("use a `uint8_t` or a `uint` in its place"),
                    "{ty}: {text}"
                );
            }
        }

        #[test]
        fn a_value_between_two_bytes_behind_a_pointer_is_compared_with_cpu_code() {
            let refused = |ty: &str| {
                let fields = format!("uint8_t before; {ty} value; uint8_t behind;");
                row_refusal(CPU, &fields).is_some()
            };
            for ty in [
                "bool",
                "bool2",
                "bool3[2]",
                "row_major bool2x3",
                "column_major bool4x3",
                "Tail",
                "Tail[2]",
                "Wide",
                "Optional<uint8_t>",
                "Optional<double>",
                "Tuple<uint, uint8_t>",
                "Conditional<bool, true>",
            ] {
                assert!(refused(ty), "{ty}");
            }
            for number in [
                "int8_t", "uint16_t", "int", "uint64_t", "half", "float", "double",
            ] {
                for ty in [
                    number.to_owned(),
                    format!("vector<{number}, 1>"),
                    format!("vector<{number}, 2>"),
                    format!("vector<{number}, 3>"),
                    format!("vector<{number}, 4>[2]"),
                    format!("row_major matrix<{number}, 2, 3>"),
                    format!("column_major matrix<{number}, 4, 3>"),
                    format!("matrix<{number}, 4, 4>[2]"),
                ] {
                    assert!(!refused(&ty), "{ty}");
                }
            }
            for ty in [
                "E",
                "float4*",
                "Two[1][2]",
                "Optional<float>",
                "Mesh",
                "Mesh[2]",
                "Conditional<float4, true>",
            ] {
                assert!(!refused(ty), "{ty}");
            }
        }

        #[test]
        fn a_pointer_to_values_at_the_reported_places_is_accepted() {
            let padded = [
                "float r; float3 pad; float4 c;",
                "float4 c; float r; float3 pad;",
                "uint id; uint pad; float2 uv;",
                "float2 uv; float w; float pad;",
                "float4x4 m; uint id; uint3 pad;",
                "row_major float3x4 m; uint id; uint3 pad;",
                "float2 a[4]; uint n; uint pad;",
                "half2 a; half b; half pad;",
            ];
            let as_reported = [
                "float4 a; float4 b;",
                "float3 position; float3 normal; float2 uv;",
                "float3 o; float t0; float3 d; float t1;",
                "float4x4 m;",
                "row_major float3x4 m;",
                "row_major float3x3 m; uint id;",
                "column_major float3x4 m; uint id;",
                "float* p; uint n;",
                "uint n; float* p;",
                "double d; float f;",
                "bool a; float b;",
                "bool a; uint b; bool c; uint d;",
                "half4 a; half4 b;",
                "half3 a; uint b;",
                "half a; half b; half c;",
                "float a[4]; uint n;",
                "vector<BFloat16, 4> a; uint8_t b;",
                "uint8_t p; vector<FloatE4M3, 4> a; uint8_t b;",
                "E e; uint x; float2 y;",
                "float3 a[2]; float b;",
                "float2 a; Wide i;",
                "Tail u; float m;",
                "Optional<float3> o; float b;",
                "Tuple<uint, float3> t; float b;",
                "Mesh mesh; uint material;",
                "Mesh meshes[2]; uint material;",
            ];
            let alone = [
                "float",
                "float2",
                "float3",
                "float4",
                "uint2",
                "half4",
                "float4x4",
                "void",
                "float4[2]",
            ];
            let rows = padded.into_iter().chain(as_reported).enumerate();
            let rows = rows.map(|(index, fields)| {
                format!("struct S{index} {{ {fields} }}; uniform S{index}* s{index};\n")
            });
            let values = alone.into_iter().enumerate();
            let values = values.map(|(index, ty)| format!("uniform Ptr<{ty}> p{index};\n"));
            let declaration = rows.chain(values).collect::<Vec<_>>().concat();
            for device in WITH_ADDRESSES {
                assert_eq!(stored_in(device, &format!("{PARTS}{declaration}")), None);
            }
        }

        #[test]
        fn small_floats_that_move_no_value_are_accepted() {
            const TYPES: &str = "typealias Small = vector<BFloat16, 4>; struct V { Small a; uint8_t b; };
struct E { Small a; float2 b; }; struct T { float2 a; Small b; }; struct P { V* v; }; struct N { uint8_t a; BFloat16 b[4]; FloatE4M3 c[4]; uint8_t d; };
";
            let kept = ["BFloat16", "FloatE4M3", "FloatE5M2"]
                .into_iter()
                .flat_map(|number| {
                    let two = if number == "BFloat16" { "2" } else { "3" };
                    [
                        number.to_owned(),
                        format!("vector<{number}, 1>"),
                        format!("vector<{number}, 3>"),
                        format!("vector<{number}, {two}>"),
                        format!("row_major matrix<{number}, 2, 3>"),
                        format!("row_major matrix<{number}, 4, {two}>"),
                        format!("column_major matrix<{number}, 3, 4>"),
                        format!("column_major matrix<{number}, {two}, 4>"),
                    ]
                })
                .enumerate()
                .map(|(index, ty)| {
                    format!("struct K{index} {{ uint8_t p; {ty} a; uint8_t b; }}; uniform K{index} k{index}; StructuredBuffer<K{index}> s{index};\n")
                })
                .collect::<Vec<_>>()
                .concat();
            let declaration = format!(
                "{TYPES}{kept}uniform Small only; StructuredBuffer<Small> elements; uniform Small* pointer; uniform Small items[3];
uniform V alone; ConstantBuffer<V> constants; ParameterBlock<V> block; uniform V* values; StructuredBuffer<P> pointers; StructuredBuffer<E> even; StructuredBuffer<T> two; StructuredBuffer<N> numbers;"
            );
            for device in WITH_ADDRESSES {
                assert_eq!(stored_in(device, &declaration), None);
            }
        }

        #[test]
        fn a_matrix_by_columns_that_moves_a_value_of_a_kernel_is_refused_on_cuda() {
            const NUMBERS: [&str; 8] = [
                "float", "half", "double", "bool", "int8_t", "uint16_t", "int", "uint64_t",
            ];
            let mut kept = Vec::new();
            for number in NUMBERS {
                for (rows, columns) in
                    (2..=4).flat_map(|rows| (2..=4).map(move |size| (rows, size)))
                {
                    let ty = format!("matrix<{number}, {rows}, {columns}>");
                    let pair = (rows.min(columns), rows.max(columns));
                    let right = rows == columns
                        || pair == (2, 4) && matches!(number, "half" | "double" | "uint64_t");
                    let parameters = format!(
                        "uniform uint8_t p, uniform column_major {ty} a, uniform uint8_t b"
                    );
                    let refused = stored_in_kernel(CUDA[0], "", &parameters);
                    if right {
                        assert_eq!(refused, None, "{ty}");
                    } else {
                        let text = refused.unwrap_or_else(|| panic!("{ty}"));
                        assert!(
                            text.contains("stores the `column_major` matrix"),
                            "{ty}: {text}"
                        );
                        assert!(text.ends_with(NO_COLUMNS), "{ty}: {text}");
                    }
                    let index = kept.len();
                    kept.push(format!("struct K{index} {{ uint8_t p; column_major {ty} a; uint8_t b; }}; uniform K{index} k{index}; StructuredBuffer<K{index}> s{index};\n"));
                    kept.push(format!("struct K{0} {{ uint8_t p; row_major {ty} a; uint8_t b; }}; uniform K{0} k{0};\n", index + 1));
                }
            }
            for device in WITH_ADDRESSES {
                assert_eq!(stored_in(device, &kept.concat()), None);
            }
        }

        #[test]
        fn a_matrix_by_columns_is_refused_only_among_the_parameters_of_a_kernel() {
            const TYPES: &str = "struct C { uint8_t p; column_major float3x4 a; uint8_t b; }; struct R { uint8_t p; row_major float3x4 a; uint8_t b; };
struct F { column_major float3x4 a; };
";
            for (parameters, name) in [
                ("uniform C subject", "`subject.a`"),
                ("uniform Optional<C> subject", "`subject.0.a`"),
                ("uniform C subject[2]", "`subject[0].a`"),
                (
                    "uniform float x, uniform column_major float4x3 subject",
                    "`subject`",
                ),
            ] {
                for device in CUDA {
                    let text = stored_in_kernel(device, TYPES, parameters)
                        .unwrap_or_else(|| panic!("{parameters}"));
                    let name = format!("{name} of the entry point `computeMain`, because");
                    assert!(text.contains(&name), "{parameters}: {text}");
                    assert!(text.ends_with(NO_COLUMNS), "{parameters}: {text}");
                }
                assert_eq!(stored_in_kernel(WITH_ADDRESSES[0], TYPES, parameters), None);
            }
            for parameters in [
                "uniform F subject",
                "uniform column_major float4x3 a, uniform float subject",
                "uniform float x, uniform column_major float4x3 subject[2], uniform float y",
                "uniform R subject",
                "uniform C* subject",
                "uniform ConstantBuffer<C> subject",
                "uniform StructuredBuffer<C> subject",
            ] {
                for device in CUDA {
                    assert_eq!(
                        stored_in_kernel(device, TYPES, parameters),
                        None,
                        "{parameters}"
                    );
                }
            }
            let source = format!(
                "{TYPES}[shader(\"raygeneration\")] void computeMain(uniform C subject) {{}}"
            );
            let program = link_with(Target::new(CompileTarget::CudaSource), &source, "");
            assert_eq!(stored_resource(&program, DeviceType::Cuda), None);
        }

        #[test]
        fn a_matrix_by_columns_as_the_default_of_the_session_is_refused_in_a_kernel() {
            let refused = |device_type, parameters: &str| {
                let source = format!(
                    "struct C {{ uint8_t p; float3x4 a; uint8_t b; }}; uniform C global;
[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain({parameters}) {{}}"
                );
                let target = match device_type {
                    DeviceType::Cuda => CompileTarget::CudaSource,
                    _ => CompileTarget::ShaderHostCallable,
                };
                let program = link_in(
                    MatrixLayoutMode::ColumnMajor,
                    Target::new(target),
                    &source,
                    "",
                );
                stored_resource(&program, device_type)
            };
            for (parameters, name) in [
                ("uniform C subject", "`subject.a`"),
                ("uniform float x, uniform float4x3 subject[2]", "`subject`"),
                ("uniform matrix<half, 3, 4> subject[2]", "`subject[1]`"),
            ] {
                let text = refused(DeviceType::Cuda, parameters).expect(parameters);
                let name = format!("{name} of the entry point");
                assert!(text.contains(&name), "{parameters}: {text}");
                assert!(text.ends_with(NO_COLUMNS), "{parameters}: {text}");
                assert_eq!(refused(DeviceType::Cpu, parameters), None, "{parameters}");
            }
            let by_rows = "uniform float x, uniform row_major float4x3 subject";
            assert_eq!(refused(DeviceType::Cuda, by_rows), None);
        }

        #[test]
        fn a_matrix_whose_counts_the_link_gives_is_refused_without_a_call_that_aborts() {
            const TYPES: &str = "extern static const int R; extern static const int C;";
            let program = |parameters: &str, globals: &str| {
                let source = format!(
                    "{TYPES}{globals}\n[shader(\"compute\")][numthreads(1, 1, 1)] void computeMain({parameters}) {{}}"
                );
                let constants =
                    "export public static const int R = 3; export public static const int C = 4;";
                link_with(Target::new(CompileTarget::CudaSource), &source, constants)
            };
            let kernel = program(
                "uniform uint8_t p, uniform column_major matrix<float, R, C> a",
                "",
            );
            let text = stored_resource(&kernel, DeviceType::Cuda).expect("it is refused");
            assert!(text.ends_with(NO_COLUMNS), "{text}");
            let globals = "struct V { uint8_t p; vector<BFloat16, C> a; }; uniform V subject;";
            let text =
                stored_resource(&program("", globals), DeviceType::Cuda).expect("it is refused");
            assert!(text.contains("`subject.a`"), "{text}");
            let globals = "struct V { uint8_t p; matrix<float, R, C> a; vector<BFloat16, R> b; }; uniform V subject;";
            assert_eq!(
                stored_resource(&program("", globals), DeviceType::Cuda),
                None
            );
        }

        #[test]
        fn an_optional_in_a_tuple_behind_more_than_eight_links_is_refused() {
            let chain = |links: usize, part: &str| {
                let types = (1..links)
                    .map(|index| format!("struct N{index} {{ N{}* next; }};\n", index - 1))
                    .collect::<Vec<_>>()
                    .concat();
                format!(
                    "struct N0 {{ Tuple<float, {part}> both; }};\n{types}uniform N{}* subject;",
                    links - 1
                )
            };
            for device in WITH_ADDRESSES {
                let refused = |links, part| stored_in(device, &chain(links, part));
                assert_eq!(refused(8, "Optional<float>"), None);
                assert_eq!(refused(9, "float3"), None);
                assert_eq!(refused(9, "float3[2]"), None);
                let text = refused(8, "Optional<Optional<float>>").expect("it is refused");
                assert!(text.contains("reports a wrong size"), "{text}");
                for part in [
                    "Optional<Optional<float>>",
                    "Optional<Optional<float>>[2]",
                    "Optional<float>",
                ] {
                    let text = refused(9, part).expect("the crate does not read the name");
                    assert!(text.contains("behind more than 8 links"), "{part}: {text}");
                }
            }
        }

        #[test]
        fn a_number_in_a_structure_that_leads_to_itself_is_at_the_reported_place() {
            let types = [
                "bool",
                "bool2",
                "bool3",
                "bool4",
                "bool[2]",
                "bool2[3]",
                "matrix<bool, 2, 2>",
                "column_major bool4x3",
                "Truth",
                "half3",
                "half3[2]",
                "row_major half4x3",
                "column_major half4x3",
                "column_major half3x4",
                "row_major half2x3",
                "column_major half2x3",
                "column_major half3x2",
                "float2",
                "float4",
                "float3x3",
                "column_major float4x3",
                "double2",
            ];
            for holder in [
                "StructuredBuffer",
                "ConstantBuffer",
                "ParameterBlock",
                "uniform",
            ] {
                let mut declaration = "enum Truth : bool { No, Yes };\n".to_owned();
                for (index, ty) in types.into_iter().enumerate() {
                    let node = format!("Node{index}");
                    let back = format!("Back{index}");
                    let parameter = |ty: &str, name: &str| match holder {
                        "uniform" => format!("uniform {ty} {name}{index};\n"),
                        _ => format!("{holder}<{ty}> {name}{index};\n"),
                    };
                    declaration.extend([
                        format!("struct {node} {{ {ty} value; {node}* next; }};\n"),
                        format!("struct {back} {{ Forth{index}* forth; {ty} last; }};\n"),
                        format!("struct Forth{index} {{ float first; {back}* back; }};\n"),
                        parameter(&node, "node"),
                        parameter(&back, "back"),
                    ]);
                }
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, &declaration), None, "{holder}");
                }
            }
        }

        #[test]
        fn the_order_of_the_parameters_does_not_hide_a_second_layout_of_a_type() {
            for (types, first, second, field) in [
                (
                    "struct Node { float g; Link l; }; struct Link { Node* next; };",
                    "uniform Node o;",
                    "uniform Link p;",
                    "reads the field `l` of the element type `Node`",
                ),
                (
                    "struct In { float* q; float f; }; struct Node { In i; float g; Node* next; };",
                    "uniform Node o;",
                    "uniform Node* p;",
                    "reads the field `g` of the element type `Node`",
                ),
                (
                    "struct Node { bool a; bool b; Node* next; };",
                    "StructuredBuffer<Node> o;",
                    "uniform Node* p;",
                    "reads the field `b` of the element type `Node`",
                ),
                (
                    "struct Node { float g; Link l; }; struct Link { Node* next; };",
                    "uniform Node o;",
                    "uniform Link p[2];",
                    "reads the field `l` of the element type `Node`",
                ),
                (
                    "struct Node { float g; Link l; }; struct Link { Node* next; };",
                    "uniform Node o;",
                    "ParameterBlock<Link> p;",
                    "reads the field `l` of the element type `Node`",
                ),
                (
                    "struct Node { float g; Link l; }; struct Link { Node* next; };",
                    "uniform Node o;",
                    "StructuredBuffer<Optional<Link>> p;",
                    "reads the field `l` of the element type `Node`",
                ),
                (
                    "struct Inner { float* a; uint b; }; struct Node { Inner inner; uint c; Link l; }; struct Link { Node* next; };",
                    "StructuredBuffer<Node> o;",
                    "StructuredBuffer<Link> p;",
                    "reads the field `c` of the element type `Node`",
                ),
                (
                    "struct Node { bool a; Link l; }; struct Link { bool b; Node* next; };",
                    "StructuredBuffer<Node> o;",
                    "StructuredBuffer<Link> p;",
                    "of the element type `Node`",
                ),
                (
                    "struct Node { bool a; bool b; Node* next; }; struct Both { Node o; Node* p; };",
                    "uniform Both both;",
                    "",
                    "reads the field `b` of the element type `Node`",
                ),
                (
                    "struct Node { bool a; bool b; Node* next; }; struct Both { Node* p; Node o; };",
                    "StructuredBuffer<Both> both;",
                    "",
                    "reads the field `b` of the element type `Node`",
                ),
            ] {
                for parameters in [[first, second], [second, first]] {
                    let declaration = format!("{types} {}", parameters.concat());
                    for device in WITH_ADDRESSES {
                        let text = stored_in(device, &declaration).expect(&declaration);
                        assert!(text.contains(field), "{declaration}: {text}");
                    }
                }
            }
            for parameters in [
                "StructuredBuffer<Node> o; uniform Node* p;",
                "uniform Node* p; StructuredBuffer<Node> o;",
            ] {
                let declaration = format!("struct Node {{ bool leaf; Node* next; }}; {parameters}");
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, &declaration), None, "{declaration}");
                }
            }
        }

        #[test]
        fn a_pointee_that_holds_the_structure_around_the_pointer_is_refused() {
            const NODE: &str = "struct Node { float g; Link* l; };";
            for (link, value) in [
                ("struct Link { Node n; double a; };", "the field `a`"),
                ("struct Link { Node n[2]; double a; };", "the field `n[1]`"),
                ("struct Link { Node n[1]; double a; };", "the field `a`"),
                (
                    "struct In { Node n; }; struct Link { In n; double a; };",
                    "the field `a`",
                ),
                ("struct Link { double a; Node n; };", "the field `n`"),
                ("struct Link { float* q; Node n; };", "the field `n`"),
                ("struct Link { Node n; };", "the elements"),
            ] {
                for device in WITH_ADDRESSES {
                    for parameters in [
                        "uniform Node o;",
                        "uniform Link p; uniform Node o;",
                        "uniform Node o; uniform Link p;",
                    ] {
                        let declaration = format!("{link} {NODE} {parameters}");
                        let text = stored_in(device, &declaration).expect(&declaration);
                        assert!(text.contains(value), "{declaration}: {text}");
                        assert!(text.contains("with all bytes of its"), "{text}");
                        assert!(text.ends_with(NO_INNER), "{text}");
                    }
                    let declaration = format!("{link} {NODE} uniform Link p;");
                    assert_eq!(stored_in(device, &declaration), None, "{declaration}");
                }
            }
            for device in WITH_ADDRESSES {
                let declaration = "struct Link { Node* n; double a; }; struct Node { float g; Link* l; }; uniform Link p; uniform Node o;";
                assert_eq!(stored_in(device, declaration), None);
            }
        }

        #[test]
        fn a_pointee_with_more_bytes_than_a_number_counts_is_compared() {
            let refused = |device, element: &str| {
                let fields = format!("{element} a[1 << 20][1 << 20][1 << 20]; float b;");
                row_refusal(device, &fields)
            };
            for device in [CPU, CUDA[0], CUDA[1]] {
                assert_eq!(refused(device, "float"), None, "{device:?}");
                let text = refused(device, "Wide").expect("the code pads the structure");
                assert!(text.contains("in 16 bytes, but Slang reports 12"), "{text}");
            }
            assert_eq!(refused(CPU, "float4"), None);
            for device in CUDA {
                let text = refused(device, "float4").expect("the code aligns the vector");
                assert!(text.contains("to 16 bytes, but Slang to 4"), "{text}");
            }
        }

        #[test]
        fn many_types_that_lead_to_each_other_are_accepted() {
            const COUNT: usize = 20;
            let types = (0..COUNT)
                .map(|index| {
                    let [near, far] = [1, 2].map(|step| (index + step) % COUNT);
                    format!("struct T{index} {{ T{near}* near; T{far}* far; }};\n")
                })
                .collect::<Vec<_>>()
                .concat();
            for parameter in ["uniform T0 subject;", "uniform T0* subject;"] {
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, &format!("{types}{parameter}")), None);
                }
            }
        }

        #[test]
        fn a_list_of_a_linked_type_is_searched_to_its_end() {
            for declaration in [
                "extern struct E : I; struct Node { Node* next; E e; }; uniform Node* subject;",
                "extern struct E : I; struct Node { Node* next; E e; }; StructuredBuffer<Node> subject;",
                "extern struct E : I; struct Node { Optional<Node*> next; E e; }; uniform Node subject;",
            ] {
                assert_optional(declaration, None, true);
            }
        }

        #[test]
        fn a_type_without_a_resource_that_the_link_or_the_program_gives_is_accepted() {
            for (target, device_type) in WITH_ADDRESSES {
                for (declaration, other, argument) in [
                    (
                        "extern struct E : I; StructuredBuffer<E> subject;",
                        DEFINED,
                        None,
                    ),
                    (
                        "extern struct E : I; StructuredBuffer<E> subject;",
                        WITH_HANDLE,
                        None,
                    ),
                    (
                        "extern struct E : I; uniform E subject;",
                        WITH_RESOURCE,
                        None,
                    ),
                    (
                        "type_param T : I; StructuredBuffer<T> subject;",
                        "",
                        Some("Number"),
                    ),
                    (
                        "type_param T : I; StructuredBuffer<Optional<T>> subject;",
                        "",
                        Some("Number"),
                    ),
                    (
                        "type_param T : I; uniform DescriptorHandle<StructuredBuffer<T>> subject;",
                        "",
                        Some("Number"),
                    ),
                    (
                        "type_param T : I; uniform Optional<DescriptorHandle<StructuredBuffer<T>>> subject;",
                        "",
                        Some("Number"),
                    ),
                    (
                        "type_param T : I; uniform DescriptorHandle<ConstantBuffer<T>> subject;",
                        "",
                        Some("Number"),
                    ),
                    (GENERIC_ENTRY, "", Some("Number")),
                    ("ParameterBlock<I> subject;", "", Some("Number")),
                    ("ConstantBuffer<I> subject;", "", Some("Number")),
                ] {
                    let program = open_program(target, declaration, other, argument);
                    assert_eq!(
                        stored_resource(&program, device_type),
                        None,
                        "{declaration}"
                    );
                }
            }
        }

        #[test]
        fn parameters_without_a_resource_in_memory_are_accepted() {
            for declaration in [
                "ParameterBlock<S> block; ConstantBuffer<S> constants; uniform S direct;",
                "ParameterBlock<Nested> block; ConstantBuffer<S> constants[2];",
                "StructuredBuffer<float> buffers[2]; ByteAddressBuffer bytes; Buffer<float> typed;",
                "Texture2D<float4> image; SamplerState sampler; RaytracingAccelerationStructure scene;",
                "struct P { float a; float* p; P* next; }; uniform P* pointer; StructuredBuffer<P> elements;",
                "struct D { DescriptorHandle<StructuredBuffer<float>> h[2]; }; StructuredBuffer<D> elements;",
                "StructuredBuffer<DescriptorHandle<Texture2D<float4>>> handles;",
                "uniform DescriptorHandle<StructuredBuffer<DescriptorHandle<Texture2D<float4>>>> nested;",
                "StructuredBuffer<Box<DescriptorHandle<SamplerState>>> boxes;",
                "StructuredBuffer<Optional<DescriptorHandle<SamplerState>>> optional;",
                "StructuredBuffer<Tuple<float, uint2>> tuples; StructuredBuffer<Optional<float>> numbers;",
                "StructuredBuffer<float4x4> matrices; StructuredBuffer<uint64_t> words;",
                "uniform void* anything; struct V { void* p; }; StructuredBuffer<V> elements;",
                "uniform DescriptorHandle<ConstantBuffer<float4>> constants;",
                "struct D { DescriptorHandle<ConstantBuffer<Circle>> h; }; StructuredBuffer<D> elements;",
                "struct Empty {}; StructuredBuffer<Box<Empty>> empty; StructuredBuffer<Atomic<uint>> counts;",
                "StructuredBuffer<Conditional<float, true>> present; StructuredBuffer<Conditional<float, false>> absent;",
                "StructuredBuffer<Conditional<DescriptorHandle<StructuredBuffer<float>>, false>> absent;",
                "enum Kind { One }; struct K { Kind kind; bool on; half small; }; StructuredBuffer<K> kinds;",
            ] {
                for device in WITH_ADDRESSES {
                    assert_eq!(stored_in(device, declaration), None, "{declaration}");
                }
            }
        }

        #[test]
        fn a_chain_of_pointers_is_followed_to_its_end_or_refused_as_too_deep() {
            let chain = |levels: usize, end: &str| {
                let types = (1..=levels)
                    .map(|index| format!("struct N{index} {{ N{}* next; }};\n", index - 1))
                    .collect::<Vec<_>>()
                    .concat();
                format!("struct N0 {{ {end} }};\n{types}uniform N{levels}* subject;")
            };
            for device in WITH_ADDRESSES {
                assert_eq!(stored_in(device, &chain(30, "float a;")), None);
            }
            assert_stored(
                &chain(30, "SamplerState a;"),
                "`subject`",
                "the element type `N0` of its memory holds a resource",
            );
            assert_stored(
                &chain(40, "float a;"),
                "`subject`",
                "its types nest deeper than the 64 levels",
            );
        }

        #[test]
        fn the_levels_count_from_the_buffer_and_not_from_the_structures_around_it() {
            let nested = |inner: &str, parameter: &str| {
                let types = (1..=80)
                    .map(|index| format!("struct N{index} {{ N{} next; }};\n", index - 1))
                    .collect::<Vec<_>>()
                    .concat();
                format!("struct N0 {{ {inner} }};\n{types}{parameter}")
            };
            for device in WITH_ADDRESSES {
                for inner in ["float a;", "StructuredBuffer<float> b;"] {
                    let declaration = nested(inner, "uniform N80 subject;");
                    assert_eq!(stored_in(device, &declaration), None, "{inner}");
                }
            }
            assert_stored(
                &nested("float a;", "StructuredBuffer<N80> subject;"),
                "`subject`",
                "its types nest deeper than the 64 levels",
            );
        }

        #[test]
        fn a_device_with_descriptors_refuses_no_resource_in_memory() {
            let device = (CompileTarget::Spirv, DeviceType::Vulkan);
            for declaration in [
                "StructuredBuffer<S> subject;",
                "uniform S* subject;",
                "uniform DescriptorHandle<StructuredBuffer<S>> subject;",
            ] {
                assert_eq!(stored_in(device, declaration), None, "{declaration}");
            }
        }

        #[test]
        fn the_walk_names_the_number_that_looks_like_a_handle() {
            for (declaration, number) in [
                ("StructuredBuffer<Tuple<uint2, float>> subject;", "`uint2`"),
                ("uniform Tuple<float, uint64_t> subject;", "`uint64_t`"),
            ] {
                let reason = refusal(declaration).unwrap_or_else(|| panic!("{declaration}"));
                assert!(reason.contains(number), "{declaration}: {reason}");
                assert!(reason.contains("Tuple<"), "{declaration}: {reason}");
            }
        }

        #[test]
        fn the_type_inside_a_handle_gives_a_format_as_an_argument() {
            let source = "uniform DescriptorHandle<RWTexture2D<float4, 0, 2>> image;\n\
                 [shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() {}";
            let program = link_with(Target::new(CompileTarget::Spirv), source, "");
            let declared = parameters(&program, DeviceType::Vulkan);
            let formats: Vec<_> = declared
                .handles
                .iter()
                .map(|handle| match handle.ty {
                    HandleType::Resource {
                        texture: Some(texture),
                        ..
                    } => texture.declared,
                    _ => None,
                })
                .collect();
            assert_eq!(
                formats,
                [Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba16f)]
            );
        }

        #[test]
        fn a_program_reads_the_heap_only_when_its_code_does() {
            for (read, expected) in [(true, HeapUse::Reads), (false, HeapUse::None)] {
                let program = read_handles(Target::new(CompileTarget::Spirv), read);
                let declared = parameters(&program, DeviceType::Vulkan);
                assert_eq!(declared.heap(), HeapUse::None);
                let used = declared.used_by(&program).expect("the code generates");
                assert_eq!(used.heap(), expected);
                assert_eq!(names(&used), ["`results`"]);
            }
        }

        #[test]
        fn code_that_traces_a_structure_through_a_handle_reads_the_heap() {
            for (declaration, scene) in [
                (
                    "uniform DescriptorHandle<RaytracingAccelerationStructure> scene;",
                    "scene",
                ),
                (
                    "StructuredBuffer<DescriptorHandle<RaytracingAccelerationStructure>> scenes;",
                    "scenes[0]",
                ),
                (
                    "struct Items { DescriptorHandle<RaytracingAccelerationStructure> scene; }
ParameterBlock<Items> items;",
                    "items.scene",
                ),
            ] {
                let source = format!(
                    r#"
{declaration}
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain()
{{
    RayDesc ray;
    ray.Origin = float3(0.0, 0.0, 0.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 1.0;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> query;
    query.TraceRayInline({scene}, RAY_FLAG_NONE, 0xFF, ray);
    query.Proceed();
    results[0] = query.CommittedRayT();
}}
"#
                );
                let program = link_with(Target::new(CompileTarget::Spirv), &source, "");
                let used = parameters(&program, DeviceType::Vulkan)
                    .used_by(&program)
                    .expect("the code generates");
                assert_eq!(used.heap(), HeapUse::Reads, "{declaration}");
            }
        }

        #[test]
        fn on_the_cpu_no_handle_is_required() {
            let program = read_handles(Target::new(CompileTarget::ShaderHostCallable), false);
            let declared = parameters(&program, DeviceType::Cpu);
            assert_eq!(names(&declared), ["`results`"]);
            assert_eq!(declared.handles.len(), 20);
        }

        #[test]
        fn on_vulkan_the_used_parameters_are_those_that_the_spirv_reads_or_writes() {
            let program = link(Target::new(CompileTarget::Spirv));
            let declared = parameters(&program, DeviceType::Vulkan);
            assert_eq!(declared.required.len(), 11);
            let used = declared.used_by(&program).expect("the code generates");
            assert_eq!(names(&used), USED);
        }

        #[test]
        fn on_direct3d_12_the_used_parameters_are_those_that_the_dxil_reads_or_writes() {
            let format = CompileTarget::Dxil;
            let global = GlobalSession::new().expect("Slang creates a global session");
            if global.check_target_support(format).is_err() {
                println!("slang-rhi test skipped: Slang finds no DXIL compiler");
                return;
            }
            let program = link(Target::new(format).profile("sm_6_0"));
            let used = parameters(&program, DeviceType::D3d12)
                .used_by(&program)
                .expect("the code generates");
            assert_eq!(names(&used), USED);
        }

        #[test]
        fn on_the_cpu_an_array_whose_length_another_module_gives_has_that_length() {
            let program = link_with(
                Target::new(CompileTarget::ShaderHostCallable),
                LINK_TIME,
                "export static const int N = 2;",
            );
            let declared = parameters(&program, DeviceType::Cpu);
            assert_eq!(
                names(&declared),
                [
                    "`items[0].input`",
                    "`items[1].input`",
                    "`table[0]`",
                    "`table[1]`",
                    "`used`",
                ]
            );
            let places: Vec<_> = declared
                .required
                .iter()
                .map(|parameter| parameter.place.key)
                .collect();
            assert_eq!(places, [40, 64, 80, 96, 112]);
        }

        #[test]
        fn on_the_cpu_an_array_without_a_length_is_required_whatever_its_elements() {
            let program = link_with(Target::new(CompileTarget::ShaderHostCallable), UNSIZED, "");
            let declared = parameters(&program, DeviceType::Cpu);
            assert_eq!(names(&declared), ["`numbers[]`", "`table[]`", "`used`"]);
        }

        #[test]
        fn on_the_cpu_every_declared_resource_is_required_and_each_element_apart() {
            let program = link(Target::new(CompileTarget::ShaderHostCallable));
            let declared = parameters(&program, DeviceType::Cpu);
            assert!(!declared.depend_on_usage());
            assert_eq!(
                names(&declared),
                [
                    "`argument` of the entry point `computeMain`",
                    "`block.idle`",
                    "`block.inner.idle`",
                    "`block.inner.used`",
                    "`block.used`",
                    "`idle`",
                    "`second.idle`",
                    "`second.used`",
                    "`sleepy`",
                    "`table[0]`",
                    "`table[1]`",
                    "`table[2]`",
                    "`used`",
                ]
            );
        }
    }
}
