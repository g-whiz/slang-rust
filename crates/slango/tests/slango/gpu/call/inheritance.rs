//! The tests of parameters whose type is a structure that inherits from another
//! one.

use slango::{Buffer, Device, ErrorKind};

use super::device;
use crate::common::{kernel, left_out_parameters, without_parameter};

/// A kernel that reads every field of a structure with two levels of inheritance,
/// which has a field of the name of an inherited one, from a global parameter, a
/// constant buffer, a structure in a parameter block, and a `uniform` parameter of
/// its entry point.
const VALUES: &str = r#"
struct Base { float first; float both; };
struct Middle : Base { float2 pair; };
struct Derived : Middle { float own; float both; };
struct Holds { float before; Derived item; };

uniform Derived whole;
ConstantBuffer<Derived> constants;
ParameterBlock<Holds> block;
RWStructuredBuffer<float> results;

void put(Derived item, uint at)
{
    results[at] = item.first;
    results[at + 1] = Base(item).both;
    results[at + 2] = item.pair.x;
    results[at + 3] = item.pair.y;
    results[at + 4] = item.own;
    results[at + 5] = item.both;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void read_all(uniform Derived argument)
{
    put(whole, 0);
    put(constants, 6);
    put(block.item, 12);
    put(argument, 18);
    results[24] = block.before;
}
"#;

/// Checks that each field of a structure with two levels of inheritance reaches a
/// kernel on `device` by the path that names each base `$base`, and that a call
/// without that name is refused. One kernel runs for each of `left_out`, without
/// that parameter, or with all of them for `None`.
pub(in super::super) fn assert_inherited_fields_reach_the_kernel(
    device: &Device,
    left_out: &[Option<&str>],
) -> slango::Result<()> {
    for &left_out in left_out {
        let kernel = kernel(device, &without_parameter(VALUES, left_out), "read_all");
        let results = Buffer::<f32>::zeroed(device, 25)?;
        let mut expected: Vec<f32> = (1_u8..=25).map(f32::from).collect();
        let mut call = kernel.call();
        let items = ["whole", "constants", "block.item", "argument"];
        for (item, values) in items.into_iter().zip(expected.as_chunks_mut::<6>().0) {
            if left_out == Some(item) {
                values.fill(0.0);
                continue;
            }
            call.set(format!("{item}.$base.$base.first"), values[0])
                .set(format!("{item}.$base.$base.both"), values[1])
                .set(format!("{item}.$base.pair"), [values[2], values[3]])
                .set(format!("{item}.own"), values[4])
                .set(format!("{item}.both"), values[5]);
        }
        call.set("block.before", expected[24])
            .bind("results", &results)
            .dispatch([1, 1, 1])?;
        assert_eq!(results.read()?, expected, "without {left_out:?}");
        for path in ["whole.first", "constants.pair", "block.item.$base.first"] {
            if left_out.is_some_and(|name| path.starts_with(name)) {
                continue;
            }
            let error = kernel
                .call()
                .set(path, 1.0_f32)
                .dispatch([1, 1, 1])
                .expect_err("the path leaves out a base");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{path}: {error}");
            let words = format!("has no parameter at the path `{path}`");
            assert!(error.to_string().contains(&words), "{error}");
        }
    }
    Ok(())
}

/// A kernel whose buffers are fields of structures that inherit plain values.
const BUFFERS: &str = r#"
struct Base { float gain; };
struct Copy : Base { StructuredBuffer<float> values; RWStructuredBuffer<float> results; };

ConstantBuffer<Copy> constants;
ParameterBlock<Copy> block;

[shader("compute")]
[numthreads(1, 1, 1)]
void copy()
{
    constants.results[0] = constants.values[1] * constants.gain;
    block.results[0] = block.values[0] * block.gain;
}
"#;

/// Checks that buffers in a structure that inherits plain values are bound on
/// `device`.
pub(in super::super) fn assert_buffers_beside_inherited_fields_are_bound(
    device: &Device,
) -> slango::Result<()> {
    let values = Buffer::from_slice(device, &[1.0_f32, 2.0])?;
    let outputs = [
        Buffer::<f32>::zeroed(device, 1)?,
        Buffer::<f32>::zeroed(device, 1)?,
    ];
    let kernel = kernel(device, BUFFERS, "copy");
    let mut call = kernel.call();
    for (item, output, gain) in [
        ("constants", &outputs[0], 3.0_f32),
        ("block", &outputs[1], 5.0),
    ] {
        call.set(format!("{item}.$base.gain"), gain)
            .bind(format!("{item}.values"), &values)
            .bind(format!("{item}.results"), output);
    }
    call.dispatch([1, 1, 1])?;
    assert_eq!(outputs[0].read()?, [6.0]);
    assert_eq!(outputs[1].read()?, [5.0]);
    Ok(())
}

/// A kernel that reads a buffer that a structure inherits.
const INHERITED_BUFFER: &str = r#"
struct Source { float gain; StructuredBuffer<float> values; };
struct Copy : Source { float offset; };

ConstantBuffer<Copy> constants;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void copy() { results[0] = constants.values[1] * constants.gain + constants.offset; }
"#;

/// Checks that a load on `device` refuses a buffer that a structure inherits.
#[cfg(feature = "rhi")]
pub(in super::super) fn assert_an_inherited_buffer_is_refused_at_load(device: &Device) {
    let error = device
        .load_module_from_source("inheritance", INHERITED_BUFFER)
        .expect_err("the backend rhi cannot address the buffer");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    let words = "the parameter `constants.$base.values` of the kernel `copy` is a resource inside a structure";
    assert!(error.to_string().contains(words), "{error}");
}

/// A kernel whose pointers are fields of a structure and of the base of its base.
#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
const POINTERS: &str = r#"
struct Source { float* values; };
struct Scaled : Source { float gain; };
struct Copy : Scaled { float* results; };

uniform Copy whole;
ConstantBuffer<Copy> constants;

[shader("compute")]
[numthreads(1, 1, 1)]
void copy()
{
    whole.results[0] = whole.values[0] * whole.gain;
    constants.results[0] = constants.values[1] * constants.gain;
}
"#;

/// Checks that pointers in a structure that inherits and in the base of its base
/// take the address of a buffer on `device` by the paths that name each base
/// `$base`.
#[cfg(all(
    feature = "rhi",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
pub(in super::super) fn assert_inherited_pointers_take_an_address(
    device: &Device,
) -> slango::Result<()> {
    let values = Buffer::from_slice(device, &[1.0_f32, 2.0])?;
    let outputs = [
        Buffer::<f32>::zeroed(device, 1)?,
        Buffer::<f32>::zeroed(device, 1)?,
    ];
    let kernel = kernel(device, POINTERS, "copy");
    let mut call = kernel.call();
    for (item, output, gain) in [
        ("whole", &outputs[0], 3.0_f32),
        ("constants", &outputs[1], 5.0),
    ] {
        call.address(format!("{item}.$base.$base.values"), &values)
            .set(format!("{item}.$base.gain"), gain)
            .address(format!("{item}.results"), output);
    }
    call.dispatch([1, 1, 1])?;
    assert_eq!(outputs[0].read()?, [3.0]);
    assert_eq!(outputs[1].read()?, [10.0]);
    Ok(())
}

#[test]
fn inherited_fields_reach_the_kernel() -> slango::Result<()> {
    assert_inherited_fields_reach_the_kernel(&device(), left_out_parameters())
}

#[test]
fn buffers_beside_inherited_fields_are_bound() -> slango::Result<()> {
    assert_buffers_beside_inherited_fields_are_bound(&device())
}

#[cfg(feature = "rhi")]
#[test]
fn an_inherited_buffer_is_refused_at_load_on_rhi() {
    assert_an_inherited_buffer_is_refused_at_load(&device());
}

#[cfg(feature = "wgpu")]
#[test]
fn an_inherited_buffer_is_bound_on_wgpu() -> slango::Result<()> {
    let device = device();
    let values = Buffer::from_slice(&device, &[1.0_f32, 2.0])?;
    let results = Buffer::<f32>::zeroed(&device, 1)?;
    kernel(&device, INHERITED_BUFFER, "copy")
        .call()
        .set("constants.$base.gain", 10.0_f32)
        .bind("constants.$base.values", &values)
        .set("constants.offset", 0.5_f32)
        .bind("results", &results)
        .dispatch([1, 1, 1])?;
    assert_eq!(results.read()?, [20.5]);
    Ok(())
}

#[cfg(all(feature = "rhi", not(target_os = "windows")))]
#[test]
fn inherited_pointers_take_an_address() -> slango::Result<()> {
    assert_inherited_pointers_take_an_address(&device())
}
