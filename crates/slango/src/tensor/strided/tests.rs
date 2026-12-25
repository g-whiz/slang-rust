use std::ops::{Bound, Range, RangeBounds};

use super::{Runs, Strided, range_within};
use crate::error::{Error, ErrorKind, Result};

fn strided(shape: &[usize], strides: &[usize], offset: usize) -> Strided {
    Strided {
        shape: shape.into(),
        strides: strides.into(),
        offset,
    }
}

fn whole(shape: &[usize]) -> Strided {
    Strided::whole(shape).expect("a valid shape")
}

fn assert_refused(outcome: Result<Strided>, text: &str) {
    assert_invalid(&outcome.expect_err("the view is refused"), text);
}

fn assert_invalid(error: &Error, text: &str) {
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(error.to_string(), text);
}

#[test]
fn a_shape_gives_the_element_count_and_the_row_major_strides() {
    for (shape, count, strides) in [
        (&[][..], 1, &[][..]),
        (&[4], 4, &[1]),
        (&[2, 3, 5], 30, &[15, 5, 1]),
        (&[65_535, 65_537], 0xffff_ffff, &[65_537, 1]),
    ] {
        let found = whole(shape);
        assert_eq!(found, strided(shape, strides, 0));
        assert_eq!(found.count(), count);
    }
}

#[test]
fn a_shape_without_elements_or_with_too_many_is_an_invalid_argument() {
    let one = whole(&[]);
    for (shape, text) in [
        (&[2, 0, 3][..], "has a dimension of size 0"),
        (&[usize::MAX, 0], "has a dimension of size 0"),
        (&[65_536, 65_536], "has more than 4294967295 elements"),
        (&[usize::MAX, 2], "has more than 4294967295 elements"),
    ] {
        for (outcome, action) in [
            (Strided::whole(shape), "create a tensor"),
            (one.reshape(shape), "create a view of a tensor"),
            (one.broadcast_to(shape), "create a view of a tensor"),
        ] {
            assert_refused(
                outcome,
                &format!("cannot {action}: the shape {shape:?} {text}"),
            );
        }
    }
}

#[test]
fn storage_of_another_length_than_the_shape_is_an_invalid_argument() {
    assert_eq!(
        Strided::over(&[2, 3], 6, "the slice").expect("the length fits"),
        whole(&[2, 3])
    );
    assert_refused(
        Strided::over(&[2, 3], 5, "the slice"),
        "cannot create a tensor: the shape [2, 3] has 6 elements, and the slice holds 5",
    );
}

#[test]
fn each_view_gives_the_shape_the_strides_and_the_offset_of_its_elements() -> Result<()> {
    let cube = whole(&[2, 3, 4]);
    let part = cube.slice(1, 1..3)?;
    assert_eq!(part, strided(&[2, 2, 4], &[12, 4, 1], 4));
    assert_eq!(part.slice(2, 3..4)?, strided(&[2, 2, 1], &[12, 4, 1], 7));
    let turned = part.permute(&[2, 0, 1])?;
    assert_eq!(turned, strided(&[4, 2, 2], &[1, 12, 4], 4));
    assert_eq!(turned.slice(0, 2..4)?, strided(&[2, 2, 2], &[1, 12, 4], 6));
    assert_eq!(whole(&[]).permute(&[])?, whole(&[]));
    assert_eq!(cube.reshape(&[6, 4])?, whole(&[6, 4]));
    assert_eq!(
        cube.slice(0, 1..2)?.reshape(&[12])?,
        strided(&[12], &[1], 12)
    );
    assert_eq!(
        cube.permute(&[1, 2, 0])?.slice(2, 0..1)?.reshape(&[2, 6])?,
        strided(&[2, 6], &[6, 1], 0)
    );
    let column = cube.slice(2, 1..2)?;
    assert_eq!(
        column.broadcast_to(&[5, 2, 3, 4])?,
        strided(&[5, 2, 3, 4], &[0, 12, 4, 0], 1)
    );
    assert_eq!(column.broadcast_to(&[2, 3, 1])?, column);
    assert_eq!(whole(&[]).broadcast_to(&[3])?, strided(&[3], &[0], 0));
    Ok(())
}

