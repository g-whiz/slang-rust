use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use crate::backend;
use crate::error::{Error, ErrorKind, Result};
use crate::resource_table::BindlessLimits;
use crate::texture::MipCache;

const CREATE: &str = "create a device";

/// A GPU device on which this crate runs compute kernels and draws, with the
/// queue through which it submits work to the device.
///
/// A device is the connection of a program to one adapter, which is a GPU or
/// a software implementation of one, such as lavapipe. Create one with
/// [`Device::new`], or, in a build with the feature `wgpu`, from a wgpu
/// device that the program already holds with `wgpu_30::from_device_and_queue`.
///
/// Cloning a device is cheap and returns another handle to the same device.
/// Two devices are equal when one is a clone of the other. Devices of two
/// calls of [`Device::new`] differ, even on one adapter, and so do two that a
/// program builds from one wgpu device with `wgpu_30::from_device_and_queue`.
/// An object works only with the device that created it and with its clones.
///
/// A device is neither [`Send`] nor [`Sync`]: it and every object created
/// from it stay on the thread that created them, because the crate keeps all
/// the GPU objects of a device on one thread whatever graphics library runs
/// them, so a program sends results to other threads as plain data, such as
/// the vector that [`Buffer::read`](crate::Buffer::read) returns. This
/// program does not compile, because a device is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Device>();
/// ```
///
/// This program does not compile either, because a device is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Device>();
/// ```
///
/// # Examples
///
/// See the example of [`Device::new`].
#[derive(Clone)]
pub struct Device {
    inner: backend::Device,
    search_paths: Arc<[PathBuf]>,
    identity: Arc<()>,
    mip_cache: Rc<MipCache>,
    thread_bound: PhantomData<*const ()>,
}

impl Device {
    /// Creates a device on the adapter that the options select.
    ///
    /// Use this to start running kernels and drawing. The device runs on the
    /// [backend](crate#choosing-a-backend) of the build.
    ///
    /// # Examples
    ///
    /// This example creates a device on a software adapter and prints its
    /// name. It needs a software adapter at run time, such as lavapipe on
    /// Linux, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{AdapterSelection, Device, DeviceOptions};
    ///
    /// let options = DeviceOptions::default().with_adapter(AdapterSelection::Software);
    /// let device = Device::new(&options)?;
    /// println!("running on {}", device.adapter_name());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of kind
    /// [`ErrorKind::NoAdapter`](crate::ErrorKind::NoAdapter) when no adapter
    /// matches [`DeviceOptions::adapter`], and of kind
    /// [`ErrorKind::DeviceRequest`](crate::ErrorKind::DeviceRequest) when the
    /// adapter refuses to create the device. The kind is
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// a path of [`DeviceOptions::search_paths`] is not valid UTF-8 or holds
    /// a NUL byte. With the feature `optix`, it is also the kind for a
    /// directory of the OptiX headers that the options cannot give the
    /// device, as `DeviceOptions::optix_include_dir` states. With the feature
    /// `neural`, it also returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when
    /// `DeviceOptions::neural` is `true` for a device of Direct3D 12.
    ///
    /// # Platform support
    ///
    /// With the feature `wgpu`, the device searches the adapters of Vulkan,
    /// Direct3D 12, and Metal, the graphics interfaces of Linux, Windows, and
    /// macOS. It has the immediates feature, through which a kernel receives
    /// the `uniform` parameters of its entry point, the function that a
    /// dispatch runs, whenever the adapter offers that feature, and then with
    /// the largest size of immediate data that the adapter allows. It also has
    /// the limits of the adapter on the size of a buffer, on the size of a
    /// storage buffer, which is a buffer that a shader reads or writes as an
    /// array, and on the number of storage buffers of one
    /// [`Kernel`](crate::Kernel), and the default limits of wgpu otherwise.
    ///
    /// With the feature `rhi`, the device is a device of slang-rhi on Vulkan
    /// on Linux and on Direct3D 12 on Windows, which receives those
    /// parameters without a feature of the adapter, or on CUDA or the CPU
    /// when [`DeviceOptions::device_type`] names one of them.
    pub fn new(options: &DeviceOptions) -> Result<Self> {
        check_search_paths(&options.search_paths)?;
        Ok(Self::from_backend(
            backend::Device::new(options)?,
            &options.search_paths,
        ))
    }

