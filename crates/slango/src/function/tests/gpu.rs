use slang_compiler::LinkedProgram;

use crate::layout::{self, KernelLayout, Place, UsageSource};
use crate::{Buffer, Device, DeviceOptions, Kernel, Module, backend};

/// Creates the kernel of the backend from `program`, whose first entry point
/// is `entry_point`, a program linked from `modules`.
#[cfg(feature = "wgpu")]
fn create(
    device: &Device,
    _module: &Module,
    program: &LinkedProgram,
    _modules: &[&slang_compiler::Module],
    _entry_point: &slang_compiler::EntryPoint,
    (layout, _places): (&KernelLayout, &[Place]),
) -> backend::Kernel {
    let code = program
        .entry_point_code(0, program.session().target_index(0).expect("the target"))
        .expect("the code")
        .into_value();
    let spirv = code.as_spirv_words().expect("SPIR-V words").to_vec();
    backend::Kernel::create(device.backend(), layout, spirv).expect("the kernel")
}

/// Creates the kernel `entry_point` of the backend from `modules`, which
/// belong to the session of `module`.
#[cfg(feature = "rhi")]
fn create(
    device: &Device,
    module: &Module,
    _program: &LinkedProgram,
    modules: &[&slang_compiler::Module],
    entry_point: &slang_compiler::EntryPoint,
    (layout, places): (&KernelLayout, &[Place]),
) -> backend::Kernel {
    backend::Kernel::create(
        device.backend(),
        module.inner.compile_session(),
        modules,
        entry_point,
        layout,
        places,
    )
    .expect("the kernel")
}

#[test]
fn a_kernel_of_a_second_module_calls_a_function_of_the_loaded_module() {
    let device = Device::new(&DeviceOptions::default()).expect("a device");
    let module = device
        .load_module_from_source(
            "two words",
            "StructuredBuffer<float> offsets;\nfloat shifted(float x) { return x + offsets[0]; }",
        )
        .expect("the module loads");
    let functions = module.inner.functions().expect("the functions");
    let session = functions.module.session();
    let second = session
        .load_module_from_source(
            "second",
            "second.slang",
            r#"
                import "two words";
                RWStructuredBuffer<float> results;

                [shader("compute")]
                [numthreads(1, 1, 1)]
                void apply(uint3 id : SV_DispatchThreadID) { results[id.x] = shifted(float(id.x)); }
            "#,
        )
        .expect("the second module compiles")
        .into_value();
    let entry_point = second.entry_point("apply").expect("the entry point");
    let modules = [functions.module, &second];
    let program = layout::link_program(session, &modules, [&entry_point]).expect("the program");
    let (mut kernels, _) = layout::walk_program(
        &program,
        session.target_index(0).expect("the target"),
        UsageSource::Metadata,
        |_, layout, places| Ok((layout, places)),
        |_, _, _| (),
        None,
    )
    .expect("the walk");
    let (layout, places) = kernels.pop().expect("one kernel");
    let inner = create(
        &device,
        &module,
        &program,
        &modules,
        &entry_point,
        (&layout, &places),
    );
    let offsets = Buffer::from_slice(&device, &[10.0_f32]).expect("the offsets");
    let results = Buffer::<f32>::zeroed(&device, 3).expect("the results");
    Kernel::from_backend(&device, layout, inner)
        .call()
        .bind("offsets", &offsets)
        .bind("results", &results)
        .dispatch([3, 1, 1])
        .expect("the kernel runs");
    assert_eq!(results.read().expect("the results"), [10.0, 11.0, 12.0]);
}
