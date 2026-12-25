//! Helpers of the tests on an adapter of the graphics API of the platform,
//! Vulkan on Linux and Direct3D 12 on Windows, and of the tests of the CUDA
//! and CPU device types: devices whose debug callback records every message,
//! the device of a test of ray tracing, of the reordering of threads, of
//! cooperative vectors, or of cooperative matrices, the CUDA device of a test,
//! the linking of a program, buffers of `float` values and of other 4-byte
//! values, a command buffer that the test submits later, a submission, a
//! compute pass, and a ray tracing pass that run and wait, the kernel that
//! doubles four values, and the check of empty dispatches.

use std::io::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use slang_compiler::{CompileTarget, Component, GlobalSession, LinkedProgram, Session};
use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, CommandBuffer, CommandEncoder, CommandQueue, ComputePipeline,
    DebugMessageSource, DebugMessageType, Device, DeviceDesc, DeviceType, RayTracingPipeline,
    ShaderObject, ShaderTable,
};

/// The device type of the platform, whose backend `slang-rhi-sys` builds.
#[cfg(windows)]
pub(crate) const DEVICE_TYPE: DeviceType = DeviceType::D3d12;
/// The device type of the platform, whose backend `slang-rhi-sys` builds.
#[cfg(not(windows))]
pub(crate) const DEVICE_TYPE: DeviceType = DeviceType::Vulkan;

/// The format of the code of a device of [`DEVICE_TYPE`].
#[cfg(windows)]
pub(crate) const COMPILE_TARGET: CompileTarget = CompileTarget::Dxil;
/// The format of the code of a device of [`DEVICE_TYPE`].
#[cfg(not(windows))]
pub(crate) const COMPILE_TARGET: CompileTarget = CompileTarget::Spirv;

/// The name that slang-rhi gives the graphics API of [`DEVICE_TYPE`].
#[cfg(windows)]
pub(crate) const API: &str = "D3D12";
/// The name that slang-rhi gives the graphics API of [`DEVICE_TYPE`].
#[cfg(not(windows))]
pub(crate) const API: &str = "Vulkan";

/// One message that a debug callback received.
pub(crate) type Message = (DebugMessageType, DebugMessageSource, String);

/// The messages that the debug callback of a device received.
#[derive(Clone, Default)]
pub(crate) struct Messages(Arc<Mutex<Vec<Message>>>);

impl Messages {
    pub(crate) fn all(&self) -> Vec<Message> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn errors(&self) -> Vec<Message> {
        self.all()
            .into_iter()
            .filter(|(kind, _, _)| *kind == DebugMessageType::Error)
            .collect()
    }
}

/// Returns the options of a device of [`DEVICE_TYPE`] whose debug callback records every
/// message in the returned list.
pub(crate) fn options(validation: bool) -> (DeviceDesc, Messages) {
    options_for(DEVICE_TYPE, validation)
}

/// Returns the options of a device of `device_type` whose debug callback
/// records every message in the returned list.
pub(crate) fn options_for(device_type: DeviceType, validation: bool) -> (DeviceDesc, Messages) {
    let messages = Messages::default();
    let record = messages.clone();
    let desc = DeviceDesc::new(GlobalSession::new().expect("Slang creates a global session"))
        .with_device_type(device_type)
        .with_validation(validation)
        .with_debug_callback(move |message| {
            let entry = (
                message.message_type(),
                message.source(),
                message.text().into_owned(),
            );
            let _ignored = writeln!(std::io::stderr(), "slang-rhi message: {entry:?}");
            record
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(entry);
        });
    (desc, messages)
}

/// Opens a device and prints its adapter.
pub(crate) fn open(options: &DeviceDesc) -> Device {
    let device = Device::new(options).expect("slang-rhi opens a device");
    let _ignored = writeln!(
        std::io::stderr(),
        "the test runs on the {API} adapter {}",
        device.info().adapter_name()
    );
    device
}

/// The environment variable that turns the skip of a test of ray tracing on
/// a device without its feature into a failure, which CI sets.
const REQUIRE_RAY_TRACING: &str = "SLANG_RUST_REQUIRE_RAY_TRACING";

/// A feature of ray tracing that a device may lack.
#[derive(Clone, Copy, Debug)]
pub(crate) enum RayTracingFeature {
    AccelerationStructure,
    RayTracing,
    RayQuery,
}

