use slang_compiler::Diagnostics;

use super::{MAGIC, MAX_DEPTH, MAX_SET, Reader, decode, encode};
use crate::__private::ENCODING_VERSION;
use crate::error::{Error, ErrorKind};
use crate::layout::{
    Access, Attribute, Binding, Compiled, CompiledKernel, CompiledRender, ElementType, Field,
    FieldType, Handle, HandleType, KernelLayout, MAX_POINTEES, Numbers, PlainValue, Rejection,
    RenderLayout, RenderStage, Resource, Scalar, Shape, Structure, UniformBlock, UniformStructure,
    UsableRender, Usage,
};
use crate::texture::{TexelKind, TextureShape, TextureType};

const SCALARS: [Scalar; 4] = [Scalar::Bool, Scalar::Int32, Scalar::Uint32, Scalar::Float32];

const KINDS: [ErrorKind; 10] = [
    ErrorKind::Compile,
    ErrorKind::Io,
    ErrorKind::NotFound,
    ErrorKind::NoAdapter,
    ErrorKind::DeviceRequest,
    ErrorKind::UnsupportedShader,
    ErrorKind::UnsupportedParameter,
    ErrorKind::InvalidArgument,
    ErrorKind::Backend,
    ErrorKind::Unsupported,
];

fn array(length: u64, stride: u64, element: Shape) -> Shape {
    Shape::Array {
        length,
        stride,
        element: Box::new(element),
    }
}

fn shapes() -> Vec<Shape> {
    vec![
        Shape::Scalar,
        Shape::Vector { length: 3 },
        Shape::Matrix {
            rows: 2,
            columns: 3,
            row_stride: 16,
        },
        array(4, 16, Shape::Vector { length: 3 }),
        array(
            2,
            u64::MAX,
            array(
                3,
                48,
                Shape::Matrix {
                    rows: 3,
                    columns: 4,
                    row_stride: u64::MAX,
                },
            ),
        ),
    ]
}

fn value(path: &str, offset: u64, scalar: Scalar, shape: Shape) -> PlainValue {
    PlainValue {
        path: path.to_owned(),
        offset,
        size: offset.wrapping_add(4),
        scalar,
        scalar_size: 4,
        shape,
    }
}

/// The element types that the handles of [`handle_types`] lead to, among them
/// some that hold a handle themselves.
fn pointees() -> Vec<ElementType> {
    vec![
        ElementType::Plain {
            scalar: Scalar::Float32,
            components: 2,
        },
        ElementType::Structure(Structure {
            name: "Node".to_owned(),
            size: 16,
            fields: vec![
                field("image", 0, FieldType::Handle(HandleType::Texture)),
                field("points", 8, FieldType::Handle(to_buffer(0))),
            ],
        }),
        ElementType::Handle(to_buffer(1)),
        ElementType::Composite,
    ]
}

fn to_buffer(pointee: usize) -> HandleType {
    HandleType::Buffer {
        access: Access::ReadOnly,
        stride: 8,
        pointee,
    }
}

/// Every type of a handle, with each access to a buffer.
fn handle_types() -> Vec<HandleType> {
    vec![
        HandleType::Texture,
        HandleType::Sampler,
        HandleType::AccelerationStructure,
        HandleType::Other {
            name: "DescriptorHandle<SamplerComparisonState>".to_owned(),
        },
        to_buffer(0),
        to_buffer(1),
        to_buffer(2),
        HandleType::Buffer {
            access: Access::ReadWrite,
            stride: 16,
            pointee: 3,
        },
    ]
}

