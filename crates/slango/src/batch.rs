use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;
use std::time::Duration;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};

mod readback;
mod timer;

pub use readback::Readback;
pub use timer::GpuTimer;

pub(crate) const CREATE: &str = "create a batch";
const GROUP: &str = "group commands of a batch";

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
/// - [`Batch::read_back`] adds a copy of a buffer for the host.
///
/// [`Batch::time`] measures a part of the batch, and [`Batch::debug_group`]
/// names one for a graphics debugger.
///
/// [`Batch::submit`] then hands all of them to the GPU. The commands take
/// effect as if they ran one after the other, so a command reads what an
/// earlier one wrote. Vulkan has two exceptions:
///
/// - A command that writes elements through an address from
///   [`Call::address`](crate::Call::address) is not ordered after an earlier
///   command that wrote the same elements, through an address or a bound
///   parameter.
/// - slang-rhi does not synchronize two draws into the same target, one right
///   after the other. When the second keeps the contents of the target, it
///   may load old colours or depths on some GPUs. This was not observed.
///
/// A command copies its plain values when it is recorded, and reads its
/// buffers and textures when it runs. The batch keeps everything that its
/// commands use, so the program can drop its own handles at any time.
///
/// A [`ResourceTable`](crate::ResourceTable) that a command attaches stays
/// attached for every later command of the batch, also for one that does not
/// name it. No later command can use an entry of the table in another way,
/// such as write a buffer that the table holds for reading only, or draw into
/// a texture that it holds. Record such a command before the first one with
/// the table, or in another batch. A recorded command holds the table as it was,
/// and the documentation of [`ResourceTable`](crate::ResourceTable) says when to
/// add its entries.
///
/// A call that does not take the batch is not part of it.
/// [`Buffer::write`](crate::Buffer::write),
/// [`Buffer::read`](crate::Buffer::read),
/// [`Texture::write_level`](crate::Texture::write_level),
/// [`Texture::read_level`](crate::Texture::read_level),
/// [`Texture::generate_mip_levels`](crate::Texture::generate_mip_levels), a
/// single dispatch, a call of a function, and a build of an acceleration
/// structure submit their own work at once, so they take effect before every
/// command of a batch that is still open. A `Buffer::write` between two
/// recorded commands therefore runs before both, and both see the new
/// elements.
///
/// A command that a check refuses adds nothing, and the program can correct
/// it and go on with the batch. After an error of slang-rhi while a command
/// is recorded, the batch can hold a part of that command, so every later
/// call with it fails with [`ErrorKind::Backend`], [`Batch::submit`]
/// included. slang-rhi itself refuses a texture whose format does not suit its
/// parameter, a draw that samples or writes its own target, and a command that
/// conflicts with the table of an earlier one, so the program records the
/// commands again in a new batch after these mistakes.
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
    /// What tells the batch from every other one.
    identity: Rc<()>,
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
            identity: Rc::new(()),
            thread_bound: PhantomData,
        })
    }
}

