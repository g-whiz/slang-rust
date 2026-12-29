use std::fmt;
use std::marker::PhantomData;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};
use crate::texture::SamplerFacts;

const CREATE: &str = "create a sampler";

/// The largest anisotropy of a sampler.
const MAX_ANISOTROPY: u16 = 16;

/// A sampler of a [`Device`], which states how a shader reads a
/// [`Texture`](crate::Texture) between its pixels and beyond its edges.
///
/// A kernel or a draw receives it as a `SamplerState`, which a shader passes
/// to a method of a texture such as `SampleLevel` or `Sample`, or, with a
/// comparison, as a `SamplerComparisonState` for `SampleCmpLevelZero`. Create
/// one with [`Sampler::new`] from [`SamplerOptions`].
///
/// Cloning a sampler is cheap and returns another handle to the same
/// sampler. A sampler keeps its [`Device`] alive.
///
/// A sampler is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], because the crate keeps all the GPU objects of a
/// device on one thread whatever graphics library runs them. A program sends
/// results to other threads as plain data, such as the vector that
/// [`Texture::read`](crate::Texture::read) returns. This program does not
/// compile, because a sampler is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Sampler>();
/// ```
///
/// This program does not compile either, because a sampler is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Sampler>();
/// ```
///
/// # Examples
///
/// See the example of [`Sampler::new`].
#[derive(Clone)]
pub struct Sampler {
    device: Device,
    inner: backend::Sampler,
    options: SamplerOptions,
    thread_bound: PhantomData<*const ()>,
}

impl Sampler {
    /// Creates a sampler on the device with the options.
    ///
    /// # Examples
    ///
    /// This example creates a sampler that blends neighbouring pixels and
    /// repeats the texture beyond its edges. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{AddressMode, Device, DeviceOptions, FilterMode, Sampler, SamplerOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let options = SamplerOptions::default()
    ///     .with_filter(FilterMode::Linear)
    ///     .with_address_mode(AddressMode::Repeat);
    /// let sampler = Sampler::new(&device, &options)?;
    /// # drop(sampler);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the largest anisotropy is not from
    ///   1 to 16, or is above 1 without a linear filter and a linear mip
    ///   filter, and when the range of mip levels does not satisfy
    ///   `0.0 <= min <= max` with finite numbers. With the feature `rhi`, also
    ///   when `min` is above 1000.
    /// - [`ErrorKind::Unsupported`] for an anisotropy above 1 with the feature
    ///   `rhi`, for a comparison on a device that does not offer it, and on a
    ///   device of the type `DeviceType::Cpu`, which has no samplers.
    /// - [`ErrorKind::Backend`] when the backend reports an error while it
    ///   creates the sampler.
    ///
    /// # Platform support
    ///
    /// On a device of the type `DeviceType::Cuda`, the sampler has no effect on
    /// the values that a shader reads. A shader reads textures of floating-point
    /// and normalized formats there with linear filters and repeating
    /// coordinates, whatever the options say. For these formats, a level of
    /// detail between two mip levels gives a linear blend of both, whatever mip
    /// filter and range of levels the options have.
    ///
    /// To read exact texels, call `Load` in the shader, or sample at the centres
    /// of the texels of one level. For a cube, only the sample is possible,
    /// because Slang rejects `Load` of a cube for CUDA.
    ///
    /// Always read a texture of integers in one of these two ways there. The
    /// value of a sample away from the centres is not specified, even with
    /// [`FilterMode::Nearest`].
    ///
    /// `Gather` is the method of a texture that returns one component of each of
    /// the four texels around a coordinate. Its result is not specified there
    /// either, because slang-rhi creates the texture without the flag that CUDA
    /// requires for it. This follows from the source of slang-rhi and was not
    /// observed.
    pub fn new(device: &Device, options: &SamplerOptions) -> Result<Self> {
        let max_anisotropy = options.check()?;
        device.backend().check_textures(CREATE)?;
        let inner = backend::Sampler::new(device.backend(), options, max_anisotropy)?;
        Ok(Self::from_backend(device, inner, options.clone()))
    }

