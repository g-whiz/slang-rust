use std::error::Error as StdError;
use std::fmt;
use std::ptr::NonNull;

use slang_compiler::Diagnostics;
use slang_compiler_sys::SlangResult;
use slang_rhi_sys::IDevice;

use crate::device::DeviceType;

/// The result type of every fallible operation of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// The error of every fallible operation of this crate.
///
/// Every operation that can fail returns this one type. Match on
/// [`Error::kind`] to decide what to do. [`Error::operation`] says which
/// operation failed, [`Error::code`] gives the numeric result code that
/// slang-rhi returned, when it returned one, and [`Error::diagnostics`] gives
/// the messages that Slang, the shader compiler, reported for the failed
/// call, when there were any. An error of the kind [`ErrorKind::Slang`]
/// holds the error of `slang-compiler` as its
/// [`source`](StdError::source).
///
/// The text that [`Display`](fmt::Display) prints starts with `cannot`, names
/// the operation, gives the result code in hexadecimal when there is one, and
/// ends with a detail and with the diagnostics on a new line when there are
/// any. The text is meant for people and can change between versions, so code
/// matches on the kind and not on the text.
///
/// # Examples
///
/// This example tells a missing Vulkan driver apart from other failures. It
/// needs a Vulkan driver at run time, so it is compiled but not run:
///
/// ```no_run
/// use slang_rhi::slang_compiler::GlobalSession;
/// use slang_rhi::{Device, DeviceDesc, ErrorKind};
///
/// let desc = DeviceDesc::new(GlobalSession::new()?);
/// match Device::new(&desc) {
///     Ok(device) => println!("{}", device.info().adapter_name()),
///     Err(error) if error.kind() == ErrorKind::NoDevice => {
///         eprintln!("install a Vulkan driver, such as lavapipe: {error}");
///     }
///     Err(error) => return Err(error.into()),
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    operation: Operation,
    code: Option<i32>,
    detail: Option<String>,
    diagnostics: Diagnostics,
    source: Option<Box<slang_compiler::Error>>,
}

impl Error {
    fn new(kind: ErrorKind, operation: Operation) -> Self {
        Self {
            kind,
            operation,
            code: None,
            detail: None,
            diagnostics: Diagnostics::default(),
            source: None,
        }
    }

    /// Returns the error of a check of this crate that failed before any call
    /// into slang-rhi.
    pub(crate) fn invalid(operation: Operation, detail: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::InvalidArgument, operation);
        error.detail = Some(detail.into());
        error
    }

    /// Returns the error of a call that returned null where slang-rhi promises
    /// an object.
    pub(crate) fn null(operation: Operation) -> Self {
        let mut error = Self::new(ErrorKind::Failed, operation);
        error.detail = Some(String::from("slang-rhi returned no object"));
        error
    }

    /// Returns the error of a value that slang-rhi returned and that does not
    /// describe what the call asked for.
    pub(crate) fn failed(operation: Operation, detail: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::Failed, operation);
        error.detail = Some(detail.into());
        error
    }

    /// Returns the error of a value of slang-rhi that the crate does not
    /// know.
    pub(crate) fn unrecognized(operation: Operation, detail: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::Unrecognized, operation);
        error.detail = Some(detail.into());
        error
    }

    /// Returns the error of a call that the device or slang-rhi does not
    /// support, which the crate found before any call into slang-rhi.
    pub(crate) fn unsupported(operation: Operation, detail: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::Unsupported, operation);
        error.detail = Some(detail.into());
        error
    }

    /// Returns the error with the explanation `detail` of its result code.
    pub(crate) fn with_detail(self, detail: impl Into<String>) -> Self {
        Self {
            detail: Some(detail.into()),
            ..self
        }
    }

    /// Returns the error of a failed call of `slang-compiler`.
    pub(crate) fn slang(operation: Operation, source: slang_compiler::Error) -> Self {
        let mut error = Self::new(ErrorKind::Slang, operation);
        error.source = Some(Box::new(source));
        error
    }

    /// Returns the error of `operation`, the creation of a pipeline, for the
    /// failure `source` of Slang to generate the code of the program.
    pub(crate) fn compile(operation: Operation, source: &slang_compiler::Error) -> Self {
        let mut error = Self::new(ErrorKind::Compile, operation);
        error.detail = Some("Slang cannot generate the code of the program".to_owned());
        error.diagnostics = source.diagnostics().clone();
        error
    }

    /// Returns the kind of the failure, which says what went wrong and how a
    /// caller can recover.
    ///
    /// # Examples
    ///
    /// See the example of [`Error`].
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Returns the operation that failed.
    ///
    /// # Examples
    ///
    /// This example needs a Vulkan driver at run time, so it is compiled but
    /// not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, Operation};
    ///
    /// let desc = DeviceDesc::new(GlobalSession::new()?);
    /// if let Err(error) = Device::new(&desc) {
    ///     assert_eq!(error.operation(), Operation::CreateDevice);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn operation(&self) -> Operation {
        self.operation
    }

    /// Returns the result code that slang-rhi returned for the failed call,
    /// or `None` when it returned no code.
    ///
    /// A result code is the signed number that a function of slang-rhi
    /// returns to say whether it succeeded, where a negative number means
    /// failure. It is `None` when this crate found the failure itself, before
    /// or after the call. Use it to report a failure, and use
    /// [`Error::kind`] to decide what to do.
    ///
    /// # Examples
    ///
    /// See the example of [`Error::operation`], which reads the operation in
    /// the same way.
    #[must_use]
    pub fn code(&self) -> Option<i32> {
        self.code
    }

    /// Returns the messages that Slang reported for the failed call, which are
    /// empty when it reported none.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`Device::create_compute_pipeline`](crate::Device::create_compute_pipeline).
    #[must_use]
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot {}", self.operation.phrase())?;
        if let Some(code) = self.code {
            write!(f, " (slang-rhi result code {code:#010x})")?;
        }
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        if !self.diagnostics.is_empty() {
            write!(f, ":\n{}", self.diagnostics)?;
        }
        Ok(())
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        let source: &(dyn StdError + 'static) = self.source.as_deref()?;
        Some(source)
    }
}

