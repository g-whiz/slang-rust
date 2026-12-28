use std::cell::OnceCell;
use std::error::Error as StdError;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use slang_compiler::{Compiled, Diagnostics, LinkedProgram, Session};
use slang_rhi::{CompileSession, CompileSessionDesc};

use super::cooperative;
use super::device::Device;
use super::error::{Call, from_rhi};
use super::kernel::Kernel;
use super::render::no_semantic_problem;
use super::varying::{self, LoadSource};
use crate::__private::EmbeddedSource;
use crate::call::Subject;
use crate::device::DeviceType;
use crate::error::{Error, ErrorKind, Result};
use crate::function::{FunctionModule, Generated, Key};
use crate::layout::{
    self, CompiledRayTracing, CompiledRender, Composition, KernelLayout, Messages, Place,
    RayTracingEntry, RayTracingStage, Rejection, RenderStage, Role, Semantic, Source, UsageSource,
    WalkedKernel,
};
use crate::link::{LinkModule, Repeated, ambiguous_kernel, no_functions};
use crate::module::{Loaded, Origin, RejectedKernel};

const LOAD: &str = "load a Slang module";

/// A module that generated code embeds for the backend rhi: the Slang source
/// of the module and of every module that it imports, each after the modules
/// that it imports, with the module itself last.
#[expect(
    clippy::exhaustive_structs,
    reason = "the hidden module has no stability promise, and generated code builds it with a literal"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Embedded<'a> {
    /// The sources of the modules, in the order in which a load compiles
    /// them.
    pub sources: &'a [EmbeddedSource<'a>],
}

impl Embedded<'_> {
    /// Loads the modules into `session`, and returns them in the order of the
    /// sources, so that the module itself is the last.
    ///
    /// The generated code calls this from its `Shader::link_modules`.
    ///
    /// # Examples
    ///
    /// The code that the macro `shader!` of `slango-macros` generates calls this
    /// on its constant `EMBEDDED`.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that
    /// [`LinkSession::load_from_source`](crate::LinkSession::load_from_source)
    /// returns.
    pub fn link_modules(&self, session: &crate::LinkSession) -> Result<Vec<LinkModule>> {
        self.sources
            .iter()
            .map(|source| session.load_text_beside(source.name, source.path, source.text))
            .collect()
    }
}

/// The Slang objects of one load of a [`crate::Module`]: the compile
/// session of the load, the modules that it loaded before the module, the
/// composition from which each pipeline links its program, the vertex and
/// fragment entry points, from which a render pipeline is created after the
/// load, the entry points of ray tracing stages, from which a ray tracing
/// pipeline is created, and the module whose functions a program calls.
#[derive(Clone)]
pub(crate) struct Module {
    objects: Rc<Objects>,
}

struct Objects {
    /// The module of the load, or `None` for the result of a link, whose
    /// functions no call reaches.
    functions: Option<Functions>,
    composition: Composition,
    _imports: Rc<[slang_compiler::Module]>,
    render: Vec<RenderEntryPoint>,
    ray_tracing: Vec<RayTracingEntryPoint>,
    session: CompileSession,
}

/// The module that the lookup of a function reads, with the program that the
/// first lookup links from it.
struct Functions {
    /// The name that the module was loaded under, by which another module of
    /// the session imports it.
    name: String,
    module: slang_compiler::Module,
    linked: OnceCell<LinkedProgram>,
}

/// The compile session of a [`crate::LinkSession`], with the settings of a
/// load, and the modules that it held from the start.
pub(crate) struct LinkSession {
    compile: CompileSession,
    imports: Rc<[slang_compiler::Module]>,
}

impl LinkSession {
    pub(crate) fn new(device: &Device, search_paths: &[PathBuf]) -> Result<Self> {
        let messages = Messages::default();
        let (compile, imports) = session(device, search_paths, Origin::Program, &messages)?;
        Ok(Self {
            compile,
            imports: imports.into(),
        })
    }

    pub(crate) fn session(&self) -> &Session {
        self.compile.session()
    }
}

