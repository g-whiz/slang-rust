#[cfg(feature = "rhi")]
use std::io::Write as _;
use std::path::PathBuf;

use slango::{
    AdapterSelection, Buffer, BufferElement, Device, DeviceOptions, FilterMode, Kernel, Module,
    RenderPipeline, RenderPipelineOptions, Sampler, SamplerOptions, Texture, TextureFormat,
};

/// The name of the backend of the build, which every device of the tests
/// runs on and the output of every test names.
#[cfg(feature = "wgpu")]
pub(crate) const BACKEND: &str = "wgpu";
#[cfg(feature = "rhi")]
pub(crate) const BACKEND: &str = "rhi";

/// Creates a device of the backend of the build with the options that
/// `configure` sets on the default options, and prints the backend, the
/// device type, and the adapter, which the output of a failed test then
/// shows.
pub(crate) fn device_with(configure: impl FnOnce(&mut DeviceOptions)) -> Device {
    let mut options = DeviceOptions::default();
    configure(&mut options);
    let device_type = options.device_type;
    let device = Device::new(&options).unwrap_or_else(|error| {
        panic!("a device of the backend {BACKEND} and the type {device_type:?}: {error:?}")
    });
    println!(
        "slango gpu test backend: {BACKEND}, device type: {device_type:?}, adapter: {}",
        device.adapter_name()
    );
    #[cfg(feature = "unstable-wgpu-30")]
    {
        let wgpu_device = slango::wgpu_30::device(&device);
        println!(
            "slango gpu test adapter: {:?}, immediates: {}, max immediate size: {}",
            wgpu_device.adapter_info(),
            wgpu_device.features().contains(wgpu::Features::IMMEDIATES),
            wgpu_device.limits().max_immediate_size
        );
    }
    device
}

/// Creates a device of the backend of the build on the selected adapter, as
/// [`device_with`] does.
pub(crate) fn device_on(adapter: AdapterSelection) -> Device {
    device_with(|options| options.adapter = adapter)
}

/// Prints `line`, the line of a skipped test, or fails the test with it when
/// the environment variable `require` is `1`.
#[cfg(feature = "rhi")]
fn skip_unless_required(require: &str, line: &str) {
    assert!(
        std::env::var_os(require).is_none_or(|value| value != "1"),
        "{line}, and {require} is 1"
    );
    println!("{line}");
}

/// The environment variable that makes a test of ray tracing fail instead of
/// skipping on a device that lacks a feature that it needs.
#[cfg(feature = "rhi")]
const REQUIRE_RAY_TRACING: &str = "SLANG_RUST_REQUIRE_RAY_TRACING";

/// A part of ray tracing that a test needs of its device.
#[cfg(feature = "rhi")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RayTracingFeature {
    AccelerationStructures,
    Pipelines,
    RayQueries,
    Spheres,
    LinearSweptSpheres,
    OpacityMicromaps,
}

