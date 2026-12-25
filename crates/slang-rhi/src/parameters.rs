use std::cell::RefCell;
use std::mem;
use std::ops::Range;
use std::ptr::NonNull;
use std::rc::Rc;

use slang_compiler::reflection::{
    LayoutSize, ProgramLayout, ResourceAccess, ResourceBaseShape, ResourceShape, ScalarType, Type,
    TypeKind, TypeLayout, Variable, VariableLayout,
};
use slang_compiler::{BindingIndex, BindingSpace, LinkedProgram, Metadata, ParameterCategory};
use slang_compiler_sys::TypeReflection;

use crate::buffer_handles::{Element, HANDLE_SIZE, Slot};
use crate::device::DeviceType;
use crate::error::{Error, Operation, Result};
use crate::format::TexelKind;
use crate::resource_table::{DescriptorHandleKind, HandleType, HeapUse};
use crate::sampler::SamplerKind;
use crate::shader_object::TextureType;
use crate::texture::TextureDimension;
use crate::texture_access::{TextureAccess, check_accesses, check_samplers};

/// The index of the root object among the objects of a program. The objects of
/// the entry points follow it in their order.
const ROOT: usize = 0;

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

/// Returns whether `ty` is a structured buffer, of which shaders read or write
/// the elements.
fn is_structured_buffer(ty: Type<'_>) -> bool {
    ty.kind().ok() == Some(TypeKind::Resource)
        && ty.resource_shape().base().ok() == Some(ResourceBaseShape::StructuredBuffer)
}

/// Returns the `T` of the type `ty`, a `DescriptorHandle<T>`, if Slang gives
/// it, or `None` when `ty` is any other type.
fn handle_resource(ty: Type<'_>) -> slang_compiler::Result<Option<HandleOf<'_>>> {
    if ty.kind().ok() != Some(TypeKind::Struct)
        || ty.name()? != Some("DescriptorHandle")
        || ty.fields().next().is_some()
    {
        return Ok(None);
    }
    if ty.generic_container().is_none() {
        return Ok(None);
    }
    Ok(Some(HandleOf(first_argument(ty)?)))
}

/// Returns the first type argument of the type `ty`, an instance of a generic
/// type, if Slang gives it.
fn first_argument(ty: Type<'_>) -> slang_compiler::Result<Option<Type<'_>>> {
    let Some(generic) = ty.generic_container() else {
        return Ok(None);
    };
    match generic.type_parameters().next() {
        Some(parameter) => generic.concrete_type(parameter),
        None => Ok(None),
    }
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
}

/// How deep a type can nest before the walk takes it for one that holds a
/// handle, because a generic type can name an unlimited number of types.
const MAX_DEPTH: usize = 64;

/// The largest number of handles in an element of a structured buffer that
/// the crate checks.
const MAX_PLACES: usize = 4096;

/// Returns whether a shader can read a `DescriptorHandle` from the contents of
/// a buffer that it reaches from a value of the type `ty`, at any depth, where
/// `node` gives the parts of a type and `key` its identity.
fn reads_stored_handles<T: Copy, K: PartialEq>(
    ty: T,
    key: &impl Fn(T) -> K,
    node: &impl Fn(T) -> slang_compiler::Result<Node<T>>,
) -> slang_compiler::Result<bool> {
    let mut seen: Vec<(K, bool)> = Vec::new();
    let mut open = vec![(ty, false, 0)];
    while let Some((ty, stored, depth)) = open.pop() {
        if depth > MAX_DEPTH {
            return Ok(true);
        }
        let entry = (key(ty), stored);
        if seen.contains(&entry) {
            continue;
        }
        seen.push(entry);
        let (parts, stored) = match node(ty)? {
            Node::Handle(_) if stored => return Ok(true),
            Node::Handle(resource) => (resource.into_iter().collect(), false),
            Node::Buffer(None) => return Ok(true),
            Node::Buffer(Some(element)) => (vec![element], true),
            Node::Parts(parts) => (parts, stored),
        };
        open.extend(parts.into_iter().map(|part| (part, stored, depth + 1)));
    }
    Ok(false)
}

/// Returns what the declared type `ty` is to [`reads_stored_handles`].
fn node_of(ty: Type<'_>) -> slang_compiler::Result<Node<Type<'_>>> {
    if let Some(resource) = handle_resource(ty)? {
        return Ok(Node::Handle(resource.0));
    }
    Ok(match ty.kind().ok() {
        Some(TypeKind::Struct) => Node::Parts(ty.fields().filter_map(Variable::ty).collect()),
        Some(TypeKind::Array | TypeKind::ConstantBuffer | TypeKind::ParameterBlock) => {
            Node::Parts(ty.element_type().into_iter().collect())
        }
        Some(TypeKind::Pointer) => Node::Buffer(first_argument(ty)?),
        Some(TypeKind::Resource) if is_structured_buffer(ty) => {
            Node::Buffer(ty.element_type().or_else(|| ty.resource_result_type()))
        }
        _ => Node::Parts(Vec::new()),
    })
}

/// Returns the shape of the textures of `shape`, or `None` for a shape that
/// this crate does not create.
fn dimension(shape: ResourceShape) -> Option<TextureDimension> {
    if shape.is_multisample() || shape.is_shadow() || shape.is_feedback() {
        return None;
    }
    match (shape.base().ok()?, shape.is_array()) {
        (ResourceBaseShape::Texture2d, false) => Some(TextureDimension::D2),
        (ResourceBaseShape::Texture2d, true) => Some(TextureDimension::D2Array),
        (ResourceBaseShape::Texture3d, false) => Some(TextureDimension::D3),
        (ResourceBaseShape::TextureCube, false) => Some(TextureDimension::Cube),
        (ResourceBaseShape::TextureCube, true) => Some(TextureDimension::CubeArray),
        _ => None,
    }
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
            texture: Some(TextureType {
                dimension: dimension(shape),
                kind: ty
                    .resource_result_type()
                    .and_then(|result| match result.scalar_type() {
                        Ok(ScalarType::Float16 | ScalarType::Float32) => Some(TexelKind::Float),
                        Ok(ScalarType::Uint32) => Some(TexelKind::Uint),
                        Ok(ScalarType::Int32) => Some(TexelKind::Sint),
                        _ => None,
                    }),
                ..TextureType::UNKNOWN
            }),
        },
        _ => HandleType::Other,
    })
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
    /// The place of each `ConstantBuffer` and each `ParameterBlock` with the
    /// index of its object, in the order of the places.
    objects: Vec<(Place, usize)>,
    entry_points: usize,
    /// Every parameter that is a `DescriptorHandle`, which a program has to
    /// set only when `heap` says that the code reads the heap.
    handles: Vec<Handle>,
    heap: HeapUse,
    /// The parameters that are structured buffers with handles in their
    /// contents, each with its name and the index of its element.
    buffers: Vec<(Place, String, usize)>,
    /// The elements with handles of the structured buffers.
    elements: Rc<[Element]>,
    /// The name of the first parameter through which a shader can read a
    /// handle from memory that the crate cannot check, such as behind a
    /// pointer.
    unchecked: Option<String>,
}