    /// Returns the name of the adapter of the device, as its driver reports
    /// it, such as `llvmpipe (LLVM 19.1.7, 256 bits)` for lavapipe.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::new`].
    #[must_use]
    pub fn adapter_name(&self) -> &str {
        self.inner.adapter_name()
    }

    /// Returns the names of the adapters of the machine on which
    /// [`Device::new`] can create a device of the type `device_type`, in the
    /// order in which [`AdapterSelection::Name`] searches them, or an empty
    /// vector when it finds none.
    ///
    /// Use it to show a user the adapters to choose from. Two adapters can
    /// have the same name, of which [`AdapterSelection::Name`] selects the
    /// first.
    ///
    /// # Examples
    ///
    /// This example prints each adapter and opens a device on the last. It
    /// needs a GPU driver or a software driver at run time, so it is compiled
    /// but not run:
    ///
    /// ```no_run
    /// use slango::{AdapterSelection, Device, DeviceOptions, DeviceType};
    ///
    /// let names = Device::adapter_names(DeviceType::Platform)?;
    /// for name in &names {
    ///     println!("{name}");
    /// }
    /// if let Some(name) = names.last() {
    ///     let adapter = AdapterSelection::Name(name.clone());
    ///     let device = Device::new(&DeviceOptions::default().with_adapter(adapter))?;
    ///     assert_eq!(device.adapter_name(), name);
    /// }
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of kind
    /// [`ErrorKind::NoAdapter`](crate::ErrorKind::NoAdapter) when slang-rhi
    /// cannot list the adapters, which only a build with the feature `rhi`
    /// can return.
    pub fn adapter_names(device_type: DeviceType) -> Result<Vec<String>> {
        backend::Device::adapter_names(device_type)
    }

    pub(crate) fn from_backend(inner: backend::Device, search_paths: &[PathBuf]) -> Self {
        Self {
            inner,
            search_paths: search_paths.into(),
            identity: Arc::new(()),
            mip_cache: Rc::default(),
            thread_bound: PhantomData,
        }
    }

    pub(crate) fn backend(&self) -> &backend::Device {
        &self.inner
    }

    /// Returns the pipelines with which the device generates mip levels.
    pub(crate) fn mip_cache(&self) -> &MipCache {
        &self.mip_cache
    }

    /// Returns the search paths of the options of the device.
    pub(crate) fn search_paths(&self) -> &[PathBuf] {
        &self.search_paths
    }
}

impl PartialEq for Device {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }
}

impl Eq for Device {}

impl Hash for Device {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.identity).hash(state);
    }
}

impl fmt::Debug for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Device")
            .field("adapter", &self.adapter_name())
            .finish_non_exhaustive()
    }
}

