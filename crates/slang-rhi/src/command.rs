use std::cell::RefCell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::panic::{self, AssertUnwindSafe};
use std::ptr::{self, NonNull};

use slang_rhi_sys::{
    IBuffer, ICommandBuffer, ICommandEncoder, ICommandQueue, IComputePassEncoder, IComputePipeline,
    IDevice,
};

use crate::acceleration::{Recording, check_reads};
use crate::buffer::{Buffer, BufferUsage, MemoryType, Region, check_range, check_region};
use crate::buffer_handles::{Contents, check_events};
use crate::device::{Device, within_limit};
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;
use crate::parameters::Parameters;
use crate::program::ComputePipeline;
use crate::resource_table::DescriptorHandle;
use crate::resource_table::{HeapUse, check_heap_use, prepare_pass};
use crate::shader_object::{self, Pass, ShaderObject};

/// The queue of a device, which runs the command buffers that it receives.
///
/// Get it from [`Device::queue`]. A queue holds its [`Device`], so the device
/// lives at least as long as the queue.
///
/// [`Clone`] returns another handle to the same queue, which adds a
/// reference to it in slang-rhi.
///
/// A queue is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of the [crate documentation](crate).
///
/// A queue cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::CommandQueue>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::CommandQueue>();
/// ```
#[derive(Clone, Debug)]
pub struct CommandQueue {
    raw: Owned<ICommandQueue>,
    device: Device,
}

/// A command encoder, which records commands, such as compute passes and
/// render passes, into a command buffer.
///
/// Get one from [`CommandQueue::create_command_encoder`], record with
/// [`CommandEncoder::compute_pass`], [`CommandEncoder::render_pass`],
/// [`CommandEncoder::upload_buffer`], and
/// [`CommandEncoder::convert_cooperative_vector_matrices`], and end the
/// recording with [`CommandEncoder::finish`]. An encoder holds its [`Device`],
/// so the device lives at least as long as the encoder.
///
/// An encoder is neither [`Send`] nor [`Sync`], because slang-rhi documents
/// no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of the [crate documentation](crate).
///
/// An encoder cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::CommandEncoder>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::CommandEncoder>();
/// ```
#[derive(Debug)]
pub struct CommandEncoder {
    raw: Owned<ICommandEncoder>,
    device: Device,
    recording: RefCell<Recording>,
}

/// A command buffer, a recorded list of commands that a queue runs.
///
/// [`CommandEncoder::finish`] returns one, and [`CommandQueue::submit`] takes
/// it and runs it once, because slang-rhi reuses the native command buffer
/// after it has run. A command buffer holds its [`Device`], so the device
/// lives at least as long as the command buffer.
///
/// A command buffer is neither [`Send`] nor [`Sync`], because slang-rhi
/// documents no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of the [crate documentation](crate).
///
/// A command buffer cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::CommandBuffer>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::CommandBuffer>();
/// ```
#[derive(Debug)]
pub struct CommandBuffer {
    raw: Owned<ICommandBuffer>,
    device: Device,
    recording: Recording,
}

/// A compute pass of a command encoder, in which compute pipelines are bound
/// and dispatched.
///
/// A pass exists only inside the closure of [`CommandEncoder::compute_pass`],
/// which begins it before the closure runs and ends it after the closure
/// returns, so no pass outlives its closure.
///
/// A pass is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of the [crate documentation](crate).
///
/// A pass cannot leave its closure, so this example, which tries to keep the
/// pass after the closure, does not compile:
///
/// ```compile_fail,E0521
/// use slang_rhi::CommandEncoder;
///
/// fn escape(encoder: &mut CommandEncoder) -> slang_rhi::Result<()> {
///     let mut kept = None;
///     encoder.compute_pass(|pass| {
///         kept = Some(pass);
///         slang_rhi::Result::Ok(())
///     })?;
///     drop(kept);
///     Ok(())
/// }
/// ```
///
/// The root shader object cannot leave the closure of
/// [`ComputePassEncoder::bind_pipeline`] either, so this example does not
/// compile:
///
/// ```compile_fail,E0521
/// use slang_rhi::{ComputePassEncoder, ComputePipeline};
///
/// fn escape(
///     pass: &mut ComputePassEncoder<'_>,
///     pipeline: &ComputePipeline,
/// ) -> slang_rhi::Result<()> {
///     let mut kept = None;
///     pass.bind_pipeline(pipeline, |root| {
///         kept = Some(root);
///         slang_rhi::Result::Ok(())
///     })?;
///     drop(kept);
///     Ok(())
/// }
/// ```
///
/// The pass cannot dispatch while the root shader object is in use, so this
/// example does not compile:
///
/// ```compile_fail,E0500
/// use slang_rhi::{ComputePassEncoder, ComputePipeline};
///
/// fn dispatch(
///     pass: &mut ComputePassEncoder<'_>,
///     pipeline: &ComputePipeline,
/// ) -> slang_rhi::Result<()> {
///     pass.bind_pipeline(pipeline, |_root| pass.dispatch([1, 1, 1]))
/// }
/// ```
///
/// A pass cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::ComputePassEncoder<'static>>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::ComputePassEncoder<'static>>();
/// ```
#[derive(Debug)]
pub struct ComputePassEncoder<'e> {
    raw: NonNull<IComputePassEncoder>,
    device: NonNull<IDevice>,
    max_thread_groups: [u32; 3],
    recording: &'e RefCell<Recording>,
    ray_queries: bool,
    bound: bool,
    heap: HeapUse,
    encoder: PhantomData<&'e mut ()>,
}