/// The kind of an [`Error`], which says what went wrong and how a caller can
/// recover.
///
/// The enumeration is non-exhaustive, so a later version can add kinds, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// An argument was invalid, such as a range past the end of a buffer, a
    /// program of another session, or an object of another device, or
    /// slang-rhi reported an invalid argument. Correct the call.
    InvalidArgument,
    /// slang-rhi could not create a device, such as when no Vulkan loader or
    /// driver is installed on Linux. Install what the device type needs:
    ///
    /// - For Vulkan, the Vulkan loader and a driver, such as lavapipe, the
    ///   software driver of Mesa.
    /// - For Direct3D 12, a driver of Direct3D 12.
    /// - For CUDA and the CPU, what the section
    ///   [CUDA and CPU devices](crate#cuda-and-cpu-devices) lists. The program
    ///   also has to enable the feature of the device type.
    NoDevice,
    /// slang-rhi could not create a shader program or a compute, render, or
    /// ray tracing pipeline, such as when Slang cannot generate code for the
    /// device. The diagnostics say why, when Slang gave a reason.
    Compile,
    /// slang-rhi ran out of memory.
    OutOfMemory,
    /// slang-rhi or the device does not support what the call asked.
    Unsupported,
    /// slang-rhi failed without a more specific reason, or returned no object
    /// where it promises one. Report it with the input that caused it.
    Failed,
    /// slang-rhi returned a result code or a value that this crate does not
    /// know. Report it with the input that caused it.
    Unrecognized,
    /// A call of `slang-compiler` failed. The error of `slang-compiler` is the
    /// [`source`](StdError::source) of this error.
    Slang,
}