/// The options with which [`Device::new`] creates a device.
///
/// Start from [`DeviceOptions::default`] and change the options that matter
/// with the methods whose names start with `with_`, or through the fields. The
/// struct is non-exhaustive, so a later version can add options, and a program
/// cannot write it as a struct literal.
///
/// # Examples
///
/// See the example of [`Device::new`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct DeviceOptions {
    /// The adapter on which to create the device, among the adapters of
    /// [`DeviceOptions::device_type`].
    pub adapter: AdapterSelection,
    /// The kind of device to create, [`DeviceType::Platform`] by default.
    pub device_type: DeviceType,
    /// The directories in which Slang searches for the files that a module
    /// imports or includes, in their order, which are none by default.
    ///
    /// [`Device::load_module`] searches the directory of the file first.
    /// [`Device::load_module_from_source`], whose source has no directory,
    /// searches the working directory of the process first, so a stray file
    /// there can replace a module of these directories. To avoid that, load a
    /// file by its absolute path. The paths also apply when a call of a
    /// [`Function`](crate::Function) of the module compiles it again. The
    /// working directory of the load resolves a relative path. A module that
    /// the macro `shader!` of the crate `slango-macros` compiled holds what it
    /// imports, so the paths do not apply to it.
    pub search_paths: Vec<PathBuf>,
    /// The numbers of descriptors that the device reserves for the entries of
    /// its [`ResourceTable`](crate::ResourceTable)s, or `None`, the default,
    /// for those of [`BindlessLimits::new`].
    pub bindless_limits: Option<BindlessLimits>,
    /// The directory of the OptiX headers, which holds `optix.h`, for a
    /// device of the type `DeviceType::Cuda`, or `None`, the default, for the
    /// directories that Slang searches itself.
    ///
    /// A device of the type `DeviceType::Cuda` compiles the ray tracing
    /// pipelines of OptiX at run time with NVRTC, which reads these headers.
    /// Without this option, Slang searches the include paths of NVRTC, the
    /// directory `external/optix-dev/include` three levels above the
    /// executable, and, on Linux, the directories `NVIDIA-OptiX-SDK-*/include`
    /// in the home directory or, on Windows, those of the OptiX SDK under
    /// `%PROGRAMDATA%`. The Slang clone of a vendored build holds the headers
    /// in `external/optix-dev/include`.
    ///
    /// Available only with the `optix` feature.
    ///
    /// # Errors
    ///
    /// [`Device::new`] fails with
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// this option names a directory for another device type, or a directory
    /// whose path is not UTF-8 or holds a NUL byte or a newline.
    #[cfg(feature = "optix")]
    pub optix_include_dir: Option<PathBuf>,
    /// Whether a shader can import Slang's module `slang.neural`, with the
    /// layers of small neural networks, `false` by default.
    ///
    /// With `true`, each load of a module on the device first compiles
    /// `slang.neural`, whether or not the shader imports it, which took between
    /// 0.7 and 7 seconds in measurements. A program that needs it for one
    /// shader opens a second device for that shader.
    ///
    /// Slang marks the module as experimental and warns against its use in
    /// production, and it can change with each version of Slang. The option
    /// turns on every other experimental part of Slang for the shaders of the
    /// device as well.
    ///
    /// The layers read their parameters through a pointer, to which
    /// [`Call::address`](crate::Call::address) gives the address of a buffer.
    ///
    /// Available only with the `neural` feature.
    ///
    /// # Errors
    ///
    /// [`Device::new`] fails with
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when this
    /// option is `true` for a device of Direct3D 12.
    ///
    /// # Platform support
    ///
    /// The layers run on Vulkan, on CUDA, and on the CPU, and not on
    /// Direct3D 12, for which Slang compiles no pointers. The backward pass of
    /// a layer runs on Vulkan and on CUDA only, and a module with one fails to
    /// load on the CPU with
    /// [`ErrorKind::Compile`](crate::ErrorKind::Compile).
    #[cfg(feature = "neural")]
    pub neural: bool,
    /// Whether the groups of [`Batch::debug_group`](crate::Batch::debug_group)
    /// reach a graphics debugger on Vulkan, `false` by default.
    ///
    /// The option turns on the Vulkan extension through which a program names
    /// its commands. On another graphics API, the groups do not depend on it.
    /// The backend `wgpu` ignores the option, because it has no batches.
    pub debug_labels: bool,
}

impl DeviceOptions {
    /// Returns a copy that selects the adapter by `adapter`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::new`].
    #[must_use]
    pub fn with_adapter(mut self, adapter: AdapterSelection) -> Self {
        self.adapter = adapter;
        self
    }

    /// Returns a copy for a device of the type `device_type`.
    ///
    /// # Examples
    ///
    /// See the example of [`DeviceType`].
    #[must_use]
    pub fn with_device_type(mut self, device_type: DeviceType) -> Self {
        self.device_type = device_type;
        self
    }

