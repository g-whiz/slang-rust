use super::super::{Direction, Parameter, Signature, ValueType};
use super::{Form, Key, generate};
use crate::layout::Scalar;

mod ffi;

const FLOAT: ValueType = ValueType::Scalar(Scalar::Float32);

fn vector(scalar: Scalar, length: u32) -> ValueType {
    ValueType::Vector { scalar, length }
}

fn matrix(rows: u32, columns: u32) -> ValueType {
    ValueType::Matrix {
        scalar: Scalar::Float32,
        rows,
        columns,
    }
}

fn array(length: u64, element: ValueType) -> ValueType {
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

/// Returns the text for a call that gives the arguments in `forms` and keeps
/// the return value when `result` is set.
fn text(signature: &Signature, forms: &[Form], result: bool) -> String {
    let key = Key {
        function: signature.name.clone(),
        arguments: forms.to_vec(),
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
            inout float2x3 f, inout float2 g[3], out int h, out float i[2][3])
        {
            float3 result[2];
            for (int k = 0; k < 2; k++)
            {
                result[k] = f[k] + d[k + 1][k] + float(b.x) * c[0][1];
                for (int l = 0; l < 3; l++) { i[k][l] = f[k][l] + g[l][k]; }
            }
            f *= 2.0;
            g[2] = g[0] + g[1];
            h = a ? e[1][4].w : e[0][0].x;
            return result;
        }
    }
";

/// The arguments of [`every_type`] as plain values where a call can give one.
const VALUES: [Form; 9] = [
    Form::Value,
    Form::Value,
    Form::Value,
    Form::Value,
    Form::Value,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
];

/// The arguments of [`every_type`] as tensors where a call can give one.
const TENSORS: [Form; 9] = [
    Form::Value,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
    Form::Tensor,
];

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
    insta::assert_snapshot!(text(&energy, &[Form::Tensor, Form::Value], true));
}

#[test]
fn a_kernel_reads_plain_values_of_every_type() {
    insta::assert_snapshot!(text(&every_type(), &VALUES, false));
}

#[test]
fn a_kernel_reads_and_writes_tensors_of_every_type() {
    insta::assert_snapshot!(text(&every_type(), &TENSORS, true));
}
