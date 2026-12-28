//! The tests of buffers and parameters that hold a string of the host, which is
//! an address in the memory of the process.

use slang_rhi::ErrorKind;

use super::cpu_device;
use crate::common::link_entry;

/// The parameters that hold a value whose size reflection does not show, with a
/// number after it.
const PARAMETERS: [&str; 4] = [
    "uniform NativeString x; uniform float after;",
    "uniform DifferentialPair<float> x; uniform float after;",
    "uniform CoopVec<float, 4> x; uniform float after;",
    "struct Held { NativeString s; float after; }; ConstantBuffer<Held> x; uniform float after;",
];

/// The kernels that read the length of a string behind an address in `x`.
const KERNELS: [(&str, &str); 4] = [
    ("StructuredBuffer<NativeString> x;", "x[0].length"),
    (
        "struct Box<T> { T value; }; StructuredBuffer<Box<NativeString>> x;",
        "x[0].value.length",
    ),
    (
        "struct In { NativeString s; }; struct Out { In inner; }; StructuredBuffer<Out> x;",
        "x[0].inner.s.length",
    ),
    (
        "StructuredBuffer<Conditional<NativeString, true>> x;",
        "x[0].get().value.length",
    ),
];

#[test]
fn a_string_in_the_element_of_a_buffer_is_refused_on_the_cpu() {
    let (device, messages) = cpu_device();
    for (index, (declaration, length)) in KERNELS.into_iter().enumerate() {
        let linked = link_entry(
            device.slang_session(),
            &format!("strings{index}"),
            &format!(
                "{declaration}\nRWStructuredBuffer<float> values;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid computeMain() {{ values[0] = {length}; }}\n"
            ),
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
        assert!(text.contains("Slang does not describe"), "{text}");
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_parameter_that_hides_its_contents_is_refused_on_the_cpu() {
    let (device, messages) = cpu_device();
    for (index, declaration) in PARAMETERS.into_iter().enumerate() {
        let linked = link_entry(
            device.slang_session(),
            &format!("hidden{index}"),
            &format!(
                "{declaration}\nRWStructuredBuffer<float> values;\n[shader(\"compute\")]\n[numthreads(1, 1, 1)]\nvoid computeMain() {{ values[0] = after; }}\n"
            ),
            "computeMain",
        );
        let program = device
            .create_shader_program(&linked)
            .expect("slang-rhi creates the shader program");
        let error = device
            .create_compute_pipeline(&program)
            .expect_err("the shader would read the number after it from another place");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        let text = error.to_string();
        assert!(text.contains("the parameter `x"), "{text}");
        assert!(text.contains("which Slang does not describe"), "{text}");
        assert!(!text.contains("memory"), "{text}");
    }
    assert_eq!(messages.errors(), []);
}
