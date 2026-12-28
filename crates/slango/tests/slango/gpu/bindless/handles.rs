//! The tests of handles as elements of buffers, as fields of structs, and as
//! parameters.

use slango::__private::{
    HandleElement, HandleFieldType, StructElement, StructField, StructFieldType,
};
use slango::{
    Buffer, BufferHandle, ColourFormat, Device, ErrorKind, LinkOptions, LinkSession,
    RenderPipelineOptions, ResourceHandle, ResourceTable, Texture, TextureFormat, TextureHandle,
};

use super::super::link::{link, source};
use super::{TWO_KERNELS, assert_plain_runs, assert_refused};
use crate::common::{
    BLUE, BLUE_PIXEL, bindless_device, buffer, left_out_parameters, load, read, render_pipeline,
    texture, without_parameter,
};

/// A structure whose handles lie at the offsets 4 and 12, which are no
/// multiples of 8.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Record {
    count: u32,
    values: BufferHandle<f32>,
    extra: BufferHandle<[u32; 4]>,
    scale: f32,
}

impl StructElement for Record {
    const SLANG_NAME: &'static str = "Record";
    const STRIDE: usize = 24;
    const FIELDS: &'static [StructField] = &[
        StructField {
            name: "count",
            offset: 0,
            ty: StructFieldType::Plain("uint"),
        },
        StructField {
            name: "values",
            offset: 4,
            ty: StructFieldType::Handle(
                "DescriptorHandle<StructuredBuffer<float>>",
                HandleFieldType::of::<BufferHandle<f32>>(),
            ),
        },
        StructField {
            name: "extra",
            offset: 12,
            ty: StructFieldType::Handle(
                "DescriptorHandle<StructuredBuffer<uint4>>",
                HandleFieldType::of::<BufferHandle<[u32; 4]>>(),
            ),
        },
        StructField {
            name: "scale",
            offset: 20,
            ty: StructFieldType::Plain("float"),
        },
    ];

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&self.values.to_bytes());
        out.extend_from_slice(&self.extra.to_bytes());
        out.extend_from_slice(&self.scale.to_le_bytes());
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self {
            count: u32::from_le_bytes(bytes.get(0..4)?.try_into().ok()?),
            values: BufferHandle::from_bytes(bytes.get(4..12)?.try_into().ok()?),
            extra: BufferHandle::from_bytes(bytes.get(12..20)?.try_into().ok()?),
            scale: f32::from_le_bytes(bytes.get(20..24)?.try_into().ok()?),
        })
    }

    fn handles(&self, base: usize, out: &mut Vec<(usize, ResourceHandle)>) {
        out.push((base + 4, self.values.into()));
        out.push((base + 12, self.extra.into()));
    }
}

const RECORDS: &str = r#"
struct Record
{
    uint count;
    DescriptorHandle<StructuredBuffer<float>> values;
    DescriptorHandle<StructuredBuffer<uint4>> extra;
    float scale;
};

StructuredBuffer<Record> records;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void sum(uint3 id : SV_DispatchThreadID)
{
    Record record = records[id.x];
    float sum = 0.0;
    for (uint i = 0; i < record.count; ++i)
        sum += nonuniform(record.values)[i];
    output[id.x] = sum * record.scale + nonuniform(record.extra)[1].y;
}
"#;

/// Adds the lists of the records to `table` and returns the records.
fn records(device: &Device, table: &mut ResourceTable) -> slango::Result<[Record; 2]> {
    let extra = table.add_buffer(&Buffer::from_slice(
        device,
        &[[1_u32, 2, 0, 0], [3, 100, 0, 0]],
    )?)?;
    let mut record = |values: &[f32], count, scale| -> slango::Result<Record> {
        Ok(Record {
            count,
            values: table.add_buffer(&Buffer::from_slice(device, values)?)?,
            extra,
            scale,
        })
    };
    Ok([
        record(&[1.0, 2.0], 2, 2.0)?,
        record(&[4.0, 5.0, 6.0], 3, 10.0)?,
    ])
}

