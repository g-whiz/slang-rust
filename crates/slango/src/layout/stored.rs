use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::ptr::NonNull;

use slang_compiler::reflection::{
    EntryPointLayout, LayoutSize, ModifierId, ProgramLayout, ResourceBaseShape, Type, TypeKind,
    TypeLayout, VariableLayout,
};
use slang_compiler::{LinkedProgram, ParameterCategory, TargetIndex};

use super::moved::{Holder, Moved, Mover, Processor, alignment, join_inner, moved_value};
use super::{Role, declared_type, is_tuple, join, name_of, optional_value};
use crate::error::{Error, Result};

/// Returns why a device that stores a resource as an address runs no code of
/// the entry point of `role` at `index` of `program`, or `None` when no
/// parameter leads to such an address: a buffer, a pointer, or the resource of
/// a handle, whose contents hold a resource. A call checks only the size of the
/// elements of a buffer, so numbers of the program could stand there for the
/// address.
///
/// It also returns a reason for a parameter that holds a value whose size Slang
/// does not show, at any depth, or that holds or leads to an `Optional` whose
/// size Slang shows wrongly. The shader reads what follows such a
/// value from another place than the one that a call sets, so that it could take a
/// number of the program for an address. The same holds for a value that the code
/// for CUDA reads from another place than Slang shows, also behind a pointer, and for
/// one behind a pointer in the code for the CPU.
///
/// The reason names the owner of the parameter as `subject` gives it, such as
/// "the kernel `main`".
///
/// An interface in such contents counts as a resource, because Slang does not
/// show the types that implement it, and so do an array without a length, which
/// is an address and a count there, a value that Slang does not describe, and a
/// type that nests deeper than [`MAX_DEPTH`]. The search does
/// not look at the code, because the metadata of the targets of such devices
/// does not report what it uses.
///
/// The parameters of an entry point of a ray tracing stage that the stages pass
/// to each other are left out, because no program sets them.
pub(crate) fn stored_resource(
    program: &LinkedProgram,
    target: TargetIndex,
    index: usize,
    role: Role,
    subject: &dyn fmt::Display,
) -> Result<Option<String>> {
    let layout = program.layout(target).map_err(Error::compile)?.into_value();
    let entry_point = layout.entry_point_layouts().nth(index);
    let mut parameters = vec![(layout.global_params_var_layout(), None, Place::default())];
    match role {
        Role::RayTracing(_) => {
            let own = entry_point.into_iter();
            for parameter in own.flat_map(EntryPointLayout::parameter_layouts) {
                if !is_passed(parameter) {
                    let place = Place::default().field(&name_of(parameter)?);
                    parameters.push((Some(parameter), declared_type(parameter), place));
                }
            }
        }
        Role::Kernel | Role::Vertex | Role::Fragment => {
            let own = entry_point.and_then(EntryPointLayout::var_layout);
            parameters.push((own, None, Place::default()));
        }
    }
    let own = entry_point.and_then(EntryPointLayout::var_layout);
    let own_holder = match role {
        Role::Kernel => Holder::Kernel,
        _ => Holder::Object,
    };
    let objects = [
        (layout.global_params_var_layout(), Holder::Object),
        (own, own_holder),
    ];
    let mut search = Search {
        processor: processor_of(layout)?,
        met: HashSet::new(),
    };
    let mut open = VecDeque::new();
    for (parameter, declared, place) in parameters {
        let Some(layout) = parameter.and_then(VariableLayout::type_layout) else {
            continue;
        };
        if let Some(found) = search.value(layout, declared, &place)? {
            return Ok(Some(message(&found, subject)));
        }
        open.push_back((layout, place));
    }
    for (object, holder) in objects {
        if let Some(object) = object.and_then(VariableLayout::type_layout)
            && let Some(found) = search.object(object, holder)?
        {
            return Ok(Some(message(&found, subject)));
        }
    }
    let found = search.every_layout(open)?;
    Ok(found.map(|found| message(&found, subject)))
}

fn message((parameter, reason): &Found, subject: &dyn fmt::Display) -> String {
    format!(
        "the parameter `{parameter}` of {subject} {}",
        reason.words()
    )
}