impl RayTracingFeature {
    fn name(self) -> &'static str {
        match self {
            Self::AccelerationStructure => "acceleration-structure",
            Self::RayTracing => "ray-tracing",
            Self::RayQuery => "ray-query",
        }
    }

    fn offered_by(self, device: &Device) -> bool {
        let info = device.info();
        match self {
            Self::AccelerationStructure => info.acceleration_structures(),
            Self::RayTracing => info.ray_tracing(),
            Self::RayQuery => info.ray_queries(),
        }
    }
}

/// Opens the device of the test `test`, which needs the features `needs`, and
/// returns it with the messages of its debug callback, or prints one line
/// and returns `None` to skip the test when the device lacks a feature.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_RAY_TRACING`
/// is `1`, and it fails when no adapter is found or no device opens, as every
/// test of an adapter does.
pub(crate) fn ray_tracing_device(
    test: &str,
    needs: &[RayTracingFeature],
) -> Option<(Device, Messages)> {
    platform_device(test, "ray tracing", REQUIRE_RAY_TRACING, |device| {
        needs
            .iter()
            .find(|feature| !feature.offered_by(device))
            .map(|feature| feature.name())
    })
}

/// Opens the device of the test `test` and returns it with the messages of
/// its debug callback, or skips the test when `missing` names a feature that
/// the device lacks, with one line that calls it a test of `kind`.
///
/// The test fails instead of skipping when the environment variable `require`
/// is `1`.
fn platform_device(
    test: &str,
    kind: &str,
    require: &str,
    missing: impl FnOnce(&Device) -> Option<&'static str>,
) -> Option<(Device, Messages)> {
    let (options, messages) = options(false);
    let device = Device::new(&options).expect("slang-rhi opens a device");
    let adapter = device.info().adapter_name();
    if let Some(feature) = missing(&device) {
        let line =
            format!("slang-rhi {kind} test skipped: {test} needs {feature}, which {adapter} lacks");
        skip_or_fail(&line, require);
        return None;
    }
    let _ignored = writeln!(
        std::io::stderr(),
        "{test} runs on the {API} adapter {adapter}"
    );
    Some((device, messages))
}

/// Prints `line`, which says why a test skips, or fails the test with it when
/// the environment variable `require` is `1`.
fn skip_or_fail(line: &str, require: &str) {
    assert!(
        std::env::var_os(require).is_none_or(|value| value != "1"),
        "{line}, and {require} is 1"
    );
    let _ignored = writeln!(std::io::stderr(), "{line}");
}

/// The environment variable that turns the skip of a test of cooperative
/// vectors on a device without them into a failure, which no CI job sets.
const REQUIRE_COOPERATIVE_VECTORS: &str = "SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS";

/// Opens the device of the test `test`, which needs cooperative vectors, and
/// returns it with the messages of its debug callback, or prints one line
/// and returns `None` to skip the test when the device lacks them.
///
/// The test fails instead of skipping when
/// `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is `1`, and it fails when no
/// adapter is found or no device opens, as every test of an adapter does.
pub(crate) fn cooperative_vector_device(test: &str) -> Option<(Device, Messages)> {
    platform_device(
        test,
        "cooperative vector",
        REQUIRE_COOPERATIVE_VECTORS,
        |device| (!device.info().cooperative_vectors()).then_some("cooperative-vector"),
    )
}

/// The environment variable that turns the skip of a test of cooperative
/// matrices on a device without them into a failure, which no CI job sets.
const REQUIRE_COOPERATIVE_MATRICES: &str = "SLANG_RUST_REQUIRE_COOPERATIVE_MATRICES";

/// Opens the device of the test `test`, which needs cooperative matrices, and
/// returns it with the messages of its debug callback, or prints one line
/// and returns `None` to skip the test when the device lacks them.
///
/// The test fails instead of skipping when
/// `SLANG_RUST_REQUIRE_COOPERATIVE_MATRICES` is `1`, and it fails when no
/// adapter is found or no device opens, as every test of an adapter does.
pub(crate) fn cooperative_matrix_device(test: &str) -> Option<(Device, Messages)> {
    platform_device(
        test,
        "cooperative matrix",
        REQUIRE_COOPERATIVE_MATRICES,
        |device| {
            let support = device.info().cooperative_matrix_support();
            (!support.cooperative_matrix()).then_some("cooperative-matrix")
        },
    )
}

/// Prints `line`, which says why a test of cooperative matrices skips, or
/// fails the test with it when `SLANG_RUST_REQUIRE_COOPERATIVE_MATRICES` is
/// `1`.
pub(crate) fn skip_cooperative_matrices(line: &str) {
    skip_or_fail(line, REQUIRE_COOPERATIVE_MATRICES);
}

