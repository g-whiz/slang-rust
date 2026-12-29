use std::fmt;
use std::iter::FusedIterator;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::slice;
use std::sync::Arc;

use slang_compiler::Diagnostics;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};
use crate::function::Cache;
use crate::kernel::Kernel;
use crate::layout::{CompiledRayTracing, CompiledRender, KernelLayout, Rejection, Source};

const READ: &str = "read a Slang file";
const FIND: &str = "find a kernel";

/// One loaded Slang module, with a [`Kernel`] for each of its compute entry
/// points, its vertex and fragment entry points, and, with the feature
/// `rhi`, its entry points of ray tracing stages.
///
/// Load a module with [`Device::load_module`] or
/// [`Device::load_module_from_source`], or link one from several Slang
/// modules with [`LinkSession::link`](crate::LinkSession::link), then get its
/// kernels by name with [`Module::kernel`] or go through all of them with
/// [`Module::kernels`],
/// create a [`RenderPipeline`](crate::RenderPipeline) from a vertex and a
/// fragment entry point with
/// [`RenderPipeline::new`](crate::RenderPipeline::new), and create a
/// [`RayTracingPipeline`](crate::RayTracingPipeline) with
/// [`RayTracingPipeline::builder`](crate::RayTracingPipeline::builder).
///
/// Cloning a module is cheap and returns another handle to the same module.
/// A module keeps its [`Device`] alive. With the feature `wgpu`, it holds no
/// object of the Slang compiler until the first lookup of a function with
/// [`Module::function`], and with the feature `rhi`, it keeps the Slang
/// session of its load alive.
///
/// A module is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], because the crate keeps all the GPU objects of a
/// device on one thread whatever graphics library runs them. A program sends
/// results to other threads as plain data, such as the vector that
/// [`Buffer::read`](crate::Buffer::read) returns. This program does not
/// compile, because a module is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Module>();
/// ```
///
/// This program does not compile either, because a module is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Module>();
/// ```
///
/// # Examples
///
/// See the example of [`Module::kernel`].
#[derive(Clone)]
pub struct Module {
    pub(crate) device: Device,
    kernels: Arc<[Kernel]>,
    rejected: Arc<[RejectedKernel]>,
    pub(crate) render: Arc<[CompiledRender]>,
    pub(crate) ray_tracing: Arc<[CompiledRayTracing]>,
    pub(crate) inner: backend::Module,
    /// The kernels that calls of the functions of the module generated.
    pub(crate) generated: Rc<Cache<Kernel>>,
    /// The messages of Slang for the load.
    diagnostics: Rc<Diagnostics>,
    thread_bound: PhantomData<*const ()>,
}

/// What the backend created on a device for one load of a module: its own
/// objects of the module, each kernel with its layout snapshot, the kernels
/// that the backend cannot run, and the records of the vertex and fragment
/// entry points and of the entry points of ray tracing stages, which the
/// backend wgpu does not record.
pub(crate) struct Loaded {
    pub(crate) module: backend::Module,
    pub(crate) kernels: Vec<(KernelLayout, backend::Kernel)>,
    pub(crate) rejected: Vec<RejectedKernel>,
    pub(crate) render: Vec<CompiledRender>,
    pub(crate) ray_tracing: Vec<CompiledRayTracing>,
    pub(crate) diagnostics: Diagnostics,
}

/// A kernel of a loaded module that cannot be used, such as one that uses an
/// acceleration structure on a device without ray queries or two parameters
/// with one path, with the rejection that [`Module::kernel`] returns for its
/// name, while the other kernels of the module stay usable.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RejectedKernel {
    pub(crate) name: String,
    pub(crate) rejection: Rejection,
}

/// Whose module a load compiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// A module of the program that uses the crate.
    Program,
    /// A module of the crate itself.
    Crate,
}

