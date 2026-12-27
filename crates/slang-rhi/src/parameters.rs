use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::mem;
use std::ops::Range;
use std::ptr::NonNull;
use std::rc::Rc;

use slang_compiler::reflection::{
    LayoutSize, ProgramLayout, ResourceAccess, ResourceBaseShape, Type, TypeKind, TypeLayout,
    Variable, VariableLayout,
};
use slang_compiler::{BindingIndex, BindingSpace, LinkedProgram, Metadata, ParameterCategory};
use slang_compiler_sys::TypeReflection;

use crate::buffer_handles::{Element, HANDLE_SIZE, HandleRecord, Reading, Slot, WritePath};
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
    /// of a type that only the program knows, or `None` behind a handle.
    layout: Option<TypeLayout<'t>>,
}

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
        }
    }

    /// Returns the type of a value with the layout `layout` and the declared
    /// type `declared`, or `None` when Slang shows neither type.
    ///
    /// The type of the layout counts where the declared one only stands for it,
    /// as a type parameter does.
    fn value(layout: TypeLayout<'t>, declared: Option<Type<'t>>) -> Option<Self> {
        let kind = layout.kind().ok();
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
                ..self
            }),
        }
    }

    /// Returns what tells this type from any other.
    fn key(self) -> (NonNull<TypeReflection>, bool) {
        (self.ty.as_raw(), self.origin == Origin::Lowered)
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

/// Returns why a shader can read a `DescriptorHandle` from the contents of a
/// buffer that it reaches from a value of the type `ty`, at any depth, or from
/// the value itself when it is `stored` in such a buffer, or `None` when it
/// cannot, where `node` gives the parts of a type and `key` its identity.
fn reads_stored_handles<T: Copy, K: PartialEq>(
    (ty, stored): (T, bool),
    key: &impl Fn(T) -> K,
    node: &impl Fn(T) -> slang_compiler::Result<Node<T>>,
) -> slang_compiler::Result<Option<Doubt>> {
    let mut seen: Vec<(K, bool)> = Vec::new();
    let mut open = vec![(ty, stored, 0)];
    while let Some((ty, stored, depth)) = open.pop() {
        if depth > MAX_DEPTH {
            return Ok(Some(Doubt::Deep));
        }
        let entry = (key(ty), stored);
        if seen.contains(&entry) {
            continue;
        }
        seen.push(entry);
        let (parts, stored) = match node(ty)? {
            Node::Handle(_) if stored => return Ok(Some(Doubt::Hidden)),
            Node::Handle(resource) => (resource.into_iter().collect(), false),
            Node::Buffer(None) => return Ok(Some(Doubt::Hidden)),
            Node::Unknown(doubt) => return Ok(Some(doubt)),
            Node::Buffer(Some(element)) => (vec![element], true),
            Node::Parts(parts) => (parts, stored),
        };
        open.extend(parts.into_iter().map(|part| (part, stored, depth + 1)));
    }
    Ok(None)
}

/// Returns what the type `shown` of the program of `layout` is to
/// [`reads_stored_handles`].
fn node_of<'t>(
    layout: ProgramLayout<'t>,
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
        Some(TypeKind::Struct) => parts_of(layout, shown)?,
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

/// Returns the parts of the structure `shown` of the program of `layout`.
///
/// They come from the layout of the structure, because its declaration leaves
/// out the fields of the structure that it extends and has none for a `Tuple`.
fn parts_of<'t>(
    layout: ProgramLayout<'t>,
    shown: Shown<'t>,
) -> slang_compiler::Result<Node<Shown<'t>>> {
    let hidden = Node::Unknown(Doubt::Hidden);
    if let Some(value) = shown.ty.optional_value()? {
        let layout = shown
            .layout
            .and_then(|layout| layout.field_layouts().next()?.type_layout())
            .filter(|layout| layout.ty().map(|ty| ty.as_raw()) == Some(value.as_raw()));
        return Ok(Node::Parts(vec![Shown {
            layout,
            ..Shown::declared(value)
        }]));
    }
    let laid_out = shown
        .layout
        .or_else(|| layout.type_layout(shown.ty).ok().flatten());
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
        match part {
            Some(part) => parts.push(part),
            None => return Ok(hidden),
        }
    }
    let empty = laid_out.size(ParameterCategory::Uniform).amount == LayoutSize::Finite(0);
    Ok(if parts.is_empty() && !empty {
        hidden
    } else {
        Node::Parts(parts)
    })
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
}