fn sum(
    module: &slango::Module,
    tables: &[&ResourceTable],
    records: &Buffer<Record>,
) -> slango::Result<Vec<f32>> {
    let output = Buffer::<f32>::zeroed(records.device(), records.len())?;
    let kernel = module.kernel("sum")?;
    let mut call = kernel.call();
    for table in tables {
        call.resources(table);
    }
    call.bind("records", records)
        .bind("output", &output)
        .dispatch([2, 1, 1])?;
    output.read()
}

#[test]
fn a_struct_holds_handles_at_offsets_that_are_no_multiples_of_8() -> slango::Result<()> {
    let name = "a_struct_holds_handles_at_offsets_that_are_no_multiples_of_8";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, RECORDS);
    let mut table = ResourceTable::new(&device)?;
    let records = Buffer::from_slice(&device, &records(&device, &mut table)?)?;
    assert_eq!(sum(&module, &[&table], &records)?, [106.0, 250.0]);
    Ok(())
}

#[test]
fn a_write_of_every_element_replaces_the_tables_that_a_buffer_needs() -> slango::Result<()> {
    let name = "a_write_of_every_element_replaces_the_tables_that_a_buffer_needs";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, RECORDS);
    let mut first = ResourceTable::new(&device)?;
    let mut second = ResourceTable::new(&device)?;
    let buffer = Buffer::from_slice(&device, &records(&device, &mut first)?)?;
    assert_eq!(sum(&module, &[&first], &buffer)?, [106.0, 250.0]);
    let mut replaced = records(&device, &mut second)?;
    replaced[0].scale = 1.0;
    buffer.write(&replaced)?;
    assert_eq!(sum(&module, &[&second], &buffer)?, [103.0, 250.0]);
    assert_refused(
        sum(&module, &[&first], &buffer),
        ErrorKind::InvalidArgument,
        &[],
    );
    drop(first);
    assert_eq!(sum(&module, &[&second], &buffer)?, [103.0, 250.0]);
    Ok(())
}

#[test]
fn one_call_takes_handles_of_several_tables() -> slango::Result<()> {
    let name = "one_call_takes_handles_of_several_tables";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, RECORDS);
    let mut first = ResourceTable::new(&device)?;
    let mut second = ResourceTable::new(&device)?;
    let [a, _] = records(&device, &mut first)?;
    let [_, b] = records(&device, &mut second)?;
    let buffer = Buffer::from_slice(&device, &[a, b])?;
    assert_eq!(
        sum(&module, &[&first, &second, &first], &buffer)?,
        [106.0, 250.0]
    );
    for table in [&first, &second] {
        assert_refused(
            sum(&module, &[table], &buffer),
            ErrorKind::InvalidArgument,
            &[],
        );
    }
    Ok(())
}

#[test]
fn a_buffer_whose_handles_no_attached_table_issued_is_refused() -> slango::Result<()> {
    let name = "a_buffer_whose_handles_no_attached_table_issued_is_refused";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, RECORDS);
    let other = ResourceTable::new(&device)?;
    let dropped = {
        let mut table = ResourceTable::new(&device)?;
        Buffer::from_slice(&device, &records(&device, &mut table)?)?
    };
    let zeroed = Buffer::<Record>::zeroed(&device, 2)?;
    for buffer in [&dropped, &zeroed] {
        assert_refused(
            sum(&module, &[&other], buffer),
            ErrorKind::InvalidArgument,
            &["the call of the kernel `sum`"],
        );
    }
    assert_refused(
        sum(&module, &[], &dropped),
        ErrorKind::InvalidArgument,
        &["has no resource table"],
    );
    Ok(())
}