impl Device {
    /// Returns the queue of the device.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the lookup.
    pub fn queue(&self) -> Result<CommandQueue> {
        let device = self.as_ptr();
        let mut out: *mut ICommandQueue = ptr::null_mut();
        let result = guard::call("IDevice::getQueue", || {
            // SAFETY: `device` is live while `self` lives, and `out` is a live
            // out-pointer.
            unsafe { IDevice::getQueue(device, slang_rhi_sys::QueueType::Graphics, &raw mut out) }
        });
        error::check(Operation::GetQueue, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the queue with one
        // reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::GetQueue))?;
        Ok(CommandQueue {
            raw,
            device: self.clone(),
        })
    }
}

impl CommandQueue {
    /// Creates a command encoder that records commands for this queue.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the creation.
    pub fn create_command_encoder(&self) -> Result<CommandEncoder> {
        let queue = self.raw.as_ptr();
        let desc = slang_rhi_sys::CommandEncoderDesc::default();
        let mut out: *mut ICommandEncoder = ptr::null_mut();
        let result = guard::call("ICommandQueue::createCommandEncoder", || {
            // SAFETY: `queue` is live while `self` lives, `desc` is a live
            // descriptor with the defaults of the header, and `out` is a live
            // out-pointer.
            unsafe { ICommandQueue::createCommandEncoder(queue, &raw const desc, &raw mut out) }
        });
        error::check(Operation::CreateCommandEncoder, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the encoder with
        // one reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }
            .ok_or_else(|| Error::null(Operation::CreateCommandEncoder))?;
        Ok(CommandEncoder {
            raw,
            device: self.device.clone(),
            recording: RefCell::default(),
        })
    }

    /// Runs the command buffers `command_buffers` on the queue, in order, and
    /// takes them.
    ///
    /// The call returns once the queue has received them, not once they have
    /// run. Wait for them with [`CommandQueue::wait_on_host`]. Each command
    /// buffer runs once, because slang-rhi reuses the native command buffer
    /// after it has run, so the call takes the command buffers, even when it
    /// fails.
    ///
    /// Once the queue has received them, each acceleration structure that a
    /// build or a copy of a command buffer writes counts as built, in the
    /// order of the command buffers and of their commands. After a refused or
    /// failed submission, the crate counts none of them as built.
    ///
    /// An update and a copy of an acceleration structure were checked against
    /// the contents that their source had at the recording. The call
    /// therefore refuses all the command buffers, and submits none, when a
    /// command buffer that was submitted since then, or an earlier one of
    /// `command_buffers`, builds, updates, or copies into that source. Record
    /// the command buffers again in that case.
    ///
    /// A pass may trace a top-level structure that was changed after its
    /// binding was recorded, and it then traces the changed structure. The
    /// call refuses all the command buffers when the structure is stale at
    /// the place of the pass among them, as
    /// [`AccelerationStructure`](crate::AccelerationStructure) describes.
    /// Submit an update or a build of the top-level structure between the
    /// change of a bottom-level structure and the pass, in the same call or in
    /// an earlier one. A change after the pass does not matter.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// A command buffer cannot be submitted twice, so this example does not
    /// compile:
    ///
    /// ```compile_fail,E0382
    /// use slang_rhi::{CommandBuffer, CommandQueue};
    ///
    /// fn twice(queue: &CommandQueue, commands: CommandBuffer) -> slang_rhi::Result<()> {
    ///     queue.submit([commands])?;
    ///     queue.submit([commands])
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when one of these holds:
    ///
    /// - A command buffer belongs to another device.
    /// - The source of an update or a copy of an acceleration structure was
    ///   built, updated, or copied into after the command was recorded.
    /// - A bound top-level structure names a bottom-level structure that was
    ///   built, updated, or copied into after the build or the update that
    ///   gave the top-level structure its contents.
    /// - On CUDA, a build reads an instance buffer that is older than a build
    ///   of a structure that it names, or than a copy into one.
    /// - A shader reads handles from a buffer, or from one that such a handle
    ///   names, and an earlier command wrote the buffer after the bind was
    ///   checked, so that its handles are unknown, belong to a table that was
    ///   not attached, or name a resource of another type.
    /// - A [`CommandEncoder::upload_buffer_with_handles`] into a part of a
    ///   buffer has another layout of elements than the buffer.
    ///
    /// Returns the error that slang-rhi reports for the submission.
    pub fn submit(&self, command_buffers: impl IntoIterator<Item = CommandBuffer>) -> Result<()> {
        let command_buffers: Vec<CommandBuffer> = command_buffers.into_iter().collect();
        if command_buffers
            .iter()
            .any(|buffer| buffer.device.as_non_null() != self.device.as_non_null())
        {
            return Err(Error::invalid(
                Operation::Submit,
                "a command buffer belongs to another device",
            ));
        }
        let (raw_buffers, recordings) = command_buffers
            .into_iter()
            .map(|buffer| (buffer.raw, buffer.recording))
            .unzip();
        // SAFETY: the queue is live while `self` lives, and every command
        // buffer belongs to the device of the queue by the check above.
        unsafe { submit_recorded(self.raw.as_non_null(), raw_buffers, recordings) }
    }

    /// Waits until the queue has run every command buffer that it received.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the wait.
    pub fn wait_on_host(&self) -> Result<()> {
        let queue = self.raw.as_ptr();
        let result = guard::call("ICommandQueue::waitOnHost", || {
            // SAFETY: `queue` is live while `self` lives.
            unsafe { ICommandQueue::waitOnHost(queue) }
        });
        error::check(Operation::WaitOnHost, result, None)
    }
}

impl CommandEncoder {
    pub(crate) fn as_ptr(&self) -> *mut ICommandEncoder {
        self.raw.as_ptr()
    }

    pub(crate) fn as_non_null(&self) -> NonNull<ICommandEncoder> {
        self.raw.as_non_null()
    }

    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    pub(crate) fn recording(&self) -> &RefCell<Recording> {
        &self.recording
    }

