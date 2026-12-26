//! The tests of debug groups and markers, which check that the commands inside
//! a group run and that slang-rhi reports no message for them.
//!
//! The test of the CPU device calls [`check_debug_groups`]. The kernel does
//! not name its entry point `main`, which slang-rhi does not find on the CPU.

use slang_rhi::{Device, ErrorKind, Operation};

#[cfg(feature = "cuda")]
use crate::common::cuda_device;
use crate::common::{float_buffer, open, options, pipeline_entry, read, record_run, set_buffer};

/// A kernel that doubles each of four values.
const DOUBLE: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(4, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = values[thread.x] * 2.0;
}
"#;

const RED: [f32; 3] = [1.0, 0.0, 0.0];

/// Records a dispatch in two nested groups with a marker, of which `finish`
/// ends the outer one, after refused calls that leave the groups as they are,
/// and checks the values.
pub(super) fn check_debug_groups(device: &Device) {
    let pipeline = pipeline_entry(device, "double", DOUBLE, "computeMain");
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    for (error, operation) in [
        (encoder.pop_debug_group(), Operation::PopDebugGroup),
        (
            encoder.push_debug_group("a\0b", RED),
            Operation::PushDebugGroup,
        ),
        (
            encoder.insert_debug_marker("marker", [0.0, 0.0, 1.5]),
            Operation::InsertDebugMarker,
        ),
        (encoder.pop_debug_group(), Operation::PopDebugGroup),
    ] {
        let error = error.expect_err("the call is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
    }
    encoder
        .push_debug_group("outer", RED)
        .expect("the group begins");
    encoder
        .push_debug_group("inner", [0.0, 1.0, 0.0])
        .expect("the group begins");
    record_run(&mut encoder, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)
    });
    encoder
        .insert_debug_marker("doubled", [1.0; 3])
        .expect("the marker is recorded");
    encoder.pop_debug_group().expect("the inner group ends");
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    assert_eq!(read(device, &values), [2.0, 4.0, 6.0, 8.0]);
}

#[test]
fn a_dispatch_in_debug_groups_runs_and_finish_ends_the_open_group() {
    let (options, messages) = options(true);
    check_debug_groups(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_dispatch_in_debug_groups_runs_on_a_device_with_debug_labels() {
    let (options, messages) = options(true);
    check_debug_groups(&open(&options.with_debug_labels(true)));
    assert_eq!(messages.errors(), []);
}

#[cfg(feature = "cuda")]
#[test]
fn a_dispatch_in_debug_groups_runs_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::debug::a_dispatch_in_debug_groups_runs_on_cuda")
    else {
        return;
    };
    check_debug_groups(&device);
    assert_eq!(messages.errors(), []);
}
