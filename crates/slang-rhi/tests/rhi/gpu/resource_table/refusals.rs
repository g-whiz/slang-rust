//! The tests of the parameters whose handles the crate cannot check, which a
//! pipeline that uses the heap may not have.

use slang_compiler::{Component, SpecializationArg};
use slang_rhi::{
    BufferUsage, ColourLoadOp, ComputePipeline, Device, ErrorKind, Format, HitGroupDesc, Operation,
    RayTracingPipelineDesc, RayTracingSizes, RenderPassDesc, RenderPipelineDesc, ShaderTableDesc,
};

use super::{
    PIPELINE_NEEDS, assert_error, handle_buffer, invalid, one_value, queue, set_handle, table,
    target,
};
use crate::common::{
    bindless_device, float_buffer, float_buffer_with, link_all, pipeline, read, record_run,
    set_buffer, shader_buffer, submit,
};

/// The types of the parameters of the tests.
const TYPES: &str = r"
typealias H = DescriptorHandle<StructuredBuffer<float>>;
interface I { float get(); };
struct A : I { H h; float get() { return h[1]; } };
struct S { float a; H h; float b; };
struct F { Optional<H> h; float b; };
RWStructuredBuffer<float> results;
";

/// Returns a kernel with the parameter that `declaration` declares, which
/// writes `value`.
fn kernel(declaration: &str, value: &str) -> String {
    format!(
        "{TYPES}{declaration}\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid main() {{ results[0] = {value}; }}\n"
    )
}

/// Asserts that no pass binds `pipeline` for the reason `text`.
#[track_caller]
fn assert_refused(device: &Device, pipeline: &ComputePipeline, text: &str) {
    let mut encoder = queue(device)
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(&table(device))
        .expect("the table attaches");
    let error = encoder
        .compute_pass(|pass| pass.bind_pipeline(pipeline, |_root| slang_rhi::Result::Ok(())))
        .expect_err(text);
    assert_error(
        &error,
        Operation::BindComputePipeline,
        ErrorKind::InvalidArgument,
        text,
    );
    assert!(
        error.to_string().contains("the parameter `subject"),
        "{error}"
    );
}