#[test]
fn every_form_of_a_range_names_the_indexes_that_rust_gives_it() {
    fn within(size: usize, range: impl RangeBounds<usize>) -> Range<usize> {
        range_within(
            size,
            (range.start_bound().cloned(), range.end_bound().cloned()),
        )
    }
    assert_eq!(within(5, 1..3), 1..3);
    assert_eq!(within(5, 1..=3), 1..4);
    assert_eq!(within(5, 2..), 2..5);
    assert_eq!(within(5, ..2), 0..2);
    assert_eq!(within(5, ..=2), 0..3);
    assert_eq!(within(5, ..), 0..5);
    assert_eq!(within(5, (Bound::Excluded(1), Bound::Unbounded)), 2..5);
    assert_eq!(within(5, 0..=usize::MAX), 0..usize::MAX);
}

#[test]
fn a_view_that_does_not_fit_the_tensor_is_an_invalid_argument() {
    let matrix = whole(&[2, 3]);
    let refused = |outcome, text: &str| {
        assert_refused(
            outcome,
            &format!("cannot create a view of a tensor: the tensor of the shape [2, 3] {text}"),
        );
    };
    refused(
        matrix.slice(2, 0..1),
        "has 2 dimensions, counted from 0, and none at the position 2",
    );
    assert_refused(
        whole(&[]).slice(0, 0..1),
        "cannot create a view of a tensor: the tensor of the shape [] has 0 dimensions, counted from 0, and none at the position 0",
    );
    #[expect(
        clippy::reversed_empty_ranges,
        reason = "the test gives a range that ends before it starts"
    )]
    for range in [1..1, 2..4, 3..4, 2..1, 0..usize::MAX] {
        refused(
            matrix.slice(1, range.clone()),
            &format!(
                "has the size 3 in the dimension 1, and the range {range:?} is empty or ends past it"
            ),
        );
    }
    for dims in [&[0][..], &[0, 0], &[0, 2], &[0, 1, 2]] {
        refused(
            matrix.permute(dims),
            &format!("has 2 dimensions, and {dims:?} does not name each one once"),
        );
    }
    refused(
        matrix.reshape(&[5]),
        "has 6 elements, and the shape [5] has 5",
    );
    for shape in [&[3][..], &[2, 6], &[4, 3], &[2, 3, 1], &[1, 3]] {
        refused(
            matrix.broadcast_to(shape),
            &format!(
                "does not stretch to the shape {shape:?}, because only a dimension of size 1 or a missing first one does"
            ),
        );
    }
}

#[test]
fn a_view_with_gaps_or_another_order_takes_no_other_shape() -> Result<()> {
    let matrix = whole(&[2, 3]);
    for view in [
        matrix.slice(1, 0..2)?,
        matrix.permute(&[1, 0])?,
        whole(&[2]).broadcast_to(&[3, 2])?,
        whole(&[1]).broadcast_to(&[4])?,
    ] {
        assert_refused(
            view.reshape(&[view.count()]),
            &format!(
                "cannot create a view of a tensor: the tensor of the shape {:?} does not lie in its buffer in row-major order without gaps, so it cannot take another shape without a copy",
                view.shape
            ),
        );
    }
    Ok(())
}

#[test]
fn an_offset_past_a_32_bit_number_is_an_invalid_argument() {
    let largest = usize::try_from(u32::MAX).expect("the target has 64 bits");
    for (view, range) in [
        (strided(&[4], &[1], largest - 1), 2..3),
        (strided(&[4], &[1 << 31], 0), 2..3),
    ] {
        assert_refused(
            view.slice(0, range),
            "cannot create a view of a tensor: the tensor of the shape [4] starts the range 2..3 past the element 4294967295 of its buffer",
        );
    }
}

