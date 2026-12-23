use super::{row_major, strides_over};
use crate::error::ErrorKind;

#[test]
fn a_shape_gives_the_element_count_and_the_row_major_strides() {
    for (shape, count, strides) in [
        (&[][..], 1, &[][..]),
        (&[4], 4, &[1]),
        (&[2, 3, 5], 30, &[15, 5, 1]),
        (&[65_535, 65_537], 0xffff_ffff, &[65_537, 1]),
    ] {
        assert_eq!(
            row_major(shape).expect("a valid shape"),
            (count, strides.to_vec())
        );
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
        let error = row_major(shape).expect_err("no tensor has the shape");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!("cannot create a tensor: the shape {shape:?} {text}")
        );
    }
}

#[test]
fn storage_of_another_length_than_the_shape_is_an_invalid_argument() {
    assert_eq!(
        strides_over(&[2, 3], 6, "the slice").expect("the length fits"),
        [3, 1]
    );
    let error = strides_over(&[2, 3], 5, "the slice").expect_err("one element is missing");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot create a tensor: the shape [2, 3] has 6 elements, and the slice holds 5"
    );
}
