//! The tests of native handles, of the export of memory, and of buffers over
//! native buffers, on an adapter of the graphics API of the platform.
//!
//! The submodule `cuda`, which compiles with the feature `cuda` on Linux,
//! shares memory between a Vulkan and a CUDA device through the driver API of
//! CUDA.

#[cfg(target_os = "linux")]
use std::ffi::c_void;

use slang_rhi::{
    AccelerationStructureBuildFlags, AccelerationStructureKind, Buffer, BufferDesc, BufferUsage,
    Device, ErrorKind, Format, MemoryType, NativeHandle, NativeHandleType, Operation, SharedHandle,
    TextureDesc, TextureUsage,
};

use crate::common::{
    RayTracingFeature, float_buffer, float_buffer_with, open, options, pipeline_entry,
    ray_tracing_device, read, record, run, set_buffer, set_floats,
};

#[cfg(all(feature = "cuda", target_os = "linux"))]
mod cuda;
#[cfg(target_os = "linux")]
mod library;

/// The types of the handles of a Vulkan or Direct3D 12 device, its queue, a
/// command buffer, a buffer, a texture, and an acceleration structure.
struct Kinds {
    device: &'static [NativeHandleType],
    queue: NativeHandleType,
    command_buffer: NativeHandleType,
    buffer: NativeHandleType,
    texture: NativeHandleType,
    structure: NativeHandleType,
}

const KINDS: Kinds = if cfg!(windows) {
    Kinds {
        device: &[NativeHandleType::D3d12Device],
        queue: NativeHandleType::D3d12CommandQueue,
        command_buffer: NativeHandleType::D3d12GraphicsCommandList,
        buffer: NativeHandleType::D3d12Resource,
        texture: NativeHandleType::D3d12Resource,
        structure: NativeHandleType::D3d12DeviceAddress,
    }
} else {
    Kinds {
        device: &[
            NativeHandleType::VkInstance,
            NativeHandleType::VkPhysicalDevice,
            NativeHandleType::VkDevice,
        ],
        queue: NativeHandleType::VkQueue,
        command_buffer: NativeHandleType::VkCommandBuffer,
        buffer: NativeHandleType::VkBuffer,
        texture: NativeHandleType::VkImage,
        structure: NativeHandleType::VkAccelerationStructureKhr,
    }
};

/// A kernel that multiplies four values, whose entry point has a name that
/// slang-rhi also finds on CUDA.
const SCALE: &str = r#"
RWStructuredBuffer<float> values;
uniform float factor;

