use std::ptr::{self, NonNull};

use slang_rhi_sys::{IDevice, ISampler};

use crate::device::{Device, DeviceType};
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;

/// How a sampler picks the value between texels.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`SamplerDesc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextureFilteringMode {
    /// The value of the nearest texel.
    Point,
    /// A linear blend of the nearest texels.
    Linear,
}

impl TextureFilteringMode {
    fn to_raw(self) -> slang_rhi_sys::TextureFilteringMode {
        match self {
            Self::Point => slang_rhi_sys::TextureFilteringMode::Point,
            Self::Linear => slang_rhi_sys::TextureFilteringMode::Linear,
        }
    }
}

/// How a sampler treats a coordinate outside the range from 0 to 1.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`SamplerDesc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextureAddressingMode {
    /// The coordinate is clamped to the texels at the edge.
    ClampToEdge,
    /// The texture repeats.
    Wrap,
    /// The texture repeats, mirrored at every other repetition.
    MirrorRepeat,
}

impl TextureAddressingMode {
    fn to_raw(self) -> slang_rhi_sys::TextureAddressingMode {
        match self {
            Self::ClampToEdge => slang_rhi_sys::TextureAddressingMode::ClampToEdge,
            Self::Wrap => slang_rhi_sys::TextureAddressingMode::Wrap,
            Self::MirrorRepeat => slang_rhi_sys::TextureAddressingMode::MirrorRepeat,
        }
    }
}

/// How a sampler compares the reference value of a shader with a texel.
///
/// The comparison gives 1 when it holds and 0 otherwise, with the reference
/// value on its left. The enumeration is non-exhaustive, so a later version can
/// add comparisons, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`SamplerDesc::with_comparison`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ComparisonFunc {
    /// The comparison never holds.
    Never,
    /// The reference value is less than the texel.
    Less,
    /// The reference value equals the texel.
    Equal,
    /// The reference value is less than the texel or equals it.
    LessEqual,
    /// The reference value is greater than the texel.
    Greater,
    /// The reference value differs from the texel.
    NotEqual,
    /// The reference value is greater than the texel or equals it.
    GreaterEqual,
    /// The comparison always holds.
    Always,
}

impl ComparisonFunc {
    fn to_raw(self) -> slang_rhi_sys::ComparisonFunc {
        match self {
            Self::Never => slang_rhi_sys::ComparisonFunc::Never,
            Self::Less => slang_rhi_sys::ComparisonFunc::Less,
            Self::Equal => slang_rhi_sys::ComparisonFunc::Equal,
            Self::LessEqual => slang_rhi_sys::ComparisonFunc::LessEqual,
            Self::Greater => slang_rhi_sys::ComparisonFunc::Greater,
            Self::NotEqual => slang_rhi_sys::ComparisonFunc::NotEqual,
            Self::GreaterEqual => slang_rhi_sys::ComparisonFunc::GreaterEqual,
            Self::Always => slang_rhi_sys::ComparisonFunc::Always,
        }
    }
}

/// The description of a sampler that [`Device::create_sampler`] creates.
///
/// Every filter is [`TextureFilteringMode::Point`] and every address mode is
/// [`TextureAddressingMode::ClampToEdge`] unless a method of the description
/// changes it. These defaults differ from those of slang-rhi, which are linear
/// filters and repeating textures. The sampler has no anisotropy, reads every
/// mip level, and does not compare unless a method changes that.
///
/// A shader must sample a texture with a linear filter, or with an anisotropy
/// above 1, only when the format of the texture has
/// [`FormatSupport::LINEAR_FILTER`](crate::FormatSupport::LINEAR_FILTER), and
/// must compare only the texels of a depth format. The crate does not see which
/// sampler a shader uses with which texture, so it refuses only what
/// [`ShaderObject::set_sampler`](crate::ShaderObject::set_sampler) states.
///
/// # Examples
///
/// This example describes a sampler that blends texels and repeats the
/// texture along both axes of a two-dimensional texture:
///
/// ```
/// use slang_rhi::{SamplerDesc, TextureAddressingMode, TextureFilteringMode};
///
/// let desc = SamplerDesc::new()
///     .with_min_filter(TextureFilteringMode::Linear)
///     .with_mag_filter(TextureFilteringMode::Linear)
///     .with_mip_filter(TextureFilteringMode::Point)
///     .with_address_modes([
///         TextureAddressingMode::Wrap,
///         TextureAddressingMode::Wrap,
///         TextureAddressingMode::ClampToEdge,
///     ]);
/// assert_ne!(desc, SamplerDesc::default());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SamplerDesc {
    min_filter: TextureFilteringMode,
    mag_filter: TextureFilteringMode,
    mip_filter: TextureFilteringMode,
    address_modes: [TextureAddressingMode; 3],
    max_anisotropy: u32,
    /// The bits of the smallest and the largest level of detail, so that the
    /// description has an equality and a hash.
    level_range: [u32; 2],
    comparison: Option<ComparisonFunc>,
}

