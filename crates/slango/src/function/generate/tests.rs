use std::iter;

use super::super::{Direction, Parameter, Signature, ValueType};
use super::{Form, Key, Parts, generate};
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
        parameters: parameters
            .into_iter()
            .map(|(direction, ty)| Parameter {
                name: "x".to_owned(),
                direction,
                ty,
            })
            .collect(),
        result,
        globals: Vec::new(),
    }
}

/// Returns the text for a call of `rank` dimensions that gives the arguments
/// in `forms` and keeps the return value when `result` is set.
fn text(signature: &Signature, forms: &[Form], rank: usize, result: bool) -> String {
    let key = Key {
        function: signature.name.clone(),
        arguments: forms.to_vec(),
        rank,
        result,
    };
    generate("two words", signature, &key)
}

/// A function with every kind of type in every place where one can stand,
/// declared by [`EVERY_TYPE`].
fn every_type() -> Signature {
    signature(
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
        ],
        Some(array(2, vector(Scalar::Float32, 3))),
    )
}

/// The Slang source of the function of [`every_type`].
const EVERY_TYPE: &str = r"
    namespace space
    {
        float3[2] every(
            bool a, vector<uint, 1> b, float3x2 c, float2x3 d[4], int4 e[2][5],
            inout float2x3 f, inout float2 g[3], out int h, out float i[2][3],
            vector<uint, 1> j[2], float k[3])
        {
            float3 result[2];
            for (int m = 0; m < 2; m++)
            {
                result[m] = f[m] + d[m + 1][m] + float(b.x + j[m].x) * c[0][1];
                for (int l = 0; l < 3; l++) { i[m][l] = f[m][l] + g[l][m] * k[l]; }
            }
            f *= 2.0;
            g[2] = g[0] + g[1];
            h = a ? e[1][4].w : e[0][0].x;
            return result;
        }
    }
";

/// Returns a tensor without a leading dimension.
fn tensor() -> Form {
    Form::Tensor(Vec::new())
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
    let forms = [vec![2], vec![1, 0], vec![0, 1, 2]].map(Form::Tensor);
    insta::assert_snapshot!(text(&function, &forms, 3, true));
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
                let tensor = Form::Tensor((0..rank).rev().collect());
                let tensor = text(&signature, &[tensor], rank, true);
                assert_eq!(arrays_of_the_constant_buffer(&tensor), [], "{name}");
            }
        }
    }
}
