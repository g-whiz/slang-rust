use super::compose::ambiguous;
use super::{LinkOptions, Specialization, TypeConformance, quoted};
use crate::ErrorKind;
use crate::layout::{Binding, PlainValue, Pointer, Resource, Scalar, Shape, UniformBlock, Usage};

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

fn block(values: &[&str], pointers: &[&str]) -> UniformBlock {
    UniformBlock {
        size: 16,
        values: values
            .iter()
            .map(|path| PlainValue {
                path: (*path).to_owned(),
                offset: 0,
                size: 4,
                scalar: Scalar::Float32,
                scalar_size: 4,
                shape: Shape::Scalar,
            })
            .collect(),
        pointers: pointers
            .iter()
            .map(|path| Pointer {
                path: (*path).to_owned(),
                pointee_size: 4,
            })
            .collect(),
    }
}

fn binding(path: &str, usage: Usage, resource: Resource) -> Binding {
    Binding {
        path: path.to_owned(),
        set: 0,
        index: 0,
        usage,
        resource,
    }
}

#[test]
fn a_path_of_two_parameters_is_ambiguous_when_one_of_them_is_used() {
    let texture = |usage| binding("map", usage, Resource::SampledTexture);
    let (used, unused) = (Usage::Used, Usage::Unused);
    assert_eq!(ambiguous(&[texture(used)], None), None);
    assert_eq!(ambiguous(&[texture(unused), texture(unused)], None), None);
    for usages in [(used, unused), (unused, used), (used, used)] {
        let bindings = [texture(usages.0), texture(usages.1)];
        assert_eq!(ambiguous(&bindings, None), Some("map"));
    }
}

#[test]
fn plain_values_and_pointers_share_the_paths_of_the_other_parameters() {
    let globals = |values: &[&str], pointers: &[&str]| {
        let block = block(values, pointers);
        binding("", Usage::Used, Resource::UniformBuffer(block))
    };
    let map = binding("map", Usage::Unused, Resource::SampledTexture);
    assert_eq!(ambiguous(&[globals(&["a", "b.a"], &["c"])], None), None);
    assert_eq!(
        ambiguous(&[globals(&["b.a", "b.a"], &[])], None),
        Some("b.a")
    );
    assert_eq!(ambiguous(&[globals(&["a"], &["a"])], None), Some("a"));
    assert_eq!(ambiguous(&[map, globals(&["map"], &[])], None), Some("map"));
    let immediates = block(&["a"], &[]);
    assert_eq!(ambiguous(&[], Some(&immediates)), None);
    assert_eq!(
        ambiguous(&[globals(&["a"], &[])], Some(&immediates)),
        Some("a")
    );
}

#[test]
fn a_constant_buffer_of_one_value_is_one_parameter() {
    let scale = || {
        let resource = Resource::UniformBuffer(block(&["scale"], &[]));
        binding("scale", Usage::Used, resource)
    };
    assert_eq!(ambiguous(&[scale()], None), None);
    assert_eq!(ambiguous(&[scale(), scale()], None), Some("scale"));
}
