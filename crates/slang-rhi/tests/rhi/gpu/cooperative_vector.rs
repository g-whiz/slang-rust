//! The tests of cooperative vectors: the combinations of component types of a
//! device, and the conversion of matrices on the host and in a command
//! encoder.
//!
//! Each test that needs cooperative vectors takes its device through
//! `cooperative_vector_device`, so it skips with one line on a device without
//! them, and fails instead when `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is
//! `1`. The test of the refusals without them runs on every device, and the
//! tests of the CPU and CUDA devices call [`check_refusals`] as well.

use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, CooperativeVectorComponentType,
    CooperativeVectorConversionDesc, CooperativeVectorMatrixDesc, CooperativeVectorMatrixLayout,
    Device, Error, ErrorKind, Operation,
};

use crate::common::{
    DEVICE_TYPE, bytes, cooperative_vector_device, float_buffer, options, pipeline_entry, read,
    read_bytes, run, set_buffer, submit,
};

/// The count of rows of the matrix of [`weights`].
const ROWS: u32 = 4;
/// The count of columns of the matrix of [`weights`].
const COLUMNS: u32 = 8;

/// The layouts whose bytes the driver chooses.
const DRIVER_LAYOUTS: [CooperativeVectorMatrixLayout; 2] = [
    CooperativeVectorMatrixLayout::InferencingOptimal,
    CooperativeVectorMatrixLayout::TrainingOptimal,
];

/// A kernel that multiplies a matrix of 4 rows and 8 columns with a vector
/// of 8 components, in which a test replaces `LAYOUT`.
const MULTIPLY: &str = r#"
ByteAddressBuffer input;
ByteAddressBuffer weights;
RWStructuredBuffer<float> result;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain()
{
    let vector = coopVecLoad<8, half>(input);
    let product = coopVecMatMul<half, 4, 8>(
        vector,
        CoopVecComponentType.Float16,
        weights,
        0,
        CoopVecComponentType.Float16,
        CoopVecMatrixLayout.LAYOUT,
        false,
        0);
    for (int i = 0; i < 4; ++i)
        result[i] = float(product[i]);
}
"#;

/// Returns the bytes of `values` as 16-bit floating-point numbers, each of
/// which must be 0 or a normal number that this type holds exactly.
pub(super) fn halves(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| {
            let bits = value.to_bits();
            let magnitude = bits & 0x7fff_ffff;
            assert_eq!(magnitude & 0x1fff, 0, "{value} is not exact");
            let half = if magnitude == 0 {
                0
            } else {
                (magnitude >> 13) - ((127 - 15) << 10)
            };
            u16::try_from(half | ((bits >> 16) & 0x8000))
                .expect("the number fits 16 bits")
                .to_le_bytes()
        })
        .collect()
}

/// Returns the components of a matrix of 4 rows and 8 columns, row after row.
fn weights() -> Vec<f32> {
    (0_u8..32).map(|i| (f32::from(i) - 10.0) * 0.5).collect()
}

/// Describes the matrix of [`weights`].
fn matrix(
    component_type: CooperativeVectorComponentType,
    layout: CooperativeVectorMatrixLayout,
) -> CooperativeVectorMatrixDesc {
    CooperativeVectorMatrixDesc::new(ROWS, COLUMNS, component_type, layout)
}

/// Describes the matrix of [`weights`] in `Float16`.
fn half_matrix(layout: CooperativeVectorMatrixLayout) -> CooperativeVectorMatrixDesc {
    matrix(CooperativeVectorComponentType::Float16, layout)
}

/// Returns `matrix` at `offset`.
fn at(matrix: CooperativeVectorMatrixDesc, offset: usize) -> CooperativeVectorMatrixDesc {
    matrix.with_offset(u64::try_from(offset).expect("the offset fits"))
}

fn size_of(device: &Device, matrix: &CooperativeVectorMatrixDesc) -> usize {
    let size = device
        .cooperative_vector_matrix_size(matrix)
        .expect("the device gives the size");
    usize::try_from(size).expect("the size fits")
}

