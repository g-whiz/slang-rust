mod nested;

use slango::{Batch, Result};

use crate::assert_not_impl::assert_not_impl;

pub(crate) mod saxpy {
    slango_macros::shader!("shaders/saxpy.slang");
}

mod link_kernels {
    slango_macros::shader!("shaders/link-kernels.slang");
}

mod record_kernels {
    slango_macros::shader!("shaders/record-kernels.slang");
}

mod record_rays {
    slango_macros::shader!("shaders/record-rays.slang");
}

mod texture_batches {
    slango_macros::shader!("shaders/texture-batches.slang");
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

/// The type of the methods of `Saxpy` that record into a batch.
type Record = fn(&saxpy::Saxpy, &mut Batch, &saxpy::SaxpyArgs<'_>, [u32; 3]) -> Result<()>;

const _: [Record; 2] = [saxpy::Saxpy::record, saxpy::Saxpy::record_groups];

/// The type of the methods of a kernel with a texture, a sampler, and a
/// read-write texture that record into a batch.
type RecordTextures = fn(
    &texture_batches::Paint,
    &mut Batch,
    &texture_batches::PaintArgs<'_>,
    [u32; 3],
) -> Result<()>;

const _: [RecordTextures; 2] = [
    texture_batches::Paint::record,
    texture_batches::Paint::record_groups,
];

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
    let _: fn(&handles::Shader) -> Result<handles::ClearResults> = handles::Shader::clear_results;
    assert_eq!(handles::ClearResults::THREAD_GROUP_SIZE, [4, 1, 1]);
}

#[test]
fn kernels_with_the_names_of_the_link_methods_compile_and_keep_their_names() {
    use link_kernels::{FromModule, LinkModules, Shader};

    let _: fn(&Shader) -> Result<LinkModules> = Shader::link_modules;
    let _: fn(&Shader) -> Result<FromModule> = Shader::from_module;
    assert_eq!(LinkModules::THREAD_GROUP_SIZE, [4, 2, 1]);
    assert_eq!(FromModule::THREAD_GROUP_SIZE, [8, 1, 1]);
}

#[test]
fn kernels_with_the_names_of_the_methods_of_a_kernel_compile_and_keep_their_names() {
    use record_kernels::{DispatchIndirect, Record, RecordGroups, RecordIndirect, Shader, T};

    let _: fn(&Shader) -> Result<Record> = Shader::record;
    let _: fn(&Shader) -> Result<RecordGroups> = Shader::record_groups;
    let _: fn(&Shader) -> Result<RecordIndirect> = Shader::record_indirect;
    let _: fn(&Shader) -> Result<DispatchIndirect> = Shader::dispatch_indirect;
    let _: fn(&Shader) -> Result<T> = Shader::t;
    assert_eq!(Record::THREAD_GROUP_SIZE, [1, 1, 1]);
    assert_eq!(RecordGroups::THREAD_GROUP_SIZE, [2, 1, 1]);
    assert_eq!(RecordIndirect::THREAD_GROUP_SIZE, [2, 2, 1]);
    assert_eq!(DispatchIndirect::THREAD_GROUP_SIZE, [1, 2, 1]);
    assert_eq!(T::THREAD_GROUP_SIZE, [4, 1, 1]);
}

#[test]
fn a_kernel_named_record_compiles_beside_a_ray_generation_entry_point() {
    let _: fn(&record_rays::Shader) -> Result<record_rays::Record> = record_rays::Shader::record;
    assert_eq!(record_rays::Record::THREAD_GROUP_SIZE, [1, 1, 1]);
}
