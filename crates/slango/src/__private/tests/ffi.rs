use std::path::{Path, PathBuf};

use slang_compiler::{
    CompileTarget, CompilerOptions, EntryPoint, GlobalSession, MatrixLayoutMode, Target, Toggle,
};

use super::super::interface::describe;
use super::super::{
    Access, ElementType, FieldType, HandleType, Interface, KernelInterface, Parameter,
    ParameterKind, Pointee, Precompiled, RayTracingEntryPoint, RayTracingInterface,
    RayTracingStage, Scalar, Shape, Structure, UniformStructure, ValueType, precompile_file,
    slang_handle_type, slang_type, slang_value_type,
};
use crate::encoding::decode;
use crate::error::{ErrorKind, Result};
use crate::layout::{
    self, Compilation, Compiled, Messages, PackedParameters, PackedStructures, RayTracingRecords,
    Source, UsageSource,
};
use crate::module::SourceFile;

fn shaders() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/slango/shaders")
}

fn precompile(name: &str) -> Precompiled {
    precompile_file(&shaders().join(name)).expect("the shader precompiles")
}

fn file_names(paths: &[PathBuf]) -> Vec<&str> {
    let mut names: Vec<&str> = paths
        .iter()
        .filter_map(|path| path.file_name()?.to_str())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn every_test_shader_precompiles_to_the_snapshot_and_description_that_a_load_compiles() {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(shaders())
        .expect("the directory of the test shaders")
        .map(|entry| entry.expect("an entry of the directory").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "slang")
        })
        .collect();
    paths.sort();
    assert!(paths.len() >= 5, "the test shaders {paths:?}");
    for path in paths {
        let file = SourceFile::read(&path, &[]).expect("the shader is read");
        let (loaded, _) = layout::compile(&file.source(), None, &Messages::default())
            .expect("the shader compiles");
        let (compilation, _) = layout::compile(
            &file.source(),
            Some(RayTracingRecords),
            &Messages::default(),
        )
        .expect("the shader compiles for its description");
        let packed =
            layout::packed_structures(&file.source()).expect("the packed structures are read");
        let precompiled = precompile_file(&path).expect("the shader precompiles");
        let decoded = decode(&precompiled.encoded).expect("the encoded snapshot decodes");
        assert_eq!(decoded, loaded.compiled, "{}", path.display());
        assert_eq!(
            precompiled.interface,
            describe(&compilation, &packed).expect("the description"),
            "{}",
            path.display()
        );
    }
}

fn parameter(path: &str, kind: ParameterKind) -> Parameter {
    Parameter {
        path: path.to_owned(),
        kind,
    }
}

fn scalar(scalar: Scalar) -> ParameterKind {
    ParameterKind::Value(ValueType {
        scalar,
        shape: Shape::Scalar,
    })
}

#[test]
fn the_description_of_a_kernel_names_each_parameter_with_its_kind_and_type() {
    let interface = precompile("scale.slang").interface;
    assert_eq!(
        interface.kernels,
        [KernelInterface {
            uses_bindless: false,
            name: "scale".to_owned(),
            thread_group_size: [64, 1, 1],
            parameters: vec![
                parameter("factor", scalar(Scalar::Float32)),
                parameter("count", scalar(Scalar::Uint32)),
                parameter(
                    "data",
                    ParameterKind::Buffer {
                        used: true,
                        access: Access::ReadWrite,
                        element: ElementType::Plain {
                            scalar: Scalar::Float32,
                            components: 1,
                        },
                        packed: None,
                    },
                ),
            ],
            structures: Vec::new(),
        }]
    );
    assert_eq!(file_names(&interface.dependencies), ["scale.slang"]);
}