#[test]
fn a_pass_refuses_a_pipeline_with_a_handle_whose_place_the_crate_cannot_find() {
    let Some((device, messages)) = bindless_device(
        "a_pass_refuses_a_pipeline_with_a_handle_whose_place_the_crate_cannot_find",
        &[],
    ) else {
        return;
    };
    for (index, (declaration, value, text)) in [
        (
            "StructuredBuffer<Optional<H>> subject;",
            "subject[1].value[1]",
            "Optional<",
        ),
        (
            "StructuredBuffer<F> subject;",
            "subject[1].h.value[1]",
            "Optional<",
        ),
        (
            "StructuredBuffer<Tuple<float, H>> subject;",
            "subject[1]._1[1]",
            "Tuple<float",
        ),
        (
            "StructuredBuffer<Tuple<H, H>[2]> subject;",
            "subject[1][1]._1[1]",
            "Tuple<Desc",
        ),
        (
            "GLSLShaderStorageBuffer<S> subject;",
            "subject.h[1]",
            "GLSLShaderStorageBuffer<S",
        ),
        (
            "uniform Optional<H> subject;",
            "subject.value[1]",
            "Optional<",
        ),
        (
            "uniform Tuple<float, H> subject;",
            "subject._1[1]",
            "Tuple<float",
        ),
        (
            "ConstantBuffer<F> subject;",
            "subject.h.value[1]",
            "Optional<",
        ),
        (
            "StructuredBuffer<DescriptorHandle<StructuredBuffer<Tuple<float, H>>>> subject;",
            "subject[1][1]._1[1]",
            "Tuple<float",
        ),
        (
            "RWStructuredBuffer<H> subject;",
            "subject[1][1]",
            "can write the handles",
        ),
        (
            "uniform DescriptorHandle<RWStructuredBuffer<H>> subject;",
            "subject[1][1]",
            "can write the handles",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let pipeline = pipeline(
            &device,
            &format!("case{index}"),
            &kernel(declaration, value),
        );
        assert_refused(&device, &pipeline, text);
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pass_refuses_a_pipeline_with_an_interface_whose_implementation_holds_a_handle() {
    let Some((device, messages)) = bindless_device(
        "a_pass_refuses_a_pipeline_with_an_interface_whose_implementation_holds_a_handle",
        &[],
    ) else {
        return;
    };
    for (index, (declaration, value, specialized)) in [
        ("StructuredBuffer<I> subject;", "subject[1].get()", false),
        ("ConstantBuffer<I> subject;", "subject.get()", true),
        ("ParameterBlock<I> subject;", "subject.get()", true),
    ]
    .into_iter()
    .enumerate()
    {
        let session = device.slang_session();
        let name = format!("interface{index}");
        let module = session
            .load_module_from_source(&name, format!("{name}.slang"), &kernel(declaration, value))
            .expect("the source compiles")
            .into_value();
        let entry = module.entry_point("main").expect("the entry point exists");
        let target = session.target_index(0).expect("the session has a target");
        let types = module
            .layout(target)
            .expect("Slang reflects the module")
            .into_value();
        let ty = |name| {
            types
                .find_type_by_name(name)
                .expect("Slang looks the type up")
                .expect("the type exists")
        };
        let conformance = session
            .type_conformance(ty("A"), ty("I"), None)
            .expect("the structure implements the interface")
            .into_value();
        let mut parts = vec![Component::Module(&module), Component::EntryPoint(&entry)];
        if !specialized {
            parts.push(Component::TypeConformance(&conformance));
        }
        let mut program = session
            .compose(&parts)
            .expect("the parts compose")
            .into_value();
        if specialized {
            program = program
                .specialize(&[SpecializationArg::Type(ty("A"))])
                .expect("the program takes the type")
                .into_value();
        }
        let linked = program.link().expect("the program links").into_value();
        let program = device
            .create_shader_program(&linked)
            .expect("slang-rhi creates the shader program");
        let pipeline = device
            .create_compute_pipeline(&program)
            .expect("slang-rhi creates the compute pipeline");
        assert_refused(&device, &pipeline, "the type `I`");
    }
    assert_eq!(messages.errors(), []);
}

/// A kernel with an `Optional` and a `Tuple` without handles, which reads a
/// number through the second handle of a buffer.
const PLAIN: &str = r#"
struct Pair { Optional<float> first; Tuple<float, uint> second; };
StructuredBuffer<Pair> pairs;
StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>> buffers;
uniform Tuple<float, uint> direct;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    Pair pair = pairs[1];
    results[0] = pair.first.value + pair.second._0 + float(pair.second._1);
    results[1] = buffers[1][1] + direct._0 + float(direct._1);
}
"#;

#[test]
fn a_pipeline_that_uses_the_heap_takes_optional_values_and_tuples_without_handles() {
    let Some((device, messages)) = bindless_device(
        "a_pipeline_that_uses_the_heap_takes_optional_values_and_tuples_without_handles",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let values = [[1.0_f32, 2.0], [3.0, 4.0]].map(|values| {
        let bytes = values.map(f32::to_le_bytes).concat();
        table
            .add_buffer(&shader_buffer(&device, &bytes))
            .expect("the buffer joins the table")
    });
    let buffers = handle_buffer(&device, &values);
    let pair = [
        10.0_f32.to_le_bytes(),
        1_u32.to_le_bytes(),
        200.0_f32.to_le_bytes(),
        3000_u32.to_le_bytes(),
    ]
    .concat();
    let pairs = shader_buffer(&device, &[vec![0; pair.len()], pair].concat());
    let results = float_buffer(&device, &[-1.0; 2]);
    let kernel = pipeline(&device, "plain", PLAIN);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_buffer(root, "pairs", &pairs)?;
            set_buffer(root, "buffers", &buffers)?;
            set_buffer(root, "results", &results)?;
            let direct = [50.0_f32.to_le_bytes(), 600_u32.to_le_bytes()].concat();
            let offset = root.offset_of("direct")?;
            root.set_data(offset, &direct)
        });
    });
    assert_eq!(read(&device, &results), [3210.0, 654.0]);
    assert_eq!(messages.errors(), []);
}

