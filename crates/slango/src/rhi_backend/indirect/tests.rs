use super::{Command, check, integer_components};
use crate::__private::{StructField, StructFieldType};
use crate::call::{Bound, Read, Subject};
use crate::marshal::{BufferElementType, Element};
use crate::{DispatchArguments, DrawArguments, DrawIndexedArguments};

fn bound<T: Element>() -> Bound<()> {
    of(T::STRIDE, T::element_type())
}

fn of(stride: usize, element: BufferElementType) -> Bound<()> {
    Bound {
        handle: (),
        stride,
        element,
        len: 2,
        size: 0,
        on_device: true,
        identity: 7,
    }
}

const fn field(name: &'static str, offset: usize, ty: &'static str) -> StructField {
    StructField {
        name,
        offset,
        ty: StructFieldType::Plain(ty),
    }
}

fn structure(stride: usize, fields: &'static [StructField]) -> Bound<()> {
    of(
        stride,
        BufferElementType::Structure {
            name: "Given",
            fields,
        },
    )
}

fn refusal(
    command: Command,
    bound: &Bound<()>,
    index: usize,
    uses: &[(Read<'_>, usize)],
) -> String {
    let error = check(Subject::Kernel("shade"), command, bound, index, uses)
        .expect_err("the argument buffer is refused");
    assert_eq!(error.kind(), crate::ErrorKind::InvalidArgument);
    error.to_string()
}

fn accepts(command: Command, bound: &Bound<()>) {
    let others = [(Read::Parameter("data"), 6), (Read::Index, 8)];
    check(Subject::Kernel("shade"), command, bound, 1, &others).expect("the buffer is accepted");
}

#[test]
fn each_argument_type_and_each_vector_of_integers_of_its_size_is_accepted() {
    accepts(Command::Dispatch, &bound::<DispatchArguments>());
    accepts(Command::Draw, &bound::<DrawArguments>());
    accepts(Command::DrawIndexed, &bound::<DrawIndexedArguments>());
    accepts(Command::Draw, &bound::<[u32; 4]>());
    accepts(Command::Draw, &bound::<[i32; 4]>());
}

#[test]
fn a_structure_of_integers_is_accepted_whatever_the_shape_of_its_fields() {
    accepts(
        Command::Dispatch,
        &structure(12, const { &[field("groups", 0, "uint3")] }),
    );
    accepts(
        Command::Draw,
        &structure(
            16,
            const { &[field("a", 0, "uint2[1]"), field("b", 8, "int[2]")] },
        ),
    );
    accepts(
        Command::DrawIndexed,
        &structure(
            20,
            const {
                &[
                    StructField {
                        name: "inner",
                        offset: 0,
                        ty: StructFieldType::Structure("Inner"),
                    },
                    field("inner.counts", 0, "uint3"),
                    field("base", 12, "int"),
                    field("first", 16, "uint"),
                ]
            },
        ),
    );
}

#[test]
fn an_element_of_another_size_is_refused() {
    assert_eq!(
        refusal(Command::Dispatch, &bound::<DrawArguments>(), 0, &[]),
        "cannot call a kernel: the argument buffer of the kernel `shade` has elements of 16 bytes, and the arguments of an indirect dispatch take 12 bytes"
    );
    assert!(refusal(Command::Draw, &bound::<u32>(), 0, &[]).contains("elements of 4 bytes"));
    assert!(refusal(Command::DrawIndexed, &bound::<[u32; 4]>(), 0, &[]).contains("take 20 bytes"));
}

#[test]
fn an_element_with_something_else_in_the_place_of_an_integer_is_refused() {
    const CASES: [(&[StructField], usize); 4] = [
        (&[field("a", 0, "uint2"), field("b", 8, "float")], 8),
        (&[field("a", 0, "uint"), field("b", 8, "uint")], 4),
        (&[field("a", 0, "uint2"), field("b", 8, "int16_t[2]")], 8),
        (&[field("a", 0, "float3")], 0),
    ];
    assert_eq!(
        refusal(Command::Draw, &bound::<[f32; 4]>(), 0, &[]),
        "cannot call a kernel: the argument buffer of the kernel `shade` has elements of the type `[f32; 4]` without a 32-bit integer at byte 0, and the arguments of an indirect draw are 4 such integers"
    );
    for (fields, offset) in CASES {
        let text = refusal(Command::Dispatch, &structure(12, fields), 0, &[]);
        assert!(
            text.contains(&format!(
                "the type `Given` without a 32-bit integer at byte {offset}"
            )),
            "{text}"
        );
    }
}

#[test]
fn a_buffer_of_another_device_and_an_index_past_the_end_are_refused() {
    let foreign = Bound {
        on_device: false,
        ..bound::<DispatchArguments>()
    };
    assert_eq!(
        refusal(Command::Dispatch, &foreign, 0, &[]),
        "cannot call a kernel: the argument buffer of the kernel `shade` belongs to another device"
    );
    let two = bound::<DispatchArguments>();
    assert_eq!(
        refusal(Command::Dispatch, &two, 2, &[]),
        "cannot call a kernel: the kernel `shade` reads its arguments from the element 2 of a buffer of 2 elements"
    );
}

#[test]
fn a_buffer_that_the_command_uses_in_another_way_is_refused_by_that_use() {
    let cases = [
        (
            Read::Parameter("data"),
            "the argument of the parameter `data`",
        ),
        (
            Read::Vertex("input.position"),
            "the vertex buffer of the attribute `input.position`",
        ),
        (Read::Index, "the index buffer"),
    ];
    for (other, text) in cases {
        let uses = [(Read::Parameter("other"), 6), (other, 7)];
        assert_eq!(
            refusal(Command::Draw, &bound::<DrawArguments>(), 0, &uses),
            format!(
                "cannot call a kernel: one buffer holds the arguments of an indirect draw and is {text} of the kernel `shade`, so use separate buffers"
            )
        );
    }
}

#[test]
fn only_integers_of_32_bits_with_their_vectors_and_arrays_have_components() {
    let cases = [
        ("uint", Some(1)),
        ("int", Some(1)),
        ("uint3", Some(3)),
        ("int4", Some(4)),
        ("uint[5]", Some(5)),
        ("uint2[2]", Some(4)),
        ("int[2][3]", Some(6)),
        ("float", None),
        ("bool", None),
        ("uint2x2", None),
        ("int16_t", None),
        ("uint64_t", None),
        ("uint8_t[4]", None),
        ("half2", None),
        ("uuint", None),
    ];
    for (name, components) in cases {
        assert_eq!(integer_components(name), components, "{name}");
    }
}
