use slang_compiler::GlobalSession;

use super::super::{Call, from_rhi};
use crate::error::ErrorKind;

/// Returns the error of kind `InvalidArgument` with which slang-rhi refuses
/// a directory of the OptiX headers for a device of the platform's graphics
/// API, before it opens any device.
fn refused_option() -> slang_rhi::Error {
    let mut options =
        slang_rhi::DeviceOptions::new(GlobalSession::new().expect("a global session of Slang"));
    options
        .device_type(if cfg!(target_os = "windows") {
            slang_rhi::DeviceType::D3d12
        } else {
            slang_rhi::DeviceType::Vulkan
        })
        .optix_include_dir("/tmp/optix/include");
    let Err(error) = slang_rhi::Device::new(&options) else {
        panic!("only a CUDA device takes the OptiX headers");
    };
    assert_eq!(error.kind(), slang_rhi::ErrorKind::InvalidArgument);
    error
}

#[test]
fn an_option_that_slang_rhi_refuses_when_it_creates_the_device_is_an_invalid_argument() {
    let error = from_rhi("request a device", Call::NewDevice, refused_option());
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(std::error::Error::source(&error).is_some());
}

#[test]
fn an_invalid_argument_of_slang_rhi_in_any_other_call_is_a_failure_of_the_backend() {
    let error = from_rhi("call a kernel", Call::Other, refused_option());
    assert_eq!(error.kind(), ErrorKind::Backend);
}
