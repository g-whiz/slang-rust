use std::ffi::{CStr, c_void};
use std::io::Write as _;
use std::ptr;

use slang_compiler_sys::ISlangBlob;
use slang_rhi_sys::{
    Binding, Binding_anon0, BindingType, BufferDesc, BufferRange, BufferUsage, IAdapter, IBuffer,
    ICommandEncoder, ICommandQueue, IComputePassEncoder, IDevice, IRHI, IResource, IShaderObject,
    MemoryType, ResourceState, ShaderOffset, SubmitDesc, kInvalidCUDAStream, rhiGetInstance,
};

use common::{
    API, DEVICE_TYPE, assert_ok, command_encoder, compute_pipeline, create_buffer, open_device,
    queue, submit_and_wait,
};

mod bindless;
mod common;
mod ray_query;

#[test]
#[expect(
    ffi_unwind_calls,
    reason = "the test calls the C function of slang-rhi directly, and an exception that escaped it would unwind into the test, which is defined and fails it"
)]
fn a_device_reads_back_a_buffer_through_both_overloads_of_read_buffer() {
    // SAFETY: `rhiGetInstance` takes no argument and returns the process-wide
    // instance, which it creates once under a mutex.
    let rhi: *mut IRHI = unsafe { rhiGetInstance() };
    assert!(!rhi.is_null());
    // SAFETY: `rhi` is the live instance. The adapter that it returns carries
    // no reference and stays valid until `rhiDestroyInstance`, which no test
    // calls.
    let adapter = unsafe { IRHI::getAdapter(rhi, DEVICE_TYPE, 0) };
    assert!(!adapter.is_null(), "slang-rhi finds no {API} adapter");
    // SAFETY: `adapter` is the live adapter above.
    let info = unsafe { IAdapter::getInfo(adapter) };
    assert!(!info.is_null());
    // SAFETY: `info` is non-null and points to the information of the
    // adapter, which lives as long as the adapter, and nothing writes to it.
    let info = unsafe { &*info };
    // SAFETY: slang-rhi fills `name` with a null-terminated string that fits
    // the array.
    let name = unsafe { CStr::from_ptr(info.name.as_ptr()) };
    let _ignored = writeln!(
        std::io::stderr(),
        "the test runs on the {API} adapter {}",
        name.to_string_lossy()
    );
    let device = open_device(adapter);

    let data: [u8; 16] = std::array::from_fn(|index| u8::try_from(index * 7 + 3).unwrap_or(0));
    let buffer = create_buffer(
        &device,
        &BufferDesc {
            size: 16,
            memoryType: MemoryType::DeviceLocal,
            usage: BufferUsage(
                BufferUsage::ShaderResource.0
                    | BufferUsage::CopySource.0
                    | BufferUsage::CopyDestination.0,
            ),
            ..BufferDesc::default()
        },
        Some(&data),
        "createBuffer",
    );

    let mut read = [0_u8; 16];
    // SAFETY: `device.device` and `buffer` are live, the range lies inside the
    // buffer, and `read` is a live buffer of the 16 bytes that the call
    // writes.
    let result = unsafe {
        IDevice::readBuffer(
            device.device,
            buffer,
            0,
            16,
            read.as_mut_ptr().cast::<c_void>(),
        )
    };
    assert_ok(result, "readBuffer", ptr::null_mut());
    assert_eq!(read, data);

    let mut blob: *mut ISlangBlob = ptr::null_mut();
    // SAFETY: `device.device` and `buffer` are live, the range lies inside the
    // buffer, and `blob` is a live out-pointer that receives a blob with one
    // reference.
    let result = unsafe { IDevice::readBuffer_blob(device.device, buffer, 0, 16, &raw mut blob) };
    assert_ok(result, "readBuffer_blob", ptr::null_mut());
    assert!(!blob.is_null());
    // SAFETY: `blob` is the live blob that the call returned.
    let pointer = unsafe { ISlangBlob::getBufferPointer(blob) };
    // SAFETY: `blob` is the live blob that the call returned.
    let size = unsafe { ISlangBlob::getBufferSize(blob) };
    assert_eq!(size, 16);
    assert!(!pointer.is_null());
    // SAFETY: `pointer` is non-null and points to the `size` bytes that the
    // blob owns, which stay valid until the blob is released below.
    let contents = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) };
    assert_eq!(contents, data);

    // SAFETY: `blob` holds the one reference that `readBuffer_blob`
    // returned, and nothing uses it after this release.
    unsafe { ISlangBlob::release(blob) };
    // SAFETY: `buffer` holds the one reference that `createBuffer` returned,
    // and nothing uses it after this release.
    unsafe { IBuffer::release(buffer) };
    device.release();
}

