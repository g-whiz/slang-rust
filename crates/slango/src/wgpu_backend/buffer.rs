use std::sync::mpsc;

use super::device::{Device, scoped};
use super::resource_table::DescriptorHandle;
use crate::buffer::byte_count;
use crate::error::{Error, ErrorKind, Result};
use crate::marshal::{BufferElement, bytes_of};

const CREATE: &str = "create a buffer";
const READ: &str = "read a buffer";

/// A wgpu buffer that holds the elements of a [`crate::Buffer`].
#[derive(Clone)]
pub(crate) struct Buffer {
    inner: ::wgpu::Buffer,
}

impl Buffer {
    /// Creates a buffer of `size` bytes that holds the bytes of `elements`,
    /// which are not empty.
    pub(crate) fn from_elements<T: BufferElement>(
        device: &Device,
        elements: &[T],
        size: u64,
    ) -> Result<Self> {
        let wgpu_device = device.wgpu_device();
        let ((buffer, mapped), error) = scoped(wgpu_device, || {
            let buffer = wgpu_device.create_buffer(&::wgpu::BufferDescriptor {
                label: Some("slango buffer"),
                size: size.next_multiple_of(::wgpu::COPY_BUFFER_ALIGNMENT),
                usage: usages(),
                mapped_at_creation: true,
            });
            let mapped = buffer
                .get_mapped_range_mut(..)
                .map(|mut view| write_elements(elements, view.slice(..)));
            buffer.unmap();
            (buffer, mapped)
        });
        let buffer = Self::created(buffer, error)?;
        mapped.map_err(|error| Error::new(ErrorKind::Backend, CREATE).with_source(error))?;
        Ok(buffer)
    }

    /// Creates a buffer of `size` bytes, all zero, for elements of
    /// `_element_size` bytes, which a wgpu buffer does not record.
    pub(crate) fn zeroed(device: &Device, size: u64, _element_size: usize) -> Result<Self> {
        let wgpu_device = device.wgpu_device();
        let (buffer, error) = scoped(wgpu_device, || {
            wgpu_device.create_buffer(&::wgpu::BufferDescriptor {
                label: Some("slango buffer"),
                size,
                usage: usages(),
                mapped_at_creation: false,
            })
        });
        Self::created(buffer, error)
    }

    fn created(inner: ::wgpu::Buffer, error: Option<::wgpu::Error>) -> Result<Self> {
        if let Some(error) = error {
            return Err(Error::new(ErrorKind::Backend, CREATE).with_source(error));
        }
        Ok(Self { inner })
    }

    /// Creates an empty buffer, because no table of the backend issues a
    /// handle, so no elements that hold one exist.
    pub(crate) fn with_handles(
        device: &Device,
        _bytes: &[u8],
        _stride: u64,
        _handles: &[(u64, DescriptorHandle)],
    ) -> Result<Self> {
        Self::zeroed(device, 0, 0)
    }

    /// Copies `size` bytes at `offset` of the buffer back from the GPU, with
    /// the padding that [`Buffer::from_elements`] adds when the size is not a
    /// multiple of the alignment of a copy.
    pub(crate) fn read_bytes(&self, device: &Device, offset: u64, size: u64) -> Result<Vec<u8>> {
        let size = size.next_multiple_of(::wgpu::COPY_BUFFER_ALIGNMENT);
        let copy = |encoder: &mut ::wgpu::CommandEncoder, staging: &::wgpu::Buffer| {
            encoder.copy_buffer_to_buffer(&self.inner, offset, staging, 0, size);
        };
        read_back(device, READ, size, copy, |bytes| Ok(bytes.to_vec()))
    }

    /// Replaces the bytes at the offset of each run by those of the run, in
    /// the order of the queue.
    ///
    /// An error scope of wgpu does not see the loss of the device, which the
    /// missing view of the staging memory shows.
    pub(crate) fn write<'b>(
        &self,
        device: &Device,
        operation: &'static str,
        runs: impl Iterator<Item = (u64, &'b [u8])>,
    ) -> Result<()> {
        let (written, error) = scoped(device.wgpu_device(), || {
            for (offset, bytes) in runs {
                let Some(size) = ::wgpu::BufferSize::new(byte_count(bytes.len())) else {
                    continue;
                };
                device
                    .wgpu_queue()
                    .write_buffer_with(&self.inner, offset, size)?
                    .copy_from_slice(bytes);
            }
            Some(())
        });
        match (error, written) {
            (Some(error), _) => Err(Error::new(ErrorKind::Backend, operation).with_source(error)),
            (None, None) => Err(Error::new(ErrorKind::Backend, operation)
                .with_detail("the wgpu device is lost".to_owned())),
            (None, Some(())) => Ok(()),
        }
    }

