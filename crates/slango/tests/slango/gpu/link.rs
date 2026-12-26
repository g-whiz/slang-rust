//! The tests of the modules that a [`LinkSession`] links. Each one checks the
//! values that the linked code computes, or the error of a link.

use std::fs;
use std::path::PathBuf;

use slango::__private::{StructElement, StructField, StructFieldType};
use slango::{
    AdapterSelection, Buffer, Error, ErrorKind, LinkModule, LinkOptions, LinkSession, Module,
    RenderPipeline, RenderPipelineOptions, Specialization, Texture, TextureFormat, TypeConformance,
};

use crate::common::{
    BLUE, FLAT, GREEN_PIXEL, RED, Triangles, device_on, load, pixel_at, read, texture,
};

#[cfg(feature = "rhi")]
use super::batch::rhi::indirect::promise;

/// A module that evaluates a texture chosen at link time by each of the three
/// ways of a link: the type `Chosen` that another module exports, the type
/// parameter of `evalGeneric`, and the identifier of `evalDynamic`.
pub(super) const TEXTURES: &str = r#"
public interface ITexture { float eval(float x); }

public struct Flat : ITexture { public float eval(float x) { return 100.0; } }

public extern struct Chosen : ITexture = Flat;

public RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void evalLinked(uint3 id : SV_DispatchThreadID)
{
    Chosen texture = {};
    results[id.x] = texture.eval(float(id.x));
}
"#;

pub(super) const GENERIC: &str = r#"
import textures;

[shader("compute")]
[numthreads(1, 1, 1)]
void evalGeneric<T : ITexture>(uint3 id : SV_DispatchThreadID)
{
    T texture = {};
    results[id.x] = texture.eval(float(id.x));
}

[shader("compute")]
[numthreads(1, 1, 1)]
void ordinary(uint3 id : SV_DispatchThreadID) { results[id.x] = 5.0; }
"#;

pub(super) const DYNAMIC: &str = r#"
import textures;

[shader("compute")]
[numthreads(1, 1, 1)]
void evalDynamic(uint3 id : SV_DispatchThreadID)
{
    ITexture texture = createDynamicObject<ITexture>(id.x & 1, 0);
    results[id.x] = texture.eval(float(id.x));
}
"#;

pub(super) const DOUBLED: &str = r"
import textures;

public struct Doubled : ITexture { public float eval(float x) { return 2.0 * x; } }
";

const SHIFTED: &str = r"
import textures;

public struct Shifted : ITexture { public float eval(float x) { return x + 10.0; } }
";

pub(super) const EXPORTED: &str = r"
import textures;

export public struct Chosen : ITexture { public float eval(float x) { return x * x; } }
";

fn session() -> LinkSession {
    LinkSession::new(&device_on(AdapterSelection::Default)).expect("a link session")
}

pub(super) fn source(session: &LinkSession, name: &str, text: &str) -> LinkModule {
    session
        .load_from_source(name, text)
        .unwrap_or_else(|error| panic!("the module `{name}` loads: {error:?}"))
}

pub(super) fn link(
    session: &LinkSession,
    modules: &[&LinkModule],
    options: &LinkOptions,
) -> Module {
    session
        .link(modules, options)
        .unwrap_or_else(|error| panic!("the modules link: {error:?}"))
}

fn link_error(session: &LinkSession, modules: &[&LinkModule], options: &LinkOptions) -> Error {
    session
        .link(modules, options)
        .expect_err("the link is refused")
}

/// Asserts the kind of `error` and that its text holds each of `parts`.
fn assert_error(error: &Error, kind: ErrorKind, parts: &[&str]) {
    assert_eq!(error.kind(), kind, "{error:?}");
    let text = error.to_string();
    for part in parts {
        assert!(text.contains(part), "`{part}` is missing in: {text}");
    }
}

/// Runs the kernel `name` of `module` for four threads and returns what it
/// writes to `results`.
pub(super) fn run(module: &Module, name: &str) -> Vec<f32> {
    let results = Buffer::<f32>::zeroed(module.device(), 4).expect("the results");
    module
        .kernel(name)
        .expect("the kernel of the module")
        .call()
        .bind("results", &results)
        .dispatch([4, 1, 1])
        .expect("the kernel runs");
    results.read().expect("the results")
}

/// Returns the empty directory of the test `test` for the files that it
/// writes.
fn directory(test: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("link")
        .join(test);
    if directory.exists() {
        fs::remove_dir_all(&directory).expect("the directory of an earlier run is removed");
    }
    fs::create_dir_all(&directory).expect("the directory is created");
    directory
}

pub(super) fn specialized(name: &str, ty: &str) -> LinkOptions {
    LinkOptions::new().with_specialization(Specialization::new(name, [ty]))
}

#[test]
fn a_file_of_a_user_replaces_the_exported_type_of_a_program() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let path = directory("exported").join("squares.slang");
    fs::write(&path, EXPORTED).expect("the file of the user is written");
    let user = session.load(&path).expect("the file of the user loads");
    assert_eq!(user.name(), "squares");
    let plain = link(&session, &[&textures], &LinkOptions::new());
    let linked = link(&session, &[&textures, &user], &LinkOptions::new());
    assert_eq!(run(&plain, "evalLinked"), [100.0; 4]);
    assert_eq!(run(&linked, "evalLinked"), [0.0, 1.0, 4.0, 9.0]);
    assert_eq!(run(&plain, "evalLinked"), [100.0; 4]);
}

#[test]
fn a_file_of_a_user_gives_a_generic_kernel_its_type() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let path = directory("specialized").join("doubled.slang");
    fs::write(&path, DOUBLED).expect("the file of the user is written");
    let user = session.load(&path).expect("the file of the user loads");
    let options = LinkOptions::new()
        .with_specialization(Specialization::new("evalGeneric", ["Doubled"]))
        .with_specialization(Specialization::new("evalGeneric", ["Flat"]).with_name("evalFlat"));
    let module = link(&session, &[&textures, &generic, &user], &options);
    assert_eq!(run(&module, "evalGeneric"), [0.0, 2.0, 4.0, 6.0]);
    assert_eq!(run(&module, "evalFlat"), [100.0; 4]);
    assert_eq!(run(&module, "ordinary"), [5.0; 4]);
}

#[test]
fn one_kernel_chooses_between_two_types_at_run_time() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let dynamic = source(&session, "dynamic", DYNAMIC);
    let doubled = source(&session, "doubled", DOUBLED);
    let shifted = source(&session, "shifted", SHIFTED);
    let modules = [&textures, &dynamic, &doubled, &shifted];
    let conformances = |first: &str, second: &str| {
        LinkOptions::new()
            .with_type_conformance(TypeConformance::new(first, "ITexture").with_id(0))
            .with_type_conformance(TypeConformance::new(second, "ITexture").with_id(1))
    };
    let module = link(&session, &modules, &conformances("Doubled", "Shifted"));
    assert_eq!(run(&module, "evalDynamic"), [0.0, 11.0, 4.0, 13.0]);
    let module = link(&session, &modules, &conformances("Shifted", "Doubled"));
    assert_eq!(run(&module, "evalDynamic"), [10.0, 2.0, 12.0, 6.0]);
}

/// A module whose colour is a type that another module exports, with a kernel
/// that scales each colour of a buffer.
const COLOURS: &str = r#"
public interface IColour { public This scaled(float factor); }

public extern struct Colour : IColour;

RWStructuredBuffer<Colour> colours;

[shader("compute")]
[numthreads(1, 1, 1)]
void scale(uint3 id : SV_DispatchThreadID)
{
    colours[id.x] = colours[id.x].scaled(float(id.x + 2));
}
"#;

const RGB: &str = r"
import colours;

export public struct Colour : IColour
{
    public float r;
    public float g;
    public float b;

    public This scaled(float factor) { return { r * factor, g * factor, b * factor }; }
}
";

const SPECTRAL: &str = r"
import colours;

export public struct Colour : IColour
{
    public float r;
    public float g;
    public float b;
    public float w;

    public This scaled(float factor) { return { r * factor, g * factor, b * factor, w * factor }; }
}
";

const fn value(name: &'static str, offset: usize) -> StructField {
    StructField {
        name,
        offset,
        ty: StructFieldType::Plain("float"),
    }
}

/// A colour of `N` values, the element of the buffer `colours`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Values<const N: usize>([f32; N]);

impl<const N: usize> StructElement for Values<N> {
    const SLANG_NAME: &'static str = "Colour";
    const STRIDE: usize = 4 * N;
    const FIELDS: &'static [StructField] = if N == 3 {
        &[value("r", 0), value("g", 4), value("b", 8)]
    } else {
        &[value("r", 0), value("g", 4), value("b", 8), value("w", 12)]
    };

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend(self.0.iter().flat_map(|value| value.to_le_bytes()));
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        let (values, _) = bytes.as_chunks::<4>();
        let values: Vec<f32> = values.iter().copied().map(f32::from_le_bytes).collect();
        values.try_into().ok().map(Self)
    }
}

/// Runs the kernel `scale` of `module` on `colours`.
fn scale<const N: usize>(module: &Module, colours: &[Values<N>]) -> slango::Result<Vec<Values<N>>> {
    let buffer = Buffer::from_slice(module.device(), colours).expect("the colours");
    module
        .kernel("scale")
        .expect("the kernel of the module")
        .call()
        .bind("colours", &buffer)
        .dispatch([2, 1, 1])?;
    buffer.read()
}