/// Every scalar type with every shape, as the values of one block.
fn full_block() -> UniformBlock {
    let mut values = Vec::new();
    for (index, scalar) in SCALARS.into_iter().enumerate() {
        for (offset, shape) in (0_u64..).zip(shapes()) {
            values.push(value(
                &format!("params.v{index}.{offset}"),
                offset * 16,
                scalar,
                shape,
            ));
        }
    }
    values.push(PlainValue {
        scalar_size: 1,
        ..value(
            "params.one_byte",
            1000,
            Scalar::Bool,
            Shape::Vector { length: 3 },
        )
    });
    let last = values.len();
    UniformBlock {
        size: 1024,
        values,
        pointers: Vec::new(),
        handles: [0, 0, 1, 2, 3, 3, last]
            .into_iter()
            .chain(std::iter::repeat(last))
            .zip(handle_types())
            .enumerate()
            .map(|(index, (values_before, ty))| Handle {
                path: format!("params.h{index}"),
                values_before,
                ty,
                pointees: pointees(),
                numbers: match index % 3 {
                    0 => Numbers::Plain(value(
                        &format!("params.h{index}"),
                        1008,
                        Scalar::Uint32,
                        Shape::Vector { length: 2 },
                    )),
                    1 => Numbers::None,
                    _ => Numbers::Unsupported("an array without a fixed length".to_owned()),
                },
            })
            .collect(),
    }
}

fn empty_block() -> UniformBlock {
    UniformBlock {
        size: 0,
        values: Vec::new(),
        pointers: Vec::new(),
        handles: Vec::new(),
    }
}

fn field(name: &str, offset: u64, ty: FieldType) -> Field {
    Field {
        name: name.to_owned(),
        offset,
        ty,
    }
}

/// A structure with a field of each type, a nested structure among them.
fn structure() -> Structure {
    let inner = Structure {
        name: "Inner".to_owned(),
        size: 16,
        fields: vec![
            field(
                "id",
                0,
                FieldType::Plain {
                    scalar: Scalar::Uint32,
                    shape: Shape::Scalar,
                },
            ),
            field(
                "empty",
                4,
                FieldType::Structure(Structure {
                    name: String::new(),
                    size: 0,
                    fields: Vec::new(),
                }),
            ),
        ],
    };
    let mut fields: Vec<Field> = (0_u64..)
        .zip(shapes())
        .map(|(index, shape)| {
            field(
                &format!("f{index}"),
                index * 16,
                FieldType::Plain {
                    scalar: Scalar::Float32,
                    shape,
                },
            )
        })
        .collect();
    fields.push(field("inner", 96, FieldType::Structure(inner)));
    fields.push(field(
        "small",
        112,
        FieldType::Other {
            name: "half".to_owned(),
        },
    ));
    fields.extend(
        (0_u64..)
            .zip(handle_types())
            .map(|(index, ty)| field(&format!("h{index}"), 116 + index * 8, FieldType::Handle(ty))),
    );
    Structure {
        name: "Particle".to_owned(),
        size: 176,
        fields,
    }
}

fn elements() -> Vec<ElementType> {
    let mut elements: Vec<ElementType> = SCALARS
        .into_iter()
        .zip(1..)
        .map(|(scalar, components)| ElementType::Plain { scalar, components })
        .collect();
    elements.push(ElementType::OtherPlain {
        name: "vector<half,2>".to_owned(),
    });
    elements.push(ElementType::Structure(structure()));
    elements.push(ElementType::Composite);
    elements.extend(handle_types().into_iter().map(ElementType::Handle));
    elements
}

fn binding(path: &str, index: u32, usage: Usage, resource: Resource) -> Binding {
    Binding {
        path: path.to_owned(),
        set: index % 3,
        index,
        usage,
        resource,
    }
}

/// A binding of every kind of resource, with each access and element type of
/// a storage buffer, and both usages.
fn bindings() -> Vec<Binding> {
    let mut resources = Vec::new();
    for access in [Access::ReadOnly, Access::ReadWrite] {
        for element in elements() {
            resources.push(Resource::StorageBuffer {
                pointees: pointees(),
                access,
                stride: 16,
                element,
            });
        }
    }
    resources.push(Resource::UniformBuffer(full_block()));
    resources.push(Resource::UniformBuffer(empty_block()));
    for shape in [
        TextureShape::D2,
        TextureShape::D2Array,
        TextureShape::D3,
        TextureShape::Cube,
        TextureShape::CubeArray,
    ] {
        for kind in [TexelKind::Float, TexelKind::Sint, TexelKind::Uint] {
            for access in [Access::ReadOnly, Access::ReadWrite] {
                resources.push(Resource::Texture(TextureType {
                    shape,
                    kind,
                    access,
                }));
            }
        }
    }
    for compares in [false, true] {
        resources.push(Resource::Sampler { compares });
    }
    resources.push(Resource::AccelerationStructure);
    (0_u32..)
        .zip(resources)
        .map(|(index, resource)| {
            let usage = if index % 2 == 0 {
                Usage::Used
            } else {
                Usage::Unused
            };
            binding(&format!("binding{index}"), index, usage, resource)
        })
        .collect()
}

