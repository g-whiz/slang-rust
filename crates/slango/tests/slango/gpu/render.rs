#[cfg(feature = "wgpu")]
use std::error::Error as _;

use slango::{
    AdapterSelection, Blend, Buffer, ColourFormat, CullMode, DepthFormat, Device, Error, ErrorKind,
    RenderPipeline, RenderPipelineOptions, TextureFormat,
};

use crate::common::{device_on, load, pixel_at, read, shader, texture};

mod conventions;
mod draw;
mod elements;
mod inputs;
mod rejections;
mod streams;
mod uniforms;

fn device() -> Device {
    device_on(AdapterSelection::Default)
}

fn options_with(
    colour_format: ColourFormat,
    depth_format: Option<DepthFormat>,
) -> RenderPipelineOptions {
    let mut options = RenderPipelineOptions::default();
    options.colour_format = colour_format;
    options.depth_format = depth_format;
    options
}

#[test]
fn the_quad_of_the_illustration_becomes_a_pipeline_with_every_option() {
    let module = device()
        .load_module(shader("quad.slang"))
        .expect("the module loads");
    for colour_format in [
        ColourFormat::Rgba8Unorm,
        ColourFormat::Rgba8UnormSrgb,
        ColourFormat::Bgra8Unorm,
        ColourFormat::Bgra8UnormSrgb,
    ] {
        for depth_format in [None, Some(DepthFormat::Depth32Float)] {
            for blend in [Blend::Replace, Blend::Alpha] {
                for cull_mode in [CullMode::None, CullMode::Back] {
                    let mut options = options_with(colour_format, depth_format);
                    options.blend = blend;
                    options.cull_mode = cull_mode;
                    let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)
                        .unwrap_or_else(|error| panic!("{options:?}: {error}"));
                    let debug = format!("{pipeline:?}");
                    assert!(debug.starts_with("RenderPipeline {"), "{debug}");
                    assert!(debug.contains("\"vsMain\""), "{debug}");
                }
            }
        }
    }
}

#[test]
fn stages_that_share_a_constant_buffer_a_block_a_texture_and_a_sampler_become_a_pipeline() {
    let module = load(
        &device(),
        r#"
struct Frame { float4 tint; float scale; };
struct Lights { float4 ambient; };
struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };

ConstantBuffer<Frame> frame;
ParameterBlock<Lights> lights;
Texture2D<float4> image;
SamplerState imageSampler;
Texture2D<float4> unusedImage;

[shader("vertex")]
VOut vsMain(float2 position : POSITION, float2 uv : TEXCOORD0)
{
    VOut output;
    float lift = image.SampleLevel(imageSampler, uv, 0).x * lights.ambient.x;
    output.position = float4(position * frame.scale, lift, 1.0);
    output.uv = uv;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return image.Sample(imageSampler, input.uv) * frame.tint + lights.ambient;
}
"#,
    );
    RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )
    .expect("the visibility of each binding matches the stages that use it");
}

#[test]
#[cfg_attr(
    all(feature = "rhi", target_os = "windows"),
    ignore = "slang-rhi fails to create the render pipeline of a shader with a constant buffer and a global uniform on Direct3D 12"
)]
fn stages_that_share_uniforms_buffers_a_block_a_texture_and_a_sampler_become_a_pipeline() {
    let module = load(
        &device(),
        r#"
struct Frame { float4 tint; float scale; };
struct Lights { float4 ambient; };
struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };

uniform float4x4 transform;
ConstantBuffer<Frame> frame;
ParameterBlock<Lights> lights;
Texture2D<float4> image;
SamplerState imageSampler;
Texture2D<float4> unusedImage;

[shader("vertex")]
VOut vsMain(float2 position : POSITION, float2 uv : TEXCOORD0)
{
    VOut output;
    output.position = mul(transform, float4(position * frame.scale, 0.0, 1.0));
    output.uv = uv;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return image.Sample(imageSampler, input.uv) * frame.tint + lights.ambient;
}
"#,
    );
    RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )
    .expect("the visibility of each binding matches the stages that use it");
}

