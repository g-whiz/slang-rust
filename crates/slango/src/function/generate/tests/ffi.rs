use std::cell::OnceCell;
use std::iter;

use slang_compiler::{CompileTarget, CompilerOptions, GlobalSession, Target, Toggle};

use super::super::super::{Direction, FunctionModule, Generated, Signature};
use super::{
    EVERY_TYPE, GROUPSHARED_SIZE, derivative, differentiated, every_type, leads, tensors, text,
    values,
};
use crate::layout::{self, Messages, Source};

/// Compiles the kernels of the function with every type and of its
/// derivative for `target`, whose code has groupshared memory when
/// `has_groupshared` is set, and generates their code.
fn assert_the_kernels_compile_for(target: Target, has_groupshared: bool) {
    let global = GlobalSession::new().expect("a global session");
    let module = layout::load_module(
        &global,
        &Source {
            name: "two words",
            path: "two words.slang",
            text: EVERY_TYPE,
            search_paths: &[],
        },
        target,
        None,
        &Messages::default(),
    )
    .expect("the module compiles");
    let linked = OnceCell::new();
    let signature = FunctionModule {
        name: "two words",
        module: &module,
        linked: &linked,
    }
    .signature("space::every")
    .expect("the function has a signature");
    let facts = |signature: &Signature| -> Vec<(Direction, bool)> {
        let parameters = signature.parameters.iter();
        parameters
            .map(|parameter| (parameter.direction, parameter.is_differentiable()))
            .collect()
    };
    assert_eq!(facts(&signature), facts(&every_type()));
    let broadcast = leads(&[2, 0]);
    let calls = [
        (values(&super::tensor()), 0),
        (tensors(&super::tensor()), 0),
        (tensors(&broadcast), 3),
    ];
    for (number, (forms, rank)) in calls.iter().enumerate() {
        let backward = differentiated(forms.clone());
        let sizes = if has_groupshared {
            vec![Some(GROUPSHARED_SIZE), Some(0)]
        } else {
            vec![None]
        };
        for result in [false, true] {
            let primal = text(&every_type(), forms, *rank, result);
            let derivatives = sizes
                .iter()
                .map(|&size| derivative(&every_type(), &backward, *rank, result, size));
            for (form, text) in iter::once(primal).chain(derivatives).enumerate() {
                let name = format!("generated_{number}_{result}_{form}");
                let generated = Generated::new(&module, &name, &text).expect("the kernel compiles");
                let code = generated
                    .program
                    .entry_point_code(0, generated.target)
                    .expect("Slang generates the code")
                    .into_value();
                assert_ne!(code.as_bytes(), []);
            }
        }
    }
}

#[test]
fn the_kernels_compile_for_spirv() {
    assert_the_kernels_compile_for(Target::new(CompileTarget::Spirv), true);
}

#[test]
fn the_kernels_compile_for_spirv_through_glsl() {
    let options = CompilerOptions::new().emit_spirv_directly(Toggle::Off);
    assert_the_kernels_compile_for(Target::new(CompileTarget::Spirv).options(options), true);
}

/// Checks the kernels for `target`, whose format is `format`, or prints the
/// line of a skip when Slang finds no downstream compiler for it.
fn assert_the_kernels_compile_downstream(format: CompileTarget, target: Target) {
    let global = GlobalSession::new().expect("a global session");
    if global.check_target_support(format).is_ok() {
        assert_the_kernels_compile_for(target, format != CompileTarget::ShaderHostCallable);
    } else {
        println!("slango test skipped: Slang finds no downstream compiler for {format:?}");
    }
}

#[test]
fn the_kernels_compile_for_ptx() {
    let format = CompileTarget::Ptx;
    assert_the_kernels_compile_downstream(format, Target::new(format));
}

/// A build of Slang from source needs a C++ compiler, so a build with the
/// feature `vendored` always finds one here.
#[test]
fn the_kernels_compile_for_host_callable_code() {
    let format = CompileTarget::ShaderHostCallable;
    if cfg!(feature = "vendored") {
        assert_the_kernels_compile_for(Target::new(format), false);
    } else {
        assert_the_kernels_compile_downstream(format, Target::new(format));
    }
}

#[test]
fn the_kernels_compile_for_dxil() {
    let format = CompileTarget::Dxil;
    assert_the_kernels_compile_downstream(format, Target::new(format).profile("sm_6_0"));
}
