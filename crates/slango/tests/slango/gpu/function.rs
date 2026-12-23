//! The tests of the lookup and of the calls of plain functions, with the
//! cases that the tests of the other device types run on their devices.

use std::fs;
use std::path::PathBuf;

use slango::{
    AdapterSelection, Buffer, Device, ErrorKind, FilterMode, Function, Tensor, TensorElement,
    Texture,
};

use crate::common::{buffer, device_on, load, sampler, shader};

/// Checks that the functions of `functions.slang` that a call can serve are
/// found on `device`, and that every other name is refused with its kind.
pub(super) fn assert_functions_are_found_or_refused(device: &Device) {
    let module = device
        .load_module(shader("functions.slang"))
        .expect("the module loads");
    for name in [
        "energy",
        "lerp",
        "shared",
        "noise::value",
        "Shape::unit",
        "Shape::corner",
        "included",
        "PartShape::unit",
    ] {
        match module.function(name) {
            Ok(function) => assert_eq!(function.name(), name),
            Err(error) => panic!("`{name}` is refused: {error}"),
        }
    }
    for (name, kind, text) in [
        ("missing", ErrorKind::InvalidArgument, "itself declares no"),
        (
            "imported_only",
            ErrorKind::InvalidArgument,
            "itself declares no",
        ),
        ("step", ErrorKind::InvalidArgument, "itself declares no"),
        ("noise.value", ErrorKind::InvalidArgument, "joined by `::`"),
        ("twice", ErrorKind::InvalidArgument, "2 times"),
        ("same", ErrorKind::InvalidArgument, "generic"),
        ("run", ErrorKind::InvalidArgument, "entry point"),
        ("Shape::area", ErrorKind::InvalidArgument, "`static`"),
        ("Shape::perimeter", ErrorKind::InvalidArgument, "`static`"),
        ("PartShape::area", ErrorKind::InvalidArgument, "`static`"),
        ("side_of", ErrorKind::UnsupportedParameter, "`Shape`"),
        ("positive", ErrorKind::UnsupportedParameter, "`bool`"),
        (
            "amplify",
            ErrorKind::UnsupportedParameter,
            "global parameter",
        ),
    ] {
        let error = module
            .function(name)
            .err()
            .unwrap_or_else(|| panic!("`{name}` is found"));
        assert_eq!(error.kind(), kind, "{name}: {error}");
        assert!(error.to_string().contains(text), "{name}: {error}");
    }
}

/// Checks on `device` that the functions of `functions.slang` that share
/// their name with another function, belong to a namespace, a type, or an
/// included file, or read a global parameter run.
pub(super) fn assert_functions_of_a_file_run(device: &Device) -> slango::Result<()> {
    let module = device.load_module(shader("functions.slang"))?;
    let gain = buffer(device, &[3.0_f32]);
    let output = Buffer::<f32>::zeroed(device, 1)?;
    for (name, expected) in [
        ("lerp", 14.0_f32),
        ("shared", 21.0),
        ("Shape::unit", 28.0),
        ("included", 35.0),
    ] {
        let function = module.function(name)?;
        let result = function
            .call()
            .set("x", 7.0_f32)
            .bind("gain", &gain)
            .bind("output", &output)
            .evaluate::<f32>()?;
        assert_eq!(result.read()?, [expected], "{name}");
    }
    let sum = module
        .function("noise::value")?
        .call()
        .set("at", [1.0_f32, 2.0])
        .bind("gain", &gain)
        .bind("output", &output)
        .evaluate::<f32>()?;
    assert_eq!(sum.read()?, [3.0]);
    Ok(())
}

const TYPES: &str = r"
float scalars(float a, int b, uint c, bool d) { return d ? a * float(b) + float(c) : a; }
int3 vectors(int3 a, vector<int, 1> b) { return a * b.x; }
float2 matrices(float2x3 a, float3 b) { return mul(a, b); }
float3x2 transposed(float2x3 a) { return transpose(a); }
uint[2] arrays(uint3 a[2])
{
    uint sums[2];
    for (int i = 0; i < 2; i++) { sums[i] = a[i].x + 10 * a[i].y + 100 * a[i].z; }
    return sums;
}
float2x2[2] nested(float2x3 a[2], float b[2][2])
{
    float2x2 result[2];
    for (int i = 0; i < 2; i++)
    {
        for (int j = 0; j < 2; j++) { result[i][j] = b[i][j] * float2(a[i][j].x, a[i][j].z); }
    }
    return result;
}
";