#[test]
fn the_colour_type_of_a_program_is_chosen_by_a_link() {
    let session = session();
    let colours = source(&session, "colours", COLOURS);
    let rgb = source(&session, "rgb", RGB);
    let spectral = source(&session, "spectral", SPECTRAL);
    let options = LinkOptions::new();
    let rgb = link(&session, &[&colours, &rgb], &options);
    let spectral = link(&session, &[&colours, &spectral], &options);

    let three = [Values([1.0, 2.0, 3.0]), Values([4.0, 5.0, 6.0])];
    let four = [Values([1.0, 2.0, 3.0, 4.0]), Values([5.0, 6.0, 7.0, 8.0])];
    assert_eq!(
        scale(&rgb, &three).expect("the kernel of three values runs"),
        [Values([2.0, 4.0, 6.0]), Values([12.0, 15.0, 18.0])]
    );
    assert_eq!(
        scale(&spectral, &four).expect("the kernel of four values runs"),
        [
            Values([2.0, 4.0, 6.0, 8.0]),
            Values([15.0, 18.0, 21.0, 24.0])
        ]
    );

    let error = scale(&rgb, &four).expect_err("the elements have four values");
    assert_error(&error, ErrorKind::InvalidArgument, &["colours"]);
    let error = scale(&spectral, &three).expect_err("the elements have three values");
    assert_error(&error, ErrorKind::InvalidArgument, &["colours"]);
}

const LOOP: &str = r#"
public extern static const int COUNT = 1;

RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void sum(uint3 id : SV_DispatchThreadID)
{
    float total[1];
    total[0] = 0.0;
    for (int i = 0; i < COUNT; ++i) { total[0] += float(i) + float(id.x); }
    results[id.x] = total[0];
}
"#;

#[test]
fn a_constant_of_another_module_bounds_a_loop() {
    let session = session();
    let main = source(&session, "main_loop", LOOP);
    let four = source(
        &session,
        "four",
        "export public static const int COUNT = 4;",
    );
    let two = source(&session, "two", "export public static const int COUNT = 2;");
    let options = LinkOptions::new();
    let run_with = |modules: &[&LinkModule]| run(&link(&session, modules, &options), "sum");
    assert_eq!(run_with(&[&main]), [0.0, 1.0, 2.0, 3.0]);
    assert_eq!(run_with(&[&main, &four]), [6.0, 10.0, 14.0, 18.0]);
    assert_eq!(run_with(&[&main, &two]), [1.0, 3.0, 5.0, 7.0]);
    assert_eq!(run_with(&[&main, &four, &two]), [1.0, 3.0, 5.0, 7.0]);
}

/// A module whose global type parameter the kernel `evalGlobal` uses.
const GLOBAL: &str = r#"
import textures;

type_param TTexture : ITexture;

[shader("compute")]
[numthreads(1, 1, 1)]
void evalGlobal(uint3 id : SV_DispatchThreadID)
{
    TTexture texture = {};
    results[id.x] = texture.eval(float(id.x));
}
"#;

#[test]
fn a_global_type_parameter_takes_a_type_of_a_link() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let global = source(&session, "global", GLOBAL);
    let doubled = source(&session, "doubled", DOUBLED);
    let modules = [&textures, &global, &doubled];
    let options = LinkOptions::new().with_global_arguments(["Doubled"]);
    let module = link(&session, &modules, &options);
    assert_eq!(run(&module, "evalGlobal"), [0.0, 2.0, 4.0, 6.0]);

    let options = LinkOptions::new().with_global_arguments(["Doubled", "Flat"]);
    let error = link_error(&session, &modules, &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["take 1 global type arguments, and the options give 2"],
    );
}

#[test]
fn a_missing_global_type_argument_is_refused() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let global = source(&session, "global", GLOBAL);
    let second = source(
        &session,
        "second",
        "import textures;\n\ntype_param TSecond : ITexture;\n",
    );
    let options = LinkOptions::new();
    let error = link_error(&session, &[&textures, &global], &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &[
            "take 1 global type arguments, and the options give 0, so 1 is missing",
            "`LinkOptions::with_global_arguments`",
        ],
    );
    let modules = [&textures, &global, &second];
    let options = options.with_global_arguments([""; 0]);
    let error = link_error(&session, &modules, &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["give 0, so 2 are missing"],
    );
    let options = LinkOptions::new().with_global_arguments(["Flat", "Flat"]);
    let module = link(&session, &modules, &options);
    assert_eq!(run(&module, "evalGlobal"), [100.0; 4]);
}

#[test]
fn a_global_parameter_of_an_interface_type_is_named_by_the_error_of_its_link() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let held = source(
        &session,
        "held",
        "import textures;\n\nConstantBuffer<ITexture> held;\n",
    );
    let modules = [&textures, &held];
    let error = link_error(&session, &modules, &LinkOptions::new());
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["so 1 is missing", "global parameter of an interface type"],
    );
    let options = LinkOptions::new().with_global_arguments(["Flat"]);
    let error = link_error(&session, &modules, &options);
    assert_error(&error, ErrorKind::UnsupportedParameter, &["`held`"]);
}

/// A module with one global parameter named `x` of the type `TYPE`, which its
/// kernel `ENTRY` writes to a buffer of its own, and the kernel `freeENTRY`,
/// which uses no parameter of that name.
const SAME_NAME: &str = r#"
PARAMETER

RWStructuredBuffer<float> resultsENTRY;

[shader("compute")]
[numthreads(1, 1, 1)]
void ENTRY(uint3 id : SV_DispatchThreadID) { resultsENTRY[id.x] = READ; }

[shader("compute")]
[numthreads(1, 1, 1)]
void freeENTRY(uint3 id : SV_DispatchThreadID) { resultsENTRY[id.x] = 7.0; }
"#;

fn same_name(entry: &str, parameter: &str, read: &str) -> String {
    SAME_NAME
        .replace("PARAMETER", parameter)
        .replace("READ", read)
        .replace("ENTRY", entry)
}

/// Returns what the kernel `name` writes to its buffer `results`, without
/// another argument.
fn run_free(module: &Module, name: &str, results: &str) -> Vec<f32> {
    let buffer = Buffer::<f32>::zeroed(module.device(), 2).expect("the results");
    module
        .kernel(name)
        .expect("the kernel uses no parameter of a shared name")
        .call()
        .bind(results, &buffer)
        .dispatch([2, 1, 1])
        .expect("the kernel runs");
    buffer.read().expect("the results")
}

#[test]
fn a_kernel_with_two_uniforms_of_one_name_is_refused() {
    let session = session();
    let first = source(
        &session,
        "first",
        &same_name("first", "uniform float x;", "x"),
    );
    let second = source(
        &session,
        "second",
        &same_name("second", "uniform float x;", "x"),
    );
    let alone = link(&session, &[&second], &LinkOptions::new());
    let results = Buffer::<f32>::zeroed(session.device(), 2).expect("the results");
    alone
        .kernel("second")
        .expect("the kernel of one module")
        .call()
        .set("x", 4.0_f32)
        .bind("resultssecond", &results)
        .dispatch([2, 1, 1])
        .expect("the kernel runs");
    assert_eq!(results.read().expect("the results"), [4.0; 2]);

    let both = link(&session, &[&first, &second], &LinkOptions::new());
    for name in ["first", "second"] {
        let error = both.kernel(name).expect_err("`x` stands for two values");
        assert_error(
            &error,
            ErrorKind::InvalidArgument,
            &[
                &format!("the kernel `{name}` cannot be used"),
                "several global parameters named `x`",
                "the modules `first`, `second`",
            ],
        );
    }
    assert_eq!(run_free(&both, "freefirst", "resultsfirst"), [7.0; 2]);
    assert_eq!(run_free(&both, "freesecond", "resultssecond"), [7.0; 2]);
}

/// Checks that a kernel that reads a uniform of a repeated name and has the
/// resource `resource`, which the device refuses, is refused for the resource
/// in a link of its module alone, and for the name in a link of both modules.
/// `read` is the value that it writes, and `ENTRY` stands for its name in both.
#[cfg(any(feature = "wgpu", feature = "cpu"))]
fn assert_a_repeated_name_is_reported_first(session: &LinkSession, resource: &str, read: &str) {
    let parameters = format!("uniform float x;\n{resource}");
    let [first, second] =
        ["first", "second"].map(|name| source(session, name, &same_name(name, &parameters, read)));
    let error = link(session, &[&first], &LinkOptions::new())
        .kernel("first")
        .expect_err("the device refuses the resource");
    assert_error(&error, ErrorKind::Unsupported, &["the kernel `first` uses"]);
    let both = link(session, &[&first, &second], &LinkOptions::new());
    for name in ["first", "second"] {
        let error = both.kernel(name).expect_err("`x` stands for two values");
        assert_error(
            &error,
            ErrorKind::InvalidArgument,
            &["several global parameters named `x`"],
        );
    }
}

#[cfg(feature = "wgpu")]
#[test]
fn a_repeated_name_is_reported_before_a_pointer() {
    assert_a_repeated_name_is_reported_first(
        &session(),
        "uniform float *pointerENTRY;",
        "x + *pointerENTRY",
    );
}

#[cfg(feature = "cpu")]
#[test]
fn a_repeated_name_is_reported_before_an_acceleration_structure_on_the_cpu() {
    let session = LinkSession::new(&crate::common::cpu_device()).expect("a link session");
    assert_a_repeated_name_is_reported_first(
        &session,
        "RaytracingAccelerationStructure sceneENTRY;",
        "x",
    );
}