#[test]
fn a_texture_sampled_by_both_stages_becomes_a_pipeline() {
    let module = load(
        &device(),
        r#"
struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };

Texture2D<float4> heights;
SamplerState heightSampler;

[shader("vertex")]
VOut vsMain(float2 position : POSITION)
{
    VOut output;
    float height = heights.SampleLevel(heightSampler, position, 0).x;
    output.position = float4(position, height, 1.0);
    output.uv = position;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return heights.Sample(heightSampler, input.uv);
}
"#,
    );
    RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )
    .expect("the texture and the sampler are visible to both stages");
}

#[test]
fn attributes_of_every_form_become_vertex_buffers() {
    let module = load(
        &device(),
        r#"
struct VIn
{
    float3 position : POSITION;
    float4 unused : UNUSED;
    float2 uv : TEXCOORD0;
    float4 colour : COLOR;
};
struct VOut { float4 position : SV_Position; float4 colour : COLOR; float2 uv : TEXCOORD0; };

[shader("vertex")]
VOut vsStruct(VIn input)
{
    VOut output;
    output.position = float4(input.position, 1.0);
    output.colour = input.colour;
    output.uv = input.uv;
    return output;
}

[shader("vertex")]
VOut vsSeparate(float2 position : POSITION, float4 colour : COLOR, float2 offset : INSTANCE_OFFSET)
{
    VOut output;
    output.position = float4(position + offset, 0.0, 1.0);
    output.colour = colour;
    output.uv = position;
    return output;
}

[shader("vertex")]
VOut vsIntegers(int index : INDEX, uint2 cell : CELL, uint scalar : SCALAR, int3 shift : SHIFT)
{
    VOut output;
    float2 position = float2(cell) + float2(float(index), float(scalar)) + float2(shift.xy);
    output.position = float4(position, float(shift.z), 1.0);
    output.colour = float4(1.0, 1.0, 1.0, 1.0);
    output.uv = position;
    return output;
}

[shader("vertex")]
VOut vsShifted(float2 position : POSITION, float4 colour : COLOR, float2 shift : SHIFT)
{
    VOut output;
    output.position = float4(position + shift, 0.0, 1.0);
    output.colour = colour;
    output.uv = position;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return input.colour * float4(input.uv, 1.0, 1.0);
}
"#,
    );
    let defaults = RenderPipelineOptions::default();
    for vertex in ["vsStruct", "vsSeparate", "vsIntegers", "vsShifted"] {
        RenderPipeline::new(&module, vertex, "fsMain", &defaults)
            .unwrap_or_else(|error| panic!("{vertex}: {error}"));
    }
    let instanced = RenderPipelineOptions::default().with_instance_attributes(["offset", "colour"]);
    RenderPipeline::new(&module, "vsSeparate", "fsMain", &instanced)
        .expect("attributes that step per instance");
    let unused_instanced =
        RenderPipelineOptions::default().with_instance_attributes(["input.unused"]);
    RenderPipeline::new(&module, "vsStruct", "fsMain", &unused_instanced)
        .expect("an unused attribute named as an instance attribute");
}

const CHECKED: &str = r#"
struct VOut { float4 position : SV_Position; float4 colour : COLOR; };

RWStructuredBuffer<float> data;

[shader("vertex")]
VOut vsMain(float2 position : POSITION, float4 colour : COLOR)
{
    VOut output;
    output.position = float4(position, 0.0, 1.0);
    output.colour = colour;
    return output;
}