/// A kernel that reads through handles in constant buffers whose data
/// layouts put them at other offsets than the default one does.
const LAYOUTS: &str = r#"
struct Wide { float a; DescriptorHandle<StructuredBuffer<float>> values; float b; };
struct Tight { bool a; bool b; DescriptorHandle<StructuredBuffer<float>> values; float c; };
ConstantBuffer<Wide, Std140DataLayout> wide;
ConstantBuffer<Tight, CDataLayout> tight;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main()
{
    results[0] = wide.values[1];
    results[1] = tight.values[2];
}
"#;

#[test]
fn a_kernel_reads_through_handles_in_constant_buffers_of_other_data_layouts() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_reads_through_handles_in_constant_buffers_of_other_data_layouts",
        &[],
    ) else {
        return;
    };
    if cfg!(windows) {
        let error = device
            .slang_session()
            .load_module_from_source("layouts", "layouts.slang", LAYOUTS)
            .expect_err("Slang offers these layouts for no HLSL");
        let text = error.diagnostics().to_string();
        assert!(text.contains("'Std140DataLayout'"), "{text}");
        return;
    }
    let mut table = table(&device);
    let bytes = [1.0_f32, 2.0, 3.0].map(f32::to_le_bytes).concat();
    let values = table
        .add_buffer(&shader_buffer(&device, &bytes))
        .expect("the buffer joins the table");
    let results = float_buffer(&device, &[-1.0; 2]);
    let kernel = pipeline(&device, "layouts", LAYOUTS);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            for name in ["wide", "tight"] {
                let offset = root.offset_of(name)?;
                set_handle(&mut root.object(offset)?, "values", &values)?;
            }
            set_buffer(root, "results", &results)
        });
    });
    assert_eq!(read(&device, &results), [2.0, 3.0]);
    assert_eq!(messages.errors(), []);
}

/// A program that draws a triangle in a colour that it reads through a handle
/// in an `Optional`.
const DRAW_OPTIONAL: &str = r#"
StructuredBuffer<Optional<DescriptorHandle<StructuredBuffer<float>>>> subject;

[shader("vertex")]
float4 vertexMain(uint id : SV_VertexID) : SV_Position
{
    return float4(float(id / 2) * 4.0 - 1.0, float(id % 2) * 4.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain() : SV_Target { return float4(subject[1].value[1]); }
"#;

/// A program whose ray generation shader reads through a handle in an
/// `Optional`.
const TRACE_OPTIONAL: &str = r#"
[raypayload]
struct Payload { float value : read(caller) : write(caller, miss); };
StructuredBuffer<Optional<DescriptorHandle<StructuredBuffer<float>>>> subject;
RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() { results[0] = subject[1].value[1]; }

[shader("miss")]
void miss(inout Payload payload) { payload.value = 0.0; }

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes) {}
"#;

#[test]
fn a_render_pass_refuses_a_pipeline_with_a_handle_whose_place_the_crate_cannot_find() {
    let Some((device, messages)) = bindless_device(
        "a_render_pass_refuses_a_pipeline_with_a_handle_whose_place_the_crate_cannot_find",
        &[],
    ) else {
        return;
    };
    let linked = link_all(
        device.slang_session(),
        "draw_optional",
        DRAW_OPTIONAL,
        &["vertexMain", "fragmentMain"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_render_pipeline(&program, &RenderPipelineDesc::new(Format::Rgba8Unorm))
        .expect("slang-rhi creates the render pipeline");
    let target = target(&device);
    let desc = RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4]));
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table(&device))
            .expect("the table attaches");
        invalid(
            encoder.render_pass(&desc, |pass| {
                pass.bind_pipeline(&pipeline, |root| {
                    set_buffer(root, "subject", &one_value(&device, 1.0))
                })
            }),
            Operation::BindRenderPipeline,
            "Optional<",
        );
    });
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_ray_tracing_pass_refuses_a_pipeline_with_a_handle_whose_place_the_crate_cannot_find() {
    let Some((device, messages)) = bindless_device(
        "a_ray_tracing_pass_refuses_a_pipeline_with_a_handle_whose_place_the_crate_cannot_find",
        PIPELINE_NEEDS,
    ) else {
        return;
    };
    let linked = link_all(
        device.slang_session(),
        "trace_optional",
        TRACE_OPTIONAL,
        &["rayGen", "miss", "hit"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let groups = [HitGroupDesc::new("group").with_closest_hit("hit")];
    let sizes = RayTracingSizes {
        max_payload_size: 4,
        max_attribute_size: 8,
    };
    let pipeline = device
        .create_ray_tracing_pipeline(&program, &RayTracingPipelineDesc::new(&groups, sizes))
        .expect("slang-rhi creates the ray tracing pipeline");
    let shaders = device
        .create_shader_table(&program, &ShaderTableDesc::new(&["rayGen"]))
        .expect("slang-rhi creates the shader table");
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table(&device))
            .expect("the table attaches");
        invalid(
            encoder.ray_tracing_pass(|pass| {
                pass.bind_pipeline(&pipeline, &shaders, |root| {
                    set_buffer(root, "subject", &one_value(&device, 1.0))
                })
            }),
            Operation::BindRayTracingPipeline,
            "Optional<",
        );
    });
    assert_eq!(messages.errors(), []);
}

