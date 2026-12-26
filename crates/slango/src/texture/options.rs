use super::{CREATE, TextureFormat, check_size};
use crate::error::{Error, ErrorKind, Result};

/// The number of faces of a cube, each of which is one layer.
const FACES: u32 = 6;

/// The shape of a [`Texture`](crate::Texture), which decides the Slang type of
/// the parameters that take it.
///
/// The enumeration is non-exhaustive, so a later version can add shapes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Texture::shape`](crate::Texture::shape).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextureShape {
    /// A two-dimensional image, for a `Texture2D` or a `RWTexture2D`.
    D2,
    /// An array of two-dimensional images of one size, its layers, for a
    /// `Texture2DArray` or a `RWTexture2DArray`.
    D2Array,
    /// A three-dimensional image, for a `Texture3D` or a `RWTexture3D`.
    D3,
    /// The six square faces of a cube, for a `TextureCube`.
    Cube,
    /// An array of cubes, for a `TextureCubeArray`.
    CubeArray,
}

impl TextureShape {
    /// Returns the Slang type that reads a texture of the shape.
    pub(crate) fn slang_name(self) -> &'static str {
        match self {
            Self::D2 => "Texture2D",
            Self::D2Array => "Texture2DArray",
            Self::D3 => "Texture3D",
            Self::Cube => "TextureCube",
            Self::CubeArray => "TextureCubeArray",
        }
    }

    /// Returns whether a draw can draw into one level of one layer of a
    /// texture of the shape.
    pub(crate) fn is_drawable(self) -> bool {
        matches!(self, Self::D2 | Self::D2Array)
    }
}

/// How many mip levels a texture has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MipLevels {
    Count(u32),
    All,
}

/// The description of a texture that [`Texture::new`](crate::Texture::new) and
/// [`Texture::from_data`](crate::Texture::from_data) create.
///
/// Start from the function of the shape that you need, such as
/// [`TextureOptions::new_2d`], and change the rest with the methods whose
/// names start with `with_`. A texture has one mip level, and a kernel only
/// reads it, unless a method says otherwise.
///
/// The functions take every value. The creation of the texture checks them
/// against the limits of the device.
///
/// # Examples
///
/// This example describes an environment map whose six faces have 256 by 256
/// pixels, with a level for each half of that size down to one pixel:
///
/// ```
/// use slango::{TextureFormat, TextureOptions};
///
/// let options =
///     TextureOptions::new_cube(256, TextureFormat::Rgba16Float).with_all_mip_levels();
/// # let _ = options;
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TextureOptions {
    shape: TextureShape,
    extent: [u32; 3],
    /// The number of layers of an array, or of cubes.
    array_length: u32,
    format: TextureFormat,
    mip_levels: MipLevels,
    storage: bool,
}

impl TextureOptions {
    fn new(
        shape: TextureShape,
        extent: [u32; 3],
        array_length: u32,
        format: TextureFormat,
    ) -> Self {
        Self {
            shape,
            extent,
            array_length,
            format,
            mip_levels: MipLevels::Count(1),
            storage: false,
        }
    }

    /// Describes a two-dimensional texture of `size`, its width and height in
    /// pixels.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::from_data`](crate::Texture::from_data).
    #[must_use]
    pub fn new_2d(size: [u32; 2], format: TextureFormat) -> Self {
        let [width, height] = size;
        Self::new(TextureShape::D2, [width, height, 1], 1, format)
    }

    /// Describes an array of `layers` two-dimensional images, each of `size`,
    /// its width and height in pixels.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::write_level`](crate::Texture::write_level).
    #[must_use]
    pub fn new_2d_array(size: [u32; 2], layers: u32, format: TextureFormat) -> Self {
        let [width, height] = size;
        Self::new(TextureShape::D2Array, [width, height, 1], layers, format)
    }

    /// Describes a three-dimensional texture of `extent`, its width, height,
    /// and depth in texels.
    ///
    /// # Examples
    ///
    /// This example describes a volume that a kernel fills:
    ///
    /// ```
    /// use slango::{TextureFormat, TextureOptions};
    ///
    /// let density = TextureOptions::new_3d([64, 64, 64], TextureFormat::R32Float).with_storage();
    /// # let _ = density;
    /// ```
    #[must_use]
    pub fn new_3d(extent: [u32; 3], format: TextureFormat) -> Self {
        Self::new(TextureShape::D3, extent, 1, format)
    }

