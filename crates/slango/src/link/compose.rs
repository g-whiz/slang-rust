use std::collections::BTreeMap;

use slang_compiler::reflection::{Function, ProgramLayout, Type, TypeKind};
use slang_compiler::{
    Component, ComponentType, Diagnostics, EntryPoint, LinkedProgram, Session, SpecializationArg,
};

use super::{LINK, LinkOptions, Specialization, TypeConformance, invalid, not_found, quoted};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{
    self, Binding, CompiledRayTracing, CompiledRender, Messages, Rejection, RenderStage, Resource,
    Role, UniformBlock, Usage,
};
use crate::module::{Loaded, RejectedKernel};

/// A module of a composition, with the name that it was loaded under.
#[derive(Clone, Copy)]
pub(crate) struct Part<'m> {
    pub(crate) name: &'m str,
    pub(crate) module: &'m slang_compiler::Module,
}

/// The modules, the type conformances, and the entry points that one load
/// or one link puts into its programs, from which a backend links the
/// program of all entry points and the program of each pipeline.
pub(crate) struct Composition {
    session: Session,
    modules: Vec<slang_compiler::Module>,
    /// The modules composed and specialized with the global type arguments,
    /// which stands in for them in every program.
    specialized: Option<ComponentType>,
    conformances: Vec<slang_compiler::TypeConformance>,
    entry_points: Vec<EntryComponent>,
    generic: Vec<GenericEntryPoint>,
}

/// An entry point of a composition: one of the source, or the specialization
/// of a generic one under the name of its variant.
enum EntryComponent {
    Source(EntryPoint),
    Variant(ComponentType),
}

impl EntryComponent {
    fn component(&self) -> Component<'_> {
        match self {
            Self::Source(entry_point) => Component::EntryPoint(entry_point),
            Self::Variant(variant) => Component::ComponentType(variant),
        }
    }
}

/// A generic entry point that no specialization gives its types, for which
/// Slang generates no code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GenericEntryPoint {
    name: String,
    role: Role,
}

impl Composition {
    /// Returns the composition of `module` with all its entry points that are
    /// not generic, in the order of the module.
    pub(crate) fn of_module(module: &slang_compiler::Module) -> Result<Self> {
        let mut entry_points = Vec::new();
        let mut generic = Vec::new();
        for entry_point in entry_points_of(module)? {
            if is_generic(&entry_point) {
                generic.extend(generic_entry_point(&entry_point)?);
            } else {
                entry_points.push(EntryComponent::Source(entry_point));
            }
        }
        Ok(Self {
            session: module.session().clone(),
            modules: vec![module.clone()],
            specialized: None,
            conformances: Vec::new(),
            entry_points,
            generic,
        })
    }