/// A kernel that reads an integer texture that is bound, and a number through
/// a handle.
const BOUND_TEXTURE: &str = r#"
Texture2D<uint4> bound;
uniform DescriptorHandle<StructuredBuffer<float>> values;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { results[0] = values[1] + float(bound.Load(int3(0, 0, 0)).x); }
"#;

#[test]
fn a_pipeline_that_uses_the_heap_refuses_a_bound_integer_texture_of_another_format() {
    let Some((device, messages)) = bindless_device(
        "a_pipeline_that_uses_the_heap_refuses_a_bound_integer_texture_of_another_format",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let values = table
        .add_buffer(&shader_buffer(&device, &[0; 8]))
        .expect("the buffer joins the table");
    let texture = device
        .create_texture(
            &slang_rhi::TextureDesc::new(
                [1, 1],
                Format::Rgba8Uint,
                slang_rhi::TextureUsage::SHADER_RESOURCE,
            ),
            Some(&[1, 2, 3, 4]),
        )
        .expect("slang-rhi creates the texture");
    let kernel = pipeline(&device, "bound_texture", BOUND_TEXTURE);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        invalid(
            encoder.compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    set_handle(root, "values", &values)?;
                    let offset = root.offset_of("bound")?;
                    root.set_texture(offset, &texture)
                })
            }),
            Operation::SetTexture,
            "format",
        );
    });
    assert_eq!(messages.errors(), []);
}

/// A kernel that writes through the handle in a structure of the shader with the
/// name of a handle.
const NAMESAKE: &str = r#"
typealias Writable = DescriptorHandle<RWStructuredBuffer<float>>;
namespace Own
{
    struct Base { Writable held; };
    struct DescriptorHandle<T> : Base {};
}
#if UNIFORM
uniform Own.DescriptorHandle<StructuredBuffer<float>> subject;
#define SUBJECT subject
#else
StructuredBuffer<Own.DescriptorHandle<StructuredBuffer<float>>> subject;
#define SUBJECT subject[0]
#endif
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { SUBJECT.held[0] = 5.0; results[0] = SUBJECT.held[0]; }
"#;