    /// Returns a copy that also searches the directory `path` for the files
    /// that a module imports, after the directories added before.
    ///
    /// # Examples
    ///
    /// This example loads a module that a program embeds and that imports the
    /// file `/tmp/shaders/helper.slang`. It needs that file and a GPU driver or
    /// a software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions};
    ///
    /// let options = DeviceOptions::default().with_search_path("/tmp/shaders");
    /// let device = Device::new(&options)?;
    /// let module = device.load_module_from_source(
    ///     "double",
    ///     r#"
    ///         import helper;
    ///
    ///         RWStructuredBuffer<float> data;
    ///
    ///         [shader("compute")]
    ///         [numthreads(1, 1, 1)]
    ///         void run(uint3 id : SV_DispatchThreadID) { data[id.x] = twice(data[id.x]); }
    ///     "#,
    /// )?;
    /// # drop(module);
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn with_search_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.search_paths.push(path.into());
        self
    }

    /// Returns a copy whose device reserves the numbers of descriptors of
    /// `limits` for the entries of its resource tables.
    ///
    /// The five counts are at least 1 each and give at most 262144 together.
    /// On Direct3D 12, the count of samplers is at most 1024. On a device for
    /// which [`Device::supports_bindless`] returns `false`, the limits have no
    /// effect.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    ///
    /// # Errors
    ///
    /// The method always succeeds. [`Device::new`] fails with
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) for
    /// counts outside these ranges, and with
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) for any
    /// limits with the feature `wgpu`, which has no resource tables.
    #[must_use]
    pub fn with_bindless_limits(mut self, limits: BindlessLimits) -> Self {
        self.bindless_limits = Some(limits);
        self
    }

    /// Returns a copy that names `dir` as the directory of the OptiX headers,
    /// for a device of the type `DeviceType::Cuda`.
    ///
    /// Available only with the `optix` feature.
    ///
    /// # Examples
    ///
    /// ```
    /// use slango::{DeviceOptions, DeviceType};
    ///
    /// let options = DeviceOptions::default()
    ///     .with_device_type(DeviceType::Cuda)
    ///     .with_optix_include_dir("/tmp/optix/include");
    /// assert!(options.optix_include_dir.is_some());
    /// ```
    #[cfg(feature = "optix")]
    #[must_use]
    pub fn with_optix_include_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.optix_include_dir = Some(dir.into());
        self
    }

    /// Returns a copy whose debug groups reach a graphics debugger on Vulkan
    /// when `debug_labels` is `true`.
    ///
    /// # Examples
    ///
    /// ```
    /// let options = slango::DeviceOptions::default().with_debug_labels(true);
    /// assert!(options.debug_labels);
    /// ```
    #[must_use]
    pub fn with_debug_labels(mut self, debug_labels: bool) -> Self {
        self.debug_labels = debug_labels;
        self
    }

    /// Returns a copy whose device lets a shader import Slang's module
    /// `slang.neural` when `neural` is `true`.
    ///
    /// Available only with the `neural` feature.
    ///
    /// # Examples
    ///
    /// ```
    /// let options = slango::DeviceOptions::default().with_neural(true);
    /// assert!(options.neural);
    /// ```
    #[cfg(feature = "neural")]
    #[must_use]
    pub fn with_neural(mut self, neural: bool) -> Self {
        self.neural = neural;
        self
    }
}