    /// Returns the composition of `listed`, which holds at least one module
    /// and only modules of `session`, in their order, with `options`.
    pub(crate) fn of_parts(
        session: &Session,
        listed: &[Part<'_>],
        options: &LinkOptions,
        messages: &Messages,
    ) -> Result<Self> {
        let types = Types::new(session, listed, options)?;
        let mut candidates = Vec::new();
        for part in listed {
            for entry_point in entry_points_of(part.module)? {
                if let Some(name) = entry_point.name().map_err(Error::compile)? {
                    candidates.push(Candidate {
                        name: name.to_owned(),
                        module: part.name,
                        entry_point,
                        variant: None,
                    });
                }
            }
        }
        let mut variants = Vec::with_capacity(options.specializations.len());
        for specialization in &options.specializations {
            variants.push(variant(
                session,
                specialization,
                &candidates,
                &types,
                messages,
            )?);
        }
        candidates.retain(|candidate| {
            !is_generic(&candidate.entry_point)
                || !options
                    .specializations
                    .iter()
                    .any(|specialization| specialization.entry_point == candidate.name)
        });
        candidates.extend(variants);
        let candidates = select(candidates, options.entry_points.as_deref())?;
        let mut entry_points = Vec::new();
        let mut generic = Vec::new();
        for candidate in candidates {
            let Candidate {
                entry_point,
                variant,
                ..
            } = candidate;
            match variant {
                Some(variant) => entry_points.push(EntryComponent::Variant(variant)),
                None if is_generic(&entry_point) => {
                    generic.extend(generic_entry_point(&entry_point)?);
                }
                None => entry_points.push(EntryComponent::Source(entry_point)),
            }
        }
        let modules: Vec<_> = listed.iter().map(|part| part.module.clone()).collect();
        let specialized = global_arguments(session, &modules, options, &types, messages)?;
        let conformances = options
            .type_conformances
            .iter()
            .map(|given| conformance(session, given, &types, messages))
            .collect::<Result<_>>()?;
        Ok(Self {
            session: session.clone(),
            modules,
            specialized,
            conformances,
            entry_points,
            generic,
        })
    }

    /// Links the program of every entry point of the composition, each at its
    /// position. `messages` keeps the messages of Slang.
    pub(crate) fn link_all(&self, messages: &Messages) -> Result<LinkedProgram> {
        self.link(0..self.entry_points.len(), messages)
    }

    /// Links the program of the entry points at `positions`, in that order.
    /// `messages` keeps the messages of Slang.
    pub(crate) fn link(
        &self,
        positions: impl IntoIterator<Item = usize>,
        messages: &Messages,
    ) -> Result<LinkedProgram> {
        let mut components: Vec<Component<'_>> = match &self.specialized {
            Some(specialized) => vec![Component::ComponentType(specialized)],
            None => self.modules.iter().map(Component::Module).collect(),
        };
        components.extend(self.conformances.iter().map(Component::TypeConformance));
        for position in positions {
            let entry_point = self.entry_points.get(position).ok_or_else(|| {
                Error::new(ErrorKind::Compile, LINK).with_detail(format!(
                    "Slang reports an entry point at the position {position}, past the {} of the program",
                    self.entry_points.len()
                ))
            })?;
            components.push(entry_point.component());
        }
        layout::link_components(&self.session, &components, messages)
    }

    /// Returns the generic entry points that the composition leaves out.
    pub(crate) fn into_generic(self) -> Vec<GenericEntryPoint> {
        self.generic
    }

    /// Returns the generic entry points that the composition leaves out, and
    /// keeps none.
    #[cfg(feature = "rhi")]
    pub(crate) fn take_generic(&mut self) -> Vec<GenericEntryPoint> {
        std::mem::take(&mut self.generic)
    }
}

impl Loaded {
    /// Records each of `generic` as an entry point that cannot be used, those
    /// of ray tracing stages only with `ray_tracing`.
    pub(crate) fn leave_out(&mut self, generic: Vec<GenericEntryPoint>, ray_tracing: bool) {
        for GenericEntryPoint { name, role } in generic {
            let rejection = Rejection {
                kind: ErrorKind::InvalidArgument,
                detail: format!(
                    "the {} `{name}` is generic, so give it its types with a `Specialization` in a link of its module",
                    role.noun()
                ),
                diagnostics: Diagnostics::default(),
            };
            let stage = match role {
                Role::Kernel => {
                    self.rejected.push(RejectedKernel { name, rejection });
                    continue;
                }
                Role::RayTracing(stage) => {
                    if ray_tracing {
                        self.ray_tracing.push(CompiledRayTracing {
                            name,
                            stage,
                            usable: Err(rejection),
                        });
                    }
                    continue;
                }
                Role::Vertex => RenderStage::Vertex,
                Role::Fragment => RenderStage::Fragment,
            };
            self.render.push(CompiledRender {
                name,
                stage,
                usable: Err(rejection),
            });
        }
    }

