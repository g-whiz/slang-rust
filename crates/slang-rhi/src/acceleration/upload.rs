use crate::buffer::{Buffer, BufferDesc, BufferUsage};
use crate::device::Device;
use crate::error::{Error, Operation, Result};

/// Creates a buffer of the indices `values` that only a build reads.
pub(super) fn index_buffer(device: &Device, values: &[u32]) -> Result<Buffer> {
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    input_buffer(device, &bytes)
}

/// Creates a buffer of `bytes` that only a build reads.
pub(super) fn input_buffer(device: &Device, bytes: &[u8]) -> Result<Buffer> {
    private_buffer(
        device,
        bytes,
        BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT,
    )
}

/// Creates a buffer of `bytes` with the one use `usage`.
pub(super) fn private_buffer(device: &Device, bytes: &[u8], usage: BufferUsage) -> Result<Buffer> {
    let size = u64::try_from(bytes.len()).map_err(|_overflow| {
        Error::invalid(
            Operation::CreateBuffer,
            "the size of a buffer does not fit 64 bits",
        )
    })?;
    device.create_buffer(&BufferDesc::new(size, usage), Some(bytes))
}
