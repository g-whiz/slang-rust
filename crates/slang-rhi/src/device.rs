#[cfg(feature = "optix")]
use std::ffi::CString;
use std::ffi::{CStr, c_char, c_void};
use std::fmt;
use std::num::NonZeroU64;
#[cfg(feature = "optix")]
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "optix")]
use slang_compiler::CompilerOptions;
use slang_compiler::{GlobalSession, Session};
use slang_compiler_sys::ISession;
#[cfg(feature = "optix")]
use slang_compiler_sys::{
    CompilerOptionEntry, CompilerOptionName, CompilerOptionValue, CompilerOptionValueKind,
};
use slang_rhi_sys::{Capability, Feature, IAdapter, IDevice, IRHI};

use crate::callback::{self, Callback, DebugMessage};
use crate::compile_session::has_feature;
use crate::error::{self, Error, Operation, Result, check_feature};
use crate::guard;
use crate::instance;
use crate::owned::Owned;
use crate::resource_table::{BindlessLimits, SubmittedViews};

/// A graphics or compute API that this crate can open a device on.
///
/// The enumeration is non-exhaustive, so a later version can add device
/// types, and a `match` on it needs a wildcard arm. This crate builds the
/// Vulkan backend of slang-rhi on Linux and its Direct3D 12 backend on
/// Windows, and on both platforms the CUDA backend with the feature `cuda`
/// and the CPU backend with the feature `cpu`. A device of a type that the
/// platform does not have, or of a type whose feature is off, fails to open,
/// and [`adapters`] lists no adapter of it. [`DeviceType::Default`] never
/// selects CUDA or the CPU.
///
/// The Direct3D 11, Metal, and WebGPU backends of slang-rhi have no value,
/// because this crate builds none of them.
///
/// # Examples
///
/// See the example of [`adapters`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DeviceType {
    /// The default graphics API of the platform, which is Vulkan on Linux and
    /// Direct3D 12 on Windows.
    #[default]
    Default,
    /// Direct3D 12.
    D3d12,
    /// Vulkan.
    Vulkan,
    /// The central processing unit (CPU), with no graphics API, which runs
    /// compute kernels on the host.
    ///
    /// A device of this type needs the feature `cpu`. Slang compiles its
    /// kernels to C++ and builds them with a C++ compiler of the system at
    /// run time, which is `g++` on `PATH` on Linux and the Microsoft compiler
    /// of a Visual Studio that Slang finds through `vswhere` on Windows.
    /// Without that compiler, the creation of a compute pipeline fails with
    /// the kind [`ErrorKind::Compile`](crate::ErrorKind::Compile). The words
    /// `pass-through compiler not found` in its diagnostics mean that Slang found
    /// no C++ compiler, which is a compiler on `PATH` on Linux. The device
    /// runs compute kernels only: it offers no textures, samplers, render
    /// pipelines, render passes, acceleration structures, or ray tracing
    /// pipelines.
    ///
    /// A shader runs with the rights of the process, so read
    /// [CUDA and CPU devices](crate#cuda-and-cpu-devices) before you load one.
    Cpu,
    /// CUDA, the compute API of NVIDIA, which runs compute kernels on an
    /// NVIDIA GPU.
    ///
    /// A device of this type needs the feature `cuda`. At run time it needs
    /// the NVIDIA driver, without which [`adapters`] lists no CUDA adapter,
    /// and the CUDA toolkit with NVRTC and `cuda_runtime.h`, without which
    /// [`Device::new`] fails with the kind
    /// [`ErrorKind::NoDevice`](crate::ErrorKind::NoDevice). The device runs
    /// compute kernels and offers textures and samplers to them, and it
    /// offers no render pipelines, render passes, or ray queries.
    ///
    /// In a build with the feature `optix`, the device also offers
    /// acceleration structures and ray tracing pipelines through OptiX, whose
    /// headers a program names with `DeviceDesc::with_optix_include_dir`.
    /// Without that feature, it offers neither.
    ///
    /// The crate checks only the parameters of a shader, so read
    /// [CUDA and CPU devices](crate#cuda-and-cpu-devices) before you load one.
    Cuda,
}

impl DeviceType {
    pub(crate) fn to_raw(self) -> slang_rhi_sys::DeviceType {
        match self {
            Self::Default => slang_rhi_sys::DeviceType::Default,
            Self::D3d12 => slang_rhi_sys::DeviceType::D3D12,
            Self::Vulkan => slang_rhi_sys::DeviceType::Vulkan,
            Self::Cpu => slang_rhi_sys::DeviceType::CPU,
            Self::Cuda => slang_rhi_sys::DeviceType::CUDA,
        }
    }

    fn from_raw(raw: slang_rhi_sys::DeviceType, operation: Operation) -> Result<Self> {
        match raw {
            slang_rhi_sys::DeviceType::Default => Ok(Self::Default),
            slang_rhi_sys::DeviceType::D3D12 => Ok(Self::D3d12),
            slang_rhi_sys::DeviceType::Vulkan => Ok(Self::Vulkan),
            slang_rhi_sys::DeviceType::CPU => Ok(Self::Cpu),
            slang_rhi_sys::DeviceType::CUDA => Ok(Self::Cuda),
            other => Err(Error::unrecognized(
                operation,
                format!("slang-rhi reported the device type {}", other.0),
            )),
        }
    }
}

/// The kind of hardware of an adapter.
///
/// The enumeration is non-exhaustive, so a later version can add kinds, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`adapters`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AdapterType {
    /// A graphics card of its own.
    Discrete,
    /// A graphics processor that shares the chip and memory of the CPU.
    Integrated,
    /// A driver that runs on the CPU, such as lavapipe on Vulkan or WARP on
    /// Direct3D 12.
    Software,
    /// A kind that the driver does not report.
    Unknown,
}

impl AdapterType {
    fn from_raw(raw: slang_rhi_sys::AdapterType) -> Result<Self> {
        match raw {
            slang_rhi_sys::AdapterType::Discrete => Ok(Self::Discrete),
            slang_rhi_sys::AdapterType::Integrated => Ok(Self::Integrated),
            slang_rhi_sys::AdapterType::Software => Ok(Self::Software),
            slang_rhi_sys::AdapterType::Unknown => Ok(Self::Unknown),
            other => Err(Error::unrecognized(
                Operation::ListAdapters,
                format!("slang-rhi reported the adapter type {}", other.0),
            )),
        }
    }
}

/// One adapter, a graphics processor or a software driver that a device can
/// open, with a copy of its information.
///
/// Get the adapters of a graphics API from [`adapters`], and open a device on
/// one with [`DeviceDesc::with_adapter`].
///
/// # Examples
///
/// See the example of [`adapters`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Adapter {
    device_type: DeviceType,
    hardware: AdapterType,
    name: String,
    vendor_id: u32,
    device_id: u32,
    luid: [u8; 16],
    position: u32,
}

impl Adapter {
    /// Returns the graphics API of the adapter.
    ///
    /// # Examples
    ///
    /// See the example of [`adapters`].
    #[must_use]
    pub fn device_type(&self) -> DeviceType {
        self.device_type
    }

    /// Returns the kind of hardware of the adapter.
    ///
    /// # Examples
    ///
    /// See the example of [`adapters`].
    #[must_use]
    pub fn adapter_type(&self) -> AdapterType {
        self.hardware
    }

    /// Returns the name of the adapter, with each sequence that is not valid
    /// UTF-8 replaced by U+FFFD, the replacement character.
    ///
    /// # Examples
    ///
    /// See the example of [`adapters`].
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the identifier of the vendor of the adapter, which the
    /// Peripheral Component Interconnect (PCI) standard assigns.
    ///
    /// # Examples
    ///
    /// See the example of [`adapters`].
    #[must_use]
    pub fn vendor_id(&self) -> u32 {
        self.vendor_id
    }

    /// Returns the identifier of the adapter that its vendor assigns.
    ///
    /// # Examples
    ///
    /// See the example of [`adapters`].
    #[must_use]
    pub fn device_id(&self) -> u32 {
        self.device_id
    }

    /// Returns the locally unique identifier (LUID) of the adapter, which
    /// identifies it among the adapters of the machine.
    ///
    /// # Examples
    ///
    /// See the example of [`adapters`].
    #[must_use]
    pub fn luid(&self) -> [u8; 16] {
        self.luid
    }
}

