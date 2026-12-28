//! The tests of resources in the memory of buffers on the devices that store a
//! resource as an address, which the tests of the CPU and CUDA devices call.

use slango::{
    Buffer, Device, ErrorKind, LinkOptions, LinkSession, Result, Specialization, Tensor,
    TypeConformance,
};

use super::gradient::with_gradient;
use super::link::{link, source};
use crate::common::load;

/// A kernel that follows the address in an element of a buffer, and one that
/// uses no parameter of the module.
const FOLLOWS: &str = r#"
struct Held { StructuredBuffer<float> values; };
StructuredBuffer<Held> held;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(4, 1, 1)]
void follow(uint3 id : SV_DispatchThreadID) { results[id.x] = held[0].values[id.x]; }

[shader("compute")]
[numthreads(1, 1, 1)]
void ignore() {}

[Differentiable]
float weigh(float value) { return value; }
"#;

const HELD: &str = "a structured buffer in the field `values` of the type `Held`";

/// Returns the end of the message of the refusal of the parameter `parameter`
/// of `entry_point`, behind which the search finds `found`.
fn refusal(parameter: &str, entry_point: &str, found: &str) -> String {
    format!(
        "the parameter `{parameter}` of the {entry_point} leads to memory that holds {found}, and a device of the type `Cpu` or `Cuda` stores a resource in memory as an address, which slango cannot check, so declare the resource as a parameter or in a parameter block"
    )
}

fn assert_refused<T>(result: Result<T>, parameter: &str, entry_point: &str, found: &str) {
    let error = result.err().expect("the device refuses the parameter");
    let text = error.to_string();
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
    let end = refusal(parameter, entry_point, found);
    assert!(text.ends_with(&end), "`{text}` ends with `{end}`");
}

/// Checks that each kernel, and each function with its derivative, of a module
/// with such a parameter is refused, whether or not its code uses the parameter.
pub(super) fn assert_kernels_and_functions_refuse_a_resource_in_memory(device: &Device) {
    let module = load(device, FOLLOWS);
    for name in ["follow", "ignore"] {
        let entry_point = format!("kernel `{name}`");
        assert_refused(module.kernel(name), "held", &entry_point, HELD);
    }
    let function = module.function("weigh").expect("the function exists");
    let held = Buffer::<[u32; 4]>::zeroed(device, 1).expect("the elements");
    let outcome = function
        .call()
        .set("value", 1.0_f32)
        .bind("held", &held)
        .evaluate::<f32>();
    assert_refused(outcome, "held", "function `weigh`", HELD);
    let [value, _gradient] = with_gradient(device, &[1], &[1.0]).expect("the value");
    let cotangent = Tensor::from_slice(device, &[1], &[1.0_f32]).expect("the cotangent");
    let outcome = function
        .call()
        .tensor("value", &value)
        .bind("held", &held)
        .cotangent(&cotangent)
        .backward();
    assert_refused(outcome, "held", "function `weigh`", HELD);
}

