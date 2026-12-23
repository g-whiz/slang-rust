use super::super::{Direction, Parameter, Signature, ValueType};
use super::{
    Given, ParameterArgument, Setting, Storage, View, check_storage, check_types, kernel_arguments,
    parameter_arguments, returned, storage,
};
use crate::call::{self, Bound, Subject};
use crate::error::{Error, ErrorKind};
use crate::layout::Scalar;
use crate::marshal::{Marshalled, Value, marshal, marshal_uints, scalar_type};

type Argument = call::Argument<(), (), (), ()>;

const FLOAT: ValueType = ValueType::Scalar(Scalar::Float32);
const FLOAT3: ValueType = ValueType::Vector {
    scalar: Scalar::Float32,
    length: 3,
};

/// Returns the signature of the function
/// `float f(float3 a, bool b, out float c, inout float3 d)` of a module with
/// the global parameters `table` and `settings`.
fn signature() -> Signature {
    let parameter = |name: &str, direction, ty| Parameter {
        name: name.to_owned(),
        direction,
        ty,
    };
    Signature {
        name: "f".to_owned(),
        parameters: vec![
            parameter("a", Direction::In, FLOAT3),
            parameter("b", Direction::In, ValueType::Scalar(Scalar::Bool)),
            parameter("c", Direction::Out, FLOAT),
            parameter("d", Direction::InOut, FLOAT3),
        ],
        result: Some(FLOAT),
        globals: vec!["table".to_owned(), "settings".to_owned()],
    }
}

fn bound(scalar: Scalar, len: usize, identity: usize) -> Bound<()> {
    Bound {
        handle: (),
        stride: 4,
        element: scalar_type(scalar),
        len,
        on_device: true,
        identity,
    }
}

fn floats(shape: &'static [usize], identity: usize) -> View<'static, ()> {
    View {
        bound: bound(Scalar::Float32, shape.iter().product(), identity),
        shape,
        strides: if shape.is_empty() { &[] } else { &[1] },
        offset: 0,
    }
}

fn tensor(name: &'static str, view: View<'static, ()>) -> Given<'static, (), Argument> {
    Given {
        name,
        setter: "tensor",
        argument: Setting::Tensor(view),
    }
}

