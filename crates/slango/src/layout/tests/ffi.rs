use std::error::Error as _;
use std::fmt::Write as _;

use super::super::{
    Access, Attribute, Binding, Compiled, CompiledKernel, CompiledRender, ElementType, Field,
    FieldType, Handle, HandleType, KernelLayout, MAX_POINTEES, Messages, Numbers, PlainValue,
    Rejection, RenderLayout, RenderStage, Resource, Scalar, Shape, Source, Structure, UniformBlock,
    UniformStructure, UsableRender, Usage,
};
use crate::texture::{TexelKind, TextureShape, TextureType};
use crate::{ErrorKind, Result};

fn compile_all(name: &str, text: &str) -> Result<Compiled> {
    let path = format!("{name}.slang");
    super::super::compile(
        &Source {
            name,
            path: &path,
            text,
            search_paths: &[],
        },
        None,
        &Messages::default(),
    )
    .map(|(compilation, _)| compilation.compiled)
}

fn compile(name: &str, text: &str) -> Result<Vec<CompiledKernel>> {
    compile_all(name, text).map(|compiled| compiled.kernels)
}

fn kernels(source: &str) -> Vec<KernelLayout> {
    compile("kernels", source)
        .expect("the source compiles and every parameter is supported")
        .into_iter()
        .map(|kernel| kernel.layout)
        .collect()
}

fn kernel(source: &str) -> KernelLayout {
    let mut kernels = kernels(source);
    assert_eq!(kernels.len(), 1, "one kernel in {kernels:#?}");
    kernels.remove(0)
}

fn shape(shape: &Shape) -> String {
    match shape {
        Shape::Scalar => "scalar".to_owned(),
        Shape::Vector { length } => format!("vector {length}"),
        Shape::Matrix {
            rows,
            columns,
            row_stride,
        } => format!("matrix {rows}x{columns} with rows {row_stride} bytes apart"),
        Shape::Array {
            length,
            stride,
            element,
        } => format!("array {length} stride {stride} of {}", self::shape(element)),
    }
}

fn element_type(element: &ElementType, pointees: &[ElementType]) -> String {
    match element {
        ElementType::Plain { scalar, components } => format!("{scalar:?} x{components}"),
        ElementType::OtherPlain { name } => format!("other `{name}`"),
        ElementType::Structure(structure) => self::structure(structure, pointees),
        ElementType::Composite => "composite".to_owned(),
        ElementType::Handle(ty) => handle(ty, pointees),
    }
}

fn handle(ty: &HandleType, pointees: &[ElementType]) -> String {
    match ty {
        HandleType::Buffer {
            access,
            stride,
            pointee,
        } => format!(
            "handle of buffer {access:?}, stride {stride}, element {}",
            element_type(&pointees[*pointee], pointees)
        ),
        HandleType::Texture => "handle of texture".to_owned(),
        HandleType::Sampler => "handle of sampler".to_owned(),
        HandleType::AccelerationStructure => "handle of acceleration structure".to_owned(),
        HandleType::Other { name } => format!("other handle `{name}`"),
    }
}

fn structure(structure: &Structure, pointees: &[ElementType]) -> String {
    let Structure { name, size, fields } = structure;
    let fields = fields
        .iter()
        .map(|Field { name, offset, ty }| {
            let ty = match ty {
                FieldType::Plain { scalar, shape } => {
                    format!("{scalar:?} {}", self::shape(shape))
                }
                FieldType::Structure(inner) => self::structure(inner, pointees),
                FieldType::Other { name } => format!("other `{name}`"),
                FieldType::Handle(ty) => handle(ty, pointees),
            };
            format!("+{offset} {name}: {ty}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("structure {name} of {size} bytes {{ {fields} }}")
}

fn render_block(out: &mut String, block: &UniformBlock) {
    let UniformBlock {
        size,
        values,
        pointers,
        handles,
    } = block;
    writeln!(out, "    size {size}").expect("writing to a string");
    for value in values {
        let PlainValue {
            path,
            offset,
            size,
            scalar,
            scalar_size,
            shape: value_shape,
        } = value;
        let scalar = if *scalar_size == 4 {
            format!("{scalar:?}")
        } else {
            format!("{scalar:?} of {scalar_size} bytes")
        };
        writeln!(
            out,
            "    +{offset} {size} bytes `{path}`: {scalar} {}",
            shape(value_shape)
        )
        .expect("writing to a string");
    }
    for pointer in pointers {
        writeln!(out, "    pointer `{}`", pointer.path).expect("writing to a string");
    }
    for Handle {
        path,
        values_before,
        ty,
        pointees,
        numbers,
    } in handles
    {
        let offset = match numbers {
            Numbers::Plain(plain) => Some(plain.offset),
            Numbers::None | Numbers::Unsupported(_) => None,
        };
        writeln!(
            out,
            "    `{path}` after {values_before} values at {offset:?}: {}",
            handle(ty, pointees)
        )
        .expect("writing to a string");
    }
}

fn render_bindings(out: &mut String, bindings: &[Binding], immediates: Option<&UniformBlock>) {
    for binding in bindings {
        let Binding {
            path,
            set,
            index,
            usage,
            resource,
        } = binding;
        match resource {
            Resource::StorageBuffer {
                access,
                stride,
                element,
                pointees,
            } => writeln!(
                out,
                "  set {set} binding {index} `{path}` {usage:?}: storage buffer {access:?}, stride {stride}, element {}",
                element_type(element, pointees)
            )
            .expect("writing to a string"),
            Resource::UniformBuffer(block) => {
                writeln!(
                    out,
                    "  set {set} binding {index} `{path}` {usage:?}: uniform buffer"
                )
                .expect("writing to a string");
                render_block(out, block);
            }
            Resource::Texture(ty) => writeln!(
                out,
                "  set {set} binding {index} `{path}` {usage:?}: texture {ty} of {:?}",
                ty.kind
            )
            .expect("writing to a string"),
            Resource::Sampler { compares } => writeln!(
                out,
                "  set {set} binding {index} `{path}` {usage:?}: sampler, compares {compares}"
            )
            .expect("writing to a string"),
            Resource::AccelerationStructure => writeln!(
                out,
                "  set {set} binding {index} `{path}` {usage:?}: acceleration structure"
            )
            .expect("writing to a string"),
            Resource::CooperativeVectorMatrix { access } => writeln!(
                out,
                "  set {set} binding {index} `{path}` {usage:?}: cooperative vector matrix {access:?}"
            )
            .expect("writing to a string"),
        }
    }
    if let Some(block) = immediates {
        writeln!(out, "  immediates").expect("writing to a string");
        render_block(out, block);
    }
}

fn render(kernels: &[KernelLayout]) -> String {
    let mut out = String::new();
    for kernel in kernels {
        let KernelLayout {
            name,
            thread_group_size,
            bindings,
            immediates,
            structures,
            uses_heap,
        } = kernel;
        writeln!(out, "kernel `{name}` thread group {thread_group_size:?}")
            .expect("writing to a string");
        render_bindings(&mut out, bindings, immediates.as_ref());
        for UniformStructure { path, name } in structures {
            writeln!(out, "  structure `{path}`: {name}").expect("writing to a string");
        }
        render_heap(&mut out, *uses_heap);
    }
    out
}

fn render_heap(out: &mut String, uses_heap: bool) {
    if uses_heap {
        writeln!(out, "  uses the bindless heap").expect("writing to a string");
    }
}

fn render_entry_points(records: &[CompiledRender]) -> String {
    let mut out = String::new();
    for record in records {
        let CompiledRender {
            name,
            stage,
            usable,
        } = record;
        writeln!(out, "{stage:?} `{name}`").expect("writing to a string");
        match usable {
            Ok(UsableRender {
                layout:
                    RenderLayout {
                        bindings,
                        immediates,
                        attributes,
                        uses_heap,
                    },
                spirv: _,
            }) => {
                render_bindings(&mut out, bindings, immediates.as_ref());
                render_heap(&mut out, *uses_heap);
                for attribute in attributes {
                    let Attribute {
                        path,
                        location,
                        scalar,
                        components,
                        usage,
                    } = attribute;
                    writeln!(
                        out,
                        "  location {location} `{path}` {usage:?}: attribute {scalar:?} x{components}"
                    )
                    .expect("writing to a string");
                }
            }
            Err(Rejection {
                kind,
                detail,
                diagnostics,
            }) => {
                write!(out, "  rejected {kind:?}: {detail}").expect("writing to a string");
                if !diagnostics.is_empty() {
                    write!(out, ": {diagnostics}").expect("writing to a string");
                }
                writeln!(out).expect("writing to a string");
            }
        }
    }
    out
}

fn value<'a>(block: &'a UniformBlock, path: &str) -> &'a PlainValue {
    block
        .values
        .iter()
        .find(|value| value.path == path)
        .unwrap_or_else(|| panic!("a plain value `{path}` in {block:#?}"))
}

fn offsets_and_size(block: &UniformBlock, paths: &[&str]) -> (Vec<u64>, u64) {
    let offsets = paths.iter().map(|path| value(block, path).offset).collect();
    (offsets, block.size)
}

fn uniform_buffer<'a>(kernel: &'a KernelLayout, path: &str) -> (&'a Binding, &'a UniformBlock) {
    for binding in &kernel.bindings {
        if let Resource::UniformBuffer(block) = &binding.resource
            && binding.path == path
        {
            return (binding, block);
        }
    }
    panic!("a uniform buffer `{path}` in {kernel:#?}");
}

fn binding<'a>(kernel: &'a KernelLayout, path: &str) -> &'a Binding {
    kernel
        .bindings
        .iter()
        .find(|binding| binding.path == path)
        .unwrap_or_else(|| panic!("a binding `{path}` in {kernel:#?}"))
}