/// Checks that a module loads, and that only its kernel is refused, when the
/// code of the kernel cannot be generated for its parameter.
pub(super) fn assert_a_refused_kernel_needs_no_code(device: &Device) {
    for parameter in [
        "StructuredBuffer<Box<RaytracingAccelerationStructure>> held;",
        "StructuredBuffer<Box<DiffTensorView<float>>> held;",
        "uniform DescriptorHandle<TextureBuffer<Held>> held;",
        "StructuredBuffer<Optional<Held>> held;",
        "StructuredBuffer<Optional<Optional<Weighted>>> held;",
        "uniform Counted* held;",
        "StructuredBuffer<Counted*> held;",
    ] {
        let module = load(
            device,
            &format!(
                "struct Box<T> {{ T value; }};
struct Held {{ StructuredBuffer<float> values; }};
struct Weighted {{ float weight; StructuredBuffer<float> values; }};
struct Counted {{ uint count; float items[]; }};
{parameter}
[shader(\"compute\")]
[numthreads(1, 1, 1)]
void run() {{}}
"
            ),
        );
        let error = module.kernel("run").err();
        let error = error.unwrap_or_else(|| panic!("the kernel with `{parameter}` is refused"));
        let text = error.to_string();
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
        let start =
            "cannot find a kernel: the parameter `held` of the kernel `run` leads to memory that ";
        assert!(text.starts_with(start), "`{text}` starts with `{start}`");
    }
}

/// Checks that a kernel is refused whose parameter leads to an `Optional` in an
/// `Optional`, for which Slang shows a wrong size, that the same types stay
/// accepted around a pointer, which needs no flag, and that a kernel beside both
/// runs.
pub(super) fn assert_an_optional_with_a_wrong_size_is_refused(device: &Device) -> Result<()> {
    let module = load(
        device,
        r#"
[shader("compute")]
[numthreads(1, 1, 1)]
void wrong(uniform StructuredBuffer<Optional<Optional<float>>> items) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void right(uniform StructuredBuffer<Optional<Optional<float*>>> items) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void plain(uniform RWStructuredBuffer<float> results) { results[0] = 5.0; }
"#,
    );
    let error = module.kernel("wrong").expect_err("the size is wrong");
    let text = error.to_string();
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
    let start = "cannot find a kernel: the parameter `items` of the kernel `wrong` leads to memory that holds an `Optional` in an `Optional` as a value of the type `Optional<Optional<float>>`, ";
    assert!(text.starts_with(start), "`{text}` starts with `{start}`");
    module.kernel("right")?;
    let results = Buffer::<f32>::zeroed(device, 1)?;
    let plain = module.kernel("plain")?;
    plain.call().bind("results", &results).dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [5.0]);
    Ok(())
}

/// Checks that a kernel is refused whose parameter leads to an `Optional` of an
/// `extern` type that stands for a pointer, for which Slang shows a flag that the
/// code does not have, and that a kernel beside it runs.
pub(super) fn assert_an_optional_with_a_flag_too_many_is_refused(device: &Device) -> Result<()> {
    let module = load(
        device,
        r#"
extern struct Item = float*;

[shader("compute")]
[numthreads(1, 1, 1)]
void wrong(uniform StructuredBuffer<Optional<Item>> items) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void plain(uniform RWStructuredBuffer<float> results) { results[0] = 5.0; }
"#,
    );
    let error = module.kernel("wrong").expect_err("the size is wrong");
    let text = error.to_string();
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
    let start = "cannot find a kernel: the parameter `items` of the kernel `wrong` leads to memory that holds an `Optional` of a type that stands for a pointer as a value of the type `Optional<Item>`, ";
    assert!(text.starts_with(start), "`{text}` starts with `{start}`");
    let results = Buffer::<f32>::zeroed(device, 1)?;
    let plain = module.kernel("plain")?;
    plain.call().bind("results", &results).dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [5.0]);
    Ok(())
}

/// Checks that a kernel is refused with a vector of small floats beside another
/// field of an element, or with a `column_major` matrix among its `uniform`
/// parameters, whose alignments Slang shows wrongly, and that a kernel beside them
/// runs.
#[cfg(feature = "cuda")]
pub(super) fn assert_values_with_a_wrong_alignment_are_refused(device: &Device) -> Result<()> {
    let module = load(
        device,
        r#"
struct Item { float weight; vector<BFloat16, 4> value; };

[shader("compute")]
[numthreads(1, 1, 1)]
void small(uniform StructuredBuffer<Item> items) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void columns(uniform float weight, uniform column_major float3x4 pose) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void plain(uniform RWStructuredBuffer<float> results) { results[0] = 5.0; }
"#,
    );
    for (name, start) in [
        (
            "small",
            "the parameter `items` of the kernel `small` leads to memory that holds the field `value` of the type `Item` at another place ",
        ),
        (
            "columns",
            "the parameter `pose` of the kernel `columns` is at another place ",
        ),
    ] {
        let error = module.kernel(name).expect_err("the alignment is wrong");
        let text = error.to_string();
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
        let start = format!("cannot find a kernel: {start}");
        assert!(text.starts_with(&start), "`{text}` starts with `{start}`");
    }
    let results = Buffer::<f32>::zeroed(device, 1)?;
    let plain = module.kernel("plain")?;
    plain.call().bind("results", &results).dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [5.0]);
    Ok(())
}

