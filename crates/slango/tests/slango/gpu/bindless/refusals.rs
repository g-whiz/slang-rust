//! The tests of the calls, draws, and functions that a table or a handle
//! makes invalid.

use slango::{
    Buffer, BufferHandle, DeviceOptions, ErrorKind, FilterMode, LinkModule, LinkOptions,
    LinkSession, RenderPipelineOptions, ResourceTable, TextureFormat,
};

use super::{PIPELINE, TWO_KERNELS, assert_plain_runs, assert_refused};
use crate::common::{bindless_device, buffer, load, render_pipeline, sampler, texture};
use crate::gpu::link::source;

pub(super) const INVALID: ErrorKind = ErrorKind::InvalidArgument;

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
    assert_refused(
        table.add_sampler(&sampler(&other, FilterMode::Nearest)),
        INVALID,
        &["the sampler belongs to another device"],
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
fn a_table_refuses_an_empty_buffer_and_a_second_access() -> slango::Result<()> {
    let name = "a_table_refuses_an_empty_buffer_and_a_second_access";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let empty = Buffer::<u32>::zeroed(&device, 0)?;
    assert_refused(table.add_buffer(&empty), INVALID, &["is empty"]);
    let numbers = buffer(&device, &[1_u32]);
    table.add_buffer(&numbers)?;
    assert_refused(
        table.add_read_write_buffer(&numbers),
        INVALID,
        &["the buffer is a read-only entry of the table"],
    );
    let mut writing = ResourceTable::new(&device)?;
    writing.add_read_write_buffer(&numbers)?;
    assert_refused(
        writing.add_buffer(&numbers),
        INVALID,
        &["the buffer is a read-write entry of the table"],
    );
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
    let handle = "DescriptorHandle<StructuredBuffer<float>> table;";
    let mut declarations = vec![(
        format!("struct Tables {{ {handle} }}; ConstantBuffer<Tables> tables;"),
        "tables.table",
    )];
    if cfg!(target_os = "windows") {
        println!(
            "skipped: the functions beside a global uniform, because slang-rhi fails to create the pipeline of a shader with a constant buffer and a global uniform on Direct3D 12"
        );
    } else {
        declarations.push((format!("uniform {handle}"), "table"));
    }
    let numbers = slango::Tensor::from_slice(&device, &[3], &[1.0_f32, 2.0, 3.0])?;
    for (declaration, table) in declarations {
        let module = load(
            &device,
            &format!(
                "{declaration}
                float through(float x) {{ return x * (*{table})[0]; }}
                float plain(float x) {{ return x * 2.0; }}"
            ),
        );
        let through = module.function("through")?;
        assert_refused(
            through.call().tensor("x", &numbers).evaluate::<f32>(),
            INVALID,
            &["`through`", "takes no resource table"],
        );
        let plain = module.function("plain")?;
        let doubled = plain.call().tensor("x", &numbers).evaluate::<f32>()?;
        assert_eq!(doubled.read()?, [2.0, 4.0, 6.0]);
    }
    Ok(())
}

const HIDDEN: &str = r#"
typealias H = DescriptorHandle<StructuredBuffer<float>>;
struct Holder { uint id; H handle; };
StructuredBuffer<ELEMENT> p;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { results[0] = READ; }
"#;

#[test]
fn a_module_that_reads_handles_in_a_tuple_or_an_optional_does_not_load() {
    let name = "a_module_that_reads_handles_in_a_tuple_or_an_optional_does_not_load";
    let Some(device) = bindless_device(name) else {
        return;
    };
    for (element, read) in [
        ("Tuple<H, H>", "p[0]._0[0]"),
        ("Tuple<H, H>", "p[3]._1[1]"),
        ("Optional<H>", "p[1].value[1]"),
        ("Optional<Holder>", "p[1].value.handle[1]"),
        ("Optional<Optional<Holder>>", "p[1].value.value.handle[1]"),
    ] {
        let source = HIDDEN.replace("ELEMENT", element).replace("READ", read);
        assert_refused(
            device.load_module_from_source("hidden", &source),
            ErrorKind::UnsupportedParameter,
            &["`p`", "descriptor handle"],
        );
    }
}

const GIVEN: &str = r#"
public struct Number { public float x; };
public extern struct Chosen = Number;
type_param T;
PARAMETER p;
RWStructuredBuffer<ELEMENT> copy;
uniform DescriptorHandle<StructuredBuffer<float>> direct;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    copy[0] = READ;
    results[0] = direct[0];
}
"#;

const EXPORTED: &str = "import given;
public export struct Chosen = DescriptorHandle<StructuredBuffer<float>>;
";

#[test]
fn a_module_that_a_link_gives_a_handle_for_a_type_in_a_buffer_does_not_load() {
    let name = "a_module_that_a_link_gives_a_handle_for_a_type_in_a_buffer_does_not_load";
    let Some(device) = bindless_device(name) else {
        return;
    };
    for (element, parameter, read) in [
        ("T", "StructuredBuffer<T>", "p[1]"),
        ("Optional<T>", "StructuredBuffer<Optional<T>>", "p[1]"),
        (
            "Optional<Optional<T>>",
            "StructuredBuffer<Optional<Optional<T>>>",
            "p[1]",
        ),
        ("T", "uniform T", "p"),
        ("Chosen", "StructuredBuffer<Chosen>", "p[1]"),
        (
            "Optional<Chosen>",
            "StructuredBuffer<Optional<Chosen>>",
            "p[1]",
        ),
        ("Chosen", "uniform Chosen", "p"),
    ] {
        let session = LinkSession::new(&device).expect("a link session");
        let text = GIVEN
            .replace("ELEMENT", element)
            .replace("PARAMETER", parameter)
            .replace("READ", read);
        let given = source(&session, "given", &text);
        let exported = source(&session, "exported", EXPORTED);
        let link = |ty: &str, modules: &[&LinkModule]| {
            session.link(modules, &LinkOptions::new().with_global_arguments([ty]))
        };
        if let Err(error) = link("Number", &[&given]) {
            panic!("{parameter} of numbers: {error:?}");
        }
        let handle = "DescriptorHandle<StructuredBuffer<float>>";
        assert_refused(
            link(handle, &[&given, &exported]),
            ErrorKind::UnsupportedParameter,
            &["`p`", "descriptor handle where slango cannot check it"],
        );
    }
}