    /// Returns the sampler `inner` of `device`, which was created with
    /// `options`.
    pub(crate) fn from_backend(
        device: &Device,
        inner: backend::Sampler,
        options: SamplerOptions,
    ) -> Self {
        Self {
            device: device.clone(),
            inner,
            options,
            thread_bound: PhantomData,
        }
    }

    /// Returns the device of the sampler.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Returns whether the sampler was created on `device` or a clone of it,
    /// and not on another [`Device`], even one built from the same wgpu
    /// device.
    pub(crate) fn is_on(&self, device: &Device) -> bool {
        self.device == *device
    }

    /// Returns the facts of the sampler that the check of a parameter reads.
    pub(crate) fn facts(&self) -> SamplerFacts {
        let SamplerOptions {
            filter, mip_filter, ..
        } = self.options;
        SamplerFacts {
            linear: filter == FilterMode::Linear || mip_filter == FilterMode::Linear,
            compares: self.options.compare.is_some(),
        }
    }

    pub(crate) fn backend(&self) -> &backend::Sampler {
        &self.inner
    }
}

impl fmt::Debug for Sampler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sampler")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// The options with which [`Sampler::new`] creates a sampler.
///
/// Start from [`SamplerOptions::default`], which reads the nearest pixel and
/// clamps coordinates to the edges, and change the options that matter with
/// the methods whose names start with `with_`, or through the fields. The
/// struct is non-exhaustive, so a later version can add options, and a program
/// cannot write it as a struct literal.
///
/// The shader decides which sampler reads which texture, and it has to keep to
/// these rules:
///
/// - A sampler whose [`filter`](SamplerOptions::filter) or
///   [`mip_filter`](SamplerOptions::mip_filter) is [`FilterMode::Linear`]
///   samples only textures of a format whose
///   [`Device::format_support`] holds
///   [`FormatSupport::LINEAR_FILTER`](crate::FormatSupport::LINEAR_FILTER). No
///   format of integers does.
/// - A sampler with a comparison samples only textures of a depth format.
///
/// A dispatch or a draw refuses a sampler that can sample none of its textures.
/// With several textures, the feature `wgpu` also finds a wrong pair, and the
/// feature `rhi` does not.
///
/// # Examples
///
/// See the example of [`Sampler::new`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[expect(
    clippy::partial_pub_fields,
    reason = "the range of mip levels holds floating-point numbers, which are stored as bits so that the options implement Eq and Hash"
)]
pub struct SamplerOptions {
    /// How the sampler reads a texture between the centres of its pixels,
    /// when the texture is shown larger or smaller than its size.
    pub filter: FilterMode,
    /// How the sampler reads a texture at coordinates outside the range from
    /// 0.0 to 1.0, along every axis.
    pub address_mode: AddressMode,
    /// How the sampler reads a texture between two of its mip levels.
    pub mip_filter: FilterMode,
    /// The largest anisotropy, as [`SamplerOptions::with_max_anisotropy`]
    /// describes it.
    pub max_anisotropy: u32,
    /// How the sampler compares depths, as [`SamplerOptions::with_compare`]
    /// describes it, or `None` for a sampler without a comparison.
    pub compare: Option<CompareFunction>,
    /// The bits of the smallest and the largest mip level.
    level_range: Option<[u32; 2]>,
}

impl Default for SamplerOptions {
    fn default() -> Self {
        Self {
            filter: FilterMode::default(),
            address_mode: AddressMode::default(),
            mip_filter: FilterMode::default(),
            max_anisotropy: 1,
            compare: None,
            level_range: None,
        }
    }
}

impl SamplerOptions {
    /// Returns a copy with the filter `filter`.
    ///
    /// # Examples
    ///
    /// See the example of [`Sampler::new`].
    #[must_use]
    pub fn with_filter(mut self, filter: FilterMode) -> Self {
        self.filter = filter;
        self
    }