fn set(name: &'static str, value: impl Value) -> Given<'static, (), Argument> {
    Given {
        name,
        setter: "set",
        argument: Setting::Shared(Argument::Value(marshal(&value))),
    }
}

fn bind(name: &'static str, identity: usize) -> Given<'static, (), Argument> {
    Given {
        name,
        setter: "bind",
        argument: Setting::Shared(Argument::Buffer(bound(Scalar::Float32, 4, identity))),
    }
}

/// Returns arguments that fit [`signature`].
fn complete() -> Vec<Given<'static, (), Argument>> {
    vec![
        set("a", [1.0_f32, 2.0, 3.0]),
        set("b", true),
        tensor("c", floats(&[], 3)),
        tensor("d", floats(&[3], 4)),
        bind("table", 5),
        set("settings.scale", 2.0_f32),
    ]
}

/// Returns [`complete`] with `given` in place of the argument of its name.
fn replaced(given: Given<'static, (), Argument>) -> Vec<Given<'static, (), Argument>> {
    let mut arguments = complete();
    let slot = arguments
        .iter_mut()
        .find(|argument| argument.name == given.name)
        .expect("an argument of the name");
    *slot = given;
    arguments
}

fn checked(
    given: &[Given<'static, (), Argument>],
    result: Option<&View<'static, ()>>,
) -> crate::Result<()> {
    let signature = signature();
    check_types(&signature, &parameter_arguments(&signature, given)?, result)
}

fn assert_refused(error: &Error, text: &str) {
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(error.to_string(), format!("cannot call a function: {text}"));
}

#[test]
fn complete_arguments_pass_every_check() {
    checked(&complete(), Some(&floats(&[], 6))).expect("the arguments fit");
    checked(&replaced(tensor("a", floats(&[3], 1))), None).expect("a tensor for `a` fits");
}

#[test]
fn a_name_that_is_unknown_missing_or_set_in_two_ways_is_refused() {
    let with = |given| {
        let mut arguments = complete();
        arguments.push(given);
        arguments
    };
    let mut missing = complete();
    missing.remove(1);
    for (arguments, text) in [
        (
            with(set("e", 1.0_f32)),
            "the function `f` has no parameter `e`, and its module has no global parameter at that path",
        ),
        (
            with(tensor("a", floats(&[3], 1))),
            "the call of the function `f` sets the parameter `a` both with `set` and with `tensor`",
        ),
        (missing, "the parameter `b` of the function `f` is not set"),
    ] {
        assert_refused(
            &checked(&arguments, None).expect_err("a name is wrong"),
            text,
        );
    }
}

#[test]
fn an_argument_that_the_direction_of_its_parameter_does_not_take_is_refused() {
    for (given, text) in [
        (
            bind("a", 1),
            "the parameter `a` of the function `f` is an `in` parameter, which takes a plain value or a tensor, and the call binds a buffer to it",
        ),
        (
            set("c", 1.0_f32),
            "the parameter `c` of the function `f` is an `out` parameter, which takes a tensor, and the call sets a value for it",
        ),
        (
            set("d", [1.0_f32; 3]),
            "the parameter `d` of the function `f` is an `inout` parameter, which takes a tensor, and the call sets a value for it",
        ),
        (
            tensor("table", floats(&[4], 1)),
            "`table` is a global parameter of the module of the function `f`, and a tensor goes only to a parameter of the function, so bind the buffer of the tensor",
        ),
    ] {
        assert_refused(
            &checked(&replaced(given), None).expect_err("the kind is wrong"),
            text,
        );
    }
}

#[test]
fn an_argument_of_another_type_shape_or_device_is_refused() {
    let elsewhere = {
        let mut view = floats(&[3], 4);
        view.bound.on_device = false;
        view
    };
    let ints = View {
        bound: bound(Scalar::Int32, 3, 4),
        ..floats(&[3], 4)
    };
    for (given, text) in [
        (
            set("a", [1_i32, 2, 3]),
            "the parameter `a` of the function `f` has the Slang type `float3`, and the value has the Rust type `[i32; 3]`",
        ),
        (
            set("a", [1.0_f32, 2.0]),
            "the parameter `a` of the function `f` has the Slang type `float3`, and the value has the Rust type `[f32; 2]`",
        ),
        (
            tensor("b", floats(&[], 2)),
            "the parameter `b` of the function `f` has the Slang type `bool`, and the tensor has elements of the Rust type `f32`",
        ),
        (
            tensor("d", elsewhere),
            "the tensor for the parameter `d` of the function `f` belongs to another device",
        ),
        (
            tensor("d", ints),
            "the parameter `d` of the function `f` has the Slang type `float3`, and the tensor has elements of the Rust type `i32`",
        ),
        (
            tensor("d", floats(&[5, 3], 4)),
            "the parameter `d` of the function `f` has the Slang type `float3`, which takes a tensor of the shape [3], and the tensor has the shape [5, 3]",
        ),
    ] {
        assert_refused(
            &checked(&replaced(given), None).expect_err("the type is wrong"),
            text,
        );
    }
    assert_refused(
        &checked(&complete(), Some(&floats(&[1], 6))).expect_err("the result has rank 0"),
        "the result of the function `f` has the Slang type `float`, which takes a tensor of the shape [], and the tensor has the shape [1]",
    );
}

#[test]
fn a_function_that_returns_void_has_no_result() {
    let void = Signature {
        result: None,
        ..signature()
    };
    let error = returned(&void).err().expect("no return type");
    assert_refused(
        &error,
        "the function `f` returns `void`, so a call of it has no result",
    );
}

#[test]
fn every_tensor_and_every_global_buffer_is_a_storage_buffer_of_the_kernel() {
    let signature = signature();
    let given = complete();
    let arguments = parameter_arguments(&signature, &given).expect("the arguments fit");
    let table = Argument::Buffer(bound(Scalar::Float32, 4, 5));
    let scale = Argument::Value(marshal(&2.0_f32));
    let result = floats(&[], 6);
    let buffers = storage(
        &signature,
        &arguments,
        Some(&result),
        &[("table", &table), ("settings.scale", &scale)],
    );
    let found: Vec<_> = buffers
        .iter()
        .map(|buffer| {
            (
                buffer.what.as_str(),
                buffer.size,
                buffer.identity,
                buffer.written,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("the parameter `c`", Some(4), 3, true),
            ("the parameter `d`", Some(12), 4, true),
            ("the result", Some(4), 6, true),
            ("the global parameter `table`", Some(16), 5, false),
        ]
    );
}

#[test]
fn storage_buffers_over_a_limit_of_the_device_or_written_twice_are_refused() {
    let buffer = |what: &str, size, identity, written| Storage {
        what: what.to_owned(),
        size,
        identity,
        written,
    };
    let read = [
        buffer("`a`", Some(16), 1, false),
        buffer("`b`", Some(8), 1, false),
    ];
    let shared = [read[0].clone(), buffer("`b`", Some(8), 1, true)];
    let overflowing = [read[0].clone(), buffer("`b`", None, 2, false)];
    let check = |buffers: &[Storage], count, size| {
        check_storage(Subject::Function("f"), buffers, count, size)
    };
    check(&read, 2, 16).expect("two reads of one buffer within the limits");
    for (buffers, count, size, text) in [
        (
            &read,
            1,
            16,
            "the call of the function `f` binds 2 storage buffers, one for each tensor and each buffer of a global parameter, and the device allows 1",
        ),
        (
            &read,
            2,
            15,
            "the buffer for `a` of the function `f` has 16 bytes, and the device can bind at most 15 bytes",
        ),
        (
            &overflowing,
            2,
            u64::MAX,
            "the buffer for `b` of the function `f` has too many bytes, and the device can bind at most 18446744073709551615 bytes",
        ),
        (
            &shared,
            2,
            16,
            "one buffer is given for `a` and for `b` of the function `f`, and the call writes it, so give separate buffers",
        ),
    ] {
        assert_refused(
            &check(buffers, count, size).expect_err("the buffers do not fit"),
            text,
        );
    }
}

#[test]
fn a_kernel_gets_the_values_the_offsets_the_strides_and_the_buffers_by_path() {
    let matrix = View {
        bound: bound(Scalar::Float32, 8, 1),
        shape: &[2, 3],
        strides: &[3, 1],
        offset: 2,
    };
    let result = floats(&[], 6);
    let yes = marshal(&true);
    let arguments = [
        ParameterArgument::Value(&yes),
        ParameterArgument::Tensor(&matrix),
    ];
    let uint = |value: u32| Argument::Value(marshal(&value));
    let expected = [
        ("slango_arguments.count", uint(1)),
        ("slango_arguments.row", uint(64)),
        (
            "slango_arguments.a0",
            Argument::Value(Marshalled {
                ty: scalar_type(Scalar::Uint32),
                scalars: vec![[1, 0, 0, 0]],
            }),
        ),
        ("slango_arguments.a1_offset", uint(2)),
        (
            "slango_arguments.a1_strides",
            Argument::Value(marshal_uints(&[3, 1])),
        ),
        ("slango_a1", Argument::Buffer(matrix.bound.clone())),
        ("slango_arguments.r_offset", uint(0)),
        ("slango_r", Argument::Buffer(result.bound.clone())),
    ]
    .map(|(path, argument)| (path.to_owned(), argument));
    let found: Vec<(String, Argument)> =
        kernel_arguments(Subject::Function("f"), &arguments, Some(&result))
            .expect("every number fits");
    assert_eq!(found, expected);
}

#[test]
fn an_offset_past_the_range_of_uint_is_refused() {
    let view = View {
        offset: 0x1_0000_0000,
        ..floats(&[], 1)
    };
    let found: crate::Result<Vec<(String, Argument)>> = kernel_arguments(
        Subject::Function("f"),
        &[ParameterArgument::Tensor(&view)],
        None,
    );
    assert_refused(
        &found.expect_err("the offset does not fit"),
        "a tensor of the function `f` has the offset or stride 4294967296, which a kernel cannot index with",
    );
}