const IMMEDIATES: &str = r#"
struct Pair { float first; uint second; };
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(64, 1, 1)]
void run(
    uint3 id : SV_DispatchThreadID,
    uniform float scale,
    uniform float3 offset,
    uniform float4x4 transform,
    uniform Pair pair,
    uniform bool enabled)
{
    if (enabled) {
        output[id.x] = scale * offset.x * transform[0][0] * pair.first + float(pair.second);
    }
}
"#;

#[test]
fn uniform_parameters_of_the_entry_point_become_immediates_with_std430_offsets() {
    let kernel = kernel(IMMEDIATES);
    let immediates = kernel.immediates.as_ref().expect("immediates");
    assert_eq!(
        offsets_and_size(
            immediates,
            &[
                "scale",
                "offset",
                "transform",
                "pair.first",
                "pair.second",
                "enabled"
            ]
        ),
        (vec![0, 16, 32, 96, 100, 104], 112)
    );
    let output = binding(&kernel, "output");
    assert_eq!((output.set, output.index), (0, 0));
    insta::assert_snapshot!("immediates", render(&[kernel]));
}

const ELEMENTS: &str = r#"
struct Particle { float3 position; float mass; };
RWStructuredBuffer<float> floats;
RWStructuredBuffer<int> ints;
RWStructuredBuffer<uint4> uints;
RWStructuredBuffer<bool> flags;
RWStructuredBuffer<half2> halves;
RWStructuredBuffer<Particle> particles;
RWStructuredBuffer<float2x2> matrices;

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    floats[0] = float(ints[0]) + float(uints[0].x) + (flags[0] ? 1.0 : 0.0)
        + float(halves[0].x) + particles[0].mass + matrices[0][0][0];
}
"#;

#[test]
fn the_element_type_of_each_structured_buffer_is_recorded_by_its_kind() {
    let kernel = kernel(ELEMENTS);
    let element = |path: &str| match &binding(&kernel, path).resource {
        Resource::StorageBuffer { element, .. } => element.clone(),
        other => panic!("`{path}` is not a storage buffer: {other:?}"),
    };
    let plain = |scalar, components| ElementType::Plain { scalar, components };
    assert_eq!(element("floats"), plain(Scalar::Float32, 1));
    assert_eq!(element("ints"), plain(Scalar::Int32, 1));
    assert_eq!(element("uints"), plain(Scalar::Uint32, 4));
    assert_eq!(element("flags"), plain(Scalar::Bool, 1));
    assert!(matches!(element("halves"), ElementType::OtherPlain { .. }));
    let float = |length| FieldType::Plain {
        scalar: Scalar::Float32,
        shape: if length == 1 {
            Shape::Scalar
        } else {
            Shape::Vector { length }
        },
    };
    let field = |name: &str, offset, ty| Field {
        name: name.to_owned(),
        offset,
        ty,
    };
    assert_eq!(
        element("particles"),
        ElementType::Structure(Structure {
            name: "Particle".to_owned(),
            size: 16,
            fields: vec![field("position", 0, float(3)), field("mass", 12, float(1))],
        })
    );
    assert_eq!(element("matrices"), ElementType::Composite);
    insta::assert_snapshot!("elements", render(&[kernel]));
}

const STRUCTURE_ELEMENTS: &str = r#"
struct Inner { uint id; float2 pair; };
struct Particle { float3 position; float mass; float2 velocity; };
struct Mixed
{
    float3 values[2];
    Inner inner;
    bool flag;
    float2x2 rotation;
    half small;
    Inner inners[2];
    int count;
};
RWStructuredBuffer<Particle> particles;
StructuredBuffer<Mixed> mixed;

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    particles[0].mass = mixed[0].values[1].x + float(mixed[0].inner.id) + (mixed[0].flag ? 1.0 : 0.0)
        + mixed[0].rotation[0][0] + float(mixed[0].small) + float(mixed[0].inners[1].id)
        + float(mixed[0].count);
}
"#;

#[test]
fn a_structure_element_records_its_slang_name_size_and_each_field_at_its_offset() {
    let kernel = kernel(STRUCTURE_ELEMENTS);
    let structure = |path: &str| match &binding(&kernel, path).resource {
        Resource::StorageBuffer {
            element: ElementType::Structure(structure),
            stride,
            ..
        } => (structure.clone(), *stride),
        other => panic!("`{path}` is not a buffer of structures: {other:?}"),
    };
    let (particle, stride) = structure("particles");
    assert_eq!(particle.name, "Particle");
    assert_eq!((particle.size, stride), (32, 32));
    let offsets: Vec<(&str, u64)> = particle
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field.offset))
        .collect();
    assert_eq!(offsets, [("position", 0), ("mass", 12), ("velocity", 16)]);
    let (mixed, _) = structure("mixed");
    let inner = mixed
        .fields
        .iter()
        .find(|field| field.name == "inner")
        .map(|field| &field.ty);
    assert!(
        matches!(inner, Some(FieldType::Structure(Structure { name, .. })) if name == "Inner"),
        "{inner:?}"
    );
    let small = mixed.fields.iter().find(|field| field.name == "small");
    assert!(
        matches!(small.map(|field| &field.ty), Some(FieldType::Other { .. })),
        "{small:?}"
    );
    insta::assert_snapshot!("structure_elements", render(&[kernel]));
}

const UNIFORM_STRUCTURES: &str = r#"
struct Inner { float gain; uint2 size; };
struct Params { float scale; Inner inner; };
struct Run { uint width; Inner inner; };
struct Extra { float bias; RWStructuredBuffer<float> output; };

RWStructuredBuffer<float> data;
uniform Params params;
ConstantBuffer<Params> settings;
ParameterBlock<Extra> extra;

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uniform Run run)
{
    data[0] = params.scale + params.inner.gain + float(params.inner.size.x) + settings.scale
        + settings.inner.gain + float(run.width) + run.inner.gain + extra.bias;
    extra.output[0] = 1.0;
}
"#;

#[test]
fn each_structure_among_the_plain_values_is_recorded_with_its_path_and_slang_name() {
    let kernel = kernel(UNIFORM_STRUCTURES);
    let structures: Vec<(&str, &str)> = kernel
        .structures
        .iter()
        .map(|structure| (structure.path.as_str(), structure.name.as_str()))
        .collect();
    assert_eq!(
        structures,
        [
            ("params", "Params"),
            ("params.inner", "Inner"),
            ("settings", "Params"),
            ("settings.inner", "Inner"),
            ("run", "Run"),
            ("run.inner", "Inner"),
        ]
    );
    insta::assert_snapshot!("uniform_structures", render(&[kernel]));
}

#[test]
fn the_element_of_a_block_is_recorded_when_it_has_a_name_and_holds_plain_values_only() {
    let kernel = kernel(
        r#"
struct Inner { float gain; };
struct Plain { float scale; Inner inner; };
struct Image { float bias; Texture2D<float4> image; };
struct Nested { float weight; Inner inner; ConstantBuffer<Plain> plain; };
struct Empty {};

RWStructuredBuffer<float> data;
ConstantBuffer<Plain> named;
ParameterBlock<Plain> block;
cbuffer Settings { float a; Inner b; };
ConstantBuffer<Image> image;
ParameterBlock<Nested> nested;
ConstantBuffer<float4> tint;
ConstantBuffer<Empty> empty;

[shader("compute")]
[numthreads(1, 1, 1)]
void run(uniform ConstantBuffer<Plain> own)
{
    data[0] = named.scale + block.scale + a + b.gain + image.bias + image.image[int2(0)].x
        + nested.weight + nested.plain.scale + tint.x + own.scale;
}
"#,
    );
    let structures: Vec<(&str, &str)> = kernel
        .structures
        .iter()
        .map(|structure| (structure.path.as_str(), structure.name.as_str()))
        .collect();
    assert_eq!(
        structures,
        [
            ("named", "Plain"),
            ("named.inner", "Inner"),
            ("block", "Plain"),
            ("block.inner", "Inner"),
            ("Settings.b", "Inner"),
            ("nested.inner", "Inner"),
            ("nested.plain", "Plain"),
            ("nested.plain.inner", "Inner"),
            ("own", "Plain"),
            ("own.inner", "Inner"),
        ]
    );
}

const GLOBALS: &str = r#"
struct Params { float scale; float3 offset; uint count; float2 pair; };
StructuredBuffer<float4> input;
RWStructuredBuffer<float> output;
ConstantBuffer<Params> params;
uniform float factor;
uniform uint count;

[shader("compute")]
[numthreads(8, 4, 1)]
void run(uint3 id : SV_DispatchThreadID)
{
    if (id.x < count) {
        output[id.x] = input[id.x].x * factor * params.scale + params.offset.y
            + float(params.count) + params.pair.x;
    }
}
"#;

#[test]
fn global_plain_values_take_set_0_binding_0_and_shift_the_other_bindings() {
    let kernel = kernel(GLOBALS);
    let (globals, block) = uniform_buffer(&kernel, "");
    assert_eq!((globals.set, globals.index), (0, 0));
    assert_eq!(
        offsets_and_size(block, &["factor", "count"]),
        (vec![0, 4], 16)
    );
    let input = binding(&kernel, "input");
    assert_eq!(
        (input.set, input.index, &input.resource),
        (
            0,
            1,
            &Resource::StorageBuffer {
                pointees: Vec::new(),
                access: Access::ReadOnly,
                stride: 16,
                element: ElementType::Plain {
                    scalar: Scalar::Float32,
                    components: 4
                }
            }
        )
    );
    let output = binding(&kernel, "output");
    assert_eq!(
        (output.set, output.index, &output.resource),
        (
            0,
            2,
            &Resource::StorageBuffer {
                pointees: Vec::new(),
                access: Access::ReadWrite,
                stride: 4,
                element: ElementType::Plain {
                    scalar: Scalar::Float32,
                    components: 1
                }
            }
        )
    );
    let (params, block) = uniform_buffer(&kernel, "params");
    assert_eq!((params.set, params.index), (0, 3));
    assert_eq!(
        offsets_and_size(
            block,
            &[
                "params.scale",
                "params.offset",
                "params.count",
                "params.pair"
            ]
        ),
        (vec![0, 16, 28, 32], 48)
    );
    insta::assert_snapshot!("globals", render(&[kernel]));
}