impl Batch {
    /// Runs `f`, which records commands into the batch, and gives those
    /// commands the name `name` and the colour `colour` in a graphics debugger.
    ///
    /// `colour` gives red, green, and blue, each from 0.0 to 1.0. A group can
    /// hold other groups. It ends when `f` returns, fails, or panics, and when
    /// `f` fails, the commands that it recorded before stay in the batch.
    ///
    /// # Examples
    ///
    /// This example names two dispatches, on a device whose groups reach a
    /// debugger. It is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Batch, Buffer, DeviceOptions, Kernel, Result};
    ///
    /// fn blur(batch: &mut Batch, rows: &Kernel, columns: &Kernel, image: &Buffer<f32>) -> Result<()> {
    ///     batch.debug_group("blur", [0.0, 0.5, 1.0], |batch| {
    ///         rows.call().bind("image", image).record(batch, [64, 64, 1])?;
    ///         columns.call().bind("image", image).record(batch, [64, 64, 1])
    ///     })
    /// }
    ///
    /// let options = DeviceOptions::default().with_debug_labels(true);
    /// # let _ = (blur, options);
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of `f` when it fails. Otherwise it returns an
    /// [`Error`] of kind [`ErrorKind::InvalidArgument`] when `f` leaves another
    /// batch in the place of this one. `f` does not run when the kind is
    /// [`ErrorKind::InvalidArgument`] because `name` holds a NUL byte or a value
    /// of `colour` is not from 0.0 to 1.0, or when it is [`ErrorKind::Backend`]
    /// because slang-rhi failed while an earlier command of the batch was
    /// recorded.
    ///
    /// # Panics
    ///
    /// Panics when `f` panics, after the group has ended.
    ///
    /// # Platform support
    ///
    /// On Vulkan, a group reaches the debugger only on a device with
    /// [`DeviceOptions::debug_labels`](crate::DeviceOptions::debug_labels), and
    /// nothing reports a group that does not. On Direct3D 12, it does so only
    /// when slang-rhi finds the library `WinPixEventRuntime.dll`. On a device
    /// of the type `DeviceType::Cuda` or `DeviceType::Cpu`, a group has no
    /// effect.
    pub fn debug_group<R>(
        &mut self,
        name: &str,
        colour: [f32; 3],
        f: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        self.inner.check_intact(GROUP)?;
        check_label(name, colour)?;
        self.inner.push_group(name, colour, GROUP)?;
        let group = Group {
            identity: self.identity(),
            batch: self,
        };
        let value = f(&mut *group.batch)?;
        group.batch.check_is(&group.identity, GROUP)?;
        Ok(value)
    }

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
    /// - A [`Tlas`](crate::Tlas) that a recorded trace reads was updated since
    ///   the trace was recorded, and now holds geometry whose flag of
    ///   [`RayTracingPipelineFlags`](crate::RayTracingPipelineFlags) the
    ///   pipeline lacks.
    ///
    /// The kind is the same when slang-rhi reports an error while it submits
    /// the batch.
    ///
    /// On Direct3D 12 and on a device of the type
    /// `DeviceType::Cuda`, the GPU can then have run a part of the batch or all
    /// of it, so the contents of every buffer and texture that the batch writes
    /// are unspecified. This was read in the source of slang-rhi and not
    /// observed.
    ///
    /// When any command of the batch reaches resources through handles, the
    /// kind is [`ErrorKind::InvalidArgument`] whenever slang-rhi refuses what
    /// the batch holds. That includes a [`Blas`](crate::Blas) or a
    /// [`Tlas`](crate::Tlas) that was updated since the recording, as described
    /// above. Every dispatch, draw, and trace counts as one that reads each
    /// [`Tlas`](crate::Tlas) in its own tables and in those of the earlier
    /// commands of the batch.
    ///
    /// This call can also refuse a trace that
    /// [`Trace::record`](crate::Trace::record) accepted, because `record`
    /// checks only the tables of the trace itself. That happens when the trace
    /// reaches resources through handles, and an earlier command attached a
    /// table with spheres, linear swept spheres, or an opacity micromap whose
    /// flag the pipeline of the trace lacks. Set the flag, or record the trace
    /// in another batch.
    ///
    /// The refusals also include a write of a buffer of handles after a command
    /// that reads them was recorded, when it gives the buffer a handle of a
    /// table that neither this command nor an earlier one of the batch
    /// attached, or one of an entry that joined its table after the recording.
    pub fn submit(self) -> Result<Submission> {
        Ok(Submission {
            inner: self.inner.submit()?,
            thread_bound: PhantomData,
        })
    }

    fn identity(&self) -> Rc<()> {
        Rc::clone(&self.identity)
    }

    /// Fails with [`ErrorKind::InvalidArgument`] when the closure of
    /// `operation` replaced the batch of `identity` by this one.
    fn check_is(&self, identity: &Rc<()>, operation: &'static str) -> Result<()> {
        if Rc::ptr_eq(&self.identity, identity) {
            return Ok(());
        }
        Err(
            Error::new(ErrorKind::InvalidArgument, operation).with_detail(
                "the closure left another batch in the place of the one that it received"
                    .to_owned(),
            ),
        )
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

/// An open debug group of the batch of `identity`, which ends when the value
/// is dropped, unless another batch has taken the place of its own.
struct Group<'b> {
    batch: &'b mut Batch,
    identity: Rc<()>,
}

impl Drop for Group<'_> {
    fn drop(&mut self) {
        if Rc::ptr_eq(&self.batch.identity, &self.identity) {
            self.batch.inner.pop_group();
        }
    }
}

/// Checks the name and the colour of a debug group.
fn check_label(name: &str, colour: [f32; 3]) -> Result<()> {
    let refused = |detail| Err(Error::new(ErrorKind::InvalidArgument, GROUP).with_detail(detail));
    if name.contains('\0') {
        return refused(format!(
            "the name `{}` holds a NUL byte",
            name.escape_debug()
        ));
    }
    match colour.iter().find(|value| !(0.0..=1.0).contains(*value)) {
        Some(value) => refused(format!(
            "the colour holds {value:?}, and each of its values is from 0.0 to 1.0"
        )),
        None => Ok(()),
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
    /// A device of the type `DeviceType::Cuda` cannot report the progress of a
    /// submission. Neither can a Vulkan device without timeline semaphores,
    /// the counters through which Vulkan reports how far the GPU has come.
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

#[cfg(test)]
mod tests;