fn kernel(name: &str, bindings: Vec<Binding>, immediates: Option<UniformBlock>) -> CompiledKernel {
    CompiledKernel {
        layout: KernelLayout {
            uses_heap: name == "scale",
            name: name.to_owned(),
            thread_group_size: [64, 1, u32::MAX],
            bindings,
            immediates,
            structures: vec![
                UniformStructure {
                    path: "params".to_owned(),
                    name: "Params".to_owned(),
                },
                UniformStructure {
                    path: "params.inner".to_owned(),
                    name: "Inner".to_owned(),
                },
            ],
        },
        spirv: vec![0x0723_0203, 0x0001_0600, 0, u32::MAX],
        cooperative_vectors: false,
    }
}

fn attributes() -> Vec<Attribute> {
    (0_u32..)
        .zip(SCALARS)
        .map(|(location, scalar)| Attribute {
            path: format!("input.a{location}"),
            location,
            scalar,
            components: location + 1,
            usage: if location == 0 {
                Usage::Unused
            } else {
                Usage::Used
            },
        })
        .collect()
}

fn usable(name: &str, stage: RenderStage, attributes: Vec<Attribute>) -> CompiledRender {
    CompiledRender {
        name: name.to_owned(),
        stage,
        usable: Ok(UsableRender {
            layout: RenderLayout {
                uses_heap: stage == RenderStage::Fragment,
                bindings: bindings(),
                immediates: Some(full_block()),
                attributes,
            },
            spirv: vec![1, 2, 3],
        }),
    }
}

fn rejected(name: &str, kind: ErrorKind) -> CompiledRender {
    CompiledRender {
        name: name.to_owned(),
        stage: RenderStage::Fragment,
        usable: Err(Rejection {
            kind,
            detail: format!("the parameter `p` of `{name}` is rejected"),
            diagnostics: Diagnostics::new(if kind == ErrorKind::Compile {
                format!("Slang reports error 30019 for `{name}`")
            } else {
                String::new()
            }),
        }),
    }
}

fn render_records() -> Vec<CompiledRender> {
    let mut records = vec![
        usable("vsMain", RenderStage::Vertex, attributes()),
        usable("fsMain", RenderStage::Fragment, Vec::new()),
    ];
    records.extend(
        KINDS
            .into_iter()
            .map(|kind| rejected(&format!("rejected{kind:?}"), kind)),
    );
    records
}

/// A snapshot that holds every record, with every variant of each.
fn full() -> Compiled {
    Compiled {
        kernels: vec![
            kernel("scale", bindings(), Some(full_block())),
            kernel("", Vec::new(), None),
            kernel("ünïcödé", vec![], Some(empty_block())),
        ],
        render: render_records(),
    }
}

/// A `RWTexture2DArray<uint>`, of another shape, kind, and access than the first
/// variant of each.
const WRITTEN_LAYERS: Resource = Resource::Texture(TextureType {
    shape: TextureShape::D2Array,
    kind: TexelKind::Uint,
    access: Access::ReadWrite,
});

