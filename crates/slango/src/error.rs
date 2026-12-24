use std::error::Error as StdError;
use std::fmt;

/// The result type of every fallible operation of this crate.
///
/// # Examples
///
/// See the example of [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// The error of every fallible operation of this crate.
///
/// Every operation that can fail returns this one type. Match on
/// [`Error::kind`] to decide what to do. When another library caused the
/// failure, such as wgpu or slang-rhi, the graphics libraries on which the
/// two backends of this crate run, or `slang-compiler`, the Slang shader
/// compiler, [`source`](StdError::source) returns its error.
///
/// The text that [`Display`](fmt::Display) prints is a lowercase phrase that
/// begins with `cannot` and names the failed operation, followed by a colon
/// and a detail when there is one, such as ``cannot find a GPU adapter: no
/// adapter has a name that contains `Radeon` ``. It does not repeat the text
/// of the source error. The text is meant for people and can change between
/// versions, so code matches on the kind and not on the text.
///
/// # Examples
///
/// This example tells the user to install a driver when the machine has no
/// adapter, a GPU or a software implementation of one. It needs a GPU driver
/// at run time, so it is compiled but not run:
///
/// ```no_run
/// use slango::{Device, DeviceOptions, ErrorKind};
///
/// match Device::new(&DeviceOptions::default()) {
///     Ok(device) => println!("running on {}", device.adapter_name()),
///     Err(error) if error.kind() == ErrorKind::NoAdapter => {
///         eprintln!("install a GPU driver or a software Vulkan driver: {error}");
///     }
///     Err(error) => return Err(error.into()),
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    operation: &'static str,
    detail: Option<String>,
    source: Option<Box<dyn StdError + Send + Sync + 'static>>,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, operation: &'static str) -> Self {
        Self {
            kind,
            operation,
            detail: None,
            source: None,
        }
    }

    pub(crate) fn with_detail(mut self, detail: String) -> Self {
        self.detail = Some(detail);
        self
    }

    pub(crate) fn with_source(mut self, source: impl StdError + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    /// Reports the failure as one of `operation`, in which `context` failed,
    /// with the kind, the detail, and the source that it has.
    pub(crate) fn during(mut self, operation: &'static str, context: String) -> Self {
        self.operation = operation;
        self.detail = Some(match self.detail {
            Some(detail) => format!("{context}: {detail}"),
            None => context,
        });
        self
    }

    pub(crate) fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub(crate) fn compile(error: slang_compiler::Error) -> Self {
        Self::new(ErrorKind::Compile, "compile a Slang module").with_source(error)
    }

    /// Returns the kind of the failure, which says what went wrong and how a
    /// caller can recover.
    ///
    /// # Examples
    ///
    /// See the example of [`Error`].
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot {}", self.operation)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        let source: &(dyn StdError + 'static) = self.source.as_deref()?;
        Some(source)
    }
}

/// The text of an error that a snapshot kept in place of the error itself,
/// which an [`Error`] returns as its source.
#[derive(Debug)]
pub(crate) struct SourceText(pub(crate) String);

impl fmt::Display for SourceText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl StdError for SourceText {}