/// An entry point of a ray tracing stage of a loaded module whose record is
/// usable, with the facts that a ray tracing pipeline needs beside the
/// record.
pub(super) struct RayTracingEntryPoint {
    pub(super) name: String,
    pub(super) stage: RayTracingStage,
    /// The position of the entry point in the composition of the module.
    pub(super) index: usize,
    /// The place of each binding of the record, in the order of its
    /// bindings.
    pub(super) places: Vec<Place>,
}

/// A vertex or fragment entry point of a loaded module whose record is
/// usable, with the facts that a render pipeline needs beside the record.
pub(super) struct RenderEntryPoint {
    pub(super) name: String,
    pub(super) stage: RenderStage,
    /// The position of the entry point in the composition of the module.
    pub(super) index: usize,
    /// The place of each binding of the record, in the order of its
    /// bindings.
    pub(super) places: Vec<Place>,
    /// The semantic of each vertex attribute of the record, in the order of
    /// its attributes.
    pub(super) semantics: Vec<Option<Semantic>>,
}

impl Module {
    /// Returns whether a load on `device` records the entry points of ray
    /// tracing stages. The CPU runs no ray tracing pipelines, so its load skips
    /// them, as the backend wgpu does.
    pub(crate) fn records_ray_tracing(device: &Device) -> bool {
        match device.device_type() {
            DeviceType::Platform => true,
            #[cfg(feature = "cuda")]
            DeviceType::Cuda => true,
            #[cfg(feature = "cpu")]
            DeviceType::Cpu => false,
        }
    }

    /// Compiles the module of `source` in a session of its own that
    /// reproduces the settings of the device's session, walks it for the
    /// device's target, and creates the compute pipeline of each kernel. A
    /// module of the crate itself gets no module `slang.neural`.
    pub(crate) fn load(device: &Device, source: &Source<'_>, origin: Origin) -> Result<Loaded> {
        let messages = Messages::default();
        let (compile, imports) = session(device, source.search_paths, origin, &messages)?;
        let load = LoadSource {
            imports: &[],
            source,
        };
        Self::load_in(device, compile, imports, &load, messages)
    }

    /// Compiles the embedded sources in a session of their own that
    /// reproduces the settings of the device's session and has no search
    /// path, each under its module name in the given order, and loads the
    /// last as [`Module::load`] loads a source.
    pub(crate) fn load_embedded(device: &Device, embedded: &Embedded<'_>) -> Result<Loaded> {
        let Some((last, embedded_imports)) = embedded.sources.split_last() else {
            return Err(Error::new(ErrorKind::InvalidArgument, LOAD)
                .with_detail("the embedded module holds no Slang source".to_owned()));
        };
        let messages = Messages::default();
        let (compile, mut imports) = session(device, &[], Origin::Program, &messages)?;
        for import in embedded_imports {
            let import = load_import(&compile, import)
                .map_err(|error| Error::compile(error).in_module(import.name))?;
            imports.push(messages.keep(import));
        }
        let source = Source {
            name: last.name,
            path: last.path,
            text: last.text,
            search_paths: &[],
        };
        let load = LoadSource {
            imports: embedded_imports,
            source: &source,
        };
        Self::load_in(device, compile, imports, &load, messages)
            .map_err(|error| error.in_module(last.name))
    }

    /// Compiles the module of the source of `load` in the session
    /// `compile`, which holds the modules `imports` of its imports already,
    /// and creates it on the device as [`Module::create`] does.
    ///
    /// On a device of Direct3D 12, the usage of each vertex attribute is the
    /// one that a compile of the source for SPIR-V reports, because the
    /// metadata of DXIL reports every declared vertex attribute as used.
    /// `messages` holds the messages of Slang for the session.
    fn load_in(
        device: &Device,
        compile: CompileSession,
        imports: Vec<slang_compiler::Module>,
        load: &LoadSource<'_>,
        messages: Messages,
    ) -> Result<Loaded> {
        let source = load.source;
        let module = compile
            .session()
            .load_module_from_source(source.name, source.path, source.text)
            .map_err(Error::compile)?;
        let module = messages.keep(module);
        let composition = Composition::of_module(&module)?;
        let functions = Functions {
            name: source.name.to_owned(),
            module,
            linked: OnceCell::new(),
        };
        let mut loaded = Self::create(
            device,
            compile,
            composition,
            Some(functions),
            imports.into(),
            &[],
            messages,
        )?;
        if device.info().device_type() == slang_rhi::DeviceType::D3d12 {
            varying::use_spirv_usage(
                device.global_session(),
                "__D3D12__",
                load,
                &mut loaded.render,
            );
        }
        Ok(loaded)
    }