fn result_of<T: TensorElement>(
    function: &Function,
    shape: &[usize],
    result: slango::Result<Tensor<T>>,
) -> slango::Result<Vec<T>> {
    let result = result?;
    assert_eq!(result.shape(), shape, "{}", function.name());
    result.read()
}

/// Checks on `device` that scalars, vectors, matrices, and arrays reach a
/// function as plain values and as tensors and come back as its result, for
/// a module whose name holds a space.
pub(super) fn assert_every_type_passes_through_a_function(device: &Device) -> slango::Result<()> {
    let module = device.load_module_from_source("two words", TYPES)?;

    let scalars = module.function("scalars")?;
    let a = Tensor::from_slice(device, &[], &[2.5_f32])?;
    let b = Tensor::from_slice(device, &[], &[-4_i32])?;
    let c = Tensor::from_slice(device, &[], &[3_u32])?;
    for (d, expected) in [(true, -7.0_f32), (false, 2.5)] {
        let mut call = scalars.call();
        call.set("a", 2.5_f32)
            .set("b", -4_i32)
            .set("c", 3_u32)
            .set("d", d);
        assert_eq!(
            result_of(&scalars, &[], call.evaluate::<f32>())?,
            [expected]
        );
        let mut call = scalars.call();
        call.tensor("a", &a)
            .tensor("b", &b)
            .tensor("c", &c)
            .set("d", d);
        assert_eq!(
            result_of(&scalars, &[], call.evaluate::<f32>())?,
            [expected]
        );
    }

    let vectors = module.function("vectors")?;
    let a = Tensor::from_slice(device, &[3], &[1_i32, -2, 3])?;
    let b = Tensor::from_slice(device, &[1], &[5_i32])?;
    let mut values = vectors.call();
    values.set("a", [1_i32, -2, 3]).set("b", [5_i32]);
    let mut tensors = vectors.call();
    tensors.tensor("a", &a).tensor("b", &b);
    for call in [values, tensors] {
        assert_eq!(
            result_of(&vectors, &[3], call.evaluate::<i32>())?,
            [5, -10, 15]
        );
    }

    let matrices = module.function("matrices")?;
    let rows = [[1.0_f32, 2.0, 3.0], [4.0, 5.0, 6.0]];
    let a = Tensor::from_slice(device, &[2, 3], rows.as_flattened())?;
    let b = Tensor::from_slice(device, &[3], &[1.0_f32, 10.0, 100.0])?;
    let mut values = matrices.call();
    values.set("a", rows).set("b", [1.0_f32, 10.0, 100.0]);
    let mut tensors = matrices.call();
    tensors.tensor("a", &a).tensor("b", &b);
    for call in [values, tensors] {
        assert_eq!(
            result_of(&matrices, &[2], call.evaluate::<f32>())?,
            [321.0, 654.0]
        );
    }

    let transposed = module.function("transposed")?;
    let result = transposed.call().tensor("a", &a).evaluate::<f32>();
    assert_eq!(
        result_of(&transposed, &[3, 2], result)?,
        [1.0, 4.0, 2.0, 5.0, 3.0, 6.0]
    );

    let arrays = module.function("arrays")?;
    let rows = [[1_u32, 2, 3], [4, 5, 6]];
    let a = Tensor::from_slice(device, &[2, 3], rows.as_flattened())?;
    let mut values = arrays.call();
    values.set("a", rows);
    let mut tensors = arrays.call();
    tensors.tensor("a", &a);
    for call in [values, tensors] {
        assert_eq!(
            result_of(&arrays, &[2], call.evaluate::<u32>())?,
            [321, 654]
        );
    }

    let nested = module.function("nested")?;
    let a = [
        [[1.0_f32, 2.0, 3.0], [4.0, 5.0, 6.0]],
        [[7.0, 8.0, 9.0], [10.0, 11.0, 12.0]],
    ];
    let b = [[1.0_f32, 10.0], [100.0, 1000.0]];
    let expected = [1.0_f32, 3.0, 40.0, 60.0, 700.0, 900.0, 10000.0, 12000.0];
    let mut values = nested.call();
    values.set("a", a).set("b", b);
    let a = Tensor::from_slice(device, &[2, 2, 3], a.as_flattened().as_flattened())?;
    let b = Tensor::from_slice(device, &[2, 2], b.as_flattened())?;
    let mut tensors = nested.call();
    tensors.tensor("a", &a).tensor("b", &b);
    for call in [values, tensors] {
        assert_eq!(
            result_of(&nested, &[2, 2, 2], call.evaluate::<f32>())?,
            expected
        );
    }
    Ok(())
}

