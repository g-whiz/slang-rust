use slango::rhi::slang_rhi::{self, BufferDesc, BufferUsage, Format, TextureDesc, TextureUsage};
use slango::{AdapterSelection, Buffer, Device, ErrorKind, Texture, TextureFormat};

use super::texture::distinct_pixels;
use crate::common::{device_on, kernel};

/// The uses that `slango::rhi::buffer_from_rhi` needs.
const USES: BufferUsage = BufferUsage::SHADER_RESOURCE
    .union(BufferUsage::UNORDERED_ACCESS)
    .union(BufferUsage::VERTEX_BUFFER)
    .union(BufferUsage::INDEX_BUFFER)
    .union(BufferUsage::COPY_SOURCE)
    .union(BufferUsage::COPY_DESTINATION);

const SCALE: &str = include_str!("../shaders/scale.slang");

fn device() -> Device {
    device_on(AdapterSelection::Default)
}

fn rhi_buffer(device: &Device, size: u64, usage: BufferUsage) -> slang_rhi::Buffer {
    let desc = BufferDesc::new(size, usage).with_element_size(4);
    slango::rhi::device(device)
        .create_buffer(&desc, None)
        .expect("slang-rhi creates the buffer")
}

/// Creates a buffer whose memory another API can import, wraps it, doubles
/// the numbers 0.5, 1.5, up to 299.5 in it with a kernel, waits for the
/// device, and returns both buffers with the 300 numbers that they hold.
pub(crate) fn doubled_in_shared_memory(
    device: &Device,
) -> slango::Result<(slang_rhi::Buffer, Buffer<f32>, Vec<f32>)> {
    let shared = rhi_buffer(device, 1200, USES | BufferUsage::SHARED);
    let wrapped: Buffer<f32> = slango::rhi::buffer_from_rhi(device, shared.clone())?;
    let values: Vec<f32> = (0..300_u16).map(|index| f32::from(index) + 0.5).collect();
    wrapped.write(&values)?;
    kernel(device, SCALE, "scale")
        .call()
        .set("factor", 2.0_f32)
        .set("count", 300_u32)
        .bind("data", &wrapped)
        .dispatch([300, 1, 1])?;
    slango::rhi::queue(device)
        .wait_on_host()
        .expect("the device finishes the kernel");
    let doubled = values.iter().map(|value| value * 2.0).collect();
    Ok((shared, wrapped, doubled))
}

#[test]
fn a_kernel_runs_on_a_shared_buffer_of_slang_rhi() -> slango::Result<()> {
    let device = device();
    let (shared, wrapped, doubled) = doubled_in_shared_memory(&device)?;
    assert_eq!(wrapped.len(), 300);
    assert_eq!(*wrapped.device(), device);
    assert_eq!(wrapped.read()?, doubled);

    let mut bytes = [0; 1200];
    slango::rhi::device(&device)
        .read_buffer(&shared, 0, &mut bytes)
        .expect("slang-rhi reads the buffer");
    let expected: Vec<u8> = doubled
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    assert_eq!(bytes.as_slice(), expected);
    shared
        .export_shared_handle()
        .expect("the memory of the buffer is exported");
    Ok(())
}

#[test]
fn slang_rhi_writes_the_buffer_behind_a_buffer_of_slango() -> slango::Result<()> {
    let device = device();
    let buffer = Buffer::from_slice(&device, &[1_u32, 2, 3])?;
    let inner = slango::rhi::buffer(&buffer).expect("a buffer with elements has one of slang-rhi");
    assert_eq!(inner.size(), 12);
    assert_eq!(inner.usage(), USES);

    let queue = slango::rhi::queue(&device);
    let mut encoder = queue.create_command_encoder().expect("an encoder");
    encoder
        .upload_buffer(inner, 4, &7_u32.to_le_bytes())
        .expect("the upload is recorded");
    let commands = encoder.finish().expect("the commands");
    queue.submit([commands]).expect("the upload is submitted");
    assert_eq!(buffer.read()?, [1, 7, 3]);

    let rewrapped: Buffer<u32> = slango::rhi::buffer_from_rhi(&device, inner.clone())?;
    assert_eq!(rewrapped.read()?, [1, 7, 3]);

    let empty = Buffer::<u32>::zeroed(&device, 0)?;
    assert!(slango::rhi::buffer(&empty).is_none());
    Ok(())
}