/// The kind of an [`Error`], which says what went wrong and how a caller can
/// recover.
///
/// The enumeration is non-exhaustive, so a later version can add kinds, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Slang failed to compile or link a module, or the kernel that this
    /// crate generates to call a function. The source error is the error of
    /// `slang-compiler`, with the messages that Slang printed. Fix the
    /// shader.
    ///
    /// An error of this kind for a vertex or fragment entry point that Slang
    /// failed on, which [`Module::render_pipeline`](crate::Module::render_pipeline)
    /// returns, has as its source error an error whose text is the text of
    /// the error of `slang-compiler`, with the messages that Slang printed.
    ///
    /// With the feature `rhi`, this kind also reports a failure to generate
    /// the code of the device's graphics API, such as DXIL without
    /// `dxcompiler.dll` on Windows, and a failure of slang-rhi to create a
    /// render pipeline or a ray tracing pipeline.
    Compile,
    /// The backend found no adapter, a GPU or a software implementation of
    /// one, that matches the options. Install a GPU driver or a software
    /// driver such as lavapipe, or choose another adapter.
    NoAdapter,
    /// The adapter refused the device that the options request. The source
    /// error is the error of wgpu, or of slang-rhi with the feature `rhi`.
    DeviceRequest,
    /// naga, the shader translator inside wgpu, or the backend of wgpu
    /// rejected the SPIR-V of a kernel, of the kernel that this crate
    /// generates to call a function, or of the entry points of a render
    /// pipeline, the compiled form of the shader, or rejected the two entry
    /// points of a render pipeline together, such as when their varyings do
    /// not match. The source error carries the rejecting text, which names
    /// the construct to avoid. Only a build with the feature `wgpu` returns
    /// this kind.
    UnsupportedShader,
    /// A kernel or an entry point of a render pipeline has a parameter of a
    /// kind that this crate does not support, such as a storage texture, or
    /// `uniform` parameters of the entry point of a render pipeline, or an
    /// entry point of a render or ray tracing pipeline uses cooperative
    /// vectors, or Slang reports a layout that this crate cannot use, such as
    /// two different layouts for one binding of the two entry points of a
    /// render pipeline. At a call or a draw, this kind also reports a plain
    /// value that the layout that Slang reports for it cannot hold.
    /// [`Module::function`](crate::Module::function) returns this kind for a
    /// function with a parameter or a result of a type that this crate cannot
    /// carry, or with a parameter that has the name of a global parameter.
    ///
    /// With the feature `rhi`, this kind also reports a vertex attribute
    /// without a semantic, and a used resource inside a structure that is
    /// not the element of a constant buffer or a parameter block, or a used
    /// constant buffer whose element is not a structure, which slang-rhi
    /// cannot address.
    UnsupportedParameter,
    /// A kernel needs a feature of the device that the device lacks. Request
    /// the feature, or use another adapter. Only a build with the feature
    /// `wgpu` returns this kind.
    MissingFeature,
    /// An argument was invalid, such as an unknown kernel, entry point, or
    /// function name, a wrong option of a render pipeline, an argument that
    /// does not fit the parameters of a call or a draw, a tensor whose shape
    /// does not fit its data or its parameter, a vertex buffer, index buffer,
    /// target, or count that does not fit a draw, a file that cannot be read
    /// as text, a buffer or texture of a size that the device does not allow,
    /// a texture that cannot be read, or a wgpu texture view that cannot serve
    /// as a texture. Correct the call.
    InvalidArgument,
    /// wgpu, or slang-rhi with the feature `rhi`, reported an error, such as
    /// a validation error or a lack of memory, while this crate created a
    /// kernel, a render or ray tracing pipeline, an acceleration structure, a
    /// buffer, a texture, or a sampler, read a buffer or a texture, or
    /// submitted a dispatch, a draw, or a trace of rays. The source error is
    /// the error of that library.
    ///
    /// Some validation errors come from input that no check of this crate
    /// rejects. Report any other validation error as a defect of this crate.
    /// These are examples of such input:
    ///
    /// - One texture that a draw both samples and draws into.
    /// - With the feature `wgpu`, a kernel with more storage buffers than the
    ///   wgpu device allows, or a bound buffer that is larger than the device
    ///   allows for a storage buffer.
    Backend,
    /// The backend or the device does not support what the call asked. Use
    /// another adapter, device type, or backend, or avoid what the call asked
    /// for.
    ///
    /// In most cases, this crate refuses the call itself, and the error has no
    /// source error. These are the causes:
    ///
    /// - Ray tracing, always with the feature `wgpu`, and with the feature `rhi`
    ///   on a device that lacks the part of ray tracing that the call needs.
    ///   [`Device::ray_tracing_support`](crate::Device::ray_tracing_support)
    ///   reports what a device offers. This covers the build of an acceleration
    ///   structure, the creation of a ray tracing pipeline, and
    ///   [`Module::kernel`](crate::Module::kernel) for a kernel that uses an
    ///   acceleration structure.
    /// - On a CUDA device, [`Tlas::update`](crate::Tlas::update) with an instance
    ///   that names another [`Blas`](crate::Blas) than before.
    /// - A function that uses an acceleration structure, for which
    ///   [`FunctionCall::run`](crate::FunctionCall::run) returns this kind on
    ///   every device.
    /// - Pointers. With the feature `wgpu`, `Module::kernel` refuses a kernel
    ///   that uses a pointer. On Direct3D 12 with the feature `rhi`, it refuses
    ///   a kernel that declares a pointer or whose module has a global pointer,
    ///   and `FunctionCall::run` refuses every function of a module with a
    ///   global pointer.
    /// - Cooperative vectors, always with the feature `wgpu`, and with the
    ///   feature `rhi` on a device that lacks the part of them that the call
    ///   needs.
    ///   [`Device::cooperative_vector_support`](crate::Device::cooperative_vector_support)
    ///   reports what a device offers. This covers
    ///   [`CooperativeMatrix::zeroed`](crate::CooperativeMatrix::zeroed), and
    ///   `Module::kernel` and `FunctionCall::run` in the cases that the
    ///   documentation of `Module::kernel` lists.
    /// - Render pipelines on a CUDA or CPU device, and textures and samplers on
    ///   a CPU device.
    /// - The option `DeviceOptions::neural` for a device of Direct3D 12.
    /// - With the feature `wgpu`, [`Module::function`](crate::Module::function)
    ///   for a module that the macro `shader!` of the crate `slango-macros`
    ///   compiled, which holds no Slang source.
    ///
    /// With the feature `rhi`, slang-rhi can also report that it does not
    /// support a call, such as the load of a module on a Direct3D 12 device
    /// below shader model 6.0, for which slang-rhi creates no Slang session.
    /// The source error is then the error of slang-rhi.
    Unsupported,
}

