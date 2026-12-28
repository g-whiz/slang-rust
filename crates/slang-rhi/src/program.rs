use std::ptr::{self, NonNull};
use std::rc::Rc;

use slang_compiler::reflection::{LayoutSize, ScalarType, TypeKind, VariableLayout};
use slang_compiler::{Blob, Diagnostics, LinkedProgram, ParameterCategory, Stage};
use slang_compiler_sys::{IComponentType, ISlangBlob};
use slang_rhi_sys::{IComputePipeline, IDevice, IShaderProgram};

use crate::device::{Device, DeviceType, within_limit};
use crate::error::{self, Error, Operation, Result, check_feature};
use crate::guard;
use crate::owned::Owned;
use crate::parameters::Parameters;
use crate::render_pipeline::{InputType, Numbers, VertexInput};
use crate::resource_table::HeapUse;

/// A shader program of a device, which holds a linked Slang program for that
/// device.
///
/// Create one with [`Device::create_shader_program`] or
/// [`CompileSession::create_shader_program`](crate::CompileSession::create_shader_program),
/// and a compute pipeline from it with [`Device::create_compute_pipeline`]. A
/// shader program holds its [`Device`], so the device lives at least as long
/// as the program, and a shader program of a
/// [`CompileSession`](crate::CompileSession) also holds the Slang session of
/// that compile session.
///
/// [`Clone`] returns another handle to the same shader program, which adds a
/// reference to it in slang-rhi.
///
/// A shader program is neither [`Send`] nor [`Sync`], because slang-rhi
/// documents no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of the [crate documentation](crate).
///
/// A shader program cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::ShaderProgram>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::ShaderProgram>();
/// ```
#[derive(Clone, Debug)]
pub struct ShaderProgram {
    raw: Owned<IShaderProgram>,
    /// The Slang program, which holds its session.
    linked: LinkedProgram,
    device: Device,
    /// What the entry points of the program are, which the creation of a
    /// pipeline checks.
    entry_points: EntryPoints,
    /// The varying inputs of the vertex entry point of the program, which
    /// the creation of a render pipeline checks its vertex streams against.
    vertex_inputs: Vec<VertexInput>,
    /// The name and stage of each entry point of the program, which the
    /// creation of a ray tracing pipeline and of a shader table checks names
    /// against.
    entry_point_records: Vec<EntryPointRecord>,
    /// The parameters that the program declares, from which each pipeline
    /// takes those that a bind has to set.
    parameters: Rc<Parameters>,
}

/// The name under which an entry point appears in generated code, and its
/// stage, or `None` when Slang reports none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EntryPointRecord {
    pub(crate) name: String,
    pub(crate) stage: Option<Stage>,
}

/// What the entry points of a linked program are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryPoints {
    /// Exactly one entry point, a compute kernel with this thread group size.
    Compute([usize; 3]),
    /// Exactly two entry points, one of the vertex stage and one of the
    /// fragment stage.
    Render,
    /// Any other set of entry points.
    Other,
}

impl ShaderProgram {
    pub(crate) fn as_ptr(&self) -> *mut IShaderProgram {
        self.raw.as_ptr()
    }

    pub(crate) fn device_ptr(&self) -> NonNull<IDevice> {
        self.device.as_non_null()
    }

    pub(crate) fn entry_points(&self) -> EntryPoints {
        self.entry_points
    }

    pub(crate) fn vertex_inputs(&self) -> &[VertexInput] {
        &self.vertex_inputs
    }

    pub(crate) fn entry_point_records(&self) -> &[EntryPointRecord] {
        &self.entry_point_records
    }

    /// Checks that no parameter of the program leads to memory with a resource in
    /// it, or has a value whose size or place Slang hides or reports wrongly, on a
    /// device that takes resources as addresses.
    pub(crate) fn check_stored_resources(&self, operation: Operation) -> Result<()> {
        self.parameters.check_stored_resources(operation)
    }