    /// Describes a cube whose six faces are `edge` pixels wide and high.
    ///
    /// The faces are the layers 0 to 5 of the texture, in the order +X, -X,
    /// +Y, -Y, +Z, and -Z of the direction that a shader samples.
    ///
    /// # Examples
    ///
    /// See the example of [`TextureOptions`].
    #[must_use]
    pub fn new_cube(edge: u32, format: TextureFormat) -> Self {
        Self::new(TextureShape::Cube, [edge, edge, 1], 1, format)
    }

    /// Describes an array of `cubes` cubes, whose faces are `edge` pixels wide
    /// and high.
    ///
    /// Six layers follow each other for each cube, in the order that
    /// [`TextureOptions::new_cube`] states.
    ///
    /// # Examples
    ///
    /// This example describes four small light probes:
    ///
    /// ```
    /// use slango::{TextureFormat, TextureOptions};
    ///
    /// let probes = TextureOptions::new_cube_array(16, 4, TextureFormat::Rgba16Float);
    /// # let _ = probes;
    /// ```
    #[must_use]
    pub fn new_cube_array(edge: u32, cubes: u32, format: TextureFormat) -> Self {
        Self::new(TextureShape::CubeArray, [edge, edge, 1], cubes, format)
    }

    /// Returns a copy with `count` mip levels, each of half the extent of the
    /// level before it, rounded down, and of at least one texel.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::write_level`](crate::Texture::write_level).
    #[must_use]
    pub fn with_mip_levels(self, count: u32) -> Self {
        Self {
            mip_levels: MipLevels::Count(count),
            ..self
        }
    }

    /// Returns a copy with every mip level that the size allows, down to the
    /// level of one texel.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`Texture::generate_mip_levels`](crate::Texture::generate_mip_levels).
    #[must_use]
    pub fn with_all_mip_levels(self) -> Self {
        Self {
            mip_levels: MipLevels::All,
            ..self
        }
    }

    /// Returns a copy that a shader can also write, through a parameter such
    /// as a `RWTexture2D`.
    ///
    /// # Examples
    ///
    /// See the example of [`Texture::new`](crate::Texture::new).
    ///
    /// # Platform support
    ///
    /// It needs the feature `rhi` and a device whose
    /// [`Device::format_support`](crate::Device::format_support) holds
    /// [`FormatSupport::STORAGE`](crate::FormatSupport::STORAGE) for the
    /// format.
    #[must_use]
    pub fn with_storage(self) -> Self {
        Self {
            storage: true,
            ..self
        }
    }

    pub(crate) fn has_storage(&self) -> bool {
        self.storage
    }

    /// Returns the layout of the texture, and fails with
    /// [`ErrorKind::InvalidArgument`] when the shape, the format, or `limits`
    /// does not allow it.
    pub(crate) fn layout(&self, limits: &TextureLimits) -> Result<TextureLayout> {
        self.check_extent(limits)?;
        let layers = self.layer_count(limits)?;
        let mip_levels = self.mip_count()?;
        if self.format.is_depth()
            && (self.shape != TextureShape::D2 || mip_levels != 1 || self.storage)
        {
            return Err(invalid(format!(
                "a texture of the depth format {:?} is two-dimensional, has one mip level, and is not written by a shader",
                self.format
            )));
        }
        Ok(TextureLayout {
            shape: self.shape,
            extent: self.extent,
            layers,
            mip_levels,
            format: self.format,
        })
    }

    fn check_extent(&self, limits: &TextureLimits) -> Result<()> {
        let [width, height, depth] = self.extent;
        let limit = match self.shape {
            TextureShape::D2 | TextureShape::D2Array => {
                return check_size([width, height], limits.dimension_2d);
            }
            TextureShape::Cube | TextureShape::CubeArray => {
                return check_size([width, height], limits.dimension_cube);
            }
            TextureShape::D3 => limits.dimension_3d,
        };
        if self.extent.contains(&0) {
            return Err(invalid(format!(
                "a three-dimensional texture needs a width, a height, and a depth of at least 1 texel, and the extent is {width} by {height} by {depth}"
            )));
        }
        if self.extent.iter().any(|texels| *texels > limit) {
            return Err(invalid(format!(
                "a texture of {width} by {height} by {depth} texels exceeds the largest three-dimensional texture that the device allows, {limit} by {limit} by {limit} texels"
            )));
        }
        Ok(())
    }

