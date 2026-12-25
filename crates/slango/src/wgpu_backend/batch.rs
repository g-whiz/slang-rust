use std::borrow::Cow;
use std::time::Duration;

use super::device::Device;
use super::kernel::Kernel;
use super::ray_tracing::RayTracingPipeline;
use super::render::RenderPipeline;
use crate::batch::CREATE;
use crate::call::{CallArgument, Plan, Subject};
use crate::draw::Recording;
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{Binding, KernelLayout};

/// The commands of a [`crate::Batch`], which the backend wgpu never creates.
#[derive(Debug)]
pub(crate) enum Batch {}

/// The submitted work of a [`crate::Submission`], which the backend wgpu
/// never creates, because it has no batch to submit.
#[derive(Debug)]
pub(crate) enum Submission {}

impl Batch {
    /// Fails, because the backend has no batches.
    pub(crate) fn new(_device: &Device) -> Result<Self> {
        Err(Error::new(ErrorKind::Unsupported, CREATE).with_detail(
            "a batch needs the feature `rhi` of slango, and this build has the feature `wgpu`"
                .to_owned(),
        ))
    }

    pub(crate) fn check_intact(&self, _operation: &'static str) -> Result<()> {
        match *self {}
    }

    pub(crate) fn dispatch(
        &mut self,
        _kernel: &Kernel,
        _subject: Subject<'_>,
        _layout: &KernelLayout,
        _plan: &Plan,
        _arguments: &[(Cow<'_, str>, CallArgument<'_>)],
        _groups: [u32; 3],
    ) -> Result<()> {
        match *self {}
    }

    pub(crate) fn draw(
        &mut self,
        _pipeline: &RenderPipeline,
        _subject: Subject<'_>,
        _recording: &Recording<'_, '_>,
    ) -> Result<()> {
        match *self {}
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a trace hands the backend the checked parts of its dispatch, as a call does"
    )]
    pub(crate) fn trace(
        &mut self,
        _pipeline: &RayTracingPipeline,
        _subject: Subject<'_>,
        _bindings: &[Binding],
        _plan: &Plan,
        _arguments: &[(Cow<'_, str>, CallArgument<'_>)],
        _ray_generation: usize,
        _size: [u32; 3],
    ) -> Result<()> {
        match *self {}
    }

    pub(crate) fn submit(self) -> Result<Submission> {
        match self {}
    }
}

impl Submission {
    pub(crate) fn is_complete(&self) -> Result<bool> {
        match *self {}
    }

    pub(crate) fn wait(&self, _timeout: Duration) -> Result<bool> {
        match *self {}
    }
}
