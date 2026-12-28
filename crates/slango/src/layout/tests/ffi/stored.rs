use std::iter;

use slang_compiler::{
    CompileTarget, Component, EntryPoint, GlobalSession, Session, SpecializationArg, Target,
};

use super::super::super::{Role, stored_resource};
use crate::layout::RayTracingStage;

/// The targets of the devices that store a resource as an address.
const TARGETS: [CompileTarget; 3] = [
    CompileTarget::ShaderHostCallable,
    CompileTarget::CudaSource,
    CompileTarget::Ptx,
];

/// A structure with a resource, one with none, and one with a handle.
const TYPES: &str = "
struct Held { float weight; StructuredBuffer<float> values; };
struct Plain { float weight; float3 colour[2]; };
struct Handled { DescriptorHandle<StructuredBuffer<float>> values; };
";

/// Returns what the search finds for the entry point of `role` in the module of
/// `source`, linked with the module of `other` when given, on each of
/// [`TARGETS`]. No target generates code.
fn search(source: &str, other: Option<&str>, role: Role) -> Option<String> {
    search_with(source, other, None, role)
}

/// Returns what [`search`] does, for the program that gives its type parameter
/// the type `argument`, when it is given.
fn search_with(
    source: &str,
    other: Option<&str>,
    argument: Option<&str>,
    role: Role,
) -> Option<String> {
    let [cpu, cuda, ptx] = TARGETS.map(|target| search_on(target, source, other, argument, role));
    assert_eq!(cpu, cuda, "the targets give one answer for {source}");
    assert_eq!(cpu, ptx, "the targets give one answer for {source}");
    cpu
}

/// Returns what [`search_with`] does, on the target `target` alone.
fn search_on(
    target: CompileTarget,
    source: &str,
    other: Option<&str>,
    argument: Option<&str>,
    role: Role,
) -> Option<String> {
    let source = format!("{TYPES}{source}");
    let global = GlobalSession::new().expect("a global session");
    let session = Session::builder(&global)
        .target(Target::new(target))
        .build()
        .expect("a session");
    let load = |name: &str, text: &str| {
        session
            .load_module_from_source(name, format!("{name}.slang"), text)
            .unwrap_or_else(|error| panic!("the module `{name}` compiles: {error}\n{text}"))
            .into_value()
    };
    let module = load("searched", &source);
    let other = other.map(|text| load("other", text));
    let entry_points = module
        .entry_points()
        .expect("the entry points")
        .collect::<slang_compiler::Result<Vec<EntryPoint>>>()
        .expect("each entry point");
    let components: Vec<Component<'_>> = [&module]
        .into_iter()
        .chain(&other)
        .map(Component::Module)
        .chain(entry_points.iter().map(Component::EntryPoint))
        .collect();
    let target = session.target_index(0).expect("the target");
    let composed = session
        .compose(&components)
        .expect("the composition")
        .into_value();
    let composed = match argument {
        Some(name) => {
            let layout = composed.layout(target).expect("the layout").into_value();
            let ty = layout.find_type_by_name(name).expect("the lookup");
            composed
                .specialize(&[SpecializationArg::Type(ty.expect("the type exists"))])
                .expect("the specialization")
                .into_value()
        }
        None => composed,
    };
    let program = composed.link().expect("the program").into_value();
    let subject = format!("the {} `run`", role.noun());
    stored_resource(&program, target, 0, role, &subject).expect("the search of the parameters")
}

/// Returns the source of a kernel with the global parameters `globals` and the
/// `uniform` parameters `uniforms`.
fn kernel(globals: &str, uniforms: &str) -> String {
    format!("{globals}\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid run({uniforms}) {{}}\n")
}

/// Asserts that the search finds in `source` the words `found` for the parameter
/// `parameter`.
fn assert_found(source: &str, parameter: &str, found: &str) {
    assert_eq!(
        search(source, None, Role::Kernel).as_deref(),
        Some(message(parameter, found).as_str()),
        "{source}"
    );
}

fn message(parameter: &str, found: &str) -> String {
    format!(
        "the parameter `{parameter}` of the kernel `run` leads to memory that holds {found}, and a device of the type `Cpu` or `Cuda` stores a resource in memory as an address, which slango cannot check, so declare the resource as a parameter or in a parameter block"
    )
}

const HELD: &str = "a structured buffer in the field `values` of the type `Held`";

#[test]
fn a_resource_in_an_element_is_found_in_every_form_of_a_structured_buffer() {
    for form in [
        "StructuredBuffer",
        "RWStructuredBuffer",
        "AppendStructuredBuffer",
        "ConsumeStructuredBuffer",
        "RasterizerOrderedStructuredBuffer",
    ] {
        assert_found(&kernel(&format!("{form}<Held> items;"), ""), "items", HELD);
    }
}

#[test]
fn a_buffer_with_a_resource_in_its_elements_is_found_wherever_it_is_declared() {
    for (globals, uniforms, parameter) in [
        (
            "struct Block { float gain; StructuredBuffer<Held> items; }; ConstantBuffer<Block> block;",
            "",
            "block.items",
        ),
        (
            "struct Inner { StructuredBuffer<Held> items; }; struct Block { Inner inner; }; ParameterBlock<Block> block;",
            "",
            "block.inner.items",
        ),
        (
            "struct Inner { StructuredBuffer<Held> items; }; struct Block { ParameterBlock<Inner> inner; }; ParameterBlock<Block> block;",
            "",
            "block.inner.items",
        ),
        ("StructuredBuffer<Held> items[2];", "", "items"),
        (
            "cbuffer Named { StructuredBuffer<Held> items; }",
            "",
            "Named.items",
        ),
        ("", "uniform StructuredBuffer<Held> items", "items"),
        (
            "struct Block { StructuredBuffer<Held> items; };",
            "uniform float gain, uniform ConstantBuffer<Block> block",
            "block.items",
        ),
        (
            "StructuredBuffer<Plain> before; StructuredBuffer<Held> items;",
            "",
            "items",
        ),
    ] {
        assert_found(&kernel(globals, uniforms), parameter, HELD);
    }
}

#[test]
fn every_kind_of_resource_in_an_element_is_found() {
    for (resource, what) in [
        ("StructuredBuffer<float> held", "a structured buffer"),
        ("RWStructuredBuffer<float> held", "a structured buffer"),
        ("AppendStructuredBuffer<float> held", "a structured buffer"),
        ("ByteAddressBuffer held", "a byte-address buffer"),
        ("RWByteAddressBuffer held", "a byte-address buffer"),
        ("Texture2D<float> held", "a texture"),
        ("RWTexture3D<float4> held", "a texture"),
        ("SamplerState held", "a sampler"),
        ("ConstantBuffer<Plain> held", "a constant buffer"),
        ("TextureBuffer<Plain> held", "a texture buffer"),
        ("Buffer<float> held", "a typed buffer"),
        ("GLSLShaderStorageBuffer<Plain> held", "a storage buffer"),
        ("__DynamicResource held", "a resource"),
        (
            "RaytracingAccelerationStructure held",
            "an acceleration structure",
        ),
        ("StructuredBuffer<float> held[2][3]", "a structured buffer"),
    ] {
        let source = kernel(
            &format!("struct Item {{ uint id; {resource}; }}; StructuredBuffer<Item> items;"),
            "",
        );
        assert_found(
            &source,
            "items",
            &format!("{what} in the field `held` of the type `Item`"),
        );
    }
}

#[test]
fn a_resource_at_any_depth_of_an_element_is_found() {
    for (globals, found) in [
        (
            "StructuredBuffer<StructuredBuffer<float>> items;",
            "a structured buffer as a value of the type `StructuredBuffer<float, DefaultDataLayout>`",
        ),
        (
            "struct Inner { Held held[2]; }; struct Item { Inner inner; }; StructuredBuffer<Item> items;",
            "a structured buffer in the field `inner.held.values` of the type `Item`",
        ),
        (
            "struct Item : Held { uint id; }; StructuredBuffer<Item> items;",
            "a structured buffer in the field `values` of the type `Item`",
        ),
        (
            "struct Box<T> { T value; }; StructuredBuffer<Box<Held>> items;",
            "a structured buffer in the field `value.values` of the type `Box<Held>`",
        ),
        (
            "struct Item { Tuple<float, StructuredBuffer<float>> both; }; StructuredBuffer<Item> items;",
            "a structured buffer in the field `both` of the type `Item`",
        ),
    ] {
        assert_found(&kernel(globals, ""), "items", found);
    }
}

#[test]
fn a_resource_behind_a_pointer_is_found_at_any_depth() {
    for (globals, found) in [
        ("uniform Held* items;", HELD),
        ("uniform Held** items;", HELD),
        ("uniform Ptr<Held, Access.Read> items;", HELD),
        (
            "uniform ConstantBuffer<Plain>* items;",
            "a constant buffer as a value of the type `ConstantBuffer<Plain, DefaultDataLayout>`",
        ),
        (
            "struct Second { Held* held; }; struct First { Second* second; }; uniform First* items;",
            HELD,
        ),
        (
            "struct Item { Held* held; }; StructuredBuffer<Item> items;",
            HELD,
        ),
        (
            "struct Item { Optional<Held*> held; }; StructuredBuffer<Item> items;",
            HELD,
        ),
        (
            "struct Node { Node* next; Held* held; }; uniform Node* items;",
            HELD,
        ),
    ] {
        assert_found(&kernel(globals, ""), "items", found);
    }
    assert_found(
        &kernel(
            "struct Node { Node* next; StructuredBuffer<float> values; }; ConstantBuffer<Node> node;",
            "",
        ),
        "node.next",
        "a structured buffer in the field `values` of the type `Node`",
    );
}

#[test]
fn a_resource_behind_a_handle_is_found() {
    for globals in [
        "uniform DescriptorHandle<StructuredBuffer<Held>> items;",
        "uniform DescriptorHandle<ConstantBuffer<Held>> items;",
        "uniform DescriptorHandle<TextureBuffer<Held>> items;",
        "struct Item { DescriptorHandle<StructuredBuffer<Held>> held; }; StructuredBuffer<Item> items;",
        "uniform Optional<DescriptorHandle<StructuredBuffer<Held>>> items;",
    ] {
        assert_found(&kernel(globals, ""), "items", HELD);
    }
}

#[test]
fn a_type_that_another_module_exports_is_searched() {
    let source = kernel(
        "public interface IItem {}; public struct Empty : IItem { public float weight; };
public extern struct Item : IItem = Empty;
StructuredBuffer<Item> items;",
        "",
    );
    assert_eq!(search(&source, None, Role::Kernel), None);
    let other = "import searched;
public struct Full : IItem { public StructuredBuffer<float> values; };
public export struct Item : IItem = Full;
";
    assert_eq!(
        search(&source, Some(other), Role::Kernel),
        Some(message(
            "items",
            "a structured buffer in the field `values` of the type `Item`"
        ))
    );
}

#[test]
fn every_field_of_a_value_in_an_optional_is_searched() {
    for (ty, holder) in [
        ("Optional<Held>", "Optional<Held>"),
        ("Optional<Optional<Held*>>", "Held"),
        ("Optional<Optional<Optional<Held*>>>", "Held"),
    ] {
        let source = kernel(&format!("StructuredBuffer<{ty}> items;"), "");
        let found = search(&source, None, Role::Kernel).expect("the resource is found");
        let start = format!(
            "the parameter `items` of the kernel `run` leads to memory that holds a structured buffer in the field `values` of the type `{holder}`"
        );
        assert!(found.starts_with(&start), "{ty}: {found}");
        let source = kernel(
            &format!("StructuredBuffer<{}> items;", ty.replace("Held", "Plain")),
            "",
        );
        assert_eq!(search(&source, None, Role::Kernel), None, "{ty}");
    }
}

