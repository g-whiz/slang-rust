use super::{LinkOptions, Specialization, TypeConformance, quoted};
use crate::ErrorKind;

fn conformance(ty: &str, interface: &str, id: u32) -> TypeConformance {
    TypeConformance::new(ty, interface).with_id(id)
}

#[test]
fn two_types_of_one_interface_with_one_identifier_are_refused() {
    let options = LinkOptions::new()
        .with_type_conformance(conformance("Metal", "IMaterial", 3))
        .with_type_conformance(TypeConformance::new("Clay", "IMaterial"))
        .with_type_conformance(conformance("Glass", "IMaterial", 3));
    let error = options
        .check()
        .expect_err("the identifier 3 is given twice");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot link Slang modules: the type conformances of `Metal` and `Glass` to the interface `IMaterial` both have the identifier 3"
    );
}

#[test]
fn identifiers_may_repeat_across_interfaces_and_be_left_to_slang() {
    let options = LinkOptions::new()
        .with_type_conformance(conformance("Metal", "IMaterial", 0))
        .with_type_conformance(conformance("Glass", "IMaterial", 1))
        .with_type_conformance(conformance("Sun", "ILight", 0))
        .with_type_conformance(TypeConformance::new("Clay", "IMaterial"))
        .with_type_conformance(TypeConformance::new("Wood", "IMaterial"));
    options.check().expect("no identifier repeats");
}

#[test]
fn a_specialization_has_the_name_of_its_entry_point_until_it_gets_another() {
    let specialization = Specialization::new("shade", ["Metal"]);
    assert_eq!(specialization.name(), "shade");
    assert_eq!(specialization.with_name("shadeMetal").name(), "shadeMetal");
}

#[test]
fn options_are_equal_only_with_the_same_content_in_the_same_order() {
    let named = |names: [&str; 2]| LinkOptions::new().with_entry_points(names);
    assert_eq!(named(["a", "b"]), named(["a", "b"]));
    assert_ne!(named(["a", "b"]), named(["b", "a"]));
    assert_ne!(
        LinkOptions::new(),
        LinkOptions::new().with_entry_points([""; 0])
    );
}

#[test]
fn names_are_quoted_and_separated() {
    assert_eq!(quoted(&["a", "b"]), "`a`, `b`");
    assert_eq!(quoted::<&str>(&[]), "");
}
