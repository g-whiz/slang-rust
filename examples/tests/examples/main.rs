//! The integration tests of the examples, which run each example binary.

#[cfg(all(test, feature = "rhi"))]
#[path = "../../../crates/slango-macros/tests/macros/assert_not_impl.rs"]
mod assert_not_impl;
#[cfg(all(test, feature = "wgpu"))]
mod colour_format;
#[cfg(test)]
mod common;
#[cfg(test)]
mod ffi;
#[cfg(test)]
mod fit_function_checks;
#[cfg(test)]
#[path = "../../src/shared/frames.rs"]
#[cfg_attr(
    not(feature = "wgpu"),
    expect(
        dead_code,
        reason = "only the tests of the windowed examples, which build with wgpu alone, read the usage text of the shared options"
    )
)]
mod frames;
#[cfg(test)]
mod gpu;
#[cfg(test)]
mod path_tracer_pixels;
#[cfg(test)]
mod redraw_retry;
#[cfg(test)]
mod unattended;
#[cfg(test)]
#[path = "../../src/shared/watched.rs"]
mod watched;