#[test]
fn a_type_that_another_module_exports_is_searched_in_an_optional_and_a_list() {
    const ITEM: &str = "public interface IItem {}; public struct Empty : IItem {}; public extern struct Item : IItem = Empty; struct Node { Item item; Node* next; };";
    let export = |field: &str| {
        format!(
            "import searched; public struct Given : IItem {{ public float weight; {field} }}; public export struct Item : IItem = Given;"
        )
    };
    let full = export("public StructuredBuffer<float> values;");
    let plain = export("");
    for (parameter, is_found) in [
        ("StructuredBuffer<Optional<Item>> items;", true),
        ("StructuredBuffer<Optional<Item*>> items;", true),
        ("uniform Optional<Item*> items;", true),
        ("StructuredBuffer<Optional<Optional<Item*>>> items;", true),
        ("uniform Node* items;", true),
        ("StructuredBuffer<Node> items;", true),
        ("uniform Optional<Item> items;", false),
    ] {
        let source = kernel(&format!("{ITEM} {parameter}"), "");
        let found = search(&source, Some(&full), Role::Kernel);
        assert_eq!(found.is_some(), is_found, "{parameter}: {found:?}");
        assert_eq!(
            search(&source, Some(&plain), Role::Kernel),
            None,
            "{parameter}"
        );
    }
}

#[test]
fn an_interface_in_memory_is_found_with_a_reason_of_its_own() {
    const SHAPES: &str = "interface IShape {}; struct Soft : IShape { float weight; }; struct Box<T : IShape> { T shape; };";
    for (globals, holder) in [
        (
            "StructuredBuffer<IShape> items;",
            "as a value of the type `IShape`",
        ),
        (
            "struct Item { float weight; IShape shapes[2]; }; RWStructuredBuffer<Item> items;",
            "in the field `shapes` of the type `Item`",
        ),
        (
            "struct Item { IShape shape; }; uniform Item* items;",
            "in the field `shape` of the type `Item`",
        ),
    ] {
        let source = kernel(&format!("{SHAPES} {globals}"), "");
        assert_eq!(
            search(&source, None, Role::Kernel),
            Some(format!(
                "the parameter `items` of the kernel `run` leads to memory that holds an interface {holder}, and slango cannot see which types implement it, one of which can hold a resource, and a device of the type `Cpu` or `Cuda` stores a resource in memory as an address, which slango cannot check, so use a concrete type, or an `extern` type or a generic parameter that a link replaces by one"
            ))
        );
    }
    for globals in [
        "StructuredBuffer<Box<Soft>> items;",
        "ConstantBuffer<IShape> shape; ParameterBlock<IShape> other;",
    ] {
        let source = kernel(&format!("{SHAPES} {globals}"), "");
        assert_eq!(search(&source, None, Role::Kernel), None, "{globals}");
    }
}