#[test]
fn a_structure_with_the_name_of_a_handle_does_not_make_a_read_only_handle_writable() {
    let Some((device, messages)) = bindless_device(
        "a_structure_with_the_name_of_a_handle_does_not_make_a_read_only_handle_writable",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let usage =
        BufferUsage::SHADER_RESOURCE | BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE;
    let values = float_buffer_with(&device, &[42.0; 4], usage);
    let read_only = table
        .add_buffer(&values)
        .expect("the buffer joins the table");
    let subject = handle_buffer(&device, &[read_only]);
    let results = float_buffer(&device, &[-1.0]);
    for (uniform, operation) in [
        (0, Operation::SetBuffer),
        (1, Operation::SetDescriptorHandle),
    ] {
        let source = format!("#define UNIFORM {uniform}\n{NAMESAKE}");
        let kernel = pipeline(&device, &format!("namesake{uniform}"), &source);
        let mut encoder = queue(&device)
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        invalid(
            encoder.compute_pass(|pass| {
                pass.bind_pipeline(&kernel, |root| {
                    set_buffer(root, "results", &results)?;
                    if uniform == 1 {
                        set_handle(root, "subject", &read_only)
                    } else {
                        set_buffer(root, "subject", &subject)
                    }
                })?;
                pass.dispatch([1, 1, 1])
            }),
            operation,
            "read-write buffer",
        );
    }
    assert_eq!(read(&device, &values), [42.0; 4]);
    assert_eq!(messages.errors(), []);
}

/// A kernel that takes a number of a buffer for a handle, through a structure of
/// the shader with the name of a handle.
const NAMESAKE_OF_HANDLES: &str = r#"
typealias Handles = DescriptorHandle<StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>>>;
namespace Own
{
    struct Base { Handles held; };
    struct DescriptorHandle<T> : Base {};
}
StructuredBuffer<Own.DescriptorHandle<StructuredBuffer<float>>> subject;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { results[0] = subject[0].held[0][0]; }
"#;

#[test]
fn a_structure_with_the_name_of_a_handle_does_not_make_a_number_a_handle() {
    let Some((device, messages)) = bindless_device(
        "a_structure_with_the_name_of_a_handle_does_not_make_a_number_a_handle",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let numbers = shader_buffer(&device, &[0; 16]);
    let numbers = table
        .add_buffer(&numbers)
        .expect("the buffer joins the table");
    let subject = handle_buffer(&device, &[numbers]);
    let results = float_buffer(&device, &[-1.0]);
    let kernel = pipeline(&device, "numbers", NAMESAKE_OF_HANDLES);
    let mut encoder = queue(&device)
        .create_command_encoder()
        .expect("slang-rhi creates an encoder");
    encoder
        .attach_resource_table(&table)
        .expect("the table attaches");
    invalid(
        encoder.compute_pass(|pass| {
            pass.bind_pipeline(&kernel, |root| {
                set_buffer(root, "results", &results)?;
                set_buffer(root, "subject", &subject)
            })
        }),
        Operation::SetBuffer,
        "whose handles are not known",
    );
    assert_eq!(messages.errors(), []);
}

/// A kernel with an empty structure of the shader with the name of a handle.
const EMPTY_NAMESAKE: &str = r#"
namespace Own { struct DescriptorHandle<T> {}; }
struct Item { Own.DescriptorHandle<StructuredBuffer<float>> empty; float value; };
StructuredBuffer<Item> items;
uniform Item direct;
uniform DescriptorHandle<StructuredBuffer<float>> values;
RWStructuredBuffer<float> results;

[shader("compute")]
[numthreads(1, 1, 1)]
void main() { results[0] = items[1].value + direct.value + values[0]; }
"#;

#[test]
fn a_kernel_takes_plain_data_for_an_empty_structure_with_the_name_of_a_handle() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_takes_plain_data_for_an_empty_structure_with_the_name_of_a_handle",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let values = table
        .add_buffer(&shader_buffer(&device, &1.0_f32.to_le_bytes()))
        .expect("the buffer joins the table");
    let items = shader_buffer(&device, &[2.0_f32, 30.0].map(f32::to_le_bytes).concat());
    let results = float_buffer(&device, &[-1.0]);
    let kernel = pipeline(&device, "empty", EMPTY_NAMESAKE);
    submit(&queue(&device), |encoder| {
        encoder
            .attach_resource_table(&table)
            .expect("the table attaches");
        record_run(encoder, &kernel, [1, 1, 1], |root| {
            set_buffer(root, "items", &items)?;
            set_buffer(root, "results", &results)?;
            set_handle(root, "values", &values)?;
            let offset = root.offset_of("direct")?;
            root.set_data(offset, &400.0_f32.to_le_bytes())
        });
    });
    assert_eq!(read(&device, &results), [431.0]);
    assert_eq!(messages.errors(), []);
}