[shader("vertex")]
VOut vsUniform(float2 position : POSITION, uniform float scale)
{
    VOut output;
    output.position = float4(position * scale, 0.0, 1.0);
    output.colour = float4(1.0, 1.0, 1.0, 1.0);
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target { return input.colour; }

[shader("fragment")]
float4 fsUniform(VOut input, uniform float4 tint) : SV_Target { return input.colour * tint; }

[shader("fragment")]
float4 fsCombined(VOut input, uniform Sampler2D image) : SV_Target
{
    return input.colour * image.Sample(input.position.xy);
}

[shader("compute")]
[numthreads(64, 1, 1)]
void double_each(uint3 id : SV_DispatchThreadID) { data[id.x] = data[id.x] * 2.0; }
"#;

fn checked(
    vertex: &str,
    fragment: &str,
    options: &RenderPipelineOptions,
) -> slango::Result<RenderPipeline> {
    RenderPipeline::new(&load(&device(), CHECKED), vertex, fragment, options)
}

fn assert_refused(
    vertex: &str,
    fragment: &str,
    options: &RenderPipelineOptions,
    kind: ErrorKind,
    problem: &str,
) {
    let error = checked(vertex, fragment, options).err();
    assert_eq!(error.as_ref().map(Error::kind), Some(kind));
    assert_eq!(
        error.map(|error| error.to_string()),
        Some(format!(
            "cannot create a render pipeline: for `{vertex}` and `{fragment}`, {problem}"
        ))
    );
}

#[test]
fn names_that_are_no_entry_point_of_their_stage_are_not_found() {
    let defaults = RenderPipelineOptions::default();
    assert_refused(
        "missing",
        "fsMain",
        &defaults,
        ErrorKind::NotFound,
        "the module has no vertex entry point named `missing`",
    );
    assert_refused(
        "vsMain",
        "missing",
        &defaults,
        ErrorKind::NotFound,
        "the module has no fragment entry point named `missing`",
    );
    assert_refused(
        "double_each",
        "fsMain",
        &defaults,
        ErrorKind::NotFound,
        "the module has no vertex entry point named `double_each`",
    );
    assert_refused(
        "vsMain",
        "double_each",
        &defaults,
        ErrorKind::NotFound,
        "the module has no fragment entry point named `double_each`",
    );
    assert_refused(
        "fsMain",
        "vsMain",
        &defaults,
        ErrorKind::NotFound,
        "the module has no vertex entry point named `fsMain`",
    );
    assert_refused(
        "vsMain",
        "vsMain",
        &defaults,
        ErrorKind::NotFound,
        "the module has no fragment entry point named `vsMain`",
    );
}

#[test]
fn a_rejected_entry_point_returns_its_rejection() {
    let error = checked("vsMain", "fsCombined", &RenderPipelineOptions::default())
        .expect_err("the creation fails");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    let text = error.to_string();
    assert!(
        text.starts_with("cannot create a render pipeline: for `vsMain` and `fsCombined`, "),
        "{text}"
    );
    assert!(text.contains("`image`"), "{text}");
    assert!(text.contains("`fsCombined`"), "{text}");
}

#[test]
fn uniform_parameters_of_either_entry_point_are_unsupported() {
    let defaults = RenderPipelineOptions::default();
    for (vertex, fragment, stage, name) in [
        ("vsUniform", "fsMain", "vertex", "vsUniform"),
        ("vsMain", "fsUniform", "fragment", "fsUniform"),
    ] {
        let error = checked(vertex, fragment, &defaults).expect_err("the creation fails");
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
        assert_eq!(
            error.to_string(),
            format!(
                "cannot create a render pipeline: for `{vertex}` and `{fragment}`, the {stage} entry point `{name}` has `uniform` parameters of its own, which a render pipeline does not support, so declare them as global `uniform` values or in a constant buffer or parameter block"
            )
        );
    }
}

#[test]
fn unknown_instance_attributes_are_invalid_arguments() {
    let options = RenderPipelineOptions::default().with_instance_attributes(["input.colour"]);
    assert_refused(
        "vsMain",
        "fsMain",
        &options,
        ErrorKind::InvalidArgument,
        "`instance_attributes` names `input.colour`, which is no vertex attribute of the vertex entry point `vsMain`",
    );
}

#[cfg(feature = "wgpu")]
#[test]
fn varyings_of_another_type_at_one_location_are_an_unsupported_shader() {
    let module = load(
        &device(),
        r#"
struct VOut { float4 position : SV_Position; float4 colour : COLOR; float2 uv : TEXCOORD0; };
struct FIn { float4 position : SV_Position; float2 uv : TEXCOORD0; float4 colour : COLOR; };

[shader("vertex")]
VOut vsMain(float2 position : POSITION)
{
    VOut output;
    output.position = float4(position, 0.0, 1.0);
    output.colour = float4(1.0, 0.0, 0.0, 1.0);
    output.uv = position;
    return output;
}

[shader("fragment")]
float4 fsMain(FIn input) : SV_Target { return input.colour * float4(input.uv, 0.0, 1.0); }
"#,
    );
    let error = RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )
    .expect_err("the varyings do not match");
    assert_eq!(error.kind(), ErrorKind::UnsupportedShader, "{error}");
    assert_eq!(
        error.to_string(),
        "cannot create a render pipeline: for `vsMain` and `fsMain`, the backend rejected the render pipeline"
    );
    let text = error
        .source()
        .map(ToString::to_string)
        .expect("the error of the backend as the source");
    println!("the backend's text: {text}");
    assert_ne!(text.trim(), "");
}

