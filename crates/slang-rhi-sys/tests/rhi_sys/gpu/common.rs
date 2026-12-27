use std::ffi::{CStr, c_char, c_void};
use std::io::Write as _;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use slang_compiler_sys::{
    IComponentType, IEntryPoint, IModule, ISession, ISlangBlob, SlangInt, SlangResult,
};
use slang_rhi_sys::{
    BufferDesc, CommandBufferDesc, CommandEncoderDesc, ComputePipelineDesc, DebugMessageSource,
    DebugMessageType, DeviceDesc, DeviceType, Feature, IAdapter, IBuffer, ICommandBuffer,
    ICommandEncoder, ICommandQueue, IComputePipeline, IDebugCallback, IDebugCallbackVtbl, IDevice,
    IRHI, IShaderProgram, ShaderProgramDesc, SubmitDesc, rhiGetInstance,
};

#[cfg(windows)]
pub(super) const DEVICE_TYPE: DeviceType = DeviceType::D3D12;
#[cfg(not(windows))]
pub(super) const DEVICE_TYPE: DeviceType = DeviceType::Vulkan;

#[cfg(windows)]
pub(super) const API: &str = "D3D12";
#[cfg(not(windows))]
pub(super) const API: &str = "Vulkan";

const REQUIRE_RAY_TRACING: &str = "SLANG_RUST_REQUIRE_RAY_TRACING";
const REQUIRE_BINDLESS: &str = "SLANG_RUST_REQUIRE_BINDLESS";

#[repr(C)]
struct Callback {
    base: IDebugCallback,
    errors: AtomicUsize,
}

unsafe extern "system" fn handle_message(
    this: *mut IDebugCallback,
    kind: DebugMessageType,
    source: DebugMessageSource,
    message: *const c_char,
) {
    if message.is_null() {
        return;
    }
    // SAFETY: slang-rhi passes a null-terminated message that stays valid for
    // the duration of the call, and the call does not keep it.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    let _ignored = writeln!(
        std::io::stderr(),
        "slang-rhi message of type {} from source {}: {text}",
        kind.0,
        source.0
    );
    if kind == DebugMessageType::Error {
        // SAFETY: `this` points to a live `Callback`, whose first field is
        // `base`, and the device derives it from the whole `Callback`, so it
        // covers the counter. Every `Callback` is leaked, so it outlives every
        // device, and the counter is atomic, so calls from several threads at
        // once are sound through a shared reference.
        let callback = unsafe { &*this.cast::<Callback>() };
        callback.errors.fetch_add(1, Ordering::Relaxed);
    }
}

const fn unwinding(
    function: unsafe extern "system" fn(
        *mut IDebugCallback,
        DebugMessageType,
        DebugMessageSource,
        *const c_char,
    ),
) -> unsafe extern "system-unwind" fn(
    *mut IDebugCallback,
    DebugMessageType,
    DebugMessageSource,
    *const c_char,
) {
    // SAFETY: the two types differ only in the unwinding form of one calling
    // convention, and a caller through the unwinding form may call a function
    // of the non-unwinding form, as the standard library documents for
    // function pointers.
    unsafe {
        std::mem::transmute::<
            unsafe extern "system" fn(
                *mut IDebugCallback,
                DebugMessageType,
                DebugMessageSource,
                *const c_char,
            ),
            unsafe extern "system-unwind" fn(
                *mut IDebugCallback,
                DebugMessageType,
                DebugMessageSource,
                *const c_char,
            ),
        >(function)
    }
}

static CALLBACK_VTABLE: IDebugCallbackVtbl = IDebugCallbackVtbl {
    handleMessage: unwinding(handle_message),
};

pub(super) struct Device {
    pub(super) device: *mut IDevice,
    callback: &'static Callback,
}

impl Device {
    pub(super) fn adapter_name(&self) -> String {
        // SAFETY: `self.device` is live.
        let info = unsafe { IDevice::getInfo(self.device) };
        assert!(!info.is_null());
        // SAFETY: `info` is non-null and points to the information of the
        // device, which lives as long as the device and is not written while
        // it is read.
        let info = unsafe { &*info };
        assert!(!info.adapterName.is_null());
        // SAFETY: slang-rhi sets `adapterName` to a null-terminated string that
        // lives as long as the device.
        unsafe { CStr::from_ptr(info.adapterName) }
            .to_string_lossy()
            .into_owned()
    }

