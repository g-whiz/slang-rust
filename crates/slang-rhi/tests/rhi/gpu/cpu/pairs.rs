//! The tests of buffers whose elements hold a pair of a value and its
//! differential, which can hide an address in the memory of the process.

use slang_rhi::{BufferDesc, BufferUsage, ErrorKind};

use super::cpu_device;
use crate::common::{float_buffer, link_entry, pipeline_entry, read, run, set_buffer};

/// The kernels that would read a number through a buffer in a pair in `x`.
const KERNELS: [(&str, &str); 2] = [
    ("StructuredBuffer<DifferentialPair<D>> x;", "x[0].p.s[1]"),
    (
        "struct Box<T> { T value; }; StructuredBuffer<Box<DifferentialPair<D>>> x;",
        "x[0].value.p.s[1]",
    ),
];

/// Returns a kernel with the parameters of `declaration` that writes `number`.
fn source(declaration: &str, number: &str) -> String {
    format!(
        "struct D : IDifferentiable {{ float a; no_diff StructuredBuffer<float> s; }};\n{declaration}\nRWStructuredBuffer<float> values;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid computeMain() {{ values[0] = {number}; }}\n"
    )
}

#[test]
fn a_pair_in_the_element_of_a_buffer_is_refused_on_the_cpu() {
    let (device, messages) = cpu_device();
    for (index, (declaration, number)) in KERNELS.into_iter().enumerate() {
        let linked = link_entry(
            device.slang_session(),
            &format!("pairs{index}"),
            &source(declaration, number),
            "computeMain",
        );
        let program = device
            .create_shader_program(&linked)
            .expect("slang-rhi creates the shader program");
        let error = device
            .create_compute_pipeline(&program)
            .expect_err("the shader would follow an address in the contents of a buffer");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        let text = error.to_string();
        assert!(text.contains("the parameter `x`"), "{text}");
        assert!(text.contains("DifferentialPair<D>"), "{text}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn separate_fields_for_a_value_and_its_differential_make_a_pair_on_the_cpu() {
    let (device, messages) = cpu_device();
    let pipeline = pipeline_entry(
        &device,
        "apart",
        &source(
            "struct V : IDifferentiable { float a; float b; };
struct Apart { V value; V.Differential differential; };
StructuredBuffer<Apart> x;
[Differentiable] float product(V v) { return v.a * v.b; }",
            "fwd_diff(product)(diffPair(x[0].value, x[0].differential)).d",
        ),
        "computeMain",
    );
    let numbers: Vec<u8> = [2.0_f32, 3.0, 5.0, 7.0]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let desc = BufferDesc::new(16, BufferUsage::SHADER_RESOURCE).with_element_size(16);
    let buffer = device
        .create_buffer(&desc, Some(&numbers))
        .expect("slang-rhi creates the buffer");
    let values = float_buffer(&device, &[0.0]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "x", &buffer)?;
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [29.0]);
    assert_eq!(messages.errors(), []);
}