    /// Returns the number of layers, 6 for each cube, and fails when an array
    /// has none or more than the device allows.
    fn layer_count(&self, limits: &TextureLimits) -> Result<u32> {
        let (faces, is_array) = match self.shape {
            TextureShape::D2 | TextureShape::D3 => (1, false),
            TextureShape::D2Array => (1, true),
            TextureShape::Cube => (FACES, false),
            TextureShape::CubeArray => (FACES, true),
        };
        if !is_array {
            return Ok(faces);
        }
        if self.array_length == 0 {
            return Err(invalid(
                "an array of textures needs at least 1 layer or cube".to_owned(),
            ));
        }
        self.array_length
            .checked_mul(faces)
            .filter(|layers| *layers <= limits.layers)
            .ok_or_else(|| {
                invalid(format!(
                    "a texture of {} layers exceeds the {} layers that the device allows",
                    u64::from(self.array_length) * u64::from(faces),
                    limits.layers
                ))
            })
    }

    fn mip_count(&self) -> Result<u32> {
        let all = all_mip_levels(self.extent);
        match self.mip_levels {
            MipLevels::All => Ok(all),
            MipLevels::Count(count) if (1..=all).contains(&count) => Ok(count),
            MipLevels::Count(count) => {
                let [width, height, depth] = self.extent;
                Err(invalid(format!(
                    "a texture of {width} by {height} by {depth} texels has from 1 to {all} mip levels, and the options ask for {count}"
                )))
            }
        }
    }
}

fn invalid(detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(detail)
}

/// Returns the number of mip levels of a texture of `extent` down to the one of
/// one texel.
fn all_mip_levels(extent: [u32; 3]) -> u32 {
    let [width, height, depth] = extent;
    width.max(height).max(depth).bit_width()
}

/// The largest extents and the largest number of layers of a texture that a
/// device allows.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextureLimits {
    pub(crate) dimension_2d: u32,
    pub(crate) dimension_3d: u32,
    pub(crate) dimension_cube: u32,
    pub(crate) layers: u32,
}

/// The shape, the size, and the format of a texture, or of the levels of one
/// that a handle covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextureLayout {
    pub(crate) shape: TextureShape,
    pub(crate) extent: [u32; 3],
    /// The number of layers, 6 for each cube.
    pub(crate) layers: u32,
    pub(crate) mip_levels: u32,
    pub(crate) format: TextureFormat,
}

impl TextureLayout {
    /// Returns the layout of a two-dimensional texture of one mip level.
    pub(crate) fn plain([width, height]: [u32; 2], format: TextureFormat) -> Self {
        Self {
            shape: TextureShape::D2,
            extent: [width, height, 1],
            layers: 1,
            mip_levels: 1,
            format,
        }
    }

    /// Returns the extent of the mip level `level`.
    pub(crate) fn level_extent(&self, level: u32) -> [u32; 3] {
        self.extent
            .map(|texels| texels.checked_shr(level).unwrap_or(0).max(1))
    }

    /// Returns the number of texels of one layer of the mip level `level`, or
    /// `None` when it does not fit the memory of the host.
    pub(crate) fn level_texels(&self, level: u32) -> Option<usize> {
        self.level_extent(level)
            .into_iter()
            .try_fold(1_usize, |texels, axis| {
                texels.checked_mul(usize::try_from(axis).ok()?)
            })
    }

