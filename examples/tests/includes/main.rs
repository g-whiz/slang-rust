//! A program that calls `slango_macros::shader!` on a Slang file that
//! includes files. It does not compile with the feature `rhi`, and the test
//! `ffi::included_files` of the test binary `examples` builds it to check the
//! errors. No other command builds this target.

mod includes {
    slango_macros::shader!("../../../crates/slango-macros/tests/macros/shaders/includes.slang");
}

fn main() {}
