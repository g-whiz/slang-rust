use std::error::Error as _;

use slango::{
    AdapterSelection, Buffer, Device, DeviceOptions, ErrorKind, Sampler, SamplerOptions, Tensor,
    Texture, TextureFormat,
};

#[cfg(feature = "unstable-wgpu-30")]
use crate::common::device_without_immediates;
use crate::common::{device_on, load, shader};

fn device() -> Device {
    device_on(AdapterSelection::Default)
}

#[test]
fn a_module_file_with_two_kernels_and_an_import_loads_both_by_name() {
    let module = device()
        .load_module(shader("two_kernels.slang"))
        .expect("the module loads");
    let names: Vec<&str> = module.kernels().map(slango::Kernel::name).collect();
    assert_eq!(names, ["scale", "double_each"]);
    assert_eq!(module.kernels().len(), 2);
    let scale = module.kernel("scale").expect("the kernel `scale`");
    assert_eq!(scale.name(), "scale");
    assert_eq!(scale.thread_group_size(), [64, 1, 1]);
    let double_each = module
        .clone()
        .kernel("double_each")
        .expect("the kernel `double_each`")
        .clone();
    assert_eq!(double_each.name(), "double_each");
    assert_eq!(double_each.thread_group_size(), [8, 4, 2]);
}

#[test]
#[cfg_attr(
    all(feature = "rhi", target_os = "windows"),
    ignore = "slang-rhi fails to create the compute pipeline of a kernel with a constant buffer and a global uniform on Direct3D 12"
)]
fn a_kernel_with_buffers_a_global_uniform_a_constant_buffer_and_a_parameter_block_loads() {
    let module = load(
        &device(),
        r#"
struct Params { float scale; float3 offset; uint count; float2 pair; }
struct Extra { float bias; RWStructuredBuffer<float> output; }

StructuredBuffer<float4> input;
RWStructuredBuffer<float> data;
ConstantBuffer<Params> params;
ParameterBlock<Extra> extra;
uniform float factor;

[shader("compute")]
[numthreads(64, 1, 1)]
void combine(uint3 id : SV_DispatchThreadID)
{
    if (id.x < params.count)
    {
        float value = input[id.x].x * params.scale + params.offset.y + params.pair.x;
        data[id.x] = value * factor;
        extra.output[id.x] = value + extra.bias;
    }
}
"#,
    );
    assert_eq!(
        module.kernel("combine").expect("the kernel").name(),
        "combine"
    );
}

#[test]
fn a_kernel_with_unused_parameters_loads() {
    let module = load(
        &device(),
        r#"
RWStructuredBuffer<float> data;
RWStructuredBuffer<float> never_used;
uniform float factor;
uniform float never_read;

[shader("compute")]
[numthreads(64, 1, 1)]
void scale(uint3 id : SV_DispatchThreadID) { data[id.x] *= factor; }
"#,
    );
    module.kernel("scale").expect("the kernel");
}

const ENTRY_POINT_UNIFORMS: &str = r#"
struct Run { float gain; uint width; }
RWStructuredBuffer<float> data;

[shader("compute")]
[numthreads(64, 1, 1)]
void amplify(uint3 id : SV_DispatchThreadID, uniform float factor, uniform Run run)
{
    if (id.x < run.width) { data[id.x] *= factor * run.gain; }
}
"#;

#[test]
fn a_kernel_with_uniform_parameters_of_its_entry_point_loads_with_immediates() {
    let device = device();
    #[cfg(feature = "unstable-wgpu-30")]
    assert!(
        slango::wgpu_30::device(&device)
            .features()
            .contains(wgpu::Features::IMMEDIATES),
        "the adapter offers immediates"
    );
    let module = load(&device, ENTRY_POINT_UNIFORMS);
    module.kernel("amplify").expect("the kernel");
}

#[cfg(feature = "unstable-wgpu-30")]
#[test]
fn a_kernel_with_uniform_parameters_of_its_entry_point_needs_immediates() {
    let error = device_without_immediates()
        .load_module_from_source("kernels", ENTRY_POINT_UNIFORMS)
        .expect_err("the device lacks immediates");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.to_string().contains("`amplify`"), "{error}");
}

