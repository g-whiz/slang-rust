use std::cell::OnceCell;
use std::path::PathBuf;
use std::rc::Rc;

use slang_compiler::{Compiled, Diagnostics, EntryPoint, LinkedProgram};
use slang_rhi::{CompileSession, CompileSessionDesc};

use super::cooperative;
use super::device::Device;
use super::error::{Call, from_rhi};
use super::kernel::Kernel;
use super::render::no_semantic_problem;
use super::varying::{self, LoadSource};
use crate::__private::EmbeddedSource;
use crate::device::DeviceType;
use crate::error::{Error, ErrorKind, Result};
use crate::function::{FunctionModule, Generated, Mode};
use crate::layout::{
    self, CompiledRayTracing, CompiledRender, KernelLayout, Messages, Place, RayTracingEntry,
    RayTracingStage, Rejection, RenderStage, Semantic, Source, UsageSource, WalkedKernel,
};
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

/// The Slang objects of one load of a [`crate::Module`]: the compile
/// session of the load, the modules that it loaded before the module, the
/// module that it compiled, its vertex and fragment entry points, from
/// which a render pipeline is created after the load, its entry points of
/// ray tracing stages, from which a ray tracing pipeline is created, and the
/// program that the first lookup of a function links from the module.
#[derive(Clone)]
pub(crate) struct Module {
    objects: Rc<Objects>,
}

struct Objects {
    /// The name that the module was loaded under, by which another module of
    /// the session imports it.
    name: String,
    module: slang_compiler::Module,
    linked: OnceCell<LinkedProgram>,
    _imports: Vec<slang_compiler::Module>,
    render: Vec<RenderEntryPoint>,
    ray_tracing: Vec<RayTracingEntryPoint>,
    session: CompileSession,
}

/// An entry point of a ray tracing stage of a loaded module whose record is
/// usable, with the facts that a ray tracing pipeline needs beside the
/// record.
pub(super) struct RayTracingEntryPoint {
    pub(super) name: String,
    pub(super) stage: RayTracingStage,
    pub(super) entry_point: EntryPoint,
    /// The place of each binding of the record, in the order of its
    /// bindings.
    pub(super) places: Vec<Place>,
}

/// A vertex or fragment entry point of a loaded module whose record is
/// usable, with the facts that a render pipeline needs beside the record.
pub(super) struct RenderEntryPoint {
    pub(super) name: String,
    pub(super) stage: RenderStage,
    pub(super) entry_point: EntryPoint,
    /// The place of each binding of the record, in the order of its
    /// bindings.
    pub(super) places: Vec<Place>,
    /// The semantic of each vertex attribute of the record, in the order of
    /// its attributes.
    pub(super) semantics: Vec<Option<Semantic>>,
}