const PLAIN_VALUES: &str = r#"
cbuffer Arrays { float c[5]; };
cbuffer Matrices { float4x4 m4; float3x3 m3; float2x3 m23; float3 v3; };
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    output[0] = c[4] + m4[0][0] + m3[0][0] + m23[0][0] + v3.x;
}
"#;

#[test]
fn plain_values_in_constant_buffers_take_the_offsets_of_slangs_default_layout() {
    let kernel = kernel(PLAIN_VALUES);
    let (_, arrays) = uniform_buffer(&kernel, "Arrays");
    assert_eq!(arrays.size, 80);
    assert_eq!(
        value(arrays, "Arrays.c").shape,
        Shape::Array {
            length: 5,
            stride: 16,
            element: Box::new(Shape::Scalar)
        }
    );
    let (_, matrices) = uniform_buffer(&kernel, "Matrices");
    assert_eq!(
        offsets_and_size(
            matrices,
            &["Matrices.m4", "Matrices.m3", "Matrices.m23", "Matrices.v3"]
        ),
        (vec![0, 64, 112, 144], 160)
    );
    insta::assert_snapshot!("plain_values", render(&[kernel]));
}

const NESTED_VALUES: &str = r#"
cbuffer Values { float3 points[4]; float2x2 mats[2]; float grid[2][3]; int count; int2 pair; };
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void run(
    uniform float3 corners[4],
    uniform float2x2 rotations[2],
    uniform float cells[2][3],
    uniform int total,
    uniform int2 size)
{
    output[0] = points[3].z + mats[1][1][1] + grid[1][2] + float(count) + float(pair.y)
        + corners[3].z + rotations[1][1][1] + cells[1][2] + float(total) + float(size.y);
}
"#;

fn array(length: u64, stride: u64, element: Shape) -> Shape {
    Shape::Array {
        length,
        stride,
        element: Box::new(element),
    }
}

fn layout_of(value: &PlainValue) -> (u64, u64, Scalar, Shape) {
    (value.offset, value.size, value.scalar, value.shape.clone())
}

#[test]
fn arrays_of_vectors_matrices_and_arrays_and_ints_take_std140_and_std430_strides() {
    let kernel = kernel(NESTED_VALUES);
    let matrix = |row_stride| Shape::Matrix {
        rows: 2,
        columns: 2,
        row_stride,
    };
    let (_, values) = uniform_buffer(&kernel, "Values");
    assert_eq!(values.size, 240);
    let std140: Vec<_> = values.values.iter().map(layout_of).collect();
    assert_eq!(
        std140,
        [
            (
                0,
                64,
                Scalar::Float32,
                array(4, 16, Shape::Vector { length: 3 })
            ),
            (64, 64, Scalar::Float32, array(2, 32, matrix(16))),
            (
                128,
                96,
                Scalar::Float32,
                array(2, 48, array(3, 16, Shape::Scalar))
            ),
            (224, 4, Scalar::Int32, Shape::Scalar),
            (232, 8, Scalar::Int32, Shape::Vector { length: 2 }),
        ]
    );
    let immediates = kernel.immediates.as_ref().expect("immediates");
    assert_eq!(immediates.size, 144);
    let std430: Vec<_> = immediates.values.iter().map(layout_of).collect();
    assert_eq!(
        std430,
        [
            (
                0,
                64,
                Scalar::Float32,
                array(4, 16, Shape::Vector { length: 3 })
            ),
            (64, 32, Scalar::Float32, array(2, 16, matrix(8))),
            (
                96,
                24,
                Scalar::Float32,
                array(2, 12, array(3, 4, Shape::Scalar))
            ),
            (120, 4, Scalar::Int32, Shape::Scalar),
            (128, 8, Scalar::Int32, Shape::Vector { length: 2 }),
        ]
    );
    insta::assert_snapshot!("nested_values", render(&[kernel]));
}

const PARAMETER_BLOCKS: &str = r#"
struct Inner { RWStructuredBuffer<float> deep; };
struct Outer { float weight; ParameterBlock<Inner> inner; };
struct Extra { float bias; RWStructuredBuffer<float> values; };
RWStructuredBuffer<float> data;
ParameterBlock<Extra> extra;
ParameterBlock<Outer> outer;

[shader("compute")]
[numthreads(64, 1, 1)]
void run(uint3 id : SV_DispatchThreadID)
{
    data[id.x] = extra.values[id.x] + extra.bias + outer.weight * outer.inner.deep[id.x];
}
"#;

#[test]
fn a_parameter_block_takes_its_own_set_and_a_nested_one_the_next() {
    let kernel = kernel(PARAMETER_BLOCKS);
    let data = binding(&kernel, "data");
    assert_eq!((data.set, data.index), (0, 0));
    let (extra, block) = uniform_buffer(&kernel, "extra");
    assert_eq!((extra.set, extra.index), (1, 0));
    assert_eq!(offsets_and_size(block, &["extra.bias"]), (vec![0], 16));
    let values = binding(&kernel, "extra.values");
    assert_eq!((values.set, values.index), (1, 1));
    let (outer, _) = uniform_buffer(&kernel, "outer");
    assert_eq!((outer.set, outer.index), (2, 0));
    let deep = binding(&kernel, "outer.inner.deep");
    assert_eq!((deep.set, deep.index), (3, 0));
    assert!(
        kernel
            .bindings
            .iter()
            .all(|binding| binding.usage == Usage::Used)
    );
    insta::assert_snapshot!("parameter_blocks", render(&[kernel]));
}

const TWO_KERNELS: &str = r#"
RWStructuredBuffer<float> first;
RWStructuredBuffer<uint> second;

[shader("compute")]
[numthreads(64, 1, 1)]
void fill(uint3 id : SV_DispatchThreadID, uniform float value)
{
    first[id.x] = value;
}

[shader("compute")]
[numthreads(8, 8, 1)]
void add(uint3 id : SV_DispatchThreadID, uniform uint left, uniform uint right)
{
    second[id.x + id.y * 64] = left + right;
}
"#;

#[test]
fn each_kernel_of_a_module_has_its_own_immediates_and_usage() {
    let kernels = kernels(TWO_KERNELS);
    let [fill, add] = kernels.as_slice() else {
        panic!("two kernels in {kernels:#?}");
    };
    assert_eq!(fill.name, "fill");
    assert_eq!(fill.thread_group_size, [64, 1, 1]);
    assert_eq!(binding(fill, "first").usage, Usage::Used);
    assert_eq!(binding(fill, "second").usage, Usage::Unused);
    assert_eq!(add.name, "add");
    assert_eq!(add.thread_group_size, [8, 8, 1]);
    assert_eq!(binding(add, "first").usage, Usage::Unused);
    assert_eq!(binding(add, "second").usage, Usage::Used);
    let immediates = add.immediates.as_ref().expect("immediates");
    assert_eq!(
        offsets_and_size(immediates, &["left", "right"]),
        (vec![0, 4], 8)
    );
    insta::assert_snapshot!("two_kernels", render(&kernels));
}

#[test]
fn a_kernel_with_another_resource_or_an_array_of_resources_is_unsupported() {
    let cases = [
        (
            "[format(\"rgba32f\")] RWTexture1D<float4> target;",
            "target[0].x",
            "target",
            "a resource of shape",
        ),
        (
            "Buffer<float> typed;",
            "typed[0]",
            "typed",
            "a resource of shape",
        ),
        (
            "uniform double precise;",
            "float(precise)",
            "precise",
            "a plain value of scalar type",
        ),
        (
            "Texture2D<float4> images[2];",
            "images[1].Load(int3(0, 0, 0)).x",
            "images",
            "an array of elements of kind",
        ),
        (
            "SamplerState samplers[2]; Texture2D<float4> image;",
            "image.SampleLevel(samplers[1], float2(0, 0), 0).x",
            "samplers",
            "an array of elements of kind",
        ),
        (
            "StructuredBuffer<float> inputs[2];",
            "inputs[1][0]",
            "inputs",
            "an array of elements of kind",
        ),
        (
            "struct Pair { float first; float second; }; cbuffer Pairs { Pair pairs[2]; };",
            "pairs[1].second",
            "Pairs.pairs",
            "an array of elements of kind",
        ),
        (
            "uniform Tuple<float, int> pair;",
            "pair._0",
            "pair",
            "a tuple or another structure whose fields have no names",
        ),
        (
            "struct Outer { float first; Tuple<float, float> rest; }; ConstantBuffer<Outer> outer;",
            "outer.rest._1",
            "outer.rest",
            "a tuple or another structure whose fields have no names",
        ),
    ];
    for (declaration, read, parameter, reason) in cases {
        let source = format!(
            "{declaration}\nRWStructuredBuffer<float> output;\n\
             [shader(\"compute\")] [numthreads(1, 1, 1)] void run() {{ output[0] = {read}; }}"
        );
        let error = compile("unsupported", &source).expect_err("an unsupported parameter");
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
        let text = error.to_string();
        assert!(
            text.contains(&format!(
                "the parameter `{parameter}` of the kernel `run` is {reason}"
            )),
            "{text}"
        );
    }
}