    pub(super) fn release(self) {
        // SAFETY: `self.device` holds the one reference that `createDevice`
        // returned, and the caller released every object created from it.
        let count = unsafe { IDevice::release(self.device) };
        assert_eq!(count, 0);
        assert_eq!(self.callback.errors.load(Ordering::Relaxed), 0);
    }
}

#[expect(
    ffi_unwind_calls,
    reason = "the helper calls the C function of slang-rhi directly, and an exception that escaped it would unwind into the test, which is defined and fails it"
)]
pub(super) fn open_device(adapter: *mut IAdapter) -> Device {
    let callback: &'static Callback = Box::leak(Box::new(Callback {
        base: IDebugCallback {
            vtable: &raw const CALLBACK_VTABLE,
        },
        errors: AtomicUsize::new(0),
    }));
    // SAFETY: `rhiGetInstance` takes no argument and returns the process-wide
    // instance, which it creates once under a mutex.
    let rhi: *mut IRHI = unsafe { rhiGetInstance() };
    assert!(!rhi.is_null());
    let desc = DeviceDesc {
        deviceType: DEVICE_TYPE,
        adapter,
        debugCallback: ptr::from_ref(callback).cast::<IDebugCallback>().cast_mut(),
        ..DeviceDesc::default()
    };
    let mut device: *mut IDevice = ptr::null_mut();
    // SAFETY: `desc` is a live descriptor whose structure type and defaults
    // come from the header, and its adapter is null or live. Its debug
    // callback points to the whole `Callback`, which is leaked, so it
    // outlives the device on every path, including a panic of the test. It
    // tolerates calls from several threads and is never written through the
    // pointer, because the counter is atomic. `device` is a live out-pointer.
    let result = unsafe { IRHI::createDevice(rhi, &raw const desc, &raw mut device) };
    assert_ok(result, "createDevice", ptr::null_mut());
    assert!(!device.is_null(), "slang-rhi opens no {API} device");
    Device { device, callback }
}

pub(super) fn ray_tracing_device(test: &str, features: &[(Feature, &str)]) -> Option<Device> {
    feature_device(test, "ray tracing", REQUIRE_RAY_TRACING, features)
}

pub(super) fn bindless_device(test: &str) -> Option<Device> {
    feature_device(
        test,
        "bindless",
        REQUIRE_BINDLESS,
        &[(Feature::Bindless, "bindless")],
    )
}

fn feature_device(
    test: &str,
    topic: &str,
    variable: &str,
    features: &[(Feature, &str)],
) -> Option<Device> {
    let device = open_device(ptr::null_mut());
    let adapter = device.adapter_name();
    let missing = features.iter().find(|(feature, _)| {
        // SAFETY: `device.device` is live.
        !unsafe { IDevice::hasFeature(device.device, *feature) }
    });
    let Some((_, feature)) = missing else {
        let _ignored = writeln!(
            std::io::stderr(),
            "{test} runs on the {API} adapter {adapter}"
        );
        return Some(device);
    };
    device.release();
    let line = format!(
        "slang-rhi-sys {topic} test skipped: {test} needs {feature}, which {adapter} lacks"
    );
    assert!(
        std::env::var_os(variable).is_none_or(|value| value != "1"),
        "{line}, and {variable} is 1"
    );
    let _ignored = writeln!(std::io::stderr(), "{line}");
    None
}

pub(super) fn assert_ok(result: SlangResult, what: &str, diagnostics: *mut ISlangBlob) {
    let text = if result != SlangResult::SLANG_OK && !diagnostics.is_null() {
        // SAFETY: `diagnostics` is a live blob that Slang returned with the
        // failure, whose contents are text.
        let pointer = unsafe { ISlangBlob::getBufferPointer(diagnostics) };
        // SAFETY: `diagnostics` is the live blob above.
        let size = unsafe { ISlangBlob::getBufferSize(diagnostics) };
        // SAFETY: `pointer` points to the `size` bytes that the blob owns,
        // which stay valid while the blob lives.
        let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) };
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        String::new()
    };
    assert_eq!(result, SlangResult::SLANG_OK, "{what}: {text}");
}

