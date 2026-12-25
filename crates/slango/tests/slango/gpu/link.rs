//! The tests of the modules that a [`LinkSession`] links. Each one checks the
//! values that the linked code computes, or the error of a link.

use std::fs;
use std::path::PathBuf;

use slango::__private::{StructElement, StructField, StructFieldType};
use slango::{
    AdapterSelection, Buffer, Error, ErrorKind, LinkModule, LinkOptions, LinkSession, Module,
    RenderPipeline, RenderPipelineOptions, Specialization, TextureFormat, TypeConformance,
};

use crate::common::{
    BLUE, FLAT, GREEN_PIXEL, RED, Triangles, device_on, load, pixel_at, read, texture,
};

/// A module that evaluates a texture chosen at link time by each of the three
/// ways of a link: the type `Chosen` that another module exports, the type
/// parameter of `evalGeneric`, and the identifier of `evalDynamic`.
const TEXTURES: &str = r#"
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

const GENERIC: &str = r#"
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

const DYNAMIC: &str = r#"
import textures;

[shader("compute")]
[numthreads(1, 1, 1)]
void evalDynamic(uint3 id : SV_DispatchThreadID)
{
    ITexture texture = createDynamicObject<ITexture>(id.x & 1, 0);
    results[id.x] = texture.eval(float(id.x));
}
"#;

const DOUBLED: &str = r"
import textures;

public struct Doubled : ITexture { public float eval(float x) { return 2.0 * x; } }
";

const SHIFTED: &str = r"
import textures;

public struct Shifted : ITexture { public float eval(float x) { return x + 10.0; } }
";

const EXPORTED: &str = r"
import textures;

export public struct Chosen : ITexture { public float eval(float x) { return x * x; } }
";

fn session() -> LinkSession {
    LinkSession::new(&device_on(AdapterSelection::Default)).expect("a link session")
}

fn source(session: &LinkSession, name: &str, text: &str) -> LinkModule {
    session
        .load_from_source(name, text)
        .unwrap_or_else(|error| panic!("the module `{name}` loads: {error:?}"))
}

fn link(session: &LinkSession, modules: &[&LinkModule], options: &LinkOptions) -> Module {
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
fn run(module: &Module, name: &str) -> Vec<f32> {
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

fn specialized(name: &str, ty: &str) -> LinkOptions {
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
    float total = 0.0;
    for (int i = 0; i < COUNT; ++i) { total += float(i) + float(id.x); }
    results[id.x] = total;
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
        &specialized("evalGeneric", "Flat"),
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
    assert_error(&error, ErrorKind::InvalidArgument, &["named `evalGeneric`"]);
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
fn a_repeated_identifier_of_an_interface_is_refused() {
    let session = session();
    let textures = source(&session, "textures", TEXTURES);
    let options = LinkOptions::new()
        .with_type_conformance(TypeConformance::new("Flat", "ITexture").with_id(7))
        .with_type_conformance(TypeConformance::new("Doubled", "ITexture").with_id(7));
    let error = link_error(&session, &[&textures], &options);
    assert_error(
        &error,
        ErrorKind::InvalidArgument,
        &["`Flat` and `Doubled`", "`ITexture`", "identifier 7"],
    );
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

#[cfg(feature = "rhi")]
mod ray_tracing {
    use slango::{
        Blas, BlasGeometry, BlasOptions, Buffer, ErrorKind, HitGroup, Instance, LinkOptions,
        LinkSession, RayTracingPipeline, Specialization, Tlas, TlasOptions,
    };

    use super::{assert_error, link, source, specialized};
    use crate::common::{RayTracingFeature, ray_tracing_device};
    use crate::gpu::ray_tracing::{moved, triangle};

    /// A module that traces one ray along +z for each x, by a pipeline and by
    /// a query, and lets a material turn the identifier of a hit instance
    /// into the result.
    const TRACER: &str = r#"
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
    fn scene(session: &LinkSession) -> (Blas, Tlas) {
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
        let tracer = source(&session, "tracer", TRACER);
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