/// Returns a module with the declaration `parameter` and three kernels:
/// `both`, which reads `read` and a buffer through a handle, `plain`, which
/// only reads `read`, and `heap`, which only reads through the handle.
fn beside_a_handle(parameter: &str, read: &str) -> String {
    let kernel = |name: &str, value: &str| {
        format!(
            "[shader(\"compute\")] [numthreads(1, 1, 1)] void {name}() {{ output[0] = {value}; }}"
        )
    };
    let both = kernel("both", &format!("uint({read}) + direct[1]"));
    let plain = kernel("plain", &format!("uint({read})"));
    let heap = kernel("heap", "direct[1]");
    format!(
        "typealias H = DescriptorHandle<StructuredBuffer<uint>>;
        struct Holder {{ uint id; H handle; }};
        interface IShape {{ uint area(); }};
        struct Square : IShape {{ uint side; uint area() {{ return side; }} }};
        struct Box<T> {{ T value; }};
        struct Pair {{ Tuple<float, H> pair; }};
        {parameter}
        uniform H direct;
        RWStructuredBuffer<uint> output;
        {both}
        {plain}
        {heap}"
    )
}

/// The source of `beside_a_handle` with only the kernels that `keep` names.
fn only(source: &str, keep: &[&str]) -> String {
    source
        .lines()
        .filter(|line| {
            !line.trim_start().starts_with("[shader")
                || keep
                    .iter()
                    .any(|name| line.contains(&format!("void {name}()")))
        })
        .fold(String::new(), |text, line| text + line + "\n")
}

#[test]
fn a_buffer_that_can_hide_handles_is_refused_only_in_code_that_reads_the_heap() {
    const HIDDEN: &str = "a descriptor handle where slango cannot check it";
    let cases = [
        ("StructuredBuffer<Tuple<H, H>> p;", "p[1]._1[1]"),
        (
            "StructuredBuffer<Tuple<Holder, uint>> p;",
            "p[1]._0.handle[1]",
        ),
        ("StructuredBuffer<Optional<H>> p;", "p[1].value[1]"),
        (
            "struct Derived : Holder { float x; }; StructuredBuffer<Optional<Derived>> p;",
            "p[1].value.handle[1]",
        ),
        (
            "StructuredBuffer<Optional<Optional<Holder>>> p;",
            "p[1].value.value.handle[1]",
        ),
        (
            "StructuredBuffer<Optional<Optional<Optional<Holder>>>> p;",
            "p[1].value.value.value.handle[1]",
        ),
        (
            "struct S { Optional<Optional<Holder>>* value; }; StructuredBuffer<S> p;",
            "p[1].value->value.value.handle[1]",
        ),
        (
            "StructuredBuffer<Optional<Holder*>> p;",
            "p[1].value->handle[1]",
        ),
        (
            "StructuredBuffer<Optional<Optional<Holder*>>> p;",
            "p[1].value.value->handle[1]",
        ),
        (
            "StructuredBuffer<Optional<Tuple<uint2, uint>>> p;",
            "p[1].value._0.x",
        ),
        (
            "struct S { uint id; Tuple<H, uint> pair; }; StructuredBuffer<S> p;",
            "p[1].pair._0[1]",
        ),
        (
            "StructuredBuffer<Box<Tuple<uint, H>>> p;",
            "p[1].value._1[1]",
        ),
        (
            "struct S { Tuple<H, H> pairs[2]; }; StructuredBuffer<S> p;",
            "p[1].pairs[1]._1[1]",
        ),
        ("StructuredBuffer<Tuple<uint2, Square>> p;", "p[1]._1.side"),
        (
            "struct Node { float x; Node* next; H* handle; }; StructuredBuffer<Node> p;",
            "(*p[1].handle)[1]",
        ),
        (
            "struct Derived : Pair { float x; }; StructuredBuffer<Derived> p;",
            "p[1].pair._1[1]",
        ),
    ];
    for (parameter, read) in cases {
        let source = beside_a_handle(parameter, read);
        let error = compile("hidden", &only(&source, &["both"])).expect_err(parameter);
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{parameter}");
        let text = error.to_string();
        assert!(
            text.contains("the parameter `p` of the kernel `both` is a `StructuredBuffer<")
                && text.contains(HIDDEN),
            "{parameter}: {text}"
        );
        let [heap] = &kernels(&only(&source, &["heap"]))[..] else {
            panic!("one kernel");
        };
        assert!(heap.uses_heap, "{parameter}");
    }

    let flag = beside_a_handle("StructuredBuffer<Optional<H>> p;", "p[1].hasValue");
    let used = kernels(&only(&flag, &["plain", "heap"]));
    let used: Vec<bool> = used.iter().map(|kernel| kernel.uses_heap).collect();
    assert_eq!(used, [false, true]);
}

#[test]
fn a_value_that_leads_to_a_handle_is_refused_only_in_code_that_reads_the_heap() {
    let read_of = "p.value->handle[1]";
    for (parameter, read, path) in [
        ("uniform Holder* p;", "p->handle[1]", "p"),
        (
            "struct S { Holder* value; }; ConstantBuffer<S> p;",
            read_of,
            "p.value",
        ),
        (
            "struct Derived : Holder { float x; }; struct S { Derived* value; }; ConstantBuffer<S> p;",
            read_of,
            "p.value",
        ),
        (
            "struct Node { Node* next; Holder* value; }; struct S { Node* value; }; ConstantBuffer<S> p;",
            "p.value->next->value->handle[1]",
            "p.value",
        ),
        (
            "struct S { DescriptorHandle<StructuredBuffer<float>>* value; }; ConstantBuffer<S> p;",
            "(*p.value)[1]",
            "p.value",
        ),
    ] {
        let source = beside_a_handle(parameter, read);
        let error = compile("value", &only(&source, &["both"])).expect_err(parameter);
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{parameter}");
        let text = error.to_string();
        assert!(
            text.contains(&format!("the parameter `{path}` of the kernel `both` is a value in code that reaches resources through handles")),
            "{parameter}: {text}"
        );
        if path != "p" {
            let heap = kernel(&only(&source, &["heap"]));
            assert!(heap.uses_heap, "{parameter}");
        }
    }
}

#[test]
fn a_type_that_the_link_gives_has_the_layout_of_the_type_that_it_stands_for() {
    const GIVEN: &str = "extern struct Given : IShape = Square;";
    for (parameter, read, stride) in [
        ("StructuredBuffer<Given> p;", "p[1].area()", 4),
        (
            "struct S { float at; Given shape; }; StructuredBuffer<S> p;",
            "p[1].shape.area()",
            8,
        ),
        (
            "struct S { Given shape; }; struct D : S { float x; }; StructuredBuffer<D> p;",
            "p[1].shape.area()",
            8,
        ),
        (
            "StructuredBuffer<Tuple<Given, float>> p;",
            "p[1]._0.area()",
            8,
        ),
        (
            "struct S { Given* shape; }; StructuredBuffer<S> p;",
            "p[1].shape->area()",
            8,
        ),
    ] {
        let source = beside_a_handle(&format!("{GIVEN} {parameter}"), read);
        for name in ["plain", "both"] {
            let kernel = kernel(&only(&source, &[name]));
            let given = kernel
                .bindings
                .iter()
                .find(|binding| binding.path == "p")
                .unwrap_or_else(|| panic!("the binding p in {kernel:#?}"));
            assert!(
                matches!(&given.resource, Resource::StorageBuffer { stride: given, .. } if *given == stride),
                "{parameter}: {given:?}"
            );
            assert_eq!(kernel.uses_heap, name == "both", "{parameter}");
        }
    }
}