fn pieces(runs: &Runs) -> (usize, Vec<usize>) {
    (runs.len, runs.starts().collect())
}

#[test]
fn the_runs_follow_the_row_major_order_and_join_neighbours() -> Result<()> {
    let cube = whole(&[2, 3, 4]);
    for (view, len, starts) in [
        (whole(&[]), 1, vec![0]),
        (cube.clone(), 24, vec![0]),
        (cube.slice(0, 1..2)?, 12, vec![12]),
        (cube.slice(1, 1..3)?, 8, vec![4, 16]),
        (cube.slice(2, 1..3)?, 2, vec![1, 5, 9, 13, 17, 21]),
        (whole(&[2, 3]).permute(&[1, 0])?, 1, vec![0, 3, 1, 4, 2, 5]),
        (whole(&[2]).broadcast_to(&[3, 2])?, 2, vec![0, 0, 0]),
    ] {
        assert_eq!(pieces(&view.runs()), (len, starts), "{view:?}");
    }
    Ok(())
}

#[test]
fn the_distinct_runs_ignore_the_order_of_the_dimensions_and_the_repeats() -> Result<()> {
    let cube = whole(&[2, 3, 4]);
    for (view, len, starts) in [
        (cube.permute(&[2, 0, 1])?, 24, vec![0]),
        (cube.permute(&[2, 0, 1])?.slice(2, 1..3)?, 8, vec![4, 16]),
        (
            cube.slice(2, 1..2)?.broadcast_to(&[2, 3, 4])?,
            1,
            vec![1, 5, 9, 13, 17, 21],
        ),
        (whole(&[2]).broadcast_to(&[3, 2])?, 2, vec![0]),
        (whole(&[]).broadcast_to(&[7])?, 1, vec![0]),
    ] {
        assert_eq!(pieces(&view.distinct_runs()), (len, starts), "{view:?}");
    }
    Ok(())
}

#[test]
fn the_span_reaches_from_the_first_to_the_last_element() -> Result<()> {
    let cube = whole(&[2, 3, 4]);
    for (view, span) in [
        (whole(&[]), 0..1),
        (cube.clone(), 0..24),
        (cube.slice(0, 1..2)?, 12..24),
        (cube.slice(1, 1..2)?.slice(2, 1..3)?, 5..19),
        (cube.slice(2, 3..4)?.permute(&[2, 1, 0])?, 3..24),
        (cube.slice(2, 1..2)?.broadcast_to(&[5, 2, 3, 4])?, 1..22),
    ] {
        assert_eq!(view.span(), span, "{view:?}");
    }
    Ok(())
}

#[test]
fn the_pieces_hold_every_element_of_each_run_once() -> Result<()> {
    let runs = whole(&[2, 7]).slice(1, 1..6)?.distinct_runs();
    for (most, pieces) in [
        (2, vec![1..3, 3..5, 5..6, 8..10, 10..12, 12..13]),
        (5, vec![1..6, 8..13]),
        (9, vec![1..6, 8..13]),
    ] {
        assert!(runs.pieces(most).eq(pieces), "at most {most}");
    }
    Ok(())
}

#[test]
fn a_write_needs_one_value_for_each_element() -> Result<()> {
    let row = whole(&[1, 2]);
    row.check_write(2)?;
    row.broadcast_to(&[1, 1, 2])?.check_write(2)?;
    assert_invalid(
        &row.check_write(3).expect_err("one value is too many"),
        "cannot write a tensor: the shape [1, 2] has 2 elements, and the slice holds 3",
    );
    assert_invalid(
        &row.broadcast_to(&[3, 2])?
            .check_write(6)
            .expect_err("three values are for one element"),
        "cannot write a tensor: the tensor of the shape [3, 2] repeats its elements along a dimension, so the slice holds several values for one element",
    );
    Ok(())
}