impl Module {
    /// Returns the kernel with the given name, the name of its function in
    /// the Slang source.
    ///
    /// The kernel is borrowed from the module, so a lookup copies nothing. To
    /// keep the kernel beside its module, such as in a struct, clone it, which
    /// is cheap.
    ///
    /// # Examples
    ///
    /// This example loads a module with one kernel, looks the kernel up, and
    /// prints the size of its thread groups. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "fill",
    ///     r#"
    ///         RWStructuredBuffer<float> data;
    ///
    ///         [shader("compute")]
    ///         [numthreads(64, 1, 1)]
    ///         void fill(uint3 id : SV_DispatchThreadID) { data[id.x] = 1.0; }
    ///     "#,
    /// )?;
    /// let fill = module.kernel("fill")?;
    /// println!("{} runs in groups of {:?}", fill.name(), fill.thread_group_size());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::NotFound`] when no compute
    /// entry point of the module has the name, and of kind
    /// [`ErrorKind::InvalidArgument`] when the kernel is generic and has no
    /// types, which a [`Specialization`](crate::Specialization) of a link
    /// gives it, when the kernel uses two parameters with one path, as
    /// [`Device::load_module`] describes, or when the kernel uses more storage
    /// buffers, which are its `StructuredBuffer` and `RWStructuredBuffer`
    /// parameters, than the device allows, which only a build with the feature
    /// `wgpu` checks. The kind is [`ErrorKind::Unsupported`] in the cases
    /// of the list below, unless the kernel also uses two parameters with one
    /// path. The load keeps the other kernels of a module with a refused kernel.
    ///
    /// On a device of the type `Cpu` or `Cuda`, the kind is
    /// [`ErrorKind::UnsupportedParameter`] when a parameter of the kernel or a
    /// global parameter of its module leads to a resource in memory, such as a
    /// structured buffer of structures with a `StructuredBuffer`, also when the
    /// kernel does not use it. [Pointers in a
    /// shader](crate#pointers-in-a-shader) has the rule.
    ///
    /// These are the cases of [`ErrorKind::Unsupported`]:
    ///
    /// - The kernel uses an acceleration structure, and the build has the
    ///   feature `wgpu`, or the device offers no ray queries.
    /// - The kernel uses a pointer, such as `uniform float* values;`, and the
    ///   build has the feature `wgpu`, or the kernel or its module declares
    ///   one on Direct3D 12.
    /// - The kernel uses a texture that a shader writes, such as a
    ///   `RWTexture2D`, and the build has the feature `wgpu`.
    /// - The kernel uses cooperative vectors, a `ByteAddressBuffer`, or an
    ///   `RWByteAddressBuffer`, and the build has the feature `wgpu`, or the
    ///   device offers no cooperative vectors. A CUDA or CPU device refuses
    ///   every kernel of a module with such a global buffer, also one that
    ///   does not use it. A Direct3D 12, CUDA, or CPU device runs a kernel
    ///   whose cooperative vectors meet no matrix, because Slang turns them
    ///   into plain vectors there.
    /// - The kernel multiplies a matrix and a cooperative vector of types
    ///   that the device does not list, such as a matrix of `float`, or
    ///   accumulates into a matrix on a device that offers no training.
    /// - On a device of the type `Cpu` or `Cuda`, slang-rhi refuses the kernel for
    ///   another reason, which the text of the error gives.
    pub fn kernel(&self, name: &str) -> Result<&Kernel> {
        if let Some(kernel) = self.kernels.iter().find(|kernel| kernel.name() == name) {
            return Ok(kernel);
        }
        if let Some(rejected) = self.rejected.iter().find(|kernel| kernel.name == name) {
            return Err(rejected.rejection.error(FIND));
        }
        Err(Error::new(ErrorKind::NotFound, FIND).with_detail(format!(
            "the module has no compute entry point named `{name}`"
        )))
    }

