use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use super::{Address, Argument, Arguments, CallArgument, Parameters, Read, Subject, mismatch};
use crate::device::Device;
use crate::error::Result;
use crate::layout::{Access, Binding, Handle, HandleType, Numbers, Resource, Usage};
use crate::marshal::{self, BufferElementType, HandleValueType};
use crate::resource_table::{Contents, ResourceTable, Structure};
use crate::texture::{UsedTexture, shared_level};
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
        self.structures().next().is_some()
    }

    /// Returns the acceleration structures of the attached tables.
    pub(crate) fn structures(&self) -> impl Iterator<Item = &Structure> {
        self.tables
            .iter()
            .flat_map(|table| &table.contents.structures)
    }

    /// Returns the access of shaders to the entry that is the buffer
    /// `identity`, or `None` when no table holds the buffer.
    fn buffer(self, identity: usize) -> Option<Access> {
        entry_access(self.tables.iter().map(|table| table.contents), identity)
    }

    /// Returns the first of the mip levels `levels` of the texture `identity`
    /// that is a part of an entry of an attached table.
    pub(crate) fn texture_level(self, identity: usize, levels: &Range<u32>) -> Option<u32> {
        self.tables
            .iter()
            .filter_map(|table| table.contents.textures.get(&identity))
            .flatten()
            .find_map(|(entry, _)| shared_level(entry, levels))
    }
}