/// The operation that an [`Error`] reports.
///
/// Each variant names one public operation of the crate that can fail. The
/// enumeration is non-exhaustive, so a later version can add operations, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Error::operation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Operation {
    /// The listing of the adapters of a device type, by
    /// [`adapters`](crate::adapters).
    ListAdapters,
    /// The creation of a device, by [`Device::new`](crate::Device::new).
    CreateDevice,
    /// The creation of a shader program, by
    /// [`Device::create_shader_program`](crate::Device::create_shader_program).
    CreateShaderProgram,
    /// The creation of a compute pipeline, by
    /// [`Device::create_compute_pipeline`](crate::Device::create_compute_pipeline).
    CreateComputePipeline,
    /// The creation of a buffer, by
    /// [`Device::create_buffer`](crate::Device::create_buffer).
    CreateBuffer,
    /// The reading of a buffer, by
    /// [`Device::read_buffer`](crate::Device::read_buffer).
    ReadBuffer,
    /// The upload into a buffer, by
    /// [`CommandEncoder::upload_buffer`](crate::CommandEncoder::upload_buffer).
    UploadBuffer,
    /// The lookup of the queue of a device, by
    /// [`Device::queue`](crate::Device::queue).
    GetQueue,
    /// The creation of a command encoder, by
    /// [`CommandQueue::create_command_encoder`](crate::CommandQueue::create_command_encoder).
    CreateCommandEncoder,
    /// The beginning of a compute pass, by
    /// [`CommandEncoder::compute_pass`](crate::CommandEncoder::compute_pass).
    BeginComputePass,
    /// The binding of a compute pipeline, by
    /// [`ComputePassEncoder::bind_pipeline`](crate::ComputePassEncoder::bind_pipeline).
    BindComputePipeline,
    /// A dispatch, by
    /// [`ComputePassEncoder::dispatch`](crate::ComputePassEncoder::dispatch).
    Dispatch,
    /// The end of the encoding, by
    /// [`CommandEncoder::finish`](crate::CommandEncoder::finish).
    FinishEncoder,
    /// The submission of command buffers, by
    /// [`CommandQueue::submit`](crate::CommandQueue::submit) or
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with).
    Submit,
    /// The wait for a queue, by
    /// [`CommandQueue::wait_on_host`](crate::CommandQueue::wait_on_host).
    WaitOnHost,
    /// The lookup of a parameter by its name, by
    /// [`ShaderObject::offset_of`](crate::ShaderObject::offset_of).
    FindOffset,
    /// The setting of uniform data, by
    /// [`ShaderObject::set_data`](crate::ShaderObject::set_data).
    SetData,
    /// The binding of a buffer, by
    /// [`ShaderObject::set_buffer`](crate::ShaderObject::set_buffer).
    SetBuffer,
    /// The lookup of the shader object of an entry point, by
    /// [`ShaderObject::entry_point`](crate::ShaderObject::entry_point).
    GetEntryPoint,
    /// The lookup of the shader object of a `ConstantBuffer`, a `cbuffer`, or
    /// a `ParameterBlock` parameter, by
    /// [`ShaderObject::object`](crate::ShaderObject::object).
    GetObject,
    /// The creation of a Slang session like the session of a device, by
    /// [`Device::create_slang_session`](crate::Device::create_slang_session).
    CreateSlangSession,
    /// The creation of a texture, by
    /// [`Device::create_texture`](crate::Device::create_texture) or
    /// [`Device::create_texture_with_data`](crate::Device::create_texture_with_data).
    CreateTexture,
    /// The reading of a texture, by
    /// [`Device::read_texture`](crate::Device::read_texture) or
    /// [`Device::read_texture_level`](crate::Device::read_texture_level).
    ReadTexture,
    /// The creation of a sampler, by
    /// [`Device::create_sampler`](crate::Device::create_sampler).
    CreateSampler,
    /// The binding of a texture, by
    /// [`ShaderObject::set_texture`](crate::ShaderObject::set_texture) or
    /// [`ShaderObject::set_texture_view`](crate::ShaderObject::set_texture_view).
    SetTexture,
    /// The binding of a sampler, by
    /// [`ShaderObject::set_sampler`](crate::ShaderObject::set_sampler).
    SetSampler,
    /// The write of the address of a buffer into a pointer parameter, by
    /// [`ShaderObject::set_buffer_address`](crate::ShaderObject::set_buffer_address).
    SetBufferAddress,
    /// The creation of a render pipeline, by
    /// [`Device::create_render_pipeline`](crate::Device::create_render_pipeline).
    CreateRenderPipeline,
    /// The beginning of a render pass, by
    /// [`CommandEncoder::render_pass`](crate::CommandEncoder::render_pass).
    BeginRenderPass,
    /// The binding of a render pipeline, by
    /// [`RenderPassEncoder::bind_pipeline`](crate::RenderPassEncoder::bind_pipeline).
    BindRenderPipeline,
    /// The setting of the vertex buffers of a render pass, by
    /// [`RenderPassEncoder::set_vertex_buffers`](crate::RenderPassEncoder::set_vertex_buffers).
    SetVertexBuffers,
    /// The setting of the index buffer of a render pass, by
    /// [`RenderPassEncoder::set_index_buffer`](crate::RenderPassEncoder::set_index_buffer).
    SetIndexBuffer,
    /// A draw, by [`RenderPassEncoder::draw`](crate::RenderPassEncoder::draw)
    /// or
    /// [`RenderPassEncoder::draw_indexed`](crate::RenderPassEncoder::draw_indexed).
    Draw,
    /// The query of the sizes of an acceleration structure, by
    /// [`Device::acceleration_structure_sizes`](crate::Device::acceleration_structure_sizes).
    GetAccelerationStructureSizes,
    /// The creation of an acceleration structure, by
    /// [`Device::create_acceleration_structure`](crate::Device::create_acceleration_structure).
    CreateAccelerationStructure,
    /// The creation of an instance buffer, by
    /// [`Device::create_instance_buffer`](crate::Device::create_instance_buffer).
    CreateInstanceBuffer,
    /// The creation of a query of a compacted size, by
    /// [`Device::create_compacted_size_query`](crate::Device::create_compacted_size_query).
    CreateCompactedSizeQuery,
    /// The reading of a compacted size, by
    /// [`CompactedSizeQuery::read`](crate::CompactedSizeQuery::read).
    ReadCompactedSize,
    /// The build or update of an acceleration structure, by
    /// [`CommandEncoder::build_acceleration_structure`](crate::CommandEncoder::build_acceleration_structure).
    BuildAccelerationStructure,
    /// The copy of an acceleration structure, by
    /// [`CommandEncoder::copy_acceleration_structure`](crate::CommandEncoder::copy_acceleration_structure).
    CopyAccelerationStructure,
    /// The binding of an acceleration structure, by
    /// [`ShaderObject::set_acceleration_structure`](crate::ShaderObject::set_acceleration_structure).
    SetAccelerationStructure,
    /// The creation of a ray tracing pipeline, by
    /// [`Device::create_ray_tracing_pipeline`](crate::Device::create_ray_tracing_pipeline).
    CreateRayTracingPipeline,
    /// The creation of a shader table, by
    /// [`Device::create_shader_table`](crate::Device::create_shader_table).
    CreateShaderTable,
    /// The query of the combinations of component types of cooperative
    /// vectors, by
    /// [`Device::cooperative_vector_properties`](crate::Device::cooperative_vector_properties).
    GetCooperativeVectorProperties,
    /// The query of the size of a matrix that multiplies a cooperative vector,
    /// by
    /// [`Device::cooperative_vector_matrix_size`](crate::Device::cooperative_vector_matrix_size).
    GetCooperativeVectorMatrixSize,
    /// The conversion of matrices that multiply a cooperative vector, by
    /// [`Device::convert_cooperative_vector_matrix`](crate::Device::convert_cooperative_vector_matrix)
    /// or
    /// [`CommandEncoder::convert_cooperative_vector_matrices`](crate::CommandEncoder::convert_cooperative_vector_matrices).
    ConvertCooperativeVectorMatrix,
    /// The beginning of a ray tracing pass, by
    /// [`CommandEncoder::ray_tracing_pass`](crate::CommandEncoder::ray_tracing_pass).
    BeginRayTracingPass,
    /// The binding of a ray tracing pipeline and a shader table, by
    /// [`RayTracingPassEncoder::bind_pipeline`](crate::RayTracingPassEncoder::bind_pipeline).
    BindRayTracingPipeline,
    /// A dispatch of rays, by
    /// [`RayTracingPassEncoder::dispatch_rays`](crate::RayTracingPassEncoder::dispatch_rays).
    DispatchRays,
    /// The creation of a view of a texture, by
    /// [`Texture::view`](crate::Texture::view).
    CreateTextureView,
    /// The query of the support of a format, by
    /// [`Device::format_support`](crate::Device::format_support).
    GetFormatSupport,
    /// The upload into a texture, by
    /// [`CommandEncoder::upload_texture`](crate::CommandEncoder::upload_texture).
    UploadTexture,
    /// The creation of a fence, by
    /// [`Device::create_fence`](crate::Device::create_fence).
    CreateFence,
    /// The reading of the value of a fence, by
    /// [`Fence::current_value`](crate::Fence::current_value).
    GetFenceValue,
    /// The wait for a fence, by [`Fence::wait`](crate::Fence::wait).
    WaitForFence,
    /// The creation of a timestamp pool, by
    /// [`Device::create_timestamp_pool`](crate::Device::create_timestamp_pool).
    CreateTimestampPool,
    /// The recording of a timestamp, by
    /// [`CommandEncoder::write_timestamp`](crate::CommandEncoder::write_timestamp).
    WriteTimestamp,
    /// The reading of the timestamps of a pool, by
    /// [`TimestampPool::read`](crate::TimestampPool::read).
    ReadTimestamps,
    /// The recording of a read-back, by
    /// [`CommandEncoder::read_back`](crate::CommandEncoder::read_back).
    RecordReadback,
    /// The reading of the bytes of a read-back, by
    /// [`Readback::read`](crate::Readback::read).
    ReadReadback,
    /// An indirect dispatch, by
    /// [`ComputePassEncoder::dispatch_indirect`](crate::ComputePassEncoder::dispatch_indirect).
    DispatchIndirect,
    /// An indirect draw without indices, by
    /// [`RenderPassEncoder::draw_indirect`](crate::RenderPassEncoder::draw_indirect).
    DrawIndirect,
    /// An indirect draw with indices, by
    /// [`RenderPassEncoder::draw_indexed_indirect`](crate::RenderPassEncoder::draw_indexed_indirect).
    DrawIndexedIndirect,
    /// The beginning of a debug group, by
    /// [`CommandEncoder::push_debug_group`](crate::CommandEncoder::push_debug_group).
    PushDebugGroup,
    /// The end of a debug group, by
    /// [`CommandEncoder::pop_debug_group`](crate::CommandEncoder::pop_debug_group).
    PopDebugGroup,
    /// The recording of a debug marker, by
    /// [`CommandEncoder::insert_debug_marker`](crate::CommandEncoder::insert_debug_marker).
    InsertDebugMarker,
    /// The creation of spheres from host data, by
    /// [`SphereData::new`](crate::SphereData::new).
    CreateSphereData,
    /// The creation of linear swept spheres from host data, by
    /// [`LinearSweptSpheresData::new`](crate::LinearSweptSpheresData::new).
    CreateLinearSweptSpheresData,
    /// The creation of the inputs of a micromap from host data, by
    /// [`MicromapData::new`](crate::MicromapData::new).
    CreateMicromapData,
    /// The query of the sizes of a micromap, by
    /// [`Device::micromap_sizes`](crate::Device::micromap_sizes).
    GetMicromapSizes,
    /// The creation of a micromap, by
    /// [`Device::create_micromap`](crate::Device::create_micromap).
    CreateMicromap,
    /// The build of a micromap, by
    /// [`CommandEncoder::build_micromap`](crate::CommandEncoder::build_micromap).
    BuildMicromap,
    /// The creation of the data of a link to a micromap, by
    /// [`OpacityMicromapLinkData::linear`](crate::OpacityMicromapLinkData::linear)
    /// or
    /// [`OpacityMicromapLinkData::indexed`](crate::OpacityMicromapLinkData::indexed).
    CreateOpacityMicromapLinkData,
    /// The creation of a link to a micromap from its data, by
    /// [`OpacityMicromapLink::from_data`](crate::OpacityMicromapLink::from_data).
    LinkOpacityMicromap,
    /// A call of
    /// [`Device::create_resource_table`](crate::Device::create_resource_table).
    CreateResourceTable,
    /// A call of a method of [`ResourceTable`](crate::ResourceTable) that adds
    /// an entry, such as
    /// [`ResourceTable::add_buffer`](crate::ResourceTable::add_buffer).
    GetDescriptorHandle,
    /// A call of
    /// [`CommandEncoder::attach_resource_table`](crate::CommandEncoder::attach_resource_table).
    AttachResourceTable,
    /// A call of
    /// [`ShaderObject::set_descriptor_handle`](crate::ShaderObject::set_descriptor_handle).
    SetDescriptorHandle,
}