/// Returns the processor whose code the target of `program` gives, or `None` for the
/// target of a graphics API.
///
/// Only the targets for CUDA and the CPU have a `bool` of 1 byte and a `float3` with
/// the alignment of a `float`. CUDA aligns a `float4` to its size, as the CPU does not.
fn processor_of(program: ProgramLayout<'_>) -> Result<Option<Processor>> {
    let alignment_of = |name: &str| {
        let ty = program.find_type_by_name(name).map_err(Error::compile)?;
        let layout = match ty {
            Some(ty) => program.type_layout(ty).map_err(Error::compile)?,
            None => None,
        };
        Ok(layout.map(alignment).transpose()?.flatten())
    };
    if alignment_of("bool")? != Some(1) || alignment_of("vector<float, 3>")? != Some(4) {
        return Ok(None);
    }
    Ok(match alignment_of("vector<float, 4>")? {
        Some(4) => Some(Processor::Cpu),
        Some(16) => Some(Processor::Cuda),
        _ => None,
    })
}

/// Returns the finding for the value `moved` in the code for `processor` in the value
/// at `place`.
fn found_moved(place: &Place<'_>, processor: Processor, moved: Moved) -> Result<Found> {
    let (mut parameter, mut value) = (place.parameter.clone(), None);
    match &place.memory {
        Some(memory) if moved.path.is_empty() => {
            value = Some(format!("values of the type `{}`", memory.type_name()?));
        }
        Some(memory) => {
            value = Some(format!(
                "the field `{}` of the type `{}`",
                moved.path,
                memory.type_name()?
            ));
        }
        None => parameter = join_inner(&parameter, &moved.path),
    }
    Ok((parameter, Reason::Moved(processor, moved.mover, value)))
}

/// Returns whether `parameter`, one of an entry point of a ray tracing stage, is
/// passed by another stage, which a `uniform` parameter is not.
fn is_passed(parameter: VariableLayout<'_>) -> bool {
    parameter.variable().is_some_and(|variable| {
        [ModifierId::In, ModifierId::Out, ModifierId::InOut]
            .into_iter()
            .any(|modifier| variable.has_modifier(modifier))
    })
}

/// Returns whether only the stages of a pipeline pass values of the layout `layout`
/// to each other, so that no program sets them.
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

/// How many levels deep the search follows the types behind the first buffer,
/// pointer, or handle before it takes the parameter for one that leads to a
/// resource. Each field, element, buffer, pointer, and handle is one level.
const MAX_DEPTH: usize = 64;

/// Where the search is.
#[derive(Clone, Default)]
struct Place<'l> {
    /// The path of the parameter.
    parameter: String,
    /// The memory behind the parameter that the search is in, or `None` in the
    /// parameter itself, whose resources a call binds.
    memory: Option<Memory<'l>>,
    /// The number of levels that lead here from the first memory, or 0 in the
    /// parameter itself.
    depth: usize,
    /// Whether a `Tuple` or a `Conditional` of the memory that can hold a handle
    /// is around, in which Slang shows the handle as its resource.
    wrapped: bool,
}

/// A value in memory: the type of the elements or of the pointee, and the path
/// in it.
#[derive(Clone)]
struct Memory<'l> {
    ty: Option<Type<'l>>,
    field: String,
    /// The number of buffers, pointers, and handles that lead here.
    links: usize,
}

impl<'l> Place<'l> {
    /// Returns this place one level deeper, when it is in memory.
    fn deeper(&self) -> Self {
        let mut place = self.clone();
        if place.memory.is_some() {
            place.depth += 1;
        }
        place
    }

    /// Returns the place of the field `name` of the value here. The path leaves
    /// out the name `$base` that Slang gives the structure that a structure
    /// extends, because a shader reads its fields without it, and a field of a
    /// `Tuple`, which has no name.
    fn field(&self, name: &str) -> Self {
        let mut place = self.deeper();
        if name.is_empty() || name.starts_with('$') {
            return place;
        }
        let path = match &mut place.memory {
            Some(memory) => &mut memory.field,
            None => &mut place.parameter,
        };
        *path = join(path, name);
        place
    }

    /// Returns the start of memory with elements of the type `ty` that the
    /// value here leads to.
    fn memory_of(&self, ty: Option<Type<'l>>) -> Self {
        Self {
            parameter: self.parameter.clone(),
            memory: Some(Memory {
                ty,
                field: String::new(),
                links: self.memory.as_ref().map_or(0, |memory| memory.links) + 1,
            }),
            depth: self.depth + 1,
            wrapped: false,
        }
    }
}

/// The path of a parameter, and why the device does not take it.
type Found = (String, Reason);