/// The kind of device on which [`Device::new`] creates a device: the
/// graphics API of the platform, or, with the backend `rhi`, CUDA or the
/// central processing unit (CPU).
///
/// The variants follow the Cargo features of the build, so a program names
/// only a device type that its build can open. The enumeration is
/// non-exhaustive, so a later version can add device types, and a `match` on
/// it needs a wildcard arm.
///
/// On CUDA and the CPU, a load takes every parameter that a kernel declares
/// as used, so a call sets every one of them, and a parameter of a shape that
/// the backend `rhi` refuses fails the load with
/// [`ErrorKind::UnsupportedParameter`](crate::ErrorKind::UnsupportedParameter)
/// even when the kernel does not use it. A `bool` takes 1 byte there, so a
/// structured buffer of `bool` takes elements of 1 byte, and a call refuses a
/// [`Buffer`](crate::Buffer) of the Rust `bool`, `u32`, or `i32` for it.
///
/// # Examples
///
/// This example opens a device of the default type, which every build
/// offers. It needs a GPU driver or a software driver at run time, so it is
/// compiled but not run:
///
/// ```no_run
/// use slango::{Device, DeviceOptions, DeviceType};
///
/// let options = DeviceOptions::default().with_device_type(DeviceType::Platform);
/// let device = Device::new(&options)?;
/// # drop(device);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DeviceType {
    /// The graphics API of the platform: with the feature `wgpu`, the one
    /// that wgpu finds, and with the feature `rhi`, Vulkan on Linux and
    /// Direct3D 12 on Windows. Every kernel, draw, and call of ray tracing of
    /// the crate runs on it, where the device offers what the call needs.
    #[default]
    Platform,
    /// CUDA, the compute API of NVIDIA, which runs kernels on an NVIDIA GPU,
    /// with the feature `cuda`.
    ///
    /// The device needs the NVIDIA driver at run time, without which
    /// [`Device::new`] finds no adapter, and the CUDA toolkit with NVRTC,
    /// without which it cannot create the device. It runs compute kernels,
    /// with textures and samplers, and offers no render pipelines and no ray
    /// queries. It offers fewer textures than a device of the type
    /// `Platform`, which [`Device::format_support`] reports for each format. [`RenderPipeline::new`](crate::RenderPipeline::new)
    /// fails with [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported),
    /// and so does [`Module::kernel`](crate::Module::kernel) for a kernel that
    /// declares an acceleration structure or a `ByteAddressBuffer`, which
    /// takes a cooperative vector matrix. A module whose kernel calls
    /// `TraceRayInline` fails to load with
    /// [`ErrorKind::Compile`](crate::ErrorKind::Compile), because Slang cannot
    /// compile a ray query for CUDA.
    ///
    /// With the feature `optix`, the device also builds acceleration
    /// structures and runs ray tracing pipelines through OptiX.
    /// [`Tlas::new`](crate::Tlas::new) on this device waits on the host until
    /// the builds of the [`Blas`](crate::Blas) values of its instances have
    /// run. [`Tlas::update`](crate::Tlas::update) fails with
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when an
    /// instance names another [`Blas`](crate::Blas) than before. The [crate
    /// documentation of slang-rhi](slang_rhi#ray-tracing-on-cuda) states the
    /// other differences of ray tracing on OptiX, among them that OptiX
    /// refuses a payload larger than the size that the pipeline states.
    ///
    /// A kernel with an entry point named `main` fails on this device through
    /// a defect of slang-rhi, which the crate does not guard against.
    ///
    /// A shader runs like native code on this device, so load only Slang code
    /// that the program trusts, as [Trust in shaders on the CPU and
    /// CUDA](crate#trust-in-shaders-on-the-cpu-and-cuda) states.
    #[cfg(feature = "cuda")]
    Cuda,
    /// The central processing unit, which runs kernels on the host, with the
    /// feature `cpu`.
    ///
    /// Slang compiles each kernel to C++ and builds it with a C++ compiler of
    /// the system when the module loads, which is `g++` on `PATH` on Linux
    /// and the Microsoft compiler of a Visual Studio that Slang finds on
    /// Windows. The device runs compute kernels only: textures, samplers,
    /// render pipelines, acceleration structures, ray queries, and ray tracing
    /// pipelines fail with
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), and so does
    /// [`Module::kernel`](crate::Module::kernel) for a kernel that declares an
    /// acceleration structure or a `ByteAddressBuffer`, which takes a
    /// cooperative vector matrix. A module whose kernel calls `TraceRayInline`,
    /// or whose ray generation entry point calls `TraceRay`, fails to load
    /// with [`ErrorKind::Compile`](crate::ErrorKind::Compile). The device
    /// reports no limit of buffers or dispatches, and the crate checks none.
    ///
    /// An entry point named `main` fails on this device through a defect of
    /// slang-rhi, which the crate does not guard against.
    ///
    /// A shader runs like native code on this device, so load only Slang code
    /// that the program trusts, as [Trust in shaders on the CPU and
    /// CUDA](crate#trust-in-shaders-on-the-cpu-and-cuda) states.
    #[cfg(feature = "cpu")]
    Cpu,
}

/// The way in which [`Device::new`] chooses an adapter, a GPU or a software
/// implementation of one.
///
/// The enumeration is non-exhaustive, so a later version can add ways, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// This example selects the first adapter whose name contains `NVIDIA`. It
/// needs such an adapter at run time, so it is compiled but not run:
///
/// ```no_run
/// use slango::{AdapterSelection, Device, DeviceOptions};
///
/// let options =
///     DeviceOptions::default().with_adapter(AdapterSelection::Name("NVIDIA".to_owned()));
/// let device = Device::new(&options)?;
/// # drop(device);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AdapterSelection {
    /// The adapter that the backend chooses when a program states no
    /// preference, a GPU or a software adapter. With the feature `wgpu`, it
    /// is the first adapter that wgpu finds, and with the feature `rhi`, the
    /// adapter that slang-rhi opens a device on when it is given none.
    #[default]
    Default,
    /// A software adapter, an implementation of a GPU that runs on the
    /// central processing unit (CPU), such as lavapipe on Linux or the
    /// Windows Advanced Rasterization Platform (WARP) on Windows. Use it for
    /// results that do not depend on the GPU of the machine, such as in
    /// continuous integration.
    ///
    /// # Platform support
    ///
    /// Metal, the graphics interface of macOS, offers no software adapter,
    /// so this selection finds no adapter on macOS unless a Vulkan driver
    /// provides one.
    Software,
    /// The first adapter whose name contains this text, which matches with
    /// the case of each letter. The name is what [`Device::adapter_name`]
    /// returns, and [`Device::adapter_names`] lists the names to choose from.
    Name(String),
}

