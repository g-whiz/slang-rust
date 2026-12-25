use slang_rhi_sys::{ICommandEncoder, Offset3D};

use crate::command::CommandEncoder;
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::texture::{PackedLayout, Texture, TextureDesc, TextureUsage, check_level};
use crate::texture_access::Subresources;

/// Checks that `len` bytes can be uploaded into the layer `layer` of the mip
/// level `mip` of a texture of the description `desc` with the uses `usage`,
/// and returns the sizes of the data.
fn check_upload(
    desc: &TextureDesc,
    usage: TextureUsage,
    (mip, layer): (u32, u32),
    len: usize,
) -> Result<PackedLayout> {
    let operation = Operation::UploadTexture;
    if !usage.contains(TextureUsage::COPY_DESTINATION) {
        return Err(Error::invalid(
            operation,
            "the texture does not have the use COPY_DESTINATION",
        ));
    }
    check_level(desc, (mip, layer), (len, "the data"), operation)
}

impl CommandEncoder {
    /// Records a copy of `data` into the layer `layer` of the mip level `mip`
    /// of `texture`.
    ///
    /// The data holds every texel of the mip level, in the order of the
    /// channels of the format and without padding: row after row from the top
    /// row, and for a three-dimensional texture slice after slice. The layer
    /// is 0 for a texture that is neither an array nor a cube.
    ///
    /// The call copies `data` into memory of slang-rhi, so the program can
    /// change or free it as soon as the call returns. The texture changes when
    /// the queue runs the command buffer. A pass that the encoder records
    /// after the upload reads the new texels, and a pass that it recorded
    /// before the upload reads the old ones. The other mip levels and layers
    /// stay as they are.
    ///
    /// # Examples
    ///
    /// This example fills both layers of an array. It needs a GPU driver at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, Format, TextureDesc, TextureUsage};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let desc = TextureDesc::new_2d_array(
    ///     [2, 2],
    ///     2,
    ///     Format::R8Unorm,
    ///     TextureUsage::COPY_DESTINATION | TextureUsage::COPY_SOURCE,
    /// );
    /// let texture = device.create_texture(&desc, None)?;
    ///
    /// let queue = device.queue()?;
    /// let mut encoder = queue.create_command_encoder()?;
    /// encoder.upload_texture(&texture, 0, 0, &[1; 4])?;
    /// encoder.upload_texture(&texture, 0, 1, &[2; 4])?;
    /// queue.submit([encoder.finish()?])?;
    ///
    /// let mut layer = [0; 4];
    /// device.read_texture_level(&texture, 0, 1, &mut layer)?;
    /// assert_eq!(layer, [2; 4]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the texture belongs to another
    /// device or does not have the use [`TextureUsage::COPY_DESTINATION`],
    /// which a texture of a depth format never has, when it has no such mip
    /// level or layer, or when `data` does not have the length of the texels
    /// of the mip level. Returns the error that slang-rhi reports for the
    /// upload, such as when it has no memory for the copy of `data`.
    ///
    /// # Platform support
    ///
    /// On Vulkan, slang-rhi orders no two uploads into one layer of one mip
    /// level that follow each other with no other use of it between them, so
    /// the texels are undefined after them. This method does not refuse such
    /// an upload.
    pub fn upload_texture(
        &mut self,
        texture: &Texture,
        mip: u32,
        layer: u32,
        data: &[u8],
    ) -> Result<()> {
        let operation = Operation::UploadTexture;
        error::check_device(
            texture.device_ptr(),
            self.device().as_non_null(),
            "the texture",
            operation,
        )?;
        let layout = check_upload(texture.desc(), texture.usage(), (mip, layer), data.len())?;
        let range = Subresources {
            mip,
            mip_count: 1,
            layer,
            layer_count: 1,
        }
        .to_raw();
        let offset = Offset3D { x: 0, y: 0, z: 0 };
        let [width, height, depth] = layout.extent;
        let extent = slang_rhi_sys::Extent3D {
            width,
            height,
            depth,
        };
        let record = layout.subresource_data(data);
        let encoder = self.as_ptr();
        let destination = texture.as_non_null().as_ptr();
        let result = guard::call("ICommandEncoder::uploadTextureData", || {
            // SAFETY: `encoder` is live while `self` lives, it is not
            // finished, because `finish` consumes `self`, and no pass of it is
            // open, because every pass ends before its method returns or
            // unwinds. `destination` is a live texture of the device of the
            // encoder with the use of a copy destination, `range` names one
            // mip level of one layer that it has, and `extent` is the size of
            // that level. `record` is one live record whose rows and slices
            // cover exactly the bytes of `data` by the check above, which
            // slang-rhi copies before it returns. slang-rhi keeps its own
            // reference to the texture until the command buffer completes.
            unsafe {
                ICommandEncoder::uploadTextureData(
                    encoder,
                    destination,
                    &raw const range,
                    &raw const offset,
                    &raw const extent,
                    &raw const record,
                    1,
                )
            }
        });
        error::check(operation, result, None)
    }
}

#[cfg(test)]
mod tests {
    use super::check_upload;
    use crate::ErrorKind;
    use crate::error::Operation;
    use crate::format::Format;
    use crate::texture::{TextureDesc, TextureUsage};

    #[test]
    fn an_upload_covers_every_texel_of_one_mip_level_of_one_layer() {
        let usage = TextureUsage::COPY_DESTINATION;
        let desc =
            TextureDesc::new_2d_array([4, 2], 2, Format::Rgba32Float, usage).with_full_mip_chain();
        let layout = check_upload(&desc, usage, (1, 1), 32).expect("every texel");
        assert_eq!(layout.extent, [2, 1, 1]);
        let data = [0_u8; 32];
        let record = layout.subresource_data(&data);
        assert_eq!((record.rowPitch, record.slicePitch), (32, 32));
        assert_eq!(record.data, data.as_ptr().cast());
        for (usage, level, len) in [
            (TextureUsage::COPY_SOURCE, (1, 1), 32),
            (usage, (3, 0), 16),
            (usage, (0, 2), 128),
            (usage, (0, 0), 32),
            (usage, (1, 1), 0),
        ] {
            let error = check_upload(&desc, usage, level, len).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{level:?} {len}");
            assert_eq!(error.operation(), Operation::UploadTexture);
        }
    }
}
