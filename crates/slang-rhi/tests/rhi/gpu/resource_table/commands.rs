//! The tests of handles together with indirect commands, fences, read-backs,
//! and renamed entry points.

use std::time::{Duration, Instant};

use slang_compiler::Component;
use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, ColourLoadOp, CommandEncoder, Device, DispatchArguments,
    DrawIndexedArguments, FenceDesc, IndirectPromise, Operation, RenderPassDesc, SubmitDesc,
};

use super::{
    GATHER, RED, draw_pipeline, invalid, one_value, queue, set_handle, table, target, texture,
    uints,
};
use crate::common::{
    bindless_device, bytes, float_buffer, pipeline, read, record, record_run, set_buffer,
    shader_buffer, submit,
};

/// A kernel that doubles each of four values that it reaches through a handle.
const DOUBLE_THROUGH_A_HANDLE: &str = r#"
uniform DescriptorHandle<StructuredBuffer<float>> values;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(4, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    uint index = thread.y * 4 + thread.x;
    results[index] = values[index] * 2.0;
}
"#;

/// The time after which a wait fails, which only a test that fails reaches.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Promises that the arguments of a command are valid.
#[expect(
    unsafe_code,
    reason = "the constructor of the promise is unsafe, and an indirect command takes nothing else"
)]
fn valid() -> IndirectPromise {
    // SAFETY: each buffer of this module that a command reads holds arguments
    // within the limits of every device, with the first instance 0 and ranges
    // inside the buffers that the pass sets, or the command is refused.
    unsafe { IndirectPromise::new() }
}

/// Creates a buffer of `arguments`, which shaders can also read and write.
fn argument_buffer(device: &Device, arguments: &[u8]) -> Buffer {
    let usage = BufferUsage::INDIRECT_ARGUMENT
        | BufferUsage::SHADER_RESOURCE
        | BufferUsage::UNORDERED_ACCESS;
    let size = u64::try_from(arguments.len()).expect("the size fits");
    device
        .create_buffer(
            &BufferDesc::new(size, usage).with_element_size(4),
            Some(arguments),
        )
        .expect("slang-rhi creates the argument buffer")
}