fn assert_buffer_refused(device: &Device, buffer: slang_rhi::Buffer, detail: &str) {
    let error =
        slango::rhi::buffer_from_rhi::<f32>(device, buffer).expect_err("the buffer is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        format!("cannot wrap a buffer of slang-rhi: {detail}")
    );
}

#[test]
fn a_buffer_of_another_device_or_without_a_use_or_of_a_wrong_size_is_refused() {
    let device = device();
    let other = self::device();
    assert_buffer_refused(
        &device,
        rhi_buffer(&other, 16, USES),
        "the buffer belongs to another device",
    );
    assert_buffer_refused(
        &device,
        rhi_buffer(&other, 16, BufferUsage::VERTEX_BUFFER),
        "the buffer belongs to another device",
    );
    for (name, usage) in USES.iter_names() {
        assert_buffer_refused(
            &device,
            rhi_buffer(&device, 16, USES - usage),
            &format!("the buffer lacks the uses {name}, which every buffer of slango has"),
        );
    }
    assert_buffer_refused(
        &device,
        rhi_buffer(&device, 18, USES),
        "the buffer has 18 bytes, which are no whole number of elements of 4 bytes",
    );
    let error = slango::rhi::buffer_from_rhi::<[f32; 4]>(&device, rhi_buffer(&device, 24, USES))
        .expect_err("one and a half elements are refused");
    assert_eq!(
        error.to_string(),
        "cannot wrap a buffer of slang-rhi: the buffer has 24 bytes, which are no whole number of elements of 16 bytes"
    );
}

fn rhi_texture(
    device: &Device,
    format: Format,
    usage: TextureUsage,
    pixels: Option<&[u8]>,
) -> slang_rhi::Texture {
    slango::rhi::device(device)
        .create_texture(&TextureDesc::new([3, 2], format, usage), pixels)
        .expect("slang-rhi creates the texture")
}

#[test]
fn a_texture_of_slang_rhi_keeps_its_size_format_and_pixels() -> slango::Result<()> {
    let device = device();
    let pixels = distinct_pixels(6);
    let texture = rhi_texture(
        &device,
        Format::Bgra8Unorm,
        TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE,
        Some(pixels.as_flattened()),
    );
    let wrapped = slango::rhi::texture_from_rhi(&device, texture)?;
    assert_eq!(wrapped.size(), [3, 2]);
    assert_eq!(wrapped.format(), TextureFormat::Bgra8Unorm);
    assert_eq!(*wrapped.device(), device);
    assert_eq!(wrapped.read()?, pixels);

    let own = Texture::zeroed(&device, [5, 4], TextureFormat::Rgba8UnormSrgb)?;
    let inner = slango::rhi::texture(&own);
    assert_eq!(inner.size(), [5, 4]);
    assert_eq!(inner.format(), Format::Rgba8UnormSrgb);
    Ok(())
}

#[test]
fn a_texture_of_slang_rhi_without_the_use_of_a_copy_source_is_not_read() -> slango::Result<()> {
    let device = device();
    let texture = rhi_texture(
        &device,
        Format::Rgba8Unorm,
        TextureUsage::RENDER_TARGET,
        None,
    );
    let wrapped = slango::rhi::texture_from_rhi(&device, texture)?;
    let error = wrapped.read().expect_err("the texture is no copy source");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot read a texture: the texture lacks the usage COPY_SOURCE, which a read needs"
    );
    Ok(())
}

#[test]
fn a_texture_of_another_device_is_refused_whatever_its_uses() {
    let device = device();
    let other = self::device();
    for (format, usage) in [
        (Format::Rgba8Unorm, TextureUsage::SHADER_RESOURCE),
        (Format::Rgba8Unorm, TextureUsage::RENDER_TARGET),
        (Format::Rgba8Unorm, TextureUsage::COPY_SOURCE),
        (Format::D32Float, TextureUsage::DEPTH_STENCIL),
    ] {
        slango::rhi::texture_from_rhi(&device, rhi_texture(&device, format, usage, None))
            .expect("a texture of the device is wrapped");
        let foreign = rhi_texture(&other, format, usage, None);
        let error = slango::rhi::texture_from_rhi(&device, foreign)
            .expect_err("a texture of another device is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            "cannot wrap a texture of slang-rhi: the texture belongs to another device"
        );
    }
}
