//! The tests of the lookup and of the calls of plain functions, with the
//! cases that the tests of the other device types run on their devices.

use std::fs;
use std::path::PathBuf;

use slango::{
    AdapterSelection, Buffer, ColourFormat, Device, ErrorKind, FilterMode, Tensor, Texture,
};

use crate::common::{buffer, device_on, load, sampler, shader};

#[test]
fn a_call_keeps_the_names_that_a_loop_builds() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(
        &device,
        "float weigh(float x0, float x1, float w0, float w1) { return x0 * w0 + x1 * w1; }",
    );
    let function = module.function("weigh")?;
    let inputs = [
        Tensor::from_slice(&device, &[2], &[1.0_f32, 2.0])?,
        Tensor::from_slice(&device, &[2], &[3.0_f32, 4.0])?,
    ];
    let mut call = function.call();
    for (index, (input, weight)) in inputs.iter().zip([10.0_f32, 100.0]).enumerate() {
        call.tensor(format!("x{index}"), input)
            .map(format!("x{index}"), &[0])
            .set(format!("w{index}"), weight);
    }
    assert_eq!(call.evaluate::<f32>()?.read()?, [310.0, 420.0]);
    Ok(())
}

#[test]
fn a_later_setter_of_a_parameter_replaces_an_earlier_one_of_another_kind() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, "float twice(float x) { return x * 2.0; }");
    let twice = module.function("twice")?;
    let inputs = Tensor::from_slice(&device, &[2], &[1.0_f32, 2.0])?;
    let mut call = twice.call();
    call.tensor("x", &inputs).set("x", 5.0_f32);
    assert_eq!(call.evaluate::<f32>()?.read()?, [10.0]);
    call.tensor("x", &inputs);
    assert_eq!(call.evaluate::<f32>()?.read()?, [2.0, 4.0]);
    Ok(())
}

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
        ("missing", ErrorKind::NotFound, "itself declares no"),
        ("imported_only", ErrorKind::NotFound, "itself declares no"),
        ("step", ErrorKind::NotFound, "itself declares no"),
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

const PAIRS: &str = r"
float add(float a, float b) { return a + 100.0 * b; }
float3 scale(float a, float3 b) { return a * b; }
";

/// Returns a tensor of the shape `shape` whose elements count up from 1.
pub(super) fn counting(device: &Device, shape: &[usize]) -> slango::Result<Tensor<f32>> {
    let count = u16::try_from(shape.iter().product::<usize>()).expect("a small shape");
    let data: Vec<f32> = (1..=count).map(f32::from).collect();
    Tensor::from_slice(device, shape, &data)
}