const OUTPUTS: &str = r"
float step_by(inout float2 position, inout int counts[2], float2 by, out float2x2 products, out uint n)
{
    products = float2x2(position * by, position + by);
    position += by;
    counts[1] += counts[0];
    n = 9;
    return position.x + position.y;
}
void clear(inout float2 position) { position = float2(0.0); }
";

/// Checks on `device` that a function writes its `out` and `inout`
/// parameters, that `result` keeps and `run` alone discards its return
/// value, that a call runs again with the same arguments, and that a refused
/// call writes nothing.
pub(super) fn assert_a_function_writes_its_outputs(device: &Device) -> slango::Result<()> {
    let module = load(device, OUTPUTS);
    let step = module.function("step_by")?;
    let position = Tensor::from_slice(device, &[2], &[1.0_f32, 2.0])?;
    let counts = Tensor::from_slice(device, &[2], &[1_i32, 5])?;
    let storage = buffer(device, &[0.0_f32; 4]);
    let products = Tensor::from_buffer(&storage, &[2, 2])?;
    let n = Tensor::<u32>::zeroed(device, &[])?;
    let sum = Tensor::<f32>::zeroed(device, &[])?;
    let mut call = step.call();
    call.tensor("position", &position)
        .tensor("counts", &counts)
        .set("by", [10.0_f32, 20.0])
        .tensor("products", &products)
        .tensor("n", &n);
    call.run()?;
    assert_eq!(position.read()?, [11.0, 22.0]);
    assert_eq!(counts.read()?, [1, 6]);
    assert_eq!(storage.read()?, [10.0, 40.0, 11.0, 22.0]);
    assert_eq!(n.read()?, [9]);
    call.result(&sum).run()?;
    assert_eq!(position.read()?, [21.0, 42.0]);
    assert_eq!(counts.read()?, [1, 7]);
    assert_eq!(sum.read()?, [63.0]);

    let clear = module.function("clear")?;
    let mut void = clear.call();
    void.tensor("position", &position);
    let elsewhere = device_on(AdapterSelection::Default);
    let foreign = Tensor::<f32>::zeroed(&elsewhere, &[2])?;
    let mut twice = step.call();
    twice
        .tensor("position", &position)
        .tensor("counts", &counts)
        .tensor("by", &position)
        .tensor("products", &products)
        .tensor("n", &n);
    for (refused, text) in [
        (void.evaluate::<f32>().err(), "returns `void`"),
        (void.result(&sum).run().err(), "returns `void`"),
        (call.evaluate::<f32>().err(), "also gives a tensor for it"),
        (twice.evaluate::<i32>().err(), "Rust type `i32`"),
        (
            twice.run().err(),
            "one buffer is given for the parameter `position`",
        ),
        (
            clear.call().tensor("position", &foreign).run().err(),
            "belongs to another device",
        ),
    ] {
        let error = refused.expect("the call is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert!(error.to_string().contains(text), "{error}");
    }
    assert_eq!(position.read()?, [21.0, 42.0]);
    Ok(())
}

#[test]
fn functions_are_found_or_refused() {
    assert_functions_are_found_or_refused(&device_on(AdapterSelection::Default));
}

#[test]
fn functions_of_a_file_run() -> slango::Result<()> {
    assert_functions_of_a_file_run(&device_on(AdapterSelection::Default))
}

#[test]
fn every_type_passes_through_a_function() -> slango::Result<()> {
    assert_every_type_passes_through_a_function(&device_on(AdapterSelection::Default))
}

#[test]
fn a_function_writes_its_outputs() -> slango::Result<()> {
    assert_a_function_writes_its_outputs(&device_on(AdapterSelection::Default))
}

#[test]
fn a_function_samples_a_global_texture_and_needs_every_global_that_it_uses() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(
        &device,
        r"
            Texture2D<float4> image;
            SamplerState nearest;
            float4 look(float2 uv) { return image.SampleLevel(nearest, uv, 0); }
        ",
    );
    let look = module.function("look")?;
    let image = Texture::from_pixels(&device, [2, 1], &[[0, 0, 0, 255], [255, 0, 0, 255]])?;
    let nearest = sampler(&device, FilterMode::Nearest);
    let mut call = look.call();
    call.set("uv", [0.75_f32, 0.5]).texture("image", &image);
    let error = call
        .evaluate::<f32>()
        .expect_err("the sampler is not bound");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a function: no sampler is bound to the parameter `nearest` of the function `look`"
    );
    let colour = call.sampler("nearest", &nearest).evaluate::<f32>()?;
    assert_eq!(colour.read()?, [1.0, 0.0, 0.0, 1.0]);
    Ok(())
}