#[cfg(feature = "rhi")]
impl RayTracingFeature {
    fn offered_by(self, support: slango::RayTracingSupport) -> bool {
        match self {
            Self::AccelerationStructures => support.acceleration_structures(),
            Self::Pipelines => support.pipelines(),
            Self::RayQueries => support.ray_queries(),
            Self::Spheres => support.spheres(),
            Self::LinearSweptSpheres => support.linear_swept_spheres(),
            Self::OpacityMicromaps => support.opacity_micromaps(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::AccelerationStructures => "acceleration structures",
            Self::Pipelines => "ray tracing pipelines",
            Self::RayQueries => "ray queries",
            Self::Spheres => "spheres",
            Self::LinearSweptSpheres => "linear swept spheres",
            Self::OpacityMicromaps => "opacity micromaps",
        }
    }
}

/// The features that `SLANG_RUST_REQUIRE_RAY_TRACING` does not require of the
/// default adapter, because the software adapters of continuous integration do
/// not all offer them.
#[cfg(feature = "rhi")]
const OPTIONAL_ON_THE_DEFAULT_ADAPTER: &[RayTracingFeature] = &[
    RayTracingFeature::Spheres,
    RayTracingFeature::LinearSweptSpheres,
    RayTracingFeature::OpacityMicromaps,
];

/// Creates the device of the tests on the default adapter for the test of
/// ray tracing `test`, or prints the line of a skip and returns `None` when
/// the device lacks a feature of `needs`.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_RAY_TRACING`
/// is `1`, as it is in continuous integration, unless the device lacks only
/// spheres, linear swept spheres, or opacity micromaps. It fails as every test of
/// the tier does when it finds no adapter or the device does not open.
#[cfg(feature = "rhi")]
pub(crate) fn ray_tracing_device(test: &str, needs: &[RayTracingFeature]) -> Option<Device> {
    with_ray_tracing(
        test,
        device_on(AdapterSelection::Default),
        needs,
        OPTIONAL_ON_THE_DEFAULT_ADAPTER,
    )
}

/// Returns `device` for the test of ray tracing `test`, or prints the line
/// of a skip and returns `None` when the device lacks a feature of `needs`.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_RAY_TRACING` is
/// `1` and the device lacks a feature that is not among `optional`.
#[cfg(feature = "rhi")]
fn with_ray_tracing(
    test: &str,
    device: Device,
    needs: &[RayTracingFeature],
    optional: &[RayTracingFeature],
) -> Option<Device> {
    let support = device.ray_tracing_support();
    let missing = |required| {
        needs
            .iter()
            .find(|feature| optional.contains(feature) != required && !feature.offered_by(support))
    };
    let line = |feature: &RayTracingFeature| {
        format!(
            "slango ray tracing test skipped: {test} needs {}, which {} lacks",
            feature.name(),
            device.adapter_name()
        )
    };
    if let Some(feature) = missing(true) {
        skip_unless_required(REQUIRE_RAY_TRACING, &line(feature));
    } else if let Some(feature) = missing(false) {
        println!("{}", line(feature));
    } else {
        return Some(device);
    }
    None
}

/// Returns the parameter that each run on the default adapter leaves out of a shader
/// with the constant buffer `constants` and the global uniform `whole`, or `None` for
/// a run of the full shader, and prints the reason when no run has both.
pub(crate) fn left_out_parameters() -> &'static [Option<&'static str>] {
    if cfg!(all(feature = "rhi", target_os = "windows")) {
        println!(
            "skipped: the run with both parameters, because slang-rhi fails to create the pipeline of a shader with a constant buffer and a global uniform on Direct3D 12"
        );
        return &[Some("whole"), Some("constants")];
    }
    &[None]
}