    /// Returns a copy with the address mode `address_mode`.
    ///
    /// # Examples
    ///
    /// See the example of [`Sampler::new`].
    #[must_use]
    pub fn with_address_mode(mut self, address_mode: AddressMode) -> Self {
        self.address_mode = address_mode;
        self
    }

    /// Returns a copy with the filter `filter` between two mip levels.
    ///
    /// With [`FilterMode::Linear`], a level of detail of 1.5 is the mean of the
    /// mip levels 1 and 2, and with [`FilterMode::Nearest`], the default, the
    /// sampler reads one of them.
    ///
    /// # Examples
    ///
    /// This example describes a sampler that blends texels and mip levels, the
    /// usual one for a texture on a surface:
    ///
    /// ```
    /// use slango::{FilterMode, SamplerOptions};
    ///
    /// let options = SamplerOptions::default()
    ///     .with_filter(FilterMode::Linear)
    ///     .with_mip_filter(FilterMode::Linear);
    /// assert_eq!(options.mip_filter, FilterMode::Linear);
    /// ```
    #[must_use]
    pub fn with_mip_filter(mut self, filter: FilterMode) -> Self {
        self.mip_filter = filter;
        self
    }

    /// Returns a copy with the largest anisotropy `max_anisotropy`, the number
    /// of samples that the sampler takes along the direction in which a surface
    /// is seen at a flat angle.
    ///
    /// It is from 1, the default, to 16, and above 1 it needs
    /// [`FilterMode::Linear`] as the filter and as the mip filter.
    ///
    /// # Examples
    ///
    /// ```
    /// use slango::{FilterMode, SamplerOptions};
    ///
    /// let options = SamplerOptions::default()
    ///     .with_filter(FilterMode::Linear)
    ///     .with_mip_filter(FilterMode::Linear)
    ///     .with_max_anisotropy(8);
    /// assert_eq!(options.max_anisotropy, 8);
    /// ```
    ///
    /// # Platform support
    ///
    /// Above 1, it needs the feature `wgpu`. With the feature `rhi`,
    /// [`Sampler::new`] returns an error of kind [`ErrorKind::Unsupported`],
    /// because slang-rhi does not report whether the device offers it.
    #[must_use]
    pub fn with_max_anisotropy(mut self, max_anisotropy: u32) -> Self {
        self.max_anisotropy = max_anisotropy;
        self
    }

    /// Returns a copy that reads no mip level below `min` or above `max`, which
    /// count from 0, the largest image.
    ///
    /// The range applies to the level of detail that a shader gives or that the
    /// GPU computes. Without it, a sampler reads every level of a texture.
    ///
    /// # Examples
    ///
    /// This example describes a sampler that leaves out the largest image:
    ///
    /// ```
    /// use slango::SamplerOptions;
    ///
    /// let options = SamplerOptions::default().with_level_range(1.0, 32.0);
    /// # let _ = options;
    /// ```
    ///
    /// # Platform support
    ///
    /// With the feature `rhi`, [`Sampler::new`] returns an error of kind
    /// [`ErrorKind::InvalidArgument`] when `min` is above 1000, which is more mip
    /// levels than any texture has. The feature `wgpu` has no such limit.
    #[must_use]
    pub fn with_level_range(mut self, min: f32, max: f32) -> Self {
        self.level_range = Some([min.to_bits(), max.to_bits()]);
        self
    }

