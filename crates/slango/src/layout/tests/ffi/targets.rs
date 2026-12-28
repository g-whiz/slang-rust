use std::fmt::Write as _;

use slang_compiler::{
    CompileTarget, CompilerOptions, EntryPoint, GlobalSession, LinkedProgram, MatrixLayoutMode,
    Session, Target, TargetIndex, Toggle,
};

use super::super::super::{
    Binding, KernelLayout, Messages, Numbers, Resource, Role, Scalar, UniformBlock, Usage,
    UsageSource, Walk, global_pointer, link_program, render_entry, stored_resource, used_pointer,
    walk_program,
};
use super::{kernels, render, render_bindings};
use crate::ErrorKind;
use crate::layout::RayTracingStage;

/// A kernel with every kind of parameter that the walk supports, among them
/// structures and matrices whose layouts differ between targets, and a
/// buffer that the code never uses.
const EVERY_KIND: &str = r#"
struct Gap { float scale; float3 colour; };
struct Params { float gain; float3x3 rotation; float2x3 wide; float3x2 tall; uint flags[3]; };
struct Inner { float4 tint; RWStructuredBuffer<float> values; };
struct Outer { float weight; ParameterBlock<Inner> inner; StructuredBuffer<uint> ids; };

StructuredBuffer<Gap> gaps;
RWStructuredBuffer<float4> results;
ConstantBuffer<Params> params;
cbuffer Named { float2 offset; };
uniform float factor;
ParameterBlock<Outer> block;
RWStructuredBuffer<float> spare;

[shader("compute")]
[numthreads(8, 1, 1)]
void run(uint3 id : SV_DispatchThreadID, uniform float bias, uniform float2x3 shear)
{
    Gap gap = gaps[id.x];
    float3 turned = mul(params.rotation, gap.colour) + mul(params.wide, float3(1, 2, 3)).xyx;
    float2 skew = mul(params.tall, float2(1, 2)).xy + mul(shear, float3(1, 1, 1));
    results[id.x] = float4(turned * gap.scale * params.gain + offset.x, factor + bias + skew.x
        + float(params.flags[id.x % 3]) + block.weight + block.inner.tint.x
        + float(block.ids[id.x]));
    block.inner.values[id.x] = skew.y;
}
"#;

/// Compiles `source` for `target` in a session of its own, with the matrix
/// layout `matrix_layout` when given, and links the module with all its
/// entry points.
fn link_in(
    target: Target,
    source: &str,
    matrix_layout: Option<MatrixLayoutMode>,
) -> (LinkedProgram, TargetIndex) {
    let global = GlobalSession::new().expect("a global session");
    let mut builder = Session::builder(&global).target(target);
    if let Some(matrix_layout) = matrix_layout {
        builder = builder.matrix_layout_mode(matrix_layout);
    }
    let session = builder.build().expect("a session");
    let module = session
        .load_module_from_source("targets", "targets.slang", source)
        .expect("the module compiles")
        .into_value();
    let entry_points = module
        .entry_points()
        .expect("the entry points")
        .collect::<slang_compiler::Result<Vec<EntryPoint>>>()
        .expect("each entry point");
    let program = link_program(&session, &[&module], &entry_points, &Messages::default())
        .expect("the program");
    (program, session.target_index(0).expect("the target"))
}

/// Compiles `source` for `target` in a session of the row-major matrix
/// layout, as slang-rhi creates its sessions, and walks its kernels.
fn walk_in(target: Target, source: &str) -> Vec<KernelLayout> {
    let (program, target) = link_in(target, source, Some(MatrixLayoutMode::RowMajor));
    let (kernels, _) = walk_program(
        &program,
        target,
        UsageSource::Metadata,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        None,
        &Messages::default(),
    )
    .expect("the walk of every kernel");
    kernels
}

/// Compiles `source` for `target` as [`walk_in`] does and walks its kernels
/// without the metadata, so that every binding is used and no code is
/// generated, as a load on a device of CUDA or of the CPU walks them.
fn walk_used_in(target: Target, source: &str) -> Vec<KernelLayout> {
    let (program, target) = link_in(target, source, Some(MatrixLayoutMode::RowMajor));
    let (kernels, _) = walk_program(
        &program,
        target,
        UsageSource::AllUsed,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        None,
        &Messages::default(),
    )
    .expect("the walk of every kernel");
    kernels
}

/// The SPIR-V target with the scalar layout of buffers, which slang-rhi
/// gives its sessions on Vulkan.
fn scalar_spirv() -> Target {
    Target::new(CompileTarget::Spirv)
        .options(CompilerOptions::new().glsl_force_scalar_layout(Toggle::On))
}

/// What the walk records of each parameter apart from its place and its
/// layout: its path, its kind, and its usage, and the paths of the plain
/// values of each uniform buffer and of the immediates.
fn shape_of(kernels: &[KernelLayout]) -> Vec<String> {
    let mut lines = Vec::new();
    for kernel in kernels {
        for Binding {
            path,
            usage,
            resource,
            ..
        } in &kernel.bindings
        {
            let kind = match resource {
                Resource::StorageBuffer { access, .. } => format!("storage buffer {access:?}"),
                Resource::UniformBuffer(block) => {
                    let values: Vec<&str> = block
                        .values
                        .iter()
                        .map(|value| value.path.as_str())
                        .collect();
                    format!("uniform buffer {values:?}")
                }
                Resource::Texture(ty) => format!("texture {ty} of {:?}", ty.kind),
                Resource::Sampler { compares } => format!("sampler, compares {compares}"),
                Resource::AccelerationStructure => "acceleration structure".to_owned(),
                Resource::CooperativeVectorMatrix { access } => {
                    format!("cooperative vector matrix {access:?}")
                }
            };
            lines.push(format!("{}: `{path}` {usage:?} {kind}", kernel.name));
        }
        if let Some(block) = &kernel.immediates {
            let values: Vec<&str> = block
                .values
                .iter()
                .map(|value| value.path.as_str())
                .collect();
            lines.push(format!("{}: immediates {values:?}", kernel.name));
        }
    }
    lines.sort();
    lines
}

