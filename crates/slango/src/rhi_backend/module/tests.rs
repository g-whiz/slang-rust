use std::io;

use super::{neural_for, pipeline_rejection};
use crate::error::{Error, ErrorKind};
use crate::layout::UsageSource;
use crate::module::Origin;

mod ffi;

#[test]
fn only_a_module_of_the_program_gets_the_neural_module_of_the_device() {
    assert_eq!(neural_for(Origin::Program, Some("neural")), Some("neural"));
    assert_eq!(neural_for(Origin::Program, None::<&str>), None);
    assert_eq!(neural_for(Origin::Crate, Some("neural")), None);
}

/// Returns the failure of the kind `kind` to create the pipeline of the kernel
/// `run`, which slang-rhi explains by its own error.
fn failed(kind: ErrorKind) -> Error {
    Error::new(kind, "load a Slang module")
        .with_source(io::Error::other("its types nest too deep"))
        .with_detail("slang-rhi cannot create the pipeline of the kernel `run`".to_owned())
}

#[test]
fn only_a_refusal_on_a_device_with_addresses_rejects_one_kernel() {
    let stores_addresses = UsageSource::AllUsedWithoutStored;
    let refused = pipeline_rejection(stores_addresses, failed(ErrorKind::Unsupported), "run");
    let rejection = refused.expect("the refusal rejects the kernel");
    assert_eq!(rejection.kind, ErrorKind::Unsupported);
    assert_eq!(
        rejection.detail,
        "slang-rhi cannot create the pipeline of the kernel `run`: its types nest too deep"
    );
    for (usage, kind) in [
        (stores_addresses, ErrorKind::Backend),
        (stores_addresses, ErrorKind::Compile),
        (UsageSource::Metadata, ErrorKind::Unsupported),
    ] {
        let error = pipeline_rejection(usage, failed(kind), "run").expect_err("the load fails");
        assert_eq!(error.kind(), kind);
    }
}
