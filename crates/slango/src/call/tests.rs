mod heap;

use std::error::Error as _;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{
    Address, Argument, Arguments, Bound, BoundMatrix, BoundSampler, BoundTexture, BoundTlas, Entry,
    Plan, Source, Subject, check_storage_sizes, check_workgroups, insert, workgroup_counts,
};
use crate::__private::{StructElement, StructField, StructFieldType};
use crate::acceleration::{Needs, ReadUpdates, Updates};
use crate::cooperative::CooperativeVectorMatrixLayout;
use crate::error::{ErrorKind, Result};
use crate::layout::{
    Access, Binding, ElementType, Field, FieldType, KernelLayout, PlainValue, Pointer, Resource,
    Scalar, Shape, Structure, UniformBlock, Usage,
};
use crate::marshal::{BufferElementType, Element, Value, marshal};
use crate::texture::{
    SamplerFacts, TexelKind, TextureFacts, TextureFormat, TextureShape, TextureType,
};

fn plan<N: AsRef<str>, B, V, S, A, M>(
    layout: &KernelLayout,
    arguments: &Arguments<N, B, V, S, A, M>,
) -> Result<Plan> {
    super::plan(Subject::Kernel(&layout.name), layout, arguments, &[])
}

fn plain(path: &str, offset: u64, size: u64, scalar: Scalar, shape: Shape) -> PlainValue {
    PlainValue {
        path: path.to_owned(),
        offset,
        size,
        scalar,
        scalar_size: 4,
        shape,
    }
}

fn storage(
    path: &str,
    set: u32,
    index: u32,
    usage: Usage,
    stride: u64,
    element: ElementType,
) -> Binding {
    Binding {
        path: path.to_owned(),
        set,
        index,
        usage,
        resource: Resource::StorageBuffer {
            pointees: Vec::new(),
            access: Access::ReadWrite,
            stride,
            element,
        },
    }
}

fn plain_element(scalar: Scalar, components: u32) -> ElementType {
    ElementType::Plain { scalar, components }
}

fn uniform(path: &str, set: u32, index: u32, usage: Usage, block: UniformBlock) -> Binding {
    Binding {
        path: path.to_owned(),
        set,
        index,
        usage,
        resource: Resource::UniformBuffer(block),
    }
}

/// The layout of the kernel `scale` of the crate documentation, with an
/// unused buffer at set 0, binding 2, a float4 buffer in a parameter block
/// at set 2, and an `int` immediate.
fn layout() -> KernelLayout {
    KernelLayout {
        uses_heap: false,
        name: "scale".to_owned(),
        thread_group_size: [64, 1, 1],
        bindings: vec![
            uniform(
                "",
                0,
                0,
                Usage::Used,
                UniformBlock {
                    size: 16,
                    values: vec![
                        plain("factor", 0, 4, Scalar::Float32, Shape::Scalar),
                        plain("count", 4, 4, Scalar::Uint32, Shape::Scalar),
                    ],
                    pointers: Vec::new(),
                    handles: Vec::new(),
                },
            ),
            storage(
                "data",
                0,
                1,
                Usage::Used,
                4,
                plain_element(Scalar::Float32, 1),
            ),
            storage(
                "spare",
                0,
                2,
                Usage::Unused,
                4,
                plain_element(Scalar::Float32, 1),
            ),
            storage(
                "extra.points",
                2,
                0,
                Usage::Used,
                16,
                plain_element(Scalar::Float32, 4),
            ),
        ],
        immediates: Some(UniformBlock {
            size: 16,
            values: vec![plain("offset", 0, 4, Scalar::Int32, Shape::Scalar)],
            pointers: Vec::new(),
            handles: Vec::new(),
        }),
        structures: Vec::new(),
    }
}

type Arg = Argument<(), (), (), (), ()>;

fn value<V: Value>(value: V) -> Arg {
    Argument::Value(marshal(&value))
}

/// Returns an identity that no other buffer of the tests has.
fn fresh_identity() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn buffer<T: Element>(len: usize) -> Arg {
    buffer_with_identity::<T>(len, fresh_identity())
}

fn buffer_with_identity<T: Element>(len: usize, identity: usize) -> Arg {
    Argument::Buffer(bound::<T>(len, identity))
}

fn bound<T: Element>(len: usize, identity: usize) -> Bound<()> {
    Bound {
        handle: (),
        stride: T::STRIDE,
        element: T::element_type(),
        len,
        size: u64::try_from(T::STRIDE * len).expect("the size fits"),
        on_device: true,
        identity,
    }
}

fn complete() -> Vec<(&'static str, Arg)> {
    vec![
        ("factor", value(2.0_f32)),
        ("count", value(4_u32)),
        ("data", buffer::<f32>(4)),
        ("extra.points", buffer::<[f32; 4]>(2)),
        ("offset", value(-3_i32)),
    ]
}

fn le(scalars: &[[u8; 4]]) -> Vec<u8> {
    let mut bytes: Vec<u8> = scalars.iter().flatten().copied().collect();
    bytes.resize(16, 0);
    bytes
}

#[test]
fn a_complete_call_binds_each_used_binding_and_fills_its_blocks() {
    let plan = plan(&layout(), &complete()).expect("the arguments match");
    assert_eq!(
        plan,
        Plan {
            handles: Vec::new(),
            uses_heap: false,
            entries: vec![
                Entry {
                    binding: 0,
                    source: Source::Uniform(le(&[2.0_f32.to_le_bytes(), 4_u32.to_le_bytes()])),
                },
                Entry {
                    binding: 1,
                    source: Source::Argument(2),
                },
                Entry {
                    binding: 3,
                    source: Source::Argument(3),
                },
            ],
            immediates: le(&[(-3_i32).to_le_bytes()]),
            addresses: Vec::new()
        }
    );
}

fn rejected(arguments: &[(&str, Arg)]) -> (ErrorKind, String) {
    let error = plan(&layout(), arguments).expect_err("the call is rejected");
    (error.kind(), error.to_string())
}

fn replaced(path: &str, argument: &Arg) -> Vec<(&'static str, Arg)> {
    complete()
        .into_iter()
        .map(|(given, old)| {
            if given == path {
                (given, argument.clone())
            } else {
                (given, old)
            }
        })
        .collect()
}

fn without(path: &str) -> Vec<(&'static str, Arg)> {
    complete()
        .into_iter()
        .filter(|(given, _)| *given != path)
        .collect()
}

