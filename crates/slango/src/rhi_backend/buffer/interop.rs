use slang_rhi::BufferUsage;

use super::super::device::Device;
use super::{Buffer, usages};
use crate::error::{Error, ErrorKind, Result};

const WRAP: &str = "wrap a buffer of slang-rhi";

impl Buffer {
    /// Wraps a buffer of slang-rhi as a buffer of elements of `stride` bytes,
    /// and returns it with the number of its elements.
    pub(crate) fn from_rhi(
        device: &Device,
        buffer: slang_rhi::Buffer,
        stride: usize,
    ) -> Result<(Self, usize)> {
        if !buffer.is_of(device.rhi_device()) {
            return Err(Error::new(ErrorKind::InvalidArgument, WRAP)
                .with_detail("the buffer belongs to another device".to_owned()));
        }
        check_usage(buffer.usage())?;
        let len = element_count(buffer.size(), stride)?;
        let wrapped = Self {
            inner: Some(buffer),
        };
        Ok((wrapped, len))
    }
}

/// Fails with [`ErrorKind::InvalidArgument`] when `usage` lacks a use that
/// every buffer of this crate has, because a call, a draw, a write, or a read
/// of the buffer could need it.
fn check_usage(usage: BufferUsage) -> Result<()> {
    let missing = usages() - usage;
    if missing.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = missing.iter_names().map(|(name, _)| name).collect();
    Err(
        Error::new(ErrorKind::InvalidArgument, WRAP).with_detail(format!(
            "the buffer lacks the uses {}, which every buffer of slango has",
            names.join(", ")
        )),
    )
}

/// Returns the number of elements of `stride` bytes in `size` bytes, and
/// fails with [`ErrorKind::InvalidArgument`] when they do not fill them.
fn element_count(size: u64, stride: usize) -> Result<usize> {
    let count = usize::try_from(size)
        .ok()
        .filter(|size| size.checked_rem(stride) == Some(0))
        .and_then(|size| size.checked_div(stride));
    count.ok_or_else(|| {
        Error::new(ErrorKind::InvalidArgument, WRAP).with_detail(format!(
            "the buffer has {size} bytes, which are no whole number of elements of {stride} bytes"
        ))
    })
}

#[cfg(test)]
mod tests;
