use super::acceleration::Tlas;
use super::buffer::Buffer;
use super::device::Device;
use super::error::{Call, from_rhi};
use super::sampler::Sampler;
use super::texture::Texture;
use crate::error::{Error, ErrorKind, Result};
use crate::layout::Access;
use crate::resource_table::ADD;

pub(crate) use slang_rhi::DescriptorHandle;

/// The table of slang-rhi of a [`crate::ResourceTable`].
pub(crate) struct ResourceTable {
    inner: slang_rhi::ResourceTable,
}

fn refused(error: slang_rhi::Error) -> Error {
    from_rhi(ADD, Call::CheckedByRhi, error)
}

impl ResourceTable {
    pub(crate) fn new(device: &Device, operation: &'static str) -> Result<Self> {
        let inner = device
            .rhi_device()
            .create_resource_table()
            .map_err(|error| from_rhi(operation, Call::Other, error))?;
        Ok(Self { inner })
    }

    pub(crate) fn add_buffer(
        &mut self,
        buffer: &Buffer,
        access: Access,
    ) -> Result<DescriptorHandle> {
        let buffer = buffer.rhi_buffer().ok_or_else(|| {
            Error::new(ErrorKind::Backend, ADD)
                .with_detail("the buffer holds no buffer of slang-rhi".to_owned())
        })?;
        match access {
            Access::ReadOnly => self.inner.add_buffer(buffer),
            Access::ReadWrite => self.inner.add_read_write_buffer(buffer),
        }
        .map_err(refused)
    }

    pub(crate) fn add_texture(&mut self, texture: &Texture) -> Result<DescriptorHandle> {
        match texture.rhi_view() {
            Some(view) => self.inner.add_texture_view(view),
            None => self.inner.add_texture(texture.rhi_texture()),
        }
        .map_err(refused)
    }

    pub(crate) fn add_sampler(&mut self, sampler: &Sampler) -> Result<DescriptorHandle> {
        self.inner
            .add_sampler(sampler.rhi_sampler())
            .map_err(refused)
    }

    pub(crate) fn add_tlas(&mut self, tlas: &Tlas) -> Result<DescriptorHandle> {
        self.inner
            .add_acceleration_structure(tlas.rhi_structure())
            .map_err(refused)
    }

    pub(super) fn rhi_table(&self) -> &slang_rhi::ResourceTable {
        &self.inner
    }
}

impl Device {
    /// Returns whether slang-rhi offers bindless resources on the device.
    pub(crate) fn supports_bindless(&self) -> bool {
        self.info().bindless()
    }

    /// Returns why the device cannot run what reaches resources through
    /// handles, or `None` when it can.
    pub(super) fn lacks_bindless(&self) -> Option<String> {
        (!self.supports_bindless()).then(|| {
            format!(
                "the device on {} lacks the feature Bindless of slang-rhi",
                self.adapter_name()
            )
        })
    }

    /// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi
    /// when the device offers no bindless resources.
    pub(crate) fn check_bindless(&self, operation: &'static str) -> Result<()> {
        match self.lacks_bindless() {
            Some(detail) => Err(Error::new(ErrorKind::Unsupported, operation).with_detail(detail)),
            None => Ok(()),
        }
    }
}
