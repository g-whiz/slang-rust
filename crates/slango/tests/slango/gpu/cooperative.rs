//! The tests of cooperative vectors: the conversions of a matrix, products
//! and accumulations in a kernel, and the refusals.
//!
//! A test that needs cooperative vectors takes its device through
//! `cooperative_device`, so it skips with one line on a device without them.
//! The tests of the refusals run on every device.

use slango::{
    AdapterSelection, Buffer, CooperativeVectorMatrix, CooperativeVectorMatrixLayout, ErrorKind,
    Module, RenderPipeline, RenderPipelineOptions,
};
#[cfg(feature = "rhi")]
use slango::{Device, Tensor};

#[cfg(feature = "rhi")]
use super::function::assert_invalid;
#[cfg(feature = "rhi")]
use crate::common::{CooperativePart, cooperative_device};
use crate::common::{device_on, load};

/// Whether the default device is one of Direct3D 12, for which Slang refuses
/// the product of a matrix and a cooperative vector and turns a cooperative
/// vector without a product into plain code.
const ON_DIRECT3D: bool = cfg!(all(feature = "rhi", target_os = "windows"));

/// A module with a kernel that multiplies the matrix `weights` of 4 rows and
/// 8 columns with 8 numbers, one that multiplies the transposed matrix with 4
/// numbers, one that adds an outer product from each of its threads to
/// `sums`, and a function that uses `weights`. A test replaces `LAYOUT`.
#[cfg(feature = "rhi")]
const PRODUCTS: &str = r#"
static const CoopVecComponentType HALF = CoopVecComponentType.Float16;

ByteAddressBuffer weights;
RWByteAddressBuffer sums;
StructuredBuffer<float> input;
RWStructuredBuffer<float> result;

