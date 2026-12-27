use std::ops::Range;
use std::ptr::{self, NonNull};

use slang_rhi_sys::{ITexture, ITextureView};

use crate::device::DeviceType;
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;
use crate::texture::{CUBE_FACES, Texture, TextureDimension};
use crate::texture_access::Subresources;

/// The description of a view that [`Texture::view`] creates: the mip levels
/// and the layers that the view covers.
///
/// A description covers every mip level and every layer unless a method
/// chooses fewer.
///
/// # Examples
///
/// See the example of [`Texture::view`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextureViewDesc {
    mips: Option<Range<u32>>,
    layers: Option<Range<u32>>,
}

impl TextureViewDesc {
    /// Creates the description of a view of the whole texture.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::view`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a copy that covers the mip levels `mips` only.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::view`].
    #[must_use]
    pub fn with_mips(self, mips: Range<u32>) -> Self {
        Self {
            mips: Some(mips),
            ..self
        }
    }

    /// Returns a copy that covers the layers `layers` only.
    ///
    /// A cube has six layers, which a view covers together.
    ///
    /// # Examples
    ///
    /// This example describes the third layer of an array:
    ///
    /// ```
    /// use slang_rhi::TextureViewDesc;
    ///
    /// let desc = TextureViewDesc::new().with_layers(2..3);
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn with_layers(self, layers: Range<u32>) -> Self {
        Self {
            layers: Some(layers),
            ..self
        }
    }

    /// Returns the range that the description covers of a texture of the shape
    /// `dimension` with the range `whole`, after the checks that the texture
    /// has it and that it covers whole cubes.
    fn resolve(&self, dimension: TextureDimension, whole: Subresources) -> Result<Subresources> {
        let (mip, mip_count) = part(self.mips.as_ref(), whole.mip_count, "mip levels")?;
        let (layer, layer_count) = part(self.layers.as_ref(), whole.layer_count, "layers")?;
        if dimension.is_cube()
            && !(layer.is_multiple_of(CUBE_FACES) && layer_count.is_multiple_of(CUBE_FACES))
        {
            return Err(Error::invalid(
                Operation::CreateTextureView,
                format!(
                    "the view covers {layer_count} layers from the layer {layer}, and a view of cubes covers whole cubes of {CUBE_FACES} layers"
                ),
            ));
        }
        Ok(Subresources {
            mip,
            mip_count,
            layer,
            layer_count,
        })
    }
}

/// Returns the start and the length of `range`, or of all of `count` without
/// one, after the check that it is a part of `count` of `what` and not empty.
fn part(range: Option<&Range<u32>>, count: u32, what: &str) -> Result<(u32, u32)> {
    let Some(range) = range else {
        return Ok((0, count));
    };
    range
        .end
        .checked_sub(range.start)
        .filter(|len| *len > 0 && range.end <= count)
        .map(|len| (range.start, len))
        .ok_or_else(|| {
            Error::invalid(
                Operation::CreateTextureView,
                format!(
                    "the view covers the {what} {} to {}, end excluded, and the texture has {count}",
                    range.start, range.end
                ),
            )
        })
}

/// Checks that a device of the type `device_type` offers a view of the range
/// `range` of a texture of the shape `dimension` with the range `whole`.
///
/// On CUDA, slang-rhi ends the process when a shader object takes a view of
/// some of the mip levels of a cube that is not in an array of cubes.
fn check_offered(
    device_type: DeviceType,
    dimension: TextureDimension,
    range: Subresources,
    whole: Subresources,
) -> Result<()> {
    if device_type == DeviceType::Cuda
        && dimension == TextureDimension::Cube
        && (range.mip, range.mip_count) != (whole.mip, whole.mip_count)
    {
        Err(Error::unsupported(
            Operation::CreateTextureView,
            "a device of the type Cuda offers no view of only some of the mip levels of a cube that is not in an array of cubes",
        ))
    } else {
        Ok(())
    }
}

/// Returns the raw descriptor of a view of `range`, which has the format of
/// its texture.
fn raw_desc(range: Subresources) -> slang_rhi_sys::TextureViewDesc {
    slang_rhi_sys::TextureViewDesc {
        structType: slang_rhi_sys::StructType::TextureViewDesc,
        next: ptr::null(),
        format: slang_rhi_sys::Format::Undefined,
        aspect: slang_rhi_sys::TextureAspect::All,
        subresourceRange: range.to_raw(),
        sampler: ptr::null_mut(),
        label: ptr::null(),
    }
}