#[test]
fn a_kernel_with_handles_reads_a_tuple_and_an_optional_of_numbers() -> slango::Result<()> {
    let name = "a_kernel_with_handles_reads_a_tuple_and_an_optional_of_numbers";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
        StructuredBuffer<Tuple<float, uint, float, uint>> pairs;
        StructuredBuffer<Optional<float3>> options;
        uniform DescriptorHandle<StructuredBuffer<float>> list;
        RWStructuredBuffer<float> results;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void run()
        {
            results[0] = pairs[1]._0 + float(pairs[1]._1) + options[1].value.y + list[1];
        }
        "#,
    );
    let mut table = ResourceTable::new(&device)?;
    let list = table.add_buffer(&buffer(&device, &[0.0_f32, 1000.0]))?;
    let results = Buffer::<f32>::zeroed(&device, 1)?;
    module
        .kernel("run")?
        .call()
        .resources(&table)
        .bind(
            "pairs",
            &buffer(&device, &[[0_u32; 4], [1.0_f32.to_bits(), 10, 0, 0]]),
        )
        .bind(
            "options",
            &buffer(&device, &[[0_u32; 4], [0, 100.0_f32.to_bits(), 0, 1]]),
        )
        .handle("list", list)
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [1111.0]);
    Ok(())
}

/// Reads a list through a handle of `lists`.
const READ: &str = r#"
StructuredBuffer<DescriptorHandle<StructuredBuffer<uint>>> lists;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void read() { output[0] = lists[1][1]; }
"#;

/// Writes the handles of `lists` and reads nothing through them.
const SWAP: &str = r#"
RWStructuredBuffer<DescriptorHandle<StructuredBuffer<uint>>> lists;

[shader("compute")]
[numthreads(1, 1, 1)]
void swap()
{
    let first = lists[0];
    lists[0] = lists[1];
    lists[1] = first;
}
"#;

#[test]
fn a_buffer_of_handles_that_a_kernel_could_write_is_refused_until_the_program_writes_it()
-> slango::Result<()> {
    let name =
        "a_buffer_of_handles_that_a_kernel_could_write_is_refused_until_the_program_writes_it";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let first = table.add_buffer(&buffer(&device, &[1_u32, 2]))?;
    let second = table.add_buffer(&buffer(&device, &[3_u32, 4]))?;
    let lists = buffer(&device, &[first, second]);
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    let module = load(&device, READ);
    let read = module.kernel("read")?;
    let run = || {
        read.call()
            .resources(&table)
            .bind("lists", &lists)
            .bind("output", &output)
            .dispatch([1, 1, 1])
    };
    run()?;
    assert_eq!(output.read()?, [4]);

    load(&device, SWAP)
        .kernel("swap")?
        .call()
        .bind("lists", &lists)
        .dispatch([1, 1, 1])?;
    assert_refused(
        run(),
        INVALID,
        &[
            "lists",
            "whose handles are not known",
            "write every element of that buffer with `Buffer::write`",
        ],
    );

    lists.write(&[second, first])?;
    run()?;
    assert_eq!(output.read()?, [2]);
    Ok(())
}

#[test]
fn a_kernel_with_handles_refuses_a_read_write_buffer_of_handles() -> slango::Result<()> {
    let name = "a_kernel_with_handles_refuses_a_read_write_buffer_of_handles";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
        RWStructuredBuffer<DescriptorHandle<StructuredBuffer<uint>>> lists;
        RWStructuredBuffer<uint> output;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void run() { output[0] = lists[1][1]; }
        "#,
    );
    let mut table = ResourceTable::new(&device)?;
    let list = table.add_buffer(&buffer(&device, &[1_u32, 2]))?;
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    assert_refused(
        module
            .kernel("run")?
            .call()
            .resources(&table)
            .bind("lists", &buffer(&device, &[list, list]))
            .bind("output", &output)
            .dispatch([1, 1, 1]),
        INVALID,
        &[
            "`lists`",
            "a shader can write the handles in the type",
            "which is read-write",
        ],
    );
    assert_eq!(output.read()?, [0]);
    Ok(())
}

#[test]
fn a_kernel_with_handles_refuses_an_unused_global_buffer_that_can_hide_a_handle()
-> slango::Result<()> {
    let name = "a_kernel_with_handles_refuses_an_unused_global_buffer_that_can_hide_a_handle";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        &format!(
            "StructuredBuffer<Tuple<DescriptorHandle<StructuredBuffer<uint>>, uint>> hidden;\n{TWO_KERNELS}"
        ),
    );
    let mut table = ResourceTable::new(&device)?;
    let list = table.add_buffer(&buffer(&device, &[1_u32, 2]))?;
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    assert_refused(
        module
            .kernel("through")?
            .call()
            .resources(&table)
            .handle("input", list)
            .bind("output", &output)
            .dispatch([1, 1, 1]),
        INVALID,
        &["`hidden`", "that the crate does not check"],
    );
    assert_plain_runs(&device, &module)
}
