use std::rc::Rc;

use super::super::{
    Address, Argument, Arguments, Attached, Heap, Parameters, Read, Source, Subject,
};
use super::{Arg, buffer, plain, plain_element, storage, uniform, value};
use crate::__private::HandleElement;
use crate::error::{ErrorKind, Result};
use crate::layout::{
    Access, Handle, HandleType, KernelLayout, Numbers, Resource, Scalar, Shape, UniformBlock, Usage,
};
use crate::resource_table::{BufferHandle, Contents, Structure, TextureHandle};

fn handle(path: &str, ty: HandleType) -> Handle {
    Handle {
        path: path.to_owned(),
        values_before: 0,
        ty,
        pointees: vec![plain_element(Scalar::Float32, 1)],
        numbers: Numbers::None,
    }
}

fn floats() -> HandleType {
    HandleType::Buffer {
        access: Access::ReadOnly,
        stride: 4,
        pointee: 0,
    }
}

/// A kernel with a read-only buffer, a read-write buffer, and two handles
/// among its global plain values, of which `extra` is one that no call sets
/// when `other` is given.
fn layout(uses_heap: bool, other: bool) -> KernelLayout {
    let mut handles = vec![
        handle("list", floats()),
        handle("image", HandleType::Texture),
    ];
    if other {
        handles.push(handle(
            "extra",
            HandleType::Other {
                name: "DescriptorHandle<Texture2D>[2]".to_owned(),
            },
        ));
    }
    let block = UniformBlock {
        size: 32,
        values: vec![plain("scale", 0, 4, Scalar::Float32, Shape::Scalar)],
        pointers: Vec::new(),
        handles,
    };
    let float = || plain_element(Scalar::Float32, 1);
    let mut input = storage("input", 0, 1, Usage::Used, 4, float());
    if let Resource::StorageBuffer { access, .. } = &mut input.resource {
        *access = Access::ReadOnly;
    }
    KernelLayout {
        bindings: vec![
            uniform("", 0, 0, Usage::Unused, block),
            input,
            storage("output", 0, 2, Usage::Used, 4, float()),
        ],
        name: "shade".to_owned(),
        thread_group_size: [1, 1, 1],
        immediates: None,
        structures: Vec::new(),
        uses_heap,
    }
}

fn contents(id: u64, buffers: &[(Access, &Rc<()>)]) -> Contents {
    Contents {
        id,
        buffers: buffers
            .iter()
            .map(|(access, identity)| (Rc::as_ptr(identity).addr(), *access))
            .collect(),
        ..Contents::default()
    }
}

fn plan(layout: &KernelLayout, arguments: &[(&str, Arg)], tables: &[&Contents]) -> Result<()> {
    let tables: Vec<Attached<'_>> = tables
        .iter()
        .map(|contents| Attached {
            contents,
            on_device: true,
        })
        .collect();
    super::super::plan(Subject::Kernel("shade"), layout, arguments, &tables).map(|_plan| ())
}