#[cfg(test)]
mod tests {
    use super::{Error, ErrorKind};
    use std::error::Error as StdError;
    use std::io;

    const KINDS: [ErrorKind; 9] = [
        ErrorKind::Compile,
        ErrorKind::NoAdapter,
        ErrorKind::DeviceRequest,
        ErrorKind::UnsupportedShader,
        ErrorKind::UnsupportedParameter,
        ErrorKind::MissingFeature,
        ErrorKind::InvalidArgument,
        ErrorKind::Backend,
        ErrorKind::Unsupported,
    ];

    #[test]
    fn display_names_the_operation_and_the_detail_for_every_kind() {
        for kind in KINDS {
            let error = Error::new(kind, "load a module")
                .with_detail("the kernel `scale` failed".to_owned());
            assert_eq!(error.kind(), kind);
            assert_eq!(
                error.to_string(),
                "cannot load a module: the kernel `scale` failed"
            );
        }
    }

    #[test]
    fn display_without_a_detail_is_the_operation_alone() {
        let error = Error::new(ErrorKind::NoAdapter, "find a GPU adapter");
        assert_eq!(error.to_string(), "cannot find a GPU adapter");
        assert!(error.source().is_none());
    }

    #[test]
    fn source_returns_the_error_that_caused_the_failure() {
        let error = Error::new(ErrorKind::DeviceRequest, "request a device")
            .with_source(io::Error::other("the adapter is lost"));
        assert_eq!(error.to_string(), "cannot request a device");
        let source = error.source().map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("the adapter is lost"));
    }

    #[test]
    fn compile_keeps_the_error_of_slang_compiler_as_its_source() {
        let Err(cause) = slang_compiler::OptionName::new(-1) else {
            panic!("a negative compiler option name was accepted");
        };
        let cause_text = cause.to_string();
        let error = Error::compile(cause);
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert_eq!(error.to_string(), "cannot compile a Slang module");
        let source = error
            .source()
            .and_then(|source| source.downcast_ref::<slang_compiler::Error>());
        assert_eq!(source.map(ToString::to_string), Some(cause_text));
    }

    #[test]
    fn during_keeps_the_kind_the_detail_and_the_source() {
        let error = Error::new(ErrorKind::Backend, "load a Slang module")
            .with_source(io::Error::other("the device is lost"));
        let plain = error.during("call a function", "no kernel".to_owned());
        assert_eq!(plain.to_string(), "cannot call a function: no kernel");
        assert_eq!(plain.kind(), ErrorKind::Backend);
        let source = plain.source().map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("the device is lost"));
        let detailed = plain.during("draw", "no pipeline".to_owned());
        assert_eq!(detailed.to_string(), "cannot draw: no pipeline: no kernel");
    }

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn error_types_are_send_and_sync() {
        assert_send_sync::<Error>();
        assert_send_sync::<ErrorKind>();
    }
}