/// Returns the text of a fixed array of C characters up to its first NUL
/// byte, or all of it when it has none, with each sequence that is not valid
/// UTF-8 replaced by U+FFFD.
fn name_from_array(name: &[c_char]) -> String {
    let bytes: Vec<u8> = name
        .iter()
        .map(|byte| byte.to_ne_bytes()[0])
        .take_while(|byte| *byte != 0)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Copies the information of the adapter at `position`, or returns `None`
/// when the instance has no adapter there.
fn fetch_adapter(
    rhi: NonNull<IRHI>,
    device_type: DeviceType,
    position: u32,
) -> Result<Option<(NonNull<IAdapter>, Adapter)>> {
    let raw_type = device_type.to_raw();
    let adapter = guard::call("IRHI::getAdapter", || {
        // SAFETY: `rhi` is the live instance of the process, and the caller
        // holds the lock of the crate around calls through it.
        unsafe { IRHI::getAdapter(rhi.as_ptr(), raw_type, position) }
    });
    let Some(adapter) = NonNull::new(adapter) else {
        return Ok(None);
    };
    let info = guard::call("IAdapter::getInfo", || {
        // SAFETY: `adapter` is non-null and stays valid until the instance
        // is destroyed, which this crate never does.
        unsafe { IAdapter::getInfo(adapter.as_ptr()) }
    });
    // SAFETY: a non-null `info` points to the information of the adapter,
    // which lives as long as the adapter, and slang-rhi does not write it
    // after it lists the adapter. The reference does not outlive this
    // function.
    let info = unsafe { info.as_ref() }.ok_or_else(|| Error::null(Operation::ListAdapters))?;
    Ok(Some((
        adapter,
        Adapter {
            device_type: DeviceType::from_raw(info.deviceType, Operation::ListAdapters)?,
            hardware: AdapterType::from_raw(info.adapterType)?,
            name: name_from_array(&info.name),
            vendor_id: info.vendorID,
            device_id: info.deviceID,
            luid: info.luid.luid,
            position,
        },
    )))
}

/// Returns the adapters of a graphics API in the order in which slang-rhi
/// lists them.
///
/// An empty list means that slang-rhi finds no adapter of that API, such as
/// when no Vulkan driver is installed or when the API is not available on
/// the platform, and it is not an error. The list leaves out an adapter whose
/// device type or adapter type this crate does not know.
///
/// # Examples
///
/// This example prints every Vulkan adapter. It needs the Vulkan loader at
/// run time, so it is compiled but not run:
///
/// ```no_run
/// use slang_rhi::DeviceType;
///
/// for adapter in slang_rhi::adapters(DeviceType::Vulkan)? {
///     println!(
///         "{} ({:?}, vendor {:#06x}, device {:#06x}, {:?}, LUID {:?})",
///         adapter.name(),
///         adapter.adapter_type(),
///         adapter.vendor_id(),
///         adapter.device_id(),
///         adapter.device_type(),
///         adapter.luid(),
///     );
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns an error of kind [`ErrorKind::Failed`](crate::ErrorKind::Failed)
/// when slang-rhi returns no instance or no information for an adapter.
///
/// # Panics
///
/// Panics when it is called from the debug callback of a device while a call
/// of this crate into slang-rhi is in progress on the same thread. The panic
/// aborts the process at the boundary of the callback.
pub fn adapters(device_type: DeviceType) -> Result<Vec<Adapter>> {
    instance::with_instance(Operation::ListAdapters, "slang_rhi::adapters", |rhi| {
        let mut adapters = Vec::new();
        for position in 0.. {
            let Some(adapter) = error::known(fetch_adapter(rhi, device_type, position))? else {
                continue;
            };
            match adapter {
                Some((_, adapter)) => adapters.push(adapter),
                None => break,
            }
        }
        Ok(adapters)
    })
}

/// The description of a device, which [`Device::new`] opens.
///
/// One description can open several devices. A clone of a description shares
/// its global session and its debug callback.
///
/// The description holds a global session of `slang-compiler`, so it is
/// neither [`Send`] nor [`Sync`].
///
/// # Examples
///
/// See the example of [`DeviceDesc::with_debug_callback`].
///
/// The description cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::DeviceDesc>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::DeviceDesc>();
/// ```
#[derive(Clone)]
pub struct DeviceDesc {
    global_session: GlobalSession,
    device_type: DeviceType,
    adapter: Option<Adapter>,
    validation: bool,
    debug_labels: bool,
    callback: Option<Arc<Callback>>,
    bindless_limits: BindlessLimits,
    #[cfg(feature = "optix")]
    optix_include_dir: Option<PathBuf>,
}

impl DeviceDesc {
    /// Creates the description of a device that compiles with
    /// `global_session`, with the device type [`DeviceType::Default`], no
    /// adapter, which lets slang-rhi choose one, validation and debug labels
    /// off, no debug callback, and no directory of the OptiX headers.
    ///
    /// The global session is the one through which the program loads and
    /// links its modules, because a shader program of the device takes only a
    /// program of the device's own session, which the device creates from
    /// this global session.
    ///
    /// # Examples
    ///
    /// See the example of [`DeviceDesc::with_debug_callback`].
    #[must_use]
    pub fn new(global_session: GlobalSession) -> Self {
        Self {
            global_session,
            device_type: DeviceType::Default,
            adapter: None,
            validation: false,
            debug_labels: false,
            callback: None,
            bindless_limits: BindlessLimits::new(),
            #[cfg(feature = "optix")]
            optix_include_dir: None,
        }
    }

    /// Returns the description with the graphics API `device_type`.
    ///
    /// [`DeviceDesc::with_adapter`] sets the type as well, so a program that
    /// names an adapter does not call this method.
    ///
    /// # Examples
    ///
    /// See the example of [`DeviceDesc::with_debug_callback`].
    #[must_use]
    pub fn with_device_type(self, device_type: DeviceType) -> Self {
        Self {
            device_type,
            ..self
        }
    }

    /// Returns the description of a device that opens on `adapter`, with the
    /// device type of that adapter.
    ///
    /// [`Device::new`] refuses the description when a later
    /// [`DeviceDesc::with_device_type`] names another type than that of the
    /// adapter.
    ///
    /// # Examples
    ///
    /// This example opens a device on each Vulkan adapter. It needs a Vulkan
    /// driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, DeviceType};
    ///
    /// let global_session = GlobalSession::new()?;
    /// for adapter in slang_rhi::adapters(DeviceType::Vulkan)? {
    ///     let desc = DeviceDesc::new(global_session.clone()).with_adapter(&adapter);
    ///     let device = Device::new(&desc)?;
    ///     println!("{}", device.info().adapter_name());
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_adapter(self, adapter: &Adapter) -> Self {
        Self {
            device_type: adapter.device_type,
            adapter: Some(adapter.clone()),
            ..self
        }
    }

    /// Returns the description with the debug device of slang-rhi on or off,
    /// which is off by default.
    ///
    /// The debug device is a layer of slang-rhi around the device that checks
    /// each call into slang-rhi against the rules of slang-rhi and reports
    /// each violation through the debug callback. It makes every call slower.
    /// It does not turn on a validation layer of the graphics API, such as
    /// the Khronos validation layer of Vulkan or the debug layer of
    /// Direct3D 12, so it does not check the calls that slang-rhi makes into
    /// the graphics API.
    ///
    /// # Examples
    ///
    /// See the example of [`DeviceDesc::with_debug_callback`].
    #[must_use]
    pub fn with_validation(self, validation: bool) -> Self {
        Self { validation, ..self }
    }

    /// Returns the description with the numbers of descriptors that the device
    /// has for the entries of its resource tables, which are those of
    /// [`BindlessLimits::new`] by default.
    ///
    /// [`Device::new`] refuses a number of 0, numbers whose sum is larger than
    /// [`BindlessLimits::MAX_DESCRIPTORS`], and more than 1024 samplers on
    /// Direct3D 12. A device that offers no bindless resources ignores the
    /// numbers. A driver may still allow fewer
    /// descriptors of one kind. slang-rhi does not report that limit, so the
    /// crate cannot check it. On Vulkan, a tool such as `vulkaninfo` lists the
    /// limits of the driver, whose names start with
    /// `maxDescriptorSetUpdateAfterBind`.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub fn with_bindless_limits(self, limits: BindlessLimits) -> Self {
        Self {
            bindless_limits: limits,
            ..self
        }
    }

    /// Returns the description with debug labels on or off, which are off by
    /// default.
    ///
    /// With debug labels, a Vulkan device passes the groups and markers of
    /// [`CommandEncoder::push_debug_group`](crate::CommandEncoder::push_debug_group)
    /// and
    /// [`CommandEncoder::insert_debug_marker`](crate::CommandEncoder::insert_debug_marker)
    /// on to a graphics debugger. Without them, these calls are valid and have
    /// no effect there. A device of another type ignores the setting.
    ///
    /// The setting needs the Vulkan instance extension `VK_EXT_debug_utils`.
    /// When the Vulkan loader does not have it, [`Device::new`] fails.
    ///
    /// # Examples
    ///
    /// This example needs a GPU driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc};
    ///
    /// let desc = DeviceDesc::new(GlobalSession::new()?).with_debug_labels(true);
    /// let device = Device::new(&desc)?;
    /// # drop(device);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_debug_labels(self, debug_labels: bool) -> Self {
        Self {
            debug_labels,
            ..self
        }
    }

    /// Returns the description with the closure that receives the messages of
    /// the devices that it opens, such as an error of Slang or a violation
    /// that the debug device of [`DeviceDesc::with_validation`] reports.
    ///
    /// On a device whose [`DeviceInfo::bindless`] is false, the closure receives
    /// no message of Slang for a program that does not compile. The error of the
    /// call that creates the pipeline holds the diagnostics on every device.
    ///
    /// The closure receives no message of a validation layer of the graphics
    /// API, which is the Khronos validation layer of Vulkan or the debug layer
    /// of Direct3D 12. The crate turns on neither. When the environment turns
    /// one on, its messages do not reach the closure either, because slang-rhi
    /// registers a callback only for a layer that it turned on itself.
    ///
    /// slang-rhi calls the closure from the thread of the call that caused
    /// the message or from a thread of the driver, and from several threads at
    /// once, so the closure is [`Send`] and [`Sync`], and it is `'static`,
    /// because slang-rhi keeps it beyond any borrow of the caller.
    ///
    /// The closure must not panic, because a panic aborts the process when it
    /// reaches slang-rhi. It must not use the objects of this crate or of
    /// `slang-compiler`, because slang-rhi can call it while it is inside a
    /// call of this crate, and such a use panics, which also aborts the
    /// process. The crate never frees the closure of a device, because
    /// slang-rhi gives no notice when it stops calling it.
    ///
    /// # Examples
    ///
    /// This example counts the errors that a device reports. It needs a
    /// Vulkan driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use std::sync::Arc;
    /// use std::sync::atomic::{AtomicUsize, Ordering};
    ///
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{DebugMessageSource, DebugMessageType, Device, DeviceDesc, DeviceType};
    ///
    /// let errors = Arc::new(AtomicUsize::new(0));
    /// let counter = Arc::clone(&errors);
    /// let desc = DeviceDesc::new(GlobalSession::new()?)
    ///     .with_device_type(DeviceType::Vulkan)
    ///     .with_validation(true)
    ///     .with_debug_callback(move |message| {
    ///         if message.message_type() == DebugMessageType::Error {
    ///             counter.fetch_add(1, Ordering::Relaxed);
    ///         }
    ///         if message.source() == DebugMessageSource::Slang {
    ///             eprintln!("Slang: {}", message.text());
    ///         }
    ///     });
    /// let device = Device::new(&desc)?;
    /// # drop(device);
    /// println!("{} errors", errors.load(Ordering::Relaxed));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_debug_callback(
        self,
        callback: impl Fn(&DebugMessage<'_>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            callback: Some(Arc::new(callback)),
            ..self
        }
    }

    /// Returns the description with the directory of the OptiX headers, which
    /// holds `optix.h`, for a device of the type [`DeviceType::Cuda`].
    ///
    /// The device and each of its compile sessions pass the directory as the
    /// argument `-I<dir>` to NVRTC, the CUDA compiler that Slang runs, which
    /// needs the OptiX headers to compile code that includes them. The crate
    /// names no directory of its own. Without this option, Slang looks for
    /// the headers in places of its own, such as
    /// `$HOME/NVIDIA-OptiX-SDK-*/include` on Linux, which the crate does not
    /// rely on. A compute pipeline needs no OptiX headers, and a ray tracing
    /// pipeline needs them when it is created.
    ///
    /// The OptiX headers are under the NVIDIA SDK licence, as the
    /// documentation of `slang-rhi-sys` states.
    ///
    /// # Examples
    ///
    /// This example opens a CUDA device that passes the OptiX headers of a
    /// directory to NVRTC. It needs the NVIDIA driver and the CUDA toolkit at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, DeviceType};
    ///
    /// let desc = DeviceDesc::new(GlobalSession::new()?)
    ///     .with_device_type(DeviceType::Cuda)
    ///     .with_optix_include_dir("/tmp/optix/include");
    /// let device = Device::new(&desc)?;
    /// println!("{}", device.info().adapter_name());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(feature = "optix")]
    #[must_use]
    pub fn with_optix_include_dir(self, dir: impl Into<PathBuf>) -> Self {
        Self {
            optix_include_dir: Some(dir.into()),
            ..self
        }
    }
}