#[cfg(feature = "wgpu")]
#[test]
fn a_vertex_entry_point_that_naga_rejects_is_an_unsupported_shader() {
    let module = load(
        &device(),
        r#"
struct VOut { float4 position : SV_Position; };

[shader("vertex")]
VOut vsMain(float2 position : POSITION, uint vertex : SV_VertexID)
{
    VOut output;
    output.position = float4(position.x + float(vertex), position.y, 0.0, 1.0);
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target { return float4(1.0, 1.0, 1.0, 1.0); }
"#,
    );
    let error = RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )
    .expect_err("naga rejects SV_VertexID");
    assert_eq!(error.kind(), ErrorKind::UnsupportedShader, "{error}");
    assert_eq!(
        error.to_string(),
        "cannot create a render pipeline: for `vsMain` and `fsMain`, the backend rejected the SPIR-V of the vertex entry point `vsMain`"
    );
    let text = error
        .source()
        .map(ToString::to_string)
        .expect("the error of the backend as the source");
    println!("the backend's text: {text}");
    assert_ne!(text.trim(), "");
}

#[test]
fn a_kernel_runs_and_a_render_pipeline_is_created_from_one_module() -> slango::Result<()> {
    let device = device();
    let module = load(&device, CHECKED);
    let pipeline = RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )?;
    let data = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0])?;
    module
        .kernel("double_each")?
        .call()
        .bind("data", &data)
        .dispatch([3, 1, 1])?;
    assert_eq!(data.read()?, [2.0, 4.0, 6.0]);
    drop(pipeline);
    Ok(())
}

#[test]
fn one_module_creates_several_pipelines() -> slango::Result<()> {
    let module = load(&device(), CHECKED);
    let first = RenderPipeline::new(
        &module,
        "vsMain",
        "fsMain",
        &RenderPipelineOptions::default(),
    )?;
    let mut options = options_with(
        ColourFormat::Bgra8UnormSrgb,
        Some(DepthFormat::Depth32Float),
    );
    options.blend = Blend::Alpha;
    let second = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
    assert_ne!(format!("{first:?}"), format!("{second:?}"));
    Ok(())
}

/// A vertex entry point for each form of a parameter `p` of its own, which
/// passes the value to the red channel, and a fragment entry point for each,
/// which writes its value to the green one.
const STAGES: &str = r#"
struct Params { float k; }
struct Other { float other; }
struct Varying { float4 position : SV_Position; float red : RED; }

ConstantBuffer<Params> shared;

Varying at(float2 corner, float red)
{
    Varying output;
    output.position = float4(corner, 0.0, 1.0);
    output.red = red;
    return output;
}

[shader("vertex")]
Varying vsNone(float2 corner : CORNER) { return at(corner, 0.0); }
[shader("vertex")]
Varying vsBlock(float2 corner : CORNER, uniform ConstantBuffer<Params> p) { return at(corner, p.k); }
[shader("vertex")]
Varying vsParameters(float2 corner : CORNER, uniform ParameterBlock<Params> p) { return at(corner, p.k); }
[shader("vertex")]
Varying vsBuffer(float2 corner : CORNER, uniform StructuredBuffer<float> p) { return at(corner, p[0]); }
[shader("vertex")]
Varying vsUnused(float2 corner : CORNER, uniform ConstantBuffer<Params> p) { return at(corner, 0.0); }
[shader("vertex")]
Varying vsShared(float2 corner : CORNER) { return at(corner, shared.k); }