    /// Creates `composition`, whose modules belong to `session`, on the
    /// device as [`Module::create`] does. `messages` holds the messages of
    /// Slang for the composition.
    pub(crate) fn link(
        device: &Device,
        session: &LinkSession,
        composition: Composition,
        repeated: &[Repeated],
        messages: Messages,
    ) -> Result<Loaded> {
        let compile = session.compile.clone();
        let imports = session.imports.clone();
        Self::create(
            device,
            compile,
            composition,
            None,
            imports,
            repeated,
            messages,
        )
    }

    /// Walks the program of every entry point of `composition`, whose modules
    /// belong to the session `compile`, for the device's target, and creates
    /// the compute pipeline of each kernel. The module keeps `functions` and
    /// the modules `imports`, and `messages` holds the messages of Slang for
    /// the composition. An entry point becomes a rejection when it uses two
    /// parameters with one path, or a global parameter whose name is among
    /// `repeated`, the repeated names of a link.
    fn create(
        device: &Device,
        compile: CompileSession,
        composition: Composition,
        functions: Option<Functions>,
        imports: Rc<[slang_compiler::Module]>,
        repeated: &[Repeated],
        messages: Messages,
    ) -> Result<Loaded> {
        let target = compile.session().target_index(0).map_err(Error::compile)?;
        let program = composition.link_all(&messages)?;
        let records_ray_tracing = Self::records_ray_tracing(device);
        let usage = usage_source(device);
        let mut render = Vec::new();
        let mut walked = Vec::new();
        let (kernels, records) = layout::walk_program(
            &program,
            target,
            usage,
            |at, walked| Ok((at.index, walked)),
            |at, name, stage| {
                if let Err(error) = device.check_rendering(LOAD) {
                    return without_rendering(name, stage, &error);
                }
                let (record, places, semantics) = layout::render_entry(
                    at,
                    name,
                    stage,
                    usage,
                    Some(no_semantic_problem),
                    |_, _| Ok(Vec::new()),
                );
                if record.usable.is_ok() {
                    render.push(RenderEntryPoint {
                        name: record.name.clone(),
                        stage,
                        index: at.index,
                        places,
                        semantics,
                    });
                }
                record
            },
            records_ray_tracing.then_some((usage, &mut walked)),
            &messages,
        )?;
        reject_stored(&mut walked, |index, role, subject| {
            stored_rejection(device, &program, index, role, subject)
        });
        let (traced, ray_tracing) = ray_tracing_entry_points(walked);
        let (created, rejected) =
            create_kernels(device, &compile, &composition, &program, repeated, kernels)?;
        let objects = Rc::new(Objects {
            functions,
            composition,
            _imports: imports,
            render,
            ray_tracing: traced,
            session: compile,
        });
        let mut loaded = Loaded {
            module: Self {
                objects: objects.clone(),
            },
            kernels: created,
            rejected,
            render: records,
            ray_tracing,
            diagnostics: messages.into_diagnostics(),
        };
        loaded.leave_out(&objects.composition.generic, records_ray_tracing);
        loaded.refuse_ambiguous(repeated);
        Ok(loaded)
    }
}