/// Converts `source` on the host into new bytes of exactly the size of
/// `destination_matrix`.
fn convert(
    device: &Device,
    destination_matrix: &CooperativeVectorMatrixDesc,
    source: &[u8],
    source_matrix: &CooperativeVectorMatrixDesc,
) -> Vec<u8> {
    let mut destination = vec![0; size_of(device, destination_matrix)];
    device
        .convert_cooperative_vector_matrix(
            &mut destination,
            source,
            &CooperativeVectorConversionDesc {
                destination: *destination_matrix,
                source: *source_matrix,
            },
        )
        .expect("the host converts the matrix");
    destination
}

/// Creates a buffer of `data` that a conversion or a kernel reads or writes
/// and the test reads back.
fn matrix_buffer(device: &Device, data: &[u8]) -> Buffer {
    let size = u64::try_from(data.len()).expect("the size fits");
    let usage =
        BufferUsage::SHADER_RESOURCE | BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE;
    device
        .create_buffer(&BufferDesc::new(size, usage), Some(data))
        .expect("slang-rhi creates the buffer")
}

#[test]
fn the_combinations_of_a_device_hold_the_one_of_16_bit_numbers_throughout() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::the_combinations_of_a_device_hold_the_one_of_16_bit_numbers_throughout",
    ) else {
        return;
    };
    let half = CooperativeVectorComponentType::Float16;
    let combinations = device
        .cooperative_vector_properties()
        .expect("the device lists its combinations");
    assert!(
        combinations.iter().any(|entry| {
            [
                entry.input_type,
                entry.input_interpretation,
                entry.matrix_interpretation,
                entry.bias_interpretation,
                entry.result_type,
            ] == [half; 5]
        }),
        "{combinations:?}"
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_matrix_that_the_host_converts_multiplies_a_vector_and_converts_back() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::a_matrix_that_the_host_converts_multiplies_a_vector_and_converts_back",
    ) else {
        return;
    };
    let weights = weights();
    let rows = halves(&weights);
    let vector = [1.0, -2.0, 0.5, 4.0, 0.0, 3.0, -1.0, 2.0];
    let product: Vec<f32> = weights
        .chunks(vector.len())
        .map(|row| row.iter().zip(&vector).map(|(a, b)| a * b).sum())
        .collect();
    let row_major = half_matrix(CooperativeVectorMatrixLayout::RowMajor);
    for layout in DRIVER_LAYOUTS {
        let converted = convert(&device, &half_matrix(layout), &rows, &row_major);
        let source = MULTIPLY.replace("LAYOUT", &format!("{layout:?}"));
        let pipeline = pipeline_entry(
            &device,
            &format!("multiply{layout:?}"),
            &source,
            "computeMain",
        );
        let input = matrix_buffer(&device, &halves(&vector));
        let matrix = matrix_buffer(&device, &converted);
        let result = float_buffer(&device, &[0.0; 4]);
        run(&device, &pipeline, [1, 1, 1], |root| {
            set_buffer(root, "input", &input)?;
            set_buffer(root, "weights", &matrix)?;
            set_buffer(root, "result", &result)
        });
        assert_eq!(read(&device, &result), product, "{layout:?}");
        assert_eq!(
            convert(&device, &row_major, &converted, &half_matrix(layout)),
            rows,
            "{layout:?}"
        );
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_host_conversion_places_the_components_at_the_offset_and_stride() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::a_host_conversion_places_the_components_at_the_offset_and_stride",
    ) else {
        return;
    };
    let half = CooperativeVectorComponentType::Float16;
    let source = halves(&[1.0, 2.0, 3.0, 4.0]);
    let mut destination = vec![0xab; 16];
    device
        .convert_cooperative_vector_matrix(
            &mut destination,
            &source,
            &CooperativeVectorConversionDesc {
                destination: CooperativeVectorMatrixDesc::new(
                    2,
                    2,
                    half,
                    CooperativeVectorMatrixLayout::ColumnMajor,
                )
                .with_offset(2)
                .with_stride(6),
                source: CooperativeVectorMatrixDesc::new(
                    2,
                    2,
                    half,
                    CooperativeVectorMatrixLayout::RowMajor,
                ),
            },
        )
        .expect("the host converts the matrix");
    assert_eq!(destination[..2], [0xab; 2]);
    assert_eq!(destination[2..6], halves(&[1.0, 3.0]));
    assert_eq!(destination[8..12], halves(&[2.0, 4.0]));
    assert_eq!(destination[12..], [0xab; 4]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_command_encoder_converts_a_matrix_to_the_bytes_of_the_host_conversion() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::a_command_encoder_converts_a_matrix_to_the_bytes_of_the_host_conversion",
    ) else {
        return;
    };
    let rows = halves(&weights());
    let row_major = half_matrix(CooperativeVectorMatrixLayout::RowMajor);
    for layout in DRIVER_LAYOUTS {
        let expected = convert(&device, &half_matrix(layout), &rows, &row_major);
        let destination = matrix_buffer(&device, &vec![0; expected.len()]);
        submit(
            &device.queue().expect("the device has a queue"),
            |encoder| {
                let source = matrix_buffer(&device, &rows);
                encoder
                    .convert_cooperative_vector_matrices(
                        &destination,
                        &source,
                        &[CooperativeVectorConversionDesc {
                            destination: half_matrix(layout),
                            source: row_major,
                        }],
                    )
                    .expect("the conversion records");
            },
        );
        assert_eq!(read_bytes(&device, &destination), expected, "{layout:?}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_matrix_of_32_bit_numbers_is_rounded_to_16_bits_and_back_in_one_submission() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::a_matrix_of_32_bit_numbers_is_rounded_to_16_bits_and_back_in_one_submission",
    ) else {
        return;
    };
    let mut values = weights();
    let mut expected = values.clone();
    let step = f32::EPSILON * 8192.0;
    values[0] = 1.0 + step * 0.25;
    expected[0] = 1.0;
    values[31] = 1.0 + step * 1.5;
    expected[31] = 1.0 + step * 2.0;
    let wide = matrix(
        CooperativeVectorComponentType::Float32,
        CooperativeVectorMatrixLayout::RowMajor,
    );
    let training = half_matrix(CooperativeVectorMatrixLayout::TrainingOptimal);
    let source = matrix_buffer(&device, &bytes(&values));
    let narrow = matrix_buffer(&device, &vec![0; size_of(&device, &training)]);
    let destination = matrix_buffer(&device, &vec![0; size_of_val(values.as_slice())]);
    submit(
        &device.queue().expect("the device has a queue"),
        |encoder| {
            encoder
                .convert_cooperative_vector_matrices(
                    &narrow,
                    &source,
                    &[CooperativeVectorConversionDesc {
                        destination: training,
                        source: wide,
                    }],
                )
                .expect("the first conversion records");
            encoder
                .convert_cooperative_vector_matrices(
                    &destination,
                    &narrow,
                    &[CooperativeVectorConversionDesc {
                        destination: wide,
                        source: training,
                    }],
                )
                .expect("the second conversion records");
        },
    );
    assert_eq!(read(&device, &destination), expected);
    assert_eq!(messages.errors(), []);
}

