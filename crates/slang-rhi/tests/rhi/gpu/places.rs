//! The tests of the place at which a shader object binds a resource.
//!
//! The CPU and CUDA devices keep the address of a resource in the uniform
//! data of an object, so a wrong place there overwrites other values. Their
//! tests call the checks of this module, so no kernel names its entry point
//! `main`, which slang-rhi does not find on those devices.

use slang_rhi::Device;
#[cfg(any(feature = "cpu", feature = "cuda"))]
use slang_rhi::{ErrorKind, ShaderOffset};

use crate::common::{float_buffer, open, options, pipeline_entry, read, run};

const ARRAYS: &str = r#"
RWStructuredBuffer<float> table[3];

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    table[0][0] += 10.0;
    table[1][0] += 20.0;
    table[2][0] += 30.0;
}
"#;

/// Checks that a kernel finds each buffer of an array at the element at which
/// the program bound it.
pub(super) fn check_array_elements(device: &Device) {
    let pipeline = pipeline_entry(device, "arrays", ARRAYS, "computeMain");
    let buffers = [0.0, 1.0, 2.0].map(|value| float_buffer(device, &[value]));
    run(device, &pipeline, [1, 1, 1], |root| {
        let table = root.offset_of("table")?;
        for (index, buffer) in (0..).zip(&buffers) {
            root.set_buffer(table.with_binding_array_index(index), buffer)?;
        }
        Ok(())
    });
    assert_eq!(
        buffers.map(|buffer| read(device, &buffer)),
        [[10.0], [21.0], [32.0]]
    );
}

/// A kernel whose uniform data holds a pointer, a buffer, and arrays of
/// arrays of structures with one buffer each.
#[cfg(any(feature = "cpu", feature = "cuda"))]
const SMALL: &str = r#"
struct Item { float2 gain; RWStructuredBuffer<float> output; };
uniform float* source;
RWStructuredBuffer<float> values;
uniform Item items[2][2];

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = source[0] + 1.0;
    items[0][0].output[0] = items[0][0].gain.x + 2.0;
    items[0][1].output[0] = items[0][1].gain.x + 3.0;
    items[1][0].output[0] = items[1][0].gain.x + 4.0;
    items[1][1].output[0] = items[1][1].gain.x + 5.0;
}
"#;

/// Returns the offset of the parameter `values` of a kernel that declares
/// `padding` before it.
#[cfg(any(feature = "cpu", feature = "cuda"))]
fn foreign_offset(device: &Device, name: &str, padding: &str) -> ShaderOffset {
    let source = format!(
        r#"
{padding}
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID) {{ values[0] = 1.0; }}
"#
    );
    let pipeline = pipeline_entry(device, name, &source, "computeMain");
    let values = float_buffer(device, &[0.0]);
    let mut found = None;
    run(device, &pipeline, [0, 1, 1], |root| {
        let values_offset = root.offset_of("values")?;
        found = Some(values_offset);
        root.set_buffer(values_offset, &values)
    });
    found.expect("values")
}

/// Checks that an offset from another program, whose place lies past the
/// uniform data of the object or over a pointer, binds a buffer only at the
/// place of the resource in the object, and that the other setters refuse a
/// place past the uniform data.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(super) fn check_foreign_offsets(device: &Device) {
    let pipeline = pipeline_entry(device, "small", SMALL, "computeMain");
    let past = foreign_offset(device, "past", "uniform float4 padding[1024];");
    let over = foreign_offset(device, "over", "");
    assert_eq!((past.uniform_offset(), over.uniform_offset()), (16_384, 0));
    for foreign in [past, over] {
        let source = float_buffer(device, &[4.0]);
        let values = float_buffer(device, &[0.0]);
        let outputs = [0.0; 4].map(|value| float_buffer(device, &[value]));
        run(device, &pipeline, [1, 1, 1], |root| {
            let pointer = root.offset_of("source")?;
            assert_eq!(pointer.uniform_offset(), 0);
            root.set_buffer_address(pointer, &source, 0)?;
            root.set_buffer(foreign, &values)?;
            let items = root.offset_of("items")?;
            for (index, output) in (0..).zip(&outputs) {
                root.set_buffer(items.with_binding_array_index(index), output)?;
            }
            for refused in [
                root.set_data(past, &[0; 8]),
                root.set_buffer_address(past, &source, 0),
            ] {
                let error = refused.expect_err("the object has fewer bytes");
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            }
            Ok(())
        });
        assert_eq!(read(device, &values), [5.0], "{foreign:?}");
        assert_eq!(
            outputs.map(|output| read(device, &output)),
            [[2.0], [3.0], [4.0], [5.0]]
        );
    }
}

#[test]
fn a_kernel_finds_each_buffer_of_an_array_at_its_element() {
    let (options, messages) = options(true);
    check_array_elements(&open(&options));
    assert_eq!(messages.errors(), []);
}