#[test]
fn the_scalar_layout_of_spirv_packs_structures_and_matrix_rows() {
    let walked = walk_in(scalar_spirv(), EVERY_KIND);
    insta::assert_snapshot!("targets_scalar_spirv", render(&walked));
}

#[test]
fn ptx_and_host_callable_lay_out_every_kind_with_every_binding_used() {
    for (name, target) in [
        ("targets_ptx", CompileTarget::Ptx),
        ("targets_host_callable", CompileTarget::ShaderHostCallable),
    ] {
        let walked = walk_used_in(Target::new(target), EVERY_KIND);
        assert!(
            walked[0]
                .bindings
                .iter()
                .all(|binding| binding.usage == Usage::Used),
            "{name}"
        );
        insta::assert_snapshot!(name, render(&walked));
    }
}

/// A kernel with a `bool`, a vector, an array, and a matrix of `bool` in a
/// constant buffer, a vector of `bool` among the global uniforms, and a
/// `bool` among the parameters of its entry point.
const BOOLS: &str = r#"
struct Flags { float gain; bool on; bool3 mask; bool bits[2]; bool2x2 grid; };

ConstantBuffer<Flags> flags;
uniform bool2 pair;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uint3 id : SV_DispatchThreadID, uniform bool flip)
{
    results[0] = flags.on && flags.mask.y && pair.x && flip ? flags.gain : 0.0;
    results[1] = flags.bits[1] && flags.grid[1][0] ? 1.0 : 0.0;
}
"#;