#[cfg(feature = "unstable-wgpu-30")]
#[test]
fn uniform_parameters_of_an_entry_point_over_the_immediate_limit_are_unsupported() {
    let device = device();
    let wgpu_device = slango::wgpu_30::device(&device);
    let has_immediates = wgpu_device.features().contains(wgpu::Features::IMMEDIATES);
    let limit = wgpu_device.limits().max_immediate_size;
    let error = device
        .load_module_from_source(
            "kernels",
            r#"
RWStructuredBuffer<float4> data;

[shader("compute")]
[numthreads(64, 1, 1)]
void sum(uint3 id : SV_DispatchThreadID, uniform float4 values[256])
{
    data[id.x] = values[id.x % 256];
}
"#,
        )
        .expect_err("4096 bytes of immediates exceed every adapter's limit");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.to_string().contains("`sum`"), "{error}");
    if has_immediates {
        assert!(
            error.to_string().ends_with(&format!(
                "bytes of immediates, and the device allows {limit}"
            )),
            "{error}"
        );
    }
    println!("the device allows {limit} bytes of immediates: {error}");
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_is_an_invalid_argument() {
    use std::os::unix::ffi::OsStrExt as _;

    let path = std::env::temp_dir().join(std::ffi::OsStr::from_bytes(b"\xff.slang"));
    let error = device()
        .load_module(&path)
        .expect_err("the path is not UTF-8");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        format!(
            "cannot read a Slang file: the path `{}` is not valid UTF-8, which Slang needs",
            path.display()
        )
    );
}

#[test]
fn an_unknown_kernel_name_is_not_found() {
    let module = device()
        .load_module(shader("two_kernels.slang"))
        .expect("the module loads");
    let error = module
        .kernel("missing")
        .expect_err("no kernel has the name");
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_eq!(
        error.to_string(),
        "cannot find a kernel: the module has no compute entry point named `missing`"
    );
}

#[test]
fn an_unreadable_file_is_an_io_error() {
    let path = shader("no_such_file.slang");
    let error = device()
        .load_module(&path)
        .expect_err("the file does not exist");
    assert_eq!(error.kind(), ErrorKind::Io);
    assert_eq!(
        error.to_string(),
        format!("cannot read a Slang file: `{}`", path.display())
    );
    assert!(
        error
            .source()
            .is_some_and(<dyn std::error::Error>::is::<std::io::Error>)
    );
}

#[test]
fn source_that_does_not_compile_is_a_compile_error_with_slangs_diagnostics() {
    let error = device()
        .load_module_from_source("broken", "void run() { undefined_name = 1; }")
        .expect_err("the source does not compile");
    assert_eq!(error.kind(), ErrorKind::Compile);
    assert!(
        error.diagnostics().as_str().contains("undefined_name"),
        "{}",
        error.diagnostics()
    );
    assert_eq!(
        error.to_string(),
        format!(
            "cannot compile a Slang module: `broken`:
{}",
            error.diagnostics()
        )
    );
    assert!(error.source().is_none());
}

#[test]
fn the_warnings_of_a_load_are_its_diagnostics() {
    let device = device();
    let warned = load(
        &device,
        r#"
RWStructuredBuffer<float> data;

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    int truncated = data[0];
    data[0] = truncated;
}
"#,
    );
    let text = warned.diagnostics().as_str();
    assert!(
        text.contains("warning") && text.contains("truncated"),
        "{text}"
    );
    let clean = device
        .load_module(shader("scale.slang"))
        .expect("the module loads");
    assert!(clean.diagnostics().is_empty(), "{}", clean.diagnostics());
}

const IMPORTS_LIBRARY: &str = r#"
import slango_test_library;

RWStructuredBuffer<float> data;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { data[0] = twice(data[0]); }

[Differentiable]
public float square_twice(float x) { return twice(x * x); }
"#;

