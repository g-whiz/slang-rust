use slang_compiler::{Component, ComponentType, EntryPoint, LinkedProgram, Session};

use super::{LOAD, Messages, Role, link_components, role_of};
use crate::error::{Error, ErrorKind, Result};

/// The modules, the type conformances, and the entry points that one load
/// or one link puts into its programs, from which a backend links the
/// program of all entry points and the program of each pipeline.
pub(crate) struct Composition {
    pub(crate) session: Session,
    pub(crate) modules: Vec<slang_compiler::Module>,
    /// The modules composed and specialized with the global type arguments,
    /// which stands in for them in every program.
    pub(crate) specialized: Option<ComponentType>,
    pub(crate) conformances: Vec<slang_compiler::TypeConformance>,
    pub(crate) entry_points: Vec<EntryComponent>,
    /// The generic entry points that the programs leave out.
    pub(crate) generic: Vec<GenericEntryPoint>,
}

/// An entry point of a composition: one of the source, or the specialization
/// of a generic one under the name of its variant.
pub(crate) enum EntryComponent {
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
    pub(crate) name: String,
    pub(crate) role: Role,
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
                Error::new(ErrorKind::Compile, LOAD).with_detail(format!(
                    "Slang reports an entry point at the position {position}, past the {} of the program",
                    self.entry_points.len()
                ))
            })?;
            components.push(entry_point.component());
        }
        link_components(&self.session, &components, messages)
    }
}

pub(crate) fn entry_points_of(module: &slang_compiler::Module) -> Result<Vec<EntryPoint>> {
    module
        .entry_points()
        .map_err(Error::compile)?
        .collect::<slang_compiler::Result<_>>()
        .map_err(Error::compile)
}

pub(crate) fn is_generic(entry_point: &EntryPoint) -> bool {
    entry_point
        .function()
        .is_some_and(|function| function.generic_container().is_some())
}

/// Returns the record of the generic entry point `entry_point`, or `None` for
/// one of a stage that a load ignores.
pub(crate) fn generic_entry_point(entry_point: &EntryPoint) -> Result<Option<GenericEntryPoint>> {
    let role = entry_point_role(entry_point)?;
    let name = entry_point.name().map_err(Error::compile)?;
    Ok(name.zip(role).map(|(name, role)| GenericEntryPoint {
        name: name.to_owned(),
        role,
    }))
}

/// Returns the role of `entry_point`, or `None` for one of a stage that a load
/// ignores.
pub(crate) fn entry_point_role(entry_point: &EntryPoint) -> Result<Option<Role>> {
    let target = entry_point
        .session()
        .target_index(0)
        .map_err(Error::compile)?;
    let layout = entry_point
        .layout(target)
        .map_err(Error::compile)?
        .into_value();
    match layout.entry_point_layouts().next() {
        Some(reflected) => role_of(reflected),
        None => Ok(None),
    }
}
