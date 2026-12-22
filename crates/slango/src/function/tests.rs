use slang_compiler::reflection::DeclKind;

use super::{check_module_name, check_name, in_type};
use crate::error::ErrorKind;

mod ffi;
mod gpu;

#[test]
fn a_function_name_is_one_or_more_identifiers_joined_by_two_colons() {
    for name in ["energy", "_e2", "Noise::value", "a::b::c", "\u{e9}nergie"] {
        assert!(check_name(name).is_ok(), "{name}");
    }
    for name in [
        "", "::", "a::", "::a", "a:b", "a:::b", "a.b", "2a", "a::2b", "a b", "a<int>", "a()",
        "a\0", "a-b",
    ] {
        let error = check_name(name).expect_err("no function has the name");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{name}");
    }
}

#[test]
fn a_module_name_with_a_quote_or_a_line_break_is_the_cause_of_its_error() {
    for name in ["shapes", "two words (1)", "a-b", "a\\b", "it's"] {
        assert!(check_module_name(name).is_ok(), "{name}");
    }
    for (name, shown) in [
        ("a\"b", r#""a\"b""#),
        ("a\nb", r#""a\nb""#),
        ("a\rb", r#""a\rb""#),
    ] {
        let error = check_module_name(name).expect_err("no import can name the module");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert!(
            error.to_string().starts_with(&format!(
                "cannot find a function: the module is named {shown}"
            )),
            "{error}"
        );
    }
}

#[test]
fn only_a_qualified_name_reaches_a_member_of_a_type_that_slang_does_not_describe() {
    for (parent, name, expected) in [
        (DeclKind::Module, "free", false),
        (DeclKind::Namespace, "space::free", false),
        (DeclKind::Struct, "Shape::area", true),
        (DeclKind::Unsupported, "included", false),
        (DeclKind::Unsupported, "Shape::perimeter", true),
    ] {
        assert_eq!(in_type(Some(parent), name), expected, "{parent:?} {name}");
    }
}