[shader("fragment")]
float4 fsNone(Varying input) : SV_Target { return float4(input.red, 0.0, 0.0, 1.0); }
[shader("fragment")]
float4 fsBlock(Varying input, uniform ConstantBuffer<Params> p) : SV_Target { return float4(input.red, p.k, 0.0, 1.0); }
[shader("fragment")]
float4 fsParameters(Varying input, uniform ParameterBlock<Params> p) : SV_Target { return float4(input.red, p.k, 0.0, 1.0); }
[shader("fragment")]
float4 fsBuffer(Varying input, uniform StructuredBuffer<float> p) : SV_Target { return float4(input.red, p[0], 0.0, 1.0); }
[shader("fragment")]
float4 fsOther(Varying input, uniform ConstantBuffer<Other> p) : SV_Target { return float4(input.red, p.other, 0.0, 1.0); }
[shader("fragment")]
float4 fsShared(Varying input) : SV_Target { return float4(input.red, shared.k, 0.0, 1.0); }
"#;

#[test]
fn entry_points_that_use_two_parameters_of_one_path_are_refused() {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, STAGES);
    for (vertex, fragment, path) in [
        ("vsBlock", "fsBlock", "p.k"),
        ("vsParameters", "fsParameters", "p.k"),
        ("vsBlock", "fsParameters", "p.k"),
        ("vsParameters", "fsBlock", "p.k"),
        ("vsBuffer", "fsBuffer", "p"),
    ] {
        let error =
            RenderPipeline::new(&module, vertex, fragment, &RenderPipelineOptions::default())
                .expect_err("one path stands for two parameters");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error:?}");
        assert_eq!(
            error.to_string(),
            format!(
                "cannot create a render pipeline: for `{vertex}` and `{fragment}`, the entry points use two different parameters at the path `{path}`, and a program can set only one of them, so give one of them another name, or declare one global parameter that both entry points use"
            )
        );
    }
}

#[test]
fn a_path_that_one_used_parameter_has_reaches_that_parameter() {
    let device = device_on(AdapterSelection::Default);
    let module = load(&device, STAGES);
    let ones = Buffer::from_slice(&device, &[1.0_f32]).expect("the buffer");
    let corners = Buffer::from_slice(&device, &[[-1.0_f32, -1.0], [3.0, -1.0], [-1.0, 3.0]])
        .expect("the corners");
    for (vertex, fragment, values, buffer, expected) in [
        ("vsBlock", "fsNone", &["p.k"][..], false, [255, 0]),
        ("vsNone", "fsBlock", &["p.k"], false, [0, 255]),
        ("vsUnused", "fsBlock", &["p.k"], false, [0, 255]),
        ("vsUnused", "fsParameters", &["p.k"], false, [0, 255]),
        ("vsShared", "fsShared", &["shared.k"], false, [255, 255]),
        ("vsBlock", "fsOther", &["p.k", "p.other"], false, [255, 255]),
        ("vsBuffer", "fsBlock", &["p.k"], true, [255, 255]),
    ] {
        let pipeline =
            RenderPipeline::new(&module, vertex, fragment, &RenderPipelineOptions::default())
                .unwrap_or_else(|error| panic!("{vertex} and {fragment}: {error:?}"));
        let target = texture(&device, [4, 4], TextureFormat::Rgba8Unorm);
        let mut draw = pipeline.draw();
        for path in values {
            draw.set(*path, 1.0_f32);
        }
        if buffer {
            draw.bind("p", &ones);
        }
        draw.vertex("corner", &corners)
            .target(&target)
            .clear([0.0, 0.0, 1.0, 1.0])
            .submit(3)
            .unwrap_or_else(|error| panic!("{vertex} and {fragment}: {error:?}"));
        let [red, green] = expected;
        assert_eq!(
            pixel_at(&read(&target), 4, 1, 1),
            [red, green, 0, 255],
            "{vertex} and {fragment}"
        );
    }
}
