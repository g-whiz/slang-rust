use std::cell::OnceCell;

use slang_compiler::{GlobalSession, Target, TargetFormat};

use super::super::super::FunctionModule;
use super::{EVERY_TYPE, TENSORS, VALUES, every_type, text};
use crate::layout::{self, Source};

/// Compiles the kernels of the function with every type for `target` and
/// generates their code.
fn assert_the_kernels_compile_for(target: Target) {
    let module = layout::load_module(
        &Source {
            name: "two words",
            path: "two words.slang",
            text: EVERY_TYPE,
            search_path: None,
        },
        target,
        None,
    )
    .expect("the module compiles");
    let linked = OnceCell::new();
    let functions = FunctionModule {
        name: "two words",
        module: &module,
        linked: &linked,
    };
    for (number, forms) in [VALUES, TENSORS].iter().enumerate() {
        for result in [false, true] {
            let generated = functions
                .generated(
                    &format!("generated_{number}_{result}"),
                    &text(&every_type(), forms, result),
                )
                .expect("the kernel compiles");
            let code = generated
                .program
                .entry_point_code(0, generated.target)
                .expect("Slang generates the code")
                .into_value();
            assert_ne!(code.as_bytes(), []);
        }
    }
}

#[test]
fn the_kernels_compile_for_spirv() {
    assert_the_kernels_compile_for(Target::new(TargetFormat::Spirv));
}

/// It checks each target whose downstream compiler Slang finds, and names
/// the others on standard output.
#[test]
fn the_kernels_compile_for_the_targets_with_a_downstream_compiler() {
    let global = GlobalSession::new().expect("a global session");
    for (format, target) in [
        (TargetFormat::Ptx, Target::new(TargetFormat::Ptx)),
        (
            TargetFormat::HostCallable,
            Target::new(TargetFormat::HostCallable),
        ),
        (
            TargetFormat::Dxil,
            Target::new(TargetFormat::Dxil).profile("sm_6_0"),
        ),
    ] {
        if global.check_target_support(format).is_ok() {
            assert_the_kernels_compile_for(target);
        } else {
            println!("Slang finds no downstream compiler for {format:?}");
        }
    }
}