#[test]
fn one_call_converts_two_matrices_at_offsets_of_64_bytes() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::one_call_converts_two_matrices_at_offsets_of_64_bytes",
    ) else {
        return;
    };
    let first = halves(&weights());
    let second = halves(&weights().iter().map(|value| -value).collect::<Vec<_>>());
    let row_major = half_matrix(CooperativeVectorMatrixLayout::RowMajor);
    let optimal = half_matrix(CooperativeVectorMatrixLayout::InferencingOptimal);
    let source = matrix_buffer(&device, &[first.clone(), second.clone()].concat());

    let size = size_of(&device, &optimal);
    let gap = size.next_multiple_of(64) + 64;
    let destination = matrix_buffer(&device, &vec![0xab; gap + size]);
    submit(
        &device.queue().expect("the device has a queue"),
        |encoder| {
            encoder
                .convert_cooperative_vector_matrices(
                    &destination,
                    &source,
                    &[
                        CooperativeVectorConversionDesc {
                            destination: at(optimal, gap),
                            source: row_major,
                        },
                        CooperativeVectorConversionDesc {
                            destination: optimal,
                            source: at(row_major, 64),
                        },
                    ],
                )
                .expect("the conversion records");
        },
    );
    let output = read_bytes(&device, &destination);
    assert_eq!(
        output[..size],
        convert(&device, &optimal, &second, &row_major)
    );
    assert!(output[size..gap].iter().all(|byte| *byte == 0xab));
    assert_eq!(
        output[gap..],
        convert(&device, &optimal, &first, &row_major)
    );
    assert_eq!(messages.errors(), []);
}

