//! The tests of programs with a type that another module or an argument of the
//! program gives.

use slang_compiler::{Component, LinkedProgram, Session, SpecializationArg};
use slang_rhi::{ComputePipeline, Device};

use super::{handle_buffer, one_value, queue, set_handle, table};
use crate::common::{bindless_device, float_buffer, read, record_run, set_buffer, submit};

const SHARED: &str = r"
module shared;
public typealias H = DescriptorHandle<StructuredBuffer<float>>;
public interface I { float get(); }
public struct Pair<T> { public float first; public T second; }
public struct Number : I { public float x; public float get() { return x; } }
public struct Pointer : I { public H h; public float get() { return h[0]; } }
";

const NUMBER: &str = "export struct E : I = Number;";
const POINTER: &str = "export struct E : I = Pointer;";
const OPEN: &str = "extern struct E : I;";

/// A program whose kernel writes `value`, an expression of the parameter that
/// `declaration` declares, where the module `other` defines what `declaration`
/// leaves open, or `argument` names the type for its type parameter.
struct Case<'c> {
    declaration: &'c str,
    value: &'c str,
    other: &'c str,
    argument: Option<&'c str>,
}

impl Case<'_> {
    /// Links the program under names that end in `name`. With `heap`, the kernel
    /// adds the value that it reads through the handle `extra`.
    fn link(&self, session: &Session, name: &str, heap: bool) -> LinkedProgram {
        let load = |name: &str, source: &str| {
            session
                .load_module_from_source(name, format!("{name}.slang"), source)
                .unwrap_or_else(|error| panic!("{source}: {error}"))
                .into_value()
        };
        let shared = load("shared", SHARED);
        let other = load(
            &format!("other_{name}"),
            &format!("import shared;\n{}", self.other),
        );
        let (extra, added) = if heap {
            ("uniform H extra;", " + extra[0]")
        } else {
            ("", "")
        };
        let kernel = load(
            &format!("kernel_{name}"),
            &format!(
                "import shared;\n{}\n{extra}\nRWStructuredBuffer<float> results;\n\
                 [shader(\"compute\")]\n[numthreads(1, 1, 1)]\n\
                 void main() {{ results[0] = {}{added}; }}\n",
                self.declaration, self.value
            ),
        );
        let entry = kernel.entry_point("main").expect("the entry point exists");
        let program = session
            .compose(&[
                Component::Module(&shared),
                Component::Module(&other),
                Component::Module(&kernel),
                Component::EntryPoint(&entry),
            ])
            .expect("the parts compose")
            .into_value();
        let Some(argument) = self.argument else {
            return program.link().expect("the program links").into_value();
        };
        let target = session.target_index(0).expect("the session has a target");
        let layout = program.layout(target).expect("a layout").into_value();
        let ty = layout
            .find_type_by_name(argument)
            .expect("Slang looks the type up")
            .expect("the type exists");
        program
            .specialize(&[SpecializationArg::Type(ty)])
            .expect("the program takes the type")
            .into_value()
            .link()
            .expect("the program links")
            .into_value()
    }

    fn pipeline(&self, device: &Device, name: &str, heap: bool) -> ComputePipeline {
        let linked = self.link(device.slang_session(), name, heap);
        let program = device
            .create_shader_program(&linked)
            .expect("slang-rhi creates the shader program");
        device
            .create_compute_pipeline(&program)
            .expect("slang-rhi creates the compute pipeline")
    }
}

const fn linked<'c>(declaration: &'c str, value: &'c str, other: &'c str) -> Case<'c> {
    Case {
        declaration,
        value,
        other,
        argument: None,
    }
}

#[test]
fn a_kernel_reads_buffers_of_a_type_that_another_module_or_an_argument_gives() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_reads_buffers_of_a_type_that_another_module_or_an_argument_gives",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let extra = table
        .add_buffer(&one_value(&device, 100.0))
        .expect("the buffer joins the table");
    let numbers = float_buffer(&device, &[3.0, 5.0]);
    let of = |declaration: &str| format!("{OPEN} {declaration} subject;");
    let [read_only, read_write, pair] = [
        "StructuredBuffer<E>",
        "RWStructuredBuffer<E>",
        "StructuredBuffer<Pair<E>>",
    ]
    .map(of);
    let cases = [
        (linked(&read_only, "subject[1].get()", NUMBER), 5.0),
        (linked(&read_write, "subject[1].get()", NUMBER), 5.0),
        (linked(&pair, "subject[0].second.get()", NUMBER), 5.0),
        (
            linked(
                "extern struct E : I = Number; StructuredBuffer<E> subject;",
                "subject[1].get()",
                "",
            ),
            5.0,
        ),
        (
            Case {
                declaration: "type_param T : I; StructuredBuffer<T> subject;",
                value: "subject[1].get()",
                other: "",
                argument: Some("Number"),
            },
            5.0,
        ),
    ];
    for (index, (case, expected)) in cases.iter().enumerate() {
        for heap in [false, true] {
            let kernel = case.pipeline(&device, &format!("{index}_{heap}"), heap);
            let results = float_buffer(&device, &[-1.0]);
            submit(&queue(&device), |encoder| {
                encoder
                    .attach_resource_table(&table)
                    .expect("the table attaches");
                record_run(encoder, &kernel, [1, 1, 1], |root| {
                    set_buffer(root, "subject", &numbers)?;
                    if heap {
                        set_handle(root, "extra", &extra)?;
                    }
                    set_buffer(root, "results", &results)
                });
            });
            let expected = if heap { expected + 100.0 } else { *expected };
            assert_eq!(
                read(&device, &results),
                [expected],
                "{}, {heap}",
                case.declaration
            );
        }
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_kernel_reads_through_the_handles_in_a_type_that_another_module_or_an_argument_gives() {
    let Some((device, messages)) = bindless_device(
        "a_kernel_reads_through_the_handles_in_a_type_that_another_module_or_an_argument_gives",
        &[],
    ) else {
        return;
    };
    let mut table = table(&device);
    let [first, second] = [3.0, 5.0].map(|value| {
        table
            .add_buffer(&one_value(&device, value))
            .expect("the buffer joins the table")
    });
    let handles = handle_buffer(&device, &[first, second]);
    let numbers = float_buffer(&device, &[3.0, 5.0]);
    let open = format!("{OPEN} StructuredBuffer<E> subject;");
    let cases = [
        linked(&open, "subject[1].get()", POINTER),
        Case {
            declaration: "type_param T : I; StructuredBuffer<T> subject;",
            value: "subject[1].get()",
            other: "",
            argument: Some("Pointer"),
        },
    ];
    for (index, case) in cases.iter().enumerate() {
        let kernel = case.pipeline(&device, &index.to_string(), false);
        let results = float_buffer(&device, &[-1.0]);
        submit(&queue(&device), |encoder| {
            encoder
                .attach_resource_table(&table)
                .expect("the table attaches");
            let refused = encoder
                .compute_pass(|pass| {
                    pass.bind_pipeline(&kernel, |root| {
                        set_buffer(root, "results", &results)?;
                        set_buffer(root, "subject", &numbers)
                    })
                })
                .expect_err("the buffer holds no handles");
            assert!(
                refused.to_string().contains("whose handles are not known"),
                "{refused}"
            );
            record_run(encoder, &kernel, [1, 1, 1], |root| {
                set_buffer(root, "subject", &handles)?;
                set_buffer(root, "results", &results)
            });
        });
        assert_eq!(read(&device, &results), [5.0], "{}", case.declaration);
    }
    assert_eq!(messages.errors(), []);
}