#[test]
fn a_later_argument_for_a_path_replaces_the_earlier_one_whatever_its_kind() {
    let mut arguments = Vec::new();
    insert(&mut arguments, "factor", value(1.0_f32));
    insert(&mut arguments, "data", buffer_with_identity::<f32>(4, 7));
    insert(&mut arguments, "factor", value(2.0_f32));
    assert_eq!(
        arguments,
        vec![
            ("factor", value(2.0_f32)),
            ("data", buffer_with_identity::<f32>(4, 7))
        ]
    );
    insert(&mut arguments, "data", value(3_u32));
    insert(
        &mut arguments,
        "factor",
        buffer_with_identity::<[f32; 4]>(2, 8),
    );
    assert_eq!(
        arguments,
        vec![
            ("factor", buffer_with_identity::<[f32; 4]>(2, 8)),
            ("data", value(3_u32))
        ]
    );
}

#[test]
fn an_unknown_path_is_an_invalid_argument() {
    let mut arguments = complete();
    arguments.push(("fator", value(1.0_f32)));
    assert_eq!(
        rejected(&arguments),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the kernel `scale` has no parameter at the path `fator`, and its parameters are `factor`, `count`, `data`, `spare`, `extra.points`, `offset`"
                .to_owned()
        )
    );
}

#[test]
fn the_path_of_a_structure_or_an_array_names_a_part_that_can_be_set() {
    let layout = KernelLayout {
        immediates: Some(UniformBlock {
            size: 32,
            values: vec![
                plain("offset", 12, 4, Scalar::Int32, Shape::Scalar),
                plain("light.colour", 0, 4, Scalar::Float32, Shape::Scalar),
                plain("spots[0].colour", 16, 4, Scalar::Float32, Shape::Scalar),
            ],
            pointers: Vec::new(),
            handles: Vec::new(),
        }),
        ..layout()
    };
    for (path, text) in [
        (
            "light",
            "`light` of the kernel `scale` is a structure, so set its fields, such as `light.colour`",
        ),
        (
            "spots",
            "`spots` of the kernel `scale` is an array, so set its elements, such as `spots[0].colour`",
        ),
    ] {
        let mut arguments = complete();
        arguments.push((path, value(1.0_f32)));
        let error = plan(&layout, &arguments).expect_err("the path names no parameter");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.to_string(), format!("cannot call a kernel: {text}"));
    }
}

#[test]
fn the_path_of_a_constant_buffer_itself_is_an_unknown_path() {
    let mut arguments = complete();
    arguments.push(("", value(1.0_f32)));
    assert_eq!(rejected(&arguments).0, ErrorKind::InvalidArgument);
}

#[test]
fn a_missing_plain_value_is_an_invalid_argument() {
    assert_eq!(
        rejected(&without("count")),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the parameter `count` of the kernel `scale` is not set"
                .to_owned()
        )
    );
}

#[test]
fn a_missing_immediate_is_an_invalid_argument() {
    assert_eq!(
        rejected(&without("offset")).1,
        "cannot call a kernel: the parameter `offset` of the kernel `scale` is not set"
    );
}

#[test]
fn a_missing_buffer_is_an_invalid_argument() {
    assert_eq!(
        rejected(&without("extra.points")),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: no buffer is bound to the parameter `extra.points` of the kernel `scale`"
                .to_owned()
        )
    );
}

#[test]
fn an_unused_buffer_may_be_omitted_and_a_given_one_is_checked_and_ignored() {
    let plan_without = plan(&layout(), &complete()).expect("the unused buffer may be omitted");
    let mut arguments = complete();
    arguments.push(("spare", buffer::<f32>(1)));
    let plan_with = plan(&layout(), &arguments).expect("the unused buffer is accepted");
    assert_eq!(plan_with, plan_without);
    let mut arguments = complete();
    arguments.push(("spare", buffer::<[f32; 4]>(1)));
    assert_eq!(rejected(&arguments).0, ErrorKind::InvalidArgument);
}

#[test]
fn the_plain_values_of_an_unused_uniform_buffer_may_be_omitted() {
    let mut layout = layout();
    if let Some(binding) = layout.bindings.first_mut() {
        binding.usage = Usage::Unused;
    }
    let arguments: Vec<_> = complete()
        .into_iter()
        .filter(|(path, _)| *path != "factor" && *path != "count")
        .collect();
    let plan = plan(&layout, &arguments).expect("the unused values may be omitted");
    assert_eq!(
        plan.entries
            .iter()
            .map(|entry| entry.binding)
            .collect::<Vec<_>>(),
        [1, 3],
        "the plan binds only `data` and `extra.points`"
    );
}

#[test]
fn a_value_of_another_type_is_an_invalid_argument_with_the_mismatch_as_its_source() {
    let error =
        plan(&layout(), &replaced("factor", &value(2_u32))).expect_err("a uint for a float");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the kernel `scale` cannot take the value of the parameter `factor`"
    );
    assert_eq!(
        error.source().map(ToString::to_string).as_deref(),
        Some(
            "cannot set a plain value: the parameter `factor` has the Slang type `float`, and the value has the Rust type `u32`"
        )
    );
}

#[test]
fn a_value_for_a_buffer_is_an_invalid_argument() {
    assert_eq!(
        rejected(&replaced("data", &value(1.0_f32))),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the parameter `data` of the kernel `scale` is a buffer, and the call sets a value for it"
                .to_owned()
        )
    );
}

#[test]
fn a_buffer_for_a_value_is_an_invalid_argument() {
    assert_eq!(
        rejected(&replaced("offset", &buffer::<f32>(1))),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the parameter `offset` of the kernel `scale` is a plain value, and the call binds a buffer to it"
                .to_owned()
        )
    );
}

#[test]
fn a_buffer_of_another_stride_is_an_invalid_argument() {
    assert_eq!(
        rejected(&replaced("extra.points", &buffer::<f32>(8))),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the parameter `extra.points` of the kernel `scale` has elements of 16 bytes, and the bound buffer has elements of 4 bytes"
                .to_owned()
        )
    );
}

#[test]
fn a_buffer_of_another_scalar_type_is_an_invalid_argument_with_both_types() {
    assert_eq!(
        rejected(&replaced("data", &buffer::<u32>(4))),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the parameter `data` of the kernel `scale` has elements of the Slang type `float`, and the bound buffer has elements of the Rust type `u32`"
                .to_owned()
        )
    );
    assert_eq!(
        rejected(&replaced("extra.points", &buffer::<[i32; 4]>(2))),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the parameter `extra.points` of the kernel `scale` has elements of the Slang type `float4`, and the bound buffer has elements of the Rust type `[i32; 4]`"
                .to_owned()
        )
    );
}

#[test]
fn a_buffer_of_another_stride_is_reported_by_its_stride_before_its_element_type() {
    assert!(
        rejected(&replaced("extra.points", &buffer::<u32>(8)))
            .1
            .contains("has elements of 16 bytes, and the bound buffer has elements of 4 bytes")
    );
}

#[derive(Clone, Copy)]
struct Pair;