const NESTED: &str = r#"
uniform DescriptorHandle<StructuredBuffer<DescriptorHandle<StructuredBuffer<uint>>>> lists;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void nested(uint3 id : SV_DispatchThreadID)
{
    output[id.x] = nonuniform((*lists)[id.x])[1];
}
"#;

#[test]
fn the_handles_of_a_buffer_that_only_a_handle_names_are_checked_too() -> slango::Result<()> {
    let name = "the_handles_of_a_buffer_that_only_a_handle_names_are_checked_too";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, NESTED);
    let kernel = module.kernel("nested")?;
    let run = |table: &ResourceTable, lists: BufferHandle<BufferHandle<u32>>| {
        let output = Buffer::<u32>::zeroed(&device, 2)?;
        kernel
            .call()
            .resources(table)
            .handle("lists", lists)
            .bind("output", &output)
            .dispatch([2, 1, 1])?;
        output.read()
    };
    let mut table = ResourceTable::new(&device)?;
    let first = table.add_buffer(&buffer(&device, &[1_u32, 2]))?;
    let second = table.add_buffer(&buffer(&device, &[3_u32, 4]))?;
    let lists = table.add_buffer(&buffer(&device, &[first, second]))?;
    assert_eq!(run(&table, lists)?, [2, 4]);

    let mut other = ResourceTable::new(&device)?;
    let foreign = other.add_buffer(&buffer(&device, &[first, second]))?;
    assert_refused(run(&other, foreign), ErrorKind::InvalidArgument, &[]);
    let zeroed = table.add_buffer(&Buffer::<BufferHandle<u32>>::zeroed(&device, 2)?)?;
    assert_refused(run(&table, zeroed), ErrorKind::InvalidArgument, &[]);
    Ok(())
}

#[test]
fn a_handle_that_was_read_back_names_no_table() -> slango::Result<()> {
    let name = "a_handle_that_was_read_back_names_no_table";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let handle = table.add_buffer(&buffer(&device, &[1_u32, 2]))?;
    let handles = buffer(&device, &[handle]);
    let read = handles.read()?;
    assert_ne!(read, [handle]);
    assert_eq!(read[0].to_bytes(), handle.to_bytes());
    let part = "read back from a buffer";
    assert_refused(
        Buffer::from_slice(&device, &read),
        ErrorKind::InvalidArgument,
        &["the element 0", part],
    );
    assert_refused(handles.write(&read), ErrorKind::InvalidArgument, &[part]);
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    let module = load(&device, TWO_KERNELS);
    let kernel = module.kernel("through")?;
    let mut call = kernel.call();
    call.resources(&table)
        .bind("output", &output)
        .handle("input", read[0]);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`input`", part],
    );
    call.handle("input", handle).dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [2]);
    Ok(())
}

#[test]
fn a_kernel_that_ignores_a_handle_runs_without_a_table() -> slango::Result<()> {
    let name = "a_kernel_that_ignores_a_handle_runs_without_a_table";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    assert_plain_runs(&device, &load(&device, TWO_KERNELS))
}

const LOOKALIKES: &str = r#"
namespace mine { struct DescriptorHandle { uint2 value; }; }
struct Entry { uint2 plain; mine::DescriptorHandle own; };

StructuredBuffer<uint4> pairs;
uniform Entry entry;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void add() { output[0] = pairs[1].x + pairs[1].y + entry.plain.y + entry.own.value.x; }
"#;

#[test]
fn a_plain_uint2_and_a_structure_of_the_name_of_a_handle_stay_plain_values() -> slango::Result<()> {
    let name = "a_plain_uint2_and_a_structure_of_the_name_of_a_handle_stay_plain_values";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    load(&device, LOOKALIKES)
        .kernel("add")?
        .call()
        .bind("pairs", &buffer(&device, &[[0_u32; 4], [1, 10, 0, 0]]))
        .set("entry.plain", [0_u32, 100])
        .set("entry.own.value", [1000_u32, 0])
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [1111]);
    Ok(())
}

