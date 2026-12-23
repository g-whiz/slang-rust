use super::{CallShape, Grid, Participant};
use crate::call::Subject;
use crate::error::{ErrorKind, Result};
use crate::tensor::Strided;

const SUBJECT: Subject<'static> = Subject::Function("f");

type Tensor<'a> = (&'a [usize], Option<&'a [usize]>);

/// The tensors of a call, its sizes, and the dimensions of each tensor.
type Case<'a> = (&'a [Tensor<'a>], &'a [usize], &'a [&'a [usize]]);

/// Returns the shape of a call with a tensor of the leading dimensions and the
/// mapping of each of `tensors` for the parameters `a`, `b`, and `c`.
fn call_shape(tensors: &[Tensor<'_>]) -> Result<CallShape> {
    let participants: Vec<Participant<'_>> = tensors
        .iter()
        .zip([
            "the parameter `a`",
            "the parameter `b`",
            "the parameter `c`",
        ])
        .map(|(&(leading, map), what)| Participant {
            what: what.to_owned(),
            leading,
            map,
            written: None,
        })
        .collect();
    CallShape::of(SUBJECT, &participants)
}

fn sizes(sizes: &[usize]) -> CallShape {
    CallShape {
        sizes: sizes.to_vec(),
        leading: Vec::new(),
    }
}

fn whole(shape: &[usize]) -> Strided {
    Strided::whole(shape).expect("a valid shape")
}

fn assert_refused<T: std::fmt::Debug>(outcome: Result<T>, text: &str) {
    let error = outcome.expect_err("the call is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(error.to_string(), format!("cannot call a function: {text}"));
}

#[test]
fn the_leading_dimensions_give_the_shape_of_the_call() {
    let cases: [Case<'_>; 11] = [
        (&[], &[], &[]),
        (&[(&[], None)], &[], &[&[]]),
        (&[(&[4], None), (&[4], None)], &[4], &[&[0], &[0]]),
        (&[(&[3, 1], None), (&[4], None)], &[3, 4], &[&[0, 1], &[1]]),
        (&[(&[], None), (&[2, 4], None)], &[2, 4], &[&[], &[0, 1]]),
        (&[(&[5], None), (&[], None)], &[5], &[&[0], &[]]),
        (
            &[(&[3], Some(&[0])), (&[3, 4], None)],
            &[3, 4],
            &[&[0], &[0, 1]],
        ),
        (
            &[(&[4], Some(&[1])), (&[3], Some(&[0]))],
            &[3, 4],
            &[&[1], &[0]],
        ),
        (
            &[(&[4, 3], Some(&[1, 0])), (&[3, 1], None), (&[1], None)],
            &[3, 4],
            &[&[1, 0], &[0, 1], &[1]],
        ),
        (&[(&[], Some(&[])), (&[1], None)], &[1], &[&[], &[0]]),
        (
            &[(&[1; 8], None), (&[2], Some(&[7]))],
            &[1, 1, 1, 1, 1, 1, 1, 2],
            &[&[0, 1, 2, 3, 4, 5, 6, 7], &[7]],
        ),
    ];
    for (tensors, sizes, leading) in cases {
        let found = call_shape(tensors).expect("the shapes combine");
        assert_eq!(found.sizes, sizes, "{tensors:?}");
        assert_eq!(found.leading, leading, "{tensors:?}");
    }
}

#[test]
fn shapes_and_mappings_that_do_not_combine_are_refused() {
    let cases: [(&[Tensor<'_>], &str); 8] = [
        (
            &[(&[3], None), (&[4], None)],
            "the dimension 0 of the call of the function `f` has the size 3 in the tensor for the parameter `a` and the size 4 in the tensor for the parameter `b`, and only a size of 1 stretches",
        ),
        (
            &[(&[2, 1], None), (&[2, 5], None), (&[6], None)],
            "the dimension 1 of the call of the function `f` has the size 5 in the tensor for the parameter `b` and the size 6 in the tensor for the parameter `c`, and only a size of 1 stretches",
        ),
        (
            &[(&[1; 9], None)],
            "the tensor for the parameter `a` of the function `f` has 9 dimensions before those of the type, and a call has at most 8 dimensions",
        ),
        (
            &[(&[3, 4], Some(&[0]))],
            "the call of the function `f` maps the parameter `a` to the dimensions [0], and the tensor has 2 dimensions before those of the type",
        ),
        (
            &[(&[3, 4], Some(&[1, 1]))],
            "the call of the function `f` maps the parameter `a` to the dimension 1 twice",
        ),
        (
            &[(&[3], Some(&[8]))],
            "the call of the function `f` maps the parameter `a` to the dimension 8, and a call has at most 8 dimensions, of which the first is 0",
        ),
        (
            &[(&[3], Some(&[usize::MAX]))],
            "the call of the function `f` maps the parameter `a` to the dimension 18446744073709551615, and a call has at most 8 dimensions, of which the first is 0",
        ),
        (
            &[(&[3], Some(&[2])), (&[3], Some(&[0]))],
            "no tensor of the call of the function `f` has the dimension 1 of the call, although one has a later dimension",
        ),
    ];
    for (tensors, text) in cases {
        assert_refused(call_shape(tensors), text);
    }
}

#[test]
fn a_written_tensor_has_a_separate_place_for_each_element_of_the_call() -> Result<()> {
    let written = |call: &[usize], tensor: &Strided, leading: &[usize]| {
        sizes(call).check_written(SUBJECT, "the parameter `a`", tensor, leading)
    };
    written(&[3, 4], &whole(&[4, 3, 2]), &[1, 0])?;
    written(&[1, 4], &whole(&[4]), &[1])?;
    written(&[], &whole(&[3]), &[])?;
    written(&[1, 4], &whole(&[4]).broadcast_to(&[1, 4])?, &[0, 1])?;
    for (tensor, leading) in [
        (whole(&[4]), &[1][..]),
        (whole(&[1, 4]), &[0, 1]),
        (whole(&[]), &[]),
    ] {
        assert_refused(
            written(&[3, 4], &tensor, leading),
            &format!(
                "the call of the function `f` has the shape [3, 4] and writes the parameter `a` for each element, and the tensor of the shape {:?} has no separate place for each",
                tensor.shape
            ),
        );
    }
    for shape in [[4, 3], [4, 1]] {
        let tensor = whole(&[]).broadcast_to(&shape)?;
        assert_refused(
            written(&[4], &tensor, &[0]),
            &format!(
                "the call of the function `f` writes the parameter `a`, and its tensor of the shape {shape:?} repeats its elements along a dimension"
            ),
        );
    }
    Ok(())
}

#[test]
fn a_result_has_the_shape_of_the_call_and_then_that_of_the_return_type() -> Result<()> {
    let result = |call: &[usize], tensor: &Strided, trailing: &[usize]| {
        sizes(call).check_result(SUBJECT, "T", tensor, trailing)
    };
    result(&[2, 4], &whole(&[2, 4, 3]), &[3])?;
    result(&[1, 1, 4], &whole(&[4]), &[])?;
    result(&[1, 1, 4], &whole(&[1, 4]), &[])?;
    result(&[1], &whole(&[1, 3]), &[1, 3])?;
    for (call, shape, trailing) in [
        (&[2, 4][..], &[4][..], &[][..]),
        (&[2, 4], &[1, 4], &[]),
        (&[4], &[1, 4], &[]),
        (&[4], &[4], &[3]),
        (&[1], &[3], &[1, 3]),
    ] {
        assert_refused(
            result(call, &whole(shape), trailing),
            &format!(
                "the result of the function `f` has the Slang type `T`, which takes a tensor of the shape {:?} in this call, and the tensor has the shape {shape:?}",
                [call, trailing].concat()
            ),
        );
    }
    assert_refused(
        result(&[4], &whole(&[1]).broadcast_to(&[4])?, &[]),
        "the call of the function `f` writes the result, and its tensor of the shape [4] repeats its elements along a dimension",
    );
    Ok(())
}

#[test]
fn a_grid_fills_the_first_axis_and_then_the_second() {
    let any = [u32::MAX; 3];
    let most = [65_535; 3];
    for (sizes, limits, count, groups) in [
        (&[][..], any, 1, [1, 1, 1]),
        (&[64], any, 64, [1, 1, 1]),
        (&[5, 13], any, 65, [2, 1, 1]),
        (&[65_535, 64], most, 4_194_240, [65_535, 1, 1]),
        (&[4_194_241], most, 4_194_241, [65_535, 2, 1]),
        (&[1 << 16, 1 << 15], any, 1 << 31, [1 << 25, 1, 1]),
        (&[1 << 31], most, 1 << 31, [65_535, 513, 1]),
    ] {
        assert_eq!(
            Grid::of(SUBJECT, sizes, limits).expect("the call fits"),
            Grid {
                sizes: sizes
                    .iter()
                    .map(|&size| u32::try_from(size).expect("the size fits"))
                    .collect(),
                count,
                groups,
                row: 64 * groups[0],
            }
        );
    }
}

#[test]
fn a_call_with_more_elements_than_a_dispatch_takes_is_refused() {
    for sizes in [
        &[(1 << 31) + 1][..],
        &[1 << 16, 1 << 16],
        &[usize::MAX, 1],
        &[usize::MAX, usize::MAX],
    ] {
        assert_refused(
            Grid::of(SUBJECT, sizes, [u32::MAX; 3]),
            &format!(
                "the call of the function `f` has the shape {sizes:?}, which has more than 2147483648 elements"
            ),
        );
    }
    assert_refused(
        Grid::of(SUBJECT, &[64 * 13], [4, 3, 1]),
        "the dispatch of the function `f` needs 4 thread groups along the y axis, and the device allows 3",
    );
}