/// What a sampler asks of the textures that a shader samples with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SamplerKind {
    /// Whether the sampler blends texels, which needs a format that the device
    /// filters.
    pub(crate) linear: bool,
    /// Whether the sampler compares, which needs a depth format and a
    /// `SamplerComparisonState`.
    pub(crate) compares: bool,
}

/// The largest level of detail of a sampler without a chosen range, and the
/// upper bound of the smallest one, which no texture reaches.
const MAX_LEVEL: f32 = 1000.0;

/// The largest anisotropy that both graphics APIs offer.
const MAX_ANISOTROPY: u32 = 16;

impl Default for SamplerDesc {
    fn default() -> Self {
        Self::new()
    }
}

impl SamplerDesc {
    /// Creates the description of a sampler with point filters and the
    /// address mode [`TextureAddressingMode::ClampToEdge`] on every axis.
    ///
    /// # Examples
    ///
    /// See the example of [`SamplerDesc`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            min_filter: TextureFilteringMode::Point,
            mag_filter: TextureFilteringMode::Point,
            mip_filter: TextureFilteringMode::Point,
            address_modes: [TextureAddressingMode::ClampToEdge; 3],
            max_anisotropy: 1,
            level_range: [0.0, MAX_LEVEL].map(f32::to_bits),
            comparison: None,
        }
    }

    /// Returns a copy with the filter of minification, which applies where
    /// a texel covers less than a pixel.
    ///
    /// # Examples
    ///
    /// See the example of [`SamplerDesc`].
    #[must_use]
    pub fn with_min_filter(self, filter: TextureFilteringMode) -> Self {
        Self {
            min_filter: filter,
            ..self
        }
    }

    /// Returns a copy with the filter of magnification, which applies where
    /// a texel covers more than a pixel.
    ///
    /// # Examples
    ///
    /// See the example of [`SamplerDesc`].
    #[must_use]
    pub fn with_mag_filter(self, filter: TextureFilteringMode) -> Self {
        Self {
            mag_filter: filter,
            ..self
        }
    }

    /// Returns a copy with the filter between mip levels.
    ///
    /// # Examples
    ///
    /// See the example of [`SamplerDesc`].
    #[must_use]
    pub fn with_mip_filter(self, filter: TextureFilteringMode) -> Self {
        Self {
            mip_filter: filter,
            ..self
        }
    }

    /// Returns a copy with the address modes of the three axes of a texture
    /// coordinate, in the order u, v, and w.
    ///
    /// # Examples
    ///
    /// See the example of [`SamplerDesc`].
    #[must_use]
    pub fn with_address_modes(self, address_modes: [TextureAddressingMode; 3]) -> Self {
        Self {
            address_modes,
            ..self
        }
    }

    /// Returns a copy that reads up to `max_anisotropy` places, from 1 to 16,
    /// along the longer axis of a pixel that covers a texture unevenly.
    ///
    /// An anisotropy of 1, the default, reads one place.
    /// [`Device::create_sampler`] refuses a value outside the range.
    ///
    /// # Examples
    ///
    /// This example describes a sampler for a device of Direct3D 12, each of
    /// which supports an anisotropy of 16:
    ///
    /// ```
    /// use slang_rhi::{SamplerDesc, TextureFilteringMode};
    ///
    /// let filtered = SamplerDesc::new()
    ///     .with_min_filter(TextureFilteringMode::Linear)
    ///     .with_mag_filter(TextureFilteringMode::Linear)
    ///     .with_mip_filter(TextureFilteringMode::Linear);
    /// // SAFETY: the program creates the sampler on Direct3D 12 only.
    /// let desc = unsafe { filtered.with_max_anisotropy(8) };
    /// # let _ = desc;
    /// ```
    ///
    /// # Safety
    ///
    /// Every device on which the program creates a sampler from the description
    /// supports `max_anisotropy`: on Vulkan, a value above 1 needs the feature
    /// `samplerAnisotropy` and a limit `maxSamplerAnisotropy` that is not
    /// smaller. slang-rhi reports neither, so the crate cannot check them.
    /// Breaking this is invalid use of Vulkan, whose behaviour is undefined.
    #[must_use]
    pub unsafe fn with_max_anisotropy(self, max_anisotropy: u32) -> Self {
        Self {
            max_anisotropy,
            ..self
        }
    }

    /// Returns a copy that clamps the level of detail to the range from `min`
    /// to `max`, in mip levels from the first one that the binding covers.
    ///
    /// The default range is from 0 to 1000, which clamps nothing.
    /// [`Device::create_sampler`] refuses a `min` above 1000.
    ///
    /// # Examples
    ///
    /// This example describes a sampler that reads only the second mip level:
    ///
    /// ```
    /// use slang_rhi::SamplerDesc;
    ///
    /// let desc = SamplerDesc::new().with_level_range(1.0, 1.0);
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn with_level_range(self, min: f32, max: f32) -> Self {
        Self {
            level_range: [min, max].map(f32::to_bits),
            ..self
        }
    }

    /// Returns a copy that compares the texels with a reference value of the
    /// shader by `func`, for a `SamplerComparisonState`.
    ///
    /// # Examples
    ///
    /// This example describes a sampler for shadow maps, with which
    /// `SampleCmp` gives the share of the nearest texels that the reference
    /// depth does not exceed:
    ///
    /// ```
    /// use slang_rhi::{ComparisonFunc, SamplerDesc, TextureFilteringMode};
    ///
    /// let desc = SamplerDesc::new()
    ///     .with_min_filter(TextureFilteringMode::Linear)
    ///     .with_mag_filter(TextureFilteringMode::Linear)
    ///     .with_comparison(ComparisonFunc::LessEqual);
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn with_comparison(self, func: ComparisonFunc) -> Self {
        Self {
            comparison: Some(func),
            ..self
        }
    }

    /// Returns what the sampler asks of the textures that it samples.
    fn kind(self) -> SamplerKind {
        let filters = [self.min_filter, self.mag_filter, self.mip_filter];
        SamplerKind {
            linear: filters.contains(&TextureFilteringMode::Linear) || self.max_anisotropy > 1,
            compares: self.comparison.is_some(),
        }
    }

    /// Checks that a device of the type `device_type` offers the sampler, and
    /// that its anisotropy and its levels of detail are in range.
    fn check(self, device_type: DeviceType) -> Result<()> {
        let operation = Operation::CreateSampler;
        if !(1..=MAX_ANISOTROPY).contains(&self.max_anisotropy) {
            return Err(Error::invalid(
                operation,
                format!(
                    "the anisotropy {} is outside the range from 1 to {MAX_ANISOTROPY}",
                    self.max_anisotropy
                ),
            ));
        }
        let [min, max] = self.level_range.map(f32::from_bits);
        if !(min >= 0.0 && min <= max && max.is_finite()) {
            return Err(Error::invalid(
                operation,
                format!(
                    "the levels of detail from {min} to {max} are not a finite range from 0 up"
                ),
            ));
        }
        if min > MAX_LEVEL {
            return Err(Error::invalid(
                operation,
                format!("the smallest level of detail {min} must be at most {MAX_LEVEL}"),
            ));
        }
        if self.comparison.is_some() && device_type == DeviceType::Cuda {
            return Err(Error::unsupported(
                operation,
                "a device of the type Cuda offers no sampler that compares",
            ));
        }
        Ok(())
    }

    /// Returns the raw descriptor, with every field that this description
    /// does not choose at a fixed value: no bias and a border colour of zero.
    fn to_raw(self) -> slang_rhi_sys::SamplerDesc {
        let [address_u, address_v, address_w] =
            self.address_modes.map(TextureAddressingMode::to_raw);
        let [min_level, max_level] = self.level_range.map(f32::from_bits);
        let (reduction, comparison) = match self.comparison {
            None => (
                slang_rhi_sys::TextureReductionOp::Average,
                slang_rhi_sys::ComparisonFunc::Never,
            ),
            Some(func) => (slang_rhi_sys::TextureReductionOp::Comparison, func.to_raw()),
        };
        slang_rhi_sys::SamplerDesc {
            structType: slang_rhi_sys::StructType::SamplerDesc,
            next: ptr::null(),
            minFilter: self.min_filter.to_raw(),
            magFilter: self.mag_filter.to_raw(),
            mipFilter: self.mip_filter.to_raw(),
            reductionOp: reduction,
            addressU: address_u,
            addressV: address_v,
            addressW: address_w,
            mipLODBias: 0.0,
            maxAnisotropy: self.max_anisotropy,
            comparisonFunc: comparison,
            borderColor: [0.0; 4],
            minLOD: min_level,
            maxLOD: max_level,
            label: ptr::null(),
        }
    }
}

