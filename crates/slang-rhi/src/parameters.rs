use std::cell::RefCell;
use std::collections::BTreeMap;

use slang_compiler::reflection::{LayoutSize, ProgramLayout, TypeKind, TypeLayout, VariableLayout};
use slang_compiler::{BindingIndex, BindingSpace, LinkedProgram, Metadata, ParameterCategory};

use crate::device::DeviceType;
use crate::error::{Error, Operation, Result};
use crate::sampler::SamplerKind;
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
        found.required.sort_by_key(|parameter| parameter.place);
        found.objects.sort_unstable();
        Ok(found)
    }

    /// Returns whether [`Parameters::used_by`] can drop a parameter.
    pub(crate) fn depend_on_usage(&self) -> bool {
        self.storage == Storage::Descriptors && !self.required.is_empty()
    }

    /// Returns the parameters without those that no entry point of `program`
    /// uses in its generated code, which has been generated before.
    ///
    /// The caller checks [`Parameters::depend_on_usage`] first, because the
    /// metadata reports no usage on the CPU and on CUDA, where every parameter
    /// is required.
    pub(crate) fn used_by(&self, program: &LinkedProgram) -> slang_compiler::Result<Self> {
        let target = program.session().target_index(0)?;
        let metadata: Vec<Metadata> = (0..self.entry_points)
            .map(|index| Ok(program.entry_point_metadata(index, target)?.into_value()))
            .collect::<slang_compiler::Result<_>>()?;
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
            ..self.clone()
        })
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
struct Walk {
    found: Parameters,
    object_count: usize,
    /// The words that name the entry point whose parameters the walk is at,
    /// or no words at the global parameters.
    owner: String,
}

impl Walk {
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
                return self.value(layout, "", cursor);
            };
            position = position.inside(kind == Some(TypeKind::ParameterBlock));
            variable = element;
        }
        Ok(())
    }

    /// Walks a value with the layout `layout` at `cursor`.
    fn value(
        &mut self,
        layout: TypeLayout<'_>,
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        if self.found.storage == Storage::Addresses
            && layout.size(ParameterCategory::Uniform).amount == LayoutSize::Finite(0)
        {
            return Ok(());
        }
        match layout.kind().ok() {
            Some(TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum) => Ok(()),
            Some(TypeKind::Struct) => self.fields(layout, path, cursor),
            Some(TypeKind::Array) => self.elements(layout, path, cursor),
            Some(kind @ (TypeKind::ConstantBuffer | TypeKind::ParameterBlock)) => {
                self.block(layout, kind, path, cursor)
            }
            _ => {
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
                Some(layout) => self.value(layout, &path, cursor)?,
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
        layout: TypeLayout<'_>,
        path: &str,
        cursor: Cursor,
    ) -> slang_compiler::Result<()> {
        let element = layout.element_type_layout();
        if self.found.storage == Storage::Descriptors {
            return element.map_or(Ok(()), |element| self.value(element, path, cursor));
        }
        let stride = layout
            .element_stride(ParameterCategory::Uniform)
            .amount
            .finite()
            .unwrap_or(0);
        let (Some(element), Some(count)) = (element, length(layout, stride)) else {
            self.require(&format!("{path}[]"), cursor, None);
            return Ok(());
        };
        for index in 0..count {
            let before = (self.found.required.len(), self.found.objects.len());
            let cursor = Cursor {
                byte: cursor.byte.saturating_add(index.saturating_mul(stride)),
                ..cursor
            };
            self.value(element, &format!("{path}[{index}]"), cursor)?;
            if before == (self.found.required.len(), self.found.objects.len()) {
                break;
            }
        }
        Ok(())
    }

    /// Walks the fields of a constant buffer or a parameter block, which are
    /// in an object of their own.
    fn block(
        &mut self,
        layout: TypeLayout<'_>,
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
        self.value(contents, path, cursor)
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
            name: format!("`{path}`{}", self.owner),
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

/// The place of a texture or a sampler that a program bound: the number of its
/// object among those of the record, its binding range, and its position in the
/// array of the range.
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

/// What is bound at each slot, in the order in which the slots were first bound.
#[derive(Debug)]
struct Bound<T> {
    positions: BTreeMap<BindingSlot, usize>,
    values: Vec<T>,
}

impl<T> Default for Bound<T> {
    fn default() -> Self {
        Self {
            positions: BTreeMap::new(),
            values: Vec::new(),
        }
    }
}

impl<T> Bound<T> {
    /// Puts `value` at `slot`, in place of what was bound there before.
    fn set(&mut self, slot: BindingSlot, value: T) {
        let position = *self.positions.entry(slot).or_insert(self.values.len());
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
    /// The number of each object below the root object that the program has
    /// asked for, by the number of the object that holds it and the step from
    /// there. The root object has the number 0.
    ///
    /// The elements of an array of constant buffers share one index in the
    /// layout, but each is an object with bindings of its own.
    nodes: RefCell<BTreeMap<(usize, Step), usize>>,
    textures: RefCell<Bound<TextureAccess>>,
    samplers: RefCell<Bound<SamplerKind>>,
}

impl<'r> Record<'r> {
    pub(crate) fn new(parameters: &'r Parameters) -> Self {
        Self {
            parameters,
            set: RefCell::new(vec![false; parameters.required.len()]),
            nodes: RefCell::default(),
            textures: RefCell::default(),
            samplers: RefCell::default(),
        }
    }

    /// Returns the part of the record of the root object.
    pub(crate) fn root(&self) -> ObjectRecord<'_> {
        ObjectRecord {
            record: self,
            object: Some(ROOT),
            node: 0,
        }
    }

    /// Returns the number of the object that `step` leads to from the object
    /// with the number `parent`.
    fn node(&self, parent: usize, step: Step) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        let next = nodes.len() + 1;
        *nodes.entry((parent, step)).or_insert(next)
    }

    /// Checks that every required parameter is set and that the bound textures
    /// and samplers go together, and returns the textures that are bound.
    /// Otherwise returns an error of `operation`, which names the first parameter
    /// that is not set.
    pub(crate) fn check(&self, operation: Operation) -> Result<Vec<TextureAccess>> {
        let set = self.set.borrow();
        let missing = self
            .parameters
            .required
            .iter()
            .zip(set.iter())
            .find(|(_, set)| !**set);
        if let Some((parameter, _)) = missing {
            return Err(Error::invalid(
                operation,
                format!("the parameter {} is not set", parameter.name),
            ));
        }
        let accesses = &self.textures.borrow().values;
        check_accesses(accesses, operation)?;
        check_samplers(&self.samplers.borrow().values, accesses, operation)?;
        Ok(accesses.clone())
    }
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
                .binary_search_by_key(&place, |(place, _)| *place)
                .ok()?;
            parameters.objects.get(found).map(|(_, object)| *object)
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
            objects: vec![(
                Place {
                    object: ROOT,
                    key: block,
                },
                2,
            )],
            entry_points: 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use super::{Parameters, Record};
    use crate::ErrorKind;
    use crate::error::Operation;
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

        use crate::device::DeviceType;
        use crate::parameters::Parameters;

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
