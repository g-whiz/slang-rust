//! The tests of arrays of parameters whose elements can hold handles, of which
//! a program sets every element.

use slang_rhi::{
    Buffer, ComputePipeline, Device, ErrorKind, Operation, ResourceTable, ShaderObject,
};

use super::{assert_error, handle_buffer, one_value, queue, set_handle, table};
use crate::common::{
    bindless_device, float_buffer, pipeline, read, record_run, set_buffer, submit,
};

/// Returns a kernel with the parameters of `declaration` that writes `value`.
fn kernel(declaration: &str, value: &str) -> String {
    format!(
        "typealias H = DescriptorHandle<StructuredBuffer<float>>;\n{declaration}\n\
         RWStructuredBuffer<float> results;\n\
         [shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid main() {{ results[0] = {value}; }}\n"
    )
}

/// Asserts that a pass which sets the parameters of `pipeline` with `set` does
/// not record, for the reason `text`.
#[track_caller]
fn assert_refused(
    device: &Device,
    table: &ResourceTable,
    pipeline: &ComputePipeline,
    set: impl FnOnce(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
    text: &str,
) {
    let mut encoder = queue(device)
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(table)
        .expect("the table attaches");
    let error = encoder
        .compute_pass(|pass| pass.bind_pipeline(pipeline, |root| set(root)))
        .expect_err(text);
    assert_error(
        &error,
        Operation::BindComputePipeline,
        ErrorKind::InvalidArgument,
        text,
    );
}

/// The parameters that a test sets in one element of an array.
type SetElement<'s> = &'s dyn Fn(&mut ShaderObject<'_>, u32, &Buffer) -> slang_rhi::Result<()>;

#[test]
fn a_pass_needs_every_element_of_an_array_that_can_hold_handles() {
    let Some((device, messages)) = bindless_device(
        "a_pass_needs_every_element_of_an_array_that_can_hold_handles",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let handle = table
        .add_buffer(&one_value(&device, 5.0))
        .expect("the buffer joins the table");
    let handles = handle_buffer(&device, &[handle, handle]);
    let results = float_buffer(&device, &[-1.0]);
    let set_buffers: SetElement<'_> = &|root, element, buffer| {
        let offset = root.offset_of("subject")?;
        root.set_buffer(offset.with_binding_array_index(element), buffer)
    };
    let set_inside: SetElement<'_> = &|root, element, buffer| {
        let mut block = root.object(root.offset_of("subject")?)?;
        let offset = block.offset_of("buffer")?;
        block.set_buffer(offset.with_binding_array_index(element), buffer)
    };
    let cases: [(&str, &str, SetElement<'_>, &str); 3] = [
        (
            "StructuredBuffer<H> subject[2];",
            "subject[1][1][0]",
            set_buffers,
            "no buffer is set in the element 1 of the array `subject`",
        ),
        (
            "struct S { float a; StructuredBuffer<H> buffer[2]; }; ParameterBlock<S> subject;",
            "subject.buffer[1][1][0]",
            set_inside,
            "no buffer is set in the element 1 of the array `subject.buffer`",
        ),
        (
            "struct S { float a; StructuredBuffer<H> buffer; }; uniform S subject[2];",
            "subject[1].buffer[1][0]",
            set_buffers,
            "no buffer is set in the element 1 of the array `subject.buffer`",
        ),
    ];
    for (index, (declaration, value, set, text)) in cases.into_iter().enumerate() {
        let kernel = pipeline(
            &device,
            &format!("array{index}"),
            &kernel(declaration, value),
        );
        assert_refused(
            &device,
            &table,
            &kernel,
            |root| {
                set_buffer(root, "results", &results)?;
                set(root, 0, &handles)?;
                set(root, 0, &handles)
            },
            text,
        );
        let results = float_buffer(&device, &[-1.0]);
        submit(&queue(&device), |encoder| {
            encoder
                .attach_resource_table(&table)
                .expect("the table attaches");
            record_run(encoder, &kernel, [1, 1, 1], |root| {
                set_buffer(root, "results", &results)?;
                set(root, 1, &handles)?;
                set(root, 0, &handles)
            });
        });
        assert_eq!(read(&device, &results), [5.0], "{declaration}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_refuses_an_array_of_handles_or_of_structures_that_hold_them() {
    let Some((device, messages)) = bindless_device(
        "a_pass_refuses_an_array_of_handles_or_of_structures_that_hold_them",
        &[],
    ) else {
        return;
    };
    let table = table(&device);
    let results = float_buffer(&device, &[-1.0]);
    for (index, (declaration, value, text)) in [
        (
            "uniform H subject[2];",
            "subject[1][0]",
            "the parameter `subject` is not set",
        ),
        (
            "struct S { float a; H handle; }; uniform S subject[2];",
            "subject[1].handle[0]",
            "the parameter `subject.handle` is not set",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let kernel = pipeline(
            &device,
            &format!("structures{index}"),
            &kernel(declaration, value),
        );
        assert_refused(
            &device,
            &table,
            &kernel,
            |root| set_buffer(root, "results", &results),
            text,
        );
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_needs_one_element_of_an_array_that_holds_no_handle() {
    let Some((device, messages)) = bindless_device(
        "a_pass_needs_one_element_of_an_array_that_holds_no_handle",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let handle = table
        .add_buffer(&one_value(&device, 5.0))
        .expect("the buffer joins the table");
    let numbers = float_buffer(&device, &[7.0]);
    let results = float_buffer(&device, &[-1.0]);
    let kernel = pipeline(
        &device,
        "numbers",
        &kernel(
            "StructuredBuffer<float> subject[2]; uniform H handle;",
            "subject[0][0] + handle[0]",
        ),
    );
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_buffer(root, "subject", &numbers)?;
            set_handle(root, "handle", &handle)?;
            set_buffer(root, "results", &results)
        });
    });
    assert_eq!(read(&device, &results), [12.0]);
    assert_eq!(messages.errors(), []);
}
