use std::fmt;
use std::marker::PhantomData;
#[cfg(feature = "optix")]
use std::path::PathBuf;
use std::sync::Arc;

use crate::backend;
use crate::error::Result;

/// A GPU device on which this crate runs compute kernels and draws, with the
/// queue through which it submits work to the device.
///
/// A device is the connection of a program to one adapter, which is a GPU or
/// a software implementation of one, such as lavapipe. Create one with
/// [`Device::new`], or, in a build with the feature `wgpu`, from a wgpu
/// device that the program already holds with `wgpu::from_device_and_queue`.
///
/// Cloning a device is cheap and returns another handle to the same device.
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
    identity: Arc<()>,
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
    /// let mut options = DeviceOptions::default();
    /// options.adapter = AdapterSelection::Software;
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
    /// adapter refuses to create the device. With the feature `optix`, it
    /// also returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) for a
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
        Ok(Self::from_backend(backend::Device::new(options)?))
    }

    /// Returns the name of the adapter of the device, as its driver reports
    /// it, such as `llvmpipe (LLVM 19.1.7, 256 bits)` for lavapipe.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::new`].
    #[must_use]
    pub fn adapter_name(&self) -> String {
        self.inner.adapter_name()
    }

    pub(crate) fn from_backend(inner: backend::Device) -> Self {
        Self {
            inner,
            identity: Arc::new(()),
            thread_bound: PhantomData,
        }
    }

    /// Returns whether `other` is this device or a clone of it.
    ///
    /// wgpu 30 compares two devices by an identifier that counts within one
    /// wgpu instance only, so two devices of two instances can compare
    /// equal, and this compares the allocation that the clones share instead.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }

    pub(crate) fn backend(&self) -> &backend::Device {
        &self.inner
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
/// Start from [`DeviceOptions::default`] and change the fields that matter.
/// The struct is non-exhaustive, so a later version can add options, and a
/// program sets each field on a default value instead of writing a struct
/// literal.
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
/// let mut options = DeviceOptions::default();
/// options.device_type = DeviceType::Platform;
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
    /// queries. [`Module::render_pipeline`](crate::Module::render_pipeline)
    /// fails with [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported),
    /// and so does [`Module::kernel`](crate::Module::kernel) for a kernel that
    /// declares an acceleration structure or a `ByteAddressBuffer`, which
    /// takes a cooperative matrix. A module whose kernel calls
    /// `TraceRayInline` fails to load with
    /// [`ErrorKind::Compile`](crate::ErrorKind::Compile), because Slang cannot
    /// compile a ray query for CUDA.
    ///
    /// With the feature `optix`, the device also builds acceleration
    /// structures and runs ray tracing pipelines through OptiX.
    /// [`Device::build_tlas`] on this device waits on the host until the
    /// builds of the [`Blas`](crate::Blas) values of its instances have run.
    /// [`Tlas::update`](crate::Tlas::update) fails with
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when an
    /// instance names another [`Blas`](crate::Blas) than before.
    /// The [crate documentation of slang-rhi](slang_rhi#ray-tracing-on-cuda)
    /// states the other differences of ray tracing on OptiX, among them that
    /// OptiX refuses a payload larger than the size that the pipeline states.
    ///
    /// A kernel with an entry point named `main` fails on this device through
    /// a defect of slang-rhi, which the crate does not guard against.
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
    /// cooperative matrix. A module whose kernel calls `TraceRayInline`,
    /// or whose ray generation entry point calls `TraceRay`, fails to load
    /// with [`ErrorKind::Compile`](crate::ErrorKind::Compile). The device
    /// reports no limit of buffers or dispatches, and the crate checks none.
    ///
    /// An entry point named `main` fails on this device through a defect of
    /// slang-rhi, which the crate does not guard against.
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
/// let mut options = DeviceOptions::default();
/// options.adapter = AdapterSelection::Name("NVIDIA".to_owned());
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
    /// returns.
    Name(String),
}

#[cfg(test)]
mod tests {
    use super::{AdapterSelection, Device, DeviceOptions, DeviceType};

    #[test]
    fn default_options_select_the_default_adapter_of_the_platform() {
        let options = DeviceOptions::default();
        assert_eq!(options.adapter, AdapterSelection::Default);
        assert_eq!(options.device_type, DeviceType::Platform);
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
