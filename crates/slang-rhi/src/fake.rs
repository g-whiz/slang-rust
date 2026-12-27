//! A fake of the interfaces `IAccelerationStructure`, `IBuffer`,
//! `ICommandBuffer`, `ICommandEncoder`, `ICommandQueue`,
//! `IComputePassEncoder`, `IDevice`, `IFence`, `IMicromap`, `IQueryPool`,
//! `IRayTracingPassEncoder`, `IRenderPassEncoder`, `IRenderPipeline`, and
//! `IShaderObject` of slang-rhi for the tests under Miri.
//!
//! Each fake object is a `#[repr(C)]` struct whose first field points to a
//! static instance of the generated vtable struct of its interface, so a
//! pointer to it is a valid pointer to that interface. It counts its
//! references, frees itself when the count reaches zero, holds the references
//! that slang-rhi would hold, and records every call that the crate makes in
//! a [`Log`] that the test reads. A call that no test expects aborts the
//! process.

mod build;
mod micromap;

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_void};
use std::io::Write as _;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::slice;

#[cfg(feature = "cpu")]
use slang_compiler::GlobalSession;
use slang_compiler_sys::{ISlangUnknown, ISlangUnknownVtbl, SlangResult, SlangUUID};
use slang_rhi_sys::{
    Binding, BufferDesc, BufferUsage, CommandBufferDesc, CooperativeVectorComponentType,
    CooperativeVectorMatrixDesc, CooperativeVectorMatrixLayout, CpuAccessMode, DescriptorHandle,
    DrawArguments, FenceDesc, IAccelerationStructure, IAccelerationStructureVtbl, IBuffer,
    IBufferVtbl, ICommandBuffer, ICommandBufferVtbl, ICommandEncoder, ICommandEncoderVtbl,
    ICommandQueue, ICommandQueueVtbl, IComputePassEncoder, IComputePassEncoderVtbl,
    IComputePipeline, IDevice, IDeviceVtbl, IFence, IFenceVtbl, IPassEncoder, IPassEncoderVtbl,
    IPipelineVtbl, IQueryPool, IQueryPoolVtbl, IRayTracingPassEncoder, IRayTracingPassEncoderVtbl,
    IRayTracingPipeline, IRenderPassEncoder, IRenderPassEncoderVtbl, IRenderPipeline,
    IRenderPipelineVtbl, IResource, IResourceVtbl, IShaderObject, IShaderObjectVtbl, IShaderTable,
    MarkerColor, MemoryType, QueryPoolDesc, QueryResultState, QueryType, RenderState,
    ResourceState, ShaderOffset, SubmitDesc,
};

#[cfg(feature = "cpu")]
use crate::buffer::{self, Buffer};
#[cfg(feature = "cpu")]
use crate::command::CommandEncoder;
#[cfg(feature = "cpu")]
use crate::device::{Device, DeviceDesc, DeviceType};
#[cfg(feature = "cpu")]
use crate::owned::Owned;

#[cfg(feature = "cpu")]
pub(crate) use self::build::NativeTriangles;
pub(crate) use self::build::{NativeMicromapBuild, NativeStructureBuild};
pub(crate) use self::micromap::FakeMicromap;

/// One call that the crate made on a fake object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    AddRef {
        object: &'static str,
        count: u32,
    },
    Release {
        object: &'static str,
        count: u32,
    },
    Freed {
        object: &'static str,
    },
    Call {
        object: &'static str,
        method: &'static str,
    },
    SetData {
        object: &'static str,
        offset: (u32, u32, u32),
        data: Vec<u8>,
    },
    SetBinding {
        object: &'static str,
        offset: (u32, u32, u32),
        resource: &'static str,
        resource_count: u32,
    },
    BindPipeline {
        object: &'static str,
        pipeline: usize,
    },
    Dispatch {
        object: &'static str,
        groups: [u32; 3],
    },
    Submit {
        object: &'static str,
        command_buffers: Vec<&'static str>,
    },
    BindRenderPipeline {
        object: &'static str,
        pipeline: &'static str,
    },
    RenderState {
        object: &'static str,
        extent: [u32; 2],
        vertex: Vec<&'static str>,
        index: Option<&'static str>,
    },
    Draw {
        object: &'static str,
        indexed: bool,
        count: u32,
        instances: u32,
    },
    BindRayTracingPipeline {
        object: &'static str,
        pipeline: usize,
        table: usize,
    },
    DispatchRays {
        object: &'static str,
        ray_generation: u32,
        size: [u32; 3],
    },
    UploadBuffer {
        object: &'static str,
        buffer: &'static str,
        offset: usize,
        data: Vec<u8>,
    },
    ConvertMatrices {
        object: &'static str,
        destination: &'static str,
        source: &'static str,
        matrices: Vec<(NativeMatrix, NativeMatrix)>,
    },
    BuildAccelerationStructure {
        object: &'static str,
        build: NativeStructureBuild,
        destination: &'static str,
        scratch: (&'static str, usize),
    },
    BuildMicromap {
        object: &'static str,
        build: NativeMicromapBuild,
        destination: &'static str,
        scratch: (&'static str, usize),
    },
    SetBufferState {
        object: &'static str,
        buffer: &'static str,
        state: ResourceState,
    },
    SetDescriptorHandle {
        object: &'static str,
        offset: (u32, u32, u32),
        value: u64,
    },
    SubmitFences {
        object: &'static str,
        waits: Vec<FenceValue>,
        signals: Vec<FenceValue>,
    },
    CreateFence {
        object: &'static str,
        initial_value: u64,
        shared: bool,
    },
    WaitForFences {
        object: &'static str,
        fences: Vec<FenceValue>,
        all: bool,
        timeout: u64,
    },
    CreateBuffer {
        object: &'static str,
        size: u64,
        memory: MemoryType,
        usage: BufferUsage,
    },
    CreateQueryPool {
        object: &'static str,
        query_type: QueryType,
        count: u32,
    },
    Query {
        object: &'static str,
        method: &'static str,
        index: u32,
        count: u32,
    },
    CopyBuffer {
        object: &'static str,
        destination: BufferOffset,
        source: BufferOffset,
        size: usize,
    },
    WriteTimestamp {
        object: &'static str,
        pool: &'static str,
        index: u32,
    },
    Label {
        object: &'static str,
        method: &'static str,
        name: String,
        colour: [u32; 3],
    },
}

/// The name of a fake buffer with the offset that a call gave for it.
pub(crate) type BufferOffset = (&'static str, usize);

/// The name of a fake fence with the value that a call gave for it.
pub(crate) type FenceValue = (&'static str, u64);

/// The fields of the native descriptor of one matrix of a cooperative vector,
/// which a test compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeMatrix {
    pub(crate) counts: [u32; 2],
    pub(crate) component_type: CooperativeVectorComponentType,
    pub(crate) layout: CooperativeVectorMatrixLayout,
    pub(crate) size: usize,
    pub(crate) offset: usize,
    pub(crate) stride: usize,
}

impl NativeMatrix {
    pub(crate) fn of(raw: &CooperativeVectorMatrixDesc) -> Self {
        Self {
            counts: [raw.rowCount, raw.colCount],
            component_type: raw.componentType,
            layout: raw.layout,
            size: raw.size,
            offset: raw.offset,
            stride: raw.rowColumnStride,
        }
    }
}

impl Event {
    pub(crate) fn add_ref(object: &'static str, count: u32) -> Self {
        Self::AddRef { object, count }
    }

    pub(crate) fn release(object: &'static str, count: u32) -> Self {
        Self::Release { object, count }
    }

    pub(crate) fn freed(object: &'static str) -> Self {
        Self::Freed { object }
    }

    pub(crate) fn call(object: &'static str, method: &'static str) -> Self {
        Self::Call { object, method }
    }

    pub(crate) fn set_data(object: &'static str, offset: (u32, u32, u32), data: &[u8]) -> Self {
        Self::SetData {
            object,
            offset,
            data: data.to_vec(),
        }
    }

    pub(crate) fn set_binding(
        object: &'static str,
        offset: (u32, u32, u32),
        resource: &'static str,
        resource_count: u32,
    ) -> Self {
        Self::SetBinding {
            object,
            offset,
            resource,
            resource_count,
        }
    }

    pub(crate) fn set_buffer_state(
        object: &'static str,
        buffer: &'static str,
        state: ResourceState,
    ) -> Self {
        Self::SetBufferState {
            object,
            buffer,
            state,
        }
    }

    pub(crate) fn set_descriptor_handle(
        object: &'static str,
        offset: (u32, u32, u32),
        value: u64,
    ) -> Self {
        Self::SetDescriptorHandle {
            object,
            offset,
            value,
        }
    }

    pub(crate) fn bind_pipeline(object: &'static str, pipeline: usize) -> Self {
        Self::BindPipeline { object, pipeline }
    }

    pub(crate) fn dispatch(object: &'static str, groups: [u32; 3]) -> Self {
        Self::Dispatch { object, groups }
    }

    pub(crate) fn submit(object: &'static str, command_buffers: &[&'static str]) -> Self {
        Self::Submit {
            object,
            command_buffers: command_buffers.to_vec(),
        }
    }

    pub(crate) fn bind_render_pipeline(object: &'static str, pipeline: &'static str) -> Self {
        Self::BindRenderPipeline { object, pipeline }
    }

    /// The render state of a viewport of `extent`, as the bits of its two
    /// `f32` values, with the named vertex and index buffers.
    pub(crate) fn render_state(
        object: &'static str,
        extent: [f32; 2],
        vertex: &[&'static str],
        index: Option<&'static str>,
    ) -> Self {
        Self::RenderState {
            object,
            extent: extent.map(f32::to_bits),
            vertex: vertex.to_vec(),
            index,
        }
    }

    pub(crate) fn draw(object: &'static str, indexed: bool, count: u32, instances: u32) -> Self {
        Self::Draw {
            object,
            indexed,
            count,
            instances,
        }
    }

    pub(crate) fn bind_ray_tracing_pipeline(
        object: &'static str,
        pipeline: usize,
        table: usize,
    ) -> Self {
        Self::BindRayTracingPipeline {
            object,
            pipeline,
            table,
        }
    }

    pub(crate) fn dispatch_rays(object: &'static str, ray_generation: u32, size: [u32; 3]) -> Self {
        Self::DispatchRays {
            object,
            ray_generation,
            size,
        }
    }

    pub(crate) fn upload_buffer(
        object: &'static str,
        buffer: &'static str,
        offset: usize,
        data: &[u8],
    ) -> Self {
        Self::UploadBuffer {
            object,
            buffer,
            offset,
            data: data.to_vec(),
        }
    }

    pub(crate) fn convert_matrices(
        object: &'static str,
        destination: &'static str,
        source: &'static str,
        matrices: Vec<(NativeMatrix, NativeMatrix)>,
    ) -> Self {
        Self::ConvertMatrices {
            object,
            destination,
            source,
            matrices,
        }
    }

    pub(crate) fn submit_fences(
        object: &'static str,
        waits: &[FenceValue],
        signals: &[FenceValue],
    ) -> Self {
        Self::SubmitFences {
            object,
            waits: waits.to_vec(),
            signals: signals.to_vec(),
        }
    }

    pub(crate) fn create_fence(object: &'static str, initial_value: u64, shared: bool) -> Self {
        Self::CreateFence {
            object,
            initial_value,
            shared,
        }
    }

    pub(crate) fn wait_for_fences(
        object: &'static str,
        fences: &[FenceValue],
        all: bool,
        timeout: u64,
    ) -> Self {
        Self::WaitForFences {
            object,
            fences: fences.to_vec(),
            all,
            timeout,
        }
    }

    pub(crate) fn create_buffer(
        object: &'static str,
        size: u64,
        memory: MemoryType,
        usage: BufferUsage,
    ) -> Self {
        Self::CreateBuffer {
            object,
            size,
            memory,
            usage,
        }
    }

    pub(crate) fn create_query_pool(
        object: &'static str,
        query_type: QueryType,
        count: u32,
    ) -> Self {
        Self::CreateQueryPool {
            object,
            query_type,
            count,
        }
    }

    pub(crate) fn query(
        object: &'static str,
        method: &'static str,
        index: u32,
        count: u32,
    ) -> Self {
        Self::Query {
            object,
            method,
            index,
            count,
        }
    }

    pub(crate) fn copy_buffer(
        object: &'static str,
        destination: BufferOffset,
        source: BufferOffset,
        size: usize,
    ) -> Self {
        Self::CopyBuffer {
            object,
            destination,
            source,
            size,
        }
    }

    pub(crate) fn write_timestamp(object: &'static str, pool: &'static str, index: u32) -> Self {
        Self::WriteTimestamp {
            object,
            pool,
            index,
        }
    }

    pub(crate) fn label(
        object: &'static str,
        method: &'static str,
        name: &str,
        colour: [f32; 3],
    ) -> Self {
        Self::Label {
            object,
            method,
            name: String::from(name),
            colour: colour.map(f32::to_bits),
        }
    }
}

/// The record of the calls on the fake objects of one test, in order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Log {
    events: Rc<RefCell<Vec<Event>>>,
}

impl Log {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn events(&self) -> Vec<Event> {
        self.events.borrow().clone()
    }

    fn push(&self, event: Event) {
        self.events.borrow_mut().push(event);
    }
}

/// The fields that every fake object starts with, whatever its vtable and
/// state, so that a fake can read another fake that a binding names.
#[repr(C)]
struct Header {
    vtable: *const c_void,
    count: Cell<u32>,
    name: &'static str,
    log: Log,
}

#[repr(C)]
struct FakeObject<S> {
    header: Header,
    state: S,
}

impl<S> FakeObject<S> {
    fn create<I>(vtable: *const c_void, log: &Log, name: &'static str, state: S) -> NonNull<I> {
        let object = Box::new(Self {
            header: Header {
                vtable,
                count: Cell::new(1),
                name,
                log: log.clone(),
            },
            state,
        });
        NonNull::from(Box::leak(object)).cast::<I>()
    }

    /// Returns the fake object behind an interface pointer.
    ///
    /// # Safety
    ///
    /// `this` comes from [`FakeObject::create`] with the same `S`, and the
    /// object is not freed while the returned reference lives. Breaking
    /// either is undefined behaviour.
    unsafe fn from_this<'a, I>(this: *mut I) -> &'a Self {
        // SAFETY: the caller guarantees that `this` points to a live
        // `FakeObject<S>`, which `create` allocated as one `Box`, and the
        // object is only read through shared references and cells.
        unsafe { &*this.cast::<Self>() }
    }
}

/// Returns the header of any fake object.
///
/// # Safety
///
/// `this` points to a live fake object of this module. Breaking this is
/// undefined behaviour.
unsafe fn header<'a, I>(this: *mut I) -> &'a Header {
    // SAFETY: every fake object is a `#[repr(C)]` struct that starts with a
    // `Header`, and the caller guarantees that it is live.
    unsafe { &*this.cast::<Header>() }
}

/// A vtable in a `static`, which may hold the raw pointers of placeholder
/// slots.
#[repr(transparent)]
struct Shared<V>(V);

// SAFETY: a vtable of the fake is written once, when the program starts, and
// only read afterwards, and its placeholder pointers are null and never
// dereferenced, so reads from several threads are sound.
unsafe impl<V> Sync for Shared<V> {}

macro_rules! unwinding {
    ($name:ident, $($argument:ident),+) => {
        /// Converts a function of the fake, defined with the non-unwinding ABI
        /// so that a panic in it aborts, to the unwinding type of the vtable
        /// field that holds it.
        const fn $name<$($argument,)+ R>(
            function: unsafe extern "system" fn($($argument),+) -> R,
        ) -> unsafe extern "system-unwind" fn($($argument),+) -> R {
            // SAFETY: the two types differ only in the unwinding form of one
            // calling convention, and a caller through the unwinding form may
            // call a function of the non-unwinding form, as the standard
            // library documents for function pointers.
            unsafe {
                std::mem::transmute::<
                    unsafe extern "system" fn($($argument),+) -> R,
                    unsafe extern "system-unwind" fn($($argument),+) -> R,
                >(function)
            }
        }
    };
}

unwinding!(unwinding1, A);
unwinding!(unwinding2, A, B);
unwinding!(unwinding3, A, B, C);
unwinding!(unwinding4, A, B, C, D);
unwinding!(unwinding5, A, B, C, D, E);
unwinding!(unwinding6, A, B, C, D, E, F);
unwinding!(unwinding7, A, B, C, D, E, F, G);
unwinding!(unwinding8, A, B, C, D, E, F, G, H);

fn unexpected() -> ! {
    #[expect(
        clippy::let_underscore_must_use,
        let_underscore_drop,
        reason = "the process aborts next whether or not the message reaches standard error"
    )]
    let _ = std::io::stderr()
        .write_all(b"the fake of slang-rhi received a call that no test expects\n");
    std::process::abort()
}

