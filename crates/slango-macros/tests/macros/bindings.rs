mod nested;

use crate::assert_not_impl::assert_not_impl;

pub(crate) mod saxpy {
    slango_macros::shader!("shaders/saxpy.slang");
}

slango_macros::shader!(
    #[cfg(any())]
    mod left_out = "shaders/saxpy.slang"
);

mod left_out {
    pub(super) const NAME: &str = "left_out";
}

mod handles {
    slango_macros::shader!("shaders/handles.slang");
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
fn a_kernel_that_reaches_nothing_through_a_handle_stays_on_the_backend_wgpu() {
    let _: fn(&handles::Shader) -> slango::Result<handles::ClearResults> =
        handles::Shader::clear_results;
    assert_eq!(handles::ClearResults::THREAD_GROUP_SIZE, [4, 1, 1]);
}
