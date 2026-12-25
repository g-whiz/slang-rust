//! The tests of cooperative matrices: the answers of a device about single
//! products, and the products that a kernel computes.
//!
//! The test of the products takes its device through
//! `cooperative_matrix_device`, so it skips with one line on a device without
//! cooperative matrices, or on one that supports no product of [`PRODUCTS`]
//! and [`SIZES`], and fails instead when
//! `SLANG_RUST_REQUIRE_COOPERATIVE_MATRICES` is `1`. The test of the answers
//! runs on every device, and the tests of the CPU and CUDA devices call
//! [`check_no_support`] as well.

use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, CooperativeMatrixComponentType, CooperativeMatrixDesc,
    CooperativeMatrixScope, Device,
};

use super::cooperative_vector::halves;
use crate::common::{
    DEVICE_TYPE, bytes, cooperative_matrix_device, options, pipeline_entry, read_bytes, run,
    set_buffer, skip_cooperative_matrices,
};

/// The sizes that the tests try for each dimension of a product.
const SIZES: [u32; 4] = [8, 16, 32, 64];

/// A size that no device is known to support for any dimension.
const ODD_SIZE: u32 = 7;

/// The threads of one group of [`MULTIPLY`], a multiple of every size of a
/// subgroup, which Vulkan requires.
const THREADS: usize = 128;

/// The byte that fills the output before the kernel writes it.
const UNWRITTEN: u8 = 0xab;

/// The component types that the tests try, first that of both factors and
/// then that of the summand and the result.
const PRODUCTS: [[CooperativeMatrixComponentType; 2]; 4] = [
    [CooperativeMatrixComponentType::Float16; 2],
    [
        CooperativeMatrixComponentType::Float16,
        CooperativeMatrixComponentType::Float32,
    ],
    [CooperativeMatrixComponentType::Float32; 2],
    [
        CooperativeMatrixComponentType::Int8,
        CooperativeMatrixComponentType::Int32,
    ],
];

/// A kernel in which each subgroup computes `left * right + summand` and
/// writes the result to a place of its own, which the index of its first
/// thread gives. A test replaces the types and the sizes.
const MULTIPLY: &str = r#"
using namespace linalg;

StructuredBuffer<FACTOR> left;
StructuredBuffer<FACTOR> right;
StructuredBuffer<SUM> summand;
RWStructuredBuffer<SUM> result;

[shader("compute")]
[numthreads(128, 1, 1)]
void computeMain(uint index : SV_GroupIndex)
{
    let a = coopMatLoad<FACTOR, MemoryScope.Subgroup, ROWS, SHARED,
        CoopMatMatrixUse.MatrixA, CoopMatMatrixLayout.RowMajor>(left, 0, SHARED);
    let b = coopMatLoad<FACTOR, MemoryScope.Subgroup, SHARED, COLUMNS,
        CoopMatMatrixUse.MatrixB, CoopMatMatrixLayout.RowMajor>(right, 0, COLUMNS);
    let c = coopMatLoad<SUM, MemoryScope.Subgroup, ROWS, COLUMNS,
        CoopMatMatrixUse.MatrixAccumulator, CoopMatMatrixLayout.RowMajor>(summand, 0, COLUMNS);
    let product = coopMatMulAdd<SUM, false>(a, b, c);
    product.Store<CoopMatMatrixLayout.RowMajor>(
        result, WaveReadLaneFirst(index) * ROWS * COLUMNS, COLUMNS);
}
"#;

/// Describes the product of the sizes `[m, n, k]` with the types of
/// [`PRODUCTS`].
fn describe(
    [m, n, k]: [u32; 3],
    [factor, sum]: [CooperativeMatrixComponentType; 2],
) -> CooperativeMatrixDesc {
    CooperativeMatrixDesc::new(m, n, k, factor)
        .with_c_type(sum)
        .with_result_type(sum)
}

fn supports(device: &Device, desc: &CooperativeMatrixDesc) -> bool {
    device
        .supports_cooperative_matrix(desc)
        .expect("the device answers")
}