    /// Replaces the bytes of the buffer by `bytes`, which are empty, because
    /// no elements that hold a handle exist.
    pub(crate) fn write_with_handles(
        &self,
        device: &Device,
        operation: &'static str,
        bytes: &[u8],
        _stride: u64,
        _handles: &[(u64, DescriptorHandle)],
    ) -> Result<()> {
        self.write(device, operation, std::iter::once((0, bytes)))
    }

    pub(super) fn wgpu_buffer(&self) -> &::wgpu::Buffer {
        &self.inner
    }
}

/// Copies `size` bytes from the GPU into a staging buffer, into which `record`
/// records the copy, blocks until the device has finished every earlier
/// submission and the copy, and returns what `take` makes of the bytes.
///
/// Every error of wgpu is returned with the operation `operation` and the
/// kind [`ErrorKind::Backend`].
pub(super) fn read_back<R>(
    device: &Device,
    operation: &'static str,
    size: u64,
    record: impl FnOnce(&mut ::wgpu::CommandEncoder, &::wgpu::Buffer),
    take: impl FnOnce(&[u8]) -> Result<R>,
) -> Result<R> {
    let wgpu_device = device.wgpu_device();
    let (staging, error) = scoped(wgpu_device, || {
        let staging = wgpu_device.create_buffer(&::wgpu::BufferDescriptor {
            label: Some("slango staging buffer"),
            size,
            usage: ::wgpu::BufferUsages::MAP_READ | ::wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder =
            wgpu_device.create_command_encoder(&::wgpu::CommandEncoderDescriptor::default());
        record(&mut encoder, &staging);
        device.wgpu_queue().submit([encoder.finish()]);
        staging
    });
    if let Some(error) = error {
        return Err(Error::new(ErrorKind::Backend, operation).with_source(error));
    }
    let (sender, receiver) = mpsc::channel();
    let ((), error) = scoped(wgpu_device, || {
        staging.map_async(::wgpu::MapMode::Read, .., move |result| {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a send fails only when `read_back` has already returned, so no one waits for the result"
            )]
            let _ = sender.send(result);
        });
    });
    if let Some(error) = error {
        return Err(Error::new(ErrorKind::Backend, operation).with_source(error));
    }
    wgpu_device
        .poll(::wgpu::PollType::wait_indefinitely())
        .map_err(|error| Error::new(ErrorKind::Backend, operation).with_source(error))?;
    match receiver.recv() {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            return Err(Error::new(ErrorKind::Backend, operation).with_source(error));
        }
        Err(error) => {
            return Err(Error::new(ErrorKind::Backend, operation)
                .with_detail("wgpu finished waiting before it mapped the copy".to_owned())
                .with_source(error));
        }
    }
    let view = staging
        .get_mapped_range(..)
        .map_err(|error| Error::new(ErrorKind::Backend, operation).with_source(error))?;
    take(&view)
}

/// The number of bytes of elements that [`write_elements`] converts before
/// it copies them into the buffer.
const UPLOAD_CHUNK: usize = 64 * 1024;

/// Writes the bytes of `elements` to the start of `out`, a chunk of
/// [`UPLOAD_CHUNK`] bytes at a time, so that an upload holds no second copy
/// of all its elements on the host.
fn write_elements<T: BufferElement>(elements: &[T], mut out: ::wgpu::WriteOnly<'_, [u8]>) {
    let mut offset = 0;
    for group in elements.chunks((UPLOAD_CHUNK / T::STRIDE).max(1)) {
        let chunk = bytes_of(group);
        let end = offset + chunk.len();
        out.slice(offset..end).copy_from_slice(&chunk);
        offset = end;
    }
}

fn usages() -> ::wgpu::BufferUsages {
    ::wgpu::BufferUsages::STORAGE
        | ::wgpu::BufferUsages::VERTEX
        | ::wgpu::BufferUsages::INDEX
        | ::wgpu::BufferUsages::COPY_SRC
        | ::wgpu::BufferUsages::COPY_DST
}