impl Parameters {
    /// Reads the parameters of the program of `layout` for a device of the
    /// type `device_type`, those that the code does not use included.
    pub(crate) fn of(
        layout: ProgramLayout<'_>,
        device_type: DeviceType,
    ) -> slang_compiler::Result<Self> {
        let mut walk = Walk {
            found: Self {
                storage: Storage::of(device_type),
                entry_points: layout.entry_point_layouts().count(),
                ..Self::default()
            },
            object_count: 1,
            owner: String::new(),
            arrays: Vec::new(),
            layout,
            elements: Vec::new(),
            known: Vec::new(),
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
        let mut required = Vec::new();
        for parameter in &self.required {
            if let Some(location) = parameter.location
                && is_used(&metadata, location)?
            {
                required.push(parameter.clone());
            }
        }
        Ok(Self {
            required,
            heap: heap_use(&metadata),
            ..self.clone()
        })
    }

    /// Returns whether the generated code of `program` reads the bindless
    /// heap.
    pub(crate) fn heap_use(&self, program: &LinkedProgram) -> slang_compiler::Result<HeapUse> {
        Ok(heap_use(&self.metadata(program)?))
    }

    /// Returns the metadata of the code of each entry point of `program`.
    fn metadata(&self, program: &LinkedProgram) -> slang_compiler::Result<Vec<Metadata>> {
        let target = program.session().target_index(0)?;
        (0..self.entry_points)
            .map(|index| Ok(program.entry_point_metadata(index, target)?.into_value()))
            .collect()
    }
}

/// Returns whether the code of any of `metadata` reads the bindless heap.
fn heap_use(metadata: &[Metadata]) -> HeapUse {
    if metadata
        .iter()
        .any(|metadata| metadata.uses_bindless_resource_heap() == Some(true))
    {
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
    elements: Vec<Element>,
    /// The declared elements of structured buffers that the walk has read, each
    /// with its index in `elements` when it holds handles.
    known: Vec<(NonNull<TypeReflection>, Option<usize>)>,
}

impl Walk<'_> {
    /// Walks the parameters that `variable` holds, which are the object at the
    /// index `object`. slang-rhi drops each buffer around them.
    fn object(
        &mut self,
        mut variable: VariableLayout<'_>,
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
        (layout, declared): (TypeLayout<'_>, Option<Type<'_>>),
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        if let Some(resource) = declared_handle(declared)? {
            let HandleOf(resource) = resource;
            let ty = resource.map_or(Ok(HandleType::Other), resource_type)?;
            let element = match (self.found.storage, resource) {
                (Storage::Descriptors, Some(resource)) => self.element_of(resource, path)?,
                (Storage::Addresses, _) | (_, None) => None,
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
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum) => Ok(()),
            Some(TypeKind::Struct) => self.fields(layout, path, cursor),
            Some(TypeKind::Array) => self.elements((layout, declared), path, cursor),
            Some(kind @ (TypeKind::ConstantBuffer | TypeKind::ParameterBlock)) => {
                self.block((layout, declared), kind, path, cursor)
            }
            _ => {
                if self.found.storage == Storage::Descriptors {
                    self.contents(declared, path, cursor)?;
                }
                self.require(path, cursor, cursor.position.location(layout));
                Ok(())
            }
        }
    }

    fn fields(
        &mut self,
        layout: TypeLayout<'_>,
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        for (index, field) in layout.field_layouts().enumerate() {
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
            let byte = field
                .offset(ParameterCategory::Uniform)
                .amount
                .finite()
                .unwrap_or(0);
            let cursor = Cursor {
                byte: cursor.byte.saturating_add(byte),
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
        }
        Ok(())
    }

    /// Walks the elements of an array. With descriptors, they share one
    /// binding range for each resource. With addresses, an array without a
    /// length is itself a pointer to its elements with their count, whatever
    /// their type, and no call can set it.
    fn elements(
        &mut self,
        (layout, declared): (TypeLayout<'_>, Option<Type<'_>>),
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
        (layout, declared): (TypeLayout<'_>, Option<Type<'_>>),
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
        self.found.objects.push((self.place(cursor), object));
        let inside = cursor.position.inside(kind == TypeKind::ParameterBlock);
        let cursor = Cursor {
            object,
            byte: 0,
            range: 0,
            position: inside.descend(element),
        };
        let declared = declared.and_then(Type::element_type);
        let arrays = mem::take(&mut self.arrays);
        let walked = self.value((contents, declared), path, cursor);
        self.arrays = arrays;
        walked
    }

    /// Records the handles that a shader can read from the memory of the
    /// resource or the pointer at `path` of the type `declared`.
    fn contents(
        &mut self,
        declared: Option<Type<'_>>,
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        let Some(declared) = declared else {
            return Ok(());
        };
        if !is_structured_buffer(declared) {
            return self.find_unchecked(declared, path);
        }
        if let Some(element) = self.element_of(declared, path)? {
            let parameter = (self.place(cursor), self.name(path), element);
            self.found.buffers.push(parameter);
        }
        Ok(())
    }

    /// Records the parameter at `path` when a shader can read a handle from
    /// memory that a value of the type `declared` leads to.
    fn find_unchecked(&mut self, declared: Type<'_>, path: &str) -> slang_compiler::Result<()> {
        if self.found.unchecked.is_none()
            && reads_stored_handles(declared, &|ty: Type<'_>| ty.as_raw(), &node_of)?
        {
            self.found.unchecked = Some(self.name(path));
        }
        Ok(())
    }

    /// Returns the index of the element of `buffer`, the type of a resource
    /// that the parameter at `path` leads to, or `None` when it is no
    /// structured buffer with handles in its element.
    fn element_of(
        &mut self,
        buffer: Type<'_>,
        path: &str,
    ) -> slang_compiler::Result<Option<usize>> {
        let element = buffer
            .element_type()
            .or_else(|| buffer.resource_result_type())
            .filter(|_| is_structured_buffer(buffer));
        let Some(element) = element else {
            return Ok(None);
        };
        let key = element.as_raw();
        if let Some((_, index)) = self.known.iter().find(|(known, _)| *known == key) {
            return Ok(*index);
        }
        let layout = self
            .layout
            .type_layout(buffer)?
            .and_then(TypeLayout::element_type_layout);
        let Some(layout) = layout.filter(|_| self.known.len() < MAX_DEPTH) else {
            self.find_unchecked(buffer, path)?;
            return Ok(None);
        };
        let mut places = Vec::new();
        self.places((layout, Some(element)), path, 0, &mut places)?;
        if places.is_empty() {
            self.known.push((key, None));
            return Ok(None);
        }
        let index = self.elements.len();
        self.known.push((key, Some(index)));
        let stride = layout
            .stride(ParameterCategory::Uniform)
            .amount
            .finite()
            .unwrap_or(0);
        self.elements.push(Element {
            stride,
            slots: Vec::new(),
        });
        let mut slots = Vec::with_capacity(places.len());
        for (offset, resource) in places {
            slots.push(Slot {
                offset,
                ty: resource.map_or(Ok(HandleType::Other), resource_type)?,
                element: match resource {
                    Some(resource) => self.element_of(resource, path)?,
                    None => None,
                },
            });
        }
        if let Some(element) = self.elements.get_mut(index) {
            element.slots = slots;
        }
        Ok(Some(index))
    }

    /// Adds the byte offset and the resource of each handle in a value of the
    /// element of a structured buffer to `places`, where the value has the
    /// layout `layout` and the declared type `declared` and lies `byte` bytes
    /// into the element.
    fn places<'t>(
        &mut self,
        (layout, declared): (TypeLayout<'t>, Option<Type<'t>>),
        path: &str,
        byte: u64,
        places: &mut Vec<(u64, Option<Type<'t>>)>,
    ) -> slang_compiler::Result<()> {
        let Some(declared) = declared.or_else(|| layout.ty()) else {
            return Ok(());
        };
        if let Some(resource) = handle_resource(declared)? {
            places.push((byte, resource.0));
            return Ok(());
        }
        match layout.kind().ok() {
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum) => Ok(()),
            Some(TypeKind::Struct) => {
                for field in layout.field_layouts() {
                    let offset = field.offset(ParameterCategory::Uniform).amount;
                    let byte = byte.saturating_add(offset.finite().unwrap_or(0));
                    if let Some(layout) = field.type_layout() {
                        let declared = field.variable().and_then(Variable::ty);
                        self.places((layout, declared), path, byte, places)?;
                    }
                }
                Ok(())
            }
            Some(TypeKind::Array) => {
                let name = self.name(path);
                let stride = layout
                    .element_stride(ParameterCategory::Uniform)
                    .amount
                    .finite()
                    .unwrap_or(0);
                let (Some(element), Some(count)) =
                    (layout.element_type_layout(), length(layout, stride))
                else {
                    self.found.unchecked.get_or_insert(name);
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
                        self.found.unchecked.get_or_insert(name);
                        return Ok(());
                    }
                }
                Ok(())
            }
            _ => self.find_unchecked(declared, path),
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

/// The place of a texture or a sampler that a program bound: the index of its object, its
/// binding range, and its position in the array of the range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BindingSlot {
    object: usize,
    range: u32,
    element: u32,
}

/// The record of the parameters that a program has set since it bound a
/// pipeline.
#[derive(Debug)]
pub(crate) struct Record<'r> {
    parameters: &'r Parameters,
    /// Whether each of the required parameters is set, in their order.
    set: RefCell<Vec<bool>>,
    /// Whether each of the handles is set, in their order.
    set_handles: RefCell<Vec<bool>>,
    /// The textures that are bound, each with its slot, or with `None` in an
    /// object that the layout of the program does not name.
    textures: RefCell<Vec<(Option<BindingSlot>, TextureAccess)>>,
    /// The samplers that are bound, each with its slot, without those of an
    /// object that the layout of the program does not name.
    samplers: RefCell<Vec<(BindingSlot, SamplerKind)>>,
}

impl<'r> Record<'r> {
    pub(crate) fn new(parameters: &'r Parameters) -> Self {
        Self {
            parameters,
            set: RefCell::new(vec![false; parameters.required.len()]),
            set_handles: RefCell::new(vec![false; parameters.handles.len()]),
            textures: RefCell::new(Vec::new()),
            samplers: RefCell::new(Vec::new()),
        }
    }

    /// Returns the part of the record of the root object.
    pub(crate) fn root(&self) -> ObjectRecord<'_> {
        ObjectRecord {
            record: self,
            object: Some(ROOT),
        }
    }

    /// Checks that every required parameter is set and that the bound textures
    /// and samplers go together, and otherwise returns an error of `operation`, which names
    /// the first parameter that is not set.
    pub(crate) fn check(&self, operation: Operation) -> Result<()> {
        let unset = |set: &RefCell<Vec<bool>>| set.borrow().iter().position(|set| !*set);
        let required = unset(&self.set)
            .and_then(|index| self.parameters.required.get(index))
            .map(|parameter| &parameter.name);
        let handle = match self.parameters.heap {
            HeapUse::None => None,
            HeapUse::Reads => unset(&self.set_handles)
                .and_then(|index| self.parameters.handles.get(index))
                .map(|handle| &handle.name),
        };
        if let Some(name) = required.or(handle) {
            return Err(Error::invalid(
                operation,
                format!("the parameter {name} is not set"),
            ));
        }
        if let (Some(name), HeapUse::Reads) = (&self.parameters.unchecked, self.parameters.heap) {
            return Err(Error::invalid(
                operation,
                format!(
                    "shaders can read handles through the parameter {name} from memory that the crate does not check, such as that behind a pointer, so keep handles in parameters and in structured buffers"
                ),
            ));
        }
        let accesses: Vec<TextureAccess> = self
            .textures
            .borrow()
            .iter()
            .map(|(_, access)| *access)
            .collect();
        check_accesses(&accesses, operation)?;
        let samplers: Vec<SamplerKind> = self
            .samplers
            .borrow()
            .iter()
            .map(|(_, kind)| *kind)
            .collect();
        check_samplers(&samplers, &accesses, operation)
    }
}

/// The part of a [`Record`] of one shader object.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ObjectRecord<'r> {
    record: &'r Record<'r>,
    /// The index of the object, or `None` for an object that the layout of
    /// the program does not name, whose parameters the record does not hold.
    object: Option<usize>,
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
        let slot = self.slot(place);
        let mut textures = self.record.textures.borrow_mut();
        match textures
            .iter_mut()
            .find(|(bound, _)| slot.is_some() && *bound == slot)
        {
            Some((_, bound)) => *bound = access,
            None => textures.push((slot, access)),
        }
    }

    /// Records that a sampler of the kind `kind` is bound at `place`, in place of
    /// one that was bound there before.
    pub(crate) fn set_sampler(self, place: &slang_rhi_sys::ShaderOffset, kind: SamplerKind) {
        self.set(place);
        let Some(slot) = self.slot(place) else { return };
        let mut samplers = self.record.samplers.borrow_mut();
        match samplers.iter_mut().find(|(bound, _)| *bound == slot) {
            Some((_, bound)) => *bound = kind,
            None => samplers.push((slot, kind)),
        }
    }

    /// Returns the slot of the binding at `place`, or `None` in an object that
    /// the layout of the program does not name.
    fn slot(self, place: &slang_rhi_sys::ShaderOffset) -> Option<BindingSlot> {
        self.object.map(|object| BindingSlot {
            object,
            range: place.bindingRangeIndex,
            element: place.bindingArrayIndex,
        })
    }

    /// Records that the pointer at the byte offset `offset` holds an address,
    /// which only a device that takes resources as addresses requires.
    pub(crate) fn set_pointer(self, offset: u32) {
        if self.record.parameters.storage == Storage::Addresses {
            self.set_key(u64::from(offset));
        }
    }

    /// Returns the first handle of the object that has a byte of `bytes`, by
    /// its byte offset and its name.
    pub(crate) fn handle_in(&self, bytes: &Range<usize>) -> Option<(u64, &str)> {
        let bytes = u64::try_from(bytes.start).ok()?..u64::try_from(bytes.end).unwrap_or(u64::MAX);
        self.handles()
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
            .find(|(buffer, _, _)| *buffer == place)
            .map(|(_, name, element)| (name.as_str(), *element))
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
        if let Some((index, _)) = self.single_handle(offset)
            && let Some(set) = self.record.set_handles.borrow_mut().get_mut(index)
        {
            *set = true;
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
            .filter(|(_, handle)| Some(handle.object) == self.object)
    }

    fn set_key(self, key: u64) {
        let Some(object) = self.object else { return };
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
        Self { object, ..self }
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
                .binary_search_by_key(&place, |(place, _)| *place)
                .ok()?;
            parameters.objects.get(found).map(|(_, object)| *object)
        });
        Self { object, ..self }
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
            objects: vec![(
                Place {
                    object: ROOT,
                    key: block,
                },
                2,
            )],
            entry_points: 1,
            ..Self::default()
        }
    }

    /// Returns the parameters with the structured buffer `name` at the key
    /// `key` of the root object, whose element is the first of `elements`.
    pub(crate) fn with_buffer(self, key: u64, name: &str, elements: Vec<Element>) -> Self {
        let place = Place { object: ROOT, key };
        Self {
            buffers: vec![(place, name.to_owned(), 0)],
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

    use super::{Elements, Handle, Node, Parameters, Record, reads_stored_handles};
    use crate::ErrorKind;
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
            unchecked: Some("`materials`".to_owned()),
            ..Parameters::default()
        };
        assert_eq!(missing(&Record::new(&parameters)), None);
        let parameters = parameters.with_heap(&[]);
        let text = missing(&Record::new(&parameters)).expect("the bind is refused");
        assert!(text.contains("the parameter `materials`"), "{text}");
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

    /// Returns whether the type 0 of `types` leads to a stored handle, where
    /// each type names its parts by their indexes.
    fn stored(types: &[Node<usize>]) -> bool {
        reads_stored_handles(0, &|ty| ty, &|ty: usize| {
            Ok(types.get(ty).cloned().unwrap_or(Node::Parts(Vec::new())))
        })
        .expect("no type fails")
    }

    #[test]
    fn the_walk_finds_a_handle_only_in_the_contents_of_a_buffer() {
        use Node::{Buffer, Handle, Parts};
        for (types, expected) in [
            (vec![Parts(vec![])], false),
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
        let endless = reads_stored_handles(0_usize, &|ty| ty, &|ty| Ok(Parts(vec![ty + 1])));
        assert!(endless.expect("no type fails"));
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
        unnamed.set_texture(&place(0, 0, 0), access(0, false));
        assert_eq!(conflicts(), Some(()));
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
        use slang_compiler::{
            CompileTarget, Component, GlobalSession, LinkedProgram, Session, Target,
        };

        use crate::buffer_handles::{Element, Slot};
        use crate::device::DeviceType;
        use crate::format::TexelKind;
        use crate::parameters::Parameters;
        use crate::resource_table::{DescriptorHandleKind, HandleType, HeapUse};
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
uniform DescriptorHandle<ByteAddressBuffer> bytes;
uniform DescriptorHandle<SamplerState> sampler;
uniform DescriptorHandle<SamplerComparisonState> comparison;
uniform DescriptorHandle<RaytracingAccelerationStructure> scene;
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
        fn the_walk_finds_each_declared_handle_with_its_place_and_type() {
            let program = read_handles(Target::new(CompileTarget::Spirv), true);
            let declared = parameters(&program, DeviceType::Vulkan);
            for handle in &declared.handles {
                println!("{handle:?}");
            }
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
                    ("`bytes`", of(DescriptorHandleKind::Buffer)),
                    ("`sampler`", of(DescriptorHandleKind::Sampler)),
                    ("`comparison`", HandleType::Other),
                    ("`scene`", of(DescriptorHandleKind::AccelerationStructure)),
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
RWStructuredBuffer<Outer> subject;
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
            let program = link_with(Target::new(CompileTarget::Spirv), &source, "");
            parameters(&program, DeviceType::Vulkan)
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
                    .map(|(_, name, element)| (name.as_str(), *element))
                    .collect();
                let expected: Vec<_> = name.map(|name| (name, 0)).into_iter().collect();
                assert_eq!(buffers, expected, "case {case}");
            }
            assert_eq!(stored(3).handles[0].element, Some(0));
        }

        #[test]
        fn the_walk_names_a_parameter_that_leads_to_handles_behind_a_pointer() {
            for (case, expected) in [(6, "`subject.leaf`"), (7, "`subject`")] {
                assert_eq!(stored(case).unchecked.as_deref(), Some(expected));
            }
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
        fn on_the_cpu_no_handle_is_required() {
            let program = read_handles(Target::new(CompileTarget::ShaderHostCallable), false);
            let declared = parameters(&program, DeviceType::Cpu);
            assert_eq!(names(&declared), ["`results`"]);
            assert_eq!(declared.handles.len(), 16);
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