    /// Checks that the device offers bindless resources when the generated
    /// code of the program reaches a resource through a handle.
    ///
    /// The check generates the code on a device without them, so it returns the
    /// failure to compile it as that of `operation`.
    pub(crate) fn check_heap(&self, operation: Operation) -> Result<()> {
        if self.device.info().bindless() {
            return Ok(());
        }
        refuse_heap(self.parameters.heap_use(&self.linked), operation)
    }

    /// Returns the parameters that a bind of a pipeline of the program has to
    /// set, after the creation of the pipeline has generated the code of the
    /// program, whose metadata says which parameters the code uses. The errors
    /// are those of `operation`.
    pub(crate) fn required_parameters(&self, operation: Operation) -> Result<Rc<Parameters>> {
        if !self.parameters.depend_on_usage() && !self.device.info().bindless() {
            return Ok(Rc::clone(&self.parameters));
        }
        self.parameters
            .used_by(&self.linked)
            .map(Rc::new)
            .map_err(|error| Error::slang(operation, error))
    }
}

/// A compute pipeline of a device, which holds the compiled code of the
/// compute kernel of a shader program.
///
/// Create one with [`Device::create_compute_pipeline`], and bind it in a
/// compute pass with
/// [`ComputePassEncoder::bind_pipeline`](crate::ComputePassEncoder::bind_pipeline).
/// A compute pipeline holds its [`Device`], so the device lives at least as
/// long as the pipeline.
///
/// [`Clone`] returns another handle to the same compute pipeline, which adds a
/// reference to it in slang-rhi.
///
/// A compute pipeline is neither [`Send`] nor [`Sync`], because slang-rhi
/// documents no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of the [crate documentation](crate).
///
/// A compute pipeline cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::ComputePipeline>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::ComputePipeline>();
/// ```
#[derive(Clone, Debug)]
pub struct ComputePipeline {
    raw: Owned<IComputePipeline>,
    device: Device,
    /// The parameters that a bind has to set.
    parameters: Rc<Parameters>,
}

impl ComputePipeline {
    pub(crate) fn as_ptr(&self) -> *mut IComputePipeline {
        self.raw.as_ptr()
    }

    pub(crate) fn parameters(&self) -> &Parameters {
        &self.parameters
    }

    pub(crate) fn device_ptr(&self) -> NonNull<IDevice> {
        self.device.as_non_null()
    }
}

/// Joins the messages that a call collected into diagnostics, one after the
/// other on lines of their own.
pub(crate) fn diagnostics(messages: &[String]) -> Diagnostics {
    Diagnostics::new(messages.join("\n"))
}

/// What a linked program says of its entry points: their kind, the varying
/// inputs of its vertex entry points, the name and stage of each, and the
/// parameters that the program declares.
struct EntryPointFacts {
    kind: EntryPoints,
    vertex_inputs: Vec<VertexInput>,
    records: Vec<EntryPointRecord>,
    parameters: Parameters,
}

/// Returns what the entry points of a linked program are, the varying inputs
/// of its vertex entry points, the name and stage of each entry point, and
/// the parameters that the program declares on a device of the type
/// `device_type`.
fn entry_points(program: &LinkedProgram, device_type: DeviceType) -> Result<EntryPointFacts> {
    let slang = |error| Error::slang(Operation::CreateShaderProgram, error);
    let target = program.session().target_index(0).map_err(slang)?;
    let layout = program.layout(target).map_err(slang)?.into_value();
    let mut stages = Vec::new();
    let mut inputs = Vec::new();
    let mut records = Vec::new();
    for entry_point in layout.entry_point_layouts() {
        let stage = entry_point.stage().map_err(slang)?;
        let size = if stage == Some(Stage::Compute) {
            entry_point.compute_thread_group_size()
        } else {
            [0; 3]
        };
        if stage == Some(Stage::Vertex) {
            for parameter in entry_point.parameter_layouts() {
                collect_inputs(parameter, None, 0, &mut inputs).map_err(slang)?;
            }
        }
        let name = match entry_point.name_override().map_err(slang)? {
            Some(name) => Some(name),
            None => entry_point.name().map_err(slang)?,
        };
        records.push(EntryPointRecord {
            name: name.unwrap_or_default().to_owned(),
            stage,
        });
        stages.push((stage, size));
    }
    Ok(EntryPointFacts {
        kind: classify_entry_points(&stages),
        vertex_inputs: inputs,
        records,
        parameters: Parameters::of(layout, device_type).map_err(slang)?,
    })
}

