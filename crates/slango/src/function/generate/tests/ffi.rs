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

/// Checks the kernels for `target`, whose format is `format`, or prints the
/// line of a skip when Slang finds no downstream compiler for it.
fn assert_the_kernels_compile_downstream(format: TargetFormat, target: Target) {
    let global = GlobalSession::new().expect("a global session");
    if global.check_target_support(format).is_ok() {
        assert_the_kernels_compile_for(target);
    } else {
        println!("slango test skipped: Slang finds no downstream compiler for {format:?}");
    }
}

#[test]
fn the_kernels_compile_for_ptx() {
    let format = TargetFormat::Ptx;
    assert_the_kernels_compile_downstream(format, Target::new(format));
}

/// A build of Slang from source needs a C++ compiler, so a build with the
/// feature `vendored` always finds one here.
#[test]
fn the_kernels_compile_for_host_callable_code() {
    let format = TargetFormat::HostCallable;
    if cfg!(feature = "vendored") {
        assert_the_kernels_compile_for(Target::new(format));
    } else {
        assert_the_kernels_compile_downstream(format, Target::new(format));
    }
}

#[test]
fn the_kernels_compile_for_dxil() {
    let format = TargetFormat::Dxil;
    assert_the_kernels_compile_downstream(format, Target::new(format).profile("sm_6_0"));
}
