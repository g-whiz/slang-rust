use super::super::{Kernel, usage_source};
use crate::function::tests::gpu::assert_a_second_module_calls_a_function_of_the_loaded_one;
use crate::{Device, DeviceOptions};

fn assert_a_second_module_calls_a_function_on(device: &Device) {
    assert_a_second_module_calls_a_function_of_the_loaded_one(
        device,
        usage_source(device.backend().device_type()),
        |module, _, (modules, entry_point), (layout, places)| {
            Kernel::create(
                device.backend(),
                module.inner.compile_session(),
                modules,
                entry_point,
                layout,
                places,
            )
            .expect("the kernel")
        },
    );
}

#[test]
fn a_kernel_of_a_second_module_calls_a_function_of_the_loaded_module() {
    let device = Device::new(&DeviceOptions::default()).expect("a device");
    assert_a_second_module_calls_a_function_on(&device);
}

#[cfg(feature = "cpu")]
#[test]
fn a_kernel_of_a_second_module_calls_a_function_of_the_loaded_module_on_the_cpu() {
    let options = DeviceOptions {
        device_type: crate::DeviceType::Cpu,
        ..DeviceOptions::default()
    };
    let device = Device::new(&options).expect("a CPU device");
    assert_a_second_module_calls_a_function_on(&device);
}

/// It skips with one line when the machine has no CUDA adapter, and fails
/// instead when the environment variable `SLANG_RUST_REQUIRE_CUDA` is `1`.
#[cfg(feature = "cuda")]
#[test]
fn a_kernel_of_a_second_module_calls_a_function_of_the_loaded_module_on_cuda() {
    let adapters =
        slang_rhi::adapters(slang_rhi::DeviceType::Cuda).expect("the list of CUDA adapters");
    if adapters.is_empty() {
        let line = "slango CUDA test skipped: rhi_backend::module::tests::gpu::a_kernel_of_a_second_module_calls_a_function_of_the_loaded_module_on_cuda found no CUDA adapter";
        assert!(
            std::env::var_os("SLANG_RUST_REQUIRE_CUDA").is_none_or(|value| value != "1"),
            "{line}, and SLANG_RUST_REQUIRE_CUDA is 1"
        );
        println!("{line}");
        return;
    }
    let options = DeviceOptions {
        device_type: crate::DeviceType::Cuda,
        ..DeviceOptions::default()
    };
    let device = Device::new(&options).expect("a CUDA device");
    assert_a_second_module_calls_a_function_on(&device);
}
