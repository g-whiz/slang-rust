use super::{MAX_LEVEL, compare_to_wgpu, descriptor};
use crate::sampler::{AddressMode, CompareFunction, FilterMode, SamplerOptions};

#[test]
fn the_filter_applies_to_magnification_and_minification() {
    for (filter, expected) in [
        (FilterMode::Nearest, wgpu::FilterMode::Nearest),
        (FilterMode::Linear, wgpu::FilterMode::Linear),
    ] {
        let descriptor = descriptor(&SamplerOptions::default().with_filter(filter), 1);
        assert_eq!(descriptor.mag_filter, expected);
        assert_eq!(descriptor.min_filter, expected);
    }
}

#[test]
fn the_address_mode_applies_to_every_axis() {
    for (mode, expected) in [
        (AddressMode::ClampToEdge, wgpu::AddressMode::ClampToEdge),
        (AddressMode::Repeat, wgpu::AddressMode::Repeat),
        (AddressMode::MirrorRepeat, wgpu::AddressMode::MirrorRepeat),
    ] {
        let descriptor = descriptor(&SamplerOptions::default().with_address_mode(mode), 1);
        assert_eq!(descriptor.address_mode_u, expected);
        assert_eq!(descriptor.address_mode_v, expected);
        assert_eq!(descriptor.address_mode_w, expected);
    }
}

#[test]
fn a_sampler_is_neither_a_comparison_nor_an_anisotropic_sampler() {
    let descriptor = descriptor(&SamplerOptions::default(), 1);
    assert_eq!(descriptor.compare, None);
    assert_eq!(descriptor.anisotropy_clamp, 1);
    assert_eq!(descriptor.border_color, None);
    assert_eq!(descriptor.mipmap_filter, wgpu::MipmapFilterMode::Nearest);
}

#[test]
fn a_descriptor_has_the_mip_filter_the_anisotropy_and_the_comparison_of_its_options() {
    let descriptor = descriptor(
        &SamplerOptions::default()
            .with_filter(FilterMode::Linear)
            .with_mip_filter(FilterMode::Linear)
            .with_compare(CompareFunction::LessEqual),
        16,
    );
    assert_eq!(descriptor.mipmap_filter, wgpu::MipmapFilterMode::Linear);
    assert_eq!(descriptor.anisotropy_clamp, 16);
    assert_eq!(descriptor.compare, Some(wgpu::CompareFunction::LessEqual));
}

#[test]
fn a_descriptor_has_the_range_of_levels_of_its_options_or_every_level() {
    let limits = |options: &SamplerOptions| {
        let descriptor = descriptor(options, 1);
        [descriptor.lod_min_clamp, descriptor.lod_max_clamp].map(f32::to_bits)
    };
    let options = SamplerOptions::default();
    assert_eq!(limits(&options), [0.0, MAX_LEVEL].map(f32::to_bits));
    assert_eq!(
        limits(&options.with_level_range(1.0, 2.5)),
        [1.0_f32, 2.5].map(f32::to_bits)
    );
}

#[test]
fn each_comparison_maps_to_the_function_of_the_same_name() {
    for (compare, expected) in [
        (CompareFunction::Never, wgpu::CompareFunction::Never),
        (CompareFunction::Less, wgpu::CompareFunction::Less),
        (CompareFunction::Equal, wgpu::CompareFunction::Equal),
        (CompareFunction::LessEqual, wgpu::CompareFunction::LessEqual),
        (CompareFunction::Greater, wgpu::CompareFunction::Greater),
        (CompareFunction::NotEqual, wgpu::CompareFunction::NotEqual),
        (
            CompareFunction::GreaterEqual,
            wgpu::CompareFunction::GreaterEqual,
        ),
        (CompareFunction::Always, wgpu::CompareFunction::Always),
    ] {
        assert_eq!(compare_to_wgpu(compare), expected);
    }
}