impl Module {
    /// Returns the module of the load, whose session also takes the modules
    /// that call its functions, or fails for the result of a link.
    pub(crate) fn functions(&self) -> Result<FunctionModule<'_>> {
        let functions = self.objects.functions.as_ref().ok_or_else(no_functions)?;
        Ok(FunctionModule {
            name: &functions.name,
            module: &functions.module,
            linked: &functions.linked,
        })
    }

    /// Creates the kernel of the Slang source `text`, which calls the function
    /// of `key`, from a module named `name`, and returns it with its layout
    /// snapshot. slang-rhi takes the code of Slang for a derivative as
    /// that for any other kernel.
    pub(crate) fn generated_kernel(
        &self,
        device: &Device,
        key: &Key,
        name: &str,
        text: &str,
    ) -> Result<(KernelLayout, Kernel)> {
        let generated = Generated::new(self.functions()?.module, name, text)?;
        let subject = Subject::Function(&key.function);
        let (layout, places, code, _) = generated.walk(usage_source(device), subject)?;
        let stored = stored_rejection(device, &generated.program, 0, Role::Kernel, &subject)?;
        let rejection = match stored.or_else(|| heap_rejection(device, subject, &layout)) {
            Some(rejection) => Some(rejection),
            None => cooperative::rejection(device, subject, &layout, code.as_ref())?,
        };
        if let Some(rejection) = rejection {
            return Err(rejection.error(LOAD));
        }
        let kernel = Kernel::from_program(
            device,
            &self.objects.session,
            &generated.program,
            &layout,
            &places,
            subject,
        )?;
        Ok((layout, kernel))
    }

    /// Returns the usable vertex or fragment entry point of the stage
    /// `stage` named `name`.
    pub(super) fn render_entry_point(
        &self,
        name: &str,
        stage: RenderStage,
    ) -> Option<&RenderEntryPoint> {
        self.objects
            .render
            .iter()
            .find(|entry| entry.stage == stage && entry.name == name)
    }

    /// Returns the usable entry point of the ray tracing stage `stage` named
    /// `name`.
    pub(super) fn ray_tracing_entry_point(
        &self,
        name: &str,
        stage: RayTracingStage,
    ) -> Option<&RayTracingEntryPoint> {
        self.objects
            .ray_tracing
            .iter()
            .find(|entry| entry.stage == stage && entry.name == name)
    }

    pub(super) fn composition(&self) -> &Composition {
        &self.objects.composition
    }

    pub(super) fn compile_session(&self) -> &CompileSession {
        &self.objects.session
    }
}

/// The kernels of a module with their layout snapshots, and the rejected ones.
type CreatedKernels = (Vec<(KernelLayout, Kernel)>, Vec<RejectedKernel>);

/// Creates the kernel of each of `kernels`, which hold the position of a
/// kernel in `composition` and its walk, in the session `compile` of the
/// composition, whose program of every entry point is `program`, and returns
/// the kernels with their snapshots and the rejected ones.
fn create_kernels(
    device: &Device,
    compile: &CompileSession,
    composition: &Composition,
    program: &LinkedProgram,
    repeated: &[Repeated],
    kernels: Vec<(usize, WalkedKernel)>,
) -> Result<CreatedKernels> {
    let mut created = Vec::new();
    let mut rejected = Vec::new();
    for (index, (snapshot, places, code, pointer)) in kernels {
        let subject = Subject::Kernel(&snapshot.name);
        let stored = stored_rejection(device, program, index, Role::Kernel, &subject)
            .unwrap_or_else(|error| Some(layout::rejection(&error, Role::Kernel, &snapshot.name)));
        let rejection = match ambiguous_kernel(&snapshot, repeated)
            .or(stored)
            .or_else(|| ray_query_rejection(device, &snapshot))
            .or_else(|| pointer_rejection(device, &snapshot.name, pointer.as_deref()))
            .or_else(|| heap_rejection(device, subject, &snapshot))
        {
            Some(rejection) => Some(rejection),
            None => cooperative::rejection(device, subject, &snapshot, code.as_ref())?,
        };
        if let Some(rejection) = rejection {
            rejected.push(RejectedKernel {
                name: snapshot.name,
                rejection,
            });
            continue;
        }
        let linked = composition.link([index], &Messages::default())?;
        match Kernel::from_program(device, compile, &linked, &snapshot, &places, subject) {
            Ok(kernel) => created.push((snapshot, kernel)),
            Err(error) => rejected.push(RejectedKernel {
                rejection: pipeline_rejection(usage_source(device), error, &snapshot.name)?,
                name: snapshot.name,
            }),
        }
    }
    Ok((created, rejected))
}