impl Module {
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
    /// walks it for the device's target, and creates the compute pipeline of
    /// each kernel.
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
        let session = compile.session();
        let target = session.target_index(0).map_err(Error::compile)?;
        let module = session
            .load_module_from_source(source.name, source.path, source.text)
            .map_err(Error::compile)?;
        let module = messages.keep(module);
        let entry_points = module
            .entry_points()
            .map_err(Error::compile)?
            .collect::<slang_compiler::Result<Vec<EntryPoint>>>()
            .map_err(Error::compile)?;
        let program = layout::link_program(session, &[&module], &entry_points, &messages)?;
        let device_type = device.device_type();
        let usage = usage_source(device);
        let mut facts = Vec::new();
        let mut walked = Vec::new();
        let (kernels, mut records) = layout::walk_program(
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
                    facts.push((at.index, record.name.clone(), stage, places, semantics));
                }
                record
            },
            has_ray_tracing(device_type).then_some((usage, &mut walked)),
            &messages,
        )?;
        if device.info().device_type() == slang_rhi::DeviceType::D3d12 {
            varying::use_spirv_usage(device.global_session(), "__D3D12__", load, &mut records);
        }
        let render = facts
            .into_iter()
            .map(|(index, name, stage, places, semantics)| {
                Ok(RenderEntryPoint {
                    entry_point: entry_point_at(&entry_points, index, &name)?,
                    name,
                    stage,
                    places,
                    semantics,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let (traced, ray_tracing) = ray_tracing_entry_points(&entry_points, walked)?;
        let (created, rejected) =
            create_kernels(device, &compile, &module, &entry_points, kernels)?;
        Ok(Loaded {
            module: Self {
                objects: Rc::new(Objects {
                    name: source.name.to_owned(),
                    module,
                    linked: OnceCell::new(),
                    _imports: imports,
                    render,
                    ray_tracing: traced,
                    session: compile,
                }),
            },
            kernels: created,
            rejected,
            render: records,
            ray_tracing,
            diagnostics: messages.into_diagnostics(),
        })
    }
}

impl Module {
    /// Returns the module of the load, whose session also takes the modules
    /// that call its functions.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the backend wgpu compiles the module at this call, which can fail, and shared code calls both"
    )]
    pub(crate) fn functions(&self) -> Result<FunctionModule<'_>> {
        Ok(FunctionModule {
            name: &self.objects.name,
            module: &self.objects.module,
            linked: &self.objects.linked,
        })
    }

    /// Creates the kernel of the Slang source `text`, which calls a function
    /// of the module, from a module named `name`, and returns it with its
    /// layout snapshot. slang-rhi takes the code of Slang for a derivative as
    /// that for any other kernel.
    pub(crate) fn generated_kernel(
        &self,
        device: &Device,
        _mode: Mode,
        name: &str,
        text: &str,
    ) -> Result<(KernelLayout, Kernel)> {
        let generated = Generated::new(&self.objects.module, name, text)?;
        let (layout, places, code, _) = generated.walk(usage_source(device))?;
        let rejection = match heap_rejection(device, &layout) {
            Some(rejection) => Some(rejection),
            None => cooperative::rejection(device, &layout, code.as_ref())?,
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

    pub(super) fn slang_module(&self) -> &slang_compiler::Module {
        &self.objects.module
    }

    pub(super) fn compile_session(&self) -> &CompileSession {
        &self.objects.session
    }
}

/// The kernels of a module with their layout snapshots, and the rejected ones.
type CreatedKernels = (Vec<(KernelLayout, Kernel)>, Vec<RejectedKernel>);

/// Creates the kernel of each of `kernels`, which hold the position of a
/// kernel among `entry_points` and its walk, in the session `compile` of its module `module`, and returns the kernels
/// with their snapshots and the rejected ones.
fn create_kernels(
    device: &Device,
    compile: &CompileSession,
    module: &slang_compiler::Module,
    entry_points: &[EntryPoint],
    kernels: Vec<(usize, WalkedKernel)>,
) -> Result<CreatedKernels> {
    let mut created = Vec::new();
    let mut rejected = Vec::new();
    for (index, (snapshot, places, code, pointer)) in kernels {
        let rejection = match ray_query_rejection(device, &snapshot)
            .or_else(|| pointer_rejection(device, &snapshot.name, pointer.as_deref()))
            .or_else(|| heap_rejection(device, &snapshot))
        {
            Some(rejection) => Some(rejection),
            None => cooperative::rejection(device, &snapshot, code.as_ref())?,
        };
        if let Some(rejection) = rejection {
            rejected.push(RejectedKernel {
                name: snapshot.name,
                rejection,
            });
            continue;
        }
        let entry_point = entry_point_at(entry_points, index, &snapshot.name)?;
        let kernel = Kernel::create(device, compile, &[module], &entry_point, &snapshot, &places)?;
        created.push((snapshot, kernel));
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
        DeviceType::Cuda => UsageSource::AllUsed,
        #[cfg(feature = "cpu")]
        DeviceType::Cpu => UsageSource::AllUsed,
    }
}

/// Returns whether a device of `device_type` may run ray tracing pipelines,
/// so that its load records the entry points of ray tracing stages. The CPU
/// has none, so its load skips them, as the backend wgpu does.
fn has_ray_tracing(device_type: DeviceType) -> bool {
    match device_type {
        DeviceType::Platform => true,
        #[cfg(feature = "cuda")]
        DeviceType::Cuda => true,
        #[cfg(feature = "cpu")]
        DeviceType::Cpu => false,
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

/// Returns the rejection of a kernel of `layout` that reaches a resource
/// through a handle on a device without bindless resources, or `None` for a
/// kernel that the device can run.
fn heap_rejection(device: &Device, layout: &KernelLayout) -> Option<Rejection> {
    let lack = device.lacks_bindless().filter(|_| layout.uses_heap)?;
    Some(Rejection {
        kind: ErrorKind::Unsupported,
        detail: format!(
            "the kernel `{}` reaches a resource through a handle, and {lack}",
            layout.name
        ),
        diagnostics: Diagnostics::default(),
    })
}

/// Returns the entry point at `index` of `entry_points`, the entry points of
/// a module, whose name is `name`.
fn entry_point_at(entry_points: &[EntryPoint], index: usize, name: &str) -> Result<EntryPoint> {
    entry_points.get(index).cloned().ok_or_else(|| {
        Error::new(ErrorKind::Compile, LOAD).with_detail(format!(
            "Slang reports the entry point `{name}` at a position past the entry points of the module"
        ))
    })
}

/// Returns, from the walk of the entry points of ray tracing stages of a
/// module whose entry points are `entry_points`, the entry point of each
/// usable record, which a ray tracing pipeline composes, and every record.
fn ray_tracing_entry_points(
    entry_points: &[EntryPoint],
    walked: Vec<RayTracingEntry>,
) -> Result<(Vec<RayTracingEntryPoint>, Vec<CompiledRayTracing>)> {
    let mut usable = Vec::new();
    let mut records = Vec::with_capacity(walked.len());
    for (index, record, places) in walked {
        if record.usable.is_ok() {
            usable.push(RayTracingEntryPoint {
                entry_point: entry_point_at(entry_points, index, &record.name)?,
                name: record.name.clone(),
                stage: record.stage,
                places,
            });
        }
        records.push(record);
    }
    Ok((usable, records))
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
