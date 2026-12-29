use std::ffi::c_void;
use std::ptr::{self, NonNull};

use slang_rhi_sys::{CpuAccessMode, IBuffer, ICommandEncoder, IDevice, IQueryPool, QueryType};

use crate::buffer::{Buffer, BufferUsage, Region, check_range, check_region};
use crate::command::CommandEncoder;
use crate::device::Device;
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;
use crate::query::{create_pool, is_resolved};
use crate::timestamp::record_timestamp;

/// The bytes of a buffer that a command buffer copies for the host, which the
/// program reads without a wait once the device has made the copy.
///
/// [`CommandEncoder::read_back`] returns one. [`Device::read_buffer`] waits
/// for the device instead.
///
/// A read-back holds its [`Device`], so the device lives at least as long as
/// the read-back. It can be dropped at any time, because slang-rhi keeps the
/// memory of the copy until the submission has finished.
///
/// A read-back is neither [`Send`] nor [`Sync`], because slang-rhi documents
/// no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`CommandEncoder::read_back`].
///
/// A read-back cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Readback>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Readback>();
/// ```
#[derive(Debug)]
pub struct Readback {
    copy: HostCopy,
    device: Device,
}

impl CommandEncoder {
    /// Records a copy of `size` bytes of `buffer`, starting `offset` bytes
    /// into it, into memory that the host reads later through the returned
    /// [`Readback`].
    ///
    /// The copy holds the bytes that the buffer has at this place among the
    /// commands of the encoder. The exception is a write through an address
    /// from
    /// [`ShaderObject::set_buffer_address`](crate::ShaderObject::set_buffer_address),
    /// which slang-rhi does not order with the copy. Record a
    /// [`CommandEncoder::global_barrier`] between the two.
    ///
    /// The buffer needs the use [`BufferUsage::COPY_SOURCE`].
    ///
    /// # Examples
    ///
    /// This example uploads into a buffer, reads it back, and does other work
    /// until the bytes are there. It needs a GPU driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{BufferDesc, BufferUsage, Device, DeviceDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let desc = BufferDesc::new(16, BufferUsage::COPY_DESTINATION | BufferUsage::COPY_SOURCE);
    /// let buffer = device.create_buffer(&desc, None)?;
    ///
    /// let queue = device.queue()?;
    /// let mut encoder = queue.create_command_encoder()?;
    /// encoder.upload_buffer(&buffer, 0, &[1; 16])?;
    /// let readback = encoder.read_back(&buffer, 8, 8)?;
    /// queue.submit([encoder.finish()?])?;
    ///
    /// let bytes = loop {
    ///     if let Some(bytes) = readback.read()? {
    ///         break bytes;
    ///     }
    ///     println!("the device is still busy");
    /// };
    /// assert_eq!(bytes, [1; 8]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the buffer belongs to another
    /// device, when it does not have the use [`BufferUsage::COPY_SOURCE`],
    /// when `size` is 0, or when the range ends past the end of the buffer.
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), also before
    /// any call, when the device does not offer timestamps. Returns the error
    /// that slang-rhi reports for the creation of the memory of the copy or of
    /// the timestamp that marks its end.
    ///
    /// # Platform support
    ///
    /// The call records a timestamp, so on Vulkan it has the need of
    /// [`CommandEncoder::write_timestamp`].
    pub fn read_back(&mut self, buffer: &Buffer, offset: u64, size: u64) -> Result<Readback> {
        self.device().check_timestamps(Operation::RecordReadback)?;
        // SAFETY: the encoder is live while `self` lives and belongs to the
        // device, which is live too and offers timestamps by the check above.
        // It is not finished, because `finish` consumes `self`, and no pass of
        // it is open, because every pass ends before its method returns or
        // unwinds. `buffer` keeps its native buffer, which the region
        // describes, alive during the call. The queue has to support
        // timestamps too. The crate cannot check that, because slang-rhi does
        // not report it, and the section `# Platform support` of this method
        // states it as a need.
        let copy = unsafe {
            HostCopy::record(
                self.as_non_null(),
                self.device().as_non_null(),
                (buffer.as_non_null(), Region::of(buffer)),
                offset,
                size,
            )
        }?;
        Ok(Readback {
            copy,
            device: self.device().clone(),
        })
    }
}