    /// Returns the layout of the mip level `level` as a texture of its own.
    pub(crate) fn level(&self, level: u32) -> Self {
        Self {
            extent: self.level_extent(level),
            mip_levels: 1,
            ..*self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TextureLayout, TextureLimits, TextureOptions, TextureShape};
    use crate::error::ErrorKind;
    use crate::texture::TextureFormat;

    const LIMITS: TextureLimits = TextureLimits {
        dimension_2d: 8192,
        dimension_3d: 2048,
        dimension_cube: 4096,
        layers: 256,
    };

    fn layout(options: &TextureOptions) -> TextureLayout {
        options.layout(&LIMITS).expect("the options are valid")
    }

    #[test]
    fn each_shape_counts_its_layers_and_its_levels() {
        let format = TextureFormat::R32Float;
        for (options, shape, extent, layers, all) in [
            (
                TextureOptions::new_2d([5, 3], format),
                TextureShape::D2,
                [5, 3, 1],
                1,
                3,
            ),
            (
                TextureOptions::new_2d_array([8, 2], 256, format),
                TextureShape::D2Array,
                [8, 2, 1],
                256,
                4,
            ),
            (
                TextureOptions::new_3d([4, 2, 16], format),
                TextureShape::D3,
                [4, 2, 16],
                1,
                5,
            ),
            (
                TextureOptions::new_cube(4096, format),
                TextureShape::Cube,
                [4096, 4096, 1],
                6,
                13,
            ),
            (
                TextureOptions::new_cube_array(1, 42, format),
                TextureShape::CubeArray,
                [1, 1, 1],
                252,
                1,
            ),
        ] {
            let expected = TextureLayout {
                shape,
                extent,
                layers,
                mip_levels: 1,
                format,
            };
            assert_eq!(layout(&options), expected);
            let with_all = layout(&options.clone().with_all_mip_levels());
            assert_eq!(with_all.mip_levels, all, "{shape:?}");
            assert_eq!(layout(&options.with_mip_levels(all)), with_all);
        }
    }

    #[test]
    fn a_level_has_half_the_extent_of_the_one_before_and_at_least_one_texel() {
        let options =
            TextureOptions::new_3d([10, 4, 3], TextureFormat::Rgba16Float).with_all_mip_levels();
        let layout = layout(&options);
        let extents: Vec<[u32; 3]> = (0..layout.mip_levels)
            .map(|level| layout.level_extent(level))
            .collect();
        assert_eq!(extents, [[10, 4, 3], [5, 2, 1], [2, 1, 1], [1, 1, 1]]);
        assert_eq!(layout.level_texels(0), Some(120));
        let level = layout.level(1);
        assert_eq!((level.extent, level.mip_levels), ([5, 2, 1], 1));
    }

    #[test]
    fn options_that_the_device_or_the_shape_does_not_allow_are_invalid_arguments() {
        let format = TextureFormat::Rgba8Unorm;
        let depth = TextureFormat::Depth32Float;
        for (options, text) in [
            (TextureOptions::new_2d([0, 3], format), "the size is 0 by 3"),
            (
                TextureOptions::new_2d_array([8193, 3], 2, format),
                "8192 by 8192 pixels",
            ),
            (
                TextureOptions::new_3d([1, 2, 0], format),
                "the extent is 1 by 2 by 0",
            ),
            (
                TextureOptions::new_3d([1, 2, 2049], format),
                "2048 by 2048 by 2048 texels",
            ),
            (
                TextureOptions::new_cube(4097, format),
                "4096 by 4096 pixels",
            ),
            (
                TextureOptions::new_2d_array([1, 1], 0, format),
                "at least 1 layer or cube",
            ),
            (
                TextureOptions::new_2d_array([1, 1], 257, format),
                "257 layers",
            ),
            (TextureOptions::new_cube_array(1, 43, format), "258 layers"),
            (
                TextureOptions::new_cube_array(1, u32::MAX, format),
                "25769803770 layers",
            ),
            (
                TextureOptions::new_2d([4, 4], format).with_mip_levels(0),
                "from 1 to 3 mip levels",
            ),
            (
                TextureOptions::new_2d([4, 4], format).with_mip_levels(4),
                "the options ask for 4",
            ),
            (
                TextureOptions::new_2d_array([4, 4], 1, depth),
                "the depth format Depth32Float",
            ),
            (
                TextureOptions::new_2d([4, 4], depth).with_mip_levels(2),
                "the depth format Depth32Float",
            ),
            (
                TextureOptions::new_2d([4, 4], depth).with_storage(),
                "the depth format Depth32Float",
            ),
        ] {
            let error = options.layout(&LIMITS).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert!(error.to_string().contains(text), "{error}");
        }
        layout(&TextureOptions::new_2d([4, 4], depth));
    }
}