/// A small snapshot with one storage buffer of a structure, one uniform
/// buffer with a handle, immediates, and one rejected render record, for the
/// tests that decode every variation of its bytes.
fn small() -> Compiled {
    let bindings = vec![
        binding(
            "particles",
            0,
            Usage::Used,
            Resource::StorageBuffer {
                pointees: Vec::new(),
                access: Access::ReadWrite,
                stride: 16,
                element: ElementType::Structure(Structure {
                    name: "P".to_owned(),
                    size: 16,
                    fields: vec![field(
                        "p",
                        0,
                        FieldType::Plain {
                            scalar: Scalar::Float32,
                            shape: array(2, 8, Shape::Vector { length: 2 }),
                        },
                    )],
                }),
            },
        ),
        binding(
            "",
            1,
            Usage::Unused,
            Resource::UniformBuffer(UniformBlock {
                size: 44,
                values: vec![
                    value("f", 0, Scalar::Float32, Shape::Scalar),
                    value(
                        "m",
                        16,
                        Scalar::Float32,
                        Shape::Matrix {
                            rows: 2,
                            columns: 3,
                            row_stride: 16,
                        },
                    ),
                ],
                pointers: Vec::new(),
                handles: vec![Handle {
                    path: "h".to_owned(),
                    values_before: 1,
                    ty: to_buffer(0),
                    pointees: vec![ElementType::Composite],
                    numbers: Numbers::Plain(value(
                        "h",
                        8,
                        Scalar::Uint32,
                        Shape::Vector { length: 2 },
                    )),
                }],
            }),
        ),
        binding("w", 2, Usage::Used, WRITTEN_LAYERS),
        binding("c", 3, Usage::Used, Resource::Sampler { compares: true }),
    ];
    let immediates = UniformBlock {
        size: 4,
        values: vec![value("n", 0, Scalar::Uint32, Shape::Scalar)],
        pointers: Vec::new(),
        handles: Vec::new(),
    };
    Compiled {
        kernels: vec![kernel("k", bindings, Some(immediates))],
        render: vec![rejected("r", ErrorKind::UnsupportedParameter)],
    }
}

/// A small snapshot with one usable render record that has two bindings,
/// immediates, and one attribute, for the tests that decode every variation
/// of its bytes.
fn small_render() -> Compiled {
    Compiled {
        kernels: Vec::new(),
        render: vec![CompiledRender {
            name: "v".to_owned(),
            stage: RenderStage::Vertex,
            usable: Ok(UsableRender {
                layout: RenderLayout {
                    uses_heap: false,
                    bindings: vec![
                        binding("t", 0, Usage::Used, Resource::FLOAT_TEXTURE),
                        binding("s", 1, Usage::Used, Resource::Sampler { compares: true }),
                    ],
                    immediates: Some(UniformBlock {
                        size: 4,
                        values: vec![value("n", 0, Scalar::Uint32, Shape::Scalar)],
                        pointers: Vec::new(),
                        handles: Vec::new(),
                    }),
                    attributes: vec![Attribute {
                        path: "p".to_owned(),
                        location: 0,
                        scalar: Scalar::Float32,
                        components: 2,
                        usage: Usage::Used,
                    }],
                },
                spirv: vec![1],
            }),
        }],
    }
}

fn round_trip(compiled: &Compiled) -> Compiled {
    let bytes = encode(compiled).expect("the snapshot encodes");
    decode(&bytes).expect("the encoding decodes")
}

fn rejection(bytes: &[u8]) -> Error {
    match decode(bytes) {
        Ok(compiled) => panic!("the bytes decoded as {compiled:#?}"),
        Err(error) => error,
    }
}

fn detail_of(bytes: &[u8]) -> String {
    let error = rejection(bytes);
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    error.to_string()
}

#[test]
fn a_snapshot_with_every_record_and_variant_decodes_to_itself() {
    let compiled = full();
    assert_eq!(round_trip(&compiled), compiled);
}

#[test]
fn each_binding_and_each_render_record_on_its_own_decodes_to_itself() {
    for binding in bindings() {
        let compiled = Compiled {
            kernels: vec![kernel("k", vec![binding], None)],
            render: Vec::new(),
        };
        assert_eq!(round_trip(&compiled), compiled);
    }
    for record in render_records() {
        let compiled = Compiled {
            kernels: Vec::new(),
            render: vec![record],
        };
        assert_eq!(round_trip(&compiled), compiled);
    }
}

fn matrix(usage: Usage) -> Binding {
    let access = Access::ReadOnly;
    binding(
        "weights",
        0,
        usage,
        Resource::CooperativeVectorMatrix { access },
    )
}