/// Returns where the load on `device` reads the usage of each binding: from
/// the metadata of Slang on the graphics API of the platform, with a look for
/// pointers first where Slang compiles none, and nowhere on CUDA and the CPU,
/// whose targets PTX and host-callable report every binding as unused in
/// their metadata.
fn usage_source(device: &Device) -> UsageSource {
    match device.device_type() {
        DeviceType::Platform if device.refuses_declared_pointers() => {
            UsageSource::MetadataWithoutPointers
        }
        DeviceType::Platform => UsageSource::Metadata,
        #[cfg(feature = "cuda")]
        DeviceType::Cuda => UsageSource::AllUsedWithoutStored,
        #[cfg(feature = "cpu")]
        DeviceType::Cpu => UsageSource::AllUsedWithoutStored,
    }
}

/// Returns the record of the vertex or fragment entry point `name` of the
/// stage `stage` on a device without render pipelines, which holds the
/// rejection of `error` and for which the load generates no code, because
/// its code generation fails on the targets of such devices.
fn without_rendering(name: String, stage: RenderStage, error: &Error) -> CompiledRender {
    let rejection = Rejection {
        kind: error.kind(),
        detail: error.detail().unwrap_or_default().to_owned(),
        diagnostics: Diagnostics::default(),
    };
    CompiledRender {
        name,
        stage,
        usable: Err(rejection),
    }
}

/// Returns the rejection of the kernel `name` from `error`, the failure to create
/// its pipeline, when slang-rhi refused the kernel on a device that stores a
/// resource in memory as an address, whose parameters slang-rhi searches as well.
/// The rejection has the text of slang-rhi. Any other error fails the load and
/// returns as it is.
fn pipeline_rejection(usage: UsageSource, error: Error, name: &str) -> Result<Rejection> {
    if usage != UsageSource::AllUsedWithoutStored || error.kind() != ErrorKind::Unsupported {
        return Err(error);
    }
    let mut rejection = layout::rejection(&error, Role::Kernel, name);
    if let Some(source) = StdError::source(&error) {
        rejection.detail = format!("{}: {source}", rejection.detail);
    }
    Ok(rejection)
}

/// Returns the rejection of a kernel of `layout` that uses an acceleration
/// structure on a device that offers no ray queries, before any call into
/// slang-rhi creates it, or `None` for a kernel that the device can run.
fn ray_query_rejection(device: &Device, layout: &KernelLayout) -> Option<Rejection> {
    let path = layout::used_acceleration_structure(&layout.bindings)?;
    if device.info().ray_queries() {
        return None;
    }
    Some(Rejection {
        kind: ErrorKind::Unsupported,
        detail: format!(
            "the kernel `{}` uses the acceleration structure `{path}`, which needs the feature RayQuery of slang-rhi, and the device on {} lacks it",
            layout.name,
            device.adapter_name()
        ),
        diagnostics: Diagnostics::default(),
    })
}

/// Returns the rejection of the kernel `name`, which declares the pointer at
/// the path `pointer`, when Slang compiles no pointers for `device`, or `None`
/// for a kernel without a pointer or a device with pointers.
fn pointer_rejection(device: &Device, name: &str, pointer: Option<&str>) -> Option<Rejection> {
    let path = pointer.filter(|_| device.refuses_declared_pointers())?;
    Some(Rejection {
        kind: ErrorKind::Unsupported,
        detail: format!(
            "the kernel `{name}` declares the pointer `{path}`, and Slang compiles no pointers for Direct3D 12"
        ),
        diagnostics: Diagnostics::default(),
    })
}

/// Returns the rejection of the entry point of `role` at the position `index`
/// of `program`, when one of its parameters leads to a resource in memory and
/// `device` stores such a resource as an address, which the code follows, or
/// `None` for an entry point that the device can run. The rejection names the
/// owner of the parameter as `subject` gives it.
fn stored_rejection(
    device: &Device,
    program: &LinkedProgram,
    index: usize,
    role: Role,
    subject: &dyn fmt::Display,
) -> Result<Option<Rejection>> {
    if usage_source(device) != UsageSource::AllUsedWithoutStored {
        return Ok(None);
    }
    address_rejection(program, index, role, subject)
}

/// Returns what [`stored_rejection`] does on a device that stores a resource in
/// memory as an address.
fn address_rejection(
    program: &LinkedProgram,
    index: usize,
    role: Role,
    subject: &dyn fmt::Display,
) -> Result<Option<Rejection>> {
    let target = program.session().target_index(0).map_err(Error::compile)?;
    let detail = layout::stored_resource(program, target, index, role, subject)?;
    Ok(detail.map(|detail| Rejection {
        kind: ErrorKind::UnsupportedParameter,
        detail,
        diagnostics: Diagnostics::default(),
    }))
}