/// A view of some mip levels and layers of a [`Texture`].
///
/// Create one with [`Texture::view`], bind it to a shader with
/// [`ShaderObject::set_texture_view`](crate::ShaderObject::set_texture_view),
/// and draw into it in a render pass with
/// [`RenderPassDesc::colour_view`](crate::RenderPassDesc::colour_view). A view
/// holds its texture, so the texture lives at least as long as the view.
///
/// [`Clone`] returns another handle to the same view, which adds a reference
/// to it in slang-rhi.
///
/// A view is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`Texture::view`].
///
/// A view cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::TextureView>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::TextureView>();
/// ```
#[derive(Clone, Debug)]
pub struct TextureView {
    raw: Owned<ITextureView>,
    texture: Texture,
    range: Subresources,
}

impl TextureView {
    pub(crate) fn as_non_null(&self) -> NonNull<ITextureView> {
        self.raw.as_non_null()
    }

    pub(crate) fn owned(&self) -> Owned<ITextureView> {
        self.raw.clone()
    }

    pub(crate) fn texture(&self) -> &Texture {
        &self.texture
    }

    pub(crate) fn subresources(&self) -> Subresources {
        self.range
    }
}

impl Texture {
    /// Creates a view of the mip levels and the layers of the texture that
    /// `desc` chooses.
    ///
    /// A shader counts the mip levels and the layers of a view from 0. The
    /// view keeps the format and the shape of the texture, so a view of one
    /// layer of an array is still an array, for a parameter such as a
    /// `Texture2DArray`. A view of a cube covers all its six layers, and one
    /// of an array of cubes covers whole cubes.
    ///
    /// # Examples
    ///
    /// This example binds the second mip level of a texture to a kernel that
    /// writes it, and the first one to the same kernel, which reads it:
    ///
    /// ```
    /// use slang_rhi::{ShaderObject, Texture, TextureViewDesc};
    ///
    /// fn bind(root: &mut ShaderObject<'_>, texture: &Texture) -> slang_rhi::Result<()> {
    ///     let source = texture.view(&TextureViewDesc::new().with_mips(0..1))?;
    ///     let target = texture.view(&TextureViewDesc::new().with_mips(1..2))?;
    ///     root.set_texture_view(root.offset_of("source")?, &source)?;
    ///     root.set_texture_view(root.offset_of("target")?, &target)
    /// }
    /// # let _ = bind;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when a range of `desc` is empty or ends
    /// past the mip levels or the layers of the texture, or when a view of
    /// cubes does not cover whole cubes. Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, for a view that the device does not offer, and the
    /// error that slang-rhi reports for the creation.
    ///
    /// # Platform support
    ///
    /// A device of the type [`DeviceType::Cuda`] offers no view of only some of
    /// the mip levels of a cube. To read one level there, bind the whole
    /// texture and name the level in the shader with `SampleLevel`. An array of
    /// cubes has no such limit, even with one cube.
    pub fn view(&self, desc: &TextureViewDesc) -> Result<TextureView> {
        let operation = Operation::CreateTextureView;
        let whole = self.subresources();
        let range = desc.resolve(self.dimension(), whole)?;
        check_offered(
            self.device().info().device_type(),
            self.dimension(),
            range,
            whole,
        )?;
        let raw_desc = raw_desc(range);
        let texture = self.as_non_null().as_ptr();
        let mut out: *mut ITextureView = ptr::null_mut();
        let result = guard::call("ITexture::createView", || {
            // SAFETY: `texture` is live while `self` lives, `raw_desc` is a
            // live descriptor of a range that the texture has by the checks
            // above, with the format of the texture, and `out` is a live
            // out-pointer.
            unsafe { ITexture::createView(texture, &raw const raw_desc, &raw mut out) }
        });
        error::check(operation, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the view with one
        // reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))?;
        Ok(TextureView {
            raw,
            texture: self.clone(),
            range,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{TextureViewDesc, check_offered, raw_desc};
    use crate::ErrorKind;
    use crate::device::DeviceType;
    use crate::error::Operation;
    use crate::texture::TextureDimension;
    use crate::texture_access::Subresources;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_description_of_a_view_is_send_and_sync() {
        assert_send_sync::<TextureViewDesc>();
    }

    fn range(mip: u32, mip_count: u32, layer: u32, layer_count: u32) -> Subresources {
        Subresources {
            mip,
            mip_count,
            layer,
            layer_count,
        }
    }

    #[test]
    fn a_description_resolves_to_the_whole_texture_or_to_the_ranges_it_chooses() {
        let whole = range(0, 4, 0, 12);
        let desc = TextureViewDesc::new();
        for (dimension, desc, expected) in [
            (TextureDimension::D2Array, desc.clone(), whole),
            (
                TextureDimension::D2Array,
                desc.clone().with_mips(3..4),
                range(3, 1, 0, 12),
            ),
            (
                TextureDimension::D2Array,
                desc.clone().with_mips(1..3).with_layers(11..12),
                range(1, 2, 11, 1),
            ),
            (
                TextureDimension::CubeArray,
                desc.clone().with_layers(6..12),
                range(0, 4, 6, 6),
            ),
        ] {
            assert_eq!(desc.resolve(dimension, whole).expect("it exists"), expected);
        }
        let cube = desc.with_mips(1..2).with_layers(0..6);
        assert_eq!(
            cube.resolve(TextureDimension::Cube, range(0, 2, 0, 6))
                .expect("it exists"),
            range(1, 1, 0, 6)
        );
    }

    #[test]
    fn a_range_that_is_empty_or_past_the_end_and_a_part_of_a_cube_are_refused() {
        let whole = range(0, 4, 0, 12);
        let desc = TextureViewDesc::new;
        #[expect(
            clippy::reversed_empty_ranges,
            reason = "the test passes a range that ends before it starts"
        )]
        let reversed = desc().with_mips(3..1);
        for (dimension, desc) in [
            (TextureDimension::D2Array, reversed),
            (TextureDimension::D2Array, desc().with_mips(1..1)),
            (TextureDimension::D2Array, desc().with_mips(0..5)),
            (TextureDimension::D2Array, desc().with_mips(4..5)),
            (TextureDimension::D2Array, desc().with_layers(0..u32::MAX)),
            (TextureDimension::D2Array, desc().with_layers(12..13)),
            (TextureDimension::CubeArray, desc().with_layers(0..1)),
            (TextureDimension::CubeArray, desc().with_layers(3..9)),
            (TextureDimension::CubeArray, desc().with_layers(6..11)),
        ] {
            let error = desc.resolve(dimension, whole).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{desc:?}");
            assert_eq!(error.operation(), Operation::CreateTextureView);
        }
    }

    #[test]
    fn check_offered_refuses_a_part_of_the_mip_levels_of_a_cube_on_cuda_only() {
        let whole = range(0, 3, 0, 12);
        let (cuda, vulkan) = (DeviceType::Cuda, DeviceType::Vulkan);
        let cube = range(0, 3, 0, 6);
        check_offered(cuda, TextureDimension::Cube, cube, cube).expect("every level");
        for part in [range(0, 1, 0, 6), range(0, 2, 0, 6), range(1, 2, 0, 6)] {
            check_offered(vulkan, TextureDimension::Cube, part, cube).expect("Vulkan offers it");
            let error =
                check_offered(cuda, TextureDimension::Cube, part, cube).expect_err("some levels");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), Operation::CreateTextureView);
        }
        for dimension in [
            TextureDimension::D2,
            TextureDimension::D2Array,
            TextureDimension::D3,
            TextureDimension::CubeArray,
        ] {
            for part in [
                whole,
                range(0, 1, 0, 12),
                range(1, 2, 0, 12),
                range(1, 1, 6, 6),
            ] {
                check_offered(cuda, dimension, part, whole).expect("only a cube is refused");
            }
        }
    }

    #[test]
    fn the_raw_descriptor_has_the_range_and_the_defaults_of_the_header() {
        let raw = raw_desc(range(1, 2, 6, 12));
        assert_eq!(raw.structType, slang_rhi_sys::StructType::TextureViewDesc);
        assert!(raw.next.is_null());
        assert_eq!(raw.format, slang_rhi_sys::Format::Undefined);
        assert_eq!(raw.aspect, slang_rhi_sys::TextureAspect::All);
        let subresources = raw.subresourceRange;
        assert_eq!((subresources.mip, subresources.mipCount), (1, 2));
        assert_eq!((subresources.layer, subresources.layerCount), (6, 12));
        assert!(raw.sampler.is_null());
        assert!(raw.label.is_null());
    }
}