impl fmt::Debug for DeviceDesc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("DeviceDesc");
        debug
            .field("global_session", &self.global_session)
            .field("device_type", &self.device_type)
            .field("adapter", &self.adapter)
            .field("validation", &self.validation)
            .field("debug_labels", &self.debug_labels)
            .field("debug_callback", &self.callback.is_some())
            .field("bindless_limits", &self.bindless_limits);
        #[cfg(feature = "optix")]
        debug.field("optix_include_dir", &self.optix_include_dir);
        debug.finish()
    }
}

/// The information of a device, with the limits of the device that slang-rhi
/// reports when it opens the device.
///
/// # Examples
///
/// See the example of [`Device::info`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each value is a feature that a device offers independently of the others"
)]
pub struct DeviceInfo {
    device_type: DeviceType,
    api_name: String,
    adapter_name: String,
    max_compute_dispatch_thread_groups: [u32; 3],
    max_compute_thread_group_size: [u32; 3],
    max_compute_threads_per_group: u32,
    max_buffer_size: u64,
    texture_limits: TextureLimits,
    max_vertex_streams: u32,
    max_vertex_input_elements: u32,
    acceleration_structures: bool,
    ray_tracing: bool,
    ray_queries: bool,
    spheres: bool,
    linear_swept_spheres: bool,
    opacity_micromaps: bool,
    cooperative_vectors: CooperativeVectorSupport,
    bindless: bool,
    timestamp_frequency: Option<NonZeroU64>,
}

/// The largest sizes in texels along an axis of each shape of texture and the
/// largest number of layers, each 0 when the device does not report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct TextureLimits {
    pub(crate) dimension_2d: u32,
    pub(crate) dimension_3d: u32,
    pub(crate) dimension_cube: u32,
    pub(crate) layers: u32,
}

/// What a device offers of cooperative vectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CooperativeVectorSupport {
    None,
    /// Shaders multiply matrices with cooperative vectors.
    Inference,
    /// Shaders also accumulate into matrices and vectors.
    Training,
}