impl StructElement for Pair {
    const SLANG_NAME: &'static str = "Pair";
    const STRIDE: usize = 8;
    const FIELDS: &'static [StructField] = &[
        StructField {
            name: "weight",
            offset: 0,
            ty: StructFieldType::Plain("float"),
        },
        StructField {
            name: "id",
            offset: 4,
            ty: StructFieldType::Plain("float"),
        },
    ];

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&[0; 8]);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        (bytes.len() == Self::STRIDE).then_some(Self)
    }
}

#[test]
fn a_buffer_of_a_struct_element_of_another_stride_than_the_structure_is_an_invalid_argument() {
    let mut layout = layout();
    if let Some(Resource::StorageBuffer {
        stride, element, ..
    }) = layout
        .bindings
        .iter_mut()
        .find(|binding| binding.path == "extra.points")
        .map(|binding| &mut binding.resource)
    {
        *stride = 32;
        *element = ElementType::Structure(Structure {
            name: "Particle".to_owned(),
            size: 32,
            fields: Vec::new(),
        });
    }
    let mut arguments = complete();
    insert(&mut arguments, "extra.points", buffer::<Pair>(4));
    let error = plan(&layout, &arguments).expect_err("the call is rejected");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the parameter `extra.points` of the kernel `scale` has elements of 32 bytes, and the bound buffer has elements of 8 bytes"
    );
}

/// The layout of the kernel with the structure `Pair` of 8 bytes as the
/// element of `extra.points`, with its fields `weight` and `id` at the given
/// offsets.
fn pair_layout(weight: u64, id: u64) -> KernelLayout {
    let mut layout = layout();
    let field = |name: &str, offset| Field {
        name: name.to_owned(),
        offset,
        ty: FieldType::Plain {
            scalar: Scalar::Float32,
            shape: Shape::Scalar,
        },
    };
    if let Some(Resource::StorageBuffer {
        stride, element, ..
    }) = layout
        .bindings
        .iter_mut()
        .find(|binding| binding.path == "extra.points")
        .map(|binding| &mut binding.resource)
    {
        *stride = 8;
        *element = ElementType::Structure(Structure {
            name: "Pair".to_owned(),
            size: 8,
            fields: vec![field("weight", weight), field("id", id)],
        });
    }
    layout
}

#[test]
fn a_buffer_of_a_struct_element_with_its_fields_at_the_reflected_offsets_binds() {
    let mut arguments = complete();
    insert(&mut arguments, "extra.points", buffer::<Pair>(4));
    assert!(plan(&pair_layout(0, 4), &arguments).is_ok());
}

#[test]
fn a_buffer_of_a_struct_element_of_the_same_stride_with_a_field_elsewhere_is_an_invalid_argument() {
    let mut arguments = complete();
    insert(&mut arguments, "extra.points", buffer::<Pair>(4));
    let error = plan(&pair_layout(4, 0), &arguments).expect_err("the call is rejected");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the parameter `extra.points` of the kernel `scale` has elements of the structure `Pair` with the field `weight` at byte 4, and the bound buffer has elements of the Rust struct `Pair` with that field at byte 0"
    );
}

#[test]
fn a_composite_element_takes_any_buffer_of_its_stride() {
    let mut layout = layout();
    if let Some(Resource::StorageBuffer { element, .. }) = layout
        .bindings
        .iter_mut()
        .find(|binding| binding.path == "extra.points")
        .map(|binding| &mut binding.resource)
    {
        *element = ElementType::Composite;
    }
    for points in [
        buffer::<[f32; 4]>(2),
        buffer::<[i32; 4]>(2),
        buffer::<[u32; 4]>(2),
    ] {
        let mut arguments = complete();
        insert(&mut arguments, "extra.points", points);
        assert!(plan(&layout, &arguments).is_ok());
    }
    let mut arguments = complete();
    insert(&mut arguments, "extra.points", buffer::<f32>(8));
    assert_eq!(
        plan(&layout, &arguments).map_err(|error| error.kind()),
        Err(ErrorKind::InvalidArgument)
    );
}

#[test]
fn an_empty_buffer_is_an_invalid_argument() {
    assert_eq!(
        rejected(&replaced("data", &buffer::<f32>(0))),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the buffer bound to the parameter `data` of the kernel `scale` is empty"
                .to_owned()
        )
    );
}

#[test]
fn a_buffer_of_another_device_is_an_invalid_argument() {
    let other = Argument::Buffer(Bound {
        handle: (),
        stride: 4,
        element: BufferElementType::Plain(marshal(&0.0_f32).ty),
        len: 4,
        size: 16,
        on_device: false,
        identity: fresh_identity(),
    });
    assert_eq!(
        rejected(&replaced("data", &other)),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the buffer bound to the parameter `data` of the kernel `scale` belongs to another device"
                .to_owned()
        )
    );
}

#[test]
fn the_first_argument_in_order_that_fails_is_reported() {
    let mut arguments = vec![("unknown", value(1.0_f32))];
    arguments.extend(replaced("factor", &value(1_u32)));
    assert!(rejected(&arguments).1.contains("`unknown`"));
}

#[test]
fn a_bound_buffer_over_the_storage_size_of_the_device_is_refused() {
    let layout = layout();
    let subject = Subject::Kernel(&layout.name);
    let arguments = replaced("data", &buffer::<f32>(100));
    let plan = plan(&layout, &arguments).expect("the arguments fit");
    check_storage_sizes(subject, &plan, &arguments, 400).expect("the device binds 400 bytes");
    let error = check_storage_sizes(subject, &plan, &arguments, 399)
        .expect_err("the buffer is one byte too large");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the buffer for the parameter `data` of the kernel `scale` has 400 bytes, and the device can bind at most 399 bytes"
    );
}

#[test]
fn a_kernel_without_parameters_has_no_groups_and_no_immediates() {
    let layout = KernelLayout {
        uses_heap: false,
        name: "empty".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: Vec::new(),
        immediates: None,
        structures: Vec::new(),
    };
    assert_eq!(
        plan::<&str, (), (), (), (), ()>(&layout, &[]).expect("nothing to give"),
        Plan {
            handles: Vec::new(),
            uses_heap: false,
            entries: Vec::new(),
            immediates: Vec::new(),
            addresses: Vec::new()
        }
    );
}

#[test]
fn workgroup_counts_round_each_axis_up() {
    assert_eq!(workgroup_counts([4, 1, 1], [64, 1, 1]), Some([1, 1, 1]));
    assert_eq!(workgroup_counts([64, 1, 1], [64, 1, 1]), Some([1, 1, 1]));
    assert_eq!(workgroup_counts([65, 9, 3], [64, 4, 2]), Some([2, 3, 2]));
    assert_eq!(workgroup_counts([0, 5, 0], [8, 4, 2]), Some([0, 2, 0]));
}

#[test]
fn workgroup_counts_of_the_largest_element_counts_do_not_overflow() {
    assert_eq!(
        workgroup_counts([u32::MAX; 3], [64, 1, 2]),
        Some([u32::MAX / 64 + 1, u32::MAX, u32::MAX / 2 + 1])
    );
}

