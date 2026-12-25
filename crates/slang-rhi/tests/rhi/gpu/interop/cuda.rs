//! The tests that share memory between a Vulkan and a CUDA device on one
//! NVIDIA graphics processor.
//!
//! Each test takes its CUDA device through `cuda_device`, so it skips with
//! one line without a CUDA adapter, and fails instead when
//! `SLANG_RUST_REQUIRE_CUDA` is `1`. The tests of shared memory do the same
//! when Vulkan does not list the processor of the CUDA device.

use std::ffi::{c_int, c_uint, c_void};
use std::os::fd::{AsRawFd as _, IntoRawFd as _};

use slang_rhi::{
    BufferDesc, BufferUsage, Device, DeviceType, ErrorKind, NativeHandle, NativeHandleType,
    Operation, SharedHandle, TextureUsage,
};

use super::library::{Library, pointer};
use super::{assert_handle, assert_import_refused, assert_shares_nothing, scale, texture_desc};
use crate::common::{
    Messages, REQUIRE_CUDA, bytes, cuda_device, float_buffer, float_buffer_with, floats,
    options_for, read, record, skip_or_fail,
};

/// The value `CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD`.
const OPAQUE_FD: c_uint = 1;

/// The record `CUDA_EXTERNAL_MEMORY_HANDLE_DESC` for a file descriptor.
#[repr(C)]
struct HandleDesc {
    kind: c_uint,
    descriptor: Descriptor,
    size: u64,
    flags: c_uint,
    reserved: [c_uint; 16],
}

/// The union of `CUDA_EXTERNAL_MEMORY_HANDLE_DESC`, which is as large as its
/// largest member, two pointers.
#[repr(C, align(8))]
struct Descriptor {
    fd: c_int,
    rest: [c_int; 3],
}

/// The record `CUDA_EXTERNAL_MEMORY_BUFFER_DESC`.
#[repr(C)]
struct MappedDesc {
    offset: u64,
    size: u64,
    flags: c_uint,
    reserved: [c_uint; 16],
}

const _: () = {
    assert!(size_of::<HandleDesc>() == 104);
    assert!(std::mem::offset_of!(HandleDesc, descriptor) == 8);
    assert!(std::mem::offset_of!(HandleDesc, size) == 24);
    assert!(size_of::<MappedDesc>() == 88);
};

/// The functions of the driver API of CUDA that the tests call, with the
/// context of a CUDA device of slang-rhi, which is current during each call.
struct Driver {
    context: *mut c_void,
    push: unsafe extern "C" fn(*mut c_void) -> c_int,
    pop: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
    import: unsafe extern "C" fn(*mut *mut c_void, *const HandleDesc) -> c_int,
    map: unsafe extern "C" fn(*mut u64, *mut c_void, *const MappedDesc) -> c_int,
    free: unsafe extern "C" fn(u64) -> c_int,
    destroy: unsafe extern "C" fn(*mut c_void) -> c_int,
    read: unsafe extern "C" fn(*mut c_void, u64, usize) -> c_int,
    write: unsafe extern "C" fn(u64, *const c_void, usize) -> c_int,
}

impl Driver {
    fn new(device: &Device) -> Self {
        let context = device
            .native_handles()
            .expect("slang-rhi returns the handles")
            .into_iter()
            .find(|handle| handle.kind() == NativeHandleType::CuContext)
            .expect("a CUDA device has a context");
        let library = Library::open(c"libcuda.so.1").expect("the NVIDIA driver has the library");
        Self {
            context: pointer(context.value()),
            // SAFETY: the field has the signature that `cuda.h` declares.
            push: unsafe { library.function(c"cuCtxPushCurrent_v2") },
            // SAFETY: the field has the signature that `cuda.h` declares.
            pop: unsafe { library.function(c"cuCtxPopCurrent_v2") },
            // SAFETY: the field has the signature that `cuda.h` declares.
            import: unsafe { library.function(c"cuImportExternalMemory") },
            // SAFETY: the field has the signature that `cuda.h` declares.
            map: unsafe { library.function(c"cuExternalMemoryGetMappedBuffer") },
            // SAFETY: the field has the signature that `cuda.h` declares.
            free: unsafe { library.function(c"cuMemFree_v2") },
            // SAFETY: the field has the signature that `cuda.h` declares.
            destroy: unsafe { library.function(c"cuDestroyExternalMemory") },
            // SAFETY: the field has the signature that `cuda.h` declares.
            read: unsafe { library.function(c"cuMemcpyDtoH_v2") },
            // SAFETY: the field has the signature that `cuda.h` declares.
            write: unsafe { library.function(c"cuMemcpyHtoD_v2") },
        }
    }

