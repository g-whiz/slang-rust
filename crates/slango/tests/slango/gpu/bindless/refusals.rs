//! The tests of the calls, draws, and functions that a table or a handle
//! makes invalid.

use slango::{
    Buffer, BufferHandle, DeviceOptions, ErrorKind, RenderPipelineOptions, ResourceTable,
    TextureFormat,
};

use super::{PIPELINE, TWO_KERNELS, assert_refused};
use crate::common::{bindless_device, buffer, load, render_pipeline, texture};

const INVALID: ErrorKind = ErrorKind::InvalidArgument;

#[test]
fn a_call_refuses_a_missing_table_a_missing_handle_and_a_handle_of_another_type()
-> slango::Result<()> {
    let name = "a_call_refuses_a_missing_table_a_missing_handle_and_a_handle_of_another_type";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, TWO_KERNELS);
    let kernel = module.kernel("through")?;
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    let mut table = ResourceTable::new(&device)?;
    let numbers = buffer(&device, &[1_u32, 2]);
    let handle = table.add_buffer(&numbers)?;
    let run = |table: Option<&ResourceTable>, input: Option<BufferHandle<u32>>| {
        let mut call = kernel.call();
        call.bind("output", &output);
        if let Some(table) = table {
            call.resources(table);
        }
        if let Some(input) = input {
            call.handle("input", input);
        }
        call.dispatch([1, 1, 1])
    };
    assert_refused(run(None, None), INVALID, &["has no resource table"]);
    assert_refused(run(Some(&table), None), INVALID, &["the handle `input`"]);
    let empty = ResourceTable::new(&device)?;
    assert_refused(
        run(Some(&empty), Some(handle)),
        INVALID,
        &["lacks the resource table", "`input`"],
    );
    run(Some(&table), Some(handle))?;
    assert_eq!(output.read()?, [2]);

    let mut call = kernel.call();
    call.resources(&table).bind("output", &output);
    let floats = table_of_floats(&device)?;
    call.handle("input", floats.1);
    assert_refused(
        call.dispatch([1, 1, 1]),
        INVALID,
        &[
            "DescriptorHandle<StructuredBuffer<uint>>",
            "BufferHandle<f32>",
        ],
    );
    call.set("input", [0_u32, 0]);
    assert_refused(
        call.dispatch([1, 1, 1]),
        INVALID,
        &["`input`", "the method `handle`"],
    );
    call.handle("input", handle).handle("output", handle);
    assert_refused(
        call.dispatch([1, 1, 1]),
        INVALID,
        &["`output`", "descriptor handle"],
    );
    Ok(())
}

fn table_of_floats(device: &slango::Device) -> slango::Result<(ResourceTable, BufferHandle<f32>)> {
    let mut table = ResourceTable::new(device)?;
    let handle = table.add_buffer(&buffer(device, &[1.0_f32]))?;
    Ok((table, handle))
}

#[test]
fn a_table_and_its_entries_belong_to_one_device() -> slango::Result<()> {
    let name = "a_table_and_its_entries_belong_to_one_device";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let other = slango::Device::new(&DeviceOptions::default())?;
    let mut table = ResourceTable::new(&device)?;
    let foreign = "belongs to another device";
    assert_refused(
        table.add_buffer(&buffer(&other, &[1_u32])),
        INVALID,
        &[foreign],
    );
    assert_refused(
        table.add_texture(&texture(&other, [1, 1], TextureFormat::Rgba8Unorm)),
        INVALID,
        &[foreign],
    );
    let output = Buffer::<u32>::zeroed(&other, 1)?;
    assert_refused(
        load(&other, TWO_KERNELS)
            .kernel("plain")?
            .call()
            .resources(&table)
            .bind("output", &output)
            .dispatch([1, 1, 1]),
        INVALID,
        &[foreign],
    );
    Ok(())
}

#[test]
fn a_table_refuses_an_empty_buffer_a_depth_texture_and_a_second_access() -> slango::Result<()> {
    let name = "a_table_refuses_an_empty_buffer_a_depth_texture_and_a_second_access";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let empty = Buffer::<u32>::zeroed(&device, 0)?;
    assert_refused(table.add_buffer(&empty), INVALID, &["is empty"]);
    let depth = texture(&device, [1, 1], TextureFormat::Depth32Float);
    assert_refused(table.add_texture(&depth), INVALID, &["Depth32Float"]);
    let numbers = buffer(&device, &[1_u32]);
    table.add_buffer(&numbers)?;
    assert_refused(table.add_read_write_buffer(&numbers), INVALID, &[]);
    Ok(())
}

#[test]
fn a_call_refuses_a_buffer_that_is_an_entry_and_bound_when_a_shader_writes_it() -> slango::Result<()>
{
    let name = "a_call_refuses_a_buffer_that_is_an_entry_and_bound_when_a_shader_writes_it";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, TWO_KERNELS);
    let kernel = module.kernel("plain")?;
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    let mut reading = ResourceTable::new(&device)?;
    reading.add_buffer(&output)?;
    let mut writing = ResourceTable::new(&device)?;
    writing.add_read_write_buffer(&output)?;
    for table in [&reading, &writing] {
        assert_refused(
            kernel
                .call()
                .resources(table)
                .bind("output", &output)
                .dispatch([1, 1, 1]),
            INVALID,
            &["is bound to the parameter `output`"],
        );
    }
    let free = Buffer::<u32>::zeroed(&device, 1)?;
    assert_refused(
        kernel
            .call()
            .resources(&reading)
            .resources(&writing)
            .bind("output", &free)
            .dispatch([1, 1, 1]),
        INVALID,
        &["two resource tables"],
    );
    Ok(())
}

#[test]
fn a_draw_refuses_a_target_that_is_an_entry() -> slango::Result<()> {
    let name = "a_draw_refuses_a_target_that_is_an_entry";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let pipeline = render_pipeline(&device, PIPELINE, &RenderPipelineOptions::default());
    let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
    let positions = buffer(&device, &[[0.0_f32; 3]; 3]);
    let mut table = ResourceTable::new(&device)?;
    let colours = table.add_buffer(&buffer(&device, &[[0.0_f32; 4]; 2]))?;
    table.add_texture(&target)?;
    assert_refused(
        pipeline
            .draw()
            .resources(&table)
            .handle("colours", colours)
            .vertex("position", &positions)
            .target(&target)
            .submit(3),
        INVALID,
        &["the colour target", "the mip level 0"],
    );
    Ok(())
}

#[test]
fn a_call_of_a_function_takes_no_table() -> slango::Result<()> {
    let name = "a_call_of_a_function_takes_no_table";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        r"
            uniform DescriptorHandle<StructuredBuffer<float>> table;

            float through(float x) { return x * (*table)[0]; }
            float plain(float x) { return x * 2.0; }
        ",
    );
    let numbers = slango::Tensor::from_slice(&device, &[3], &[1.0_f32, 2.0, 3.0])?;
    let through = module.function("through")?;
    assert_refused(
        through.call().tensor("x", &numbers).evaluate::<f32>(),
        INVALID,
        &["`through`", "takes no resource table"],
    );
    let plain = module.function("plain")?;
    let doubled = plain.call().tensor("x", &numbers).evaluate::<f32>()?;
    assert_eq!(doubled.read()?, [2.0, 4.0, 6.0]);
    Ok(())
}