#[test]
fn an_import_resolves_in_the_search_paths_of_the_device() -> Result<(), Box<dyn std::error::Error>>
{
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("slango-search-paths")
        .join(crate::common::BACKEND);
    let library = root.join("library");
    let program = root.join("program");
    std::fs::create_dir_all(&library)?;
    std::fs::create_dir_all(&program)?;
    std::fs::write(
        library.join("slango_test_library.slang"),
        "module slango_test_library;
[Differentiable] public float twice(float x) { return 2.0 * x; }
",
    )?;
    let file = program.join("program.slang");
    std::fs::write(&file, IMPORTS_LIBRARY)?;

    let error = device()
        .load_module_from_source("program", IMPORTS_LIBRARY)
        .expect_err("Slang does not find the library");
    assert_eq!(error.kind(), ErrorKind::Compile, "{error}");
    assert!(
        error.diagnostics().as_str().contains("slango_test_library"),
        "{error}"
    );

    let options = DeviceOptions::default()
        .with_search_path(root.join("empty"))
        .with_search_path(&library);
    let device = Device::new(&options)?;
    for module in [
        device.load_module_from_source("program", IMPORTS_LIBRARY)?,
        device.load_module(&file)?,
    ] {
        let data = Buffer::from_slice(&device, &[3.0_f32])?;
        module
            .kernel("run")?
            .call()
            .bind("data", &data)
            .dispatch([1, 1, 1])?;
        assert_eq!(data.read()?, [6.0]);

        let x = Tensor::from_slice(&device, &[1], &[3.0_f32])?
            .attach_gradient(&Tensor::zeroed(&device, &[1])?)?;
        let cotangent = Tensor::from_slice(&device, &[1], &[1.0_f32])?;
        let function = module.function("square_twice")?;
        let mut call = function.call();
        call.tensor("x", &x);
        assert_eq!(call.evaluate::<f32>()?.read()?, [18.0]);
        call.cotangent(&cotangent).backward()?;
        assert_eq!(x.gradient().expect("the gradient").read()?, [12.0]);
    }
    Ok(())
}

#[cfg(feature = "wgpu")]
#[test]
fn a_shader_that_the_backend_rejects_is_unsupported_with_the_backends_text() {
    let error = device()
        .load_module_from_source(
            "split",
            r#"
RWStructuredBuffer<float> data;

[shader("compute")]
[numthreads(1, 1, 1)]
void split()
{
    int exponent;
    data[0] = frexp(data[0], exponent);
    data[1] = float(exponent);
}
"#,
        )
        .expect_err("naga rejects frexp");
    assert_eq!(error.kind(), ErrorKind::UnsupportedShader, "{error}");
    assert!(error.to_string().contains("`split`"), "{error}");
    let text = error
        .source()
        .map(ToString::to_string)
        .expect("the error of the backend as the source");
    println!("the backend's text: {text}");
    assert_ne!(text.trim(), "");
}

#[test]
fn a_kernel_loads_and_runs_beside_vertex_and_fragment_entry_points() -> slango::Result<()> {
    let device = device();
    let module = device.load_module_from_source(
        "mixed",
        r#"
struct VOut { float4 position : SV_Position; float4 colour : COLOR; };

RWStructuredBuffer<float> data;

[shader("vertex")]
VOut vsMain(float3 position : POSITION, float4 colour : COLOR)
{
    VOut output;
    output.position = float4(position, 1.0);
    output.colour = colour;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input, uniform Sampler2D image) : SV_Target
{
    return input.colour * image.Sample(input.position.xy);
}

[shader("compute")]
[numthreads(64, 1, 1)]
void double_each(uint3 id : SV_DispatchThreadID)
{
    data[id.x] = data[id.x] * 2.0;
}
"#,
    )?;
    assert_eq!(
        module.kernel("vsMain").expect_err("no kernel").kind(),
        ErrorKind::NotFound
    );
    let data = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0])?;
    module
        .kernel("double_each")?
        .call()
        .bind("data", &data)
        .dispatch([3, 1, 1])?;
    assert_eq!(data.read()?, [2.0, 4.0, 6.0]);
    Ok(())
}

/// Writes a module with the kernel `mark`, which writes `value` to its
/// buffer, to the file `name` in the directory `directory`.
fn write_marker(
    directory: &std::path::Path,
    name: &str,
    value: u32,
) -> std::io::Result<std::path::PathBuf> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join(name);
    std::fs::write(
        &path,
        format!(
            "RWStructuredBuffer<uint> marks;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid mark() {{ marks[0] = {value}; }}\n"
        ),
    )?;
    Ok(path)
}