    /// Turns each entry point into a rejection that uses a parameter whose
    /// path another of its parameters has, because a program can set only one
    /// of the two. `listed` are the modules of the link.
    pub(crate) fn refuse_ambiguous(&mut self, listed: &[Part<'_>]) -> Result<()> {
        for (layout, kernel) in std::mem::take(&mut self.kernels) {
            match ambiguous(&layout.bindings, layout.immediates.as_ref()) {
                None => self.kernels.push((layout, kernel)),
                Some(path) => {
                    let rejection = ambiguity(Role::Kernel, &layout.name, path, listed)?;
                    self.rejected.push(RejectedKernel {
                        name: layout.name,
                        rejection,
                    });
                }
            }
        }
        for record in &mut self.render {
            let Ok(usable) = &record.usable else {
                continue;
            };
            let layout = &usable.layout;
            if let Some(path) = ambiguous(&layout.bindings, layout.immediates.as_ref()) {
                let role = match record.stage {
                    RenderStage::Vertex => Role::Vertex,
                    RenderStage::Fragment => Role::Fragment,
                };
                record.usable = Err(ambiguity(role, &record.name, path, listed)?);
            }
        }
        for record in &mut self.ray_tracing {
            let Ok(layout) = &record.usable else {
                continue;
            };
            if let Some(path) = ambiguous(&layout.bindings, None) {
                let role = Role::RayTracing(record.stage);
                record.usable = Err(ambiguity(role, &record.name, path, listed)?);
            }
        }
        Ok(())
    }
}

/// Returns the first path in alphabetical order that two parameters among
/// `bindings` and `immediates` have and of which the entry point uses one, or
/// `None` when there is none. The usage of a plain value is that of its block.
///
/// The value of a constant buffer that holds no structure has the path of the
/// buffer, and the two are one parameter.
pub(super) fn ambiguous<'l>(
    bindings: &'l [Binding],
    immediates: Option<&'l UniformBlock>,
) -> Option<&'l str> {
    let mut parameters: BTreeMap<&str, (usize, bool)> = BTreeMap::new();
    let mut add = |path: &'l str, used: bool| {
        let (count, any_used) = parameters.entry(path).or_default();
        *count += 1;
        *any_used |= used;
    };
    for binding in bindings {
        let used = binding.usage == Usage::Used;
        if !binding.path.is_empty() {
            add(&binding.path, used);
        }
        if let Resource::UniformBuffer(block) = &binding.resource {
            for path in paths(block).filter(|path| *path != binding.path) {
                add(path, used);
            }
        }
    }
    for path in immediates.into_iter().flat_map(paths) {
        add(path, true);
    }
    parameters
        .into_iter()
        .find(|(_, (count, used))| *count > 1 && *used)
        .map(|(path, _)| path)
}

fn paths(block: &UniformBlock) -> impl Iterator<Item = &str> {
    let values = block.values.iter().map(|value| value.path.as_str());
    let pointers = block.pointers.iter().map(|pointer| pointer.path.as_str());
    values.chain(pointers)
}

