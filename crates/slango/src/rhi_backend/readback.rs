use super::batch::Batch;
use super::buffer::Buffer;
use super::error::{Call, from_rhi};
use crate::buffer::byte_count;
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
        size: usize,
        operation: &'static str,
    ) -> Result<Readback> {
        let inner = buffer.rhi_buffer().ok_or_else(|| {
            Error::new(ErrorKind::Backend, operation)
                .with_detail("the buffer holds no buffer of slang-rhi".to_owned())
        })?;
        let copy = self.attempt(operation, |encoder| {
            encoder.read_back(inner, 0, byte_count(size))
        })?;
        Ok(Readback { copy, size })
    }
}

impl Readback {
    /// Returns the bytes of the copy, or `None` while the device has not
    /// finished it.
    pub(crate) fn try_read(&self, operation: &'static str) -> Result<Option<Vec<u8>>> {
        let failed = |error| from_rhi(operation, Call::Other, error);
        if !self.copy.is_ready().map_err(failed)? {
            return Ok(None);
        }
        let mut bytes = vec![0; self.size];
        let ready = self.copy.read(&mut bytes).map_err(failed)?;
        Ok(ready.then_some(bytes))
    }
}