/// Returns the structure of the first buffer of structures of a test shader,
/// with the layout of the backend wgpu and the packed layout.
fn element_structures(name: &str) -> (Structure, Structure) {
    precompile(name)
        .interface
        .kernels
        .into_iter()
        .flat_map(|kernel| kernel.parameters)
        .find_map(|parameter| match parameter.kind {
            ParameterKind::Buffer {
                element: ElementType::Structure(structure),
                packed: Some(packed),
                ..
            } => Some((structure, packed)),
            ParameterKind::Value(_)
            | ParameterKind::Handle(_)
            | ParameterKind::Buffer { .. }
            | ParameterKind::Texture { .. }
            | ParameterKind::Sampler { .. }
            | ParameterKind::AccelerationStructure { .. }
            | ParameterKind::UnusedCooperativeMatrix => None,
        })
        .expect("a buffer of structures")
}

fn fields(structure: &Structure) -> Vec<(&str, u64)> {
    structure
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field.offset))
        .collect()
}

#[test]
fn the_description_of_a_buffer_of_structures_names_the_structure_and_its_fields() {
    let (element, _) = element_structures("particles.slang");
    assert_eq!((element.name.as_str(), element.size), ("Particle", 32));
    assert_eq!(
        fields(&element),
        [("position", 0), ("mass", 12), ("velocity", 16)]
    );
}

#[test]
fn the_packed_layout_of_a_buffer_of_structures_is_the_scalar_layout_of_spirv() {
    let (element, packed) = element_structures("particles.slang");
    assert_eq!((packed.name.as_str(), packed.size), ("Particle", 24));
    assert_eq!(fields(&packed), fields(&element));
}

#[test]
fn the_description_names_each_module_of_the_session_with_the_files_read_for_it() {
    let interface = precompile("two_kernels.slang").interface;
    let modules: Vec<(&str, Vec<&str>)> = interface
        .modules
        .iter()
        .map(|module| {
            assert!(module.path.is_absolute(), "{}", module.path.display());
            (module.name.as_str(), file_names(&module.files))
        })
        .collect();
    assert_eq!(
        modules,
        [
            ("helpers", vec!["helpers.slang"]),
            ("two_kernels", vec!["helpers.slang", "two_kernels.slang"]),
        ]
    );
}

#[test]
fn the_files_that_slang_read_include_every_imported_file() {
    let interface = precompile("two_kernels.slang").interface;
    assert_eq!(
        file_names(&interface.dependencies),
        ["helpers.slang", "two_kernels.slang"]
    );
    for path in &interface.dependencies {
        assert!(path.is_file(), "{} is a file", path.display());
    }
}

#[test]
fn a_missing_file_is_an_io_error_and_broken_source_a_compile_error() {
    let missing = precompile_file(&shaders().join("missing.slang")).expect_err("no such file");
    assert_eq!(missing.kind(), ErrorKind::Io);
    let broken = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/shaders/broken.slang");
    let error = precompile_file(&broken).expect_err("the source does not compile");
    assert_eq!(error.kind(), ErrorKind::Compile);
}

/// Returns the type of the elements of a structured buffer without its
/// layout: the name of a plain type, or the name of a structure with the name
/// and the type of each of its fields.
fn element_text(element: &ElementType, pointees: &[Pointee]) -> String {
    match element {
        ElementType::Plain { scalar, components } => slang_type(*scalar, *components),
        ElementType::OtherPlain { name } => name.clone(),
        ElementType::Structure(structure) => structure_text(structure, pointees),
        ElementType::Composite => "composite".to_owned(),
        ElementType::Handle(handle) => slang_handle_type(handle, pointees),
    }
}

fn structure_text(structure: &Structure, pointees: &[Pointee]) -> String {
    let fields: Vec<String> = structure
        .fields
        .iter()
        .map(|field| {
            let ty = match &field.ty {
                FieldType::Value(value) => slang_value_type(value),
                FieldType::Structure(inner) => structure_text(inner, pointees),
                FieldType::Other { name } => name.clone(),
                FieldType::Handle(handle) => slang_handle_type(handle, pointees),
            };
            format!("{ty} {}", field.name)
        })
        .collect();
    format!("{} {{ {} }}", structure.name, fields.join(", "))
}