    /// Records a compute pass, in which `f` binds compute pipelines, sets
    /// their parameters, and dispatches them, and returns the value of `f`.
    ///
    /// The method begins the pass, runs `f`, and ends the pass, whether `f`
    /// returns a value or an error or panics. A panic of `f` continues after
    /// the pass has ended.
    ///
    /// `f` returns an error of any type that an [`Error`] of this crate
    /// converts into, as the section
    /// [Errors in the closure of a pass](crate#errors-in-the-closure-of-a-pass)
    /// states.
    ///
    /// # Examples
    ///
    /// The [crate documentation](crate) has an example of a whole dispatch.
    /// This example reads the parameter of a kernel inside the pass and
    /// returns either error:
    ///
    /// ```
    /// use slang_rhi::{CommandEncoder, ComputePipeline};
    ///
    /// fn record(
    ///     encoder: &mut CommandEncoder,
    ///     pipeline: &ComputePipeline,
    ///     factor: &str,
    /// ) -> Result<(), Box<dyn std::error::Error>> {
    ///     encoder.compute_pass(|pass| {
    ///         let factor: f32 = factor.parse()?;
    ///         pass.bind_pipeline(pipeline, |root| {
    ///             root.set_data(root.offset_of("factor")?, &factor.to_le_bytes())
    ///         })?;
    ///         pass.dispatch([1, 1, 1])?;
    ///         Ok(())
    ///     })
    /// }
    /// # let _ = record;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error that `f` returns, and an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi begins
    /// no pass.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// an attached resource table does not fit the pass, as
    /// [`CommandEncoder::attach_resource_table`] states.
    pub fn compute_pass<R, E: From<Error>>(
        &mut self,
        f: impl FnOnce(&mut ComputePassEncoder<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        // SAFETY: the encoder is live while `self` lives, it is not finished,
        // because `finish` consumes `self`, no pass of it is open, because
        // every pass ends before its method returns or unwinds, and
        // `attach_resource_table` takes only tables of its device.
        unsafe {
            prepare_pass(
                self.raw.as_non_null(),
                &self.recording,
                &[],
                Operation::BeginComputePass,
            )
        }?;
        let encoder = self.raw.as_ptr();
        let pass = guard::call("ICommandEncoder::beginComputePass", || {
            // SAFETY: `encoder` is live while `self` lives, and no other pass
            // of it is open, because every pass ends before this method
            // returns or unwinds.
            unsafe { ICommandEncoder::beginComputePass(encoder) }
        });
        let pass = NonNull::new(pass).ok_or_else(|| Error::null(Operation::BeginComputePass))?;
        // SAFETY: the pass belongs to the encoder, which `self` keeps alive,
        // and the mutable borrow of `self` keeps every other use of the
        // encoder out until the pass ends inside `run_pass`.
        unsafe {
            run_pass(
                pass,
                self.device.as_non_null(),
                self.device.max_thread_groups(),
                (&self.recording, self.device.info().ray_queries()),
                f,
            )
        }
    }

    /// Records a copy of `data` into `buffer`, starting `offset` bytes into
    /// it.
    ///
    /// The call copies `data` into memory of slang-rhi, so the program can
    /// change or free it as soon as the call returns. The buffer changes when
    /// the queue runs the command buffer. A dispatch that the encoder records
    /// after the upload reads the new bytes, and a dispatch that it recorded
    /// before the upload reads the old ones. The section "Platform
    /// support" states the order of two uploads with no other use of the buffer
    /// between them. The bytes of the buffer outside the range stay as they
    /// are.
    ///
    /// The buffer needs the use [`BufferUsage::COPY_DESTINATION`] and
    /// [`MemoryType::DeviceLocal`] memory.
    ///
    /// # Examples
    ///
    /// This example writes the last two of four `float` values. It needs a GPU
    /// driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{BufferDesc, BufferUsage, Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let desc = BufferDesc::new(16, BufferUsage::COPY_DESTINATION | BufferUsage::COPY_SOURCE);
    /// let buffer = device.create_buffer(&desc, Some(&[0; 16]))?;
    ///
    /// let queue = device.queue()?;
    /// let mut encoder = queue.create_command_encoder()?;
    /// encoder.upload_buffer(&buffer, 8, &[1; 8])?;
    /// queue.submit([encoder.finish()?])?;
    /// queue.wait_on_host()?;
    ///
    /// let mut output = [0; 16];
    /// device.read_buffer(&buffer, 0, &mut output)?;
    /// assert_eq!(output, [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the buffer belongs to another
    /// device, when it does not have the use
    /// [`BufferUsage::COPY_DESTINATION`] or its memory is not
    /// [`MemoryType::DeviceLocal`], when `data` is empty, when `offset` or the
    /// length of `data` is not a multiple of 4, or when the range ends past
    /// the end of the buffer. Returns the error that slang-rhi reports for the
    /// upload, such as when it has no memory for the copy of `data`.
    ///
    /// # Platform support
    ///
    /// On Vulkan, slang-rhi orders no two uploads into one buffer that follow
    /// each other with no other use of the buffer between them. When their
    /// ranges overlap, the bytes of the overlap are undefined. This method does
    /// not refuse such an upload.
    pub fn upload_buffer(&mut self, buffer: &Buffer, offset: u64, data: &[u8]) -> Result<()> {
        check_upload(
            &Region::of(buffer),
            self.device.as_non_null(),
            offset,
            data.len(),
        )?;
        self.recording
            .borrow_mut()
            .handles_mut()
            .overwrite(buffer.handles());
        self.upload_bytes(buffer, offset, data)
    }

    /// Records an upload of `data` into `buffer`, starting `offset` bytes into
    /// it, in which a shader reads handles of resource tables.
    ///
    /// The bytes and `handles` are as those of
    /// [`Device::create_buffer_with_handles`], with the offset of each handle
    /// counted from the start of `data`. An upload that covers the whole buffer
    /// gives it a new layout of elements. One into a part of the buffer keeps
    /// the layout, adds its handles to those that the crate knows, and needs a
    /// buffer whose handles are known.
    ///
    /// The upload counts once [`CommandQueue::submit`] has received the command
    /// buffer. A bind in the same encoder still checks the earlier handles of
    /// the buffer, and the submission checks the new ones, so a buffer that
    /// held no known handles needs its upload in an earlier submission. A
    /// recorded [`CommandEncoder::upload_buffer`], conversion of matrices, or
    /// use as scratch memory makes the handles of the buffer unknown until an
    /// upload of this method that covers the whole buffer is submitted.
    ///
    /// # Examples
    ///
    /// This example changes the texture of the material at `index`, whose
    /// record is one handle:
    ///
    /// ```
    /// use slang_rhi::{Buffer, CommandEncoder, DescriptorHandle};
    ///
    /// fn set_albedo(
    ///     encoder: &mut CommandEncoder,
    ///     materials: &Buffer,
    ///     index: u64,
    ///     albedo: DescriptorHandle,
    /// ) -> slang_rhi::Result<()> {
    ///     let bytes = albedo.to_bytes();
    ///     encoder.upload_buffer_with_handles(materials, index * 8, &bytes, 8, &[(0, albedo)])
    /// }
    /// # let _ = set_albedo;
    /// ```
    ///
    /// # Errors
    ///
    /// Fails as [`CommandEncoder::upload_buffer`] does. Also returns an error
    /// of kind [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `stride` does not divide `offset`,
    /// or when `handles` do not fit `data`, as
    /// [`Device::create_buffer_with_handles`] lists.
    ///
    /// # Platform support
    ///
    /// On Vulkan, slang-rhi orders no two uploads into one buffer. When an
    /// upload of this method overlaps an earlier write into the buffer by the
    /// same encoder, the handles of the buffer are therefore unknown after it.
    pub fn upload_buffer_with_handles(
        &mut self,
        buffer: &Buffer,
        offset: u64,
        data: &[u8],
        stride: u64,
        handles: &[(u64, DescriptorHandle)],
    ) -> Result<()> {
        let device = self.device.as_non_null();
        check_upload(&Region::of(buffer), device, offset, data.len())?;
        let contents = Contents::new(
            device.as_ptr().addr(),
            (offset, data),
            stride,
            handles,
            Operation::UploadBuffer,
        )?;
        let uploaded = self.upload_bytes(buffer, offset, data);
        let mut recording = self.recording.borrow_mut();
        let events = recording.handles_mut();
        match (&uploaded, u64::try_from(data.len())) {
            (Ok(()), Ok(len)) => events.upload(
                buffer.handles(),
                buffer.size(),
                offset..offset.saturating_add(len),
                contents,
            ),
            _ => events.overwrite(buffer.handles()),
        }
        uploaded
    }

    /// Records an upload of `data` into `buffer`, starting `offset` bytes into
    /// it.
    fn upload_bytes(&self, buffer: &Buffer, offset: u64, data: &[u8]) -> Result<()> {
        // SAFETY: the encoder is live while `self` lives and belongs to
        // `self.device`, no pass of it is open, because every pass ends before
        // its method returns or unwinds, and `buffer` keeps its native buffer,
        // which the region describes, alive during the call.
        unsafe {
            upload(
                self.raw.as_non_null(),
                self.device.as_non_null(),
                (buffer.as_non_null(), Region::of(buffer)),
                offset,
                data,
            )
        }
    }

    /// Records a barrier over all memory of the device: a read after it sees
    /// every write before it.
    ///
    /// slang-rhi orders the uses of a buffer that a program binds, uploads
    /// into, or reads back by itself. It does not order an access through an
    /// address that [`ShaderObject::set_buffer_address`] wrote, so a program
    /// records this barrier around the passes that make one, as that method
    /// states.
    ///
    /// # Examples
    ///
    /// See the example of [`ShaderObject::set_buffer_address`].
    ///
    /// # Platform support
    ///
    /// On Vulkan, the barrier does not order a write before it with a write
    /// after it, so when both write the same bytes, which of the two values
    /// stays is undefined. On CUDA, where the commands of a queue run in
    /// order, slang-rhi records nothing.
    pub fn global_barrier(&mut self) {
        // SAFETY: the encoder is live while `self` lives, it is not finished,
        // because `finish` consumes `self`, and no pass of it is open, because
        // every pass ends before its method returns or unwinds.
        unsafe { record_global_barrier(self.raw.as_non_null()) }
    }

    /// Ends the recording and returns the command buffer that holds the
    /// recorded commands.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the end of the recording.
    pub fn finish(self) -> Result<CommandBuffer> {
        let encoder = self.raw.as_ptr();
        let desc = slang_rhi_sys::CommandBufferDesc::default();
        let mut out: *mut ICommandBuffer = ptr::null_mut();
        let result = guard::call("ICommandEncoder::finish", || {
            // SAFETY: `encoder` is live while `self` lives, no pass of it is
            // open, `desc` is a live descriptor with the defaults of the
            // header, and `out` is a live out-pointer.
            unsafe { ICommandEncoder::finish(encoder, &raw const desc, &raw mut out) }
        });
        error::check(Operation::FinishEncoder, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the command
        // buffer with one reference added for the caller.
        let raw =
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::FinishEncoder))?;
        Ok(CommandBuffer {
            raw,
            device: self.device,
            recording: self.recording.into_inner(),
        })
    }
}

/// Checks an upload of `len` bytes at `offset` into the buffer of `region`
/// with an encoder of `device`, and returns the offset as the type of
/// slang-rhi.
///
/// Direct3D 12 allows no copy into `Upload` memory, and slang-rhi records no
/// barrier for a buffer in it, so a later command would race with the copy.
fn check_upload(
    region: &Region,
    device: NonNull<IDevice>,
    offset: u64,
    len: usize,
) -> Result<usize> {
    let operation = Operation::UploadBuffer;
    check_region(
        region,
        device,
        BufferUsage::COPY_DESTINATION,
        "the buffer",
        operation,
    )?;
    if region.memory != MemoryType::DeviceLocal {
        return Err(Error::invalid(
            operation,
            format!(
                "the buffer is in {:?} memory, and an upload needs DeviceLocal memory",
                region.memory
            ),
        ));
    }
    if len == 0 {
        return Err(Error::invalid(operation, "the data is empty"));
    }
    if !offset.is_multiple_of(4) || !len.is_multiple_of(4) {
        return Err(Error::invalid(
            operation,
            format!("the offset {offset} or the length {len} is not a multiple of 4"),
        ));
    }
    check_range(offset, len, region.size, operation)
}

/// Checks and records an upload of `data` at `offset` into the buffer
/// `destination`, which `region` describes, with the encoder `encoder` of
/// `device`.
///
/// # Safety
///
/// `encoder` points to a live command encoder of `device` that is not
/// finished and has no open pass. `destination` points to a live buffer with
/// the device, size, uses, and memory of `region`. Breaking any of these is
/// undefined behaviour.
unsafe fn upload(
    encoder: NonNull<ICommandEncoder>,
    device: NonNull<IDevice>,
    (destination, region): (NonNull<IBuffer>, Region),
    offset: u64,
    data: &[u8],
) -> Result<()> {
    let offset = check_upload(&region, device, offset, data.len())?;
    let encoder = encoder.as_ptr();
    let destination = destination.as_ptr();
    let source = data.as_ptr().cast::<c_void>();
    let size = data.len();
    let result = guard::call("ICommandEncoder::uploadBufferData", || {
        // SAFETY: the caller guarantees that `encoder` and `destination` are
        // live and that no pass is open. The buffer belongs to the device of
        // the encoder, and the range lies inside it, by the check above.
        // `source` points to the `size` readable bytes of `data`, which
        // slang-rhi copies before it returns, and slang-rhi keeps its own
        // reference to the buffer until the command buffer completes.
        unsafe { ICommandEncoder::uploadBufferData(encoder, destination, offset, size, source) }
    });
    error::check(Operation::UploadBuffer, result, None)
}

/// Records a barrier over all memory of the device with the encoder
/// `encoder`.
///
/// # Safety
///
/// `encoder` points to a live command encoder that is not finished and has no
/// open pass. Breaking this is undefined behaviour.
pub(crate) unsafe fn record_global_barrier(encoder: NonNull<ICommandEncoder>) {
    guard::call("ICommandEncoder::globalBarrier", || {
        // SAFETY: the caller guarantees that `encoder` is live, not finished,
        // and without an open pass.
        unsafe { ICommandEncoder::globalBarrier(encoder.as_ptr()) }
    });
}

/// Submits the command buffers `command_buffers` to the queue `queue`, and
/// releases the references of the crate to them after the call, so that no
/// command buffer can be submitted again.
///
/// slang-rhi keeps its own reference to each command buffer until it has run.
///
/// # Safety
///
/// `queue` points to a live command queue, and each command buffer belongs to
/// the device of the queue. Breaking either is undefined behaviour.
unsafe fn submit_owned(
    queue: NonNull<ICommandQueue>,
    command_buffers: Vec<Owned<ICommandBuffer>>,
) -> Result<()> {
    let mut raw_buffers: Vec<*mut ICommandBuffer> =
        command_buffers.iter().map(Owned::as_ptr).collect();
    let count = u32::try_from(raw_buffers.len())
        .map_err(|_overflow| Error::invalid(Operation::Submit, "too many command buffers"))?;
    let desc = slang_rhi_sys::SubmitDesc {
        commandBuffers: raw_buffers.as_mut_ptr(),
        commandBufferCount: count,
        ..slang_rhi_sys::SubmitDesc::default()
    };
    let queue = queue.as_ptr();
    let result = guard::call("ICommandQueue::submit", || {
        // SAFETY: the caller guarantees that `queue` is live and that every
        // command buffer belongs to its device. `desc` names `count` live
        // command buffers, which `command_buffers` keeps alive during the
        // call, no fence, and the CUDA stream that the header gives as the
        // default.
        unsafe { ICommandQueue::submit(queue, &raw const desc) }
    });
    drop(command_buffers);
    error::check(Operation::Submit, result, None)
}

/// Checks with [`check_reads`] and [`check_events`] that the commands of
/// `recordings` can still run, submits the command buffers `command_buffers` to the queue `queue`
/// with [`submit_owned`], and applies `recordings`, the recordings of the
/// command buffers in their order, after the queue has received them, so that
/// every structure that a recording releases is released after the submission.
///
/// # Safety
///
/// As for [`submit_owned`].
unsafe fn submit_recorded(
    queue: NonNull<ICommandQueue>,
    command_buffers: Vec<Owned<ICommandBuffer>>,
    recordings: Vec<Recording>,
) -> Result<()> {
    check_reads(&recordings)?;
    check_events(recordings.iter().map(Recording::handles))?;
    // SAFETY: the caller guarantees the conditions of `submit_owned`.
    let submitted = unsafe { submit_owned(queue, command_buffers) };
    if submitted.is_err() {
        for recording in &recordings {
            recording.handles().forget();
        }
        return submitted;
    }
    for recording in recordings {
        recording.apply();
    }
    Ok(())
}

/// Runs `f` with the pass `raw`, and ends the pass after `f` returns or
/// panics.
///
/// # Safety
///
/// `raw` points to the live pass encoder of a pass that has begun and not
/// ended, whose command encoder stays alive and is not used in any other way
/// until this function returns. `device` is the device of the encoder, and
/// `max_thread_groups` the largest number of thread groups along each axis of
/// a dispatch that it allows. `recording` is the recording of the encoder,
/// with whether the device offers ray queries. Breaking any of these is
/// undefined behaviour.
unsafe fn run_pass<R, E>(
    raw: NonNull<IComputePassEncoder>,
    device: NonNull<IDevice>,
    max_thread_groups: [u32; 3],
    (recording, ray_queries): (&RefCell<Recording>, bool),
    f: impl FnOnce(&mut ComputePassEncoder<'_>) -> std::result::Result<R, E>,
) -> std::result::Result<R, E> {
    let pass = ComputePassEncoder {
        raw,
        device,
        max_thread_groups,
        recording,
        ray_queries,
        bound: false,
        heap: HeapUse::None,
        encoder: PhantomData,
    };
    let pass_encoder = raw.as_ptr();
    run_then_end(pass, f, || {
        guard::call("IComputePassEncoder::end", || {
            // SAFETY: the caller guarantees that the pass is live and open,
            // and `f` has returned, so nothing borrows the pass any longer.
            unsafe { IComputePassEncoder::end(pass_encoder) }
        });
    })
}

/// Runs `f` with `pass`, then `end`, which ends the native pass, then drops
/// `pass`, whether `f` returns a value or an error or panics, and continues a
/// panic of `f` after both.
///
/// The native pass ends before the value of the pass drops, so that every
/// object that the value keeps alive stays alive until the pass has ended.
pub(crate) fn run_then_end<P, R, E>(
    mut pass: P,
    f: impl FnOnce(&mut P) -> std::result::Result<R, E>,
    end: impl FnOnce(),
) -> std::result::Result<R, E> {
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| f(&mut pass)));
    end();
    drop(pass);
    match outcome {
        Ok(value) => value,
        Err(payload) => panic::resume_unwind(payload),
    }
}

impl ComputePassEncoder<'_> {
    /// Binds `pipeline` for the dispatches that follow, runs `f`, which sets
    /// the parameters of the program on its root shader object, and returns
    /// the value of `f`.
    ///
    /// The root shader object holds the global parameters of the program and
    /// exists only inside `f`. `f` returns an error of any type that an
    /// [`Error`] of this crate converts into, as the section
    /// [Errors in the closure of a pass](crate#errors-in-the-closure-of-a-pass)
    /// states.
    ///
    /// The pipeline is bound once `f` returns a value. When the bind fails,
    /// or `f` returns an error or panics, no pipeline is bound, not even an
    /// earlier one, and the pass refuses to dispatch until a later bind
    /// succeeds, so no dispatch runs with parameters that `f` did not finish
    /// setting.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns the error that `f` returns. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the pipeline belongs to another
    /// device, and an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns
    /// no root shader object. `f` does not run in either case. Returns an
    /// error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
    /// that names the parameter when `f` returns a value and leaves a
    /// parameter unset that the program needs, as the section
    /// [Unset parameters](crate#unset-parameters) states, and one of the same
    /// kind when the textures and samplers that `f` sets do not go together, as
    /// [`ShaderObject::set_texture`](crate::ShaderObject::set_texture) and
    /// [`ShaderObject::set_sampler`](crate::ShaderObject::set_sampler) state.
    pub fn bind_pipeline<R, E: From<Error>>(
        &mut self,
        pipeline: &ComputePipeline,
        f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        self.bound = false;
        if pipeline.device_ptr() != self.device {
            return Err(Error::invalid(
                Operation::BindComputePipeline,
                "the pipeline belongs to another device",
            )
            .into());
        }
        self.bind(pipeline.as_ptr(), pipeline.parameters(), f)
    }