/// Returns the shader `source` without the lines that name `parameter`.
pub(crate) fn without_parameter(source: &str, parameter: Option<&str>) -> String {
    source
        .lines()
        .filter(|line| parameter.is_none_or(|name| !line.contains(name)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Creates the device of the tests on the default adapter for the test of
/// bindless resources `test`, or prints the line of a skip and returns `None`
/// when the device offers none.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_BINDLESS` is
/// `1`, and it fails as every test of the tier does when it finds no adapter
/// or the device does not open.
#[cfg(feature = "rhi")]
pub(crate) fn bindless_device(test: &str) -> Option<Device> {
    with_bindless(test, device_on(AdapterSelection::Default))
}

/// Returns `device` for the test of bindless resources `test`, or prints the
/// line of a skip and returns `None` when the device offers none, as
/// [`bindless_device`] does.
#[cfg(feature = "rhi")]
pub(crate) fn with_bindless(test: &str, device: Device) -> Option<Device> {
    if device.supports_bindless() {
        return Some(device);
    }
    skip_unless_required(
        "SLANG_RUST_REQUIRE_BINDLESS",
        &format!(
            "slango bindless test skipped: {test} needs bindless resources, which {} lacks",
            device.adapter_name()
        ),
    );
    None
}

/// Creates the device of the tests on the default adapter for the test of
/// ray tracing through handles `test`, which skips as [`bindless_device`] does
/// and as [`ray_tracing_device`] does for the features `needs`.
#[cfg(feature = "rhi")]
pub(crate) fn bindless_ray_tracing_device(
    test: &str,
    needs: &[RayTracingFeature],
) -> Option<Device> {
    with_ray_tracing(
        test,
        bindless_device(test)?,
        needs,
        OPTIONAL_ON_THE_DEFAULT_ADAPTER,
    )
}

/// Returns the path and the file version of the `d3d10warp.dll` in this process
/// when `adapter` is the software adapter of Direct3D 12, or `None` on another
/// adapter and when PowerShell gives neither.
#[cfg(feature = "rhi")]
fn loaded_warp(adapter: &str) -> Option<(String, String)> {
    if !cfg!(windows) || adapter != "Microsoft Basic Render Driver" {
        return None;
    }
    let command = format!(
        "Get-Process -Id {} | Select-Object -ExpandProperty Modules | Where-Object ModuleName -eq 'd3d10warp.dll' | ForEach-Object {{ $_.FileName + '|' + $_.FileVersionInfo.FileVersion }}",
        std::process::id()
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &command])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let (path, version) = text.lines().next()?.split_once('|')?;
    Some((path.to_owned(), version.trim().to_owned()))
}

/// Returns whether the WARP of the file version `version` reads zeros through
/// handles in closest-hit and miss shaders.
///
/// The WARP package has versions such as `1.0.14.0`. Its release 1.0.13 reads
/// zeros, and 1.0.14 reads the right values. The WARP of Windows has the version
/// of Windows. The version 10.0.26100.33648 reads zeros, and no other WARP of
/// Windows was tested, so the function gives `true` up to the build 26100 and
/// `false` for a newer one. A version of another form gives `false`, so that a
/// test runs on it.
#[cfg(feature = "rhi")]
pub(crate) fn warp_reads_zeros_in_hit_and_miss_shaders(version: &str) -> bool {
    let numbers: Vec<u32> = version
        .split(['.', ' '])
        .map_while(|number| number.parse().ok())
        .collect();
    match numbers[..] {
        [1, 0, release, ..] => release < 14,
        [10, 0, build, ..] => build <= 26100,
        _ => false,
    }
}

/// Prints one line and returns `true` when the test `test` cannot run, because
/// the adapter of `device` is a WARP that reads zeros through handles in
/// closest-hit and miss shaders.
#[cfg(feature = "rhi")]
pub(crate) fn skips_on_old_warp(device: &Device, test: &str) -> bool {
    let warp = loaded_warp(device.adapter_name());
    let Some((path, version)) = warp else {
        return false;
    };
    let _ignored = writeln!(
        std::io::stderr(),
        "{test} found the WARP {version} at {path}"
    );
    if !warp_reads_zeros_in_hit_and_miss_shaders(&version) {
        return false;
    }
    let _ignored = writeln!(
        std::io::stderr(),
        "slango bindless test skipped: {test} needs a WARP that reads through handles in closest-hit and miss shaders, as the package does from 1.0.14 on, and this one is {version}"
    );
    true
}

/// The environment variable that makes a test of cooperative vectors fail
/// instead of skipping on a device that lacks a part that it needs.
#[cfg(feature = "rhi")]
const REQUIRE_COOPERATIVE_VECTORS: &str = "SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS";

/// A part of cooperative vectors that a test needs of its device.
#[cfg(feature = "rhi")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum CooperativePart {
    Products,
    Training,
}

/// Creates the device of the tests on the default adapter for the test of
/// cooperative vectors `test`, or prints the line of a skip and returns
/// `None` when the device lacks `part`.
///
/// The test fails instead of skipping when
/// `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is `1`, and it fails as every
/// test of the tier does when it finds no adapter or the device does not
/// open.
#[cfg(feature = "rhi")]
pub(crate) fn cooperative_device(test: &str, part: CooperativePart) -> Option<Device> {
    let device = device_on(AdapterSelection::Default);
    let support = device.cooperative_vector_support();
    let (offered, name) = match part {
        CooperativePart::Products => (support.inferencing(), "cooperative vectors"),
        CooperativePart::Training => (support.training(), "training with cooperative vectors"),
    };
    if offered {
        return Some(device);
    }
    skip_unless_required(
        REQUIRE_COOPERATIVE_VECTORS,
        &format!(
            "slango cooperative vector test skipped: {test} needs {name}, which {} lacks",
            device.adapter_name()
        ),
    );
    None
}

/// The environment variable that makes a test of the CUDA device fail
/// instead of skipping when slang-rhi lists no CUDA adapter.
#[cfg(feature = "cuda")]
const REQUIRE_CUDA: &str = "SLANG_RUST_REQUIRE_CUDA";

/// Creates a device of the type `DeviceType::Cuda` on the CUDA adapter that
/// slang-rhi chooses for the test `test`, or prints the line of a skip and
/// returns `None` when slang-rhi lists no CUDA adapter.
///
/// The test fails instead of skipping when `SLANG_RUST_REQUIRE_CUDA` is `1`,
/// and it fails when the device does not open.
#[cfg(feature = "cuda")]
pub(crate) fn cuda_device(test: &str) -> Option<Device> {
    cuda_device_with(test, |_| {})
}

/// Creates a device of the type `DeviceType::Cuda` for the test `test` as
/// [`cuda_device`] does. It calls `configure` on the options only when
/// slang-rhi lists a CUDA adapter.
#[cfg(feature = "cuda")]
pub(crate) fn cuda_device_with(
    test: &str,
    configure: impl FnOnce(&mut DeviceOptions),
) -> Option<Device> {
    let adapters = slang_rhi::adapters(slang_rhi::DeviceType::Cuda)
        .expect("slang-rhi lists the CUDA adapters");
    if adapters.is_empty() {
        skip_unless_required(
            REQUIRE_CUDA,
            &format!("slango CUDA test skipped: {test} found no CUDA adapter"),
        );
        return None;
    }
    Some(device_with(|options| {
        options.device_type = slango::DeviceType::Cuda;
        configure(options);
    }))
}

/// The environment variable that names the directory of the OptiX headers
/// of the tests of OptiX, which the recipe `test-rhi` sets.
#[cfg(feature = "optix")]
const OPTIX_INCLUDE_DIR: &str = "SLANG_RUST_OPTIX_INCLUDE_DIR";

/// Creates a device of the type `DeviceType::Cuda` with the OptiX headers
/// that `SLANG_RUST_OPTIX_INCLUDE_DIR` names for the test of OptiX `test`,
/// as [`cuda_device`] does, or prints the line of a skip and returns `None`
/// when the device lacks a feature of `needs`.
///
/// The test fails instead of skipping for every feature of `needs` when
/// `SLANG_RUST_REQUIRE_RAY_TRACING` is `1`. It also fails when slang-rhi lists
/// a CUDA adapter and `SLANG_RUST_OPTIX_INCLUDE_DIR` is unset.
#[cfg(feature = "optix")]
pub(crate) fn optix_device(test: &str, needs: &[RayTracingFeature]) -> Option<Device> {
    let device = cuda_device_with(test, |options| {
        let dir = std::env::var_os(OPTIX_INCLUDE_DIR).unwrap_or_else(|| {
            panic!(
                "{OPTIX_INCLUDE_DIR} is not set, so the test has no directory of the OptiX headers"
            )
        });
        options.optix_include_dir = Some(PathBuf::from(dir));
    })?;
    with_ray_tracing(test, device, needs, &[])
}

/// Creates a device of the type `DeviceType::Cpu`, as [`device_with`] does.
#[cfg(feature = "cpu")]
pub(crate) fn cpu_device() -> Device {
    device_with(|options| options.device_type = slango::DeviceType::Cpu)
}

/// Returns the information of a device of slang-rhi of the platform's
/// graphics API on the adapter that slang-rhi chooses, which the devices of
/// the tests also use, with the limits that the crate checks.
#[cfg(feature = "rhi")]
pub(crate) fn rhi_device_info() -> slang_rhi::DeviceInfo {
    let desc = slang_rhi::DeviceDesc::new(
        slang_compiler::GlobalSession::new().expect("a global session of Slang"),
    )
    .with_device_type(if cfg!(target_os = "windows") {
        slang_rhi::DeviceType::D3d12
    } else {
        slang_rhi::DeviceType::Vulkan
    });
    slang_rhi::Device::new(&desc)
        .expect("a device of slang-rhi")
        .info()
        .clone()
}

#[cfg(feature = "wgpu")]
pub(crate) fn instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    })
}