impl Parameters {
    /// Reads the parameters of the program of `layout` for a device of the
    /// type `device_type`, those that the code does not use included, without
    /// the handles in the contents of buffers.
    pub(crate) fn of(
        layout: ProgramLayout<'_>,
        device_type: DeviceType,
    ) -> slang_compiler::Result<Self> {
        Self::read(layout, Storage::of(device_type), Contents::LeftOut)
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
        Self::read(layout, self.storage, Contents::Read)
    }

    fn read(
        layout: ProgramLayout<'_>,
        storage: Storage,
        contents: Contents,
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
            elements: Vec::new(),
            known: Vec::new(),
            depth: 0,
            decided: false,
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
    elements: Vec<Element>,
    /// The declared elements of structured buffers that the walk has read, each
    /// with its index in `elements` when it holds handles.
    known: Vec<(NonNull<TypeReflection>, Option<usize>)>,
    /// The number of handles that the walk followed to the element that it reads.
    depth: usize,
    /// Whether the walk is inside a type of which it knows already whether it
    /// can hold a handle.
    decided: bool,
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
                return self.value((layout, None), "", cursor);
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
        if self.found.storage == Storage::Addresses
            && layout.size(ParameterCategory::Uniform).amount == LayoutSize::Finite(0)
        {
            return Ok(());
        }
        match layout.kind().ok() {
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum) => {
                self.find_hidden((layout, declared), path)
            }
            Some(TypeKind::Struct) => {
                let decided = self.decided;
                if declared.is_some() && hides_parts(layout) {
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
                match declared {
                    Some(declared) => self.contents((layout, declared), path, cursor)?,
                    None => self.find_hidden((layout, None), path)?,
                }
                self.require(path, cursor, cursor.position.location(layout));
                Ok(())
            }
        }
    }

    fn fields(
        &mut self,
        layout: TypeLayout<'l>,
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        for (index, field) in layout.field_layouts().enumerate() {
            if field.type_layout().is_some_and(passes_between_stages) {
                continue;
            }
            let name = match field.variable() {
                Some(variable) => variable.name()?,
                None => None,
            };
            let name = name.map_or_else(|| index.to_string(), str::to_owned);
            let path = if path.is_empty() {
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
        walked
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
                node_of(layout, shown)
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

/// Returns the number of elements, at least 1, of the array with the layout
/// `layout` and the stride `stride` in its uniform data, or `None` when the
/// array has no length or Slang does not know it.
///
/// Slang does not report the length that a constant of another module gives
/// when it links the program, but the size of the layout takes it into
/// account.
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
            CompileTarget, Component, GlobalSession, LinkedProgram, Session, SpecializationArg,
            Target,
        };
        use slang_compiler_sys::SlangImageFormat;

        use super::place;
        use crate::buffer_handles::{Element, HandleRecord, Reading, Slot};
        use crate::device::DeviceType;
        use crate::format::TexelKind;
        use crate::parameters::{NO_PLACE, Parameters, Record, Spot, TOO_DEEP};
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
            let global = GlobalSession::new().expect("Slang creates a global session");
            let session = Session::builder(&global)
                .target(target)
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

        /// Returns why the crate refuses code that uses the heap in a program
        /// with the parameter that `declaration` declares, where the module
        /// `other` defines the type `E` that the kernel leaves open, or, with
        /// `argument`, the program gives its type parameter `T` that type.
        fn open_refusal(declaration: &str, other: &str, argument: Option<&str>) -> Option<String> {
            let global = GlobalSession::new().expect("Slang creates a global session");
            let session = Session::builder(&global)
                .target(Target::new(CompileTarget::Spirv))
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
            let kernel = load(
                "kernel",
                &format!(
                    "import shared;\n{declaration}\nRWStructuredBuffer<float> results;\n\
                     [shader(\"compute\")][numthreads(1, 1, 1)] void computeMain() {{ results[0] = 1.0; }}"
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
            let program = program.link().expect("the program links").into_value();
            contents(&program)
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