#[test]
fn workgroup_counts_of_a_group_size_of_zero_are_none() {
    assert_eq!(workgroup_counts([4, 1, 1], [64, 0, 1]), None);
}

#[test]
fn workgroups_up_to_the_limit_pass() -> Result<()> {
    check_workgroups(Subject::Kernel("scale"), [65_535, 1, 0], [65_535; 3])
}

#[test]
fn workgroups_over_the_limit_are_an_invalid_argument() {
    let error = check_workgroups(Subject::Kernel("scale"), [1, 65_536, 1], [65_535; 3])
        .expect_err("over the limit");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the dispatch of the kernel `scale` needs 65536 thread groups along the y axis, and the device allows 65535"
    );
}

fn resource(path: &str, index: u32, usage: Usage, resource: Resource) -> Binding {
    Binding {
        path: path.to_owned(),
        set: 0,
        index,
        usage,
        resource,
    }
}

/// The layout of a kernel `sample` that reads the texture `image` through the
/// sampler `nearest` into the buffer `output`, with an unused texture and
/// sampler after them.
fn textured() -> KernelLayout {
    KernelLayout {
        uses_heap: false,
        name: "sample".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: vec![
            resource("image", 0, Usage::Used, Resource::FLOAT_TEXTURE),
            resource("nearest", 1, Usage::Used, Resource::PLAIN_SAMPLER),
            storage(
                "output",
                0,
                2,
                Usage::Used,
                16,
                plain_element(Scalar::Float32, 4),
            ),
            resource("spare", 3, Usage::Unused, Resource::FLOAT_TEXTURE),
            resource("spareSampler", 4, Usage::Unused, Resource::PLAIN_SAMPLER),
        ],
        immediates: None,
        structures: Vec::new(),
    }
}

fn texture(format: TextureFormat) -> Arg {
    Argument::Texture(BoundTexture {
        handle: (),
        facts: TextureFacts {
            format,
            ..TextureFacts::PLAIN
        },
        on_device: true,
    })
}

fn sampler() -> Arg {
    Argument::Sampler(BoundSampler {
        handle: (),
        facts: SamplerFacts::NEAREST,
        on_device: true,
    })
}

fn textured_call() -> Vec<(&'static str, Arg)> {
    vec![
        ("output", buffer::<[f32; 4]>(4)),
        ("nearest", sampler()),
        ("image", texture(TextureFormat::Rgba8Unorm)),
    ]
}

fn textured_rejected(arguments: &[(&str, Arg)]) -> (ErrorKind, String) {
    let error = plan(&textured(), arguments).expect_err("the call is rejected");
    (error.kind(), error.to_string())
}

fn textured_replaced(path: &str, argument: &Arg) -> Vec<(&'static str, Arg)> {
    textured_call()
        .into_iter()
        .map(|(given, old)| {
            if given == path {
                (given, argument.clone())
            } else {
                (given, old)
            }
        })
        .collect()
}

#[test]
fn a_texture_and_a_sampler_are_bound_from_their_arguments() {
    let plan = plan(&textured(), &textured_call()).expect("the arguments match");
    assert_eq!(
        plan,
        Plan {
            handles: Vec::new(),
            uses_heap: false,
            entries: vec![
                Entry {
                    binding: 0,
                    source: Source::Argument(2),
                },
                Entry {
                    binding: 1,
                    source: Source::Argument(1),
                },
                Entry {
                    binding: 2,
                    source: Source::Argument(0),
                },
            ],
            immediates: Vec::new(),
            addresses: Vec::new()
        }
    );
}

#[test]
fn every_format_of_floating_point_numbers_can_be_bound_to_a_texture_of_float() {
    for format in [
        TextureFormat::Rgba8Unorm,
        TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8Unorm,
        TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Rgba32Float,
        TextureFormat::R11G11B10Float,
        TextureFormat::Depth32Float,
    ] {
        plan(&textured(), &textured_replaced("image", &texture(format)))
            .unwrap_or_else(|error| panic!("{format:?} is rejected: {error}"));
    }
}

#[test]
fn an_unused_texture_and_sampler_may_be_omitted_and_given_ones_are_checked_and_ignored() {
    let plan_without = plan(&textured(), &textured_call()).expect("the unused ones may be omitted");
    let mut arguments = textured_call();
    arguments.push(("spare", texture(TextureFormat::Bgra8Unorm)));
    arguments.push(("spareSampler", sampler()));
    assert_eq!(
        plan(&textured(), &arguments).expect("the unused ones are accepted"),
        plan_without
    );
    let mut arguments = textured_call();
    arguments.push(("spare", texture(TextureFormat::R32Uint)));
    assert_eq!(textured_rejected(&arguments).0, ErrorKind::InvalidArgument);
}

#[test]
fn a_missing_texture_is_an_invalid_argument() {
    let arguments: Vec<_> = textured_call()
        .into_iter()
        .filter(|(path, _)| *path != "image")
        .collect();
    assert_eq!(
        textured_rejected(&arguments),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: no texture is bound to the parameter `image` of the kernel `sample`"
                .to_owned()
        )
    );
}

#[test]
fn a_missing_sampler_is_an_invalid_argument() {
    let arguments: Vec<_> = textured_call()
        .into_iter()
        .filter(|(path, _)| *path != "nearest")
        .collect();
    assert_eq!(
        textured_rejected(&arguments),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: no sampler is bound to the parameter `nearest` of the kernel `sample`"
                .to_owned()
        )
    );
}

#[test]
fn an_argument_of_another_kind_than_its_parameter_is_an_invalid_argument() {
    let cases = [
        (
            "image",
            sampler(),
            "is a texture, and the call binds a sampler to it",
        ),
        (
            "image",
            buffer::<[f32; 4]>(1),
            "is a texture, and the call binds a buffer to it",
        ),
        (
            "image",
            value(1.0_f32),
            "is a texture, and the call sets a value for it",
        ),
        (
            "nearest",
            texture(TextureFormat::Rgba8Unorm),
            "is a sampler, and the call binds a texture to it",
        ),
        (
            "nearest",
            buffer::<[f32; 4]>(1),
            "is a sampler, and the call binds a buffer to it",
        ),
        (
            "nearest",
            value(1_u32),
            "is a sampler, and the call sets a value for it",
        ),
        (
            "output",
            texture(TextureFormat::Rgba8Unorm),
            "is a buffer, and the call binds a texture to it",
        ),
        (
            "output",
            sampler(),
            "is a buffer, and the call binds a sampler to it",
        ),
    ];
    for (path, argument, text) in cases {
        assert_eq!(
            textured_rejected(&textured_replaced(path, &argument)),
            (
                ErrorKind::InvalidArgument,
                format!(
                    "cannot call a kernel: the parameter `{path}` of the kernel `sample` {text}"
                )
            )
        );
    }
    for (argument, text) in [
        (texture(TextureFormat::Rgba8Unorm), "binds a texture to it"),
        (sampler(), "binds a sampler to it"),
    ] {
        assert_eq!(
            rejected(&replaced("count", &argument)).1,
            format!(
                "cannot call a kernel: the parameter `count` of the kernel `scale` is a plain value, and the call {text}"
            )
        );
    }
}

