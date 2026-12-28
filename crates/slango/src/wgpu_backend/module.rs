use std::cell::OnceCell;
use std::path::{self, Path, PathBuf};
use std::rc::Rc;

use slang_compiler::{
    CompileTarget, CompilerOptions, Diagnostics, GlobalSession, LinkedProgram, Session, Target,
    Toggle,
};

use super::device::Device;
use super::kernel::{Kernel, LOAD};
use super::texture::unsupported_storage_texture;
use crate::call::{self, Subject};
use crate::encoding;
use crate::error::{Error, ErrorKind, Result};
use crate::function::{FIND, FunctionModule, Generated, Key, Mode, get_or_try_init};
use crate::layout::{
    self, Binding, Compiled, CompiledKernel, Composition, KernelLayout, Messages, Rejection,
    Resource, Source, Usage, UsageSource,
};
use crate::link::{Repeated, ambiguous_kernel, no_functions};
use crate::module::{Loaded, Origin, RejectedKernel};

/// A module that generated code embeds for the backend wgpu: its layout
/// snapshot with the SPIR-V of each entry point, encoded when the code was
/// generated.
#[expect(
    clippy::exhaustive_structs,
    reason = "the hidden module has no stability promise, and generated code builds it with a literal"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Embedded<'a> {
    /// The encoded layout snapshot of the module.
    pub encoded: &'a [u8],
}

/// What the backend wgpu keeps for a [`crate::Module`] beside its kernels,
/// which hold everything that they run with: the source of the module and,
/// from the first lookup of a function, the module compiled from it and the
/// program linked from that module.
#[derive(Clone)]
pub(crate) struct Module {
    functions: Rc<Functions>,
}

/// Where the functions of a module come from.
enum Functions {
    /// The module was loaded from source.
    Compiled(SourceFunctions),
    /// The module is an embedded snapshot, which has no source.
    Embedded,
    /// The module is the result of a link.
    Linked,
}

impl Functions {
    /// Returns the functions of a module that was loaded from source, or the
    /// error of the other modules.
    fn compiled(&self) -> Result<&SourceFunctions> {
        match self {
            Self::Compiled(functions) => Ok(functions),
            Self::Embedded => Err(no_source()),
            Self::Linked => Err(no_functions()),
        }
    }
}

/// The module that the lookup of a function reads, compiled at the first
/// lookup, so that a program that looks up no function keeps no Slang
/// object.
struct SourceFunctions {
    source: OwnedSource,
    module: OnceCell<slang_compiler::Module>,
    linked: OnceCell<LinkedProgram>,
    /// The module compiled once more at the first derivative, in the session
    /// of the derivatives.
    derivatives: OnceCell<slang_compiler::Module>,
}

/// The parts of a [`Source`], kept after its load. Its paths are absolute, so
/// that a later compile reads the files that the load read when the program
/// has changed its working directory since.
struct OwnedSource {
    name: String,
    path: String,
    text: String,
    search_paths: Vec<PathBuf>,
}

impl OwnedSource {
    /// Copies `source` with its paths made absolute. It keeps the paths as
    /// they are when the system cannot name the working directory or its name
    /// is not text, which Slang needs.
    fn new(source: &Source<'_>) -> Self {
        let Source {
            name,
            path,
            text,
            search_paths,
        } = *source;
        let absolute = |path: &Path| {
            path::absolute(path)
                .ok()?
                .into_os_string()
                .into_string()
                .ok()
        };
        let paths = absolute(Path::new(path)).zip(
            search_paths
                .iter()
                .map(|path| absolute(path).map(PathBuf::from))
                .collect(),
        );
        let (path, search_paths) =
            paths.unwrap_or_else(|| (path.to_owned(), search_paths.to_vec()));
        Self {
            name: name.to_owned(),
            path,
            text: text.to_owned(),
            search_paths,
        }
    }

    fn source(&self) -> Source<'_> {
        Source {
            name: &self.name,
            path: &self.path,
            text: &self.text,
            search_paths: &self.search_paths,
        }
    }

    /// Compiles the source for SPIR-V in a session of its own from `global`
    /// with `options` for the target. It drops the warnings of Slang, which
    /// the load of the module has given already.
    fn compile(
        &self,
        global: &GlobalSession,
        options: CompilerOptions,
    ) -> Result<slang_compiler::Module> {
        let target = Target::new(CompileTarget::Spirv).options(options);
        layout::load_module(global, &self.source(), target, None, &Messages::default())
            .map_err(|error| error.in_module(&self.name))
    }
}

/// The Slang session of a [`crate::LinkSession`], with the settings of a
/// load.
pub(crate) struct LinkSession {
    session: Session,
}