/// Why a device does not take a parameter, for all but [`Reason::Hidden`],
/// [`Reason::Misreported`], and [`Reason::Moved`] because of the memory that it
/// leads to.
enum Reason {
    /// The parameter itself holds the value that the words describe, whose size
    /// Slang does not show, and what to declare instead.
    Hidden(String, &'static str),
    /// The parameter itself holds an `Optional` whose size Slang shows wrongly, or
    /// its memory does at the place that the words describe.
    Misreported(WrongSize, Option<String>),
    /// The code for the processor reads the parameter itself, or the value of its
    /// memory that the words describe, from another place than Slang shows.
    Moved(Processor, Mover, Option<String>),
    /// The memory holds the resource that the words describe.
    Resource(String),
    /// The memory holds the resource that the words describe in a `Tuple` or a
    /// `Conditional` with a handle, or as the argument of a type parameter, so that
    /// it can be the one of the handle.
    Wrapped(String),
    /// The memory holds the array without a length that the words describe.
    Unbounded(String),
    /// The memory holds the interface that the words describe.
    Interface(String),
    /// The memory holds the value that the words describe, which can hold more
    /// than Slang shows, and what to declare instead.
    Undescribed(String, &'static str),
    /// The memory holds the cooperative vector that the words describe, whose size
    /// Slang does not show.
    Vector(String),
    /// The types of the memory nest deeper than [`MAX_DEPTH`].
    Deep,
}

/// What to declare instead of a value that Slang does not describe.
const DESCRIBED: &str = "use a type that Slang describes, such as a structure of numbers";

/// What to declare instead of a `CoopVec`.
const VECTOR: &str = "use a structure with an array of the numbers, from which the shader sets each element of the `CoopVec`";

/// What to declare instead of a `DifferentialPair`.
const PAIR: &str = "use a structure with separate fields for the value of the type `T` and the differential of the type `T.Differential`, from which the shader makes the pair with `diffPair`";

/// What to declare instead of a `DifferentialPtrPair`.
const POINTER_PAIR: &str = "use a structure with separate fields for the value of the type `T` and the differential of the type `T.Differential`, from which the shader makes the pair with its constructor";

impl Reason {
    /// Returns the words that follow the owner of the parameter in the message.
    fn words(&self) -> String {
        const ADDRESS: &str = "a device of the type `Cpu` or `Cuda` stores a resource in memory as an address, which slango cannot check";
        let memory = match self {
            Self::Hidden(value, advice) => return without_size(value, advice),
            Self::Misreported(size, None) => return size.words(size.noun()),
            Self::Misreported(size, Some(value)) => size.words(value),
            Self::Moved(processor, mover, None) => {
                return format!("is {}", mover.words(*processor));
            }
            Self::Moved(processor, mover, Some(value)) => {
                format!("holds {value} {}", mover.words(*processor))
            }
            Self::Resource(resource) => format!(
                "holds {resource}, and {ADDRESS}, so declare the resource as a parameter or in a parameter block"
            ),
            Self::Wrapped(resource) => format!(
                "holds {resource}, which can be a `DescriptorHandle` that Slang shows as its resource in a `Tuple`, in a `Conditional`, or as the argument of a type parameter, and {ADDRESS}, so declare the handle as a field of a structure, and any other resource as a parameter or in a parameter block"
            ),
            Self::Unbounded(array) => format!(
                "holds {array}, and a device of the type `Cpu` or `Cuda` stores such an array in memory as an address, which slango cannot check, so declare the items as a `StructuredBuffer` or a pointer that is a parameter, or give the array a fixed length above 0"
            ),
            Self::Interface(interface) => format!(
                "holds {interface}, and slango cannot see which types implement it, one of which can hold a resource, and {ADDRESS}, so use a concrete type, or an `extern` type or a generic parameter that a link replaces by one"
            ),
            Self::Undescribed(value, advice) => format!(
                "holds {value} that Slang does not describe and that can hold a resource, and {ADDRESS}, so {advice}"
            ),
            Self::Vector(vector) => without_size(vector, VECTOR),
            Self::Deep => format!(
                "has types nested deeper than the {MAX_DEPTH} levels in which slango looks for a resource, and {ADDRESS}"
            ),
        };
        format!("leads to memory that {memory}")
    }
}

/// Returns the words for the value that `value` describes, whose size Slang does
/// not show, with what to declare instead.
fn without_size(value: &str, advice: &str) -> String {
    format!(
        "holds {value}, whose size Slang does not show, so that the shader reads what follows it from another place than reflection shows, so {advice}"
    )
}

/// Why Slang shows a wrong size for an `Optional`.
#[derive(Clone, Copy)]
enum WrongSize {
    /// Its value is an `Optional`, and Slang shows the flag of one of them only.
    Repeated,
    /// Its value is a type that stands for a pointer, for which the code needs no
    /// flag, but Slang shows one.
    Pointer,
}

impl WrongSize {
    fn noun(self) -> &'static str {
        match self {
            Self::Repeated => "an `Optional` in an `Optional`",
            Self::Pointer => "an `Optional` of a type that stands for a pointer",
        }
    }

    /// Returns the words for the `Optional` that `value` describes, with what to
    /// declare instead.
    fn words(self, value: &str) -> String {
        let (shown, advice) = match self {
            Self::Repeated => (
                "the size of one `Optional`",
                "use one `Optional`, or a structure with the value and flags of its own",
            ),
            Self::Pointer => (
                "a flag that the shader does not have",
                "use an `Optional` that names the pointer, such as `Optional<float*>`, or the pointer alone, which can be null",
            ),
        };
        format!(
            "holds {value}, for which Slang shows {shown}, so that the shader reads what follows it from another place than reflection shows, so {advice}"
        )
    }
}

impl Memory<'_> {
    fn type_name(&self) -> Result<String> {
        match self.ty {
            Some(ty) => self.name_of(ty),
            None => Ok("without a name".to_owned()),
        }
    }