unsafe extern "system" fn unexpected1<A, R>(_: A) -> R {
    unexpected()
}

unsafe extern "system" fn unexpected2<A, B, R>(_: A, _: B) -> R {
    unexpected()
}

unsafe extern "system" fn unexpected3<A, B, C, R>(_: A, _: B, _: C) -> R {
    unexpected()
}

unsafe extern "system" fn unexpected4<A, B, C, D, R>(_: A, _: B, _: C, _: D) -> R {
    unexpected()
}

unsafe extern "system" fn unexpected5<A, B, C, D, E, R>(_: A, _: B, _: C, _: D, _: E) -> R {
    unexpected()
}

unsafe extern "system" fn unexpected6<A, B, C, D, E, F, R>(
    _: A,
    _: B,
    _: C,
    _: D,
    _: E,
    _: F,
) -> R {
    unexpected()
}

unsafe extern "system" fn unexpected7<A, B, C, D, E, F, G, R>(
    _: A,
    _: B,
    _: C,
    _: D,
    _: E,
    _: F,
    _: G,
) -> R {
    unexpected()
}

unsafe extern "system" fn unexpected8<A, B, C, D, E, F, G, H, R>(
    _: A,
    _: B,
    _: C,
    _: D,
    _: E,
    _: F,
    _: G,
    _: H,
) -> R {
    unexpected()
}

unsafe extern "system" fn query_interface(
    _: *mut ISlangUnknown,
    _: *const SlangUUID,
    out: *mut *mut c_void,
) -> SlangResult {
    // SAFETY: the crate passes a live out-pointer, as `queryInterface`
    // requires.
    unsafe { out.write(ptr::null_mut()) };
    SlangResult::SLANG_E_NO_INTERFACE
}

unsafe extern "system" fn add_ref(this: *mut ISlangUnknown) -> u32 {
    // SAFETY: every vtable of the fake that names this function belongs to a
    // fake object, which the contract of slang-rhi keeps alive during the
    // call.
    let header = unsafe { header(this) };
    let count = header.count.get() + 1;
    header.count.set(count);
    header.log.push(Event::add_ref(header.name, count));
    count
}

unsafe extern "system" fn release<S>(this: *mut ISlangUnknown) -> u32 {
    // SAFETY: as in `add_ref`, and the vtable that names this function
    // belongs to a `FakeObject<S>`.
    let object = unsafe { FakeObject::<S>::from_this(this) };
    let count = object.header.count.get() - 1;
    object.header.count.set(count);
    object
        .header
        .log
        .push(Event::release(object.header.name, count));
    if count == 0 {
        object.header.log.push(Event::freed(object.header.name));
        // SAFETY: the count reached zero, so no reference to the object
        // remains, and `create` allocated it as a `Box` of this type. The
        // shared reference `object` is not used after this point.
        drop(unsafe { Box::from_raw(this.cast::<FakeObject<S>>()) });
    }
    count
}

const fn unknown_vtable<S>() -> ISlangUnknownVtbl {
    ISlangUnknownVtbl {
        queryInterface: unwinding3(query_interface),
        addRef: unwinding1(add_ref),
        release: unwinding1(release::<S>),
    }
}

/// A fake `IBuffer`, which holds only its device address, if it has one.
pub(crate) struct FakeBuffer;

/// The device address of a fake buffer.
type BufferState = Option<u64>;

static BUFFER_VTABLE: Shared<IBufferVtbl> = Shared(IBufferVtbl {
    base: IResourceVtbl {
        base: unknown_vtable::<BufferState>(),
        getNativeHandle: unwinding2(unexpected2),
    },
    getDesc: unwinding1(unexpected1),
    getSharedHandle: unwinding2(unexpected2),
    getDeviceAddress: unwinding1(buffer_get_device_address),
    getDescriptorHandle: ptr::null(),
});

unsafe extern "system" fn buffer_get_device_address(this: *mut IBuffer) -> u64 {
    // SAFETY: `BUFFER_VTABLE` belongs to a live fake buffer only.
    let object = unsafe { FakeObject::<BufferState>::from_this(this) };
    object.state.unwrap_or_else(|| unexpected())
}