impl LinkSession {
    pub(crate) fn new(_device: &Device, search_paths: &[PathBuf]) -> Result<Self> {
        let global = GlobalSession::new().map_err(Error::compile)?;
        let target = Target::new(CompileTarget::Spirv);
        Ok(Self {
            session: layout::session(&global, target, None, search_paths)?,
        })
    }

    pub(crate) fn session(&self) -> &Session {
        &self.session
    }
}

impl Module {
    /// Returns whether a load records the entry points of ray tracing stages,
    /// which wgpu runs none of.
    pub(crate) fn records_ray_tracing(_device: &Device) -> bool {
        false
    }

    /// Compiles `composition`, whose modules belong to `session`, to SPIR-V
    /// and creates every kernel of it on the device. `messages` holds the
    /// messages of Slang for the composition.
    pub(crate) fn link(
        device: &Device,
        session: &LinkSession,
        composition: Composition,
        repeated: &[Repeated],
        messages: Messages,
    ) -> Result<Loaded> {
        let program = composition.link_all(&messages)?;
        let Composition { generic, .. } = composition;
        let target = session.session.target_index(0).map_err(Error::compile)?;
        let (compiled, _) = layout::compile_program(&program, target, None, &messages)?;
        let mut loaded = Self::load_compiled(device, compiled, repeated, Functions::Linked)?;
        loaded.leave_out(&generic, Self::records_ray_tracing(device));
        loaded.diagnostics = messages.into_diagnostics();
        Ok(loaded)
    }

    /// Compiles the module of `source` to SPIR-V and creates every kernel of
    /// it on the device.
    pub(crate) fn load(device: &Device, source: &Source<'_>, _origin: Origin) -> Result<Loaded> {
        let messages = Messages::default();
        let (compilation, generic) = layout::compile(source, None, &messages)?;
        let functions = Functions::Compiled(SourceFunctions {
            source: OwnedSource::new(source),
            module: OnceCell::new(),
            linked: OnceCell::new(),
            derivatives: OnceCell::new(),
        });
        let mut loaded = Self::load_compiled(device, compilation.compiled, &[], functions)?;
        loaded.leave_out(&generic, Self::records_ray_tracing(device));
        loaded.diagnostics = messages.into_diagnostics();
        Ok(loaded)
    }

    /// Decodes the encoded snapshot of an embedded module and creates every
    /// kernel of it on the device, with no call into Slang.
    pub(crate) fn load_embedded(device: &Device, embedded: &Embedded<'_>) -> Result<Loaded> {
        let compiled = encoding::decode(embedded.encoded)?;
        Self::load_compiled(device, compiled, &[], Functions::Embedded)
    }

    /// Creates every kernel of the snapshot of a compilation on the device,
    /// with no call into Slang, except each kernel that uses an acceleration
    /// structure, which wgpu runs only behind an experimental feature, a
    /// pointer, which naga does not read, a read-write texture, which wgpu
    /// offers for few formats, or cooperative vectors, which wgpu lacks, or
    /// more storage buffers than the device binds. The module keeps such a kernel
    /// as a rejection. It also keeps as a rejection each kernel and render entry
    /// point that uses two parameters with one path, or a global parameter whose
    /// name is among `repeated`, the repeated names of a link.
    fn load_compiled(
        device: &Device,
        compiled: Compiled,
        repeated: &[Repeated],
        functions: Functions,
    ) -> Result<Loaded> {
        let mut kernels = Vec::new();
        let mut rejected = Vec::new();
        let max_storage_buffers = device.max_storage_buffers();
        for CompiledKernel {
            layout,
            spirv,
            cooperative_vectors,
        } in compiled.kernels
        {
            let subject = Subject::Kernel(&layout.name);
            let rejection = ambiguous_kernel(&layout, repeated)
                .or_else(|| rejection(subject, &layout, cooperative_vectors, max_storage_buffers));
            if let Some(rejection) = rejection {
                rejected.push(RejectedKernel {
                    name: layout.name,
                    rejection,
                });
                continue;
            }
            let kernel = Kernel::create(device, &layout, subject, spirv)?;
            kernels.push((layout, kernel));
        }
        let mut loaded = Loaded {
            module: Self {
                functions: Rc::new(functions),
            },
            kernels,
            rejected,
            render: compiled.render,
            ray_tracing: Vec::new(),
            diagnostics: Diagnostics::default(),
        };
        loaded.refuse_ambiguous(repeated);
        Ok(loaded)
    }