#[test]
fn an_indirect_dispatch_reads_through_a_handle_and_takes_its_arguments_from_a_read_only_entry() {
    let Some((device, messages)) = bindless_device(
        "an_indirect_dispatch_reads_through_a_handle_and_takes_its_arguments_from_a_read_only_entry",
        &[],
    ) else {
        return;
    };
    let dispatch = DispatchArguments {
        thread_groups: [1, 2, 1],
    }
    .to_bytes();
    let arguments = argument_buffer(&device, &dispatch);
    let mut table = table(&device);
    let values = table
        .add_buffer(&shader_buffer(
            &device,
            &bytes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]),
        ))
        .expect("the buffer joins the table");
    table
        .add_buffer(&arguments)
        .expect("the buffer joins the table");
    let kernel = pipeline(&device, "double_through_a_handle", DOUBLE_THROUGH_A_HANDLE);
    let results = float_buffer(&device, &[-1.0; 12]);
    let queue = queue(&device);
    let commands = record(&queue, |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        encoder
            .compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    set_handle(root, "values", &values)?;
                    set_buffer(root, "results", &results)
                })?;
                pass.dispatch_indirect(&arguments, 0, valid())
            })
            .expect("the pass records");
    });
    let fence = device
        .create_fence(&FenceDesc::new())
        .expect("slang-rhi creates the fence");
    queue
        .submit_with([commands], &SubmitDesc::new().with_signal(&fence, 1))
        .expect("the queue receives the work");
    assert!(fence.wait(1, TIMEOUT).expect("the wait succeeds"));
    assert_eq!(
        read(&device, &results),
        [
            2.0, 4.0, 6.0, 8.0, 10.0, 12.0, 14.0, 16.0, -1.0, -1.0, -1.0, -1.0
        ]
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_indirect_command_refuses_a_read_write_entry_as_its_argument_buffer() {
    let Some((device, messages)) = bindless_device(
        "an_indirect_command_refuses_a_read_write_entry_as_its_argument_buffer",
        &[],
    ) else {
        return;
    };
    let arguments = argument_buffer(&device, &DrawIndexedArguments::default().to_bytes());
    let mut table = table(&device);
    let values = table
        .add_buffer(&one_value(&device, 1.0))
        .expect("the buffer joins the table");
    let image = table
        .add_texture(&texture(&device, [1, 1], &[255; 4]))
        .expect("the texture joins the table");
    table
        .add_read_write_buffer(&arguments)
        .expect("the buffer joins the table");
    let kernel = pipeline(&device, "double_through_a_handle", DOUBLE_THROUGH_A_HANDLE);
    let draw = draw_pipeline(device.slang_session(), &device);
    let results = float_buffer(&device, &[-1.0; 4]);
    let target = target(&device);
    let refused = |result, operation| invalid(result, operation, "is a read-write entry");
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        encoder
            .compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    set_handle(root, "values", &values)?;
                    set_buffer(root, "results", &results)
                })?;
                refused(
                    pass.dispatch_indirect(&arguments, 0, valid()),
                    Operation::DispatchIndirect,
                );
                slang_rhi::Result::Ok(())
            })
            .expect("the pass records");
        let desc = RenderPassDesc::colour(&target, ColourLoadOp::Clear(RED));
        encoder
            .render_pass(&desc, |pass| {
                pass.bind_pipeline(&draw, |root| set_handle(root, "texture", &image))?;
                refused(
                    pass.draw_indirect(&arguments, 0, valid()),
                    Operation::DrawIndirect,
                );
                refused(
                    pass.draw_indexed_indirect(&arguments, 0, valid()),
                    Operation::DrawIndexedIndirect,
                );
                slang_rhi::Result::Ok(())
            })
            .expect("the pass records");
    });
    assert_eq!(read(&device, &results), [-1.0; 4]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_indirect_dispatch_of_a_kernel_that_makes_its_own_handle_needs_a_table() {
    const KERNEL: &str = r#"
uniform uint2 place;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    results[0] = DescriptorHandle<StructuredBuffer<float>>(place)[0];
}
"#;
    let Some((device, messages)) = bindless_device(
        "an_indirect_dispatch_of_a_kernel_that_makes_its_own_handle_needs_a_table",
        &[],
    ) else {
        return;
    };
    let dispatch = DispatchArguments {
        thread_groups: [1; 3],
    }
    .to_bytes();
    let arguments = argument_buffer(&device, &dispatch);
    let mut table = table(&device);
    let handle = table
        .add_buffer(&one_value(&device, 5.0))
        .expect("the buffer joins the table");
    let kernel = pipeline(&device, "own_handle", KERNEL);
    let results = float_buffer(&device, &[-1.0]);
    let queue = queue(&device);
    let run = |encoder: &mut CommandEncoder| {
        encoder
            .compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    let place = root.offset_of("place")?;
                    root.set_data(place, &handle.to_bytes())?;
                    set_buffer(root, "results", &results)
                })?;
                slang_rhi::Result::Ok(pass.dispatch_indirect(&arguments, 0, valid()))
            })
            .expect("the bind needs no table")
    };
    submit(&queue, |encoder| {
        invalid(
            run(encoder),
            Operation::DispatchIndirect,
            "no resource table is attached",
        );
    });
    assert_eq!(read(&device, &results), [-1.0]);
    submit(&queue, |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        run(encoder).expect("a table is attached");
    });
    assert_eq!(read(&device, &results), [5.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_submission_that_fails_on_its_fences_leaves_the_handles_that_it_writes_unknown() {
    let Some((device, messages)) = bindless_device(
        "a_submission_that_fails_on_its_fences_leaves_the_handles_that_it_writes_unknown",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let handle = table
        .add_buffer(&one_value(&device, 5.0))
        .expect("the buffer joins the table");
    let buffers = super::handle_buffer(&device, &[handle]);
    let places = uints(&device, [0, 0]);
    let results = float_buffer(&device, &[-1.0]);
    let kernel = pipeline(&device, "gather", GATHER);
    let queue = queue(&device);
    let bind = |encoder: &mut CommandEncoder| {
        encoder.attach_resource_table(&table)?;
        encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                set_buffer(root, "buffers", &buffers)?;
                set_buffer(root, "places", &places)?;
                set_buffer(root, "results", &results)
            })?;
            pass.dispatch([1, 1, 1])
        })
    };
    let fence = device
        .create_fence(&FenceDesc::new().with_initial_value(3))
        .expect("slang-rhi creates the fence");
    let commands = record(&queue, |encoder| {
        encoder
            .upload_buffer(&buffers, 0, &handle.to_bytes())
            .expect("the upload records");
    });
    invalid(
        queue.submit_with([commands], &SubmitDesc::new().with_signal(&fence, 2)),
        Operation::Submit,
        "fence",
    );
    submit(&queue, |encoder| {
        invalid(
            bind(encoder),
            Operation::SetBuffer,
            "whose handles are not known",
        );
    });
    submit(&queue, |encoder| {
        encoder
            .upload_buffer_with_handles(&buffers, 0, &handle.to_bytes(), 8, &[(0, handle)])
            .expect("the upload records");
    });
    submit(&queue, |encoder| {
        bind(encoder).expect("the handles are known");
    });
    assert_eq!(read(&device, &results), [5.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_read_back_of_a_buffer_of_handles_gives_their_bytes_and_leaves_them_known() {
    let Some((device, messages)) = bindless_device(
        "a_read_back_of_a_buffer_of_handles_gives_their_bytes_and_leaves_them_known",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let handles = [5.0, 7.0].map(|value| {
        table
            .add_buffer(&one_value(&device, value))
            .expect("the buffer joins the table")
    });
    let data = handles.map(|handle| handle.to_bytes()).concat();
    let usage = BufferUsage::SHADER_RESOURCE | BufferUsage::COPY_SOURCE;
    let buffers = device
        .create_buffer_with_handles(
            &BufferDesc::new(16, usage).with_element_size(8),
            &data,
            8,
            &[(0, handles[0]), (8, handles[1])],
        )
        .expect("slang-rhi creates the buffer");
    let places = uints(&device, [0, 0, 1, 0]);
    let results = float_buffer(&device, &[-1.0; 2]);
    let kernel = pipeline(&device, "gather", GATHER);
    let mut readback = None;
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        readback = Some(
            encoder
                .read_back(&buffers, 0, 16)
                .expect("the read-back records"),
        );
        record_run(encoder, &kernel, [2, 1, 1], |root| {
            set_buffer(root, "buffers", &buffers)?;
            set_buffer(root, "places", &places)?;
            set_buffer(root, "results", &results)
        });
    });
    let readback = readback.expect("the read-back exists");
    let mut out = [0; 16];
    let start = Instant::now();
    while !readback
        .read_into(&mut out)
        .expect("slang-rhi reads the read-back")
    {
        assert!(start.elapsed() < TIMEOUT, "the read-back is never ready");
        std::thread::yield_now();
    }
    assert_eq!(out.as_slice(), data);
    assert_eq!(read(&device, &results), [5.0, 7.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_with_a_renamed_entry_point_reads_through_its_handles() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_with_a_renamed_entry_point_reads_through_its_handles",
        &[],
    ) else {
        return;
    };
    let session = device.slang_session();
    let module = session
        .load_module_from_source("renamed", "renamed.slang", DOUBLE_THROUGH_A_HANDLE)
        .expect("the source compiles")
        .into_value();
    let entry = module.entry_point("main").expect("the entry point exists");
    let renamed = session
        .compose(&[Component::Module(&module), Component::EntryPoint(&entry)])
        .expect("the parts compose")
        .into_value()
        .rename_entry_point("another_name")
        .expect("Slang renames the entry point");
    let linked = renamed.link().expect("the program links").into_value();
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let kernel = device
        .create_compute_pipeline(&program)
        .expect("slang-rhi creates the pipeline");
    let mut table = table(&device);
    let values = table
        .add_buffer(&shader_buffer(&device, &bytes(&[1.0, 2.0, 3.0, 4.0])))
        .expect("the buffer joins the table");
    let results = float_buffer(&device, &[-1.0; 4]);
    let bind = |encoder: &mut CommandEncoder| {
        encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                set_handle(root, "values", &values)?;
                set_buffer(root, "results", &results)
            })?;
            pass.dispatch([1, 1, 1])
        })
    };
    submit(&queue(&device), |encoder| {
        assert!(bind(encoder).is_err(), "no table is attached");
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        bind(encoder).expect("the pass records");
    });
    assert_eq!(read(&device, &results), [2.0, 4.0, 6.0, 8.0]);
    assert_eq!(messages.errors(), []);
}