#[test]
fn a_kernel_whose_only_handles_are_hidden_is_refused() {
    let error = compile(
        "hidden",
        "StructuredBuffer<Tuple<DescriptorHandle<StructuredBuffer<float>>, uint>> p;
        RWStructuredBuffer<float> output;
        [shader(\"compute\")] [numthreads(1, 1, 1)] void run() { output[0] = p[1]._0[1]; }",
    )
    .expect_err("a hidden handle");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
}

#[test]
fn elements_without_a_hidden_handle_stay_supported_in_code_that_reads_the_heap() {
    for (parameter, read) in [
        ("StructuredBuffer<Tuple<float, uint>> p;", "p[1]._1"),
        ("StructuredBuffer<Tuple<float2, Square>> p;", "p[1]._1.side"),
        (
            "struct Derived : Holder { float x; }; StructuredBuffer<Derived> p;",
            "p[1].handle[1]",
        ),
        (
            "struct Node { uint2 at; Node* next; float* data; }; StructuredBuffer<Node> p;",
            "p[1].at.x",
        ),
        (
            "StructuredBuffer<DescriptorHandle<StructuredBuffer<Holder>>> p;",
            "p[1][1].handle[1]",
        ),
        ("StructuredBuffer<Optional<float>> p;", "p[1].value"),
        ("StructuredBuffer<Optional<uint2>> p;", "p[1].value.x"),
        (
            "StructuredBuffer<Optional<Box<uint2>>> p;",
            "p[1].value.value.x",
        ),
        (
            "struct S { Optional<Optional<uint2>> value; }; StructuredBuffer<S> p;",
            "p[1].value.value.value.x",
        ),
        (
            "struct S { uint id; uint2 at; }; StructuredBuffer<Optional<Optional<S>>> p;",
            "p[1].value.value.at.x",
        ),
        (
            "struct S { uint id; uint2 at; }; StructuredBuffer<Optional<S*>> p;",
            "p[1].value->at.x",
        ),
        (
            "struct S { Optional<uint2>* value; }; StructuredBuffer<S> p;",
            "p[1].value->value.x",
        ),
        ("StructuredBuffer<Holder> p;", "p[1].handle[1]"),
        (
            "StructuredBuffer<Holder, ScalarDataLayout> p;",
            "p[1].handle[1]",
        ),
        ("StructuredBuffer<Square, CDataLayout> p;", "p[1].side"),
        ("StructuredBuffer<Square, Std140DataLayout> p;", "p[1].side"),
        ("StructuredBuffer<Box<H>> p;", "p[1].value[1]"),
        ("StructuredBuffer<float3x3> p;", "p[1][1].x"),
        (
            "enum class Kind { A, B }; struct S { Kind kind; uint sizes[3]; float* data; }; StructuredBuffer<S> p;",
            "p[1].sizes[1]",
        ),
    ] {
        let source = beside_a_handle(parameter, read);
        let used: Vec<bool> = compile("shown", &source)
            .unwrap_or_else(|error| panic!("{parameter}: {error}"))
            .into_iter()
            .map(|kernel| kernel.layout.uses_heap)
            .collect();
        assert!(used[0] && used[2], "{parameter}: {used:?}");
    }
}

#[test]
fn a_handle_of_a_buffer_that_can_hide_handles_is_described_by_its_elements() {
    for (parameter, stride) in [
        ("StructuredBuffer<Tuple<H, H>>", 16),
        ("StructuredBuffer<Optional<H>>", 16),
        ("StructuredBuffer<Tuple<float, uint>>", 8),
        ("StructuredBuffer<Box<uint2>>", 8),
        ("StructuredBuffer<Holder>", 16),
        ("StructuredBuffer<Optional<float>>", 8),
        ("StructuredBuffer<IShape>", 32),
    ] {
        let source = beside_a_handle(
            &format!("struct S {{ DescriptorHandle<{parameter}> h; }}; ConstantBuffer<S> p;"),
            "0",
        );
        let kernel = kernel(&only(&source, &["heap"]));
        let handle = kernel
            .bindings
            .iter()
            .find_map(|binding| match &binding.resource {
                Resource::UniformBuffer(block) => {
                    block.handles.iter().find(|handle| handle.path == "p.h")
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("the handle p.h in {kernel:#?}"));
        assert!(
            matches!(&handle.ty, HandleType::Buffer { stride: given, .. } if *given == stride),
            "{parameter}: {:?}",
            handle.ty
        );
        if parameter.contains("IShape") {
            assert_eq!(handle.pointees, [ElementType::Composite]);
        }
    }
}

/// Returns how many buffers the handle `ty` leads through, where each element
/// is a structure with one further handle, and the type of the last handle.
fn chain_of_handles<'l>(
    mut ty: &'l HandleType,
    pointees: &'l [ElementType],
) -> (usize, &'l HandleType) {
    let mut buffers = 0;
    while let HandleType::Buffer { pointee, .. } = ty {
        buffers += 1;
        let ElementType::Structure(structure) = &pointees[*pointee] else {
            panic!("the elements {:?}", pointees[*pointee]);
        };
        ty = structure
            .fields
            .iter()
            .find_map(|field| match &field.ty {
                FieldType::Handle(handle) => Some(handle),
                _ => None,
            })
            .expect("a handle in each structure");
    }
    (buffers, ty)
}

#[test]
fn a_generic_structure_whose_handles_name_ever_new_types_has_an_end() {
    let source = beside_a_handle(
        "struct Grow<T> { uint value; DescriptorHandle<StructuredBuffer<Grow<Box<T>>>> next; }; StructuredBuffer<Grow<uint>> p;",
        "p[1].value",
    );
    let kernel = kernel(&only(&source, &["heap"]));
    let (next, pointees) = kernel
        .bindings
        .iter()
        .find_map(|binding| match &binding.resource {
            Resource::StorageBuffer {
                element: ElementType::Structure(structure),
                pointees,
                ..
            } => structure.fields.iter().find_map(|field| match &field.ty {
                FieldType::Handle(handle) => Some((handle, pointees)),
                _ => None,
            }),
            _ => None,
        })
        .expect("the handle in the elements of p");
    let (buffers, last) = chain_of_handles(next, pointees);
    assert_eq!(buffers, 128);
    assert!(
        matches!(last, HandleType::Other { name } if name == "DescriptorHandle<StructuredBuffer<Grow>>"),
        "{last:?}"
    );
}

/// The element types that the handles in the elements of `p` lead to, for a
/// module with `declarations` whose kernel reads `p[0].v`.
fn pointees_of(declarations: &str) -> Vec<ElementType> {
    let kernel = kernel(&format!(
        r#"
        {declarations}
        RWStructuredBuffer<float> results;

        [shader("compute")]
        [numthreads(1, 1, 1)]
        void run() {{ results[0] = p[0].v; }}
        "#
    ));
    match &binding(&kernel, "p").resource {
        Resource::StorageBuffer { pointees, .. } => pointees.clone(),
        other => panic!("`p` is not a storage buffer: {other:?}"),
    }
}

/// Returns the type of the first field `name` of the structures in `pointees`.
fn type_of_field<'p>(pointees: &'p [ElementType], name: &str) -> &'p FieldType {
    pointees
        .iter()
        .filter_map(|element| match element {
            ElementType::Structure(structure) => Some(&structure.fields),
            _ => None,
        })
        .flatten()
        .find(|field| field.name == name)
        .map_or_else(
            || panic!("no field `{name}` in {pointees:?}"),
            |field| &field.ty,
        )
}

#[test]
fn a_buffer_type_that_two_handles_name_is_described_once() {
    let mut declarations = "struct L40 { float v; };\n".to_owned();
    for level in (0..40).rev() {
        let next = level + 1;
        writeln!(
            declarations,
            "struct L{level} {{ DescriptorHandle<StructuredBuffer<L{next}>> a; DescriptorHandle<StructuredBuffer<L{next}>> b; float v; }};"
        )
        .expect("writing to a string");
    }
    declarations.push_str("StructuredBuffer<L0> p;");
    let pointees = pointees_of(&declarations);
    let names: Vec<&str> = pointees
        .iter()
        .map(|element| match element {
            ElementType::Structure(structure) => structure.name.as_str(),
            other => panic!("the elements {other:?}"),
        })
        .collect();
    let expected: Vec<String> = (1..=40).rev().map(|level| format!("L{level}")).collect();
    assert_eq!(names, expected);
}

#[test]
fn the_description_of_ever_new_types_ends_after_a_fixed_number_of_them() {
    for fields in [
        "DescriptorHandle<StructuredBuffer<N<Pair<T, int>>>> a; DescriptorHandle<StructuredBuffer<N<Pair<T, float>>>> b;",
        "DescriptorHandle<StructuredBuffer<N<Pair<T, T>>>> a;",
        "DescriptorHandle<StructuredBuffer<N<Pair<T, T>>>> a; DescriptorHandle<StructuredBuffer<T>> b[2];",
        "DescriptorHandle<StructuredBuffer<N<Pair<T, T>>>> a; Optional<T> b;",
        "DescriptorHandle<StructuredBuffer<N<Pair<Pair<Pair<T, T>, Pair<T, T>>, Pair<Pair<T, T>, Pair<T, T>>>>>> a; Optional<T> b;",
    ] {
        let pointees = pointees_of(&format!(
            "struct Pair<T, U> {{ int a; }}; struct N<T> {{ {fields} float v; }}; StructuredBuffer<N<float>> p;"
        ));
        assert_eq!(pointees.len(), 128, "{fields}");
        assert!(format!("{pointees:?}").len() < 1_000_000, "{fields}");
    }
}

#[test]
fn a_type_at_the_end_of_a_chain_of_handles_leaves_out_its_long_type_arguments() {
    for last in [
        "Optional<T> last;",
        "DescriptorHandle<RWStructuredBuffer<DescriptorHandle<StructuredBuffer<T>>>> last;",
        "DescriptorHandle<StructuredBuffer<T>> last[2];",
        "DescriptorHandle<ConstantBuffer<T>> last;",
    ] {
        let mut declarations =
            format!("struct Pair<T, U> {{ float a; }}; struct L40<T> {{ {last} float v; }};\n");
        for level in (0..40).rev() {
            let next = level + 1;
            writeln!(
                declarations,
                "struct L{level}<T> {{ DescriptorHandle<StructuredBuffer<L{next}<Pair<T, T>>>> a; float v; }};"
            )
            .expect("writing to a string");
        }
        declarations.push_str("StructuredBuffer<L0<float>> p;");
        let pointees = pointees_of(&declarations);
        assert!(pointees.len() >= 40, "{last}: {}", pointees.len());
        assert!(format!("{pointees:?}").len() < 100_000, "{last}");
    }
}

#[test]
fn an_array_behind_a_chain_of_handles_has_the_name_of_its_elements_and_its_lengths() {
    let pointees = pointees_of(
        "struct Arrays { DescriptorHandle<Texture2D> maps[2][3]; double weights[4]; DescriptorHandle<StructuredBuffer<float2[5]>> rows; float v; };
        struct Middle { DescriptorHandle<StructuredBuffer<Arrays>> next; Arrays near; float v; };
        struct First { DescriptorHandle<StructuredBuffer<Middle>> next; float v; };
        StructuredBuffer<First> p;",
    );
    match type_of_field(&pointees, "rows") {
        FieldType::Handle(HandleType::Buffer {
            stride, pointee, ..
        }) => {
            assert_eq!(
                (*stride, &pointees[*pointee]),
                (40, &ElementType::Composite)
            );
        }
        other => panic!("`rows` is not a handle of a buffer: {other:?}"),
    }
    let names = |fields: &[Field]| -> Vec<String> {
        fields
            .iter()
            .filter_map(|field| match &field.ty {
                FieldType::Other { name } | FieldType::Handle(HandleType::Other { name }) => {
                    Some(name.clone())
                }
                _ => None,
            })
            .collect()
    };
    let mut found = Vec::new();
    for element in &pointees {
        if let ElementType::Structure(structure) = element {
            found.push(names(&structure.fields));
            for field in &structure.fields {
                if let FieldType::Structure(inner) = &field.ty {
                    found.push(names(&inner.fields));
                }
            }
        }
    }
    let far = ["DescriptorHandle[3][2]", "double[4]"];
    let near = [
        "DescriptorHandle<Texture2D<vector<float,4>>>[3][2]",
        "double[4]",
    ];
    assert_eq!(
        found,
        [
            far.map(str::to_owned).to_vec(),
            vec![],
            near.map(str::to_owned).to_vec()
        ]
    );
}

#[test]
fn an_array_past_the_last_described_type_has_the_name_of_its_elements_and_its_lengths() {
    let mut declarations = String::new();
    let mut fields = String::new();
    for index in 0..MAX_POINTEES {
        writeln!(declarations, "struct S{index} {{ float v; }};").expect("writing to a string");
        writeln!(
            fields,
            "DescriptorHandle<StructuredBuffer<S{index}>> s{index};"
        )
        .expect("writing to a string");
    }
    for (length, name) in [("5", "vector[5]"), ("COUNT", "vector[]")] {
        let pointees = pointees_of(&format!(
        "{declarations}
        extern static const int COUNT = 2;
        struct All {{ {fields} DescriptorHandle<StructuredBuffer<float2[{length}]>> rows; float v; }};
        struct First {{ DescriptorHandle<StructuredBuffer<All>> next; float v; }};
        StructuredBuffer<First> p;"
    ));
        let expected = HandleType::Other {
            name: format!("DescriptorHandle<StructuredBuffer<{name}>>"),
        };
        assert_eq!(
            type_of_field(&pointees, "rows"),
            &FieldType::Handle(expected)
        );
    }
}

/// A module with a kernel that multiplies the matrix `weights`, a kernel that
/// holds a cooperative vector and takes no matrix, and a kernel that uses
/// neither, and with a vertex entry point that holds a cooperative vector and
/// a fragment entry point that multiplies a matrix of a structured buffer.
const COOPERATIVE: &str = r#"
ByteAddressBuffer weights;
StructuredBuffer<float> plainWeights;
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void multiply()
{
    let y = coopVecMatMul<half, 4, 4>(
        CoopVec<half, 4>(1.0h), CoopVecComponentType.Float16, weights, 0,
        CoopVecComponentType.Float16, CoopVecMatrixLayout.InferencingOptimal, false, 0);
    output[0] = float(y[0]);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void add()
{
    let x = CoopVec<float, 4>(output[0]);
    output[1] = (x + x)[2];
}

[shader("compute")]
[numthreads(1, 1, 1)]
void copy() { output[1] = output[0]; }

[shader("vertex")]
float4 vsMain(float4 position : POSITION) : SV_Position
{
    let x = CoopVec<float, 4>(position.x);
    return float4((x + x)[2]);
}

[shader("fragment")]
float4 fsMain() : SV_Target
{
    let y = coopVecMatMul<float, 4, 4>(
        CoopVec<float, 4>(1.0), CoopVecComponentType.Float32, plainWeights, 0,
        CoopVecComponentType.Float32, CoopVecMatrixLayout.RowMajor, false, 16);
    return float4(y[0]);
}
"#;

#[test]
fn a_byte_address_buffer_is_a_cooperative_vector_matrix_and_the_code_tells_of_cooperative_vectors()
{
    let kernels = compile("cooperative", COOPERATIVE).expect("the module compiles");
    let facts: Vec<_> = kernels
        .iter()
        .map(|kernel| {
            let weights = binding(&kernel.layout, "weights");
            assert_eq!(
                weights.resource,
                Resource::CooperativeVectorMatrix {
                    access: Access::ReadOnly
                }
            );
            (
                kernel.layout.name.as_str(),
                weights.usage,
                kernel.cooperative_vectors,
            )
        })
        .collect();
    assert_eq!(
        facts,
        [
            ("multiply", Usage::Used, true),
            ("add", Usage::Unused, true),
            ("copy", Usage::Unused, false),
        ]
    );
}

#[test]
fn a_render_entry_point_with_cooperative_vectors_is_rejected_and_not_the_module() {
    let records = entry_points("cooperative", COOPERATIVE);
    let details: Vec<(ErrorKind, &str)> = records
        .iter()
        .map(|record| {
            let rejection = record.usable.as_ref().expect_err("a rejected entry point");
            (rejection.kind, rejection.detail.as_str())
        })
        .collect();
    assert_eq!(
        details,
        [
            (
                ErrorKind::UnsupportedParameter,
                "the vertex entry point `vsMain` uses cooperative vectors, and slango runs cooperative vectors in compute kernels only"
            ),
            (
                ErrorKind::UnsupportedParameter,
                "the fragment entry point `fsMain` uses cooperative vectors, and slango runs cooperative vectors in compute kernels only"
            ),
        ]
    );
}

#[test]
fn a_push_constant_block_becomes_the_immediates_and_a_second_block_is_unsupported() {
    let one = kernel(
        "struct Push { float scale; uint count; };\n\
         [[vk::push_constant]] ConstantBuffer<Push> push;\n\
         RWStructuredBuffer<float> output;\n\
         [shader(\"compute\")] [numthreads(1, 1, 1)] \
         void run() { output[0] = push.scale * float(push.count); }",
    );
    let immediates = one
        .immediates
        .as_ref()
        .expect("the block is the immediates");
    assert_eq!(
        offsets_and_size(immediates, &["push.scale", "push.count"]),
        (vec![0, 4], 8)
    );
    assert_eq!(
        one.bindings
            .iter()
            .map(|binding| binding.path.as_str())
            .collect::<Vec<_>>(),
        ["output"]
    );
    let cases = [
        (
            "[[vk::push_constant]] ConstantBuffer<Push> first;\n\
             [[vk::push_constant]] ConstantBuffer<Push> second;",
            "second.scale",
            "void run()",
            "second",
        ),
        (
            "[[vk::push_constant]] ConstantBuffer<Push> first;",
            "extra",
            "void run(uniform float extra)",
            "",
        ),
    ];
    for (declarations, read, signature, second) in cases {
        let source = |value: &str| {
            format!(
                "struct Push {{ float scale; }};\n{declarations}\n\
                 RWStructuredBuffer<float> output;\n\
                 [shader(\"compute\")] [numthreads(1, 1, 1)] {signature} {{ output[0] = {value}; }}"
            )
        };
        let both = compile("both_blocks", &source(&format!("first.scale + {read}")))
            .expect_err("Slang refuses a kernel that uses two blocks");
        assert_eq!(both.kind(), ErrorKind::Compile, "{both}");
        let error = compile("two_blocks", &source("first.scale"))
            .expect_err("a second block of immediates");
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
        assert_eq!(
            error.to_string(),
            format!(
                "cannot load a Slang module: the parameter `{second}` of the kernel `run` is a second block of immediates, which slango does not support"
            )
        );
    }
}

#[test]
fn an_entry_point_of_another_stage_is_not_a_kernel() {
    let kernels = kernels(
        r#"
RWStructuredBuffer<float> output;

[shader("fragment")]
float4 shade() : SV_Target { return float4(1, 0, 0, 1); }

[shader("compute")]
[numthreads(4, 1, 1)]
void run(uint3 id : SV_DispatchThreadID) { output[id.x] = 1.0; }
"#,
    );
    let names: Vec<&str> = kernels.iter().map(|kernel| kernel.name.as_str()).collect();
    assert_eq!(names, ["run"]);
}

#[test]
fn source_that_does_not_compile_is_a_compile_error_with_slangs_diagnostics() {
    let error = compile("broken", "void run() { undefined_name = 1; }")
        .expect_err("the source does not compile");
    assert_eq!(error.kind(), ErrorKind::Compile);
    assert!(
        error.diagnostics().as_str().contains("undefined_name"),
        "{}",
        error.diagnostics()
    );
    assert!(error.source().is_none());
}

#[test]
fn the_warnings_of_a_successful_compile_are_kept_once() {
    let messages = Messages::default();
    let source = r#"
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void first() { float forgotten; output[0] = forgotten; }

[shader("compute")]
[numthreads(1, 1, 1)]
void second() { output[1] = 2.0; }
"#;
    super::super::compile(
        &Source {
            name: "warned",
            path: "warned.slang",
            text: source,
            search_paths: &[],
        },
        None,
        &messages,
    )
    .expect("the source compiles");
    let diagnostics = messages.into_diagnostics();
    let warnings = diagnostics.as_str().matches("E41016").count();
    assert_eq!(warnings, 1, "{diagnostics}");
}

#[test]
fn each_kernel_gets_spirv_whose_entry_point_keeps_its_slang_name() {
    let compiled = compile(
        "two",
        r#"
RWStructuredBuffer<float> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void first_kernel() { output[0] = 1.0; }

[shader("compute")]
[numthreads(1, 1, 1)]
void second_kernel() { output[1] = 2.0; }
"#,
    )
    .expect("the source compiles");
    assert_eq!(compiled.len(), 2);
    for kernel in &compiled {
        assert_eq!(
            kernel.spirv.first(),
            Some(&0x0723_0203),
            "the SPIR-V magic number"
        );
        let bytes: Vec<u8> = kernel
            .spirv
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let name = kernel.layout.name.as_bytes();
        assert!(
            bytes.windows(name.len()).any(|window| window == name),
            "the SPIR-V of `{}` names its entry point",
            kernel.layout.name
        );
    }
}

fn entry_points(name: &str, source: &str) -> Vec<CompiledRender> {
    compile_all(name, source)
        .expect("the source compiles")
        .render
}

fn accepted<'a>(records: &'a [CompiledRender], name: &str) -> &'a RenderLayout {
    let record = records
        .iter()
        .find(|record| record.name == name)
        .unwrap_or_else(|| panic!("an entry point `{name}` in {records:#?}"));
    &record
        .usable
        .as_ref()
        .unwrap_or_else(|rejection| panic!("the entry point `{name}` is accepted: {rejection:?}"))
        .layout
}