const KERNEL: &CStr = c"
RWStructuredBuffer<float> values;

[shader(\"compute\")]
[numthreads(4, 1, 1)]
void doubleAndAdd(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = values[thread.x] * 2.0f + 1.0f;
}
";

#[test]
fn a_device_dispatches_a_kernel_and_submits_it_with_the_default_submit_desc() {
    let device = open_device(ptr::null_mut());
    let _ignored = writeln!(
        std::io::stderr(),
        "the dispatch runs on the {API} adapter {}",
        device.adapter_name()
    );

    let initial: Vec<u8> = [0.0_f32, 1.0, 2.0, 3.0]
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect();
    let buffer = create_buffer(
        &device,
        &BufferDesc {
            size: 16,
            elementSize: 4,
            memoryType: MemoryType::DeviceLocal,
            usage: BufferUsage(
                BufferUsage::ShaderResource.0
                    | BufferUsage::UnorderedAccess.0
                    | BufferUsage::CopySource.0
                    | BufferUsage::CopyDestination.0,
            ),
            defaultState: ResourceState::UnorderedAccess,
            ..BufferDesc::default()
        },
        Some(&initial),
        "createBuffer",
    );
    let kernel = compute_pipeline(
        &device,
        c"dispatch",
        c"dispatch.slang",
        KERNEL,
        c"doubleAndAdd",
    );
    let queue = queue(&device);
    let encoder = command_encoder(queue);
    // SAFETY: `encoder` is live and records no other pass. The pass belongs
    // to the encoder, so the test does not release it.
    let pass: *mut IComputePassEncoder = unsafe { ICommandEncoder::beginComputePass(encoder) };
    assert!(!pass.is_null());
    // SAFETY: `pass` and the pipeline are live. The root object belongs to
    // the pass, so the test does not release it.
    let root: *mut IShaderObject =
        unsafe { IComputePassEncoder::bindPipeline(pass, kernel.pipeline) };
    assert!(!root.is_null());
    let binding = Binding {
        r#type: BindingType::Buffer,
        resource: buffer.cast::<IResource>(),
        resource2: ptr::null_mut(),
        anon0: Binding_anon0 {
            bufferRange: BufferRange {
                offset: 0,
                size: u64::MAX,
            },
        },
    };
    let offset = ShaderOffset::default();
    // SAFETY: `root` is live, the offset names the first and only parameter
    // of the kernel, and `binding` names the live buffer, whose interface
    // derives from the resource interface with it as its first base.
    // slang-rhi copies the binding and adds its own reference to the buffer.
    let result = unsafe { IShaderObject::setBinding(root, &raw const offset, &raw const binding) };
    assert_ok(result, "setBinding", ptr::null_mut());
    // SAFETY: `pass` is live with its pipeline and root object bound.
    unsafe { IComputePassEncoder::dispatchCompute(pass, 1, 1, 1) };
    // SAFETY: `pass` is live and nothing uses it after it ends.
    unsafe { IComputePassEncoder::end(pass) };
    assert_eq!(SubmitDesc::default().cudaStream, kInvalidCUDAStream);
    submit_and_wait(queue, encoder);

    let mut read = [0.0_f32; 4];
    // SAFETY: `device.device` and `buffer` are live, the range is the whole
    // buffer, and `read` is a live buffer of the 16 bytes that the call
    // writes.
    let result = unsafe {
        IDevice::readBuffer(
            device.device,
            buffer,
            0,
            16,
            read.as_mut_ptr().cast::<c_void>(),
        )
    };
    assert_ok(result, "readBuffer", ptr::null_mut());
    assert_eq!(read, [1.0, 3.0, 5.0, 7.0]);

    // SAFETY: `queue` holds the one reference that `getQueue` returned, and nothing uses it after this release.
    unsafe { ICommandQueue::release(queue) };
    kernel.release();
    // SAFETY: `buffer` holds the one reference that `createBuffer` returned, and nothing uses it after this release.
    unsafe { IBuffer::release(buffer) };
    device.release();
}