#[test]
fn a_function_that_no_import_reaches_fails_to_compile_at_each_call() -> slango::Result<()> {
    let module = load(
        &device_on(AdapterSelection::Default),
        "public float seen(float x) { return x; }\nfloat hidden(float x) { return x; }",
    );
    let hidden = module.function("hidden")?;
    for _ in 0..2 {
        let error = hidden
            .call()
            .set("x", 1.0_f32)
            .run()
            .expect_err("the function is not public");
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert_eq!(
            error.to_string(),
            "cannot call a function: cannot create the kernel that calls the function `hidden`"
        );
    }
    let seen = module
        .function("seen")?
        .call()
        .set("x", 1.0_f32)
        .evaluate::<f32>()?;
    assert_eq!(seen.read()?, [1.0]);
    Ok(())
}

#[cfg(feature = "wgpu")]
#[test]
fn a_call_with_more_storage_buffers_than_the_device_allows_is_refused() -> slango::Result<()> {
    const NAMES: [&str; 9] = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let device = crate::common::device_without_immediates();
    let parameters = NAMES.map(|name| format!("float {name}")).join(", ");
    let source = format!(
        "float sum({parameters}) {{ return {}; }}",
        NAMES.join(" + ")
    );
    let module = load(&device, &source);
    let sum = module.function("sum")?;
    let one = Tensor::from_slice(&device, &[], &[1.0_f32])?;
    let mut call = sum.call();
    for name in NAMES {
        call.tensor(name, &one);
    }
    let error = call.run().expect_err("the device binds 8 storage buffers");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(
        error.to_string().contains("binds 9 storage buffers"),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_function_of_a_module_without_entry_points_runs_after_the_module_is_dropped()
-> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, "float half_of(float x) { return x * 0.5; }");
    let function = module.function("half_of")?;
    drop(module);
    let half = function
        .clone()
        .call()
        .set("x", 3.0_f32)
        .evaluate::<f32>()?;
    assert_eq!(half.read()?, [1.5]);
    Ok(())
}

#[test]
fn a_module_whose_name_no_import_can_write_has_no_functions() {
    let device = device_on(AdapterSelection::Default);
    let module = device
        .load_module_from_source("a\"b", "float same(float x) { return x; }")
        .expect("the module loads");
    let error = module
        .function("a.b")
        .expect_err("no import can name the module");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    let text = error.to_string();
    assert!(text.contains(r#"the module is named "a\"b""#), "{text}");
}

/// Writes a module that imports `dependency.slang` into an empty directory
/// for the test `test`, and returns the paths of both files.
fn importing_module(test: &str) -> [PathBuf; 2] {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    fs::create_dir_all(&directory).expect("the directory is created");
    let [module, dependency] =
        ["importing.slang", "dependency.slang"].map(|name| directory.join(name));
    fs::write(
        &module,
        "import dependency;\nfloat outer(float x) { return inner(x); }\n",
    )
    .expect("the module is written");
    fs::write(&dependency, "float inner(float x) { return x; }\n").expect("the import is written");
    [module, dependency]
}

#[cfg(feature = "wgpu")]
#[test]
fn the_first_successful_lookup_reads_the_imported_files_again() -> slango::Result<()> {
    let [path, dependency] = importing_module("function_lookup_reads_again");
    let module = device_on(AdapterSelection::Default).load_module(&path)?;
    fs::write(&dependency, "float inner(float x) { return missing; }\n")
        .expect("the import breaks");
    let error = module
        .function("outer")
        .expect_err("the imported file no longer compiles");
    assert_eq!(error.kind(), ErrorKind::Compile);
    fs::write(&dependency, "float inner(float x) { return -x; }\n").expect("the import is mended");
    assert_eq!(module.function("outer")?.name(), "outer");
    fs::remove_file(&dependency).expect("the import is removed");
    assert_eq!(module.clone().function("outer")?.name(), "outer");
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_lookup_reads_no_file_again() -> slango::Result<()> {
    let [path, dependency] = importing_module("function_lookup_reads_no_file");
    let module = device_on(AdapterSelection::Default).load_module(&path)?;
    fs::remove_file(&dependency).expect("the import is removed");
    assert_eq!(module.function("outer")?.name(), "outer");
    Ok(())
}