impl DeviceInfo {
    /// Returns the graphics API of the device.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn device_type(&self) -> DeviceType {
        self.device_type
    }

    /// Returns the name of the graphics API, such as `Vulkan` or `D3D12`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn api_name(&self) -> &str {
        &self.api_name
    }

    /// Returns the name of the adapter that the device opened on.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Returns the largest number of thread groups of one dispatch along each
    /// of the three axes, which
    /// [`ComputePassEncoder::dispatch`](crate::ComputePassEncoder::dispatch)
    /// checks.
    ///
    /// On Vulkan and CUDA, the driver reports it. On Direct3D 12, it is the
    /// fixed limit of the graphics API, the same on every device. On the CPU,
    /// it is [`u32::MAX`] along every axis. It is `None` when the device does
    /// not report it along every axis, and the crate then checks only the axes
    /// that the device reports.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_compute_dispatch_thread_groups(&self) -> Option<[u32; 3]> {
        reported_axes(self.max_compute_dispatch_thread_groups)
    }

    /// Returns the largest number of threads of one thread group along each
    /// of the three axes, which
    /// [`Device::create_compute_pipeline`] checks against the thread group
    /// size that a kernel declares.
    ///
    /// On Vulkan and CUDA, the driver reports it. On Direct3D 12, it is the
    /// fixed limit of the graphics API, the same on every device. It is
    /// `None` when the device does not report it along every axis, as on the
    /// CPU, and the crate then checks only the axes that the device reports.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_compute_thread_group_size(&self) -> Option<[u32; 3]> {
        reported_axes(self.max_compute_thread_group_size)
    }

    /// Returns the largest number of threads of one thread group, the product
    /// of its sizes along the three axes, which
    /// [`Device::create_compute_pipeline`] checks against the thread group
    /// size that a kernel declares.
    ///
    /// On Vulkan and CUDA, the driver reports it. On Direct3D 12, it is the
    /// fixed limit of the graphics API, the same on every device. It is
    /// `None` when the device does not report it, as on the CPU, and the
    /// crate then checks nothing against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_compute_threads_per_group(&self) -> Option<u32> {
        reported(self.max_compute_threads_per_group)
    }

    /// Returns the largest size of a buffer in bytes that slang-rhi reports
    /// for the device.
    ///
    /// On Vulkan and Direct3D 12, it is the 2 GiB that slang-rhi assumes on
    /// both graphics APIs. slang-rhi does not ask the device for it there, so
    /// it is not a value of the device, and a device may take larger or only
    /// smaller buffers. On CUDA, it is the total memory of the GPU that the
    /// driver reports. It is `None` when the device does not report it, as on
    /// the CPU. [`Device::create_buffer`] does not check a size against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_buffer_size(&self) -> Option<u64> {
        reported(self.max_buffer_size)
    }

    /// Returns the largest width and height in texels of a two-dimensional
    /// texture, which [`Device::create_texture`] checks.
    ///
    /// On Vulkan and CUDA, the driver reports it. On Direct3D 12, it is the
    /// fixed limit of the graphics API, the same on every device. It is
    /// `None` when the device does not report it, as on the CPU, and the
    /// crate then checks nothing against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_texture_dimension_2d(&self) -> Option<u32> {
        reported(self.texture_limits.dimension_2d)
    }

    /// Returns the largest width, height, and depth in texels of a
    /// three-dimensional texture,
    /// which [`Device::create_texture`] checks.
    ///
    /// On Vulkan and CUDA, the driver reports it. On Direct3D 12, it is the
    /// fixed limit of the graphics API, the same on every device. It is
    /// `None` when the device does not report it, as on the CPU, and the
    /// crate then checks nothing against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_texture_dimension_3d(&self) -> Option<u32> {
        reported(self.texture_limits.dimension_3d)
    }

    /// Returns the largest width and height in texels of the faces of a cube,
    /// which [`Device::create_texture`] checks.
    ///
    /// On Vulkan and CUDA, the driver reports it. On Direct3D 12, it is the
    /// fixed limit of the graphics API, the same on every device. It is
    /// `None` when the device does not report it, as on the CPU, and the
    /// crate then checks nothing against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_texture_dimension_cube(&self) -> Option<u32> {
        reported(self.texture_limits.dimension_cube)
    }

    /// Returns the largest number of layers of a texture, six for each cube,
    /// which [`Device::create_texture`] checks.
    ///
    /// On Vulkan and CUDA, the driver reports it. On Direct3D 12, it is the
    /// fixed limit of the graphics API, the same on every device. It is
    /// `None` when the device does not report it, as on the CPU, and the
    /// crate then checks nothing against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_texture_layers(&self) -> Option<u32> {
        reported(self.texture_limits.layers)
    }

    /// Returns the largest number of vertex buffers that one draw reads,
    /// which [`Device::create_render_pipeline`] checks against the vertex
    /// streams of a pipeline.
    ///
    /// On Vulkan, the driver reports it. On Direct3D 12, it is the fixed
    /// limit of the graphics API, the same on every device. It is `None` when
    /// the device does not report it, as on CUDA and the CPU, and the crate
    /// then checks nothing against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_vertex_streams(&self) -> Option<u32> {
        reported(self.max_vertex_streams)
    }

    /// Returns the largest number of vertex attributes that one draw reads,
    /// which [`Device::create_render_pipeline`] checks against the locations
    /// of the vertex streams of a pipeline, up to the highest one.
    ///
    /// On Vulkan, the driver reports it. On Direct3D 12, it is the fixed
    /// limit of the graphics API, the same on every device. It is `None` when
    /// the device does not report it, as on CUDA and the CPU, and the crate
    /// then checks nothing against it.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::info`].
    #[must_use]
    pub fn max_vertex_input_elements(&self) -> Option<u32> {
        reported(self.max_vertex_input_elements)
    }

    /// Returns whether the device offers acceleration structures, which every
    /// call on an acceleration structure, an instance buffer, or a query of a
    /// compacted size needs, and a buffer with the use
    /// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`](crate::BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT).
    ///
    /// On Vulkan, the device offers them with the extension
    /// `VK_KHR_acceleration_structure`, on Direct3D 12 with the raytracing
    /// tier 1.0 or higher, and on CUDA in a build with the feature `optix`. A
    /// CPU device does not offer them.
    ///
    /// # Examples
    ///
    /// This example tells whether a device can run the ray queries of a
    /// compute kernel. It needs a GPU driver at run time, so it is compiled
    /// but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let info = device.info();
    /// if info.acceleration_structures() && info.ray_queries() {
    ///     println!("{} runs ray queries", info.adapter_name());
    /// }
    /// println!("ray tracing pipelines: {}", info.ray_tracing());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn acceleration_structures(&self) -> bool {
        self.acceleration_structures
    }

    /// Returns whether the device offers ray tracing pipelines.
    ///
    /// On Vulkan, the device offers them with the extension
    /// `VK_KHR_ray_tracing_pipeline`, on Direct3D 12 with the raytracing tier
    /// 1.0 or higher, and on CUDA in a build with the feature `optix`. A CPU
    /// device does not offer them.
    ///
    /// # Examples
    ///
    /// See the example of [`DeviceInfo::acceleration_structures`].
    #[must_use]
    pub fn ray_tracing(&self) -> bool {
        self.ray_tracing
    }

    /// Returns whether the device offers ray queries in compute kernels, which
    /// [`ShaderObject::set_acceleration_structure`](crate::ShaderObject::set_acceleration_structure)
    /// needs in a compute pass.
    ///
    /// On Vulkan, the device offers them with the extension
    /// `VK_KHR_ray_query`, and on Direct3D 12 with the raytracing tier 1.1 or
    /// higher. A CUDA or CPU device does not offer them.
    ///
    /// # Examples
    ///
    /// See the example of [`DeviceInfo::acceleration_structures`].
    #[must_use]
    pub fn ray_queries(&self) -> bool {
        self.ray_queries
    }

    /// Returns whether the device offers acceleration structures of spheres,
    /// which
    /// [`RayTracingPipelineFlags::SPHERES`](crate::RayTracingPipelineFlags::SPHERES)
    /// needs.
    ///
    /// On Vulkan, the device offers them with the extension
    /// `VK_NV_ray_tracing_linear_swept_spheres`, and on CUDA in a build with
    /// the feature `optix` from OptiX 9.0. A Direct3D 12 device does not offer
    /// them, because slang-rhi finds them there only through NVAPI, the driver
    /// library of NVIDIA, which this crate builds slang-rhi without. A CPU
    /// device does not offer them either.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`RayTracingPipelineFlags`](crate::RayTracingPipelineFlags).
    #[must_use]
    pub fn spheres(&self) -> bool {
        self.spheres
    }

    /// Returns whether the device offers acceleration structures of linear
    /// swept spheres, which
    /// [`RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES`](crate::RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES)
    /// needs.
    ///
    /// The conditions on each graphics API are those of
    /// [`DeviceInfo::spheres`], so a Direct3D 12 or CPU device does not offer
    /// them. A Vulkan device reports the two features apart, so it can offer
    /// one without the other.
    ///
    /// # Examples
    ///
    /// This example tells which of the two features a device offers. It needs
    /// a GPU driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let info = device.info();
    /// println!("spheres: {}", info.spheres());
    /// println!("linear swept spheres: {}", info.linear_swept_spheres());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn linear_swept_spheres(&self) -> bool {
        self.linear_swept_spheres
    }

    /// Returns whether the device offers opacity micromaps, which
    /// [`RayTracingPipelineFlags::OPACITY_MICROMAPS`](crate::RayTracingPipelineFlags::OPACITY_MICROMAPS)
    /// needs.
    ///
    /// On Vulkan, the device offers them with the extension
    /// `VK_EXT_opacity_micromap`, and on CUDA in a build with the feature
    /// `optix`. A CPU device does not offer them. Neither does a Direct3D 12
    /// device, whatever its raytracing tier, because a ray query that meets a
    /// micromap there needs a flag that Slang does not emit.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`RayTracingPipelineFlags`](crate::RayTracingPipelineFlags).
    #[must_use]
    pub fn opacity_micromaps(&self) -> bool {
        self.opacity_micromaps
    }

    /// Returns whether the shaders of the device can reach resources through
    /// handles, which [`Device::create_resource_table`] needs.
    ///
    /// On Vulkan, the device offers it with descriptor indexing and mutable
    /// descriptors, and on Direct3D 12 with the resource binding tier 3 and
    /// the shader model 6.6. A CUDA or CPU device does not offer it.
    ///
    /// # Examples
    ///
    /// This example creates a table for the textures of a scene where the
    /// device offers one:
    ///
    /// ```
    /// use slang_rhi::{Device, ResourceTable};
    ///
    /// fn texture_table(device: &Device) -> slang_rhi::Result<Option<ResourceTable>> {
    ///     if device.info().bindless() {
    ///         device.create_resource_table().map(Some)
    ///     } else {
    ///         Ok(None)
    ///     }
    /// }
    /// # let _ = texture_table;
    /// ```
    #[must_use]
    pub fn bindless(&self) -> bool {
        self.bindless
    }

    /// Returns whether the device offers cooperative vectors, which
    /// [`Device::cooperative_vector_properties`],
    /// [`Device::cooperative_vector_matrix_size`],
    /// [`Device::convert_cooperative_vector_matrix`], and
    /// [`CommandEncoder::convert_cooperative_vector_matrices`](crate::CommandEncoder::convert_cooperative_vector_matrices)
    /// need.
    ///
    /// Only a Vulkan device whose driver has the extension
    /// `VK_NV_cooperative_vector` offers them. On a CUDA or CPU device, this
    /// is false, although Slang compiles a kernel with cooperative vectors to
    /// loops there. Those loops read a matrix in the layouts
    /// [`CooperativeVectorMatrixLayout::RowMajor`](crate::CooperativeVectorMatrixLayout::RowMajor)
    /// and
    /// [`CooperativeVectorMatrixLayout::ColumnMajor`](crate::CooperativeVectorMatrixLayout::ColumnMajor)
    /// only.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::cooperative_vector_properties`].
    #[must_use]
    pub fn cooperative_vectors(&self) -> bool {
        self.cooperative_vectors != CooperativeVectorSupport::None
    }

    /// Returns whether a shader can accumulate into a matrix or a vector with
    /// cooperative vectors, as training does with
    /// `coopVecOuterProductAccumulate` and `coopVecReduceSumAccumulate` of
    /// Slang.
    ///
    /// This is true only when [`DeviceInfo::cooperative_vectors`] is true as
    /// well.
    ///
    /// # Examples
    ///
    /// This example needs a GPU driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let info = device.info();
    /// println!("cooperative vectors: {}", info.cooperative_vectors());
    /// println!("their training: {}", info.cooperative_vector_training());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn cooperative_vector_training(&self) -> bool {
        self.cooperative_vectors == CooperativeVectorSupport::Training
    }

    /// Returns the number of ticks of a timestamp of the device in one second,
    /// as slang-rhi reports it, or `None` when the device reports none.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::write_timestamp`](crate::CommandEncoder::write_timestamp).
    #[must_use]
    pub fn timestamp_frequency(&self) -> Option<NonZeroU64> {
        self.timestamp_frequency
    }
}