/// Returns the rejection of the entry point `name` of the role `role`, which
/// has two parameters at `path`. It names the modules of `listed` that have a
/// global parameter of the first name of the path when there are several.
fn ambiguity(role: Role, name: &str, path: &str, listed: &[Part<'_>]) -> Result<Rejection> {
    let root = path.split(['.', '[']).next().unwrap_or(path);
    let mut modules = Vec::new();
    for part in listed {
        if has_global(part.module, root)? {
            modules.push(part.name);
        }
    }
    let origin = if modules.len() > 1 {
        format!(
            ", which come from the modules {} or their imports",
            quoted(&modules)
        )
    } else {
        String::new()
    };
    Ok(Rejection {
        kind: ErrorKind::InvalidArgument,
        detail: format!(
            "the {} `{name}` has two parameters at the path `{path}`{origin}, and a program can set only one of them, so give one of them another name",
            role.noun()
        ),
        diagnostics: Diagnostics::default(),
    })
}

/// Returns whether `module` or a module that it imports has a global
/// parameter named `name`.
fn has_global(module: &slang_compiler::Module, name: &str) -> Result<bool> {
    let target = module.session().target_index(0).map_err(Error::compile)?;
    let layout = module.layout(target).map_err(Error::compile)?.into_value();
    for parameter in layout.parameter_layouts() {
        let Some(variable) = parameter.variable() else {
            continue;
        };
        if variable.name().map_err(Error::compile)? == Some(name) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// An entry point that a link can compile, with its name in the result and
/// the name of its module.
struct Candidate<'m> {
    name: String,
    module: &'m str,
    /// The entry point of the source, the generic one for a specialization.
    entry_point: EntryPoint,
    /// The specialization, or `None` for an entry point as the source has it.
    variant: Option<ComponentType>,
}

impl Candidate<'_> {
    /// Returns where the candidate comes from, for the text of an error.
    fn origin(&self) -> String {
        let of = if self.variant.is_some() {
            "a specialization of an entry point"
        } else {
            "one"
        };
        format!("{of} of the module `{}`", self.module)
    }
}

fn entry_points_of(module: &slang_compiler::Module) -> Result<Vec<EntryPoint>> {
    module
        .entry_points()
        .map_err(Error::compile)?
        .collect::<slang_compiler::Result<_>>()
        .map_err(Error::compile)
}

fn is_generic(entry_point: &EntryPoint) -> bool {
    entry_point
        .function()
        .is_some_and(|function| function.generic_container().is_some())
}

/// Returns the record of the generic entry point `entry_point`, or `None` for
/// one of a stage that a load ignores.
fn generic_entry_point(entry_point: &EntryPoint) -> Result<Option<GenericEntryPoint>> {
    let role = role_of(entry_point)?;
    let name = entry_point.name().map_err(Error::compile)?;
    Ok(name.zip(role).map(|(name, role)| GenericEntryPoint {
        name: name.to_owned(),
        role,
    }))
}

/// Returns the role of `entry_point`, or `None` for one of a stage that a load
/// ignores.
fn role_of(entry_point: &EntryPoint) -> Result<Option<Role>> {
    let target = entry_point
        .session()
        .target_index(0)
        .map_err(Error::compile)?;
    let layout = entry_point
        .layout(target)
        .map_err(Error::compile)?
        .into_value();
    match layout.entry_point_layouts().next() {
        Some(reflected) => layout::role_of(reflected),
        None => Ok(None),
    }
}

/// Returns the candidates that `names` names, or all of them without `names`.
///
/// It fails when `names` holds a name that no candidate has, and when two of
/// the returned candidates have one name and one stage, except a stage that a
/// load ignores.
fn select<'m>(
    mut candidates: Vec<Candidate<'m>>,
    names: Option<&[String]>,
) -> Result<Vec<Candidate<'m>>> {
    if let Some(names) = names {
        if let Some(missing) = names
            .iter()
            .find(|name| !candidates.iter().any(|candidate| candidate.name == **name))
        {
            return Err(unknown_entry_point(missing, &candidates));
        }
        candidates.retain(|candidate| names.contains(&candidate.name));
    }
    for (position, candidate) in candidates.iter().enumerate() {
        for earlier in candidates.iter().take(position) {
            if earlier.name != candidate.name {
                continue;
            }
            let Some(role) = role_of(&candidate.entry_point)? else {
                continue;
            };
            if role_of(&earlier.entry_point)? != Some(role) {
                continue;
            }
            let remedy = if earlier.variant.is_some() || candidate.variant.is_some() {
                "a specialization another name with `Specialization::with_name`"
            } else {
                "one of them another name"
            };
            return Err(invalid(format!(
                "the link has two {}s named `{}`, {} and {}, so give {remedy}",
                role.noun(),
                candidate.name,
                earlier.origin(),
                candidate.origin()
            )));
        }
    }
    Ok(candidates)
}

