use super::device::Device;
use crate::acceleration::{
    BUILD_BLAS, BUILD_TLAS, BuildOptions, Geometries, InstanceFlags, RayTracingSupport,
};
use crate::error::{Error, ErrorKind, Result};
use crate::ray_tracing::RayTracingPipelineFlags;

/// The acceleration structure of a [`crate::Blas`] or a [`crate::Tlas`],
/// which the backend wgpu never creates, because wgpu offers ray tracing
/// only behind an experimental feature.
#[derive(Clone, Debug)]
pub(crate) enum Structure {}

pub(crate) type Blas = Structure;
pub(crate) type Tlas = Structure;

/// The record of one instance of a top-level structure, which the backend
/// never writes, because no structure exists for an instance to name.
pub(crate) type InstanceRecord<'a> = &'a Structure;

/// Returns the record of an instance of `blas`, which the backend cannot
/// have built.
pub(crate) fn instance_record(
    blas: &Structure,
    _transform: [[f32; 4]; 3],
    _id: u32,
    _mask: u8,
    _hit_group_offset: u32,
    _flags: InstanceFlags,
) -> InstanceRecord<'_> {
    blas
}

impl Structure {
    /// Fails, because the backend has no ray tracing.
    pub(crate) fn build_blas(
        _device: &Device,
        _geometries: &Geometries<'_>,
        _options: BuildOptions,
    ) -> Result<Self> {
        Err(unsupported(BUILD_BLAS))
    }

    /// Fails, because the backend has no ray tracing.
    pub(crate) fn build_tlas(
        _device: &Device,
        _instances: &[InstanceRecord<'_>],
        _options: BuildOptions,
    ) -> Result<Self> {
        Err(unsupported(BUILD_TLAS))
    }

    pub(crate) fn update_blas(&self, _device: &Device, _geometries: &Geometries<'_>) -> Result<()> {
        match *self {}
    }

    pub(crate) fn update_tlas(
        &self,
        _device: &Device,
        _instances: &[InstanceRecord<'_>],
        _other: Option<usize>,
    ) -> Result<()> {
        match *self {}
    }

    pub(crate) fn compact(&self, _device: &Device) -> Result<Self> {
        match *self {}
    }
}

impl Device {
    /// Returns that the device offers no ray tracing.
    #[expect(
        clippy::unused_self,
        reason = "the device of the backend rhi reads its features, and both backends offer the same method"
    )]
    pub(crate) fn ray_tracing_support(&self) -> RayTracingSupport {
        RayTracingSupport::new(false, false, false, RayTracingPipelineFlags::empty())
    }

    /// Fails, because the backend has no ray tracing.
    #[expect(
        clippy::unused_self,
        reason = "the device of the backend rhi reads its features, and both backends offer the same method"
    )]
    pub(crate) fn check_geometry_features(
        &self,
        _needs: RayTracingPipelineFlags,
        operation: &'static str,
    ) -> Result<()> {
        Err(unsupported(operation))
    }
}

pub(super) fn unsupported(operation: &'static str) -> Error {
    Error::new(ErrorKind::Unsupported, operation).with_detail(
        "ray tracing needs the feature `rhi` of slango, and this build has the feature `wgpu`"
            .to_owned(),
    )
}
