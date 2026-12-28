//! The checks of resources in the elements of a buffer, which the CPU and CUDA
//! device types would take as addresses from the contents of the buffer.

use slang_compiler::{Component, SpecializationArg};
use slang_rhi::{Buffer, Device, ErrorKind, Operation, ShaderObject};

use crate::common::{float_buffer, link_entry, set_buffer};

/// A kernel that reads and writes through a resource in the element of a buffer,
/// which on the CPU is the address and the length of any memory of the program.
const ELEMENTS: &str = r#"
struct S { RWStructuredBuffer<float> b; };
StructuredBuffer<S> s;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain() { s[0].b[1] = s[0].b[0] + s[0].b[2] + 38.0; }
"#;

/// Checks that `device` creates no pipeline of a kernel that follows a resource
/// in the element of a buffer, so that no program can bind numbers there.
pub(crate) fn check_refused(device: &Device) {
    let linked = link_entry(device.slang_session(), "elements", ELEMENTS, "computeMain");
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let error = device
        .create_compute_pipeline(&program)
        .expect_err("the shader would follow an address in the contents of a buffer");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(error.operation(), Operation::CreateComputePipeline);
    let text = error.to_string();
    for part in [
        "the parameter `s`",
        "the element type `S`",
        "a resource of the type `RWStructuredBuffer<float",
        "in the field `b`",
    ] {
        assert!(text.contains(part), "{text}");
    }
}

/// A kernel whose parameter is an interface, which `R` implements with a buffer
/// whose elements hold a resource.
const INTERFACE: &str = r#"
interface I { float f(); }
struct S { StructuredBuffer<float> b; };
struct R : I { StructuredBuffer<S> s; float f() { return s[0].b[0]; } };
ParameterBlock<I> block;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain() { values[0] = block.f(); }
"#;

/// A call that sets the parameter `block` of [`INTERFACE`], or none.
type Attempt = fn(&mut ShaderObject<'_>, &Buffer) -> slang_rhi::Result<()>;

/// The ways to set the value of the interface, each with the call that fails and a
/// part of its error.
const INTERFACE_ATTEMPTS: [(Attempt, Operation, &str); 5] = [
    (
        |_, _| Ok(()),
        Operation::BindComputePipeline,
        "the parameter `block` is not set",
    ),
    (
        |root, _| root.set_data(root.offset_of("block")?, &[0; 8]),
        Operation::SetData,
        "the bytes cover the resource at the offset 0",
    ),
    (
        |root, values| set_buffer(&mut root.object(root.offset_of("block")?)?, "s", values),
        Operation::FindOffset,
        "the object has no parameter `s`",
    ),
    (
        |root, _| {
            let block = root.offset_of("block")?;
            root.object(block)?.set_data(block, &[0; 8])
        },
        Operation::SetData,
        "the bytes cover the resource at the offset 0",
    ),
    (
        |root, values| {
            let block = root.offset_of("block")?;
            root.object(block)?.set_buffer(block, values)
        },
        Operation::SetBuffer,
        "does not take a buffer",
    ),
];

/// Checks that no bind of a pipeline on `device` succeeds when the program gives
/// an interface a type that leads to resources in a buffer, because no call sets
/// the value of an interface.
pub(crate) fn check_interface(device: &Device) {
    let session = device.slang_session();
    let module = session
        .load_module_from_source("interface", "interface.slang", INTERFACE)
        .expect("the source compiles")
        .into_value();
    let entry = module
        .entry_point("computeMain")
        .expect("the entry point exists");
    let target = session.target_index(0).expect("the session has a target");
    let layout = module
        .layout(target)
        .expect("Slang reflects the module")
        .into_value();
    let implementation = layout
        .find_type_by_name("R")
        .expect("Slang looks the type up")
        .expect("the type exists");
    let linked = session
        .compose(&[Component::Module(&module), Component::EntryPoint(&entry)])
        .expect("the parts compose")
        .into_value()
        .specialize(&[SpecializationArg::Type(implementation)])
        .expect("the program takes the type")
        .into_value()
        .link()
        .expect("the program links")
        .into_value();
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let pipeline = device
        .create_compute_pipeline(&program)
        .expect("slang-rhi creates the compute pipeline");
    let values = float_buffer(device, &[0.0]);
    let queue = device.queue().expect("the device has a queue");
    for (attempt, operation, reason) in INTERFACE_ATTEMPTS {
        let mut encoder = queue
            .create_command_encoder()
            .expect("slang-rhi creates an encoder");
        let error = encoder
            .compute_pass(|pass| {
                pass.bind_pipeline(&pipeline, |root| {
                    set_buffer(root, "values", &values)?;
                    attempt(root, &values)
                })
            })
            .expect_err(reason);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert!(error.to_string().contains(reason), "{error}");
    }
}
