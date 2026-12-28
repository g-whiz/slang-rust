//! The tests of the places at which code for the CPU keeps the values behind a
//! pointer.

use slang_rhi::{BufferDesc, BufferUsage, ErrorKind};

use super::cpu_device;
use crate::common::{link_entry, pipeline_entry, read_bytes, run};

/// Structures with a value whose bytes do not fill its alignment, and one whose do.
const TYPES: &str = "struct Tail { float x; uint8_t y; }; struct Wide { float* x; uint y; };
struct Mesh { float* vertices; uint count; uint padding; };
";

/// The bytes of memory that the kernel of
/// `cpu_code_keeps_values_behind_a_pointer_at_the_places_of_c` has for each type.
const ROOM: usize = 128;

#[test]
fn cpu_code_keeps_values_behind_a_pointer_at_the_places_of_c() {
    let rows = [
        ("bool", 2, 3),
        ("bool2", 3, 4),
        ("bool4", 5, 6),
        ("row_major bool2x3", 7, 8),
        ("half3", 8, 10),
        ("float2", 12, 16),
        ("float4", 20, 24),
        ("float4x4", 68, 72),
        ("double2", 24, 32),
        ("Tail", 12, 16),
        ("Tail[2]", 20, 24),
        ("Wide", 24, 32),
        ("Mesh", 24, 32),
        ("DescriptorHandle<Texture2D<float4>>", 16, 24),
        ("DescriptorHandle<SamplerState>", 16, 24),
        ("DescriptorHandle<ConstantBuffer<float4>>", 16, 24),
        ("DescriptorHandle<StructuredBuffer<float>>", 24, 32),
        ("DescriptorHandle<ByteAddressBuffer>", 24, 32),
        ("DescriptorHandle<Buffer<float>>", 24, 32),
        ("DescriptorHandle<AppendStructuredBuffer<float>>", 40, 48),
        ("DescriptorHandle<ConsumeStructuredBuffer<float>>", 40, 48),
    ];
    let (types, body): (String, String) = rows
        .iter()
        .enumerate()
        .map(|(index, (ty, ..))| {
            (
                format!("struct Row{index} {{ uint8_t before; {ty} value{index}; uint8_t behind; }};\n"),
                format!(
                    "{{ let row = (Row{index}*)(memory + {}); row[0].behind = 1; row[1].before = 2; }}\n",
                    index * ROOM
                ),
            )
        })
        .unzip();
    let source = format!(
        "{TYPES}{types}uniform uint8_t* memory;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid computeMain() {{\n{body}}}\n"
    );
    let (device, messages) = cpu_device();
    let pipeline = pipeline_entry(&device, "places", &source, "computeMain");
    let zeros = vec![0; rows.len() * ROOM];
    let size = u64::try_from(zeros.len()).expect("the size fits");
    let usage = BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE;
    let memory = device
        .create_buffer(&BufferDesc::new(size, usage), Some(&zeros))
        .expect("slang-rhi creates the buffer");
    run(&device, &pipeline, [1, 1, 1], |root| {
        let place = root.offset_of("memory")?;
        root.set_buffer_address(place, &memory, 0)
    });
    let written = read_bytes(&device, &memory);
    for ((ty, behind, stride), bytes) in rows.into_iter().zip(written.chunks(ROOM)) {
        let place = |value: u8| bytes.iter().position(|&byte| byte == value);
        assert_eq!((place(1), place(2)), (Some(behind), Some(stride)), "{ty}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_pointer_to_values_at_other_places_is_refused_on_the_cpu() {
    let (device, messages) = cpu_device();
    for (index, (fields, field)) in [
        ("bool a; bool b;", "b"),
        ("Wide wide; uint material;", "material"),
        ("Tail tail; uint8_t c;", "c"),
        (
            "float a; DescriptorHandle<Texture2D<float4>> texture;",
            "texture",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!(
            "{TYPES}struct Row {{ {fields} }}; uniform Row* rows;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid computeMain() {{}}\n"
        );
        let linked = link_entry(
            device.slang_session(),
            &format!("pointers{index}"),
            &source,
            "computeMain",
        );
        let program = device
            .create_shader_program(&linked)
            .expect("slang-rhi creates the shader program");
        let error = device
            .create_compute_pipeline(&program)
            .expect_err("a shader would read the field from another place");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        let text = error.to_string();
        let place = format!("the code for the CPU reads the field `{field}` of the element");
        assert!(text.contains(&place), "{text}");
    }
    assert_eq!(messages.errors(), []);
}
