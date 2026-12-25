use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};

pub(crate) const CREATE: &str = "create a batch";

/// Commands that the GPU runs in one submission, in the order in which the
/// program recorded them.
///
/// Get one from [`Device::batch`]. A call, a draw, or a trace adds itself to
/// the batch in place of a submission of its own:
///
/// - [`Call::record`](crate::Call::record) and
///   [`Call::record_groups`](crate::Call::record_groups) add a dispatch of a
///   kernel.
/// - [`Draw::record`](crate::Draw::record) and
///   [`Draw::record_indexed`](crate::Draw::record_indexed) add a draw.
/// - [`Trace::record`](crate::Trace::record) adds a dispatch of rays.
///
/// [`Batch::submit`] then hands all of them to the GPU. The commands take
/// effect as if they ran one after the other, so a command reads what an
/// earlier one wrote. The exception of [`Call::address`](crate::Call::address)
/// applies here too: on Vulkan, two commands that write the same elements
/// through an address are not ordered.
///
/// A command copies its plain values when it is recorded, and reads its
/// buffers and textures when it runs. The batch keeps everything that its
/// commands use, so the program can drop its own handles at any time.
///
/// A call that does not take the batch is not part of it.
/// [`Buffer::write`](crate::Buffer::write),
/// [`Buffer::read`](crate::Buffer::read), a single dispatch, a call of a
/// function, and a build of an acceleration structure submit their own work
/// at once, so they take effect before every command of a batch that is
/// still open. A `Buffer::write` between two recorded commands therefore runs
/// before both, and both see the new elements.
///
/// A command that a check refuses adds nothing, and the program can correct
/// it and go on with the batch. After an error of slang-rhi while a command
/// is recorded, the batch can hold a part of that command, so every later
/// call with it fails with [`ErrorKind::Backend`], [`Batch::submit`]
/// included.
///
/// A batch that is dropped runs nothing. A batch is neither [`Send`] nor
/// [`Sync`], because it stays on the thread that created its [`Device`]. This
/// program does not compile, because a batch is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Batch>();
/// ```
///
/// This program does not compile either, because a batch is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Batch>();
/// ```
///
/// # Examples
///
/// See the example of [`Device::batch`].
///
/// # Platform support
///
/// Batches need the feature `rhi`. With the feature `wgpu`, the type exists
/// so that a program compiles on both backends, and [`Device::batch`] fails.
#[must_use = "a batch runs nothing until it is submitted"]
pub struct Batch {
    device: Device,
    inner: backend::Batch,
    thread_bound: PhantomData<*const ()>,
}

/// The work of a [`Batch`] that was submitted, whose progress the program can
/// follow.
///
/// [`Batch::submit`] returns one. Dropping it neither waits for the work nor
/// cancels it.
///
/// A submission is neither [`Send`] nor [`Sync`], because it stays on the
/// thread that created its [`Device`]. This program does not compile, because
/// a submission is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Submission>();
/// ```
///
/// This program does not compile either, because a submission is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Submission>();
/// ```
///
/// # Examples
///
/// See the example of [`Device::batch`].
pub struct Submission {
    inner: backend::Submission,
    thread_bound: PhantomData<*const ()>,
}