/// Adds the varying inputs of the parameter or field `variable` to `inputs`,
/// where `parent` is the name of the structure that holds a field and `base`
/// is the location of that structure.
///
/// A variable without varying input, such as a system value or a `uniform`
/// parameter, adds nothing, and a structure adds each of its fields.
fn collect_inputs(
    variable: VariableLayout<'_>,
    parent: Option<&str>,
    base: u64,
    inputs: &mut Vec<VertexInput>,
) -> slang_compiler::Result<()> {
    let Some(type_layout) = variable.type_layout() else {
        return Ok(());
    };
    let name = variable
        .variable()
        .map(slang_compiler::reflection::Variable::name)
        .transpose()?
        .flatten()
        .unwrap_or("");
    let name = match parent {
        Some(parent) => format!("{parent}.{name}"),
        None => name.to_owned(),
    };
    if type_layout.size(ParameterCategory::VaryingInput).amount == LayoutSize::Finite(0) {
        return Ok(());
    }
    let location = match variable.offset(ParameterCategory::VaryingInput).amount {
        LayoutSize::Finite(offset) => base
            .checked_add(offset)
            .filter(|location| u32::try_from(*location).is_ok()),
        _ => None,
    };
    let Some(location) = location else {
        inputs.push(VertexInput {
            name,
            location: u32::MAX,
            semantic: None,
            ty: InputType::Other(String::from("at a location that Slang does not report")),
        });
        return Ok(());
    };
    let kind = type_layout.kind()?;
    if kind == TypeKind::Struct {
        for field in type_layout.field_layouts() {
            collect_inputs(field, Some(&name), location, inputs)?;
        }
        return Ok(());
    }
    let Ok(location) = u32::try_from(location) else {
        return Ok(());
    };
    let semantic = variable
        .semantic_name()?
        .map(|semantic| (semantic.to_owned(), variable.semantic_index()));
    let semantic = match semantic {
        Some((semantic, index)) => u32::try_from(index).ok().map(|index| (semantic, index)),
        None => None,
    };
    let ty = match (
        kind,
        type_layout
            .ty()
            .map(slang_compiler::reflection::Type::scalar_type)
            .transpose()?,
    ) {
        (TypeKind::Scalar | TypeKind::Vector, Some(ScalarType::Float32)) => {
            InputType::Numbers(Numbers::Float)
        }
        (TypeKind::Scalar | TypeKind::Vector, Some(ScalarType::Uint32)) => {
            InputType::Numbers(Numbers::Unsigned)
        }
        (TypeKind::Scalar | TypeKind::Vector, Some(ScalarType::Int32)) => {
            InputType::Numbers(Numbers::Signed)
        }
        (TypeKind::Scalar | TypeKind::Vector, Some(scalar)) => {
            InputType::Other(format!("of the scalar type {scalar:?}"))
        }
        (kind, _) => InputType::Other(format!("of the kind {kind:?}")),
    };
    inputs.push(VertexInput {
        name,
        location,
        semantic,
        ty,
    });
    Ok(())
}

/// Classifies the stages of the entry points of a program, each with the
/// thread group size that reflection reports for it.
fn classify_entry_points(stages: &[(Option<Stage>, [usize; 3])]) -> EntryPoints {
    match stages {
        [(Some(Stage::Compute), size)] => EntryPoints::Compute(*size),
        [(Some(Stage::Vertex), _), (Some(Stage::Fragment), _)]
        | [(Some(Stage::Fragment), _), (Some(Stage::Vertex), _)] => EntryPoints::Render,
        _ => EntryPoints::Other,
    }
}

