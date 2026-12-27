use super::acceleration::Tlas;
use super::buffer::Buffer;
use super::device::Device;
use super::sampler::Sampler;
use super::texture::Texture;
use crate::error::{Error, ErrorKind, Result};
use crate::layout::Access;

/// A handle that a table issued, which cannot exist with the backend wgpu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DescriptorHandle {}

impl DescriptorHandle {
    pub(crate) fn to_bytes(self) -> [u8; 8] {
        match self {}
    }
}

/// The table of a [`crate::ResourceTable`], which the backend wgpu never
/// creates, because wgpu has no bindless resources that Slang compiles for.
#[derive(Debug)]
pub(crate) enum ResourceTable {}

impl ResourceTable {
    /// Fails, because the backend has no bindless resources.
    pub(crate) fn new(device: &Device, operation: &'static str) -> Result<Self> {
        Err(unsupported(device, operation))
    }

    pub(crate) fn add_buffer(
        &mut self,
        _buffer: &Buffer,
        _access: Access,
    ) -> Result<DescriptorHandle> {
        match *self {}
    }

    pub(crate) fn add_texture(&mut self, _texture: &Texture) -> Result<DescriptorHandle> {
        match *self {}
    }

    pub(crate) fn add_sampler(&mut self, _sampler: &Sampler) -> Result<DescriptorHandle> {
        match *self {}
    }

    pub(crate) fn add_tlas(&mut self, _tlas: &Tlas) -> Result<DescriptorHandle> {
        match *self {}
    }
}

impl Device {
    /// Returns that the device offers no bindless resources.
    #[expect(
        clippy::unused_self,
        reason = "the device of the backend rhi reads its features, and both backends offer the same method"
    )]
    pub(crate) fn supports_bindless(&self) -> bool {
        false
    }

    /// Fails, because the backend has no bindless resources.
    pub(crate) fn check_bindless(&self, operation: &'static str) -> Result<()> {
        Err(unsupported(self, operation))
    }
}

fn unsupported(device: &Device, operation: &'static str) -> Error {
    Error::new(ErrorKind::Unsupported, operation).with_detail(format!(
        "bindless resources need the feature `rhi` of slango, and the device on {} is one of the feature `wgpu`",
        device.adapter_name()
    ))
}
