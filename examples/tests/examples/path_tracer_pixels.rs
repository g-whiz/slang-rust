#[path = "../../src/bin/path-tracer/pixels.rs"]
mod pixels;

use pixels::{srgb8, to_rgba8};

#[test]
fn srgb8_maps_the_ends_of_the_range_to_0_and_255() {
    assert_eq!(srgb8(0.0), 0);
    assert_eq!(srgb8(1.0), 255);
}

#[test]
fn srgb8_clamps_a_value_below_0_and_above_1() {
    assert_eq!(srgb8(-0.5), 0);
    assert_eq!(srgb8(3.0), 255);
}

#[test]
fn srgb8_scales_a_dark_value_by_the_linear_segment() {
    assert_eq!(srgb8(0.001), 3);
    assert_eq!(srgb8(0.003), 10);
}

#[test]
fn srgb8_encodes_one_half_with_the_power_curve_as_188() {
    assert_eq!(srgb8(0.5), 188);
}

#[test]
fn to_rgba8_divides_each_colour_by_its_count_of_samples_with_an_opaque_alpha() {
    let accumulated = [[2.0, 1.0, 0.0, 2.0], [0.0, 0.0, 0.0, 4.0]];
    assert_eq!(to_rgba8(&accumulated), [255, 188, 0, 255, 0, 0, 0, 255]);
}