#[cfg(feature = "unstable-wgpu-30")]
pub(crate) fn assert_limits_follow_the_adapter(device: &Device) {
    let wgpu_device = slango::wgpu_30::device(device);
    let info = wgpu_device.adapter_info();
    let adapter = pollster::block_on(instance().enumerate_adapters(wgpu::Backends::PRIMARY))
        .into_iter()
        .find(|adapter| adapter.get_info() == info)
        .expect("the adapter of the device among the adapters of a new instance");
    let offered = adapter.features().contains(wgpu::Features::IMMEDIATES);
    assert_eq!(
        wgpu_device.features().contains(wgpu::Features::IMMEDIATES),
        offered
    );
    let limits = adapter.limits();
    let expected = wgpu::Limits {
        max_immediate_size: if offered {
            limits.max_immediate_size
        } else {
            0
        },
        max_storage_buffers_per_shader_stage: limits.max_storage_buffers_per_shader_stage,
        max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
        max_buffer_size: limits.max_buffer_size,
        ..wgpu::Limits::default()
    };
    assert_eq!(wgpu_device.limits(), expected);
}

#[cfg(feature = "unstable-wgpu-30")]
pub(crate) fn device_without_immediates() -> Device {
    let adapter =
        pollster::block_on(instance().request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("an adapter");
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("a device without optional features");
    assert!(!device.features().contains(wgpu::Features::IMMEDIATES));
    slango::wgpu_30::from_device_and_queue(device, queue)
}

pub(crate) fn load(device: &Device, source: &str) -> Module {
    device
        .load_module_from_source("kernels", source)
        .expect("the module loads")
}

/// Asserts that `error` is an invalid argument whose text is `start`, the
/// words `, and its parameters are `, and the paths `parameters` in backquotes
/// in any order, because the order differs between the targets of Slang.
pub(crate) fn assert_lists_parameters(error: &slango::Error, start: &str, parameters: &[&str]) {
    assert_eq!(error.kind(), slango::ErrorKind::InvalidArgument, "{error}");
    let text = error.to_string();
    let (before, list) = text
        .split_once(", and its parameters are ")
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(before, start);
    let mut listed: Vec<&str> = list.split(", ").collect();
    listed.sort_unstable();
    let mut expected: Vec<String> = parameters.iter().map(|path| format!("`{path}`")).collect();
    expected.sort_unstable();
    assert_eq!(listed, expected);
}

pub(crate) fn shader(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("slango")
        .join("shaders")
        .join(name)
}

pub(crate) fn kernel(device: &Device, source: &str, name: &str) -> Kernel {
    load(device, source)
        .kernel(name)
        .expect("the kernel exists")
        .clone()
}

/// Returns the pixel at column `x` and row `y`, counted from the top-left,
/// of the pixels of a texture `width` pixels wide.
pub(crate) fn pixel_at(pixels: &[[u8; 4]], width: u32, x: u32, y: u32) -> [u8; 4] {
    let index = usize::try_from(y * width + x).expect("an index of a pixel");
    *pixels.get(index).expect("the pixel lies in the texture")
}

/// Asserts that each channel of `actual` differs from `expected` by at most
/// `tolerance` steps of 1/255.
pub(crate) fn assert_near(actual: [u8; 4], expected: [u8; 4], tolerance: u8, what: &str) {
    let near = actual
        .iter()
        .zip(&expected)
        .all(|(&actual, &expected)| actual.abs_diff(expected) <= tolerance);
    assert!(
        near,
        "{what}: expected {expected:?} within {tolerance}, found {actual:?}"
    );
}

/// A module whose vertex entry point `vsMain` takes a position in clip space
/// and a colour for each vertex, and whose fragment entry point `fsMain`
/// writes the interpolated colour.
pub(crate) const FLAT: &str = r#"
struct VIn { float3 position : POSITION; float4 colour : COLOR; };
struct VOut { float4 position : SV_Position; float4 colour : COLOR; };

[shader("vertex")]
VOut vsMain(VIn input)
{
    VOut output;
    output.position = float4(input.position, 1.0);
    output.colour = input.colour;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return input.colour;
}
"#;

/// The vertex buffers of triangles of [`FLAT`], with three vertices for
/// each triangle and one colour for all three.
pub(crate) struct Triangles {
    pub(crate) positions: Buffer<[f32; 3]>,
    pub(crate) colours: Buffer<[f32; 4]>,
    pub(crate) vertices: u32,
}

impl Triangles {
    pub(crate) fn new(device: &Device, triangles: &[([[f32; 3]; 3], [f32; 4])]) -> Self {
        let positions: Vec<[f32; 3]> = triangles.iter().flat_map(|(corners, _)| *corners).collect();
        let colours: Vec<[f32; 4]> = triangles
            .iter()
            .flat_map(|(_, colour)| [*colour; 3])
            .collect();
        Self {
            positions: Buffer::from_slice(device, &positions).expect("the positions"),
            colours: Buffer::from_slice(device, &colours).expect("the colours"),
            vertices: u32::try_from(positions.len()).expect("a count of vertices"),
        }
    }

    /// Draws the triangles with `pipeline`, a pipeline of [`FLAT`], into
    /// `target`, cleared to `clear` first when it is given.
    pub(crate) fn draw(
        &self,
        pipeline: &RenderPipeline,
        target: &Texture,
        clear: Option<[f32; 4]>,
    ) -> slango::Result<()> {
        let mut draw = pipeline.draw();
        draw.vertex("input.position", &self.positions)
            .vertex("input.colour", &self.colours)
            .target(target);
        if let Some(colour) = clear {
            draw.clear(colour);
        }
        draw.submit(self.vertices)
    }
}

pub(crate) const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
pub(crate) const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
pub(crate) const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
pub(crate) const RED_PIXEL: [u8; 4] = [255, 0, 0, 255];
pub(crate) const GREEN_PIXEL: [u8; 4] = [0, 255, 0, 255];
pub(crate) const BLUE_PIXEL: [u8; 4] = [0, 0, 255, 255];

pub(crate) fn render_pipeline(
    device: &Device,
    source: &str,
    options: &RenderPipelineOptions,
) -> RenderPipeline {
    RenderPipeline::new(&load(device, source), "vsMain", "fsMain", options)
        .expect("the render pipeline")
}

/// Returns the pipeline of the drawing example of the crate documentation,
/// from the shader file `quad.slang`.
pub(crate) fn quad_pipeline(device: &Device) -> RenderPipeline {
    RenderPipeline::new(
        &device
            .load_module(shader("quad.slang"))
            .expect("the module loads"),
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )
    .expect("the render pipeline")
}

pub(crate) fn texture(device: &Device, size: [u32; 2], format: TextureFormat) -> Texture {
    Texture::zeroed(device, size, format).expect("a texture")
}

pub(crate) fn buffer<T: BufferElement>(device: &Device, elements: &[T]) -> Buffer<T> {
    Buffer::from_slice(device, elements).expect("a buffer")
}

pub(crate) fn read(texture: &Texture) -> Vec<[u8; 4]> {
    texture.read().expect("the pixels")
}

pub(crate) fn sampler(device: &Device, filter: FilterMode) -> Sampler {
    let options = SamplerOptions::default().with_filter(filter);
    Sampler::new(device, &options).expect("a sampler")
}

/// A kernel that takes a constant buffer with a matrix, an array, and `bool` values, a
/// parameter block with a value and a buffer, structured buffers, and
/// `uniform` parameters of its entry point, among them a `bool`.
#[cfg(any(feature = "cuda", feature = "cpu"))]
const EVERY_KIND: &str = r#"
struct Params { float gain; float3x3 rotation; uint flags[3]; bool on; bool off; bool3 mask; };
struct Block { float weight; RWStructuredBuffer<float> extra; };

StructuredBuffer<float4> inputs;
RWStructuredBuffer<float> results;
ConstantBuffer<Params> params;
ParameterBlock<Block> block;

[shader("compute")]
[numthreads(1, 1, 1)]
void every(uint3 id : SV_DispatchThreadID, uniform float bias, uniform int2 offset, uniform bool flip)
{
    float3 turned = mul(params.rotation, inputs[0].xyz);
    results[0] = turned.x;
    results[1] = turned.y;
    results[2] = turned.z;
    results[3] = params.gain + bias;
    results[4] = float(params.flags[0] + params.flags[1] * 10 + params.flags[2] * 100);
    results[5] = block.weight + float(offset.x - offset.y);
    results[6] = (params.on ? 1.0 : 0.0) + (params.off ? 2.0 : 0.0) + (flip ? 4.0 : 0.0);
    results[7] = (params.mask.x ? 1.0 : 0.0) + (params.mask.y ? 2.0 : 0.0) + (params.mask.z ? 4.0 : 0.0);
    block.extra[0] = inputs[1].w;
}
"#;

/// Calls the kernel of [`EVERY_KIND`] on `device` and checks that each value
/// and buffer reached it, the `bool` values among them.
#[cfg(any(feature = "cuda", feature = "cpu"))]
pub(crate) fn assert_every_kind_of_parameter_reaches_the_kernel(device: &Device) {
    let kernel = kernel(device, EVERY_KIND, "every");
    let inputs = Buffer::from_slice(device, &[[1.0_f32, 2.0, 3.0, 0.0], [0.0, 0.0, 0.0, 9.0]])
        .expect("the inputs");
    let results = Buffer::<f32>::zeroed(device, 8).expect("the results");
    let extra = Buffer::<f32>::zeroed(device, 1).expect("the extra buffer");
    kernel
        .call()
        .bind("inputs", &inputs)
        .bind("results", &results)
        .set("params.gain", 3.0_f32)
        .set(
            "params.rotation",
            [[0.0_f32, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        )
        .set("params.flags", [1_u32, 2, 3])
        .set("params.on", true)
        .set("params.off", false)
        .set("params.mask", [true, false, true])
        .set("block.weight", 7.0_f32)
        .bind("block.extra", &extra)
        .set("bias", 0.5_f32)
        .set("offset", [5_i32, 2])
        .set("flip", true)
        .dispatch([1, 1, 1])
        .expect("the kernel runs");
    assert_eq!(
        results.read().expect("the results"),
        [2.0, 1.0, 3.0, 3.5, 321.0, 10.0, 5.0, 5.0]
    );
    assert_eq!(extra.read().expect("the extra buffer"), [9.0]);
}

/// A kernel that declares a buffer that it does not read.
#[cfg(any(feature = "cuda", feature = "cpu"))]
const UNREAD: &str = r#"
RWStructuredBuffer<float> results;
RWStructuredBuffer<float> spare;

[shader("compute")]
[numthreads(1, 1, 1)]
void fill(uint3 id : SV_DispatchThreadID, uniform float value) { results[0] = value; }
"#;

/// Checks that the kernel of [`UNREAD`] on `device` needs its unread buffer,
/// because the load takes every declared parameter as used there, and runs
/// once the buffer is bound.
#[cfg(any(feature = "cuda", feature = "cpu"))]
pub(crate) fn assert_a_kernel_needs_a_parameter_that_it_does_not_read(device: &Device) {
    let kernel = kernel(device, UNREAD, "fill");
    let results = Buffer::<f32>::zeroed(device, 1).expect("the results");
    let spare = Buffer::<f32>::zeroed(device, 1).expect("the spare buffer");
    let mut call = kernel.call();
    call.bind("results", &results).set("value", 6.0_f32);
    let error = call
        .dispatch([1, 1, 1])
        .expect_err("the unread buffer is not bound");
    assert_eq!(
        (error.kind(), error.to_string()),
        (
            slango::ErrorKind::InvalidArgument,
            "cannot call a kernel: no buffer is bound to the parameter `spare` of the kernel `fill`"
                .to_owned()
        )
    );
    call.bind("spare", &spare)
        .dispatch([1, 1, 1])
        .expect("the kernel runs with every parameter set");
    assert_eq!(results.read().expect("the results"), [6.0]);
}

/// A module with a vertex and a fragment entry point, whose user-defined
/// varying parameters no compute target compiles, beside a kernel.
#[cfg(any(feature = "cuda", feature = "cpu"))]
const RENDER_AND_KERNEL: &str = r#"
struct VOut { float4 position : SV_Position; float3 colour : COLOR0; };

RWStructuredBuffer<float> results;

[shader("vertex")]
VOut vsMain(float3 position : POSITION, float3 colour : COLOR0)
{
    VOut output;
    output.position = float4(position, 1.0);
    output.colour = colour;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target { return float4(input.colour, 1.0); }

[shader("compute")]
[numthreads(1, 1, 1)]
void fill(uint3 id : SV_DispatchThreadID) { results[0] = 4.0; }
"#;

/// Checks that the module of [`RENDER_AND_KERNEL`] loads on `device`, a
/// device of the type `name` without render pipelines, that its kernel runs,
/// and that a render pipeline of its entry points is unsupported.
#[cfg(any(feature = "cuda", feature = "cpu"))]
pub(crate) fn assert_a_module_with_render_entry_points_loads_its_kernels(
    device: &Device,
    name: &str,
) {
    let module = load(device, RENDER_AND_KERNEL);
    let results = Buffer::<f32>::zeroed(device, 1).expect("the results");
    module
        .kernel("fill")
        .expect("the kernel of the module")
        .call()
        .bind("results", &results)
        .dispatch([1, 1, 1])
        .expect("the kernel runs");
    assert_eq!(results.read().expect("the results"), [4.0]);
    let error = RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )
    .expect_err("the device has no render pipelines");
    assert_eq!(
        (error.kind(), error.to_string()),
        (
            slango::ErrorKind::Unsupported,
            format!(
                "cannot create a render pipeline: for `vsMain` and `fsMain`, a device of the type {name} offers no render pipelines"
            )
        )
    );
}