/// Returns the structure `T0` with the field `inner`, and `levels` structures
/// `T1` and on, each with the one before it as its field.
fn nested_types(inner: &str, levels: usize) -> String {
    iter::once(format!("struct T0 {{ {inner} }};"))
        .chain((1..=levels).map(|level| format!("struct T{level} {{ T{} inner; }};", level - 1)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn a_type_that_nests_deeper_than_the_search_is_found() {
    let nested = |levels: usize| {
        let types = nested_types("float weight;", levels);
        kernel(&format!("{types} StructuredBuffer<T{levels}> items;"), "")
    };
    assert_eq!(search(&nested(40), None, Role::Kernel), None);
    assert_eq!(
        search(&nested(80), None, Role::Kernel).as_deref(),
        Some(
            "the parameter `items` of the kernel `run` leads to memory that has types nested deeper than the 64 levels in which slango looks for a resource, and a device of the type `Cpu` or `Cuda` stores a resource in memory as an address, which slango cannot check"
        )
    );
}

/// Returns the structure `N0` with the fields `end`, and `links` structures `N1`
/// and on, each with a field that leads to the one before it. The type of that
/// field is `link` with the name of the structure in place of `@`.
fn linked_types(end: &str, links: usize, link: &str) -> String {
    iter::once(format!("struct N0 {{ {end} }};"))
        .chain((1..=links).map(|index| {
            let next = link.replace('@', &format!("N{}", index - 1));
            format!("struct N{index} {{ {next} next; }};")
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn a_chain_of_pointers_or_handles_is_followed_to_its_end_or_found_too_deep() {
    const DEEP: &str = "leads to memory that has types nested deeper than the 64 levels";
    let through = |link: &str, end: &str, links: usize| {
        let types = linked_types(end, links, link);
        let source = kernel(&format!("{types} StructuredBuffer<N{links}> items;"), "");
        search(&source, None, Role::Kernel)
    };
    for (link, near, far) in [
        ("@*", 30, 40),
        ("DescriptorHandle<StructuredBuffer<@>>", 20, 25),
    ] {
        assert_eq!(through(link, "float weight;", near), None, "{near} links");
        assert_eq!(
            through(link, "SamplerState state;", near),
            Some(message(
                "items",
                "a sampler in the field `state` of the type `N0`"
            ))
        );
        let deep = through(link, "float weight;", far).expect("the chain is too deep");
        assert!(deep.contains(DEEP), "{far} links: {deep}");
    }
}

#[test]
fn a_tuple_behind_many_links_counts_as_one_with_a_handle() {
    const HANDLE: &str = "which can be a `DescriptorHandle` that Slang shows as its resource";
    for (links, is_wrapped) in [(7, false), (8, true)] {
        let end = "Tuple<float, StructuredBuffer<float>> both;";
        let types = linked_types(end, links, "@*");
        let source = kernel(&format!("{types} uniform N{links}* items;"), "");
        let found = search(&source, None, Role::Kernel).expect("the resource is found");
        assert_eq!(found.contains(HANDLE), is_wrapped, "{links} links: {found}");
    }
}

#[test]
fn a_type_behind_two_links_is_named_without_its_type_arguments() {
    const BOX: &str = "struct Box<T> { T value; }; struct Linked { Box<Held>* next; };";
    for (parameter, name) in [
        ("StructuredBuffer<Box<Held>> items;", "Box<Held>"),
        ("StructuredBuffer<Linked> items;", "Box"),
    ] {
        assert_found(
            &kernel(&format!("{BOX} {parameter}"), ""),
            "items",
            &format!("a structured buffer in the field `value.values` of the type `{name}`"),
        );
    }
}

#[test]
fn the_levels_count_from_the_memory_and_not_from_the_parameter() {
    for inner in ["float weight;", "StructuredBuffer<float> values;"] {
        let types = nested_types(inner, 80);
        let source = kernel(&format!("{types} ConstantBuffer<T80> block;"), "");
        assert_eq!(search(&source, None, Role::Kernel), None, "{inner}");
    }
}

#[test]
fn a_value_in_memory_that_slang_does_not_describe_is_found() {
    const VIEW: &str = "struct Item { float weight; TensorView<float> view; };";
    for (globals, holder) in [
        (
            "StructuredBuffer<Item> items;",
            "a value of the type `TensorView<float>` in the field `view` of the type `Item`",
        ),
        (
            "uniform Item* items;",
            "a value of the type `TensorView<float>` in the field `view` of the type `Item`",
        ),
        (
            "interface IItem {}; type_param T : IItem; StructuredBuffer<T> items;",
            "a value of the type `T`",
        ),
    ] {
        let source = kernel(&format!("{VIEW} {globals}"), "");
        let found = search(&source, None, Role::Kernel).expect("the value is found");
        let start = format!(
            "the parameter `items` of the kernel `run` leads to memory that holds {holder} that Slang does not describe"
        );
        assert!(found.starts_with(&start), "`{found}` starts with `{start}`");
    }
    let source = kernel("uniform TensorView<float> view;", "");
    assert_eq!(search(&source, None, Role::Kernel), None);
}

#[test]
fn a_tuple_or_a_conditional_with_a_handle_is_found_with_advice_of_its_own() {
    for (globals, found) in [
        (
            "struct Item { Tuple<float, DescriptorHandle<StructuredBuffer<float>>> both; }; StructuredBuffer<Item> items;",
            "a structured buffer in the field `both` of the type `Item`",
        ),
        (
            "struct Item { Conditional<DescriptorHandle<StructuredBuffer<float>>, true> held; }; StructuredBuffer<Item> items;",
            "a structured buffer in the field `held` of the type `Item`",
        ),
    ] {
        assert_eq!(
            search(&kernel(globals, ""), None, Role::Kernel),
            Some(format!(
                "the parameter `items` of the kernel `run` leads to memory that holds {found}, which can be a `DescriptorHandle` that Slang shows as its resource in a `Tuple`, in a `Conditional`, or as the argument of a type parameter, and a device of the type `Cpu` or `Cuda` stores a resource in memory as an address, which slango cannot check, so declare the handle as a field of a structure, and any other resource as a parameter or in a parameter block"
            ))
        );
    }
}

/// Asserts that the search finds the words `found` for the parameter `items` of a
/// kernel with `globals`, a value that Slang does not describe, with `advice`.
fn assert_undescribed(globals: &str, found: &str, advice: &str) {
    let text = search(&kernel(globals, ""), None, Role::Kernel);
    let expected = format!(
        "the parameter `items` of the kernel `run` leads to memory that holds {found} that Slang does not describe and that can hold a resource, and a device of the type `Cpu` or `Cuda` stores a resource in memory as an address, which slango cannot check, so {advice}"
    );
    assert_eq!(text.as_deref(), Some(expected.as_str()), "{globals}");
}

const DESCRIBED: &str = "use a type that Slang describes, such as a structure of numbers";

#[test]
fn an_array_without_a_length_in_memory_is_found() {
    const TYPES: &str = "struct H { uint count; float x[]; }; struct Vec<T> { uint n; T d[]; }; struct Rows { float x[][4]; }; struct None { float x[0]; };";
    const IN_H: &str = " in the field `x` of the type `H`";
    let value = |ty: &str| format!(" as a value of the type `{ty}`");
    for (globals, found) in [
        ("uniform H* items;", IN_H.to_owned()),
        ("StructuredBuffer<H*> items;", IN_H.to_owned()),
        (
            "uniform DescriptorHandle<StructuredBuffer<H*>> items;",
            IN_H.to_owned(),
        ),
        (
            "ConstantBuffer<Vec<float>*> items;",
            " in the field `d` of the type `Vec<float>`".to_owned(),
        ),
        ("uniform Ptr<float[]> items;", value("float[]")),
        (
            "StructuredBuffer<Tuple<uint, float[]>> items;",
            value("Tuple<uint, float[]>"),
        ),
        (
            "StructuredBuffer<Optional<float[]>> items;",
            value("Optional<float[]>"),
        ),
        (
            "StructuredBuffer<Conditional<float[], true>> items;",
            value("Conditional<float[], 1>"),
        ),
        (
            "uniform Vec<float3>* items;",
            " in the field `d` of the type `Vec<vector<float,3>>`".to_owned(),
        ),
        (
            "uniform Vec<DescriptorHandle<StructuredBuffer<float>>>* items;",
            " in the field `d` of the type `Vec<DescriptorHandle<StructuredBuffer<float, DefaultDataLayout>>>`"
                .to_owned(),
        ),
        (
            "uniform Rows* items;",
            " in the field `x` of the type `Rows`".to_owned(),
        ),
        (
            "uniform None* items;",
            " in the field `x` of the type `None`".to_owned(),
        ),
    ] {
        let text = search(
            &kernel(&format!("{TYPES} {globals}"), ""),
            None,
            Role::Kernel,
        );
        let expected = format!(
            "the parameter `items` of the kernel `run` leads to memory that holds an array without a length{found}, and a device of the type `Cpu` or `Cuda` stores such an array in memory as an address, which slango cannot check, so declare the items as a `StructuredBuffer` or a pointer that is a parameter, or give the array a fixed length above 0"
        );
        assert_eq!(text.as_deref(), Some(expected.as_str()), "{globals}");
    }
}

#[test]
fn a_native_string_and_a_native_reference_in_memory_are_found() {
    const BOX: &str = "struct Box<T> { T value; }; struct Named { float weight; NativeString text; }; struct Outer { Named named; };";
    const STRING: &str = "a value of the type `NativeString`";
    let boxed = format!("{STRING} in the field `value` of the type `Box<NativeString>`");
    let named = format!("{STRING} in the field `text` of the type `Named`");
    let reference = "a value of the type `NativeRef<float>`";
    for (globals, found) in [
        ("StructuredBuffer<NativeString> items;", STRING.to_owned()),
        ("StructuredBuffer<Named> items;", named.clone()),
        ("StructuredBuffer<Box<NativeString>> items;", boxed.clone()),
        ("uniform Box<NativeString>* items;", boxed),
        (
            "StructuredBuffer<Outer> items;",
            format!("{STRING} in the field `named.text` of the type `Outer`"),
        ),
        (
            "StructuredBuffer<Conditional<NativeString, true>> items;",
            format!("{STRING} in the type `Conditional<NativeString, 1>`"),
        ),
        (
            "StructuredBuffer<Optional<NativeString>> items;",
            format!("{STRING} in the type `Optional<NativeString>`"),
        ),
        (
            "StructuredBuffer<Tuple<float, NativeString>> items;",
            format!("{STRING} in the type `Tuple<float, NativeString>`"),
        ),
        (
            "uniform DescriptorHandle<ConstantBuffer<Named>> items;",
            named,
        ),
        (
            "StructuredBuffer<NativeRef<float>> items;",
            reference.to_owned(),
        ),
        (
            "uniform Box<NativeRef<float>>* items;",
            format!("{reference} in the field `value` of the type `Box<NativeRef<float>>`"),
        ),
    ] {
        assert_undescribed(&format!("{BOX} {globals}"), &found, DESCRIBED);
    }
}

#[test]
fn a_pair_of_a_value_and_its_differential_in_memory_is_found() {
    const VALUES: &str = "struct Box<T> { T value; }; interface IShape {}; struct D : IDifferentiable { float a; no_diff StructuredBuffer<float> s; }; struct Text : IDifferentiable { float a; no_diff NativeString s; }; struct Reference : IDifferentiable { float a; no_diff NativeRef<int> s; }; struct Shaped : IDifferentiable { float a; no_diff IShape s; }; struct Pointed : IDifferentiable { float a; no_diff StructuredBuffer<float>* s; }; struct K { uint4 pad; DifferentialPair<D> d; }; struct Q : IDifferentiablePtrType { typealias Differential = Q; float* p; };";
    const FIELDS: &str = "use a structure with separate fields for the value of the type `T` and the differential of the type `T.Differential`, from which the shader makes the pair with";
    let pair = "a value of the type `DifferentialPair<D>`";
    for (globals, found) in [
        ("StructuredBuffer<DifferentialPair<D>> items;", pair),
        (
            "StructuredBuffer<DifferentialPair<Text>> items;",
            "a value of the type `DifferentialPair<Text>`",
        ),
        (
            "StructuredBuffer<DifferentialPair<Reference>> items;",
            "a value of the type `DifferentialPair<Reference>`",
        ),
        (
            "StructuredBuffer<DifferentialPair<Shaped>> items;",
            "a value of the type `DifferentialPair<Shaped>`",
        ),
        (
            "StructuredBuffer<DifferentialPair<Pointed>> items;",
            "a value of the type `DifferentialPair<Pointed>`",
        ),
        (
            "StructuredBuffer<DifferentialPair<float>> items;",
            "a value of the type `DifferentialPair<float>`",
        ),
        (
            "StructuredBuffer<K> items;",
            "a value of the type `DifferentialPair<D>` in the field `d` of the type `K`",
        ),
        (
            "StructuredBuffer<Box<DifferentialPair<D>>> items;",
            "a value of the type `DifferentialPair<D>` in the field `value` of the type `Box<DifferentialPair<D>>`",
        ),
        ("uniform DifferentialPair<D>* items;", pair),
        (
            "uniform DescriptorHandle<StructuredBuffer<DifferentialPair<D>>> items;",
            pair,
        ),
    ] {
        let advice = format!("{FIELDS} `diffPair`");
        assert_undescribed(&format!("{VALUES} {globals}"), found, &advice);
    }
    assert_undescribed(
        &format!("{VALUES} StructuredBuffer<DifferentialPtrPair<Q>> items;"),
        "a value of the type `DifferentialPtrPair<Q>`",
        &format!("{FIELDS} its constructor"),
    );
}

#[test]
fn a_cooperative_vector_in_memory_is_found() {
    for (globals, found) in [
        (
            "struct E { CoopVec<float, 2> v; float* p; uint2 b; }; StructuredBuffer<E> items;",
            "a value of the type `CoopVec<float, 2>` in the field `v` of the type `E`",
        ),
        (
            "struct E { CoopVec<float, 4> v; uint4 a; }; StructuredBuffer<E> items;",
            "a value of the type `CoopVec<float, 4>` in the field `v` of the type `E`",
        ),
        (
            "StructuredBuffer<CoopVec<float, 4>> items;",
            "a value of the type `CoopVec<float, 4>`",
        ),
        (
            "uniform CoopVec<half, 8>* items;",
            "a value of the type `CoopVec<half, 8>`",
        ),
    ] {
        let text = search(&kernel(globals, ""), None, Role::Kernel);
        let expected = format!(
            "the parameter `items` of the kernel `run` leads to memory that holds {found}, whose size Slang does not show, so that the shader reads what follows it from another place than reflection shows, so use a structure with an array of the numbers, from which the shader sets each element of the `CoopVec`"
        );
        assert_eq!(text.as_deref(), Some(expected.as_str()), "{globals}");
    }
}

#[test]
fn an_empty_structure_and_a_type_of_the_user_with_a_name_of_slang_are_not_found() {
    const OWN: &str = "struct Box<T> { T value; }; struct Empty {}; namespace Own { struct NativeString { int getLength() { return 1; } void* getBuffer() { return nullptr; } }; struct NativeRef<T> {}; struct DifferentialPair<T> {}; }";
    for globals in [
        "StructuredBuffer<Box<Empty>> items;",
        "uniform Box<Empty>* items;",
        "StructuredBuffer<Box<Own::NativeString>> items;",
        "StructuredBuffer<Box<Own::NativeRef<float>>> items;",
        "StructuredBuffer<Own::DifferentialPair<float>> items;",
        "StructuredBuffer<Conditional<NativeString, false>> items;",
        "uniform Empty empty;",
        "uniform Box<Empty> empty[2];",
        "uniform Optional<Empty> empty;",
        "ConstantBuffer<Empty> empty;",
        "ParameterBlock<Box<Empty>> empty;",
        "uniform Own::NativeString text;",
        "uniform Optional<Own::DifferentialPair<float>> pair;",
        "ConstantBuffer<Box<Own::NativeRef<float>>> reference;",
        "uniform Conditional<NativeString, false> text;",
        "ConstantBuffer<Box<Conditional<CoopVec<float, 4>, false>>> vector;",
        "uniform Tuple<> nothing;",
        "ConstantBuffer<Box<Tuple<>>> nothing;",
        "uniform TensorView<float> view;",
        "uniform Box<TensorView<float>> view;",
        "ConstantBuffer<Box<TensorView<float>>> view;",
    ] {
        let source = kernel(&format!("{OWN} {globals}"), "");
        assert_eq!(search(&source, None, Role::Kernel), None, "{globals}");
    }
}

/// Returns the message for a value of the type `ty` in the parameter `parameter`
/// of `subject`, with what to declare instead.
fn hidden_message(parameter: &str, subject: &str, ty: &str, advice: &str) -> String {
    format!(
        "the parameter `{parameter}` of {subject} holds a value of the type `{ty}`, whose size Slang does not show, so that the shader reads what follows it from another place than reflection shows, so {advice}"
    )
}

#[test]
fn a_value_with_a_hidden_size_is_found_anywhere_in_a_parameter() {
    const TYPES: &str = "struct Box<T> { T value; }; struct Named { float weight; NativeString text; float* next; }; struct More : Named { float a; };";
    const STRING: &str = "NativeString";
    for (globals, uniforms, parameter, ty) in [
        ("uniform NativeString item;", "", "item", STRING),
        (
            "uniform float a; uniform NativeString item; uniform float* b;",
            "",
            "item",
            STRING,
        ),
        ("uniform Named item;", "", "item.text", STRING),
        ("uniform More item;", "", "item.text", STRING),
        ("uniform Box<Named> item;", "", "item.value.text", STRING),
        ("uniform NativeString item[2];", "", "item", STRING),
        ("uniform Named item[2][3];", "", "item.text", STRING),
        ("uniform Optional<NativeString> item;", "", "item", STRING),
        ("uniform Optional<Named> item;", "", "item.text", STRING),
        (
            "uniform Tuple<float, NativeString> item;",
            "",
            "item",
            STRING,
        ),
        (
            "uniform Conditional<NativeString, true> item;",
            "",
            "item",
            STRING,
        ),
        ("ConstantBuffer<NativeString> item;", "", "item", STRING),
        ("ConstantBuffer<Named> item;", "", "item.text", STRING),
        ("ParameterBlock<Named> item;", "", "item.text", STRING),
        (
            "ParameterBlock<Box<ConstantBuffer<Named>>> item;",
            "",
            "item.value.text",
            STRING,
        ),
        (
            "cbuffer Item { float a; NativeString text; };",
            "",
            "Item.text",
            STRING,
        ),
        ("", "uniform NativeString item", "item", STRING),
        (
            "",
            "uniform float a, uniform Named item",
            "item.text",
            STRING,
        ),
        ("", "ConstantBuffer<Named> item", "item.text", STRING),
    ] {
        let source = kernel(&format!("{TYPES} {globals}"), uniforms);
        assert_eq!(
            search(&source, None, Role::Kernel),
            Some(hidden_message(parameter, "the kernel `run`", ty, DESCRIBED)),
            "{globals} {uniforms}"
        );
    }
}

#[test]
fn each_type_with_a_hidden_size_is_found_in_a_parameter_with_its_advice() {
    const SLOT: &str =
        "struct Q : IDifferentiablePtrType { typealias Differential = Q; float* p; };";
    const FIELDS: &str = "use a structure with separate fields for the value of the type `T` and the differential of the type `T.Differential`, from which the shader makes the pair with";
    let pair = format!("{FIELDS} `diffPair`");
    let pointers = format!("{FIELDS} its constructor");
    let vector = "use a structure with an array of the numbers, from which the shader sets each element of the `CoopVec`";
    for (ty, advice) in [
        ("NativeString", DESCRIBED),
        ("NativeRef<float>", DESCRIBED),
        ("HitObject", DESCRIBED),
        ("DifferentialPair<float>", &pair),
        ("DifferentialPtrPair<Q>", &pointers),
        ("CoopVec<float, 4>", vector),
        ("CoopVec<half, 8>", vector),
    ] {
        let source = kernel(&format!("{SLOT} uniform {ty} item;"), "");
        assert_eq!(
            search(&source, None, Role::Kernel),
            Some(hidden_message("item", "the kernel `run`", ty, advice)),
            "{ty}"
        );
    }
}

#[test]
fn a_type_with_a_hidden_size_is_found_through_a_link_or_a_type_parameter() {
    const ITEM: &str = "public interface IItem {}; public struct Empty : IItem {}; public extern struct Item : IItem = Empty; uniform Item item;";
    const GIVEN: &str = "import searched; public struct Given : IItem { public NativeString text; }; public export struct Item : IItem = Given;";
    let expected = hidden_message("item.text", "the kernel `run`", "NativeString", DESCRIBED);
    let source = kernel(ITEM, "");
    assert_eq!(search(&source, None, Role::Kernel), None);
    assert_eq!(
        search(&source, Some(GIVEN), Role::Kernel),
        Some(expected.clone())
    );

    let source = kernel(
        "interface IItem {}; struct Empty : IItem {}; struct Given : IItem { NativeString text; }; type_param T : IItem; uniform T item;",
        "",
    );
    let given = |ty: &str| search_with(&source, None, Some(ty), Role::Kernel);
    assert_eq!(given("Empty"), None);
    assert_eq!(given("Given"), Some(expected));
}

#[test]
fn a_type_with_a_hidden_size_in_the_code_alone_is_not_found() {
    let source = "RWStructuredBuffer<float> results;
[Differentiable] float square(float x) { return x * x; }
[shader(\"compute\")]
[numthreads(1, 1, 1)]
void run()
{
    let vector = CoopVec<float, 4>(results[0]);
    let pair = diffPair(results[1], 1.0);
    results[0] = vector[1] + fwd_diff(square)(pair).d;
}
";
    assert_eq!(search(source, None, Role::Kernel), None);
}

#[test]
fn a_type_parameter_is_searched_as_the_type_that_the_program_gives() {
    const TYPES: &str = "interface IItem {}; struct Full : IItem { StructuredBuffer<float> values; }; struct Light : IItem { float weight; }; type_param T : IItem;";
    for globals in [
        "StructuredBuffer<T> items;",
        "StructuredBuffer<Optional<T>> items;",
        "uniform DescriptorHandle<StructuredBuffer<T>> items;",
        "uniform DescriptorHandle<ConstantBuffer<T>> items;",
        "uniform Optional<DescriptorHandle<StructuredBuffer<T>>> items;",
    ] {
        let source = kernel(&format!("{TYPES} {globals}"), "");
        let found = search_with(&source, None, Some("Full"), Role::Kernel)
            .unwrap_or_else(|| panic!("the resource is found in {globals}"));
        let part =
            "leads to memory that holds a structured buffer in the field `values` of the type ";
        assert!(found.contains(part), "{globals}: {found}");
        let found = search_with(&source, None, Some("Light"), Role::Kernel);
        assert_eq!(found, None, "{globals}");
    }
}

#[test]
fn a_handle_as_the_argument_of_a_type_parameter_is_found_with_advice_of_its_own() {
    const BOX: &str = "struct Box<U> { U value; }; type_param T;";
    const HANDLE: &str = "a structured buffer";
    const ADVICE: &str = "so declare the handle as a field of a structure, and any other resource as a parameter or in a parameter block";
    for globals in [
        "StructuredBuffer<T> items;",
        "StructuredBuffer<Box<T>> items;",
        "StructuredBuffer<T[2]> items;",
        "StructuredBuffer<Optional<T>> items;",
        "uniform T* items;",
    ] {
        let source = kernel(&format!("{BOX} {globals}"), "");
        let given = |ty: &str| search_with(&source, None, Some(ty), Role::Kernel);
        let found = given("DescriptorHandle<StructuredBuffer<float>>").expect("it is found");
        assert!(found.contains(HANDLE), "{globals}: {found}");
        assert!(found.ends_with(ADVICE), "{globals}: {found}");
        assert_eq!(given("float"), None, "{globals}");
        let found = given("Held").expect("it is found");
        assert!(!found.ends_with(ADVICE), "{globals}: {found}");
    }
}

#[test]
fn a_resource_that_no_memory_holds_is_not_found() {
    for (globals, uniforms) in [
        (
            "StructuredBuffer<float> values; RWStructuredBuffer<Plain> items;",
            "",
        ),
        (
            "ParameterBlock<Held> block; ConstantBuffer<Held> constants;",
            "",
        ),
        (
            "struct Block { Held held[2]; ParameterBlock<Held> inner; }; ParameterBlock<Block> block;",
            "",
        ),
        (
            "",
            "uniform Held held, uniform StructuredBuffer<float> values",
        ),
        (
            "uniform DescriptorHandle<StructuredBuffer<float>> handle;",
            "",
        ),
        ("StructuredBuffer<Handled> items;", ""),
        (
            "StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>[2]> items;",
            "",
        ),
        (
            "StructuredBuffer<Optional<DescriptorHandle<StructuredBuffer<float>>>> items;",
            "",
        ),
        ("uniform Plain* items; uniform void* other;", ""),
        (
            "struct Node { Node* next; float weight; }; uniform Node* items; StructuredBuffer<Node> nodes;",
            "",
        ),
        (
            "struct Item { Plain items[2][3]; }; uniform Item* items;",
            "",
        ),
        ("uniform float items[];", ""),
        ("StructuredBuffer<float> items[];", ""),
        (
            "enum Kind { One }; struct Item { Kind kind; Atomic<int> count; bool on; float3x3 turn; Tuple<float, uint2> both; Optional<float> weight; }; StructuredBuffer<Item> items;",
            "",
        ),
    ] {
        let source = kernel(globals, uniforms);
        assert_eq!(search(&source, None, Role::Kernel), None, "{source}");
    }
}

#[test]
fn a_global_parameter_of_a_ray_tracing_stage_is_searched() {
    let role = Role::RayTracing(RayTracingStage::RayGeneration);
    let generation =
        |globals: &str| format!("{globals}\n[shader(\"raygeneration\")]\nvoid run() {{}}\n");
    let found = search(&generation("StructuredBuffer<Held> items;"), None, role);
    assert_eq!(
        found,
        Some(message("items", HELD).replace("the kernel", "the ray generation entry point"))
    );
    assert_eq!(
        search(&generation("ParameterBlock<Held> block;"), None, role),
        None
    );
    assert_eq!(
        search(&generation("uniform NativeString item;"), None, role),
        Some(hidden_message(
            "item",
            "the ray generation entry point `run`",
            "NativeString",
            DESCRIBED
        ))
    );
}

#[test]
fn a_uniform_parameter_with_a_hidden_size_of_a_ray_tracing_entry_point_is_found() {
    const BOX: &str = "struct Box<T> { T value; }; struct Empty {};";
    let role = Role::RayTracing(RayTracingStage::RayGeneration);
    let generation = |parameters: &str| {
        let source = format!("{BOX}\n[shader(\"raygeneration\")]\nvoid run({parameters}) {{}}\n");
        search(&source, None, role)
    };
    for (parameters, parameter) in [
        ("uniform NativeString own", "own"),
        ("uniform Box<NativeString> own", "own.value"),
        ("uniform Optional<Box<NativeString>> own", "own.value"),
    ] {
        assert_eq!(
            generation(parameters),
            Some(hidden_message(
                parameter,
                "the ray generation entry point `run`",
                "NativeString",
                DESCRIBED
            )),
            "{parameters}"
        );
    }
    assert_eq!(generation("uniform Box<Empty> own"), None);
}

/// Returns the message for an `Optional` in an `Optional` that the parameter
/// `parameter` holds at `place`, or that it leads to in memory at `place`.
fn repeated_message(parameter: &str, place: &str) -> String {
    let memory = if place.is_empty() {
        ""
    } else {
        "leads to memory that "
    };
    format!(
        "the parameter `{parameter}` of the kernel `run` {memory}holds an `Optional` in an `Optional`{place}, for which Slang shows the size of one `Optional`, so that the shader reads what follows it from another place than reflection shows, so use one `Optional`, or a structure with the value and flags of its own"
    )
}

#[test]
fn an_optional_in_an_optional_with_a_wrong_size_is_found_anywhere_in_a_parameter() {
    const TYPES: &str = "struct Empty {}; struct Maybe<T> { Optional<T> value; }; struct Box<T> { T value; }; struct Pack<each T> { Tuple<expand each T> values; }; struct Base { Optional<Optional<float>> weight; }; struct Derived : Base { float size; }; typealias Weight = Optional<float>; enum Kind { One }; struct Kept { no_diff Optional<Optional<float>> weight; };";
    for (ty, path) in [
        ("Optional<Optional<float>>", ""),
        ("Optional<Optional<Optional<float>>>", ""),
        ("Optional<Optional<Empty>>", ""),
        ("Optional<Optional<Kind>>", ""),
        ("Optional<Optional<Tuple<float, bool>>>", ""),
        ("Optional<Optional<float>>[2]", ""),
        ("Optional<Weight>", ""),
        ("Maybe<Optional<uint>>", "value"),
        ("Box<Maybe<Weight>>[2][3]", "value.value"),
        ("Derived", "weight"),
        ("Kept", "weight"),
        ("Optional<Box<Optional<Weight>>>", "value"),
        ("Conditional<Optional<Weight>, true>", ""),
        ("Optional<Conditional<Optional<Weight>, true>>", ""),
        ("Tuple<float, Optional<Optional<float>>>", ""),
        ("Tuple<uint2, Tuple<float, Optional<Weight>[2][3]>>", ""),
        ("Tuple<float, Conditional<Optional<Weight>, true>>", ""),
        ("Pack<float, Optional<Weight>>", "values"),
    ] {
        let forms = if ty == "Optional<Optional<float>>" {
            3
        } else {
            1
        };
        let words = |full: &str| {
            if path.is_empty() {
                format!(" as a value of the type `{full}`")
            } else {
                format!(" in the field `{path}` of the type `{full}`")
            }
        };
        let own = if path.is_empty() {
            "item".to_owned()
        } else {
            format!("item.{path}")
        };
        for (globals, uniforms) in [
            (format!("uniform {ty} item;"), String::new()),
            (format!("ConstantBuffer<{ty}> item;"), String::new()),
            (String::new(), format!("uniform {ty} item")),
        ]
        .into_iter()
        .take(forms)
        {
            let found = search(
                &kernel(&format!("{TYPES} {globals}"), &uniforms),
                None,
                Role::Kernel,
            );
            assert_eq!(
                found,
                Some(repeated_message(&own, "")),
                "{globals}{uniforms}"
            );
        }
        for globals in [
            format!("StructuredBuffer<{ty}> item;"),
            format!("uniform {ty}* item;"),
            format!("uniform DescriptorHandle<StructuredBuffer<{ty}>> item;"),
        ]
        .into_iter()
        .take(forms)
        {
            let found = search(
                &kernel(&format!("{TYPES} {globals}"), ""),
                None,
                Role::Kernel,
            );
            let found = found.unwrap_or_else(|| panic!("`{globals}` is refused"));
            let (start, rest) = found.split_once("of the type `").expect("the type");
            let end = rest.split_once("`, for which").expect("the reason").1;
            let expected = repeated_message("item", &words("TYPE"));
            assert_eq!(
                format!("{start}of the type `TYPE`, for which{end}"),
                expected,
                "{globals}"
            );
        }
    }
}

#[test]
fn an_optional_with_the_right_size_is_not_found() {
    const TYPES: &str = "struct Box<T> { T value; }; struct Maybe<T> { Optional<T> value; }; typealias Weight = Optional<float>; namespace Own { struct Optional<T> { T value; bool is_set; }; }";
    for ty in [
        "Optional<float>",
        "Optional<Optional<float*>>",
        "Optional<Optional<Optional<float*>>>",
        "Maybe<Optional<float*>>",
        "Tuple<Optional<Optional<float*>>, float>",
        "Optional<Box<Weight>>",
        "Optional<Tuple<float, bool>>",
        "Optional<Tuple<Weight, bool>>",
        "Optional<Weight[2]>",
        "Optional<Conditional<Weight, true>>",
        "Tuple<float, Weight>",
        "Tuple<float, Optional<Tuple<float, bool>>>",
        "Tuple<float, Own::Optional<Own::Optional<float>>>",
        "Own::Optional<Own::Optional<float>>",
        "Conditional<Optional<Weight>, false>",
        "Conditional<Weight, true>",
    ] {
        for globals in [
            format!("uniform {ty} item;"),
            format!("StructuredBuffer<{ty}> item;"),
            format!("uniform {ty}* item;"),
        ] {
            let source = kernel(&format!("{TYPES} {globals}"), "");
            assert_eq!(search(&source, None, Role::Kernel), None, "{globals}");
        }
    }
}

#[test]
fn an_optional_in_an_optional_is_found_with_the_type_that_a_link_or_the_program_gives() {
    for (declared, is_found) in [
        ("Optional<Optional<T>>", true),
        ("Optional<T>", false),
        ("T", false),
    ] {
        let source = kernel(
            &format!("type_param T; StructuredBuffer<{declared}> items;"),
            "",
        );
        let found = search_with(&source, None, Some("Optional<float>"), Role::Kernel);
        assert_eq!(found.is_some(), is_found, "{declared}: {found:?}");
        let source = kernel(
            &format!("extern struct Item; StructuredBuffer<{declared}> items;")
                .replace('T', "Item"),
            "",
        );
        let other = "public export struct Item = Optional<float>;";
        let found = search(&source, Some(other), Role::Kernel);
        assert_eq!(found.is_some(), is_found, "{declared}: {found:?}");
    }
}

#[test]
fn an_optional_of_a_type_that_stands_for_a_pointer_is_found_anywhere_in_a_parameter() {
    const BOX: &str = "struct Box<U> { U value; };";
    let words = |parameter: &str, place: Option<&str>| {
        let (memory, place) = match place {
            Some(place) => ("leads to memory that ", format!(" {place}")),
            None => ("", String::new()),
        };
        format!(
            "the parameter `{parameter}` of the kernel `run` {memory}holds an `Optional` of a type that stands for a pointer{place}, for which Slang shows a flag that the shader does not have, so that the shader reads what follows it from another place than reflection shows, so use an `Optional` that names the pointer, such as `Optional<float*>`, or the pointer alone, which can be null"
        )
    };
    for (globals, parameter, place) in [
        ("uniform Optional<T> item;", "item", None),
        ("uniform Box<Optional<T>> item[2];", "item.value", None),
        ("ConstantBuffer<Optional<T>> item;", "item", None),
        ("uniform Tuple<float, Optional<T>> item;", "item", None),
        ("uniform Tuple<float, Optional<T>[2]> item;", "item", None),
        ("uniform Optional<Optional<T>> item;", "item", None),
        (
            "StructuredBuffer<Optional<T>> item;",
            "item",
            Some("as a value of the type `Optional<T>`"),
        ),
        (
            "uniform Box<Optional<T>>* item;",
            "item",
            Some("in the field `value` of the type `Box<Optional<T>>`"),
        ),
        (
            "uniform DescriptorHandle<StructuredBuffer<Optional<T>>> item;",
            "item",
            Some("as a value of the type `Optional<T>`"),
        ),
    ] {
        let source = kernel(&format!("{BOX} type_param T; {globals}"), "");
        let expected = words(parameter, place);
        for argument in ["Ptr<uint>", "Optional<Ptr<uint>>"] {
            let found = search_with(&source, None, Some(argument), Role::Kernel);
            assert_eq!(found.as_ref(), Some(&expected), "{globals} with {argument}");
        }
        assert_eq!(
            search_with(&source, None, Some("float"), Role::Kernel).is_some(),
            globals.contains("Optional<Optional<"),
            "{globals}"
        );
    }
    let source = kernel(
        "extern struct Item; StructuredBuffer<Optional<Item>> item;",
        "",
    );
    let place = Some("as a value of the type `Optional<Item>`");
    for given in ["uint*", "Optional<uint*>"] {
        let other = format!("public export struct Item = {given};");
        let found = search(&source, Some(&other), Role::Kernel);
        assert_eq!(found, Some(words("item", place)), "{given}");
    }
    let source = kernel("uniform Optional<Conditional<uint*, true>> item;", "");
    assert_eq!(
        search(&source, None, Role::Kernel),
        Some(words("item", None))
    );
}

#[test]
fn a_pointer_that_a_type_stands_for_is_not_found_where_slang_shows_the_right_size() {
    const TYPES: &str = "struct Box<U> { U value; }; struct Maybe<U> { Optional<U> value; }; struct Holder { uint* value; }; typealias Address = uint*; extern struct Item = uint*;";
    for ty in [
        "Optional<uint*>",
        "Optional<Address>",
        "Maybe<uint*>",
        "Optional<Item*>",
        "Optional<Box<Item>>",
        "Optional<Item[2]>",
        "Optional<Holder>",
        "Optional<Tuple<uint*, bool>>",
        "Tuple<uint*, bool>",
        "Tuple<float, Tuple<uint*, bool>>",
        "Tuple<float, Optional<Tuple<uint*, bool>>>",
        "Tuple<float, Optional<uint*>>",
        "Tuple<Item, bool>",
        "Item",
    ] {
        for globals in [
            format!("uniform {ty} item;"),
            format!("StructuredBuffer<{ty}> item;"),
        ] {
            let source = kernel(&format!("{TYPES} {globals}"), "");
            assert_eq!(search(&source, None, Role::Kernel), None, "{globals}");
        }
    }
}

/// Returns what the search finds on CUDA for the kernel `run` of `source`, which
/// must be the same for both of its targets.
fn search_on_cuda(source: &str) -> Option<String> {
    let [text, ptx] = [CompileTarget::CudaSource, CompileTarget::Ptx]
        .map(|target| search_on(target, source, None, None, Role::Kernel));
    assert_eq!(text, ptx, "the targets give one answer for {source}");
    text
}

/// Returns what the search finds for the kernel of `source` in the code for the CPU.
fn search_on_the_cpu(source: &str) -> Option<String> {
    search_on(TARGETS[0], source, None, None, Role::Kernel)
}

/// Returns the message for the parameter `parameter`, whose value or, when `value`
/// is given, that value of its memory is moved by `cause`.
fn moved(parameter: &str, value: Option<&str>, cause: &str) -> String {
    let start = value.map_or("is".to_owned(), |value| {
        format!("leads to memory that holds {value}")
    });
    format!(
        "the parameter `{parameter}` of the kernel `run` {start} at another place in the code for a device of the type `Cuda` than Slang shows, because that code {cause}"
    )
}

/// The cause and the advice for the type `ty` of small floats.
fn small(ty: &str) -> String {
    format!(
        "aligns the type `{ty}` like one of its numbers, so use an array of the numbers, from which the shader sets each element"
    )
}

/// The cause and the advice for the matrix type `ty`.
fn by_columns(ty: &str) -> String {
    format!(
        "stores the `column_major` matrix `{ty}` by rows, so use a `row_major` matrix, or declare the matrix as a global parameter or in a `ConstantBuffer`"
    )
}

#[test]
fn a_vector_or_matrix_of_small_floats_is_found_on_cuda_where_its_alignment_is_wrong() {
    let dimensions = 2..=4;
    for (scalar, lengths) in [
        ("BFloat16", &[4][..]),
        ("FloatE4M3", &[2, 4]),
        ("FloatE5M2", &[2, 4]),
        ("half", &[]),
        ("float", &[]),
    ] {
        let mut types: Vec<(String, u32)> = (1..=4)
            .map(|length| (format!("vector<{scalar}, {length}>"), length))
            .collect();
        for rows in dimensions.clone() {
            for columns in dimensions.clone() {
                let matrix = format!("matrix<{scalar}, {rows}, {columns}>");
                types.push((format!("row_major {matrix}"), columns));
                types.push((format!("column_major {matrix}"), rows));
            }
        }
        let mut accepted = Vec::new();
        for (index, (ty, length)) in types.into_iter().enumerate() {
            let holder = format!("struct Item{index} {{ uint8_t first; {ty} value; }};");
            let buffer = format!("{holder} StructuredBuffer<Item{index}> items{index};");
            if lengths.contains(&length) {
                let found = search_on(TARGETS[1], &kernel(&buffer, ""), None, None, Role::Kernel);
                assert!(found.is_some(), "{ty}");
                accepted.push(format!("{holder} uniform Item{index}* pointer{index};"));
            } else {
                accepted.push(buffer);
            }
        }
        let found = search_on(
            TARGETS[1],
            &kernel(&accepted.join("\n"), ""),
            None,
            None,
            Role::Kernel,
        );
        assert_eq!(found, None, "{scalar}");
    }
}

#[test]
fn a_value_that_small_floats_move_is_found_anywhere_in_a_parameter() {
    const TYPES: &str = "typealias Small = vector<BFloat16, 4>; struct Item { uint8_t first; Small value; }; struct Tail { Small value; uint8_t last; };";
    for (globals, uniforms, parameter, value) in [
        (
            "uniform uint8_t first; uniform Small item;",
            "",
            "item",
            None,
        ),
        ("uniform Item item;", "", "item.value", None),
        ("uniform Item item[2];", "", "item[0].value", None),
        ("uniform Tail item[2];", "", "item[1]", None),
        ("uniform Tuple<uint8_t, Small> item;", "", "item.1", None),
        ("uniform Optional<Item> item;", "", "item.0.value", None),
        ("ConstantBuffer<Item> item;", "", "item.value", None),
        ("ParameterBlock<Item> item;", "", "item.value", None),
        (
            "",
            "uniform float first, uniform uint8_t second, uniform Small item",
            "item",
            None,
        ),
        ("", "uniform ConstantBuffer<Item> item", "item.value", None),
        (
            "StructuredBuffer<Item> item;",
            "",
            "item",
            Some("the field `value` of the type `Item`"),
        ),
        (
            "StructuredBuffer<Tail> item;",
            "",
            "item",
            Some("values of the type `Tail`"),
        ),
        (
            "StructuredBuffer<Optional<Small>> item;",
            "",
            "item",
            Some("values of the type `Optional<vector<BFloat16,4>>`"),
        ),
        (
            "uniform Item* pointer; StructuredBuffer<Item> item;",
            "",
            "item",
            Some("the field `value` of the type `Item`"),
        ),
        (
            "uniform DescriptorHandle<StructuredBuffer<Item>> item;",
            "",
            "item",
            Some("the field `value` of the type `Item`"),
        ),
    ] {
        let source = kernel(&format!("{TYPES} {globals}"), uniforms);
        let expected = moved(parameter, value, &small("vector<BFloat16,4>"));
        assert_eq!(
            search_on_cuda(&source),
            Some(expected),
            "{globals} {uniforms}"
        );
    }
}

#[test]
fn small_floats_that_move_no_value_are_not_found() {
    const TYPES: &str =
        "typealias Small = vector<BFloat16, 4>; struct Pair { Small first; Small second; };";
    for globals in [
        "StructuredBuffer<Small> items;",
        "StructuredBuffer<vector<FloatE5M2, 2>[3]> items;",
        "StructuredBuffer<Pair> items;",
        "uniform Pair items[2];",
        "uniform Small item;",
        "ConstantBuffer<vector<FloatE4M3, 4>> items;",
        "uniform Small* items;",
        "uniform BFloat16 items[4];",
        "struct Item { uint8_t first; BFloat16 value[4]; }; StructuredBuffer<Item> items;",
    ] {
        let source = kernel(&format!("{TYPES} {globals}"), "");
        assert_eq!(search_on_cuda(&source), None, "{globals}");
    }
}

#[test]
fn a_column_major_matrix_is_found_among_the_uniform_parameters_on_cuda_when_it_moves_a_value() {
    for (scalar, unmoved) in [
        ("float", &[][..]),
        ("int", &[]),
        ("uint8_t", &[]),
        ("bool", &[]),
        ("half", &[(2, 4), (4, 2)]),
        ("double", &[(2, 4), (4, 2)]),
    ] {
        let (mut types, mut all, mut accepted) = (String::new(), Vec::new(), Vec::new());
        for rows in 2..=4 {
            for columns in 2..=4 {
                let ty = format!("Item{rows}{columns}");
                let holder = format!(
                    "struct {ty} {{ uint8_t first; column_major matrix<{scalar}, {rows}, {columns}> value; uint8_t last; }};\n"
                );
                let uniform = format!("uniform {ty} item{rows}{columns}");
                if rows == columns || unmoved.contains(&(rows, columns)) {
                    accepted.push(uniform.clone());
                } else {
                    let source = kernel(&holder, &uniform);
                    let found = search_on(TARGETS[1], &source, None, None, Role::Kernel);
                    assert!(found.is_some(), "{scalar} {ty}");
                }
                types += &holder;
                all.push(uniform);
            }
        }
        for (target, uniforms) in [(TARGETS[1], accepted), (TARGETS[0], all)] {
            let source = kernel(&types, &uniforms.join(", "));
            let found = search_on(target, &source, None, None, Role::Kernel);
            assert_eq!(found, None, "{scalar}");
        }
    }
}

#[test]
fn a_value_that_a_column_major_matrix_moves_is_found_with_its_place() {
    const TYPES: &str = "struct Box<T> { uint8_t first; T value; };";
    const NAME: &str = "matrix<float,3,4,MatrixLayoutMode.ColumnMajor>";
    let ty = "column_major float3x4";
    for (globals, uniforms, parameter) in [
        (
            "",
            format!("uniform float first, uniform {ty} item"),
            "item",
        ),
        ("", format!("uniform Box<{ty}> item[2]"), "item[0].value"),
        ("", format!("uniform Tuple<float, {ty}> item"), "item.1"),
        (
            "uniform Box<column_major float3x4> other;",
            format!("uniform Box<{ty}> item"),
            "item.value",
        ),
    ] {
        let source = kernel(&format!("{TYPES} {globals}"), &uniforms);
        let expected = moved(parameter, None, &by_columns(NAME));
        assert_eq!(search_on_cuda(&source), Some(expected), "{uniforms}");
    }
    let count = "extern static const int COUNT;";
    let source = kernel(
        count,
        "uniform float first, uniform column_major matrix<float, 3, COUNT> item",
    );
    let other = Some("export public static const int COUNT = 4;");
    let found = search_on(
        CompileTarget::CudaSource,
        &source,
        other,
        None,
        Role::Kernel,
    );
    assert!(found.is_some_and(|found| found.contains("the parameter `item`")));
}

#[test]
fn a_column_major_matrix_that_moves_no_value_is_not_found() {
    const TYPES: &str = "struct Box<T> { uint8_t first; T value; };";
    let ty = "column_major float3x4";
    for (globals, uniforms) in [
        (
            format!("uniform float first; uniform {ty} item;"),
            String::new(),
        ),
        (format!("uniform Box<{ty}> item;"), String::new()),
        (String::new(), format!("uniform {ty} item")),
        (
            String::new(),
            format!("uniform ConstantBuffer<Box<{ty}>> item"),
        ),
        (
            String::new(),
            format!("uniform ParameterBlock<Box<{ty}>> item"),
        ),
        (
            String::new(),
            format!("uniform StructuredBuffer<Box<{ty}>> item"),
        ),
        (String::new(), format!("uniform Box<{ty}>* item")),
        (
            String::new(),
            format!("uniform float first, uniform {ty} item[2]"),
        ),
        (
            String::new(),
            "uniform float first, uniform row_major float3x4 item".to_owned(),
        ),
    ] {
        let source = kernel(&format!("{TYPES} {globals}"), &uniforms);
        assert_eq!(
            search(&source, None, Role::Kernel),
            None,
            "{globals} {uniforms}"
        );
    }
}

#[test]
fn a_ray_tracing_entry_point_is_searched_for_small_floats_and_not_for_columns() {
    let role = Role::RayTracing(RayTracingStage::RayGeneration);
    for (ty, is_found) in [
        ("vector<BFloat16, 4>", true),
        ("column_major float3x4", false),
    ] {
        let source = format!(
            "[shader(\"raygeneration\")] void run(uniform uint8_t first, uniform {ty} item) {{}}"
        );
        let found = search_on(CompileTarget::Ptx, &source, None, None, role);
        assert_eq!(found.is_some(), is_found, "{ty}: {found:?}");
    }
}

/// Types whose layout behind a pointer the tests compare with the one in the code
/// for CUDA.
const POINTEES: &str = "
struct Tail { uint a; uint8_t b; }; struct Wide { float4 a; uint8_t b; };
struct Rows { column_major float3x4 m; }; struct Columns { column_major half4x3 m; };
struct Derived : Tail { uint8_t d; }; enum Kind { A, B }; enum Small : uint8_t { C, D };
struct Empty {};
";

/// Returns a kernel with a pointer to a structure with a field of the type `ty`
/// between two of `uint8_t`.
fn behind_a_pointer(ty: &str) -> String {
    kernel(
        &format!(
            "{POINTEES} struct Item {{ uint8_t before; {ty} value; uint8_t behind; }}; uniform Item* item;"
        ),
        "",
    )
}

#[test]
fn a_pointee_is_found_on_each_processor_where_a_field_is_at_another_place() {
    for (ty, is_found_on_the_cpu) in [
        ("float2", false),
        ("float4", false),
        ("float16_t4", false),
        ("half3", false),
        ("half3[2]", false),
        ("float2[2][3]", false),
        ("float4[2]", false),
        ("float2x2", false),
        ("float3x4", false),
        ("Columns", false),
        ("Conditional<float4, true>", false),
        ("Optional<uint8_t>", true),
        ("Optional<double>", true),
        ("Optional<float4>", false),
        ("Tuple<uint8_t, float2>", false),
        ("bool", true),
        ("bool[3]", true),
        ("Tail", true),
        ("Tail[2]", true),
        ("Wide", true),
        ("Derived", true),
    ] {
        let source = behind_a_pointer(ty);
        assert!(search_on_cuda(&source).is_some(), "{ty}");
        let found = search_on_the_cpu(&source);
        assert_eq!(found.is_some(), is_found_on_the_cpu, "{ty}: {found:?}");
    }
}

#[test]
fn a_pointee_with_the_right_places_is_not_found() {
    for ty in [
        "float",
        "half",
        "uint16_t",
        "int64_t",
        "float1",
        "float3",
        "float3[2]",
        "Rows",
        "vector<BFloat16, 4>[2]",
        "Optional<float>",
        "Optional<Tail>",
        "Tuple<float, bool>",
        "float4*",
        "Kind",
        "Small",
        "Empty",
    ] {
        let found = search_on_cuda(&behind_a_pointer(ty));
        assert_eq!(found, None, "{ty}");
    }
    for ty in [
        "float4",
        "float4[2]",
        "half4",
        "float3x4",
        "Tail",
        "float4*",
        "void",
    ] {
        let source = kernel(&format!("{POINTEES} uniform {ty}* item;"), "");
        assert_eq!(search_on_cuda(&source), None, "a pointer to {ty}");
    }
}

#[test]
fn a_moved_field_of_a_pointee_is_found_with_its_cause_and_advice_that_helps() {
    const ALIGN: &str = "so order the fields of the structure or add padding fields, so that each value of the type starts at a multiple of";
    for (wrong, value, cause, right) in [
        (
            "uint8_t p; float4 a; uint8_t b;",
            "the field `a` of the type `Item`",
            format!("aligns the type `vector<float,4>` to 16 bytes, but Slang to 4, {ALIGN} 16 bytes and the size of the structure is one as well, or pass the values in a `StructuredBuffer`"),
            "float4 a; uint8_t p; uint8_t b; uint8_t rest[14];",
        ),
        (
            "float2 a; uint b;",
            "values of the type `Item`",
            format!("aligns the type `vector<float,2>` to 8 bytes, but Slang to 4, {ALIGN} 8 bytes and the size of the structure is one as well, or pass the values in a `StructuredBuffer`"),
            "float2 a; uint b; uint rest;",
        ),
        (
            "half3 a; half b;",
            "the field `b` of the type `Item`",
            "stores the type `vector<half,3>` in 8 bytes, but Slang shows 6, so use vectors of 4 numbers in its place".to_owned(),
            "half4 a; half b; half rest;",
        ),
        (
            "bool a; bool b;",
            "the field `b` of the type `Item`",
            "stores the type `bool` in 1 byte, but Slang shows 4, so use a `uint8_t` or a `uint` in its place".to_owned(),
            "uint8_t a; uint8_t b;",
        ),
        (
            "Tail a; uint8_t b;",
            "the field `b` of the type `Item`",
            "stores the type `Tail` in 8 bytes, but Slang shows 5, so add padding fields to its end, or pass the values in a `StructuredBuffer`".to_owned(),
            "Full a; uint8_t b;",
        ),
    ] {
        let pointer = |fields: &str| {
            kernel(
                &format!(
                    "{POINTEES} struct Full {{ uint a; uint8_t b; uint8_t rest[3]; }}; struct Item {{ {fields} }}; uniform Item* item;"
                ),
                "",
            )
        };
        let expected = moved("item", Some(value), &cause);
        assert_eq!(search_on_cuda(&pointer(wrong)), Some(expected), "{wrong}");
        assert_eq!(search_on_cuda(&pointer(right)), None, "{right}");
    }
}

#[test]
fn a_moved_field_is_found_behind_every_pointer_and_in_no_other_memory() {
    const TYPES: &str =
        "struct Item { uint8_t first; float4 value; }; struct Link { uint count; Item* items; };";
    for (globals, is_found) in [
        ("uniform Item* item;", true),
        ("uniform Link item;", true),
        ("ConstantBuffer<Link> item;", true),
        ("uniform Link* item;", true),
        ("StructuredBuffer<Link> item;", true),
        ("StructuredBuffer<Item> other; uniform Item* item;", true),
        ("extern struct Given = Item; uniform Given* item;", true),
        ("StructuredBuffer<Item> item;", false),
        ("ConstantBuffer<Item> item;", false),
        ("uniform Item item;", false),
    ] {
        let found = search_on_cuda(&kernel(&format!("{TYPES} {globals}"), ""));
        assert_eq!(found.is_some(), is_found, "{globals}: {found:?}");
    }
}

#[test]
fn a_handle_of_every_resource_behind_a_pointer_is_found() {
    for (resource, bytes, bytes_on_the_cpu) in [
        ("StructuredBuffer<float>", 16, 16),
        ("RWStructuredBuffer<float>", 16, 16),
        ("AppendStructuredBuffer<float>", 32, 32),
        ("ConsumeStructuredBuffer<float>", 32, 32),
        ("ByteAddressBuffer", 16, 16),
        ("RWByteAddressBuffer", 16, 16),
        ("Buffer<float4>", 8, 16),
        ("RWBuffer<float4>", 8, 16),
        ("Texture2D<float4>", 8, 8),
        ("RWTexture2D<float4>", 8, 8),
        ("Sampler2D<float4>", 8, 8),
        ("SamplerState", 8, 8),
        ("SamplerComparisonState", 8, 8),
        ("RaytracingAccelerationStructure", 8, 8),
        ("ConstantBuffer<Tail>", 8, 8),
        ("TextureBuffer<Tail>", 8, 8),
    ] {
        let handle = format!("DescriptorHandle<{resource}>");
        let words = |bytes: u64, is_texel_buffer_on_the_cpu: bool| {
            let advice = if bytes == 32 || is_texel_buffer_on_the_cpu {
                "use a handle to a `StructuredBuffer` or an `RWStructuredBuffer` in its place, and pass the handles in a `StructuredBuffer`"
            } else {
                "pass the handles in a `StructuredBuffer`"
            };
            format!("in {bytes} bytes, but Slang shows 0, so {advice}")
        };
        let is_texel_buffer = bytes != bytes_on_the_cpu;
        let alone = kernel(&format!("{POINTEES} uniform {handle}* item;"), "");
        for (source, place) in [
            (
                behind_a_pointer(&handle),
                "holds the field `value` of the type `Item`",
            ),
            (alone, "holds values of the type `DescriptorHandle<"),
        ] {
            for (text, words) in [
                (search_on_cuda(&source), words(bytes, false)),
                (
                    search_on_the_cpu(&source),
                    words(bytes_on_the_cpu, is_texel_buffer),
                ),
            ] {
                let text = text.unwrap_or_else(|| panic!("{source}"));
                assert!(text.contains(place), "{resource}: {text}");
                assert!(text.ends_with(&words), "{resource}: {text}");
            }
        }
        let elements = format!(
            "{POINTEES} struct Item {{ uint8_t before; {handle} value; uint8_t behind; }}; StructuredBuffer<Item> item;"
        );
        let elements = kernel(&elements, "");
        assert_eq!(search_on_cuda(&elements), None, "{resource}");
        assert_eq!(search_on_the_cpu(&elements), None, "{resource}");
    }
}

/// Structures that the tests of the fields and the elements of `Row` use as fields.
const PARTS: &str = "enum E { A, B }; struct Tail { float x; uint8_t y; }; struct Wide { float* x; uint y; }; struct Two { float2 x; float y; }; struct Padded { float* vertices; uint count; uint padding; };\n";

const FLOAT2: &str = "aligns the type `vector<float,2>` to 8 bytes, but Slang to 4, so";
const FLOAT4: &str = "aligns the type `vector<float,4>` to 16 bytes, but Slang to 4, so";
const BOOL: &str = "stores the type `bool` in 1 byte, but Slang shows 4, so";
const HALF3: &str = "stores the type `vector<half,3>` in 8 bytes, but Slang shows 6, so";
const TUPLE: &str = "lays out a `Tuple` or an `Optional` behind a pointer otherwise, so";

/// Asserts that a pointer to a structure `Row` with the fields `fields` is found on
/// CUDA with the words `place` and `cause`.
fn assert_row_is_found(fields: &str, place: &str, cause: &str) {
    let globals = format!("{PARTS}struct Row {{ {fields} }}; uniform Row* item;");
    let text = search_on_cuda(&kernel(&globals, "")).unwrap_or_else(|| panic!("{fields}"));
    assert!(text.contains(place), "{fields}: {text}");
    assert!(text.contains(cause), "{fields}: {text}");
}

#[test]
fn a_pointer_to_fields_at_other_places_is_found_with_the_field_on_cuda() {
    for (fields, field, cause) in [
        ("float r; float4 c;", "c", FLOAT4),
        ("uint id; float2 uv;", "uv", FLOAT2),
        ("float3 position; float2 uv; float3 normal;", "uv", FLOAT2),
        (
            "float a; double2 b;",
            "b",
            "aligns the type `vector<double,2>` to 16 bytes, but Slang to 8",
        ),
        ("float3 a; double b; float4 c;", "c", FLOAT4),
        ("float3 a[2]; float4 b;", "b", FLOAT4),
        (
            "uint8_t p; half2 a;",
            "a",
            "aligns the type `vector<half,2>` to 4 bytes, but Slang to 2",
        ),
        (
            "uint8_t p; int8_t4 a;",
            "a",
            "aligns the type `vector<int8_t,4>` to 4 bytes, but Slang to 1",
        ),
        ("uint n; Two pairs[2];", "pairs[1]", FLOAT2),
        ("Two v[2];", "v[1]", FLOAT2),
        ("Two v; float b;", "b", FLOAT2),
        (
            "float f; row_major float3x4 m;",
            "m",
            "RowMajor>` to 16 bytes, but Slang to 4",
        ),
        (
            "Tail tail; uint8_t m;",
            "m",
            "stores the type `Tail` in 8 bytes, but Slang shows 5",
        ),
        (
            "Wide i[2]; uint m;",
            "m",
            "stores the type `Wide` in 16 bytes, but Slang shows 12",
        ),
        ("Tuple<float, float2> t; float b;", "t.1", TUPLE),
        ("Optional<uint8_t> o; uint8_t b;", "o.1", TUPLE),
        ("bool a; bool b;", "b", BOOL),
        (
            "bool4 a; float b;",
            "b",
            "stores the type `vector<bool,4>` in 4 bytes, but Slang shows 16",
        ),
        ("half3 a; half b;", "b", HALF3),
    ] {
        assert_row_is_found(
            fields,
            &format!("holds the field `{field}` of the type `Row`"),
            cause,
        );
    }
}

#[test]
fn a_pointer_to_elements_at_other_places_is_found_on_cuda() {
    for (fields, cause) in [
        ("float4 c; float r;", FLOAT4),
        ("float2 uv; float w;", FLOAT2),
        (
            "float4x4 m; uint id;",
            "aligns the type `matrix<float,4,4>` to 16 bytes, but Slang to 4",
        ),
        (
            "row_major float3x4 m; uint id;",
            "to 16 bytes, but Slang to 4",
        ),
        (
            "column_major float4x3 m; uint id;",
            "to 16 bytes, but Slang to 4",
        ),
        ("float2 a[4]; uint n;", FLOAT2),
        ("double4 a; double b;", "to 16 bytes, but Slang to 8"),
        ("half3 a;", HALF3),
        ("bool a;", BOOL),
    ] {
        assert_row_is_found(fields, "holds values of the type `Row`", cause);
    }
}

#[test]
fn a_pointer_to_a_value_of_another_size_is_found_on_cuda_but_not_one_to_a_type_that_agrees() {
    for (element, cause, rights) in [
        ("bool", BOOL, ["uint8_t", "uint"]),
        (
            "bool4",
            "stores the type `vector<bool,4>` in 4 bytes, but Slang shows 16, so",
            ["uint8_t4", "uint4"],
        ),
        ("half3", HALF3, ["half4", "half"]),
    ] {
        let search = |ty: &str| search_on_cuda(&kernel(&format!("uniform {ty}* item;"), ""));
        let text = search(element).expect(element);
        assert!(
            text.contains("holds values of the type"),
            "{element}: {text}"
        );
        assert!(text.contains(cause), "{element}: {text}");
        assert!(text.ends_with("in its place"), "{element}: {text}");
        for right in rights {
            assert_eq!(search(right), None, "{right}");
        }
    }
}

#[test]
fn a_pointer_to_a_matrix_whose_counts_the_link_gives_is_compared_by_its_size() {
    let search = |columns: &str, globals: &str| {
        let source = kernel(
            &format!("extern static const int R; extern static const int C; {globals}"),
            "",
        );
        let constants = format!(
            "export public static const int R = 3; export public static const int C = {columns};"
        );
        search_on(TARGETS[1], &source, Some(&constants), None, Role::Kernel)
    };
    let row = "struct Row { float x; row_major matrix<float, R, C> m; }; uniform Row* item;";
    assert_eq!(search("3", row), None);
    assert_eq!(search("4", "uniform matrix<float, R, C>* item;"), None);
    let text = search("4", row).expect("the matrix starts at another place");
    assert!(
        text.contains("holds the field `m` of the type `Row`"),
        "{text}"
    );
    assert!(text.contains("to 16 bytes, but Slang to 4"), "{text}");
}

#[test]
fn a_pointer_with_another_layout_is_found_wherever_it_is_on_cuda_only() {
    for holder in [
        "struct Holds { uint n; Row* s; }; uniform Holds item;",
        "struct Holds { Row* s; }; StructuredBuffer<Holds> item;",
        "struct Holds { Row* s; }; ParameterBlock<Holds> item;",
        "uniform Optional<Row*> item;",
        "struct Link { Link* next; uint n; }; struct Holds { Link* l; Row* s; }; uniform Holds* item;",
        "uniform Row* item[2];",
    ] {
        let source = kernel(
            &format!("struct Row {{ float r; float4 c; }}; {holder}"),
            "",
        );
        let text = search_on_cuda(&source).expect(holder);
        assert!(text.contains(FLOAT4), "{holder}: {text}");
        assert_eq!(search_on_the_cpu(&source), None, "{holder}");
    }
}

#[test]
fn a_pointer_to_values_at_the_reported_places_is_not_found() {
    let rows = [
        "float r; float3 pad; float4 c;",
        "float4 c; float r; float3 pad;",
        "uint id; uint pad; float2 uv;",
        "float2 uv; float w; float pad;",
        "float4x4 m; uint id; uint3 pad;",
        "row_major float3x4 m; uint id; uint3 pad;",
        "float2 a[4]; uint n; uint pad;",
        "half2 a; half b; half pad;",
        "float4 a; float4 b;",
        "float3 position; float3 normal; float2 uv;",
        "float3 o; float t0; float3 d; float t1;",
        "float4x4 m;",
        "row_major float3x4 m;",
        "row_major float3x3 m; uint id;",
        "column_major float3x4 m; uint id;",
        "float* p; uint n;",
        "uint n; float* p;",
        "double d; float f;",
        "bool a; float b;",
        "bool a; uint b; bool c; uint d;",
        "half4 a; half4 b;",
        "half3 a; uint b;",
        "half a; half b; half c;",
        "float a[4]; uint n;",
        "vector<BFloat16, 4> a; uint8_t b;",
        "uint8_t p; vector<FloatE4M3, 4> a; uint8_t b;",
        "E e; uint x; float2 y;",
        "float3 a[2]; float b;",
        "float2 a; Wide i;",
        "Tail u; float m;",
        "Optional<float3> o; float b;",
        "Tuple<uint, float3> t; float b;",
        "Padded mesh; uint material;",
        "float3 position; bool enabled;",
        "float3 colour; bool isTwoSided; float roughness;",
    ];
    let alone = [
        "float",
        "float2",
        "float3",
        "float4",
        "uint2",
        "half4",
        "float4x4",
        "void",
        "float4[2]",
    ];
    let rows = rows.into_iter().enumerate().map(|(index, fields)| {
        format!("struct Row{index} {{ {fields} }}; uniform Row{index}* row{index};\n")
    });
    let values = alone
        .into_iter()
        .enumerate()
        .map(|(index, ty)| format!("uniform Ptr<{ty}> value{index};\n"));
    let globals: String = rows.chain(values).collect();
    let source = kernel(&format!("{PARTS}{globals}"), "");
    assert_eq!(search_on_cuda(&source), None);
    assert_eq!(search_on_the_cpu(&source), None);
}

#[test]
fn a_pointer_to_fields_at_other_places_is_found_with_advice_that_helps_on_the_cpu() {
    const TYPES: &str = "struct Mesh { float* vertices; uint count; }; struct Short { uint a; uint8_t b; }; struct Filled { uint a; uint8_t b; uint8_t rest[3]; };";
    const NO_BOOL: &str = "stores the type `bool` in 1 byte, but Slang shows 4, so use a `uint8_t` or a `uint` in its place";
    for (wrong, field, cause, right) in [
        ("bool a; bool b;", "b", NO_BOOL, "uint8_t a; uint8_t b;"),
        (
            "float3 colour; bool isTwoSided; bool isEmissive;",
            "isEmissive",
            NO_BOOL,
            "float3 colour; uint isTwoSided; uint isEmissive;",
        ),
        (
            "Mesh mesh; uint material;",
            "material",
            "stores the type `Mesh` in 16 bytes, but Slang shows 12, so add padding fields to its end, or pass the values in a `StructuredBuffer`",
            "Padded mesh; uint material;",
        ),
        (
            "Short first; uint8_t last;",
            "last",
            "stores the type `Short` in 8 bytes, but Slang shows 5, so add padding fields to its end, or pass the values in a `StructuredBuffer`",
            "Filled first; uint8_t last;",
        ),
        (
            "float3 colour; DescriptorHandle<Texture2D<float4>> image; float roughness;",
            "image",
            "stores the type `Texture2D<vector<float,4>>` in 8 bytes, but Slang shows 0, so pass the handles in a `StructuredBuffer`",
            "float3 colour; uint image; float roughness;",
        ),
        (
            "Tuple<float, uint8_t> pair; uint8_t last;",
            "last",
            "lays out a `Tuple` or an `Optional` behind a pointer otherwise, so use a structure with fields of its own",
            "float first; uint8_t second; uint8_t last;",
        ),
    ] {
        let search = |fields: &str| {
            let globals = format!("{PARTS}{TYPES} struct Row {{ {fields} }}; uniform Row* item;");
            search_on_the_cpu(&kernel(&globals, ""))
        };
        let expected = format!(
            "the parameter `item` of the kernel `run` leads to memory that holds the field `{field}` of the type `Row` at another place in the code for a device of the type `Cpu` than Slang shows, because that code {cause}"
        );
        assert_eq!(search(wrong), Some(expected), "{wrong}");
        assert_eq!(search(right), None, "{right}");
    }
}

#[test]
fn a_pointer_to_vectors_and_to_single_bools_is_not_found_on_the_cpu() {
    for fields in [
        "float r; float4 c;",
        "float3 position; float2 uv; float3 normal;",
        "float4 position; float3 velocity; uint8_t kind;",
        "uint8_t first; float4 value; uint8_t last;",
        "half3 colour; half alpha;",
        "half3 a[2]; half b;",
        "uint8_t a; half3x3 b; uint8_t c;",
        "uint8_t a; column_major half4x3 b; uint8_t c;",
        "float3x4 transform; uint id;",
        "bool enabled; float3 position;",
        "float weights[4]; bool enabled;",
        "uint id; Optional<float3> hit; uint count;",
        "double weight; uint index;",
    ] {
        let globals = format!("{PARTS}struct Row {{ {fields} }}; uniform Row* item;");
        let found = search_on_the_cpu(&kernel(&globals, ""));
        assert_eq!(found, None, "{fields}");
    }
}

#[test]
fn a_pointer_to_a_lone_value_is_found_on_the_cpu_when_its_distance_differs() {
    for (ty, is_found) in [
        ("bool", true),
        ("bool3", true),
        ("Optional<uint8_t>", true),
        ("float4", false),
        ("half3", false),
        ("uint8_t", false),
        ("Tail", false),
        ("Optional<double>", false),
        ("void", false),
    ] {
        let source = kernel(&format!("{POINTEES} uniform {ty}* item;"), "");
        let found = search_on_the_cpu(&source);
        assert_eq!(found.is_some(), is_found, "{ty}: {found:?}");
    }
}

#[test]
fn no_value_is_found_at_another_place_in_the_code_of_a_graphics_api() {
    const ROW: &str = "struct Row { bool a; bool b; float c; float4 d; };";
    for target in [
        CompileTarget::Spirv,
        CompileTarget::Dxil,
        CompileTarget::Hlsl,
        CompileTarget::Glsl,
        CompileTarget::Metal,
        CompileTarget::Wgsl,
    ] {
        for globals in ["uniform Row* item;", "StructuredBuffer<Row> item;"] {
            let source = kernel(&format!("{ROW} {globals}"), "");
            let found = search_on(target, &source, None, None, Role::Kernel);
            assert_eq!(found, None, "{target:?}: {globals}");
        }
    }
}

#[test]
fn a_bool_behind_a_pointer_of_its_own_structure_is_not_found() {
    const BUFFER: &str = "StructuredBuffer<Node> item;";
    for (declarations, value, holder) in [
        ("", "bool", BUFFER),
        ("", "bool", "uniform Node item;"),
        ("", "bool", "ConstantBuffer<Node> item;"),
        ("", "bool", "ParameterBlock<Node> item;"),
        ("", "bool2", BUFFER),
        ("", "bool3", BUFFER),
        ("", "bool[2]", BUFFER),
        ("", "matrix<bool, 2, 2>", BUFFER),
        ("", "column_major matrix<bool, 3, 2>", BUFFER),
        ("enum Flag : bool { No, Yes };", "Flag", BUFFER),
        ("struct Link { bool last; Node* back; };", "Link", BUFFER),
    ] {
        let globals =
            format!("{declarations} struct Node {{ {value} leaf; Node* next; }}; {holder}");
        let source = kernel(&globals, "");
        assert_eq!(search_on_cuda(&source), None, "{globals}");
        assert_eq!(search_on_the_cpu(&source), None, "{globals}");
    }
}

#[test]
fn a_matrix_behind_a_pointer_of_its_own_structure_is_not_found() {
    for value in [
        "half4x3", "half2x3", "half3x4", "half3x2", "float4x3", "float3x4",
    ] {
        for order in ["row_major", "column_major"] {
            let globals = format!(
                "struct Node {{ {order} {value} pose; Node* next; }}; StructuredBuffer<Node> item;"
            );
            let source = kernel(&globals, "");
            assert_eq!(search_on_cuda(&source), None, "{globals}");
            assert_eq!(search_on_the_cpu(&source), None, "{globals}");
        }
    }
}

#[test]
fn a_bool_behind_a_plain_pointer_is_found_beside_a_recursive_structure() {
    const NODE: &str = "struct Node { bool leaf; bool last; Node* next; };";
    for (globals, is_found) in [
        ("StructuredBuffer<Node> item;", false),
        ("uniform Node* item;", true),
        ("StructuredBuffer<Node> other; uniform Node* item;", true),
        ("uniform Node* item; StructuredBuffer<Node> other;", true),
    ] {
        let source = kernel(&format!("{NODE} {globals}"), "");
        for found in [search_on_cuda(&source), search_on_the_cpu(&source)] {
            assert_eq!(found.is_some(), is_found, "{globals}: {found:?}");
        }
    }
}

#[test]
fn both_layouts_of_a_recursive_structure_are_searched_in_any_order() {
    const LINKED: &str = "struct Node { float g; Link l; }; struct Link { Node* next; };";
    const PADDED: &str = "struct Inner { float* a; uint b; }; struct Node { Inner inner; uint c; Link l; }; struct Link { Node* next; };";
    const FLAGS: &str = "struct Node { bool a; Link l; }; struct Link { bool b; Node* next; };";
    for (types, declare) in [
        (LINKED, "uniform Node o; uniform Link p;"),
        (LINKED, "uniform Link p; uniform Node o;"),
        (
            PADDED,
            "StructuredBuffer<Node> o; StructuredBuffer<Link> p;",
        ),
        (
            PADDED,
            "StructuredBuffer<Link> p; StructuredBuffer<Node> o;",
        ),
        (FLAGS, "StructuredBuffer<Node> o; StructuredBuffer<Link> p;"),
        (FLAGS, "StructuredBuffer<Link> p; StructuredBuffer<Node> o;"),
        (LINKED, "uniform Node o; uniform Link p[2];"),
        (LINKED, "uniform Node o; ParameterBlock<Link> p;"),
        (
            LINKED,
            "uniform Node o; StructuredBuffer<Optional<Link>> p;",
        ),
    ] {
        let source = kernel(&format!("{types} {declare}"), "");
        assert!(search_on_cuda(&source).is_some(), "{types} {declare}");
        assert!(search_on_the_cpu(&source).is_some(), "{types} {declare}");
    }
}

#[test]
fn many_structures_that_lead_to_each_other_are_not_found() {
    const COUNT: usize = 20;
    let types = (0..COUNT).fold(String::new(), |types, index| {
        let [near, far] = [1, 2].map(|step| (index + step) % COUNT);
        format!("{types}struct T{index} {{ T{near}* near; T{far}* far; }};\n")
    });
    for holder in ["uniform T0 item;", "uniform T0* item;"] {
        let source = kernel(&format!("{types} {holder}"), "");
        assert_eq!(search_on_cuda(&source), None, "{holder}");
        assert_eq!(search_on_the_cpu(&source), None, "{holder}");
    }
}

#[test]
fn a_pointee_without_the_bytes_of_an_inner_structure_that_leads_back_is_found() {
    const NODE: &str = "struct In { Node n; }; struct Node { float g; Link* l; };";
    const CAUSE: &str = "with all bytes of its fields, but Slang does not, so hold a pointer to a type that leads back to the structure instead of the type itself";
    for (fields, place, inside) in [
        ("Node n; double a;", "the field `a`", "Link"),
        ("Node n[2]; double a;", "the field `n[1]`", "Node"),
        ("Node n[1]; double a;", "the field `a`", "Node"),
        ("In n; double a;", "the field `a`", "In"),
        ("double a; Node n;", "the field `n`", "Link"),
        ("float* q; Node n;", "the field `n`", "Link"),
        ("Node n;", "values", "Link"),
    ] {
        let search = |globals: &str| {
            let source = kernel(&format!("struct Link {{ {fields} }}; {NODE} {globals}"), "");
            [search_on_cuda(&source), search_on_the_cpu(&source)]
        };
        for globals in [
            "uniform Node o;",
            "uniform Link p; uniform Node o;",
            "uniform Node o; uniform Link p;",
        ] {
            for found in search(globals) {
                let text = found.unwrap_or_else(|| panic!("{fields} {globals}"));
                let place = format!("holds {place} of the type `Link` at another place");
                assert!(text.contains(&place), "{fields} {globals}: {text}");
                let cause = format!("lays out the type `{inside}` {CAUSE}");
                assert!(text.ends_with(&cause), "{fields} {globals}: {text}");
            }
        }
        assert_eq!(search("uniform Link p;"), [None, None], "{fields}");
    }
}

#[test]
fn a_pointee_that_holds_a_pointer_to_a_structure_that_leads_back_is_not_found() {
    const TYPES: &str = "struct Link { Node* n; double a; }; struct Node { float g; Link* l; };";
    for globals in [
        "uniform Node o;",
        "uniform Link p; uniform Node o;",
        "uniform Node o; uniform Link p;",
        "uniform Link p;",
    ] {
        let source = kernel(&format!("{TYPES} {globals}"), "");
        assert_eq!(search_on_cuda(&source), None, "{globals}");
        assert_eq!(search_on_the_cpu(&source), None, "{globals}");
    }
}

#[test]
fn a_pointee_with_a_place_that_slang_does_not_show_is_not_found() {
    let source = kernel(
        "extern static const int N = 2; struct Lay { float w[N * N]; float b[N]; }; uniform Lay* subject;",
        "",
    );
    assert_eq!(search_on_cuda(&source), None);
    assert_eq!(search_on_the_cpu(&source), None);
}

#[test]
fn a_parameter_without_a_shown_size_that_slang_does_not_describe_is_found() {
    const TYPES: &str = "struct Q { float a; }; struct Empty {};";
    let search = |globals: &str| {
        let source = kernel(&format!("{TYPES} {globals}"), "");
        [search_on_cuda(&source), search_on_the_cpu(&source)]
    };
    for ty in [
        "OutputVertices<Q, 3>",
        "OutputIndices<uint3, 3>",
        "OutputPrimitives<Q, 3>",
    ] {
        for globals in [
            format!("struct H {{ {ty} r; float* p; uint2 n; }}; uniform H h; uniform uint2 after;"),
            format!("struct H {{ {ty} r; float* p; uint2 n; }}; ConstantBuffer<H> h;"),
            format!("struct H {{ {ty} r[2]; float* p; }}; uniform H h;"),
            format!("uniform {ty} r; uniform uint2 after;"),
        ] {
            for found in search(&globals) {
                let text = found.expect("the search finds the value");
                let words = "whose size Slang does not show";
                assert!(text.contains(words), "{globals}: {text}");
            }
        }
    }
    for globals in [
        "struct H { Empty r; float* p; uint2 n; }; uniform H h; uniform uint2 after;",
        "struct H { Empty r; float* p; uint2 n; }; ConstantBuffer<H> h;",
        "struct H { Empty r[2]; float* p; }; uniform H h;",
        "uniform Empty r; uniform uint2 after;",
    ] {
        assert_eq!(search(globals), [None, None], "{globals}");
    }
    let passed = kernel(TYPES, "InputPatch<Q, 3> patch");
    assert_eq!(search_on_cuda(&passed), None);
    assert_eq!(search_on_the_cpu(&passed), None);
}