#[test]
fn a_kernel_with_two_resources_or_nested_values_of_one_name_is_refused() {
    let buffer = ("StructuredBuffer<float> x;", "x[0]");
    let texture = ("Texture2D<float4> x;", "x.Load(int3(0, 0, 0)).x");
    let value = ("uniform float x;", "x");
    let block = (
        "struct BlockENTRY { float inner; }\nConstantBuffer<BlockENTRY> x;",
        "x.inner",
    );
    let nested = (
        "struct NestedENTRY { float inner; }\nuniform NestedENTRY x;",
        "x.inner",
    );
    let other_block = (
        "struct OtherENTRY { float other; }\nParameterBlock<OtherENTRY> x;",
        "x.other",
    );
    let resources = (
        "struct ResourcesENTRY { StructuredBuffer<float> items; }\nParameterBlock<ResourcesENTRY> x;",
        "x.items[0]",
    );
    let other_nested = (
        "struct OtherENTRY { float other; }\nuniform OtherENTRY x;",
        "x.other",
    );
    for (first, second) in [
        (buffer, buffer),
        (texture, texture),
        (buffer, value),
        (block, block),
        (nested, nested),
        (block, nested),
        (nested, other_nested),
        (other_block, resources),
        (block, value),
    ] {
        let session = session();
        let one = source(&session, "one", &same_name("one", first.0, first.1));
        let two = source(&session, "two", &same_name("two", second.0, second.1));
        let module = link(&session, &[&one, &two], &LinkOptions::new());
        for name in ["one", "two"] {
            let error = module
                .kernel(name)
                .expect_err("the path stands for two parameters");
            assert_error(
                &error,
                ErrorKind::InvalidArgument,
                &[
                    &format!("the kernel `{name}` cannot be used"),
                    "several global parameters named `x`",
                    "the modules `one`, `two`",
                ],
            );
        }
        assert_eq!(run_free(&module, "freeone", "resultsone"), [7.0; 2]);
    }
}

#[test]
fn a_parameter_that_two_modules_import_is_one_parameter() {
    let session = session();
    let shared = source(
        &session,
        "shared",
        "public uniform float x;\npublic RWStructuredBuffer<float> results;\n",
    );
    let kernel = |name: &str, factor: &str| {
        format!(
            "import shared;\n\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid {name}(uint3 id : SV_DispatchThreadID) {{ results[id.x] = {factor} * x; }}\n"
        )
    };
    let once = source(&session, "once", &kernel("runOnce", "1.0"));
    let twice = source(&session, "twice", &kernel("runTwice", "2.0"));
    let module = link(&session, &[&shared, &once, &twice], &LinkOptions::new());
    for (name, expected) in [("runOnce", 3.0), ("runTwice", 6.0)] {
        let results = Buffer::<f32>::zeroed(session.device(), 2).expect("the results");
        module
            .kernel(name)
            .expect("the kernel of the link")
            .call()
            .set("x", 3.0_f32)
            .bind("results", &results)
            .dispatch([2, 1, 1])
            .expect("the kernel runs");
        assert_eq!(results.read().expect("the results"), [expected; 2]);
    }
}

#[test]
fn a_parameter_of_a_kernel_hides_an_unused_global_of_its_name() {
    let session = session();
    let shader = r#"
uniform float x;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void own(uint3 id : SV_DispatchThreadID, uniform float x) { results[id.x] = x; }
"#;
    let own = source(&session, "own", shader);
    for module in [
        link(&session, &[&own], &LinkOptions::new()),
        load(session.device(), shader),
    ] {
        let results = Buffer::<f32>::zeroed(session.device(), 2).expect("the results");
        module
            .kernel("own")
            .expect("the kernel uses one parameter of the name")
            .call()
            .set("x", 3.0_f32)
            .bind("results", &results)
            .dispatch([2, 1, 1])
            .expect("the kernel runs");
        assert_eq!(results.read().expect("the results"), [3.0; 2]);
    }
}

#[test]
fn a_kernel_that_reads_its_uniform_and_a_global_of_the_same_name_is_refused() {
    let session = session();
    let shader = r#"
uniform float x;
RWStructuredBuffer<float> results;

float readGlobal() { return x; }

[shader("compute")]
[numthreads(1, 1, 1)]
void sum(uint3 id : SV_DispatchThreadID, uniform float x) { results[id.x] = x + readGlobal(); }
"#;
    let both = source(&session, "both", shader);
    for module in [
        link(&session, &[&both], &LinkOptions::new()),
        load(session.device(), shader),
    ] {
        let error = module.kernel("sum").expect_err("`x` stands for two values");
        assert_error(
            &error,
            ErrorKind::InvalidArgument,
            &["the kernel `sum` uses two parameters at the path `x`"],
        );
    }
}

#[test]
fn a_module_from_memory_imports_another_by_its_name() {
    let session = session();
    let base = source(
        &session,
        "base",
        r#"
public float twice(float x) { return 2.0 * x; }

RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void inBase(uint3 id : SV_DispatchThreadID) { results[id.x] = twice(float(id.x)); }
"#,
    );
    let top = source(
        &session,
        "top",
        r#"
import base;

RWStructuredBuffer<float> outputs;

[shader("compute")]
[numthreads(1, 1, 1)]
void inTop(uint3 id : SV_DispatchThreadID) { outputs[id.x] = twice(float(id.x)) + 1.0; }
"#,
    );
    let both = link(&session, &[&base, &top], &LinkOptions::new());
    assert_eq!(run(&both, "inBase"), [0.0, 2.0, 4.0, 6.0]);
    let outputs = Buffer::<f32>::zeroed(session.device(), 4).expect("the outputs");
    both.kernel("inTop")
        .expect("the kernel of the second module")
        .call()
        .bind("outputs", &outputs)
        .dispatch([4, 1, 1])
        .expect("the kernel runs");
    assert_eq!(outputs.read().expect("the outputs"), [1.0, 3.0, 5.0, 7.0]);

    let alone = link(&session, &[&top], &LinkOptions::new());
    let error = alone
        .kernel("inBase")
        .expect_err("the module that is only imported adds no entry point");
    assert_eq!(error.kind(), ErrorKind::NotFound, "{error:?}");
}

#[test]
fn a_file_that_an_import_loaded_can_be_listed() {
    let session = session();
    let directory = directory("imported");
    fs::write(directory.join("my-textures.slang"), TEXTURES).expect("the import is written");
    let user = directory.join("user.slang");
    fs::write(&user, EXPORTED.replace("textures", "my_textures")).expect("the user is written");
    let user = session.load(&user).expect("the file of the user loads");
    let textures = session
        .load(directory.join("my-textures.slang"))
        .expect("the imported file loads");
    let module = link(&session, &[&textures, &user], &LinkOptions::new());
    assert_eq!(run(&module, "evalLinked"), [0.0, 1.0, 4.0, 9.0]);
}

#[test]
fn only_the_named_entry_points_are_compiled() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let options = LinkOptions::new()
        .with_specialization(Specialization::new("evalGeneric", ["Flat"]).with_name("evalFlat"))
        .with_entry_points(["evalFlat"]);
    let module = link(&session, &[&textures, &generic], &options);
    assert_eq!(run(&module, "evalFlat"), [100.0; 4]);
    for name in ["evalLinked", "ordinary", "evalGeneric"] {
        let error = module
            .kernel(name)
            .expect_err("the entry point is left out");
        assert_eq!(error.kind(), ErrorKind::NotFound, "{error:?}");
    }
}

#[test]
fn an_equal_link_returns_the_same_module_and_an_earlier_one_keeps_running() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let doubled = source(&session, "doubled", DOUBLED);
    let first = link(
        &session,
        &[&textures, &generic, &doubled],
        &specialized("evalGeneric", "Doubled"),
    );
    let again = link(
        &session.clone(),
        &[&textures, &generic, &doubled],
        &specialized("evalGeneric", "Doubled"),
    );
    let same = |one: &Module, other: &Module| {
        std::ptr::eq(
            one.kernel("evalGeneric").expect("the kernel"),
            other.kernel("evalGeneric").expect("the kernel"),
        )
    };
    assert!(same(&first, &again));

    let error = session
        .load_from_source("broken", "import textures;\n\nfloat broken( {}\n")
        .expect_err("the text has a syntax error");
    assert_error(&error, ErrorKind::Compile, &["`broken`"]);
    assert_eq!(run(&first, "evalGeneric"), [0.0, 2.0, 4.0, 6.0]);

    let shifted = source(&session, "shifted", SHIFTED);
    let second = link(
        &session,
        &[&textures, &generic, &shifted],
        &specialized("evalGeneric", "Shifted"),
    );
    assert!(!same(&first, &second));
    assert_eq!(run(&second, "evalGeneric"), [10.0, 11.0, 12.0, 13.0]);
    assert_eq!(run(&first, "evalGeneric"), [0.0, 2.0, 4.0, 6.0]);
    drop(session);
    assert_eq!(run(&first, "evalGeneric"), [0.0, 2.0, 4.0, 6.0]);
}

/// The start of a module whose fragment entry point `fsPaint` changes the
/// colour of [`FLAT`], which follows it, with a type of another module.
const PAINT: &str = r#"
public interface IPaint { float4 change(float4 colour); }

public extern struct Paint : IPaint;

[shader("fragment")]
float4 fsPaint(VOut input) : SV_Target
{
    Paint paint = {};
    return paint.change(input.colour);
}
"#;

const ROTATED: &str = r"
import paint;

export public struct Paint : IPaint
{
    public float4 change(float4 colour) { return colour.brga; }
}
";

#[test]
fn a_render_pipeline_draws_with_a_type_of_another_module() {
    let session = session();
    let paint = source(&session, "paint", &format!("{PAINT}{FLAT}"));
    let rotated = source(&session, "rotated", ROTATED);
    let module = link(&session, &[&paint, &rotated], &LinkOptions::new());
    let options = RenderPipelineOptions::default();
    let pipeline = RenderPipeline::new(&module, "vsMain", "fsPaint", &options)
        .expect("the render pipeline of a link");
    let device = session.device();
    let corners = [[-1.0, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]];
    let target = texture(device, [4, 4], TextureFormat::Rgba8Unorm);
    Triangles::new(device, &[(corners, RED)])
        .draw(&pipeline, &target, Some(BLUE))
        .expect("the triangle is drawn");
    assert_eq!(pixel_at(&read(&target), 4, 1, 1), GREEN_PIXEL);
}