impl Operation {
    fn phrase(self) -> &'static str {
        match self {
            Self::ListAdapters => "list the adapters",
            Self::CreateDevice => "create a device",
            Self::CreateShaderProgram => "create a shader program",
            Self::CreateComputePipeline => "create a compute pipeline",
            Self::CreateBuffer => "create a buffer",
            Self::ReadBuffer => "read a buffer",
            Self::UploadBuffer => "upload into a buffer",
            Self::GetQueue => "get the queue of a device",
            Self::CreateCommandEncoder => "create a command encoder",
            Self::BeginComputePass => "begin a compute pass",
            Self::BindComputePipeline => "bind a compute pipeline",
            Self::Dispatch => "dispatch a compute kernel",
            Self::FinishEncoder => "finish a command encoder",
            Self::Submit => "submit command buffers",
            Self::WaitOnHost => "wait for a queue",
            Self::FindOffset => "find a parameter",
            Self::SetData => "set uniform data",
            Self::SetBuffer => "bind a buffer",
            Self::GetEntryPoint => "get the shader object of an entry point",
            Self::GetObject => "get the shader object of a parameter",
            Self::CreateSlangSession => "create a Slang session for a device",
            Self::CreateTexture => "create a texture",
            Self::CreateTextureView => "create a view of a texture",
            Self::GetFormatSupport => "query the support of a format",
            Self::ReadTexture => "read a texture",
            Self::UploadTexture => "upload into a texture",
            Self::CreateSampler => "create a sampler",
            Self::SetTexture => "bind a texture",
            Self::SetSampler => "bind a sampler",
            Self::SetBufferAddress => "set the address of a buffer",
            Self::CreateRenderPipeline => "create a render pipeline",
            Self::BeginRenderPass => "begin a render pass",
            Self::BindRenderPipeline => "bind a render pipeline",
            Self::SetVertexBuffers => "set the vertex buffers of a render pass",
            Self::SetIndexBuffer => "set the index buffer of a render pass",
            Self::Draw => "draw",
            Self::GetAccelerationStructureSizes => "get the sizes of an acceleration structure",
            Self::CreateAccelerationStructure => "create an acceleration structure",
            Self::CreateInstanceBuffer => "create an instance buffer",
            Self::CreateCompactedSizeQuery => "create a query of a compacted size",
            Self::ReadCompactedSize => "read a compacted size",
            Self::BuildAccelerationStructure => "build an acceleration structure",
            Self::CopyAccelerationStructure => "copy an acceleration structure",
            Self::SetAccelerationStructure => "bind an acceleration structure",
            Self::CreateRayTracingPipeline => "create a ray tracing pipeline",
            Self::CreateShaderTable => "create a shader table",
            Self::GetCooperativeVectorProperties => {
                "list the combinations of component types of cooperative vectors"
            }
            Self::GetCooperativeVectorMatrixSize => "get the size of a cooperative vector matrix",
            Self::ConvertCooperativeVectorMatrix => "convert a cooperative vector matrix",
            Self::BeginRayTracingPass => "begin a ray tracing pass",
            Self::BindRayTracingPipeline => "bind a ray tracing pipeline",
            Self::DispatchRays => "dispatch rays",
            Self::CreateFence => "create a fence",
            Self::GetFenceValue => "get the value of a fence",
            Self::WaitForFence => "wait for a fence",
            Self::CreateTimestampPool => "create a timestamp pool",
            Self::WriteTimestamp => "write a timestamp",
            Self::ReadTimestamps => "read the timestamps of a pool",
            Self::RecordReadback => "record a read-back",
            Self::ReadReadback => "read the bytes of a read-back",
            Self::DispatchIndirect => "dispatch indirectly",
            Self::DrawIndirect => "draw indirectly",
            Self::DrawIndexedIndirect => "draw indirectly with indices",
            Self::PushDebugGroup => "begin a debug group",
            Self::PopDebugGroup => "end a debug group",
            Self::InsertDebugMarker => "insert a debug marker",
            Self::CreateSphereData => "create the data of spheres",
            Self::CreateLinearSweptSpheresData => "create the data of linear swept spheres",
            Self::CreateMicromapData => "create the data of a micromap",
            Self::GetMicromapSizes => "get the sizes of a micromap",
            Self::CreateMicromap => "create a micromap",
            Self::BuildMicromap => "build a micromap",
            Self::CreateOpacityMicromapLinkData => "create the data of a link to a micromap",
            Self::LinkOpacityMicromap => "link a micromap",
            Self::CreateResourceTable => "create a resource table",
            Self::GetDescriptorHandle => "add a resource to a resource table",
            Self::AttachResourceTable => "attach a resource table",
            Self::SetDescriptorHandle => "set a descriptor handle",
        }
    }
}