fn attributes(layout: &RenderLayout) -> Vec<(&str, u32, Scalar, u32, Usage)> {
    layout
        .attributes
        .iter()
        .map(|attribute| {
            (
                attribute.path.as_str(),
                attribute.location,
                attribute.scalar,
                attribute.components,
                attribute.usage,
            )
        })
        .collect()
}

fn placement(layout: &RenderLayout, path: &str) -> (u32, u32, Usage) {
    let binding = layout
        .bindings
        .iter()
        .find(|binding| binding.path == path)
        .unwrap_or_else(|| panic!("a binding `{path}` in {layout:#?}"));
    (binding.set, binding.index, binding.usage)
}

const ATTRIBUTES: &str = r#"
struct VIn { float3 position : POSITION; float3 normal : NORMAL; float2 uv : TEXCOORD0; float4 colour : COLOR; };
struct VOut { float4 position : SV_Position; float4 colour : COLOR; float2 uv : TEXCOORD0; float3 normal : NORMAL; };

[shader("vertex")]
VOut vsMain(VIn input)
{
    VOut output;
    output.position = float4(input.position, 1.0);
    output.colour = input.colour;
    output.uv = input.uv;
    output.normal = input.normal;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return float4(input.colour.r, input.uv.x, input.normal.z, input.colour.a);
}
"#;