#[test]
fn a_texture_or_sampler_of_another_device_is_an_invalid_argument() {
    let other_texture = Argument::Texture(BoundTexture {
        handle: (),
        facts: TextureFacts {
            format: TextureFormat::Rgba8Unorm,
            ..TextureFacts::PLAIN
        },
        on_device: false,
    });
    assert_eq!(
        textured_rejected(&textured_replaced("image", &other_texture)),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the texture bound to the parameter `image` of the kernel `sample` belongs to another device"
                .to_owned()
        )
    );
    let other_sampler = Argument::Sampler(BoundSampler {
        handle: (),
        facts: SamplerFacts::NEAREST,
        on_device: false,
    });
    assert_eq!(
        textured_rejected(&textured_replaced("nearest", &other_sampler)),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the sampler bound to the parameter `nearest` of the kernel `sample` belongs to another device"
                .to_owned()
        )
    );
}

#[test]
fn a_texture_of_integers_for_a_parameter_of_float_is_an_invalid_argument() {
    assert_eq!(
        textured_rejected(&textured_replaced(
            "image",
            &texture(TextureFormat::R32Uint)
        )),
        (
            ErrorKind::InvalidArgument,
            "cannot call a kernel: the parameter `image` of the kernel `sample` has elements of the scalar type `float`, and a shader reads the format R32Uint of the bound texture as `uint`"
                .to_owned()
        )
    );
}

/// The layout of a kernel `shade` that reads two textures through two samplers,
/// one of which compares, and writes a third.
fn shading() -> KernelLayout {
    let written = Resource::Texture(TextureType {
        shape: TextureShape::D2,
        kind: TexelKind::Float,
        access: Access::ReadWrite,
    });
    KernelLayout {
        name: "shade".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: vec![
            resource("albedo", 0, Usage::Used, Resource::FLOAT_TEXTURE),
            resource("shadow", 1, Usage::Used, Resource::FLOAT_TEXTURE),
            resource("smooth", 2, Usage::Used, Resource::PLAIN_SAMPLER),
            resource(
                "nearer",
                3,
                Usage::Used,
                Resource::Sampler { compares: true },
            ),
            resource("target", 4, Usage::Used, written),
        ],
        immediates: None,
        structures: Vec::new(),
        uses_heap: false,
    }
}

fn shading_call(albedo: TextureFacts, shadow: TextureFacts) -> Vec<(&'static str, Arg)> {
    let texture = |facts| {
        Argument::Texture(BoundTexture {
            handle: (),
            facts,
            on_device: true,
        })
    };
    let sampler = |compares| {
        Argument::Sampler(BoundSampler {
            handle: (),
            facts: SamplerFacts {
                linear: true,
                compares,
            },
            on_device: true,
        })
    };
    let target = TextureFacts {
        first_level: 1,
        identity: 3,
        ..TextureFacts::PLAIN
    };
    vec![
        ("albedo", texture(albedo)),
        ("shadow", texture(shadow)),
        ("smooth", sampler(false)),
        ("nearer", sampler(true)),
        ("target", texture(target)),
    ]
}

#[test]
fn a_call_refuses_a_shared_level_and_a_sampler_without_a_texture_and_accepts_a_mixed_one() {
    let colour = TextureFacts {
        identity: 2,
        ..TextureFacts::PLAIN
    };
    let depth = TextureFacts {
        format: TextureFormat::Depth32Float,
        ..TextureFacts::PLAIN
    };
    plan(&shading(), &shading_call(colour, depth)).expect("a shadow map beside a colour texture");
    let shared = TextureFacts {
        levels: 3,
        identity: 3,
        ..TextureFacts::PLAIN
    };
    for (albedo, shadow, texts) in [
        (
            shared,
            depth,
            ["the mip level 1 of one texture", "`albedo`", "`target`"],
        ),
        (colour, colour, ["compares depths", "`nearer`", "`albedo`"]),
    ] {
        let error = plan(&shading(), &shading_call(albedo, shadow)).expect_err("refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        for text in texts {
            assert!(error.to_string().contains(text), "{error}");
        }
    }
}

#[test]
fn a_texture_without_texture_binding_is_an_invalid_argument() {
    let unsampleable = Argument::Texture(BoundTexture {
        handle: (),
        facts: TextureFacts {
            sampleable: false,
            ..TextureFacts::PLAIN
        },
        on_device: true,
    });
    assert_eq!(
        textured_rejected(&textured_replaced("image", &unsampleable)),
        (
            ErrorKind::InvalidArgument,
            format!(
                "cannot call a kernel: the texture bound to the parameter `image` of the kernel `sample` lacks the usage {}, which a kernel needs to sample it",
                crate::backend::SAMPLE_USAGE
            )
        )
    );
}

#[test]
fn a_value_that_its_reflected_layout_cannot_hold_is_an_unsupported_parameter() {
    let mut layout = layout();
    let Some(Resource::UniformBuffer(block)) = layout
        .bindings
        .first_mut()
        .map(|binding| &mut binding.resource)
    else {
        panic!("the first binding of the layout is its uniform buffer");
    };
    let Some(factor) = block.values.first_mut() else {
        panic!("the uniform buffer holds `factor` first");
    };
    factor.size = 2;
    let error = plan(&layout, &complete()).expect_err("a float in 2 bytes");
    assert_eq!(error.kind(), ErrorKind::UnsupportedParameter);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the kernel `scale` cannot take the value of the parameter `factor`"
    );
    assert_eq!(
        error.source().map(ToString::to_string).as_deref(),
        Some(
            "cannot set a plain value: the reflected layout of the parameter `factor` places a scalar outside its 2 bytes"
        )
    );
}

/// The layout of a kernel `copy` that reads `input` and `mirror` and writes
/// `output`, all buffers of `float`.
fn copy_layout() -> KernelLayout {
    let buffer = |path: &str, index: u32, access: Access| Binding {
        path: path.to_owned(),
        set: 0,
        index,
        usage: Usage::Used,
        resource: Resource::StorageBuffer {
            pointees: Vec::new(),
            access,
            stride: 4,
            element: plain_element(Scalar::Float32, 1),
        },
    };
    KernelLayout {
        uses_heap: false,
        name: "copy".to_owned(),
        thread_group_size: [64, 1, 1],
        bindings: vec![
            buffer("input", 0, Access::ReadOnly),
            buffer("output", 1, Access::ReadWrite),
            buffer("mirror", 2, Access::ReadOnly),
        ],
        immediates: None,
        structures: Vec::new(),
    }
}