fn unknown_entry_point(name: &str, candidates: &[Candidate<'_>]) -> Error {
    if candidates.is_empty() {
        return not_found(format!(
            "no entry point is named `{name}`, because the modules have none"
        ));
    }
    let names: Vec<&str> = candidates
        .iter()
        .map(|candidate| candidate.name.as_str())
        .collect();
    not_found(format!(
        "no entry point is named `{name}`, and the entry points are {}",
        quoted(&names)
    ))
}

/// Specializes the entry point of `specialization` among `candidates` under
/// the name that it gives. Among several of that name, it takes the generic
/// one, and fails when more than one is generic.
fn variant<'m>(
    session: &Session,
    specialization: &Specialization,
    candidates: &[Candidate<'m>],
    types: &Types<'_>,
    messages: &Messages,
) -> Result<Candidate<'m>> {
    let name = &specialization.entry_point;
    if !candidates.iter().any(|candidate| candidate.name == *name) {
        return Err(unknown_entry_point(name, candidates));
    }
    let mut found = candidates
        .iter()
        .filter(|candidate| candidate.name == *name && is_generic(&candidate.entry_point));
    let Some(Candidate {
        module,
        entry_point,
        ..
    }) = found.next()
    else {
        return Err(invalid(format!(
            "the entry point `{name}` is not generic, so it takes no type arguments"
        )));
    };
    if let Some(other) = found.next() {
        return Err(invalid(format!(
            "a specialization names the entry point `{name}`, and both the module `{module}` and the module `{}` have a generic one, so give one of them another name",
            other.module
        )));
    }
    if let Some(value) = value_parameter(entry_point)? {
        return Err(invalid(format!(
            "the entry point `{name}` has the generic parameter `{value}`, which is a value, and a specialization gives types only, so declare the value as an `extern static const` that another module exports"
        )));
    }
    let composed = messages.keep(
        session
            .compose(&[Component::EntryPoint(entry_point)])
            .map_err(Error::compile)?,
    );
    let expected = composed
        .specialization_param_count()
        .map_err(Error::compile)?;
    let given = specialization.arguments.len();
    if expected != given {
        return Err(invalid(format!(
            "the entry point `{name}` takes {expected} type arguments, and its specialization gives {given}"
        )));
    }
    let arguments = types.arguments(&specialization.arguments)?;
    let specialized = composed.specialize(&arguments).map_err(|error| {
        Error::compile(error).with_detail(format!(
            "specializing the entry point `{}` with {}",
            described(entry_point.function(), name),
            quoted(&specialization.arguments)
        ))
    })?;
    let specialized = messages.keep(specialized);
    let variant = match &specialization.name {
        None => specialized,
        Some(new_name) => specialized
            .rename_entry_point(new_name)
            .map_err(Error::compile)?,
    };
    Ok(Candidate {
        name: specialization.name().to_owned(),
        module,
        entry_point: entry_point.clone(),
        variant: Some(variant),
    })
}

/// Returns the name of the first parameter of the generic entry point
/// `entry_point` that is a value, such as `N` for `let N : int`, or `None`
/// when all are types.
fn value_parameter(entry_point: &EntryPoint) -> Result<Option<String>> {
    let Some(generic) = entry_point.function().and_then(Function::generic_container) else {
        return Ok(None);
    };
    let Some(parameter) = generic.value_parameters().next() else {
        return Ok(None);
    };
    let name = parameter.name().map_err(Error::compile)?;
    Ok(Some(name.unwrap_or_default().to_owned()))
}

/// Returns the name of a generic function with its type parameters and the
/// interfaces that each must implement, such as `shade<T : IMaterial>`, or
/// `name` alone when Slang does not report them.
fn described(function: Option<Function<'_>>, name: &str) -> String {
    let Some(generic) = function.and_then(Function::generic_container) else {
        return name.to_owned();
    };
    let parameters: Vec<String> = generic
        .type_parameters()
        .filter_map(|parameter| {
            let parameter_name = parameter.name().ok()??;
            let constraints: Vec<String> = generic
                .type_parameter_constraints(parameter)
                .ok()?
                .filter_map(|constraint| constraint.full_name().ok())
                .collect();
            Some(if constraints.is_empty() {
                parameter_name.to_owned()
            } else {
                format!("{parameter_name} : {}", constraints.join(" & "))
            })
        })
        .collect();
    format!("{name}<{}>", parameters.join(", "))
}