[shader("compute")]
[numthreads(4, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = values[thread.x] * factor;
}
"#;

/// Multiplies the four values of `buffer` by `factor` on `device` and waits.
fn scale(device: &Device, buffer: &Buffer, factor: f32) {
    let pipeline = pipeline_entry(device, "scale", SCALE, "computeMain");
    run(device, &pipeline, [1, 1, 1], |root| {
        set_floats(root, "factor", &[factor])?;
        set_buffer(root, "values", buffer)
    });
}

/// Checks that `handle` has the type `kind` and a value other than 0.
fn assert_handle(handle: slang_rhi::Result<NativeHandle>, kind: NativeHandleType) {
    let handle = handle.expect("slang-rhi returns the handle");
    assert_eq!(handle.kind(), kind);
    assert_ne!(handle.value(), 0, "{kind:?}");
}

const TEXTURE_SIZE: [u32; 2] = [61, 37];

fn texture_desc(usage: TextureUsage) -> TextureDesc {
    TextureDesc::new(TEXTURE_SIZE, Format::Rgba8Unorm, usage)
}

#[test]
fn each_object_returns_the_native_handle_of_its_type() {
    let (options, messages) = options(false);
    let device = open(&options);
    let handles = device
        .native_handles()
        .expect("slang-rhi returns the handles");
    let kinds: Vec<NativeHandleType> = handles.iter().map(|handle| handle.kind()).collect();
    assert_eq!(kinds, KINDS.device);
    assert!(
        handles.iter().all(|handle| handle.value() != 0),
        "{handles:?}"
    );

    let queue = device.queue().expect("the device has a queue");
    assert_handle(queue.native_handle(), KINDS.queue);
    let commands = record(&queue, |_encoder| {});
    assert_handle(commands.native_handle(), KINDS.command_buffer);
    queue.submit([commands]).expect("the queue takes the work");
    queue.wait_on_host().expect("the queue finishes the work");

    let first = float_buffer(&device, &[1.0; 4]);
    let second = float_buffer(&device, &[2.0; 4]);
    assert_handle(first.native_handle(), KINDS.buffer);
    assert_handle(second.native_handle(), KINDS.buffer);
    assert_ne!(first.native_handle().ok(), second.native_handle().ok());

    let texture = device
        .create_texture(&texture_desc(TextureUsage::SHADER_RESOURCE), None)
        .expect("slang-rhi creates the texture");
    assert_handle(texture.native_handle(), KINDS.texture);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_acceleration_structure_returns_its_native_handle() {
    let Some((device, messages)) = ray_tracing_device(
        "gpu::interop::an_acceleration_structure_returns_its_native_handle",
        &[RayTracingFeature::AccelerationStructure],
    ) else {
        return;
    };
    let structure = device
        .create_acceleration_structure(
            AccelerationStructureKind::BottomLevel,
            65_536,
            AccelerationStructureBuildFlags::empty(),
        )
        .expect("slang-rhi creates the structure");
    assert_handle(structure.native_handle(), KINDS.structure);
    assert_eq!(messages.errors(), []);
}

/// Returns the number of the file descriptor `handle`.
#[cfg(unix)]
fn raw(handle: &SharedHandle) -> std::os::fd::RawFd {
    std::os::fd::AsRawFd::as_raw_fd(handle)
}

/// Returns the value of the Win32 handle `handle`.
#[cfg(windows)]
fn raw(handle: &SharedHandle) -> std::os::windows::io::RawHandle {
    std::os::windows::io::AsRawHandle::as_raw_handle(handle)
}

/// Returns whether the file descriptor `handle` is open in this process.
#[cfg(target_os = "linux")]
fn is_open(handle: &SharedHandle) -> bool {
    std::fs::symlink_metadata(format!("/proc/self/fd/{}", raw(handle))).is_ok()
}

#[test]
fn each_export_of_a_buffer_is_a_new_handle_that_outlives_the_buffer() {
    let (options, messages) = options(false);
    let device = open(&options);
    let buffer = float_buffer_with(&device, &[1.0, 2.0, 3.0, 4.0], BufferUsage::SHARED);
    scale(&device, &buffer, 3.0);
    assert_eq!(read(&device, &buffer), [3.0, 6.0, 9.0, 12.0]);
    let first = buffer.export_shared_handle().expect("the driver exports");
    let second = buffer.export_shared_handle().expect("the driver exports");
    assert_ne!(raw(&first), raw(&second));
    drop(first);
    let third = buffer
        .export_shared_handle()
        .expect("closing an export leaves the buffer its own handle");
    drop(buffer);
    assert_ne!(raw(&second), raw(&third));
    #[cfg(target_os = "linux")]
    for handle in [second, third] {
        assert!(is_open(&handle), "{handle:?}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_shared_texture_exports_its_memory_and_reports_its_size() {
    let (options, messages) = options(false);
    let device = open(&options);
    let texels: Vec<u8> = (0..TEXTURE_SIZE[0] * TEXTURE_SIZE[1] * 4)
        .map(|index| index.to_le_bytes()[0])
        .collect();
    let texture = device
        .create_texture(
            &texture_desc(
                TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE | TextureUsage::SHARED,
            ),
            Some(&texels),
        )
        .expect("slang-rhi creates the texture");
    let handle = texture.export_shared_handle().expect("the driver exports");
    #[cfg(target_os = "linux")]
    assert!(is_open(&handle), "{handle:?}");
    drop(handle);
    let size = texture.allocation_size().expect("slang-rhi has the size");
    assert!(
        usize::try_from(size).expect("the size fits") >= texels.len(),
        "{size}"
    );
    #[cfg(target_os = "linux")]
    {
        let real = vulkan_image_size(&device, &texture);
        eprintln!("slang-rhi reports {size} bytes and the image takes {real}");
        assert_eq!(size, real);
    }
    let mut out = vec![0; texels.len()];
    device
        .read_texture(&texture, &mut out)
        .expect("slang-rhi reads the texture");
    assert_eq!(out, texels);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_shared_texture_of_each_shape_exports_the_memory_of_all_its_levels_and_layers() {
    let (options, messages) = options(false);
    let device = open(&options);
    let usage = TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE | TextureUsage::SHARED;
    let format = Format::Rgba16Float;
    let [width, height] = TEXTURE_SIZE;
    let plain = TextureDesc::new(TEXTURE_SIZE, format, usage);
    for desc in [
        plain.with_full_mip_chain(),
        TextureDesc::new_2d_array(TEXTURE_SIZE, 3, format, usage).with_mip_count(2),
        TextureDesc::new_3d([width, height, 4], format, usage).with_mip_count(2),
        TextureDesc::new_cube(width, format, usage).with_full_mip_chain(),
        TextureDesc::new_cube_array(width, 2, format, usage),
        TextureDesc::new(TEXTURE_SIZE, format, usage | TextureUsage::UNORDERED_ACCESS),
    ] {
        let texture = device
            .create_texture(&desc, None)
            .expect("slang-rhi creates the texture");
        let handle = texture.export_shared_handle().expect("the driver exports");
        #[cfg(target_os = "linux")]
        assert!(is_open(&handle), "{handle:?}");
        drop(handle);
        let size = texture.allocation_size().expect("slang-rhi has the size");
        let texels: u64 = (0..)
            .map_while(|mip| texture.mip_extent(mip))
            .map(|extent| extent.into_iter().map(u64::from).product::<u64>())
            .sum();
        let least = texels * u64::from(texture.layer_count()) * 8;
        assert!(size >= least, "{desc:?} takes {size} of {least} bytes");
        #[cfg(target_os = "linux")]
        assert_eq!(size, vulkan_image_size(&device, &texture), "{desc:?}");
    }
    assert_eq!(messages.errors(), []);
}

/// The record `VkMemoryRequirements` of Vulkan.
#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Default)]
struct MemoryRequirements {
    size: u64,
    alignment: u64,
    memory_type_bits: u32,
}

/// Returns the size of the memory of the `VkImage` of `texture`, which Vulkan
/// itself reports.
#[cfg(target_os = "linux")]
fn vulkan_image_size(device: &Device, texture: &slang_rhi::Texture) -> u64 {
    type GetImageMemoryRequirements =
        unsafe extern "C" fn(*mut c_void, u64, *mut MemoryRequirements);
    let library = library::Library::open(c"libvulkan.so.1").expect("the Vulkan loader is there");
    // SAFETY: the loader exports the function `vkGetImageMemoryRequirements`
    // of Vulkan 1.0, which has this signature on a 64-bit target.
    let get: GetImageMemoryRequirements =
        unsafe { library.function(c"vkGetImageMemoryRequirements") };
    let vk_device = device
        .native_handles()
        .expect("slang-rhi returns the handles")
        .into_iter()
        .find(|handle| handle.kind() == NativeHandleType::VkDevice)
        .expect("a Vulkan device has a VkDevice");
    let image = texture.native_handle().expect("the texture has a VkImage");
    let mut requirements = MemoryRequirements::default();
    // SAFETY: the handles name the live `VkDevice` of `device` and the live
    // `VkImage` of `texture`, which belongs to it, and `requirements` is a
    // live record that the call fills.
    unsafe {
        get(
            library::pointer(vk_device.value()),
            image.value(),
            &raw mut requirements,
        );
    }
    requirements.size
}

#[test]
fn a_buffer_and_a_texture_are_of_the_device_that_created_them_only() {
    let (options, messages) = options(false);
    let device = open(&options);
    let other = open(&options);
    let buffer = float_buffer(&device, &[0.0]);
    assert!(buffer.is_of(&device));
    assert!(buffer.is_of(&device.clone()));
    assert!(!buffer.is_of(&other));
    let texture = device
        .create_texture(&texture_desc(TextureUsage::SHADER_RESOURCE), None)
        .expect("slang-rhi creates the texture");
    assert!(texture.is_of(&device));
    assert!(texture.is_of(&device.clone()));
    assert!(!texture.is_of(&other));
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_object_without_the_use_shared_is_not_exported() {
    let (options, messages) = options(false);
    let device = open(&options);
    let error = float_buffer(&device, &[0.0])
        .export_shared_handle()
        .expect_err("the buffer is not shared");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), Operation::ExportSharedHandle);
    let error = device
        .create_texture(&texture_desc(TextureUsage::SHADER_RESOURCE), None)
        .expect("slang-rhi creates the texture")
        .export_shared_handle()
        .expect_err("the texture is not shared");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), Operation::ExportSharedHandle);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_buffer_over_a_native_buffer_uses_its_memory_and_never_frees_it() {
    let (options, messages) = options(false);
    let device = open(&options);
    let owner = float_buffer(&device, &[1.0, 2.0, 3.0, 4.0]);
    let handle = owner.native_handle().expect("the buffer has a handle");
    let desc = BufferDesc::new(16, owner.usage()).with_element_size(4);
    // SAFETY: the handle names the live buffer `owner` of the same device,
    // which slang-rhi created with the size and the uses of `desc`, in the
    // exclusive sharing mode and for the one queue of the device. `owner`
    // outlives the new buffer and its commands, nothing outside the device
    // uses the memory, and no command buffer uses both buffers.
    let borrowed = unsafe { device.create_buffer_from_native_handle(handle, &desc) }
        .expect("slang-rhi creates the buffer");
    assert_eq!(borrowed.size(), 16);
    assert_eq!(borrowed.usage(), owner.usage());
    assert_eq!(borrowed.memory_type(), MemoryType::DeviceLocal);
    assert_eq!(borrowed.native_handle().ok(), Some(handle));
    scale(&device, &borrowed, 2.0);
    assert_eq!(read(&device, &borrowed), [2.0, 4.0, 6.0, 8.0]);
    drop(borrowed);
    device
        .queue()
        .expect("the device has a queue")
        .wait_on_host()
        .expect("the queue finishes the work");
    scale(&device, &owner, 0.5);
    assert_eq!(read(&device, &owner), [1.0, 2.0, 3.0, 4.0]);
    assert_eq!(messages.errors(), []);
}

/// Checks that the crate itself refuses to create a buffer of `device` with
/// the description `desc` from `handle`, with an error of the kind `kind`.
fn assert_import_refused(
    device: &Device,
    handle: NativeHandle,
    desc: &BufferDesc,
    kind: ErrorKind,
) {
    // SAFETY: every caller passes arguments that the crate documents to refuse
    // before the handle reaches slang-rhi, so nothing uses the handle.
    let error = unsafe { device.create_buffer_from_native_handle(handle, desc) }
        .expect_err("the crate refuses the import");
    assert_eq!(error.kind(), kind, "{error}");
    assert_eq!(error.operation(), Operation::CreateBufferFromNativeHandle);
    assert_eq!(error.code(), None, "the refusal comes from the crate");
}

#[test]
fn an_import_that_does_not_fit_the_device_or_the_crate_is_refused() {
    let (options, messages) = options(false);
    let device = open(&options);
    let owner = float_buffer(&device, &[0.0; 4]);
    let handle = owner.native_handle().expect("the buffer has a handle");
    let usage = owner.usage();
    let desc = BufferDesc::new(16, usage);
    let refused = [
        (NativeHandle::new(KINDS.buffer, 0), desc),
        (
            NativeHandle::new(NativeHandleType::CuDeviceptr, handle.value()),
            desc,
        ),
        (handle, BufferDesc::new(16, usage | BufferUsage::SHARED)),
        (
            handle,
            BufferDesc::new(16, BufferUsage::SHADER_RESOURCE).with_memory_type(MemoryType::Upload),
        ),
        (handle, BufferDesc::new(0, usage)),
        (handle, BufferDesc::new(16, BufferUsage::empty())),
    ];
    for (handle, desc) in refused {
        assert_import_refused(&device, handle, &desc, ErrorKind::InvalidArgument);
    }
    assert_eq!(messages.errors(), []);
}

/// Checks that `device`, a CUDA or CPU device, creates no shared buffer and
/// exports none.
#[cfg(any(feature = "cpu", all(feature = "cuda", target_os = "linux")))]
fn assert_shares_nothing(device: &Device) {
    let desc = BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS | BufferUsage::SHARED);
    let error = device
        .create_buffer(&desc, None)
        .expect_err("the device shares no memory");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::CreateBuffer);
    let error = float_buffer(device, &[0.0])
        .export_shared_handle()
        .expect_err("the device exports no memory");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::ExportSharedHandle);
}

#[cfg(feature = "cpu")]
#[test]
fn a_cpu_device_has_no_native_handles_and_shares_and_imports_no_memory() {
    let (options, messages) = crate::common::options_for(slang_rhi::DeviceType::Cpu, false);
    let device = Device::new(&options).expect("slang-rhi opens a CPU device");
    let queue = device.queue().expect("the device has a queue");
    let errors = [
        device.native_handles().map(drop),
        queue.native_handle().map(drop),
        record(&queue, |_encoder| {}).native_handle().map(drop),
        float_buffer(&device, &[0.0]).native_handle().map(drop),
    ];
    for error in errors {
        let error = error.expect_err("a CPU device has no native objects");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert_eq!(error.operation(), Operation::GetNativeHandle);
    }
    assert_shares_nothing(&device);
    assert_import_refused(
        &device,
        NativeHandle::new(NativeHandleType::CuDeviceptr, 64),
        &BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS),
        ErrorKind::Unsupported,
    );
    assert_eq!(messages.errors(), []);
}
