//! The integration tests of `slango`, which use its public API and, to build
//! devices of their own, wgpu, and which test the logic of its build script.

#[cfg(test)]
mod build_script;
#[cfg(test)]
mod common;
mod gpu;