/// Composes `modules` and specializes them with the global type arguments of
/// `options`, or returns `None` when the modules take none. It fails when the
/// options give another number of them than the modules take.
fn global_arguments(
    session: &Session,
    modules: &[slang_compiler::Module],
    options: &LinkOptions,
    types: &Types<'_>,
    messages: &Messages,
) -> Result<Option<ComponentType>> {
    let names = &options.global_arguments;
    let components: Vec<Component<'_>> = modules.iter().map(Component::Module).collect();
    let composed = session.compose(&components).map_err(Error::compile)?;
    let expected = composed
        .value
        .specialization_param_count()
        .map_err(Error::compile)?;
    let given = names.len();
    if given < expected {
        return Err(invalid(format!(
            "the modules take {expected} global type arguments, and the options give {given}, so {} missing. Give one for each `type_param` with `LinkOptions::with_global_arguments`. A global parameter of an interface type counts as well, and slango does not support one, so declare a `type_param` and a parameter of that type instead",
            match expected - given {
                1 => "1 is".to_owned(),
                missing => format!("{missing} are"),
            }
        )));
    }
    if given > expected {
        return Err(invalid(format!(
            "the modules take {expected} global type arguments, and the options give {given}"
        )));
    }
    if names.is_empty() {
        return Ok(None);
    }
    let composed = messages.keep(composed);
    let arguments = types.arguments(names)?;
    let specialized = composed.specialize(&arguments).map_err(|error| {
        Error::compile(error).with_detail(format!(
            "specializing the global type parameters with {}",
            quoted(names)
        ))
    })?;
    Ok(Some(messages.keep(specialized)))
}

/// Records that the type of `given` implements its interface.
fn conformance(
    session: &Session,
    given: &TypeConformance,
    types: &Types<'_>,
    messages: &Messages,
) -> Result<slang_compiler::TypeConformance> {
    let ty = types.find(&given.ty)?;
    let interface = types.find(&given.interface)?;
    if interface.kind().map_err(Error::compile)? != TypeKind::Interface {
        return Err(invalid(format!(
            "`{}` is not an interface, so `{}` cannot conform to it",
            given.interface, given.ty
        )));
    }
    let conformance = session
        .type_conformance(ty, interface, given.id)
        .map_err(|error| {
            Error::new(ErrorKind::Compile, LINK)
                .with_detail(format!(
                    "the type `{}` does not implement the interface `{}`",
                    given.ty, given.interface
                ))
                .with_diagnostics(error.diagnostics().clone())
        })?;
    Ok(messages.keep(conformance))
}

/// The layout of each module of a link on its own, in which the names of
/// types are looked up. It is empty when the options name no type.
struct Types<'m> {
    layouts: Vec<(&'m str, ProgramLayout<'m>)>,
}

impl<'m> Types<'m> {
    fn new(session: &Session, listed: &[Part<'m>], options: &LinkOptions) -> Result<Self> {
        let names_types = !options.type_conformances.is_empty()
            || !options.global_arguments.is_empty()
            || !options.specializations.is_empty();
        if !names_types {
            return Ok(Self {
                layouts: Vec::new(),
            });
        }
        let target = session.target_index(0).map_err(Error::compile)?;
        let layouts = listed
            .iter()
            .map(|part| {
                let layout = part.module.layout(target).map_err(Error::compile)?;
                Ok((part.name, layout.into_value()))
            })
            .collect::<Result<_>>()?;
        Ok(Self { layouts })
    }

    /// Returns the type that `name` names in the modules.
    ///
    /// Modules that import the declaration of one type report the same type.
    /// Two types mean two declarations of one name.
    fn find(&self, name: &str) -> Result<Type<'m>> {
        let mut found: Option<(&str, Type<'m>)> = None;
        for (module, layout) in &self.layouts {
            let Some(ty) = layout.find_type_by_name(name).map_err(Error::compile)? else {
                continue;
            };
            match found {
                Some((first, other)) if other != ty => {
                    return Err(invalid(format!(
                        "the name `{name}` is one type in the module `{first}` and another in the module `{module}`, so put each in a namespace of its own"
                    )));
                }
                Some(_) => {}
                None => found = Some((module, ty)),
            }
        }
        found.map(|(_, ty)| ty).ok_or_else(|| {
            let modules: Vec<&str> = self.layouts.iter().map(|(module, _)| *module).collect();
            not_found(format!(
                "no type is named `{name}` in the modules {}",
                quoted(&modules)
            ))
        })
    }

    fn arguments(&self, names: &[String]) -> Result<Vec<SpecializationArg<'m>>> {
        names
            .iter()
            .map(|name| self.find(name).map(SpecializationArg::Type))
            .collect()
    }
}