/// Returns the path, the kind, and the type of each of `parameters` without
/// any offset, size, or stride.
fn parameter_texts(parameters: &[Parameter], pointees: &[Pointee]) -> Vec<String> {
    parameters
        .iter()
        .map(|parameter| {
            let kind = match &parameter.kind {
                ParameterKind::Value(value) => slang_value_type(value),
                ParameterKind::Handle(handle) => slang_handle_type(handle, pointees),
                ParameterKind::Buffer {
                    access, element, ..
                } => format!("{access:?} buffer of {}", element_text(element, pointees)),
                ParameterKind::Texture { .. } => "texture".to_owned(),
                ParameterKind::Sampler { .. } => "sampler".to_owned(),
                ParameterKind::AccelerationStructure { used } => {
                    format!("acceleration structure, used: {used}")
                }
                ParameterKind::UnusedCooperativeMatrix => {
                    "unused cooperative vector matrix".to_owned()
                }
            };
            format!("{}: {kind}", parameter.path)
        })
        .collect()
}

fn uniform_structure(path: &str, name: &str) -> UniformStructure {
    UniformStructure {
        path: path.to_owned(),
        name: name.to_owned(),
    }
}

fn stages(interface: &Interface) -> Vec<(&str, RayTracingStage)> {
    interface
        .ray_tracing
        .entry_points
        .iter()
        .map(|RayTracingEntryPoint { name, stage, .. }| (name.as_str(), *stage))
        .collect()
}