CoopVec<half, N> read<let N : int>()
{
    var vector = CoopVec<half, N>();
    for (int i = 0; i < N; ++i)
        vector[i] = half(input[i]);
    return vector;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void multiply()
{
    let y = coopVecMatMul<half, 4, 8>(
        read<8>(), HALF, weights, 0, HALF, CoopVecMatrixLayout.LAYOUT, false, 0);
    for (int i = 0; i < 4; ++i)
        result[i] = float(y[i]);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void multiplyTransposed()
{
    let y = coopVecMatMul<half, 8, 4>(
        read<4>(), HALF, weights, 0, HALF, CoopVecMatrixLayout.LAYOUT, true, 0);
    for (int i = 0; i < 8; ++i)
        result[i] = float(y[i]);
}

[shader("compute")]
[numthreads(16, 1, 1)]
void accumulate(uint3 id : SV_DispatchThreadID)
{
    var rows = CoopVec<half, 4>();
    for (int i = 0; i < 4; ++i)
        rows[i] = half(int(id.x % 3) + i - 1);
    var columns = CoopVec<half, 8>();
    for (int j = 0; j < 8; ++j)
        columns[j] = half(int(id.x % 2) - j);
    coopVecOuterProductAccumulate(
        rows, columns, sums, 0, 0, CoopVecMatrixLayout.TrainingOptimal, HALF);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void both()
{
    let y = coopVecMatMul<half, 4, 8>(
        read<8>(), HALF, weights, 0, HALF, CoopVecMatrixLayout.TrainingOptimal, false, 0);
    coopVecOuterProductAccumulate(
        y, read<8>(), sums, 0, 0, CoopVecMatrixLayout.TrainingOptimal, HALF);
}

public float first(float x)
{
    let y = coopVecMatMul<half, 4, 8>(
        CoopVec<half, 8>(half(x)), HALF, weights, 0, HALF, CoopVecMatrixLayout.LAYOUT, false, 0);
    return float(y[0]);
}
"#;

#[cfg(feature = "rhi")]
const ROWS: usize = 4;
#[cfg(feature = "rhi")]
const COLUMNS: usize = 8;

/// Returns [`PRODUCTS`] for a matrix of the layout `layout`.
#[cfg(feature = "rhi")]
fn products(layout: CooperativeVectorMatrixLayout) -> String {
    let name = match layout {
        CooperativeVectorMatrixLayout::Inferencing => "InferencingOptimal",
        _ => "TrainingOptimal",
    };
    PRODUCTS.replace("LAYOUT", name)
}

/// Returns a matrix of 4 rows and 8 columns that holds zeros.
#[cfg(feature = "rhi")]
fn zeroed(device: &Device, layout: CooperativeVectorMatrixLayout) -> CooperativeVectorMatrix {
    CooperativeVectorMatrix::zeroed(device, [4, 8], layout).expect("the matrix")
}

/// Returns numbers that a 16-bit number holds exactly, one for each element
/// of the matrix of [`zeroed`], row by row.
#[cfg(feature = "rhi")]
fn weights() -> Vec<f32> {
    (0_u8..32).map(|i| (f32::from(i) - 10.0) * 0.5).collect()
}

/// Returns a matrix that holds [`weights`].
#[cfg(feature = "rhi")]
fn loaded(device: &Device, layout: CooperativeVectorMatrixLayout) -> CooperativeVectorMatrix {
    let tensor = Tensor::from_slice(device, &[ROWS, COLUMNS], &weights()).expect("the weights");
    let matrix = zeroed(device, layout);
    matrix.load(&tensor).expect("the matrix loads");
    matrix
}

#[cfg(feature = "rhi")]
#[test]
fn a_matrix_loads_and_stores_the_elements_rounded_to_16_bits_and_clears() -> slango::Result<()> {
    let Some(device) = cooperative_device(
        "gpu::cooperative::a_matrix_loads_and_stores_the_elements_rounded_to_16_bits_and_clears",
        CooperativePart::Products,
    ) else {
        return Ok(());
    };
    let mut layouts = vec![CooperativeVectorMatrixLayout::Inferencing];
    if device.cooperative_vector_support().training() {
        layouts.push(CooperativeVectorMatrixLayout::Training);
    }
    let mut values = vec![7.0; 16];
    values.extend([0.5, -2.0, 2049.0, 2051.0, 0.1, 65504.0]);
    let rounded = [0.5, -2.0, 2048.0, 2052.0, 0.099_975_586, 65504.0];
    for layout in layouts {
        let matrix = CooperativeVectorMatrix::zeroed(&device, [2, 3], layout)?;
        assert_eq!(matrix.device(), &device);
        let found = Tensor::from_slice(&device, &[2, 3], &[9.0; 6])?;
        matrix.store(&found)?;
        assert_eq!(found.read()?, [0.0; 6], "{layout:?}");

        let rows = Tensor::from_slice(&device, &[22], &values)?.slice(0, 16..22)?;
        matrix.load(&rows.reshape(&[2, 3])?)?;
        matrix.store(&found)?;
        assert_eq!(found.read()?, rounded, "{layout:?}");

        matrix.clear()?;
        matrix.store(&found)?;
        assert_eq!(found.read()?, [0.0; 6], "{layout:?}");
    }
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_kernel_multiplies_a_matrix_and_the_transposed_matrix() -> slango::Result<()> {
    let Some(device) = cooperative_device(
        "gpu::cooperative::a_kernel_multiplies_a_matrix_and_the_transposed_matrix",
        CooperativePart::Products,
    ) else {
        return Ok(());
    };
    let input = [1.0_f32, -2.0, 0.5, 4.0, 0.0, 3.0, -1.0, 2.0];
    let weights = weights();
    let mut product = vec![0.0; ROWS];
    let mut transposed = vec![0.0; COLUMNS];
    for (row, elements) in weights.chunks(COLUMNS).enumerate() {
        for (column, element) in elements.iter().enumerate() {
            product[row] += element * input[column];
            transposed[column] += element * input[row];
        }
    }
    let mut layouts = vec![CooperativeVectorMatrixLayout::Inferencing];
    if device.cooperative_vector_support().training() {
        layouts.push(CooperativeVectorMatrixLayout::Training);
    }
    let input = Buffer::from_slice(&device, &input)?;
    for layout in layouts {
        let module = load(&device, &products(layout));
        let matrix = loaded(&device, layout);
        for (name, expected) in [("multiply", &product), ("multiplyTransposed", &transposed)] {
            let result = Buffer::<f32>::zeroed(&device, expected.len())?;
            module
                .kernel(name)?
                .call()
                .cooperative_vector_matrix("weights", &matrix)
                .bind("input", &input)
                .bind("result", &result)
                .dispatch([1, 1, 1])?;
            assert_eq!(&result.read()?, expected, "{name} {layout:?}");
        }
    }
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn the_threads_of_two_dispatches_accumulate_into_a_matrix() -> slango::Result<()> {
    const THREADS: u32 = 48;
    let Some(device) = cooperative_device(
        "gpu::cooperative::the_threads_of_two_dispatches_accumulate_into_a_matrix",
        CooperativePart::Training,
    ) else {
        return Ok(());
    };
    let module = load(&device, &products(CooperativeVectorMatrixLayout::Training));
    let sums = zeroed(&device, CooperativeVectorMatrixLayout::Training);
    let kernel = module.kernel("accumulate")?;
    let mut call = kernel.call();
    call.cooperative_vector_matrix("sums", &sums);
    call.dispatch([THREADS, 1, 1])?;
    sums.clear()?;
    call.dispatch([THREADS, 1, 1])?;
    call.dispatch([THREADS, 1, 1])?;
    let found = Tensor::<f32>::zeroed(&device, &[ROWS, COLUMNS])?;
    sums.store(&found)?;

    let mut expected = vec![0.0_f32; ROWS * COLUMNS];
    for id in 0..THREADS {
        for (at, sum) in (0_u8..32).zip(&mut expected) {
            let row = f32::from(at / 8) + f32::from(u8::try_from(id % 3).unwrap_or(0)) - 1.0;
            let column = f32::from(u8::try_from(id % 2).unwrap_or(0)) - f32::from(at % 8);
            *sum += 2.0 * row * column;
        }
    }
    assert_eq!(found.read()?, expected);
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_call_refuses_a_matrix_that_the_kernel_cannot_take() -> slango::Result<()> {
    let Some(device) = cooperative_device(
        "gpu::cooperative::a_call_refuses_a_matrix_that_the_kernel_cannot_take",
        CooperativePart::Training,
    ) else {
        return Ok(());
    };
    let training = CooperativeVectorMatrixLayout::Training;
    let module = load(&device, &products(training));
    let input = Buffer::<f32>::zeroed(&device, COLUMNS)?;
    let [weights, sums] = [zeroed(&device, training), zeroed(&device, training)];
    let elsewhere = zeroed(&device_on(AdapterSelection::Default), training);
    let inferencing = zeroed(&device, CooperativeVectorMatrixLayout::Inferencing);

    let kernel = module.kernel("both")?;
    let call = |weights, sums| {
        kernel
            .call()
            .bind("input", &input)
            .cooperative_vector_matrix("weights", weights)
            .cooperative_vector_matrix("sums", sums)
            .dispatch([1, 1, 1])
    };
    call(&weights, &sums)?;
    let cases = [
        (&elsewhere, &sums, "belongs to another device"),
        (&weights, &inferencing, "has the layout Inferencing"),
        (
            &weights,
            &weights,
            "one cooperative vector matrix is bound to the read-only parameter",
        ),
    ];
    for (weights, sums, text) in cases {
        assert_invalid(&call(weights, sums).expect_err("the check fails"), text);
    }

    let floats = kernel
        .call()
        .bind("weights", &input)
        .dispatch([1, 1, 1])
        .expect_err("a buffer in place of a matrix");
    assert_invalid(
        &floats,
        "is a cooperative vector matrix, and the call binds a buffer to it",
    );
    let matrix = kernel
        .call()
        .cooperative_vector_matrix("input", &weights)
        .dispatch([1, 1, 1])
        .expect_err("a matrix in place of a buffer");
    assert_invalid(
        &matrix,
        "is a buffer, and the call binds a cooperative vector matrix to it",
    );
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_matrix_refuses_a_tensor_that_it_cannot_convert() -> slango::Result<()> {
    let Some(device) = cooperative_device(
        "gpu::cooperative::a_matrix_refuses_a_tensor_that_it_cannot_convert",
        CooperativePart::Products,
    ) else {
        return Ok(());
    };
    let matrix = zeroed(&device, CooperativeVectorMatrixLayout::Inferencing);
    let elsewhere = Tensor::zeroed(&device_on(AdapterSelection::Default), &[ROWS, COLUMNS])?;
    let swapped = Tensor::zeroed(&device, &[COLUMNS, ROWS])?;
    let rows = Tensor::zeroed(&device, &[ROWS + 1, COLUMNS])?;
    let cases = [
        (elsewhere, "the tensor belongs to another device"),
        (
            swapped.clone(),
            "the tensor has the shape [8, 4], and the matrix [4, 8]",
        ),
        (
            swapped.permute(&[1, 0])?,
            "do not follow one another in row-major order",
        ),
        (
            rows.slice(0, 1..5)?,
            "starts at the element 8 of its buffer",
        ),
    ];
    for (tensor, text) in cases {
        for result in [matrix.load(&tensor), matrix.store(&tensor)] {
            assert_invalid(&result.expect_err("the check fails"), text);
        }
    }
    Ok(())
}

#[cfg(feature = "rhi")]
#[test]
fn a_function_with_a_cooperative_vector_matrix_is_refused_at_its_call() -> slango::Result<()> {
    let Some(device) = cooperative_device(
        "gpu::cooperative::a_function_with_a_cooperative_vector_matrix_is_refused_at_its_call",
        CooperativePart::Products,
    ) else {
        return Ok(());
    };
    let module = load(
        &device,
        &products(CooperativeVectorMatrixLayout::Inferencing),
    );
    let error = module
        .function("first")?
        .call()
        .set("x", 1.0_f32)
        .evaluate::<f32>()
        .expect_err("no setter of a function call takes a matrix");
    assert_invalid(&error, "`weights`");
    Ok(())
}

#[test]
fn a_matrix_of_a_wrong_size_or_on_a_device_without_cooperative_vectors_is_refused() {
    let device = device_on(AdapterSelection::Default);
    let support = device.cooperative_vector_support();
    let layouts = [
        (
            CooperativeVectorMatrixLayout::Inferencing,
            support.inferencing(),
        ),
        (CooperativeVectorMatrixLayout::Training, support.training()),
    ];
    for (layout, offered) in layouts {
        for (rows, columns) in [(0, 4), (4, 0), (129, 4), (4, 129)] {
            let error = CooperativeVectorMatrix::zeroed(&device, [rows, columns], layout)
                .expect_err("the size is refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        }
        let result = CooperativeVectorMatrix::zeroed(&device, [128, 1], layout);
        if offered {
            assert_eq!(result.expect("the matrix").layout(), layout);
        } else {
            let error = result.expect_err("the device offers no such matrix");
            assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        }
    }
}

/// A module with a kernel that multiplies a matrix of `float`, a kernel that
/// adds two cooperative vectors and takes no matrix, and a kernel that uses
/// neither.
const KERNELS: &str = r#"
StructuredBuffer<float> plainWeights;
RWStructuredBuffer<float> result;

[shader("compute")]
[numthreads(1, 1, 1)]
void multiplyFloats()
{
    let y = coopVecMatMul<float, 4, 4>(
        CoopVec<float, 4>(1.0), CoopVecComponentType.Float32, plainWeights, 0,
        CoopVecComponentType.Float32, CoopVecMatrixLayout.RowMajor, false, 16);
    result[0] = y[0];
}

[shader("compute")]
[numthreads(1, 1, 1)]
void add()
{
    let x = CoopVec<float, 4>(result[0]);
    result[0] = (x + x)[2];
}

[shader("compute")]
[numthreads(1, 1, 1)]
void increment() { result[0] += 1.0; }
"#;

#[test]
fn a_kernel_that_the_device_cannot_run_is_unsupported_and_another_one_runs() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let result = device.load_module_from_source("kernels", KERNELS);
    if ON_DIRECT3D {
        let error = result.expect_err("Slang generates no code for the kernels");
        assert_eq!(error.kind(), ErrorKind::Compile, "{error}");
        return Ok(());
    }
    let module = result?;
    let values = Buffer::from_slice(&device, &[3.0_f32])?;
    let run = |name| {
        module
            .kernel(name)?
            .call()
            .bind("result", &values)
            .dispatch([1, 1, 1])
    };
    run("increment")?;
    assert_eq!(values.read()?, [4.0]);

    let error = module
        .kernel("multiplyFloats")
        .expect_err("no device lists a product with a matrix of float");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    let text = error.to_string();
    assert!(text.contains("the kernel `multiplyFloats` "), "{text}");

    if device.cooperative_vector_support().inferencing() {
        assert!(text.contains("matrix of Float32"), "{text}");
        run("add")?;
        assert_eq!(values.read()?, [8.0]);
    } else {
        let error = module.kernel("add").expect_err("the device has no vectors");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        let text = error.to_string();
        assert!(
            text.contains("the kernel `add` uses cooperative vectors"),
            "{text}"
        );
    }
    Ok(())
}

/// The entry points `vsPlain` and `fsPlain`, which use no cooperative vector.
const PLAIN_STAGES: &str = r#"
[shader("vertex")]
float4 vsPlain(float2 position : POSITION) : SV_Position { return float4(position, 0.0, 1.0); }

[shader("fragment")]
float4 fsPlain() : SV_Target { return float4(1.0); }
"#;

/// The entry point `vsVector`, which adds two cooperative vectors.
const VECTOR_STAGE: &str = r#"
[shader("vertex")]
float4 vsVector(float2 position : POSITION) : SV_Position
{
    let x = CoopVec<float, 4>(position.x);
    return float4(position, (x + x)[2], 1.0);
}
"#;

/// The entry point `fsMatrix`, which multiplies a matrix of a structured
/// buffer with a cooperative vector.
const PRODUCT_STAGE: &str = r#"
StructuredBuffer<float> plainWeights;

[shader("fragment")]
float4 fsMatrix() : SV_Target
{
    let y = coopVecMatMul<float, 4, 4>(
        CoopVec<float, 4>(1.0), CoopVecComponentType.Float32, plainWeights, 0,
        CoopVecComponentType.Float32, CoopVecMatrixLayout.RowMajor, false, 16);
    return float4(y[0]);
}
"#;

/// Asserts that `module` refuses a render pipeline of the stages `vertex` and
/// `fragment`, of which `refused` uses cooperative vectors, and that it
/// creates one of the plain stages.
fn assert_the_stage_is_refused(
    module: &Module,
    [vertex, fragment]: [&str; 2],
    refused: &str,
) -> slango::Result<()> {
    let options = RenderPipelineOptions::default();
    RenderPipeline::new(module, "vsPlain", "fsPlain", &options)?;
    let error = RenderPipeline::new(module, vertex, fragment, &options)
        .expect_err("a stage uses cooperative vectors");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    assert!(error.to_string().contains(refused), "{error}");
    Ok(())
}

/// Slang turns a cooperative vector into plain code for Direct3D 12, so the
/// pipeline exists there.
#[test]
fn a_render_pipeline_with_a_cooperative_vector_is_refused_where_the_vector_is_not_plain_code()
-> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, &format!("{PLAIN_STAGES}{VECTOR_STAGE}"));
    if ON_DIRECT3D {
        RenderPipeline::new(
            &module,
            "vsVector",
            "fsPlain",
            &RenderPipelineOptions::default(),
        )?;
        return Ok(());
    }
    assert_the_stage_is_refused(&module, ["vsVector", "fsPlain"], "vsVector")
}

#[test]
fn a_render_stage_with_a_cooperative_product_fails_its_pipeline_or_on_direct3d_its_module()
-> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let result =
        device.load_module_from_source("stages", &format!("{PLAIN_STAGES}{PRODUCT_STAGE}"));
    if ON_DIRECT3D {
        let error = result.expect_err("Slang refuses the product in a fragment stage");
        assert_eq!(error.kind(), ErrorKind::Compile, "{error}");
        return Ok(());
    }
    assert_the_stage_is_refused(&result?, ["vsPlain", "fsMatrix"], "fsMatrix")
}

/// A module whose kernel `readRaw` and function `peek` read the byte-address
/// buffer `raw`, and whose kernel `increment` and function `twice` do not.
const RAW: &str = r#"
ByteAddressBuffer raw;
RWStructuredBuffer<float> result;

[shader("compute")]
[numthreads(1, 1, 1)]
void readRaw() { result[0] = raw.Load<float>(0); }

[shader("compute")]
[numthreads(1, 1, 1)]
void increment() { result[0] += 1.0; }

float peek(float x) { return x + raw.Load<float>(0); }

float twice(float x) { return x + x; }
"#;

/// Asserts that `result` is an error of kind [`ErrorKind::Unsupported`]
/// because `subject`, a kernel or a function, uses the buffer `raw`.
fn assert_raw_is_unsupported<T: std::fmt::Debug>(result: slango::Result<T>, subject: &str) {
    let error = result.expect_err("the device cannot bind the buffer");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    let text = error.to_string();
    assert!(
        text.contains(&format!("{subject} uses the byte-address buffer `raw`")),
        "{text}"
    );
}

/// Calls the function `name` of `module`, which takes one `float` and
/// returns one, with the number 3.
fn call_with_three(module: &Module, name: &str) -> slango::Result<f32> {
    module
        .function(name)?
        .call()
        .set("x", 3.0_f32)
        .evaluate::<f32>()?
        .read()
        .map(|values| values[0])
}

#[test]
fn only_what_reads_a_byte_address_buffer_is_refused() -> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, RAW);
    let values = Buffer::from_slice(&device, &[3.0_f32])?;
    module
        .kernel("increment")?
        .call()
        .bind("result", &values)
        .dispatch([1, 1, 1])?;
    assert_eq!(values.read()?, [4.0]);
    assert_eq!(
        call_with_three(&module, "twice")?.to_bits(),
        6.0_f32.to_bits()
    );

    if device.cooperative_vector_support().inferencing() {
        module.kernel("readRaw")?;
        let error = call_with_three(&module, "peek").expect_err("a call binds no matrix");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    } else {
        assert_raw_is_unsupported(module.kernel("readRaw"), "the kernel `readRaw`");
        assert_raw_is_unsupported(call_with_three(&module, "peek"), "the function `peek`");
    }
    Ok(())
}

/// Asserts that `device`, a CPU or CUDA device, for whose code Slang does not
/// report which parameters it uses, refuses every kernel and function of
/// [`RAW`], also those that do not read the buffer.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn assert_a_byte_address_buffer_refuses_every_kernel_and_function(device: &Device) {
    let module = load(device, RAW);
    for name in ["readRaw", "increment"] {
        assert_raw_is_unsupported(module.kernel(name), &format!("the kernel `{name}`"));
    }
    for name in ["peek", "twice"] {
        assert_raw_is_unsupported(
            call_with_three(&module, name),
            &format!("the function `{name}`"),
        );
    }
}

/// A module whose function `twice` holds cooperative vectors and takes no
/// matrix.
const VECTORS: &str = "float twice(float x) { let v = CoopVec<float, 4>(x); return (v + v)[2]; }";

/// Asserts that the function of [`VECTORS`] runs on `device`, a CPU or CUDA
/// device, which offers no matrix and for which Slang turns the vectors into
/// plain code.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn assert_vectors_without_a_matrix_run(device: &Device) -> slango::Result<()> {
    assert!(!device.cooperative_vector_support().inferencing());
    let twice = call_with_three(&load(device, VECTORS), "twice")?;
    assert_eq!(twice.to_bits(), 6.0_f32.to_bits());
    Ok(())
}

/// Slang turns the vectors into plain code for Direct3D 12, so the function
/// runs there without the support of the device.
#[test]
fn a_function_with_cooperative_vectors_runs_where_the_device_or_plain_code_offers_them()
-> slango::Result<()> {
    let device = device_on(AdapterSelection::Default);
    let result = call_with_three(&load(&device, VECTORS), "twice");
    if ON_DIRECT3D || device.cooperative_vector_support().inferencing() {
        assert_eq!(result?.to_bits(), 6.0_f32.to_bits());
        return Ok(());
    }
    let error = result.expect_err("the device has no cooperative vectors");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    let text = error.to_string();
    assert!(text.contains("uses cooperative vectors"), "{text}");
    Ok(())
}

#[test]
fn a_function_with_a_product_that_no_device_lists_fails_at_its_call() {
    let device = device_on(AdapterSelection::Default);
    let module = load(
        &device,
        r"
StructuredBuffer<float> plainWeights;

float product(float x)
{
    return coopVecMatMul<float, 4, 4>(
        CoopVec<float, 4>(x), CoopVecComponentType.Float32, plainWeights, 0,
        CoopVecComponentType.Float32, CoopVecMatrixLayout.RowMajor, false, 16)[0];
}
",
    );
    let error = call_with_three(&module, "product").expect_err("no device lists the product");
    let kind = if ON_DIRECT3D {
        ErrorKind::Compile
    } else {
        ErrorKind::Unsupported
    };
    assert_eq!(error.kind(), kind, "{error}");
}