/// Checks that a kernel is refused with a pointer to a structure whose fields Slang
/// shows at other places than those in the code, and that one with ordered and
/// padded fields and a kernel without a pointer are usable.
#[cfg(feature = "cuda")]
pub(super) fn assert_a_moved_field_behind_a_pointer_is_refused(device: &Device) -> Result<()> {
    let module = load(
        device,
        r#"
struct Item { uint8_t first; float4 value; uint8_t last; };
struct Ordered { float4 value; uint first; uint last; uint rest[2]; };

[shader("compute")]
[numthreads(1, 1, 1)]
void moved(uniform Item* items) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void ordered(uniform Ordered* items) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void plain(uniform RWStructuredBuffer<float> results) { results[0] = 5.0; }
"#,
    );
    let error = module.kernel("moved").expect_err("the field is moved");
    let text = error.to_string();
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
    let start = "cannot find a kernel: the parameter `items` of the kernel `moved` leads to memory that holds the field `value` of the type `Item` at another place ";
    assert!(text.starts_with(start), "`{text}` starts with `{start}`");
    module.kernel("ordered")?;
    let results = Buffer::<f32>::zeroed(device, 1)?;
    let plain = module.kernel("plain")?;
    plain.call().bind("results", &results).dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [5.0]);
    Ok(())
}