/// Checks on `device` the shape and the elements of the result for tensors
/// whose leading dimensions differ in size, in number, and in their mapping
/// to the call, and that sizes that do not fit are refused.
pub(super) fn assert_the_leading_dimensions_of_two_tensors_broadcast(
    device: &Device,
) -> slango::Result<()> {
    let module = load(device, PAIRS);
    let add = module.function("add")?;
    let evaluate = |a: &[usize], b: &[usize], maps: &[(&'static str, &[usize])]| {
        let [a, b] = [counting(device, a)?, counting(device, b)?];
        let mut call = add.call();
        call.tensor("a", &a).tensor("b", &b);
        for (name, dims) in maps {
            call.map(*name, dims);
        }
        let sum = call.evaluate::<f32>()?;
        Ok((sum.shape().to_vec(), sum.read()?))
    };
    for (outcome, shape, sums) in [
        (
            evaluate(&[4], &[4], &[]),
            &[4][..],
            &[101.0, 202.0, 303.0, 404.0][..],
        ),
        (
            evaluate(&[3, 1], &[4], &[]),
            &[3, 4],
            &[
                101.0, 201.0, 301.0, 401.0, 102.0, 202.0, 302.0, 402.0, 103.0, 203.0, 303.0, 403.0,
            ],
        ),
        (
            evaluate(&[], &[2, 4], &[]),
            &[2, 4],
            &[101.0, 201.0, 301.0, 401.0, 501.0, 601.0, 701.0, 801.0],
        ),
        (
            evaluate(&[3], &[3, 4], &[("a", &[0])]),
            &[3, 4],
            &[
                101.0, 201.0, 301.0, 401.0, 502.0, 602.0, 702.0, 802.0, 903.0, 1003.0, 1103.0,
                1203.0,
            ],
        ),
        (
            evaluate(&[4], &[3], &[("a", &[1]), ("b", &[0])]),
            &[3, 4],
            &[
                101.0, 102.0, 103.0, 104.0, 201.0, 202.0, 203.0, 204.0, 301.0, 302.0, 303.0, 304.0,
            ],
        ),
        (
            evaluate(&[2], &[3], &[("a", &[0]), ("b", &[1])]),
            &[2, 3],
            &[101.0, 201.0, 301.0, 102.0, 202.0, 302.0],
        ),
        (
            evaluate(&[2, 1, 4], &[3, 1], &[]),
            &[2, 3, 4],
            &[
                101.0, 102.0, 103.0, 104.0, 201.0, 202.0, 203.0, 204.0, 301.0, 302.0, 303.0, 304.0,
                105.0, 106.0, 107.0, 108.0, 205.0, 206.0, 207.0, 208.0, 305.0, 306.0, 307.0, 308.0,
            ],
        ),
    ] {
        let (found, values) = outcome?;
        assert_eq!(found, shape);
        assert_eq!(values, sums);
    }
    let error = evaluate(&[3], &[4], &[]).expect_err("neither size is 1");
    assert_invalid(&error, "has the size 3 in the tensor for the parameter `a`");

    let scale = module.function("scale")?;
    let a = counting(device, &[5])?;
    for (b, expected) in [
        (
            counting(device, &[5, 3])?,
            [
                1.0_f32, 2.0, 3.0, 8.0, 10.0, 12.0, 21.0, 24.0, 27.0, 40.0, 44.0, 48.0, 65.0, 70.0,
                75.0,
            ],
        ),
        (
            counting(device, &[3])?,
            [
                1.0, 2.0, 3.0, 2.0, 4.0, 6.0, 3.0, 6.0, 9.0, 4.0, 8.0, 12.0, 5.0, 10.0, 15.0,
            ],
        ),
    ] {
        let scaled = scale
            .call()
            .tensor("a", &a)
            .tensor("b", &b)
            .evaluate::<f32>()?;
        assert_eq!(scaled.shape(), [5, 3]);
        assert_eq!(scaled.read()?, expected);
    }
    let b = counting(device, &[5, 4])?;
    let error = scale
        .call()
        .tensor("a", &a)
        .tensor("b", &b)
        .run()
        .expect_err("the last dimension is no `float3`");
    assert_invalid(&error, "takes a tensor whose last dimensions are [3]");
    Ok(())
}

#[test]
fn the_leading_dimensions_of_two_tensors_broadcast() -> slango::Result<()> {
    assert_the_leading_dimensions_of_two_tensors_broadcast(&device_on(AdapterSelection::Default))
}

pub(super) fn assert_invalid(error: &slango::Error, text: &str) {
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert!(error.to_string().contains(text), "{error}");
}

const VIEWS: &str = r"
float mix(float by, float2x2 m, out float2 rows, inout int count)
{
    rows = by * float2(m[0][0] + m[0][1], m[1][0] + m[1][1]);
    count += 1;
    return by + m[0][1];
}
";

/// Checks on `device` that a function reads tensors with an offset, with
/// strides, and with repeated elements, and writes tensors with an offset and
/// strides without a change of the elements beside them.
///
/// The shape of the call is `[2, 3]`. `by` holds 2, 4, and 6 in each row, and
/// `m` holds the matrix of 3, 4, 5, and 6 and that of 9, 10, 11, and 12.
pub(super) fn assert_a_function_reads_and_writes_views(device: &Device) -> slango::Result<()> {
    let module = load(device, VIEWS);
    let mix = module.function("mix")?;
    let by = counting(device, &[3, 2])?.slice(1, 1..2)?;
    let by = by.permute(&[1, 0])?.broadcast_to(&[2, 3])?;
    let m = counting(device, &[2, 3, 2])?.slice(1, 1..3)?;
    let storage = Tensor::<f32>::zeroed(device, &[2, 3, 4])?;
    storage.fill(-1.0)?;
    let rows = storage.permute(&[1, 0, 2])?.slice(2, 1..3)?;
    let counts = Tensor::from_slice(device, &[2, 4], &[0_i32, 10, 20, 30, 40, 50, 60, 70])?;
    let count = counts.slice(1, 1..4)?;
    let results = Tensor::<f32>::zeroed(device, &[3, 2])?;
    let result = results.permute(&[1, 0])?;
    let mut call = mix.call();
    call.tensor("by", &by)
        .tensor("m", &m)
        .map("m", &[0])
        .tensor("rows", &rows)
        .map("rows", &[1, 0])
        .tensor("count", &count)
        .result(&result);
    call.run()?;
    assert_eq!(
        storage.read()?,
        [
            -1.0, 14.0, 22.0, -1.0, -1.0, 28.0, 44.0, -1.0, -1.0, 42.0, 66.0, -1.0, -1.0, 38.0,
            46.0, -1.0, -1.0, 76.0, 92.0, -1.0, -1.0, 114.0, 138.0, -1.0
        ]
    );
    assert_eq!(counts.read()?, [0, 11, 21, 31, 40, 51, 61, 71]);
    assert_eq!(results.read()?, [6.0, 12.0, 8.0, 14.0, 10.0, 16.0]);

    let single = rows.slice(0, 0..1)?;
    let stretched = Tensor::<i32>::zeroed(device, &[])?.broadcast_to(&[2, 3])?;
    for (error, text) in [
        (
            call.tensor("rows", &single).run(),
            "has no separate place for each",
        ),
        (
            call.tensor("rows", &rows).tensor("count", &stretched).run(),
            "repeats its elements along a dimension",
        ),
        (
            call.tensor("count", &count).result(&results).run(),
            "takes a tensor of the shape [2, 3] in this call, and the tensor has the shape [3, 2]",
        ),
    ] {
        assert_invalid(
            &error.expect_err("the call would write one element twice"),
            text,
        );
    }
    assert_eq!(counts.read()?, [0, 11, 21, 31, 40, 51, 61, 71]);
    Ok(())
}

#[test]
fn a_function_reads_and_writes_views() -> slango::Result<()> {
    assert_a_function_reads_and_writes_views(&device_on(AdapterSelection::Default))
}

/// Checks on `device` that `write` and `fill` change the elements of a view
/// and no other ones, after the runs submitted before and before the later
/// ones.
pub(super) fn assert_writes_change_only_the_elements_of_a_view(
    device: &Device,
) -> slango::Result<()> {
    let matrix = Tensor::from_slice(device, &[3, 4], &[0_i32; 12])?;
    let rows = matrix.slice(0, 1..3)?;
    rows.write(&[1, 2, 3, 4, 5, 6, 7, 8])?;
    assert_eq!(matrix.read()?, [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
    let part = matrix.permute(&[1, 0])?.slice(0, 1..3)?;
    part.write(&[10, 20, 30, 40, 50, 60])?;
    assert_eq!(part.read()?, [10, 20, 30, 40, 50, 60]);
    assert_eq!(matrix.read()?, [0, 10, 40, 0, 1, 20, 50, 4, 5, 30, 60, 8]);
    part.slice(1, 0..2)?.fill(-7)?;
    assert_eq!(matrix.read()?, [0, -7, -7, 0, 1, -7, -7, 4, 5, 30, 60, 8]);
    let column = matrix.slice(1, 3..4)?.broadcast_to(&[2, 3, 5])?;
    column.fill(9)?;
    assert_eq!(matrix.read()?, [0, -7, -7, 9, 1, -7, -7, 9, 5, 30, 60, 9]);
    let error = column.write(&[1; 30]).expect_err("the elements repeat");
    assert_invalid(&error, "holds several values for one element");
    let error = rows.write(&[1; 7]).expect_err("one value is missing");
    assert_invalid(&error, "has 8 elements, and the slice holds 7");
    assert_eq!(matrix.read()?, [0, -7, -7, 9, 1, -7, -7, 9, 5, 30, 60, 9]);

    let module = load(device, "int negated(int x) { return -x; }");
    let negated = module.function("negated")?;
    let x = matrix.slice(1, 3..4)?;
    let mut call = negated.call();
    call.tensor("x", &x);
    let before = call.evaluate::<i32>()?;
    x.write(&[1, 2, 3])?;
    let between = call.evaluate::<i32>()?;
    x.fill(4)?;
    let after = call.evaluate::<i32>()?;
    x.fill(5)?;
    assert_eq!(before.read()?, [-9, -9, -9]);
    assert_eq!(between.read()?, [-1, -2, -3]);
    assert_eq!(after.read()?, [-4, -4, -4]);

    let large = Tensor::<u32>::zeroed(device, &[600_001])?;
    large.slice(0, 1..600_000)?.fill(8)?;
    let filled = large.read()?;
    assert_eq!([filled[0], filled[600_000]], [0, 0]);
    assert!(filled[1..600_000].iter().all(|&element| element == 8));
    Ok(())
}

#[test]
fn writes_change_only_the_elements_of_a_view() -> slango::Result<()> {
    assert_writes_change_only_the_elements_of_a_view(&device_on(AdapterSelection::Default))
}

/// Checks on `device` a call of more elements than 65535 thread groups run,
/// the most that many devices take along one axis of a dispatch.
pub(super) fn assert_a_call_runs_more_elements_than_one_axis_holds(
    device: &Device,
) -> slango::Result<()> {
    const LEN: u32 = 64 * 65_535 + 65;
    let module = load(device, "uint next(uint x) { return x + 1; }");
    let numbers: Vec<u32> = (0..LEN).collect();
    let x = Tensor::from_slice(device, &[numbers.len()], &numbers)?;
    let next = module
        .function("next")?
        .call()
        .tensor("x", &x)
        .evaluate::<u32>()?;
    assert!(next.read()?.into_iter().eq(1..=LEN));
    Ok(())
}

#[test]
fn a_call_runs_more_elements_than_one_axis_holds() -> slango::Result<()> {
    assert_a_call_runs_more_elements_than_one_axis_holds(&device_on(AdapterSelection::Default))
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
    let image = Texture::from_pixels(
        &device,
        [2, 1],
        ColourFormat::Rgba8Unorm,
        &[[0, 0, 0, 255], [255, 0, 0, 255]],
    )?;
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
        let text = error.to_string();
        assert!(
            text.starts_with(
                "cannot call a function: cannot create the kernel that calls the function `hidden`:
"
            ) && text.ends_with(error.diagnostics().as_str()),
            "{text}"
        );
        assert!(error.diagnostics().as_str().contains("'hidden'"), "{text}");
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

    let x = Tensor::from_slice(&device, &[2], &[1.0_f32, 10.0])?;
    let mapped = weigh
        .call()
        .map("x", &[1])
        .tensor("x", &x)
        .tensor("v", &second)
        .map("x", &[0])
        .evaluate::<f32>()?;
    assert_eq!(mapped.shape(), [2]);
    assert_eq!(mapped.read()?, [7.0, 70.0]);
    Ok(())
}

#[test]
fn a_function_with_a_global_that_no_call_can_give_fails_at_its_call() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let line = load(
        &device,
        "Texture1D<float4> line;\nfloat4 look(uint at) { return line[at]; }",
    );
    let error = line
        .function("look")?
        .call()
        .set("at", 0_u32)
        .run()
        .expect_err("no kernel can have the texture");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    assert!(
        error
            .to_string()
            .contains("the parameter `line` of the function `look` is "),
        "{error}"
    );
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
fn a_call_whose_results_no_tensor_can_hold_is_refused() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, "float3 thrice(float x) { return x; }");
    let x = Tensor::<f32>::zeroed(&device, &[])?.broadcast_to(&[1 << 31])?;
    let error = module
        .function("thrice")?
        .call()
        .tensor("x", &x)
        .evaluate::<f32>()
        .expect_err("the result has three elements for each run");
    assert_invalid(&error, "has more than 4294967295 elements");
    Ok(())
}

#[cfg(feature = "unstable-wgpu-30")]
#[test]
fn a_write_to_a_lost_device_fails() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let tensor = Tensor::from_slice(&device, &[2], &[1.0_f32, 2.0])?;
    slango::wgpu_30::device(&device).destroy();
    for (outcome, operation) in [
        (tensor.write(&[3.0, 4.0]), "write"),
        (tensor.fill(0.0), "fill"),
    ] {
        let error = outcome.expect_err("the device is lost");
        assert_eq!(error.kind(), ErrorKind::Backend);
        assert_eq!(
            error.to_string(),
            format!("cannot {operation} a tensor: the wgpu device is lost")
        );
    }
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

#[cfg(feature = "unstable-wgpu-30")]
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

#[cfg(feature = "unstable-wgpu-30")]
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
pub(super) fn importing_module(test: &str) -> [PathBuf; 2] {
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