#[test]
fn one_buffer_bound_read_only_and_read_write_is_an_invalid_argument_that_names_both() {
    let shared = fresh_identity();
    let arguments = [
        ("output", buffer_with_identity::<f32>(4, shared)),
        ("mirror", buffer::<f32>(4)),
        ("input", buffer_with_identity::<f32>(4, shared)),
    ];
    let error = plan(&copy_layout(), &arguments).expect_err("one buffer cannot be both");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: one buffer is bound to the read-only parameter `input` and to the read-write parameter `output` of the kernel `copy`, and a buffer cannot be both read only and written in one call, so bind separate buffers"
    );
}

#[test]
fn one_buffer_bound_to_two_read_only_parameters_is_valid() {
    let shared = fresh_identity();
    let arguments = [
        ("input", buffer_with_identity::<f32>(4, shared)),
        ("mirror", buffer_with_identity::<f32>(4, shared)),
        ("output", buffer::<f32>(4)),
    ];
    plan(&copy_layout(), &arguments).expect("two read-only bindings of one buffer are valid");
}

#[test]
fn a_buffer_of_an_unused_parameter_is_not_compared_with_the_read_write_parameters() {
    let unused = |path: &str, index: u32, access: Access| Binding {
        path: path.to_owned(),
        set: 0,
        index,
        usage: Usage::Unused,
        resource: Resource::StorageBuffer {
            pointees: Vec::new(),
            access,
            stride: 4,
            element: plain_element(Scalar::Float32, 1),
        },
    };
    let mut layout = copy_layout();
    layout.bindings.push(unused("notUsed", 3, Access::ReadOnly));
    layout
        .bindings
        .push(unused("notWritten", 4, Access::ReadWrite));
    let read = fresh_identity();
    let written = fresh_identity();
    let arguments = [
        ("input", buffer::<f32>(4)),
        ("mirror", buffer_with_identity::<f32>(4, read)),
        ("output", buffer_with_identity::<f32>(4, written)),
        ("notUsed", buffer_with_identity::<f32>(4, written)),
        ("notWritten", buffer_with_identity::<f32>(4, read)),
    ];
    plan(&layout, &arguments).expect("an unused parameter binds nothing");
}

#[test]
fn a_missing_argument_is_reported_before_a_shared_buffer() {
    let shared = fresh_identity();
    let arguments = [
        ("input", buffer_with_identity::<f32>(4, shared)),
        ("output", buffer_with_identity::<f32>(4, shared)),
    ];
    let error = plan(&copy_layout(), &arguments).expect_err("`mirror` is missing");
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: no buffer is bound to the parameter `mirror` of the kernel `copy`"
    );
}

/// The layout of a kernel `query` that traces the acceleration structure
/// `scene` into the buffer `hits`, with an unused acceleration structure
/// after them.
fn queried() -> KernelLayout {
    KernelLayout {
        uses_heap: false,
        name: "query".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: vec![
            resource("scene", 0, Usage::Used, Resource::AccelerationStructure),
            storage(
                "hits",
                0,
                1,
                Usage::Used,
                4,
                plain_element(Scalar::Float32, 1),
            ),
            resource("spare", 2, Usage::Unused, Resource::AccelerationStructure),
        ],
        immediates: None,
        structures: Vec::new(),
    }
}

fn tlas(on_device: bool) -> Arg {
    Argument::Tlas(BoundTlas {
        handle: (),
        updates: ReadUpdates::default(),
        needs: Needs::default(),
        on_device,
    })
}

fn queried_rejected(arguments: &[(&str, Arg)]) -> String {
    let error = plan(&queried(), arguments).expect_err("the call is rejected");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error.to_string()
}

#[test]
fn an_acceleration_structure_is_bound_from_its_argument() {
    let arguments = [("hits", buffer::<f32>(1)), ("scene", tlas(true))];
    assert_eq!(
        plan(&queried(), &arguments).expect("the arguments match"),
        Plan {
            handles: Vec::new(),
            uses_heap: false,
            entries: vec![
                Entry {
                    binding: 0,
                    source: Source::Argument(1),
                },
                Entry {
                    binding: 1,
                    source: Source::Argument(0),
                },
            ],
            immediates: Vec::new(),
            addresses: Vec::new()
        }
    );
}

#[test]
fn a_missing_acceleration_structure_is_an_invalid_argument() {
    assert_eq!(
        queried_rejected(&[("hits", buffer::<f32>(1))]),
        "cannot call a kernel: no acceleration structure is bound to the parameter `scene` of the kernel `query`"
    );
}

#[test]
fn an_unused_acceleration_structure_may_be_omitted_and_a_given_one_is_checked() {
    let arguments = [
        ("hits", buffer::<f32>(1)),
        ("scene", tlas(true)),
        ("spare", tlas(false)),
    ];
    assert_eq!(
        queried_rejected(&arguments),
        "cannot call a kernel: the acceleration structure bound to the parameter `spare` of the kernel `query` belongs to another device"
    );
}

#[test]
fn an_acceleration_structure_of_another_device_is_an_invalid_argument() {
    assert_eq!(
        queried_rejected(&[("hits", buffer::<f32>(1)), ("scene", tlas(false))]),
        "cannot call a kernel: the acceleration structure bound to the parameter `scene` of the kernel `query` belongs to another device"
    );
}

#[test]
fn an_acceleration_structure_that_goes_stale_after_it_was_bound_is_an_invalid_argument() {
    let blas = Updates::default();
    let read = ReadUpdates::default();
    read.read([&blas]);
    let arguments = [
        ("hits", buffer::<f32>(1)),
        (
            "scene",
            Argument::Tlas(BoundTlas {
                handle: (),
                updates: read.clone(),
                needs: Needs::default(),
                on_device: true,
            }),
        ),
    ];
    plan(&queried(), &arguments).expect("the structure is up to date");
    blas.add();
    assert_eq!(
        queried_rejected(&arguments),
        "cannot call a kernel: the acceleration structure bound to the parameter `scene` of the kernel `query` is stale, because a bottom-level structure that its instances name was updated after its last build or update, so update it with `Tlas::update` or build it again before the dispatch"
    );
    read.read([&blas]);
    plan(&queried(), &arguments).expect("the structure has read the update");
}

#[test]
fn an_acceleration_structure_and_another_argument_do_not_take_each_others_parameters() {
    let cases = [
        (
            "scene",
            buffer::<f32>(1),
            "is an acceleration structure, and the call binds a buffer to it",
        ),
        (
            "scene",
            value(1.0_f32),
            "is an acceleration structure, and the call sets a value for it",
        ),
        (
            "hits",
            tlas(true),
            "is a buffer, and the call binds an acceleration structure to it",
        ),
    ];
    for (path, argument, text) in cases {
        let mut arguments = vec![("hits", buffer::<f32>(1)), ("scene", tlas(true))];
        insert(&mut arguments, path, argument);
        assert_eq!(
            queried_rejected(&arguments),
            format!("cannot call a kernel: the parameter `{path}` of the kernel `query` {text}")
        );
    }
}