/// Returns the path, the size of the whole value, and the size of each
/// scalar of every plain value of `kernels` that is a `bool`, in the order of
/// their paths.
fn bools(kernels: &[KernelLayout]) -> Vec<(String, u64, u64)> {
    let mut found = Vec::new();
    for kernel in kernels {
        let blocks = kernel
            .bindings
            .iter()
            .filter_map(|binding| match &binding.resource {
                Resource::UniformBuffer(block) => Some(block),
                _ => None,
            })
            .chain(kernel.immediates.as_ref());
        for block in blocks {
            for value in &block.values {
                if value.scalar == Scalar::Bool {
                    found.push((value.path.clone(), value.size, value.scalar_size));
                }
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_bool_takes_one_byte_on_ptx_and_host_callable_and_four_on_spirv() {
    for target in [CompileTarget::Ptx, CompileTarget::ShaderHostCallable] {
        assert_eq!(
            bools(&walk_used_in(Target::new(target), BOOLS)),
            [
                ("flags.bits".to_owned(), 2, 1),
                ("flags.grid".to_owned(), 4, 1),
                ("flags.mask".to_owned(), 3, 1),
                ("flags.on".to_owned(), 1, 1),
                ("flip".to_owned(), 1, 1),
                ("pair".to_owned(), 2, 1),
            ],
            "{target:?}"
        );
    }
    assert_eq!(
        bools(&walk_in(scalar_spirv(), BOOLS)),
        [
            ("flags.bits".to_owned(), 8, 4),
            ("flags.grid".to_owned(), 16, 4),
            ("flags.mask".to_owned(), 12, 4),
            ("flags.on".to_owned(), 4, 4),
            ("flip".to_owned(), 4, 4),
            ("pair".to_owned(), 8, 4),
        ]
    );
}

/// A kernel that traces ray queries against acceleration structures among
/// the global parameters, in a constant buffer, and in a parameter block,
/// with one that the code never uses.
const RAY_QUERIES: &str = r#"
struct Params { float origin; RaytracingAccelerationStructure inner; };
struct Scene { float range; RaytracingAccelerationStructure tlas; };

RaytracingAccelerationStructure scene;
ConstantBuffer<Params> params;
ParameterBlock<Scene> block;
RaytracingAccelerationStructure spare;
RWStructuredBuffer<float> hits;

float trace(RaytracingAccelerationStructure structure, float range)
{
    RayDesc ray = { float3(0.0, 0.0, params.origin), 0.0, float3(0.0, 0.0, 1.0), range };
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(structure, RAY_FLAG_NONE, 0xFF, ray);
    query.Proceed();
    return query.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? query.CommittedRayT() : -1.0;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void query()
{
    hits[0] = trace(scene, 100.0);
    hits[1] = trace(params.inner, 100.0);
    hits[2] = trace(block.tlas, block.range);
}
"#;

#[test]
fn an_acceleration_structure_is_a_binding_of_its_own_kind_wherever_it_sits() {
    let walked = walk_in(scalar_spirv(), RAY_QUERIES);
    insta::assert_snapshot!("ray_queries_scalar_spirv", render(&walked));
}

#[cfg(all(target_os = "linux", feature = "wgpu"))]
#[test]
fn an_acceleration_structure_on_dxil_keeps_the_paths_kinds_and_usage_of_spirv() {
    assert_eq!(
        shape_of(&walk_in(
            Target::new(CompileTarget::Dxil).profile("sm_6_5"),
            RAY_QUERIES
        )),
        shape_of(&walk_in(scalar_spirv(), RAY_QUERIES))
    );
}

#[test]
fn the_scalar_layout_of_spirv_keeps_the_paths_kinds_and_usage_of_the_default_layout() {
    assert_eq!(
        shape_of(&walk_in(scalar_spirv(), EVERY_KIND)),
        shape_of(&kernels(EVERY_KIND))
    );
}

/// A kernel that uses each shape of a texture, read-only and read-write, with
/// each kind of number, and both types of samplers.
const TEXTURES: &str = r#"
Texture2D<float4> image;
Texture2DArray<float2> layers;
Texture3D<int4> volume;
TextureCube<float4> sky;
TextureCubeArray<float4> skies;
Texture2D<uint> ids;
Texture2D<float> shadow;
RWTexture2D<float4> written;
RWTexture2DArray<uint> written_layers;
RWTexture3D<int> written_volume;
SamplerState smooth;
SamplerComparisonState nearer;
Texture2D<float4> spare;

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uint3 id : SV_DispatchThreadID)
{
    float2 uv = float2(id.xy) / 4.0;
    float4 colour = image.SampleLevel(smooth, uv, 0.0);
    colour.xy += layers.SampleLevel(smooth, float3(uv, 1.0), 0.0);
    colour += sky.SampleLevel(smooth, float3(uv, 1.0), 0.0);
    colour += skies.SampleLevel(smooth, float4(uv, 1.0, 1.0), 0.0);
    colour *= shadow.SampleCmpLevelZero(nearer, uv, 0.5);
    written[id.xy] = colour;
    written_layers[id] = ids.Load(int3(id.xy, 0));
    written_volume[id] = volume.Load(int4(id, 0)).x;
}
"#;

#[test]
fn the_scalar_layout_of_spirv_keeps_the_type_of_each_texture_and_sampler() {
    let walked = walk_in(scalar_spirv(), TEXTURES);
    insta::assert_snapshot!("textures_scalar_spirv", shape_of(&walked).join("\n"));
    assert_eq!(shape_of(&walked), shape_of(&kernels(TEXTURES)));
}

#[cfg(all(target_os = "linux", feature = "wgpu"))]
#[test]
fn dxil_keeps_the_type_of_each_texture_and_sampler() {
    assert_eq!(
        shape_of(&walk_in(
            Target::new(CompileTarget::Dxil).profile("sm_6_0"),
            TEXTURES
        )),
        shape_of(&walk_in(scalar_spirv(), TEXTURES))
    );
}

#[cfg(all(target_os = "linux", feature = "wgpu"))]
#[test]
fn dxil_places_each_resource_in_a_register_and_packs_the_last_row_of_a_matrix() {
    let walked = walk_in(
        Target::new(CompileTarget::Dxil).profile("sm_6_0"),
        EVERY_KIND,
    );
    insta::assert_snapshot!("targets_dxil", render(&walked));
}

#[cfg(all(target_os = "linux", feature = "wgpu"))]
#[test]
fn dxil_keeps_the_paths_kinds_and_usage_of_the_default_layout() {
    assert_eq!(
        shape_of(&walk_in(
            Target::new(CompileTarget::Dxil).profile("sm_6_0"),
            EVERY_KIND
        )),
        shape_of(&kernels(EVERY_KIND))
    );
}

/// A vertex and a fragment entry point that both sample a global texture
/// and each take a texture of their own among their parameters.
const BOTH_STAGES: &str = r#"
struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };

Texture2D<float4> heights;
SamplerState heightSampler;

[shader("vertex")]
VOut vsMain(float2 position : POSITION, uniform Texture2D<float4> shifts)
{
    VOut output;
    float height = heights.SampleLevel(heightSampler, position, 0).x;
    output.position = float4(position + shifts.Load(int3(0, 0, 0)).xy, height, 1.0);
    output.uv = position;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input, uniform Texture2D<float4> shifts) : SV_Target
{
    return heights.Sample(heightSampler, input.uv) + shifts.Load(int3(0, 0, 0));
}
"#;

/// The path, the set, the binding, and the usage of one binding of a render
/// entry point, and whether it sits among the parameters of the entry point.
type Placed = (String, u32, u32, Usage, bool);

/// Compiles `source` for `target` and walks its vertex and fragment entry
/// points, and returns, for each by its name, its bindings as their paths,
/// sets, bindings, and usage, with whether each sits among the parameters
/// of the entry point.
fn render_bindings_in(target: Target, source: &str) -> Vec<(String, Vec<Placed>)> {
    let (program, target) = link_in(target, source, None);
    let (_, records) = walk_program(
        &program,
        target,
        UsageSource::Metadata,
        |_, (layout, ..)| Ok(layout),
        |at, name, stage| {
            render_entry(at, name, stage, UsageSource::Metadata, None, |_, _| {
                Ok(Vec::new())
            })
        },
        None,
        &Messages::default(),
    )
    .expect("the walk");
    records
        .into_iter()
        .map(|(record, places, _)| {
            let layout = record.usable.expect("the entry point is usable").layout;
            let bindings = layout
                .bindings
                .into_iter()
                .zip(places)
                .map(|(binding, place)| {
                    (
                        binding.path,
                        binding.set,
                        binding.index,
                        binding.usage,
                        place.in_entry_point,
                    )
                })
                .collect();
            (record.name, bindings)
        })
        .collect()
}

fn placed(path: &str, set: u32, index: u32, usage: Usage, in_entry_point: bool) -> Placed {
    (path.to_owned(), set, index, usage, in_entry_point)
}

#[test]
fn spirv_gives_each_binding_of_both_render_stages_its_own_set_and_binding() {
    let walked = render_bindings_in(Target::new(CompileTarget::Spirv), BOTH_STAGES);
    assert_eq!(
        walked,
        [
            (
                "vsMain".to_owned(),
                vec![
                    placed("heights", 0, 0, Usage::Used, false),
                    placed("heightSampler", 0, 1, Usage::Used, false),
                    placed("shifts", 0, 2, Usage::Used, true),
                ]
            ),
            (
                "fsMain".to_owned(),
                vec![
                    placed("heights", 0, 0, Usage::Used, false),
                    placed("heightSampler", 0, 1, Usage::Used, false),
                    placed("shifts", 0, 3, Usage::Used, true),
                ]
            ),
        ]
    );
}

#[cfg(all(target_os = "linux", feature = "wgpu"))]
#[test]
fn dxil_reports_every_binding_of_both_render_stages_at_set_0_binding_0_with_its_path_and_place() {
    let walked = render_bindings_in(
        Target::new(CompileTarget::Dxil).profile("sm_6_0"),
        BOTH_STAGES,
    );
    assert_eq!(
        walked,
        [
            (
                "vsMain".to_owned(),
                vec![
                    placed("heights", 0, 0, Usage::Used, false),
                    placed("heightSampler", 0, 0, Usage::Used, false),
                    placed("shifts", 0, 0, Usage::Used, true),
                ]
            ),
            (
                "fsMain".to_owned(),
                vec![
                    placed("heights", 0, 0, Usage::Used, false),
                    placed("heightSampler", 0, 0, Usage::Used, false),
                    placed("shifts", 0, 0, Usage::Used, true),
                ]
            ),
        ]
    );
}

/// A ray generation, a miss, a closest-hit, an any-hit, an intersection, and
/// a callable entry point, which pass a ray payload, hit attributes, and
/// callable data to each other, and use global parameters, among them an
/// acceleration structure, beside a buffer that none of them uses and a ray
/// generation entry point with a `uniform` parameter of its own.
const RAY_TRACING: &str = r#"
[raypayload]
struct Payload { float4 value : read(caller) : write(closesthit, miss); };
struct Attributes { float2 unused; };
struct CallableData { float value; };

RaytracingAccelerationStructure scene;
RWStructuredBuffer<float4> results;
RWStructuredBuffer<float> spare;
uniform uint mask;
uniform float bias;

[shader("raygeneration")]
void rayGen()
{
    RayDesc ray = { float3(0.0, 0.0, 0.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    Payload payload;
    TraceRay(scene, RAY_FLAG_NONE, mask, 0, 1, 0, ray, payload);
    results[DispatchRaysIndex().x] = payload.value;
}

[shader("raygeneration")]
void withUniform(uniform float scale)
{
    results[DispatchRaysIndex().x] = float4(scale, 0.0, 0.0, 0.0);
}

[shader("miss")]
void miss(inout Payload payload)
{
    CallableData data;
    data.value = bias;
    CallShader(0, data);
    payload.value = float4(data.value, 0.0, 0.0, 0.0);
}

[shader("callable")]
void addFive(inout CallableData data) { data.value = data.value + 5.0; }

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(attributes.barycentrics, 1.0, 0.0);
}

[shader("anyhit")]
void skip(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    IgnoreHit();
}

[shader("intersection")]
void box()
{
    Attributes attributes;
    attributes.unused = float2(0.0, 0.0);
    ReportHit(1.0, 0, attributes);
}
"#;

#[test]
fn an_entry_point_of_a_ray_tracing_stage_records_its_global_bindings_and_skips_what_the_stages_pass()
 {
    let (program, target) = link_in(
        scalar_spirv(),
        RAY_TRACING,
        Some(MatrixLayoutMode::RowMajor),
    );
    let mut walked = Vec::new();
    let (kernels, records) = walk_program(
        &program,
        target,
        UsageSource::Metadata,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        Some((UsageSource::Metadata, &mut walked)),
        &Messages::default(),
    )
    .expect("the walk");
    assert!(kernels.is_empty() && records.is_empty());
    let mut out = String::new();
    for (index, record, places) in walked {
        writeln!(out, "{index} {:?} `{}`", record.stage, record.name).expect("writing to a string");
        match record.usable {
            Ok(layout) => {
                assert_eq!(places.len(), layout.bindings.len());
                assert!(places.iter().all(|place| !place.in_entry_point));
                render_bindings(&mut out, &layout.bindings, None);
            }
            Err(rejection) => {
                writeln!(out, "  rejected {:?}: {}", rejection.kind, rejection.detail)
                    .expect("writing to a string");
            }
        }
    }
    insta::assert_snapshot!("ray_tracing_scalar_spirv", out);
}

/// Walks the one ray generation entry point `rayGen` of `source` and returns
/// the rejection of its record, after it checks that the record holds one
/// and no place.
fn rejection_of_ray_generation(source: &str, usage: UsageSource) -> (ErrorKind, String) {
    let (program, target) = link_in(scalar_spirv(), source, Some(MatrixLayoutMode::RowMajor));
    let mut walked = Vec::new();
    walk_program(
        &program,
        target,
        UsageSource::Metadata,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        Some((usage, &mut walked)),
        &Messages::default(),
    )
    .expect("the walk");
    let [(_, record, places)] = walked.as_slice() else {
        panic!("one entry point of a ray tracing stage in {walked:?}");
    };
    assert_eq!(places.len(), 0, "{places:?}");
    let rejection = record
        .usable
        .as_ref()
        .expect_err("the record is a rejection");
    (rejection.kind, rejection.detail.clone())
}

#[test]
fn a_buffer_of_the_shader_record_makes_the_record_of_its_entry_point_a_rejection() {
    let rejection = rejection_of_ray_generation(
        r#"
[[vk::shader_record]]
cbuffer Record { float gain; };
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() { results[DispatchRaysIndex().x] = gain; }
"#,
        UsageSource::Metadata,
    );
    assert_eq!(
        rejection,
        (
            ErrorKind::UnsupportedParameter,
            "the parameter `Record` of the ray generation entry point `rayGen` is a buffer of the shader record of a ray tracing pipeline, which slango does not support".to_owned()
        )
    );
}

#[test]
fn a_push_constant_buffer_makes_the_record_of_its_entry_point_a_rejection() {
    let rejection = rejection_of_ray_generation(
        r#"
struct Push { float gain; };
[[vk::push_constant]]
ConstantBuffer<Push> push;
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() { results[DispatchRaysIndex().x] = push.gain; }
"#,
        UsageSource::Metadata,
    );
    assert_eq!(
        rejection,
        (
            ErrorKind::UnsupportedParameter,
            "the parameter `push` of the ray generation entry point `rayGen` is a push-constant buffer of a ray tracing pipeline, which slango does not support".to_owned()
        )
    );
}

#[test]
fn cooperative_vectors_make_the_record_of_a_ray_tracing_entry_point_a_rejection() {
    let raw = |body: &str| {
        format!(
            r#"
ByteAddressBuffer raw;
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() {{ {body} }}
"#
        )
    };
    let reads = raw("results[0] = raw.Load<float>(0);");
    let reads_nothing = raw("results[0] = 1.0;");
    let vector = raw("let x = CoopVec<float, 4>(results[0]); results[0] = (x + x)[2];");
    let buffer = "uses the byte-address buffer `raw`, which only a cooperative vector matrix binds";
    let cases = [
        (&reads, UsageSource::Metadata, buffer),
        (&reads_nothing, UsageSource::AllUsed, buffer),
        (&vector, UsageSource::Metadata, "uses cooperative vectors"),
    ];
    for (source, usage, uses) in cases {
        assert_eq!(
            rejection_of_ray_generation(source, usage),
            (
                ErrorKind::UnsupportedParameter,
                format!(
                    "the ray generation entry point `rayGen` {uses}, and slango runs cooperative vectors in compute kernels only"
                )
            ),
            "{source}"
        );
    }
}

/// The entry points `stage` of a vertex, a fragment, a ray generation, and a
/// compute shader, each in a module of its own, which holds `body` and uses
/// its variable `value`.
fn one_module_for_each_stage(body: &str) -> [String; 4] {
    [
        format!("float4 stage() : SV_Position {{ {body} return float4(value); }}"),
        format!("float4 stage() : SV_Target {{ {body} return float4(value); }}"),
        format!("void stage() {{ {body} results[0] = value; }}"),
        format!("[numthreads(1, 1, 1)] void stage() {{ {body} results[0] = value; }}"),
    ]
    .into_iter()
    .zip(["vertex", "fragment", "raygeneration", "compute"])
    .map(|(entry_point, stage)| {
        format!(
            r#"
StructuredBuffer<float> weights;
RWStructuredBuffer<float> results;
[shader("{stage}")] {entry_point}
"#
        )
    })
    .collect::<Vec<_>>()
    .try_into()
    .expect("four modules")
}

/// The product of a matrix and a cooperative vector of `x`.
const PRODUCT: &str = "coopVecMatMul<float, 4, 4>(CoopVec<float, 4>(x), CoopVecComponentType.Float32, weights, 0, CoopVecComponentType.Float32, CoopVecMatrixLayout.RowMajor, false, 16)[0]";

/// Slang checks this when it loads the module, without the compiler of DXIL.
#[test]
fn dxil_refuses_a_module_with_a_cooperative_product_in_an_entry_point_of_any_stage() {
    let global = GlobalSession::new().expect("a global session");
    let session = || {
        Session::builder(&global)
            .target(Target::new(CompileTarget::Dxil).profile("sm_6_8"))
            .build()
            .expect("a session")
    };
    let assert_refused = |session: &Session, source: &str| {
        let error = session
            .load_module_from_source("stage", "stage.slang", source)
            .expect_err("the entry point uses the product");
        assert_eq!(error.kind(), slang_compiler::ErrorKind::Compile, "{error}");
        assert!(error.to_string().contains("coopVecMatMul"), "{error}");
    };
    for source in one_module_for_each_stage(&format!("float x = 1.0; float value = {PRODUCT};")) {
        assert_refused(&session(), &source);
    }

    let library = session();
    library
        .load_module_from_source(
            "product",
            "product.slang",
            &format!(
                "StructuredBuffer<float> weights; public float product(float x) {{ return {PRODUCT}; }}"
            ),
        )
        .map(drop)
        .expect("a function with the product compiles on its own");
    assert_refused(
        &library,
        r#"
import product;
RWStructuredBuffer<float> results;
[shader("compute")] [numthreads(1, 1, 1)] void stage() { results[0] = product(1.0); }
"#,
    );
}

#[cfg(all(target_os = "linux", feature = "wgpu"))]
#[test]
fn a_cooperative_vector_without_a_product_is_plain_code_on_dxil() {
    let body = "let x = CoopVec<float, 4>(weights[0]); float value = (x + x)[2];";
    let usable = one_module_for_each_stage(body).map(|source| {
        let (program, target) = link_in(
            Target::new(CompileTarget::Dxil).profile("sm_6_8"),
            &source,
            Some(MatrixLayoutMode::RowMajor),
        );
        let mut traced = Vec::new();
        let (kernels, render) = walk_program(
            &program,
            target,
            UsageSource::Metadata,
            |_, (_, _, code, _)| Ok(code.is_some_and(|code| !code.cooperative_vectors)),
            |at, name, stage| {
                render_entry(at, name, stage, UsageSource::Metadata, None, |_, _| {
                    Ok(Vec::new())
                })
                .0
                .usable
                .is_ok()
            },
            Some((UsageSource::Metadata, &mut traced)),
            &Messages::default(),
        )
        .expect("the walk");
        let traced = traced.iter().map(|(_, record, _)| record.usable.is_ok());
        kernels
            .into_iter()
            .chain(render)
            .chain(traced)
            .collect::<Vec<_>>()
    });
    assert_eq!(usable, [[true], [true], [true], [true]]);
}

#[test]
fn one_name_of_two_ray_tracing_stages_gives_a_record_for_each_stage() {
    let (program, target) = link_in(
        scalar_spirv(),
        r#"
[raypayload]
struct Payload { float4 value : read(caller) : write(closesthit, miss); };
RaytracingAccelerationStructure scene;
RWStructuredBuffer<float4> results;

[shader("raygeneration")]
void rayGen()
{
    RayDesc ray = { float3(0.0, 0.0, 0.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    Payload payload;
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    results[DispatchRaysIndex().x] = payload.value;
}

[shader("miss")]
void shade(inout Payload payload) { payload.value = float4(1.0, 0.0, 0.0, 0.0); }

[shader("closesthit")]
void shade(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = float4(2.0, 0.0, 0.0, 0.0);
}
"#,
        Some(MatrixLayoutMode::RowMajor),
    );
    let mut walked = Vec::new();
    walk_program(
        &program,
        target,
        UsageSource::Metadata,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        Some((UsageSource::Metadata, &mut walked)),
        &Messages::default(),
    )
    .expect("the walk");
    let keys: Vec<String> = walked
        .iter()
        .map(|(_, record, _)| {
            format!(
                "{:?} {} {}",
                record.stage,
                record.name,
                record.usable.is_ok()
            )
        })
        .collect();
    assert_eq!(
        keys,
        [
            "RayGeneration rayGen true",
            "Miss shade true",
            "ClosestHit shade true"
        ]
    );
}

/// A kernel that writes through pointers among the global parameters, in a
/// structure of a constant buffer, and among the parameters of its entry
/// point.
const POINTERS: &str = r#"
struct Inner { float* ptr; };
struct Places { uint count; Inner target; };

uniform float* source;
uniform float gain;
ConstantBuffer<Places> places;

[shader("compute")]
[numthreads(4, 1, 1)]
void run(uint3 id : SV_DispatchThreadID, uniform uint* seen)
{
    if (id.x < places.count)
    {
        places.target.ptr[id.x] = source[id.x] * gain;
        seen[id.x] = 1;
    }
}
"#;

#[test]
fn a_pointer_is_recorded_by_the_path_of_its_leaf_on_every_target_that_has_pointers() {
    for (walked, first) in [
        (walk_in(scalar_spirv(), POINTERS), "source"),
        (
            walk_used_in(Target::new(CompileTarget::Ptx), POINTERS),
            "places.target.ptr",
        ),
        (
            walk_used_in(Target::new(CompileTarget::ShaderHostCallable), POINTERS),
            "places.target.ptr",
        ),
    ] {
        let [kernel] = walked.as_slice() else {
            panic!("one kernel in {walked:?}");
        };
        let paths = |block: &UniformBlock| -> Vec<String> {
            block
                .pointers
                .iter()
                .map(|pointer| pointer.path.clone())
                .collect()
        };
        let pointers = |path: &str| {
            kernel
                .bindings
                .iter()
                .find(|binding| binding.path == path)
                .and_then(|binding| match &binding.resource {
                    Resource::UniformBuffer(block) => Some(paths(block)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("the uniform buffer `{path}` in {kernel:?}"))
        };
        assert_eq!(pointers(""), ["source"]);
        assert_eq!(pointers("places"), ["places.target.ptr"]);
        let immediates = kernel.immediates.as_ref().expect("the immediates");
        assert_eq!(paths(immediates), ["seen"]);
        assert_eq!(
            used_pointer(&kernel.bindings, Some(immediates)),
            Some(first)
        );
        let no_bindings: &[Binding] = &[];
        assert_eq!(used_pointer(no_bindings, Some(immediates)), Some("seen"));
    }
}

#[test]
fn a_pointer_records_the_size_of_one_of_its_values() {
    let source = r#"
struct Row { float3 first; double second; };
uniform float* numbers;
uniform float3* triples;
uniform Row* rows;
uniform float** nested;
uniform void* anything;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { numbers[0] = triples[0].x + rows[0].first.y + nested[0][0]; }
"#;
    for walked in [
        walk_in(scalar_spirv(), source),
        walk_used_in(Target::new(CompileTarget::Ptx), source),
        walk_used_in(Target::new(CompileTarget::ShaderHostCallable), source),
    ] {
        let block = walked
            .iter()
            .flat_map(|kernel| &kernel.bindings)
            .find_map(|binding| match &binding.resource {
                Resource::UniformBuffer(block) => Some(block),
                _ => None,
            })
            .expect("the block of the global values");
        let sizes: Vec<_> = block
            .pointers
            .iter()
            .map(|pointer| (pointer.path.as_str(), pointer.pointee_size))
            .collect();
        assert_eq!(
            sizes,
            [
                ("numbers", 4),
                ("triples", 12),
                ("rows", 24),
                ("nested", 8),
                ("anything", 16)
            ]
        );
    }
}

#[test]
fn a_payload_with_a_hidden_size_is_no_parameter_that_a_program_sets() {
    for ty in ["NativeString", "CoopVec<float, 4>"] {
        let source = format!("[shader(\"miss\")]\nvoid run(inout {ty} payload) {{}}\n");
        let (program, target) = link_in(Target::new(CompileTarget::Ptx), &source, None);
        let role = Role::RayTracing(RayTracingStage::Miss);
        let found = stored_resource(&program, target, 0, role, &"the miss entry point `run`");
        assert_eq!(found.expect("the search"), None, "{ty}");
    }
}

#[test]
fn no_plain_value_covers_a_tensor_view() {
    const FIELDS: &str = "float before; TensorView<float> view; float after;";
    for (globals, path) in [
        (
            format!("struct Views {{ {FIELDS} }}; uniform Views views;"),
            "views.",
        ),
        (
            format!("struct Views {{ {FIELDS} }}; ConstantBuffer<Views> views;"),
            "views.",
        ),
        (
            format!("struct Views {{ {FIELDS} }}; ParameterBlock<Views> views;"),
            "views.",
        ),
        (
            "uniform float before; uniform TensorView<float> view; uniform float after;".to_owned(),
            "",
        ),
    ] {
        let source =
            format!("{globals}\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid run() {{}}");
        for target in [CompileTarget::Ptx, CompileTarget::CudaSource] {
            let walked = walk_used_in(Target::new(target), &source);
            let values: Vec<_> = walked
                .iter()
                .flat_map(|kernel| {
                    kernel
                        .bindings
                        .iter()
                        .filter_map(|binding| match &binding.resource {
                            Resource::UniformBuffer(block) => Some(block),
                            _ => None,
                        })
                        .chain(&kernel.immediates)
                })
                .flat_map(|block| &block.values)
                .map(|value| (value.path.clone(), value.offset, value.size))
                .collect();
            assert_eq!(
                values,
                [
                    (format!("{path}before"), 0, 4),
                    (format!("{path}after"), 64, 4)
                ],
                "{globals}"
            );
        }
    }
}

#[test]
fn a_target_without_pointers_reports_a_refused_parameter_before_it_generates_code() {
    let usage = UsageSource::MetadataWithoutPointers;
    let source = |stage: &str| {
        format!(
            r"
uniform float* sources[2];
RWStructuredBuffer<float> results;
{stage}
void run() {{ results[0] = sources[1][0]; }}
"
        )
    };
    let target = || Target::new(CompileTarget::Dxil).profile("sm_6_6");
    let (program, index) = link_in(
        target(),
        &source("[shader(\"compute\")] [numthreads(1, 1, 1)]"),
        None,
    );
    let error = walk_program(
        &program,
        index,
        usage,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        None,
        &Messages::default(),
    )
    .expect_err("the walk refuses the array");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    assert!(error.to_string().contains("`sources`"), "{error}");
    let (program, index) = link_in(target(), &source("[shader(\"fragment\")]"), None);
    let (_, records) = walk_program(
        &program,
        index,
        usage,
        |_, _| Ok(()),
        |at, name, stage| {
            render_entry(at, name, stage, usage, None, |_, _| {
                panic!("no code is generated for a refused entry point")
            })
            .0
        },
        None,
        &Messages::default(),
    )
    .expect("the walk");
    let [record] = records.as_slice() else {
        panic!("one record in {records:?}");
    };
    let rejection = record.usable.as_ref().expect_err("a rejection");
    assert_eq!(rejection.kind, ErrorKind::UnsupportedParameter);
    assert!(
        rejection.detail.contains("`sources`"),
        "{}",
        rejection.detail
    );
}

#[test]
fn a_global_pointer_is_found_before_a_parameter_that_the_walk_refuses() {
    let (program, target) = link_in(
        Target::new(CompileTarget::Dxil).profile("sm_6_6"),
        "uniform float* values;\nTexture3D<float> volume;\n",
        None,
    );
    let layout = program.layout(target).expect("the layout").into_value();
    assert_eq!(global_pointer(layout).as_deref(), Some("values"));
}

#[test]
fn a_walk_finds_a_handle_among_the_parameters_and_behind_a_pointer() {
    const TYPES: &str = "struct Inner { uint id; DescriptorHandle<Texture2D> image; };\nstruct Outer { Inner inners[2]; };\n";
    for (parameter, expected) in [
        ("uniform float* values;", false),
        ("uniform uint2 pair;", false),
        ("StructuredBuffer<uint2> pairs;", false),
        ("uniform Outer* outers;", true),
        ("uniform DescriptorHandle<SamplerState>* samplers;", true),
        ("uniform Inner inner;", true),
        ("StructuredBuffer<Outer> outers;", true),
    ] {
        let source = format!("{TYPES}{parameter}\n");
        let (program, target) = link_in(scalar_spirv(), &source, None);
        let layout = program.layout(target).expect("the layout").into_value();
        let mut walk = Walk::new(layout, "", Role::Kernel, None);
        walk.globals(layout).expect("the walk");
        assert_eq!(walk.declares_handle.get(), expected, "{parameter}");
    }
}

/// Returns the numbers that the walk recorded for the handles at `images`, for
/// a kernel that uses none of them, where `length` is the length of the array
/// and `declaration` declares what the length names.
fn numbers_of_an_array(target: Target, declaration: &str, length: &str) -> Numbers {
    let source = format!(
        "{declaration}
        uniform DescriptorHandle<Texture2D> images[{length}];
        RWStructuredBuffer<float> output;
        [shader(\"compute\")] [numthreads(1, 1, 1)] void run() {{ output[0] = 1.0; }}"
    );
    let kernels = walk_used_in(target, &source);
    let handle = kernels[0]
        .bindings
        .iter()
        .find_map(|binding| match &binding.resource {
            Resource::UniformBuffer(block) => {
                block.handles.iter().find(|handle| handle.path == "images")
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("the handles in {kernels:#?}"));
    handle.numbers.clone()
}

/// Returns whether Slang finds the downstream compiler of `format`, or prints
/// the line of a skip.
///
/// A build of Slang from source needs a C++ compiler, so a build with the
/// feature `vendored` always finds the one for host-callable code here.
fn finds_downstream_compiler(format: CompileTarget) -> bool {
    let global = GlobalSession::new().expect("a global session");
    let is_built_with = cfg!(feature = "vendored") && format == CompileTarget::ShaderHostCallable;
    let found = is_built_with || global.check_target_support(format).is_ok();
    if !found {
        println!("slango test skipped: Slang finds no downstream compiler for {format:?}");
    }
    found
}

#[test]
fn an_unused_array_of_handles_loads_on_every_target() {
    for target in [CompileTarget::Ptx, CompileTarget::ShaderHostCallable] {
        if !finds_downstream_compiler(target) {
            continue;
        }
        let numbers = numbers_of_an_array(Target::new(target), "", "2");
        assert_eq!(numbers, Numbers::None, "{target:?}");
    }
    let numbers = numbers_of_an_array(scalar_spirv(), "", "2");
    assert!(matches!(numbers, Numbers::Plain(_)), "{numbers:?}");
}

#[test]
fn an_unused_array_of_handles_with_a_link_time_length_loads_with_the_reason() {
    let declaration = "extern static const int COUNT = 2;";
    let numbers = |target| numbers_of_an_array(target, declaration, "COUNT");
    if finds_downstream_compiler(CompileTarget::Ptx) {
        assert_eq!(numbers(Target::new(CompileTarget::Ptx)), Numbers::None);
    }
    let reason = "an array whose length is a link-time constant (`extern static const`)";
    assert_eq!(
        numbers(scalar_spirv()),
        Numbers::Unsupported(reason.to_owned())
    );
}

#[test]
fn an_array_of_pointers_is_an_unsupported_parameter() {
    let (program, target) = link_in(
        scalar_spirv(),
        r#"
uniform float* sources[2];
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { results[0] = sources[1][0]; }
"#,
        None,
    );
    let error = walk_program(
        &program,
        target,
        UsageSource::Metadata,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        None,
        &Messages::default(),
    )
    .expect_err("the walk refuses the array");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter);
    assert!(error.to_string().contains("`sources`"), "{error}");
}

/// An entry point of each kind that uses no pointer, in a module with a
/// global one and a buffer of handles, which can lead to the bindless heap.
const UNUSED_POINTER: &str = r#"
struct Held { DescriptorHandle<StructuredBuffer<float>> values; };
uniform float* unused;
StructuredBuffer<Held> held;
RWStructuredBuffer<float4> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run() { results[0] = 1.0; }

[shader("vertex")]
float4 vsMain(float2 position : POSITION) : SV_Position { return float4(position, 0.0, 1.0); }

[shader("fragment")]
float4 fsMain() : SV_Target { return 1.0; }

[shader("raygeneration")]
void rayGen() { results[0] = 1.0; }
"#;

#[test]
fn a_target_without_pointers_refuses_every_entry_point_that_declares_one_without_generating_code() {
    let usage = UsageSource::MetadataWithoutPointers;
    let (program, target) = link_in(
        Target::new(CompileTarget::Dxil).profile("sm_6_6"),
        UNUSED_POINTER,
        Some(MatrixLayoutMode::RowMajor),
    );
    let mut walked = Vec::new();
    let (kernels, records) = walk_program(
        &program,
        target,
        usage,
        |_, (.., pointer)| Ok(pointer),
        |at, name, stage| {
            render_entry(at, name, stage, usage, None, |_, _| {
                panic!("no code is generated for a refused entry point")
            })
            .0
        },
        Some((usage, &mut walked)),
        &Messages::default(),
    )
    .expect("the walk generates no code that could fail");
    assert_eq!(kernels, [Some("unused".to_owned())]);
    let rejections: Vec<_> = records
        .into_iter()
        .map(|record| record.usable.err())
        .chain(walked.into_iter().map(|(_, record, _)| record.usable.err()))
        .map(|rejection| rejection.expect("the record is a rejection"))
        .collect();
    let details: Vec<&str> = rejections
        .iter()
        .map(|rejection| rejection.detail.as_str())
        .collect();
    assert_eq!(
        details,
        [
            "the vertex entry point `vsMain` declares the pointer `unused`, and Slang compiles no pointers for the device",
            "the fragment entry point `fsMain` declares the pointer `unused`, and Slang compiles no pointers for the device",
            "the ray generation entry point `rayGen` declares the pointer `unused`, and Slang compiles no pointers for the device",
        ]
    );
    for rejection in rejections {
        assert_eq!(rejection.kind, ErrorKind::UnsupportedParameter);
    }
    let layout = program.layout(target).expect("the layout").into_value();
    assert_eq!(global_pointer(layout).as_deref(), Some("unused"));
}

#[test]
fn a_kernel_with_a_pointer_and_a_handle_generates_no_code_for_a_target_without_pointers() {
    let (program, target) = link_in(
        Target::new(CompileTarget::Dxil).profile("sm_6_6"),
        r#"
struct Held { DescriptorHandle<StructuredBuffer<float>> values; };
StructuredBuffer<Held> held;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uniform float* numbers) { results[0] = numbers[0]; }
"#,
        None,
    );
    let (kernels, _) = walk_program(
        &program,
        target,
        UsageSource::MetadataWithoutPointers,
        |_, (_, _, code, pointer)| Ok((code.is_some(), pointer)),
        |_, _, _| (),
        None,
        &Messages::default(),
    )
    .expect("the walk generates no code that could fail");
    assert_eq!(kernels, [(false, Some("numbers".to_owned()))]);
}

#[test]
fn a_target_without_pointers_finds_a_pointer_wherever_a_kernel_declares_it() {
    for (parameters, arguments, path) in [
        (
            "struct S { uint count; float* ptr; }; uniform S s;",
            "",
            "s.ptr",
        ),
        ("struct S { float* ptr; }; uniform S s;", "", "s.ptr"),
        (
            "struct S { float* ptr; }; ConstantBuffer<S> s;",
            "",
            "s.ptr",
        ),
        (
            "struct S { float* ptr; }; ParameterBlock<S> s;",
            "",
            "s.ptr",
        ),
        ("uniform uint count; uniform float* values;", "", "values"),
        ("", "uniform float* values", "values"),
    ] {
        let source = format!(
            "{parameters}\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid run({arguments}) {{}}"
        );
        let (program, target) = link_in(
            Target::new(CompileTarget::Dxil).profile("sm_6_6"),
            &source,
            None,
        );
        let (kernels, _) = walk_program(
            &program,
            target,
            UsageSource::MetadataWithoutPointers,
            |_, (.., pointer)| Ok(pointer),
            |_, _, _| (),
            None,
            &Messages::default(),
        )
        .unwrap_or_else(|error| panic!("the walk of `{source}`: {error}"));
        assert_eq!(kernels, [Some(path.to_owned())], "{source}");
    }
}

#[test]
fn a_ray_tracing_entry_point_that_uses_a_pointer_is_a_rejection() {
    let (kind, detail) = rejection_of_ray_generation(
        r#"
uniform float* values;

[shader("raygeneration")]
void rayGen() { values[DispatchRaysIndex().x] = 1.0; }
"#,
        UsageSource::Metadata,
    );
    assert_eq!(kind, ErrorKind::UnsupportedParameter);
    assert_eq!(
        detail,
        "the ray generation entry point `rayGen` uses the pointer `values`, and slango takes the address of a buffer in compute kernels only"
    );
}