/// Copies a NUL-terminated string that slang-rhi returned, or returns an
/// empty string for a null pointer.
///
/// # Safety
///
/// `text` is null or points to a NUL-terminated string that stays valid
/// during the call. Breaking this is undefined behaviour.
unsafe fn copy_text(text: *const c_char) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: the caller guarantees that a non-null `text` is a live
    // NUL-terminated string, and the reference does not outlive the copy.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// A device of slang-rhi, an open graphics processor or software driver that
/// runs compute kernels.
///
/// Open one with [`Device::new`]. A device compiles with the global session of
/// `slang-compiler` that its [`DeviceDesc`] names, through a session of its
/// own, which [`Device::slang_session`] returns. Every object that a device
/// creates holds the device, so the device lives at least as long as any of
/// them. [`Clone`] returns another handle to the same device.
///
/// A device is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads, and the sessions of
/// `slang-compiler` that it holds are neither. A program that uses several
/// threads opens a device on each.
///
/// # Examples
///
/// See the example of [`Device::create_buffer`].
///
/// A device cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Device>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Device>();
/// ```
#[derive(Clone, Debug)]
pub struct Device {
    /// The views that wait for the queue, before the device itself so that
    /// the drop of the last clone waits while the device lives.
    submitted_views: Rc<SubmittedViews>,
    raw: Owned<IDevice>,
    session: Session,
    global_session: GlobalSession,
    info: DeviceInfo,
    bindless_limits: BindlessLimits,
    id: DeviceId,
    debug_labels: bool,
    timestamps: bool,
    #[cfg(feature = "optix")]
    optix: Option<OptixArgument>,
}

/// The number of a device, which its clones share and no other device of the
/// process has, not even after the device is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DeviceId(pub(crate) u64);

impl DeviceId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Device {
    /// Opens the device that `desc` describes.
    ///
    /// The device receives the global session of the description, so the
    /// loader that `slang-compiler` installs on its global sessions, which
    /// optimizes SPIR-V, serves the device too. With an adapter in the
    /// description, the device opens on that adapter, and otherwise slang-rhi
    /// chooses one.
    ///
    /// # Examples
    ///
    /// See the example of [`DeviceDesc::with_debug_callback`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the description names an adapter whose device type differs from the
    /// device type of the description, or one that slang-rhi no longer lists,
    /// when a number of its [`BindlessLimits`] is 0, when their sum is larger
    /// than [`BindlessLimits::MAX_DESCRIPTORS`], or when that of samplers is
    /// larger than 1024 on Direct3D 12, and when it names a directory of the OptiX headers for a device type
    /// other than [`DeviceType::Cuda`], or a directory whose path is not UTF-8
    /// or holds a NUL byte or a newline. Returns an error of kind
    /// [`ErrorKind::NoDevice`](crate::ErrorKind::NoDevice) when slang-rhi
    /// cannot open the device, such as when no Vulkan loader or driver is
    /// installed on Linux, and an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) or
    /// [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when the
    /// opened device reports no information or information that this crate
    /// does not know.
    ///
    /// # Panics
    ///
    /// Panics when it is called from the debug callback of a device while a
    /// call of this crate into slang-rhi is in progress on the same thread.
    /// The panic aborts the process at the boundary of the callback.
    pub fn new(desc: &DeviceDesc) -> Result<Self> {
        #[cfg(feature = "optix")]
        let optix = optix_argument(desc.device_type, desc.optix_include_dir.as_deref())?;
        #[cfg(feature = "optix")]
        let optix_entry = optix.as_ref().map(OptixArgument::entry);
        if let Some(adapter) = &desc.adapter
            && adapter.device_type != desc.device_type
        {
            return Err(Error::invalid(
                Operation::CreateDevice,
                format!(
                    "the adapter has the device type {:?} and the description {:?}",
                    adapter.device_type, desc.device_type
                ),
            ));
        }
        desc.bindless_limits.check(desc.device_type)?;
        let global_session = desc.global_session.clone();
        let raw = instance::with_instance(Operation::CreateDevice, "Device::new", |rhi| {
            let adapter = match &desc.adapter {
                Some(adapter) => {
                    let (raw, _) = fetch_adapter(rhi, adapter.device_type, adapter.position)?
                        .ok_or_else(|| {
                            Error::invalid(
                                Operation::CreateDevice,
                                format!(
                                    "slang-rhi lists no adapter at the position {}",
                                    adapter.position
                                ),
                            )
                        })?;
                    raw.as_ptr()
                }
                None => ptr::null_mut(),
            };
            let slang = slang_rhi_sys::SlangDesc {
                slangGlobalSession: global_session.as_raw().as_ptr(),
                ..slang_rhi_sys::SlangDesc::default()
            };
            #[cfg(feature = "optix")]
            let slang = with_entry(slang, optix_entry.as_ref());
            let extensions = [c"VK_EXT_debug_utils".as_ptr()];
            let vulkan = with_extensions(&extensions);
            let raw_desc = slang_rhi_sys::DeviceDesc {
                next: device_chain(&vulkan, desc.debug_labels),
                deviceType: desc.device_type.to_raw(),
                adapter,
                slang,
                enableValidation: desc.validation,
                debugCallback: callback::leak(desc.callback.clone()),
                pipelineCompilationMode: slang_rhi_sys::PipelineCompilationMode::Serial,
                bindless: desc.bindless_limits.to_raw(),
                ..slang_rhi_sys::DeviceDesc::default()
            };
            let mut out: *mut IDevice = ptr::null_mut();
            let result = guard::call("IRHI::createDevice", || {
                // SAFETY: `rhi` is the live instance, and the lock of the
                // crate is held. `raw_desc` is a live descriptor with the
                // defaults of the header, whose adapter is null or a live
                // adapter of the instance, whose compiler option entries are
                // null with a count of 0 or the one live entry `optix_entry`
                // with a count of 1, whose strings live in `optix` through the
                // call, in which Slang copies them, whose global session lives
                // while `global_session` does, and which the device keeps a
                // reference of, whose debug callback object is never freed,
                // whose chain is empty or the live `vulkan`, which names one
                // static string in the live `extensions`, and with serial
                // compilation, so that slang-rhi calls Slang only on the
                // thread of each call of this crate. `out` is a live
                // out-pointer.
                unsafe { IRHI::createDevice(rhi.as_ptr(), &raw const raw_desc, &raw mut out) }
            });
            error::check(Operation::CreateDevice, result, None)?;
            // SAFETY: the call succeeded, and slang-rhi returns the device
            // with one reference added for the caller.
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::CreateDevice))
        })?;
        let device = raw.as_ptr();
        let info = read_info(&raw)?;
        let timestamps = has_feature(raw.as_non_null(), Feature::TimestampQuery);
        let mut session: *mut ISession = ptr::null_mut();
        let result = guard::call("IDevice::getSlangSession", || {
            // SAFETY: `device` is live, and `session` is a live out-pointer.
            unsafe { IDevice::getSlangSession(device, &raw mut session) }
        });
        error::check(Operation::CreateDevice, result, None)?;
        let session = NonNull::new(session).ok_or_else(|| Error::null(Operation::CreateDevice))?;
        // SAFETY: slang-rhi returns the session of the device with one
        // reference added for the caller. The Slang that it was created by is
        // the one that `slang-compiler` links, from `global_session`, with
        // one target, and this crate uses the device, and so the session, on
        // this thread only, because no type of the crate is `Send`.
        let session = unsafe { Session::from_raw(session, global_session.clone(), 1) };
        Ok(Self {
            submitted_views: Rc::default(),
            raw,
            session,
            global_session,
            info,
            bindless_limits: desc.bindless_limits,
            id: DeviceId::next(),
            debug_labels: desc.debug_labels,
            timestamps,
            #[cfg(feature = "optix")]
            optix,
        })
    }

    /// Returns the information of the device.
    ///
    /// # Examples
    ///
    /// This example prints the graphics API and the adapter of a device. It
    /// needs a Vulkan driver on Linux or a Direct3D 12 adapter on Windows at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let info = device.info();
    /// println!(
    ///     "{} on {} ({:?})",
    ///     info.api_name(),
    ///     info.adapter_name(),
    ///     info.device_type()
    /// );
    /// if let Some(size) = info.max_texture_dimension_2d() {
    ///     println!("textures of at most {size} texels along each axis");
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }

    /// Returns the session of `slang-compiler` of the device, through which a
    /// program loads and links the modules of its shader programs.
    ///
    /// The session has one target, the format of the code that the device
    /// runs, which is SPIR-V on Vulkan, DXIL on Direct3D 12, PTX on CUDA, and
    /// a library that the host calls on the CPU. It was created from the
    /// global session of the description of the device.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    #[must_use]
    pub fn slang_session(&self) -> &Session {
        &self.session
    }

    /// Returns whether a debug group or marker may reach slang-rhi.
    ///
    /// On Vulkan, slang-rhi calls functions of `VK_EXT_debug_utils` for them,
    /// which are valid only when the instance has the extension.
    pub(crate) fn takes_debug_labels(&self) -> bool {
        takes_debug_labels(self.info.device_type(), self.debug_labels)
    }

    /// Checks that slang-rhi reports timestamps for the device, which
    /// `operation` needs.
    pub(crate) fn check_timestamps(&self, operation: Operation) -> Result<()> {
        check_feature(self.timestamps, "TimestampQuery", operation)
    }

    pub(crate) fn as_ptr(&self) -> *mut IDevice {
        self.raw.as_ptr()
    }

    pub(crate) fn as_non_null(&self) -> NonNull<IDevice> {
        self.raw.as_non_null()
    }

    pub(crate) fn thread_group_limits(&self) -> ([u32; 3], u32) {
        (
            self.info.max_compute_thread_group_size,
            self.info.max_compute_threads_per_group,
        )
    }

    pub(crate) fn max_thread_groups(&self) -> [u32; 3] {
        self.info.max_compute_dispatch_thread_groups
    }

    pub(crate) fn texture_limits(&self) -> TextureLimits {
        self.info.texture_limits
    }

    /// Returns the largest numbers of vertex streams and of input elements,
    /// each 0 when the device does not report it.
    pub(crate) fn vertex_input_limits(&self) -> (u32, u32) {
        (
            self.info.max_vertex_streams,
            self.info.max_vertex_input_elements,
        )
    }

    pub(crate) fn bindless_limits(&self) -> BindlessLimits {
        self.bindless_limits
    }

    pub(crate) fn submitted_views(&self) -> &SubmittedViews {
        &self.submitted_views
    }

    pub(crate) fn id(&self) -> DeviceId {
        self.id
    }

    pub(crate) fn global_session(&self) -> &GlobalSession {
        &self.global_session
    }

    /// Returns the argument of NVRTC that names the directory of the OptiX
    /// headers of the device, or `None` without that option.
    #[cfg(feature = "optix")]
    pub(crate) fn optix_argument(&self) -> Option<&OptixArgument> {
        self.optix.as_ref()
    }
}