/// Checks that a thread group of `size` threads along the three axes fits
/// the largest size along each axis, `max_size`, and the largest number of
/// threads of one group, `max_threads`.
///
/// slang-rhi checks neither without its debug device, and a dispatch of a
/// larger group can break the device for every later call.
fn check_thread_group_size(size: [usize; 3], max_size: [u32; 3], max_threads: u32) -> Result<()> {
    let [x, y, z] = size;
    let fits = |value: usize, max: u32| {
        u64::try_from(value).is_ok_and(|value| within_limit(value, u64::from(max)))
    };
    let axes = ['x', 'y', 'z'];
    for ((axis, value), max) in axes.into_iter().zip(size).zip(max_size) {
        if !fits(value, max) {
            return Err(Error::invalid(
                Operation::CreateComputePipeline,
                format!(
                    "the thread group of the kernel has {value} threads along the axis {axis}, more than the {max} that the device allows"
                ),
            ));
        }
    }
    let threads = x.checked_mul(y).and_then(|xy| xy.checked_mul(z));
    if !threads.is_some_and(|threads| fits(threads, max_threads)) {
        return Err(Error::invalid(
            Operation::CreateComputePipeline,
            format!(
                "the thread group of the kernel has {x} by {y} by {z} threads, more than the {max_threads} threads of one group that the device allows"
            ),
        ));
    }
    Ok(())
}

/// Checks that a linked program has no specialization parameter left, which
/// is a parameter that a generic or an interface type leaves open.
///
/// slang-rhi compiles the code of a program with such a parameter only at the
/// first dispatch, where this crate cannot return the messages of Slang.
fn check_specialized(program: &LinkedProgram) -> Result<()> {
    let raw = program.as_raw().as_ptr();
    let count = guard::call("IComponentType::getSpecializationParamCount", || {
        // SAFETY: `raw` points to the live linked program that `program`
        // holds, and the call runs inside the Slang call guard.
        unsafe { IComponentType::getSpecializationParamCount(raw) }
    });
    if count == 0 {
        Ok(())
    } else {
        Err(Error::invalid(
            Operation::CreateShaderProgram,
            format!(
                "the program has {count} specialization parameters, so specialize it before it is linked"
            ),
        ))
    }
}

impl Device {
    /// Creates a shader program from `program`, a linked Slang program of the
    /// session of this device.
    ///
    /// Load and link the program through [`Device::slang_session`], because
    /// slang-rhi generates the code of a program for the target of the
    /// program's own session, and only the device's session has the target
    /// that the device runs. A program of a session that
    /// [`Device::create_slang_session`] created goes to
    /// [`CompileSession::create_shader_program`](crate::CompileSession::create_shader_program)
    /// instead. slang-rhi uses the linked program as it is, with its entry
    /// points. The crate takes only a program without a specialization
    /// parameter left, such as one of a generic entry point or of a global
    /// parameter of an interface type, so specialize it with
    /// [`ComponentType::specialize`](slang_compiler::ComponentType::specialize)
    /// before it is linked.
    ///
    /// # Examples
    ///
    /// See the example of the [crate documentation](crate).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `program` belongs to another
    /// session or has a specialization parameter left. Returns an error of
    /// kind [`ErrorKind::Slang`](crate::ErrorKind::Slang) when the reflection
    /// of the program fails, and an error of kind
    /// [`ErrorKind::Compile`](crate::ErrorKind::Compile), with the messages of
    /// Slang as its diagnostics, when slang-rhi cannot create the program.
    pub fn create_shader_program(&self, program: &LinkedProgram) -> Result<ShaderProgram> {
        if program.session().as_raw() != self.slang_session().as_raw() {
            return Err(Error::invalid(
                Operation::CreateShaderProgram,
                "the program belongs to another session than the session of the device",
            ));
        }
        self.shader_program(program)
    }