impl FakeBuffer {
    /// Creates a fake buffer with one reference, which the caller owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IBuffer> {
        Self::with_state(log, name, None)
    }

    fn with_state(log: &Log, name: &'static str, state: BufferState) -> NonNull<IBuffer> {
        FakeObject::create(
            (&raw const BUFFER_VTABLE).cast::<c_void>(),
            log,
            name,
            state,
        )
    }

    /// Releases one reference of a fake buffer.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake buffer, and the caller owns the reference that
    /// this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<IBuffer>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { IBuffer::release(raw.as_ptr()) };
    }
}

/// A fake `IAccelerationStructure`, which holds nothing.
pub(crate) struct FakeAccelerationStructure;

static ACCELERATION_STRUCTURE_VTABLE: Shared<IAccelerationStructureVtbl> =
    Shared(IAccelerationStructureVtbl {
        base: IResourceVtbl {
            base: unknown_vtable::<()>(),
            getNativeHandle: unwinding2(unexpected2),
        },
        getDesc: unwinding1(unexpected1),
        getHandle: ptr::null(),
        getDeviceAddress: unwinding1(unexpected1),
        getDescriptorHandle: unwinding2(unexpected2),
    });

impl FakeAccelerationStructure {
    /// Creates a fake acceleration structure with one reference, which the
    /// caller owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IAccelerationStructure> {
        FakeObject::create(
            (&raw const ACCELERATION_STRUCTURE_VTABLE).cast::<c_void>(),
            log,
            name,
            (),
        )
    }
}

/// The object of a parameter of a fake shader object, at its binding range
/// index and array index.
type SubObject = ((u32, u32), NonNull<IShaderObject>);

/// The state of a fake shader object: the objects of its entry points, its
/// objects of parameters by binding range index and array index, the
/// resources that its bindings hold, each with a reference that the object
/// owns, and whether a binding fails.
#[derive(Default)]
struct ShaderObjectState {
    entry_points: RefCell<Vec<NonNull<IShaderObject>>>,
    objects: RefCell<Vec<SubObject>>,
    held: RefCell<Vec<NonNull<IResource>>>,
    fail_bindings: Cell<bool>,
}

impl Drop for ShaderObjectState {
    fn drop(&mut self) {
        for entry_point in self.entry_points.take() {
            // SAFETY: the object owns one reference to each entry point, and
            // releases it once, here.
            unsafe { IShaderObject::release(entry_point.as_ptr()) };
        }
        for (_, object) in self.objects.take() {
            // SAFETY: the object owns one reference to each object of a
            // parameter, and releases it once, here.
            unsafe { IShaderObject::release(object.as_ptr()) };
        }
        for resource in self.held.take() {
            // SAFETY: the object owns one reference to each resource that a
            // binding named, and releases it once, here.
            unsafe { IResource::release(resource.as_ptr()) };
        }
    }
}

/// A fake `IShaderObject`.
pub(crate) struct FakeShaderObject;

static SHADER_OBJECT_VTABLE: Shared<IShaderObjectVtbl> = Shared(IShaderObjectVtbl {
    base: unknown_vtable::<ShaderObjectState>(),
    getElementTypeLayout: unwinding1(unexpected1),
    getContainerType: unwinding1(unexpected1),
    getEntryPointCount: unwinding1(shader_object_entry_point_count),
    getEntryPoint: unwinding3(shader_object_entry_point),
    setData: unwinding4(shader_object_set_data),
    getObject: unwinding3(shader_object_object),
    setObject: unwinding3(unexpected3),
    setBinding: unwinding3(shader_object_set_binding),
    setDescriptorHandle: unwinding3(shader_object_set_descriptor_handle),
    reserveData: unwinding4(unexpected4),
    setSpecializationArgs: unwinding4(unexpected4),
    getRawData: unwinding1(unexpected1),
    getSize: unwinding1(unexpected1),
    setConstantBufferOverride: unwinding2(unexpected2),
    finalize: unwinding1(unexpected1),
    isFinalized: unwinding1(unexpected1),
});

type ShaderObjectObject = FakeObject<ShaderObjectState>;

fn offset_tuple(offset: &ShaderOffset) -> (u32, u32, u32) {
    (
        offset.uniformOffset,
        offset.bindingRangeIndex,
        offset.bindingArrayIndex,
    )
}

unsafe extern "system" fn shader_object_entry_point_count(this: *mut IShaderObject) -> u32 {
    // SAFETY: `SHADER_OBJECT_VTABLE` belongs to a live fake shader object
    // only.
    let object = unsafe { ShaderObjectObject::from_this(this) };
    u32::try_from(object.state.entry_points.borrow().len()).unwrap_or(u32::MAX)
}

unsafe extern "system" fn shader_object_entry_point(
    this: *mut IShaderObject,
    index: u32,
    out: *mut *mut IShaderObject,
) -> SlangResult {
    // SAFETY: as in `shader_object_entry_point_count`.
    let object = unsafe { ShaderObjectObject::from_this(this) };
    let entry_point = usize::try_from(index)
        .ok()
        .and_then(|index| object.state.entry_points.borrow().get(index).copied());
    let Some(entry_point) = entry_point else {
        return SlangResult::SLANG_E_INVALID_ARG;
    };
    // SAFETY: the object owns a reference to the live entry point, and the
    // reference that this adds is the one that the caller receives.
    unsafe { IShaderObject::addRef(entry_point.as_ptr()) };
    // SAFETY: the crate passes a live out-pointer.
    unsafe { out.write(entry_point.as_ptr()) };
    SlangResult::SLANG_OK
}

unsafe extern "system" fn shader_object_object(
    this: *mut IShaderObject,
    offset: *const ShaderOffset,
    out: *mut *mut IShaderObject,
) -> SlangResult {
    // SAFETY: as in `shader_object_entry_point_count`.
    let object = unsafe { ShaderObjectObject::from_this(this) };
    // SAFETY: the crate passes a live offset.
    let offset = unsafe { &*offset };
    let key = (offset.bindingRangeIndex, offset.bindingArrayIndex);
    let found = object
        .state
        .objects
        .borrow()
        .iter()
        .find(|(position, _)| *position == key)
        .map(|(_, found)| *found);
    let raw = found.map_or(ptr::null_mut(), |found| {
        // SAFETY: the object owns a reference to the live object of the
        // parameter, and the reference that this adds is the one that the
        // caller receives.
        unsafe { IShaderObject::addRef(found.as_ptr()) };
        found.as_ptr()
    });
    // SAFETY: the crate passes a live out-pointer. Like slang-rhi, the fake
    // writes null and succeeds for an entry without an object.
    unsafe { out.write(raw) };
    SlangResult::SLANG_OK
}

unsafe extern "system" fn shader_object_set_data(
    this: *mut IShaderObject,
    offset: *const ShaderOffset,
    data: *const c_void,
    size: usize,
) -> SlangResult {
    // SAFETY: as in `shader_object_entry_point_count`.
    let object = unsafe { ShaderObjectObject::from_this(this) };
    // SAFETY: the crate passes a live offset.
    let offset = unsafe { &*offset };
    // SAFETY: the crate passes `size` readable bytes at `data`, as the
    // contract of `setData` requires.
    let data = unsafe { slice::from_raw_parts(data.cast::<u8>(), size) };
    object.header.log.push(Event::set_data(
        object.header.name,
        offset_tuple(offset),
        data,
    ));
    SlangResult::SLANG_OK
}

unsafe extern "system" fn shader_object_set_descriptor_handle(
    this: *mut IShaderObject,
    offset: *const ShaderOffset,
    handle: *const DescriptorHandle,
) -> SlangResult {
    // SAFETY: as in `shader_object_entry_point_count`.
    let object = unsafe { ShaderObjectObject::from_this(this) };
    // SAFETY: the crate passes a live offset.
    let offset = unsafe { &*offset };
    // SAFETY: the crate passes a live handle.
    let handle = unsafe { &*handle };
    object.header.log.push(Event::set_descriptor_handle(
        object.header.name,
        offset_tuple(offset),
        handle.value,
    ));
    SlangResult::SLANG_OK
}

unsafe extern "system" fn shader_object_set_binding(
    this: *mut IShaderObject,
    offset: *const ShaderOffset,
    binding: *const Binding,
) -> SlangResult {
    // SAFETY: as in `shader_object_entry_point_count`.
    let object = unsafe { ShaderObjectObject::from_this(this) };
    // SAFETY: the crate passes a live offset.
    let offset = unsafe { &*offset };
    if object.state.fail_bindings.get() {
        return SlangResult::SLANG_FAIL;
    }
    // SAFETY: the crate passes a live binding.
    let binding = unsafe { &*binding };
    let Some(resource) = NonNull::new(binding.resource) else {
        return SlangResult::SLANG_E_INVALID_ARG;
    };
    // SAFETY: the binding names a live fake object, to which the caller
    // keeps a reference through the call, and the reference that this adds
    // is the one that the shader object holds, as slang-rhi does.
    unsafe { IResource::addRef(resource.as_ptr()) };
    object.state.held.borrow_mut().push(resource);
    // SAFETY: the resource is a live fake object.
    let resource = unsafe { header(resource.as_ptr()) };
    object.header.log.push(Event::set_binding(
        object.header.name,
        offset_tuple(offset),
        resource.name,
        resource.count.get(),
    ));
    SlangResult::SLANG_OK
}

impl FakeShaderObject {
    /// Creates a fake shader object with one reference, which the caller
    /// owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IShaderObject> {
        FakeObject::create(
            (&raw const SHADER_OBJECT_VTABLE).cast::<c_void>(),
            log,
            name,
            ShaderObjectState::default(),
        )
    }

    /// Adds `entry_point` as the next entry point of `root`, which takes a
    /// reference of its own to it.
    pub(crate) fn add_entry_point(
        root: NonNull<IShaderObject>,
        entry_point: NonNull<IShaderObject>,
    ) {
        // SAFETY: the test passes two live fake shader objects, and the
        // reference that this adds is the one that `root` owns.
        unsafe { IShaderObject::addRef(entry_point.as_ptr()) };
        // SAFETY: `root` is a live fake shader object.
        let root = unsafe { ShaderObjectObject::from_this(root.as_ptr()) };
        root.state.entry_points.borrow_mut().push(entry_point);
    }

    /// Adds `object` as the object of the parameter at the binding range
    /// `range` and the array index `index` of `parent`, which takes a
    /// reference of its own to it.
    pub(crate) fn add_object(
        parent: NonNull<IShaderObject>,
        (range, index): (u32, u32),
        object: NonNull<IShaderObject>,
    ) {
        // SAFETY: the test passes two live fake shader objects, and the
        // reference that this adds is the one that `parent` owns.
        unsafe { IShaderObject::addRef(object.as_ptr()) };
        // SAFETY: `parent` is a live fake shader object.
        let parent = unsafe { ShaderObjectObject::from_this(parent.as_ptr()) };
        parent
            .state
            .objects
            .borrow_mut()
            .push(((range, index), object));
    }

    /// Makes every later binding of the fake shader object `raw` fail when
    /// `fail` is true, and succeed otherwise.
    pub(crate) fn fail_bindings(raw: NonNull<IShaderObject>, fail: bool) {
        // SAFETY: the test passes a live fake shader object.
        let object = unsafe { ShaderObjectObject::from_this(raw.as_ptr()) };
        object.state.fail_bindings.set(fail);
    }

    /// Releases one reference of a fake shader object.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake shader object, and the caller owns the reference
    /// that this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<IShaderObject>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { IShaderObject::release(raw.as_ptr()) };
    }
}

