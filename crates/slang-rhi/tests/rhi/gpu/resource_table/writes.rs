//! The tests of the commands other than uploads that write into a buffer whose
//! handles the crate knows.

use slang_rhi::{
    AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputs,
    AccelerationStructureKind, Buffer, BufferDesc, BufferUsage, CooperativeVectorComponentType,
    CooperativeVectorConversionDesc, CooperativeVectorMatrixDesc, CooperativeVectorMatrixLayout,
    DescriptorHandle, Device, ErrorKind, Operation,
};

use super::{GATHER, QUERY_NEEDS, assert_error, invalid, one_value, queue, table, uints};
use crate::common::{
    bindless_device, cooperative_vector_device, float_buffer, pipeline, read, record, set_buffer,
    shader_buffer, submit,
};
use crate::gpu::ray_tracing::{TRIANGLE, create, input_buffer};

/// A buffer of at least `size` bytes that holds only `handle`, with the uses
/// that a kernel, a build, and a conversion need.
pub(super) fn full_of(device: &Device, handle: DescriptorHandle, size: u64) -> Buffer {
    let count = size.div_ceil(8);
    let handles: Vec<_> = (0..count).map(|index| (index * 8, handle)).collect();
    let data: Vec<u8> = handles
        .iter()
        .flat_map(|(_, handle)| handle.to_bytes())
        .collect();
    let usage = BufferUsage::SHADER_RESOURCE | BufferUsage::UNORDERED_ACCESS;
    let desc = BufferDesc::new(count * 8, usage).with_element_size(8);
    device
        .create_buffer_with_handles(&desc, &data, 8, &handles)
        .expect("slang-rhi creates the buffer")
}

/// Asserts that a shader reads the one entry of a table through a buffer of
/// `size` bytes of its handle, and no longer once `write` is recorded, in the
/// same encoder or after the submission, not even for a bind before it.
pub(super) fn assert_overwritten(
    device: &Device,
    size: u64,
    write: impl FnOnce(&mut slang_rhi::CommandEncoder, &Buffer),
) {
    let queue = queue(device);
    let mut table = table(device);
    let handle = table
        .add_buffer(&one_value(device, 5.0))
        .expect("the buffer joins the table");
    let handles = full_of(device, handle, size);
    let places = uints(device, [1, 0]);
    let results = float_buffer(device, &[-1.0]);
    let kernel = pipeline(device, "gather", GATHER);
    let bind = |encoder: &mut slang_rhi::CommandEncoder| {
        encoder.attach_resource_table(&table)?;
        encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                set_buffer(root, "buffers", &handles)?;
                set_buffer(root, "places", &places)?;
                set_buffer(root, "results", &results)
            })?;
            pass.dispatch([1, 1, 1])
        })
    };
    submit(&queue, |encoder| {
        bind(encoder).expect("the handles are known");
    });
    assert_eq!(read(device, &results), [5.0]);
    let before = record(&queue, |encoder| {
        bind(encoder).expect("the handles are known");
    });
    submit(&queue, |encoder| {
        write(encoder, &handles);
        let error = bind(encoder).expect_err("the handles are overwritten");
        assert_error(
            &error,
            Operation::SetBuffer,
            ErrorKind::InvalidArgument,
            "whose handles are not known",
        );
    });
    submit(&queue, |encoder| {
        invalid(
            bind(encoder),
            Operation::SetBuffer,
            "whose handles are not known",
        );
    });
    invalid(
        queue.submit([before]),
        Operation::Submit,
        "whose handles are not known",
    );
}

#[test]
fn a_build_that_uses_a_buffer_of_handles_as_scratch_memory_overwrites_them() {
    let Some((device, messages)) = bindless_device(
        "a_build_that_uses_a_buffer_of_handles_as_scratch_memory_overwrites_them",
        QUERY_NEEDS,
    ) else {
        return;
    };
    let vertices = input_buffer(&device, &TRIANGLE);
    let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)];
    let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
    let (structure, sizes, _scratch) = create(
        &device,
        &inputs,
        AccelerationStructureKind::BottomLevel,
        AccelerationStructureBuildFlags::empty(),
    );
    assert_overwritten(&device, sizes.scratch_size(), |encoder, scratch| {
        encoder
            .build_acceleration_structure(&AccelerationStructureBuildDesc::new(
                &structure, inputs, scratch,
            ))
            .expect("the build records");
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_conversion_of_a_matrix_into_a_buffer_of_handles_overwrites_them() {
    let test = "a_conversion_of_a_matrix_into_a_buffer_of_handles_overwrites_them";
    let (Some(_), Some((device, messages))) =
        (cooperative_vector_device(test), bindless_device(test, &[]))
    else {
        return;
    };
    let matrix = |layout| {
        CooperativeVectorMatrixDesc::new(4, 8, CooperativeVectorComponentType::Float16, layout)
    };
    let source = matrix(CooperativeVectorMatrixLayout::RowMajor);
    let destination = matrix(CooperativeVectorMatrixLayout::InferencingOptimal);
    let size = device
        .cooperative_vector_matrix_size(&destination)
        .expect("the device gives the size");
    let rows = shader_buffer(&device, &[0; 64]);
    assert_overwritten(&device, size, |encoder, handles| {
        encoder
            .convert_cooperative_vector_matrices(
                handles,
                &rows,
                &[CooperativeVectorConversionDesc {
                    destination,
                    source,
                }],
            )
            .expect("the conversion records");
    });
    assert_eq!(messages.errors(), []);
}