/// The layout of a kernel `train` that reads the cooperative vector matrix
/// `weights`, accumulates into `gradients`, and writes the buffer `loss`.
fn cooperative() -> KernelLayout {
    let matrix = |path: &str, index, access| {
        resource(
            path,
            index,
            Usage::Used,
            Resource::CooperativeVectorMatrix { access },
        )
    };
    KernelLayout {
        uses_heap: false,
        name: "train".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: vec![
            matrix("weights", 0, Access::ReadOnly),
            matrix("gradients", 1, Access::ReadWrite),
            storage(
                "loss",
                0,
                2,
                Usage::Used,
                4,
                plain_element(Scalar::Float32, 1),
            ),
        ],
        immediates: None,
        structures: Vec::new(),
    }
}

fn matrix(layout: CooperativeVectorMatrixLayout, on_device: bool, identity: usize) -> Arg {
    Argument::CooperativeVectorMatrix(BoundMatrix {
        handle: (),
        layout,
        on_device,
        identity,
    })
}

/// Returns the arguments of a complete call of [`cooperative`], with
/// `argument` at `path`.
fn cooperative_with(path: &'static str, argument: Arg) -> Vec<(&'static str, Arg)> {
    let mut arguments = vec![
        (
            "weights",
            matrix(
                CooperativeVectorMatrixLayout::Inferencing,
                true,
                fresh_identity(),
            ),
        ),
        (
            "gradients",
            matrix(
                CooperativeVectorMatrixLayout::Training,
                true,
                fresh_identity(),
            ),
        ),
        ("loss", buffer::<f32>(1)),
    ];
    insert(&mut arguments, path, argument);
    arguments
}

#[test]
fn a_cooperative_vector_matrix_of_either_layout_is_read_and_one_for_training_accumulates() {
    for layout in [
        CooperativeVectorMatrixLayout::Inferencing,
        CooperativeVectorMatrixLayout::Training,
    ] {
        let arguments = cooperative_with("weights", matrix(layout, true, fresh_identity()));
        let plan = plan(&cooperative(), &arguments).expect("the arguments match");
        let sources: Vec<&Source> = plan.entries.iter().map(|entry| &entry.source).collect();
        assert_eq!(
            sources,
            [
                &Source::Argument(0),
                &Source::Argument(1),
                &Source::Argument(2)
            ]
        );
    }
}

#[test]
fn a_wrong_argument_for_a_cooperative_vector_matrix_is_an_invalid_argument() {
    let inferencing = CooperativeVectorMatrixLayout::Inferencing;
    let training = CooperativeVectorMatrixLayout::Training;
    let cases = [
        (
            "weights",
            buffer::<f32>(1),
            "the parameter `weights` of the kernel `train` is a cooperative vector matrix, and the call binds a buffer to it",
        ),
        (
            "loss",
            matrix(training, true, 1),
            "the parameter `loss` of the kernel `train` is a buffer, and the call binds a cooperative vector matrix to it",
        ),
        (
            "weights",
            matrix(inferencing, false, 1),
            "the cooperative vector matrix bound to the parameter `weights` of the kernel `train` belongs to another device",
        ),
        (
            "gradients",
            matrix(inferencing, true, 1),
            "the cooperative vector matrix bound to the parameter `gradients` of the kernel `train` has the layout Inferencing, and a kernel accumulates into the layout Training only",
        ),
    ];
    for (path, argument, text) in cases {
        let error =
            plan(&cooperative(), &cooperative_with(path, argument)).expect_err("the check fails");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.to_string(), format!("cannot call a kernel: {text}"));
    }
}

#[test]
fn a_missing_cooperative_vector_matrix_is_an_invalid_argument() {
    let error = plan(&cooperative(), &[("loss", buffer::<f32>(1))]).expect_err("the check fails");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: no cooperative vector matrix is bound to the parameter `weights` of the kernel `train`"
    );
}

#[test]
fn one_cooperative_vector_matrix_to_read_and_to_accumulate_is_an_invalid_argument() {
    let mut arguments = cooperative_with(
        "weights",
        matrix(CooperativeVectorMatrixLayout::Training, true, usize::MAX),
    );
    insert(
        &mut arguments,
        "gradients",
        matrix(CooperativeVectorMatrixLayout::Training, true, usize::MAX),
    );
    let error = plan(&cooperative(), &arguments).expect_err("the check fails");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: one cooperative vector matrix is bound to the read-only parameter `weights` and to the read-write parameter `gradients` of the kernel `train`, and a cooperative vector matrix cannot be both read only and written in one call, so bind separate matrices"
    );
}

/// The layout of a kernel with a read-write and a read-only buffer of `uint`
/// and a read-write buffer of `float`.
fn accumulating() -> KernelLayout {
    let mut read_only = storage(
        "ids",
        0,
        1,
        Usage::Used,
        4,
        plain_element(Scalar::Uint32, 1),
    );
    if let Resource::StorageBuffer { access, .. } = &mut read_only.resource {
        *access = Access::ReadOnly;
    }
    KernelLayout {
        uses_heap: false,
        name: "accumulate".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: vec![
            storage(
                "gradient",
                0,
                0,
                Usage::Used,
                4,
                plain_element(Scalar::Uint32, 1),
            ),
            read_only,
            storage(
                "weights",
                0,
                2,
                Usage::Unused,
                4,
                plain_element(Scalar::Float32, 1),
            ),
            storage(
                "pairs",
                0,
                3,
                Usage::Unused,
                8,
                plain_element(Scalar::Uint32, 2),
            ),
        ],
        immediates: None,
        structures: Vec::new(),
    }
}

fn gradient(identity: usize) -> Arg {
    Argument::Gradient(Ok(bound::<f32>(4, identity)))
}

fn accumulating_rejected(arguments: &[(&str, Arg)]) -> String {
    let error = plan(&accumulating(), arguments).expect_err("the check fails");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error.to_string()
}

#[test]
fn a_gradient_is_bound_to_a_read_write_buffer_of_uint() {
    let ids = buffer::<u32>(4);
    let plan = plan(
        &accumulating(),
        &[("ids", ids), ("gradient", gradient(fresh_identity()))],
    )
    .expect("the call is complete");
    let sources: Vec<&Source> = plan.entries.iter().map(|entry| &entry.source).collect();
    assert_eq!(sources, [&Source::Argument(1), &Source::Argument(0)]);
}