    /// Returns the name of `ty`, a type here, with its type arguments only where few
    /// links lead here, because the arguments can double with each link.
    fn name_of(&self, ty: Type<'_>) -> Result<String> {
        if self.links > 1 {
            let name = ty.name().map_err(Error::compile)?;
            return Ok(name.unwrap_or_default().to_owned());
        }
        ty.full_name().map_err(Error::compile)
    }

    /// Returns words for `what` at this place.
    fn holds(&self, what: &str) -> Result<String> {
        let ty = self.type_name()?;
        Ok(if self.field.is_empty() {
            format!("{what} as a value of the type `{ty}`")
        } else {
            format!("{what} in the field `{}` of the type `{ty}`", self.field)
        })
    }
}

/// Returns words for the resource whose layout is `layout` of the kind `kind`,
/// or `None` for a value of another kind.
fn resource_noun(kind: TypeKind, layout: TypeLayout<'_>) -> Result<Option<&'static str>> {
    Ok(Some(match kind {
        TypeKind::SamplerState => "a sampler",
        TypeKind::ConstantBuffer => "a constant buffer",
        TypeKind::ParameterBlock => "a parameter block",
        TypeKind::TextureBuffer => "a texture buffer",
        TypeKind::ShaderStorageBuffer => "a storage buffer",
        TypeKind::Resource => {
            let shape = layout.ty().map(|ty| ty.resource_shape().base());
            match shape.transpose().map_err(Error::compile)? {
                Some(ResourceBaseShape::StructuredBuffer) => "a structured buffer",
                Some(ResourceBaseShape::ByteAddressBuffer) => "a byte-address buffer",
                Some(ResourceBaseShape::AccelerationStructure) => "an acceleration structure",
                Some(ResourceBaseShape::TextureBuffer) => "a typed buffer",
                Some(
                    ResourceBaseShape::Texture1d
                    | ResourceBaseShape::Texture2d
                    | ResourceBaseShape::Texture3d
                    | ResourceBaseShape::TextureCube,
                ) => "a texture",
                _ => "a resource",
            }
        }
        TypeKind::Feedback | TypeKind::DynamicResource => "a resource",
        _ => return Ok(None),
    }))
}

/// Returns the finding for the value at `place`, which Slang does not describe,
/// so that it could hold a resource.
fn undescribed(place: &Place<'_>) -> Result<Option<Found>> {
    let value = match &place.memory {
        Some(memory) if memory.field.is_empty() => {
            format!("a value of the type `{}`", memory.type_name()?)
        }
        Some(memory) => memory.holds("a value")?,
        None => "a value".to_owned(),
    };
    let reason = Reason::Undescribed(value, DESCRIBED);
    Ok(Some((place.parameter.clone(), reason)))
}

/// Returns the finding for the value with the layout `layout` at `place`, a type
/// of Slang that reflection shows as an empty structure.
fn hidden(place: &Place<'_>, layout: TypeLayout<'_>) -> Result<Found> {
    let ty = layout.ty();
    let short = ty.map(Type::name).transpose().map_err(Error::compile)?;
    let short = short.flatten();
    let advice = match short {
        Some("CoopVec") => VECTOR,
        Some("DifferentialPair") => PAIR,
        Some("DifferentialPtrPair") => POINTER_PAIR,
        _ => DESCRIBED,
    };
    let name = |ty: Type<'_>| match &place.memory {
        Some(memory) => memory.name_of(ty),
        None => ty.full_name().map_err(Error::compile),
    };
    let value = match ty {
        Some(ty) => format!("a value of the type `{}`", name(ty)?),
        None => "a value".to_owned(),
    };
    let reason = match &place.memory {
        Some(memory) => {
            let is_element = match (memory.ty, ty) {
                (Some(element), Some(ty)) => element.as_raw() == ty.as_raw(),
                _ => false,
            };
            let value = if is_element {
                value
            } else if ty.is_some() && memory.field.is_empty() {
                format!("{value} in the type `{}`", memory.type_name()?)
            } else {
                memory.holds(&value)?
            };
            match short {
                Some("CoopVec") => Reason::Vector(value),
                _ => Reason::Undescribed(value, advice),
            }
        }
        None => Reason::Hidden(value, advice),
    };
    Ok((place.parameter.clone(), reason))
}