/// The state of a fake pass encoder: its current root shader object, which
/// it owns, and whether `bindPipeline` returns null.
struct PassState {
    root: Cell<NonNull<IShaderObject>>,
    null_binds: Cell<bool>,
}

impl Drop for PassState {
    fn drop(&mut self) {
        // SAFETY: the pass owns one reference to its current root object and
        // releases it once, here.
        unsafe { IShaderObject::release(self.root.get().as_ptr()) };
    }
}

/// A fake `IComputePassEncoder`.
pub(crate) struct FakePass;

static PASS_VTABLE: Shared<IComputePassEncoderVtbl> = Shared(IComputePassEncoderVtbl {
    base: IPassEncoderVtbl {
        base: unknown_vtable::<PassState>(),
        pushDebugGroup: unwinding3(unexpected3),
        popDebugGroup: unwinding1(unexpected1),
        insertDebugMarker: unwinding3(unexpected3),
        writeTimestamp: unwinding3(unexpected3),
        end: unwinding1(pass_end),
    },
    bindPipeline: unwinding2(pass_bind_pipeline),
    bindPipeline_root: unwinding3(unexpected3),
    dispatchCompute: unwinding4(pass_dispatch),
    dispatchComputeIndirect: ptr::null(),
});

type PassObject = FakeObject<PassState>;

unsafe extern "system" fn pass_end(this: *mut IPassEncoder) {
    // SAFETY: `PASS_VTABLE` belongs to a live fake pass only.
    let header = unsafe { header(this) };
    header.log.push(Event::call(header.name, "end"));
}

unsafe extern "system" fn pass_bind_pipeline(
    this: *mut IComputePassEncoder,
    pipeline: *mut IComputePipeline,
) -> *mut IShaderObject {
    // SAFETY: `PASS_VTABLE` belongs to a live fake pass only.
    let object = unsafe { PassObject::from_this(this) };
    object
        .header
        .log
        .push(Event::bind_pipeline(object.header.name, pipeline.addr()));
    if object.state.null_binds.get() {
        ptr::null_mut()
    } else {
        object.state.root.get().as_ptr()
    }
}

unsafe extern "system" fn pass_dispatch(this: *mut IComputePassEncoder, x: u32, y: u32, z: u32) {
    // SAFETY: `PASS_VTABLE` belongs to a live fake pass only.
    let header = unsafe { header(this) };
    header.log.push(Event::dispatch(header.name, [x, y, z]));
}

impl FakePass {
    /// Creates a fake compute pass encoder with one reference, which the
    /// caller owns, and a root shader object named `root`.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IComputePassEncoder> {
        let root = FakeShaderObject::create(&Log::new(), "root");
        FakeObject::create(
            (&raw const PASS_VTABLE).cast::<c_void>(),
            log,
            name,
            PassState {
                root: Cell::new(root),
                null_binds: Cell::new(false),
            },
        )
    }

    /// Makes `bindPipeline` of the fake pass return null.
    pub(crate) fn answer_binds_with_null(raw: NonNull<IComputePassEncoder>) {
        // SAFETY: the test passes a live fake pass.
        let object = unsafe { PassObject::from_this(raw.as_ptr()) };
        object.state.null_binds.set(true);
    }

    /// Releases one reference of a fake pass.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake pass, and the caller owns the reference that this
    /// releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<IComputePassEncoder>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { IComputePassEncoder::release(raw.as_ptr()) };
    }
}

/// A fake `IRayTracingPassEncoder`, with the state of a fake compute pass.
pub(crate) struct FakeRayTracingPass;

static RAY_TRACING_PASS_VTABLE: Shared<IRayTracingPassEncoderVtbl> =
    Shared(IRayTracingPassEncoderVtbl {
        base: IPassEncoderVtbl {
            base: unknown_vtable::<PassState>(),
            pushDebugGroup: unwinding3(unexpected3),
            popDebugGroup: unwinding1(unexpected1),
            insertDebugMarker: unwinding3(unexpected3),
            writeTimestamp: unwinding3(unexpected3),
            end: unwinding1(pass_end),
        },
        bindPipeline: unwinding3(ray_tracing_pass_bind_pipeline),
        bindPipeline_root: unwinding4(unexpected4),
        dispatchRays: unwinding5(ray_tracing_pass_dispatch_rays),
    });

unsafe extern "system" fn ray_tracing_pass_bind_pipeline(
    this: *mut IRayTracingPassEncoder,
    pipeline: *mut IRayTracingPipeline,
    table: *mut IShaderTable,
) -> *mut IShaderObject {
    // SAFETY: `RAY_TRACING_PASS_VTABLE` belongs to a live fake ray tracing
    // pass only.
    let object = unsafe { PassObject::from_this(this) };
    object.header.log.push(Event::bind_ray_tracing_pipeline(
        object.header.name,
        pipeline.addr(),
        table.addr(),
    ));
    if object.state.null_binds.get() {
        ptr::null_mut()
    } else {
        object.state.root.get().as_ptr()
    }
}

unsafe extern "system" fn ray_tracing_pass_dispatch_rays(
    this: *mut IRayTracingPassEncoder,
    ray_generation: u32,
    width: u32,
    height: u32,
    depth: u32,
) {
    // SAFETY: `RAY_TRACING_PASS_VTABLE` belongs to a live fake ray tracing
    // pass only.
    let header = unsafe { header(this) };
    header.log.push(Event::dispatch_rays(
        header.name,
        ray_generation,
        [width, height, depth],
    ));
}

impl FakeRayTracingPass {
    /// Creates a fake ray tracing pass encoder with one reference, which the
    /// caller owns, and a root shader object named `root`.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IRayTracingPassEncoder> {
        let root = FakeShaderObject::create(&Log::new(), "root");
        FakeObject::create(
            (&raw const RAY_TRACING_PASS_VTABLE).cast::<c_void>(),
            log,
            name,
            PassState {
                root: Cell::new(root),
                null_binds: Cell::new(false),
            },
        )
    }

    /// Makes `bindPipeline` of the fake pass return null.
    pub(crate) fn answer_binds_with_null(raw: NonNull<IRayTracingPassEncoder>) {
        // SAFETY: the test passes a live fake ray tracing pass.
        let object = unsafe { PassObject::from_this(raw.as_ptr()) };
        object.state.null_binds.set(true);
    }

    /// Releases one reference of a fake ray tracing pass.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake ray tracing pass, and the caller owns the
    /// reference that this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<IRayTracingPassEncoder>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { IRayTracingPassEncoder::release(raw.as_ptr()) };
    }
}

/// A fake `ICommandBuffer`, which holds nothing.
pub(crate) struct FakeCommandBuffer;

static COMMAND_BUFFER_VTABLE: Shared<ICommandBufferVtbl> = Shared(ICommandBufferVtbl {
    base: unknown_vtable::<()>(),
    getDesc: unwinding1(unexpected1),
    getNativeHandle: unwinding2(unexpected2),
});

impl FakeCommandBuffer {
    /// Creates a fake command buffer with one reference, which the caller
    /// owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<ICommandBuffer> {
        FakeObject::create(
            (&raw const COMMAND_BUFFER_VTABLE).cast::<c_void>(),
            log,
            name,
            (),
        )
    }
}

/// The state of a fake command encoder: whether an upload fails, and what
/// `finish` answers.
#[derive(Default)]
struct EncoderState {
    fail_uploads: Cell<bool>,
    finish_answer: Cell<Answer>,
}

/// A fake `ICommandEncoder`, which records uploads, copies of buffers,
/// conversions of matrices, global barriers, builds of acceleration structures
/// of triangles and of micromaps, timestamps, and debug groups and markers, and
/// finishes only.
pub(crate) struct FakeEncoder;

static ENCODER_VTABLE: Shared<ICommandEncoderVtbl> = Shared(ICommandEncoderVtbl {
    base: unknown_vtable::<EncoderState>(),
    getDesc: unwinding1(unexpected1),
    beginRenderPass: unwinding2(unexpected2),
    beginComputePass: unwinding1(unexpected1),
    beginRayTracingPass: unwinding1(unexpected1),
    copyBuffer: unwinding6(encoder_copy_buffer),
    copyTexture: ptr::null(),
    copyTextureToBuffer: ptr::null(),
    copyBufferToTexture: ptr::null(),
    uploadTextureData: ptr::null(),
    uploadBufferData: unwinding5(encoder_upload_buffer_data),
    clearBuffer: ptr::null(),
    clearTextureFloat: ptr::null(),
    clearTextureUint: ptr::null(),
    clearTextureSint: ptr::null(),
    clearTextureDepthStencil: ptr::null(),
    resolveQuery: unwinding6(unexpected6),
    buildAccelerationStructure: build::encoder_build_acceleration_structure as *const c_void,
    buildMicromap: build::encoder_build_micromap as *const c_void,
    copyAccelerationStructure: unwinding4(unexpected4),
    queryAccelerationStructureProperties: unwinding5(unexpected5),
    executeClusterOperation: unwinding2(unexpected2),
    convertCooperativeVectorMatrix: unwinding6(encoder_convert_cooperative_vector_matrix),
    setBufferState: unwinding3(encoder_set_buffer_state),
    setTextureState: ptr::null(),
    globalBarrier: unwinding1(encoder_global_barrier),
    aliasResources: unwinding5(unexpected5),
    pushDebugGroup: unwinding3(encoder_push_debug_group),
    popDebugGroup: unwinding1(encoder_pop_debug_group),
    insertDebugMarker: unwinding3(encoder_insert_debug_marker),
    writeTimestamp: unwinding3(encoder_write_timestamp),
    executeCallback: unwinding2(unexpected2),
    finish: unwinding3(encoder_finish),
    getNativeHandle: unwinding2(unexpected2),
});

type EncoderObject = FakeObject<EncoderState>;

