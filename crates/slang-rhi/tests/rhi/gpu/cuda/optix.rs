//! The tests of a CUDA device with the OptiX headers, whose directory
//! `SLANG_RUST_OPTIX_INCLUDE_DIR` names.

use std::path::Path;

use super::{BACKEND, SCALE};
use crate::common::{
    compiled, cuda_device_with, float_buffer, link_entry, optix_include_dir, read, run, set_buffer,
};

#[test]
fn a_cuda_device_with_the_optix_headers_compiles_as_its_compile_session_does() {
    let dir = optix_include_dir();
    let Some((device, messages)) = cuda_device_with(
        "gpu::cuda::optix::a_cuda_device_with_the_optix_headers_compiles_as_its_compile_session_does",
        |options| {
            options.optix_include_dir(&dir);
        },
    ) else {
        return;
    };
    let compile_session = device
        .create_slang_session(std::iter::empty::<&Path>())
        .expect("the crate creates a compile session");
    for (name, source) in [("scale", SCALE), ("backend", BACKEND)] {
        let of_device = compiled(device.slang_session(), name, source, "computeMain");
        let of_compile = compiled(compile_session.session(), name, source, "computeMain");
        assert_eq!(of_device.0, of_compile.0, "the layouts of {name} differ");
        assert_eq!(of_device.1, of_compile.1, "the code of {name} differs");
    }
    let linked = link_entry(compile_session.session(), "marker", BACKEND, "computeMain");
    let program = compile_session
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_compute_pipeline(&program)
        .expect("slang-rhi creates the compute pipeline");
    let values = float_buffer(&device, &[0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [1.0]);
    assert_eq!(messages.errors(), []);
}