#[test]
fn a_render_pipeline_draws_with_a_texture_of_another_module() {
    let session = session();
    let device = session.device();
    let paint = source(&session, "paint", &format!("{PAINT}{FLAT}"));
    let pictured = source(
        &session,
        "pictured",
        r"
import paint;

Texture2D<float4> picture;

export public struct Paint : IPaint
{
    public float4 change(float4 colour) { return picture.Load(int3(int(colour.x), 0, 0)); }
}
",
    );
    let module = link(&session, &[&paint, &pictured], &LinkOptions::new());
    let options = RenderPipelineOptions::default();
    let pipeline = RenderPipeline::new(&module, "vsMain", "fsPaint", &options)
        .expect("the pipeline of a link");
    let picture = Texture::from_pixels(
        device,
        [2, 1],
        slango::ColourFormat::Rgba8Unorm,
        &[[0, 0, 0, 255], GREEN_PIXEL],
    )
    .expect("the picture");
    let whole = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    let triangle = Triangles::new(device, &[(whole, RED)]);
    let target = texture(device, [4, 4], TextureFormat::Rgba8Unorm);
    pipeline
        .draw()
        .vertex("input.position", &triangle.positions)
        .vertex("input.colour", &triangle.colours)
        .texture("picture", &picture)
        .target(&target)
        .clear(BLUE)
        .submit(triangle.vertices)
        .expect("the draw");
    assert_eq!(read(&target), [GREEN_PIXEL; 16]);
}

#[test]
fn a_fragment_entry_point_with_two_uniforms_of_one_name_is_refused() {
    let session = session();
    let paint = source(
        &session,
        "paint",
        &format!("{PAINT}{FLAT}\nuniform float4 tint;\n"),
    );
    let tinted = source(
        &session,
        "tinted",
        r#"
uniform float4 tint;

[shader("fragment")]
float4 fsTinted() : SV_Target { return tint; }
"#,
    );
    let rotated = source(&session, "rotated", ROTATED);
    let module = link(&session, &[&paint, &rotated, &tinted], &LinkOptions::new());
    let options = RenderPipelineOptions::default();
    RenderPipeline::new(&module, "vsMain", "fsPaint", &options)
        .expect("the pipeline without a parameter of a shared name");
    let error = RenderPipeline::new(&module, "vsMain", "fsTinted", &options)
        .expect_err("`tint` stands for two values");
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &[
            "`fsTinted` cannot be used",
            "several global parameters named `tint`",
            "the modules `paint`, `tinted`",
        ],
    );
}

#[test]
fn a_generic_vertex_or_fragment_entry_point_without_types_is_named_by_its_error() {
    let session = session();
    let text = r#"
interface IPaint { float4 change(float4 value); }

[shader("vertex")]
float4 vsPlain(float3 position : POSITION) : SV_Position { return float4(position, 1.0); }

[shader("vertex")]
float4 vsGeneric<P : IPaint>(float3 position : POSITION) : SV_Position
{
    P paint = {};
    return paint.change(float4(position, 1.0));
}

[shader("fragment")]
float4 fsPlain() : SV_Target { return float4(1.0); }

[shader("fragment")]
float4 fsGeneric<P : IPaint>() : SV_Target
{
    P paint = {};
    return paint.change(float4(1.0));
}
"#;
    let generic = source(&session, "generic", text);
    let options = RenderPipelineOptions::default();
    for module in [
        link(&session, &[&generic], &LinkOptions::new()),
        load(session.device(), text),
    ] {
        RenderPipeline::new(&module, "vsPlain", "fsPlain", &options)
            .expect("the pipeline without a generic entry point");
        for (vertex, fragment, refused) in [
            (
                "vsGeneric",
                "fsPlain",
                "the vertex entry point `vsGeneric` is generic",
            ),
            (
                "vsPlain",
                "fsGeneric",
                "the fragment entry point `fsGeneric` is generic",
            ),
        ] {
            let error = RenderPipeline::new(&module, vertex, fragment, &options)
                .expect_err("nothing gives the entry point its types");
            assert_error(
                &error,
                ErrorKind::InvalidArgument,
                &[refused, "`Specialization`"],
            );
        }
    }
}

#[test]
fn an_unresolved_type_of_a_fragment_entry_point_is_refused_by_its_pipeline() {
    let session = session();
    let paint = source(&session, "paint", &format!("{PAINT}{FLAT}"));
    let module = link(&session, &[&paint], &LinkOptions::new());
    let options = RenderPipelineOptions::default();
    RenderPipeline::new(&module, "vsMain", "fsMain", &options)
        .expect("the pipeline without the unresolved type");
    let error = RenderPipeline::new(&module, "vsMain", "fsPaint", &options)
        .expect_err("no module exports `Paint`");
    assert_error(&error, ErrorKind::Compile, &["Paint"]);
}

#[test]
fn an_unresolved_type_of_a_kernel_fails_the_link() {
    let session = session();
    let colours = source(&session, "colours", COLOURS);
    let error = link_error(&session, &[&colours], &LinkOptions::new());
    assert_error(&error, ErrorKind::Compile, &["`colours`", "Colour"]);
}

#[test]
fn an_unknown_type_is_not_found() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let modules = [&textures, &generic];
    let error = link_error(&session, &modules, &specialized("evalGeneric", "Missing"));
    assert_error(
        &error,
        ErrorKind::NotFound,
        &["no type is named `Missing` in the modules `textures`, `generic`"],
    );
    let options =
        LinkOptions::new().with_type_conformance(TypeConformance::new("Flat", "IMissing"));
    let error = link_error(&session, &modules, &options);
    assert_error(&error, ErrorKind::NotFound, &["`IMissing`"]);
}

#[test]
fn a_type_name_with_two_declarations_is_refused() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let same = |name: &str, value: &str| {
        let text = format!(
            "import textures;\n\npublic struct Same : ITexture {{ public float eval(float x) {{ return {value}; }} }}\n"
        );
        source(&session, name, &text)
    };
    let (one, two) = (same("one", "1.0"), same("two", "2.0"));
    let error = link_error(
        &session,
        &[&textures, &generic, &one, &two],
        &specialized("evalGeneric", "Same"),
    );
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &[
            "the name `Same` is one type in the module `one` and another in the module `two`",
            "put each in a namespace of its own",
        ],
    );
}

#[test]
fn a_type_that_does_not_implement_the_interface_is_refused() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let other = source(&session, "other", "public struct Other { public float x; }");
    let modules = [&textures, &generic, &other];
    let error = link_error(&session, &modules, &specialized("evalGeneric", "Other"));
    assert_error(
        &error,
        ErrorKind::Compile,
        &["`evalGeneric<T : ITexture>`", "`Other`"],
    );
    let options =
        LinkOptions::new().with_type_conformance(TypeConformance::new("Other", "ITexture"));
    let error = link_error(&session, &modules, &options);
    assert_error(
        &error,
        ErrorKind::Compile,
        &["the type `Other` does not implement the interface `ITexture`"],
    );
    let options = LinkOptions::new().with_type_conformance(TypeConformance::new("Flat", "Other"));
    let error = link_error(&session, &modules, &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["`Other` is not an interface"],
    );
}

#[test]
fn type_arguments_of_a_wrong_number_are_refused() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let modules = [&textures, &generic];
    let options = LinkOptions::new()
        .with_specialization(Specialization::new("evalGeneric", ["Flat", "Flat"]));
    let error = link_error(&session, &modules, &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["`evalGeneric` takes 1 type arguments, and its specialization gives 2"],
    );
    let error = link_error(&session, &modules, &specialized("ordinary", "Flat"));
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["the entry point `ordinary` is not generic"],
    );
    let sized = source(
        &session,
        "sized",
        r#"
import textures;

[shader("compute")]
[numthreads(1, 1, 1)]
void sized<T : ITexture, let N : int>(uint3 id : SV_DispatchThreadID)
{
    T texture = {};
    results[id.x] = texture.eval(float(N));
}
"#,
    );
    let options =
        LinkOptions::new().with_specialization(Specialization::new("sized", ["Flat", "4"]));
    let error = link_error(&session, &[&textures, &sized], &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["parameter `N`, which is a value", "`extern static const`"],
    );
}

#[test]
fn names_that_slang_cannot_take_are_refused() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let modules = [&textures, &generic];
    let named = |name: &str| {
        LinkOptions::new()
            .with_specialization(Specialization::new("evalGeneric", ["Flat"]).with_name(name))
    };
    let error = link_error(&session, &modules, &named(""));
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["a specialization of the entry point `evalGeneric` is empty"],
    );
    for options in [
        named("a\0b"),
        specialized("a\0b", "Flat"),
        specialized("evalGeneric", "a\0b"),
        LinkOptions::new().with_type_conformance(TypeConformance::new("a\0b", "ITexture")),
        LinkOptions::new().with_type_conformance(TypeConformance::new("Flat", "a\0b")),
        LinkOptions::new().with_global_arguments(["a\0b"]),
        LinkOptions::new().with_entry_points(["a\0b"]),
    ] {
        let error = link_error(&session, &modules, &options);
        assert_error(&error, ErrorKind::InvalidArgument, &["\"a\\0b\"", "NUL"]);
    }
    let error = session
        .load_from_source("a\0b", TEXTURES)
        .expect_err("the name holds a NUL byte");
    assert_error(&error, ErrorKind::InvalidArgument, &["\"a\\0b\"", "NUL"]);
}

#[test]
fn a_type_made_of_types_of_two_modules_needs_a_module_that_imports_both() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let doubled = source(&session, "doubled", DOUBLED);
    let raised = source(
        &session,
        "raised",
        r"
import textures;

public struct Raised<T : ITexture> : ITexture
{
    public float eval(float x) { T inner = {}; return inner.eval(x) + 1.0; }
}
",
    );
    let options = specialized("evalGeneric", "Raised<Doubled>");
    let error = link_error(
        &session,
        &[&textures, &generic, &doubled, &raised],
        &options,
    );
    assert_error(&error, ErrorKind::NotFound, &["`Raised<Doubled>`"]);
    let both = source(&session, "both", "import doubled;\nimport raised;\n");
    let module = link(
        &session,
        &[&textures, &generic, &doubled, &raised, &both],
        &options,
    );
    assert_eq!(run(&module, "evalGeneric"), [1.0, 3.0, 5.0, 7.0]);
}