    /// Returns the module compiled from the kept source, which the first
    /// call compiles in a session of its own with the settings of the load.
    pub(crate) fn functions(&self) -> Result<FunctionModule<'_>> {
        let SourceFunctions {
            source,
            module,
            linked,
            ..
        } = self.functions.compiled()?;
        let module = get_or_try_init(module, || {
            let global = GlobalSession::new().map_err(Error::compile)?;
            source.compile(&global, CompilerOptions::default())
        })?;
        Ok(FunctionModule {
            name: &source.name,
            module,
            linked,
        })
    }

    /// Returns the module that `module`, the one of the functions, compiles
    /// to from the kept source once more, in a session that generates SPIR-V
    /// from GLSL. naga rejects most derivatives of functions with a loop in
    /// the SPIR-V that Slang generates directly.
    fn derivatives(&self, module: &slang_compiler::Module) -> Result<&slang_compiler::Module> {
        let SourceFunctions {
            source,
            derivatives,
            ..
        } = self.functions.compiled()?;
        get_or_try_init(derivatives, || {
            let options = CompilerOptions::new().emit_spirv_directly(Toggle::Off);
            source.compile(module.session().global_session(), options)
        })
    }

    /// Creates the kernel of the Slang source `text`, which calls the function
    /// of `key` or its derivative, from a module named `name`, and returns it
    /// with its layout snapshot.
    pub(crate) fn generated_kernel(
        &self,
        device: &Device,
        key: &Key,
        name: &str,
        text: &str,
    ) -> Result<(KernelLayout, Kernel)> {
        let functions = self.functions()?.module;
        let module = match key.mode {
            Mode::Primal => functions,
            Mode::Backward => self.derivatives(functions)?,
        };
        let generated = Generated::new(module, name, text)?;
        let subject = Subject::Function(&key.function);
        let (layout, _, code, _) = generated.walk(UsageSource::Metadata, subject)?;
        let vectors = code.is_some_and(|code| code.cooperative_vectors);
        if let Some(rejection) = rejection(subject, &layout, vectors, device.max_storage_buffers())
        {
            return Err(rejection.error(LOAD));
        }
        let spirv = layout::spirv(&generated.program, 0, generated.target, &subject)?;
        let kernel = Kernel::create(device, &layout, subject, spirv)?;
        Ok((layout, kernel))
    }
}

/// Returns the rejection of `subject`, a kernel of `layout` that uses an acceleration
/// structure, a pointer, a handle, a read-write texture, or cooperative
/// vectors, which `cooperative_vectors` tells of its code, or more than
/// `max_storage_buffers` storage buffers, or `None` for a kernel that wgpu can
/// run on the device with that limit.
fn rejection(
    subject: Subject<'_>,
    layout: &KernelLayout,
    cooperative_vectors: bool,
    max_storage_buffers: u32,
) -> Option<Rejection> {
    let unsupported = if let Some(path) = layout::used_acceleration_structure(&layout.bindings) {
        format!(
            "{subject} uses the acceleration structure `{path}`, and ray tracing needs the feature `rhi` of slango"
        )
    } else if let Some(path) = layout::used_pointer(&layout.bindings, layout.immediates.as_ref()) {
        format!(
            "{subject} uses the pointer `{path}`, and the address of a buffer needs the feature `rhi` of slango"
        )
    } else if let Some(path) = unsupported_storage_texture(&layout.bindings) {
        format!(
            "{subject} uses the read-write texture `{path}`, and a texture that a shader writes needs the feature `rhi` of slango"
        )
    } else if let Some(uses) = layout::cooperative_use(&layout.bindings, cooperative_vectors) {
        format!("{subject} {uses}, and cooperative vectors need the feature `rhi` of slango")
    } else if layout.uses_heap {
        format!(
            "{subject} reaches a resource through a handle, and bindless resources need the feature `rhi` of slango"
        )
    } else {
        let excess = call::excess_storage_buffers(
            format_args!("{subject} uses"),
            used_storage_buffers(&layout.bindings),
            "",
            max_storage_buffers,
        )?;
        return Some(Rejection {
            kind: ErrorKind::InvalidArgument,
            detail: excess,
            diagnostics: Diagnostics::default(),
        });
    };
    Some(Rejection {
        kind: ErrorKind::Unsupported,
        detail: unsupported,
        diagnostics: Diagnostics::default(),
    })
}

/// Returns the number of `bindings` that their entry point uses and that are
/// storage buffers.
fn used_storage_buffers(bindings: &[Binding]) -> usize {
    bindings
        .iter()
        .filter(|binding| {
            binding.usage == Usage::Used
                && matches!(binding.resource, Resource::StorageBuffer { .. })
        })
        .count()
}

/// Returns the error of a function of a module that holds no source.
fn no_source() -> Error {
    Error::new(ErrorKind::Unsupported, FIND).with_detail(
        "the module was compiled when the program was built and holds no Slang source, which its functions need with the feature `wgpu` of slango".to_owned(),
    )
}

#[cfg(test)]
mod tests;