    /// Returns an iterator over the kernels of the module, in the order of
    /// their compute entry points in the Slang source.
    ///
    /// It leaves out each kernel that cannot be used, for which
    /// [`Module::kernel`] returns an error that says why.
    ///
    /// # Examples
    ///
    /// This example prints the name of each kernel of a file. It needs a GPU
    /// driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module("/tmp/shaders/scale.slang")?;
    /// for kernel in module.kernels() {
    ///     println!("{}", kernel.name());
    /// }
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn kernels(&self) -> Kernels<'_> {
        Kernels {
            kernels: self.kernels.iter(),
        }
    }

    /// Returns the device of the module.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Returns the messages that Slang gave for the load that succeeded, such
    /// as its warnings, or empty diagnostics when it gave none.
    ///
    /// Print them while you write a shader, because Slang warns there about
    /// code that compiles and probably does not do what you want. The
    /// messages of a load that failed are in
    /// [`Error::diagnostics`](crate::Error::diagnostics). With the feature
    /// `wgpu`, a module that the macro `shader!` of the crate `slango-macros`
    /// compiled has none here, because Slang compiled it while the program was
    /// built.
    ///
    /// # Examples
    ///
    /// This example loads a module whose kernel reads a variable that has no
    /// value yet, and prints the warning of Slang. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "forgotten",
    ///     r#"
    ///         RWStructuredBuffer<float> data;
    ///
    ///         [shader("compute")]
    ///         [numthreads(1, 1, 1)]
    ///         void run()
    ///         {
    ///             float value;
    ///             data[0] = value;
    ///         }
    ///     "#,
    /// )?;
    /// if !module.diagnostics().is_empty() {
    ///     eprintln!("{}", module.diagnostics());
    /// }
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }
}

impl fmt::Debug for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Module")
            .field("kernels", &self.kernels)
            .finish_non_exhaustive()
    }
}

/// An iterator over the kernels of a [`Module`], which [`Module::kernels`]
/// returns.
///
/// # Examples
///
/// See the example of [`Module::kernels`].
#[derive(Clone, Debug)]
pub struct Kernels<'a> {
    kernels: slice::Iter<'a, Kernel>,
}

impl<'a> Iterator for Kernels<'a> {
    type Item = &'a Kernel;

    fn next(&mut self) -> Option<Self::Item> {
        self.kernels.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.kernels.size_hint()
    }
}

impl DoubleEndedIterator for Kernels<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.kernels.next_back()
    }
}

impl ExactSizeIterator for Kernels<'_> {}

impl FusedIterator for Kernels<'_> {}

