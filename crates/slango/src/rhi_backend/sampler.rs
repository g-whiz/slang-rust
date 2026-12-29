use slang_rhi::{ComparisonFunc, SamplerDesc};

use super::device::Device;
use super::error::{Call, from_rhi};
use crate::error::{Error, ErrorKind, Result};
use crate::sampler::{AddressMode, CompareFunction, FilterMode, SamplerOptions};

const CREATE: &str = "create a sampler";

/// The sampler of slang-rhi that a [`crate::Sampler`] holds.
#[derive(Clone)]
pub(crate) struct Sampler {
    inner: slang_rhi::Sampler,
}

impl Sampler {
    /// Creates the sampler of `options`, whose largest anisotropy is
    /// `max_anisotropy`, with the filters and the address modes written
    /// explicitly, because the defaults of slang-rhi differ from
    /// those of this crate.
    pub(crate) fn new(
        device: &Device,
        options: &SamplerOptions,
        max_anisotropy: u16,
    ) -> Result<Self> {
        if max_anisotropy > 1 {
            return Err(Error::new(ErrorKind::Unsupported, CREATE).with_detail(
                "slang-rhi does not report whether the device offers an anisotropy above 1"
                    .to_owned(),
            ));
        }
        let filter = filter_to_rhi(options.filter);
        let address_mode = address_mode_to_rhi(options.address_mode);
        let mut desc = SamplerDesc::new()
            .with_min_filter(filter)
            .with_mag_filter(filter)
            .with_mip_filter(filter_to_rhi(options.mip_filter))
            .with_address_modes([address_mode; 3]);
        if let Some([min, max]) = options.level_range() {
            desc = desc.with_level_range(min, max);
        }
        if let Some(compare) = options.compare {
            desc = desc.with_comparison(compare_to_rhi(compare));
        }
        let inner = device
            .rhi_device()
            .create_sampler(&desc)
            .map_err(|error| from_rhi(CREATE, Call::CheckedByRhi, error))?;
        Ok(Self { inner })
    }

    pub(super) fn rhi_sampler(&self) -> &slang_rhi::Sampler {
        &self.inner
    }
}

fn filter_to_rhi(filter: FilterMode) -> slang_rhi::TextureFilteringMode {
    match filter {
        FilterMode::Nearest => slang_rhi::TextureFilteringMode::Point,
        FilterMode::Linear => slang_rhi::TextureFilteringMode::Linear,
    }
}

fn compare_to_rhi(compare: CompareFunction) -> ComparisonFunc {
    match compare {
        CompareFunction::Never => ComparisonFunc::Never,
        CompareFunction::Less => ComparisonFunc::Less,
        CompareFunction::Equal => ComparisonFunc::Equal,
        CompareFunction::LessEqual => ComparisonFunc::LessEqual,
        CompareFunction::Greater => ComparisonFunc::Greater,
        CompareFunction::NotEqual => ComparisonFunc::NotEqual,
        CompareFunction::GreaterEqual => ComparisonFunc::GreaterEqual,
        CompareFunction::Always => ComparisonFunc::Always,
    }
}

fn address_mode_to_rhi(mode: AddressMode) -> slang_rhi::TextureAddressingMode {
    match mode {
        AddressMode::ClampToEdge => slang_rhi::TextureAddressingMode::ClampToEdge,
        AddressMode::Repeat => slang_rhi::TextureAddressingMode::Wrap,
        AddressMode::MirrorRepeat => slang_rhi::TextureAddressingMode::MirrorRepeat,
    }
}

#[cfg(test)]
mod tests;