pub(super) fn release_blob(blob: *mut ISlangBlob) {
    if !blob.is_null() {
        // SAFETY: a non-null `blob` holds the one reference that the call
        // which returned it gave, and nothing uses it after this release.
        unsafe { ISlangBlob::release(blob) };
    }
}

pub(super) fn create_buffer(
    device: &Device,
    desc: &BufferDesc,
    data: Option<&[u8]>,
    what: &str,
) -> *mut IBuffer {
    if let Some(data) = data {
        assert_eq!(u64::try_from(data.len()).ok(), Some(desc.size), "{what}");
    }
    let data = data.map_or(ptr::null(), |data| data.as_ptr().cast::<c_void>());
    let mut buffer: *mut IBuffer = ptr::null_mut();
    // SAFETY: `device.device` is live, `desc` is a live descriptor, `data` is
    // null or holds the `desc.size` bytes that slang-rhi copies before the
    // call returns, and `buffer` is a live out-pointer that receives one
    // reference.
    let result = unsafe { IDevice::createBuffer(device.device, desc, data, &raw mut buffer) };
    assert_ok(result, what, ptr::null_mut());
    assert!(!buffer.is_null(), "{what}");
    buffer
}

pub(super) fn command_encoder(queue: *mut ICommandQueue) -> *mut ICommandEncoder {
    let encoder_desc = CommandEncoderDesc::default();
    let mut encoder: *mut ICommandEncoder = ptr::null_mut();
    // SAFETY: `queue` is live, `encoder_desc` is a live descriptor, and
    // `encoder` is a live out-pointer that receives one reference.
    let result = unsafe {
        ICommandQueue::createCommandEncoder(queue, &raw const encoder_desc, &raw mut encoder)
    };
    assert_ok(result, "createCommandEncoder", ptr::null_mut());
    encoder
}

pub(super) fn submit_and_wait(queue: *mut ICommandQueue, encoder: *mut ICommandEncoder) {
    let buffer_desc = CommandBufferDesc::default();
    let mut command_buffer: *mut ICommandBuffer = ptr::null_mut();
    // SAFETY: `encoder` is live with no open pass, `buffer_desc` is a live
    // descriptor, and `command_buffer` is a live out-pointer that receives one
    // reference.
    let result = unsafe {
        ICommandEncoder::finish(encoder, &raw const buffer_desc, &raw mut command_buffer)
    };
    assert_ok(result, "finish", ptr::null_mut());
    let mut command_buffers = [command_buffer];
    let submit = SubmitDesc {
        commandBuffers: command_buffers.as_mut_ptr(),
        commandBufferCount: 1,
        ..SubmitDesc::default()
    };
    // SAFETY: `queue` is live, and `submit` names one live command buffer of
    // the queue, no fence, and the CUDA stream that the header gives as the
    // default, which a Vulkan or Direct3D 12 queue ignores.
    let result = unsafe { ICommandQueue::submit(queue, &raw const submit) };
    assert_ok(result, "submit", ptr::null_mut());
    // SAFETY: `queue` is live.
    let result = unsafe { ICommandQueue::waitOnHost(queue) };
    assert_ok(result, "waitOnHost", ptr::null_mut());
    // SAFETY: `command_buffer` holds the one reference that `finish`
    // returned, the queue has finished it, and nothing uses it after this
    // release.
    unsafe { ICommandBuffer::release(command_buffer) };
    // SAFETY: `encoder` holds the one reference that `createCommandEncoder`
    // returned, and nothing uses it after this release.
    unsafe { ICommandEncoder::release(encoder) };
}

pub(super) struct Kernel {
    session: *mut ISession,
    entry_point: *mut IEntryPoint,
    linked: *mut IComponentType,
    shader_program: *mut IShaderProgram,
    pub(super) pipeline: *mut IComputePipeline,
}

impl Kernel {
    pub(super) fn release(self) {
        // SAFETY: `pipeline` holds the one reference that `createComputePipeline` returned, and nothing uses it after this release.
        unsafe { IComputePipeline::release(self.pipeline) };
        // SAFETY: `shader_program` holds the one reference that `createShaderProgram` returned, and nothing uses it after this release.
        unsafe { IShaderProgram::release(self.shader_program) };
        // SAFETY: `linked` holds the one reference that `createCompositeComponentType` returned, and nothing uses it after this release.
        unsafe { IComponentType::release(self.linked) };
        // SAFETY: `entry_point` holds the one reference that `findEntryPointByName` returned, and nothing uses it after this release.
        unsafe { IEntryPoint::release(self.entry_point) };
        // SAFETY: `session` holds the one reference that `getSlangSession` added, and nothing uses it after this release.
        unsafe { ISession::release(self.session) };
    }
}

