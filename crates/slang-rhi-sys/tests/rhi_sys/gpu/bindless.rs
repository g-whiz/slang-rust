use std::ffi::{CStr, c_void};
use std::ptr;

use slang_rhi_sys::{
    Binding, Binding_anon0, BindingType, BufferDesc, BufferRange, BufferUsage, DescriptorHandle,
    DescriptorHandleAccess, DescriptorHandleType, Extent3D, Format, IBuffer, ICommandEncoder,
    ICommandQueue, IComputePassEncoder, IDevice, IResource, IShaderObject, ITexture, ITextureView,
    MemoryType, ResourceState, ShaderOffset, StructType, SubresourceData, SubresourceRange,
    TextureDesc, TextureType, TextureUsage,
};

use super::common::{
    Device, assert_ok, bindless_device, command_encoder, compute_pipeline, create_buffer, queue,
    submit_and_wait,
};

const KERNEL: &CStr = c"
uniform DescriptorHandle<StructuredBuffer<float>> values;
uniform DescriptorHandle<Texture2D<float>> image;
RWStructuredBuffer<float> results;

[shader(\"compute\")]
[numthreads(1, 1, 1)]
void readHandles()
{
    uint count;
    uint stride;
    values.GetDimensions(count, stride);
    results[0] = float(count);
    results[1] = values[0];
    results[2] = values[3];
    results[3] = image.Load(int3(0, 0, 0));
    results[4] = image.Load(int3(1, 1, 0));
    results[5] = image.Load(int3(0, 0, 1));
}
";

const VALUE_COUNT: u16 = 128;
const RANGE_OFFSET: u64 = 256;
const RANGE_SIZE: u64 = 16;

fn bytes_of_f32(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_ne_bytes).collect()
}

fn create_texture(device: &Device) -> *mut ITexture {
    let first_mip = [10.0_f32, 11.0, 12.0, 13.0];
    let second_mip = [20.0_f32];
    let data = [
        SubresourceData {
            data: first_mip.as_ptr().cast::<c_void>(),
            rowPitch: 8,
            slicePitch: 16,
        },
        SubresourceData {
            data: second_mip.as_ptr().cast::<c_void>(),
            rowPitch: 4,
            slicePitch: 4,
        },
    ];
    let desc = TextureDesc {
        structType: StructType::TextureDesc,
        next: ptr::null(),
        r#type: TextureType::Texture2D,
        size: Extent3D {
            width: 2,
            height: 2,
            depth: 1,
        },
        arrayLength: 1,
        mipCount: 2,
        format: Format::R32Float,
        sampleCount: 1,
        sampleQuality: 0,
        memoryType: MemoryType::DeviceLocal,
        usage: TextureUsage(
            TextureUsage::ShaderResource.0
                | TextureUsage::CopySource.0
                | TextureUsage::CopyDestination.0,
        ),
        defaultState: ResourceState::CopySource,
        optimalClearValue: ptr::null(),
        sampler: ptr::null_mut(),
        heap: ptr::null_mut(),
        heapOffset: 0,
        label: ptr::null(),
    };
    let mut texture: *mut ITexture = ptr::null_mut();
    // SAFETY: `device.device` is live, `desc` is a live descriptor with every
    // field at a value of the header, `data` holds one entry for each of the
    // two mip levels, whose texels slang-rhi copies before the call returns,
    // and `texture` is a live out-pointer that receives one reference.
    let result = unsafe {
        IDevice::createTexture(
            device.device,
            &raw const desc,
            data.as_ptr(),
            &raw mut texture,
        )
    };
    assert_ok(result, "createTexture", ptr::null_mut());
    assert!(!texture.is_null());
    texture
}

fn set_handle(root: *mut IShaderObject, uniform_offset: u32, handle: &DescriptorHandle) {
    let offset = ShaderOffset {
        uniformOffset: uniform_offset,
        ..ShaderOffset::default()
    };
    // SAFETY: `root` is live, the offset names a descriptor handle of 8 bytes
    // in the uniform data of the kernel, and slang-rhi copies `handle` during
    // the call.
    let result = unsafe { IShaderObject::setDescriptorHandle(root, &raw const offset, handle) };
    assert_ok(result, "setDescriptorHandle", ptr::null_mut());
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the test walks the whole path of two descriptor handles through the raw bindings in the order that a caller follows"
)]
fn a_kernel_reads_a_buffer_range_and_a_texture_through_the_wrapped_handle_and_state() {
    let Some(device) = bindless_device(
        "a_kernel_reads_a_buffer_range_and_a_texture_through_the_wrapped_handle_and_state",
    ) else {
        return;
    };
    let queue = queue(&device);
    let values = create_buffer(
        &device,
        &BufferDesc {
            size: u64::from(VALUE_COUNT) * 4,
            elementSize: 4,
            memoryType: MemoryType::DeviceLocal,
            usage: BufferUsage(BufferUsage::ShaderResource.0 | BufferUsage::CopyDestination.0),
            defaultState: ResourceState::ShaderResource,
            ..BufferDesc::default()
        },
        Some(&bytes_of_f32((0..VALUE_COUNT).map(f32::from))),
        "the value buffer",
    );
    let range = BufferRange {
        offset: RANGE_OFFSET,
        size: RANGE_SIZE,
    };
    let mut buffer_handle = DescriptorHandle::default();
    // SAFETY: `values` is a live buffer that contains the range, whose offset
    // is a multiple of the element size and of the largest alignment of a
    // storage buffer that Vulkan allows, `range` is live during the call, and
    // `buffer_handle` is a live out-pointer.
    let result = unsafe {
        IBuffer::getDescriptorHandle(
            values,
            DescriptorHandleAccess::Read,
            Format::Undefined,
            &raw const range,
            &raw mut buffer_handle,
        )
    };
    assert_ok(result, "getDescriptorHandle of the buffer", ptr::null_mut());
    assert_eq!(buffer_handle.r#type, DescriptorHandleType::Buffer);

    let texture = create_texture(&device);
    let mut view: *mut ITextureView = ptr::null_mut();
    // SAFETY: `texture` is live and `view` is a live out-pointer that receives
    // one reference to the default view.
    let result = unsafe { ITexture::getDefaultView(texture, &raw mut view) };
    assert_ok(result, "getDefaultView", ptr::null_mut());
    let mut texture_handle = DescriptorHandle::default();
    // SAFETY: `view` is live and `texture_handle` is a live out-pointer.
    let result = unsafe {
        ITextureView::getDescriptorHandle(
            view,
            DescriptorHandleAccess::Read,
            &raw mut texture_handle,
        )
    };
    assert_ok(result, "getDescriptorHandle of the view", ptr::null_mut());
    assert_eq!(texture_handle.r#type, DescriptorHandleType::Texture);

    let results = create_buffer(
        &device,
        &BufferDesc {
            size: 24,
            elementSize: 4,
            memoryType: MemoryType::DeviceLocal,
            usage: BufferUsage(
                BufferUsage::UnorderedAccess.0
                    | BufferUsage::CopySource.0
                    | BufferUsage::CopyDestination.0,
            ),
            defaultState: ResourceState::UnorderedAccess,
            ..BufferDesc::default()
        },
        Some(&bytes_of_f32([0.0; 6])),
        "the result buffer",
    );
    let kernel = compute_pipeline(
        &device,
        c"bindless",
        c"bindless.slang",
        KERNEL,
        c"readHandles",
    );
    let encoder = command_encoder(queue);
    for mip in 0..2 {
        let subresources = SubresourceRange {
            layer: 0,
            layerCount: 1,
            mip,
            mipCount: 1,
        };
        // SAFETY: `encoder` is live and records no pass, `texture` is a live
        // texture of one layer and two mip levels, and `subresources` is live
        // during the call. The texture outlives the submission.
        unsafe {
            ICommandEncoder::setTextureState(
                encoder,
                texture,
                &raw const subresources,
                ResourceState::ShaderResource,
            );
        }
    }
    // SAFETY: `encoder` is live and records no other pass. The pass belongs
    // to the encoder, so it is not released.
    let pass: *mut IComputePassEncoder = unsafe { ICommandEncoder::beginComputePass(encoder) };
    assert!(!pass.is_null());
    // SAFETY: `pass` and the pipeline are live. The root object belongs to
    // the pass, so it is not released.
    let root: *mut IShaderObject =
        unsafe { IComputePassEncoder::bindPipeline(pass, kernel.pipeline) };
    assert!(!root.is_null());
    set_handle(root, 0, &buffer_handle);
    set_handle(root, 8, &texture_handle);
    let binding = Binding {
        r#type: BindingType::Buffer,
        resource: results.cast::<IResource>(),
        resource2: ptr::null_mut(),
        anon0: Binding_anon0 {
            bufferRange: BufferRange {
                offset: 0,
                size: u64::MAX,
            },
        },
    };
    let offset = ShaderOffset::default();
    // SAFETY: `root` is live, the offset names the only bound resource of the
    // kernel, because a descriptor handle is uniform data, and `binding` names
    // the live buffer, which slang-rhi copies with its own reference.
    let result = unsafe { IShaderObject::setBinding(root, &raw const offset, &raw const binding) };
    assert_ok(result, "setBinding of the results", ptr::null_mut());
    // SAFETY: `pass` is live with its pipeline and root object bound, and the
    // buffer and the texture of both handles are live.
    unsafe { IComputePassEncoder::dispatchCompute(pass, 1, 1, 1) };
    // SAFETY: `pass` is live and nothing uses it after it ends.
    unsafe { IComputePassEncoder::end(pass) };
    submit_and_wait(queue, encoder);

    let mut read = [0.0_f32; 6];
    // SAFETY: `device.device` and `results` are live, the range is the whole
    // buffer, and `read` is a live buffer of the 24 bytes that the call
    // writes.
    let result = unsafe {
        IDevice::readBuffer(
            device.device,
            results,
            0,
            24,
            read.as_mut_ptr().cast::<c_void>(),
        )
    };
    assert_ok(result, "readBuffer", ptr::null_mut());
    assert_eq!(read, [4.0, 64.0, 67.0, 10.0, 13.0, 20.0]);

    kernel.release();
    // SAFETY: `results` holds the one reference that `createBuffer` returned, and nothing uses it after this release.
    unsafe { IBuffer::release(results) };
    // SAFETY: `view` holds the one reference that `getDefaultView` returned, the commands that read it have completed, and nothing uses it after this release.
    unsafe { ITextureView::release(view) };
    // SAFETY: `texture` holds the one reference that `createTexture` returned, the commands that read it have completed, and nothing uses it after this release.
    unsafe { ITexture::release(texture) };
    // SAFETY: `values` holds the one reference that `createBuffer` returned, the commands that read it have completed, and nothing uses it after this release.
    unsafe { IBuffer::release(values) };
    // SAFETY: `queue` holds the one reference that `getQueue` returned, and nothing uses it after this release.
    unsafe { ICommandQueue::release(queue) };
    device.release();
}
