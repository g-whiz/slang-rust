//! The tests of the CUDA device type, which runs compute kernels on an
//! NVIDIA graphics processor.
//!
//! Each test takes its device through `cuda_device`, so it skips with one
//! line when slang-rhi lists no CUDA adapter, and fails instead when
//! `SLANG_RUST_REQUIRE_CUDA` is `1`. No shader here names an entry
//! point `main`, which slang-rhi does not find on CUDA.
//!
//! The submodule `optix`, which compiles with the feature `optix`, tests
//! the OptiX headers of a device and ray tracing through OptiX.

use std::path::Path;

use slang_rhi::{
    ColourLoad, DeviceType, ErrorKind, FilterMode, Format, Operation, RenderPassDesc,
    RenderPipelineDesc, SamplerDesc, TextureDesc, TextureUsage,
};

#[cfg(feature = "optix")]
mod optix;

use crate::common::{
    assert_empty_dispatches_run_nothing, compiled, cuda_device, float_buffer, link_entry,
    pipeline_entry, read, run, set_buffer, set_floats,
};
use crate::gpu::{address, compile_session, cooperative_vector, places, upload};

/// A kernel that scales each value by a field of a constant buffer and adds
/// a `uniform` parameter of its entry point.
pub(crate) const SCALE: &str = r#"
struct Params
{
    float factor;
};
ConstantBuffer<Params> params;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(4, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID, uniform float bias)
{
    values[thread.x] = values[thread.x] * params.factor + bias;
}
"#;

/// A kernel that writes a value that depends on the macro of the backend.
pub(crate) const BACKEND: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
#if defined(__CUDA__)
    values[0] = 1.0;
#elif defined(__CPU__)
    values[0] = 2.0;
#else
    values[0] = 3.0;
#endif
}
"#;