    /// Creates a shader program from `program`, after the caller has checked
    /// that its session is the session of the device or one with its settings.
    pub(crate) fn shader_program(&self, program: &LinkedProgram) -> Result<ShaderProgram> {
        check_specialized(program)?;
        let facts = entry_points(program, self.info().device_type())?;
        let desc = slang_rhi_sys::ShaderProgramDesc {
            linkingStyle: slang_rhi_sys::LinkingStyle::SingleProgram,
            slangGlobalScope: program.as_raw().as_ptr(),
            slangEntryPoints: ptr::null_mut(),
            slangEntryPointCount: 0,
            ..slang_rhi_sys::ShaderProgramDesc::default()
        };
        let device = self.as_ptr();
        let mut out: *mut IShaderProgram = ptr::null_mut();
        let mut blob: *mut ISlangBlob = ptr::null_mut();
        let (result, messages) = guard::call_collecting("IDevice::createShaderProgram", || {
            // SAFETY: `device` is live while `self` lives, `desc` is a live
            // descriptor whose global scope is the live linked program of a
            // session with the target and settings of the device's session,
            // which slang-rhi keeps a reference of, and `out` and `blob` are
            // live out-pointers.
            unsafe {
                IDevice::createShaderProgram(device, &raw const desc, &raw mut out, &raw mut blob)
            }
        });
        let mut text = NonNull::new(blob).and_then(|blob| {
            // SAFETY: slang-rhi returns the diagnostics blob with one
            // reference added for the caller, created by the Slang that
            // `slang-compiler` links through the session of the program, and
            // the blob is used on this thread only.
            unsafe { Blob::from_raw(blob, program.session().clone()) }
                .ok()
                .map(|blob| Diagnostics::new(String::from_utf8_lossy(blob.as_bytes())))
                .filter(|text| !text.is_empty())
        });
        if text.is_none() {
            text = Some(diagnostics(&messages));
        }
        error::check(Operation::CreateShaderProgram, result, text)?;
        // SAFETY: the call succeeded, and slang-rhi returns the program with
        // one reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }
            .ok_or_else(|| Error::null(Operation::CreateShaderProgram))?;
        Ok(ShaderProgram {
            raw,
            linked: program.clone(),
            device: self.clone(),
            entry_points: facts.kind,
            vertex_inputs: facts.vertex_inputs,
            entry_point_records: facts.records,
            parameters: Rc::new(facts.parameters),
        })
    }

    /// Creates a compute pipeline from `program`, which compiles the code of
    /// its compute kernel for the device.
    ///
    /// On a Vulkan device, a program whose shader multiplies cooperative
    /// vectors with a combination of component types that
    /// [`Device::cooperative_vector_properties`] does not list is not valid
    /// use of Vulkan. This method does not check it, and the driver can end
    /// the process.
    ///
    /// # Examples
    ///
    /// This example reports the messages of Slang when the code of a program
    /// does not compile for the device:
    ///
    /// ```
    /// use slang_rhi::{ComputePipeline, Device, ErrorKind, ShaderProgram};
    ///
    /// fn pipeline(
    ///     device: &Device,
    ///     program: &ShaderProgram,
    /// ) -> slang_rhi::Result<ComputePipeline> {
    ///     device
    ///         .create_compute_pipeline(program)
    ///         .inspect_err(|error| {
    ///             if error.kind() == ErrorKind::Compile {
    ///                 eprintln!("{}", error.diagnostics());
    ///             }
    ///         })
    /// }
    /// # let _ = pipeline;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `program` belongs to another
    /// device, when its linked program does not have exactly one entry point
    /// that is a compute kernel, or when the thread group of that kernel is
    /// larger along an axis than
    /// [`DeviceInfo::max_compute_thread_group_size`](crate::DeviceInfo::max_compute_thread_group_size)
    /// or has more threads than
    /// [`DeviceInfo::max_compute_threads_per_group`](crate::DeviceInfo::max_compute_threads_per_group).
    /// Returns an error of kind
    /// [`ErrorKind::Compile`](crate::ErrorKind::Compile), with the messages of
    /// Slang as its diagnostics, when slang-rhi cannot compile the program or
    /// create the pipeline.
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when the code
    /// reaches a resource through a `DescriptorHandle` and
    /// [`DeviceInfo::bindless`](crate::DeviceInfo::bindless) is false, or when
    /// the device is of the type CPU or CUDA and a parameter holds, or leads to
    /// memory that holds, a type that
    /// [CUDA and CPU devices](crate#cuda-and-cpu-devices) lists for that place.
    pub fn create_compute_pipeline(&self, program: &ShaderProgram) -> Result<ComputePipeline> {
        if program.device.as_non_null() != self.as_non_null() {
            return Err(Error::invalid(
                Operation::CreateComputePipeline,
                "the shader program belongs to another device",
            ));
        }
        let EntryPoints::Compute(size) = program.entry_points else {
            return Err(Error::invalid(
                Operation::CreateComputePipeline,
                "the shader program does not have exactly one entry point that is a compute kernel",
            ));
        };
        let (max_size, max_threads) = self.thread_group_limits();
        check_thread_group_size(size, max_size, max_threads)?;
        program.check_stored_resources(Operation::CreateComputePipeline)?;
        program.check_heap(Operation::CreateComputePipeline)?;
        let desc = slang_rhi_sys::ComputePipelineDesc {
            program: program.raw.as_ptr(),
            ..slang_rhi_sys::ComputePipelineDesc::default()
        };
        let device = self.as_ptr();
        let mut out: *mut IComputePipeline = ptr::null_mut();
        let (result, messages) = guard::call_collecting("IDevice::createComputePipeline", || {
            // SAFETY: `device` is live while `self` lives, `desc` is a live
            // descriptor whose program is a live program of this device with
            // one compute entry point, which slang-rhi keeps a reference of,
            // and `out` is a live out-pointer.
            unsafe { IDevice::createComputePipeline(device, &raw const desc, &raw mut out) }
        });
        error::check(
            Operation::CreateComputePipeline,
            result,
            Some(diagnostics(&messages)),
        )?;
        // SAFETY: the call succeeded, and slang-rhi returns the pipeline with
        // one reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }
            .ok_or_else(|| Error::null(Operation::CreateComputePipeline))?;
        Ok(ComputePipeline {
            raw,
            device: self.clone(),
            parameters: program.required_parameters(Operation::CreateComputePipeline)?,
        })
    }
}