/// Checks that `error` is a refusal of an argument of `operation` with the
/// reason `reason`.
fn assert_refused(error: &Error, operation: Operation, reason: &str) {
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), operation, "{error}");
    assert!(error.to_string().ends_with(reason), "{error}, not {reason}");
}

#[test]
fn a_size_or_host_conversion_with_a_wrong_matrix_or_a_short_slice_is_refused() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::a_size_or_host_conversion_with_a_wrong_matrix_or_a_short_slice_is_refused",
    ) else {
        return;
    };
    let row_major = half_matrix(CooperativeVectorMatrixLayout::RowMajor);
    let optimal = half_matrix(CooperativeVectorMatrixLayout::InferencingOptimal);
    let double = matrix(
        CooperativeVectorComponentType::Float64,
        CooperativeVectorMatrixLayout::InferencingOptimal,
    );
    assert_refused(
        &device
            .cooperative_vector_matrix_size(&double)
            .expect_err("no combination has the type"),
        Operation::GetCooperativeVectorMatrixSize,
        "the device takes no matrix of Float64",
    );

    let rows = halves(&weights());
    let size = size_of(&device, &optimal);
    for (destination, source, reason) in [
        (
            size - 1,
            rows.len(),
            format!(
                "the destination matrix of {size} bytes at the offset 0 does not fit the {} bytes of the destination",
                size - 1
            ),
        ),
        (
            size,
            rows.len() - 1,
            "the source matrix of 64 bytes at the offset 0 does not fit the 63 bytes of the source"
                .to_owned(),
        ),
    ] {
        assert_refused(
            &device
                .convert_cooperative_vector_matrix(
                    &mut vec![0; destination],
                    &rows[..source],
                    &CooperativeVectorConversionDesc {
                        destination: optimal,
                        source: row_major,
                    },
                )
                .expect_err("a matrix does not fit"),
            Operation::ConvertCooperativeVectorMatrix,
            &reason,
        );
    }

    assert_eq!(messages.errors(), []);
}

