//! The tests of buffers whose elements hold a cooperative vector, whose size
//! reflection does not show.

use slang_rhi::{BufferDesc, BufferUsage, ErrorKind};

use super::cpu_device;
use crate::common::{float_buffer, link_entry, pipeline_entry, read, run, set_buffer};

/// Returns a kernel with the parameters of `declaration` and the body `body`.
fn source(declaration: &str, body: &str) -> String {
    format!(
        "{declaration}\nRWStructuredBuffer<float> values;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid computeMain() {{ {body} }}\n"
    )
}

#[test]
fn a_cooperative_vector_in_the_element_of_a_buffer_is_refused_on_the_cpu() {
    let (device, messages) = cpu_device();
    for (index, (declaration, number)) in [
        (
            "struct E { CoopVec<float, 2> v; float* p; uint2 b; }; StructuredBuffer<E> x;",
            "x[0].p[0]",
        ),
        (
            "struct E { CoopVec<float, 4> v; uint4 a; }; StructuredBuffer<E> x;",
            "x[1].a.x",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let linked = link_entry(
            device.slang_session(),
            &format!("vectors{index}"),
            &source(declaration, &format!("values[0] = {number};")),
            "computeMain",
        );
        let program = device
            .create_shader_program(&linked)
            .expect("slang-rhi creates the shader program");
        let error = device
            .create_compute_pipeline(&program)
            .expect_err("the shader would read the fields from other places");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        let text = error.to_string();
        assert!(text.contains("the parameter `x`"), "{text}");
        assert!(text.contains("CoopVec<float, "), "{text}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_array_in_the_element_of_a_buffer_fills_a_cooperative_vector_on_the_cpu() {
    let (device, messages) = cpu_device();
    let pipeline = pipeline_entry(
        &device,
        "filled",
        &source(
            "struct E { float v[4]; float after; }; StructuredBuffer<E> x;",
            "CoopVec<float, 4> v; for (int i = 0; i < 4; i++) v[i] = x[1].v[i]; let sum = v + v; values[0] = sum[0]; values[1] = sum[3]; values[2] = x[1].after;",
        ),
        "computeMain",
    );
    let numbers: Vec<u8> = (1_u8..=10)
        .flat_map(|number| f32::from(number).to_le_bytes())
        .collect();
    let desc = BufferDesc::new(40, BufferUsage::SHADER_RESOURCE).with_element_size(20);
    let buffer = device
        .create_buffer(&desc, Some(&numbers))
        .expect("slang-rhi creates the buffer");
    let values = float_buffer(&device, &[0.0; 3]);
    run(&device, &pipeline, [1, 1, 1], |root| {
        set_buffer(root, "x", &buffer)?;
        set_buffer(root, "values", &values)
    });
    assert_eq!(read(&device, &values), [12.0, 18.0, 10.0]);
    assert_eq!(messages.errors(), []);
}
