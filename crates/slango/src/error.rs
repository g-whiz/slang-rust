use std::error::Error as StdError;
use std::fmt;

use slang_compiler::{Diagnostics, Operation};

pub(crate) const COMPILE: &str = "compile a Slang module";

/// The result type of every fallible operation of this crate.
///
/// # Examples
///
/// See the example of [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// The error of every fallible operation of this crate.
///
/// Every operation that can fail returns this one type. Match on
/// [`Error::kind`] to decide what to do.
///
/// The text that [`Display`](fmt::Display) prints is a lowercase phrase that
/// begins with `cannot` and names the failed operation, followed by a colon
/// and a detail when there is one, such as ``cannot compile a Slang module:
/// `scale` ``. When Slang, the shader compiler, reported messages for the
/// failure, they follow on lines of their own, because they say what to fix
/// in the shader. So a program that prints only this error shows them, and
/// [`Error::diagnostics`] returns them alone. The text is meant for people and
/// can change between versions, so code matches on the kind and not on the
/// text.
///
/// [`source`](StdError::source) returns the error of another library that
/// caused the failure, such as the error of wgpu or of slang-rhi, the graphics
/// libraries on which the two backends of this crate run, or of the file
/// system. The text of this error does not repeat it. A failure that Slang
/// reported has no source, on both backends, because its text and its messages
/// are already part of this error.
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
    cause: Box<Cause>,
}

