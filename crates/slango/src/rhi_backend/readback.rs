use super::batch::Batch;
use super::buffer::Buffer;
use super::error::{Call, from_rhi};
use crate::error::{Error, ErrorKind, Result};

/// The copy of slang-rhi of a [`crate::Readback`], with its size in bytes.
pub(crate) struct Readback {
    copy: slang_rhi::Readback,
    size: usize,
}

impl Batch {
    /// Records a copy of the `size` bytes of `buffer`, which are not none.
    pub(crate) fn read_back(
        &mut self,
        buffer: &Buffer,
        size: u64,
        operation: &'static str,
    ) -> Result<Readback> {
        let failed =
            |text: &str| Error::new(ErrorKind::Backend, operation).with_detail(text.to_owned());
        let inner = buffer
            .rhi_buffer()
            .ok_or_else(|| failed("the buffer holds no buffer of slang-rhi"))?;
        let len = usize::try_from(size).map_err(|error| {
            failed("the elements do not fit in the memory of the host").with_source(error)
        })?;
        let copy = self.attempt(operation, |_device, encoder| {
            encoder.read_back(inner, 0, size)
        })?;
        Ok(Readback { copy, size: len })
    }
}

impl Readback {
    /// Returns the bytes of the copy, or `None` while the device has not
    /// finished it.
    pub(crate) fn try_read(&self, operation: &'static str) -> Result<Option<Vec<u8>>> {
        let mut bytes = vec![0; self.size];
        let ready = self
            .copy
            .read(&mut bytes)
            .map_err(|error| from_rhi(operation, Call::Other, error))?;
        Ok(ready.then_some(bytes))
    }
}