/// Checks that slango and slang-rhi count the levels of the types behind a
/// parameter alike, so that a kernel loads up to the deepest level that slango
/// follows, and that a kernel beside one with deeper types runs.
pub(super) fn assert_a_kernel_beside_one_with_deep_types_runs(device: &Device) -> Result<()> {
    for (deepest, is_refused) in [(60, false), (61, true)] {
        let types = (2..=deepest).fold(String::new(), |types, level| {
            format!("{types}struct D{level} {{ D{} inner; }};\n", level - 1)
        });
        let module = load(
            device,
            &format!(
                "struct D1 {{ float value; }};
{types}
[shader(\"compute\")]
[numthreads(1, 1, 1)]
void deep(uniform StructuredBuffer<Optional<Optional<D{deepest}*>>> held) {{}}

[shader(\"compute\")]
[numthreads(1, 1, 1)]
void plain(uniform RWStructuredBuffer<float> results) {{ results[0] = 5.0; }}
"
            ),
        );
        let refused = module.kernel("deep").err().map(|error| error.kind());
        let expected = is_refused.then_some(ErrorKind::UnsupportedParameter);
        assert_eq!(refused, expected, "{deepest} structures");
        let results = Buffer::<f32>::zeroed(device, 1)?;
        let plain = module.kernel("plain")?;
        plain.call().bind("results", &results).dispatch([1, 1, 1])?;
        assert_eq!(results.read()?, [5.0]);
    }
    Ok(())
}

/// Checks that both kernels of a module are usable when the values behind a pointer
/// hold an array whose length is a product of link-time constants, which Slang does
/// not compute.
pub(super) fn assert_a_computed_length_keeps_a_module_usable(device: &Device) -> Result<()> {
    let module = load(
        device,
        r#"
extern static const int Width = 2;
struct Layer { float weights[Width * Width]; };

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uniform Layer* layers) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void plain(uniform RWStructuredBuffer<float> results) { results[0] = 5.0; }
"#,
    );
    module.kernel("run")?;
    let results = Buffer::<f32>::zeroed(device, 1)?;
    let plain = module.kernel("plain")?;
    plain.call().bind("results", &results).dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [5.0]);
    Ok(())
}

/// Checks that a module loads, and that each of its kernels and functions is
/// refused, when a global parameter has a type whose size Slang does not show.
/// A parameter of a kernel itself makes only that kernel refused.
pub(super) fn assert_a_parameter_with_a_hidden_size_is_refused(device: &Device) {
    let assert_hidden = |error: slango::Error, parameter: &str, entry_point: &str, ty: &str| {
        let text = error.to_string();
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
        let reason = format!(
            "the parameter `{parameter}` of the {entry_point} holds a value of the type `{ty}`, whose size Slang does not show"
        );
        assert!(text.contains(&reason), "`{text}` contains `{reason}`");
        assert!(!text.contains("leads to memory"), "{text}");
    };
    for (declaration, parameter, ty) in [
        ("uniform NativeString held;", "held", "NativeString"),
        (
            "uniform CoopVec<float, 4> held;",
            "held",
            "CoopVec<float, 4>",
        ),
        (
            "uniform Paired held;",
            "held.pair",
            "DifferentialPair<float>",
        ),
        (
            "ConstantBuffer<Paired> held;",
            "held.pair",
            "DifferentialPair<float>",
        ),
        (
            "ParameterBlock<Paired> held;",
            "held.pair",
            "DifferentialPair<float>",
        ),
    ] {
        let module = load(
            device,
            &format!(
                "struct Paired {{ float before; DifferentialPair<float> pair; float after; }};
{declaration}
[shader(\"compute\")]
[numthreads(1, 1, 1)]
void run() {{}}
float weigh(float value) {{ return value; }}
"
            ),
        );
        let error = module.kernel("run").expect_err("the kernel is refused");
        assert_hidden(error, parameter, "kernel `run`", ty);
        let function = module.function("weigh").expect("the function exists");
        let error = function
            .call()
            .set("value", 1.0_f32)
            .evaluate::<f32>()
            .expect_err("the function is refused");
        assert_hidden(error, parameter, "function `weigh`", ty);
    }

    let module = load(
        device,
        r#"
[shader("compute")]
[numthreads(1, 1, 1)]
void withPair(uniform DifferentialPair<float> pair, uniform float after) {}

[shader("compute")]
[numthreads(1, 1, 1)]
void without(uniform float after) {}
"#,
    );
    let error = module
        .kernel("withPair")
        .expect_err("the kernel is refused");
    assert_hidden(
        error,
        "pair",
        "kernel `withPair`",
        "DifferentialPair<float>",
    );
    module.kernel("without").expect("the kernel is usable");
}

/// A kernel that makes a pair of either kind from the separate fields of an
/// element, as the refusals of a pair in memory advise.
const APART: &str = r#"
struct Value : IDifferentiable { float a; float b; };
struct Values { Value value; Value.Differential differential; };
StructuredBuffer<Values> values;

struct Slot : IDifferentiablePtrType { typealias Differential = Slot; uint start; uint index; };
struct Slots { Slot value; Slot.Differential differential; };
StructuredBuffer<Slots> slots;
RWStructuredBuffer<float> results;

[Differentiable]
float product(Value value) { return value.a * value.b; }

[BackwardDerivative(add_to_slot)]
float at_slot(Slot slot) { return results[slot.start + slot.index]; }
void add_to_slot(DifferentialPtrPair<Slot> slot, float gradient)
{
    results[slot.d.start + slot.d.index] += gradient;
}

[Differentiable]
float square(Slot slot)
{
    float value = at_slot(slot);
    return value * value;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void make_pairs()
{
    let pair = diffPair(values[0].value, values[0].differential);
    results[0] = fwd_diff(product)(pair).d;
    let slot = DifferentialPtrPair<Slot>(slots[0].value, slots[0].differential);
    bwd_diff(square)(slot, 1.5);
}
"#;

/// Checks that a kernel can hold a value and its differential in the separate
/// fields of an element, and make a pair of either kind from them.
pub(super) fn assert_separate_fields_make_a_pair(device: &Device) -> Result<()> {
    let module = load(device, APART);
    let values = Buffer::from_slice(device, &[[2.0_f32, 3.0, 5.0, 7.0]])?;
    let slots = Buffer::from_slice(device, &[[1_u32, 0, 1, 1]])?;
    let results = Buffer::from_slice(device, &[0.0_f32, 3.0, 0.0])?;
    module
        .kernel("make_pairs")?
        .call()
        .bind("values", &values)
        .bind("slots", &slots)
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [29.0, 3.0, 9.0]);
    Ok(())
}

const SHAPES: &str = "
public interface IShape { public float size(); };
public struct Soft : IShape { public float width; public float size() { return width; } };
public extern struct Chosen : IShape = Soft;

public RWStructuredBuffer<float> results;
";

const HARD: &str = "
import shapes;

public struct Hard : IShape
{
    public StructuredBuffer<float> values;
    public float size() { return values[0]; }
};
";

const EXPORTED: &str = "
import shapes;
import hard;

public export struct Chosen : IShape = Hard;
";

const LINKED: &str = r#"
import shapes;

StructuredBuffer<Chosen> chosen;

[shader("compute")]
[numthreads(1, 1, 1)]
void sizeOfChosen(uint3 id : SV_DispatchThreadID) { results[id.x] = chosen[0].size(); }
"#;

const GENERIC: &str = r#"
import shapes;

[shader("compute")]
[numthreads(1, 1, 1)]
void sizeOfGeneric<T : IShape>(uint3 id : SV_DispatchThreadID, uniform StructuredBuffer<T> items)
{
    results[id.x] = items[0].size();
}
"#;

const GLOBAL: &str = r#"
import shapes;

type_param TShape : IShape;
StructuredBuffer<TShape> global;

[shader("compute")]
[numthreads(1, 1, 1)]
void sizeOfGlobal(uint3 id : SV_DispatchThreadID) { results[id.x] = global[0].size(); }
"#;

const DYNAMIC: &str = r#"
import shapes;

StructuredBuffer<IShape> items;

[shader("compute")]
[numthreads(1, 1, 1)]
void sizeOfDynamic(uint3 id : SV_DispatchThreadID) { results[id.x] = items[0].size(); }
"#;

/// Checks that a type that a link gives to a buffer is refused when it holds a
/// resource, and accepted when it holds none, and that an interface in a buffer
/// is refused while no link replaces it.
pub(super) fn assert_links_refuse_a_type_with_a_resource_in_memory(device: &Device) {
    let session = LinkSession::new(device).expect("a link session");
    let [shapes, hard, exported, linked, generic, global, dynamic] = [
        ("shapes", SHAPES),
        ("hard", HARD),
        ("exported", EXPORTED),
        ("linked", LINKED),
        ("generic", GENERIC),
        ("global", GLOBAL),
        ("dynamic", DYNAMIC),
    ]
    .map(|(name, text)| source(&session, name, text));

    let plain = LinkOptions::new();
    let module = link(&session, &[&shapes, &linked], &plain);
    module.kernel("sizeOfChosen").expect("the default type");
    let module = link(&session, &[&shapes, &hard, &exported, &linked], &plain);
    assert_refused(
        module.kernel("sizeOfChosen"),
        "chosen",
        "kernel `sizeOfChosen`",
        "a structured buffer in the field `values` of the type `Chosen`",
    );

    for (index, ty) in ["Optional<Chosen>", "Optional<Chosen*>"]
        .into_iter()
        .enumerate()
    {
        let text = format!(
            "import shapes;\nStructuredBuffer<{ty}> chosen;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid run() {{}}\n"
        );
        let optional = source(&session, &format!("optional{index}"), &text);
        let module = link(&session, &[&shapes, &optional], &plain);
        module.kernel("run").expect("the default type");
        let module = link(&session, &[&shapes, &hard, &exported, &optional], &plain);
        let error = module.kernel("run").expect_err("the type holds a resource");
        assert_eq!(
            error.kind(),
            ErrorKind::UnsupportedParameter,
            "{ty}: {error}"
        );
        assert!(
            error
                .to_string()
                .contains(" in the field `values` of the type `"),
            "{ty}: {error}"
        );
    }

    let specialized = |ty: &str| {
        let specialization = Specialization::new("sizeOfGeneric", [ty]);
        let options = LinkOptions::new().with_specialization(specialization);
        link(&session, &[&shapes, &hard, &generic], &options)
    };
    let module = specialized("Soft");
    module.kernel("sizeOfGeneric").expect("a plain type");
    assert_refused(
        specialized("Hard").kernel("sizeOfGeneric"),
        "items",
        "kernel `sizeOfGeneric`",
        "a structured buffer in the field `values` of the type `Hard`",
    );

    let conformance = TypeConformance::new("Soft", "IShape").with_id(0);
    let options = LinkOptions::new().with_type_conformance(conformance);
    let module = link(&session, &[&shapes, &dynamic], &options);
    let error = module
        .kernel("sizeOfDynamic")
        .expect_err("the crate cannot see the types of the interface");
    let text = error.to_string();
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{text}");
    assert!(
        text.contains("the parameter `items` of the kernel `sizeOfDynamic` leads to memory that holds an interface as a value of the type `IShape`, and slango cannot see which types implement it"),
        "{text}"
    );

    let with_argument = |ty: &str| {
        let options = LinkOptions::new().with_global_arguments([ty]);
        link(&session, &[&shapes, &hard, &global], &options)
    };
    let module = with_argument("Soft");
    module.kernel("sizeOfGlobal").expect("a plain type");
    assert_refused(
        with_argument("Hard").kernel("sizeOfGlobal"),
        "global",
        "kernel `sizeOfGlobal`",
        "a structured buffer in the field `values` of the type `TShape`",
    );
}

/// A kernel whose resources are all parameters, in a constant buffer, a
/// parameter block, and a block inside another, beside a pointer to plain
/// values.
const BOUND: &str = r#"
struct Inner { float gain; StructuredBuffer<float> values; };
struct Block { float offset; ParameterBlock<Inner> inner; };
struct Plain { float weight; };

ConstantBuffer<Block> block;
ParameterBlock<Inner> other;
uniform Plain* plain;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(4, 1, 1)]
void combine(uint3 id : SV_DispatchThreadID)
{
    results[id.x] = block.offset + block.inner.gain * block.inner.values[id.x]
        + other.gain * other.values[id.x] + plain[0].weight;
}
"#;

/// A kernel beside a buffer of handles, which it does not use.
const HANDLES: &str = r#"
struct Handled { DescriptorHandle<StructuredBuffer<float>> values; };
StructuredBuffer<Handled> unused;

[shader("compute")]
[numthreads(1, 1, 1)]
void ignore() {}
"#;

/// Checks that a kernel runs whose resources are parameters, and that a buffer
/// of handles is no reason to refuse a kernel.
pub(super) fn assert_resources_in_blocks_still_run(device: &Device) -> Result<()> {
    let module = load(device, BOUND);
    let values = Buffer::from_slice(device, &[1.0_f32, 2.0, 3.0, 4.0])?;
    let others = Buffer::from_slice(device, &[10.0_f32, 20.0, 30.0, 40.0])?;
    let plain = Buffer::from_slice(device, &[1000.0_f32])?;
    let results = Buffer::<f32>::zeroed(device, 4)?;
    module
        .kernel("combine")?
        .call()
        .set("block.offset", 100.0_f32)
        .set("block.inner.gain", 2.0_f32)
        .bind("block.inner.values", &values)
        .set("other.gain", 1.0_f32)
        .bind("other.values", &others)
        .address("plain", &plain)
        .bind("results", &results)
        .dispatch([4, 1, 1])?;
    assert_eq!(results.read()?, [1112.0, 1124.0, 1136.0, 1148.0]);
    load(device, HANDLES).kernel("ignore").map(|_| ())
}
