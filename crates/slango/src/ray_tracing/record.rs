use super::Trace;
use crate::batch::Batch;
use crate::error::Result;

impl Trace<'_> {
    /// Adds the dispatch of `size` rays along the x, y, and z axes to
    /// `batch`.
    ///
    /// It checks the trace as [`Trace::dispatch`] does, but the rays run only
    /// once the batch is submitted. The trace keeps its arguments, so it can
    /// be recorded again.
    ///
    /// # Examples
    ///
    /// This example traces two frames that accumulate into one buffer with one
    /// submission. It is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, RayTracingPipeline, Result, Tlas};
    ///
    /// fn trace_two(
    ///     device: &Device,
    ///     pipeline: &RayTracingPipeline,
    ///     scene: &Tlas,
    ///     image: &Buffer<[f32; 4]>,
    /// ) -> Result<()> {
    ///     let mut batch = device.batch()?;
    ///     for frame in 0..2_u32 {
    ///         pipeline
    ///             .trace("rayGen")
    ///             .tlas("scene", scene)
    ///             .bind("image", image)
    ///             .set("frame", frame)
    ///             .record(&mut batch, [64, 64, 1])?;
    ///     }
    ///     batch.submit()?;
    ///     Ok(())
    /// }
    /// # let _ = trace_two;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`Trace::dispatch`] returns. The kind is
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) also
    /// when the batch belongs to another device than the pipeline, and
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) also when slang-rhi
    /// failed while an earlier command of the batch was recorded.
    pub fn record(&self, batch: &mut Batch, size: [u32; 3]) -> Result<()> {
        let pipeline = self.pipeline;
        let subject = self.subject();
        let batch = batch.for_command(&pipeline.device, subject.operation())?;
        let (plan, index) = self.prepare(size)?;
        batch.trace(
            &pipeline.inner,
            subject,
            &pipeline.snapshot.bindings,
            &plan,
            &self.arguments,
            index,
            size,
        )
    }
}