/// Returns `Ok` for a result code that is not negative, and the classified
/// error, which holds the diagnostics of the call if it has any, for a
/// negative one.
///
/// This is the one function of the crate that reads a result code of
/// slang-rhi, apart from [`check_wait`], which reads the code of a timeout.
pub(crate) fn check(
    operation: Operation,
    result: SlangResult,
    diagnostics: Option<Diagnostics>,
) -> Result<()> {
    if result.0 >= 0 {
        return Ok(());
    }
    let mut error = Error::new(classify(operation, result), operation);
    error.code = Some(result.0);
    error.diagnostics = diagnostics.unwrap_or_default();
    Err(error)
}

/// Returns whether a wait ended before its timeout, which is no failure, and
/// the error of [`check`] for every other negative result code.
pub(crate) fn check_wait(operation: Operation, result: SlangResult) -> Result<bool> {
    if result == SlangResult::SLANG_E_TIME_OUT {
        return Ok(false);
    }
    check(operation, result, None).map(|()| true)
}

/// Classifies a negative result code by an ordered table of rows, one for
/// each arm, in which the first row that matches decides the kind.
fn classify(operation: Operation, result: SlangResult) -> ErrorKind {
    match (operation, result) {
        (Operation::CreateDevice, _) => ErrorKind::NoDevice,
        (
            Operation::CreateShaderProgram
            | Operation::CreateComputePipeline
            | Operation::CreateRenderPipeline
            | Operation::CreateRayTracingPipeline,
            _,
        ) => ErrorKind::Compile,
        (_, SlangResult::SLANG_E_INVALID_ARG) => ErrorKind::InvalidArgument,
        (_, SlangResult::SLANG_E_OUT_OF_MEMORY) => ErrorKind::OutOfMemory,
        (_, SlangResult::SLANG_E_NOT_IMPLEMENTED | SlangResult::SLANG_E_NOT_AVAILABLE) => {
            ErrorKind::Unsupported
        }
        (
            _,
            SlangResult::SLANG_FAIL
            | SlangResult::SLANG_E_NO_INTERFACE
            | SlangResult::SLANG_E_ABORT
            | SlangResult::SLANG_E_INVALID_HANDLE
            | SlangResult::SLANG_E_BUFFER_TOO_SMALL
            | SlangResult::SLANG_E_UNINITIALIZED
            | SlangResult::SLANG_E_PENDING
            | SlangResult::SLANG_E_CANNOT_OPEN
            | SlangResult::SLANG_E_NOT_FOUND
            | SlangResult::SLANG_E_INTERNAL_FAIL
            | SlangResult::SLANG_E_TIME_OUT,
        ) => ErrorKind::Failed,
        _ => ErrorKind::Unrecognized,
    }
}

