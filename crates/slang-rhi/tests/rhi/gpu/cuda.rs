//! The tests of the CUDA device type, which runs compute kernels on an
//! NVIDIA graphics processor.
//!
//! Each test takes its device through `cuda_device`, so it skips with one
//! line when slang-rhi lists no CUDA adapter, and fails instead when
//! `SLANG_RUST_REQUIRE_CUDA` is `1`. No shader here names an entry
//! point `main`, which slang-rhi does not find on CUDA.
//!
//! The submodule `textures` tests the reads of formats of integers, of views of
//! some layers, and of mip levels. The submodule `optix`, which compiles with
//! the feature `optix`, tests the OptiX headers of a device and ray tracing
//! through OptiX.

use slang_rhi::{
    ColourLoadOp, ComparisonFunc, CompileSessionDesc, DeviceType, ErrorKind, Format, FormatSupport,
    Operation, RenderPassDesc, RenderPipelineDesc, SamplerDesc, Texture, TextureDesc,
    TextureFilteringMode, TextureUsage,
};

#[cfg(feature = "optix")]
mod optix;
mod textures;

use crate::common::{
    assert_empty_dispatches_run_nothing, bytes, compiled, cuda_device, float_buffer, floats,
    link_entry, pipeline_entry, read, run, set_buffer, set_floats,
};
use crate::gpu::{
    address, compile_session, cooperative_vector, elements, places, required, upload,
};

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
        let params = root.offset_of("params")?;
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
fn a_bind_requires_every_parameter_that_the_program_declares_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::a_bind_requires_every_parameter_that_the_program_declares_on_cuda")
    else {
        return;
    };
    required::check_buffers(&device);
    required::check_field(&device);
    required::check_second_bind(&device);
    required::check_unused(&device);
    required::check_pointers(&device);
    required::check_texture_and_sampler(&device);
    required::check_inherited(&device);
    required::check_link_time_length(&device);
    required::check_numbers_without_a_length(&device);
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
fn a_resource_in_the_element_of_a_buffer_is_refused_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::a_resource_in_the_element_of_a_buffer_is_refused_on_cuda")
    else {
        return;
    };
    elements::check_refused(&device);
    elements::check_interface(&device);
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
    let groups = info
        .max_compute_dispatch_thread_groups()
        .expect("the driver reports the thread groups");
    let threads = info
        .max_compute_threads_per_group()
        .expect("the driver reports the threads");
    assert!(info.max_compute_thread_group_size().is_some(), "{info:?}");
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
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let refused = encoder
        .compute_pass(|pass| {
            pass.bind_pipeline(&pipeline, |root| set_buffer(root, "values", &values))?;
            slang_rhi::Result::Ok(pass.dispatch([1, groups[1].saturating_add(1), 1]))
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
        .create_slang_session(&CompileSessionDesc::new())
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
                .with_min_filter(TextureFilteringMode::Point)
                .with_mag_filter(TextureFilteringMode::Point),
        )
        .expect("slang-rhi creates the sampler");
    let pipeline = pipeline_entry(&device, "sample", SAMPLE, "computeMain");
    let values = float_buffer(&device, &[0.0, 0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)?;
        let image = root.offset_of("image")?;
        root.set_texture(image, &texture)?;
        let offset = root.offset_of("sampler")?;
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
fn a_volume_an_array_and_a_cube_sample_on_cuda_and_unsupported_textures_are_refused() {
    const SAMPLE: &str = r#"
Texture3D<float> volume;
Texture2DArray<float> layers;
TextureCube<float> cube;
SamplerState state;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = volume.SampleLevel(state, float3(0.5, 0.5, 0.75), 0.0);
    values[1] = layers.SampleLevel(state, float3(0.5, 0.5, 1.0), 0.0);
    values[2] = cube.SampleLevel(state, float3(0.0, 0.0, -1.0), 0.0);
}
"#;
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_volume_an_array_and_a_cube_sample_on_cuda_and_unsupported_textures_are_refused",
    ) else {
        return;
    };
    let usage =
        TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE | TextureUsage::COPY_DESTINATION;
    let format = Format::R32Float;
    let faces = [1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0].map(f32::to_le_bytes);
    let slices: Vec<&[u8]> = faces.iter().map(<[u8; 4]>::as_slice).collect();
    let volume = device
        .create_texture(
            &TextureDesc::new_3d([1, 1, 2], format, usage),
            Some(faces[..2].as_flattened()),
        )
        .expect("slang-rhi creates the volume");
    let layers = device
        .create_texture_with_data(
            &TextureDesc::new_2d_array([1, 1], 3, format, usage),
            &slices[..3],
        )
        .expect("slang-rhi creates the array");
    let cube = device
        .create_texture_with_data(&TextureDesc::new_cube(1, format, usage), &slices)
        .expect("slang-rhi creates the cube");
    let sampler = device
        .create_sampler(&SamplerDesc::new())
        .expect("slang-rhi creates the sampler");
    let pipeline = pipeline_entry(&device, "shapes", SAMPLE, "computeMain");
    let values = float_buffer(&device, &[0.0; 3]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "values", &values)?;
        root.set_texture(root.offset_of("volume")?, &volume)?;
        root.set_texture(root.offset_of("layers")?, &layers)?;
        root.set_texture(root.offset_of("cube")?, &cube)?;
        root.set_sampler(root.offset_of("state")?, &sampler)
    });
    assert_eq!(read(&device, &values), [2.0, 2.0, 6.0]);

    let refused = |result: slang_rhi::Result<()>, operation: Operation| {
        let error = result.expect_err("CUDA does not offer it");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
    };
    for desc in [
        TextureDesc::new([4, 4], Format::Bgra8Unorm, usage),
        TextureDesc::new([4, 4], Format::R11G11B10Float, usage),
    ] {
        refused(
            device.create_texture(&desc, None).map(drop),
            Operation::CreateTexture,
        );
    }
    let compares = SamplerDesc::new().with_comparison(ComparisonFunc::Less);
    refused(
        device.create_sampler(&compares).map(drop),
        Operation::CreateSampler,
    );
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_volume_reads_back_every_texel_of_its_initial_data_and_of_an_upload_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::cuda::a_volume_reads_back_every_texel_of_its_initial_data_and_of_an_upload_on_cuda",
    ) else {
        return;
    };
    let [width, height, depth] = [5_u8, 3, 4];
    let usage =
        TextureUsage::SHADER_RESOURCE | TextureUsage::COPY_SOURCE | TextureUsage::COPY_DESTINATION;
    for (format, components) in [(Format::R32Float, 1_u8), (Format::Rgba32Float, 4)] {
        let rows = (0..depth).flat_map(|z| (0..height).map(move |y| (z, y)));
        let texels = rows.flat_map(|(z, y)| (0..width).map(move |x| (z, y, x)));
        let values: Vec<f32> = texels
            .flat_map(|(z, y, x)| {
                let texel = 1000.0 * f32::from(z) + 100.0 * f32::from(y) + 10.0 * f32::from(x);
                (1..=components).map(move |component| texel + f32::from(component))
            })
            .collect();
        let data = bytes(&values);
        let desc = TextureDesc::new_3d([width, height, depth].map(u32::from), format, usage);
        let read_back = |texture: &Texture| {
            let mut out = vec![0; data.len()];
            device
                .read_texture_level(texture, 0, 0, &mut out)
                .expect("slang-rhi reads the texture");
            floats(&out)
        };

        let created = device
            .create_texture(&desc, Some(&data))
            .expect("slang-rhi creates the texture with its data");
        assert_eq!(read_back(&created), values, "{format:?} created");

        let uploaded = device
            .create_texture(&desc, None)
            .expect("slang-rhi creates the texture");
        let queue = device.queue().expect("the device has a queue");
        let mut encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        encoder
            .upload_texture(&uploaded, 0, 0, &data)
            .expect("the upload records");
        queue
            .submit([encoder.finish().expect("the encoder finishes")])
            .expect("the queue receives the work");
        assert_eq!(read_back(&uploaded), values, "{format:?} uploaded");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_texture_that_a_shader_writes_is_refused_on_cuda() {
    let Some((device, messages)) =
        cuda_device("gpu::cuda::a_texture_that_a_shader_writes_is_refused_on_cuda")
    else {
        return;
    };
    let format = Format::Rgba32Float;
    let support = device
        .format_support(format)
        .expect("slang-rhi reports the support");
    assert!(
        !support.contains(FormatSupport::UNORDERED_ACCESS),
        "{support:?}"
    );
    let desc = TextureDesc::new([4, 4], format, TextureUsage::UNORDERED_ACCESS);
    let error = device
        .create_texture(&desc, None)
        .map(drop)
        .expect_err("CUDA writes no texture");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::CreateTexture, "{error}");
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
    let mut encoder = queue
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    let error = encoder
        .render_pass(
            &RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4])),
            |_pass| slang_rhi::Result::Ok(()),
        )
        .expect_err("CUDA has no render passes");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::BeginRenderPass);
    assert_eq!(messages.errors(), []);
}
