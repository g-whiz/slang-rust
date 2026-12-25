use std::rc::Rc;

use super::super::{Address, Argument, Arguments, Attached, Heap, Parameters, Read, Subject};
use super::{Arg, buffer, plain, plain_element, storage, uniform};
use crate::__private::HandleElement;
use crate::acceleration::ReadUpdates;
use crate::error::{ErrorKind, Result};
use crate::layout::{
    Access, ElementType, Handle, HandleType, KernelLayout, Resource, Scalar, Shape, UniformBlock,
    Usage,
};
use crate::resource_table::{BufferHandle, Contents, TextureHandle};

fn handle(path: &str, ty: HandleType) -> Handle {
    Handle {
        path: path.to_owned(),
        ty,
    }
}

fn floats() -> HandleType {
    HandleType::Buffer {
        access: Access::ReadOnly,
        stride: 4,
        element: Box::new(ElementType::Plain {
            scalar: Scalar::Float32,
            components: 1,
        }),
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
            .map(|(access, identity)| (*access, Rc::clone(identity)))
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
        structures: vec![ReadUpdates::default()],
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
fn an_entry_that_shaders_write_is_no_vertex_index_or_addressed_buffer() {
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
        let addresses: &[Address] = &[];
        super::super::check_entries(parameters, arguments, &[], addresses, reads)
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