/// Returns an error of `operation` when `heap`, which says whether code reads the
/// bindless heap, does not let a device without bindless resources run the code.
///
/// A failure to compile the code is returned with its diagnostics, because Slang
/// names the cause, such as a compiler that it does not find, only for the first
/// attempt to compile a program.
fn refuse_heap(heap: slang_compiler::Result<HeapUse>, operation: Operation) -> Result<()> {
    match heap {
        Ok(HeapUse::Reads) => check_feature(false, "Bindless", operation),
        Ok(HeapUse::None) => Ok(()),
        Err(error) if error.kind() == slang_compiler::ErrorKind::Compile => {
            Err(Error::compile(operation, &error))
        }
        Err(error) => Err(Error::slang(operation, error)),
    }
}

#[cfg(test)]
mod tests {
    use slang_compiler::Stage;

    use super::{EntryPoints, check_thread_group_size, classify_entry_points, diagnostics};
    use crate::ErrorKind;

    mod ffi {
        use slang_compiler::{CompileTarget, GlobalSession, Session, Target};

        use crate::ErrorKind;
        use crate::error::Operation;
        use crate::program::refuse_heap;
        use crate::resource_table::HeapUse;

        #[test]
        fn a_device_without_bindless_resources_takes_code_only_when_it_reads_no_handle() {
            const OPERATION: Operation = Operation::CreateComputePipeline;
            let global = GlobalSession::new().expect("Slang creates a global session");
            let session = Session::builder(&global)
                .target(Target::new(CompileTarget::Spirv))
                .build()
                .expect("Slang creates a session");
            let load = |name: &str| {
                session
                    .load_module_from_source(name, "broken.slang", "void main() { missing(); }")
                    .expect_err("the call fails")
            };
            refuse_heap(Ok(HeapUse::None), OPERATION).expect("the code reads no handle");
            let first = load("broken");
            let diagnostics = first.diagnostics().clone();
            assert!(diagnostics.as_str().contains("missing"), "{diagnostics}");
            let error = refuse_heap(Err(first), OPERATION).expect_err("the code does not compile");
            assert_eq!(error.kind(), ErrorKind::Compile);
            assert_eq!(error.operation(), OPERATION);
            assert_eq!(error.diagnostics(), &diagnostics);
            assert_eq!(
                error.to_string(),
                format!(
                    "cannot create a compute pipeline: Slang cannot generate the code of the program:\n{diagnostics}"
                )
            );
            let error = refuse_heap(Ok(HeapUse::Reads), OPERATION).expect_err("a handle is read");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            let error = refuse_heap(Err(load("a\0b")), OPERATION).expect_err("the use is unknown");
            assert_eq!(error.kind(), ErrorKind::Slang);
            assert_eq!(error.operation(), OPERATION);
        }
    }

