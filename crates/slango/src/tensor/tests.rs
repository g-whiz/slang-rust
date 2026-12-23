use super::{check_length, element_count, row_major_strides};
use crate::error::ErrorKind;

#[test]
fn the_element_count_is_the_product_of_the_shape() {
    for (shape, count) in [
        (&[][..], 1),
        (&[4], 4),
        (&[2, 3, 5], 30),
        (&[65_535, 65_537], 0xffff_ffff),
    ] {
        assert_eq!(element_count(shape).expect("a valid shape"), count);
    }
}

#[test]
fn a_shape_without_elements_or_with_too_many_is_an_invalid_argument() {
    for (shape, text) in [
        (&[2, 0, 3][..], "has a dimension of size 0"),
        (&[usize::MAX, 0], "has a dimension of size 0"),
        (&[65_536, 65_536], "has more than 4294967295 elements"),
        (&[usize::MAX, 2], "has more than 4294967295 elements"),
    ] {
        let error = element_count(shape).expect_err("no tensor has the shape");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!("cannot create a tensor: the shape {shape:?} {text}")
        );
    }
}

#[test]
fn storage_of_another_length_than_the_shape_is_an_invalid_argument() {
    assert!(check_length(&[2, 3], 6, "the slice").is_ok());
    let error = check_length(&[2, 3], 5, "the slice").expect_err("one element is missing");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot create a tensor: the shape [2, 3] has 6 elements, and the slice holds 5"
    );
}

#[test]
fn the_last_dimension_of_a_new_tensor_has_the_stride_1() {
    assert_eq!(row_major_strides(&[]), Vec::<usize>::new());
    assert_eq!(row_major_strides(&[2, 3, 5]), [15, 5, 1]);
}