/// Returns `limit`, a limit that slang-rhi reported, or `None` when it is 0,
/// which stands for a limit that the device does not report.
fn reported<T: Default + PartialEq>(limit: T) -> Option<T> {
    (limit != T::default()).then_some(limit)
}

/// Returns `limits`, the limits along the three axes that slang-rhi reported,
/// or `None` when one of them is 0, which stands for a limit that the device
/// does not report.
fn reported_axes(limits: [u32; 3]) -> Option<[u32; 3]> {
    (!limits.contains(&0)).then_some(limits)
}

/// Returns whether `value` is within `limit`, a field of [`DeviceInfo`], or
/// `limit` is 0, which is a limit that the device does not report.
///
/// No device can run a thread group of no threads or hold a texture of no
/// texels, so a limit of 0 carries no information, and the CPU backend of
/// slang-rhi reports most limits as 0.
pub(crate) fn within_limit(value: u64, limit: u64) -> bool {
    limit == 0 || value <= limit
}

/// Returns whether the device reports `capability`.
pub(crate) fn has_capability(device: NonNull<IDevice>, capability: Capability) -> bool {
    guard::call("IDevice::hasCapability", || {
        // SAFETY: `device` is live while the owner that the caller borrows
        // lives, and `capability` is a value of the enumeration.
        unsafe { IDevice::hasCapability(device.as_ptr(), capability) }
    })
}

/// Reads the information of the device `raw`, with the features of ray
/// tracing that its device type can offer.
fn read_info(raw: &Owned<IDevice>) -> Result<DeviceInfo> {
    let device = raw.as_ptr();
    let info = guard::call("IDevice::getInfo", || {
        // SAFETY: `device` is live while `raw` lives.
        unsafe { IDevice::getInfo(device) }
    });
    // SAFETY: a non-null `info` points to the information of the device,
    // which lives as long as the device, and the reference does not
    // outlive this function. Its two names are null or NUL-terminated
    // strings that live as long as the device.
    let info = unsafe { info.as_ref() }.ok_or_else(|| Error::null(Operation::CreateDevice))?;
    let limits = &info.limits;
    let device_type = DeviceType::from_raw(info.deviceType, Operation::CreateDevice)?;
    let ray_tracing_offered = offers_ray_tracing(device_type, cfg!(feature = "optix"));
    let has_feature = |feature: Feature| has_feature(raw.as_non_null(), feature);
    let traces = |feature: Feature| ray_tracing_offered && has_feature(feature);
    let cooperative_vectors = cooperative_vector_support(
        device_type,
        has_feature(Feature::CooperativeVector),
        has_capability(
            raw.as_non_null(),
            Capability::spvCooperativeVectorTrainingNV,
        ),
    );
    Ok(DeviceInfo {
        device_type,
        // SAFETY: as stated above for the names.
        api_name: unsafe { copy_text(info.apiName) },
        // SAFETY: as stated above for the names.
        adapter_name: unsafe { copy_text(info.adapterName) },
        max_compute_dispatch_thread_groups: limits.maxComputeDispatchThreadGroups,
        max_compute_thread_group_size: limits.maxComputeThreadGroupSize,
        max_compute_threads_per_group: limits.maxComputeThreadsPerGroup,
        max_buffer_size: limits.maxBufferSize,
        texture_limits: TextureLimits {
            dimension_2d: limits.maxTextureDimension2D,
            dimension_3d: limits.maxTextureDimension3D,
            dimension_cube: limits.maxTextureDimensionCube,
            layers: limits.maxTextureLayers,
        },
        max_vertex_streams: limits.maxVertexStreams,
        max_vertex_input_elements: limits.maxVertexInputElements,
        acceleration_structures: traces(Feature::AccelerationStructure),
        ray_tracing: traces(Feature::RayTracing),
        ray_queries: traces(Feature::RayQuery),
        spheres: traces(Feature::AccelerationStructureSpheres),
        linear_swept_spheres: traces(Feature::AccelerationStructureLinearSweptSpheres),
        opacity_micromaps: offers_opacity_micromaps(device_type)
            && traces(Feature::OpacityMicromap),
        cooperative_vectors,
        bindless: offers_bindless(device_type) && has_feature(Feature::Bindless),
        timestamp_frequency: NonZeroU64::new(info.timestampFrequency),
    })
}

/// Returns whether a device of the type `device_type` can offer opacity
/// micromaps, whether or not it reports them.
///
/// DirectX Raytracing leaves a ray query undefined that meets a micromap
/// without `RAYQUERY_FLAG_ALLOW_OPACITY_MICROMAPS`. Slang does not emit the
/// flag, and the crate cannot see a ray query inside a ray tracing pipeline.
fn offers_opacity_micromaps(device_type: DeviceType) -> bool {
    device_type != DeviceType::D3d12
}

