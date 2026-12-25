use super::{Call, Subject, check_workgroups, prepare};
use crate::batch::Batch;
use crate::error::Result;

impl Call<'_> {
    /// Adds the call to `batch`, to run the kernel on at least as many threads
    /// as `elements` gives along each of the three axes.
    ///
    /// It checks the arguments and rounds the number of thread groups up as
    /// [`Call::dispatch`] does, but the kernel runs only once the batch is
    /// submitted. The call keeps its arguments, so it can be recorded again,
    /// in the same batch or in another one.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::batch`](crate::Device::batch).
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`Call::dispatch`] returns. The kind is
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) also
    /// when the batch belongs to another device than the kernel, and
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) also when slang-rhi
    /// failed while an earlier command of the batch was recorded.
    pub fn record(&self, batch: &mut Batch, elements: [u32; 3]) -> Result<()> {
        batch.for_command(&self.kernel.device, self.subject().operation())?;
        self.record_groups(batch, self.groups_of(elements)?)
    }

    /// Adds the call to `batch`, to run the kernel in `groups` thread groups
    /// along each of the three axes.
    ///
    /// It works as [`Call::record`] does, without the rounding.
    ///
    /// # Examples
    ///
    /// This example adds a call of two thread groups to a batch. It is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Batch, Buffer, Kernel, Result};
    ///
    /// fn fill(batch: &mut Batch, kernel: &Kernel, data: &Buffer<u32>) -> Result<()> {
    ///     kernel.call().bind("data", data).record_groups(batch, [2, 1, 1])
    /// }
    /// # let _ = fill;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that [`Call::record`]
    /// returns.
    pub fn record_groups(&self, batch: &mut Batch, groups: [u32; 3]) -> Result<()> {
        let kernel = self.kernel;
        let subject = self.subject();
        let batch = batch.for_command(&kernel.device, subject.operation())?;
        let plan = prepare(subject, kernel, &self.arguments)?;
        check_workgroups(subject, groups, kernel.device.backend().max_workgroups())?;
        batch.dispatch(
            &kernel.inner,
            subject,
            &kernel.layout,
            &plan,
            &self.arguments,
            groups,
        )
    }

    pub(crate) fn subject(&self) -> Subject<'_> {
        Subject::Kernel(&self.kernel.layout.name)
    }
}
