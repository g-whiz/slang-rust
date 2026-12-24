use super::super::generate::{Form, Parts};
use super::super::{Direction, Mode, Parameter, Signature, ValueType};
use super::{
    Given, Map, ParameterArgument, Place, Setting, Shaped, Storage, View, check_arguments,
    check_limits, check_written_once, kernel_arguments, parameter_arguments, returned, storage,
};
use crate::call::{self, Bound, Subject};
use crate::error::{Error, ErrorKind};
use crate::layout::Scalar;
use crate::marshal::{self, Marshalled, Value, marshal, scalar_type};
use crate::tensor::Strided;

type Argument = call::Argument<(), (), (), (), ()>;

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
        no_diff: false,
        ty,
    };
    Signature {
        name: "f".to_owned(),
        differentiable: true,
        parameters: vec![
            parameter("a", Direction::In, FLOAT3),
            parameter("b", Direction::In, ValueType::Scalar(Scalar::Bool)),
            parameter("c", Direction::Out, FLOAT),
            parameter("d", Direction::InOut, FLOAT3),
        ],
        result: Some(FLOAT),
        globals: vec!["table".to_owned(), "settings".to_owned()],
        global_pointer: None,
    }
}

fn bound(scalar: Scalar, len: usize, identity: usize) -> Bound<()> {
    Bound {
        handle: (),
        stride: 4,
        element: scalar_type(scalar),
        len,
        size: 4 * u64::try_from(len).expect("the length fits"),
        on_device: true,
        identity,
    }
}

fn floats(shape: &[usize], identity: usize) -> View<()> {
    View {
        bound: bound(Scalar::Float32, shape.iter().product(), identity),
        strided: Strided::whole(shape).expect("a valid shape"),
        gradient: None,
    }
}

/// Returns [`floats`] with a gradient in a buffer with the number
/// `10 * identity`.
fn with_gradient(shape: &[usize], identity: usize) -> View<()> {
    View {
        gradient: Some(Box::new(floats(shape, 10 * identity))),
        ..floats(shape, identity)
    }
}