#[test]
fn an_unknown_entry_point_is_not_found() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let modules = [&textures, &generic];
    let expected = [
        "no entry point is named `missing`, and the entry points are `evalLinked`, `evalGeneric`, `ordinary`",
    ];
    let error = link_error(&session, &modules, &specialized("missing", "Flat"));
    assert_error(&error, ErrorKind::NotFound, &expected);
    let options = LinkOptions::new().with_entry_points(["missing"]);
    let error = link_error(&session, &modules, &options);
    assert_error(&error, ErrorKind::NotFound, &expected);
    let helper = source(&session, "helper", &helper("1.0"));
    let error = link_error(&session, &[&helper], &options);
    assert_error(
        &error,
        ErrorKind::NotFound,
        &["no entry point is named `missing`, because the modules have none"],
    );
}

#[test]
fn two_kernels_of_one_name_are_refused() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let other = source(&session, "other", GENERIC);
    let options = LinkOptions::new().with_entry_points(["ordinary"]);
    let error = link_error(&session, &[&generic, &other], &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["`ordinary`, one of the module `generic` and one of the module `other`"],
    );
    let error = link_error(
        &session,
        &[&textures, &generic, &other],
        &specialized("evalGeneric", "Flat").with_entry_points(["evalGeneric"]),
    );
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &[
            "`evalGeneric`",
            "the module `generic` and the module `other`",
        ],
    );
    let options = specialized("evalGeneric", "Flat")
        .with_specialization(Specialization::new("evalGeneric", ["Flat"]));
    let error = link_error(&session, &[&textures, &generic], &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &[
            "named `evalGeneric`",
            "a specialization of an entry point of the module `generic`",
            "`Specialization::with_name`",
        ],
    );
}

#[test]
fn a_generic_entry_point_may_share_its_name_with_one_of_another_stage() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let fragment = source(
        &session,
        "fragment",
        r#"
[shader("vertex")]
float4 vsMain(float3 position : POSITION) : SV_Position { return float4(position, 1.0); }

[shader("fragment")]
float4 evalGeneric() : SV_Target { return float4(0.0, 1.0, 0.0, 1.0); }
"#,
    );
    let module = link(
        &session,
        &[&fragment, &textures, &generic],
        &specialized("evalGeneric", "Flat"),
    );
    assert_eq!(run(&module, "evalGeneric"), [100.0; 4]);
    RenderPipeline::new(
        &module,
        "vsMain",
        "evalGeneric",
        &RenderPipelineOptions::default(),
    )
    .expect("the fragment entry point of the shared name stays");
}

#[test]
fn entry_points_of_ignored_stages_may_have_one_name() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let amplification = source(
        &session,
        "amplification",
        r#"
struct Payload { uint value; }

groupshared Payload payload;

[shader("amplification")]
[numthreads(1, 1, 1)]
void main() { payload.value = 1; DispatchMesh(1, 1, 1, payload); }
"#,
    );
    let mesh = source(
        &session,
        "mesh",
        r#"
struct Vertex { float4 position : SV_Position; }

[shader("mesh")]
[numthreads(1, 1, 1)]
[outputtopology("triangle")]
void main(OutputVertices<Vertex, 3> vertices, OutputIndices<uint3, 1> triangles)
{
    SetMeshOutputCounts(3, 1);
    for (uint i = 0; i < 3; ++i) { vertices[i].position = float4(0.0, 0.0, 0.0, 1.0); }
    triangles[0] = uint3(0, 1, 2);
}
"#,
    );
    let module = link(
        &session,
        &[&textures, &amplification, &mesh],
        &LinkOptions::new(),
    );
    assert_eq!(run(&module, "evalLinked"), [100.0; 4]);
}

/// Links two modules with a ray generation entry point of one name with a
/// kernel.
fn link_two_ray_generation_shaders(session: &LinkSession) -> slango::Result<Module> {
    let textures = source(session, "textures", TEXTURES);
    let text = "[shader(\"raygeneration\")]\nvoid castRays() {}\n";
    let (one, two) = (source(session, "one", text), source(session, "two", text));
    session.link(&[&textures, &one, &two], &LinkOptions::new())
}

#[cfg(feature = "wgpu")]
#[test]
fn ray_tracing_entry_points_of_one_name_are_ignored() {
    let module = link_two_ray_generation_shaders(&session()).expect("a load ignores both");
    assert_eq!(run(&module, "evalLinked"), [100.0; 4]);
}

#[cfg(feature = "rhi")]
#[test]
fn ray_tracing_entry_points_of_one_name_are_refused() {
    let error =
        link_two_ray_generation_shaders(&session()).expect_err("a pipeline could take either");
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["`castRays`, one of the module `one` and one of the module `two`"],
    );
}

#[cfg(feature = "cpu")]
#[test]
fn ray_tracing_entry_points_of_one_name_are_ignored_on_the_cpu() {
    let session = LinkSession::new(&crate::common::cpu_device()).expect("a link session");
    let module = link_two_ray_generation_shaders(&session).expect("a load ignores both");
    assert_eq!(run(&module, "evalLinked"), [100.0; 4]);
}

#[test]
fn entry_points_of_two_stages_may_have_one_name() {
    let session = session();
    let vertex = source(
        &session,
        "vertex",
        r#"
[shader("vertex")]
float4 main(float3 position : POSITION) : SV_Position { return float4(position, 1.0); }
"#,
    );
    let fragment = source(
        &session,
        "fragment",
        r#"
[shader("fragment")]
float4 main() : SV_Target { return float4(0.0, 1.0, 0.0, 1.0); }
"#,
    );
    let options = LinkOptions::new().with_entry_points(["main"]);
    let module = link(&session, &[&vertex, &fragment], &options);
    RenderPipeline::new(&module, "main", "main", &RenderPipelineOptions::default())
        .expect("the pipeline of both entry points");
}

#[test]
fn a_repeated_identifier_of_an_interface_is_refused_however_its_name_is_written() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let doubled = source(
        &session,
        "doubled",
        &format!("{DOUBLED}\npublic typealias ISurface = ITexture;\n"),
    );
    let shifted = source(&session, "shifted", SHIFTED);
    for interface in ["ITexture", " ITexture", "ISurface"] {
        let options = LinkOptions::new()
            .with_type_conformance(TypeConformance::new("Flat", "ITexture").with_id(7))
            .with_type_conformance(TypeConformance::new("Shifted", "ITexture"))
            .with_type_conformance(TypeConformance::new("Doubled", interface).with_id(7));
        let error = link_error(&session, &[&textures, &doubled, &shifted], &options);
        assert_error(
            &error,
            ErrorKind::InvalidArgument,
            &[
                "`Flat` and `Doubled`",
                &format!("`{interface}`"),
                "identifier 7",
            ],
        );
    }
}

#[test]
fn an_identifier_may_repeat_across_interfaces_and_be_left_to_slang() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let dynamic = source(&session, "dynamic", DYNAMIC);
    let doubled = source(
        &session,
        "doubled",
        &format!(
            "{DOUBLED}\npublic interface ILight {{ float power(); }}\n\npublic struct Sun : ILight {{ public float power() {{ return 1.0; }} }}\npublic struct Lamp : ILight {{ public float power() {{ return 2.0; }} }}\npublic struct Moon : ILight {{ public float power() {{ return 3.0; }} }}\n"
        ),
    );
    let options = LinkOptions::new()
        .with_type_conformance(TypeConformance::new("Flat", "ITexture").with_id(0))
        .with_type_conformance(TypeConformance::new("Doubled", "ITexture").with_id(1))
        .with_type_conformance(TypeConformance::new("Sun", "ILight").with_id(0))
        .with_type_conformance(TypeConformance::new("Lamp", "ILight"))
        .with_type_conformance(TypeConformance::new("Moon", "ILight"));
    let module = link(&session, &[&textures, &dynamic, &doubled], &options);
    assert_eq!(run(&module, "evalDynamic"), [100.0, 2.0, 100.0, 6.0]);
}

#[test]
fn a_list_of_modules_holds_each_module_of_the_session_once() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let options = LinkOptions::new();
    let error = link_error(&session, &[], &options);
    assert_error(&error, ErrorKind::InvalidArgument, &["lists no module"]);
    let error = link_error(&session, &[&textures, &textures], &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["the link lists the module `textures` twice"],
    );
    let other = LinkSession::new(session.device()).expect("another session");
    let foreign = source(&other, "textures", TEXTURES);
    let error = link_error(&session, &[&foreign], &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["the module `textures` belongs to another session"],
    );
}

#[test]
fn a_name_keeps_its_text_for_the_life_of_a_session() {
    let session = session();
    let path = directory("changed").join("changed.slang");
    let text = |value: u32| LOOP.replace("COUNT = 1", &format!("COUNT = {value}"));
    fs::write(&path, text(1)).expect("the file is written");
    let first = session.load(&path).expect("the file loads");
    session.load(&path).expect("the same text loads again");
    fs::write(&path, text(3)).expect("the file is changed");
    let error = session
        .load(&path)
        .expect_err("the name has another text already");
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["`changed`", "`LinkSession::load_as`"],
    );
    let second = session
        .load_as("changed_2", &path)
        .expect("the changed file loads under a new name");
    assert_eq!(second.name(), "changed_2");
    fs::write(&path, text(2)).expect("the file is changed again");
    let third = session
        .load_as("changed_3", &path)
        .expect("the file loads under a third name");
    let options = LinkOptions::new();
    assert_eq!(
        run(&link(&session, &[&first], &options), "sum"),
        [0.0, 1.0, 2.0, 3.0]
    );
    assert_eq!(
        run(&link(&session, &[&second], &options), "sum"),
        [3.0, 6.0, 9.0, 12.0]
    );
    assert_eq!(
        run(&link(&session, &[&third], &options), "sum"),
        [1.0, 3.0, 5.0, 7.0]
    );
}

/// A module that writes `value` for each thread, which the module `helper`
/// defines.
const HELPED: &str = r#"
import helper;

RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void helped(uint3 id : SV_DispatchThreadID) { results[id.x] = value; }
"#;

fn helper(value: &str) -> String {
    format!("public static const float value = {value};\n")
}

#[test]
fn another_text_of_an_imported_module_is_refused() {
    let session = session();
    let directory = directory("imported-text");
    let path = directory.join("helper.slang");
    let helped = directory.join("helped.slang");
    fs::write(&path, helper("1.0")).expect("the helper is written");
    fs::write(&helped, HELPED).expect("the file of the user is written");
    let first = session.load(&helped).expect("the file and its import load");
    session
        .load_from_source("helper", &helper("1.0"))
        .expect("the text of the import loads again");
    fs::write(&path, helper("2.0")).expect("the helper is changed");
    let expected = ["`helper` with another text", "`LinkSession::load_as`"];
    for error in [
        session.load(&path),
        session.load_as("helper", &path),
        session.load_from_source("helper", &helper("2.0")),
    ] {
        let error = error.expect_err("the import has another text");
        assert_error(&error, ErrorKind::InvalidArgument, &expected);
    }
    let options = LinkOptions::new();
    assert_eq!(
        run(&link(&session, &[&first], &options), "helped"),
        [1.0; 4]
    );

    let session = LinkSession::new(session.device()).expect("another session");
    session.load(&helped).expect("the file and its import load");
    let error = session
        .load_from_source("helper", &helper("1.0"))
        .expect_err("the import has another text, and no load named it before");
    assert_error(&error, ErrorKind::InvalidArgument, &expected);
}

#[test]
fn each_broken_text_of_a_name_gives_its_own_messages() {
    let session = session();
    for (text, message) in [
        (
            "float broken() { return first_unknown; }\n",
            "first_unknown",
        ),
        (
            "float broken() { return second_unknown; }\n",
            "second_unknown",
        ),
        ("float broken( {}\n", "broken.slang"),
    ] {
        let error = session
            .load_from_source("broken", text)
            .expect_err("the text is broken");
        assert_error(&error, ErrorKind::Compile, &["`broken`"]);
        let diagnostics = error.diagnostics().to_string();
        assert!(diagnostics.contains(message), "{diagnostics}");
    }
    source(&session, "broken", "float broken() { return 1.0; }\n");
}

#[test]
fn a_load_keeps_the_warnings_of_slang() {
    let session = session();
    let clean = source(&session, "clean", &helper("1.0"));
    assert!(clean.diagnostics().is_empty(), "{}", clean.diagnostics());
    let narrowed = source(
        &session,
        "narrowed",
        "int narrowed(float value) { int result = value; return result; }\n",
    );
    let diagnostics = narrowed.diagnostics().to_string();
    assert!(diagnostics.contains("warning"), "{diagnostics}");
    assert!(diagnostics.contains("narrowed.slang"), "{diagnostics}");
}

#[test]
fn a_text_from_memory_is_not_replaced_by_a_file_of_its_name() {
    let session = session();
    let stem = directory("stray").join("stray");
    let name = stem.to_str().expect("a path of UTF-8");
    fs::write(
        format!("{name}.slang"),
        LOOP.replace("COUNT = 1", "COUNT = 3"),
    )
    .expect("the file is written");
    let error = session
        .load_from_source(name, "float broken( {}\n")
        .expect_err("the text has a syntax error");
    let diagnostics = error.diagnostics().to_string();
    assert!(diagnostics.contains("stray (2).slang"), "{diagnostics}");
    let module = source(&session, name, LOOP);
    assert_eq!(
        run(&link(&session, &[&module], &LinkOptions::new()), "sum"),
        [0.0, 1.0, 2.0, 3.0]
    );
}

#[test]
fn a_file_with_a_numbered_path_imports_files_of_its_directory() {
    let session = session();
    let directory = directory("numbered");
    let path = directory.join("helped.slang");
    fs::write(directory.join("helper.slang"), helper("3.0")).expect("the helper is written");
    fs::write(&path, HELPED).expect("the file of the user is written");
    fs::write(
        directory.join("helped (2).slang"),
        HELPED.replace("value;", "-value;"),
    )
    .expect("a file with the first number is written");
    let module = session
        .load_as("renamed", &path)
        .expect("the import of the directory is found");
    let options = LinkOptions::new();
    assert_eq!(
        run(&link(&session, &[&module], &options), "helped"),
        [3.0; 4]
    );
    fs::write(&path, "import helper;\n\nfloat broken( {}\n").expect("the file is broken");
    let error = session
        .load_as("broken", &path)
        .expect_err("the file has a syntax error");
    assert_error(&error, ErrorKind::Compile, &["helped (4).slang"]);
}

#[test]
fn a_syntax_error_names_the_file_and_its_correction_loads() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let path = directory("syntax").join("broken.slang");
    fs::write(
        &path,
        "import textures;\n\nstruct Broken : ITexture { float eval(float x) { return } }\n",
    )
    .expect("the file is written");
    let error = session
        .load(&path)
        .expect_err("the file has a syntax error");
    assert_error(&error, ErrorKind::Compile, &["`broken`"]);
    let diagnostics = error.diagnostics().to_string();
    assert!(diagnostics.contains("broken.slang"), "{diagnostics}");
    fs::write(&path, DOUBLED).expect("the file is corrected");
    let user = session.load(&path).expect("the corrected file loads");
    let module = link(
        &session,
        &[&textures, &generic, &user],
        &specialized("evalGeneric", "Doubled"),
    );
    assert_eq!(run(&module, "evalGeneric"), [0.0, 2.0, 4.0, 6.0]);
}

#[test]
fn a_file_that_does_not_exist_cannot_be_read() {
    let error = session()
        .load(directory("absent").join("absent.slang"))
        .expect_err("no such file");
    assert_eq!(error.kind(), ErrorKind::Io, "{error:?}");
}

#[test]
fn a_generic_kernel_without_types_is_named_by_its_error() {
    let session = session();
    let module = load(
        session.device(),
        &GENERIC.replace(
            "import textures;",
            "interface ITexture { float eval(float x); }\nRWStructuredBuffer<float> results;",
        ),
    );
    assert_eq!(run(&module, "ordinary"), [5.0; 4]);
    let error = module
        .kernel("evalGeneric")
        .expect_err("a load gives no types");
    let expected = ["the kernel `evalGeneric` is generic", "`Specialization`"];
    assert_error(&error, ErrorKind::InvalidArgument, &expected);

    let textures = source(&session, "textures", TEXTURES);
    let generic = source(&session, "generic", GENERIC);
    let module = link(&session, &[&textures, &generic], &LinkOptions::new());
    let error = module
        .kernel("evalGeneric")
        .expect_err("the link gives no types");
    assert_error(&error, ErrorKind::InvalidArgument, &expected);
}

/// A module that changes each texel of a texture by a type of another module.
const PICTURE: &str = r#"
public interface IFilter { float4 change(float4 texel); }

public extern struct Filter : IFilter;

Texture2D<float4> picture;
RWStructuredBuffer<float4> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void filterPicture(uint3 id : SV_DispatchThreadID)
{
    Filter filter = {};
    results[id.x] = filter.change(picture.Load(int3(int2(id.xy), 0)));
}
"#;

#[test]
fn a_linked_kernel_reads_a_texture() {
    let session = session();
    let picture = source(&session, "picture", PICTURE);
    let user = source(
        &session,
        "user",
        "import picture;\nexport public struct Filter : IFilter { public float4 change(float4 texel) { return texel.zyxw * 2.0; } }\n",
    );
    let module = link(&session, &[&picture, &user], &LinkOptions::new());
    let texels = [[255, 0, 0, 255], [0, 255, 255, 0]];
    let image = Texture::from_pixels(
        session.device(),
        [2, 1],
        slango::ColourFormat::Rgba8Unorm,
        &texels,
    )
    .expect("the texture");
    let results = Buffer::<[f32; 4]>::zeroed(session.device(), 2).expect("the results");
    let kernel = module.kernel("filterPicture").expect("the kernel");
    kernel
        .call()
        .texture("picture", &image)
        .bind("results", &results)
        .dispatch([2, 1, 1])
        .expect("the kernel runs");
    assert_eq!(
        results.read().expect("the results"),
        [[0.0, 0.0, 2.0, 2.0], [2.0, 2.0, 0.0, 0.0]]
    );
}

/// A module that declares the read-write texture of [`PAINTER`].
const CANVAS: &str = "[format(\"rgba8\")] public RWTexture2D<float4> canvas;\n";

const PAINTER: &str = r#"
import canvas;

[shader("compute")]
[numthreads(1, 1, 1)]
void paintCanvas(uint3 id : SV_DispatchThreadID) { canvas[id.xy] = float4(0.0, 1.0, 0.0, 1.0); }
"#;

fn link_painter(session: &LinkSession) -> Module {
    let textures = source(session, "textures", TEXTURES);
    let canvas = source(session, "canvas", CANVAS);
    let painter = source(session, "painter", PAINTER);
    link(
        session,
        &[&textures, &canvas, &painter],
        &LinkOptions::new(),
    )
}

#[cfg(feature = "wgpu")]
#[test]
fn a_linked_kernel_that_writes_a_texture_is_unsupported_and_the_others_run() {
    let module = link_painter(&session());
    let error = module
        .kernel("paintCanvas")
        .expect_err("the backend has no texture that a shader writes");
    assert_error(&error, ErrorKind::Unsupported, &["`canvas`", "`rhi`"]);
    assert_eq!(run(&module, "evalLinked"), [100.0; 4]);
}