pub(super) fn compute_pipeline(
    device: &Device,
    name: &CStr,
    path: &CStr,
    source: &CStr,
    entry_point_name: &CStr,
) -> Kernel {
    let mut session: *mut ISession = ptr::null_mut();
    // SAFETY: `device.device` is live and `session` is a live out-pointer,
    // which receives the Slang session of the device with one added
    // reference.
    let result = unsafe { IDevice::getSlangSession(device.device, &raw mut session) };
    assert_ok(result, "getSlangSession", ptr::null_mut());
    let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
    // SAFETY: `session` is live, the three strings are null-terminated and
    // outlive the call, and `diagnostics` is a live out-pointer. The module
    // that the call returns belongs to the session, so it is not released.
    let module = unsafe {
        ISession::loadModuleFromSourceString(
            session,
            name.as_ptr(),
            path.as_ptr(),
            source.as_ptr(),
            &raw mut diagnostics,
        )
    };
    assert!(!module.is_null(), "loadModuleFromSourceString");
    release_blob(diagnostics);
    let mut entry_point: *mut IEntryPoint = ptr::null_mut();
    // SAFETY: `module` is live, the name is null-terminated, and
    // `entry_point` is a live out-pointer that receives one reference.
    let result = unsafe {
        IModule::findEntryPointByName(module, entry_point_name.as_ptr(), &raw mut entry_point)
    };
    assert_ok(result, "findEntryPointByName", ptr::null_mut());
    let parts: [*mut IComponentType; 2] = [module.cast(), entry_point.cast()];
    let mut linked: *mut IComponentType = ptr::null_mut();
    let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
    // SAFETY: `session` is live, `parts` holds two live component types of
    // that session, whose interfaces derive from the component type with it
    // as their first base, and both out-pointers are live.
    let result = unsafe {
        ISession::createCompositeComponentType(
            session,
            parts.as_ptr(),
            SlangInt::try_from(parts.len()).unwrap_or(0),
            &raw mut linked,
            &raw mut diagnostics,
        )
    };
    assert_ok(result, "createCompositeComponentType", diagnostics);
    release_blob(diagnostics);
    let program_desc = ShaderProgramDesc {
        slangGlobalScope: linked,
        ..ShaderProgramDesc::default()
    };
    let mut shader_program: *mut IShaderProgram = ptr::null_mut();
    let mut diagnostics: *mut ISlangBlob = ptr::null_mut();
    // SAFETY: `device.device` is live, `program_desc` names the live linked
    // program of the session of the device, and both out-pointers are live.
    let result = unsafe {
        IDevice::createShaderProgram(
            device.device,
            &raw const program_desc,
            &raw mut shader_program,
            &raw mut diagnostics,
        )
    };
    assert_ok(result, "createShaderProgram", diagnostics);
    release_blob(diagnostics);
    let pipeline_desc = ComputePipelineDesc {
        program: shader_program,
        ..ComputePipelineDesc::default()
    };
    let mut pipeline: *mut IComputePipeline = ptr::null_mut();
    // SAFETY: `device.device` and `shader_program` are live, and `pipeline` is
    // a live out-pointer.
    let result = unsafe {
        IDevice::createComputePipeline(device.device, &raw const pipeline_desc, &raw mut pipeline)
    };
    assert_ok(result, "createComputePipeline", ptr::null_mut());
    Kernel {
        session,
        entry_point,
        linked,
        shader_program,
        pipeline,
    }
}

pub(super) fn queue(device: &Device) -> *mut ICommandQueue {
    let mut queue: *mut ICommandQueue = ptr::null_mut();
    // SAFETY: `device.device` is live and `queue` is a live out-pointer that
    // receives one reference.
    let result = unsafe {
        IDevice::getQueue(
            device.device,
            slang_rhi_sys::QueueType::Graphics,
            &raw mut queue,
        )
    };
    assert_ok(result, "getQueue", ptr::null_mut());
    queue
}