/// The environment variable that turns the skip of a test of the reordering
/// of threads on a device without it into a failure, which no CI job sets.
#[cfg(not(windows))]
const REQUIRE_REORDERING: &str = "SLANG_RUST_REQUIRE_SHADER_EXECUTION_REORDERING";

/// Opens the device of the test `test`, which needs the reordering of the
/// threads of a ray generation shader, and returns it with the messages of
/// its debug callback, or prints one line and returns `None` to skip the test
/// when the device lacks it.
///
/// The test fails instead of skipping when
/// `SLANG_RUST_REQUIRE_SHADER_EXECUTION_REORDERING` is `1`, and it fails when
/// no adapter is found or no device opens, as every test of an adapter does.
#[cfg(not(windows))]
pub(crate) fn reordering_device(test: &str) -> Option<(Device, Messages)> {
    platform_device(
        test,
        "shader execution reordering",
        REQUIRE_REORDERING,
        |device| {
            let info = device.info();
            (!info.ray_tracing() || !info.shader_execution_reordering())
                .then_some("shader-execution-reordering")
        },
    )
}

/// The environment variable that turns the skip of a test of the CUDA device
/// without a CUDA adapter into a failure, which no CI job sets.
#[cfg(feature = "cuda")]
const REQUIRE_CUDA: &str = "SLANG_RUST_REQUIRE_CUDA";

/// Opens a CUDA device for the test `test` and returns it with the messages
/// of its debug callback, or prints one line and returns `None` to skip the
/// test when slang-rhi lists no CUDA adapter.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_CUDA` is `1`,
/// and it fails when a CUDA adapter is listed and the device does not open.
#[cfg(feature = "cuda")]
pub(crate) fn cuda_device(test: &str) -> Option<(Device, Messages)> {
    cuda_device_with(test, |desc| desc)
}

/// Opens a CUDA device for the test `test` as [`cuda_device`] does, with the
/// description that `configure` returns.
#[cfg(feature = "cuda")]
pub(crate) fn cuda_device_with(
    test: &str,
    configure: impl FnOnce(DeviceDesc) -> DeviceDesc,
) -> Option<(Device, Messages)> {
    let adapters = slang_rhi::adapters(DeviceType::Cuda).expect("slang-rhi lists the adapters");
    if adapters.is_empty() {
        let line = format!("slang-rhi CUDA test skipped: {test} found no CUDA adapter");
        skip_or_fail(&line, REQUIRE_CUDA);
        return None;
    }
    let (options, messages) = options_for(DeviceType::Cuda, false);
    let device = Device::new(&configure(options)).expect("slang-rhi opens a CUDA device");
    let _ignored = writeln!(
        std::io::stderr(),
        "{test} runs on the CUDA adapter {}",
        device.info().adapter_name()
    );
    Some((device, messages))
}

/// The environment variable that names the directory of the OptiX headers of
/// the tests of OptiX, which the recipe `test-rhi` sets.
#[cfg(feature = "optix")]
const OPTIX_INCLUDE_DIR: &str = "SLANG_RUST_OPTIX_INCLUDE_DIR";

/// Returns the directory of the OptiX headers that
/// `SLANG_RUST_OPTIX_INCLUDE_DIR` names, and fails the test when it is unset.
#[cfg(feature = "optix")]
pub(crate) fn optix_include_dir() -> std::path::PathBuf {
    std::env::var_os(OPTIX_INCLUDE_DIR).map_or_else(
        || {
            panic!(
                "{OPTIX_INCLUDE_DIR} is not set, so the test has no directory of the OptiX headers"
            )
        },
        std::path::PathBuf::from,
    )
}

/// Loads `source` into `session` and links its entry point `main`.
pub(crate) fn link(session: &Session, name: &str, source: &str) -> LinkedProgram {
    link_entry(session, name, source, "main")
}

/// Loads `source` into `session` and links its entry point `entry`.
pub(crate) fn link_entry(
    session: &Session,
    name: &str,
    source: &str,
    entry: &str,
) -> LinkedProgram {
    link_all(session, name, source, &[entry])
}

/// Loads `source` into `session` as the module `name` and links it with its
/// entry points `entry_points`.
pub(crate) fn link_all(
    session: &Session,
    name: &str,
    source: &str,
    entry_points: &[&str],
) -> LinkedProgram {
    let module = session
        .load_module_from_source(name, format!("{name}.slang"), source)
        .expect("the source compiles")
        .into_value();
    let entry_points: Vec<_> = entry_points
        .iter()
        .map(|entry| module.entry_point(entry).expect("the entry point exists"))
        .collect();
    let mut parts = vec![Component::Module(&module)];
    parts.extend(entry_points.iter().map(Component::EntryPoint));
    session
        .compose(&parts)
        .expect("the parts compose")
        .into_value()
        .link()
        .expect("the program links")
        .into_value()
}

