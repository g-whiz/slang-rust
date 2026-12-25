use std::borrow::Cow;
use std::collections::HashSet;
use std::rc::Rc;

use super::{Address, Argument, Arguments, CallArgument, Parameters, Read, Subject, mismatch};
use crate::acceleration::ReadUpdates;
use crate::device::Device;
use crate::error::Result;
use crate::layout::{Access, Binding, HandleType, Resource, UniformBlock, Usage};
use crate::marshal::{self, BufferElementType};
use crate::resource_table::{Contents, ResourceTable};
use crate::{__private, ErrorKind};

/// What a call, a draw, or a trace hands the backend.
#[derive(Clone, Copy)]
pub(crate) struct Given<'g, 'a> {
    pub(crate) arguments: &'g [(Cow<'a, str>, CallArgument<'a>)],
    pub(crate) tables: &'g [&'a ResourceTable],
}

/// A table that a call attaches, with the facts that the checks of the call
/// need.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attached<'l> {
    pub(crate) contents: &'l Contents,
    pub(crate) on_device: bool,
}

/// Whether the code of a call reads the bindless heap, and the tables that
/// the call attaches.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Heap<'l> {
    pub(crate) uses: bool,
    pub(crate) tables: &'l [Attached<'l>],
}

impl Heap<'_> {
    /// Returns whether an attached table holds an acceleration structure.
    fn holds_structure(self) -> bool {
        self.tables
            .iter()
            .any(|table| !table.contents.structures.is_empty())
    }

    /// Returns each buffer of the tables with the access of shaders to it, by
    /// its identity.
    fn buffers(self) -> impl Iterator<Item = (Access, usize)> {
        self.tables
            .iter()
            .flat_map(|table| &table.contents.buffers)
            .map(|(access, identity)| (*access, address(identity)))
    }

    /// Returns the access of shaders to the entry that is the buffer
    /// `identity`, or `None` when no table holds the buffer.
    fn buffer(self, identity: usize) -> Option<Access> {
        self.buffers()
            .find(|(_, entry)| *entry == identity)
            .map(|(access, _)| access)
    }

    pub(crate) fn holds_texture(self, identity: usize) -> bool {
        self.tables
            .iter()
            .flat_map(|table| &table.contents.textures)
            .any(|entry| address(entry) == identity)
    }
}

fn address(identity: &Rc<()>) -> usize {
    Rc::as_ptr(identity).addr()
}

/// Adds `table` to `tables` unless it is one of them.
pub(crate) fn attach<'a>(tables: &mut Vec<&'a ResourceTable>, table: &'a ResourceTable) {
    if !tables.iter().any(|given| std::ptr::eq(*given, table)) {
        tables.push(table);
    }
}

/// Returns the facts of `tables` for a call on `device`.
pub(crate) fn attached<'l>(tables: &[&'l ResourceTable], device: &Device) -> Vec<Attached<'l>> {
    tables
        .iter()
        .map(|table| Attached {
            contents: table.contents(),
            on_device: table.is_on(device),
        })
        .collect()
}

/// Checks the tables of a call themselves: that each belongs to the device,
/// that no acceleration structure in one is stale, that code that reads the
/// bindless heap has one, that no draw of such code has one with an
/// acceleration structure, and that no two hold a buffer with different
/// access.
pub(super) fn check_tables(subject: Subject<'_>, heap: Heap<'_>) -> Result<()> {
    let request = subject.request();
    if heap.tables.iter().any(|table| !table.on_device) {
        return Err(subject.invalid(format!(
            "a resource table of the {request} of {subject} belongs to another device"
        )));
    }
    if heap
        .tables
        .iter()
        .flat_map(|table| &table.contents.structures)
        .any(ReadUpdates::is_stale)
    {
        return Err(subject.invalid(format!(
            "an acceleration structure in a resource table of the {request} of {subject} is stale, because a bottom-level structure that its instances name was updated after its last build or update, so update it with `Tlas::update` or build it again before the dispatch"
        )));
    }
    if heap.uses && heap.tables.is_empty() {
        return Err(subject.invalid(match subject {
            Subject::Function(_) => format!(
                "{subject} reaches a resource through a handle, and a function call takes no resource table, so call the function from a kernel and attach the table to the call of the kernel"
            ),
            Subject::Kernel(_) | Subject::Pipeline { .. } | Subject::RayTracing(_) => format!(
                "{subject} reaches resources through handles, and the {request} has no resource table, so attach the table that issued them with `resources`"
            ),
        }));
    }
    if heap.uses && matches!(subject, Subject::Pipeline { .. }) && heap.holds_structure() {
        return Err(subject.invalid(format!(
            "{subject} reaches resources through handles, and a resource table of the draw holds an acceleration structure, which no draw can use, so keep acceleration structures in a table of their own"
        )));
    }
    check_access(subject, heap)
}