#[test]
fn a_kernel_with_cooperative_vectors_does_not_encode() {
    let uses_matrix = kernel("product", vec![matrix(Usage::Used)], None);
    let mut holds_vector = kernel("product", Vec::new(), None);
    holds_vector.cooperative_vectors = true;
    let cases = [
        (
            uses_matrix,
            "uses the byte-address buffer `weights`, which only a cooperative vector matrix binds",
        ),
        (holds_vector, "uses cooperative vectors"),
    ];
    for (kernel, uses) in cases {
        let compiled = Compiled {
            kernels: vec![kernel],
            render: Vec::new(),
        };
        let error = encode(&compiled).expect_err("the kernel has no encoding");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(
            error
                .to_string()
                .contains(&format!("the kernel `product` {uses}")),
            "{error}"
        );
    }
}

#[test]
fn the_encoding_leaves_out_an_unused_cooperative_vector_matrix() {
    let with = |bindings| Compiled {
        kernels: vec![kernel("scale", bindings, None)],
        render: Vec::new(),
    };
    let mut bindings = bindings();
    let expected = with(bindings.clone());
    bindings.push(matrix(Usage::Unused));
    assert_eq!(round_trip(&with(bindings)), expected);
}

#[test]
fn an_empty_snapshot_decodes_to_itself() {
    let compiled = Compiled {
        kernels: Vec::new(),
        render: Vec::new(),
    };
    assert_eq!(round_trip(&compiled), compiled);
}

#[test]
fn the_encoding_starts_with_the_magic_bytes_and_the_little_endian_version() {
    let bytes = encode(&small()).expect("the snapshot encodes");
    assert_eq!(bytes.get(..8), Some(MAGIC.as_slice()));
    assert_eq!(
        bytes.get(8..12),
        Some(ENCODING_VERSION.to_le_bytes().as_slice())
    );
}

/// The encoding of [`small`] in hexadecimal, 32 bytes to a line.
const SMALL_ENCODING: [&str; 15] = [
    "736c616e676f00530500000001000000010000006b4000000001000000ffffff",
    "ff04000000090000007061727469636c65730000000000000000000001100000",
    "0000000000020100000050100000000000000001000000010000007000000000",
    "0000000000030302000000000000000800000000000000010200000000000000",
    "00000000010000000100000001012c0000000000000002000000010000006600",
    "0000000000000004000000000000000300010000006d10000000000000001400",
    "0000000000000302020000000300000010000000000000000100000001000000",
    "6801000000000008000000000000000000000001000000030100000001000000",
    "6808000000000000000c00000000000000020102000000010000007702000000",
    "0200000000020102010100000063000000000300000000030101040000000000",
    "000001000000010000006e000000000000000004000000000000000200000000",
    "000200000006000000706172616d7306000000506172616d730c000000706172",
    "616d732e696e6e657205000000496e6e65720004000000030223070006010000",
    "000000ffffffff0100000001000000720101042400000074686520706172616d",
    "6574657220607060206f66206072602069732072656a656374656400000000",
];

#[test]
fn the_encoding_of_the_small_snapshot_has_the_bytes_of_its_version() {
    let bytes = encode(&small()).expect("the snapshot encodes");
    let lines: Vec<String> = bytes
        .chunks(32)
        .map(|chunk| {
            chunk
                .iter()
                .flat_map(|byte| [byte >> 4, byte & 0xF])
                .filter_map(|digit| char::from_digit(u32::from(digit), 16))
                .collect()
        })
        .collect();
    assert_eq!(
        lines, SMALL_ENCODING,
        "the bytes of the encoding changed, so change ENCODING_VERSION in crates/slango/src/__private.rs and SMALL_ENCODING together"
    );
}

#[test]
fn an_encoding_of_another_version_is_an_invalid_argument_that_names_both_versions() {
    let bytes = encode(&small()).expect("the snapshot encodes");
    for version in [0, ENCODING_VERSION + 1, u32::MAX] {
        let mut other = bytes.clone();
        if let Some(slot) = other.get_mut(8..12) {
            slot.copy_from_slice(&version.to_le_bytes());
        }
        assert_eq!(
            detail_of(&other),
            format!(
                "cannot load a precompiled module: the encoded snapshot has version {version}, and slango reads version {ENCODING_VERSION}"
            )
        );
    }
}