#[cfg(feature = "rhi")]
#[test]
fn a_linked_kernel_writes_a_texture_only_of_its_declared_format() {
    let session = session();
    let module = link_painter(&session);
    let kernel = module.kernel("paintCanvas").expect("the kernel");
    let paint = |format| {
        let options = slango::TextureOptions::new_2d([2, 1], format).with_storage();
        let image = Texture::new(session.device(), &options).expect("the texture");
        kernel
            .call()
            .texture("canvas", &image)
            .dispatch([2, 1, 1])
            .map(|()| image)
    };
    let image = paint(TextureFormat::Rgba8Unorm).expect("the format of the parameter");
    assert_eq!(image.read().expect("the pixels"), [GREEN_PIXEL; 2]);
    let error = paint(TextureFormat::Rgba16Float).expect_err("another format");
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["`canvas`", "Rgba16Float", "[format(\"...\")]"],
    );
}

#[cfg(feature = "rhi")]
#[test]
fn kernels_of_two_links_run_in_one_batch_directly_and_indirectly() -> slango::Result<()> {
    let session = session();
    let device = session.device();
    let textures = source(&session, "textures", TEXTURES);
    let exported = source(&session, "exported", EXPORTED);
    let first = link(&session, &[&textures], &LinkOptions::new());
    let second = link(&session, &[&textures, &exported], &LinkOptions::new());
    let (plain, squared) = (first.kernel("evalLinked")?, second.kernel("evalLinked")?);
    let thread_groups = [4, 1, 1];
    let arguments = Buffer::from_slice(device, &[slango::DispatchArguments { thread_groups }])?;
    let results = Buffer::<f32>::zeroed(device, 4)?;
    let indirect = Buffer::<f32>::zeroed(device, 4)?;
    let mut batch = device.batch()?;
    plain
        .call()
        .bind("results", &results)
        .record(&mut batch, [4, 1, 1])?;
    squared
        .call()
        .bind("results", &results)
        .record(&mut batch, [2, 1, 1])?;
    squared.call().bind("results", &indirect).record_indirect(
        &mut batch,
        &arguments,
        0,
        promise(),
    )?;
    batch.submit()?;
    assert_eq!(results.read()?, [0.0, 1.0, 100.0, 100.0]);
    assert_eq!(indirect.read()?, [0.0, 1.0, 4.0, 9.0]);
    Ok(())
}

#[test]
fn a_function_of_a_link_is_unsupported() {
    let session = session();
    let base = source(
        &session,
        "base",
        "public float twice(float x) { return 2.0 * x; }",
    );
    let module = link(&session, &[&base], &LinkOptions::new());
    let error = module
        .function("twice")
        .expect_err("a link has no functions");
    assert_error(&error, ErrorKind::Unsupported, &["the result of a link"]);
}

/// The modules that generated code embeds, whose files can still exist on the
/// machine that runs the program.
#[cfg(feature = "rhi")]
mod embedded {
    use slango::__private::{Embedded, EmbeddedSource};

    use super::{
        ErrorKind, HELPED, LOOP, LinkModule, LinkOptions, assert_error, directory, fs, helper,
        link, run, session,
    };

    #[test]
    fn a_broken_file_does_not_replace_its_embedded_text() {
        let session = session();
        let file = directory("embedded-broken").join("embedded.slang");
        fs::write(&file, "float broken( {}\n").expect("the file is written");
        let error = session.load(&file).expect_err("the file is broken");
        assert_error(&error, ErrorKind::Compile, &["`embedded`"]);
        let sources = [EmbeddedSource {
            name: "embedded",
            path: file.to_str().expect("a path of UTF-8"),
            text: LOOP,
        }];
        let modules = Embedded { sources: &sources }
            .link_modules(&session)
            .expect("the embedded text loads");
        let modules: Vec<&LinkModule> = modules.iter().collect();
        assert_eq!(
            run(&link(&session, &modules, &LinkOptions::new()), "sum"),
            [0.0, 1.0, 2.0, 3.0]
        );
    }

    #[test]
    fn one_embedded_file_loads_under_two_names() {
        let session = session();
        let path = directory("embedded-absent").join("my-loop.slang");
        for name in ["my-loop", "my_loop"] {
            let sources = [EmbeddedSource {
                name,
                path: path.to_str().expect("a path of UTF-8"),
                text: LOOP,
            }];
            let modules = Embedded { sources: &sources }
                .link_modules(&session)
                .expect("the embedded text loads");
            let modules: Vec<&LinkModule> = modules.iter().collect();
            assert_eq!(
                run(&link(&session, &modules, &LinkOptions::new()), "sum"),
                [0.0, 1.0, 2.0, 3.0]
            );
        }
    }

    #[test]
    fn an_embedded_import_loads_beside_the_file_that_the_program_loaded() {
        let session = session();
        let directory = directory("embedded-import");
        let imported = directory.join("my-helper.slang");
        let text = helper("4.0");
        fs::write(&imported, &text).expect("the import is written");
        let loaded = session.load(&imported).expect("the import loads as a file");
        assert_eq!(loaded.name(), "my-helper");
        let main = directory.join("main.slang");
        let main_text = HELPED.replace("import helper;", "import my_helper;");
        let sources = [
            EmbeddedSource {
                name: "my_helper",
                path: imported.to_str().expect("a path of UTF-8"),
                text: &text,
            },
            EmbeddedSource {
                name: "main",
                path: main.to_str().expect("a path of UTF-8"),
                text: &main_text,
            },
        ];
        let embedded = Embedded { sources: &sources };
        embedded
            .link_modules(&session)
            .expect("the embedded modules load");
        let modules = embedded
            .link_modules(&session)
            .expect("the embedded modules load again");
        let names: Vec<&str> = modules.iter().map(LinkModule::name).collect();
        assert_eq!(names, ["my_helper", "main"]);
        let modules: Vec<&LinkModule> = modules.iter().collect();
        assert_eq!(
            run(&link(&session, &modules, &LinkOptions::new()), "helped"),
            [4.0; 4]
        );
    }
}

#[cfg(feature = "rhi")]
pub(super) mod ray_tracing {
    use slango::{
        Blas, BlasGeometry, BlasOptions, Buffer, ColourFormat, ErrorKind, HitGroup, Instance,
        LinkOptions, LinkSession, RayTracingPipeline, Specialization, Texture, Tlas, TlasOptions,
    };

    use super::{assert_error, directory, link, source, specialized};
    use crate::common::{RayTracingFeature, ray_tracing_device};
    use crate::gpu::ray_tracing::{moved, triangle};

    /// A module that traces one ray along +z for each x by a pipeline, and lets
    /// a material turn the identifier of a hit instance into the result.
    pub(in crate::gpu) const TRACER: &str = r#"
public interface IMaterial { float shade(float identifier); }

RaytracingAccelerationStructure scene;
RWStructuredBuffer<float> results;

[raypayload]
struct Payload { float value : read(caller) : write(caller, closesthit, miss); };

RayDesc ray(uint index)
{
    RayDesc description;
    description.Origin = float3(float(index) * 2.0 + 0.25, 0.25, -1.0);
    description.TMin = 0.0;
    description.Direction = float3(0.0, 0.0, 1.0);
    description.TMax = 100.0;
    return description;
}

[shader("raygeneration")]
void castRays()
{
    uint index = DispatchRaysIndex().x;
    Payload payload;
    payload.value = 0.0;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray(index), payload);
    results[index] = payload.value;
}

[shader("miss")]
void missAll(inout Payload payload) { payload.value = -1.0; }

[shader("closesthit")]
void hit<M : IMaterial>(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    M material = {};
    payload.value = material.shade(float(InstanceID()));
}
"#;

    /// A kernel for the end of [`TRACER`] that traces the same rays by a query,
    /// which Slang refuses for CUDA.
    const QUERY: &str = r#"
[shader("compute")]
[numthreads(1, 1, 1)]
void query<M : IMaterial>(uint3 id : SV_DispatchThreadID)
{
    RayQuery<RAY_FLAG_FORCE_OPAQUE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray(id.x));
    q.Proceed();
    M material = {};
    results[id.x] = q.CommittedStatus() == COMMITTED_TRIANGLE_HIT
        ? material.shade(float(q.CommittedInstanceID()))
        : -1.0;
}
"#;

    const MATERIALS: &str = r"
import tracer;