/// Returns the finding for the value at `place` with the layout `layout` and the
/// declared type `declared` when [`wrong_size`] gives a reason for it, or for a
/// field of it when it is a `Tuple`.
fn misreported(
    layout: TypeLayout<'_>,
    declared: Option<Type<'_>>,
    place: &Place<'_>,
) -> Result<Option<Found>> {
    let own = match declared {
        Some(declared) => wrong_size(layout, declared)?,
        None => None,
    };
    let memory = place.memory.as_ref();
    let size = match own {
        Some(size) => Some(size),
        None => wrong_size_of_field(layout, memory.map_or(0, |memory| memory.links))?,
    };
    let Some(size) = size else {
        return Ok(None);
    };
    let value = memory.map(|memory| memory.holds(size.noun())).transpose()?;
    let reason = Reason::Misreported(size, value);
    Ok(Some((place.parameter.clone(), reason)))
}

/// Returns whether reflection shows no bytes for the layout `layout`.
fn has_no_size(layout: TypeLayout<'_>) -> bool {
    layout.size(ParameterCategory::Uniform).amount == LayoutSize::Finite(0)
}

/// Returns why Slang shows a wrong size for the value with the layout `layout` and
/// the declared type `declared`, or `None` for a type other than an `Optional` and
/// for one with the right size.
///
/// Each `Optional` has a flag of its own in the generated code, but the layout of
/// an `Optional` in an `Optional` is the `Tuple` with the flag of one. A pointer
/// has a pattern for its absence and needs no flag, and the layout of its
/// `Optional` is that of the pointer. For a type that stands for a pointer, such as
/// a type parameter, the layout is a `Tuple` with a flag all the same.
fn wrong_size(layout: TypeLayout<'_>, declared: Type<'_>) -> Result<Option<WrongSize>> {
    let mut ty = declared;
    while ty.name().map_err(Error::compile)? == Some("Conditional") {
        match ty.first_type_argument().map_err(Error::compile)? {
            Some(value) => ty = value,
            None => return Ok(None),
        }
    }
    let Some(value) = ty.optional_value().map_err(Error::compile)? else {
        return Ok(None);
    };
    let is_repeated = value.optional_value().map_err(Error::compile)?.is_some();
    wrong_size_of_optional(layout, is_repeated)
}

/// Returns what [`wrong_size`] does for an `Optional` with the layout `layout`,
/// whose value is an `Optional` as well when it `is_repeated`.
fn wrong_size_of_optional(layout: TypeLayout<'_>, is_repeated: bool) -> Result<Option<WrongSize>> {
    if !is_tuple(layout)? {
        return Ok(None);
    }
    let value = layout.field_layouts().next();
    let value = value.and_then(VariableLayout::type_layout);
    if value.and_then(|value| value.kind().ok()) == Some(TypeKind::Pointer) {
        return Ok(Some(WrongSize::Pointer));
    }
    Ok(is_repeated.then_some(WrongSize::Repeated))
}

/// Returns why Slang shows a wrong size for a field of the `Tuple` with the layout
/// `layout`, as [`wrong_size`] does.
///
/// Reflection gives the types of the fields only in the name of the `Tuple`. A type
/// of the shader with the name `Optional` is no `Tuple` in the layout of the field.
fn wrong_size_of_field(layout: TypeLayout<'_>, links: usize) -> Result<Option<WrongSize>> {
    let Some(ty) = layout.ty().filter(|_| links <= MAX_NAMED_LINKS) else {
        return Ok(None);
    };
    if !is_tuple(layout)? {
        return Ok(None);
    }
    let name = ty.full_name().map_err(Error::compile)?;
    for (argument, field) in type_arguments(&name).zip(layout.field_layouts()) {
        let mut argument = argument;
        while let Some(value) = argument.strip_prefix("Conditional<") {
            argument = value;
        }
        if let Some(value) = argument.strip_prefix("Optional<")
            && let Some(field) = field.type_layout()
            && let Some(size) = wrong_size_of_optional(field, value.starts_with("Optional<"))?
        {
            return Ok(Some(size));
        }
    }
    Ok(None)
}