#[test]
fn bytes_without_the_magic_bytes_are_an_invalid_argument() {
    let mut bytes = encode(&small()).expect("the snapshot encodes");
    if let Some(first) = bytes.first_mut() {
        *first = b'S';
    }
    let expected =
        "cannot load a precompiled module: the bytes are not an encoded snapshot of slango";
    assert_eq!(detail_of(&bytes), expected);
    assert_eq!(detail_of(&[]), expected);
    assert_eq!(detail_of(MAGIC.get(..4).unwrap_or_default()), expected);
}

#[test]
fn every_truncation_of_an_encoding_is_an_invalid_argument() {
    for compiled in [small(), small_render()] {
        let bytes = encode(&compiled).expect("the snapshot encodes");
        for len in MAGIC.len()..bytes.len() {
            let truncated = bytes.get(..len).unwrap_or_default();
            assert_eq!(
                detail_of(truncated),
                "cannot load a precompiled module: the encoded snapshot is truncated or malformed",
                "a truncation to {len} of {} bytes",
                bytes.len()
            );
        }
    }
}

#[test]
fn an_encoding_with_trailing_bytes_is_an_invalid_argument() {
    let mut bytes = encode(&small()).expect("the snapshot encodes");
    bytes.extend_from_slice(&[0, 0]);
    assert_eq!(
        detail_of(&bytes),
        "cannot load a precompiled module: the encoded snapshot has 2 trailing bytes"
    );
}

#[test]
fn a_corrupt_byte_anywhere_fails_or_decodes_to_a_snapshot_that_encodes_to_the_same_bytes() {
    for compiled in [small(), small_render()] {
        let bytes = encode(&compiled).expect("the snapshot encodes");
        let mut decoded = 0_usize;
        let mut failed = 0_usize;
        for position in 0..bytes.len() {
            for corrupt in [0x00, 0xFF] {
                let mut changed = bytes.clone();
                if let Some(byte) = changed.get_mut(position) {
                    *byte = corrupt;
                }
                match decode(&changed) {
                    Ok(compiled) => {
                        decoded += 1;
                        assert_eq!(encode(&compiled).ok(), Some(changed));
                    }
                    Err(error) => {
                        failed += 1;
                        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                    }
                }
            }
        }
        assert!(decoded > 0, "no corrupt byte changed a value only");
        assert!(failed > 0, "no corrupt byte made the bytes malformed");
    }
}

#[test]
fn a_count_beyond_the_bytes_left_is_rejected_before_any_allocation() {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&ENCODING_VERSION.to_le_bytes());
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        detail_of(&bytes),
        "cannot load a precompiled module: the encoded snapshot is truncated or malformed"
    );
}

fn with_set(set: u32) -> Compiled {
    let mut binding = binding("b", 0, Usage::Used, Resource::PLAIN_SAMPLER);
    binding.set = set;
    Compiled {
        kernels: vec![kernel("k", vec![binding], None)],
        render: Vec::new(),
    }
}

#[test]
fn a_set_up_to_the_largest_round_trips_and_a_larger_one_neither_encodes_nor_decodes() {
    let largest = with_set(MAX_SET);
    assert_eq!(round_trip(&largest), largest);
    let error = encode(&with_set(MAX_SET + 1)).err();
    assert_eq!(
        error.as_ref().map(Error::kind),
        Some(ErrorKind::UnsupportedParameter),
        "{error:?}"
    );
    let bytes = encode(&largest).expect("the snapshot encodes");
    let mut set = vec![1, 0, 0, 0, b'b'];
    set.extend_from_slice(&MAX_SET.to_le_bytes());
    let at = bytes
        .windows(set.len())
        .position(|window| window == set.as_slice())
        .expect("the encoding holds the path and the set of the binding")
        + 5;
    let mut changed = bytes;
    if let Some(slot) = changed.get_mut(at..at + 4) {
        slot.copy_from_slice(&(MAX_SET + 1).to_le_bytes());
    }
    assert_eq!(
        detail_of(&changed),
        "cannot load a precompiled module: the encoded snapshot is truncated or malformed"
    );
}