/// Returns sizes `[m, n, k]` of [`SIZES`] with which the device computes a
/// product of `types`, with as few equal sizes as it supports.
fn supported_sizes(
    device: &Device,
    types: [CooperativeMatrixComponentType; 2],
) -> Option<[u32; 3]> {
    let mut sizes: Vec<_> = SIZES
        .iter()
        .flat_map(|m| SIZES.iter().map(move |n| (m, n)))
        .flat_map(|(m, n)| SIZES.iter().map(move |k| [*m, *n, *k]))
        .collect();
    sizes.sort_by_key(|[m, n, k]| {
        let same = usize::from(m == n) + usize::from(n == k) + usize::from(m == k);
        (same, m * n * k)
    });
    sizes
        .into_iter()
        .find(|sizes| supports(device, &describe(*sizes, types)))
}

/// Returns the name of `component` in Slang and its size in bytes.
fn slang_type(component: CooperativeMatrixComponentType) -> (&'static str, u32) {
    match component {
        CooperativeMatrixComponentType::Float16 => ("half", 2),
        CooperativeMatrixComponentType::Float32 => ("float", 4),
        CooperativeMatrixComponentType::Int8 => ("int8_t", 1),
        CooperativeMatrixComponentType::Int32 => ("int", 4),
        other => panic!("the tests use no {other:?}"),
    }
}

/// Returns the bytes of `values` as components of the type `component`, which
/// holds each of them exactly.
fn encode(component: CooperativeMatrixComponentType, values: &[i16]) -> Vec<u8> {
    let floats = || -> Vec<f32> { values.iter().copied().map(f32::from).collect() };
    match component {
        CooperativeMatrixComponentType::Float16 => halves(&floats()),
        CooperativeMatrixComponentType::Float32 => bytes(&floats()),
        CooperativeMatrixComponentType::Int8 => values
            .iter()
            .flat_map(|value| i8::try_from(*value).expect("a small value").to_le_bytes())
            .collect(),
        CooperativeMatrixComponentType::Int32 => values
            .iter()
            .flat_map(|value| i32::from(*value).to_le_bytes())
            .collect(),
        other => panic!("the tests use no {other:?}"),
    }
}

/// Returns `count` values of -3 to 4 that repeat with a period of `period`,
/// so that swapped rows, columns, or factors give another product.
fn pattern(count: usize, period: i16) -> Vec<i16> {
    (0..period)
        .map(|i| (i * i + period) % 8 - 3)
        .cycle()
        .take(count)
        .collect()
}

/// Creates a buffer of `values` with the type `component`, which a kernel
/// reads.
fn input(device: &Device, component: CooperativeMatrixComponentType, values: &[i16]) -> Buffer {
    let (_, element_size) = slang_type(component);
    buffer(
        device,
        &encode(component, values),
        element_size,
        BufferUsage::SHADER_RESOURCE,
    )
}

fn buffer(device: &Device, data: &[u8], element_size: u32, usage: BufferUsage) -> Buffer {
    let size = u64::try_from(data.len()).expect("the size fits");
    device
        .create_buffer(
            &BufferDesc::new(size, usage).with_element_size(element_size),
            Some(data),
        )
        .expect("slang-rhi creates the buffer")
}