    #[test]
    fn classify_entry_points_tells_a_kernel_a_vertex_and_fragment_pair_and_the_rest() {
        let size = [8, 4, 1];
        assert_eq!(
            classify_entry_points(&[(Some(Stage::Compute), size)]),
            EntryPoints::Compute(size)
        );
        for pair in [
            [(Some(Stage::Vertex), size), (Some(Stage::Fragment), size)],
            [(Some(Stage::Fragment), size), (Some(Stage::Vertex), size)],
        ] {
            assert_eq!(classify_entry_points(&pair), EntryPoints::Render);
        }
        for other in [
            &[][..],
            &[(Some(Stage::Vertex), size)][..],
            &[(Some(Stage::Fragment), size)][..],
            &[(None, size)][..],
            &[(Some(Stage::Vertex), size), (Some(Stage::Vertex), size)][..],
            &[(Some(Stage::Compute), size), (Some(Stage::Fragment), size)][..],
            &[(Some(Stage::Vertex), size), (None, size)][..],
            &[
                (Some(Stage::Vertex), size),
                (Some(Stage::Fragment), size),
                (Some(Stage::Compute), size),
            ][..],
        ] {
            assert_eq!(
                classify_entry_points(other),
                EntryPoints::Other,
                "{other:?}"
            );
        }
    }

    #[test]
    fn a_thread_group_within_the_limits_is_accepted() {
        assert!(check_thread_group_size([1024, 1, 1], [1024, 1024, 64], 1024).is_ok());
        assert!(check_thread_group_size([8, 8, 16], [1024, 1024, 64], 1024).is_ok());
    }

    #[test]
    fn a_thread_group_over_the_limit_of_an_axis_names_the_axis_and_the_limit() {
        let error = check_thread_group_size([1, 1, 65], [1024, 1024, 64], 1024).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            "cannot create a compute pipeline: the thread group of the kernel has 65 threads along the axis z, more than the 64 that the device allows"
        );
    }

    #[test]
    fn a_thread_group_over_the_threads_of_one_group_names_its_size_and_the_limit() {
        let error = check_thread_group_size([64, 32, 1], [1024, 1024, 64], 1024).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            "cannot create a compute pipeline: the thread group of the kernel has 64 by 32 by 1 threads, more than the 1024 threads of one group that the device allows"
        );
    }

    #[test]
    fn a_limit_of_0_is_not_reported_and_checks_nothing() {
        check_thread_group_size([4096, 4096, 4096], [0; 3], 0).expect("no limit");
        check_thread_group_size([4096, 2, 1], [0, 2, 1], 0).expect("no limit along x");
        let error = check_thread_group_size([4096, 3, 1], [0, 2, 1], 0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let error = check_thread_group_size([64, 32, 1], [0; 3], 1024).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    }

    #[test]
    fn a_thread_group_whose_thread_count_overflows_is_refused() {
        let side = usize::try_from(u32::MAX).unwrap_or(usize::MAX);
        let error = check_thread_group_size([side, side, 2], [u32::MAX; 3], u32::MAX).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    }

    #[test]
    fn diagnostics_joins_the_messages_with_new_lines_and_is_empty_without_any() {
        assert!(diagnostics(&[]).is_empty());
        assert_eq!(
            diagnostics(&[String::from("first"), String::from("second")]).as_str(),
            "first\nsecond"
        );
    }
}
