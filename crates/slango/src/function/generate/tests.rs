use std::iter;

use super::super::{Direction, Mode, Parameter, Signature, ValueType};
use super::{Form, GROUPSHARED_SIZE, Key, Parts, generate};
use crate::layout::Scalar;

mod ffi;

const FLOAT: ValueType = ValueType::Scalar(Scalar::Float32);

fn vector(scalar: Scalar, length: usize) -> ValueType {
    ValueType::Vector { scalar, length }
}

fn matrix(rows: usize, columns: usize) -> ValueType {
    ValueType::Matrix {
        scalar: Scalar::Float32,
        rows,
        columns,
    }
}

fn array(length: usize, element: ValueType) -> ValueType {
    ValueType::Array {
        length,
        element: Box::new(element),
    }
}

fn signature(
    name: &str,
    parameters: impl IntoIterator<Item = (Direction, ValueType)>,
    result: Option<ValueType>,
) -> Signature {
    Signature {
        name: name.to_owned(),
        differentiable: true,
        parameters: parameters
            .into_iter()
            .map(|(direction, ty)| Parameter {
                name: "x".to_owned(),
                direction,
                no_diff: false,
                ty,
            })
            .collect(),
        result,
        globals: Vec::new(),
        global_pointer: None,
    }
}

/// Returns the text for a call of `rank` dimensions that gives the arguments
/// in `forms` and keeps the return value when `result` is set.
fn text(signature: &Signature, forms: &[Form], rank: usize, result: bool) -> String {
    let key = Key {
        function: signature.name.clone(),
        mode: Mode::Primal,
        arguments: forms.to_vec(),
        rank,
        result,
    };
    generate("two words", signature, &key, Some(GROUPSHARED_SIZE))
}

/// Returns the text of the derivative that [`text`] describes for the
/// function itself, where `cotangent` states whether the call has one, for a
/// device with `groupshared` bytes of groupshared memory.
fn derivative(
    signature: &Signature,
    forms: &[Form],
    rank: usize,
    cotangent: bool,
    groupshared: Option<u32>,
) -> String {
    let key = Key {
        function: signature.name.clone(),
        mode: Mode::Backward,
        arguments: forms.to_vec(),
        rank,
        result: cotangent,
    };
    generate("two words", signature, &key, groupshared)
}

/// A function with every kind of type in every place where one can stand,
/// declared by [`EVERY_TYPE`].
fn every_type() -> Signature {
    let mut every = signature(
        "space::every",
        [
            (Direction::In, ValueType::Scalar(Scalar::Bool)),
            (Direction::In, vector(Scalar::Uint32, 1)),
            (Direction::In, matrix(3, 2)),
            (Direction::In, array(4, matrix(2, 3))),
            (Direction::In, array(2, array(5, vector(Scalar::Int32, 4)))),
            (Direction::InOut, matrix(2, 3)),
            (Direction::InOut, array(3, vector(Scalar::Float32, 2))),
            (Direction::Out, ValueType::Scalar(Scalar::Int32)),
            (Direction::Out, array(2, array(3, FLOAT))),
            (Direction::In, array(2, vector(Scalar::Uint32, 1))),
            (Direction::In, array(3, FLOAT)),
            (Direction::In, FLOAT),
            (Direction::InOut, vector(Scalar::Float32, 2)),
            (Direction::Out, FLOAT),
            (Direction::In, vector(Scalar::Float32, 1)),
        ],
        Some(array(2, vector(Scalar::Float32, 3))),
    );
    for position in NO_DIFF {
        every.parameters[position].no_diff = true;
    }
    every
}

/// The positions of the parameters of [`every_type`] that are marked
/// `no_diff`.
const NO_DIFF: [usize; 3] = [11, 12, 13];

