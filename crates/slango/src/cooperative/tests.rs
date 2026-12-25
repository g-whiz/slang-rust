use std::fmt::Debug;

use super::{LOAD, check_counts, check_strided};
use crate::error::{ErrorKind, Result};
use crate::tensor::Strided;

fn refused<T: Debug>(result: Result<T>) -> String {
    let error = result.expect_err("the arguments are refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error.to_string()
}

fn whole(shape: &[usize]) -> Strided {
    Strided::whole(shape).expect("the shape is valid")
}

#[test]
fn a_matrix_has_1_to_128_rows_and_columns() {
    for (rows, columns, counts) in [(1, 128, [1, 128]), (128, 1, [128, 1])] {
        let found = check_counts(rows, columns).expect("the counts are at the bounds");
        assert_eq!(found, counts);
    }
    let past_u32 = (1 << 32) + 1;
    for (rows, columns) in [
        (0, 1),
        (1, 0),
        (129, 1),
        (1, 129),
        (past_u32, 1),
        (1, past_u32),
    ] {
        assert_eq!(
            refused(check_counts(rows, columns)),
            format!(
                "cannot create a cooperative vector matrix: a matrix of {rows} rows and {columns} columns is outside the 1 to 128 of each"
            )
        );
    }
}

#[test]
fn a_tensor_of_the_shape_of_the_matrix_converts() {
    check_strided(LOAD, 2, 16, &whole(&[2, 16])).expect("the tensor fits");
}

#[test]
fn a_tensor_of_another_shape_is_refused() {
    for shape in [&[3, 2][..], &[2, 4], &[6], &[1, 2, 3]] {
        assert_eq!(
            refused(check_strided(LOAD, 2, 3, &whole(shape))),
            format!(
                "cannot load a cooperative vector matrix: the tensor has the shape {shape:?}, and the matrix [2, 3]"
            )
        );
    }
}

#[test]
fn a_tensor_whose_elements_lie_apart_is_refused() {
    let columns = whole(&[2, 4]).slice(1, 0..3).expect("the slice is valid");
    assert_eq!(
        refused(check_strided(LOAD, 2, 3, &columns)),
        "cannot load a cooperative vector matrix: the elements of the tensor do not follow one another in row-major order"
    );
}

#[test]
fn a_tensor_starts_at_a_multiple_of_16_elements() {
    let rows = whole(&[8, 4]);
    let at = |start| rows.slice(0, start..start + 2).expect("the slice is valid");
    check_strided(LOAD, 2, 4, &at(4)).expect("the slice starts at the element 16");
    assert_eq!(
        refused(check_strided(LOAD, 2, 4, &at(1))),
        "cannot load a cooperative vector matrix: the tensor starts at the element 4 of its buffer, which is not a multiple of 16"
    );
}