impl Device {
    /// Starts an empty batch, to which calls, draws, and traces add
    /// themselves before the program submits them together.
    ///
    /// After the first [`Batch::submit`], dropping the last handle of the
    /// device and of everything created from it waits until the GPU has
    /// finished all the work of the device. To choose the point of that wait,
    /// read a buffer with [`Buffer::read`](crate::Buffer::read) first.
    ///
    /// # Examples
    ///
    /// This example adds 1 to each element of a buffer and then doubles it,
    /// with two commands in one submission, and waits for the submission. It
    /// needs the feature `rhi` and a GPU driver or a software driver at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "steps",
    ///     r#"
    ///         RWStructuredBuffer<uint> data;
    ///
    ///         [shader("compute")]
    ///         [numthreads(4, 1, 1)]
    ///         void increment(uint3 id : SV_DispatchThreadID) { data[id.x] += 1; }
    ///
    ///         [shader("compute")]
    ///         [numthreads(4, 1, 1)]
    ///         void double_each(uint3 id : SV_DispatchThreadID) { data[id.x] *= 2; }
    ///     "#,
    /// )?;
    /// let data = Buffer::from_slice(&device, &[1_u32, 2, 3, 4])?;
    /// let mut batch = device.batch()?;
    /// module.kernel("increment")?.call().bind("data", &data).record(&mut batch, [4, 1, 1])?;
    /// module.kernel("double_each")?.call().bind("data", &data).record(&mut batch, [4, 1, 1])?;
    /// let submission = batch.submit()?;
    /// assert!(submission.wait(Duration::from_secs(10))?);
    /// assert_eq!(data.read()?, [4, 6, 8, 10]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Unsupported`] with the
    /// feature `wgpu`, and of kind [`ErrorKind::Backend`] when slang-rhi
    /// reports an error.
    pub fn batch(&self) -> Result<Batch> {
        Ok(Batch {
            inner: backend::Batch::new(self.backend())?,
            device: self.clone(),
            thread_bound: PhantomData,
        })
    }
}

impl Batch {
    /// Submits the commands of the batch to the GPU and returns without
    /// waiting for them.
    ///
    /// A batch without commands can be submitted too.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::batch`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Backend`], and submits
    /// nothing, in these cases:
    ///
    /// - slang-rhi failed earlier while a command of the batch was recorded.
    /// - A [`Blas`](crate::Blas) that a recorded command reads through a
    ///   [`Tlas`](crate::Tlas) was updated since the command was recorded.
    /// - slang-rhi reports an error while it submits the batch.
    pub fn submit(self) -> Result<Submission> {
        Ok(Submission {
            inner: self.inner.submit()?,
            thread_bound: PhantomData,
        })
    }

    /// Returns the batch of the backend for a command of `operation` that
    /// works with objects of `device`.
    ///
    /// It fails with [`ErrorKind::Backend`] after a failure of slang-rhi while
    /// an earlier command was recorded, and with
    /// [`ErrorKind::InvalidArgument`] when the batch belongs to another
    /// device.
    pub(crate) fn for_command(
        &mut self,
        device: &Device,
        operation: &'static str,
    ) -> Result<&mut backend::Batch> {
        self.inner.check_intact(operation)?;
        if self.device != *device {
            return Err(Error::new(ErrorKind::InvalidArgument, operation)
                .with_detail("the batch belongs to another device".to_owned()));
        }
        Ok(&mut self.inner)
    }
}

impl fmt::Debug for Batch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Batch")
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

impl Submission {
    /// Returns whether the GPU has finished the work of the batch, without
    /// waiting for it.
    ///
    /// # Examples
    ///
    /// This example does other work on the host until the GPU has finished a
    /// batch. It is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Batch, Result};
    ///
    /// fn run(batch: Batch, work: fn()) -> Result<()> {
    ///     let submission = batch.submit()?;
    ///     while !submission.is_complete()? {
    ///         work();
    ///     }
    ///     Ok(())
    /// }
    /// # let _ = run;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Unsupported`] on a device
    /// that cannot report the progress of a submission, and of kind
    /// [`ErrorKind::Backend`] when slang-rhi reports an error.
    ///
    /// # Platform support
    ///
    /// A device of the type `DeviceType::Cuda` and a Vulkan device without
    /// timeline semaphores cannot report the progress of a submission.
    pub fn is_complete(&self) -> Result<bool> {
        self.inner.is_complete()
    }

    /// Waits until the GPU has finished the work of the batch, for at most
    /// `timeout`, and returns whether it has.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::batch`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Submission::is_complete`]
    /// returns.
    ///
    /// # Platform support
    ///
    /// See [`Submission::is_complete`].
    pub fn wait(&self, timeout: Duration) -> Result<bool> {
        self.inner.wait(timeout)
    }
}

impl fmt::Debug for Submission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Submission").finish_non_exhaustive()
    }
}