/// Fails with [`ErrorKind::InvalidArgument`] when two entries of the tables
/// are one buffer with different access.
fn check_access(subject: Subject<'_>, heap: Heap<'_>) -> Result<()> {
    if heap.tables.len() < 2 {
        return Ok(());
    }
    let written: HashSet<usize> = heap
        .buffers()
        .filter(|(access, _)| *access == Access::ReadWrite)
        .map(|(_, identity)| identity)
        .collect();
    let is_shared = heap
        .buffers()
        .any(|(access, identity)| access == Access::ReadOnly && written.contains(&identity));
    if is_shared {
        return Err(subject.invalid(format!(
            "two resource tables of the {} of {subject} hold one buffer, one for reading only and one for reading and writing, so add it to both with the same method",
            subject.request()
        )));
    }
    Ok(())
}

/// Fails with [`ErrorKind::Unsupported`] when a call of the kernel `subject`
/// attaches an acceleration structure, its code reads the bindless heap, and
/// the device `device` offers no ray queries.
pub(super) fn check_ray_queries(
    subject: Subject<'_>,
    heap: Heap<'_>,
    device: &Device,
) -> Result<()> {
    if !heap.uses || !heap.holds_structure() || device.ray_tracing_support().ray_queries() {
        return Ok(());
    }
    Err(
        crate::Error::new(ErrorKind::Unsupported, subject.operation()).with_detail(format!(
            "{subject} reaches resources through handles, a resource table of the call holds an acceleration structure, and the device on {} offers no ray queries",
            device.adapter_name()
        )),
    )
}

/// Checks that `argument` is a handle of the type `declared` that a table of
/// the call issued.
pub(super) fn check_handle<B, V, S, A, M>(
    subject: Subject<'_>,
    path: &str,
    declared: &HandleType,
    argument: &Argument<B, V, S, A, M>,
    heap: Heap<'_>,
) -> Result<()> {
    let Argument::Handle(given) = argument else {
        let expected = "a descriptor handle, which only the method `handle` sets";
        return Err(mismatch(subject, path, expected, argument));
    };
    let name = __private::slang_layout_handle(declared);
    let ty = given.element_type();
    let matches = match &ty {
        BufferElementType::Handle(given) => marshal::handle_matches(given, declared),
        BufferElementType::Plain(_) | BufferElementType::Structure { .. } => false,
    };
    if !matches {
        return Err(subject.invalid(format!(
            "the parameter `{path}` of {subject} has the Slang type `{name}`, and the handle has the Rust type `{}`",
            marshal::rust_type_name(&ty)
        )));
    }
    let Some(table) = given.table() else {
        return Err(subject.invalid(format!(
            "the handle for the parameter `{path}` of {subject} was read back from a buffer and names no resource table, so use the one that the table returned"
        )));
    };
    if !heap.tables.iter().any(|given| given.contents.id == table) {
        return Err(subject.invalid(format!(
            "the {} of {subject} lacks the resource table that issued the handle for the parameter `{path}`, so attach it with `resources`",
            subject.request()
        )));
    }
    Ok(())
}