/// What an [`Error`] knows about its failure, which is boxed so that a
/// `Result` stays small.
#[derive(Debug, Default)]
struct Cause {
    detail: Option<String>,
    diagnostics: Diagnostics,
    source: Option<Box<dyn StdError + Send + Sync + 'static>>,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, operation: &'static str) -> Self {
        Self {
            kind,
            operation,
            cause: Box::default(),
        }
    }

    /// Adds `detail` in front of the detail that the error has, if any.
    pub(crate) fn with_detail(mut self, detail: String) -> Self {
        self.cause.detail = Some(match self.cause.detail.take() {
            Some(inner) => format!("{detail}: {inner}"),
            None => detail,
        });
        self
    }

    pub(crate) fn with_diagnostics(mut self, diagnostics: Diagnostics) -> Self {
        self.cause.diagnostics = diagnostics;
        self
    }

    /// Takes in the text of an error of another library that ends with
    /// `diagnostics`, or that does not hold them: the messages become those of
    /// this error, and the text before them its detail.
    pub(crate) fn with_messages(self, text: &str, diagnostics: Diagnostics) -> Self {
        let head = text
            .strip_suffix(diagnostics.as_str())
            .map_or(text, |head| head.trim_end().trim_end_matches(':'));
        self.with_detail(head.to_owned())
            .with_diagnostics(diagnostics)
    }

    pub(crate) fn with_source(mut self, source: impl StdError + Send + Sync + 'static) -> Self {
        self.cause.source = Some(Box::new(source));
        self
    }

    /// Reports the failure as one of `operation`, in which `context` failed,
    /// with the kind, the detail, and the source that it has.
    pub(crate) fn during(mut self, operation: &'static str, context: String) -> Self {
        self.operation = operation;
        self.with_detail(context)
    }

    pub(crate) fn detail(&self) -> Option<&str> {
        self.cause.detail.as_deref()
    }

    /// Returns whether [`Error::compile`] made the error.
    pub(crate) fn is_of_slang(&self) -> bool {
        self.operation == COMPILE
    }

    /// Returns the error of a failed call of Slang, with the text and the
    /// messages of `error`. It leaves out the text of a failed load of a
    /// module that has messages, which only repeats the operation.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the function maps the error of a call, which gives it by value"
    )]
    pub(crate) fn compile(error: slang_compiler::Error) -> Self {
        let failure = Self::new(ErrorKind::Compile, COMPILE);
        let diagnostics = error.diagnostics().clone();
        if error.operation() == Operation::LoadModule && !diagnostics.is_empty() {
            failure.with_diagnostics(diagnostics)
        } else {
            failure.with_messages(&error.to_string(), diagnostics)
        }
    }

    /// Names the module `name` in an error that [`Error::compile`] made.
    pub(crate) fn in_module(self, name: &str) -> Self {
        if self.is_of_slang() {
            self.with_detail(format!("`{name}`"))
        } else {
            self
        }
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

    /// Returns the messages that Slang reported for the failure, which are
    /// empty when it reported none.
    ///
    /// They are the errors and warnings of the shader with their file, line,
    /// and column. The text of this error holds them as well, so use this
    /// method to show them apart from it, such as in an editor.
    ///
    /// # Examples
    ///
    /// This example prints the messages of Slang for a shader that uses a name
    /// that it does not declare. It needs a GPU driver or a software driver at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, ErrorKind};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// match device.load_module_from_source("broken", "void run() { missing = 1; }") {
    ///     Ok(module) => println!("{module:?}"),
    ///     Err(error) if error.kind() == ErrorKind::Compile => {
    ///         eprintln!("keeping the old shader:\n{}", error.diagnostics());
    ///     }
    ///     Err(error) => return Err(error),
    /// }
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.cause.diagnostics
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot {}", self.operation)?;
        if let Some(detail) = &self.cause.detail {
            write!(f, ": {detail}")?;
        }
        if !self.cause.diagnostics.is_empty() {
            write!(f, ":\n{}", self.cause.diagnostics)?;
        }
        Ok(())
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        let source: &(dyn StdError + 'static) = self.cause.source.as_deref()?;
        Some(source)
    }
}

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
    /// crate generates to call a function. The text of the error and
    /// [`Error::diagnostics`] hold the messages that Slang printed. Fix the
    /// shader.
    ///
    /// [`RenderPipeline::new`](crate::RenderPipeline::new) also returns this
    /// kind, with the messages, for a vertex or fragment entry point that Slang
    /// failed on while the module was loaded.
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
    /// kind that this crate does not support, such as a `Texture1D`, or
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
    /// A module has no kernel, entry point, or function of the name that a
    /// call gave, or a ray tracing pipeline has no ray generation entry point
    /// of the name that a trace gave. Correct the name.
    /// [`Module::kernels`](crate::Module::kernels) lists the kernels of a
    /// module.
    NotFound,
    /// A file could not be read, or its contents are not text in UTF-8. The
    /// source error is the [`std::io::Error`] of the read.
    Io,
    /// An argument was invalid, such as a path that is not valid UTF-8, a
    /// wrong option of a render pipeline, an argument that
    /// does not fit the parameters of a call or a draw, a tensor whose shape
    /// does not fit its data or its parameter, a vertex buffer, index buffer,
    /// target, or count that does not fit a draw,
    /// a buffer or texture of a size that the device does not allow,
    /// a kernel or a call with more or larger storage buffers than it allows,
    /// a texture that cannot be read or whose texels do not fit in the memory of
    /// the host, a depth texture that the feature `wgpu` reads without a
    /// `SamplerComparisonState`, a wgpu texture view that cannot serve as a
    /// texture, a handle that comes from no
    /// [`ResourceTable`](crate::ResourceTable) of the call, or a
    /// [`Batch`](crate::Batch) whose acceleration structures or handles changed
    /// after the recording, so that a command no longer fits them. Correct the
    /// call.
    ///
    /// With the feature `rhi`, the source error is the error of slang-rhi when
    /// slang-rhi found the mistake, such as a handle of a missing table inside
    /// a buffer.
    InvalidArgument,
    /// wgpu, or slang-rhi with the feature `rhi`, reported an error, such as
    /// a validation error or a lack of memory, while this crate created a
    /// kernel, a render or ray tracing pipeline, an acceleration structure, a
    /// buffer, a texture, or a sampler, read a buffer or a texture, or
    /// submitted a dispatch, a draw, or a trace of rays. The source error is
    /// the error of that library.
    ///
    /// With the feature `rhi`, this kind also reports that the tables of a
    /// device are full, when a method of
    /// [`ResourceTable`](crate::ResourceTable) adds an entry above
    /// [`BindlessLimits`](crate::BindlessLimits). Raise the limit, or drop
    /// tables that are no longer needed.
    ///
    /// Some validation errors come from input that no check of this crate
    /// rejects. Report any other validation error as a defect of this crate.
    /// These are examples of such input:
    ///
    /// - One mip level of a texture that a draw samples or writes and also draws
    ///   into.
    /// - With the feature `wgpu`, a render pipeline with more storage buffers
    ///   than the wgpu device allows, or a draw with one that is larger than
    ///   the device allows.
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
    ///   structure, also of one with spheres, linear swept spheres, or opacity
    ///   micromaps that the device lacks, the creation of a ray tracing
    ///   pipeline, and
    ///   [`Module::kernel`](crate::Module::kernel) for a kernel that uses an
    ///   acceleration structure.
    /// - On a CUDA device, [`Tlas::update`](crate::Tlas::update) with an instance
    ///   that names another [`Blas`](crate::Blas) than before, and
    ///   [`Blas::new`](crate::Blas::new) with linear swept spheres in the mode
    ///   [`LinearSweptSpheresIndexing::List`](crate::LinearSweptSpheresIndexing::List)
    ///   or without end caps.
    /// - [`Blas::new`](crate::Blas::new) on any device with an entry of an
    ///   opacity micromap above the largest level of the device type, which
    ///   [`OpacityMicromapEntry`](crate::OpacityMicromapEntry) states.
    ///   slang-rhi refuses it, so the source error is that of slang-rhi.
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
    ///   [`CooperativeVectorMatrix::zeroed`](crate::CooperativeVectorMatrix::zeroed),
    ///   and `Module::kernel` and `FunctionCall::run` in the cases that the
    ///   documentation of `Module::kernel` lists.
    /// - Bindless resources, always with the feature `wgpu`, and with the
    ///   feature `rhi` on a device for which
    ///   [`Device::supports_bindless`](crate::Device::supports_bindless)
    ///   returns `false`. This covers
    ///   [`ResourceTable::new`](crate::ResourceTable::new), and `Module::kernel`,
    ///   `FunctionCall::run`, and the creation of a pipeline for shaders that
    ///   reach a resource through a handle. The one exception is a render
    ///   pipeline with the feature `wgpu`, which fails with
    ///   [`ErrorKind::UnsupportedParameter`]. The option
    ///   [`DeviceOptions::bindless_limits`](crate::DeviceOptions::bindless_limits)
    ///   needs the feature `rhi` too.
    /// - Render pipelines on a CUDA or CPU device, and textures and samplers on
    ///   a CPU device.
    /// - A texture or a colour target of a format that the device does not
    ///   offer for the use, which
    ///   [`Device::format_support`](crate::Device::format_support) reports, and
    ///   [`Texture::generate_mip_levels`](crate::Texture::generate_mip_levels)
    ///   for a texture whose levels nothing computes.
    /// - With the feature `wgpu`, a texture that a shader writes, `Module::kernel`
    ///   for a kernel that writes one, and a call or a draw without a
    ///   `SamplerComparisonState` that reads a texture of 32-bit
    ///   floating-point numbers that the device cannot filter. With the feature
    ///   `rhi`, a sampler with an anisotropy above 1.
    /// - The option `DeviceOptions::neural` for a device of Direct3D 12.
    /// - With the feature `wgpu`, the load of a module with a kernel that has
    ///   `uniform` parameters of its entry point, when the device lacks the
    ///   wgpu feature `IMMEDIATES` or allows less immediate data than they
    ///   need. Declare them as global `uniform` parameters instead, or create
    ///   the device with the feature.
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
    use slang_compiler::Diagnostics;
    use std::error::Error as StdError;
    use std::io;

    const KINDS: [ErrorKind; 10] = [
        ErrorKind::Compile,
        ErrorKind::NoAdapter,
        ErrorKind::DeviceRequest,
        ErrorKind::UnsupportedShader,
        ErrorKind::UnsupportedParameter,
        ErrorKind::NotFound,
        ErrorKind::Io,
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
    fn compile_takes_in_the_text_of_the_error_of_slang() {
        let Err(cause) = slang_compiler::OptionName::try_from(-1) else {
            panic!("a negative compiler option name was accepted");
        };
        let cause_text = cause.to_string();
        let error = Error::compile(cause);
        assert_eq!(error.kind(), ErrorKind::Compile);
        assert_eq!(
            error.to_string(),
            format!("cannot compile a Slang module: {cause_text}")
        );
        assert!(error.diagnostics().is_empty());
        assert!(error.source().is_none());
        assert_eq!(
            error.in_module("scale").to_string(),
            format!("cannot compile a Slang module: `scale`: {cause_text}")
        );
    }

    #[test]
    fn the_messages_of_slang_follow_the_text_once() {
        let messages = Diagnostics::new("scale.slang(1): error 30015: undefined identifier\n");
        for text in [
            "cannot link a program:\nscale.slang(1): error 30015: undefined identifier\n",
            "cannot link a program",
        ] {
            let error = Error::new(ErrorKind::Compile, "create a render pipeline")
                .with_messages(text, messages.clone())
                .with_detail("for `vs` and `fs`".to_owned());
            assert_eq!(*error.diagnostics(), messages);
            assert_eq!(
                error.to_string(),
                "cannot create a render pipeline: for `vs` and `fs`: cannot link a program:\nscale.slang(1): error 30015: undefined identifier\n"
            );
            assert!(error.source().is_none());
        }
    }

    #[test]
    fn only_an_error_of_slang_names_its_module() {
        let error = Error::new(ErrorKind::Backend, "load a Slang module").in_module("scale");
        assert_eq!(error.to_string(), "cannot load a Slang module");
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