#[test]
fn a_kernel_name_that_is_not_utf8_is_rejected() {
    let bytes = encode(&small()).expect("the snapshot encodes");
    assert_eq!(decode(&bytes).ok(), Some(small()));
    let name = MAGIC.len() + 12;
    assert_eq!(
        bytes.get(name - 4..name),
        Some(1_u32.to_le_bytes().as_slice())
    );
    assert_eq!(bytes.get(name), Some(&b'k'));
    let mut changed = bytes;
    if let Some(byte) = changed.get_mut(name) {
        *byte = 0xFF;
    }
    assert_eq!(
        detail_of(&changed),
        "cannot load a precompiled module: the encoded snapshot is truncated or malformed"
    );
}

fn nested(depth: u32) -> Shape {
    (0..depth).fold(Shape::Scalar, |shape, _| array(1, 4, shape))
}

fn nested_structure(depth: u32) -> Structure {
    (0..depth).fold(
        Structure {
            name: "Leaf".to_owned(),
            size: 4,
            fields: Vec::new(),
        },
        |inner, _| Structure {
            name: "Outer".to_owned(),
            size: 4,
            fields: vec![field("inner", 0, FieldType::Structure(inner))],
        },
    )
}

fn with_value_shape(shape: Shape) -> Compiled {
    Compiled {
        kernels: vec![kernel(
            "k",
            Vec::new(),
            Some(UniformBlock {
                size: 4,
                values: vec![value("v", 0, Scalar::Float32, shape)],
                pointers: Vec::new(),
                handles: Vec::new(),
            }),
        )],
        render: Vec::new(),
    }
}

/// A snapshot with the parameters `list`, a buffer of handles, and `next`, a
/// handle, which both lead to `pointees` through the last of them.
fn with_pointees(pointees: &[ElementType]) -> Compiled {
    let outermost = pointees.len().saturating_sub(1);
    let mut block = empty_block();
    block.handles.push(Handle {
        path: "next".to_owned(),
        values_before: 0,
        ty: to_buffer(outermost),
        pointees: pointees.to_vec(),
        numbers: Numbers::None,
    });
    let list = Resource::StorageBuffer {
        access: Access::ReadOnly,
        stride: 8,
        element: ElementType::Handle(to_buffer(outermost)),
        pointees: pointees.to_vec(),
    };
    Compiled {
        kernels: vec![kernel(
            "k",
            vec![binding("list", 0, Usage::Used, list)],
            Some(block),
        )],
        render: Vec::new(),
    }
}

/// A structure with two handles of the buffer of the elements at `pointee`.
fn pair_of_handles(pointee: usize) -> ElementType {
    ElementType::Structure(Structure {
        name: "Pair".to_owned(),
        size: 16,
        fields: vec![
            field("a", 0, FieldType::Handle(to_buffer(pointee))),
            field("b", 8, FieldType::Handle(to_buffer(pointee))),
        ],
    })
}

#[test]
fn buffers_that_two_handles_each_lead_to_encode_once() {
    let snapshot = |count: usize| {
        let pointees: Vec<ElementType> = std::iter::once(ElementType::Composite)
            .chain((0..count).map(pair_of_handles))
            .collect();
        with_pointees(&pointees)
    };
    let length = |compiled| encode(compiled).expect("the snapshot encodes").len();
    let (empty, one, many) = (snapshot(0), snapshot(1), snapshot(MAX_POINTEES - 1));
    assert_eq!(round_trip(&many), many);
    let step = length(&one) - length(&empty);
    assert_eq!(length(&many), length(&empty) + (MAX_POINTEES - 1) * step);
    assert!(format!("{many:?}").len() < 1_000_000);
}

#[test]
fn a_handle_that_names_itself_a_later_type_or_none_does_not_decode() {
    let nested = |pointee| {
        ElementType::Structure(Structure {
            name: "Outer".to_owned(),
            size: 16,
            fields: vec![field(
                "inner",
                0,
                FieldType::Structure(Structure {
                    name: "Inner".to_owned(),
                    size: 16,
                    fields: vec![field("next", 0, FieldType::Handle(to_buffer(pointee)))],
                }),
            )],
        })
    };
    for pointees in [
        vec![ElementType::Handle(to_buffer(0))],
        vec![pair_of_handles(1), ElementType::Composite],
        vec![ElementType::Composite, nested(1)],
        vec![ElementType::Composite, nested(usize::MAX >> 32)],
        Vec::new(),
    ] {
        let mut buffer = with_pointees(&pointees);
        buffer.kernels[0].layout.immediates = None;
        let mut handle = with_pointees(&pointees);
        handle.kernels[0].layout.bindings.clear();
        for compiled in [buffer, handle] {
            let bytes = encode(&compiled).expect("the snapshot encodes");
            assert_eq!(rejection(&bytes).kind(), ErrorKind::InvalidArgument);
        }
    }
    let valid = with_pointees(&[ElementType::Composite, nested(0)]);
    assert_eq!(round_trip(&valid), valid);
}