/// The Slang source of the function of [`every_type`].
const EVERY_TYPE: &str = r"
    namespace space
    {
        [Differentiable]
        float3[2] every(
            bool a, vector<uint, 1> b, float3x2 c, float2x3 d[4], int4 e[2][5],
            inout float2x3 f, inout float2 g[3], out int h, out float i[2][3],
            vector<uint, 1> j[2], float k[3], no_diff float n,
            no_diff inout float2 o, no_diff out float p, vector<float, 1> q)
        {
            float3 result[2];
            [MaxIters(2)]
            for (int m = 0; m < 2; m++)
            {
                result[m] = f[m] + d[m + 1][m] + float(b.x + j[m].x) * c[0][1];
                [MaxIters(3)]
                for (int l = 0; l < 3; l++) { i[m][l] = f[m][l] + g[l][m] * k[l]; }
            }
            f *= 2.0 * n * q.x;
            o += n;
            p = o.x;
            g[2] = g[0] + g[1];
            h = a ? e[1][4].w : e[0][0].x;
            return result;
        }
    }
";

/// Returns a tensor without a leading dimension.
fn tensor() -> Form {
    leads(&[])
}

/// Returns a tensor whose leading dimensions are the dimensions `leading` of
/// the call.
fn leads(leading: &[usize]) -> Form {
    Form::Tensor {
        leading: leading.to_vec(),
        gradient: false,
    }
}

/// Returns [`leads`] with a gradient.
fn with_gradient(leading: &[usize]) -> Form {
    Form::Tensor {
        leading: leading.to_vec(),
        gradient: true,
    }
}

/// Returns the arguments of a derivative of [`every_type`] with `forms`, where
/// each tensor for a differentiable parameter has a gradient and the kernel
/// uses nothing for any other `out` parameter.
fn differentiated(forms: Vec<Form>) -> Vec<Form> {
    every_type()
        .parameters
        .iter()
        .zip(forms)
        .map(|(parameter, form)| match form {
            Form::Tensor { leading, .. } if parameter.is_differentiable() => {
                with_gradient(&leading)
            }
            Form::Tensor { .. } if parameter.direction == Direction::Out => Form::Absent,
            form => form,
        })
        .collect()
}

/// Returns the arguments of [`every_type`] as plain values where a call can
/// give one, and otherwise as `tensor`.
fn values(tensor: &Form) -> Vec<Form> {
    every_type()
        .parameters
        .iter()
        .map(|parameter| match parameter.direction {
            Direction::In => Form::Value,
            Direction::Out | Direction::InOut => tensor.clone(),
        })
        .collect()
}

/// Returns the arguments of [`every_type`] as `tensor` where a call can give
/// one.
fn tensors(tensor: &Form) -> Vec<Form> {
    iter::once(Form::Value)
        .chain(iter::repeat_n(
            tensor.clone(),
            every_type().parameters.len() - 1,
        ))
        .collect()
}

#[test]
fn a_kernel_reads_a_tensor_and_a_value_and_writes_the_result() {
    let energy = signature(
        "energy",
        [
            (Direction::In, vector(Scalar::Float32, 3)),
            (Direction::In, FLOAT),
        ],
        Some(FLOAT),
    );
    insta::assert_snapshot!(text(&energy, &[tensor(), Form::Value], 0, true));
}

#[test]
fn a_kernel_reads_plain_values_of_every_type() {
    insta::assert_snapshot!(text(&every_type(), &values(&tensor()), 0, false));
}

#[test]
fn a_kernel_reads_and_writes_tensors_of_every_type() {
    insta::assert_snapshot!(text(&every_type(), &tensors(&tensor()), 0, true));
}

#[test]
fn a_kernel_maps_each_leading_dimension_to_an_index_of_the_call() {
    let function = signature(
        "f",
        [
            (Direction::In, vector(Scalar::Float32, 3)),
            (Direction::In, FLOAT),
            (Direction::InOut, array(2, matrix(2, 2))),
        ],
        Some(vector(Scalar::Float32, 2)),
    );
    let forms = [&[2][..], &[1, 0], &[0, 1, 2]].map(leads);
    insta::assert_snapshot!(text(&function, &forms, 3, true));
}

/// The function `float f(float w, inout float y, out int n)`.
fn blend() -> Signature {
    signature(
        "blend",
        [
            (Direction::In, FLOAT),
            (Direction::InOut, FLOAT),
            (Direction::Out, ValueType::Scalar(Scalar::Int32)),
        ],
        Some(FLOAT),
    )
}

/// The arguments of a derivative of [`blend`] for each element of a call of
/// one dimension that share the first one.
fn blended() -> [Form; 3] {
    [with_gradient(&[]), with_gradient(&[0]), Form::Absent]
}