unsafe extern "system" fn encoder_upload_buffer_data(
    this: *mut ICommandEncoder,
    destination: *mut IBuffer,
    offset: usize,
    size: usize,
    data: *const c_void,
) -> SlangResult {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let object = unsafe { EncoderObject::from_this(this) };
    if object.state.fail_uploads.get() {
        object
            .header
            .log
            .push(Event::call(object.header.name, "uploadBufferData"));
        return SlangResult::SLANG_E_OUT_OF_MEMORY;
    }
    // SAFETY: the crate passes `size` readable bytes at `data`, as the
    // contract of `uploadBufferData` requires.
    let data = unsafe { slice::from_raw_parts(data.cast::<u8>(), size) };
    // SAFETY: the crate passes a live fake buffer.
    let buffer = unsafe { header(destination) };
    object.header.log.push(Event::upload_buffer(
        object.header.name,
        buffer.name,
        offset,
        data,
    ));
    SlangResult::SLANG_OK
}

unsafe extern "system" fn encoder_convert_cooperative_vector_matrix(
    this: *mut ICommandEncoder,
    destination: *mut IBuffer,
    destinations: *const CooperativeVectorMatrixDesc,
    source: *mut IBuffer,
    sources: *const CooperativeVectorMatrixDesc,
    count: u32,
) {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let object = unsafe { EncoderObject::from_this(this) };
    let count = usize::try_from(count).expect("the count fits");
    // SAFETY: the crate passes `count` readable descriptors at
    // `destinations`.
    let destinations = unsafe { slice::from_raw_parts(destinations, count) };
    // SAFETY: the crate passes `count` readable descriptors at `sources`.
    let sources = unsafe { slice::from_raw_parts(sources, count) };
    // SAFETY: the crate passes a live fake buffer.
    let destination = unsafe { header(destination) };
    // SAFETY: the crate passes a live fake buffer.
    let source = unsafe { header(source) };
    object.header.log.push(Event::convert_matrices(
        object.header.name,
        destination.name,
        source.name,
        destinations
            .iter()
            .zip(sources)
            .map(|(to, from)| (NativeMatrix::of(to), NativeMatrix::of(from)))
            .collect(),
    ));
}

unsafe extern "system" fn encoder_set_buffer_state(
    this: *mut ICommandEncoder,
    buffer: *mut IBuffer,
    state: ResourceState,
) {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let encoder = unsafe { header(this) };
    // SAFETY: the crate passes a live fake buffer.
    let buffer = unsafe { header(buffer) };
    encoder
        .log
        .push(Event::set_buffer_state(encoder.name, buffer.name, state));
}

unsafe extern "system" fn encoder_global_barrier(this: *mut ICommandEncoder) {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let header = unsafe { header(this) };
    header.log.push(Event::call(header.name, "globalBarrier"));
}

unsafe extern "system" fn encoder_copy_buffer(
    this: *mut ICommandEncoder,
    destination: *mut IBuffer,
    destination_offset: usize,
    source: *mut IBuffer,
    source_offset: usize,
    size: usize,
) {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let encoder = unsafe { header(this) };
    // SAFETY: the crate passes a live fake buffer.
    let destination = unsafe { header(destination) }.name;
    // SAFETY: as above.
    let source = unsafe { header(source) }.name;
    encoder.log.push(Event::copy_buffer(
        encoder.name,
        (destination, destination_offset),
        (source, source_offset),
        size,
    ));
}

unsafe extern "system" fn encoder_write_timestamp(
    this: *mut ICommandEncoder,
    pool: *mut IQueryPool,
    index: u32,
) {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let encoder = unsafe { header(this) };
    // SAFETY: the crate passes a live fake query pool.
    let pool = unsafe { header(pool) }.name;
    encoder
        .log
        .push(Event::write_timestamp(encoder.name, pool, index));
}

unsafe extern "system" fn encoder_finish(
    this: *mut ICommandEncoder,
    _desc: *const CommandBufferDesc,
    out_command_buffer: *mut *mut ICommandBuffer,
) -> SlangResult {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let object = unsafe { EncoderObject::from_this(this) };
    let header = &object.header;
    header.log.push(Event::call(header.name, "finish"));
    // SAFETY: the crate passes a live out-pointer.
    unsafe {
        object
            .state
            .finish_answer
            .get()
            .give(out_command_buffer, || {
                FakeCommandBuffer::create(&header.log, "commands").as_ptr()
            })
    }
}

/// Records the call `method` of the fake encoder `this` with a name and a
/// colour.
///
/// # Safety
///
/// `this` points to a live fake encoder, `name` to a C string, and `colour` to
/// a live value. Breaking any of these is undefined behaviour.
unsafe fn record_label(
    this: *mut ICommandEncoder,
    method: &'static str,
    name: *const c_char,
    colour: *const MarkerColor,
) {
    // SAFETY: the caller guarantees that `this` points to a live fake encoder.
    let encoder = unsafe { header(this) };
    // SAFETY: the caller guarantees that `name` points to a C string.
    let name = unsafe { CStr::from_ptr(name) };
    // SAFETY: the caller guarantees that `colour` points to a live value.
    let MarkerColor { r, g, b } = unsafe { *colour };
    encoder.log.push(Event::label(
        encoder.name,
        method,
        &name.to_string_lossy(),
        [r, g, b],
    ));
}

unsafe extern "system" fn encoder_push_debug_group(
    this: *mut ICommandEncoder,
    name: *const c_char,
    colour: *const MarkerColor,
) {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only, and the
    // crate passes a C string and a live colour.
    unsafe { record_label(this, "pushDebugGroup", name, colour) };
}

unsafe extern "system" fn encoder_insert_debug_marker(
    this: *mut ICommandEncoder,
    name: *const c_char,
    colour: *const MarkerColor,
) {
    // SAFETY: as in `encoder_push_debug_group`.
    unsafe { record_label(this, "insertDebugMarker", name, colour) };
}

unsafe extern "system" fn encoder_pop_debug_group(this: *mut ICommandEncoder) {
    // SAFETY: `ENCODER_VTABLE` belongs to a live fake encoder only.
    let header = unsafe { header(this) };
    header.log.push(Event::call(header.name, "popDebugGroup"));
}

impl FakeEncoder {
    /// Creates a fake command encoder with one reference, which the caller
    /// owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<ICommandEncoder> {
        FakeObject::create(
            (&raw const ENCODER_VTABLE).cast::<c_void>(),
            log,
            name,
            EncoderState::default(),
        )
    }

    /// Makes every later upload of the fake encoder `raw` fail with
    /// `SLANG_E_OUT_OF_MEMORY`.
    pub(crate) fn answer_uploads_with_out_of_memory(raw: NonNull<ICommandEncoder>) {
        // SAFETY: the test passes a live fake encoder.
        let object = unsafe { EncoderObject::from_this(raw.as_ptr()) };
        object.state.fail_uploads.set(true);
    }

    /// Makes every later `finish` of the fake encoder `raw` succeed with a
    /// null command buffer.
    pub(crate) fn answer_finish_with_null(raw: NonNull<ICommandEncoder>) {
        // SAFETY: the test passes a live fake encoder.
        let object = unsafe { EncoderObject::from_this(raw.as_ptr()) };
        object.state.finish_answer.set(Answer::Null);
    }

    /// Makes every later `finish` of the fake encoder `raw` fail with
    /// `SLANG_FAIL`.
    pub(crate) fn answer_finish_with_failure(raw: NonNull<ICommandEncoder>) {
        // SAFETY: the test passes a live fake encoder.
        let object = unsafe { EncoderObject::from_this(raw.as_ptr()) };
        object.state.finish_answer.set(Answer::Failure);
    }

    /// Releases one reference of a fake command encoder.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake command encoder, and the caller owns the reference
    /// that this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<ICommandEncoder>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { ICommandEncoder::release(raw.as_ptr()) };
    }
}

/// The state of a fake command queue: the command buffers that it received,
/// each with a reference that the queue owns, as slang-rhi keeps one until a
/// command buffer has run.
#[derive(Default)]
struct QueueState {
    in_flight: RefCell<Vec<NonNull<ICommandBuffer>>>,
    fail_submits: Cell<bool>,
    fail_waits: Cell<bool>,
}

impl Drop for QueueState {
    fn drop(&mut self) {
        for command_buffer in self.in_flight.take() {
            // SAFETY: the queue owns one reference to each command buffer that
            // it received, and releases it once, here.
            unsafe { ICommandBuffer::release(command_buffer.as_ptr()) };
        }
    }
}

/// A fake `ICommandQueue`.
pub(crate) struct FakeQueue;

static QUEUE_VTABLE: Shared<ICommandQueueVtbl> = Shared(ICommandQueueVtbl {
    base: unknown_vtable::<QueueState>(),
    getType: unwinding1(unexpected1),
    createCommandEncoder: unwinding3(unexpected3),
    submit: unwinding2(queue_submit),
    waitOnHost: unwinding1(queue_wait_on_host),
    getNativeHandle: unwinding2(unexpected2),
    getTimestampCalibration: unwinding2(unexpected2),
});

type QueueObject = FakeObject<QueueState>;

unsafe extern "system" fn queue_wait_on_host(this: *mut ICommandQueue) -> SlangResult {
    // SAFETY: `QUEUE_VTABLE` belongs to a live fake queue only.
    let object = unsafe { QueueObject::from_this(this) };
    object
        .header
        .log
        .push(Event::call(object.header.name, "waitOnHost"));
    if object.state.fail_waits.get() {
        SlangResult::SLANG_FAIL
    } else {
        SlangResult::SLANG_OK
    }
}

unsafe extern "system" fn queue_submit(
    this: *mut ICommandQueue,
    desc: *const SubmitDesc,
) -> SlangResult {
    // SAFETY: `QUEUE_VTABLE` belongs to a live fake queue only.
    let object = unsafe { QueueObject::from_this(this) };
    if object.state.fail_submits.get() {
        object
            .header
            .log
            .push(Event::call(object.header.name, "submit"));
        return SlangResult::SLANG_FAIL;
    }
    // SAFETY: the crate passes a live descriptor.
    let desc = unsafe { &*desc };
    // SAFETY: the crate passes `waitFenceCount` live fake fences and values.
    let waits = unsafe { fence_values(desc.waitFenceCount, desc.waitFences, desc.waitFenceValues) };
    // SAFETY: the crate passes `signalFenceCount` live fake fences and values.
    let signals = unsafe {
        fence_values(
            desc.signalFenceCount,
            desc.signalFences,
            desc.signalFenceValues,
        )
    };
    if !waits.is_empty() || !signals.is_empty() {
        object
            .header
            .log
            .push(Event::submit_fences(object.header.name, &waits, &signals));
    }
    let count = usize::try_from(desc.commandBufferCount).unwrap_or(usize::MAX);
    let command_buffers = if count == 0 {
        &[][..]
    } else {
        // SAFETY: the crate passes `count` command buffer pointers at
        // `commandBuffers`, as the contract of `submit` requires.
        unsafe { slice::from_raw_parts(desc.commandBuffers, count) }
    };
    let mut names = Vec::new();
    for command_buffer in command_buffers {
        let Some(command_buffer) = NonNull::new(*command_buffer) else {
            return SlangResult::SLANG_E_INVALID_ARG;
        };
        // SAFETY: the descriptor names live fake command buffers, to which
        // the caller keeps a reference through the call, and the reference
        // that this adds is the one that the queue holds, as slang-rhi does.
        unsafe { ICommandBuffer::addRef(command_buffer.as_ptr()) };
        object.state.in_flight.borrow_mut().push(command_buffer);
        // SAFETY: the command buffer is a live fake object.
        names.push(unsafe { header(command_buffer.as_ptr()) }.name);
    }
    object
        .header
        .log
        .push(Event::submit(object.header.name, &names));
    SlangResult::SLANG_OK
}