impl Device {
    /// Loads the Slang module in a file and prepares each of its compute
    /// entry points as a [`Kernel`] of this device.
    ///
    /// The load compiles the module on the calling thread, to SPIR-V with
    /// the feature `wgpu`. With the feature `rhi`, it compiles the module for
    /// the device, SPIR-V on Vulkan and DXIL on Direct3D 12, and on Direct3D
    /// 12 it also compiles the vertex entry points to SPIR-V to learn which
    /// vertex attributes they read, because the metadata of DXIL reports
    /// every declared attribute as read.
    ///
    /// Slang searches for a file that the module imports in the directory of
    /// the file and then in
    /// [`DeviceOptions::search_paths`](crate::DeviceOptions::search_paths).
    /// `path` is the path of a file, while `load_module` of `slang-compiler`
    /// takes the name of a module and searches for its file.
    ///
    /// A program sets a parameter by its path, so an entry point that uses two
    /// parameters with one path, such as a global `uniform float x` and a
    /// `uniform float x` of its own, cannot be used. The load keeps the other
    /// entry points, and [`Module::kernel`] or the creation of a pipeline
    /// returns an error for this one. Rename one of the two parameters. For
    /// this, an entry point uses either all global `uniform` values or none,
    /// and on a CUDA or CPU device, it uses every parameter.
    ///
    /// When the module imports two modules that each declare a global parameter
    /// of one name, and an entry point uses only one of the two, it can read 0
    /// from that parameter, without an error. Give them different names.
    ///
    /// The load then creates on the device everything that a dispatch of each
    /// usable kernel needs, so every error of that work surfaces here. Each load
    /// compiles the module afresh, which takes about a tenth of a second with
    /// the feature `wgpu`, so load a module once and keep it.
    /// [`Module::diagnostics`] returns the warnings of Slang.
    ///
    /// # Examples
    ///
    /// This example loads a module from a file and looks up one of its
    /// kernels. It needs a GPU driver or a software driver at run time, so it
    /// is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module("/tmp/shaders/scale.slang")?;
    /// let scale = module.kernel("scale")?;
    /// # drop(scale);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::Io`] when the file cannot be read or is not UTF-8 text.
    /// - [`ErrorKind::InvalidArgument`] when the path is not valid UTF-8,
    ///   which Slang needs.
    /// - [`ErrorKind::Compile`] when Slang cannot compile the module.
    ///   [`Error::diagnostics`](crate::Error::diagnostics) returns the messages
    ///   of Slang, which the text of the error holds as well.
    /// - [`ErrorKind::UnsupportedParameter`] when a kernel has a parameter of
    ///   a kind that this crate does not support, such as a storage
    ///   texture.
    /// - [`ErrorKind::Unsupported`], with the feature `wgpu` only, when a
    ///   kernel has `uniform` parameters of its entry point and the device
    ///   lacks the immediates feature or enough immediate data for them.
    /// - [`ErrorKind::UnsupportedShader`], with the feature `wgpu` only, when
    ///   wgpu rejects the compiled form of a kernel. The source error carries
    ///   the text of wgpu, which names the construct to avoid.
    /// - [`ErrorKind::Backend`] when the backend reports another error while
    ///   it creates a kernel, such as for a thread group larger than the
    ///   device allows.
    ///
    /// With the feature `rhi`, the load compiles the module for the device,
    /// SPIR-V on Vulkan and DXIL on Direct3D 12, and also returns these kinds:
    ///
    /// - [`ErrorKind::Compile`] when Slang or slang-rhi cannot generate the
    ///   code of a kernel for the device or create its pipeline. On Direct3D
    ///   12, this happens for a thread group larger than the DXIL compiler
    ///   allows. Through a defect of slang-rhi, it can also happen there for a
    ///   kernel with both a `ConstantBuffer` and a global `uniform`. Such a
    ///   kernel can also load and then give wrong results without an error.
    ///   [Choosing a backend](crate#choosing-a-backend) says what to write
    ///   instead.
    /// - [`ErrorKind::UnsupportedParameter`] when a kernel uses a resource
    ///   inside a structure that is not the element of a constant buffer or a
    ///   parameter block, or a constant buffer whose element is not a
    ///   structure.
    /// - [`ErrorKind::Backend`] when slang-rhi reports another error while it
    ///   creates a kernel.
    ///
    /// A kernel that uses a `RaytracingAccelerationStructure` does not fail
    /// the load. With the feature `wgpu`, and with the feature `rhi` on a
    /// device without ray queries, [`Module::kernel`] returns an error of
    /// kind [`ErrorKind::Unsupported`] for it instead, and the other kernels
    /// of the module stay usable. On such a device, the load can also fail
    /// with [`ErrorKind::Compile`] first, when Slang cannot generate the code
    /// of the ray queries for the device.
    pub fn load_module(&self, path: impl AsRef<Path>) -> Result<Module> {
        let file = SourceFile::read(path.as_ref(), self.search_paths())?;
        self.load_source(&file.source())
    }

