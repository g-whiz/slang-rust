use super::{AddressMode, CompareFunction, FilterMode, Sampler, SamplerOptions};
use crate::error::ErrorKind;

#[test]
fn default_options_read_the_nearest_pixel_and_clamp_to_the_edges() {
    let options = SamplerOptions::default();
    assert_eq!(options.filter, FilterMode::Nearest);
    assert_eq!(options.address_mode, AddressMode::ClampToEdge);
    assert_eq!(options.mip_filter, FilterMode::Nearest);
    assert_eq!(options.max_anisotropy, 1);
    assert_eq!(options.level_range(), None);
    assert_eq!(options.compare, None);
    assert_eq!(options.check().expect("the default options are valid"), 1);
}

fn linear() -> SamplerOptions {
    SamplerOptions::default()
        .with_filter(FilterMode::Linear)
        .with_mip_filter(FilterMode::Linear)
}

#[test]
fn options_at_their_bounds_are_accepted_and_kept() {
    let options = linear()
        .with_max_anisotropy(16)
        .with_level_range(0.0, 0.0)
        .with_compare(CompareFunction::GreaterEqual);
    assert_eq!(options.check().expect("the options are valid"), 16);
    assert_eq!(options.level_range(), Some([0.0, 0.0]));
    assert_eq!(options.compare, Some(CompareFunction::GreaterEqual));
    let nearest = SamplerOptions::default();
    for options in [
        nearest.clone().with_max_anisotropy(1),
        nearest.with_level_range(1.5, 1000.0),
    ] {
        options.check().expect("the options are valid");
    }
}

#[test]
fn options_outside_their_bounds_are_invalid_arguments() {
    let nearest = SamplerOptions::default();
    for options in [
        linear().with_max_anisotropy(0),
        linear().with_max_anisotropy(17),
        linear().with_max_anisotropy(65_537),
        nearest.clone().with_max_anisotropy(2),
        nearest
            .clone()
            .with_filter(FilterMode::Linear)
            .with_max_anisotropy(2),
        nearest.clone().with_level_range(-1.0, 1.0),
        nearest.clone().with_level_range(2.0, 1.0),
        nearest.clone().with_level_range(0.0, f32::INFINITY),
        nearest.clone().with_level_range(f32::NAN, 1.0),
        nearest.with_level_range(0.0, f32::NAN),
    ] {
        let error = options.check().expect_err("outside the bounds");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{options:?}");
    }
}

fn assert_clone<T: Clone + 'static>() {}

fn assert_send_sync_clone<T: Send + Sync + Clone + 'static>() {}

#[test]
fn samplers_are_clone_and_their_options_are_send_sync_and_clone() {
    assert_clone::<Sampler>();
    assert_send_sync_clone::<SamplerOptions>();
    assert_send_sync_clone::<FilterMode>();
    assert_send_sync_clone::<AddressMode>();
    assert_send_sync_clone::<CompareFunction>();
}