    /// Runs `call` with the context current and checks its result.
    fn call(&self, what: &str, call: impl FnOnce() -> c_int) {
        // SAFETY: `context` is the live context of the device of the test.
        let pushed = unsafe { (self.push)(self.context) };
        assert_eq!(pushed, 0, "cuCtxPushCurrent");
        let result = call();
        let mut context = std::ptr::null_mut();
        // SAFETY: `context` is a live out-pointer, and the call above pushed
        // the context on this thread.
        let popped = unsafe { (self.pop)(&raw mut context) };
        assert_eq!(popped, 0, "cuCtxPopCurrent");
        assert_eq!(result, 0, "{what}");
    }

    /// Imports the memory of `handle`, which has `size` bytes.
    fn import(&self, handle: SharedHandle, size: u64) -> Imported<'_> {
        let desc = HandleDesc {
            kind: OPAQUE_FD,
            descriptor: Descriptor {
                fd: handle.as_raw_fd(),
                rest: [0; 3],
            },
            size,
            flags: 0,
            reserved: [0; 16],
        };
        let mut memory = std::ptr::null_mut();
        self.call("cuImportExternalMemory", || {
            // SAFETY: `memory` is a live out-pointer, and `desc` is a live
            // record that names an open file descriptor of Vulkan memory.
            unsafe { (self.import)(&raw mut memory, &raw const desc) }
        });
        let _owned_by_cuda = handle.into_raw_fd();
        Imported {
            driver: self,
            memory,
            mapped: Vec::new(),
        }
    }
}

/// Memory of another API that CUDA imported, which the drop releases.
struct Imported<'d> {
    driver: &'d Driver,
    memory: *mut c_void,
    mapped: Vec<u64>,
}

impl Imported<'_> {
    /// Returns the address of the first `size` bytes of the memory.
    fn map(&mut self, size: u64) -> u64 {
        let desc = MappedDesc {
            offset: 0,
            size,
            flags: 0,
            reserved: [0; 16],
        };
        let mut address = 0;
        self.driver.call("cuExternalMemoryGetMappedBuffer", || {
            // SAFETY: `address` is a live out-pointer, `memory` is the live
            // import, and `desc` is a live record.
            unsafe { (self.driver.map)(&raw mut address, self.memory, &raw const desc) }
        });
        self.mapped.push(address);
        address
    }
}

impl Drop for Imported<'_> {
    fn drop(&mut self) {
        for &address in &self.mapped {
            self.driver.call("cuMemFree", || {
                // SAFETY: `address` is a live mapping of the import, which is
                // freed once, and each test drops the buffers over it first.
                unsafe { (self.driver.free)(address) }
            });
        }
        self.driver.call("cuDestroyExternalMemory", || {
            // SAFETY: `memory` is the live import, which is released once,
            // after every mapping of it was freed.
            unsafe { (self.driver.destroy)(self.memory) }
        });
    }
}