/// Checks that the device offers the feature `feature`, which `present`
/// says.
pub(crate) fn check_feature(present: bool, feature: &str, operation: Operation) -> Result<()> {
    if present {
        Ok(())
    } else {
        Err(Error::unsupported(
            operation,
            format!("the call needs the feature {feature}, which the device does not offer"),
        ))
    }
}

/// Checks that a device of the type `device_type` offers the calls of
/// `operation`, which a CUDA device lacks for fences, both a CUDA and a CPU
/// device for render pipelines and render passes, and a CPU device for
/// textures, samplers, and indirect dispatches.
///
/// CUDA has no rasterization, so slang-rhi offers no render pipeline there.
/// The CPU backend of slang-rhi creates no render pipeline, creates a sampler
/// as a null object, and records a draw as a command that does nothing, and a
/// texture serves no call of this crate on a device without samplers and
/// render passes. It prints a warning for an indirect dispatch and runs
/// nothing. On CUDA, slang-rhi raises a fence before the GPU has
/// finished the submission.
pub(crate) fn check_device_type(device_type: DeviceType, operation: Operation) -> Result<()> {
    let what = match (device_type, operation) {
        (DeviceType::Cuda | DeviceType::Cpu, Operation::CreateRenderPipeline) => "render pipelines",
        (DeviceType::Cuda | DeviceType::Cpu, Operation::BeginRenderPass) => "render passes",
        (DeviceType::Cpu, Operation::CreateTexture | Operation::GetFormatSupport) => "textures",
        (DeviceType::Cpu, Operation::CreateSampler) => "samplers",
        (DeviceType::Cpu, Operation::DispatchIndirect) => "indirect dispatches",
        (DeviceType::Cuda, Operation::CreateFence) => "fences",
        _ => return Ok(()),
    };
    Err(Error::unsupported(
        operation,
        format!("a device of the type {device_type:?} offers no {what}"),
    ))
}