#[test]
fn the_fields_of_a_vertex_input_structure_are_attributes_at_their_reflected_locations() {
    let records = entry_points("attributes", ATTRIBUTES);
    let stages: Vec<(&str, RenderStage)> = records
        .iter()
        .map(|record| (record.name.as_str(), record.stage))
        .collect();
    assert_eq!(
        stages,
        [
            ("vsMain", RenderStage::Vertex),
            ("fsMain", RenderStage::Fragment)
        ]
    );
    assert_eq!(
        attributes(accepted(&records, "vsMain")),
        [
            ("input.position", 0, Scalar::Float32, 3, Usage::Used),
            ("input.normal", 1, Scalar::Float32, 3, Usage::Used),
            ("input.uv", 2, Scalar::Float32, 2, Usage::Used),
            ("input.colour", 3, Scalar::Float32, 4, Usage::Used),
        ]
    );
    let fragment = accepted(&records, "fsMain");
    assert!(fragment.attributes.is_empty() && fragment.bindings.is_empty());
    insta::assert_snapshot!("attributes", render_entry_points(&records));
}

#[test]
fn an_attribute_that_the_code_never_reads_is_unused_and_keeps_every_location() {
    let source = ATTRIBUTES.replace("output.uv = input.uv;", "output.uv = float2(0.0, 0.0);");
    let records = entry_points("unused_attribute", &source);
    assert_eq!(
        attributes(accepted(&records, "vsMain")),
        [
            ("input.position", 0, Scalar::Float32, 3, Usage::Used),
            ("input.normal", 1, Scalar::Float32, 3, Usage::Used),
            ("input.uv", 2, Scalar::Float32, 2, Usage::Unused),
            ("input.colour", 3, Scalar::Float32, 4, Usage::Used),
        ]
    );
}

const PATHS: &str = r#"
struct Surface { float3 normal : NORMAL; float2 uv : TEXCOORD0; };
struct VIn { float3 position : POSITION; Surface surface; };

[shader("vertex")]
float4 separate(float3 position : POSITION, float4 colour : COLOR) : SV_Position
{
    return float4(position, colour.a);
}

[shader("vertex")]
float4 nested(VIn input) : SV_Position
{
    return float4(input.position + input.surface.normal, input.surface.uv.x);
}
"#;

#[test]
fn a_separate_parameter_has_its_name_as_its_path_and_a_nested_field_a_dotted_path() {
    let records = entry_points("paths", PATHS);
    assert_eq!(
        attributes(accepted(&records, "separate")),
        [
            ("position", 0, Scalar::Float32, 3, Usage::Used),
            ("colour", 1, Scalar::Float32, 4, Usage::Used),
        ]
    );
    assert_eq!(
        attributes(accepted(&records, "nested")),
        [
            ("input.position", 0, Scalar::Float32, 3, Usage::Used),
            ("input.surface.normal", 1, Scalar::Float32, 3, Usage::Used),
            ("input.surface.uv", 2, Scalar::Float32, 2, Usage::Used),
        ]
    );
    insta::assert_snapshot!("attribute_paths", render_entry_points(&records));
}

const SYSTEM_VALUES: &str = r#"
struct VIn {
    float3 position : POSITION;
    uint vertex : SV_VulkanVertexID;
    uint instance : SV_VulkanInstanceID;
    float2 uv : TEXCOORD0;
};
struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };

[shader("vertex")]
VOut vsMain(VIn input)
{
    VOut output;
    output.position = float4(input.position + float(input.vertex + input.instance), 1.0);
    output.uv = input.uv;
    return output;
}

[shader("vertex")]
float4 vsIds(float3 position : POSITION, uint vertex : SV_VulkanVertexID, uint instance : SV_VulkanInstanceID) : SV_Position
{
    return float4(position, float(vertex + instance));
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return float4(input.position.x / 64.0, input.uv, 1.0);
}
"#;

#[test]
fn system_values_among_the_inputs_are_not_attributes() {
    let records = entry_points("system_values", SYSTEM_VALUES);
    assert_eq!(
        attributes(accepted(&records, "vsMain")),
        [
            ("input.position", 0, Scalar::Float32, 3, Usage::Used),
            ("input.uv", 1, Scalar::Float32, 2, Usage::Used),
        ]
    );
    assert_eq!(
        attributes(accepted(&records, "vsIds")),
        [("position", 0, Scalar::Float32, 3, Usage::Used)]
    );
    assert_eq!(accepted(&records, "fsMain").attributes, Vec::new());
    insta::assert_snapshot!("system_values", render_entry_points(&records));
}

#[test]
fn integer_attributes_record_their_scalar_type_and_component_count() {
    let records = entry_points(
        "integers",
        r#"
struct VIn { float3 position : POSITION; int index : INDEX; uint flags : FLAGS; uint2 pair : PAIR; };

[shader("vertex")]
float4 vsMain(VIn input) : SV_Position
{
    return float4(input.position, float(input.index) + float(input.flags + input.pair.y));
}
"#,
    );
    assert_eq!(
        attributes(accepted(&records, "vsMain")),
        [
            ("input.position", 0, Scalar::Float32, 3, Usage::Used),
            ("input.index", 1, Scalar::Int32, 1, Usage::Used),
            ("input.flags", 2, Scalar::Uint32, 1, Usage::Used),
            ("input.pair", 3, Scalar::Uint32, 2, Usage::Used),
        ]
    );
}

#[test]
fn an_attribute_of_another_type_rejects_its_vertex_entry_point_and_not_the_module() {
    let cases = [
        (
            "float4x4 transform : TRANSFORM",
            "input.transform[0].x",
            "input.transform",
            "a vertex attribute of kind Matrix",
        ),
        (
            "bool flag : FLAG",
            "(input.flag ? 1.0 : 0.0)",
            "input.flag",
            "a vertex attribute of scalar type Bool",
        ),
        (
            "float2 pairs[2] : PAIRS",
            "input.pairs[1].x",
            "input.pairs",
            "a vertex attribute of kind Array",
        ),
        (
            "double precise : PRECISE",
            "float(input.precise)",
            "input.precise",
            "a plain value of scalar type Float64",
        ),
    ];
    for (declaration, read, path, reason) in cases {
        let source = format!(
            "struct VIn {{ float3 position : POSITION; {declaration}; }};\n\
             [shader(\"vertex\")] float4 vsMain(VIn input) : SV_Position \
             {{ return float4(input.position, {read}); }}"
        );
        let records = entry_points("rejected_attribute", &source);
        let [record] = records.as_slice() else {
            panic!("one entry point in {records:#?}");
        };
        let rejection = record.usable.as_ref().expect_err("a rejected attribute");
        assert_eq!(rejection.kind, ErrorKind::UnsupportedParameter);
        let message = &rejection.detail;
        assert!(
            message.contains(&format!(
                "the parameter `{path}` of the vertex entry point `vsMain` is {reason}"
            )),
            "{message}"
        );
    }
}

const SHARED: &str = r#"
struct VIn { float2 position : POSITION; };
struct VOut { float4 position : SV_Position; float4 colour : COLOR; };
struct Light { float4 colour; };
struct Material { float4 albedo; };

uniform float4x4 transform;
uniform float4 tint;
ConstantBuffer<Light> light;
ParameterBlock<Material> material;

[shader("vertex")]
VOut vsMain(VIn input)
{
    VOut output;
    output.position = mul(transform, float4(input.position, 0.0, 1.0));
    output.colour = light.colour;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return input.colour * tint * material.albedo;
}
"#;

#[test]
fn each_entry_point_records_the_shared_bindings_with_its_own_usage() {
    let records = entry_points("shared", SHARED);
    let vertex = accepted(&records, "vsMain");
    let fragment = accepted(&records, "fsMain");
    assert_eq!(placement(vertex, ""), (0, 0, Usage::Used));
    assert_eq!(placement(fragment, ""), (0, 0, Usage::Used));
    assert_eq!(placement(vertex, "light"), (0, 1, Usage::Used));
    assert_eq!(placement(fragment, "light"), (0, 1, Usage::Unused));
    assert_eq!(placement(vertex, "material"), (1, 0, Usage::Unused));
    assert_eq!(placement(fragment, "material"), (1, 0, Usage::Used));
    insta::assert_snapshot!("shared", render_entry_points(&records));
}

const TEXTURES: &str = r#"
struct VIn { float2 position : POSITION; float2 uv : TEXCOORD0; };
struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };

Texture2D<float4> image;
SamplerState imageSampler;
Texture2D<float> heights;
RWStructuredBuffer<float4> output;

