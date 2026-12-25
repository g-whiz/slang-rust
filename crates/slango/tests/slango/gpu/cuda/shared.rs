use std::ffi::{CStr, c_char, c_int, c_uint, c_ulonglong, c_void};
use std::os::fd::{AsRawFd as _, IntoRawFd as _};
use std::ptr;

use slango::AdapterSelection;
use slango::rhi::slang_rhi::SharedHandle;

use crate::common::{cuda_adapter, device_on};
use crate::gpu::rhi::doubled_in_shared_memory;

const RTLD_NOW: c_int = 2;

/// `CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD` of the CUDA driver API.
const OPAQUE_FD: c_int = 1;

unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// `CUDA_EXTERNAL_MEMORY_HANDLE_DESC` of the CUDA driver API, whose handle is
/// a union of 16 bytes that starts with the file descriptor.
#[repr(C)]
struct HandleDesc {
    kind: c_int,
    handle: Handle,
    size: c_ulonglong,
    flags: c_uint,
    reserved: [c_uint; 16],
}

#[repr(C)]
union Handle {
    fd: c_int,
    pointers: [*const c_void; 2],
}

/// `CUDA_EXTERNAL_MEMORY_BUFFER_DESC` of the CUDA driver API.
#[repr(C)]
struct BufferDesc {
    offset: c_ulonglong,
    size: c_ulonglong,
    flags: c_uint,
    reserved: [c_uint; 16],
}

type Init = unsafe extern "C" fn(c_uint) -> c_int;
type DeviceGet = unsafe extern "C" fn(*mut c_int, c_int) -> c_int;
type ContextRetain = unsafe extern "C" fn(*mut *mut c_void, c_int) -> c_int;
type ContextSet = unsafe extern "C" fn(*mut c_void) -> c_int;
type Import = unsafe extern "C" fn(*mut *mut c_void, *const HandleDesc) -> c_int;
type Map = unsafe extern "C" fn(*mut c_ulonglong, *mut c_void, *const BufferDesc) -> c_int;
type Copy = unsafe extern "C" fn(*mut c_void, c_ulonglong, usize) -> c_int;
type Free = unsafe extern "C" fn(c_ulonglong) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void) -> c_int;

fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
    // SAFETY: `library` is a library that `dlopen` returned and that stays
    // loaded, and `name` ends with a NUL byte.
    let symbol = unsafe { dlsym(library, name.as_ptr()) };
    assert!(!symbol.is_null(), "the CUDA driver lacks {name:?}");
    symbol
}

/// Declares `$name` as the function `$symbol` of the CUDA driver, which has
/// the type `$kind`.
macro_rules! driver_function {
    ($library:expr, $name:ident, $symbol:literal, $kind:ty) => {
        let address = symbol($library, $symbol);
        // SAFETY: `address` is the function of that name of the CUDA driver,
        // whose header declares it with the signature of the type.
        let $name = unsafe { std::mem::transmute::<*mut c_void, $kind>(address) };
    };
}

/// Imports the memory of `size` bytes that `shared` names into CUDA device 0, and
/// returns its bytes.
fn read_through_cuda(shared: SharedHandle, size: usize) -> Vec<u8> {
    // SAFETY: the name ends with a NUL byte, and the CUDA driver allows a
    // program to load it at any time.
    let library = unsafe { dlopen(c"libcuda.so.1".as_ptr(), RTLD_NOW) };
    assert!(!library.is_null(), "the CUDA driver does not load");
    driver_function!(library, init, c"cuInit", Init);
    driver_function!(library, device_get, c"cuDeviceGet", DeviceGet);
    driver_function!(library, retain, c"cuDevicePrimaryCtxRetain", ContextRetain);
    driver_function!(library, set_context, c"cuCtxSetCurrent", ContextSet);
    driver_function!(library, import, c"cuImportExternalMemory", Import);
    driver_function!(library, map, c"cuExternalMemoryGetMappedBuffer", Map);
    driver_function!(library, copy, c"cuMemcpyDtoH_v2", Copy);
    driver_function!(library, free, c"cuMemFree_v2", Free);
    driver_function!(library, destroy, c"cuDestroyExternalMemory", Destroy);

    // SAFETY: the driver takes 0 as its only flags.
    assert_eq!(unsafe { init(0) }, 0, "cuInit");
    let mut device = 0;
    // SAFETY: the driver is initialized, and `device` is a live out-pointer.
    assert_eq!(unsafe { device_get(&raw mut device, 0) }, 0, "cuDeviceGet");
    let mut context = ptr::null_mut();
    // SAFETY: `device` is a device of the driver, and `context` is a live
    // out-pointer.
    let result = unsafe { retain(&raw mut context, device) };
    assert_eq!(result, 0, "cuDevicePrimaryCtxRetain");
    // SAFETY: `context` is retained and stays so until the process ends.
    assert_eq!(unsafe { set_context(context) }, 0, "cuCtxSetCurrent");

    let bytes = c_ulonglong::try_from(size).expect("the size fits");
    let mut handle = Handle {
        pointers: [ptr::null(); 2],
    };
    handle.fd = shared.as_raw_fd();
    let desc = HandleDesc {
        kind: OPAQUE_FD,
        handle,
        size: bytes,
        flags: 0,
        reserved: [0; 16],
    };
    let mut memory = ptr::null_mut();
    // SAFETY: a context is current, `desc` describes an open descriptor of
    // Vulkan memory of at least that size, which `shared` keeps open during
    // the call, and `memory` is a live out-pointer. The driver takes the
    // descriptor only when it succeeds, and `shared` closes it otherwise.
    let result = unsafe { import(&raw mut memory, &raw const desc) };
    assert_eq!(result, 0, "cuImportExternalMemory");
    let _taken_by_the_driver = shared.into_raw_fd();

    let desc = BufferDesc {
        offset: 0,
        size: bytes,
        flags: 0,
        reserved: [0; 16],
    };
    let mut address = 0;
    // SAFETY: `memory` is the imported memory, whose size the range does not
    // exceed, and `address` is a live out-pointer.
    let result = unsafe { map(&raw mut address, memory, &raw const desc) };
    assert_eq!(result, 0, "cuExternalMemoryGetMappedBuffer");

    let mut out = vec![0_u8; size];
    // SAFETY: `address` names `size` mapped bytes, which no device writes
    // during the call, and `out` has `size` writable bytes.
    let result = unsafe { copy(out.as_mut_ptr().cast(), address, size) };
    assert_eq!(result, 0, "cuMemcpyDtoH");
    // SAFETY: `address` is the mapping from above, which nothing uses again.
    assert_eq!(unsafe { free(address) }, 0, "cuMemFree");
    // SAFETY: `memory` has no mapping left, and nothing uses it again.
    let result = unsafe { destroy(memory) };
    assert_eq!(result, 0, "cuDestroyExternalMemory");
    out
}

#[test]
fn cuda_reads_what_a_kernel_on_vulkan_wrote_into_a_shared_buffer() -> slango::Result<()> {
    let Some(name) = cuda_adapter(
        "gpu::cuda::shared::cuda_reads_what_a_kernel_on_vulkan_wrote_into_a_shared_buffer",
    ) else {
        return Ok(());
    };
    let device = device_on(AdapterSelection::Name(name));
    let (shared, wrapped, doubled) = doubled_in_shared_memory(&device)?;
    let handle = shared
        .export_shared_handle()
        .expect("the memory of the buffer is exported");
    let bytes = read_through_cuda(handle, 1200);
    let expected: Vec<u8> = doubled
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    assert_eq!(bytes, expected);
    assert_eq!(wrapped.read()?, doubled);
    Ok(())
}
