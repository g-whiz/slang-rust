use super::acceleration::unsupported;
use super::device::Device;
use super::module::Module;
use crate::call::{CallArgument, Plan, Subject};
use crate::error::Result;
use crate::layout::{Binding, RayTracingLayout};
use crate::ray_tracing::{CREATE, RayTracingSnapshot};
use crate::render::SlotKey;
use std::borrow::Cow;

/// The pipeline and shader table of a [`crate::RayTracingPipeline`], which
/// the backend wgpu never creates, because wgpu offers ray tracing only
/// behind an experimental feature.
#[derive(Clone, Debug)]
pub(crate) enum RayTracingPipeline {}

impl RayTracingPipeline {
    /// Returns the key of each binding of `layout` by its set and binding.
    pub(crate) fn binding_keys(layout: &RayTracingLayout) -> Vec<SlotKey> {
        layout.bindings.iter().map(SlotKey::of).collect()
    }

    /// Fails, because the backend has no ray tracing, as the check of the
    /// device before it already does.
    pub(crate) fn create(
        _device: &Device,
        _module: &Module,
        _snapshot: &RayTracingSnapshot,
        _layouts: &[&RayTracingLayout],
    ) -> Result<Self> {
        Err(unsupported(CREATE))
    }

    pub(crate) fn max_ray_extents(&self, _device: &Device) -> [u64; 3] {
        match *self {}
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a trace hands the backend the checked parts of its dispatch, as a call does"
    )]
    pub(crate) fn trace(
        &self,
        _device: &Device,
        _subject: Subject<'_>,
        _bindings: &[Binding],
        _plan: &Plan,
        _arguments: &[(Cow<'_, str>, CallArgument<'_>)],
        _ray_generation: usize,
        _size: [u32; 3],
    ) -> Result<()> {
        match *self {}
    }
}

impl Device {
    /// Fails with [`crate::ErrorKind::Unsupported`], because the backend has
    /// no ray tracing pipelines.
    #[expect(
        clippy::unused_self,
        reason = "the device of the backend rhi reads its features, and both backends offer the same method"
    )]
    pub(crate) fn check_ray_tracing_pipelines(&self, operation: &'static str) -> Result<()> {
        Err(unsupported(operation))
    }
}
