use std::io;
#[cfg(unix)]
use std::os::fd::{AsRawFd, BorrowedFd, IntoRawFd, OwnedFd as PlatformHandle, RawFd};
#[cfg(windows)]
use std::os::windows::io::{
    AsRawHandle, BorrowedHandle, IntoRawHandle, OwnedHandle as PlatformHandle, RawHandle,
};
use std::ptr;

use slang_compiler_sys::SlangResult;
use slang_rhi_sys::{
    IAccelerationStructure, IBuffer, ICommandBuffer, ICommandQueue, IDevice, ITexture,
    NativeHandleType as RawType,
};

use crate::acceleration::AccelerationStructure;
use crate::buffer::{Buffer, BufferDesc, BufferUsage, MemoryType, check_build_input, check_desc};
use crate::command::{CommandBuffer, CommandQueue};
use crate::device::{Device, DeviceType};
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;
use crate::texture::{Texture, TextureUsage};

/// A handle of the operating system to the memory of a buffer or a texture,
/// which another graphics or compute API can import.
///
/// It is a file descriptor on Linux and a Win32 handle on Windows. The value
/// owns the handle and closes it when it is dropped.
///
/// The handle is only for an API that imports it, such as Vulkan or CUDA. The
/// driver can keep its own records in the memory behind it, so a program that
/// writes there as to a file can crash the driver. The type therefore gives
/// no safe way to a file: it does not convert into an `OwnedFd` or an
/// `OwnedHandle` of the standard library, and it lends no `BorrowedFd` or
/// `BorrowedHandle`.
///
/// The importer gets the raw handle in one of two ways:
///
/// - `as_raw_fd` on Linux and `as_raw_handle` on Windows return it, and this
///   value still closes it. Use them for an API that leaves the handle to the
///   program, as every API does with a Win32 handle.
/// - `into_raw_fd` on Linux and `into_raw_handle` on Windows return it and
///   leave it open, and whoever takes it closes it. Use them for an API that
///   takes the ownership of the handle, as Vulkan and CUDA do with a file
///   descriptor when the import succeeds. After an import that fails, the
///   program still has to close the handle.
///
/// # Examples
///
/// See the example of [`Device::create_buffer_from_native_handle`].
#[derive(Debug)]
pub struct SharedHandle {
    handle: PlatformHandle,
}

#[cfg(unix)]
impl AsRawFd for SharedHandle {
    fn as_raw_fd(&self) -> RawFd {
        self.handle.as_raw_fd()
    }
}

#[cfg(unix)]
impl IntoRawFd for SharedHandle {
    fn into_raw_fd(self) -> RawFd {
        self.handle.into_raw_fd()
    }
}

#[cfg(windows)]
impl AsRawHandle for SharedHandle {
    fn as_raw_handle(&self) -> RawHandle {
        self.handle.as_raw_handle()
    }
}

#[cfg(windows)]
impl IntoRawHandle for SharedHandle {
    fn into_raw_handle(self) -> RawHandle {
        self.handle.into_raw_handle()
    }
}

/// The type of the native object that a [`NativeHandle`] names.
///
/// A native object is an object of the API below slang-rhi, such as a
/// `VkBuffer` of Vulkan. The enumeration is non-exhaustive, so a later version
/// can add types, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Device::native_handles`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NativeHandleType {
    /// The `VkInstance` of a Vulkan device.
    VkInstance,
    /// The `VkPhysicalDevice` of a Vulkan device.
    VkPhysicalDevice,
    /// The `VkDevice` of a Vulkan device.
    VkDevice,
    /// The `VkQueue` of a queue.
    VkQueue,
    /// The `VkCommandBuffer` of a command buffer.
    VkCommandBuffer,
    /// The `VkBuffer` of a buffer.
    VkBuffer,
    /// The `VkImage` of a texture.
    VkImage,
    /// The `VkAccelerationStructureKHR` of an acceleration structure.
    VkAccelerationStructureKhr,
    /// The pointer to the `ID3D12Device` of a Direct3D 12 device.
    D3d12Device,
    /// The pointer to the `ID3D12CommandQueue` of a queue.
    D3d12CommandQueue,
    /// The pointer to the `ID3D12GraphicsCommandList` of a command buffer.
    D3d12GraphicsCommandList,
    /// The pointer to the `ID3D12Resource` of a buffer or a texture.
    D3d12Resource,
    /// The virtual address of an acceleration structure on a Direct3D 12
    /// device.
    D3d12DeviceAddress,
    /// The `CUdevice` of a CUDA device, a number that starts at 0.
    CuDevice,
    /// The `CUcontext` of a CUDA device.
    CuContext,
    /// The `CUstream` of a queue, which is 0 for the default stream.
    CuStream,
    /// The `CUdeviceptr` of a buffer.
    CuDeviceptr,
    /// The `CUarray` of a texture.
    CuArray,
    /// The `CUmipmappedArray` of a texture.
    CuMipmappedArray,
    /// The `OptixDeviceContext` of a CUDA device with OptiX.
    OptixDeviceContext,
    /// The `OptixTraversableHandle` of an acceleration structure, which is 0
    /// until its first build has run on the device.
    OptixTraversableHandle,
}

impl NativeHandleType {
    fn to_raw(self) -> RawType {
        match self {
            Self::VkInstance => RawType::VkInstance,
            Self::VkPhysicalDevice => RawType::VkPhysicalDevice,
            Self::VkDevice => RawType::VkDevice,
            Self::VkQueue => RawType::VkQueue,
            Self::VkCommandBuffer => RawType::VkCommandBuffer,
            Self::VkBuffer => RawType::VkBuffer,
            Self::VkImage => RawType::VkImage,
            Self::VkAccelerationStructureKhr => RawType::VkAccelerationStructureKHR,
            Self::D3d12Device => RawType::D3D12Device,
            Self::D3d12CommandQueue => RawType::D3D12CommandQueue,
            Self::D3d12GraphicsCommandList => RawType::D3D12GraphicsCommandList,
            Self::D3d12Resource => RawType::D3D12Resource,
            Self::D3d12DeviceAddress => RawType::D3D12DeviceAddress,
            Self::CuDevice => RawType::CUdevice,
            Self::CuContext => RawType::CUcontext,
            Self::CuStream => RawType::CUstream,
            Self::CuDeviceptr => RawType::CUdeviceptr,
            Self::CuArray => RawType::CUarray,
            Self::CuMipmappedArray => RawType::CUmipmappedArray,
            Self::OptixDeviceContext => RawType::OptixDeviceContext,
            Self::OptixTraversableHandle => RawType::OptixTraversableHandle,
        }
    }

