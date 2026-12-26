use super::{Count, Draw};
use crate::backend;
use crate::batch::Batch;
use crate::buffer::Buffer;
use crate::error::Result;

impl Draw<'_> {
    /// Adds the draw of the first `vertices` vertices of the vertex buffers to
    /// `batch`.
    ///
    /// It checks the draw as [`Draw::submit`] does, but the GPU draws only
    /// once the batch is submitted. Each recorded draw has a render pass of
    /// its own, which first clears the targets that [`Draw::clear`] and
    /// [`Draw::clear_depth`] clear. The draw keeps its arguments, so it can be
    /// recorded again.
    ///
    /// # Examples
    ///
    /// This example draws two sets of triangles into one target with one
    /// submission. It is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, RenderPipeline, Result, Texture};
    ///
    /// fn draw_both(
    ///     device: &Device,
    ///     pipeline: &RenderPipeline,
    ///     positions: [&Buffer<[f32; 2]>; 2],
    ///     target: &Texture,
    /// ) -> Result<()> {
    ///     let mut batch = device.batch()?;
    ///     for positions in positions {
    ///         let vertices = u32::try_from(positions.len()).unwrap_or(u32::MAX);
    ///         pipeline
    ///             .draw()
    ///             .vertex("position", positions)
    ///             .target(target)
    ///             .record(&mut batch, vertices)?;
    ///     }
    ///     batch.submit()?;
    ///     Ok(())
    /// }
    /// # let _ = draw_both;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that [`Draw::submit`]
    /// returns. The kind is
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) also
    /// when the batch belongs to another device than the pipeline, and
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend) also when slang-rhi
    /// failed while an earlier command of the batch was recorded.
    pub fn record(&self, batch: &mut Batch, vertices: u32) -> Result<()> {
        self.record_count(batch, Count::Vertices(vertices), None)
    }

    /// Adds the draw of the vertices that the first `count` indices of
    /// `indices` select to `batch`.
    ///
    /// It checks the draw as [`Draw::submit_indexed`] does, and works as
    /// [`Draw::record`] does otherwise.
    ///
    /// # Examples
    ///
    /// See the example of [`Draw::record`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`Draw::submit_indexed`] and [`Draw::record`] return.
    pub fn record_indexed(
        &self,
        batch: &mut Batch,
        indices: &Buffer<u32>,
        count: u32,
    ) -> Result<()> {
        let buffer = self.bound_index(indices);
        self.record_count(
            batch,
            Count::Indices { buffer, count },
            Some(indices.backend()),
        )
    }

    fn record_count(
        &self,
        batch: &mut Batch,
        count: Count,
        indices: Option<&backend::Buffer>,
    ) -> Result<()> {
        let pipeline = self.pipeline;
        let subject = self.subject();
        let batch = batch.for_command(&pipeline.device, subject.operation())?;
        let plan = self.plan(count)?;
        batch.draw(
            &pipeline.inner,
            subject,
            &self.recording(&plan, indices),
            self.counts(count),
        )
    }
}