#[test]
fn an_encoder_refuses_a_wrong_list_or_place_and_stays_usable() {
    let Some((device, messages)) = cooperative_vector_device(
        "gpu::cooperative_vector::an_encoder_refuses_a_wrong_list_or_place_and_stays_usable",
    ) else {
        return;
    };
    let row_major = half_matrix(CooperativeVectorMatrixLayout::RowMajor);
    let optimal = half_matrix(CooperativeVectorMatrixLayout::InferencingOptimal);
    let rows = halves(&weights());
    let size = size_of(&device, &optimal);
    let source = matrix_buffer(&device, &rows.repeat(2));
    let next = size.next_multiple_of(64);
    let destination = matrix_buffer(&device, &vec![0; next + size]);
    submit(
        &device.queue().expect("the device has a queue"),
        |encoder| {
            for (matrices, reason) in [
                (&[][..], "the list of matrices is empty".to_owned()),
                (
                    &[CooperativeVectorConversionDesc {
                        destination: at(optimal, next + 64),
                        source: row_major,
                    }],
                    format!(
                        "the destination matrix of {size} bytes at the offset {} does not fit the {} bytes of the destination",
                        next + 64,
                        next + size
                    ),
                ),
                (
                    &[CooperativeVectorConversionDesc {
                        destination: optimal,
                        source: at(row_major, 32),
                    }],
                    "the offset 32 of the source matrix is not a multiple of 64".to_owned(),
                ),
                (
                    &[
                        CooperativeVectorConversionDesc {
                            destination: optimal,
                            source: row_major,
                        },
                        CooperativeVectorConversionDesc {
                            destination: optimal,
                            source: at(row_major, 64),
                        },
                    ],
                    "the destination matrices at the offsets 0 and 0 overlap".to_owned(),
                ),
                (
                    &[
                        CooperativeVectorConversionDesc {
                            destination: optimal,
                            source: row_major,
                        },
                        CooperativeVectorConversionDesc {
                            destination: at(optimal, next),
                            source: row_major,
                        },
                    ],
                    "the source matrices at the offsets 0 and 0 overlap".to_owned(),
                ),
            ] {
                assert_refused(
                    &encoder
                        .convert_cooperative_vector_matrices(&destination, &source, matrices)
                        .expect_err("the list is wrong"),
                    Operation::ConvertCooperativeVectorMatrix,
                    &reason,
                );
            }
            encoder
                .convert_cooperative_vector_matrices(
                    &destination,
                    &source,
                    &[CooperativeVectorConversionDesc {
                        destination: optimal,
                        source: row_major,
                    }],
                )
                .expect("the conversion records");
        },
    );
    assert_eq!(
        read_bytes(&device, &destination)[..size],
        convert(&device, &optimal, &rows, &row_major)
    );
    assert_eq!(messages.errors(), []);
}

/// Checks that `device`, which offers no cooperative vectors, refuses every
/// call that needs them.
pub(crate) fn check_refusals(device: &Device) {
    let info = device.info();
    assert!(!info.cooperative_vectors());
    assert!(!info.cooperative_vector_training());

    let row_major = half_matrix(CooperativeVectorMatrixLayout::RowMajor);
    let conversion = CooperativeVectorConversionDesc {
        destination: row_major,
        source: row_major,
    };
    let source = matrix_buffer(device, &[0; 64]);
    let destination = matrix_buffer(device, &[0; 64]);
    let mut encoder = device
        .queue()
        .expect("the device has a queue")
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    for (error, operation) in [
        (
            device.cooperative_vector_properties().err(),
            Operation::GetCooperativeVectorProperties,
        ),
        (
            device.cooperative_vector_matrix_size(&row_major).err(),
            Operation::GetCooperativeVectorMatrixSize,
        ),
        (
            device
                .convert_cooperative_vector_matrix(&mut [0; 64], &[0; 64], &conversion)
                .err(),
            Operation::ConvertCooperativeVectorMatrix,
        ),
        (
            encoder
                .convert_cooperative_vector_matrices(&destination, &source, &[conversion])
                .err(),
            Operation::ConvertCooperativeVectorMatrix,
        ),
    ] {
        let error = error.expect("the device offers no cooperative vectors");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
    }
}

#[test]
fn every_adapter_without_cooperative_vectors_refuses_their_calls() {
    let adapters = slang_rhi::adapters(DEVICE_TYPE).expect("slang-rhi lists the adapters");
    assert!(!adapters.is_empty(), "slang-rhi finds no adapter");
    let mut refusing = 0;
    for adapter in &adapters {
        let (options, messages) = options(false);
        let device =
            Device::new(&options.with_adapter(adapter)).expect("a device opens on the adapter");
        let offered = device.info().cooperative_vectors();
        eprintln!("{} offers cooperative vectors: {offered}", adapter.name());
        if offered {
            let combinations = device
                .cooperative_vector_properties()
                .expect("the device lists its combinations");
            assert!(!combinations.is_empty(), "{} lists none", adapter.name());
        } else {
            check_refusals(&device);
            refusing += 1;
        }
        assert_eq!(messages.errors(), []);
    }
    if refusing == 0 {
        eprintln!(
            "slang-rhi cooperative vector test skipped: gpu::cooperative_vector::every_adapter_without_cooperative_vectors_refuses_their_calls checked no refusal, because every adapter offers cooperative vectors"
        );
    }
}