/// Runs the kernel `mark` of the module at `path` on `device` and returns
/// the value that it writes.
fn mark_of(device: &Device, path: &std::path::Path) -> slango::Result<u32> {
    let module = device.load_module(path)?;
    let marks = Buffer::<u32>::zeroed(device, 1)?;
    module
        .kernel("mark")?
        .call()
        .bind("marks", &marks)
        .dispatch([1, 1, 1])?;
    Ok(marks.read()?[0])
}

#[test]
fn a_changed_file_loads_again_under_the_same_name_on_one_device()
-> Result<(), Box<dyn std::error::Error>> {
    let device = device();
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("slango-reload")
        .join(crate::common::BACKEND);
    let path = write_marker(&directory, "marker.slang", 1)?;
    assert_eq!(mark_of(&device, &path)?, 1);
    write_marker(&directory, "marker.slang", 2)?;
    assert_eq!(mark_of(&device, &path)?, 2);
    Ok(())
}

#[test]
fn two_files_of_the_same_stem_load_on_one_device() -> Result<(), Box<dyn std::error::Error>> {
    let device = device();
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("slango-same-stem")
        .join(crate::common::BACKEND);
    let first = write_marker(&root.join("first"), "marker.slang", 3)?;
    let second = write_marker(&root.join("second"), "marker.slang", 4)?;
    assert_eq!(mark_of(&device, &first)?, 3);
    assert_eq!(mark_of(&device, &second)?, 4);
    Ok(())
}

#[test]
fn a_kernel_whose_thread_group_exceeds_the_device_fails_to_load_and_the_device_keeps_working()
-> slango::Result<()> {
    let device = device();
    let error = device
        .load_module_from_source(
            "large_group",
            r#"
RWStructuredBuffer<uint> values;

[shader("compute")]
[numthreads(2048, 1, 1)]
void fill(uint3 id : SV_DispatchThreadID)
{
    values[id.x] = 1;
}
"#,
        )
        .expect_err("the thread group exceeds the device");
    let expected = if cfg!(all(feature = "rhi", windows)) {
        ErrorKind::Compile
    } else {
        ErrorKind::Backend
    };
    assert_eq!(error.kind(), expected, "{error}");
    #[cfg(all(feature = "rhi", not(windows)))]
    assert!(
        error.source().is_some_and(|source| source
            .to_string()
            .contains("the thread group of the kernel has 2048 threads along the axis x")),
        "{error:?}"
    );
    let data = Buffer::from_slice(&device, &[1.0_f32, 2.0])?;
    device
        .load_module(shader("scale.slang"))?
        .kernel("scale")?
        .call()
        .set("factor", 2.0_f32)
        .set("count", 2_u32)
        .bind("data", &data)
        .dispatch([2, 1, 1])?;
    assert_eq!(data.read()?, [2.0, 4.0]);
    Ok(())
}

/// Checks that the load of a kernel with a used array of numbers whose length
/// is a link-time constant names the array and the reason.
pub(super) fn assert_an_array_with_a_link_time_length_is_unsupported(device: &Device) {
    let source = r#"
extern static const int COUNT = 3;
uniform float weights[COUNT];
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void total() { output[0] = weights[COUNT - 1]; }
"#;
    let error = device
        .load_module_from_source("link-time", source)
        .expect_err("the length of the array is unknown");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    let text = error.to_string();
    assert!(
        text.contains("weights")
            && text
                .contains("an array whose length is a link-time constant (`extern static const`)"),
        "{text}"
    );
}

#[test]
fn a_kernel_reads_elements_of_a_type_that_the_link_gives() -> slango::Result<()> {
    let device = device();
    let module = load(
        &device,
        r#"
interface IShape { uint area(); };
struct Square : IShape { uint side; uint area() { return side * side; } };
extern struct Given : IShape = Square;
struct Scaled { Given shape; };
struct Shifted : Scaled { uint first; uint second; uint third; };

StructuredBuffer<Given> shapes;
StructuredBuffer<Shifted> shifted;
RWStructuredBuffer<uint> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { output[0] = shapes[1].area() + shifted[1].shape.area() + shifted[1].third; }
"#,
    );
    let output = Buffer::<u32>::zeroed(&device, 1)?;
    module
        .kernel("run")?
        .call()
        .bind("shapes", &Buffer::from_slice(&device, &[2_u32, 3])?)
        .bind(
            "shifted",
            &Buffer::from_slice(&device, &[[0_u32; 4], [10, 0, 0, 1000]])?,
        )
        .bind("output", &output)
        .dispatch([1, 1, 1])?;
    assert_eq!(output.read()?, [1109]);
    Ok(())
}