/// Fails with [`ErrorKind::InvalidArgument`] on the first handle of the
/// blocks of the parameters, also of a block that the code does not use, that
/// is not among the paths `set`, when the code reads the bindless heap.
pub(super) fn require_handles<P: AsRef<Binding>>(
    parameters: Parameters<'_, P>,
    set: &HashSet<&str>,
) -> Result<()> {
    if !parameters.heap.uses {
        return Ok(());
    }
    let subject = parameters.subject;
    let blocks = parameters
        .bindings
        .iter()
        .filter_map(|binding| match &binding.as_ref().resource {
            Resource::UniformBuffer(block) => Some(block),
            _ => None,
        })
        .chain(parameters.immediates);
    let Some(handle) = blocks
        .flat_map(|block: &UniformBlock| &block.handles)
        .find(|handle| !set.contains(handle.path.as_str()))
    else {
        return Ok(());
    };
    let path = &handle.path;
    Err(subject.invalid(match &handle.ty {
        HandleType::Other { name } => format!(
            "the parameter `{path}` of {subject} has the Slang type `{name}`, which no {} can set, so put the handles into a structured buffer",
            subject.request()
        ),
        HandleType::Buffer { .. }
        | HandleType::Texture
        | HandleType::Sampler
        | HandleType::AccelerationStructure => format!(
            "the handle `{path}` of {subject} is not set, and every handle needs a value when the shader reaches a resource through any of them"
        ),
    }))
}

/// Fails with [`ErrorKind::InvalidArgument`] when a buffer that an attached
/// table holds is also used in another way that needs another state: bound to
/// a used parameter or given in `reads` while the entry is one that shaders
/// write, bound to a used read-write parameter while the entry is read only,
/// or given by its address, where `given` holds the argument of each binding.
pub(super) fn check_entries<P: AsRef<Binding>, N: AsRef<str>, B, V, S, A, M>(
    parameters: Parameters<'_, P>,
    arguments: &Arguments<N, B, V, S, A, M>,
    given: &[Option<usize>],
    addresses: &[Address],
    reads: &[(Read<'_>, usize)],
) -> Result<()> {
    let Parameters { subject, heap, .. } = parameters;
    if heap.tables.is_empty() {
        return Ok(());
    }
    let conflict = |entry: Access, use_of: String| {
        let access = match entry {
            Access::ReadOnly => "that shaders only read",
            Access::ReadWrite => "that shaders write",
        };
        Err(subject.invalid(format!(
            "one buffer is an entry {access} of a resource table of the {} and {use_of} of {subject}, so use separate buffers",
            subject.request()
        )))
    };
    for (binding, given) in parameters.bindings.iter().zip(given) {
        let binding = binding.as_ref();
        let Resource::StorageBuffer { access, .. } = &binding.resource else {
            continue;
        };
        let bound = given
            .filter(|_| binding.usage == Usage::Used)
            .and_then(|argument| arguments.get(argument)?.1.identity());
        let Some(entry) = bound.and_then(|identity| heap.buffer(identity)) else {
            continue;
        };
        let (Access::ReadOnly, Access::ReadOnly) = (entry, *access) else {
            return conflict(
                entry,
                format!("is bound to the parameter `{}`", binding.path),
            );
        };
    }
    for (read, identity) in reads {
        if let Some(entry @ Access::ReadWrite) = heap.buffer(*identity) {
            return conflict(
                entry,
                match read {
                    Read::Parameter(path) => format!("is bound to the parameter `{path}`"),
                    Read::Vertex(path) => {
                        format!("is the vertex buffer of the attribute `{path}`")
                    }
                    Read::Index => "is the index buffer".to_owned(),
                },
            );
        }
    }
    for address in addresses {
        if let Some((path, Argument::Address(bound))) = arguments.get(address.argument)
            && let Some(entry) = heap.buffer(bound.identity)
        {
            return conflict(
                entry,
                format!("gives its address to the pointer `{}`", path.as_ref()),
            );
        }
    }
    Ok(())
}
