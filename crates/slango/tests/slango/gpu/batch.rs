//! The tests of batches and submissions.
//!
//! The tests of the CPU and CUDA devices call
//! [`rhi::assert_commands_run_in_the_order_of_their_recording`],
//! [`rhi::assert_a_batch_keeps_the_buffers_of_its_commands`], and the
//! functions `assert_*` of the modules in [`rhi`].

#[cfg(feature = "rhi")]
pub(super) mod rhi;

#[cfg(feature = "wgpu")]
#[test]
fn the_backend_wgpu_offers_no_batch() {
    let device = crate::common::device_on(slango::AdapterSelection::Default);
    let error = device.batch().expect_err("the backend has no batches");
    assert_eq!(error.kind(), slango::ErrorKind::Unsupported);
    assert_eq!(
        error.to_string(),
        "cannot create a batch: a batch needs the feature `rhi` of slango, and this build has the feature `wgpu`"
    );
}