/// Creates the compute pipeline of the entry point `main` of `source`.
pub(crate) fn pipeline(device: &Device, name: &str, source: &str) -> ComputePipeline {
    pipeline_entry(device, name, source, "main")
}

/// Creates the compute pipeline of the entry point `entry` of `source`.
pub(crate) fn pipeline_entry(
    device: &Device,
    name: &str,
    source: &str,
    entry: &str,
) -> ComputePipeline {
    let linked = link_entry(device.slang_session(), name, source, entry);
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    device
        .create_compute_pipeline(&program)
        .expect("slang-rhi creates the compute pipeline")
}

/// Records commands with `commands` and returns the finished command buffer,
/// which the caller submits.
pub(crate) fn record(
    queue: &CommandQueue,
    commands: impl FnOnce(&mut CommandEncoder),
) -> CommandBuffer {
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    commands(&mut encoder);
    encoder.finish().expect("the encoder finishes")
}

/// Records commands with `commands`, submits them to `queue`, and waits for
/// the queue.
pub(crate) fn submit(queue: &CommandQueue, commands: impl FnOnce(&mut CommandEncoder)) {
    queue
        .submit([record(queue, commands)])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
}

/// Records a compute pass that binds `pipeline`, lets `set` set its
/// parameters, and dispatches `thread_groups`.
pub(crate) fn record_run(
    encoder: &mut CommandEncoder,
    pipeline: &ComputePipeline,
    thread_groups: [u32; 3],
    set: impl FnOnce(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
) {
    encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(pipeline, |root| set(root))?;
            pass.dispatch(thread_groups)
        })
        .expect("the pass records");
}

