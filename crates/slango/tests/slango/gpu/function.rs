//! The tests of the lookup and of the calls of plain functions, with the
//! cases that the tests of the other device types run on their devices.

use std::fs;
use std::path::PathBuf;

use slango::{AdapterSelection, Buffer, Device, ErrorKind, FilterMode, Tensor, Texture};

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
        ("flag", ErrorKind::UnsupportedParameter, "`bool`"),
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

#[test]
fn functions_with_a_shared_or_a_qualified_name_of_an_included_file_or_with_a_global_run()
-> slango::Result<()> {
    let device = &device_on(AdapterSelection::Default);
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
float numbers(
    float scale, int count, uint bias, bool scaled, int3 direction, vector<int, 1> factor, out int3 vectors)
{
    vectors = direction * factor.x;
    return scaled ? scale * float(count) + float(bias) : scale;
}
float2x2[2] grids(
    float2x3 matrix, uint3 rows[2], float2x3 matrices[2], float weights[2][2],
    out float3x2 transposed, out uint sums[2])
{
    transposed = transpose(matrix);
    float2x2 result[2];
    for (int i = 0; i < 2; i++)
    {
        sums[i] = rows[i].x + 10 * rows[i].y + 100 * rows[i].z;
        for (int j = 0; j < 2; j++) { result[i][j] = weights[i][j] * float2(matrices[i][j].x, matrices[i][j].z); }
    }
    return result;
}
";

/// Checks on `device` that scalars, vectors, matrices, and arrays reach a
/// function as plain values and as tensors and come back from it, for a
/// module whose name holds a space.
pub(super) fn assert_every_type_passes_through_a_function(device: &Device) -> slango::Result<()> {
    let module = device.load_module_from_source("two words", TYPES)?;

    let numbers = module.function("numbers")?;
    let scale = Tensor::from_slice(device, &[], &[2.5_f32])?;
    let count = Tensor::from_slice(device, &[], &[-4_i32])?;
    let bias = Tensor::from_slice(device, &[], &[3_u32])?;
    let direction = Tensor::from_slice(device, &[3], &[1_i32, -2, 3])?;
    let factor = Tensor::from_slice(device, &[1], &[5_i32])?;
    let vectors = [
        Tensor::<i32>::zeroed(device, &[3])?,
        Tensor::<i32>::zeroed(device, &[3])?,
    ];
    let mut values = numbers.call();
    values
        .set("scale", 2.5_f32)
        .set("count", -4_i32)
        .set("bias", 3_u32)
        .set("direction", [1_i32, -2, 3])
        .set("factor", [5_i32]);
    let mut tensors = numbers.call();
    tensors
        .tensor("scale", &scale)
        .tensor("count", &count)
        .tensor("bias", &bias)
        .tensor("direction", &direction)
        .tensor("factor", &factor);
    for (mut call, vectors) in [values, tensors].into_iter().zip(&vectors) {
        call.tensor("vectors", vectors);
        for (scaled, expected) in [(true, -7.0_f32), (false, 2.5)] {
            let result = call.set("scaled", scaled).evaluate::<f32>()?;
            assert_eq!(result.shape(), []);
            assert_eq!(result.read()?, [expected]);
            assert_eq!(vectors.read()?, [5, -10, 15]);
        }
    }

    let grids = module.function("grids")?;
    let matrix = [[1.0_f32, 2.0, 3.0], [4.0, 5.0, 6.0]];
    let rows = [[1_u32, 2, 3], [4, 5, 6]];
    let matrices = [matrix, [[7.0, 8.0, 9.0], [10.0, 11.0, 12.0]]];
    let weights = [[1.0_f32, 10.0], [100.0, 1000.0]];
    let mut values = grids.call();
    values
        .set("matrix", matrix)
        .set("rows", rows)
        .set("matrices", matrices)
        .set("weights", weights);
    let matrix = Tensor::from_slice(device, &[2, 3], matrix.as_flattened())?;
    let rows = Tensor::from_slice(device, &[2, 3], rows.as_flattened())?;
    let matrices = Tensor::from_slice(device, &[2, 2, 3], matrices.as_flattened().as_flattened())?;
    let weights = Tensor::from_slice(device, &[2, 2], weights.as_flattened())?;
    let mut tensors = grids.call();
    tensors
        .tensor("matrix", &matrix)
        .tensor("rows", &rows)
        .tensor("matrices", &matrices)
        .tensor("weights", &weights);
    let transposed = [
        Tensor::<f32>::zeroed(device, &[3, 2])?,
        Tensor::<f32>::zeroed(device, &[3, 2])?,
    ];
    let sums = [
        Tensor::<u32>::zeroed(device, &[2])?,
        Tensor::<u32>::zeroed(device, &[2])?,
    ];
    for ((mut call, transposed), sums) in [values, tensors].into_iter().zip(&transposed).zip(&sums)
    {
        let result = call
            .tensor("transposed", transposed)
            .tensor("sums", sums)
            .evaluate::<f32>()?;
        assert_eq!(result.shape(), [2, 2, 2]);
        assert_eq!(
            result.read()?,
            [1.0, 3.0, 40.0, 60.0, 700.0, 900.0, 10000.0, 12000.0]
        );
        assert_eq!(transposed.read()?, [1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
        assert_eq!(sums.read()?, [321, 654]);
    }
    Ok(())
}

const GLOBALS: &str = r"
cbuffer settings { float scale; }
RWStructuredBuffer<float> seen;
RWStructuredBuffer<float> marks;
float record(float3 x)
{
    seen[0] = x.y;
    marks[0] = x.z;
    return scale * x.x;
}
";

/// Checks on `device` that a function reads a global constant buffer and
/// writes global buffers, and that a call refuses one buffer for two places
/// when the function writes a global parameter there.
pub(super) fn assert_a_function_uses_global_parameters(device: &Device) -> slango::Result<()> {
    let module = load(device, GLOBALS);
    let record = module.function("record")?;
    let storage = buffer(device, &[2.0_f32, 3.0, 4.0]);
    let x = Tensor::from_buffer(&storage, &[3])?;
    let [seen, marks] = [(); 2].map(|()| buffer(device, &[0.0_f32; 2]));
    let mut call = record.call();
    call.tensor("x", &x)
        .set("settings.scale", 5.0_f32)
        .bind("seen", &seen)
        .bind("marks", &marks);
    assert_eq!(call.evaluate::<f32>()?.read()?, [10.0]);
    assert_eq!(seen.read()?, [3.0, 0.0]);
    assert_eq!(marks.read()?, [4.0, 0.0]);
    for (path, shared, text) in [
        (
            "marks",
            &seen,
            "one buffer is given for the global parameter `seen` and for the global parameter `marks` of the function `record`, and the call writes it",
        ),
        (
            "seen",
            &storage,
            "one buffer is given for the parameter `x` and for the global parameter `seen` of the function `record`, and the call writes it",
        ),
    ] {
        let error = call
            .bind(path, shared)
            .run()
            .expect_err("the call writes a shared buffer");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert!(error.to_string().contains(text), "{error}");
    }
    assert_eq!(storage.read()?, [2.0, 3.0, 4.0]);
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
fn a_function_uses_global_parameters() -> slango::Result<()> {
    assert_a_function_uses_global_parameters(&device_on(AdapterSelection::Default))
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

#[test]
fn a_later_use_of_a_setter_replaces_the_earlier_argument() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(
        &device,
        "float weigh(float x, float2 v) { return x * (v.x + v.y); }",
    );
    let weigh = module.function("weigh")?;
    let [first, second] = [[1.0_f32, 2.0], [3.0, 4.0]].map(|v| buffer(&device, &v));
    let [first, second] = [
        Tensor::from_buffer(&first, &[2])?,
        Tensor::from_buffer(&second, &[2])?,
    ];
    let unused = Tensor::<f32>::zeroed(&device, &[])?;
    let result = Tensor::<f32>::zeroed(&device, &[])?;
    let mut call = weigh.call();
    call.set("x", 10.0_f32)
        .tensor("v", &first)
        .result(&unused)
        .set("x", 100.0_f32)
        .tensor("v", &second)
        .result(&result)
        .run()?;
    assert_eq!(result.read()?, [700.0]);
    assert_eq!(unused.read()?, [0.0]);
    Ok(())
}

#[test]
fn a_function_with_a_global_that_no_call_can_give_fails_at_its_call() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let volume = load(
        &device,
        "Texture3D<float4> volume;\nfloat4 look(uint3 at) { return volume[at]; }",
    );
    let error = volume
        .function("look")?
        .call()
        .set("at", [0_u32; 3])
        .run()
        .expect_err("no kernel can have the texture");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    assert!(error.to_string().contains("`volume`"), "{error}");
    Ok(())
}

#[test]
fn a_function_that_uses_an_acceleration_structure_is_unsupported() -> slango::Result<()> {
    #[cfg(feature = "wgpu")]
    let device = device_on(AdapterSelection::Default);
    #[cfg(feature = "rhi")]
    let Some(device) = crate::common::ray_tracing_device(
        "gpu::function::a_function_that_uses_an_acceleration_structure_is_unsupported",
        &[crate::common::RayTracingFeature::RayQueries],
    ) else {
        return Ok(());
    };
    let module = load(
        &device,
        r"
            RaytracingAccelerationStructure scene;
            float hits(float3 from)
            {
                RayDesc ray = { from, 0.0, float3(0.0, 0.0, 1.0), 10.0 };
                RayQuery<RAY_FLAG_NONE> query;
                query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
                query.Proceed();
                return query.CommittedStatus() == COMMITTED_NOTHING ? 0.0 : 1.0;
            }
        ",
    );
    let error = module
        .function("hits")?
        .call()
        .set("from", [0.0_f32; 3])
        .run()
        .expect_err("a call binds no acceleration structure");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(
        error.to_string(),
        "cannot call a function: cannot create the kernel that calls the function `hits`: the kernel uses the acceleration structure `scene`, which a call of a function cannot bind"
    );
    Ok(())
}

#[test]
fn a_wrong_argument_is_reported_before_a_result_that_no_tensor_can_hold() -> slango::Result<()> {
    let module = load(
        &device_on(AdapterSelection::Default),
        "float[65536][65536] huge(float x) { return {}; }",
    );
    let error = module
        .function("huge")?
        .call()
        .set("x", 1_i32)
        .evaluate::<f32>()
        .expect_err("the value has another type");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(error.to_string().contains("the parameter `x`"), "{error}");
    Ok(())
}

#[test]
fn a_tensor_whose_shape_does_not_fit_its_storage_is_refused() {
    let device = device_on(AdapterSelection::Default);
    let storage = buffer(&device, &[0.0_f32; 2]);
    for (tensor, text) in [
        (
            Tensor::from_slice(&device, &[2, 2], &[0.0_f32; 3]),
            "the shape [2, 2] has 4 elements, and the slice holds 3",
        ),
        (
            Tensor::from_buffer(&storage, &[3]),
            "the shape [3] has 3 elements, and the buffer holds 2",
        ),
        (
            Tensor::zeroed(&device, &[2, 0]),
            "the shape [2, 0] has a dimension of size 0",
        ),
    ] {
        let error = tensor.expect_err("the shape does not fit");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.to_string(), format!("cannot create a tensor: {text}"));
    }
}

#[cfg(feature = "wgpu")]
#[test]
fn a_function_that_wgpu_cannot_translate_is_an_unsupported_shader() -> slango::Result<()> {
    let module = load(
        &device_on(AdapterSelection::Default),
        "float split(float x) { int power; float part = frexp(x, power); return part + float(power); }",
    );
    let error = module
        .function("split")?
        .call()
        .set("x", 1.0_f32)
        .evaluate::<f32>()
        .expect_err("wgpu rejects the kernel");
    assert_eq!(error.kind(), ErrorKind::UnsupportedShader, "{error}");
    assert!(
        error
            .to_string()
            .contains("cannot create the kernel that calls the function `split`"),
        "{error}"
    );
    Ok(())
}

#[cfg(feature = "wgpu")]
#[test]
fn a_buffer_larger_than_the_device_can_bind_is_refused() -> slango::Result<()> {
    let device = crate::common::device_without_immediates();
    let limit = wgpu::Limits::default().max_storage_buffer_binding_size;
    let len = usize::try_from(limit / 4 + 1).expect("the length fits");
    let table = Buffer::<f32>::zeroed(&device, len)?;
    let module = load(
        &device,
        "StructuredBuffer<float> table;\nfloat first() { return table[0]; }",
    );
    let error = module
        .function("first")?
        .call()
        .bind("table", &table)
        .run()
        .expect_err("the buffer is one element too large");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(
        error
            .to_string()
            .contains(&format!("the device can bind at most {limit} bytes")),
        "{error}"
    );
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