/// A generic structure with the name of a handle, which inherits a handle of a
/// buffer that the shader can write.
const HEIR: &str = r#"
typealias Written = DescriptorHandle<RWStructuredBuffer<float>>;
namespace mine
{
    public struct Base { public Written list; };
    public struct DescriptorHandle<T> : Base {};
}

StructuredBuffer<mine.DescriptorHandle<StructuredBuffer<float>>> entries;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    entries[0].list[0] = 5;
    results[0] = entries[0].list[0];
}
"#;

#[test]
fn a_structure_of_the_name_of_a_handle_takes_no_handle_of_its_type_argument() -> slango::Result<()>
{
    let name = "a_structure_of_the_name_of_a_handle_takes_no_handle_of_its_type_argument";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let numbers = buffer(&device, &[1.0_f32, 2.0]);
    let handle = table.add_buffer(&numbers)?;
    let results = Buffer::<f32>::zeroed(&device, 1)?;
    assert_refused(
        load(&device, HEIR)
            .kernel("run")?
            .call()
            .resources(&table)
            .bind("entries", &buffer(&device, &[handle]))
            .bind("results", &results)
            .dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`entries`", "DescriptorHandle", "BufferHandle<f32>"],
    );
    assert_eq!(numbers.read()?, [1.0, 2.0]);
    Ok(())
}

#[test]
fn an_empty_structure_of_the_name_of_a_handle_is_no_handle_of_a_module() -> slango::Result<()> {
    let name = "an_empty_structure_of_the_name_of_a_handle_is_no_handle_of_a_module";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
        namespace mine { public struct DescriptorHandle<T> {}; }
        uniform mine.DescriptorHandle<float> empty;
        RWStructuredBuffer<float> results;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void run() { results[0] = 7; }
        "#,
    );
    let results = Buffer::<f32>::zeroed(&device, 1)?;
    module
        .kernel("run")?
        .call()
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [7.0]);
    Ok(())
}

#[test]
fn elements_of_other_types_than_the_declared_handles_are_refused() -> slango::Result<()> {
    let name = "elements_of_other_types_than_the_declared_handles_are_refused";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
            struct Two { DescriptorHandle<Texture2D> a; DescriptorHandle<Texture2D> b; };
            StructuredBuffer<Two> pairs;
            StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>> lists;
            RWStructuredBuffer<float> output;

            [shader("compute")]
            [numthreads(1, 1, 1)]
            void both()
            {
                output[0] = pairs[0].a.Load(int3(0)).x + pairs[0].b.Load(int3(0)).x + (*lists[0])[0];
            }
        "#,
    );
    let kernel = module.kernel("both")?;
    let table = ResourceTable::new(&device)?;
    let numbers = buffer(&device, &[[0_u32; 4]]);
    let mut call = kernel.call();
    call.resources(&table).bind("pairs", &numbers);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`pairs`", "`Two`"],
    );
    let textures = Buffer::<TextureHandle>::zeroed(&device, 1)?;
    let integers = Buffer::<BufferHandle<u32>>::zeroed(&device, 1)?;
    let vectors = buffer(&device, &[[0_u32; 4]]);
    let expected = "DescriptorHandle<StructuredBuffer<float>>";
    let mut call = kernel.call();
    call.resources(&table).bind("lists", &textures);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`lists`", expected],
    );
    call.bind("lists", &integers);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`lists`", expected],
    );
    call.bind("lists", &vectors);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`lists`", "elements of 8 bytes"],
    );
    Ok(())
}