/// Returns the names of the fake fences of a native call with the values that
/// the call gives for them.
///
/// # Safety
///
/// `fences` and `values` each point to `count` readable elements, unless
/// `count` is 0, and each fence is a live fake fence. Breaking any of these is
/// undefined behaviour.
unsafe fn fence_values(
    count: u32,
    fences: *mut *mut IFence,
    values: *const u64,
) -> Vec<FenceValue> {
    if count == 0 {
        return Vec::new();
    }
    let count = usize::try_from(count).expect("the count fits");
    // SAFETY: the caller guarantees `count` readable pointers.
    let fences = unsafe { slice::from_raw_parts(fences, count) };
    // SAFETY: the caller guarantees `count` readable values.
    let values = unsafe { slice::from_raw_parts(values, count) };
    fences
        .iter()
        .zip(values)
        .map(|(fence, value)| {
            // SAFETY: the caller guarantees a live fake fence.
            let header = unsafe { header(*fence) };
            (header.name, *value)
        })
        .collect()
}

impl FakeQueue {
    /// Creates a fake command queue with one reference, which the caller
    /// owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<ICommandQueue> {
        FakeObject::create(
            (&raw const QUEUE_VTABLE).cast::<c_void>(),
            log,
            name,
            QueueState::default(),
        )
    }

    /// Makes every later submission to the fake queue `raw` fail with
    /// `SLANG_FAIL` before the queue takes any command buffer.
    pub(crate) fn answer_submits_with_failure(raw: NonNull<ICommandQueue>) {
        // SAFETY: the test passes a live fake queue.
        let object = unsafe { QueueObject::from_this(raw.as_ptr()) };
        object.state.fail_submits.set(true);
    }

    /// Makes every later wait for the fake queue `raw` fail with
    /// `SLANG_FAIL`.
    pub(crate) fn answer_waits_with_failure(raw: NonNull<ICommandQueue>) {
        // SAFETY: the test passes a live fake queue.
        let object = unsafe { QueueObject::from_this(raw.as_ptr()) };
        object.state.fail_waits.set(true);
    }

    /// Releases one reference of a fake queue.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake queue, and the caller owns the reference that
    /// this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<ICommandQueue>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { ICommandQueue::release(raw.as_ptr()) };
    }
}

/// A fake `IRenderPipeline`, which holds nothing.
pub(crate) struct FakeRenderPipeline;

static RENDER_PIPELINE_VTABLE: Shared<IRenderPipelineVtbl> = Shared(IRenderPipelineVtbl {
    base: IPipelineVtbl {
        base: unknown_vtable::<()>(),
        getProgram: unwinding1(unexpected1),
        getNativeHandle: unwinding2(unexpected2),
    },
    getDesc: unwinding1(unexpected1),
});

impl FakeRenderPipeline {
    /// Creates a fake render pipeline with one reference, which the caller
    /// owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IRenderPipeline> {
        FakeObject::create(
            (&raw const RENDER_PIPELINE_VTABLE).cast::<c_void>(),
            log,
            name,
            (),
        )
    }
}

/// A fake `IRenderPassEncoder`, whose state is that of a fake compute pass:
/// its root shader object, which shares the log of the pass and which each
/// `bindPipeline` replaces with a new one, as slang-rhi does, and whether
/// `bindPipeline` returns null.
pub(crate) struct FakeRenderPass;

static RENDER_PASS_VTABLE: Shared<IRenderPassEncoderVtbl> = Shared(IRenderPassEncoderVtbl {
    base: IPassEncoderVtbl {
        base: unknown_vtable::<PassState>(),
        pushDebugGroup: unwinding3(unexpected3),
        popDebugGroup: unwinding1(unexpected1),
        insertDebugMarker: unwinding3(unexpected3),
        writeTimestamp: unwinding3(unexpected3),
        end: unwinding1(pass_end),
    },
    bindPipeline: unwinding2(render_pass_bind_pipeline),
    bindPipeline_root: unwinding3(unexpected3),
    setRenderState: unwinding2(render_pass_set_render_state),
    draw: unwinding2(render_pass_draw),
    drawIndexed: unwinding2(render_pass_draw_indexed),
    drawIndirect: ptr::null(),
    drawIndexedIndirect: ptr::null(),
    drawMeshTasks: unwinding4(unexpected4),
});

unsafe extern "system" fn render_pass_bind_pipeline(
    this: *mut IRenderPassEncoder,
    pipeline: *mut IRenderPipeline,
) -> *mut IShaderObject {
    // SAFETY: `RENDER_PASS_VTABLE` belongs to a live fake render pass only.
    let object = unsafe { PassObject::from_this(this) };
    // SAFETY: the crate passes a live fake pipeline.
    let pipeline = unsafe { header(pipeline) };
    object.header.log.push(Event::bind_render_pipeline(
        object.header.name,
        pipeline.name,
    ));
    if object.state.null_binds.get() {
        return ptr::null_mut();
    }
    let root = FakeShaderObject::create(&object.header.log, "root");
    let old = object.state.root.replace(root);
    // SAFETY: the pass owned one reference to its former root object, which
    // the crate no longer uses after a new bind, and releases it once, here.
    unsafe { IShaderObject::release(old.as_ptr()) };
    root.as_ptr()
}

/// Returns the name of the fake object that `raw` points to, or `None` for
/// null.
///
/// # Safety
///
/// `raw` is null or points to a live fake object. Breaking this is undefined
/// behaviour.
unsafe fn name_of<I>(raw: *mut I) -> Option<&'static str> {
    // SAFETY: the caller guarantees that a non-null `raw` is a live fake.
    (!raw.is_null()).then(|| unsafe { header(raw) }.name)
}

unsafe extern "system" fn render_pass_set_render_state(
    this: *mut IRenderPassEncoder,
    state: *const RenderState,
) {
    // SAFETY: `RENDER_PASS_VTABLE` belongs to a live fake render pass only.
    let header = unsafe { header(this) };
    // SAFETY: the crate passes a live render state.
    let state = unsafe { &*state };
    let count = usize::try_from(state.vertexBufferCount).unwrap_or(usize::MAX);
    let vertex = state
        .vertexBuffers
        .iter()
        .take(count)
        .map(|pair| {
            // SAFETY: the state names live fake buffers.
            unsafe { name_of(pair.buffer) }.unwrap_or("null")
        })
        .collect::<Vec<_>>();
    // SAFETY: the state names a live fake buffer or null.
    let index = unsafe { name_of(state.indexBuffer.buffer) };
    let viewport = state.viewports[0];
    header.log.push(Event::render_state(
        header.name,
        [viewport.extentX, viewport.extentY],
        &vertex,
        index,
    ));
}

unsafe extern "system" fn render_pass_draw(
    this: *mut IRenderPassEncoder,
    args: *const DrawArguments,
) {
    // SAFETY: `RENDER_PASS_VTABLE` belongs to a live fake render pass only.
    let header = unsafe { header(this) };
    // SAFETY: the crate passes live arguments.
    let args = unsafe { &*args };
    header.log.push(Event::draw(
        header.name,
        false,
        args.vertexCount,
        args.instanceCount,
    ));
}

unsafe extern "system" fn render_pass_draw_indexed(
    this: *mut IRenderPassEncoder,
    args: *const DrawArguments,
) {
    // SAFETY: `RENDER_PASS_VTABLE` belongs to a live fake render pass only.
    let header = unsafe { header(this) };
    // SAFETY: the crate passes live arguments.
    let args = unsafe { &*args };
    header.log.push(Event::draw(
        header.name,
        true,
        args.vertexCount,
        args.instanceCount,
    ));
}

impl FakeRenderPass {
    /// Creates a fake render pass encoder with one reference, which the
    /// caller owns, and a root shader object named `root`, which shares the
    /// log of the pass.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IRenderPassEncoder> {
        let root = FakeShaderObject::create(log, "root");
        FakeObject::create(
            (&raw const RENDER_PASS_VTABLE).cast::<c_void>(),
            log,
            name,
            PassState {
                root: Cell::new(root),
                null_binds: Cell::new(false),
            },
        )
    }

    /// Makes `bindPipeline` of the fake render pass return null.
    pub(crate) fn answer_binds_with_null(raw: NonNull<IRenderPassEncoder>) {
        // SAFETY: the test passes a live fake render pass.
        let object = unsafe { PassObject::from_this(raw.as_ptr()) };
        object.state.null_binds.set(true);
    }

    /// Releases one reference of a fake render pass.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake render pass, and the caller owns the reference
    /// that this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<IRenderPassEncoder>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { IRenderPassEncoder::release(raw.as_ptr()) };
    }
}

/// The state of a fake fence: its value, the value that a wait gives it, if
/// any, and whether a read of the value or a wait for it fails.
struct FenceState {
    value: Cell<u64>,
    value_in_wait: Cell<Option<u64>>,
    fail_reads: Cell<bool>,
}

/// A fake `IFence`, whose value only the test changes.
pub(crate) struct FakeFence;

static FENCE_VTABLE: Shared<IFenceVtbl> = Shared(IFenceVtbl {
    base: unknown_vtable::<FenceState>(),
    getCurrentValue: unwinding2(fence_get_current_value),
    setCurrentValue: unwinding2(unexpected2),
    getNativeHandle: unwinding2(unexpected2),
    getSharedHandle: unwinding2(unexpected2),
});

type FenceObject = FakeObject<FenceState>;

