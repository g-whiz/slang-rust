use super::device::{Device, scoped};
use crate::error::{Error, ErrorKind, Result};
use crate::sampler::{AddressMode, CompareFunction, FilterMode, SamplerOptions};

/// The largest level of detail of a sampler without a chosen range, which no
/// texture reaches.
const MAX_LEVEL: f32 = 32.0;

/// A wgpu sampler, which a [`crate::Sampler`] holds.
#[derive(Clone)]
pub(crate) struct Sampler {
    inner: ::wgpu::Sampler,
}

impl Sampler {
    /// Creates the sampler of `options`, whose largest anisotropy is
    /// `max_anisotropy`.
    pub(crate) fn new(
        device: &Device,
        options: &SamplerOptions,
        max_anisotropy: u16,
    ) -> Result<Self> {
        let wgpu_device = device.wgpu_device();
        let (inner, error) = scoped(wgpu_device, || {
            wgpu_device.create_sampler(&descriptor(options, max_anisotropy))
        });
        if let Some(error) = error {
            return Err(Error::new(ErrorKind::Backend, "create a sampler").with_source(error));
        }
        Ok(Self { inner })
    }

    pub(super) fn wgpu_sampler(&self) -> &::wgpu::Sampler {
        &self.inner
    }
}

fn filter_to_wgpu(filter: FilterMode) -> ::wgpu::FilterMode {
    match filter {
        FilterMode::Nearest => ::wgpu::FilterMode::Nearest,
        FilterMode::Linear => ::wgpu::FilterMode::Linear,
    }
}

fn mip_filter_to_wgpu(filter: FilterMode) -> ::wgpu::MipmapFilterMode {
    match filter {
        FilterMode::Nearest => ::wgpu::MipmapFilterMode::Nearest,
        FilterMode::Linear => ::wgpu::MipmapFilterMode::Linear,
    }
}

fn compare_to_wgpu(compare: CompareFunction) -> ::wgpu::CompareFunction {
    match compare {
        CompareFunction::Never => ::wgpu::CompareFunction::Never,
        CompareFunction::Less => ::wgpu::CompareFunction::Less,
        CompareFunction::Equal => ::wgpu::CompareFunction::Equal,
        CompareFunction::LessEqual => ::wgpu::CompareFunction::LessEqual,
        CompareFunction::Greater => ::wgpu::CompareFunction::Greater,
        CompareFunction::NotEqual => ::wgpu::CompareFunction::NotEqual,
        CompareFunction::GreaterEqual => ::wgpu::CompareFunction::GreaterEqual,
        CompareFunction::Always => ::wgpu::CompareFunction::Always,
    }
}

fn address_mode_to_wgpu(mode: AddressMode) -> ::wgpu::AddressMode {
    match mode {
        AddressMode::ClampToEdge => ::wgpu::AddressMode::ClampToEdge,
        AddressMode::Repeat => ::wgpu::AddressMode::Repeat,
        AddressMode::MirrorRepeat => ::wgpu::AddressMode::MirrorRepeat,
    }
}

fn descriptor(options: &SamplerOptions, max_anisotropy: u16) -> ::wgpu::SamplerDescriptor<'static> {
    let address_mode = address_mode_to_wgpu(options.address_mode);
    let filter = filter_to_wgpu(options.filter);
    let [min_level, max_level] = options.level_range().unwrap_or([0.0, MAX_LEVEL]);
    ::wgpu::SamplerDescriptor {
        label: Some("slango sampler"),
        address_mode_u: address_mode,
        address_mode_v: address_mode,
        address_mode_w: address_mode,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: mip_filter_to_wgpu(options.mip_filter),
        lod_min_clamp: min_level,
        lod_max_clamp: max_level,
        compare: options.compare().map(compare_to_wgpu),
        anisotropy_clamp: max_anisotropy,
        ..::wgpu::SamplerDescriptor::default()
    }
}

#[cfg(test)]
mod tests;