#[test]
fn an_array_with_a_link_time_length_is_unsupported() {
    assert_an_array_with_a_link_time_length_is_unsupported(&device());
}

#[test]
fn each_object_returns_the_device_that_it_belongs_to() -> slango::Result<()> {
    let device = device();
    let module = device.load_module_from_source(
        "owned",
        r#"
RWStructuredBuffer<float> data;

public float twice(float x) { return 2 * x; }

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uint3 id : SV_DispatchThreadID) { data[id.x] = twice(data[id.x]); }
"#,
    )?;
    assert_eq!(module.device(), &device);
    assert_eq!(module.kernel("run")?.device(), &device);
    assert_eq!(module.function("twice")?.device(), &device);
    assert_eq!(Buffer::from_slice(&device, &[1.0_f32])?.device(), &device);
    assert_eq!(
        Tensor::from_slice(&device, &[1], &[1.0_f32])?.device(),
        &device
    );
    assert_eq!(
        Texture::zeroed(&device, [1, 1], TextureFormat::Rgba8Unorm)?.device(),
        &device
    );
    assert_eq!(
        Sampler::new(&device, &SamplerOptions::default())?.device(),
        &device
    );
    assert_ne!(module.device(), &self::device());
    Ok(())
}

/// Loads the kernel `own` with a `uniform float x` of its own beside the
/// global declarations `globals`, which writes its `x` and the value `other`,
/// and the kernel `plain`, which uses no value.
fn load_own(device: &Device, globals: &str, other: &str) -> slango::Module {
    let shader = r#"
GLOBALS
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void own(uniform float x) { results[0] = x; results[1] = OTHER; }

[shader("compute")]
[numthreads(1, 1, 1)]
void plain() { results[0] = 5.0; }
"#;
    load(
        device,
        &shader.replace("GLOBALS", globals).replace("OTHER", other),
    )
}

/// Asserts that a load on `device` refuses the kernel `own` of [`load_own`]
/// for the path `x` and keeps the other kernel of its module.
pub(super) fn assert_a_repeated_path_is_refused(device: &Device, globals: &str, other: &str) {
    let module = load_own(device, globals, other);
    let error = module.kernel("own").expect_err("`x` stands for two values");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{globals}");
    assert_eq!(
        error.to_string(),
        "cannot find a kernel: the kernel `own` uses two parameters at the path `x`, and a program can set only one of them, so give one of them another name",
        "{globals}"
    );
    module
        .kernel("plain")
        .expect("the kernel without a value stays usable");
}

#[test]
fn a_kernel_whose_uniform_has_the_name_of_a_used_global_is_refused() {
    assert_a_repeated_path_is_refused(
        &device(),
        "uniform float x; float global() { return x; }",
        "global()",
    );
}

#[test]
fn a_kernel_that_uses_another_value_beside_a_global_of_the_name_of_its_uniform_is_refused() {
    assert_a_repeated_path_is_refused(&device(), "uniform float x; uniform float y;", "y");
}

#[test]
fn a_kernel_gets_its_uniform_beside_an_unused_global_value_or_buffer_of_its_name() {
    let device = device();
    for globals in ["uniform float x;", "StructuredBuffer<float> x;"] {
        let results = Buffer::<f32>::zeroed(&device, 2).expect("the results");
        load_own(&device, globals, "2.0")
            .kernel("own")
            .expect("the kernel uses one parameter of the name")
            .call()
            .set("x", 7.0_f32)
            .bind("results", &results)
            .dispatch([1, 1, 1])
            .expect("the kernel runs");
        assert_eq!(
            results.read().expect("the results"),
            [7.0, 2.0],
            "{globals}"
        );
    }
}
