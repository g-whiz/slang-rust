use super::device::Device;
use crate::cooperative::{CREATE, CooperativeVectorMatrixLayout, CooperativeVectorSupport};
use crate::error::{Error, ErrorKind, Result};
use crate::tensor::Tensor;

/// The matrix of a [`crate::CooperativeVectorMatrix`], which the backend wgpu
/// never creates, because wgpu has no cooperative vectors.
#[derive(Debug)]
pub(crate) enum CooperativeVectorMatrix {}

impl CooperativeVectorMatrix {
    /// Fails, because the backend has no cooperative vectors.
    pub(crate) fn zeroed(
        _device: &Device,
        _size: [u32; 2],
        _layout: CooperativeVectorMatrixLayout,
    ) -> Result<Self> {
        Err(Error::new(ErrorKind::Unsupported, CREATE).with_detail(
            "cooperative vectors need the feature `rhi` of slango, and this build has the feature `wgpu`"
                .to_owned(),
        ))
    }

    pub(crate) fn clear(&self, _device: &Device) -> Result<()> {
        match *self {}
    }

    pub(crate) fn load(&self, _device: &Device, _source: &Tensor<f32>) -> Result<()> {
        match *self {}
    }

    pub(crate) fn store(&self, _device: &Device, _target: &Tensor<f32>) -> Result<()> {
        match *self {}
    }
}

impl Device {
    /// Returns that the device offers no cooperative vectors.
    #[expect(
        clippy::unused_self,
        reason = "the device of the backend rhi reads its features, and both backends offer the same method"
    )]
    pub(crate) fn cooperative_vector_support(&self) -> CooperativeVectorSupport {
        CooperativeVectorSupport::new(false, false)
    }
}