/// Opens the Vulkan device of the processor of `cuda` for the test `test`, or
/// skips the test when Vulkan does not list that processor.
fn vulkan_device(test: &str, cuda: &Device) -> Option<(Device, Messages)> {
    let name = cuda.info().adapter_name();
    let adapter = slang_rhi::adapters(DeviceType::Vulkan)
        .expect("slang-rhi lists the adapters")
        .into_iter()
        .find(|adapter| adapter.name() == name);
    let Some(adapter) = adapter else {
        let line = format!("slang-rhi CUDA test skipped: {test} found no Vulkan adapter {name}");
        skip_or_fail(&line, REQUIRE_CUDA);
        return None;
    };
    let (options, messages) = options_for(DeviceType::Vulkan, false);
    let device = Device::new(&options.with_adapter(&adapter)).expect("slang-rhi opens a device");
    Some((device, messages))
}

#[test]
fn vulkan_and_cuda_read_and_write_the_memory_of_one_shared_buffer() {
    const TEST: &str =
        "gpu::interop::cuda::vulkan_and_cuda_read_and_write_the_memory_of_one_shared_buffer";
    let Some((cuda, cuda_messages)) = cuda_device(TEST) else {
        return;
    };
    let Some((vulkan, vulkan_messages)) = vulkan_device(TEST, &cuda) else {
        return;
    };
    let shared = float_buffer_with(&vulkan, &[1.0, 2.0, 3.0, 4.0], BufferUsage::SHARED);
    scale(&vulkan, &shared, 10.0);

    let driver = Driver::new(&cuda);
    let handle = shared.export_shared_handle().expect("the driver exports");
    let mut imported = driver.import(handle, shared.size());
    let address = imported.map(shared.size());
    let mut seen = [0_u8; 16];
    driver.call("cuMemcpyDtoH", || {
        // SAFETY: `seen` holds 16 writable bytes, and `address` is the start
        // of 16 mapped bytes, which no device uses at this point.
        unsafe { (driver.read)(seen.as_mut_ptr().cast(), address, seen.len()) }
    });
    assert_eq!(floats(&seen), [10.0, 20.0, 30.0, 40.0]);

    let written = bytes(&[5.0, 6.0, 7.0, 8.0]);
    driver.call("cuMemcpyHtoD", || {
        // SAFETY: `written` holds 16 bytes, and `address` is the start of 16
        // mapped bytes, which no device uses at this point.
        unsafe { (driver.write)(address, written.as_ptr().cast(), written.len()) }
    });
    assert_eq!(read(&vulkan, &shared), [5.0, 6.0, 7.0, 8.0]);

    let desc = BufferDesc::new(
        shared.size(),
        BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE,
    )
    .with_element_size(4);
    let handle = NativeHandle::new(NativeHandleType::CuDeviceptr, address);
    // SAFETY: `address` is the start of 16 mapped bytes in the context of
    // `cuda`, which stay mapped until `imported` is dropped after the buffer
    // and its commands, and the Vulkan device is idle while CUDA uses them.
    let buffer = unsafe { cuda.create_buffer_from_native_handle(handle, &desc) }
        .expect("slang-rhi creates the buffer");
    assert_eq!(buffer.native_handle().ok(), Some(handle));
    scale(&cuda, &buffer, 2.0);
    assert_eq!(read(&cuda, &buffer), [10.0, 12.0, 14.0, 16.0]);
    assert_eq!(read(&vulkan, &shared), [10.0, 12.0, 14.0, 16.0]);
    drop(buffer);
    cuda.queue()
        .expect("the device has a queue")
        .wait_on_host()
        .expect("the queue finishes the work");
    drop(imported);

    scale(&vulkan, &shared, 0.5);
    assert_eq!(read(&vulkan, &shared), [5.0, 6.0, 7.0, 8.0]);
    assert_eq!(cuda_messages.errors(), []);
    assert_eq!(vulkan_messages.errors(), []);
}