    fn from_raw(raw: RawType) -> Result<Self> {
        match raw {
            RawType::VkInstance => Ok(Self::VkInstance),
            RawType::VkPhysicalDevice => Ok(Self::VkPhysicalDevice),
            RawType::VkDevice => Ok(Self::VkDevice),
            RawType::VkQueue => Ok(Self::VkQueue),
            RawType::VkCommandBuffer => Ok(Self::VkCommandBuffer),
            RawType::VkBuffer => Ok(Self::VkBuffer),
            RawType::VkImage => Ok(Self::VkImage),
            RawType::VkAccelerationStructureKHR => Ok(Self::VkAccelerationStructureKhr),
            RawType::D3D12Device => Ok(Self::D3d12Device),
            RawType::D3D12CommandQueue => Ok(Self::D3d12CommandQueue),
            RawType::D3D12GraphicsCommandList => Ok(Self::D3d12GraphicsCommandList),
            RawType::D3D12Resource => Ok(Self::D3d12Resource),
            RawType::D3D12DeviceAddress => Ok(Self::D3d12DeviceAddress),
            RawType::CUdevice => Ok(Self::CuDevice),
            RawType::CUcontext => Ok(Self::CuContext),
            RawType::CUstream => Ok(Self::CuStream),
            RawType::CUdeviceptr => Ok(Self::CuDeviceptr),
            RawType::CUarray => Ok(Self::CuArray),
            RawType::CUmipmappedArray => Ok(Self::CuMipmappedArray),
            RawType::OptixDeviceContext => Ok(Self::OptixDeviceContext),
            RawType::OptixTraversableHandle => Ok(Self::OptixTraversableHandle),
            other => Err(Error::unrecognized(
                Operation::GetNativeHandle,
                format!(
                    "slang-rhi returned a native handle of the type {:#x}",
                    other.0
                ),
            )),
        }
    }
}

/// The handle of a native object, such as a `VkBuffer` of Vulkan, as a type
/// and a number.
///
/// A handle is a plain number that owns nothing and keeps nothing alive. The
/// object of this crate that returned it owns the native object, so the handle
/// names that object only while the object of this crate lives, and a program
/// never destroys it. Each use of the handle takes unsafe code, either of the
/// bindings of the other API or of [`Device::create_buffer_from_native_handle`].
///
/// # Examples
///
/// This example makes the handle of a `CUdeviceptr` that a program got from
/// CUDA itself:
///
/// ```
/// use slang_rhi::{NativeHandle, NativeHandleType};
///
/// let device_pointer = 0x7000_0000_u64;
/// let handle = NativeHandle::new(NativeHandleType::CuDeviceptr, device_pointer);
/// assert_eq!(handle.kind(), NativeHandleType::CuDeviceptr);
/// assert_eq!(handle.value(), device_pointer);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NativeHandle {
    kind: NativeHandleType,
    value: u64,
}

impl NativeHandle {
    /// Creates a handle of the type `kind` with the value `value`, which is
    /// the handle or the pointer of the other API as a number.
    ///
    /// # Examples
    ///
    /// See the example of [`NativeHandle`].
    #[must_use]
    pub fn new(kind: NativeHandleType, value: u64) -> Self {
        Self { kind, value }
    }

    /// Returns the type of the native object.
    ///
    /// # Examples
    ///
    /// See the example of [`NativeHandle`].
    #[must_use]
    pub fn kind(self) -> NativeHandleType {
        self.kind
    }

    /// Returns the value of the handle, which is the handle or the pointer of
    /// the other API as a number.
    ///
    /// # Examples
    ///
    /// See the example of [`NativeHandle`].
    #[must_use]
    pub fn value(self) -> u64 {
        self.value
    }

    fn to_raw(self) -> slang_rhi_sys::NativeHandle {
        slang_rhi_sys::NativeHandle {
            r#type: self.kind.to_raw(),
            value: self.value,
        }
    }

