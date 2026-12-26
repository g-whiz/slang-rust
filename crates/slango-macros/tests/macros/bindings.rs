mod nested;

use crate::assert_not_impl::assert_not_impl;

pub(crate) mod saxpy {
    slango_macros::shader!("shaders/saxpy.slang");
}

mod link_kernels {
    slango_macros::shader!("shaders/link-kernels.slang");
}

slango_macros::shader!(
    #[cfg(any())]
    mod left_out = "shaders/saxpy.slang"
);

mod left_out {
    pub(super) const NAME: &str = "left_out";
}

assert_not_impl!(saxpy::Saxpy: Send);
assert_not_impl!(saxpy::Saxpy: Sync);
assert_not_impl!(saxpy::Shader: Send);
assert_not_impl!(saxpy::Shader: Sync);
assert_not_impl!(saxpy::SaxpyArgs<'static>: Send);
assert_not_impl!(saxpy::SaxpyArgs<'static>: Sync);

#[test]
fn a_path_resolves_against_the_directory_of_the_rust_file_that_calls_the_macro() {
    assert_eq!(saxpy::Saxpy::THREAD_GROUP_SIZE, [64, 1, 1]);
    assert_eq!(nested::scale::Scale::THREAD_GROUP_SIZE, [16, 2, 1]);
}

#[test]
fn a_module_in_the_input_holds_the_items_and_takes_the_visibility_and_the_attributes() {
    assert_eq!(nested::declared::Saxpy::THREAD_GROUP_SIZE, [64, 1, 1]);
    assert_eq!(left_out::NAME, "left_out");
}

#[test]
fn kernels_with_the_names_of_the_link_methods_compile_and_keep_their_names() {
    use link_kernels::{FromModule, LinkModules, Shader};

    let _: fn(&Shader) -> slango::Result<LinkModules> = Shader::link_modules;
    let _: fn(&Shader) -> slango::Result<FromModule> = Shader::from_module;
    assert_eq!(LinkModules::THREAD_GROUP_SIZE, [4, 2, 1]);
    assert_eq!(FromModule::THREAD_GROUP_SIZE, [8, 1, 1]);
}