#[test]
fn a_derivative_merges_what_a_group_adds_to_one_place() {
    let text = derivative(&blend(), &blended(), 1, true, Some(GROUPSHARED_SIZE));
    insta::assert_snapshot!(text);
}

#[test]
fn a_derivative_adds_without_a_merge_where_the_groupshared_memory_is_too_small() {
    insta::assert_snapshot!(derivative(&blend(), &blended(), 1, true, Some(511)));
}

#[test]
fn a_derivative_adds_without_atomic_operations_where_threads_run_one_after_another() {
    insta::assert_snapshot!(derivative(&blend(), &blended(), 1, true, None));
}

#[test]
fn a_gradient_that_is_too_large_for_a_merge_leaves_the_memory_to_the_next_one() {
    let function = signature(
        "f",
        [
            (Direction::In, array(64, FLOAT)),
            (Direction::In, array(2, matrix(2, 3))),
            (Direction::Out, FLOAT),
        ],
        None,
    );
    let forms = [with_gradient(&[]), with_gradient(&[0]), with_gradient(&[0])];
    insta::assert_snapshot!(derivative(
        &function,
        &forms,
        1,
        false,
        Some(GROUPSHARED_SIZE)
    ));
}

#[test]
fn the_merged_gradients_fit_the_groupshared_memory_together() {
    let merged = |sizes: &[usize], groupshared| {
        let arrays = sizes
            .iter()
            .map(|&size| (Direction::In, array(size, FLOAT)));
        let function = signature("f", arrays, Some(FLOAT));
        let forms = vec![with_gradient(&[]); sizes.len()];
        let text = derivative(&function, &forms, 0, true, Some(groupshared));
        (0..sizes.len())
            .filter(|position| text.contains(&format!("void slango_merge_g{position}(")))
            .collect::<Vec<_>>()
    };
    assert_eq!(merged(&[63], u32::MAX), [0]);
    assert_eq!(merged(&[64], u32::MAX), []);
    assert_eq!(merged(&[31, 31], u32::MAX), [0, 1]);
    assert_eq!(merged(&[31, 32, 31], u32::MAX), [0, 2]);
    assert_eq!(merged(&[31, 31], 16_383), [0]);
    assert_eq!(merged(&[usize::MAX, 1], u32::MAX), [1]);
}

/// Returns the arrays of the constant buffer in the text of a kernel, as the
/// type of the element and the lengths.
fn arrays_of_the_constant_buffer(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .skip_while(|line| *line != "struct slango_Arguments")
        .take_while(|line| *line != "};")
        .filter_map(|line| {
            let (field, lengths) = line.trim().split_once('[')?;
            Some((field.split_once(' ')?.0, lengths))
        })
        .collect()
}

#[test]
fn every_array_in_the_constant_buffer_has_elements_of_16_bytes() {
    let leaves = (1..=4)
        .map(|length| vector(Scalar::Int32, length))
        .chain([ValueType::Scalar(Scalar::Uint32), FLOAT])
        .chain((2..=4).flat_map(|rows| (2..=4).map(move |columns| matrix(rows, columns))));
    for leaf in leaves {
        let is_matrix = matches!(leaf, ValueType::Matrix { .. });
        for (ty, is_array) in [
            (leaf.clone(), is_matrix),
            (array(3, leaf.clone()), true),
            (array(2, array(3, leaf)), true),
        ] {
            let name = Parts::of(&ty).name();
            let signature = signature("f", [(Direction::In, ty.clone())], Some(ty));
            for rank in [0, 1, 8] {
                let value = text(&signature, &[Form::Value], rank, true);
                let arrays = arrays_of_the_constant_buffer(&value);
                assert_eq!(arrays.len(), usize::from(is_array), "{name}: {value}");
                for (element, _) in arrays {
                    assert!(
                        ["float4", "int4", "uint4"].contains(&element),
                        "{name}: {value}"
                    );
                }
                let leading: Vec<usize> = (0..rank).rev().collect();
                let form = with_gradient(&leading);
                for tensor in [
                    text(&signature, &[leads(&leading)], rank, true),
                    derivative(&signature, &[form], rank, true, Some(GROUPSHARED_SIZE)),
                ] {
                    assert_eq!(arrays_of_the_constant_buffer(&tensor), [], "{name}");
                }
            }
        }
    }
}