/// Returns the type arguments in `name`, the name of a generic type, such as
/// `float` and `Optional<uint>` for `Tuple<float, Optional<uint>>`.
fn type_arguments(name: &str) -> impl Iterator<Item = &str> {
    let list = name.split_once('<').map_or("", |(_, list)| list);
    let mut depth = 0_usize;
    list.strip_suffix('>')
        .unwrap_or(list)
        .split(move |character| {
            match character {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            character == ',' && depth == 0
        })
        .map(str::trim)
}

/// How many buffers, pointers, and handles may lead to a type whose full name the
/// search reads, because the name can double with each of them.
const MAX_NAMED_LINKS: usize = 8;

/// Returns whether `ty`, a type in memory that `links` buffers, pointers, and
/// handles lead to, is a `Tuple` or a `Conditional` that can hold a handle. It
/// counts as one behind many links, where its name can be too long to read.
fn wraps_handle(ty: Type<'_>, links: usize) -> Result<bool> {
    let name = ty.name().map_err(Error::compile)?;
    if !matches!(name, Some("Tuple" | "Conditional")) {
        return Ok(false);
    }
    Ok(links > MAX_NAMED_LINKS
        || ty
            .full_name()
            .map_err(Error::compile)?
            .contains("DescriptorHandle<"))
}

/// Returns whether `declared` is a type parameter, for which the layout shows the
/// type that the program gives.
fn is_type_parameter(declared: Option<Type<'_>>) -> bool {
    declared.and_then(|ty| ty.kind().ok()) == Some(TypeKind::GenericTypeParameter)
}

/// Returns whether the array with the layout `layout` has no length, which a
/// length of 0 also stands for.
fn has_no_length(layout: TypeLayout<'_>) -> bool {
    let count = layout.ty().map(Type::element_count);
    matches!(count, Some(LayoutSize::Unbounded | LayoutSize::Finite(0)))
}

/// Returns why the device takes no value of the kind `kind` with the layout
/// `layout` in `memory`, or `None` for a value that the search looks into or that
/// holds no address. A resource counts as one of a handle when it `may_be_handle`.
fn refused_in(
    memory: &Memory<'_>,
    may_be_handle: bool,
    kind: TypeKind,
    layout: TypeLayout<'_>,
) -> Result<Option<Reason>> {
    if let Some(resource) = resource_noun(kind, layout)? {
        let resource = memory.holds(resource)?;
        return Ok(Some(if may_be_handle {
            Reason::Wrapped(resource)
        } else {
            Reason::Resource(resource)
        }));
    }
    Ok(match kind {
        TypeKind::Interface => Some(Reason::Interface(memory.holds("an interface")?)),
        TypeKind::Array if has_no_length(layout) => Some(Reason::Unbounded(
            memory.holds("an array without a length")?,
        )),
        _ => None,
    })
}

struct Search {
    /// The processor that runs the code of the program, if the target is one for CUDA
    /// or the CPU.
    processor: Option<Processor>,
    /// The structures that the search has met, each with whether it was in
    /// memory, so that the search ends for a type that leads to itself.
    met: HashSet<(NonNull<()>, bool)>,
}

impl Search {
    /// Returns the finding for the first parameter in `object`, the layout of the
    /// global parameters or of those of the entry point, that the code reads from
    /// another place than Slang shows.
    fn object(&self, object: TypeLayout<'_>, holder: Holder) -> Result<Option<Found>> {
        let contents = match object.kind().map_err(Error::compile)? {
            TypeKind::ConstantBuffer => object.element_type_layout(),
            _ => Some(object),
        };
        match contents {
            Some(contents) => self.moved(contents, &Place::default(), holder),
            None => Ok(None),
        }
    }

    /// Returns the finding for the first value in the one at `place` with the layout
    /// `layout` in `holder` that the code reads from another place than Slang shows, when
    /// the target is one for the processor whose code has other places in `holder`.
    fn moved(
        &self,
        layout: TypeLayout<'_>,
        place: &Place<'_>,
        holder: Holder,
    ) -> Result<Option<Found>> {
        let processor = holder.processor();
        if self.processor != Some(processor) {
            return Ok(None);
        }
        match moved_value(layout, holder)? {
            Some(moved) => found_moved(place, processor, moved).map(Some),
            None => Ok(None),
        }
    }

    /// Searches the value with the layout `layout` and the declared type
    /// `declared` at `place`.
    ///
    /// The layout shows what a link puts in place of an `extern` type or a type
    /// parameter, and the fields of the structure that a structure extends.
    /// Only the declared type tells a handle from its resource, which has the
    /// same layout on these devices.
    fn value<'l>(
        &mut self,
        layout: TypeLayout<'l>,
        declared: Option<Type<'l>>,
        place: &Place<'l>,
    ) -> Result<Option<Found>> {
        if place.depth > MAX_DEPTH {
            return Ok(Some((place.parameter.clone(), Reason::Deep)));
        }
        if let Some(found) = misreported(layout, declared, place)? {
            return Ok(Some(found));
        }
        if let Some(declared) = declared
            && let Some((layout, value)) = optional_value(layout, declared)?
        {
            return self.value(layout, Some(value), &place.deeper());
        }
        let is_handle = match declared {
            Some(declared) => declared.is_descriptor_handle().map_err(Error::compile)?,
            None => false,
        };
        if layout.hides_contents().map_err(Error::compile)?
            && (place.memory.is_some() || (layout.ty().is_some() && has_no_size(layout)))
        {
            return hidden(place, layout).map(Some);
        }
        let mut place = Cow::Borrowed(place);
        if let Some(links) = place.memory.as_ref().map(|memory| memory.links) {
            for ty in [declared, layout.ty()].into_iter().flatten() {
                if !place.wrapped && wraps_handle(ty, links)? {
                    place.to_mut().wrapped = true;
                }
            }
        }
        let place = &*place;
        let kind = layout.kind().unwrap_or(TypeKind::None);
        let may_be_handle = place.wrapped || is_type_parameter(declared);
        if !is_handle
            && let Some(memory) = &place.memory
            && let Some(reason) = refused_in(memory, may_be_handle, kind, layout)?
        {
            return Ok(Some((place.parameter.clone(), reason)));
        }
        let mut behind = place.clone();
        if is_handle {
            behind.depth += 1;
        }
        match kind {
            TypeKind::Struct => self.fields(layout, place),
            TypeKind::Array => match layout.element_type_layout() {
                Some(element) => {
                    let place = place.deeper();
                    let shown = layout.ty().and_then(Type::element_type);
                    if let Some(found) = misreported(element, shown, &place)? {
                        return Ok(Some(found));
                    }
                    self.value(element, declared.and_then(Type::element_type), &place)
                }
                None => undescribed(place),
            },
            TypeKind::ConstantBuffer | TypeKind::ParameterBlock => {
                let declared = layout.ty().and_then(Type::element_type);
                let contents = if is_handle {
                    place.memory_of(declared)
                } else {
                    place.clone()
                };
                match layout.element_type_layout() {
                    Some(element) if layout.ty().is_some() => {
                        self.contents(element, declared, &contents, Holder::Object)
                    }
                    Some(element) => self.value(element, declared, &contents),
                    None => undescribed(place),
                }
            }
            TypeKind::Resource
            | TypeKind::TextureBuffer
            | TypeKind::Pointer
            | TypeKind::ShaderStorageBuffer => self.behind(layout, kind, &behind),
            TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Enum
                if layout.ty().and_then(|ty| ty.kind().ok()) != Some(TypeKind::Struct) =>
            {
                Ok(None)
            }
            TypeKind::Interface
            | TypeKind::SamplerState
            | TypeKind::Feedback
            | TypeKind::DynamicResource => Ok(None),
            _ if place.memory.is_some() => undescribed(place),
            _ if has_no_size(layout) && !passes_between_stages(layout) => {
                hidden(place, layout).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Returns the finding for the first value behind the layouts `open` that the code
    /// reads from another place than Slang shows, for every layout of each type.
    ///
    /// Slang gives a structure that leads to itself several layouts with other places,
    /// and [`Self::value`] looks into the first one alone. Their number is finite, but
    /// it can be large, and one can lead to the next in a long chain.
    fn every_layout<'l>(
        &self,
        mut open: VecDeque<(TypeLayout<'l>, Place<'l>)>,
    ) -> Result<Option<Found>> {
        let mut met = HashSet::new();
        while let Some((layout, place)) = open.pop_front() {
            if !met.insert(layout.as_raw()) {
                continue;
            }
            let kind = layout.kind().unwrap_or(TypeKind::None);
            let (place, holder) = match kind {
                TypeKind::Struct => {
                    for field in layout.field_layouts() {
                        if let Some(layout) = field.type_layout() {
                            open.push_back((layout, place.field(&name_of(field)?)));
                        }
                    }
                    continue;
                }
                TypeKind::Array => (place, None),
                TypeKind::ConstantBuffer | TypeKind::ParameterBlock => {
                    (place, layout.ty().map(|_| Holder::Object))
                }
                TypeKind::Resource
                | TypeKind::TextureBuffer
                | TypeKind::Pointer
                | TypeKind::ShaderStorageBuffer => match self.element(layout, kind)? {
                    Some((ty, holder)) => (place.memory_of(ty), Some(holder)),
                    None => continue,
                },
                _ => continue,
            };
            let Some(element) = layout.element_type_layout() else {
                continue;
            };
            if let Some(holder) = holder
                && let Some(found) = self.moved(element, &place, holder)?
            {
                return Ok(Some(found));
            }
            open.push_back((element, place));
        }
        Ok(None)
    }

    /// Searches the memory that the buffer or the pointer at `place` of the kind `kind`
    /// with the layout `layout` leads to, if any.
    fn behind<'l>(
        &mut self,
        layout: TypeLayout<'l>,
        kind: TypeKind,
        place: &Place<'l>,
    ) -> Result<Option<Found>> {
        match self.element(layout, kind)? {
            Some((element, holder)) => {
                self.memory(layout.element_type_layout(), element, place, holder)
            }
            None => Ok(None),
        }
    }

    /// Returns the type of the values that the buffer or the pointer of the kind `kind`
    /// with the layout `layout` leads to, and what holds them, or `None` when it leads
    /// to none.
    fn element<'l>(
        &self,
        layout: TypeLayout<'l>,
        kind: TypeKind,
    ) -> Result<Option<(Option<Type<'l>>, Holder)>> {
        let ty = layout.ty();
        Ok(Some(match kind {
            TypeKind::Resource => match ty {
                Some(ty) if ty.is_structured_buffer() => {
                    (ty.structured_buffer_element(), Holder::Memory)
                }
                _ => return Ok(None),
            },
            TypeKind::TextureBuffer => (ty.and_then(Type::element_type), Holder::Memory),
            _ => {
                let pointee = ty.map(Type::first_type_argument).transpose();
                let holder = match (kind, self.processor) {
                    (TypeKind::Pointer, Some(processor)) => Holder::Pointee(processor),
                    _ => Holder::Memory,
                };
                (pointee.map_err(Error::compile)?.flatten(), holder)
            }
        }))
    }

    fn fields<'l>(&mut self, layout: TypeLayout<'l>, place: &Place<'l>) -> Result<Option<Found>> {
        if let Some(ty) = layout.ty()
            && !self
                .met
                .insert((ty.as_raw().cast(), place.memory.is_some()))
        {
            return Ok(None);
        }
        for field in layout.field_layouts() {
            let Some(field_layout) = field.type_layout() else {
                return undescribed(place);
            };
            let place = place.field(&name_of(field)?);
            let found = self.value(field_layout, declared_type(field), &place)?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// Searches the contents of a buffer or a block with the layout `layout` and the
    /// declared type `declared` at `place` in `holder`, also for a value that the code
    /// reads from another place than Slang shows.
    fn contents<'l>(
        &mut self,
        layout: TypeLayout<'l>,
        declared: Option<Type<'l>>,
        place: &Place<'l>,
        holder: Holder,
    ) -> Result<Option<Found>> {
        if let Some(found) = self.value(layout, declared, place)? {
            return Ok(Some(found));
        }
        self.moved(layout, place, holder)
    }

    /// Searches the memory with elements of the type `ty` that the value at
    /// `place` leads to, which have the layout `layout` in `holder`. Without a layout
    /// it asks for none, because the request ends the process for a type that names
    /// an `extern` type.
    fn memory<'l>(
        &mut self,
        layout: Option<TypeLayout<'l>>,
        ty: Option<Type<'l>>,
        place: &Place<'l>,
        holder: Holder,
    ) -> Result<Option<Found>> {
        match layout {
            Some(layout) => self.contents(layout, ty, &place.memory_of(ty), holder),
            None => undescribed(place),
        }
    }
}