/// Records the pass of [`record_run`], submits it, and waits for the queue.
pub(crate) fn run(
    device: &Device,
    pipeline: &ComputePipeline,
    thread_groups: [u32; 3],
    set: impl FnOnce(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
) {
    submit(
        &device.queue().expect("the device has a queue"),
        |encoder| record_run(encoder, pipeline, thread_groups, set),
    );
}

/// Records a ray tracing pass that binds `pipeline` and `table`, lets `set`
/// set its parameters, and dispatches `extent` rays from the ray generation
/// record `ray_generation`.
pub(crate) fn record_rays(
    encoder: &mut CommandEncoder,
    (pipeline, table, ray_generation): (&RayTracingPipeline, &ShaderTable, u32),
    extent: [u32; 3],
    set: impl FnOnce(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
) {
    encoder
        .ray_tracing_pass(|pass| {
            pass.bind_pipeline(pipeline, table, |root| set(root))?;
            pass.dispatch_rays(ray_generation, extent)
        })
        .expect("the pass records");
}

/// Records the pass of [`record_rays`] with `encoder`, submits the encoder to
/// `queue`, and waits for the queue.
pub(crate) fn run_rays(
    queue: &CommandQueue,
    mut encoder: CommandEncoder,
    program: (&RayTracingPipeline, &ShaderTable, u32),
    extent: [u32; 3],
    set: impl FnOnce(&mut ShaderObject<'_>) -> slang_rhi::Result<()>,
) {
    record_rays(&mut encoder, program, extent, set);
    queue
        .submit([encoder.finish().expect("the encoder finishes")])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
}

/// Sets the parameter or field `name` of `object` to the bytes of `values`.
pub(crate) fn set_floats(
    object: &mut ShaderObject<'_>,
    name: &str,
    values: &[f32],
) -> slang_rhi::Result<()> {
    let offset = object.offset_of(name)?;
    object.set_data(offset, &bytes(values))
}

/// Binds `buffer` to the parameter `name` of `object`.
pub(crate) fn set_buffer(
    object: &mut ShaderObject<'_>,
    name: &str,
    buffer: &Buffer,
) -> slang_rhi::Result<()> {
    let offset = object.offset_of(name)?;
    object.set_buffer(offset, buffer)
}

/// Links the entry point `entry` of `source` in `session` and returns the
/// layout of the program as JSON and the code of the entry point for the one
/// target of the session.
#[cfg(any(feature = "cpu", feature = "cuda"))]
pub(crate) fn compiled(
    session: &Session,
    name: &str,
    source: &str,
    entry: &str,
) -> (String, Vec<u8>) {
    let linked = link_entry(session, name, source, entry);
    let target = session.target_index(0).expect("the session has a target");
    let layout = linked
        .layout(target)
        .expect("Slang reflects the program")
        .into_value()
        .to_json()
        .expect("Slang writes the layout");
    let code = linked
        .entry_point_code(0, target)
        .expect("Slang generates the code")
        .into_value()
        .as_bytes()
        .to_vec();
    (layout, code)
}

pub(crate) fn bytes(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

pub(crate) fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| f32::from_le_bytes(*word))
        .collect()
}

/// Creates a buffer of `values` that a kernel writes and the test reads back.
pub(crate) fn float_buffer(device: &Device, values: &[f32]) -> Buffer {
    float_buffer_with(device, values, BufferUsage::empty())
}

/// Creates a buffer of `values` as [`float_buffer`] does, with the uses
/// `usage` as well.
pub(crate) fn float_buffer_with(device: &Device, values: &[f32], usage: BufferUsage) -> Buffer {
    let data = bytes(values);
    let size = u64::try_from(data.len()).expect("the size fits");
    let desc = BufferDesc::new(
        size,
        BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE | usage,
    )
    .with_element_size(4);
    device
        .create_buffer(&desc, Some(&data))
        .expect("slang-rhi creates the buffer")
}

/// Creates a buffer of the 4-byte values of `data`, which a shader reads.
pub(crate) fn shader_buffer(device: &Device, data: &[u8]) -> Buffer {
    let size = u64::try_from(data.len()).expect("the size fits");
    let desc = BufferDesc::new(size, BufferUsage::SHADER_RESOURCE).with_element_size(4);
    device
        .create_buffer(&desc, Some(data))
        .expect("slang-rhi creates the buffer")
}

pub(crate) fn read(device: &Device, buffer: &Buffer) -> Vec<f32> {
    floats(&read_bytes(device, buffer))
}

pub(crate) fn read_bytes(device: &Device, buffer: &Buffer) -> Vec<u8> {
    let mut data = vec![0; usize::try_from(buffer.size()).expect("the size fits")];
    device
        .read_buffer(buffer, 0, &mut data)
        .expect("slang-rhi reads the buffer");
    data
}

pub(crate) const DOUBLE: &str = r#"
RWStructuredBuffer<float> values;
uniform float factor;

[shader("compute")]
[numthreads(4, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    values[thread.x] = values[thread.x] * factor;
}
"#;

/// Runs the kernel `DOUBLE` with the factor 2 on four values and returns the
/// result.
pub(crate) fn double(device: &Device) -> Vec<f32> {
    double_with(device, &pipeline(device, "double", DOUBLE))
}

/// Runs `pipeline`, a pipeline of the kernel `DOUBLE`, as `double` does.
pub(crate) fn double_with(device: &Device, pipeline: &ComputePipeline) -> Vec<f32> {
    let values = float_buffer(device, &[1.0, 2.0, 3.0, 4.0]);
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(pipeline, |root| {
                let factor = root.offset_of("factor")?;
                root.set_data(factor, &2.0_f32.to_le_bytes())?;
                let target = root.offset_of("values")?;
                root.set_buffer(target, &values)
            })?;
            pass.dispatch([1, 1, 1])
        })
        .expect("the pass records");
    let commands = encoder.finish().expect("the encoder finishes");
    queue
        .submit([commands])
        .expect("the queue receives the work");
    queue.wait_on_host().expect("the queue finishes the work");
    read(device, &values)
}

/// Dispatches a kernel that adds 1 to a value with a count of 0 along each
/// axis in turn and then with one group, all in one compute pass, and asserts
/// that the kernel ran once.
pub(crate) fn assert_empty_dispatches_run_nothing(device: &Device) {
    const INCREMENT: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = values[0] + 1.0;
}
"#;
    let pipeline = pipeline_entry(device, "increment", INCREMENT, "computeMain");
    let values = float_buffer(device, &[4.0]);
    submit(
        &device.queue().expect("the device has a queue"),
        |encoder| {
            encoder
                .compute_pass(|pass| {
                    pass.bind_pipeline(&pipeline, |root| set_buffer(root, "values", &values))?;
                    for groups in [[0, 1, 1], [1, 0, 1], [1, 1, 0], [1, 1, 1]] {
                        pass.dispatch(groups)?;
                    }
                    slang_rhi::Result::Ok(())
                })
                .expect("the pass records");
        },
    );
    assert_eq!(read(device, &values), [5.0]);
}