#[test]
fn a_kernel_with_handles_reads_elements_of_a_type_that_the_link_gives() -> slango::Result<()> {
    let name = "a_kernel_with_handles_reads_elements_of_a_type_that_the_link_gives";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(
        &device,
        r#"
        interface IShape { uint area(); };
        struct Square : IShape { uint side; uint area() { return side * side; } };
        extern struct Given : IShape = Square;

        StructuredBuffer<Given> shapes;
        uniform DescriptorHandle<StructuredBuffer<uint>> list;
        RWStructuredBuffer<uint> output;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void run() { output[0] = shapes[1].area() + list[1]; }
        "#,
    );
    let mut table = ResourceTable::new(&device)?;
    let list = table.add_buffer(&buffer(&device, &[1_u32, 100]))?;
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    module
        .kernel("run")?
        .call()
        .resources(&table)
        .bind("shapes", &buffer(&device, &[2_u32, 3]))
        .handle("list", list)
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [109]);
    Ok(())
}

#[test]
fn a_kernel_loads_whose_buffers_lead_to_many_others_through_two_handles_each() {
    let name = "a_kernel_loads_whose_buffers_lead_to_many_others_through_two_handles_each";
    let Some(device) = bindless_device(name) else {
        return;
    };
    let levels = (0..24).rev().fold(
        "struct Level24 { float v; };\n".to_owned(),
        |text, level| {
            let next = format!("DescriptorHandle<StructuredBuffer<Level{}>>", level + 1);
            text + &format!("struct Level{level} {{ {next} a; {next} b; float v; }};\n")
        },
    );
    let growing = |a: &str, b: &str| {
        format!(
            "struct Pair<T, U> {{ int a; }};\nstruct Node<T> {{ DescriptorHandle<StructuredBuffer<Node<{a}>>> a; DescriptorHandle<StructuredBuffer<Node<{b}>>> b; float v; }};\n"
        )
    };
    let mut modules = vec![(levels, "Level0")];
    if cfg!(target_os = "windows") {
        println!(
            "skipped: the kernels whose structure leads to itself through a handle, because Slang generates no HLSL for them"
        );
    } else {
        modules.push((growing("Pair<T, int>", "Pair<T, float>"), "Node<float>"));
        modules.push((growing("Pair<T, T>", "Pair<T, T>"), "Node<float>"));
    }
    for (declarations, element) in modules {
        let source = format!(
            "{declarations}StructuredBuffer<{element}> nodes;\nRWStructuredBuffer<float> results;\n[shader(\"compute\")] [numthreads(1, 1, 1)] void run() {{ results[0] = nodes[0].v; }}\n"
        );
        let module = load(&device, &source);
        assert_eq!(module.kernel("run").expect("the kernel").name(), "run");
    }
}

/// The kernel `global` reads a global handle, and the kernel `own` reads one of
/// its own at the same path.
const SAME_PATH: &str = r#"
struct Block { DescriptorHandle<StructuredBuffer<uint>> input; uint add; };

ConstantBuffer<Block> block;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void global() { output[0] = (*block.input)[0] + block.add; }

[shader("compute")]
[numthreads(1, 1, 1)]
void own(uniform ConstantBuffer<Block> block) { output[0] = (*block.input)[1] + block.add; }
"#;

/// Runs each kernel of [`SAME_PATH`] in `module` alone and in a batch.
fn assert_each_kernel_reads_its_own_handle(
    device: &Device,
    module: &slango::Module,
) -> slango::Result<()> {
    let mut table = ResourceTable::new(device)?;
    let input = table.add_buffer(&buffer(device, &[4_u32, 5]))?;
    for (kernel, expected) in [("global", 14), ("own", 15)] {
        let kernel = module.kernel(kernel)?;
        let outputs = [
            Buffer::<u32>::zeroed(device, 1)?,
            Buffer::<u32>::zeroed(device, 1)?,
        ];
        let mut call = kernel.call();
        call.resources(&table)
            .handle("block.input", input)
            .set("block.add", 10_u32);
        call.bind("output", &outputs[0]).dispatch([1, 1, 1])?;
        let mut batch = device.batch()?;
        call.bind("output", &outputs[1])
            .record(&mut batch, [1, 1, 1])?;
        batch.submit()?;
        for output in &outputs {
            assert_eq!(output.read()?, [expected], "{}", kernel.name());
        }
    }
    Ok(())
}