    /// Binds the pipeline `pipeline` of the device of the pass, which the
    /// caller keeps alive through the call, runs `f` with its root object, and
    /// marks the pass as bound only when `f` returns a value.
    fn bind<R, E: From<Error>>(
        &mut self,
        pipeline: *mut IComputePipeline,
        parameters: &Parameters,
        f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        self.bound = false;
        let pass = self.raw.as_ptr();
        let root = guard::call("IComputePassEncoder::bindPipeline", || {
            // SAFETY: the pass is live and open while `self` lives, and
            // `pipeline` is a live pipeline of the same device. slang-rhi
            // keeps its own reference to the pipeline.
            unsafe { IComputePassEncoder::bindPipeline(pass, pipeline) }
        });
        // SAFETY: the pass holds the root object until its next
        // `bindPipeline` or until the encoder is freed. `self` stays borrowed
        // mutably until this method returns, so neither happens before the
        // call returns.
        let value = unsafe {
            shader_object::set_parameters(
                root,
                self.device,
                self.pass(),
                parameters,
                Operation::BindComputePipeline,
                f,
            )
        }?;
        self.bound = true;
        self.heap = parameters.heap();
        Ok(value)
    }

    /// Returns the pass as its shader objects see it.
    fn pass(&self) -> Pass<'_> {
        Pass::Compute {
            recording: self.recording,
            ray_queries: self.ray_queries,
        }
    }

    /// Dispatches the bound pipeline with `thread_groups` groups of threads
    /// along the x, y, and z axes.
    ///
    /// The kernel runs once for each thread, and each group has the number of
    /// threads that its `[numthreads(x, y, z)]` attribute declares. A count of
    /// 0 along any axis runs nothing, after the checks of the arguments.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when no pipeline is bound in the pass,
    /// or when a count is larger than the device allows along its axis, which
    /// the Vulkan limit `maxComputeWorkGroupCount` gives, and which is 65535
    /// on Direct3D 12.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the pipeline reaches resources through handles and no resource table is
    /// attached to the encoder.
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when such a
    /// pipeline runs with an acceleration structure in an attached table on a
    /// device without ray queries.
    pub fn dispatch(&mut self, thread_groups: [u32; 3]) -> Result<()> {
        if !self.bound {
            return Err(Error::invalid(
                Operation::Dispatch,
                "no pipeline is bound in the pass",
            ));
        }
        check_heap_use(self.heap, self.pass(), Operation::Dispatch)?;
        check_thread_groups(thread_groups, self.max_thread_groups)?;
        if thread_groups.contains(&0) {
            return Ok(());
        }
        let pass = self.raw.as_ptr();
        let [x, y, z] = thread_groups;
        guard::call("IComputePassEncoder::dispatchCompute", || {
            // SAFETY: the pass is live and open while `self` lives, a
            // pipeline is bound in it, and each count is not 0 and within the
            // limit of the device.
            unsafe { IComputePassEncoder::dispatchCompute(pass, x, y, z) }
        });
        Ok(())
    }
}

