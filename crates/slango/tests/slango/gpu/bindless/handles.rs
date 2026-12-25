//! The tests of handles as elements of buffers, as fields of structs, and as
//! parameters.

use slango::__private::{HandleElement, StructElement, StructField, StructFieldType};
use slango::{
    Buffer, BufferHandle, Device, ErrorKind, ResourceHandle, ResourceTable, TextureHandle,
};

use super::{TWO_KERNELS, assert_plain_runs, assert_refused};
use crate::common::{bindless_device, buffer, load};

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
            ty: StructFieldType::Handle("DescriptorHandle<StructuredBuffer<float>>"),
        },
        StructField {
            name: "extra",
            offset: 12,
            ty: StructFieldType::Handle("DescriptorHandle<StructuredBuffer<uint4>>"),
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