public struct Metal : IMaterial { public float shade(float x) { return x * 10.0; } }
public struct Glass : IMaterial { public float shade(float x) { return x + 0.5; } }
";

    /// Builds two instances of a triangle, the instance 3 at the first ray
    /// with the first hit group and the instance 4 at the second ray with the
    /// second one.
    pub(in crate::gpu) fn scene(session: &LinkSession) -> (Blas, Tlas) {
        let corners = triangle(0.0, 1.0);
        let blas = Blas::new(
            session.device(),
            &[BlasGeometry::triangles(&corners)],
            &BlasOptions::default(),
        )
        .expect("the structure of the triangle builds");
        let instances = [
            Instance::new(&blas).with_id(3),
            Instance::new(&blas)
                .with_transform(moved(2.0, 0.0))
                .with_id(4)
                .with_hit_group_offset(1),
        ];
        let tlas = Tlas::new(session.device(), &instances, &TlasOptions::default())
            .expect("the top-level structure builds");
        (blas, tlas)
    }

    #[test]
    fn one_closest_hit_shader_serves_two_hit_groups_with_two_types() {
        let needs = [
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::Pipelines,
        ];
        let test = "one_closest_hit_shader_serves_two_hit_groups_with_two_types";
        let Some(device) = ray_tracing_device(test, &needs) else {
            return;
        };
        let session = LinkSession::new(&device).expect("a link session");
        let tracer = source(&session, "tracer", TRACER);
        let materials = source(&session, "materials", MATERIALS);
        let options = LinkOptions::new()
            .with_specialization(Specialization::new("hit", ["Metal"]).with_name("hitMetal"))
            .with_specialization(Specialization::new("hit", ["Glass"]).with_name("hitGlass"));
        let module = link(&session, &[&tracer, &materials], &options);
        let pipeline = RayTracingPipeline::builder(&module)
            .ray_generation("castRays")
            .miss("missAll")
            .hit_group(HitGroup::new("metal").with_closest_hit("hitMetal"))
            .hit_group(HitGroup::new("glass").with_closest_hit("hitGlass"))
            .max_payload_size(4)
            .max_attribute_size(8)
            .build()
            .expect("the pipeline of a link");
        let (_blas, tlas) = scene(&session);
        let results = Buffer::<f32>::zeroed(&device, 3).expect("the results");
        pipeline
            .trace("castRays")
            .tlas("scene", &tlas)
            .bind("results", &results)
            .dispatch([3, 1, 1])
            .expect("the rays are traced");
        assert_eq!(results.read().expect("the results"), [30.0, 4.5, -1.0]);
    }

    #[test]
    fn a_closest_hit_shader_reads_a_texture_of_another_module() {
        let needs = [
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::Pipelines,
        ];
        let test = "a_closest_hit_shader_reads_a_texture_of_another_module";
        let Some(device) = ray_tracing_device(test, &needs) else {
            return;
        };
        let session = LinkSession::new(&device).expect("a link session");
        let tracer = source(&session, "tracer", TRACER);
        let user = "import tracer;\nTexture2D<float4> picture;\npublic struct Pictured : IMaterial { public float shade(float x) { return x + 10.0 * picture.Load(int3(int(x) - 3, 0, 0)).x; } }\n";
        let pictured = source(&session, "pictured", user);
        let module = link(
            &session,
            &[&tracer, &pictured],
            &specialized("hit", "Pictured"),
        );
        let pipeline = RayTracingPipeline::builder(&module)
            .ray_generation("castRays")
            .miss("missAll")
            .hit_group(HitGroup::new("first").with_closest_hit("hit"))
            .hit_group(HitGroup::new("second").with_closest_hit("hit"))
            .max_payload_size(4)
            .max_attribute_size(8)
            .build()
            .expect("the pipeline of a link");
        let texels = [[0, 0, 0, 255], [255, 0, 0, 255]];
        let picture = Texture::from_pixels(&device, [2, 1], ColourFormat::Rgba8Unorm, &texels)
            .expect("the picture");
        let (_blas, tlas) = scene(&session);
        let results = Buffer::<f32>::zeroed(&device, 3).expect("the results");
        pipeline
            .trace("castRays")
            .tlas("scene", &tlas)
            .texture("picture", &picture)
            .bind("results", &results)
            .dispatch([3, 1, 1])
            .expect("the rays are traced");
        assert_eq!(results.read().expect("the results"), [3.0, 14.0, -1.0]);
    }

    #[test]
    fn a_generic_closest_hit_shader_without_types_is_named_by_its_error() {
        let needs = [RayTracingFeature::Pipelines];
        let test = "a_generic_closest_hit_shader_without_types_is_named_by_its_error";
        let Some(device) = ray_tracing_device(test, &needs) else {
            return;
        };
        let session = LinkSession::new(&device).expect("a link session");
        let tracer = source(&session, "tracer", TRACER);
        let module = link(&session, &[&tracer], &LinkOptions::new());
        let error = RayTracingPipeline::builder(&module)
            .ray_generation("castRays")
            .miss("missAll")
            .hit_group(HitGroup::new("solid").with_closest_hit("hit"))
            .max_payload_size(4)
            .max_attribute_size(8)
            .build()
            .expect_err("nothing gives the entry point its types");
        assert_error(
            &error,
            ErrorKind::InvalidArgument,
            &["`hit` is generic", "`Specialization`"],
        );
    }

    #[test]
    fn a_ray_query_kernel_shades_with_a_type_of_another_module() {
        let needs = [
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::RayQueries,
        ];
        let test = "a_ray_query_kernel_shades_with_a_type_of_another_module";
        let Some(device) = ray_tracing_device(test, &needs) else {
            return;
        };
        let session = LinkSession::new(&device).expect("a link session");
        let tracer = source(&session, "tracer", &format!("{TRACER}{QUERY}"));
        let materials = source(&session, "materials", MATERIALS);
        let options = specialized("query", "Glass").with_entry_points(["query"]);
        let module = link(&session, &[&tracer, &materials], &options);
        let (_blas, tlas) = scene(&session);
        let results = Buffer::<f32>::zeroed(&device, 3).expect("the results");
        module
            .kernel("query")
            .expect("the kernel of the link")
            .call()
            .tlas("scene", &tlas)
            .bind("results", &results)
            .dispatch([3, 1, 1])
            .expect("the kernel runs");
        assert_eq!(results.read().expect("the results"), [3.5, 4.5, -1.0]);
    }

    #[test]
    fn a_ray_tracing_entry_point_with_two_structures_of_one_name_is_refused() {
        let needs = [
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::Pipelines,
        ];
        let test = "a_ray_tracing_entry_point_with_two_structures_of_one_name_is_refused";
        let Some(device) = ray_tracing_device(test, &needs) else {
            return;
        };
        let session = LinkSession::new(&device).expect("a link session");
        let tracer = source(&session, "tracer", TRACER);
        let hits = |name: &str, parameter: &str, value: &str| {
            let shader = format!(
                r#"
{parameter}

[raypayload]
struct Payload {{ float value : read(caller) : write(caller, closesthit, miss); }};

[shader("closesthit")]
void {name}(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{{
    payload.value = {value};
}}
"#
            );
            source(&session, name, &shader)
        };
        let plain = hits(
            "plain",
            "uniform Plain shine;\nstruct Plain { float rough; }",
            "8.0",
        );
        let shiny = hits(
            "shiny",
            "uniform Shiny shine;\nstruct Shiny { float gloss; }",
            "shine.gloss",
        );
        let module = link(
            &session,
            &[&tracer, &plain, &shiny],
            &LinkOptions::new().with_entry_points(["castRays", "missAll", "plain", "shiny"]),
        );
        let build = |hit: &str| {
            RayTracingPipeline::builder(&module)
                .ray_generation("castRays")
                .miss("missAll")
                .hit_group(HitGroup::new("first").with_closest_hit(hit))
                .hit_group(HitGroup::new("second").with_closest_hit("plain"))
                .max_payload_size(4)
                .max_attribute_size(8)
                .build()
        };
        let error = build("shiny").expect_err("`shine` stands for two values");
        assert_error(
            &error,
            ErrorKind::InvalidArgument,
            &[
                "`shiny` cannot be used",
                "several global parameters named `shine`",
                "the modules `plain`, `shiny`",
            ],
        );
        let pipeline = build("plain").expect("the pipeline without a parameter of a shared name");
        let (_blas, tlas) = scene(&session);
        let results = Buffer::<f32>::zeroed(&device, 3).expect("the results");
        pipeline
            .trace("castRays")
            .tlas("scene", &tlas)
            .bind("results", &results)
            .dispatch([3, 1, 1])
            .expect("the rays are traced");
        assert_eq!(results.read().expect("the results"), [8.0, 8.0, -1.0]);
    }

    #[test]
    fn a_ray_tracing_entry_point_that_uses_two_imported_values_of_one_name_is_refused() {
        let test = "a_ray_tracing_entry_point_that_uses_two_imported_values_of_one_name_is_refused";
        let Some(device) = ray_tracing_device(test, &[RayTracingFeature::Pipelines]) else {
            return;
        };
        let directory = directory("two_imported_values");
        for name in ["one", "two"] {
            let import = format!("uniform float x;\npublic float {name}() {{ return x; }}\n");
            std::fs::write(directory.join(format!("{name}.slang")), import)
                .expect("the import is written");
        }
        let main = directory.join("main.slang");
        let shader = r#"
import one;
import two;
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void castBoth() { results[0] = one() + two(); }

[shader("raygeneration")]
void castNone() { results[0] = 1.0; }
"#;
        std::fs::write(&main, shader).expect("the module is written");
        let module = device.load_module(&main).expect("the module loads");
        let build = |name: &str| {
            RayTracingPipeline::builder(&module)
                .ray_generation(name)
                .max_payload_size(4)
                .max_attribute_size(8)
                .build()
        };
        let error = build("castBoth").expect_err("`x` stands for two values");
        assert_error(
            &error,
            ErrorKind::InvalidArgument,
            &["`castBoth` uses two parameters at the path `x`"],
        );
        build("castNone").expect("the pipeline without the two values");
    }

    /// A module whose closest-hit entry point `hitLinked` needs a type that
    /// no module exports, beside one that does not.
    const UNRESOLVED: &str = r#"
public interface IMaterial { float shade(float identifier); }

public extern struct Material : IMaterial;

RWStructuredBuffer<float> results;

[raypayload]
struct Payload { float value : read(caller) : write(caller, closesthit, miss); };

[shader("raygeneration")]
void castRays() { results[DispatchRaysIndex().x] = 1.0; }

[shader("miss")]
void missAll(inout Payload payload) { payload.value = -1.0; }

[shader("closesthit")]
void hitLinked(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    Material material = {};
    payload.value = material.shade(1.0);
}

[shader("closesthit")]
void hitPlain(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = 1.0;
}
"#;

    #[test]
    fn an_unresolved_type_of_a_closest_hit_shader_is_refused_by_its_pipeline() {
        let needs = [RayTracingFeature::Pipelines];
        let test = "an_unresolved_type_of_a_closest_hit_shader_is_refused_by_its_pipeline";
        let Some(device) = ray_tracing_device(test, &needs) else {
            return;
        };
        let session = LinkSession::new(&device).expect("a link session");
        let unresolved = source(&session, "unresolved", UNRESOLVED);
        let module = link(&session, &[&unresolved], &LinkOptions::new());
        let build = |hit: &str| {
            RayTracingPipeline::builder(&module)
                .ray_generation("castRays")
                .miss("missAll")
                .hit_group(HitGroup::new("hit").with_closest_hit(hit))
                .max_payload_size(4)
                .max_attribute_size(8)
                .build()
        };
        build("hitPlain").expect("the pipeline without the unresolved type");
        let error = build("hitLinked").expect_err("no module exports `Material`");
        assert_error(&error, ErrorKind::Compile, &["Material"]);
    }
}