/// Returns the access of shaders to the entry that is the buffer `identity`, or
/// `None` when none of `tables` holds the buffer. No two tables of a call hold
/// one with different access.
pub(crate) fn entry_access<'l>(
    tables: impl IntoIterator<Item = &'l Contents>,
    identity: usize,
) -> Option<Access> {
    tables
        .into_iter()
        .find_map(|table| table.buffers.get(&identity).copied())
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
        .structures()
        .any(|structure| structure.updates.is_stale())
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
    let is_shared = heap.tables.iter().enumerate().any(|(index, table)| {
        let others = heap.tables.get(index + 1..).unwrap_or_default();
        others.iter().any(|other| {
            table.contents.buffers.iter().any(|(identity, access)| {
                let other = other.contents.buffers.get(identity);
                other.is_some_and(|other| other != access)
            })
        })
    });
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
/// `ray_queries` says that the device on `adapter` offers no ray queries.
pub(super) fn check_ray_queries(
    subject: Subject<'_>,
    heap: Heap<'_>,
    ray_queries: bool,
    adapter: &str,
) -> Result<()> {
    if !heap.uses || !heap.holds_structure() || ray_queries {
        return Ok(());
    }
    Err(
        crate::Error::new(ErrorKind::Unsupported, subject.operation()).with_detail(format!(
            "{subject} reaches resources through handles, a resource table of the call holds an acceleration structure, and the device on {adapter} offers no ray queries"
        )),
    )
}

/// Checks that an argument can set the parameter `handle` and that `argument`
/// is a handle of its type that a table of the call issued.
pub(super) fn check_handle<B, V, S, A, M>(
    subject: Subject<'_>,
    path: &str,
    handle: &Handle,
    argument: &Argument<B, V, S, A, M>,
    heap: Heap<'_>,
) -> Result<()> {
    if let Some(what) = unsettable(handle, heap) {
        return Err(unsettable_error(subject, path, &what));
    }
    let Argument::Handle(given) = argument else {
        let expected = "a descriptor handle, which only the method `handle` sets";
        return Err(mismatch(subject, path, expected, argument));
    };
    let Handle {
        ty: declared,
        pointees,
        ..
    } = handle;
    let name = __private::slang_layout_handle(declared, pointees);
    let ty = given.element_type();
    let matches = match &ty {
        BufferElementType::Handle(given) => marshal::handle_matches(given, declared, pointees),
        BufferElementType::Plain(_)
        | BufferElementType::Structure { .. }
        | BufferElementType::Arguments { .. } => false,
    };
    if let (
        BufferElementType::Handle(HandleValueType::Buffer { stride: given, .. }),
        HandleType::Buffer { stride, .. },
    ) = (&ty, declared)
        && !u64::try_from(*given).is_ok_and(|given| given == *stride)
    {
        return Err(subject.invalid(format!(
            "the parameter `{path}` of {subject} has the Slang type `{name}` with elements of {stride} bytes, and the handle has the Rust type `{}` with elements of {given} bytes",
            marshal::rust_type_name(&ty)
        )));
    }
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

/// Returns the handles of the uniform blocks of the bindings and then of the
/// immediates, each with the index of its binding, or `None` for one of the
/// immediates.
fn declared_handles<P: AsRef<Binding>>(
    parameters: Parameters<'_, P>,
) -> impl Iterator<Item = (Option<usize>, &Handle)> {
    parameters
        .bindings
        .iter()
        .enumerate()
        .filter_map(|(index, binding)| match &binding.as_ref().resource {
            Resource::UniformBuffer(block) => Some((Some(index), block)),
            _ => None,
        })
        .chain(parameters.immediates.map(|block| (None, block)))
        .flat_map(|(binding, block)| block.handles.iter().map(move |handle| (binding, handle)))
}

/// Returns what `handle` is when no argument can set it, such as "of the Slang
/// type `DescriptorHandle<Texture3D>`": a handle without a type of the crate in
/// code that reads the bindless heap, and one whose numbers the crate cannot
/// write in other code.
fn unsettable(handle: &Handle, heap: Heap<'_>) -> Option<String> {
    match (&handle.ty, &handle.numbers) {
        (HandleType::Other { name }, _) if heap.uses => Some(format!("of the Slang type `{name}`")),
        (_, Numbers::Unsupported(what)) if !heap.uses => Some(what.clone()),
        _ => None,
    }
}

/// Returns the error of the handle at `path`, which no argument can set because
/// it is `what`.
fn unsettable_error(subject: Subject<'_>, path: &str, what: &str) -> crate::Error {
    subject.invalid(format!(
        "the parameter `{path}` of {subject} is {what}, which no {} can set, so put the handles into a structured buffer",
        subject.request()
    ))
}

/// Returns the handles at the path of an argument that are not among `handles`,
/// the ones that the arguments give a value, when the code reads the bindless
/// heap. The argument then also gives these a value.
///
/// The code uses none of them, because no two used parameters share a path.
/// It fails with [`ErrorKind::InvalidArgument`] when no argument can set one of
/// them or the argument does not suit it.
pub(super) fn unused_handles<P: AsRef<Binding>, N: AsRef<str>, B, V, S, A, M>(
    parameters: Parameters<'_, P>,
    arguments: &Arguments<N, B, V, S, A, M>,
    handles: &[Address],
) -> Result<Vec<Address>> {
    let Parameters { subject, heap, .. } = parameters;
    let mut unused = Vec::new();
    if !heap.uses {
        return Ok(unused);
    }
    for (binding, handle) in declared_handles(parameters) {
        let path = &handle.path;
        let Some(argument) = arguments
            .iter()
            .position(|(given, _)| given.as_ref() == path)
        else {
            continue;
        };
        if handles
            .iter()
            .any(|own| own.binding == binding && own.argument == argument)
        {
            continue;
        }
        let refuse = |problem: &str, remedy: &str| {
            Err(subject.invalid(format!(
                "the path `{path}` of {subject} names the parameter that the argument sets and also a handle of the Slang type `{}` that the shader does not use and that {problem}, and every handle needs a value when the shader reaches a resource through any of them, so rename one of the two parameters{remedy}",
                __private::slang_layout_handle(&handle.ty, &handle.pointees)
            )))
        };
        if unsettable(handle, heap).is_some() {
            return refuse(
                &format!("no {} can set", subject.request()),
                " and put the handle into a structured buffer",
            );
        }
        let suits = match arguments.get(argument) {
            Some((_, Argument::Handle(given))) => matches!(
                given.element_type(),
                BufferElementType::Handle(given)
                    if marshal::handle_matches(&given, &handle.ty, &handle.pointees)
            ),
            _ => false,
        };
        if !suits {
            return refuse("the argument does not suit", "");
        }
        unused.push(Address { binding, argument });
    }
    Ok(unused)
}

/// Fails with [`ErrorKind::InvalidArgument`] on the first handle that no
/// argument can set and, when the code reads the bindless heap, on the first
/// that is not among the paths `set`.
///
/// Code that reads the heap needs a value for every handle, also in a block that
/// it does not use. Other code runs without one, but it reads the numbers of a
/// block that it uses, so a handle there must be one that an argument can set.
pub(super) fn require_handles<P: AsRef<Binding>>(
    parameters: Parameters<'_, P>,
    set: &HashSet<&str>,
) -> Result<()> {
    let Parameters { subject, heap, .. } = parameters;
    for (binding, handle) in declared_handles(parameters) {
        let is_unused =
            binding.is_some_and(|index| parameters.bindings[index].as_ref().usage == Usage::Unused);
        if !heap.uses && is_unused {
            continue;
        }
        let path = &handle.path;
        if let Some(what) = unsettable(handle, heap) {
            return Err(unsettable_error(subject, path, &what));
        }
        if heap.uses && !set.contains(path.as_str()) {
            return Err(subject.invalid(format!(
                "the handle `{path}` of {subject} is not set, and every handle needs a value when the shader reaches a resource through any of them"
            )));
        }
    }
    Ok(())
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

/// Fails with [`ErrorKind::InvalidArgument`] when a mip level that one of the
/// used `textures` gives to a read-write parameter is a part of an entry of an
/// attached table, whose shaders only read it.
pub(super) fn check_texture_entries(
    subject: Subject<'_>,
    heap: Heap<'_>,
    textures: &[UsedTexture<'_>],
) -> Result<()> {
    let written = textures
        .iter()
        .filter(|(_, access, _)| *access == Access::ReadWrite)
        .find_map(|(path, _, facts)| {
            let level = heap.texture_level(facts.identity, &facts.mip_levels())?;
            Some((path, level))
        });
    match written {
        None => Ok(()),
        Some((path, level)) => Err(subject.invalid(format!(
            "the mip level {level} of one texture is bound to the read-write parameter `{path}` of {subject} and is a part of an entry of a resource table of the {}, which shaders only read, so use separate levels or textures",
            subject.request()
        ))),
    }
}
