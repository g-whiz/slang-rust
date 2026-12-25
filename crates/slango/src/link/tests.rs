use super::compose::{Repeated, ambiguity};
use super::{LinkOptions, Specialization, TypeConformance, quoted};
use crate::ErrorKind;
use crate::layout::{
    Binding, PlainValue, Pointer, Resource, Role, Scalar, Shape, UniformBlock, Usage, repeated_path,
};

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

fn globals(usage: Usage, values: &[&str], pointers: &[&str]) -> Binding {
    binding("", usage, Resource::UniformBuffer(block(values, pointers)))
}

#[test]
fn a_path_repeats_only_when_two_used_parameters_have_it() {
    let (used, unused) = (Usage::Used, Usage::Unused);
    let texture = |usage| binding("map", usage, Resource::SampledTexture);
    for usages in [(used, unused), (unused, used), (unused, unused)] {
        assert_eq!(
            repeated_path(&[texture(usages.0), texture(usages.1)], None),
            None
        );
    }
    assert_eq!(
        repeated_path(&[texture(used), texture(used)], None),
        Some("map")
    );
    assert_eq!(
        repeated_path(&[texture(used), globals(used, &["map"], &[])], None),
        Some("map")
    );
    assert_eq!(
        repeated_path(&[globals(used, &["a", "b.a"], &["c"])], None),
        None
    );
    assert_eq!(
        repeated_path(&[globals(used, &["b.a", "b.a"], &[])], None),
        Some("b.a")
    );
    assert_eq!(
        repeated_path(&[globals(used, &["a"], &["a"])], None),
        Some("a")
    );
    let immediates = block(&["a"], &[]);
    assert_eq!(repeated_path::<Binding>(&[], Some(&immediates)), None);
    assert_eq!(
        repeated_path(&[globals(used, &["a"], &[])], Some(&immediates)),
        Some("a")
    );
}

#[test]
fn the_name_of_a_block_is_no_path_that_a_program_sets() {
    let of = |values: &[&str]| {
        let resource = Resource::UniformBuffer(block(values, &[]));
        binding("p", Usage::Used, resource)
    };
    let buffer = binding("p", Usage::Used, Resource::SampledTexture);
    assert_eq!(repeated_path(&[of(&["p.a"]), of(&["p.b"])], None), None);
    assert_eq!(repeated_path(&[of(&["p.a"]), buffer], None), None);
    assert_eq!(repeated_path(&[of(&["p"])], None), None);
    assert_eq!(
        repeated_path(&[of(&["p.a"]), of(&["p.a"])], None),
        Some("p.a")
    );
}

#[test]
fn a_repeated_global_name_refuses_each_entry_point_that_uses_it() {
    let repeated = [Repeated {
        name: "x".to_owned(),
        modules: vec!["one".to_owned(), "two".to_owned()],
    }];
    let refused = |bindings: &[Binding]| {
        ambiguity(Role::Kernel, "fill", bindings, None, &repeated)
            .map(|rejection| (rejection.kind, rejection.detail))
    };
    let expected = Some((
        ErrorKind::InvalidArgument,
        "the kernel `fill` cannot be used, because the link has several global parameters named `x`, which come from the modules `one`, `two` or their imports, so give each of them a name of its own".to_owned(),
    ));
    let used = Usage::Used;
    assert_eq!(refused(&[globals(used, &["x.a"], &[])]), expected);
    assert_eq!(refused(&[globals(used, &["y", "x"], &[])]), expected);
    assert_eq!(
        refused(&[binding("x.map", used, Resource::SampledTexture)]),
        expected
    );
    assert_eq!(refused(&[globals(Usage::Unused, &["x.a"], &[])]), None);
    assert_eq!(refused(&[globals(used, &["xy", "y.x"], &[])]), None);
}
