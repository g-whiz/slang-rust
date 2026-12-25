use std::cell::OnceCell;

use slang_compiler::{CompileTarget, GlobalSession, Target};

use super::super::{Direction, FunctionModule, Parameter, Signature, ValueType};
use crate::error::{ErrorKind, Result};
use crate::layout::{self, Messages, Scalar, Source};

/// Looks up `name` in a module of the text `source`.
fn signature(source: &str, name: &str) -> Result<Signature> {
    let module = layout::load_module(
        &GlobalSession::new().expect("a global session"),
        &Source {
            name: "functions",
            path: "functions.slang",
            text: source,
            search_paths: &[],
        },
        Target::new(CompileTarget::Spirv),
        None,
        &Messages::default(),
    )?;
    FunctionModule {
        name: "functions",
        module: &module,
        linked: &OnceCell::new(),
    }
    .signature(name)
}

const FLOAT: ValueType = ValueType::Scalar(Scalar::Float32);

fn array(length: usize, element: ValueType) -> ValueType {
    ValueType::Array {
        length,
        element: Box::new(element),
    }
}

#[test]
fn a_signature_holds_what_a_call_and_a_derivative_need_of_each_parameter() {
    let found = signature(
        r"
            typealias Point = float3;
            [Differentiable]
            float2x3 all(
                float a, in int b, uint c, bool d, Point e, inout int2 f, out int3x4 g,
                float h[3], uint4 i[2][5], no_diff float j, in out float k,
                float l = 1.0)
            {
                g = {};
                return {};
            }
        ",
        "all",
    )
    .expect("every type is supported");
    let expected = [
        ("a", Direction::In, FLOAT),
        ("b", Direction::In, ValueType::Scalar(Scalar::Int32)),
        ("c", Direction::In, ValueType::Scalar(Scalar::Uint32)),
        ("d", Direction::In, ValueType::Scalar(Scalar::Bool)),
        (
            "e",
            Direction::In,
            ValueType::Vector {
                scalar: Scalar::Float32,
                length: 3,
            },
        ),
        (
            "f",
            Direction::InOut,
            ValueType::Vector {
                scalar: Scalar::Int32,
                length: 2,
            },
        ),
        (
            "g",
            Direction::Out,
            ValueType::Matrix {
                scalar: Scalar::Int32,
                rows: 3,
                columns: 4,
            },
        ),
        ("h", Direction::In, array(3, FLOAT)),
        (
            "i",
            Direction::In,
            array(
                2,
                array(
                    5,
                    ValueType::Vector {
                        scalar: Scalar::Uint32,
                        length: 4,
                    },
                ),
            ),
        ),
        ("j", Direction::In, FLOAT),
        ("k", Direction::InOut, FLOAT),
        ("l", Direction::In, FLOAT),
    ]
    .map(|(name, direction, ty)| Parameter {
        name: name.to_owned(),
        direction,
        no_diff: name == "j" || !ty.is_differentiable(),
        ty,
    });
    assert_eq!(
        found,
        Signature {
            name: "all".to_owned(),
            differentiable: true,
            parameters: expected.into(),
            result: Some(ValueType::Matrix {
                scalar: Scalar::Float32,
                rows: 2,
                columns: 3,
            }),
            globals: Vec::new(),
            global_pointer: None,
        }
    );
}

#[test]
fn a_function_without_a_result_or_parameters_has_only_the_globals_of_its_module() {
    let source =
        "StructuredBuffer<float> table;\ncbuffer settings { float scale; }\nvoid nothing() {}";
    let found = signature(source, "nothing").expect("the function is supported");
    assert_eq!(
        found,
        Signature {
            name: "nothing".to_owned(),
            differentiable: false,
            parameters: Vec::new(),
            result: None,
            globals: vec!["table".to_owned(), "settings".to_owned()],
            global_pointer: None,
        }
    );
}

#[test]
fn slang_names_a_parameter_that_the_source_leaves_unnamed() {
    let found = signature("float f(float) { return 1.0; }", "f").expect("the function is found");
    let [parameter] = found.parameters.as_slice() else {
        panic!("the function has one parameter: {found:?}");
    };
    assert_eq!(
        (parameter.name.as_str(), &parameter.ty),
        ("SLANG_anonymous_0", &FLOAT)
    );
}

#[test]
fn a_parameter_or_a_result_of_another_type_is_unsupported() {
    for (source, ty) in [
        ("void f(double x) {}", "double"),
        ("void f(half x) {}", "half"),
        ("void f(bool2 x) {}", "vector<bool,2>"),
        ("void f(float1x4 x) {}", "matrix<float,1,4>"),
        ("void f(float4x1 x) {}", "matrix<float,4,1>"),
        ("void f(vector<float, 8> x) {}", "vector<float,8>"),
        ("void f(bool x[2]) {}", "bool[2]"),
        ("void f(float x[]) {}", "float["),
        ("enum E { A }; void f(E x) {}", "E"),
        ("struct S { float a; }; void f(S x) {}", "S"),
        ("void f(Texture2D x) {}", "Texture2D"),
        ("void f(SamplerState x) {}", "SamplerState"),
        ("void f(StructuredBuffer<float> x) {}", "StructuredBuffer"),
        ("bool f() { return true; }", "bool"),
        ("void f(out bool x) { x = true; }", "bool"),
        ("void f(inout bool x) {}", "bool"),
        ("struct S { float a; }; S f() { return {}; }", "S"),
    ] {
        let error = signature(source, "f").expect_err("the type is not supported");
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{source}");
        assert!(
            error.to_string().contains(&format!("the type `{ty}")),
            "{source}: {error}"
        );
    }
}

#[test]
fn a_declaration_without_a_body_counts_as_one_of_the_function() {
    let error = signature("float f(float x); float f(float x) { return x; }", "f")
        .expect_err("the module declares the function twice");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(error.to_string().contains("2 times"), "{error}");
}

#[test]
fn an_enumeration_an_interface_and_a_nested_type_hold_methods() {
    let source = r"
        enum E { A }
        extension E { static float fixed(float x) { return x; } float of() { return 1.0; } }
        interface I { float of(); }
        struct Outer { struct Inner { static float fixed(float x) { return x; } float of() { return 1.0; } }; };
        namespace space { extension Outer { static float fixed(float x) { return x; } float of() { return 1.0; } } }
    ";
    for name in ["E::fixed", "Outer::Inner::fixed", "Outer::fixed"] {
        if let Err(error) = signature(source, name) {
            panic!("`{name}` is refused: {error}");
        }
    }
    for name in ["E::of", "I::of", "Outer::Inner::of", "Outer::of"] {
        let error = signature(source, name).expect_err("the method needs a value");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{name}");
        assert!(error.to_string().contains("`static`"), "{name}: {error}");
    }
}