[shader("vertex")]
VOut vsMain(VIn input)
{
    VOut result;
    result.position = float4(input.position, 0.0, 1.0);
    result.uv = input.uv;
    return result;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return image.Sample(imageSampler, input.uv);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void run()
{
    output[0] = image.SampleLevel(imageSampler, float2(0.5, 0.5), 0)
        + heights.SampleLevel(imageSampler, float2(0.5, 0.5), 0);
}
"#;

#[test]
fn a_float_texture_and_a_sampler_are_bindings_of_render_entry_points_and_kernels() {
    let compiled = compile_all("textures", TEXTURES).expect("the source compiles");
    let vertex = accepted(&compiled.render, "vsMain");
    let fragment = accepted(&compiled.render, "fsMain");
    assert_eq!(placement(vertex, "image"), (0, 0, Usage::Unused));
    assert_eq!(placement(fragment, "image"), (0, 0, Usage::Used));
    assert_eq!(placement(fragment, "imageSampler"), (0, 1, Usage::Used));
    assert_eq!(placement(fragment, "heights"), (0, 2, Usage::Unused));
    let [kernel] = compiled.kernels.as_slice() else {
        panic!("one kernel in {:#?}", compiled.kernels);
    };
    let kernel = &kernel.layout;
    let kinds: Vec<(&str, u32, u32, &Resource, Usage)> = kernel
        .bindings
        .iter()
        .map(|binding| {
            (
                binding.path.as_str(),
                binding.set,
                binding.index,
                &binding.resource,
                binding.usage,
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("image", 0, 0, &Resource::FLOAT_TEXTURE, Usage::Used),
            ("imageSampler", 0, 1, &Resource::PLAIN_SAMPLER, Usage::Used),
            ("heights", 0, 2, &Resource::FLOAT_TEXTURE, Usage::Used),
            (
                "output",
                0,
                3,
                &Resource::StorageBuffer {
                    pointees: Vec::new(),
                    access: Access::ReadWrite,
                    stride: 16,
                    element: ElementType::Plain {
                        scalar: Scalar::Float32,
                        components: 4
                    }
                },
                Usage::Used
            ),
        ]
    );
    insta::assert_snapshot!(
        "textures",
        format!(
            "{}{}",
            render(std::slice::from_ref(kernel)),
            render_entry_points(&compiled.render)
        )
    );
}

#[test]
fn each_shape_scalar_and_access_of_a_texture_and_each_sampler_is_recorded() {
    let texture = |shape, kind, access| {
        Resource::Texture(TextureType {
            shape,
            kind,
            access,
        })
    };
    let (read, write) = (Access::ReadOnly, Access::ReadWrite);
    let cases = [
        (
            "Texture2D<int4> image;",
            "float4(image.Load(int3(0, 0, 0)))",
            texture(TextureShape::D2, TexelKind::Sint, read),
        ),
        (
            "Texture2DArray<float4> image;",
            "image.Load(int4(0, 0, 0, 0))",
            texture(TextureShape::D2Array, TexelKind::Float, read),
        ),
        (
            "Texture3D<uint> image;",
            "float4(image.Load(int4(0, 0, 0, 0)))",
            texture(TextureShape::D3, TexelKind::Uint, read),
        ),
        (
            "TextureCube<float4> image; SamplerState linear;",
            "image.SampleLevel(linear, float3(0, 0, 1), 0)",
            texture(TextureShape::Cube, TexelKind::Float, read),
        ),
        (
            "TextureCubeArray<float4> image; SamplerState linear;",
            "image.SampleLevel(linear, float4(0, 0, 1, 0), 0)",
            texture(TextureShape::CubeArray, TexelKind::Float, read),
        ),
        (
            "[format(\"rgba32f\")] RWTexture2D<float4> image;",
            "image[uint2(0, 0)]",
            texture(TextureShape::D2, TexelKind::Float, write),
        ),
        (
            "RWTexture2DArray<int> image;",
            "float4(image[uint3(0, 0, 0)])",
            texture(TextureShape::D2Array, TexelKind::Sint, write),
        ),
        (
            "RWTexture3D<uint4> image;",
            "float4(image[uint3(0, 0, 0)])",
            texture(TextureShape::D3, TexelKind::Uint, write),
        ),
        (
            "SamplerComparisonState image; Texture2D<float> depths;",
            "float4(depths.SampleCmpLevelZero(image, float2(0, 0), 0.5))",
            Resource::Sampler { compares: true },
        ),
    ];
    for (declaration, read, resource) in cases {
        let source = format!(
            "{declaration}\nRWStructuredBuffer<float4> output;\n\
             [shader(\"compute\")] [numthreads(1, 1, 1)] void run() {{ output[0] = {read}; }}"
        );
        let kernels = compile("shapes", &source)
            .unwrap_or_else(|error| panic!("{declaration} is refused: {error}"));
        let [kernel] = kernels.as_slice() else {
            panic!("one kernel in {kernels:#?}");
        };
        let image = binding(&kernel.layout, "image");
        assert_eq!(image.resource, resource, "{declaration}");
        assert_eq!(image.usage, Usage::Used, "{declaration}");
    }
}

#[test]
fn every_other_texture_or_sampler_is_unsupported() {
    let cases = [
        (
            "Sampler2D image;",
            "image.SampleLevel(float2(0, 0), 0)",
            "image",
            "a texture combined with a sampler",
        ),
        (
            "[format(\"rgba32f\")] RWTexture1D<float4> image;",
            "image[0]",
            "image",
            "a resource of shape",
        ),
        (
            "Texture1D<float4> image; SamplerState linear;",
            "image.SampleLevel(linear, 0.0, 0)",
            "image",
            "a resource of shape",
        ),
        (
            "Texture2DMS<float4> image;",
            "image.Load(int2(0, 0), 0)",
            "image",
            "a multisampled texture",
        ),
        (
            "Texture2D<half4> image;",
            "float4(image.Load(int3(0, 0, 0)))",
            "image",
            "a texture with results of scalar type",
        ),
        (
            "Texture2D<float4> images[2]; SamplerState linear;",
            "images[1].SampleLevel(linear, float2(0, 0), 0)",
            "images",
            "an array of elements of kind",
        ),
        (
            "Texture2D<float4> image; SamplerState samplers[2];",
            "image.SampleLevel(samplers[1], float2(0, 0), 0)",
            "samplers",
            "an array of elements of kind",
        ),
    ];
    for (declaration, read, parameter, reason) in cases {
        let source = format!(
            "{declaration}\nRWStructuredBuffer<float4> output;\n\
             [shader(\"compute\")] [numthreads(1, 1, 1)] void run() {{ output[0] = {read}; }}"
        );
        let error = compile("unsupported", &source).expect_err("an unsupported parameter");
        assert_eq!(error.kind(), ErrorKind::UnsupportedParameter, "{error}");
        let text = error.to_string();
        assert!(
            text.contains(&format!(
                "the parameter `{parameter}` of the kernel `run` is {reason}"
            )),
            "{declaration}: {text}"
        );
    }
}

#[test]
fn uniform_parameters_of_render_entry_points_are_recorded_as_their_immediates() {
    let records = entry_points(
        "render_immediates",
        r#"
struct VIn { float2 position : POSITION; float4 colour : COLOR; };
struct VOut { float4 position : SV_Position; float4 colour : COLOR; };

[shader("vertex")]
VOut vsMain(VIn input, uniform float4 offset)
{
    VOut output;
    output.position = float4(input.position, 0.0, 1.0) + offset;
    output.colour = input.colour;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input, uniform float4 colour) : SV_Target
{
    return input.colour * colour;
}
"#,
    );
    let vertex = accepted(&records, "vsMain");
    let fragment = accepted(&records, "fsMain");
    let immediates = vertex.immediates.as_ref().expect("immediates");
    assert_eq!(offsets_and_size(immediates, &["offset"]), (vec![0], 16));
    let immediates = fragment.immediates.as_ref().expect("immediates");
    assert_eq!(offsets_and_size(immediates, &["colour"]), (vec![0], 16));
    assert_eq!(
        attributes(vertex),
        [
            ("input.position", 0, Scalar::Float32, 2, Usage::Used),
            ("input.colour", 1, Scalar::Float32, 4, Usage::Used),
        ]
    );
    insta::assert_snapshot!("render_immediates", render_entry_points(&records));
}

#[test]
fn a_module_with_kernels_and_render_entry_points_keeps_the_kernels_unchanged() {
    let render_entry_points_source = r#"
struct VOut { float4 position : SV_Position; float4 colour : COLOR; };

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
"#;
    let source = format!("{TWO_KERNELS}{render_entry_points_source}");
    let compiled = compile_all("mixed", &source).expect("the source compiles");
    let mixed: Vec<KernelLayout> = compiled
        .kernels
        .into_iter()
        .map(|kernel| kernel.layout)
        .collect();
    assert_eq!(render(&mixed), render(&kernels(TWO_KERNELS)));
    let stages: Vec<(&str, RenderStage)> = compiled
        .render
        .iter()
        .map(|record| (record.name.as_str(), record.stage))
        .collect();
    assert_eq!(
        stages,
        [
            ("vsMain", RenderStage::Vertex),
            ("fsMain", RenderStage::Fragment)
        ]
    );
    accepted(&compiled.render, "vsMain");
    let fragment = compiled
        .render
        .iter()
        .find(|record| record.name == "fsMain")
        .expect("the fragment entry point");
    let rejection = fragment.usable.as_ref().expect_err("Sampler2D is rejected");
    assert_eq!(rejection.kind, ErrorKind::UnsupportedParameter);
    let message = &rejection.detail;
    assert!(
        message.contains("`image`") && message.contains("fragment entry point `fsMain`"),
        "{message}"
    );
    let vertex = compiled
        .render
        .iter()
        .find(|record| record.name == "vsMain")
        .and_then(|record| record.usable.as_ref().ok())
        .expect("the vertex entry point is usable");
    assert_eq!(
        vertex.spirv.first(),
        Some(&0x0723_0203),
        "the SPIR-V magic number"
    );
    let bytes: Vec<u8> = vertex
        .spirv
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    assert!(
        bytes
            .windows(b"vsMain".len())
            .any(|window| window == b"vsMain"),
        "the SPIR-V of `vsMain` names its entry point"
    );
}

mod stored;
mod targets;
