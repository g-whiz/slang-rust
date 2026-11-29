use std::ffi::{CStr, c_void};
use std::ptr;

use slang_rhi_sys::{
    AccelerationStructureBuildDesc, AccelerationStructureBuildInput,
    AccelerationStructureBuildInput_anon0, AccelerationStructureBuildInputInstances,
    AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputType,
    AccelerationStructureDesc, AccelerationStructureGeometryFlags, AccelerationStructureHandle,
    AccelerationStructureKind, AccelerationStructureSizes, Binding, Binding_anon0, BindingType,
    BufferDesc, BufferOffsetPair, BufferRange, BufferUsage, Feature, Format,
    IAccelerationStructure, IBuffer, ICommandEncoder, ICommandQueue, IComputePassEncoder, IDevice,
    IResource, IShaderObject, MemoryType, ResourceState, ShaderOffset,
};

use super::common::{
    Device, assert_ok, command_encoder, compute_pipeline, create_buffer, queue, ray_tracing_device,
    submit_and_wait,
};

const INSTANCE_ID: u32 = 7;

const KERNEL: &CStr = c"
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;

[shader(\"compute\")]
[numthreads(1, 1, 1)]
void traceRays()
{
    RayDesc ray;
    ray.Origin = float3(0.25, 0.25, -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> hit;
    hit.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    while (hit.Proceed())
    {
    }
    if (hit.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
    {
        results[0] = hit.CommittedRayT();
        results[1] = float(hit.CommittedInstanceID());
    }
    else
    {
        results[0] = -1.0;
        results[1] = -1.0;
    }
    ray.Origin = float3(2.0, 2.0, -1.0);
    RayQuery<RAY_FLAG_NONE> miss;
    miss.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    while (miss.Proceed())
    {
    }
    results[2] = miss.CommittedStatus() == COMMITTED_NOTHING ? 1.0 : 0.0;
}
";

#[repr(C)]
struct Instance {
    transform: [[f32; 4]; 3],
    id_and_mask: u32,
    hit_group_and_flags: u32,
    acceleration_structure: AccelerationStructureHandle,
}

const _: () = assert!(size_of::<Instance>() == 64);

fn bytes_of_f32(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect()
}

fn build(
    device: &Device,
    queue: *mut ICommandQueue,
    input: &AccelerationStructureBuildInput,
    kind: AccelerationStructureKind,
) -> *mut IAccelerationStructure {
    let build_desc = AccelerationStructureBuildDesc {
        inputs: ptr::from_ref(input),
        inputCount: 1,
        ..AccelerationStructureBuildDesc::default()
    };
    let mut sizes = AccelerationStructureSizes::default();
    // SAFETY: `device.device` is live, `build_desc` names one live input
    // whose buffers are live, and `sizes` is a live out-pointer.
    let result = unsafe {
        IDevice::getAccelerationStructureSizes(device.device, &raw const build_desc, &raw mut sizes)
    };
    assert_ok(result, "getAccelerationStructureSizes", ptr::null_mut());
    assert!(sizes.accelerationStructureSize > 0);
    let scratch = create_buffer(
        device,
        &BufferDesc {
            size: sizes.scratchSize.max(1),
            memoryType: MemoryType::DeviceLocal,
            usage: BufferUsage::UnorderedAccess,
            defaultState: ResourceState::UnorderedAccess,
            ..BufferDesc::default()
        },
        None,
        "the scratch buffer",
    );
    let structure_desc = AccelerationStructureDesc {
        kind,
        size: sizes.accelerationStructureSize,
        ..AccelerationStructureDesc::default()
    };
    let mut structure: *mut IAccelerationStructure = ptr::null_mut();
    // SAFETY: `device.device` is live, `structure_desc` is a live
    // descriptor, and `structure` is a live out-pointer that receives one
    // reference.
    let result = unsafe {
        IDevice::createAccelerationStructure(
            device.device,
            &raw const structure_desc,
            &raw mut structure,
        )
    };
    assert_ok(result, "createAccelerationStructure", ptr::null_mut());
    assert!(!structure.is_null());
    let encoder = command_encoder(queue);
    let scratch_buffer = BufferOffsetPair {
        buffer: scratch,
        offset: 0,
    };
    // SAFETY: `encoder` is live and records no pass. `build_desc` names one
    // live input, `structure` is a live structure of the size that slang-rhi
    // reported, there is no source structure, `scratch_buffer` names the live
    // scratch buffer of the reported scratch size, and no query is recorded.
    // slang-rhi keeps its own references to the objects that the command
    // uses until the command buffer completes.
    unsafe {
        ICommandEncoder::buildAccelerationStructure(
            encoder,
            &raw const build_desc,
            structure,
            ptr::null_mut(),
            &raw const scratch_buffer,
            0,
            ptr::null(),
        );
    }
    submit_and_wait(queue, encoder);
    // SAFETY: `scratch` holds the one reference that `createBuffer` returned,
    // the build that uses it has completed, and nothing uses it after this
    // release.
    unsafe { IBuffer::release(scratch) };
    structure
}

fn bind(root: *mut IShaderObject, range: u32, binding: &Binding, what: &str) {
    let offset = ShaderOffset {
        bindingRangeIndex: range,
        ..ShaderOffset::default()
    };
    // SAFETY: `root` is live, the offset names a parameter of the kernel by
    // its binding range, and `binding` names a live resource, which slang-rhi
    // copies with its own reference.
    let result = unsafe { IShaderObject::setBinding(root, &raw const offset, binding) };
    assert_ok(result, what, ptr::null_mut());
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the test walks the whole path of a ray query through the raw bindings in the order that a caller follows"
)]
fn a_ray_query_hits_a_triangle_through_the_wrapped_build_and_handle() {
    let Some(device) = ray_tracing_device(
        "a_ray_query_hits_a_triangle_through_the_wrapped_build_and_handle",
        &[
            (Feature::AccelerationStructure, "acceleration-structure"),
            (Feature::RayQuery, "ray-query"),
        ],
    ) else {
        return;
    };
    let queue = queue(&device);

    let vertices = bytes_of_f32(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    let vertex_buffer = create_buffer(
        &device,
        &BufferDesc {
            size: 36,
            memoryType: MemoryType::DeviceLocal,
            usage: BufferUsage::AccelerationStructureBuildInput,
            defaultState: ResourceState::AccelerationStructureBuildInput,
            ..BufferDesc::default()
        },
        Some(&vertices),
        "the vertex buffer",
    );
    let mut triangles = AccelerationStructureBuildInputTriangles {
        vertexBufferCount: 1,
        vertexFormat: Format::RGB32Float,
        vertexCount: 3,
        vertexStride: 12,
        flags: AccelerationStructureGeometryFlags::Opaque,
        ..AccelerationStructureBuildInputTriangles::default()
    };
    triangles.vertexBuffers[0] = BufferOffsetPair {
        buffer: vertex_buffer,
        offset: 0,
    };
    let bottom_input = AccelerationStructureBuildInput {
        r#type: AccelerationStructureBuildInputType::Triangles,
        anon0: AccelerationStructureBuildInput_anon0 { triangles },
    };
    let bottom = build(
        &device,
        queue,
        &bottom_input,
        AccelerationStructureKind::BottomLevel,
    );

    let mut handle = AccelerationStructureHandle { value: 0 };
    // SAFETY: `bottom` is a live structure, and `handle` is a live out-pointer.
    unsafe { IAccelerationStructure::getHandle(bottom, &raw mut handle) };
    assert_ne!(handle.value, 0);
    // SAFETY: `bottom` is a live structure.
    let address = unsafe { IAccelerationStructure::getDeviceAddress(bottom) };
    assert_eq!(handle.value, address);

    let instance = Instance {
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        id_and_mask: INSTANCE_ID | (0xFF << 24),
        hit_group_and_flags: 0,
        acceleration_structure: handle,
    };
    // SAFETY: `Instance` is a `repr(C)` struct of 64 bytes without padding,
    // so all its bytes are initialized, and the slice lives as long as
    // `instance`.
    let instance_bytes = unsafe {
        std::slice::from_raw_parts((&raw const instance).cast::<u8>(), size_of::<Instance>())
    };
    let instance_buffer = create_buffer(
        &device,
        &BufferDesc {
            size: 64,
            memoryType: MemoryType::DeviceLocal,
            usage: BufferUsage(
                BufferUsage::ShaderResource.0 | BufferUsage::AccelerationStructureBuildInput.0,
            ),
            defaultState: ResourceState::AccelerationStructureBuildInput,
            ..BufferDesc::default()
        },
        Some(instance_bytes),
        "the instance buffer",
    );
    let top_input = AccelerationStructureBuildInput {
        r#type: AccelerationStructureBuildInputType::Instances,
        anon0: AccelerationStructureBuildInput_anon0 {
            instances: AccelerationStructureBuildInputInstances {
                instanceBuffer: BufferOffsetPair {
                    buffer: instance_buffer,
                    offset: 0,
                },
                instanceStride: 64,
                instanceCount: 1,
            },
        },
    };
    let top = build(
        &device,
        queue,
        &top_input,
        AccelerationStructureKind::TopLevel,
    );

    let results = create_buffer(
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
        Some(&bytes_of_f32(&[0.0; 4])),
        "the result buffer",
    );
    let kernel = compute_pipeline(
        &device,
        c"ray_query",
        c"ray_query.slang",
        KERNEL,
        c"traceRays",
    );
    let encoder = command_encoder(queue);
    // SAFETY: `encoder` is live and records no other pass. The pass belongs
    // to the encoder, so it is not released.
    let pass: *mut IComputePassEncoder = unsafe { ICommandEncoder::beginComputePass(encoder) };
    assert!(!pass.is_null());
    // SAFETY: `pass` and the pipeline are live. The root object belongs to
    // the pass, so it is not released.
    let root: *mut IShaderObject =
        unsafe { IComputePassEncoder::bindPipeline(pass, kernel.pipeline) };
    assert!(!root.is_null());
    bind(
        root,
        0,
        &Binding {
            r#type: BindingType::Buffer,
            resource: results.cast::<IResource>(),
            resource2: ptr::null_mut(),
            anon0: Binding_anon0 {
                bufferRange: BufferRange {
                    offset: 0,
                    size: u64::MAX,
                },
            },
        },
        "setBinding of the results",
    );
    bind(
        root,
        1,
        &Binding {
            r#type: BindingType::AccelerationStructure,
            resource: top.cast::<IResource>(),
            resource2: ptr::null_mut(),
            anon0: Binding_anon0 {
                bufferRange: BufferRange { offset: 0, size: 0 },
            },
        },
        "setBinding of the scene",
    );
    // SAFETY: `pass` is live with its pipeline and root object bound.
    unsafe { IComputePassEncoder::dispatchCompute(pass, 1, 1, 1) };
    // SAFETY: `pass` is live and nothing uses it after it ends.
    unsafe { IComputePassEncoder::end(pass) };
    submit_and_wait(queue, encoder);

    let mut read = [0.0_f32; 4];
    // SAFETY: `device.device` and `results` are live, the range is the whole
    // buffer, and `read` is a live buffer of the 16 bytes that the call
    // writes.
    let result = unsafe {
        IDevice::readBuffer(
            device.device,
            results,
            0,
            16,
            read.as_mut_ptr().cast::<c_void>(),
        )
    };
    assert_ok(result, "readBuffer", ptr::null_mut());
    let instance_id = f32::from(u8::try_from(INSTANCE_ID).unwrap_or(0));
    assert_eq!(read, [1.0, instance_id, 1.0, 0.0]);

    kernel.release();
    // SAFETY: `results` holds the one reference that `createBuffer` returned, and nothing uses it after this release.
    unsafe { IBuffer::release(results) };
    // SAFETY: `top` holds the one reference that `createAccelerationStructure` returned, the commands that use it have completed, and nothing uses it after this release.
    unsafe { IAccelerationStructure::release(top) };
    // SAFETY: `instance_buffer` holds the one reference that `createBuffer` returned, the build that read it has completed, and nothing uses it after this release.
    unsafe { IBuffer::release(instance_buffer) };
    // SAFETY: `bottom` holds the one reference that `createAccelerationStructure` returned, the commands that use it have completed, and nothing uses it after this release.
    unsafe { IAccelerationStructure::release(bottom) };
    // SAFETY: `vertex_buffer` holds the one reference that `createBuffer` returned, the build that read it has completed, and nothing uses it after this release.
    unsafe { IBuffer::release(vertex_buffer) };
    // SAFETY: `queue` holds the one reference that `getQueue` returned, and nothing uses it after this release.
    unsafe { ICommandQueue::release(queue) };
    device.release();
}