#[test]
fn cuda_imports_a_shared_texture_with_its_allocation_size_and_keeps_the_memory() {
    const TEST: &str = "gpu::interop::cuda::cuda_imports_a_shared_texture_with_its_allocation_size_and_keeps_the_memory";
    let Some((cuda, cuda_messages)) = cuda_device(TEST) else {
        return;
    };
    let Some((vulkan, vulkan_messages)) = vulkan_device(TEST, &cuda) else {
        return;
    };
    let texture = vulkan
        .create_texture(
            &texture_desc(TextureUsage::RENDER_TARGET | TextureUsage::SHARED),
            None,
        )
        .expect("slang-rhi creates the texture");
    let size = texture.allocation_size().expect("slang-rhi has the size");
    let handle = texture.export_shared_handle().expect("the driver exports");
    let driver = Driver::new(&cuda);
    let mut imported = driver.import(handle, size);
    drop(texture);
    drop(vulkan);
    let last = imported.map(size) + size - 4;
    let written = [7_u8, 11, 13, 17];
    driver.call("cuMemcpyHtoD", || {
        // SAFETY: `last` is the start of the last 4 mapped bytes, which only
        // this test uses, and `written` holds 4 bytes.
        unsafe { (driver.write)(last, written.as_ptr().cast(), written.len()) }
    });
    let mut seen = [0_u8; 4];
    driver.call("cuMemcpyDtoH", || {
        // SAFETY: `last` is the start of the last 4 mapped bytes, which only
        // this test uses, and `seen` holds 4 writable bytes.
        unsafe { (driver.read)(seen.as_mut_ptr().cast(), last, seen.len()) }
    });
    assert_eq!(seen, written);
    drop(imported);
    assert_eq!(cuda_messages.errors(), []);
    assert_eq!(vulkan_messages.errors(), []);
}

#[test]
fn a_cuda_device_returns_its_handles_and_shares_no_memory() {
    let Some((device, messages)) =
        cuda_device("gpu::interop::cuda::a_cuda_device_returns_its_handles_and_shares_no_memory")
    else {
        return;
    };
    let kinds: Vec<NativeHandleType> = device
        .native_handles()
        .expect("slang-rhi returns the handles")
        .iter()
        .map(|handle| handle.kind())
        .collect();
    let expected: &[NativeHandleType] = if cfg!(feature = "optix") {
        &[
            NativeHandleType::CuDevice,
            NativeHandleType::OptixDeviceContext,
            NativeHandleType::CuContext,
        ]
    } else {
        &[NativeHandleType::CuDevice, NativeHandleType::CuContext]
    };
    assert_eq!(kinds, expected);

    let queue = device.queue().expect("the device has a queue");
    let stream = queue.native_handle().expect("the queue has a stream");
    assert_eq!(stream.kind(), NativeHandleType::CuStream);
    let error = record(&queue, |_encoder| {})
        .native_handle()
        .expect_err("CUDA has no command buffers");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::GetNativeHandle);

    let buffer = float_buffer(&device, &[0.0]);
    assert_handle(buffer.native_handle(), NativeHandleType::CuDeviceptr);
    let texture = device
        .create_texture(&texture_desc(TextureUsage::SHADER_RESOURCE), None)
        .expect("slang-rhi creates the texture");
    let handle = texture.native_handle().expect("the texture has an array");
    assert!(
        matches!(
            handle.kind(),
            NativeHandleType::CuArray | NativeHandleType::CuMipmappedArray
        ),
        "{handle:?}"
    );
    assert_ne!(handle.value(), 0);

    assert_shares_nothing(&device);
    let error = device
        .create_texture(
            &texture_desc(TextureUsage::SHADER_RESOURCE | TextureUsage::SHARED),
            None,
        )
        .expect_err("the device shares no memory");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    let error = texture
        .export_shared_handle()
        .expect_err("the device exports no memory");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_import_refused(
        &device,
        NativeHandle::new(NativeHandleType::VkBuffer, 64),
        &BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS),
        ErrorKind::InvalidArgument,
    );
    assert_eq!(messages.errors(), []);
}
