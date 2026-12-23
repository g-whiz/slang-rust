use super::super::Kernel;
use crate::function::tests::gpu::assert_a_second_module_calls_a_function_of_the_loaded_one;
use crate::layout::UsageSource;
use crate::{Device, DeviceOptions};

#[test]
fn a_kernel_of_a_second_module_calls_a_function_of_the_loaded_module() {
    let device = Device::new(&DeviceOptions::default()).expect("a device");
    assert_a_second_module_calls_a_function_of_the_loaded_one(
        &device,
        UsageSource::Metadata,
        |_, program, _, (layout, _)| {
            let target = program.session().target_index(0);
            let code = program
                .entry_point_code(0, target.expect("the target"))
                .expect("the code")
                .into_value();
            let spirv = code.as_spirv_words().expect("SPIR-V words").to_vec();
            Kernel::create(device.backend(), layout, spirv).expect("the kernel")
        },
    );
}