/// A sampler of a device, which says how a shader reads a texture between and
/// beyond its texels.
///
/// Create one with [`Device::create_sampler`], and bind it to a shader with
/// [`ShaderObject::set_sampler`](crate::ShaderObject::set_sampler). A
/// sampler holds its [`Device`], so the device lives at least as long as the
/// sampler.
///
/// [`Clone`] returns another handle to the same sampler, which adds a
/// reference to it in slang-rhi.
///
/// A sampler is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`Device::create_sampler`].
///
/// A sampler cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Sampler>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Sampler>();
/// ```
#[derive(Clone, Debug)]
pub struct Sampler {
    raw: Owned<ISampler>,
    device: Device,
    kind: SamplerKind,
}

impl Sampler {
    pub(crate) fn as_non_null(&self) -> NonNull<ISampler> {
        self.raw.as_non_null()
    }

    pub(crate) fn owned(&self) -> Owned<ISampler> {
        self.raw.clone()
    }

    pub(crate) fn device_ptr(&self) -> NonNull<IDevice> {
        self.device.as_non_null()
    }

    /// Returns what the sampler asks of the textures that it samples.
    pub(crate) fn kind(&self) -> SamplerKind {
        self.kind
    }
}

impl Device {
    /// Creates a sampler with the description `desc`.
    ///
    /// # Examples
    ///
    /// This example creates a sampler with the defaults of [`SamplerDesc`]. It
    /// needs a GPU driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, SamplerDesc};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let sampler = device.create_sampler(&SamplerDesc::new())?;
    /// # drop(sampler);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, on a device of the type [`DeviceType::Cpu`], and
    /// for a sampler that compares on a device of the type
    /// [`DeviceType::Cuda`]. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the anisotropy is outside the range
    /// from 1 to 16, when a level of detail is negative or not finite, or when
    /// the smallest one is above 1000 or larger than the largest one. Returns
    /// the error that slang-rhi reports for the creation.
    ///
    /// # Platform support
    ///
    /// On CUDA, the sampler has no effect on the values that a shader reads, as
    /// [`ShaderObject::set_sampler`](crate::ShaderObject::set_sampler) states.
    pub fn create_sampler(&self, desc: &SamplerDesc) -> Result<Sampler> {
        let device_type = self.info().device_type();
        error::check_device_type(device_type, Operation::CreateSampler)?;
        desc.check(device_type)?;
        let raw_desc = desc.to_raw();
        let device = self.as_ptr();
        let mut out: *mut ISampler = ptr::null_mut();
        let result = guard::call("IDevice::createSampler", || {
            // SAFETY: `device` is live while `self` lives, `raw_desc` is a
            // live descriptor with every field written, and `out` is a live
            // out-pointer.
            unsafe { IDevice::createSampler(device, &raw const raw_desc, &raw mut out) }
        });
        error::check(Operation::CreateSampler, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the sampler with
        // one reference added for the caller.
        let raw =
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::CreateSampler))?;
        Ok(Sampler {
            raw,
            device: self.clone(),
            kind: desc.kind(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ComparisonFunc, MAX_LEVEL, SamplerDesc, TextureAddressingMode, TextureFilteringMode,
    };
    use crate::ErrorKind;
    use crate::device::DeviceType;
    use crate::error::Operation;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    /// Returns `desc` with an anisotropy that reaches no device.
    fn anisotropic(desc: SamplerDesc, max_anisotropy: u32) -> SamplerDesc {
        // SAFETY: the tests create no sampler.
        unsafe { desc.with_max_anisotropy(max_anisotropy) }
    }

    #[test]
    fn the_value_types_of_samplers_are_send_and_sync() {
        assert_send_sync::<SamplerDesc>();
        assert_send_sync::<TextureFilteringMode>();
        assert_send_sync::<TextureAddressingMode>();
        assert_send_sync::<ComparisonFunc>();
    }

    #[test]
    fn sampler_desc_writes_every_field_with_the_fixed_values() {
        let raw = SamplerDesc::new()
            .with_min_filter(TextureFilteringMode::Linear)
            .with_mip_filter(TextureFilteringMode::Linear)
            .with_address_modes([
                TextureAddressingMode::Wrap,
                TextureAddressingMode::MirrorRepeat,
                TextureAddressingMode::ClampToEdge,
            ])
            .to_raw();
        assert_eq!(raw.structType, slang_rhi_sys::StructType::SamplerDesc);
        assert!(raw.next.is_null());
        assert_eq!(raw.minFilter, slang_rhi_sys::TextureFilteringMode::Linear);
        assert_eq!(raw.magFilter, slang_rhi_sys::TextureFilteringMode::Point);
        assert_eq!(raw.mipFilter, slang_rhi_sys::TextureFilteringMode::Linear);
        assert_eq!(raw.reductionOp, slang_rhi_sys::TextureReductionOp::Average);
        assert_eq!(raw.addressU, slang_rhi_sys::TextureAddressingMode::Wrap);
        assert_eq!(
            raw.addressV,
            slang_rhi_sys::TextureAddressingMode::MirrorRepeat
        );
        assert_eq!(
            raw.addressW,
            slang_rhi_sys::TextureAddressingMode::ClampToEdge
        );
        assert_eq!(raw.mipLODBias.to_bits(), 0.0_f32.to_bits());
        assert_eq!(raw.maxAnisotropy, 1);
        assert_eq!(raw.comparisonFunc, slang_rhi_sys::ComparisonFunc::Never);
        assert_eq!(raw.borderColor.map(f32::to_bits), [0.0_f32.to_bits(); 4]);
        assert_eq!(raw.minLOD.to_bits(), 0.0_f32.to_bits());
        assert_eq!(raw.maxLOD.to_bits(), 1000.0_f32.to_bits());
        assert!(raw.label.is_null());
    }

    #[test]
    fn sampler_desc_writes_the_anisotropy_the_levels_of_detail_and_the_comparison() {
        let raw = anisotropic(SamplerDesc::new(), 16)
            .with_level_range(0.5, 2.25)
            .to_raw();
        assert_eq!(raw.maxAnisotropy, 16);
        assert_eq!(raw.minLOD.to_bits(), 0.5_f32.to_bits());
        assert_eq!(raw.maxLOD.to_bits(), 2.25_f32.to_bits());
        for (func, expected) in [
            (ComparisonFunc::Never, slang_rhi_sys::ComparisonFunc::Never),
            (ComparisonFunc::Less, slang_rhi_sys::ComparisonFunc::Less),
            (ComparisonFunc::Equal, slang_rhi_sys::ComparisonFunc::Equal),
            (
                ComparisonFunc::LessEqual,
                slang_rhi_sys::ComparisonFunc::LessEqual,
            ),
            (
                ComparisonFunc::Greater,
                slang_rhi_sys::ComparisonFunc::Greater,
            ),
            (
                ComparisonFunc::NotEqual,
                slang_rhi_sys::ComparisonFunc::NotEqual,
            ),
            (
                ComparisonFunc::GreaterEqual,
                slang_rhi_sys::ComparisonFunc::GreaterEqual,
            ),
            (
                ComparisonFunc::Always,
                slang_rhi_sys::ComparisonFunc::Always,
            ),
        ] {
            let raw = SamplerDesc::new().with_comparison(func).to_raw();
            assert_eq!(raw.comparisonFunc, expected);
            assert_eq!(
                raw.reductionOp,
                slang_rhi_sys::TextureReductionOp::Comparison
            );
        }
    }

    #[test]
    fn check_refuses_an_anisotropy_or_levels_of_detail_out_of_range_and_a_comparison_on_cuda() {
        let desc = SamplerDesc::new();
        let compares = desc.with_comparison(ComparisonFunc::Less);
        for (desc, device_type) in [
            (desc, DeviceType::Cuda),
            (compares, DeviceType::Vulkan),
            (anisotropic(desc, 16), DeviceType::Vulkan),
            (desc.with_level_range(0.0, 0.0), DeviceType::Vulkan),
            (desc.with_level_range(MAX_LEVEL, 2000.0), DeviceType::Vulkan),
        ] {
            desc.check(device_type).expect("offered");
        }
        for desc in [
            anisotropic(desc, 0),
            anisotropic(desc, 17),
            desc.with_level_range(-1.0, 1.0),
            desc.with_level_range(2.0, 1.0),
            desc.with_level_range(0.0, f32::INFINITY),
            desc.with_level_range(f32::NAN, 1.0),
            desc.with_level_range(0.0, f32::NAN),
        ] {
            let error = desc.check(DeviceType::Vulkan).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{desc:?}");
            assert_eq!(error.operation(), Operation::CreateSampler);
        }
        let above = desc.with_level_range(MAX_LEVEL.next_up(), 2000.0);
        for device_type in [DeviceType::Vulkan, DeviceType::D3d12, DeviceType::Cuda] {
            let error = above.check(device_type).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{device_type:?}");
            assert!(
                error.to_string().contains("must be at most 1000"),
                "{error}"
            );
        }
        let error = compares.check(DeviceType::Cuda).expect_err("refused");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }

    #[test]
    fn a_linear_filter_or_an_anisotropy_asks_for_a_filter_and_a_comparison_for_a_depth() {
        let desc = SamplerDesc::new();
        let linear = TextureFilteringMode::Linear;
        for (desc, expected) in [
            (desc, (false, false)),
            (desc.with_min_filter(linear), (true, false)),
            (desc.with_mag_filter(linear), (true, false)),
            (desc.with_mip_filter(linear), (true, false)),
            (anisotropic(desc, 2), (true, false)),
            (desc.with_comparison(ComparisonFunc::Less), (false, true)),
        ] {
            let kind = desc.kind();
            assert_eq!((kind.linear, kind.compares), expected, "{desc:?}");
        }
    }

    #[test]
    fn the_defaults_are_point_filters_and_clamped_addresses() {
        let raw = SamplerDesc::default().to_raw();
        assert_eq!(raw.minFilter, slang_rhi_sys::TextureFilteringMode::Point);
        assert_eq!(raw.magFilter, slang_rhi_sys::TextureFilteringMode::Point);
        assert_eq!(raw.mipFilter, slang_rhi_sys::TextureFilteringMode::Point);
        for address in [raw.addressU, raw.addressV, raw.addressW] {
            assert_eq!(address, slang_rhi_sys::TextureAddressingMode::ClampToEdge);
        }
    }
}
