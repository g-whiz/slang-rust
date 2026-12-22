use slang_compiler::{EntryPoint, LinkedProgram};

use crate::layout::{self, KernelLayout, Place, UsageSource};
use crate::{Buffer, Device, Kernel, Module, backend};

/// Checks on `device` that a kernel of a second module calls a function of a
/// loaded module, with the usage of the bindings from `usage`. `create`
/// creates the kernel of the backend from the loaded module, the program
/// linked from both modules with the kernel, the modules with the entry point
/// of the kernel, and its layout with the place of each binding.
pub(crate) fn assert_a_second_module_calls_a_function_of_the_loaded_one(
    device: &Device,
    usage: UsageSource,
    create: impl FnOnce(
        &Module,
        &LinkedProgram,
        (&[&slang_compiler::Module], &EntryPoint),
        (&KernelLayout, &[Place]),
    ) -> backend::Kernel,
) {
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
        usage,
        |_, layout, places| Ok((layout, places)),
        |_, _, _| (),
        None,
    )
    .expect("the walk");
    let (layout, places) = kernels.pop().expect("one kernel");
    let inner = create(
        &module,
        &program,
        (&modules, &entry_point),
        (&layout, &places),
    );
    let offsets = Buffer::from_slice(device, &[10.0_f32]).expect("the offsets");
    let results = Buffer::<f32>::zeroed(device, 3).expect("the results");
    Kernel::from_backend(device, layout, inner)
        .call()
        .bind("offsets", &offsets)
        .bind("results", &results)
        .dispatch([3, 1, 1])
        .expect("the kernel runs");
    assert_eq!(results.read().expect("the results"), [10.0, 11.0, 12.0]);
}