#[test]
fn a_handle_at_the_path_of_an_unused_one_reaches_the_shader() -> slango::Result<()> {
    let name = "a_handle_at_the_path_of_an_unused_one_reaches_the_shader";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    assert_each_kernel_reads_its_own_handle(&device, &load(&device, SAME_PATH))
}

#[test]
fn a_handle_at_the_path_of_an_unused_one_reaches_a_linked_kernel() -> slango::Result<()> {
    let name = "a_handle_at_the_path_of_an_unused_one_reaches_a_linked_kernel";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let session = LinkSession::new(&device)?;
    let module = source(&session, "same_path", SAME_PATH);
    let linked = link(&session, &[&module], &LinkOptions::new());
    assert_each_kernel_reads_its_own_handle(&device, &linked)
}

/// Draws with a colour behind a handle of the fragment entry point, whose path
/// is that of a global handle of the type `UNUSED`.
const SAME_PATH_DRAW: &str = r#"
struct Global { UNUSED colours; };
struct Block { DescriptorHandle<StructuredBuffer<float4>> colours; };

ConstantBuffer<Global> block;

[shader("vertex")]
float4 vsMain(float3 position : POSITION) : SV_Position { return float4(position, 1.0); }

[shader("fragment")]
float4 fsMain(uniform ConstantBuffer<Block> block) : SV_Target { return (*block.colours)[1]; }
"#;

#[test]
fn a_handle_at_the_path_of_an_unused_one_reaches_a_draw() -> slango::Result<()> {
    let name = "a_handle_at_the_path_of_an_unused_one_reaches_a_draw";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let corners = [[-1.0_f32, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]];
    let corners = buffer(&device, &corners);
    let mut table = ResourceTable::new(&device)?;
    let colours = table.add_buffer(&buffer(&device, &[[1.0_f32, 0.0, 0.0, 1.0], BLUE]))?;
    let draw = |unused| -> slango::Result<_> {
        let source = SAME_PATH_DRAW.replace("UNUSED", unused);
        let pipeline = render_pipeline(&device, &source, &RenderPipelineOptions::default());
        let target = texture(&device, [2, 2], TextureFormat::Rgba8Unorm);
        pipeline
            .draw()
            .resources(&table)
            .handle("block.colours", colours)
            .vertex("position", &corners)
            .target(&target)
            .submit(3)?;
        Ok(read(&target))
    };
    let drawn = draw("DescriptorHandle<StructuredBuffer<float4>>")?;
    assert_eq!(drawn, [BLUE_PIXEL; 4]);
    assert_refused(
        draw("DescriptorHandle<Texture2D>"),
        ErrorKind::InvalidArgument,
        &["`block.colours`", "`DescriptorHandle<Texture2D>`", "rename"],
    );
    Ok(())
}

/// Two kernels of one module whose parameters at one path have different types,
/// of which the global one is a handle.
const OTHER_TYPE: &str = r#"
uniform DescriptorHandle<Texture2D> input;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void global() { output[0] = (*input).Load(int3(0, 0, 0)).x; }

[shader("compute")]
[numthreads(1, 1, 1)]
void own(uniform DescriptorHandle<StructuredBuffer<float>> input) { output[0] = (*input)[1]; }

