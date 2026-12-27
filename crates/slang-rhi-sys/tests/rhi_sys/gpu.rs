use std::ffi::{CStr, c_void};
use std::io::Write as _;
use std::ptr;

use slang_compiler_sys::ISlangBlob;
use slang_rhi_sys::{
    Binding, Binding_anon0, BindingType, BufferDesc, BufferRange, BufferUsage, Extent3D, Format,
    IAdapter, IBuffer, ICommandEncoder, ICommandQueue, IComputePassEncoder, IDevice, IRHI,
    IResource, IShaderObject, ITexture, MemoryType, Offset3D, ResourceState, ShaderOffset,
    StructType, SubmitDesc, SubresourceData, SubresourceLayout, SubresourceRange, TextureDesc,
    TextureType, TextureUsage, kInvalidCUDAStream, rhiGetInstance,
};

use common::{
    API, DEVICE_TYPE, Device, assert_ok, command_encoder, compute_pipeline, create_buffer,
    open_device, queue, release_blob, submit_and_wait,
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

/// Returns the texels of one mip level of one layer of `texture`, a live
/// texture of `R8Uint`, row by row without padding.
fn read_level(device: &Device, texture: *mut ITexture, (mip, layer): (u32, u32)) -> Vec<u8> {
    let mut blob: *mut ISlangBlob = ptr::null_mut();
    let mut layout = SubresourceLayout {
        size: Extent3D {
            width: 0,
            height: 0,
            depth: 0,
        },
        colPitch: 0,
        rowPitch: 0,
        slicePitch: 0,
        sizeInBytes: 0,
        blockWidth: 0,
        blockHeight: 0,
        rowCount: 0,
    };
    // SAFETY: `device.device` and `texture` are live, the texture has the mip
    // level and the layer, and `blob` and `layout` are live out-pointers, of
    // which the first receives a blob with one reference.
    let result = unsafe {
        IDevice::readTexture_blob(
            device.device,
            texture,
            layer,
            mip,
            &raw mut blob,
            &raw mut layout,
        )
    };
    assert_ok(result, "readTexture_blob", ptr::null_mut());
    assert!(!blob.is_null());
    // SAFETY: `blob` is the live blob that the call returned.
    let pointer = unsafe { ISlangBlob::getBufferPointer(blob) };
    // SAFETY: `blob` is the live blob that the call returned.
    let size = unsafe { ISlangBlob::getBufferSize(blob) };
    assert!(!pointer.is_null());
    // SAFETY: `pointer` is non-null and points to the `size` bytes that the
    // blob owns, which stay valid until the blob is released below.
    let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) };
    let width = usize::try_from(layout.size.width).unwrap_or(0);
    let texels = bytes
        .chunks(layout.rowPitch)
        .take(layout.rowCount)
        .flat_map(|row| row.iter().take(width).copied())
        .collect();
    release_blob(blob);
    texels
}

#[test]
fn an_upload_replaces_one_mip_level_of_one_layer_of_a_texture() {
    let device = open_device(ptr::null_mut());
    let initial: [Vec<u8>; 4] = [vec![1; 16], vec![2; 4], vec![3; 16], vec![4; 4]];
    let records: Vec<SubresourceData> = initial
        .iter()
        .zip([4, 2, 4, 2])
        .map(|(texels, row_pitch)| SubresourceData {
            data: texels.as_ptr().cast::<c_void>(),
            rowPitch: row_pitch,
            slicePitch: texels.len(),
        })
        .collect();
    let desc = TextureDesc {
        structType: StructType::TextureDesc,
        next: ptr::null(),
        r#type: TextureType::Texture2DArray,
        size: Extent3D {
            width: 4,
            height: 4,
            depth: 1,
        },
        arrayLength: 2,
        mipCount: 2,
        format: Format::R8Uint,
        sampleCount: 1,
        sampleQuality: 0,
        memoryType: MemoryType::DeviceLocal,
        usage: TextureUsage(
            TextureUsage::ShaderResource.0
                | TextureUsage::CopySource.0
                | TextureUsage::CopyDestination.0,
        ),
        defaultState: ResourceState::Undefined,
        optimalClearValue: ptr::null(),
        sampler: ptr::null_mut(),
        heap: ptr::null_mut(),
        heapOffset: 0,
        label: ptr::null(),
    };
    let mut texture: *mut ITexture = ptr::null_mut();
    // SAFETY: `device.device` is live, `desc` is a live descriptor, `records`
    // describes the four subresources of the texture, each with the size of its
    // mip level, whose texels slang-rhi copies before the call returns, and
    // `texture` is a live out-pointer that receives one reference.
    let result = unsafe {
        IDevice::createTexture(
            device.device,
            &raw const desc,
            records.as_ptr(),
            &raw mut texture,
        )
    };
    assert_ok(result, "createTexture", ptr::null_mut());
    assert!(!texture.is_null());

    let uploaded = [50_u8, 60, 70, 80];
    let range = SubresourceRange {
        layer: 1,
        layerCount: 1,
        mip: 1,
        mipCount: 1,
    };
    let offset = Offset3D::default();
    let extent = Extent3D {
        width: 2,
        height: 2,
        depth: 1,
    };
    let record = SubresourceData {
        data: uploaded.as_ptr().cast::<c_void>(),
        rowPitch: 2,
        slicePitch: 4,
    };
    let queue = queue(&device);
    let encoder = command_encoder(queue);
    // SAFETY: `encoder` is live with no open pass, and `texture` is a live
    // texture of its device with the use of a copy destination. The range names
    // one mip level of one layer that the texture has, the offset is its origin,
    // and the extent is its size. `record` holds the four texels, which
    // slang-rhi copies before the call returns.
    let result = unsafe {
        ICommandEncoder::uploadTextureData(
            encoder,
            texture,
            &raw const range,
            &raw const offset,
            &raw const extent,
            &raw const record,
            1,
        )
    };
    assert_ok(result, "uploadTextureData", ptr::null_mut());
    submit_and_wait(queue, encoder);

    let levels = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|level| read_level(&device, texture, level));
    assert_eq!(
        levels,
        [vec![1; 16], vec![2; 4], vec![3; 16], uploaded.to_vec()]
    );

    // SAFETY: `queue` holds the one reference that `getQueue` returned, and nothing uses it after this release.
    unsafe { ICommandQueue::release(queue) };
    // SAFETY: `texture` holds the one reference that `createTexture` returned, and nothing uses it after this release.
    unsafe { ITexture::release(texture) };
    device.release();
}