#[test]
fn the_description_lists_the_ray_tracing_entry_points_and_every_global_parameter() {
    let interface = precompile("ray_tracing.slang").interface;
    assert_eq!(
        stages(&interface),
        [
            ("castRays", RayTracingStage::RayGeneration),
            ("missSky", RayTracingStage::Miss),
            ("hitTriangle", RayTracingStage::ClosestHit),
            ("skipHidden", RayTracingStage::AnyHit),
            ("hitBox", RayTracingStage::Intersection),
            ("brighten", RayTracingStage::Callable),
        ]
    );
    let RayTracingInterface {
        parameters,
        structures,
        ..
    } = interface.ray_tracing;
    let kernels: Vec<&str> = interface
        .kernels
        .iter()
        .map(|kernel| kernel.name.as_str())
        .collect();
    assert_eq!(kernels, ["clearResults"]);
    assert_eq!(
        parameter_texts(&parameters, &[]),
        [
            "camera.position: float3",
            "camera.lens.centre: float2",
            "camera.lens.radius: float",
            "mask: uint",
            "rays: ReadOnly buffer of Ray { float3 origin, float reach, float3 direction }",
            "results: ReadWrite buffer of float4",
            "scene: acceleration structure, used: true",
            "Settings.gain: float",
            "Settings.turn: float2x3",
            "Settings.modes: int4[2]",
            "Settings.visible: bool",
            "spare: ReadOnly buffer of uint",
            "wears: ReadOnly buffer of Wear { float3 colour, float amount }",
            "surroundings.strength: float",
            "surroundings.sky: texture",
            "surroundings.skySampler: sampler",
            "surroundings.fog.density: float",
            "surroundings.fog.colour: float3",
            "surroundings.visits: ReadWrite buffer of uint",
        ]
    );
    assert_eq!(
        structures,
        [
            uniform_structure("surroundings.fog", "Fog"),
            uniform_structure("camera", "Camera"),
            uniform_structure("camera.lens", "Lens"),
        ]
    );
    let sizes: Vec<(&str, u64, u64)> = parameters
        .iter()
        .filter_map(|parameter| match &parameter.kind {
            ParameterKind::Buffer {
                element: ElementType::Structure(element),
                packed: Some(packed),
                ..
            } => Some((parameter.path.as_str(), element.size, packed.size)),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, [("rays", 32, 28), ("wears", 16, 16)]);
}

#[test]
fn a_kernel_states_whether_its_code_uses_an_acceleration_structure() {
    let interface = precompile_text(
        r#"
RaytracingAccelerationStructure scene;
RWStructuredBuffer<uint> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void countHits()
{
    RayDesc ray = { float3(0.0, 0.0, 0.0), 0.0, float3(0.0, 0.0, 1.0), 1.0 };
    RayQuery<RAY_FLAG_NONE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    query.Proceed();
    results[0] = query.CommittedStatus();
}

[shader("compute")]
[numthreads(1, 1, 1)]
void clearResults() { results[0] = 0; }
"#,
    )
    .expect("the module precompiles")
    .interface;
    let used: Vec<(&str, Vec<&ParameterKind>)> = interface
        .kernels
        .iter()
        .map(|kernel| {
            let kinds = kernel
                .parameters
                .iter()
                .filter(|parameter| parameter.path == "scene")
                .map(|parameter| &parameter.kind)
                .collect();
            (kernel.name.as_str(), kinds)
        })
        .collect();
    assert_eq!(
        used,
        [
            (
                "countHits",
                vec![&ParameterKind::AccelerationStructure { used: true }]
            ),
            (
                "clearResults",
                vec![&ParameterKind::AccelerationStructure { used: false }]
            ),
        ]
    );
}

#[test]
fn a_module_without_a_ray_tracing_entry_point_has_an_empty_ray_tracing_description() {
    assert_eq!(
        precompile("scale.slang").interface.ray_tracing,
        RayTracingInterface {
            entry_points: Vec::new(),
            parameters: Vec::new(),
            structures: Vec::new(),
        }
    );
}

/// Compiles Slang source text whose imports resolve among the test shaders.
fn precompile_text(text: &str) -> Result<Precompiled> {
    super::super::precompile(&Source {
        name: "inline",
        path: "inline.slang",
        text,
        search_paths: &[shaders()],
    })
}

#[test]
fn a_module_with_two_stages_lists_only_their_entry_points() {
    let interface = precompile_text(
        r#"
[raypayload]
struct Payload { float value : read(caller) : write(caller, miss); };
RWStructuredBuffer<float> results;
RaytracingAccelerationStructure scene;

[shader("miss")]
void missFirst(inout Payload payload) { payload.value = 1.0; }

[shader("raygeneration")]
void castRays()
{
    RayDesc ray = { float3(0.0, 0.0, 0.0), 0.0, float3(0.0, 0.0, 1.0), 1.0 };
    Payload payload = { 0.0 };
    TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    results[0] = payload.value;
}
"#,
    )
    .expect("the module precompiles")
    .interface;
    assert_eq!(
        stages(&interface),
        [
            ("missFirst", RayTracingStage::Miss),
            ("castRays", RayTracingStage::RayGeneration),
        ]
    );
    assert_eq!(
        parameter_texts(&interface.ray_tracing.parameters, &[]),
        [
            "results: ReadWrite buffer of float",
            "scene: acceleration structure, used: true",
        ]
    );
}

/// A cause that makes the walk refuse a ray tracing entry point: the
/// declarations of the module, the parameters of its miss entry point after
/// the payload, and the text of the refusal after the name of the parameter
/// and the entry point.
struct Refusal {
    declarations: &'static str,
    miss_parameters: &'static str,
    parameter: &'static str,
    reason: &'static str,
}

const REFUSALS: [Refusal; 4] = [
    Refusal {
        declarations: "",
        miss_parameters: ", uniform float scale",
        parameter: "scale",
        reason: "a `uniform` parameter of its own, which a ray tracing pipeline of slango does not support, so declare it as a global parameter and set it on the trace",
    },
    Refusal {
        declarations: "[[vk::shader_record]] cbuffer Record { float gain; };",
        miss_parameters: "",
        parameter: "Record",
        reason: "a buffer of the shader record of a ray tracing pipeline, which slango does not support",
    },
    Refusal {
        declarations: r#"
struct Push { float gain; };
[[vk::push_constant]] ConstantBuffer<Push> push;

[shader("compute")]
[numthreads(1, 1, 1)]
void fill() { results[0] = push.gain; }
"#,
        miss_parameters: "",
        parameter: "push",
        reason: "a push-constant buffer of a ray tracing pipeline, which slango does not support",
    },
    Refusal {
        declarations: r#"
uniform double precise;

[shader("fragment")]
float4 shade() : SV_Target { return float4(float(precise), 0.0, 0.0, 1.0); }
"#,
        miss_parameters: "",
        parameter: "precise",
        reason: "a plain value of scalar type Float64, which slango does not support",
    },
];

impl Refusal {
    /// Returns the source of a module with this cause, its miss entry point,
    /// and the entry points of `others` after it.
    fn source(&self, others: &str) -> String {
        format!(
            r#"
[raypayload]
struct Payload {{ float value : read(caller) : write(caller, miss); }};
RWStructuredBuffer<float> results;
{}
[shader("miss")]
void missFirst(inout Payload payload{}) {{ payload.value = 1.0; }}
{others}
"#,
            self.declarations, self.miss_parameters
        )
    }
}

#[test]
fn a_refused_ray_tracing_entry_point_fails_a_module_with_a_ray_generation_entry_point() {
    for refusal in &REFUSALS {
        let source =
            refusal.source("[shader(\"raygeneration\")] void castRays() { results[0] = 1.0; }");
        let error = precompile_text(&source).expect_err("the walk refuses an entry point");
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
        assert_eq!(
            error.to_string(),
            format!(
                "cannot describe a Slang module: the parameter `{}` of the miss entry point `missFirst` is {}",
                refusal.parameter, refusal.reason
            )
        );
    }
}

#[test]
fn the_first_refused_entry_point_in_module_order_fails_a_module_whose_first_entry_point_is_usable()
{
    let error = precompile_text(
        r#"
[raypayload]
struct Payload { float value : read(caller) : write(caller, miss); };
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void castRays() { results[0] = 1.0; }

[shader("miss")]
void missScaled(inout Payload payload, uniform float scale) { payload.value = scale; }

[shader("miss")]
void missBiased(inout Payload payload, uniform float bias) { payload.value = bias; }
"#,
    )
    .expect_err("the walk refuses two entry points");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
    let text = error.to_string();
    assert!(
        text.contains("the parameter `scale` of the miss entry point `missScaled`"),
        "{text}"
    );
}

#[test]
fn a_generic_entry_point_is_left_out_of_a_module_with_a_ray_generation_entry_point() {
    let precompiled = precompile_text(
        r#"
interface IMaterial { float shade(); }

RWStructuredBuffer<float> results;

[raypayload]
struct Payload { float value : read(caller) : write(caller, closesthit, miss); };

[shader("raygeneration")]
void castRays() { results[DispatchRaysIndex().x] = 1.0; }

[shader("closesthit")]
void hit<M : IMaterial>(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    M material = {};
    payload.value = material.shade();
}

[shader("compute")]
[numthreads(1, 1, 1)]
void shade<M : IMaterial>() { M material = {}; results[0] = material.shade(); }

[shader("compute")]
[numthreads(1, 1, 1)]
void clear() { results[0] = 0.0; }
"#,
    )
    .expect("the module precompiles");
    let interface = precompiled.interface;
    assert_eq!(
        stages(&interface),
        [("castRays", RayTracingStage::RayGeneration)]
    );
    let kernels: Vec<&str> = interface
        .kernels
        .iter()
        .map(|kernel| kernel.name.as_str())
        .collect();
    assert_eq!(kernels, ["clear"]);
    let snapshot = decode(&precompiled.encoded).expect("the encoded snapshot decodes");
    let kernels: Vec<&str> = snapshot
        .kernels
        .iter()
        .map(|kernel| kernel.layout.name.as_str())
        .collect();
    assert_eq!(kernels, ["clear"]);
}

#[test]
fn a_refused_ray_tracing_entry_point_does_not_fail_a_module_without_a_ray_generation_entry_point() {
    for refusal in &REFUSALS {
        let interface = precompile_text(&refusal.source(""))
            .expect("the module precompiles")
            .interface;
        assert_eq!(
            interface.ray_tracing,
            RayTracingInterface {
                entry_points: vec![RayTracingEntryPoint {
                    uses_bindless: false,
                    name: "missFirst".to_owned(),
                    stage: RayTracingStage::Miss,
                }],
                parameters: Vec::new(),
                structures: Vec::new(),
            },
            "{}",
            refusal.parameter
        );
    }
}

/// Returns the description of the ray tracing entry points of a test shader
/// compiled for `target`, from reflection alone, after it checked that every
/// entry point gives the same parameters.
fn ray_tracing_in(name: &str, target: Target) -> RayTracingInterface {
    let path = shaders().join(name);
    let file = SourceFile::read(&path, &[]).expect("the shader is read");
    let global = GlobalSession::new().expect("the global session");
    let module = layout::load_module(
        &global,
        &file.source(),
        target,
        Some(MatrixLayoutMode::RowMajor),
        &Messages::default(),
    )
    .expect("the shader compiles");
    let entry_points = module
        .entry_points()
        .expect("the entry points")
        .collect::<slang_compiler::Result<Vec<EntryPoint>>>()
        .expect("each entry point");
    let program = layout::link_program(
        module.session(),
        &[&module],
        &entry_points,
        &Messages::default(),
    )
    .expect("the program links");
    let mut walked = Vec::new();
    layout::walk_program(
        &program,
        module.session().target_index(0).expect("the target"),
        UsageSource::AllUsed,
        |_, _| Ok(()),
        |_, _, _| (),
        Some((UsageSource::AllUsed, &mut walked)),
        &Messages::default(),
    )
    .expect("the walk");
    let ray_tracing: Vec<_> = walked.into_iter().map(|(_, record, _)| record).collect();
    let first = ray_tracing.first().expect("a ray tracing entry point");
    for record in &ray_tracing {
        assert_eq!(record.usable, first.usable, "{}", record.name);
    }
    let compilation = Compilation {
        compiled: Compiled {
            kernels: Vec::new(),
            render: Vec::new(),
        },
        ray_tracing,
        dependencies: Vec::new(),
        modules: Vec::new(),
    };
    let packed = PackedStructures {
        kernels: Vec::new(),
        ray_tracing: PackedParameters::default(),
    };
    describe(&compilation, &packed)
        .expect("the description")
        .ray_tracing
}

/// Returns the sorted texts of the parameters and the structures of a
/// description, whose order follows the bindings of its target.
fn sorted_texts(interface: &RayTracingInterface) -> Vec<String> {
    let mut texts = parameter_texts(&interface.parameters, &[]);
    texts.extend(
        interface
            .structures
            .iter()
            .map(|UniformStructure { path, name }| format!("{path}: structure {name}")),
    );
    texts.sort();
    texts
}

#[test]
fn the_ray_tracing_parameters_have_the_same_paths_kinds_and_types_on_every_target() {
    let expected = sorted_texts(&precompile("ray_tracing.slang").interface.ray_tracing);
    let scalar_layout = CompilerOptions::new().glsl_force_scalar_layout(Toggle::On);
    for (name, target) in [
        (
            "SPIR-V with the scalar layout",
            Target::new(CompileTarget::Spirv).options(scalar_layout),
        ),
        ("DXIL", Target::new(CompileTarget::Dxil).profile("sm_6_5")),
        ("PTX", Target::new(CompileTarget::Ptx)),
    ] {
        let interface = ray_tracing_in("ray_tracing.slang", target);
        assert_eq!(sorted_texts(&interface), expected, "{name}");
    }
}

#[test]
fn a_kernel_that_uses_a_pointer_does_not_precompile() {
    for source in [
        r#"
uniform float* values;

[shader("compute")]
[numthreads(4, 1, 1)]
void run(uint3 id : SV_DispatchThreadID) { values[id.x] = 1.0; }
"#,
        r#"
[shader("compute")]
[numthreads(4, 1, 1)]
void run(uint3 id : SV_DispatchThreadID, uniform float* values) { values[id.x] = 1.0; }
"#,
    ] {
        let error = precompile_text(source).expect_err("generated code cannot set a pointer");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(
            error
                .to_string()
                .contains("the kernel `run` uses the pointer `values`"),
            "{error}"
        );
    }
}

#[test]
fn the_values_and_the_handles_of_a_block_keep_the_order_of_their_declaration() {
    let interface = precompile_text(
        r#"
struct View
{
    DescriptorHandle<SamplerState> point;
    float scale;
    DescriptorHandle<Texture2D> image;
    DescriptorHandle<StructuredBuffer<uint>> counts;
    uint2 size;
};

ConstantBuffer<View> view;
StructuredBuffer<View> views;

cbuffer Placed
{
    float later : packoffset(c1);
    DescriptorHandle<SamplerState> between : packoffset(c2);
    float earlier : packoffset(c0);
};
RWStructuredBuffer<float4> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uint3 id : SV_DispatchThreadID, uniform DescriptorHandle<Texture2D> first, uniform float last)
{
    output[0] = first.SampleLevel(view.point, float2(0.5), 0.0) * last * later * earlier
        + views[id.x].scale;
}
"#,
    )
    .expect("the module compiles")
    .interface;
    let [run] = &interface.kernels[..] else {
        panic!("one kernel in {interface:#?}");
    };
    let within = |prefix: &str| {
        run.parameters
            .iter()
            .filter_map(|parameter| parameter.path.strip_prefix(prefix))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        within("view."),
        ["point", "scale", "image", "counts", "size"]
    );
    assert_eq!(within("Placed."), ["later", "between", "earlier"]);
    let paths = within("");
    assert!(paths.ends_with(&["first", "last"]), "{paths:?}");
    let element = run
        .parameters
        .iter()
        .find_map(|parameter| match &parameter.kind {
            ParameterKind::Buffer {
                element: ElementType::Structure(structure),
                ..
            } => Some(structure),
            _ => None,
        });
    let element = element.expect("the buffer of structures");
    let names: Vec<&str> = element.fields.iter().map(|field| &*field.name).collect();
    assert_eq!(names, within("view."));
}