    /// Returns a copy that compares a depth of the shader with the depths of a
    /// texture by `compare`, for a `SamplerComparisonState`.
    ///
    /// Each comparison gives 1.0 when `compare` holds with the depth of the
    /// shader on the left and that of the texture on the right, and otherwise
    /// 0.0. With [`FilterMode::Linear`], the sampler blends the results of the
    /// nearest texels.
    ///
    /// # Examples
    ///
    /// This example describes the sampler of a shadow map, which gives 1.0
    /// where nothing nearer to the light hides the point:
    ///
    /// ```
    /// use slango::{CompareFunction, FilterMode, SamplerOptions};
    ///
    /// let options = SamplerOptions::default()
    ///     .with_filter(FilterMode::Linear)
    ///     .with_compare(CompareFunction::LessEqual);
    /// assert_eq!(options.compare, Some(CompareFunction::LessEqual));
    /// ```
    ///
    /// # Platform support
    ///
    /// With the feature `wgpu`, only a kernel or an entry point of a render
    /// pipeline that uses a `SamplerComparisonState` can read a texture of a
    /// depth format.
    #[must_use]
    pub fn with_compare(mut self, compare: CompareFunction) -> Self {
        self.compare = Some(compare);
        self
    }

    /// Returns the smallest and the largest mip level that the sampler reads,
    /// or `None` for every level.
    pub(crate) fn level_range(&self) -> Option<[f32; 2]> {
        self.level_range.map(|range| range.map(f32::from_bits))
    }

    /// Returns the largest anisotropy, and fails with
    /// [`ErrorKind::InvalidArgument`] when a value is outside its bounds.
    fn check(&self) -> Result<u16> {
        let invalid = |detail: String| {
            Err(Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(detail))
        };
        let given = self.max_anisotropy;
        let Some(anisotropy) = u16::try_from(given)
            .ok()
            .filter(|anisotropy| (1..=MAX_ANISOTROPY).contains(anisotropy))
        else {
            return invalid(format!(
                "the largest anisotropy is {given}, and it is from 1 to {MAX_ANISOTROPY}"
            ));
        };
        if anisotropy > 1 && [self.filter, self.mip_filter] != [FilterMode::Linear; 2] {
            return invalid(format!(
                "the largest anisotropy is {anisotropy}, and above 1 it needs a linear filter and a linear mip filter"
            ));
        }
        match self.level_range() {
            Some([min, max]) if !(min >= 0.0 && min <= max && max.is_finite()) => invalid(format!(
                "the range of mip levels is {min:?} to {max:?}, and it needs finite numbers with 0.0 <= min <= max"
            )),
            _ => Ok(anisotropy),
        }
    }
}

/// How a [`Sampler`] compares the depth that a shader gives, on the left, with
/// a depth of a texture, on the right.
///
/// The enumeration is non-exhaustive, so a later version can add functions, and
/// a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`SamplerOptions::with_compare`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CompareFunction {
    /// It never holds.
    Never,
    /// It holds when the depth of the shader is less.
    Less,
    /// It holds when the two depths are equal.
    Equal,
    /// It holds when the depth of the shader is less or equal.
    LessEqual,
    /// It holds when the depth of the shader is greater.
    Greater,
    /// It holds when the two depths differ.
    NotEqual,
    /// It holds when the depth of the shader is greater or equal.
    GreaterEqual,
    /// It always holds.
    Always,
}

/// How a [`Sampler`] reads a texture between the centres of its pixels, or
/// between two of its mip levels.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Sampler::new`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FilterMode {
    /// The value of the pixel nearest to the coordinates, or of the nearest mip
    /// level.
    #[default]
    Nearest,
    /// The values of the four nearest pixels, or of the eight nearest texels of
    /// a three-dimensional texture, blended by their distance to the
    /// coordinates. Between mip levels, those of the two nearest levels.
    Linear,
}

/// How a [`Sampler`] reads a texture at coordinates outside the range from
/// 0.0 to 1.0.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Sampler::new`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AddressMode {
    /// The pixels at the edges extend beyond them.
    #[default]
    ClampToEdge,
    /// The texture repeats, so 1.25 reads what 0.25 reads.
    Repeat,
    /// The texture repeats with every second copy mirrored, so 1.25 reads
    /// what 0.75 reads.
    MirrorRepeat,
}

#[cfg(test)]
mod tests;
