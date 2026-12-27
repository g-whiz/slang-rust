//! The integration tests of `slang-rhi`, which use its public API on an
//! adapter of the graphics API of the platform, Vulkan on Linux and
//! Direct3D 12 on Windows, and, with the features of the crate, on the CPU
//! and CUDA device types.

#[cfg(test)]
mod common;
#[cfg(test)]
mod ffi;
mod gpu;
