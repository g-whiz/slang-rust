use std::error::Error as StdError;

use slang_compiler::Diagnostics;

use crate::error::{Error, ErrorKind};

/// The call of slang-rhi whose error [`from_rhi`] maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Call {
    /// The creation of the device of slang-rhi.
    NewDevice,
    /// The creation of a data type of slang-rhi, which checks host data of the
    /// program.
    HostData,
    /// Any other call.
    Other,
}

/// Returns the messages of Slang that `error` holds, itself or in the error of
/// Slang that caused it.
fn messages(error: &slang_rhi::Error) -> Diagnostics {
    let own = error.diagnostics();
    if !own.is_empty() {
        return own.clone();
    }
    error
        .source()
        .and_then(|cause| cause.downcast_ref::<slang_compiler::Error>())
        .map_or_default(|cause| cause.diagnostics().clone())
}

/// Returns the error of `operation` for an error of slang-rhi from `call`,
/// with the text of the error of slang-rhi and the messages of Slang when it
/// holds any, and otherwise with that error as its source.
///
/// A failure to create the device is [`ErrorKind::NoAdapter`] when slang-rhi
/// finds no device, [`ErrorKind::InvalidArgument`] when slang-rhi refuses
/// an option, such as a directory of the OptiX headers for a device type
/// other than CUDA, and [`ErrorKind::DeviceRequest`] otherwise. A failure of
/// Slang, or to compile for the device, is [`ErrorKind::Compile`], what
/// slang-rhi or the device does not support is [`ErrorKind::Unsupported`],
/// host data that a data type of slang-rhi refuses is
/// [`ErrorKind::InvalidArgument`], and every other failure is
/// [`ErrorKind::Backend`], because the crate checks every other argument
/// before it calls slang-rhi.
pub(super) fn from_rhi(operation: &'static str, call: Call, error: slang_rhi::Error) -> Error {
    let kind = match (call, error.kind()) {
        (Call::NewDevice, slang_rhi::ErrorKind::NoDevice) => ErrorKind::NoAdapter,
        (Call::NewDevice | Call::HostData, slang_rhi::ErrorKind::InvalidArgument) => {
            ErrorKind::InvalidArgument
        }
        (Call::NewDevice, _) => ErrorKind::DeviceRequest,
        (
            Call::HostData | Call::Other,
            slang_rhi::ErrorKind::Compile | slang_rhi::ErrorKind::Slang,
        ) => ErrorKind::Compile,
        (Call::HostData | Call::Other, slang_rhi::ErrorKind::Unsupported) => ErrorKind::Unsupported,
        (Call::HostData | Call::Other, _) => ErrorKind::Backend,
    };
    let failure = Error::new(kind, operation);
    let messages = messages(&error);
    if messages.is_empty() {
        failure.with_source(error)
    } else {
        failure.with_messages(&error.to_string(), messages)
    }
}

#[cfg(test)]
mod tests;