[shader("compute")]
[numthreads(1, 1, 1)]
void plain(uniform float input, uniform DescriptorHandle<StructuredBuffer<float>> values)
{
    output[0] = (*values)[1] * input;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void bound(StructuredBuffer<float> input, uniform DescriptorHandle<StructuredBuffer<float>> values)
{
    output[0] = (*values)[1] * input[0];
}
"#;

#[test]
fn a_handle_at_the_path_of_an_unused_one_of_another_type_is_refused() -> slango::Result<()> {
    let name = "a_handle_at_the_path_of_an_unused_one_of_another_type_is_refused";
    let Some(device) = bindless_device(name) else {
        return Ok(());
    };
    let module = load(&device, OTHER_TYPE);
    let output = Buffer::<f32>::zeroed(&device, 1)?;
    let bytes = buffer(&device, &[4.0_f32, 5.0]);
    let pixel = Texture::from_pixels(&device, [1, 1], ColourFormat::Rgba8Unorm, &[[255; 4]])?;
    let mut table = ResourceTable::new(&device)?;
    let values = table.add_buffer(&bytes)?;
    let image = table.add_texture(&pixel)?;
    let parts = ["`input`", "`DescriptorHandle<Texture2D>`", "rename"];
    let kernel = module.kernel("own")?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("input", values)
        .bind("output", &output);
    assert_refused(call.dispatch([1, 1, 1]), ErrorKind::InvalidArgument, &parts);
    call.handle("input", image);
    assert_refused(
        call.dispatch([1, 1, 1]),
        ErrorKind::InvalidArgument,
        &["the Slang type `DescriptorHandle<StructuredBuffer<float>>`"],
    );
    let kernel = module.kernel("plain")?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("values", values)
        .set("input", 2.0_f32)
        .bind("output", &output);
    assert_refused(call.dispatch([1, 1, 1]), ErrorKind::InvalidArgument, &parts);
    let kernel = module.kernel("bound")?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("values", values)
        .bind("input", &bytes)
        .bind("output", &output);
    assert_refused(call.dispatch([1, 1, 1]), ErrorKind::InvalidArgument, &parts);
    let kernel = module.kernel("global")?;
    let mut call = kernel.call();
    call.resources(&table)
        .handle("input", image)
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [1.0]);
    Ok(())
}

/// A kernel that reads buffers through handles that a structure inherits from the
/// base of its base, in a constant buffer and in a plain structure.
const INHERITED: &str = r#"
struct Base { uint first; DescriptorHandle<StructuredBuffer<uint>> input; };
struct Middle : Base { uint add; };
struct Derived : Middle { DescriptorHandle<StructuredBuffer<uint>> factors; };

ConstantBuffer<Derived> constants;
uniform Derived whole;
RWStructuredBuffer<uint> output;

uint sum(Derived item) { return item.input[item.first] + item.factors[0] * item.add; }

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    output[0] = sum(constants);
    output[1] = sum(whole);
}
"#;

#[test]
fn inherited_handles_reach_the_shader() -> slango::Result<()> {
    let Some(device) = bindless_device("inherited_handles_reach_the_shader") else {
        return Ok(());
    };
    let mut table = ResourceTable::new(&device)?;
    let inherited = table.add_buffer(&buffer(&device, &[4_u32, 5]))?;
    let own = table.add_buffer(&buffer(&device, &[7_u32]))?;
    for &left_out in left_out_parameters() {
        let output = Buffer::<u32>::zeroed(&device, 2)?;
        let module = load(&device, &without_parameter(INHERITED, left_out));
        let kernel = module.kernel("run")?;
        let mut call = kernel.call();
        let mut expected = [75, 704];
        let items = [("constants", 1_u32, 10_u32), ("whole", 0, 100)];
        for ((item, first, add), sum) in items.into_iter().zip(&mut expected) {
            if left_out == Some(item) {
                *sum = 0;
                continue;
            }
            call.set(format!("{item}.$base.$base.first"), first)
                .handle(format!("{item}.$base.$base.input"), inherited)
                .set(format!("{item}.$base.add"), add)
                .handle(format!("{item}.factors"), own);
        }
        call.resources(&table)
            .bind("output", &output)
            .dispatch([1, 1, 1])?;
        assert_eq!(output.read()?, expected, "without {left_out:?}");
    }
    Ok(())
}