fn tensor(name: &'static str, view: View<()>) -> Given<'static, (), Argument> {
    Given {
        name,
        argument: Setting::Tensor(view),
    }
}

fn set(name: &'static str, value: impl Value) -> Given<'static, (), Argument> {
    Given {
        name,
        argument: Setting::Shared(Argument::Value(marshal(&value))),
    }
}

fn bind(name: &'static str, identity: usize) -> Given<'static, (), Argument> {
    Given {
        name,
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
    result: Option<&View<()>>,
) -> crate::Result<Shaped> {
    mapped(given, &[], result)
}

fn mapped(
    given: &[Given<'static, (), Argument>],
    maps: &[Map<'static>],
    result: Option<&View<()>>,
) -> crate::Result<Shaped> {
    let signature = signature();
    let arguments = parameter_arguments(&signature, given, maps, Mode::Primal)?;
    check_arguments(&signature, &arguments, Mode::Primal, result, [100; 3])
}

/// Checks a call of the derivative of the function of `signature` with the
/// cotangent `cotangent`.
fn derived(
    signature: &Signature,
    given: &[Given<'static, (), Argument>],
    cotangent: Option<&View<()>>,
) -> crate::Result<Shaped> {
    let arguments = parameter_arguments(signature, given, &[], Mode::Backward)?;
    check_arguments(signature, &arguments, Mode::Backward, cotangent, [100; 3])
}

fn map(name: &'static str, dims: &[usize]) -> Map<'static> {
    Map {
        name,
        dims: dims.to_vec(),
    }
}

/// Returns [`complete`] with tensors for a call of the shape `[2, 5]`, where
/// that of `d` is transposed.
fn broadcast() -> Vec<Given<'static, (), Argument>> {
    let mut arguments = complete();
    arguments[0] = tensor("a", floats(&[2, 1, 3], 1));
    arguments[2] = tensor("c", floats(&[2, 5], 3));
    arguments[3] = tensor("d", floats(&[5, 2, 3], 4));
    arguments
}

/// Returns the form of a tensor whose leading dimensions are the dimensions
/// `leading` of the call.
fn leads(leading: &[usize], gradient: bool) -> Form {
    Form::Tensor {
        leading: leading.to_vec(),
        gradient,
    }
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
fn the_shape_of_a_call_combines_the_leading_dimensions_and_the_mappings() {
    let result = floats(&[2, 5], 6);
    let shaped = mapped(&broadcast(), &[map("d", &[1, 0])], Some(&result)).expect("a call");
    assert_eq!(shaped.sizes, [2, 5]);
    assert_eq!(
        shaped.forms,
        [
            leads(&[0, 1], false),
            Form::Value,
            leads(&[0, 1], false),
            leads(&[1, 0], false),
        ]
    );
    assert_eq!((shaped.grid.count, shaped.grid.groups), (10, [1, 1, 1]));
}

#[test]
fn a_mapping_of_a_parameter_without_a_tensor_is_refused() {
    for (name, text) in [
        (
            "b",
            "the call of the function `f` maps the dimensions of `b`, which has no tensor",
        ),
        (
            "table",
            "the call of the function `f` maps the dimensions of `table`, which has no tensor",
        ),
        (
            "e",
            "the function `f` has no parameter `e`, and its module has no global parameter at that path",
        ),
    ] {
        let error = mapped(&complete(), &[map(name, &[])], None).expect_err("no tensor");
        assert_refused(&error, text);
    }
}

#[test]
fn a_tensor_whose_shape_does_not_fit_the_call_is_refused() {
    let with = |given: Given<'static, (), Argument>| {
        let mut arguments = broadcast();
        arguments.retain(|argument| argument.name != given.name);
        arguments.push(given);
        arguments
    };
    let transposed = || vec![map("d", &[1, 0])];
    for (arguments, maps, text) in [
        (
            broadcast(),
            Vec::new(),
            "the dimension 0 of the call of the function `f` has the size 2 in the tensor for the parameter `a` and the size 5 in the tensor for the parameter `d`, and only a size of 1 stretches",
        ),
        (
            with(tensor("c", floats(&[5], 3))),
            transposed(),
            "the call of the function `f` has the shape [2, 5] and writes the parameter `c` for each element, and the tensor of the shape [5] has no separate place for each",
        ),
    ] {
        assert_refused(
            &mapped(&arguments, &maps, None).expect_err("the shapes do not fit"),
            text,
        );
    }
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
            tensor("d", floats(&[5, 4], 4)),
            "the parameter `d` of the function `f` has the Slang type `float3`, which takes a tensor whose last dimensions are [3], and the tensor has the shape [5, 4]",
        ),
    ] {
        assert_refused(
            &checked(&replaced(given), None).expect_err("the type is wrong"),
            text,
        );
    }
    assert_refused(
        &checked(&complete(), Some(&floats(&[1], 6))).expect_err("the result has rank 0"),
        "the result of the function `f` has the Slang type `float`, which takes a tensor of the shape [] in this call, and the tensor has the shape [1]",
    );
}

#[test]
fn a_wrong_type_is_reported_before_a_wrong_shape_of_an_earlier_parameter() {
    let mut arguments = replaced(tensor("a", floats(&[5, 4], 1)));
    arguments[3] = tensor(
        "d",
        View {
            bound: bound(Scalar::Int32, 3, 4),
            ..floats(&[3], 4)
        },
    );
    assert_refused(
        &checked(&arguments, None).expect_err("both tensors are wrong"),
        "the parameter `d` of the function `f` has the Slang type `float3`, and the tensor has elements of the Rust type `i32`",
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
    let arguments =
        parameter_arguments(&signature, &given, &[], Mode::Primal).expect("the arguments fit");
    let table = Argument::Buffer(bound(Scalar::Float32, 4, 5));
    let scale = Argument::Value(marshal(&2.0_f32));
    let result = floats(&[], 6);
    let buffers = storage(
        &signature,
        &arguments,
        Mode::Primal,
        Some(&result),
        &[("table", &table), ("settings.scale", &scale)],
    );
    let buffer = |place, size, identity, written| Storage {
        place,
        size,
        identity,
        written,
    };
    assert_eq!(
        buffers,
        [
            buffer(Place::Parameter("c"), 4, 3, true),
            buffer(Place::Parameter("d"), 12, 4, true),
            buffer(Place::Result, 4, 6, true),
            buffer(Place::Global("table"), 16, 5, false),
        ]
    );
}

/// Returns arguments of a derivative of the function of [`signature`] for a
/// call of the shape `[2]` in which only the tensor for `a` and that for `d`
/// have a gradient.
fn derivable() -> Vec<Given<'static, (), Argument>> {
    vec![
        tensor("a", with_gradient(&[3], 1)),
        set("b", true),
        tensor("c", floats(&[2], 3)),
        tensor("d", with_gradient(&[2, 3], 4)),
    ]
}

#[test]
fn a_derivative_uses_the_gradients_and_no_out_tensor_without_one() {
    let signature = signature();
    let mut given = derivable();
    let shaped = derived(&signature, &given, None).expect("a call");
    assert_eq!(shaped.sizes, [2]);
    let forms = |c| [leads(&[], true), Form::Value, c, leads(&[0], true)];
    assert_eq!(shaped.forms, forms(Form::Absent));

    let arguments =
        parameter_arguments(&signature, &given, &[], Mode::Backward).expect("the arguments fit");
    let globals: [(&str, &Argument); 0] = [];
    let cotangent = floats(&[], 6);
    let buffer = |place, size, identity, written| Storage {
        place,
        size,
        identity,
        written,
    };
    assert_eq!(
        storage(
            &signature,
            &arguments,
            Mode::Backward,
            Some(&cotangent),
            &globals
        ),
        [
            buffer(Place::Parameter("a"), 12, 1, false),
            buffer(Place::Gradient("a"), 12, 10, true),
            buffer(Place::Parameter("d"), 24, 4, false),
            buffer(Place::Gradient("d"), 24, 40, true),
            buffer(Place::Cotangent, 4, 6, false),
        ]
    );
    let buffers: Vec<(String, Argument)> =
        kernel_arguments(&signature, &arguments, Some(&cotangent), &shaped);
    let bound_as = |path: &str| {
        buffers
            .iter()
            .find(|(name, _)| name == path)
            .map(|(_, argument)| argument.clone())
    };
    let added = bound(Scalar::Uint32, 3, 10);
    assert_eq!(bound_as("slango_g0"), Some(Argument::Buffer(added)));
    let replaced = bound(Scalar::Float32, 6, 40);
    assert_eq!(bound_as("slango_g3"), Some(Argument::Buffer(replaced)));

    given.remove(2);
    let shaped = derived(&signature, &given, None).expect("`c` may be left out");
    assert_eq!(shaped.forms, forms(Form::Absent));
    given.push(tensor("c", with_gradient(&[2], 3)));
    let shaped = derived(&signature, &given, None).expect("`c` has a cotangent");
    assert_eq!(shaped.forms, forms(leads(&[0], true)));

    given[2] = tensor("d", floats(&[2, 3], 4));
    let shaped = derived(&signature, &given, None).expect("`d` needs no gradient");
    let [a, b, c, _] = forms(leads(&[0], true));
    assert_eq!(shaped.forms, [a, b, c, leads(&[0], false)]);
}

#[test]
fn a_cotangent_stretches_to_the_call_and_does_not_shape_it() {
    let signature = signature();
    let given = derivable();
    for shape in [&[][..], &[1], &[2]] {
        let shaped = derived(&signature, &given, Some(&floats(shape, 6))).expect("a cotangent");
        assert_eq!(shaped.sizes, [2]);
    }
    for shape in [&[3][..], &[1, 2]] {
        let error = derived(&signature, &given, Some(&floats(shape, 6))).expect_err("no fit");
        assert_refused(
            &error,
            &format!(
                "the cotangent of the function `f` has the Slang type `float`, which takes a tensor that stretches to the shape [2] in this call, and the tensor has the shape {shape:?}"
            ),
        );
    }

    let vector = Signature {
        result: Some(FLOAT3),
        ..signature
    };
    for shape in [&[3][..], &[1, 3], &[2, 3]] {
        let shaped = derived(&vector, &given, Some(&floats(shape, 6))).expect("a cotangent");
        assert_eq!(shaped.sizes, [2]);
    }
    for shape in [&[][..], &[1], &[2]] {
        let error = derived(&vector, &given, Some(&floats(shape, 6))).expect_err("no fit");
        assert_refused(
            &error,
            &format!(
                "the cotangent of the function `f` has the Slang type `float3`, which takes a tensor that stretches to the shape [2, 3] in this call, and the tensor has the shape {shape:?}"
            ),
        );
    }
}

#[test]
fn a_derivative_without_a_cotangent_or_a_gradient_to_write_is_refused() {
    let signature = signature();
    let given = |a, d| {
        let mut given = complete();
        given.truncate(2);
        given[0] = tensor("a", a);
        given.push(tensor("d", d));
        given
    };
    let one = floats(&[], 6);
    let plain = given(floats(&[3], 1), floats(&[3], 4));
    let first = given(with_gradient(&[3], 1), floats(&[3], 4));
    let only_out = {
        let mut given = given(floats(&[3], 1), floats(&[3], 4));
        given.push(tensor("c", with_gradient(&[], 3)));
        given
    };
    let changed = |change: fn(&mut Signature)| {
        let mut signature = signature.clone();
        change(&mut signature);
        signature
    };
    let no_attribute = changed(|signature| signature.differentiable = false);
    let void = changed(|signature| signature.result = None);
    let no_diff = changed(|signature| signature.parameters[0].no_diff = true);
    let ints = changed(|signature| signature.result = Some(ValueType::Scalar(Scalar::Int32)));
    for (signature, given, cotangent, text) in [
        (
            &no_attribute,
            &first,
            Some(&one),
            "the function `f` has no attribute `[Differentiable]`, so it has no derivative",
        ),
        (
            &void,
            &first,
            Some(&one),
            "the function `f` returns `void`, so a call of it has no cotangent",
        ),
        (
            &ints,
            &first,
            Some(&one),
            "the cotangent of the function `f` has the Slang type `int`, and the tensor has elements of the Rust type `f32`",
        ),
        (
            &no_diff,
            &first,
            Some(&one),
            "the parameter `a` of the function `f` is marked `no_diff`, and its tensor has a gradient, which the derivative cannot give",
        ),
        (
            &signature,
            &first,
            None,
            "the call of the function `f` has no cotangent and no tensor with a gradient for an `out` or `inout` parameter, so every derivative would be zero",
        ),
        (
            &signature,
            &plain,
            Some(&one),
            "the call of the function `f` has no tensor with a gradient for an `in` or `inout` parameter, so no derivative would be kept",
        ),
        (
            &signature,
            &only_out,
            None,
            "the call of the function `f` has no tensor with a gradient for an `in` or `inout` parameter, so no derivative would be kept",
        ),
    ] {
        assert_refused(
            &derived(signature, given, cotangent).expect_err("no derivative"),
            text,
        );
    }
}

#[test]
fn a_replaced_gradient_that_repeats_an_element_is_refused() {
    let mut repeated = with_gradient(&[2, 3], 4);
    let once = Strided::whole(&[1, 3]).expect("a valid shape");
    if let Some(gradient) = &mut repeated.gradient {
        gradient.strided = once.broadcast_to(&[2, 3]).expect("a view");
    }
    let mut given = derivable();
    given[3] = tensor("d", repeated);
    let error = derived(&signature(), &given, None).expect_err("two elements share a place");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(
        error
            .to_string()
            .contains("the gradient of the parameter `d`"),
        "{error}"
    );
}

#[test]
fn storage_buffers_over_a_limit_of_the_device_or_written_twice_are_refused() {
    let subject = Subject::Function("f");
    let buffer = |place, size, written| Storage {
        place,
        size,
        identity: 1,
        written,
    };
    let read = [
        buffer(Place::Parameter("a"), 16, false),
        buffer(Place::Global("b"), 8, false),
    ];
    check_limits(subject, &read, 2, 16).expect("the buffers are within the limits");
    check_written_once(subject, &read).expect("two parameters read one buffer");
    let shared = [read[0], buffer(Place::Result, 8, true)];
    for (outcome, text) in [
        (
            check_limits(subject, &read, 1, 16),
            "the call of the function `f` binds 2 storage buffers, one for each tensor, each gradient, and each buffer of a global parameter, and the device allows 1",
        ),
        (
            check_limits(subject, &read, 2, 15),
            "the buffer for the parameter `a` of the function `f` has 16 bytes, and the device can bind at most 15 bytes",
        ),
        (
            check_written_once(subject, &shared),
            "one buffer is given for the parameter `a` and for the result of the function `f`, and the call writes it, so give separate buffers",
        ),
    ] {
        assert_refused(&outcome.expect_err("the buffers do not fit"), text);
    }
}

#[test]
fn a_kernel_gets_the_sizes_the_values_the_offsets_the_strides_and_the_buffers_by_path() {
    let signature = signature();
    let vector = marshal(&[1.0_f32, 2.0, 3.0]);
    let yes = marshal(&true);
    let column = View {
        bound: bound(Scalar::Float32, 8, 3),
        strided: Strided::whole(&[4, 2])
            .and_then(|matrix| matrix.slice(1, 1..2)?.permute(&[1, 0]))
            .expect("a view"),
        gradient: None,
    };
    let vectors = floats(&[4, 1, 3], 4);
    let result = floats(&[4], 6);
    let arguments = [
        ParameterArgument::Value(&vector),
        ParameterArgument::Value(&yes),
        ParameterArgument::Tensor {
            tensor: &column,
            map: None,
        },
        ParameterArgument::Tensor {
            tensor: &vectors,
            map: Some(&[1, 0]),
        },
    ];
    let shaped = check_arguments(
        &signature,
        &arguments,
        Mode::Primal,
        Some(&result),
        [100; 3],
    )
    .expect("a call");
    let uint = |value: u32| Argument::Value(marshal(&value));
    let expected = [
        ("slango_arguments.count", uint(4)),
        ("slango_arguments.row", uint(64)),
        ("slango_arguments.shape0", uint(1)),
        ("slango_arguments.shape1", uint(4)),
        ("slango_arguments.a0", Argument::Value(vector.clone())),
        ("slango_arguments.a1", uint(1)),
        ("slango_arguments.a2_offset", uint(1)),
        ("slango_arguments.a2_stride0", uint(0)),
        ("slango_arguments.a2_stride1", uint(2)),
        ("slango_a2", Argument::Buffer(column.bound.clone())),
        ("slango_arguments.a3_offset", uint(0)),
        ("slango_arguments.a3_stride0", uint(3)),
        ("slango_arguments.a3_stride1", uint(0)),
        ("slango_arguments.a3_stride2", uint(1)),
        ("slango_a3", Argument::Buffer(vectors.bound.clone())),
        ("slango_arguments.r_offset", uint(0)),
        ("slango_arguments.r_stride0", uint(0)),
        ("slango_arguments.r_stride1", uint(1)),
    ]
    .map(|(path, argument)| (path.to_owned(), argument));
    let found: Vec<(String, Argument)> =
        kernel_arguments(&signature, &arguments, Some(&result), &shaped);
    assert_eq!(found, expected);
}

#[test]
fn each_row_of_an_array_or_a_matrix_reaches_the_kernel_with_four_components() {
    let matrix = ValueType::Matrix {
        scalar: Scalar::Float32,
        rows: 2,
        columns: 3,
    };
    let array = |length, element| ValueType::Array {
        length,
        element: Box::new(element),
    };
    let rows = [[1.0_f32, 2.0, 3.0], [4.0, 5.0, 6.0]];
    let padded = [1.0_f32, 2.0, 3.0, 0.0, 4.0, 5.0, 6.0, 0.0];
    for (ty, value, dims, scalars) in [
        (matrix.clone(), marshal(&rows), vec![2, 4], &padded[..]),
        (array(1, matrix), marshal(&[rows]), vec![1, 2, 4], &padded),
        (
            array(2, FLOAT),
            marshal(&[7.0_f32, 8.0]),
            vec![2, 4],
            &[7.0, 0.0, 0.0, 0.0, 8.0, 0.0, 0.0, 0.0],
        ),
    ] {
        assert_eq!(
            Parts::of(&ty).field_value(&value),
            Marshalled {
                ty: marshal::ValueType::Plain {
                    scalar: Scalar::Float32,
                    dims
                },
                scalars: scalars.iter().map(|scalar| scalar.to_le_bytes()).collect(),
            }
        );
    }
}