unsafe extern "system" fn fence_get_current_value(
    this: *mut IFence,
    out_value: *mut u64,
) -> SlangResult {
    // SAFETY: `FENCE_VTABLE` belongs to a live fake fence only.
    let object = unsafe { FenceObject::from_this(this) };
    object
        .header
        .log
        .push(Event::call(object.header.name, "getCurrentValue"));
    if object.state.fail_reads.get() {
        return SlangResult::SLANG_FAIL;
    }
    // SAFETY: the crate passes a live out-pointer.
    unsafe { out_value.write(object.state.value.get()) };
    SlangResult::SLANG_OK
}

impl FakeFence {
    /// Creates a fake fence at the value `value` with one reference, which
    /// the caller owns.
    pub(crate) fn create(log: &Log, name: &'static str, value: u64) -> NonNull<IFence> {
        FakeObject::create(
            (&raw const FENCE_VTABLE).cast::<c_void>(),
            log,
            name,
            FenceState {
                value: Cell::new(value),
                value_in_wait: Cell::new(None),
                fail_reads: Cell::new(false),
            },
        )
    }

    /// Sets the value of the fake fence `raw`, as a device does when it has
    /// run a submission.
    pub(crate) fn set_value(raw: NonNull<IFence>, value: u64) {
        // SAFETY: the test passes a live fake fence.
        let object = unsafe { FenceObject::from_this(raw.as_ptr()) };
        object.state.value.set(value);
    }

    /// Makes the next wait for the fake fence `raw` give it the value `value`,
    /// as a device does that changes the fence while the host waits.
    pub(crate) fn set_value_in_wait(raw: NonNull<IFence>, value: u64) {
        // SAFETY: the test passes a live fake fence.
        let object = unsafe { FenceObject::from_this(raw.as_ptr()) };
        object.state.value_in_wait.set(Some(value));
    }

    /// Makes every later read of the value of the fake fence `raw`, and every
    /// wait for it, fail with `SLANG_FAIL`.
    pub(crate) fn answer_reads_with_failure(raw: NonNull<IFence>) {
        // SAFETY: the test passes a live fake fence.
        let object = unsafe { FenceObject::from_this(raw.as_ptr()) };
        object.state.fail_reads.set(true);
    }

    /// Releases one reference of a fake fence.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake fence, and the caller owns the reference that
    /// this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<IFence>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { IFence::release(raw.as_ptr()) };
    }
}

/// The state of a fake query pool: how many slots it has and what it answers
/// for their results.
struct QueryPoolState {
    count: u32,
    state: Cell<QueryResultState>,
    fail_states: Cell<bool>,
    fail_results: Cell<bool>,
    results: RefCell<Vec<u64>>,
}

/// A fake `IQueryPool`, whose state and results only the test changes.
pub(crate) struct FakeQueryPool;

static QUERY_POOL_VTABLE: Shared<IQueryPoolVtbl> = Shared(IQueryPoolVtbl {
    base: unknown_vtable::<QueryPoolState>(),
    getDesc: unwinding1(unexpected1),
    getResultState: unwinding4(query_pool_get_result_state),
    getResult: unwinding4(query_pool_get_result),
    reset: unwinding1(unexpected1),
    reset_range: unwinding3(unexpected3),
});

type QueryPoolObject = FakeObject<QueryPoolState>;

unsafe extern "system" fn query_pool_get_result_state(
    this: *mut IQueryPool,
    index: u32,
    count: u32,
    out_state: *mut QueryResultState,
) -> SlangResult {
    // SAFETY: `QUERY_POOL_VTABLE` belongs to a live fake query pool only.
    let object = unsafe { QueryPoolObject::from_this(this) };
    object.header.log.push(Event::query(
        object.header.name,
        "getResultState",
        index,
        count,
    ));
    assert_eq!(
        (index, count),
        (0, object.state.count),
        "the crate reads the state of every slot at once"
    );
    if object.state.fail_states.get() {
        return SlangResult::SLANG_FAIL;
    }
    // SAFETY: the crate passes a live out-pointer.
    unsafe { out_state.write(object.state.state.get()) };
    SlangResult::SLANG_OK
}

unsafe extern "system" fn query_pool_get_result(
    this: *mut IQueryPool,
    index: u32,
    count: u32,
    out_data: *mut u64,
) -> SlangResult {
    // SAFETY: `QUERY_POOL_VTABLE` belongs to a live fake query pool only.
    let object = unsafe { QueryPoolObject::from_this(this) };
    object
        .header
        .log
        .push(Event::query(object.header.name, "getResult", index, count));
    if object.state.fail_results.get() {
        return SlangResult::SLANG_FAIL;
    }
    let results = object.state.results.borrow();
    assert_eq!(index, 0, "the crate reads every result at once");
    assert_eq!(usize::try_from(count).ok(), Some(results.len()));
    // SAFETY: the crate passes one writable `u64` for each of the `count`
    // results.
    unsafe { ptr::copy_nonoverlapping(results.as_ptr(), out_data, results.len()) };
    SlangResult::SLANG_OK
}

impl FakeQueryPool {
    fn create(log: &Log, name: &'static str, count: u32) -> NonNull<IQueryPool> {
        FakeObject::create(
            (&raw const QUERY_POOL_VTABLE).cast::<c_void>(),
            log,
            name,
            QueryPoolState {
                count,
                state: Cell::new(QueryResultState::Reset),
                fail_states: Cell::new(false),
                fail_results: Cell::new(false),
                results: RefCell::default(),
            },
        )
    }

    /// Sets the state that the fake pool `raw` answers for its slots.
    pub(crate) fn set_state(raw: NonNull<IQueryPool>, state: QueryResultState) {
        // SAFETY: the test passes a live fake query pool.
        let object = unsafe { QueryPoolObject::from_this(raw.as_ptr()) };
        object.state.state.set(state);
    }

    /// Sets the results of all slots of the fake pool `raw`.
    pub(crate) fn set_results(raw: NonNull<IQueryPool>, results: &[u64]) {
        // SAFETY: the test passes a live fake query pool.
        let object = unsafe { QueryPoolObject::from_this(raw.as_ptr()) };
        *object.state.results.borrow_mut() = results.to_vec();
    }

    /// Makes every later read of the state of the fake pool `raw` fail with
    /// `SLANG_FAIL`.
    pub(crate) fn answer_states_with_failure(raw: NonNull<IQueryPool>) {
        // SAFETY: the test passes a live fake query pool.
        let object = unsafe { QueryPoolObject::from_this(raw.as_ptr()) };
        object.state.fail_states.set(true);
    }

    /// Makes every later read of the results of the fake pool `raw` fail with
    /// `SLANG_FAIL`.
    pub(crate) fn answer_results_with_failure(raw: NonNull<IQueryPool>) {
        // SAFETY: the test passes a live fake query pool.
        let object = unsafe { QueryPoolObject::from_this(raw.as_ptr()) };
        object.state.fail_results.set(true);
    }
}

/// What a fake device or encoder answers when the crate asks for a pointer to
/// mapped memory or to a new object.
#[derive(Clone, Copy, Debug, Default)]
enum Answer {
    #[default]
    Pointer,
    Null,
    Failure,
}

impl Answer {
    /// Writes the pointer that `make` returns, or null, to `out`, or fails.
    ///
    /// # Safety
    ///
    /// `out` is a live out-pointer. Breaking this is undefined behaviour.
    unsafe fn give<T>(self, out: *mut *mut T, make: impl FnOnce() -> *mut T) -> SlangResult {
        let pointer = match self {
            Self::Pointer => make(),
            Self::Null => ptr::null_mut(),
            Self::Failure => return SlangResult::SLANG_FAIL,
        };
        // SAFETY: the caller guarantees that `out` is live.
        unsafe { out.write(pointer) };
        SlangResult::SLANG_OK
    }
}

/// The state of a fake device: the bytes of every mapped buffer, what a map
/// and a creation answer, and whether an unmap fails.
#[derive(Default)]
struct DeviceState {
    mapped: RefCell<Vec<u8>>,
    map_answer: Cell<Answer>,
    creation_answer: Cell<Answer>,
    fail_unmaps: Cell<bool>,
}

/// A fake `IDevice`, which creates fake buffers, query pools, and fences, maps
/// buffers, and waits for fences only.
pub(crate) struct FakeDevice;

static DEVICE_VTABLE: Shared<IDeviceVtbl> = Shared(IDeviceVtbl {
    base: unknown_vtable::<DeviceState>(),
    getInfo: unwinding1(unexpected1),
    getNativeDeviceHandles: unwinding2(unexpected2),
    getFeatures: unwinding3(unexpected3),
    hasFeature: unwinding2(unexpected2),
    hasFeature_name: unwinding2(unexpected2),
    getCapabilities: unwinding3(unexpected3),
    hasCapability: unwinding2(unexpected2),
    hasCapability_name: unwinding2(unexpected2),
    getFormatSupport: unwinding3(unexpected3),
    getSlangSession: unwinding2(unexpected2),
    createResourceHeap: unwinding3(unexpected3),
    getBufferMemoryRequirements: unwinding3(unexpected3),
    getTextureMemoryRequirements: unwinding3(unexpected3),
    isResourceHeapCompatible: unwinding4(unexpected4),
    createTexture: unwinding4(unexpected4),
    createTextureFromNativeHandle: ptr::null(),
    createTextureFromSharedHandle: ptr::null(),
    createBuffer: unwinding4(device_create_buffer),
    createBufferFromNativeHandle: ptr::null(),
    createBufferFromSharedHandle: ptr::null(),
    mapBuffer: unwinding4(device_map_buffer),
    unmapBuffer: unwinding2(device_unmap_buffer),
    createSampler: unwinding3(unexpected3),
    createTextureView: unwinding4(unexpected4),
    createSurface: ptr::null(),
    createInputLayout: unwinding3(unexpected3),
    getQueue: unwinding3(unexpected3),
    createShaderObject: unwinding5(unexpected5),
    createShaderObjectFromTypeLayout: unwinding3(unexpected3),
    createRootShaderObject: unwinding3(unexpected3),
    createShaderTable: unwinding3(unexpected3),
    createShaderProgram: unwinding4(unexpected4),
    createRenderPipeline: unwinding3(unexpected3),
    createComputePipeline: unwinding3(unexpected3),
    createRayTracingPipeline: unwinding3(unexpected3),
    getCompilationReportList: unwinding2(unexpected2),
    readTexture: unwinding6(unexpected6),
    readTexture_blob: unwinding6(unexpected6),
    readBuffer: unwinding5(unexpected5),
    readBuffer_blob: unwinding5(unexpected5),
    createQueryPool: unwinding3(device_create_query_pool),
    getAccelerationStructureSizes: unwinding3(unexpected3),
    getMicromapSizes: unwinding3(unexpected3),
    getClusterOperationSizes: unwinding3(unexpected3),
    createAccelerationStructure: unwinding3(unexpected3),
    createMicromap: unwinding3(unexpected3),
    createFence: unwinding3(device_create_fence),
    waitForFences: unwinding6(device_wait_for_fences),
    createHeap: unwinding3(unexpected3),
    getTextureAllocationInfo: unwinding4(unexpected4),
    getTextureRowAlignment: unwinding3(unexpected3),
    isCooperativeMatrixSupported: unwinding3(unexpected3),
    getCooperativeVectorProperties: unwinding3(unexpected3),
    getCooperativeVectorMatrixSize: unwinding7(unexpected7),
    convertCooperativeVectorMatrix: unwinding8(unexpected8),
    reportHeaps: unwinding3(unexpected3),
    setCudaContextCurrent: unwinding1(unexpected1),
    pushCudaContext: unwinding1(unexpected1),
    popCudaContext: unwinding1(unexpected1),
});