    fn from_raw(raw: slang_rhi_sys::NativeHandle) -> Result<Self> {
        Ok(Self {
            kind: NativeHandleType::from_raw(raw.r#type)?,
            value: raw.value,
        })
    }
}

/// Returns the handle that `call`, the function `callee` of slang-rhi, writes
/// through the live out-pointer that it receives.
fn read_handle(
    operation: Operation,
    callee: &'static str,
    call: impl FnOnce(*mut slang_rhi_sys::NativeHandle) -> SlangResult,
) -> Result<slang_rhi_sys::NativeHandle> {
    let mut handle = slang_rhi_sys::NativeHandle::default();
    let out = &raw mut handle;
    let result = guard::call(callee, || call(out));
    error::check(operation, result, None)?;
    Ok(handle)
}

/// Returns the native handle that `call` writes, as [`read_handle`] does.
fn read_native(
    callee: &'static str,
    call: impl FnOnce(*mut slang_rhi_sys::NativeHandle) -> SlangResult,
) -> Result<NativeHandle> {
    NativeHandle::from_raw(read_handle(Operation::GetNativeHandle, callee, call)?)
}

/// Returns the handles of a device in the order of `raw`, without the
/// undefined ones.
fn defined_handles(raw: slang_rhi_sys::DeviceNativeHandles) -> Result<Vec<NativeHandle>> {
    raw.handles
        .into_iter()
        .filter(|handle| handle.r#type != RawType::Undefined)
        .map(NativeHandle::from_raw)
        .collect()
}

/// Checks that a device of the type `device_type` can share the memory of its
/// buffers and textures with another API, for `operation`.
pub(crate) fn check_shares_memory(device_type: DeviceType, operation: Operation) -> Result<()> {
    match device_type {
        DeviceType::Default | DeviceType::D3d12 | DeviceType::Vulkan => Ok(()),
        DeviceType::Cpu | DeviceType::Cuda => Err(Error::unsupported(
            operation,
            format!("a device of the type {device_type:?} cannot share its memory"),
        )),
    }
}

/// Checks that the memory of an object, which an error calls `what`, of a
/// device of the type `device_type` can be exported, where `shared` says
/// whether the object has the use `SHARED`.
fn check_exportable(device_type: DeviceType, shared: bool, what: &str) -> Result<()> {
    check_shares_memory(device_type, Operation::ExportSharedHandle)?;
    if shared {
        Ok(())
    } else {
        Err(Error::invalid(
            Operation::ExportSharedHandle,
            format!("{what} does not have the use SHARED"),
        ))
    }
}

/// Checks that a device of the type `device_type` can create a buffer with
/// the description `desc` from `handle`.
fn check_import(device_type: DeviceType, handle: NativeHandle, desc: &BufferDesc) -> Result<()> {
    let invalid = |detail: String| {
        Err(Error::invalid(
            Operation::CreateBufferFromNativeHandle,
            detail,
        ))
    };
    let needed = match device_type {
        DeviceType::Vulkan => NativeHandleType::VkBuffer,
        DeviceType::D3d12 => NativeHandleType::D3d12Resource,
        DeviceType::Cuda => NativeHandleType::CuDeviceptr,
        DeviceType::Default | DeviceType::Cpu => {
            return Err(Error::unsupported(
                Operation::CreateBufferFromNativeHandle,
                format!(
                    "a device of the type {device_type:?} creates no buffer from a native handle"
                ),
            ));
        }
    };
    if handle.kind != needed {
        return invalid(format!(
            "a device of the type {device_type:?} needs a handle of the type {needed:?}, and the handle has the type {:?}",
            handle.kind
        ));
    }
    if handle.value == 0 {
        return invalid(String::from("the value of the handle is 0"));
    }
    if desc.usage().contains(BufferUsage::SHARED) {
        return invalid(String::from(
            "a buffer from a native handle cannot have the use SHARED, because slang-rhi did not allocate its memory",
        ));
    }
    if desc.memory_type() != MemoryType::DeviceLocal {
        return invalid(format!(
            "a buffer from a native handle cannot have the memory type {:?}",
            desc.memory_type()
        ));
    }
    Ok(())
}

/// Returns the error of a duplication that the operating system refused.
fn not_duplicated(error: &io::Error) -> Error {
    Error::failed(
        Operation::ExportSharedHandle,
        format!("the operating system did not duplicate the handle: {error}"),
    )
}

/// Returns the error of a shared handle whose type or value the platform does
/// not have.
fn unknown_shared_handle(handle: slang_rhi_sys::NativeHandle) -> Error {
    Error::unrecognized(
        Operation::ExportSharedHandle,
        format!(
            "slang-rhi returned a shared handle of the type {:#x} with the value {:#x}",
            handle.r#type.0, handle.value
        ),
    )
}

/// Returns a duplicate of `handle`, a file descriptor that slang-rhi keeps,
/// which the caller owns.
///
/// # Safety
///
/// When the type of `handle` is a file descriptor, its value is one that stays
/// open during the call. Breaking this is undefined behaviour.
#[cfg(unix)]
unsafe fn duplicate(handle: slang_rhi_sys::NativeHandle) -> Result<SharedHandle> {
    let descriptor = i32::try_from(handle.value)
        .ok()
        .filter(|_| handle.r#type == RawType::FileDescriptor)
        .ok_or_else(|| unknown_shared_handle(handle))?;
    // SAFETY: the caller guarantees that the descriptor stays open during the
    // call, which outlives the borrow, and it is not -1, because the
    // conversion from an unsigned value yields no negative one.
    let borrowed = unsafe { BorrowedFd::borrow_raw(descriptor) };
    borrowed
        .try_clone_to_owned()
        .map(|handle| SharedHandle { handle })
        .map_err(|error| not_duplicated(&error))
}

/// Returns a duplicate of `handle`, a Win32 handle that slang-rhi keeps, which
/// the caller owns.
///
/// # Safety
///
/// When the type of `handle` is a Win32 handle, its value is one that stays
/// open during the call. Breaking this is undefined behaviour.
#[cfg(windows)]
unsafe fn duplicate(handle: slang_rhi_sys::NativeHandle) -> Result<SharedHandle> {
    let value = usize::try_from(handle.value)
        .ok()
        .filter(|value| handle.r#type == RawType::Win32 && *value != 0)
        .ok_or_else(|| unknown_shared_handle(handle))?;
    // SAFETY: the caller guarantees that the handle stays open during the
    // call, which outlives the borrow.
    let borrowed = unsafe { BorrowedHandle::borrow_raw(ptr::without_provenance_mut(value)) };
    borrowed
        .try_clone_to_owned()
        .map(|handle| SharedHandle { handle })
        .map_err(|error| not_duplicated(&error))
}

impl Device {
    /// Returns the handles of the native objects of the device.
    ///
    /// A Vulkan device returns its `VkInstance`, its `VkPhysicalDevice`, and
    /// its `VkDevice`, in this order. A Direct3D 12 device returns its
    /// `ID3D12Device`. A CUDA device returns its `CUdevice`, its
    /// `OptixDeviceContext` when it offers OptiX, and its `CUcontext`.
    ///
    /// The device owns the native objects. The handles are valid only while
    /// the device lives, and a program never destroys what they name. Vulkan
    /// has no call that says which extensions and features slang-rhi enabled
    /// on the `VkDevice`.
    ///
    /// # Examples
    ///
    /// This example finds the `VkDevice` of a device. It needs a Vulkan driver
    /// at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, DeviceType, NativeHandleType};
    ///
    /// let desc = DeviceDesc::new(GlobalSession::new()?).with_device_type(DeviceType::Vulkan);
    /// let device = Device::new(&desc)?;
    /// let handles = device.native_handles()?;
    /// let vk_device = handles
    ///     .iter()
    ///     .find(|handle| handle.kind() == NativeHandleType::VkDevice)
    ///     .map(|handle| handle.value());
    /// assert!(vk_device.is_some());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) on a device of
    /// the type [`DeviceType::Cpu`], which has no native objects, an error of
    /// kind [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when
    /// slang-rhi returns a type of handle that this crate does not know, and
    /// the error that slang-rhi reports.
    pub fn native_handles(&self) -> Result<Vec<NativeHandle>> {
        let device = self.as_ptr();
        let mut handles = slang_rhi_sys::DeviceNativeHandles::default();
        let result = guard::call("IDevice::getNativeDeviceHandles", || {
            // SAFETY: `device` is live while `self` lives, and `handles` is a
            // live out-pointer.
            unsafe { IDevice::getNativeDeviceHandles(device, &raw mut handles) }
        });
        error::check(Operation::GetNativeHandle, result, None)?;
        defined_handles(handles)
    }

    /// Creates a buffer with the description `desc` over an existing native
    /// buffer or an existing range of CUDA memory, which `handle` names.
    ///
    /// A Vulkan device takes a handle of the type
    /// [`NativeHandleType::VkBuffer`], a Direct3D 12 device one of the type
    /// [`NativeHandleType::D3d12Resource`], and a CUDA device one of the type
    /// [`NativeHandleType::CuDeviceptr`]. The [`Buffer`] works like any other,
    /// except that its memory cannot be exported. The program that created the
    /// native buffer still owns it: dropping the [`Buffer`] never frees it. On
    /// Direct3D 12, the [`Buffer`] holds a reference to the resource.
    ///
    /// On Linux, this is how a CUDA device uses the memory of a Vulkan buffer:
    /// the program exports the buffer with [`Buffer::export_shared_handle`],
    /// imports the file descriptor with the driver API of CUDA itself, and
    /// passes the `CUdeviceptr` that it gets to this method.
    ///
    /// # Examples
    ///
    /// This example makes the memory of a Vulkan buffer available to a CUDA
    /// device. The function `import` stands for the calls of the driver API of
    /// CUDA, `cuImportExternalMemory` with the size of the buffer and
    /// `cuExternalMemoryGetMappedBuffer`. The example is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::{
    ///     BufferDesc, BufferUsage, Device, NativeHandle, NativeHandleType, SharedHandle,
    /// };
    ///
    /// # fn import(_: SharedHandle, _: u64) -> u64 { 0 }
    /// fn share(vulkan: &Device, cuda: &Device) -> slang_rhi::Result<()> {
    ///     let usage = BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE;
    ///     let desc = BufferDesc::new(1024, usage).with_element_size(4);
    ///     let shared_desc = BufferDesc::new(1024, usage | BufferUsage::SHARED).with_element_size(4);
    ///     let shared = vulkan.create_buffer(&shared_desc, None)?;
    ///
    ///     let pointer = import(shared.export_shared_handle()?, shared.size());
    ///     let handle = NativeHandle::new(NativeHandleType::CuDeviceptr, pointer);
    ///     // SAFETY: `import` returns the address of 1024 mapped bytes in the
    ///     // context of the CUDA device, which stay mapped until the program
    ///     // exits, and only the CUDA device uses them from here on.
    ///     let buffer = unsafe { cuda.create_buffer_from_native_handle(handle, &desc)? };
    ///     assert_eq!(buffer.size(), shared.size());
    ///     Ok(())
    /// }
    /// # let _ = share;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, on a device of the type [`DeviceType::Cpu`], and
    /// when the uses hold
    /// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`] and the device
    /// offers no acceleration structures. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the handle has another type than
    /// the device takes or the value 0, when the size of the description is 0,
    /// when its uses are empty, hold [`BufferUsage::SHARED`], or hold a bit
    /// that [`BufferUsage`] does not define, or when its memory type is not
    /// [`MemoryType::DeviceLocal`]. Returns the error that slang-rhi reports
    /// for the creation.
    ///
    /// # Safety
    ///
    /// The crate cannot check what the handle names. The caller guarantees
    /// these conditions, and breaking one is undefined behaviour:
    ///
    /// - The handle names a live buffer that belongs to the native device of
    ///   this device, which is the same `VkDevice` or `ID3D12Device`. On CUDA,
    ///   it is an address that is valid in the `CUcontext` of this device, and
    ///   that has the alignment of every type that a kernel reads or writes
    ///   through it.
    /// - The native buffer is bound to memory and has at least the size of
    ///   `desc`.
    /// - On Vulkan, the buffer was created with every usage flag that the table
    ///   below names, and its memory was allocated with
    ///   `VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT` when the table asks for the
    ///   usage of a device address.
    /// - On Vulkan, the buffer was created with `VK_SHARING_MODE_EXCLUSIVE`,
    ///   and the queue family of the `VkQueue` of this device owns it, or none
    ///   does yet. The barriers of slang-rhi transfer no ownership, so the
    ///   program has completed every transfer of the ownership to this queue
    ///   family, with the acquire operation on this queue.
    /// - On Direct3D 12, the resource was created with
    ///   `D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS` when `desc` has the use
    ///   [`BufferUsage::UNORDERED_ACCESS`], and it is in the state
    ///   `D3D12_RESOURCE_STATE_COMMON`.
    /// - The native buffer and its memory stay alive until the last clone of
    ///   the [`Buffer`] is dropped and the device has run every command buffer
    ///   that uses it.
    /// - Before the device runs commands that use the buffer, every earlier
    ///   write of another API to its memory is complete and visible to the
    ///   device. While it runs them, nothing else writes the memory, and
    ///   nothing else reads what those commands write. The crate orders its
    ///   commands with no access of another API.
    /// - No command buffer uses the [`Buffer`] together with another
    ///   [`Buffer`] whose memory overlaps it, when it writes through one of
    ///   them. The crate and slang-rhi take the two for different memory and
    ///   order no access to one with an access to the other.
    ///
    /// A `VkBuffer` needs the usage flags of each use of `desc`:
    ///
    /// | Use of `desc` | Usage flags of the `VkBuffer` |
    /// | --- | --- |
    /// | [`BufferUsage::VERTEX_BUFFER`] | `VK_BUFFER_USAGE_VERTEX_BUFFER_BIT` |
    /// | [`BufferUsage::INDEX_BUFFER`] | `VK_BUFFER_USAGE_INDEX_BUFFER_BIT` |
    /// | [`BufferUsage::SHADER_RESOURCE`] | `VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT` and `VK_BUFFER_USAGE_STORAGE_BUFFER_BIT` |
    /// | [`BufferUsage::UNORDERED_ACCESS`] | `VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT` and `VK_BUFFER_USAGE_STORAGE_BUFFER_BIT` |
    /// | [`BufferUsage::COPY_SOURCE`] | `VK_BUFFER_USAGE_TRANSFER_SRC_BIT` |
    /// | [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`] | `VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR` |
    /// | Every use, also without [`BufferUsage::COPY_DESTINATION`] | `VK_BUFFER_USAGE_TRANSFER_DST_BIT`, and `VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT` on a device with the feature `bufferDeviceAddress` |
    pub unsafe fn create_buffer_from_native_handle(
        &self,
        handle: NativeHandle,
        desc: &BufferDesc,
    ) -> Result<Buffer> {
        let operation = Operation::CreateBufferFromNativeHandle;
        check_import(self.info().device_type(), handle, desc)?;
        check_desc(desc, operation)?;
        check_build_input(
            desc.usage(),
            self.info().acceleration_structures(),
            operation,
        )?;
        let raw_desc = desc.to_raw(operation)?;
        let raw_handle = handle.to_raw();
        let device = self.as_ptr();
        let mut out: *mut IBuffer = ptr::null_mut();
        let result = guard::call("IDevice::createBufferFromNativeHandle", || {
            // SAFETY: `device` is live while `self` lives, `raw_handle` and
            // `raw_desc` are live records that the wrapper function reads, and
            // `out` is a live out-pointer. The type of the handle fits the
            // device by the check above, and the caller guarantees that the
            // handle names a live buffer of the device that fits the
            // description and outlives every use.
            unsafe {
                IDevice::createBufferFromNativeHandle(
                    device,
                    &raw const raw_handle,
                    &raw const raw_desc,
                    &raw mut out,
                )
            }
        });
        error::check(operation, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the buffer with
        // one reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))?;
        Ok(Buffer::from_owned(raw, self, desc))
    }
}

impl CommandQueue {
    /// Returns the handle of the native queue, which is a `VkQueue` on Vulkan,
    /// an `ID3D12CommandQueue` on Direct3D 12, and a `CUstream` on CUDA.
    ///
    /// The queue owns the native queue. The handle is valid only while the
    /// queue or its device lives, and a program never destroys what it names.
    /// slang-rhi submits its own work to the same native queue.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::native_handle`], which reads a handle in
    /// the same way.
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) on a device of
    /// the type [`DeviceType::Cpu`], an error of kind
    /// [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when
    /// slang-rhi returns a type of handle that this crate does not know, and
    /// the error that slang-rhi reports.
    pub fn native_handle(&self) -> Result<NativeHandle> {
        let raw = self.as_non_null().as_ptr();
        read_native("ICommandQueue::getNativeHandle", |out| {
            // SAFETY: `raw` is live while `self` lives, and `out` is a live
            // out-pointer.
            unsafe { ICommandQueue::getNativeHandle(raw, out) }
        })
    }
}

impl CommandBuffer {
    /// Returns the handle of the native command buffer, which is a
    /// `VkCommandBuffer` on Vulkan and an `ID3D12GraphicsCommandList` on
    /// Direct3D 12.
    ///
    /// The command buffer owns the native one, whose recording has ended. The
    /// handle is valid only until the command buffer is submitted or dropped,
    /// because slang-rhi reuses the native command buffer afterwards. A
    /// program never destroys what it names, and submits it only with
    /// [`CommandQueue::submit`].
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::native_handle`], which reads a handle in
    /// the same way.
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) on a device of
    /// the type [`DeviceType::Cuda`] or [`DeviceType::Cpu`], an error of kind
    /// [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when
    /// slang-rhi returns a type of handle that this crate does not know, and
    /// the error that slang-rhi reports.
    pub fn native_handle(&self) -> Result<NativeHandle> {
        let raw = self.as_non_null().as_ptr();
        read_native("ICommandBuffer::getNativeHandle", |out| {
            // SAFETY: `raw` is live while `self` lives, and `out` is a live
            // out-pointer.
            unsafe { ICommandBuffer::getNativeHandle(raw, out) }
        })
    }
}

impl Buffer {
    /// Returns the handle of the native buffer, which is a `VkBuffer` on
    /// Vulkan, an `ID3D12Resource` on Direct3D 12, and a `CUdeviceptr` on
    /// CUDA.
    ///
    /// The buffer owns the native buffer. The handle is valid only while the
    /// buffer or one of its clones lives, and a program never destroys what it
    /// names. A buffer that [`Device::create_buffer_from_native_handle`]
    /// created returns the handle that it was created from.
    ///
    /// # Examples
    ///
    /// This example passes the `VkBuffer` of a buffer to code that uses Vulkan
    /// itself, which `record` stands for. It is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::{Buffer, NativeHandleType};
    ///
    /// # fn record(_: u64) {}
    /// fn use_with_vulkan(buffer: &Buffer) -> slang_rhi::Result<()> {
    ///     let handle = buffer.native_handle()?;
    ///     if handle.kind() == NativeHandleType::VkBuffer {
    ///         record(handle.value());
    ///     }
    ///     Ok(())
    /// }
    /// # let _ = use_with_vulkan;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) on a device of
    /// the type [`DeviceType::Cpu`], an error of kind
    /// [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when
    /// slang-rhi returns a type of handle that this crate does not know, and
    /// the error that slang-rhi reports.
    pub fn native_handle(&self) -> Result<NativeHandle> {
        let raw = self.as_non_null().as_ptr();
        read_native("IBuffer::getNativeHandle", |out| {
            // SAFETY: `raw` is live while `self` lives, and `out` is a live
            // out-pointer.
            unsafe { IBuffer::getNativeHandle(raw, out) }
        })
    }

    /// Returns a new handle of the operating system to the memory of the
    /// buffer, through which another API can import that memory.
    ///
    /// The buffer needs the use [`BufferUsage::SHARED`]. The caller owns the
    /// handle, and each call returns another one to the same memory:
    ///
    /// - A Vulkan device returns a file descriptor on Linux, which Vulkan
    ///   calls `VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT` and CUDA
    ///   `CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD`.
    /// - A Direct3D 12 device returns a Win32 handle to the committed resource
    ///   of the buffer.
    ///
    /// The buffer starts at the offset 0 of the memory, and an import into CUDA
    /// takes [`Buffer::size`] as the size of the memory. The memory stays
    /// allocated while an importer holds it, also after the buffer is dropped.
    ///
    /// The crate does not order the accesses of the importer with the commands
    /// of the device. Before the importer uses the memory, wait for the
    /// commands that use the buffer with [`CommandQueue::wait_on_host`], and
    /// wait for the importer before the device uses the buffer again.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_buffer_from_native_handle`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, on a device of the type [`DeviceType::Cuda`] or
    /// [`DeviceType::Cpu`]. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the buffer does not have the use
    /// [`BufferUsage::SHARED`]. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when the driver cannot
    /// export memory or the operating system does not duplicate the handle,
    /// such as when the process has too many open files.
    pub fn export_shared_handle(&self) -> Result<SharedHandle> {
        check_exportable(
            self.device_type(),
            self.usage().contains(BufferUsage::SHARED),
            "the buffer",
        )?;
        let raw = self.as_non_null().as_ptr();
        let kept = read_handle(
            Operation::ExportSharedHandle,
            "IBuffer::getSharedHandle",
            |out| {
                // SAFETY: `raw` is live while `self` lives, and `out` is a
                // live out-pointer.
                unsafe { IBuffer::getSharedHandle(raw, out) }
            },
        )?;
        // SAFETY: slang-rhi keeps the handle open in the buffer, which lives
        // while `self` does.
        unsafe { duplicate(kept) }
    }
}

impl Texture {
    /// Returns the handle of the native texture, which is a `VkImage` on
    /// Vulkan, an `ID3D12Resource` on Direct3D 12, and a `CUarray` or a
    /// `CUmipmappedArray` on CUDA.
    ///
    /// The texture owns the native texture. The handle is valid only while the
    /// texture or one of its clones lives, and a program never destroys what
    /// it names. slang-rhi chooses the layout of a `VkImage` and the state of
    /// an `ID3D12Resource`, and it does not report them.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::native_handle`], which reads a handle in
    /// the same way.
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when
    /// slang-rhi returns a type of handle that this crate does not know, and
    /// the error that slang-rhi reports.
    pub fn native_handle(&self) -> Result<NativeHandle> {
        let raw = self.as_non_null().as_ptr();
        read_native("ITexture::getNativeHandle", |out| {
            // SAFETY: `raw` is live while `self` lives, and `out` is a live
            // out-pointer.
            unsafe { ITexture::getNativeHandle(raw, out) }
        })
    }

    /// Returns a new handle of the operating system to the memory of the
    /// texture, through which another API can import that memory.
    ///
    /// The texture needs the use [`TextureUsage::SHARED`], which a texture of a
    /// depth format cannot have. The handle has the types that
    /// [`Buffer::export_shared_handle`] lists, the caller owns it, and each
    /// call returns another one to the same memory. An importer takes
    /// [`Texture::allocation_size`] as the size of the memory, which holds
    /// every mip level and every layer, and describes its own texture with the
    /// same shape, size, mip levels, layers, and format. The driver chooses how
    /// the texels lie in the memory. The memory stays allocated while an
    /// importer holds it, also after the texture is dropped.
    ///
    /// The crate does not order the accesses of the importer with the commands
    /// of the device. Before the importer uses the memory, wait for the
    /// commands that use the texture with [`CommandQueue::wait_on_host`], and
    /// wait for the importer before the device uses the texture again.
    ///
    /// # Examples
    ///
    /// This example exports the memory of a texture together with its size. It
    /// is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::{Device, Format, SharedHandle, TextureDesc, TextureUsage};
    ///
    /// fn export(device: &Device) -> slang_rhi::Result<(SharedHandle, u64)> {
    ///     let desc = TextureDesc::new(
    ///         [1920, 1080],
    ///         Format::Rgba8Unorm,
    ///         TextureUsage::RENDER_TARGET | TextureUsage::SHARED,
    ///     );
    ///     let texture = device.create_texture(&desc, None)?;
    ///     Ok((texture.export_shared_handle()?, texture.allocation_size()?))
    /// }
    /// # let _ = export;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, on a device of the type [`DeviceType::Cuda`].
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the texture does not have the use
    /// [`TextureUsage::SHARED`]. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when the driver cannot
    /// export memory or the operating system does not duplicate the handle,
    /// such as when the process has too many open files.
    pub fn export_shared_handle(&self) -> Result<SharedHandle> {
        check_exportable(
            self.device_type(),
            self.usage().contains(TextureUsage::SHARED),
            "the texture",
        )?;
        let raw = self.as_non_null().as_ptr();
        let kept = read_handle(
            Operation::ExportSharedHandle,
            "ITexture::getSharedHandle",
            |out| {
                // SAFETY: `raw` is live while `self` lives, and `out` is a
                // live out-pointer.
                unsafe { ITexture::getSharedHandle(raw, out) }
            },
        )?;
        // SAFETY: slang-rhi keeps the handle open in the texture, which lives
        // while `self` does.
        unsafe { duplicate(kept) }
    }

    /// Returns the size in bytes of the memory that an equal texture without
    /// the use [`TextureUsage::SHARED`] takes on the device.
    ///
    /// The size includes the padding of the driver, so it can be larger than
    /// the bytes of the texels. slang-rhi measures a texture that does not
    /// share its memory, also when this one does. An API that imports the
    /// memory of [`Texture::export_shared_handle`] takes this size, which is
    /// right where the driver gives both kinds of texture the same size. A
    /// Vulkan program can ask for the size of the real image with
    /// `vkGetImageMemoryRequirements` and the handles of
    /// [`Texture::native_handle`] and [`Device::native_handles`].
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::export_shared_handle`].
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the query.
    pub fn allocation_size(&self) -> Result<u64> {
        let operation = Operation::GetTextureAllocationSize;
        let desc = self.raw_desc()?;
        let device = self.device_ptr().as_ptr();
        let mut size = 0;
        let mut alignment = 0;
        let result = guard::call("IDevice::getTextureAllocationInfo", || {
            // SAFETY: `device` is live while `self` lives, `desc` is the live
            // descriptor of a texture that slang-rhi created, and `size` and
            // `alignment` are live out-pointers.
            unsafe {
                IDevice::getTextureAllocationInfo(
                    device,
                    &raw const desc,
                    &raw mut size,
                    &raw mut alignment,
                )
            }
        });
        error::check(operation, result, None)?;
        u64::try_from(size).map_err(|_overflow| {
            Error::failed(operation, "the size of the memory does not fit 64 bits")
        })
    }
}

impl AccelerationStructure {
    /// Returns the handle of the native acceleration structure, which is a
    /// `VkAccelerationStructureKHR` on Vulkan, the virtual address of the
    /// structure on Direct3D 12, and an `OptixTraversableHandle` on CUDA.
    ///
    /// The structure owns the native one. The handle is valid only while the
    /// structure or one of its clones lives, and a program never destroys what
    /// it names. On CUDA, the handle is 0 until the first build has run on the
    /// device, and a later build of the structure, or a copy into it, can
    /// change it.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::native_handle`], which reads a handle in
    /// the same way.
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when
    /// slang-rhi returns a type of handle that this crate does not know, and
    /// the error that slang-rhi reports.
    pub fn native_handle(&self) -> Result<NativeHandle> {
        let raw = self.as_non_null().as_ptr();
        read_native("IAccelerationStructure::getNativeHandle", |out| {
            // SAFETY: `raw` is live while `self` lives, and `out` is a live
            // out-pointer.
            unsafe { IAccelerationStructure::getNativeHandle(raw, out) }
        })
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::io::{Read as _, Write as _};
    #[cfg(unix)]
    use std::os::fd::{AsRawFd as _, FromRawFd as _, IntoRawFd as _};
    #[cfg(unix)]
    use std::os::unix::net::UnixStream;

    use slang_compiler_sys::SlangResult;
    use slang_rhi_sys::NativeHandleType as RawType;

    #[cfg(unix)]
    use super::duplicate;
    use super::{
        NativeHandle, NativeHandleType, check_exportable, check_import, check_shares_memory,
        defined_handles, read_handle, read_native,
    };
    use crate::buffer::{BufferDesc, BufferUsage, MemoryType};
    use crate::device::DeviceType;
    use crate::error::{ErrorKind, Operation};

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    fn raw(r#type: RawType, value: u64) -> slang_rhi_sys::NativeHandle {
        slang_rhi_sys::NativeHandle { r#type, value }
    }

    #[test]
    fn the_value_types_of_native_handles_are_send_and_sync() {
        assert_send_sync::<NativeHandle>();
        assert_send_sync::<NativeHandleType>();
    }

    #[test]
    fn each_type_of_a_handle_has_the_value_of_the_header_and_converts_back() {
        let pairs = [
            (NativeHandleType::VkInstance, 0x0003_0003),
            (NativeHandleType::VkPhysicalDevice, 0x0003_0002),
            (NativeHandleType::VkDevice, 0x0003_0001),
            (NativeHandleType::VkQueue, 0x0003_0004),
            (NativeHandleType::VkCommandBuffer, 0x0003_0005),
            (NativeHandleType::VkBuffer, 0x0003_0006),
            (NativeHandleType::VkImage, 0x0003_0007),
            (NativeHandleType::VkAccelerationStructureKhr, 0x0003_0009),
            (NativeHandleType::D3d12Device, 0x0002_0001),
            (NativeHandleType::D3d12CommandQueue, 0x0002_0002),
            (NativeHandleType::D3d12GraphicsCommandList, 0x0002_0003),
            (NativeHandleType::D3d12Resource, 0x0002_0004),
            (NativeHandleType::D3d12DeviceAddress, 0x0002_0009),
            (NativeHandleType::CuDevice, 0x0005_0001),
            (NativeHandleType::CuContext, 0x0005_0009),
            (NativeHandleType::CuStream, 0x0005_0003),
            (NativeHandleType::CuDeviceptr, 0x0005_0002),
            (NativeHandleType::CuArray, 0x0005_0005),
            (NativeHandleType::CuMipmappedArray, 0x0005_0006),
            (NativeHandleType::OptixDeviceContext, 0x0006_0001),
            (NativeHandleType::OptixTraversableHandle, 0x0006_0002),
        ];
        for (kind, value) in pairs {
            let handle = NativeHandle::new(kind, 7);
            assert_eq!(handle.to_raw().r#type.0, value, "{kind:?}");
            assert_eq!(handle.to_raw().value, 7);
            assert_eq!(
                NativeHandle::from_raw(handle.to_raw()).expect("the type is known"),
                handle
            );
        }
    }

    #[test]
    fn a_handle_of_a_type_that_the_crate_does_not_know_is_unrecognized() {
        for kind in [
            RawType::Undefined,
            RawType::FileDescriptor,
            RawType::MTLBuffer,
            RawType(0x7fff_0000),
        ] {
            let error = read_native("Test::handle", |out| {
                // SAFETY: `read_native` passes a live out-pointer.
                unsafe { out.write(raw(kind, 1)) };
                SlangResult::SLANG_OK
            })
            .expect_err("the type is not known");
            assert_eq!(error.kind(), ErrorKind::Unrecognized, "{kind:?}");
            assert_eq!(error.operation(), Operation::GetNativeHandle);
        }
    }

    #[test]
    fn a_failed_call_gives_its_error_and_no_handle() {
        let error = read_native("Test::handle", |_out| SlangResult::SLANG_E_NOT_AVAILABLE)
            .expect_err("the call fails");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        let error = read_handle(Operation::ExportSharedHandle, "Test::shared", |_out| {
            SlangResult::SLANG_FAIL
        })
        .expect_err("the call fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::ExportSharedHandle);
    }

    #[test]
    fn the_handles_of_a_device_leave_out_the_undefined_ones_and_keep_their_order() {
        let handles = defined_handles(slang_rhi_sys::DeviceNativeHandles {
            handles: [
                raw(RawType::CUdevice, 0),
                raw(RawType::Undefined, 0),
                raw(RawType::CUcontext, 9),
            ],
        })
        .expect("the types are known");
        assert_eq!(
            handles,
            [
                NativeHandle::new(NativeHandleType::CuDevice, 0),
                NativeHandle::new(NativeHandleType::CuContext, 9),
            ]
        );
    }

    #[test]
    fn only_a_shared_object_of_a_graphics_api_is_exportable() {
        for device_type in [DeviceType::Vulkan, DeviceType::D3d12] {
            check_shares_memory(device_type, Operation::CreateBuffer).expect("it shares memory");
            check_exportable(device_type, true, "the buffer").expect("it is exportable");
            let error = check_exportable(device_type, false, "the texture").expect_err("no use");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::ExportSharedHandle);
            assert!(
                error
                    .to_string()
                    .ends_with("the texture does not have the use SHARED"),
                "{error}"
            );
        }
        for device_type in [DeviceType::Cuda, DeviceType::Cpu] {
            let error = check_shares_memory(device_type, Operation::CreateTexture)
                .expect_err("it shares no memory");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), Operation::CreateTexture);
            for shared in [true, false] {
                let error = check_exportable(device_type, shared, "the buffer")
                    .expect_err("it shares no memory");
                assert_eq!(error.kind(), ErrorKind::Unsupported);
            }
        }
    }

    #[test]
    fn check_import_takes_the_buffer_type_of_each_device_and_refuses_every_other_handle() {
        let desc = BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS);
        let pairs = [
            (DeviceType::Vulkan, NativeHandleType::VkBuffer),
            (DeviceType::D3d12, NativeHandleType::D3d12Resource),
            (DeviceType::Cuda, NativeHandleType::CuDeviceptr),
        ];
        for (device_type, kind) in pairs {
            check_import(device_type, NativeHandle::new(kind, 64), &desc).expect("it fits");
            let refused = [
                (NativeHandle::new(kind, 0), desc),
                (NativeHandle::new(NativeHandleType::VkImage, 64), desc),
                (
                    NativeHandle::new(kind, 64),
                    BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS | BufferUsage::SHARED),
                ),
                (
                    NativeHandle::new(kind, 64),
                    BufferDesc::new(16, BufferUsage::SHADER_RESOURCE)
                        .with_memory_type(MemoryType::Upload),
                ),
            ];
            for (handle, desc) in refused {
                let error = check_import(device_type, handle, &desc).expect_err("it is refused");
                assert_eq!(
                    error.kind(),
                    ErrorKind::InvalidArgument,
                    "{handle:?} {desc:?}"
                );
                assert_eq!(error.operation(), Operation::CreateBufferFromNativeHandle);
            }
        }
        let handle = NativeHandle::new(NativeHandleType::CuDeviceptr, 64);
        let error = check_import(DeviceType::Cpu, handle, &desc).expect_err("the CPU has none");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }

    #[cfg(unix)]
    #[test]
    fn an_export_is_a_duplicate_that_outlives_the_handle_that_slang_rhi_keeps() {
        let (kept, mut peer) = UnixStream::pair().expect("the system creates a pair of sockets");
        let descriptor = kept.as_raw_fd();
        let handle = raw(
            RawType::FileDescriptor,
            u64::try_from(descriptor).expect("a descriptor is not negative"),
        );
        // SAFETY: `kept` holds the descriptor open during both calls.
        let first = unsafe { duplicate(handle) }.expect("the system duplicates it");
        // SAFETY: `kept` holds the descriptor open during both calls.
        let second = unsafe { duplicate(handle) }.expect("the system duplicates it again");
        assert_ne!(first.as_raw_fd(), descriptor);
        assert_ne!(second.as_raw_fd(), descriptor);
        assert_ne!(first.as_raw_fd(), second.as_raw_fd());
        drop(kept);
        drop(first);
        // SAFETY: `into_raw_fd` leaves the descriptor of a socket open, and
        // the new value is its only owner.
        let mut second = unsafe { UnixStream::from_raw_fd(second.into_raw_fd()) };
        second
            .write_all(b"open")
            .expect("the duplicate is still open");
        drop(second);
        let mut received = Vec::new();
        peer.read_to_end(&mut received)
            .expect("every other end is closed");
        assert_eq!(received, b"open");
    }

    #[cfg(unix)]
    #[test]
    fn a_shared_handle_that_is_no_file_descriptor_is_unrecognized() {
        for handle in [
            raw(RawType::Win32, 3),
            raw(RawType::Undefined, 0),
            raw(RawType::FileDescriptor, u64::MAX),
        ] {
            // SAFETY: no handle here is of the type of a file descriptor with
            // a value that a file descriptor can have.
            let error = unsafe { duplicate(handle) }.expect_err("it is no file descriptor");
            assert_eq!(error.kind(), ErrorKind::Unrecognized, "{handle:?}");
            assert_eq!(error.operation(), Operation::ExportSharedHandle);
        }
    }
}
