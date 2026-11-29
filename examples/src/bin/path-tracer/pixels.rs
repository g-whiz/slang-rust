//! The mapping of the accumulated samples of `path-tracer` to 8-bit sRGB
//! pixels, which the tests also compile.

/// Maps each accumulated colour, whose fourth component counts its samples,
/// to four bytes of 8-bit sRGB and an opaque alpha.
pub(crate) fn to_rgba8(accumulated: &[[f32; 4]]) -> Vec<u8> {
    accumulated
        .iter()
        .flat_map(|[red, green, blue, samples]| {
            [
                srgb8(red / samples),
                srgb8(green / samples),
                srgb8(blue / samples),
                u8::MAX,
            ]
        })
        .collect()
}

/// Encodes a linear intensity, clamped to the range 0 to 1, as an 8-bit
/// sRGB value.
pub(crate) fn srgb8(linear: f32) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let encoded = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a conversion of a float to u8 saturates, and the value lies from 0 to 255"
    )]
    let byte = (encoded * 255.0).round() as u8;
    byte
}