/// Returns the extended description of a Vulkan device whose instance has the
/// extension that `extensions` names.
fn with_extensions(extensions: &[*const c_char; 1]) -> slang_rhi_sys::VulkanDeviceExtendedDesc {
    slang_rhi_sys::VulkanDeviceExtendedDesc {
        instanceExtensionCount: 1,
        instanceExtensions: extensions.as_ptr(),
        ..slang_rhi_sys::VulkanDeviceExtendedDesc::default()
    }
}

/// Returns the chain of the description of a device, which holds `labels`, the
/// extension of debug labels, when `debug_labels` is true, and nothing
/// otherwise.
fn device_chain(
    labels: &slang_rhi_sys::VulkanDeviceExtendedDesc,
    debug_labels: bool,
) -> *const c_void {
    if debug_labels {
        ptr::from_ref(labels).cast()
    } else {
        ptr::null()
    }
}

/// Returns whether a debug group or marker may reach slang-rhi on a device of
/// the type `device_type`, opened with debug labels when `debug_labels` is
/// true.
fn takes_debug_labels(device_type: DeviceType, debug_labels: bool) -> bool {
    debug_labels || device_type != DeviceType::Vulkan
}

/// Returns whether a device of the type `device_type` can offer acceleration
/// structures, ray tracing pipelines, and ray queries, whichever of them it
/// reports. `optix` is true in a build that has OptiX.
///
/// The CPU backend of slang-rhi creates no acceleration structure and no ray
/// tracing pipeline, and its commands of builds and rays do nothing. A CUDA
/// device traces rays through OptiX, which a build without the feature
/// `optix` replaces with a stub.
fn offers_ray_tracing(device_type: DeviceType, optix: bool) -> bool {
    device_type != DeviceType::Cpu && (device_type != DeviceType::Cuda || optix)
}

/// Returns whether a device of the type `device_type` can offer resource
/// tables when it reports bindless resources.
///
/// A CUDA device reports them, but slang-rhi does not implement the handles of
/// buffers and samplers for it, so the crate has nothing to offer there.
fn offers_bindless(device_type: DeviceType) -> bool {
    match device_type {
        DeviceType::Vulkan | DeviceType::D3d12 => true,
        DeviceType::Default | DeviceType::Cuda | DeviceType::Cpu => false,
    }
}

/// Returns what a device of the type `device_type` offers of cooperative
/// vectors. `feature` is whether slang-rhi reports them, and `training`
/// whether it reports the capability of SPIR-V for their training.
///
/// A CUDA device also reports the feature, but it runs only loops there, which
/// give wrong values for a matrix in a layout of the driver.
fn cooperative_vector_support(
    device_type: DeviceType,
    feature: bool,
    training: bool,
) -> CooperativeVectorSupport {
    if device_type != DeviceType::Vulkan || !feature {
        CooperativeVectorSupport::None
    } else if training {
        CooperativeVectorSupport::Training
    } else {
        CooperativeVectorSupport::Inference
    }
}

/// The name of NVRTC as a downstream compiler of Slang.
#[cfg(feature = "optix")]
const NVRTC: &CStr = c"nvrtc";

/// Returns `slang` with the one compiler option entry `entry`, or `slang`
/// unchanged without one.
#[cfg(feature = "optix")]
fn with_entry(
    slang: slang_rhi_sys::SlangDesc,
    entry: Option<&CompilerOptionEntry>,
) -> slang_rhi_sys::SlangDesc {
    match entry {
        Some(entry) => slang_rhi_sys::SlangDesc {
            compilerOptionEntries: ptr::from_ref(entry),
            compilerOptionEntryCount: 1,
            ..slang
        },
        None => slang,
    }
}

/// The argument of NVRTC that names the directory of the OptiX headers,
/// with the C strings of the compiler option entry `DownstreamArgs` that
/// passes it to NVRTC.
#[cfg(feature = "optix")]
#[derive(Clone, Debug)]
pub(crate) struct OptixArgument {
    /// The argument `-I<dir>`.
    argument: String,
    /// The name of the downstream compiler, `nvrtc`.
    compiler: CString,
    /// The arguments as Slang reads them, the argument followed by a newline.
    arguments: CString,
}

#[cfg(feature = "optix")]
impl OptixArgument {
    /// Returns `options` with the same argument as the entry
    /// `DownstreamArgs` that [`OptixArgument::entry`] passes to the device.
    pub(crate) fn add_to(&self, options: CompilerOptions) -> CompilerOptions {
        options.downstream_args(NVRTC.to_string_lossy(), [self.argument.as_str()])
    }

    /// Returns the entry of the option `DownstreamArgs` of kind `String`
    /// whose two strings point into `self`, so it is valid while `self`
    /// lives.
    fn entry(&self) -> CompilerOptionEntry {
        CompilerOptionEntry {
            name: CompilerOptionName::DownstreamArgs,
            value: CompilerOptionValue {
                kind: CompilerOptionValueKind::String,
                stringValue0: self.compiler.as_ptr(),
                stringValue1: self.arguments.as_ptr(),
                ..CompilerOptionValue::default()
            },
        }
    }
}

/// Returns the argument of NVRTC for the directory of the OptiX headers
/// `dir` of a device of the type `device_type`, or `None` without a
/// directory.
///
/// Slang splits the arguments of a downstream compiler at each newline, so a
/// path with a newline would become two arguments.
#[cfg(feature = "optix")]
fn optix_argument(device_type: DeviceType, dir: Option<&Path>) -> Result<Option<OptixArgument>> {
    let Some(dir) = dir else {
        return Ok(None);
    };
    let invalid = |detail: String| Error::invalid(Operation::CreateDevice, detail);
    if device_type != DeviceType::Cuda {
        return Err(invalid(format!(
            "the description names a directory of the OptiX headers for a device of the type {device_type:?}, and only a CUDA device takes one"
        )));
    }
    let text = dir.to_str().ok_or_else(|| {
        invalid(format!(
            "the directory of the OptiX headers {} is not UTF-8",
            dir.display()
        ))
    })?;
    if text.contains('\n') {
        return Err(invalid(format!(
            "the directory of the OptiX headers {text:?} holds a newline"
        )));
    }
    let argument = format!("-I{text}");
    let arguments = CString::new(format!("{argument}\n")).map_err(|_nul| {
        invalid(format!(
            "the directory of the OptiX headers {text:?} holds a NUL byte"
        ))
    })?;
    Ok(Some(OptixArgument {
        argument,
        compiler: CString::from(NVRTC),
        arguments,
    }))
}

#[cfg(test)]
impl DeviceInfo {
    /// The information of a device of the type `device_type` that reports no
    /// feature and no limit.
    pub(crate) fn without_features(device_type: DeviceType) -> Self {
        Self {
            device_type,
            api_name: String::new(),
            adapter_name: String::new(),
            max_compute_dispatch_thread_groups: [0; 3],
            max_compute_thread_group_size: [0; 3],
            max_compute_threads_per_group: 0,
            max_buffer_size: 0,
            texture_limits: TextureLimits::default(),
            max_vertex_streams: 0,
            max_vertex_input_elements: 0,
            acceleration_structures: false,
            ray_tracing: false,
            ray_queries: false,
            bindless: false,
            spheres: false,
            linear_swept_spheres: false,
            opacity_micromaps: false,
            cooperative_vectors: cooperative_vector_support(device_type, false, false),
            timestamp_frequency: None,
        }
    }