/// Computes one product on the device and checks every copy that a subgroup
/// wrote against the product of the CPU.
///
/// Every sum is an integer of at most 16 * 64 + 4, which each type of a
/// result holds exactly, so the comparison is one for equality.
fn check_product(device: &Device, sizes: [u32; 3], types: [CooperativeMatrixComponentType; 2]) {
    let [rows, columns, shared] = sizes.map(|size| usize::try_from(size).expect("a small size"));
    let left = pattern(rows * shared, 13);
    let right = pattern(shared * columns, 11);
    let summand = pattern(rows * columns, 7);
    let expected: Vec<i16> = (0..rows * columns)
        .map(|place| {
            let (row, column) = (place / columns, place % columns);
            let product: i16 = (0..shared)
                .map(|i| left[row * shared + i] * right[i * columns + column])
                .sum();
            product + summand[place]
        })
        .collect();

    let [(factor_name, _), (sum_name, sum_size)] = types.map(slang_type);
    let source = MULTIPLY
        .replace("FACTOR", factor_name)
        .replace("SUM", sum_name)
        .replace("ROWS", &rows.to_string())
        .replace("COLUMNS", &columns.to_string())
        .replace("SHARED", &shared.to_string());
    let name = format!("multiply_{factor_name}_{sum_name}");
    let pipeline = pipeline_entry(device, &name, &source, "computeMain");
    let expected = encode(types[1], &expected);
    let left = input(device, types[0], &left);
    let right = input(device, types[0], &right);
    let summand = input(device, types[1], &summand);
    let result = buffer(
        device,
        &vec![UNWRITTEN; expected.len() * THREADS],
        sum_size,
        BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE,
    );
    run(device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "left", &left)?;
        set_buffer(root, "right", &right)?;
        set_buffer(root, "summand", &summand)?;
        set_buffer(root, "result", &result)
    });
    let output = read_bytes(device, &result);
    let written: Vec<_> = output
        .chunks_exact(expected.len())
        .filter(|copy| copy.iter().any(|byte| *byte != UNWRITTEN))
        .collect();
    assert!(!written.is_empty(), "no subgroup wrote {sizes:?} {types:?}");
    for copy in &written {
        assert!(*copy == expected, "{sizes:?} {types:?} differs");
    }
    eprintln!(
        "{} subgroups computed the product {sizes:?} of {types:?}",
        written.len()
    );
}

/// Checks that the device supports no product of `types` with one size of
/// `sizes` replaced by 0 or by [`ODD_SIZE`].
fn check_wrong_sizes(device: &Device, sizes: [u32; 3], types: [CooperativeMatrixComponentType; 2]) {
    for wrong in [0, ODD_SIZE] {
        for place in 0..3 {
            let mut sizes = sizes;
            sizes[place] = wrong;
            assert!(
                !supports(device, &describe(sizes, types)),
                "{sizes:?} {types:?}"
            );
        }
    }
}

#[test]
fn a_product_that_the_device_supports_equals_the_one_of_the_cpu() {
    const TEST: &str =
        "gpu::cooperative_matrix::a_product_that_the_device_supports_equals_the_one_of_the_cpu";
    let Some((device, messages)) = cooperative_matrix_device(TEST) else {
        return;
    };
    let mut computed = 0;
    for types in PRODUCTS {
        if let Some(sizes) = supported_sizes(&device, types) {
            check_product(&device, sizes, types);
            check_wrong_sizes(&device, sizes, types);
            computed += 1;
        }
    }
    if computed == 0 {
        skip_cooperative_matrices(&format!(
            "slang-rhi cooperative matrix test skipped: {TEST} knows no product that {} supports",
            device.info().adapter_name()
        ));
    }
    assert_eq!(messages.errors(), []);
}

/// Checks that `device`, which offers no cooperative matrices, reports no
/// feature of them and answers that it supports no product, without an error.
pub(crate) fn check_no_support(device: &Device) {
    let support = device.info().cooperative_matrix_support();
    assert!(!support.cooperative_matrix(), "{support:?}");
    assert!(!support.workgroup_scope(), "{support:?}");
    for types in PRODUCTS {
        assert_eq!(supported_sizes(device, types), None, "{types:?}");
        let desc = describe([16; 3], types).with_scope(CooperativeMatrixScope::Workgroup);
        assert!(!supports(device, &desc), "{types:?}");
    }
}

#[test]
fn every_adapter_answers_for_products_as_its_features_say() {
    let adapters = slang_rhi::adapters(DEVICE_TYPE).expect("slang-rhi lists the adapters");
    assert!(!adapters.is_empty(), "slang-rhi finds no adapter");
    for adapter in &adapters {
        let (options, messages) = options(false);
        let device =
            Device::new(&options.with_adapter(adapter)).expect("a device opens on the adapter");
        let support = device.info().cooperative_matrix_support();
        eprintln!("{} offers {support:?}", adapter.name());
        if support.cooperative_matrix() {
            for types in PRODUCTS {
                eprintln!("{types:?}: {:?}", supported_sizes(&device, types));
                check_wrong_sizes(&device, [16; 3], types);
            }
        } else {
            check_no_support(&device);
        }
        assert_eq!(messages.errors(), []);
    }
}