    /// Loads a Slang module from source text and prepares each of its compute
    /// entry points as a [`Kernel`] of this device.
    ///
    /// It works as [`Device::load_module`] does, with `name` as the name of
    /// the module. The source has no directory, so Slang searches for a file
    /// that it imports in the working directory of the process and then in
    /// [`DeviceOptions::search_paths`](crate::DeviceOptions::search_paths). A
    /// stray file in the working directory can therefore replace a module. To
    /// avoid that, give [`Device::load_module`] the absolute path of a file.
    ///
    /// # Examples
    ///
    /// See the example of [`Module::kernel`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Device::load_module`]
    /// returns, except that no file is read.
    pub fn load_module_from_source(&self, name: &str, source: &str) -> Result<Module> {
        let path = format!("{name}.slang");
        self.load_source(&Source {
            name,
            path: &path,
            text: source,
            search_paths: self.search_paths(),
        })
    }

    /// Loads a module of the crate itself, whose source is `source`, without
    /// the module `slang.neural` that the options of the device can add to the
    /// load of a program's module.
    pub(crate) fn load_own_module(&self, name: &str, source: &str) -> Result<Module> {
        let source = Source {
            name,
            path: &format!("{name}.slang"),
            text: source,
            search_paths: &[],
        };
        let loaded = backend::Module::load(self.backend(), &source, Origin::Crate)?;
        Ok(self.module(loaded))
    }

    /// Compiles the module of `source` for the backend of this device and
    /// creates it on the device.
    fn load_source(&self, source: &Source<'_>) -> Result<Module> {
        let loaded = backend::Module::load(self.backend(), source, Origin::Program)
            .map_err(|error| error.in_module(source.name))?;
        Ok(self.module(loaded))
    }

    /// Creates a module on this device from what generated code embeds for
    /// the backend of the build.
    pub(crate) fn load_embedded(&self, embedded: &backend::Embedded<'_>) -> Result<Module> {
        let loaded = backend::Module::load_embedded(self.backend(), embedded)?;
        Ok(self.module(loaded))
    }

    /// Wraps what the backend created for one load as a module of this
    /// device.
    pub(crate) fn module(&self, loaded: Loaded) -> Module {
        let Loaded {
            module,
            kernels,
            rejected,
            render,
            ray_tracing,
            diagnostics,
        } = loaded;
        let kernels: Vec<Kernel> = kernels
            .into_iter()
            .map(|(layout, inner)| Kernel::from_backend(self, layout, inner))
            .collect();
        Module {
            device: self.clone(),
            kernels: kernels.into(),
            rejected: rejected.into(),
            render: render.into(),
            ray_tracing: ray_tracing.into(),
            inner: module,
            generated: Rc::default(),
            diagnostics: Rc::new(diagnostics),
            thread_bound: PhantomData,
        }
    }
}

/// The Slang source of a module read from a file, with the name and the
/// search paths that a load of the file gives Slang.
pub(crate) struct SourceFile<'p> {
    name: String,
    path: &'p str,
    text: String,
    search_paths: Vec<PathBuf>,
}

impl<'p> SourceFile<'p> {
    /// Reads the Slang source in a file, with the file stem as the module
    /// name and, as the search paths, the directory of the file, or `.` when
    /// the path has none, followed by `search_paths`.
    pub(crate) fn read(path: &'p Path, search_paths: &[PathBuf]) -> Result<Self> {
        let Some(path_text) = path.to_str() else {
            return Err(
                Error::new(ErrorKind::InvalidArgument, READ).with_detail(format!(
                    "the path `{}` is not valid UTF-8, which Slang needs",
                    path.display()
                )),
            );
        };
        let text = std::fs::read_to_string(path).map_err(|error| {
            Error::new(ErrorKind::Io, READ)
                .with_detail(format!("`{}`", path.display()))
                .with_source(error)
        })?;
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(path_text)
            .to_owned();
        let directory = path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Ok(Self {
            name,
            path: path_text,
            text,
            search_paths: std::iter::once(directory.to_path_buf())
                .chain(search_paths.iter().cloned())
                .collect(),
        })
    }

    /// Returns the source of the file for a compilation.
    pub(crate) fn source(&self) -> Source<'_> {
        Source {
            name: &self.name,
            path: self.path,
            text: &self.text,
            search_paths: &self.search_paths,
        }
    }
}