    /// The information of a device of the type `device_type` that offers
    /// acceleration structures with spheres, linear swept spheres, and opacity
    /// micromaps.
    pub(crate) fn offering_geometry(device_type: DeviceType) -> Self {
        Self {
            acceleration_structures: true,
            spheres: true,
            linear_swept_spheres: true,
            opacity_micromaps: true,
            ..Self::without_features(device_type)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_char;
    use std::panic::{RefUnwindSafe, UnwindSafe};
    #[cfg(feature = "optix")]
    use std::path::Path;
    use std::ptr;

    #[cfg(feature = "optix")]
    use slang_compiler::CompilerOptions;
    #[cfg(feature = "optix")]
    use slang_compiler_sys::{CompilerOptionName, CompilerOptionValueKind};

    #[cfg(feature = "optix")]
    use super::optix_argument;
    use super::{
        Adapter, AdapterType, DeviceInfo, DeviceType, cooperative_vector_support, device_chain,
        name_from_array, offers_bindless, offers_opacity_micromaps, offers_ray_tracing, reported,
        reported_axes, takes_debug_labels, with_extensions, within_limit,
    };
    use crate::ErrorKind;
    use crate::error::Operation;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    fn assert_unwind_safe<T: UnwindSafe + RefUnwindSafe>() {}

    #[test]
    fn a_device_its_buffers_and_its_queue_are_unwind_safe() {
        assert_unwind_safe::<crate::Device>();
        assert_unwind_safe::<crate::Buffer>();
        assert_unwind_safe::<crate::CommandQueue>();
    }

    #[test]
    fn the_chain_of_a_device_holds_the_extension_only_with_debug_labels() {
        let extensions = [c"VK_EXT_debug_utils".as_ptr()];
        let vulkan = with_extensions(&extensions);
        assert_eq!(vulkan.instanceExtensionCount, 1);
        assert_eq!(vulkan.instanceExtensions, extensions.as_ptr());
        assert!(device_chain(&vulkan, false).is_null());
        assert_eq!(device_chain(&vulkan, true), ptr::from_ref(&vulkan).cast());
    }

    #[test]
    fn only_a_vulkan_device_without_debug_labels_takes_none() {
        assert!(!takes_debug_labels(DeviceType::Vulkan, false));
        assert!(takes_debug_labels(DeviceType::Vulkan, true));
        for device_type in [DeviceType::D3d12, DeviceType::Cuda, DeviceType::Cpu] {
            assert!(takes_debug_labels(device_type, false), "{device_type:?}");
        }
    }

    #[test]
    fn a_limit_of_zero_is_not_reported() {
        assert_eq!(reported(0_u32), None);
        assert_eq!(reported(16_u32), Some(16));
        assert_eq!(reported_axes([0; 3]), None);
        assert_eq!(reported_axes([4, 0, 4]), None);
        assert_eq!(reported_axes([4, 5, 6]), Some([4, 5, 6]));
    }

    #[test]
    fn the_value_types_of_devices_are_send_and_sync() {
        assert_send_sync::<Adapter>();
        assert_send_sync::<DeviceInfo>();
        assert_send_sync::<DeviceType>();
        assert_send_sync::<AdapterType>();
    }

    fn array(text: &[u8]) -> [c_char; 128] {
        let mut name = [0; 128];
        for (slot, byte) in name.iter_mut().zip(text) {
            *slot = c_char::from_ne_bytes([*byte]);
        }
        name
    }

    #[test]
    fn name_from_array_stops_at_the_first_nul_and_replaces_invalid_bytes() {
        assert_eq!(name_from_array(&array(b"llvmpipe\0junk")), "llvmpipe");
        assert_eq!(
            name_from_array(&array(b"bad \xff name")),
            "bad \u{fffd} name"
        );
        assert_eq!(name_from_array(&array(&[b'x'; 128])), "x".repeat(128));
    }

    #[test]
    fn device_types_convert_to_the_values_of_the_header_and_back_and_no_other_value_does() {
        for device_type in [
            DeviceType::Default,
            DeviceType::D3d12,
            DeviceType::Vulkan,
            DeviceType::Cpu,
            DeviceType::Cuda,
        ] {
            assert_eq!(
                DeviceType::from_raw(device_type.to_raw(), Operation::CreateDevice).expect("known"),
                device_type
            );
        }
        for raw in [
            slang_rhi_sys::DeviceType::D3D11,
            slang_rhi_sys::DeviceType::Metal,
            slang_rhi_sys::DeviceType::WGPU,
            slang_rhi_sys::DeviceType(99),
        ] {
            let unknown =
                DeviceType::from_raw(raw, Operation::CreateDevice).expect_err("no such type");
            assert_eq!(unknown.kind(), ErrorKind::Unrecognized, "{raw:?}");
        }
        let unknown = AdapterType::from_raw(slang_rhi_sys::AdapterType(99)).expect_err("unknown");
        assert_eq!(unknown.kind(), ErrorKind::Unrecognized);
    }

    #[test]
    fn within_limit_reads_a_limit_of_0_as_not_reported() {
        assert!(within_limit(4, 4));
        assert!(!within_limit(5, 4));
        assert!(within_limit(0, 4));
        assert!(within_limit(u64::MAX, 0));
        assert!(within_limit(0, 0));
    }

    #[test]
    fn the_cpu_offers_no_ray_tracing_and_cuda_offers_it_with_optix() {
        for optix in [false, true] {
            assert!(!offers_ray_tracing(DeviceType::Cpu, optix));
            for device_type in [DeviceType::Vulkan, DeviceType::D3d12, DeviceType::Default] {
                assert!(offers_ray_tracing(device_type, optix), "{device_type:?}");
            }
        }
        assert!(offers_ray_tracing(DeviceType::Cuda, true));
        assert!(!offers_ray_tracing(DeviceType::Cuda, false));
    }

    #[test]
    fn no_direct3d_12_device_offers_opacity_micromaps() {
        assert!(!offers_opacity_micromaps(DeviceType::D3d12));
        for device_type in [DeviceType::Vulkan, DeviceType::Cuda] {
            assert!(offers_opacity_micromaps(device_type), "{device_type:?}");
        }
    }

    #[test]
    fn only_vulkan_and_direct3d_12_offer_resource_tables() {
        let offered = [
            DeviceType::Default,
            DeviceType::Vulkan,
            DeviceType::D3d12,
            DeviceType::Cuda,
            DeviceType::Cpu,
        ]
        .map(offers_bindless);
        assert_eq!(offered, [false, true, true, false, false]);
    }

    #[test]
    fn only_vulkan_offers_cooperative_vectors_and_their_training_needs_both_reports() {
        for (device_type, feature, training, expected) in [
            (DeviceType::Vulkan, false, false, [false, false]),
            (DeviceType::Vulkan, false, true, [false, false]),
            (DeviceType::Vulkan, true, false, [true, false]),
            (DeviceType::Vulkan, true, true, [true, true]),
            (DeviceType::Cuda, true, true, [false, false]),
            (DeviceType::D3d12, true, true, [false, false]),
        ] {
            let info = DeviceInfo {
                cooperative_vectors: cooperative_vector_support(device_type, feature, training),
                ..DeviceInfo::without_features(device_type)
            };
            assert_eq!(
                [
                    info.cooperative_vectors(),
                    info.cooperative_vector_training()
                ],
                expected,
                "{device_type:?} {feature} {training}"
            );
        }
    }

    #[cfg(feature = "optix")]
    #[test]
    fn optix_argument_passes_the_directory_to_nvrtc_in_one_entry() {
        assert!(
            optix_argument(DeviceType::Cuda, None)
                .expect("no directory")
                .is_none()
        );
        let optix = optix_argument(DeviceType::Cuda, Some(Path::new("/tmp/optix/include")))
            .expect("a valid directory")
            .expect("an argument");
        assert_eq!(optix.argument, "-I/tmp/optix/include");
        assert_eq!(optix.compiler.as_c_str(), c"nvrtc");
        assert_eq!(optix.arguments.as_c_str(), c"-I/tmp/optix/include\n");
        let entry = optix.entry();
        assert_eq!(entry.name, CompilerOptionName::DownstreamArgs);
        assert_eq!(entry.value.kind, CompilerOptionValueKind::String);
        assert_eq!(entry.value.intValue0, 0);
        assert_eq!(entry.value.intValue1, 0);
        assert_eq!(entry.value.stringValue0, optix.compiler.as_ptr());
        assert_eq!(entry.value.stringValue1, optix.arguments.as_ptr());
    }

    #[cfg(feature = "optix")]
    #[test]
    fn optix_argument_adds_the_entry_of_the_device_to_the_options_of_a_compile_session() {
        let optix = optix_argument(DeviceType::Cuda, Some(Path::new("/tmp/optix/include")))
            .expect("a valid directory")
            .expect("an argument");
        assert_eq!(
            optix.add_to(CompilerOptions::new()),
            CompilerOptions::new().downstream_args("nvrtc", ["-I/tmp/optix/include"])
        );
    }

    #[cfg(feature = "optix")]
    #[test]
    fn optix_argument_refuses_another_device_type_and_a_bad_path() {
        let dir = Path::new("/tmp/optix/include");
        for device_type in [
            DeviceType::Default,
            DeviceType::Vulkan,
            DeviceType::D3d12,
            DeviceType::Cpu,
        ] {
            let error = optix_argument(device_type, Some(dir)).expect_err("not CUDA");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{device_type:?}");
            assert_eq!(error.operation(), Operation::CreateDevice);
            assert!(error.to_string().contains("only a CUDA device"), "{error}");
        }
        for (path, detail) in [("/tmp/op\0tix", "NUL byte"), ("/tmp/op\ntix", "newline")] {
            let error = optix_argument(DeviceType::Cuda, Some(Path::new(path))).expect_err("bad");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert!(error.to_string().contains(detail), "{error}");
        }
    }

    #[cfg(all(unix, feature = "optix"))]
    #[test]
    fn optix_argument_refuses_a_path_that_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt as _;

        let path = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/\xff"));
        let error = optix_argument(DeviceType::Cuda, Some(path)).expect_err("not UTF-8");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert!(error.to_string().contains("not UTF-8"), "{error}");
    }
}