/// Checks that each count of `thread_groups` is at most the limit of its axis
/// in `max_thread_groups`.
fn check_thread_groups(thread_groups: [u32; 3], max_thread_groups: [u32; 3]) -> Result<()> {
    for ((axis, count), max) in ["x", "y", "z"]
        .into_iter()
        .zip(thread_groups)
        .zip(max_thread_groups)
    {
        if !within_limit(u64::from(count), u64::from(max)) {
            return Err(Error::invalid(
                Operation::Dispatch,
                format!("{count} thread groups along {axis} exceed the limit {max} of the device"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr::NonNull;

    use slang_rhi_sys::IDevice;

    use super::{
        check_thread_groups, record_global_barrier, run_pass, run_then_end, submit_owned,
        submit_recorded, upload,
    };
    use crate::ErrorKind;
    use crate::acceleration::{Recording, Retained, StateProbe};
    use crate::buffer::{BufferUsage, MemoryType, Region};
    use crate::error::{Error, Operation};
    use crate::fake::{
        Event, FakeAccelerationStructure, FakeBuffer, FakeCommandBuffer, FakeEncoder, FakePass,
        FakeQueue, Log,
    };
    use crate::owned::Owned;
    use crate::parameters::Parameters;
    use crate::resource_table::{Access, Attachments};

    const LIMITS: [u32; 3] = [65535, 65535, 64];

    fn device() -> NonNull<IDevice> {
        NonNull::new(std::ptr::without_provenance_mut(8)).expect("non-zero")
    }

    #[test]
    fn run_pass_ends_the_pass_after_the_closure_returns_its_value() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        // SAFETY: the fake pass lives until the test releases it below, and
        // nothing else uses it during the call.
        let value = unsafe {
            run_pass(pass, device(), LIMITS, (&RefCell::default(), true), |_| {
                crate::Result::Ok(5)
            })
        }
        .expect("the closure succeeds");
        assert_eq!(value, 5);
        assert_eq!(log.events(), [Event::call("pass", "end")]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    /// A value that records its drop in a list of events.
    struct DropRecorder<'l>(&'l RefCell<Vec<&'static str>>);

    impl Drop for DropRecorder<'_> {
        fn drop(&mut self) {
            self.0.borrow_mut().push("drop");
        }
    }

    #[test]
    fn run_then_end_ends_then_drops_the_pass_after_a_value_or_an_error() {
        let events = RefCell::new(Vec::new());
        let value = run_then_end(
            DropRecorder(&events),
            |_| crate::Result::Ok(5),
            || {
                events.borrow_mut().push("end");
            },
        )
        .expect("the closure succeeds");
        assert_eq!(value, 5);
        let error = run_then_end::<_, (), Error>(
            DropRecorder(&events),
            |_| {
                Err(Error::invalid(
                    Operation::Dispatch,
                    "a failure of the closure",
                ))
            },
            || events.borrow_mut().push("end"),
        )
        .expect_err("the closure fails");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Dispatch);
        assert_eq!(*events.borrow(), ["end", "drop", "end", "drop"]);
    }

    #[test]
    fn run_then_end_ends_then_drops_the_pass_before_a_panic_of_the_closure_continues() {
        let events = RefCell::new(Vec::new());
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            run_then_end::<_, (), Error>(
                DropRecorder(&events),
                |_| std::panic::resume_unwind(Box::new("a panic of the closure")),
                || events.borrow_mut().push("end"),
            )
        }));
        let payload = outcome.expect_err("the panic continues");
        assert_eq!(
            payload.downcast_ref::<&str>(),
            Some(&"a panic of the closure")
        );
        assert_eq!(*events.borrow(), ["end", "drop"]);
    }

    #[test]
    fn dispatch_without_a_bound_pipeline_fails_before_any_call() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        // SAFETY: as in the tests above.
        let error = unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| pass.dispatch([1, 1, 1]),
            )
        }
        .expect_err("nothing is bound");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Dispatch);
        assert_eq!(log.events(), [Event::call("pass", "end")]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    #[test]
    fn a_pipeline_that_reads_the_heap_dispatches_only_with_an_attached_table() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        let buffer = FakeBuffer::create(&log, "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let buffer = unsafe { Owned::adopt(buffer.as_ptr()) }.expect("non-null");
        let recording = RefCell::new(Recording::default());
        let pipeline = std::ptr::without_provenance_mut(64);
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline pointer.
        unsafe {
            run_pass(pass, device(), LIMITS, (&recording, true), |pass| {
                let heap = Parameters::default().with_heap(&[]);
                pass.bind(pipeline, &heap, |_root| crate::Result::Ok(()))?;
                for groups in [[1, 1, 1], [0, 1, 1]] {
                    let error = pass.dispatch(groups).expect_err("no table is attached");
                    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                    assert_eq!(error.operation(), Operation::Dispatch);
                }
                *recording.borrow_mut().attachments_mut() =
                    Attachments::of_buffer(buffer, Access::ReadOnly).0;
                pass.dispatch([1, 1, 1])?;
                *recording.borrow_mut().attachments_mut() = Attachments::default();
                pass.bind(pipeline, &Parameters::default(), |_root| {
                    crate::Result::Ok(())
                })?;
                pass.dispatch([2, 1, 1])
            })
        }
        .expect("the dispatches record");
        let dispatches: Vec<Event> = log
            .events()
            .into_iter()
            .filter(|event| matches!(event, Event::Dispatch { .. }))
            .collect();
        assert_eq!(
            dispatches,
            [
                Event::dispatch("pass", [1, 1, 1]),
                Event::dispatch("pass", [2, 1, 1]),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    #[test]
    fn bind_lends_the_root_object_of_the_pass_returns_the_value_and_enables_dispatch() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        let pipeline = std::ptr::without_provenance_mut(64);
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline pointer.
        unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| {
                    let value = pass.bind(pipeline, &Parameters::default(), |root| {
                        root.entry_point(0)
                            .map(drop)
                            .expect_err("the fake root has no entry point");
                        crate::Result::Ok(5)
                    })?;
                    assert_eq!(value, 5);
                    pass.dispatch([2, 3, 4])
                },
            )
        }
        .expect("the dispatch is recorded");
        assert_eq!(
            log.events(),
            [
                Event::bind_pipeline("pass", 64),
                Event::dispatch("pass", [2, 3, 4]),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    #[test]
    fn a_failed_bind_leaves_dispatch_refused() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        FakePass::answer_binds_with_null(pass);
        // SAFETY: as in the tests above.
        let errors = unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| {
                    let bind = pass
                        .bind(
                            std::ptr::without_provenance_mut(64),
                            &Parameters::default(),
                            |_root| crate::Result::Ok(()),
                        )
                        .expect_err("the fake returns no root object");
                    let dispatch = pass.dispatch([1, 1, 1]).expect_err("nothing is bound");
                    crate::Result::Ok((bind.kind(), dispatch.kind()))
                },
            )
        }
        .expect("the closure returns both errors");
        assert_eq!(errors, (ErrorKind::Failed, ErrorKind::InvalidArgument));
        assert_eq!(
            log.events(),
            [Event::bind_pipeline("pass", 64), Event::call("pass", "end")]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    #[test]
    fn a_bind_that_leaves_a_parameter_unset_fails_and_each_bind_starts_anew() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        let pipeline = std::ptr::without_provenance_mut(64);
        let parameters = Parameters::fake(true, &[(0, 8, "`values`")], 64);
        // SAFETY: as in the tests above.
        unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| {
                    pass.bind(pipeline, &Parameters::default(), |_root| {
                        crate::Result::Ok(())
                    })?;
                    pass.dispatch([1, 1, 1])?;
                    for _ in 0..2 {
                        let error = pass
                            .bind(pipeline, &parameters, |_root| crate::Result::Ok(()))
                            .expect_err("a parameter is missing");
                        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                        assert_eq!(error.operation(), Operation::BindComputePipeline);
                        assert!(
                            error.to_string().contains("the parameter `values`"),
                            "{error}"
                        );
                        pass.dispatch([1, 1, 1]).expect_err("nothing is bound");
                    }
                    crate::Result::Ok(())
                },
            )
        }
        .expect("the closure returns a value");
        assert_eq!(
            log.events(),
            [
                Event::bind_pipeline("pass", 64),
                Event::dispatch("pass", [1, 1, 1]),
                Event::bind_pipeline("pass", 64),
                Event::bind_pipeline("pass", 64),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    /// An error type of a caller of the crate.
    #[derive(Debug)]
    enum CallerError {
        Rhi(Error),
        Own(&'static str),
    }

    impl From<Error> for CallerError {
        fn from(error: Error) -> Self {
            Self::Rhi(error)
        }
    }

    #[test]
    fn a_closure_that_fails_or_panics_in_a_bind_leaves_dispatch_refused_until_the_next_bind() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        let pipeline = std::ptr::without_provenance_mut(64);
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline pointer.
        let outcome: Result<(), CallerError> = unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| {
                    pass.bind(pipeline, &Parameters::default(), |_root| {
                        Ok::<_, CallerError>(())
                    })?;
                    let own = pass
                        .bind(pipeline, &Parameters::default(), |_root| {
                            Err::<(), _>(CallerError::Own("no such parameter"))
                        })
                        .expect_err("the closure fails");
                    assert!(matches!(own, CallerError::Own("no such parameter")));
                    let refused = pass.dispatch([1, 1, 1]).expect_err("the bind failed");
                    assert_eq!(refused.kind(), ErrorKind::InvalidArgument);
                    pass.bind(pipeline, &Parameters::default(), |_root| {
                        Ok::<_, CallerError>(())
                    })?;
                    pass.dispatch([1, 1, 1])?;
                    let payload = catch_unwind(AssertUnwindSafe(|| {
                        pass.bind(
                            pipeline,
                            &Parameters::default(),
                            |_root| -> crate::Result<()> {
                                std::panic::resume_unwind(Box::new("a panic of the closure"))
                            },
                        )
                    }))
                    .expect_err("the panic continues");
                    assert_eq!(
                        payload.downcast_ref::<&str>(),
                        Some(&"a panic of the closure")
                    );
                    pass.dispatch([2, 1, 1])?;
                    Ok(())
                },
            )
        };
        let error = outcome.expect_err("the last bind panicked");
        assert!(
            matches!(&error, CallerError::Rhi(error) if error.kind() == ErrorKind::InvalidArgument
                && error.operation() == Operation::Dispatch),
            "{error:?}"
        );
        assert_eq!(
            log.events(),
            [
                Event::bind_pipeline("pass", 64),
                Event::bind_pipeline("pass", 64),
                Event::bind_pipeline("pass", 64),
                Event::dispatch("pass", [1, 1, 1]),
                Event::bind_pipeline("pass", 64),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    #[test]
    fn check_thread_groups_accepts_counts_up_to_the_limit_and_zero() {
        check_thread_groups([65535, 65535, 64], LIMITS).expect("at the limit");
        check_thread_groups([0, 0, 0], LIMITS).expect("nothing to run");
        for groups in [[65536, 1, 1], [1, 65536, 1], [1, 1, 65], [u32::MAX; 3]] {
            let error = check_thread_groups(groups, LIMITS).expect_err("past the limit");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{groups:?}");
            assert_eq!(error.operation(), Operation::Dispatch);
        }
    }

    #[test]
    fn check_thread_groups_checks_nothing_against_a_limit_of_0() {
        check_thread_groups([u32::MAX; 3], [0; 3]).expect("no limit");
        check_thread_groups([u32::MAX, 65535, 1], [0, 65535, 0]).expect("the limit of y");
        let error = check_thread_groups([u32::MAX, 65536, 1], [0, 65535, 0])
            .expect_err("past the limit of y");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    }

    #[test]
    fn dispatch_past_the_limit_of_the_device_fails_before_any_call() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline pointer.
        let error = unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| {
                    pass.bind(
                        std::ptr::without_provenance_mut(64),
                        &Parameters::default(),
                        |_root| crate::Result::Ok(()),
                    )?;
                    pass.dispatch([1, 1, 65])
                },
            )
        }
        .expect_err("past the limit");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            log.events(),
            [Event::bind_pipeline("pass", 64), Event::call("pass", "end")]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    #[test]
    fn an_empty_dispatch_is_checked_and_makes_no_native_call() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline pointer.
        let errors = unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| {
                    let unbound = pass.dispatch([0, 1, 1]).expect_err("nothing is bound");
                    pass.bind(
                        std::ptr::without_provenance_mut(64),
                        &Parameters::default(),
                        |_root| crate::Result::Ok(()),
                    )?;
                    for groups in [[0, 1, 1], [1, 0, 1], [1, 1, 0]] {
                        pass.dispatch(groups)?;
                    }
                    let excess = pass.dispatch([0, 1, 65]).expect_err("past the limit");
                    crate::Result::Ok([unbound.kind(), excess.kind()])
                },
            )
        }
        .expect("the empty dispatches succeed");
        assert_eq!(errors, [ErrorKind::InvalidArgument; 2]);
        assert_eq!(
            log.events(),
            [Event::bind_pipeline("pass", 64), Event::call("pass", "end")]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    #[test]
    fn a_failed_bind_after_a_successful_one_refuses_dispatch() {
        let log = Log::new();
        let pass = FakePass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline pointer.
        let error = unsafe {
            run_pass(
                pass,
                device(),
                LIMITS,
                (&RefCell::default(), true),
                |pass| {
                    pass.bind(
                        std::ptr::without_provenance_mut(64),
                        &Parameters::default(),
                        |_root| crate::Result::Ok(()),
                    )?;
                    FakePass::answer_binds_with_null(pass.raw);
                    pass.bind(
                        std::ptr::without_provenance_mut(128),
                        &Parameters::default(),
                        |_root| crate::Result::Ok(()),
                    )
                    .expect_err("the fake returns no root object");
                    pass.dispatch([1, 1, 1])
                },
            )
        }
        .expect_err("the last bind failed");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Dispatch);
        assert_eq!(
            log.events(),
            [
                Event::bind_pipeline("pass", 64),
                Event::bind_pipeline("pass", 128),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakePass::release_raw(pass) };
    }

    /// A buffer of 16 bytes that an encoder of [`device`] can upload into.
    fn region() -> Region {
        Region {
            device: device(),
            size: 16,
            usage: BufferUsage::COPY_DESTINATION,
            memory: MemoryType::DeviceLocal,
        }
    }

    #[test]
    fn an_upload_passes_its_buffer_offset_and_data_to_the_encoder() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let buffer = FakeBuffer::create(&log, "buffer");
        for (offset, data) in [
            (0_u64, &[1_u8; 16][..]),
            (4, &[1, 2, 3, 4, 5, 6, 7, 8]),
            (12, &[9; 4]),
        ] {
            // SAFETY: the fake encoder and buffer are live, and no pass is
            // open.
            unsafe { upload(encoder, device(), (buffer, region()), offset, data) }
                .expect("the upload is recorded");
        }
        assert_eq!(
            log.events(),
            [
                Event::upload_buffer("encoder", "buffer", 0, &[1; 16]),
                Event::upload_buffer("encoder", "buffer", 4, &[1, 2, 3, 4, 5, 6, 7, 8]),
                Event::upload_buffer("encoder", "buffer", 12, &[9; 4]),
            ]
        );
        // SAFETY: the test owns the reference of each `create` and releases it
        // once.
        unsafe { FakeBuffer::release_raw(buffer) };
        // SAFETY: as above.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn a_global_barrier_reaches_the_encoder() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        // SAFETY: the fake encoder is live, and no pass is open.
        unsafe { record_global_barrier(encoder) };
        assert_eq!(log.events(), [Event::call("encoder", "globalBarrier")]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn an_upload_is_refused_before_any_call_with_the_reason() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let buffer = FakeBuffer::create(&log, "buffer");
        let other = NonNull::new(std::ptr::without_provenance_mut(16)).expect("non-zero");
        let valid = region();
        let cases = [
            (
                Region {
                    device: other,
                    ..valid
                },
                0,
                4,
                "the buffer belongs to another device",
            ),
            (
                Region {
                    usage: BufferUsage::all() - BufferUsage::COPY_DESTINATION,
                    ..valid
                },
                0,
                4,
                "the buffer does not have the use COPY_DESTINATION",
            ),
            (
                Region {
                    memory: MemoryType::Upload,
                    ..valid
                },
                0,
                4,
                "the buffer is in Upload memory, and an upload needs DeviceLocal memory",
            ),
            (valid, 0, 0, "the data is empty"),
            (
                valid,
                2,
                4,
                "the offset 2 or the length 4 is not a multiple of 4",
            ),
            (
                valid,
                4,
                6,
                "the offset 4 or the length 6 is not a multiple of 4",
            ),
            (
                valid,
                0,
                20,
                "20 bytes at the offset 0 do not fit the 16 bytes of the buffer",
            ),
            (
                valid,
                16,
                4,
                "4 bytes at the offset 16 do not fit the 16 bytes of the buffer",
            ),
            (
                valid,
                u64::MAX - 3,
                8,
                "8 bytes at the offset 18446744073709551612 do not fit the 16 bytes of the buffer",
            ),
        ];
        for (region, offset, len, reason) in cases {
            // SAFETY: the fake encoder and buffer are live, no pass is open,
            // and each region is refused before the buffer is used.
            let error =
                unsafe { upload(encoder, device(), (buffer, region), offset, &vec![0; len]) }
                    .expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{reason}");
            assert_eq!(error.operation(), Operation::UploadBuffer, "{reason}");
            assert_eq!(
                error.to_string(),
                format!("cannot upload into a buffer: {reason}")
            );
        }
        assert_eq!(log.events(), []);
        // SAFETY: the test owns the reference of each `create` and releases it
        // once.
        unsafe { FakeBuffer::release_raw(buffer) };
        // SAFETY: as above.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn an_upload_that_slang_rhi_refuses_returns_its_error() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let buffer = FakeBuffer::create(&log, "buffer");
        FakeEncoder::answer_uploads_with_out_of_memory(encoder);
        // SAFETY: the fake encoder and buffer are live, and no pass is open.
        let error = unsafe { upload(encoder, device(), (buffer, region()), 0, &[0; 4]) }
            .expect_err("the encoder refuses the upload");
        assert_eq!(error.kind(), ErrorKind::OutOfMemory);
        assert_eq!(error.operation(), Operation::UploadBuffer);
        assert_eq!(log.events(), [Event::call("encoder", "uploadBufferData")]);
        // SAFETY: the test owns the reference of each `create` and releases it
        // once.
        unsafe { FakeBuffer::release_raw(buffer) };
        // SAFETY: as above.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn submit_owned_releases_each_command_buffer_after_the_queue_takes_its_own() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let first = FakeCommandBuffer::create(&log, "first");
        let second = FakeCommandBuffer::create(&log, "second");
        // SAFETY: each fake command buffer is live, and its one reference
        // passes to the owning pointer.
        let owned = [first, second].map(|raw| unsafe { Owned::adopt(raw.as_ptr()) });
        let owned: Vec<_> = owned
            .into_iter()
            .map(|raw| raw.expect("non-null"))
            .collect();
        // SAFETY: the fake queue is live, and the fake command buffers have
        // no device that the queue checks.
        unsafe { submit_owned(queue, owned) }.expect("the queue receives them");
        assert_eq!(
            log.events(),
            [
                Event::add_ref("first", 2),
                Event::add_ref("second", 2),
                Event::submit("queue", &["first", "second"]),
                Event::release("first", 1),
                Event::release("second", 1),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        // The queue releases the references that it took when it is freed.
        unsafe { FakeQueue::release_raw(queue) };
        assert_eq!(
            log.events()[5..],
            [
                Event::release("queue", 0),
                Event::freed("queue"),
                Event::release("first", 0),
                Event::freed("first"),
                Event::release("second", 0),
                Event::freed("second"),
            ]
        );
    }

    #[test]
    fn submit_recorded_releases_what_a_recording_keeps_only_after_the_submission() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let raw = FakeCommandBuffer::create(&log, "commands");
        // SAFETY: the fake command buffer is live, and its one reference
        // passes to the owning pointer.
        let commands = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let structure = FakeAccelerationStructure::create(&log, "structure");
        // SAFETY: the new fake structure carries one reference, which the
        // owning pointer takes.
        let structure = unsafe { Owned::adopt(structure.as_ptr()) }.expect("non-null");
        let mut recording = Recording::default();
        recording.retain(Retained::of(structure));
        // SAFETY: the fake queue is live, and the fake command buffer has no
        // device that the queue checks.
        unsafe { submit_recorded(queue, vec![commands], vec![recording]) }
            .expect("the queue receives it");
        assert_eq!(
            log.events(),
            [
                Event::add_ref("commands", 2),
                Event::submit("queue", &["commands"]),
                Event::release("commands", 1),
                Event::release("structure", 0),
                Event::freed("structure"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn submit_recorded_applies_each_recording_in_order_after_a_submission_and_none_after_a_failure()
    {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let probe = StateProbe::default();
        // SAFETY: the fake queue is live, and no command buffer is passed.
        unsafe {
            submit_recorded(
                queue,
                Vec::new(),
                vec![probe.recording(), probe.recording()],
            )
        }
        .expect("the queue receives the empty work");
        assert_eq!(probe.generation(), Some(2));

        let failing = StateProbe::default();
        let raw = FakeCommandBuffer::create(&log, "commands");
        // SAFETY: the fake command buffer is live, and its one reference
        // passes to the owning pointer.
        let commands = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        FakeQueue::answer_submits_with_failure(queue);
        // SAFETY: the fake queue is live, and the fake command buffer has no
        // device that the queue checks.
        let error = unsafe { submit_recorded(queue, vec![commands], vec![failing.recording()]) }
            .expect_err("the queue refuses the work");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::Submit);
        assert_eq!(failing.generation(), None);
        assert_eq!(
            log.events()[1..],
            [
                Event::call("queue", "submit"),
                Event::release("commands", 0),
                Event::freed("commands"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn submit_recorded_refuses_a_stale_update_before_the_submission_and_changes_no_state() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let raw = FakeCommandBuffer::create(&log, "commands");
        // SAFETY: the fake command buffer is live, and its one reference
        // passes to the owning pointer.
        let commands = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let probe = StateProbe::default();
        let stale = probe.update_in_place();
        probe.recording().apply();
        let other = StateProbe::default();
        // SAFETY: the fake queue is live, and the fake command buffer has no
        // device that the queue checks.
        let error =
            unsafe { submit_recorded(queue, vec![commands], vec![other.recording(), stale]) }
                .expect_err("the source of the update has changed");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Submit);
        assert_eq!(probe.generation(), Some(1));
        assert_eq!(other.generation(), None);
        assert_eq!(
            log.events(),
            [Event::release("commands", 0), Event::freed("commands")]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn submit_owned_with_no_command_buffer_submits_an_empty_list() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        // SAFETY: the fake queue is live.
        unsafe { submit_owned(queue, Vec::new()) }.expect("the queue receives nothing");
        assert_eq!(log.events(), [Event::submit("queue", &[])]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }
}