/// Checks that an object of the device `object` belongs to the device
/// `device`.
pub(crate) fn check_device(
    object: NonNull<IDevice>,
    device: NonNull<IDevice>,
    what: &str,
    operation: Operation,
) -> Result<()> {
    if object == device {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            format!("{what} belongs to another device"),
        ))
    }
}

/// Returns the entry of a list that slang-rhi reported, or `None` for an
/// entry with a value that this crate does not know, so that one such entry
/// does not hide the others.
pub(crate) fn known<T>(entry: Result<T>) -> Result<Option<T>> {
    match entry {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == ErrorKind::Unrecognized => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use slang_compiler::Diagnostics;
    use slang_compiler_sys::SlangResult;

    use super::{Error, ErrorKind, Operation, check, check_device_type, check_feature, known};
    use crate::device::DeviceType;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn known_drops_an_unrecognized_entry_and_keeps_every_other_error() {
        let operation = Operation::ListAdapters;
        assert_eq!(known(Ok(3)).expect("the entry is known"), Some(3));
        assert_eq!(
            known::<u32>(Err(Error::unrecognized(operation, "the type 99")))
                .expect("the entry is left out"),
            None
        );
        let error = known::<u32>(Err(Error::null(operation))).expect_err("another error");
        assert_eq!(error.kind(), ErrorKind::Failed);
    }

    #[test]
    fn error_and_its_kinds_are_send_sync_and_static() {
        assert_send_sync::<Error>();
        assert_send_sync::<ErrorKind>();
        assert_send_sync::<Operation>();
    }

    #[test]
    fn check_accepts_every_code_that_is_not_negative() {
        for code in [0, 1, i32::MAX] {
            check(Operation::Submit, SlangResult(code), None)
                .expect("a code of 0 or more succeeds");
        }
    }

    #[test]
    fn check_classifies_each_known_code_of_an_ordinary_operation() {
        let rows = [
            (SlangResult::SLANG_E_INVALID_ARG, ErrorKind::InvalidArgument),
            (SlangResult::SLANG_E_OUT_OF_MEMORY, ErrorKind::OutOfMemory),
            (SlangResult::SLANG_E_NOT_IMPLEMENTED, ErrorKind::Unsupported),
            (SlangResult::SLANG_E_NOT_AVAILABLE, ErrorKind::Unsupported),
            (SlangResult::SLANG_FAIL, ErrorKind::Failed),
            (SlangResult::SLANG_E_NO_INTERFACE, ErrorKind::Failed),
            (SlangResult::SLANG_E_ABORT, ErrorKind::Failed),
            (SlangResult::SLANG_E_INVALID_HANDLE, ErrorKind::Failed),
            (SlangResult::SLANG_E_BUFFER_TOO_SMALL, ErrorKind::Failed),
            (SlangResult::SLANG_E_UNINITIALIZED, ErrorKind::Failed),
            (SlangResult::SLANG_E_PENDING, ErrorKind::Failed),
            (SlangResult::SLANG_E_CANNOT_OPEN, ErrorKind::Failed),
            (SlangResult::SLANG_E_NOT_FOUND, ErrorKind::Failed),
            (SlangResult::SLANG_E_INTERNAL_FAIL, ErrorKind::Failed),
            (SlangResult::SLANG_E_TIME_OUT, ErrorKind::Failed),
            (SlangResult(-7), ErrorKind::Unrecognized),
        ];
        for (result, kind) in rows {
            let error = check(Operation::SetData, result, None).expect_err("a negative code fails");
            assert_eq!(error.kind(), kind, "{result:?}");
            assert_eq!(error.code(), Some(result.0));
            assert_eq!(error.operation(), Operation::SetData);
            assert!(error.diagnostics().is_empty(), "{error}");
            assert!(!error.to_string().contains('\n'), "{error}");
        }
    }

    #[test]
    fn check_reports_every_failure_of_device_creation_as_no_device() {
        for result in [
            SlangResult::SLANG_FAIL,
            SlangResult::SLANG_E_INVALID_ARG,
            SlangResult(-7),
        ] {
            let error = check(Operation::CreateDevice, result, None).expect_err("it fails");
            assert_eq!(error.kind(), ErrorKind::NoDevice, "{result:?}");
        }
    }

    #[test]
    fn check_reports_every_failure_of_a_program_or_pipeline_as_compile_with_its_diagnostics() {
        for operation in [
            Operation::CreateShaderProgram,
            Operation::CreateComputePipeline,
            Operation::CreateRenderPipeline,
            Operation::CreateRayTracingPipeline,
        ] {
            let error = check(
                operation,
                SlangResult::SLANG_E_INVALID_ARG,
                Some(Diagnostics::new("error[E30015]: undefined identifier")),
            )
            .expect_err("it fails");
            assert_eq!(error.kind(), ErrorKind::Compile);
            assert_eq!(
                error.diagnostics().as_str(),
                "error[E30015]: undefined identifier"
            );
            assert_eq!(
                error.to_string(),
                format!(
                    "cannot {} (slang-rhi result code 0x80070057):\nerror[E30015]: undefined identifier",
                    match operation {
                        Operation::CreateShaderProgram => "create a shader program",
                        Operation::CreateComputePipeline => "create a compute pipeline",
                        Operation::CreateRenderPipeline => "create a render pipeline",
                        _ => "create a ray tracing pipeline",
                    }
                )
            );
        }
    }

    #[test]
    fn invalid_and_null_errors_carry_no_code_and_name_the_detail() {
        let invalid = Error::invalid(Operation::ReadBuffer, "the range ends past the buffer");
        assert_eq!(invalid.kind(), ErrorKind::InvalidArgument);
        assert_eq!(invalid.code(), None);
        assert_eq!(
            invalid.to_string(),
            "cannot read a buffer: the range ends past the buffer"
        );
        let null = Error::null(Operation::BindComputePipeline);
        assert_eq!(null.kind(), ErrorKind::Failed);
        assert_eq!(
            null.to_string(),
            "cannot bind a compute pipeline: slang-rhi returned no object"
        );
        assert!(null.source().is_none());
    }

    #[test]
    fn check_feature_refuses_a_missing_feature_as_unsupported() {
        check_feature(true, "RayQuery", Operation::SetAccelerationStructure).expect("present");
        let error = check_feature(
            false,
            "AccelerationStructure",
            Operation::CreateInstanceBuffer,
        )
        .expect_err("missing");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::CreateInstanceBuffer);
    }

    #[test]
    fn check_device_type_refuses_what_cuda_and_the_cpu_do_not_offer() {
        let refused = [
            (
                DeviceType::Cuda,
                Operation::CreateRenderPipeline,
                "render pipelines",
            ),
            (
                DeviceType::Cuda,
                Operation::BeginRenderPass,
                "render passes",
            ),
            (
                DeviceType::Cpu,
                Operation::CreateRenderPipeline,
                "render pipelines",
            ),
            (DeviceType::Cpu, Operation::BeginRenderPass, "render passes"),
            (DeviceType::Cpu, Operation::CreateTexture, "textures"),
            (DeviceType::Cpu, Operation::GetFormatSupport, "textures"),
            (DeviceType::Cpu, Operation::CreateSampler, "samplers"),
            (
                DeviceType::Cpu,
                Operation::DispatchIndirect,
                "indirect dispatches",
            ),
            (DeviceType::Cuda, Operation::CreateFence, "fences"),
        ];
        for (device_type, operation, what) in refused {
            let error = check_device_type(device_type, operation).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), operation);
            assert!(
                error.to_string().ends_with(&format!(
                    "a device of the type {device_type:?} offers no {what}"
                )),
                "{error}"
            );
        }
        let offered = [
            (DeviceType::Cuda, Operation::CreateTexture),
            (DeviceType::Cuda, Operation::CreateSampler),
            (DeviceType::Cuda, Operation::CreateComputePipeline),
            (DeviceType::Cuda, Operation::DispatchIndirect),
            (DeviceType::Cpu, Operation::CreateComputePipeline),
            (DeviceType::Cpu, Operation::Dispatch),
            (DeviceType::Cpu, Operation::CreateFence),
        ];
        for device_type in [DeviceType::Vulkan, DeviceType::D3d12] {
            for operation in [
                Operation::CreateRenderPipeline,
                Operation::BeginRenderPass,
                Operation::CreateTexture,
                Operation::CreateSampler,
            ] {
                check_device_type(device_type, operation).expect("offered");
            }
        }
        for (device_type, operation) in offered {
            check_device_type(device_type, operation).expect("offered");
        }
    }
}