#[test]
fn a_kernel_with_a_constant_buffer_and_an_entry_point_uniform_runs_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_kernel_with_a_constant_buffer_and_an_entry_point_uniform_runs_on_cuda",
    ) else {
        return;
    };
    assert_eq!(device.info().device_type(), DeviceType::Cuda);
    let pipeline = pipeline_entry(&device, "scale", SCALE, "computeMain");
    let values = float_buffer(&device, &[1.0, 2.0, 3.0, 4.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)?;
        let params = root.offset_of("params")?.expect("params");
        set_floats(&mut root.object(params)?, "factor", &[2.0])?;
        set_floats(&mut root.entry_point(0)?, "bias", &[0.5])
    });
    assert_eq!(read(&device, &values), [2.5, 4.5, 6.5, 8.5]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_cuda_device_refuses_every_call_of_cooperative_vectors() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::a_cuda_device_refuses_every_call_of_cooperative_vectors")
    else {
        return;
    };
    cooperative_vector::check_refusals(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_reads_and_writes_buffers_through_their_addresses_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::a_kernel_reads_and_writes_buffers_through_their_addresses_on_cuda")
    else {
        return;
    };
    address::check_addresses(&device);
    address::check_refusals(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_buffer_is_bound_only_at_its_place_in_the_object_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::a_buffer_is_bound_only_at_its_place_in_the_object_on_cuda")
    else {
        return;
    };
    places::check_array_elements(&device);
    places::check_foreign_offsets(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_module_that_imports_an_experimental_one_loads_on_cuda_only_with_the_features() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_module_that_imports_an_experimental_one_loads_on_cuda_only_with_the_features",
    ) else {
        return;
    };
    compile_session::check_experimental_features(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_empty_dispatch_runs_nothing_on_cuda_and_the_next_one_runs() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::an_empty_dispatch_runs_nothing_on_cuda_and_the_next_one_runs")
    else {
        return;
    };
    assert_empty_dispatches_run_nothing(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_cuda_device_reports_its_compute_limits_and_the_crate_checks_them() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_cuda_device_reports_its_compute_limits_and_the_crate_checks_them",
    ) else {
        return;
    };
    let info = device.info();
    let groups = info.max_compute_dispatch_thread_groups();
    let threads = info.max_compute_threads_per_group();
    assert!(groups.iter().all(|count| *count > 0), "{groups:?}");
    assert!(
        info.max_compute_thread_group_size()
            .iter()
            .all(|size| *size > 0)
    );
    assert!(threads > 0);
    assert!(!info.ray_queries());
    assert_eq!(info.acceleration_structures(), cfg!(feature = "optix"));
    assert_eq!(info.ray_tracing(), cfg!(feature = "optix"));

    let large = format!(
        "RWStructuredBuffer<float> values;\n[shader(\"compute\")]\n[numthreads({threads}, 2, 1)]\nvoid computeMain(uint3 thread : SV_DispatchThreadID) {{ values[thread.x] = 1.0; }}\n"
    );
    let linked = link_entry(device.slang_session(), "large", &large, "computeMain");
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let error = device
        .create_compute_pipeline(&program)
        .map(drop)
        .expect_err("the thread group exceeds the device");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");

    let pipeline = pipeline_entry(&device, "backend", BACKEND, "computeMain");
    let values = float_buffer(&device, &[0.0]);
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    let refused = encoder
        .compute_pass(|pass| {
            let mut root = pass.bind_pipeline(&pipeline)?;
            set_buffer(&mut root, "values", &values)?;
            drop(root);
            Ok(pass.dispatch([1, groups[1].saturating_add(1), 1]))
        })
        .expect("the pass records");
    let error = refused.expect_err("the count exceeds the device along y");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), Operation::Dispatch);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_compile_session_gives_the_layouts_and_code_of_the_device_session_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_compile_session_gives_the_layouts_and_code_of_the_device_session_on_cuda",
    ) else {
        return;
    };
    let compile_session = device
        .create_slang_session(std::iter::empty::<&Path>())
        .expect("the crate creates a compile session");
    for (name, source) in [("scale", SCALE), ("backend", BACKEND)] {
        let of_device = compiled(device.slang_session(), name, source, "computeMain");
        let of_compile = compiled(compile_session.session(), name, source, "computeMain");
        assert!(!of_device.1.is_empty(), "{name}");
        assert_eq!(of_device.0, of_compile.0, "the layouts of {name} differ");
        assert_eq!(of_device.1, of_compile.1, "the code of {name} differs");
    }
    let linked = link_entry(compile_session.session(), "marker", BACKEND, "computeMain");
    let program = compile_session
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_compute_pipeline(&program)
        .expect("slang-rhi creates the compute pipeline");
    let values = float_buffer(&device, &[0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [1.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_compute_kernel_samples_a_texture_and_the_texture_reads_back_on_cuda() {
    const SAMPLE: &str = r#"
Texture2D<float4> image;
SamplerState sampler;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    float4 texel = image.SampleLevel(sampler, float2(0.75, 0.25), 0.0);
    values[0] = texel.x;
    values[1] = texel.y;
}
"#;
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_compute_kernel_samples_a_texture_and_the_texture_reads_back_on_cuda",
    ) else {
        return;
    };
    let pixels: [u8; 16] = [0, 0, 0, 255, 255, 51, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255];
    let texture = device
        .create_texture(
            &TextureDesc::new(
                [2, 2],
                Format::Rgba8Unorm,
                TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE,
            ),
            Some(&pixels),
        )
        .expect("slang-rhi creates the texture");
    let sampler = device
        .create_sampler(
            &SamplerDesc::new()
                .with_min_filter(FilterMode::Point)
                .with_mag_filter(FilterMode::Point),
        )
        .expect("slang-rhi creates the sampler");
    let pipeline = pipeline_entry(&device, "sample", SAMPLE, "computeMain");
    let values = float_buffer(&device, &[0.0, 0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)?;
        let image = root.offset_of("image")?.expect("image");
        root.set_texture(image, &texture)?;
        let offset = root.offset_of("sampler")?.expect("sampler");
        root.set_sampler(offset, &sampler)
    });
    let texel = read(&device, &values);
    assert_eq!(texel[0], 1.0, "{texel:?}");
    assert!((texel[1] - 0.2).abs() < 1e-3, "{texel:?}");
    let mut out = [0_u8; 16];
    device
        .read_texture(&texture, &mut out)
        .expect("slang-rhi reads the texture back");
    assert_eq!(out, pixels);
    assert_eq!(messages.errors(), []);
}

#[test]
fn uploads_into_a_buffer_apply_in_order_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::uploads_into_a_buffer_apply_in_order_on_cuda")
    else {
        return;
    };
    upload::check_uploads(&device);
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_cuda_device_refuses_render_pipelines_and_render_passes_as_unsupported() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_cuda_device_refuses_render_pipelines_and_render_passes_as_unsupported",
    ) else {
        return;
    };
    let linked = link_entry(device.slang_session(), "backend", BACKEND, "computeMain");
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let error = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
        .map(drop)
        .expect_err("CUDA has no render pipelines");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::CreateRenderPipeline);
    let target = device
        .create_texture(
            &TextureDesc::new(
                [4, 4],
                Format::Rgba8Unorm,
                TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE,
            ),
            None,
        )
        .expect("slang-rhi creates the texture");
    let queue = device.queue().expect("the device has a queue");
    let mut encoder = queue.encoder().expect("slang-rhi creates an encoder");
    let error = encoder
        .render_pass(
            &RenderPassDesc::new().with_colour_target(&target, ColourLoad::Clear([0.0; 4])),
            |_pass| Ok(()),
        )
        .expect_err("CUDA has no render passes");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::BeginRenderPass);
    assert_eq!(messages.errors(), []);
}