#[test]
fn the_description_names_each_handle_with_the_type_and_both_layouts_of_its_elements() {
    let interface = precompile("handles.slang").interface;
    let [shade, ignore] = &interface.kernels[..] else {
        panic!("two kernels in {interface:#?}");
    };
    assert_eq!((shade.name.as_str(), shade.uses_bindless), ("shade", true));
    assert_eq!(
        (ignore.name.as_str(), ignore.uses_bindless),
        ("ignore", false)
    );
    let mut texts = parameter_texts(&shade.parameters, &interface.pointees);
    texts.sort();
    assert_eq!(
        texts,
        [
            "comparison: DescriptorHandle<SamplerComparisonState>",
            "counters: DescriptorHandle<RWStructuredBuffer<uint>>",
            "groups: DescriptorHandle<RWStructuredBuffer<matrix or array>>",
            "images: DescriptorHandle<Texture2D<vector<float,4>>>[2]",
            "materials: ReadOnly buffer of Material { uint count, DescriptorHandle<StructuredBuffer<float4>> values, DescriptorHandle<Texture2D> image, float3 tint }",
            "matrices: DescriptorHandle<StructuredBuffer<matrix or array>>",
            "nodes: DescriptorHandle<StructuredBuffer<Node>>",
            "others: DescriptorHandle<StructuredBuffer<Material>>",
            "output: ReadWrite buffer of float",
            "pairs: DescriptorHandle<StructuredBuffer<DescriptorHandle<Texture2D<vector<float,4>>>[2]>>",
            "settings.filter: DescriptorHandle<SamplerState>",
            "settings.scale: float",
        ]
    );
    assert!(
        shade
            .structures
            .contains(&uniform_structure("settings", "Settings"))
    );
    let kind = |path: &str| {
        shade
            .parameters
            .iter()
            .find(|parameter| parameter.path == path)
            .map(|parameter| &parameter.kind)
    };
    let Some(ParameterKind::Buffer {
        element: ElementType::Structure(bound),
        packed: Some(bound_packed),
        used: true,
        ..
    }) = kind("materials")
    else {
        panic!("{:#?}", kind("materials"));
    };
    let pointee = |path: &str| match kind(path) {
        Some(ParameterKind::Handle(HandleType::Buffer { pointee, .. })) => {
            &interface.pointees[*pointee]
        }
        other => panic!("{other:#?}"),
    };
    let Pointee { element, packed } = pointee("others");
    assert_eq!(*element, ElementType::Structure(bound.clone()));
    assert_eq!(packed.as_ref(), Some(bound_packed));
    assert_eq!(
        (bound_packed.size, fields(bound_packed)),
        (
            32,
            vec![("count", 0), ("values", 4), ("image", 12), ("tint", 20)]
        )
    );
    let ElementType::Structure(node) = &pointee("nodes").element else {
        panic!("{:#?}", pointee("nodes"));
    };
    assert_eq!(node.name, "Node");
    assert!(
        matches!(
            node.fields.first().map(|field| &field.ty),
            Some(FieldType::Handle(HandleType::Other { .. }))
        ),
        "{node:#?}"
    );
}