/// Replaces each usable record among `walked`, the walk of the entry points of
/// ray tracing stages of a program, by the rejection that `reject` returns for
/// its position, its role, and its subject, or by one with the error of `reject`,
/// so that the other entry points of the program stay usable.
fn reject_stored(
    walked: &mut [RayTracingEntry],
    reject: impl Fn(usize, Role, &dyn fmt::Display) -> Result<Option<Rejection>>,
) {
    for (index, record, _) in walked {
        if record.usable.is_err() {
            continue;
        }
        let role = Role::RayTracing(record.stage);
        let subject = role.subject(&record.name);
        let rejection = reject(*index, role, &subject)
            .unwrap_or_else(|error| Some(layout::rejection(&error, role, &record.name)));
        if let Some(rejection) = rejection {
            record.usable = Err(rejection);
        }
    }
}

/// Returns the rejection of `subject`, a kernel of `layout` that reaches a
/// resource through a handle on a device without bindless resources, or `None`
/// for a kernel that the device can run.
fn heap_rejection(
    device: &Device,
    subject: Subject<'_>,
    layout: &KernelLayout,
) -> Option<Rejection> {
    let lack = device.lacks_bindless().filter(|_| layout.uses_heap)?;
    Some(Rejection {
        kind: ErrorKind::Unsupported,
        detail: format!("{subject} reaches a resource through a handle, and {lack}"),
        diagnostics: Diagnostics::default(),
    })
}

/// Returns, from the walk of the entry points of ray tracing stages of a
/// composition, the entry point of each usable record, which a ray tracing
/// pipeline links, and every record.
fn ray_tracing_entry_points(
    walked: Vec<RayTracingEntry>,
) -> (Vec<RayTracingEntryPoint>, Vec<CompiledRayTracing>) {
    let mut usable = Vec::new();
    let mut records = Vec::with_capacity(walked.len());
    for (index, record, places) in walked {
        if record.usable.is_ok() {
            usable.push(RayTracingEntryPoint {
                index,
                name: record.name.clone(),
                stage: record.stage,
                places,
            });
        }
        records.push(record);
    }
    (usable, records)
}

/// Returns `neural`, the module `slang.neural` of a device, for a load of
/// `origin`, or `None` for a module of the crate itself, which imports none.
fn neural_for<T>(origin: Origin, neural: Option<T>) -> Option<T> {
    match origin {
        Origin::Program => neural,
        Origin::Crate => None,
    }
}

/// Creates a Slang session for one load on `device` with the search paths,
/// and returns it with the modules that it holds already: `slang.neural` when
/// the options of the device ask for it and `origin` is the program, for
/// which the session has the experimental features of Slang, or none.
/// `messages` keeps the messages of Slang.
fn session(
    device: &Device,
    search_paths: &[PathBuf],
    origin: Origin,
    messages: &Messages,
) -> Result<(CompileSession, Vec<slang_compiler::Module>)> {
    let neural = neural_for(origin, device.neural());
    let desc = CompileSessionDesc::new()
        .with_search_paths(search_paths)
        .with_experimental_features(neural.is_some());
    let compile = device
        .rhi_device()
        .create_slang_session(&desc)
        .map_err(|error| from_rhi(LOAD, Call::Other, error))?;
    let mut modules = Vec::new();
    if let Some(neural) = neural {
        let neural = load_import(&compile, neural).map_err(|error| {
            Error::compile(error).with_detail(
                "Slang refused the module `slang.neural`, which the option `neural` of the device adds to each load".to_owned(),
            )
        })?;
        modules.push(messages.keep(neural));
    }
    Ok((compile, modules))
}

/// Compiles `import` in the session `compile`, where a module compiled later
/// imports it by its name.
fn load_import(
    compile: &CompileSession,
    import: &EmbeddedSource<'_>,
) -> slang_compiler::Result<Compiled<slang_compiler::Module>> {
    compile
        .session()
        .load_module_from_source(import.name, import.path, import.text)
}

#[cfg(test)]
mod tests;