/// Fails with [`ErrorKind::InvalidArgument`] on a path of `paths` that Slang
/// cannot take, one that is not UTF-8 or holds a NUL byte.
fn check_search_paths(paths: &[PathBuf]) -> Result<()> {
    for path in paths {
        let problem = match path.to_str() {
            None => "is not valid UTF-8",
            Some(text) if text.contains('\0') => "holds a NUL byte",
            Some(_) => continue,
        };
        return Err(
            Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(format!(
                "the search path `{}` {problem}",
                path.display().to_string().escape_debug()
            )),
        );
    }
    Ok(())
}

/// Returns the detail of the error that no adapter of the device type
/// `device_type` is the one that `wanted` describes, with the names of those
/// that the backend found.
pub(crate) fn no_adapter_detail(wanted: &str, device_type: DeviceType, names: &[String]) -> String {
    if names.is_empty() {
        return format!(
            "{wanted}, and the machine has no adapter of the device type `{device_type:?}`"
        );
    }
    let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    format!(
        "{wanted}, and the adapters of the device type `{device_type:?}` are {}",
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{AdapterSelection, Device, DeviceOptions, DeviceType, no_adapter_detail};
    use crate::ErrorKind;

    #[test]
    fn default_options_select_the_default_adapter_of_the_platform() {
        let options = DeviceOptions::default();
        assert_eq!(options.adapter, AdapterSelection::Default);
        assert_eq!(options.device_type, DeviceType::Platform);
    }

    #[test]
    fn search_paths_keep_their_order() {
        let options = DeviceOptions::default()
            .with_search_path("/tmp/first")
            .with_search_path("/tmp/second");
        assert_eq!(
            options.search_paths,
            [Path::new("/tmp/first"), Path::new("/tmp/second")]
        );
    }

    #[test]
    fn a_missing_adapter_names_the_adapters_that_exist() {
        let wanted = "no adapter has a name that contains `Radeon`";
        assert_eq!(
            no_adapter_detail(
                wanted,
                DeviceType::Platform,
                &["llvmpipe".to_owned(), "GeForce".to_owned()]
            ),
            "no adapter has a name that contains `Radeon`, and the adapters of the device type `Platform` are `llvmpipe`, `GeForce`"
        );
        assert_eq!(
            no_adapter_detail(wanted, DeviceType::Platform, &[]),
            "no adapter has a name that contains `Radeon`, and the machine has no adapter of the device type `Platform`"
        );
    }

    fn assert_refused_search_path(path: impl Into<PathBuf>, detail: &str) {
        let options = DeviceOptions::default()
            .with_search_path("/tmp/shaders")
            .with_search_path(path.into());
        let error = Device::new(&options).expect_err("Slang cannot take the path");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert!(error.to_string().ends_with(detail), "{error}");
    }

    #[test]
    fn a_search_path_with_a_nul_byte_is_refused() {
        assert_refused_search_path("/tmp/a\0b", r"the search path `/tmp/a\0b` holds a NUL byte");
    }

    #[cfg(unix)]
    #[test]
    fn a_search_path_that_is_not_utf_8_is_refused() {
        use std::os::unix::ffi::OsStrExt as _;

        assert_refused_search_path(
            Path::new(std::ffi::OsStr::from_bytes(b"/tmp/\xff")),
            "is not valid UTF-8",
        );
    }

    fn assert_clone<T: Clone + 'static>() {}

    fn assert_send_sync_clone<T: Send + Sync + Clone + 'static>() {}

    #[test]
    fn devices_are_clone_and_their_options_are_send_sync_and_clone() {
        assert_clone::<Device>();
        assert_send_sync_clone::<DeviceOptions>();
        assert_send_sync_clone::<AdapterSelection>();
        assert_send_sync_clone::<DeviceType>();
    }
}