impl Readback {
    /// Returns the number of bytes of the read-back.
    ///
    /// # Examples
    ///
    /// See the example of [`Readback::read_into`].
    #[must_use]
    pub fn size(&self) -> usize {
        self.copy.size
    }

    /// Returns the bytes of the read-back, or `None` when the device has not
    /// finished the submission of the copy.
    ///
    /// The call never waits for the device, and it can be repeated after it
    /// returned the bytes. It returns `None` forever when the command buffer of
    /// the copy was dropped without a submission, and it can do so when the
    /// submission failed. A loop that waits for the bytes needs an end of its
    /// own when either can happen.
    ///
    /// To reuse memory for several read-backs, call [`Readback::read_into`].
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::read_back`].
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the state of the submission
    /// or for the mapping of the memory.
    ///
    /// # Platform support
    ///
    /// The limits of [`Readback::read_into`] on Vulkan and on Direct3D 12 apply
    /// here too.
    pub fn read(&self) -> Result<Option<Vec<u8>>> {
        // SAFETY: the device is live while `self` lives, and the copy was
        // recorded with an encoder of it.
        unsafe { self.copy.read(self.device.as_non_null()) }
    }

    /// Copies the bytes of the read-back into `out` and returns `true`, or
    /// returns `false` and leaves `out` unchanged when the device has not
    /// finished the submission of the copy.
    ///
    /// Use it in place of [`Readback::read`] to fill memory that the program
    /// already has. It returns `false` in the cases in which [`Readback::read`]
    /// returns `None`.
    ///
    /// # Examples
    ///
    /// This function reads one read-back after another into the same memory. It
    /// is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::{Readback, Result};
    ///
    /// fn sum(readbacks: &[Readback]) -> Result<Option<u64>> {
    ///     let mut bytes = Vec::new();
    ///     let mut sum = 0;
    ///     for readback in readbacks {
    ///         bytes.resize(readback.size(), 0);
    ///         if !readback.read_into(&mut bytes)? {
    ///             return Ok(None);
    ///         }
    ///         sum += bytes.iter().map(|byte| u64::from(*byte)).sum::<u64>();
    ///     }
    ///     Ok(Some(sum))
    /// }
    /// # let _ = sum;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the length of `out` differs from
    /// [`Readback::size`], and the error that slang-rhi reports for
    /// the state of the submission or for the mapping of the memory.
    ///
    /// # Platform support
    ///
    /// On Vulkan, slang-rhi records no barrier that makes the copy visible to
    /// the host, which Vulkan requires, so the bytes could be older than the
    /// copy. This was read in the source of slang-rhi and not observed.
    /// [`Device::read_buffer`] does not take this path.
    ///
    /// On Direct3D 12, the device can be removed while the program runs, such
    /// as by a reset of the driver. The call can then return `true` for a copy
    /// that never finished, with wrong bytes in `out`. This was read in the
    /// source of slang-rhi and not observed. To detect it, signal a fence with
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with), and
    /// call [`Fence::current_value`](crate::Fence::current_value) after the
    /// read. That call returns an error once the device is removed.
    pub fn read_into(&self, out: &mut [u8]) -> Result<bool> {
        // SAFETY: the device is live while `self` lives, and the copy was
        // recorded with an encoder of it.
        unsafe { self.copy.read_into(self.device.as_non_null(), out) }
    }

    /// Returns whether the device has finished the submission of the copy,
    /// after which [`Readback::read`] returns the bytes.
    ///
    /// The call never waits for the device, and it needs no memory for the
    /// bytes. It returns `false` forever when the command buffer of the copy was
    /// dropped without a submission, and it can do so when the submission failed.
    ///
    /// # Examples
    ///
    /// This function counts the read-backs that a program can read now. It is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::{Readback, Result};
    ///
    /// fn count_ready(readbacks: &[Readback]) -> Result<usize> {
    ///     let mut count = 0;
    ///     for readback in readbacks {
    ///         count += usize::from(readback.is_ready()?);
    ///     }
    ///     Ok(count)
    /// }
    /// # let _ = count_ready;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the state of the
    /// submission.
    ///
    /// # Platform support
    ///
    /// On Direct3D 12, the device can be removed while the program runs, such
    /// as by a reset of the driver. The call can then return `true` for a copy
    /// that never finished. This was read in the source of slang-rhi and not
    /// observed. To detect it, signal a fence with
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with), and
    /// call [`Fence::current_value`](crate::Fence::current_value) after
    /// `is_ready`. `current_value` returns an error once the device is removed.
    pub fn is_ready(&self) -> Result<bool> {
        self.copy.is_ready()
    }
}

/// The memory of a copy for the host, with the timestamp that the device
/// writes after the copy.
///
/// Its invariant is that no other value of the crate names the buffer or the
/// pool, that the buffer has `size` bytes in memory that the host reads, and
/// that the one command that writes the buffer is in the same command buffer
/// as the one that writes the one slot of the pool.
#[derive(Debug)]
struct HostCopy {
    buffer: Owned<IBuffer>,
    written: Owned<IQueryPool>,
    size: usize,
}

impl HostCopy {
    /// Checks and records a copy of `size` bytes at `offset` of the buffer
    /// `source`, which `region` describes, and then a timestamp, with the
    /// encoder `encoder` of `device`.
    ///
    /// # Safety
    ///
    /// `device` points to a live device that offers timestamps, and `encoder`
    /// to a live command encoder of it that is not finished and has no open
    /// pass, and whose queue supports timestamps. `source`
    /// points to a live buffer with the device, size, uses, and memory of
    /// `region`. Breaking any of these is undefined behaviour.
    unsafe fn record(
        encoder: NonNull<ICommandEncoder>,
        device: NonNull<IDevice>,
        (source, region): (NonNull<IBuffer>, Region),
        offset: u64,
        size: u64,
    ) -> Result<Self> {
        let operation = Operation::RecordReadback;
        let (offset, len) = check_source(&region, device, offset, size)?;
        // SAFETY: the caller guarantees that `device` is live, and the size is
        // not 0 by the check above.
        let buffer = unsafe { create_host_buffer(device, size) }?;
        // SAFETY: the caller guarantees that `device` is live and offers
        // timestamps, and the count is not 0.
        let written = unsafe { create_pool(device, QueryType::Timestamp, 1, operation) }?;
        let destination = buffer.as_ptr();
        guard::call("ICommandEncoder::copyBuffer", || {
            // SAFETY: the caller guarantees that `encoder` and `source` are
            // live and that no pass is open. Both buffers belong to the device
            // of the encoder and have the uses of a copy, the range lies
            // inside the source by the check above, and it fills the
            // destination. slang-rhi keeps its own reference to both buffers
            // until the command buffer completes.
            unsafe {
                ICommandEncoder::copyBuffer(
                    encoder.as_ptr(),
                    destination,
                    0,
                    source.as_ptr(),
                    offset,
                    len,
                );
            }
        });
        // SAFETY: the caller guarantees the conditions on `encoder`, its
        // device, and its queue, and the new pool belongs to that device and
        // has one slot.
        unsafe { record_timestamp(encoder, written.as_non_null(), 0) };
        Ok(Self {
            buffer,
            written,
            size: len,
        })
    }

    /// Returns whether the device has finished the submission of the copy.
    fn is_ready(&self) -> Result<bool> {
        // SAFETY: the pool is live while `self` lives and has one slot.
        unsafe { is_resolved(self.written.as_non_null(), 1, Operation::ReadReadback) }
    }

    /// Returns the bytes when the device has finished the submission of the
    /// copy, and allocates no memory for them before.
    ///
    /// # Safety
    ///
    /// As for [`HostCopy::read_into`].
    unsafe fn read(&self, device: NonNull<IDevice>) -> Result<Option<Vec<u8>>> {
        if !self.is_ready()? {
            return Ok(None);
        }
        let mut bytes = vec![0; self.size];
        // SAFETY: the caller guarantees the conditions on `device`.
        let ready = unsafe { self.read_into(device, &mut bytes) }?;
        Ok(ready.then_some(bytes))
    }

    /// Copies the bytes into `out` when the device has finished the submission
    /// of the copy, and returns whether it has.
    ///
    /// # Safety
    ///
    /// `device` points to the live device of the encoder that recorded the
    /// copy. Breaking this is undefined behaviour.
    unsafe fn read_into(&self, device: NonNull<IDevice>, out: &mut [u8]) -> Result<bool> {
        let operation = Operation::ReadReadback;
        if out.len() != self.size {
            return Err(Error::invalid(
                operation,
                format!(
                    "the output has {} bytes and the read-back {}",
                    out.len(),
                    self.size
                ),
            ));
        }
        if !self.is_ready()? {
            return Ok(false);
        }
        let device = device.as_ptr();
        let buffer = self.buffer.as_ptr();
        let mut mapped: *mut c_void = ptr::null_mut();
        let result = guard::call("IDevice::mapBuffer", || {
            // SAFETY: the caller guarantees that `device` is live, `buffer` is
            // a live buffer of it in memory that the host reads, which is not
            // mapped, because this function is the only one that maps it and
            // unmaps it before it returns, and `mapped` is a live out-pointer.
            unsafe { IDevice::mapBuffer(device, buffer, CpuAccessMode::Read, &raw mut mapped) }
        });
        error::check(operation, result, None)?;
        let mapped = NonNull::new(mapped.cast::<u8>());
        if let Some(mapped) = mapped {
            // SAFETY: `mapped` points to the `size` bytes of the buffer, which
            // stay mapped until the call below. The device does not write
            // them, because the one submission that does has finished by the
            // check above, and any byte is a valid `u8`. `out` has `size`
            // writable bytes by the check above, and is memory of the program
            // that the new buffer does not overlap.
            unsafe { ptr::copy_nonoverlapping(mapped.as_ptr(), out.as_mut_ptr(), self.size) };
        }
        let result = guard::call("IDevice::unmapBuffer", || {
            // SAFETY: `device` and `buffer` are live as above, the call above
            // mapped the buffer, and nothing uses the mapping any longer.
            unsafe { IDevice::unmapBuffer(device, buffer) }
        });
        error::check(operation, result, None)?;
        match mapped {
            Some(_) => Ok(true),
            None => Err(Error::null(operation)),
        }
    }
}

/// Checks a read-back of `size` bytes at `offset` of the buffer of `region`
/// with an encoder of `device`, and returns the offset and the size as the
/// types of slang-rhi.
fn check_source(
    region: &Region,
    device: NonNull<IDevice>,
    offset: u64,
    size: u64,
) -> Result<(usize, usize)> {
    let operation = Operation::RecordReadback;
    check_region(
        region,
        device,
        BufferUsage::COPY_SOURCE,
        "the buffer",
        operation,
    )?;
    if size == 0 {
        return Err(Error::invalid(operation, "the size is 0"));
    }
    let len = usize::try_from(size).map_err(|_overflow| {
        Error::invalid(operation, format!("{size} bytes do not fit host memory"))
    })?;
    Ok((check_range(offset, len, region.size, operation)?, len))
}

/// Creates a buffer of `size` bytes on the device `device` in memory that the
/// host reads, as the destination of a copy.
///
/// # Safety
///
/// `device` points to a live device, and `size` is not 0. Breaking either is
/// undefined behaviour.
unsafe fn create_host_buffer(device: NonNull<IDevice>, size: u64) -> Result<Owned<IBuffer>> {
    let operation = Operation::RecordReadback;
    let desc = slang_rhi_sys::BufferDesc {
        size,
        memoryType: slang_rhi_sys::MemoryType::ReadBack,
        usage: slang_rhi_sys::BufferUsage::CopyDestination,
        ..slang_rhi_sys::BufferDesc::default()
    };
    let mut out: *mut IBuffer = ptr::null_mut();
    let result = guard::call("IDevice::createBuffer", || {
        // SAFETY: the caller guarantees that `device` is live. `desc` is a
        // live descriptor of a size that is not 0, the null pointer gives no
        // initial data, and `out` is a live out-pointer.
        unsafe {
            IDevice::createBuffer(device.as_ptr(), &raw const desc, ptr::null(), &raw mut out)
        }
    });
    error::check(operation, result, None)?;
    // SAFETY: the call succeeded, and slang-rhi returns the buffer with one
    // reference added for the caller.
    unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use slang_rhi_sys::{IDevice, QueryResultState, QueryType};

    use super::{HostCopy, check_source};
    use crate::ErrorKind;
    use crate::buffer::{BufferUsage, MemoryType, Region};
    use crate::error::Operation;
    use crate::fake::{Event, FakeBuffer, FakeDevice, FakeEncoder, FakeQueryPool, Log};

    fn region(device: NonNull<IDevice>, size: u64, usage: BufferUsage) -> Region {
        Region {
            device,
            size,
            usage,
            memory: MemoryType::DeviceLocal,
        }
    }

    /// Records a read-back of 4 bytes at the offset 8 of a buffer of 16 bytes
    /// on the fake device `device`.
    fn record(log: &Log, device: NonNull<IDevice>) -> HostCopy {
        let encoder = FakeEncoder::create(log, "encoder");
        let source = FakeBuffer::create(log, "source");
        let region = region(device, 16, BufferUsage::COPY_SOURCE);
        // SAFETY: the fake device, encoder, and buffer are live, and the
        // region gives the buffer the device.
        let copy = unsafe { HostCopy::record(encoder, device, (source, region), 8, 4) }
            .expect("the read-back is recorded");
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(source) };
        copy
    }

    /// Returns the calls of `log` that map or unmap memory.
    fn mappings(log: &Log) -> Vec<Event> {
        let map = Event::call("device", "mapBuffer");
        let unmap = Event::call("device", "unmapBuffer");
        log.events()
            .into_iter()
            .filter(|event| *event == map || *event == unmap)
            .collect()
    }

    #[test]
    fn the_timestamp_follows_the_copy_into_a_private_buffer_for_the_host() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        let copy = record(&log, device);
        assert_eq!(
            log.events()[..4],
            [
                Event::create_buffer(
                    "device",
                    4,
                    slang_rhi_sys::MemoryType::ReadBack,
                    slang_rhi_sys::BufferUsage::CopyDestination
                ),
                Event::create_query_pool("device", QueryType::Timestamp, 1),
                Event::copy_buffer("encoder", ("created", 0), ("source", 8), 4),
                Event::write_timestamp("encoder", "pool", 0),
            ]
        );
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn read_into_maps_the_memory_only_once_the_timestamp_is_resolved_and_can_repeat() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        FakeDevice::set_mapped(device, &[1, 2, 3, 4]);
        let copy = record(&log, device);
        let pool = copy.written.as_non_null();
        let mut out = [9; 4];
        for state in [QueryResultState::Reset, QueryResultState::Pending] {
            FakeQueryPool::set_state(pool, state);
            // SAFETY: the fake device recorded the copy and is live.
            assert!(!unsafe { copy.read_into(device, &mut out) }.expect("the state is read"));
        }
        assert_eq!(out, [9; 4]);
        assert_eq!(mappings(&log), []);
        FakeQueryPool::set_state(pool, QueryResultState::Resolved);
        for _ in 0..2 {
            out = [9; 4];
            // SAFETY: as above.
            assert!(unsafe { copy.read_into(device, &mut out) }.expect("the bytes are read"));
            assert_eq!(out, [1, 2, 3, 4]);
        }
        let map = Event::call("device", "mapBuffer");
        let unmap = Event::call("device", "unmapBuffer");
        assert_eq!(mappings(&log), [map.clone(), unmap.clone(), map, unmap]);
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn read_returns_the_bytes_once_the_timestamp_is_resolved_and_maps_nothing_before() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        FakeDevice::set_mapped(device, &[1, 2, 3, 4]);
        let copy = record(&log, device);
        let pool = copy.written.as_non_null();
        for state in [QueryResultState::Reset, QueryResultState::Pending] {
            FakeQueryPool::set_state(pool, state);
            // SAFETY: the fake device recorded the copy and is live.
            let bytes = unsafe { copy.read(device) }.expect("the state is read");
            assert_eq!(bytes, None);
        }
        assert_eq!(mappings(&log), []);
        FakeQueryPool::set_state(pool, QueryResultState::Resolved);
        // SAFETY: as above.
        let bytes = unsafe { copy.read(device) }.expect("the bytes are read");
        assert_eq!(bytes, Some(vec![1, 2, 3, 4]));
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failed_query_of_the_state_and_a_failed_map_are_errors_of_read() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        let copy = record(&log, device);
        let pool = copy.written.as_non_null();
        FakeQueryPool::set_state(pool, QueryResultState::Resolved);
        FakeDevice::answer_maps_with_failure(device);
        // SAFETY: the fake device recorded the copy and is live.
        let map = unsafe { copy.read(device) }.expect_err("the map fails");
        let maps = mappings(&log);
        FakeQueryPool::answer_states_with_failure(pool);
        // SAFETY: as above.
        let query = unsafe { copy.read(device) }.expect_err("the query fails");
        for error in [map, query] {
            assert_eq!(error.kind(), ErrorKind::Failed);
            assert_eq!(error.operation(), Operation::ReadReadback);
        }
        assert_eq!(mappings(&log), maps, "a failed query maps nothing");
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn is_ready_only_asks_whether_the_timestamp_is_resolved() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        let copy = record(&log, device);
        let pool = copy.written.as_non_null();
        let before = log.events().len();
        for (state, ready) in [
            (QueryResultState::Reset, false),
            (QueryResultState::Pending, false),
            (QueryResultState::Resolved, true),
        ] {
            FakeQueryPool::set_state(pool, state);
            assert_eq!(copy.is_ready().expect("the state is read"), ready);
        }
        let query = Event::query("pool", "getResultState", 0, 1);
        assert_eq!(
            log.events()[before..],
            [query.clone(), query.clone(), query]
        );
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failed_query_of_the_state_is_an_error_of_is_ready_and_of_read_into() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        let copy = record(&log, device);
        FakeQueryPool::answer_states_with_failure(copy.written.as_non_null());
        let mut out = [9; 4];
        for result in [
            copy.is_ready(),
            // SAFETY: the fake device recorded the copy and is live.
            unsafe { copy.read_into(device, &mut out) },
        ] {
            let error = result.expect_err("the query fails");
            assert_eq!(error.kind(), ErrorKind::Failed);
            assert_eq!(error.operation(), Operation::ReadReadback);
        }
        assert_eq!(out, [9; 4]);
        assert_eq!(mappings(&log), []);
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn an_output_of_another_length_is_refused_before_any_call() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        let copy = record(&log, device);
        FakeQueryPool::set_state(copy.written.as_non_null(), QueryResultState::Resolved);
        let before = log.events().len();
        for len in [0, 3, 5] {
            // SAFETY: the fake device recorded the copy and is live.
            let error =
                unsafe { copy.read_into(device, &mut vec![0; len]) }.expect_err("wrong length");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::ReadReadback);
        }
        assert_eq!(log.events().len(), before);
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failed_map_is_not_unmapped_and_a_map_without_memory_is() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        let copy = record(&log, device);
        FakeQueryPool::set_state(copy.written.as_non_null(), QueryResultState::Resolved);
        let mut out = [9; 4];
        FakeDevice::answer_maps_with_null(device);
        // SAFETY: the fake device recorded the copy and is live.
        let error = unsafe { copy.read_into(device, &mut out) }.expect_err("no memory");
        assert_eq!(error.kind(), ErrorKind::Failed);
        FakeDevice::answer_maps_with_failure(device);
        // SAFETY: as above.
        let error = unsafe { copy.read_into(device, &mut out) }.expect_err("the map fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::ReadReadback);
        assert_eq!(out, [9; 4]);
        let map = Event::call("device", "mapBuffer");
        assert_eq!(
            mappings(&log),
            [map.clone(), Event::call("device", "unmapBuffer"), map]
        );
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failed_unmap_is_an_error() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        FakeDevice::set_mapped(device, &[1, 2, 3, 4]);
        let copy = record(&log, device);
        FakeQueryPool::set_state(copy.written.as_non_null(), QueryResultState::Resolved);
        FakeDevice::answer_unmaps_with_failure(device);
        // SAFETY: the fake device recorded the copy and is live.
        let error = unsafe { copy.read_into(device, &mut [0; 4]) }.expect_err("the unmap fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::ReadReadback);
        drop(copy);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn a_failed_or_null_creation_of_the_memory_records_nothing() {
        let log = Log::new();
        let device = FakeDevice::create(&log, "device");
        let encoder = FakeEncoder::create(&log, "encoder");
        let source = FakeBuffer::create(&log, "source");
        let created = Event::create_buffer(
            "device",
            4,
            slang_rhi_sys::MemoryType::ReadBack,
            slang_rhi_sys::BufferUsage::CopyDestination,
        );
        for answer in [
            FakeDevice::answer_creations_with_failure,
            FakeDevice::answer_creations_with_null,
        ] {
            answer(device);
            let region = region(device, 16, BufferUsage::COPY_SOURCE);
            // SAFETY: the fake device, encoder, and buffer are live, and the
            // region gives the buffer the device.
            let error = unsafe { HostCopy::record(encoder, device, (source, region), 8, 4) }
                .expect_err("no buffer");
            assert_eq!(error.kind(), ErrorKind::Failed);
            assert_eq!(error.operation(), Operation::RecordReadback);
        }
        assert_eq!(log.events(), [created.clone(), created]);
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once.
        unsafe { FakeEncoder::release_raw(encoder) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(source) };
        // SAFETY: as above.
        unsafe { FakeDevice::release_raw(device) };
    }

    #[test]
    fn check_source_requires_the_device_the_use_and_a_range_inside_the_buffer() {
        let device =
            |address| NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero");
        let source = region(device(8), 16, BufferUsage::COPY_SOURCE);
        assert_eq!(
            check_source(&source, device(8), 0, 16).expect("the whole buffer"),
            (0, 16)
        );
        assert_eq!(
            check_source(&source, device(8), 15, 1).expect("the last byte"),
            (15, 1)
        );
        for (region, offset, size, reason) in [
            (
                region(device(16), 16, BufferUsage::COPY_SOURCE),
                0,
                16,
                "the buffer belongs to another device",
            ),
            (
                region(device(8), 16, BufferUsage::UNORDERED_ACCESS),
                0,
                16,
                "the buffer does not have the use COPY_SOURCE",
            ),
            (source, 0, 0, "the size is 0"),
            (
                source,
                1,
                16,
                "16 bytes at the offset 1 do not fit the 16 bytes of the buffer",
            ),
            (
                source,
                u64::MAX,
                1,
                "1 bytes at the offset 18446744073709551615 do not fit the 16 bytes of the buffer",
            ),
        ] {
            let error = check_source(&region, device(8), offset, size).expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::RecordReadback);
            assert!(error.to_string().ends_with(reason), "{error}");
        }
    }
}