/// A module whose structure `Level0` leads through `count` levels of buffers,
/// each of which two handles of the level before name.
fn levels(count: usize) -> String {
    let structures = (0..count).rev().fold(String::new(), |text, level| {
        let next = format!("DescriptorHandle<StructuredBuffer<Level{}>>", level + 1);
        text + &format!("struct Level{level} {{ {next} a; {next} b; float v; }};\n")
    });
    format!(
        "struct Level{count} {{ float v; }};\n{structures}StructuredBuffer<Level0> levels;\nRWStructuredBuffer<float> results;\n[shader(\"compute\")] [numthreads(1, 1, 1)] void run() {{ results[0] = levels[0].a[0].b[0].v; }}\n"
    )
}

#[test]
fn a_module_whose_buffers_two_handles_each_name_is_described_once() {
    let Precompiled { interface, encoded } =
        precompile_text(&levels(40)).expect("the description ends");
    assert_eq!(interface.pointees.len(), 40);
    assert!(
        interface
            .pointees
            .iter()
            .all(|pointee| pointee.packed.is_some())
    );
    assert!(encoded.len() < 100_000, "{} bytes", encoded.len());
    assert!(format!("{interface:?}").len() < 200_000);
    decode(&encoded).expect("the snapshot decodes");
}

#[test]
fn a_kernel_that_uses_two_parameters_of_one_name_does_not_precompile() {
    for (pointer, read) in [
        ("", "x + readGlobal()"),
        ("uniform float *pointer;", "x + readGlobal() + *pointer"),
    ] {
        let error = precompile_text(&format!(
            r#"
uniform float x;
{pointer}
RWStructuredBuffer<float> results;
float readGlobal() {{ return x; }}

[shader("compute")]
[numthreads(1, 1, 1)]
void own(uint3 id : SV_DispatchThreadID, uniform float x) {{ results[id.x] = {read}; }}
"#
        ))
        .expect_err("`x` stands for two values");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error:?}");
        assert!(
            error
                .to_string()
                .contains("the kernel `own` uses two parameters at the path `x`"),
            "{error}"
        );
    }
}