type DeviceObject = FakeObject<DeviceState>;

unsafe extern "system" fn device_create_buffer(
    this: *mut IDevice,
    desc: *const BufferDesc,
    _data: *const c_void,
    out_buffer: *mut *mut IBuffer,
) -> SlangResult {
    // SAFETY: `DEVICE_VTABLE` belongs to a live fake device only.
    let object = unsafe { DeviceObject::from_this(this) };
    let header = &object.header;
    // SAFETY: the crate passes a live descriptor.
    let desc = unsafe { &*desc };
    header.log.push(Event::create_buffer(
        header.name,
        desc.size,
        desc.memoryType,
        desc.usage,
    ));
    // SAFETY: the crate passes a live out-pointer.
    unsafe {
        object.state.creation_answer.get().give(out_buffer, || {
            FakeBuffer::create(&header.log, "created").as_ptr()
        })
    }
}

unsafe extern "system" fn device_create_query_pool(
    this: *mut IDevice,
    desc: *const QueryPoolDesc,
    out_pool: *mut *mut IQueryPool,
) -> SlangResult {
    // SAFETY: `DEVICE_VTABLE` belongs to a live fake device only.
    let object = unsafe { DeviceObject::from_this(this) };
    let header = &object.header;
    // SAFETY: the crate passes a live descriptor.
    let desc = unsafe { &*desc };
    header.log.push(Event::create_query_pool(
        header.name,
        desc.r#type,
        desc.count,
    ));
    // SAFETY: the crate passes a live out-pointer.
    unsafe {
        object.state.creation_answer.get().give(out_pool, || {
            FakeQueryPool::create(&header.log, "pool", desc.count).as_ptr()
        })
    }
}

unsafe extern "system" fn device_map_buffer(
    this: *mut IDevice,
    _buffer: *mut IBuffer,
    mode: CpuAccessMode,
    out_data: *mut *mut c_void,
) -> SlangResult {
    // SAFETY: `DEVICE_VTABLE` belongs to a live fake device only.
    let object = unsafe { DeviceObject::from_this(this) };
    assert_eq!(mode, CpuAccessMode::Read);
    object
        .header
        .log
        .push(Event::call(object.header.name, "mapBuffer"));
    // SAFETY: the crate passes a live out-pointer.
    unsafe {
        object.state.map_answer.get().give(out_data, || {
            object.state.mapped.borrow_mut().as_mut_ptr().cast()
        })
    }
}

unsafe extern "system" fn device_unmap_buffer(
    this: *mut IDevice,
    _buffer: *mut IBuffer,
) -> SlangResult {
    // SAFETY: `DEVICE_VTABLE` belongs to a live fake device only.
    let object = unsafe { DeviceObject::from_this(this) };
    object
        .header
        .log
        .push(Event::call(object.header.name, "unmapBuffer"));
    if object.state.fail_unmaps.get() {
        SlangResult::SLANG_FAIL
    } else {
        SlangResult::SLANG_OK
    }
}

unsafe extern "system" fn device_create_fence(
    this: *mut IDevice,
    desc: *const FenceDesc,
    out_fence: *mut *mut IFence,
) -> SlangResult {
    // SAFETY: `DEVICE_VTABLE` belongs to a live fake device only.
    let object = unsafe { DeviceObject::from_this(this) };
    let header = &object.header;
    // SAFETY: the crate passes a live descriptor.
    let desc = unsafe { &*desc };
    header.log.push(Event::create_fence(
        header.name,
        desc.initialValue,
        desc.isShared,
    ));
    // SAFETY: the crate passes a live out-pointer.
    unsafe {
        object.state.creation_answer.get().give(out_fence, || {
            FakeFence::create(&header.log, "fence", desc.initialValue).as_ptr()
        })
    }
}

unsafe extern "system" fn device_wait_for_fences(
    this: *mut IDevice,
    count: u32,
    fences: *mut *mut IFence,
    values: *const u64,
    all: bool,
    timeout: u64,
) -> SlangResult {
    // SAFETY: `DEVICE_VTABLE` belongs to a live fake device only.
    let header = unsafe { header(this) };
    // SAFETY: the crate passes `count` live fake fences and values.
    let named = unsafe { fence_values(count, fences, values) };
    header
        .log
        .push(Event::wait_for_fences(header.name, &named, all, timeout));
    assert_eq!(count, 1, "the fake device waits for one fence");
    // SAFETY: the crate passes one readable fence pointer.
    let fence = unsafe { fences.read() };
    // SAFETY: the crate passes a live fake fence.
    let fence = unsafe { FenceObject::from_this(fence) };
    // SAFETY: the crate passes one readable value.
    let value = unsafe { values.read() };
    if let Some(value) = fence.state.value_in_wait.take() {
        fence.state.value.set(value);
    }
    if fence.state.fail_reads.get() {
        SlangResult::SLANG_FAIL
    } else if fence.state.value.get() >= value {
        SlangResult::SLANG_OK
    } else {
        SlangResult::SLANG_E_TIME_OUT
    }
}

impl FakeDevice {
    /// Creates a fake device with one reference, which the caller owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IDevice> {
        FakeObject::create(
            (&raw const DEVICE_VTABLE).cast::<c_void>(),
            log,
            name,
            DeviceState::default(),
        )
    }

    /// Sets the bytes of every buffer that the fake device `raw` maps.
    pub(crate) fn set_mapped(raw: NonNull<IDevice>, bytes: &[u8]) {
        // SAFETY: the test passes a live fake device.
        let object = unsafe { DeviceObject::from_this(raw.as_ptr()) };
        *object.state.mapped.borrow_mut() = bytes.to_vec();
    }

    /// Makes every later map of the fake device `raw` succeed with a null
    /// pointer.
    pub(crate) fn answer_maps_with_null(raw: NonNull<IDevice>) {
        // SAFETY: the test passes a live fake device.
        let object = unsafe { DeviceObject::from_this(raw.as_ptr()) };
        object.state.map_answer.set(Answer::Null);
    }

    /// Makes every later map of the fake device `raw` fail with `SLANG_FAIL`.
    pub(crate) fn answer_maps_with_failure(raw: NonNull<IDevice>) {
        // SAFETY: the test passes a live fake device.
        let object = unsafe { DeviceObject::from_this(raw.as_ptr()) };
        object.state.map_answer.set(Answer::Failure);
    }

    /// Makes every later unmap of the fake device `raw` fail with
    /// `SLANG_FAIL`.
    pub(crate) fn answer_unmaps_with_failure(raw: NonNull<IDevice>) {
        // SAFETY: the test passes a live fake device.
        let object = unsafe { DeviceObject::from_this(raw.as_ptr()) };
        object.state.fail_unmaps.set(true);
    }

    /// Makes every later creation of an object of the fake device `raw`
    /// succeed with a null pointer.
    pub(crate) fn answer_creations_with_null(raw: NonNull<IDevice>) {
        // SAFETY: the test passes a live fake device.
        let object = unsafe { DeviceObject::from_this(raw.as_ptr()) };
        object.state.creation_answer.set(Answer::Null);
    }

    /// Makes every later creation of an object of the fake device `raw` fail
    /// with `SLANG_FAIL`.
    pub(crate) fn answer_creations_with_failure(raw: NonNull<IDevice>) {
        // SAFETY: the test passes a live fake device.
        let object = unsafe { DeviceObject::from_this(raw.as_ptr()) };
        object.state.creation_answer.set(Answer::Failure);
    }

    /// Releases one reference of a fake device.
    ///
    /// # Safety
    ///
    /// `raw` is a live fake device, and the caller owns the reference that
    /// this releases. Breaking either is undefined behaviour.
    pub(crate) unsafe fn release_raw(raw: NonNull<IDevice>) {
        // SAFETY: the caller guarantees both conditions of `release`.
        unsafe { IDevice::release(raw.as_ptr()) };
    }
}

/// Opens a CPU device, whose buffers stand for those of any device in a test
/// that makes no native call with them.
#[cfg(feature = "cpu")]
pub(crate) fn cpu_device() -> Device {
    let session = GlobalSession::new().expect("Slang creates a global session");
    Device::new(&DeviceDesc::new(session).with_device_type(DeviceType::Cpu))
        .expect("slang-rhi opens the CPU device")
}

/// Creates a buffer of `size` bytes on the device of [`cpu_device`].
#[cfg(feature = "cpu")]
pub(crate) fn cpu_buffer(device: &Device, size: u64) -> Buffer {
    device
        .create_buffer(
            &buffer::BufferDesc::new(size, buffer::BufferUsage::SHADER_RESOURCE),
            None,
        )
        .expect("slang-rhi creates the buffer")
}

/// Creates a command encoder of `device` over a fake named `encoder`.
#[cfg(feature = "cpu")]
pub(crate) fn fake_encoder(log: &Log, device: &Device) -> CommandEncoder {
    let raw = FakeEncoder::create(log, "encoder");
    // SAFETY: the fake encoder has one reference, which this adopts.
    let raw = unsafe { Owned::adopt(raw.as_ptr()) }.expect("not null");
    CommandEncoder::of_raw(raw, device)
}

/// Creates a buffer of `device` with the size and the uses of `description`
/// over a fake named `name`, which has the device address `address` or
/// expects no query of it.
#[cfg(feature = "cpu")]
pub(crate) fn fake_buffer(
    log: &Log,
    device: &Device,
    name: &'static str,
    address: Option<u64>,
    (size, usage): (u64, buffer::BufferUsage),
) -> Buffer {
    let raw = FakeBuffer::with_state(log, name, address);
    // SAFETY: the fake buffer has one reference, which this adopts.
    let raw = unsafe { Owned::adopt(raw.as_ptr()) }.expect("not null");
    Buffer::of_raw(raw, device, (size, usage, buffer::MemoryType::DeviceLocal))
}