fn refused(layout: &KernelLayout, arguments: &[(&str, Arg)], tables: &[&Contents]) -> String {
    let error = plan(layout, arguments, tables).expect_err("the call is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    error.to_string()
}

fn bound(identity: &Rc<()>) -> Arg {
    match buffer::<f32>(1) {
        Argument::Buffer(mut bound) => {
            bound.identity = Rc::as_ptr(identity).addr();
            Argument::Buffer(bound)
        }
        other => other,
    }
}

fn complete() -> Vec<(&'static str, Arg)> {
    vec![("input", buffer::<f32>(1)), ("output", buffer::<f32>(1))]
}

#[test]
fn a_kernel_that_ignores_its_handles_needs_neither_a_table_nor_a_handle() {
    plan(&layout(false, true), &complete(), &[]).expect("nothing uses the handles");
}

/// The layout of [`layout`] with the plain values of its handles, in a block
/// that the code uses.
fn layout_with_plain_handles(uses_heap: bool) -> KernelLayout {
    let mut layout = layout(uses_heap, false);
    if let Resource::UniformBuffer(block) = &mut layout.bindings[0].resource {
        for (handle, offset) in block.handles.iter_mut().zip([8, 16]) {
            let shape = Shape::Vector { length: 2 };
            handle.numbers = Numbers::Plain(plain(&handle.path, offset, 8, Scalar::Uint32, shape));
        }
    }
    layout.bindings[0].usage = Usage::Used;
    layout
}

#[test]
fn a_handle_is_a_plain_value_only_in_code_that_does_not_read_the_heap() {
    let plain = layout_with_plain_handles(false);
    let mut arguments = complete();
    arguments.push(("scale", value(1.0_f32)));
    plan(&plain, &arguments, &[]).expect("no handle needs a value");
    arguments.push(("list", value([1_u32, 2])));
    arguments.push(("image", value([3_u32])));
    let text = refused(&plain, &arguments, &[]);
    assert!(text.contains("the parameter `image`"), "{text}");
    arguments.pop();
    arguments.push(("image", value([3_u32, 4])));
    let planned = super::super::plan(Subject::Kernel("shade"), &plain, &arguments, &[])
        .expect("the values of both handles are given");
    let mut bytes = 1.0_f32.to_le_bytes().to_vec();
    for number in [0_u32, 1, 2, 3, 4, 0, 0] {
        bytes.extend(number.to_le_bytes());
    }
    assert_eq!(planned.handles, []);
    assert!(
        planned
            .entries
            .iter()
            .any(|entry| matches!(&entry.source, Source::Uniform(block) if *block == bytes))
    );

    let table = contents(1, &[]);
    let text = refused(&layout_with_plain_handles(true), &arguments, &[&table]);
    assert!(text.contains("only the method `handle` sets"), "{text}");
}

#[test]
fn code_that_reads_the_heap_needs_a_table_and_every_handle() {
    let text = refused(&layout(true, false), &complete(), &[]);
    assert!(text.contains("has no resource table"), "{text}");
    let empty = contents(1, &[]);
    let text = refused(&layout(true, false), &complete(), &[&empty]);
    assert!(text.contains("the handle `list`"), "{text}");
}

#[test]
fn a_handle_that_no_call_sets_is_named_with_its_type() {
    let mut layout = layout(true, true);
    for binding in &mut layout.bindings {
        if let Resource::UniformBuffer(block) = &mut binding.resource {
            block.handles.retain(|handle| handle.path == "extra");
        }
    }
    let empty = contents(1, &[]);
    let text = refused(&layout, &complete(), &[&empty]);
    assert!(
        text.contains("`extra`") && text.contains("DescriptorHandle<Texture2D>[2]"),
        "{text}"
    );
}

/// A layout whose one handle, the array `extra` with a link-time length, no
/// call sets, in a block with the plain value `scale`.
fn layout_with_an_array(usage: Usage) -> KernelLayout {
    let mut layout = layout(false, true);
    layout.bindings[0].usage = usage;
    if let Resource::UniformBuffer(block) = &mut layout.bindings[0].resource {
        block.handles.retain(|handle| handle.path == "extra");
        for handle in &mut block.handles {
            handle.numbers = Numbers::Unsupported("an array of a link-time length".to_owned());
        }
    }
    layout
}

#[test]
fn an_array_of_handles_in_a_used_block_is_refused_with_the_reason() {
    let mut arguments = complete();
    plan(&layout_with_an_array(Usage::Unused), &arguments, &[])
        .expect("the code reads nothing of the block");
    arguments.push(("scale", value(1.0_f32)));
    let assert_refused = |layout: &KernelLayout, arguments: &[(&str, Arg)]| {
        let text = refused(layout, arguments, &[]);
        for part in ["`extra`", "is an array of a link-time length, which no"] {
            assert!(text.contains(part), "`{text}` lacks `{part}`");
        }
    };
    let mut layout = layout_with_an_array(Usage::Used);
    assert_refused(&layout, &arguments);
    assert_refused(&layout, &[("extra", value([[1_u32, 2]; 2]))]);

    if let Resource::UniformBuffer(block) = layout.bindings.remove(0).resource {
        layout.immediates = Some(block);
    }
    assert_refused(&layout, &arguments);
}

#[test]
fn a_handle_that_no_call_sets_at_the_path_of_an_argument_is_refused_with_both_remedies() {
    let mut layout = layout(true, true);
    for binding in &mut layout.bindings {
        if let Resource::UniformBuffer(block) = &mut binding.resource {
            block.handles.retain(|handle| handle.path == "extra");
            for handle in &mut block.handles {
                handle.path = "input".to_owned();
            }
        }
    }
    let text = refused(&layout, &complete(), &[&contents(1, &[])]);
    for part in [
        "the path `input`",
        "names the parameter that the argument sets",
        "a handle of the Slang type `DescriptorHandle<Texture2D>[2]`",
        "no call can set",
        "rename one of the two parameters",
        "put the handle into a structured buffer",
    ] {
        assert!(text.contains(part), "`{text}` lacks `{part}`");
    }
}

#[test]
fn a_handle_needs_the_declared_type_and_a_table() {
    let layout = layout(false, false);
    let bytes = [0; 8];
    for (path, given, part) in [
        (
            "list",
            Argument::Handle(BufferHandle::<u32>::from_bytes(bytes).into()),
            "BufferHandle<u32>",
        ),
        (
            "list",
            Argument::Handle(TextureHandle::from_bytes(bytes).into()),
            "TextureHandle",
        ),
        (
            "list",
            Argument::Handle(BufferHandle::<f32>::from_bytes(bytes).into()),
            "names no resource table",
        ),
        (
            "scale",
            Argument::Handle(TextureHandle::from_bytes(bytes).into()),
            "gives a descriptor handle for it",
        ),
        ("image", buffer::<f32>(1), "only the method `handle` sets"),
    ] {
        let mut arguments = complete();
        arguments.push((path, given));
        let text = refused(&layout, &arguments, &[]);
        assert!(text.contains(part), "`{text}` lacks `{part}`");
    }
}

#[test]
fn a_buffer_that_a_shader_writes_is_not_both_an_entry_and_bound() {
    let layout = layout(false, false);
    let shared = Rc::new(());
    for (path, entry, is_refused) in [
        ("input", Access::ReadOnly, false),
        ("input", Access::ReadWrite, true),
        ("output", Access::ReadOnly, true),
        ("output", Access::ReadWrite, true),
    ] {
        let table = contents(1, &[(entry, &shared)]);
        let arguments: Vec<(&str, Arg)> = complete()
            .into_iter()
            .map(|(given, argument)| {
                (
                    given,
                    if given == path {
                        bound(&shared)
                    } else {
                        argument
                    },
                )
            })
            .collect();
        if is_refused {
            let text = refused(&layout, &arguments, &[&table]);
            assert!(text.contains(&format!("`{path}`")), "{text}");
        } else {
            plan(&layout, &arguments, &[&table]).expect("both only read the buffer");
        }
    }
}

#[test]
fn an_unused_parameter_conflicts_with_no_entry() {
    let mut layout = layout(false, false);
    for binding in &mut layout.bindings {
        binding.usage = Usage::Unused;
    }
    let shared = Rc::new(());
    let table = contents(1, &[(Access::ReadWrite, &shared)]);
    plan(&layout, &[("output", bound(&shared))], &[&table]).expect("nothing uses the parameter");
}

#[test]
fn two_tables_hold_a_buffer_with_one_access() {
    let layout = layout(false, false);
    let shared = Rc::new(());
    let reading = contents(1, &[(Access::ReadOnly, &shared)]);
    let also_reading = contents(2, &[(Access::ReadOnly, &shared)]);
    let writing = contents(3, &[(Access::ReadWrite, &shared)]);
    plan(&layout, &complete(), &[&reading, &also_reading]).expect("both only read the buffer");
    let text = refused(&layout, &complete(), &[&reading, &writing]);
    assert!(text.contains("two resource tables"), "{text}");
}

#[test]
fn a_table_of_another_device_is_refused() {
    let table = contents(1, &[]);
    let tables = [Attached {
        contents: &table,
        on_device: false,
    }];
    let error = super::super::plan(
        Subject::Kernel("shade"),
        &layout(false, false),
        &complete(),
        &tables,
    )
    .expect_err("the call is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(error.to_string().contains("another device"), "{error}");
}

#[test]
fn a_draw_that_reads_the_heap_takes_no_table_with_an_acceleration_structure() {
    let table = Contents {
        structures: vec![Structure::default()],
        ..Contents::default()
    };
    let tables = [Attached {
        contents: &table,
        on_device: true,
    }];
    let subject = Subject::Pipeline {
        vertex: "vsMain",
        fragment: "fsMain",
    };
    let check = |uses| {
        super::super::check_tables(
            subject,
            Heap {
                uses,
                tables: &tables,
            },
        )
    };
    check(false).expect("the draw does not read the heap");
    let error = check(true).expect_err("the draw is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
}

#[test]
fn a_kernel_reaches_a_structure_in_a_table_only_on_a_device_with_ray_queries() {
    let structure = Contents {
        structures: vec![Structure::default()],
        ..Contents::default()
    };
    let empty = Contents::default();
    for uses in [false, true] {
        for contents in [&empty, &structure] {
            for ray_queries in [false, true] {
                let tables = [Attached {
                    contents,
                    on_device: true,
                }];
                let heap = Heap {
                    uses,
                    tables: &tables,
                };
                let holds_structure = !contents.structures.is_empty();
                let checked = super::super::check_ray_queries(
                    Subject::Kernel("shade"),
                    heap,
                    ray_queries,
                    "the adapter",
                );
                let expected = if uses && holds_structure && !ray_queries {
                    Err(ErrorKind::Unsupported)
                } else {
                    Ok(())
                };
                assert_eq!(
                    checked.map_err(|error| error.kind()),
                    expected,
                    "uses {uses}, structure {holds_structure}, ray queries {ray_queries}"
                );
            }
        }
    }
}

#[test]
fn a_buffer_that_is_an_entry_gives_no_address() {
    let layout = layout(false, false);
    let shared = Rc::new(());
    let other = Rc::new(());
    let check = |entry: Access, addressed: &Rc<()>| {
        let table = contents(1, &[(entry, &shared)]);
        let tables = [Attached {
            contents: &table,
            on_device: true,
        }];
        let parameters = Parameters {
            subject: Subject::Kernel("shade"),
            bindings: &layout.bindings,
            immediates: None,
            heap: Heap {
                uses: false,
                tables: &tables,
            },
        };
        let Argument::Buffer(buffer) = bound(addressed) else {
            panic!("a buffer");
        };
        let arguments: [(&str, Arg); 1] = [("data", Argument::Address(buffer))];
        let addresses = [Address {
            binding: None,
            argument: 0,
        }];
        super::super::check_entries(parameters, &arguments, &[], &addresses, &[])
    };
    for entry in [Access::ReadOnly, Access::ReadWrite] {
        let error = check(entry, &shared).expect_err("one buffer has two uses");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        let text = error.to_string();
        assert!(
            text.contains("gives its address to the pointer `data`"),
            "{text}"
        );
        check(entry, &other).expect("another buffer gives its address");
    }
}

#[test]
fn an_entry_that_shaders_write_is_no_vertex_or_index_buffer() {
    let layout = layout(false, false);
    let shared = Rc::new(());
    let identity = Rc::as_ptr(&shared).addr();
    let arguments: &Arguments<&str, (), (), (), (), ()> = &[];
    let check = |entry: Access, reads: &[(Read<'_>, usize)]| {
        let table = contents(1, &[(entry, &shared)]);
        let tables = [Attached {
            contents: &table,
            on_device: true,
        }];
        let parameters = Parameters {
            subject: Subject::Kernel("shade"),
            bindings: &layout.bindings,
            immediates: None,
            heap: Heap {
                uses: false,
                tables: &tables,
            },
        };
        super::super::check_entries(parameters, arguments, &[], &[], reads)
            .map_err(|error| error.kind())
    };
    for read in [Read::Vertex("input.position"), Read::Index] {
        let reads = [(read, identity)];
        assert_eq!(check(Access::ReadOnly, &reads), Ok(()));
        assert_eq!(
            check(Access::ReadWrite, &reads),
            Err(ErrorKind::InvalidArgument)
        );
    }
}