#[test]
fn a_gradient_for_another_parameter_is_an_invalid_argument() {
    for path in ["ids", "weights", "pairs"] {
        assert_eq!(
            accumulating_rejected(&[(path, gradient(1))]),
            format!(
                "cannot call a kernel: the parameter `{path}` of the kernel `accumulate` is not an `RWStructuredBuffer<uint>`, which the gradient of a tensor needs"
            )
        );
    }
    let error = plan(&layout(), &replaced("factor", &gradient(1))).expect_err("the check fails");
    assert_eq!(
        error.to_string(),
        "cannot call a kernel: the parameter `factor` of the kernel `scale` is a plain value, and the call binds the gradient of a tensor to it"
    );
}

#[test]
fn a_gradient_that_no_call_can_bind_is_an_invalid_argument_with_the_reason() {
    assert_eq!(
        accumulating_rejected(&[("gradient", Argument::Gradient(Err("has no gradient")))]),
        "cannot call a kernel: the tensor whose gradient is bound to the parameter `gradient` of the kernel `accumulate` has no gradient"
    );
}

#[test]
fn a_gradient_that_the_kernel_also_only_reads_is_an_invalid_argument() {
    let message = accumulating_rejected(&[
        ("gradient", gradient(7)),
        ("ids", buffer_with_identity::<u32>(4, 7)),
    ]);
    assert!(
        message.contains("read-only parameter `ids` and to the read-write parameter `gradient`"),
        "{message}"
    );
}

/// A kernel with a pointer beside a plain value among the globals, a pointer
/// in a constant buffer that the kernel does not use, a pointer of its entry
/// point, and a buffer.
fn pointing() -> KernelLayout {
    let block = |values, pointers: &[&str]| UniformBlock {
        handles: Vec::new(),
        size: 16,
        values,
        pointers: pointers
            .iter()
            .map(|path| Pointer {
                path: (*path).to_owned(),
                pointee_size: 8,
            })
            .collect(),
    };
    let count = plain("count", 8, 4, Scalar::Uint32, Shape::Scalar);
    KernelLayout {
        uses_heap: false,
        name: "pointing".to_owned(),
        thread_group_size: [1, 1, 1],
        bindings: vec![
            uniform("", 0, 0, Usage::Used, block(vec![count], &["weights.ptr"])),
            uniform(
                "spare",
                0,
                1,
                Usage::Unused,
                block(Vec::new(), &["spare.ptr"]),
            ),
            storage(
                "data",
                0,
                2,
                Usage::Used,
                4,
                plain_element(Scalar::Float32, 1),
            ),
        ],
        immediates: Some(block(Vec::new(), &["target"])),
        structures: Vec::new(),
    }
}

fn address(identity: usize) -> Arg {
    Argument::Address(bound::<f32>(4, identity))
}

fn pointing_call() -> Vec<(&'static str, Arg)> {
    vec![
        ("weights.ptr", address(fresh_identity())),
        ("count", value(4_u32)),
        ("data", buffer::<f32>(4)),
        ("target", address(fresh_identity())),
    ]
}

fn pointing_rejected(arguments: &[(&str, Arg)]) -> String {
    let error = plan(&pointing(), arguments).expect_err("the arguments do not match");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error.to_string()
}

fn pointing_replaced(path: &str, argument: Arg) -> Vec<(&'static str, Arg)> {
    let mut arguments = pointing_call();
    let (_, given) = arguments
        .iter_mut()
        .find(|(given, _)| *given == path)
        .expect("the call has the argument");
    *given = argument;
    arguments
}

#[test]
fn a_plan_holds_the_address_for_each_pointer_of_a_used_block() {
    let mut arguments = pointing_call();
    arguments.push(("spare.ptr", address(fresh_identity())));
    let plan = plan(&pointing(), &arguments).expect("the arguments match");
    assert_eq!(
        plan.addresses,
        [
            Address {
                binding: Some(0),
                argument: 0
            },
            Address {
                binding: None,
                argument: 3
            },
        ]
    );
}

#[test]
fn a_missing_address_is_an_invalid_argument() {
    for path in ["weights.ptr", "target"] {
        let mut arguments = pointing_call();
        arguments.retain(|(given, _)| *given != path);
        assert_eq!(
            pointing_rejected(&arguments),
            format!(
                "cannot call a kernel: the parameter `{path}` of the kernel `pointing` is not set"
            )
        );
    }
}

#[test]
fn an_address_and_another_argument_do_not_take_each_others_parameters() {
    for path in ["weights.ptr", "target"] {
        for argument in [value(1_u32), buffer::<f32>(4)] {
            let text = pointing_rejected(&pointing_replaced(path, argument));
            assert!(text.contains("a pointer"), "{text}");
        }
    }
    for path in ["count", "data"] {
        let text = pointing_rejected(&pointing_replaced(path, address(fresh_identity())));
        assert!(
            text.contains("gives the address of a buffer for it"),
            "{text}"
        );
    }
}

#[test]
fn an_address_of_a_buffer_without_room_for_one_value_is_an_invalid_argument() {
    for path in ["weights.ptr", "target"] {
        let short = Argument::Address(bound::<f32>(1, fresh_identity()));
        let text = pointing_rejected(&pointing_replaced(path, short));
        assert!(
            text.ends_with(&format!(
                "the buffer for the pointer `{path}` of the kernel `pointing` has 4 bytes, less than the 8 bytes of one value of the pointer"
            )),
            "{text}"
        );
        let exact = Argument::Address(bound::<f32>(2, fresh_identity()));
        plan(&pointing(), &pointing_replaced(path, exact)).expect("one value fits");
    }
}

#[test]
fn an_address_of_an_empty_buffer_or_of_one_of_another_device_is_an_invalid_argument() {
    let empty = Argument::Address(bound::<f32>(0, fresh_identity()));
    let text = pointing_rejected(&pointing_replaced("target", empty));
    assert!(
        text.contains("`target`") && text.contains("is empty"),
        "{text}"
    );
    let elsewhere = Argument::Address(Bound {
        on_device: false,
        ..bound::<f32>(4, fresh_identity())
    });
    let text = pointing_rejected(&pointing_replaced("weights.ptr", elsewhere));
    assert!(
        text.contains("`weights.ptr`") && text.contains("another device"),
        "{text}"
    );
}

#[test]
fn a_buffer_that_gives_its_address_is_not_also_bound_and_may_give_it_twice() {
    let identity = fresh_identity();
    let mut arguments = pointing_replaced("weights.ptr", address(identity));
    arguments.retain(|(path, _)| *path != "target");
    arguments.push(("target", address(identity)));
    plan(&pointing(), &arguments).expect("two pointers take one address");
    arguments.retain(|(path, _)| *path != "data");
    arguments.push(("data", buffer_with_identity::<f32>(4, identity)));
    let text = pointing_rejected(&arguments);
    assert!(
        text.contains("the pointer `weights.ptr`") && text.contains("the parameter `data`"),
        "{text}"
    );
}
