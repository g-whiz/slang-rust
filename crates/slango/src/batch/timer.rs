use std::fmt;
use std::marker::PhantomData;

use super::Batch;
use crate::backend;
use crate::error::Result;

const TIME: &str = "time a part of a batch";

/// The time that the GPU takes for a part of a [`Batch`].
///
/// [`Batch::time`] returns one.
///
/// A timer is neither [`Send`] nor [`Sync`], because it stays on the thread
/// that created its [`Device`](crate::Device). This program does not compile,
/// because a timer is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::GpuTimer>();
/// ```
///
/// This program does not compile either, because a timer is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::GpuTimer>();
/// ```
///
/// # Examples
///
/// See the example of [`Batch::time`].
pub struct GpuTimer {
    inner: backend::GpuTimer,
    thread_bound: PhantomData<*const ()>,
}

impl Batch {
    /// Runs `f`, which records commands into the batch, and returns its value
    /// with a timer of what the GPU takes for them.
    ///
    /// The time runs from the end of the commands before those of `f` to the
    /// end of the last command of `f`. A command that shares no buffer or
    /// texture with the commands of `f` can overlap them, so the time of a few
    /// small commands is an estimate.
    ///
    /// When `f` fails, the commands that it recorded before stay in the batch.
    ///
    /// # Examples
    ///
    /// This example measures a dispatch. It is compiled but not run:
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use slango::{Buffer, Kernel, Result};
    ///
    /// fn measure(kernel: &Kernel, data: &Buffer<f32>) -> Result<Option<u64>> {
    ///     let mut batch = data.device().batch()?;
    ///     let ((), timer) = batch.time(|batch| {
    ///         kernel.call().bind("data", data).record(batch, [64, 1, 1])
    ///     })?;
    ///     batch.submit()?.wait(Duration::from_secs(1))?;
    ///     timer.nanoseconds()
    /// }
    /// # let _ = measure;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of `f` when it fails. Otherwise it returns an
    /// [`Error`](crate::Error) of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// `f` leaves another batch in the place of this one, and of kind
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) when slang-rhi
    /// reports an error or failed while an earlier command of the batch was
    /// recorded. The kind is
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) on a device
    /// that cannot measure times.
    pub fn time<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R>) -> Result<(R, GpuTimer)> {
        self.inner.check_intact(TIME)?;
        let timer = self.inner.start_timer(TIME)?;
        let identity = self.identity();
        let value = f(self)?;
        self.check_is(&identity, TIME)?;
        self.inner.check_intact(TIME)?;
        self.inner.stop_timer(&timer, TIME)?;
        Ok((
            value,
            GpuTimer {
                inner: timer,
                thread_bound: PhantomData,
            },
        ))
    }
}

impl GpuTimer {
    /// Returns the time in nanoseconds, or `None` while the GPU has not
    /// finished the batch. It never waits.
    ///
    /// It returns `None` forever when the batch was dropped, and can do so when
    /// [`Batch::submit`] failed, so a loop that waits for the time needs an end
    /// of its own when either can happen.
    ///
    /// # Examples
    ///
    /// See the example of [`Batch::time`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of kind
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) in these cases:
    ///
    /// - The clock of the GPU started again at 0 during the measurement.
    /// - The device reports no frequency for its clock.
    /// - The time does not fit in a [`u64`].
    /// - slang-rhi reports an error.
    ///
    /// # Platform support
    ///
    /// On Direct3D 12, the device can be removed while the program runs, such
    /// as by a reset of the driver. The call can then return a wrong time, from
    /// a batch that never finished. This was read in the source of slang-rhi
    /// and not observed. To detect it, call
    /// [`Submission::is_complete`](crate::Submission::is_complete) after the
    /// read. That call returns an error once the device is removed.
    pub fn nanoseconds(&self) -> Result<Option<u64>> {
        self.inner.nanoseconds(TIME)
    }
}

impl fmt::Debug for GpuTimer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpuTimer").finish_non_exhaustive()
    }
}