#[test]
fn more_buffer_types_than_a_parameter_can_lead_to_do_not_decode() {
    let chain = |length: usize| {
        (0..length)
            .map(|position| match position.checked_sub(1) {
                Some(before) => ElementType::Handle(to_buffer(before)),
                None => ElementType::Composite,
            })
            .collect::<Vec<_>>()
    };
    let longest = with_pointees(&chain(MAX_POINTEES));
    assert_eq!(round_trip(&longest), longest);
    let pointees = chain(MAX_POINTEES + 1);
    let mut buffer = with_pointees(&pointees);
    buffer.kernels[0].layout.immediates = None;
    let mut handle = with_pointees(&pointees);
    handle.kernels[0].layout.bindings.clear();
    for compiled in [buffer, handle] {
        let bytes = encode(&compiled).expect("the snapshot encodes");
        assert_eq!(rejection(&bytes).kind(), ErrorKind::InvalidArgument);
    }
}

fn with_element(structure: Structure) -> Compiled {
    Compiled {
        kernels: vec![kernel(
            "k",
            vec![binding(
                "b",
                0,
                Usage::Used,
                Resource::StorageBuffer {
                    pointees: Vec::new(),
                    access: Access::ReadOnly,
                    stride: 4,
                    element: ElementType::Structure(structure),
                },
            )],
            None,
        )],
        render: Vec::new(),
    }
}

#[test]
fn nesting_up_to_the_deepest_level_round_trips_and_deeper_nesting_does_not_encode() {
    let deepest = MAX_DEPTH - 1;
    let shape = with_value_shape(nested(deepest));
    assert_eq!(round_trip(&shape), shape);
    let structure = with_element(nested_structure(deepest));
    assert_eq!(round_trip(&structure), structure);
    for compiled in [
        with_value_shape(nested(MAX_DEPTH)),
        with_element(nested_structure(MAX_DEPTH)),
    ] {
        let error = encode(&compiled).err();
        assert_eq!(
            error.as_ref().map(Error::kind),
            Some(ErrorKind::UnsupportedParameter),
            "{error:?}"
        );
    }
}

#[test]
fn nesting_deeper_than_the_deepest_level_does_not_decode() {
    let mut array = Vec::new();
    for _ in 0..=MAX_DEPTH {
        array.push(3);
        array.extend_from_slice(&1_u64.to_le_bytes());
        array.extend_from_slice(&4_u64.to_le_bytes());
    }
    array.push(0);
    assert_eq!(Reader { bytes: &array }.shape(0), None);
    let within = array.get(34..).unwrap_or_default();
    assert!(Reader { bytes: within }.shape(0).is_some());
    let mut structure = Vec::new();
    for _ in 0..=MAX_DEPTH {
        structure.extend_from_slice(&0_u32.to_le_bytes());
        structure.extend_from_slice(&4_u64.to_le_bytes());
        structure.extend_from_slice(&1_u32.to_le_bytes());
        structure.extend_from_slice(&0_u32.to_le_bytes());
        structure.extend_from_slice(&0_u64.to_le_bytes());
        structure.push(1);
    }
    structure.extend_from_slice(&0_u32.to_le_bytes());
    structure.extend_from_slice(&4_u64.to_le_bytes());
    structure.extend_from_slice(&0_u32.to_le_bytes());
    assert_eq!(Reader { bytes: &structure }.structure(0), None);
    let within = structure.get(2 * 29..).unwrap_or_default();
    assert!(Reader { bytes: within }.structure(0).is_some());
}
