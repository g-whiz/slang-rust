use super::check_label;
use crate::error::ErrorKind;

#[test]
fn a_label_with_the_smallest_and_largest_values_is_accepted() {
    assert!(check_label("", [0.0, -0.0, 1.0]).is_ok());
}

#[test]
fn a_nul_byte_and_a_colour_outside_0_to_1_are_refused_by_name() {
    let cases = [
        ("a\0b", [0.0; 3], r"the name `a\0b` holds a NUL byte"),
        ("a", [0.0, 1.5, 0.0], "the colour holds 1.5, and"),
        ("a", [0.0, 0.0, -0.1], "the colour holds -0.1, and"),
        ("a", [f32::NAN, 0.0, 0.0], "the colour holds NaN, and"),
        ("a", [0.0, f32::INFINITY, 0.0], "the colour holds inf, and"),
    ];
    for (name, colour, detail) in cases {
        let error = check_label(name, colour).expect_err("the label is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let text = error.to_string();
        assert!(
            text.starts_with("cannot group commands of a batch: ") && text.contains(detail),
            "`{text}` holds `{detail}`"
        );
    }
}
