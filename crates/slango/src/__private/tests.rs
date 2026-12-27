use std::path::PathBuf;

use slang_compiler::Diagnostics;

use super::interface::describe;
use super::{
    Access, ElementType, Field, FieldType, HandleElement, HandleFieldType, HandleType, Interface,
    KernelInterface, LoadedModule, Parameter, ParameterKind, Pointee, RayTracingInterface, Scalar,
    Shape, StructElement, StructField, StructFieldType, Structure, UniformStructure, ValueType,
    slang_handle_type, slang_layout_handle, slang_value_type,
};
use crate::error::ErrorKind;
use crate::layout::{
    self, Compilation, Compiled, CompiledKernel, KernelLayout, PackedParameters, PackedStructures,
    SessionModule, Usage,
};
use crate::marshal::{self, BufferElementType, SealedBufferElement};
use crate::resource_table::{BufferHandle, ResourceHandle};
use crate::texture::{TexelKind, TextureShape, TextureType};

mod ffi;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pair {
    weight: f32,
    id: u32,
}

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
            ty: StructFieldType::Plain("uint"),
        },
    ];

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.weight.to_le_bytes());
        out.extend_from_slice(&self.id.to_le_bytes());
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        let [weight, id] = bytes.as_chunks::<4>().0 else {
            return None;
        };
        (bytes.len() == <Self as StructElement>::STRIDE).then(|| Self {
            weight: f32::from_le_bytes(*weight),
            id: u32::from_le_bytes(*id),
        })
    }
}

fn element_mismatch(ty: &BufferElementType, element: &layout::ElementType) -> Option<String> {
    marshal::element_mismatch(ty, element, &[])
}

fn field_mismatch(
    name: &str,
    fields: &[StructField],
    element: &layout::ElementType,
) -> Option<String> {
    marshal::field_mismatch(name, fields, element, &[])
}

#[test]
fn a_struct_element_matches_any_structure_or_composite_element_and_no_plain_element() {
    let ty = <Pair as SealedBufferElement>::element_type();
    assert_eq!(
        ty,
        BufferElementType::Structure {
            name: "Pair",
            fields: Pair::FIELDS
        }
    );
    let structure = layout::ElementType::Structure(layout::Structure {
        name: "Other".to_owned(),
        size: 8,
        fields: Vec::new(),
    });
    assert_eq!(element_mismatch(&ty, &structure), None);
    assert_eq!(element_mismatch(&ty, &layout::ElementType::Composite), None);
    let plain = layout::ElementType::Plain {
        scalar: layout::Scalar::Float32,
        components: 2,
    };
    assert_eq!(element_mismatch(&ty, &plain), Some("float2".to_owned()));
}

fn scalar_field(name: &str, offset: u64) -> layout::Field {
    typed_field(name, offset, layout::Scalar::Float32, layout::Shape::Scalar)
}

fn typed_field(
    name: &str,
    offset: u64,
    scalar: layout::Scalar,
    shape: layout::Shape,
) -> layout::Field {
    layout::Field {
        name: name.to_owned(),
        offset,
        ty: layout::FieldType::Plain { scalar, shape },
    }
}

fn uint_field(name: &str, offset: u64) -> layout::Field {
    typed_field(name, offset, layout::Scalar::Uint32, layout::Shape::Scalar)
}

fn reflected_pair(weight: u64, id: u64) -> layout::ElementType {
    element(layout::Structure {
        name: "Pair".to_owned(),
        size: 8,
        fields: vec![scalar_field("weight", weight), uint_field("id", id)],
    })
}

fn element(structure: layout::Structure) -> layout::ElementType {
    layout::ElementType::Structure(structure)
}

#[test]
fn a_struct_element_with_the_reflected_fields_at_their_offsets_matches() {
    assert_eq!(
        field_mismatch("Pair", Pair::FIELDS, &reflected_pair(0, 4)),
        None
    );
}

#[test]
fn a_struct_element_whose_field_is_at_another_offset_names_the_first_such_field() {
    assert_eq!(
        field_mismatch("Pair", Pair::FIELDS, &reflected_pair(4, 0)).as_deref(),
        Some(
            "has elements of the structure `Pair` with the field `weight` at byte 4, and the bound buffer has elements of the Rust struct `Pair` with that field at byte 0"
        )
    );
}

#[test]
fn a_struct_element_with_another_field_or_a_missing_or_extra_field_does_not_match() {
    let renamed = layout::Structure {
        name: "Pair".to_owned(),
        size: 8,
        fields: vec![scalar_field("weight", 0), uint_field("count", 4)],
    };
    assert_eq!(
        field_mismatch("Pair", Pair::FIELDS, &element(renamed)).as_deref(),
        Some(
            "has elements of the structure `Pair` with the field `count` at byte 4, and the bound buffer has elements of the Rust struct `Pair` without that field there"
        )
    );
    let longer = layout::Structure {
        name: "Pair".to_owned(),
        size: 12,
        fields: vec![
            scalar_field("weight", 0),
            uint_field("id", 4),
            scalar_field("spare", 8),
        ],
    };
    assert_eq!(
        field_mismatch("Pair", Pair::FIELDS, &element(longer)).as_deref(),
        Some(
            "has elements of the structure `Pair` with the field `spare` at byte 8, and the bound buffer has elements of the Rust struct `Pair` without that field there"
        )
    );
    let shorter = layout::Structure {
        name: "Pair".to_owned(),
        size: 8,
        fields: vec![scalar_field("weight", 0)],
    };
    assert_eq!(
        field_mismatch("Pair", Pair::FIELDS, &element(shorter)).as_deref(),
        Some(
            "has elements of the structure `Pair`, and the bound buffer has elements of the Rust struct `Pair` with the field `id` at byte 4, which the structure lacks"
        )
    );
}

#[test]
fn the_fields_of_a_nested_structure_are_compared_by_their_paths_and_offsets_from_the_outer_start() {
    let outer = layout::Structure {
        name: "Body".to_owned(),
        size: 16,
        fields: vec![
            scalar_field("mass", 0),
            layout::Field {
                name: "motion".to_owned(),
                offset: 4,
                ty: layout::FieldType::Structure(layout::Structure {
                    name: "Motion".to_owned(),
                    size: 8,
                    fields: vec![scalar_field("speed", 0), scalar_field("drag", 4)],
                }),
            },
            scalar_field("id", 12),
        ],
    };
    let fields = [
        StructField {
            name: "mass",
            offset: 0,
            ty: StructFieldType::Plain("float"),
        },
        StructField {
            name: "motion",
            offset: 4,
            ty: StructFieldType::Structure("Motion"),
        },
        StructField {
            name: "motion.speed",
            offset: 4,
            ty: StructFieldType::Plain("float"),
        },
        StructField {
            name: "motion.drag",
            offset: 8,
            ty: StructFieldType::Plain("float"),
        },
        StructField {
            name: "id",
            offset: 12,
            ty: StructFieldType::Plain("float"),
        },
    ];
    let outer = element(outer);
    assert_eq!(field_mismatch("Body", &fields, &outer), None);
    let mut renamed = fields;
    if let Some(motion) = renamed.get_mut(1) {
        motion.ty = StructFieldType::Structure("Drift");
    }
    assert_eq!(field_mismatch("Body", &renamed, &outer), None);
    let mut flattened = fields;
    if let Some(motion) = flattened.get_mut(1) {
        motion.ty = StructFieldType::Plain("float2");
    }
    assert_eq!(
        field_mismatch("Body", &flattened, &outer).as_deref(),
        Some(
            "has elements of the structure `Body` with the field `motion` of the structure `Motion`, and the bound buffer has elements of the Rust struct `Body` with that field of the Slang type `float2`"
        )
    );
    let mut moved = fields;
    if let Some(drag) = moved.get_mut(3) {
        drag.offset = 12;
    }
    assert_eq!(
        field_mismatch("Body", &moved, &outer).as_deref(),
        Some(
            "has elements of the structure `Body` with the field `motion.drag` at byte 8, and the bound buffer has elements of the Rust struct `Body` with that field at byte 12"
        )
    );
}

/// The structure `Item`, whose one field is a `float` for an `N` of 1 and a
/// `float4` for an `N` of 4.
#[derive(Clone, Copy)]
struct Item<const N: usize>;

impl<const N: usize> StructElement for Item<N> {
    const SLANG_NAME: &'static str = "Item";
    const STRIDE: usize = 4 * N;
    const FIELDS: &'static [StructField] = &[StructField {
        name: "at",
        offset: 0,
        ty: StructFieldType::Plain(if N == 1 { "float" } else { "float4" }),
    }];

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.resize(out.len() + <Self as StructElement>::STRIDE, 0);
    }

    fn read_bytes(_bytes: &[u8]) -> Option<Self> {
        None
    }
}

#[test]
fn a_handle_in_a_struct_element_is_compared_by_the_elements_of_its_buffer() {
    let items = |name: &str| {
        let item = layout::Structure {
            name: name.to_owned(),
            size: 4,
            fields: vec![layout::Field {
                name: "at".to_owned(),
                offset: 0,
                ty: layout::FieldType::Plain {
                    scalar: layout::Scalar::Float32,
                    shape: layout::Shape::Scalar,
                },
            }],
        };
        let scene = element(layout::Structure {
            name: "Scene".to_owned(),
            size: 8,
            fields: vec![layout::Field {
                name: "items".to_owned(),
                offset: 0,
                ty: layout::FieldType::Handle(layout::HandleType::Buffer {
                    access: layout::Access::ReadOnly,
                    stride: 4,
                    pointee: 0,
                }),
            }],
        });
        (scene, [element(item)])
    };
    let mismatch = |fields: &[StructField], name: &str| {
        let (scene, pointees) = items(name);
        marshal::field_mismatch("Scene", fields, &scene, &pointees)
    };
    let field = |ty| {
        [StructField {
            name: "items",
            offset: 0,
            ty: StructFieldType::Handle("DescriptorHandle<StructuredBuffer<Item>>", ty),
        }]
    };
    let same = field(HandleFieldType::of::<BufferHandle<Item<1>>>());
    assert_eq!(mismatch(&same, "Item"), None);
    assert_eq!(mismatch(&same, "Point"), None);
    let wider = field(HandleFieldType::of::<BufferHandle<Item<4>>>());
    assert_eq!(
        mismatch(&wider, "Item").as_deref(),
        Some(
            "has elements of the structure `Scene` with the field `items` of the Slang type `DescriptorHandle<StructuredBuffer<Item>>`, and the bound buffer has elements of the Rust struct `Scene` with that field of the Slang type `DescriptorHandle<StructuredBuffer<Item>>` whose elements have another layout"
        )
    );
}

/// Defines each structure with two handles of a buffer of the next one, and
/// the last with a `float`.
macro_rules! levels {
    ($last:ident) => {
        #[derive(Clone, Copy)]
        struct $last;

        impl StructElement for $last {
            const SLANG_NAME: &'static str = "Level";
            const STRIDE: usize = 4;
            const FIELDS: &'static [StructField] = &[StructField {
                name: "value",
                offset: 0,
                ty: StructFieldType::Plain("float"),
            }];

            fn write_bytes(&self, out: &mut Vec<u8>) {
                out.resize(out.len() + 4, 0);
            }

            fn read_bytes(_bytes: &[u8]) -> Option<Self> {
                None
            }
        }
    };
    ($level:ident $next:ident $($rest:ident)*) => {
        #[derive(Clone, Copy)]
        struct $level;

        impl StructElement for $level {
            const SLANG_NAME: &'static str = "Level";
            const STRIDE: usize = 16;
            const FIELDS: &'static [StructField] = &[
                StructField {
                    name: "a",
                    offset: 0,
                    ty: StructFieldType::Handle(
                        "DescriptorHandle<StructuredBuffer<Level>>",
                        HandleFieldType::of::<BufferHandle<$next>>(),
                    ),
                },
                StructField {
                    name: "b",
                    offset: 8,
                    ty: StructFieldType::Handle(
                        "DescriptorHandle<StructuredBuffer<Level>>",
                        HandleFieldType::of::<BufferHandle<$next>>(),
                    ),
                },
            ];

            fn write_bytes(&self, out: &mut Vec<u8>) {
                out.resize(out.len() + 16, 0);
            }

            fn read_bytes(_bytes: &[u8]) -> Option<Self> {
                None
            }
        }

        levels!($next $($rest)*);
    };
}

levels!(L0 L1 L2 L3 L4 L5 L6 L7 L8 L9 L10 L11 L12 L13 L14 L15 L16 L17 L18 L19 L20 L21 L22 L23 L24
    L25 L26 L27 L28 L29 L30 L31 L32 L33 L34 L35 L36 L37 L38 L39 L40);

#[test]
fn structures_that_two_handles_each_lead_to_compare_once() {
    let level = |fields| {
        element(layout::Structure {
            name: "Level".to_owned(),
            size: 16,
            fields,
        })
    };
    let mut pointees = vec![level(vec![scalar_field("value", 0)])];
    for pointee in 0..40 {
        let stride = if pointee == 0 { 4 } else { 16 };
        let handle = |name: &str, offset| layout::Field {
            name: name.to_owned(),
            offset,
            ty: layout::FieldType::Handle(layout::HandleType::Buffer {
                access: layout::Access::ReadOnly,
                stride,
                pointee,
            }),
        };
        pointees.push(level(vec![handle("a", 0), handle("b", 8)]));
    }
    let outermost = pointees.pop().expect("the outermost level");
    let mismatch = marshal::field_mismatch("L0", L0::FIELDS, &outermost, &pointees);
    assert_eq!(mismatch, None);
    let shorter = marshal::field_mismatch("L1", L1::FIELDS, &outermost, &pointees);
    assert!(shorter.is_some());
}

/// A structure with a handle of a buffer of itself.
#[derive(Clone, Copy)]
struct Ring;

impl StructElement for Ring {
    const SLANG_NAME: &'static str = "Ring";
    const STRIDE: usize = 8;
    const FIELDS: &'static [StructField] = &[StructField {
        name: "next",
        offset: 0,
        ty: StructFieldType::Handle(
            "DescriptorHandle<StructuredBuffer<Ring>>",
            HandleFieldType::of::<BufferHandle<Self>>(),
        ),
    }];

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.resize(out.len() + 8, 0);
    }

    fn read_bytes(_bytes: &[u8]) -> Option<Self> {
        None
    }
}

#[test]
fn handles_of_structures_that_two_handles_each_lead_to_are_compared_once() {
    let handle = |bytes| ResourceHandle::from(BufferHandle::<L0>::from_bytes(bytes));
    assert_eq!(handle([1; 8]), handle([1; 8]));
    assert_ne!(handle([1; 8]), handle([2; 8]));
    let deeper = ResourceHandle::from(BufferHandle::<L1>::from_bytes([1; 8]));
    assert_ne!(handle([1; 8]), deeper);
    assert_eq!(
        HandleFieldType::of::<BufferHandle<L0>>(),
        HandleFieldType::of::<BufferHandle<L0>>()
    );
    assert_eq!(L0::FIELDS, L0::FIELDS);
}

#[test]
fn a_structure_that_leads_to_itself_equals_itself() {
    let handle = || ResourceHandle::from(BufferHandle::<Ring>::from_bytes([1; 8]));
    assert_eq!(handle(), handle());
}

#[test]
fn a_struct_element_whose_field_has_another_scalar_type_or_width_names_the_field_and_both_types() {
    let vector = |length| layout::Shape::Vector { length };
    let reflected = |scalar, shape| {
        element(layout::Structure {
            name: "P".to_owned(),
            size: 16,
            fields: vec![typed_field("a", 0, scalar, shape), scalar_field("b", 12)],
        })
    };
    let fields = [
        StructField {
            name: "a",
            offset: 0,
            ty: StructFieldType::Plain("float3"),
        },
        StructField {
            name: "b",
            offset: 12,
            ty: StructFieldType::Plain("float"),
        },
    ];
    assert_eq!(
        field_mismatch("P", &fields, &reflected(layout::Scalar::Float32, vector(3))),
        None
    );
    for (scalar, shape, name) in [
        (layout::Scalar::Int32, vector(3), "int3"),
        (layout::Scalar::Uint32, vector(3), "uint3"),
        (layout::Scalar::Float32, vector(2), "float2"),
        (layout::Scalar::Float32, layout::Shape::Scalar, "float"),
        (
            layout::Scalar::Float32,
            layout::Shape::Array {
                length: 3,
                stride: 4,
                element: Box::new(layout::Shape::Scalar),
            },
            "float[3]",
        ),
    ] {
        assert_eq!(
            field_mismatch("P", &fields, &reflected(scalar, shape)).as_deref(),
            Some(
                format!(
                    "has elements of the structure `P` with the field `a` of the Slang type `{name}`, and the bound buffer has elements of the Rust struct `P` with that field of the Slang type `float3`"
                )
                .as_str()
            )
        );
    }
}

#[test]
fn a_struct_element_matches_a_structure_of_another_name_with_the_same_fields() {
    let other = layout::Structure {
        name: "Couple".to_owned(),
        size: 8,
        fields: vec![scalar_field("weight", 0), uint_field("id", 4)],
    };
    assert_eq!(field_mismatch("Pair", Pair::FIELDS, &element(other)), None);
}

#[test]
fn a_struct_element_does_not_match_an_element_that_is_not_a_structure() {
    assert_eq!(
        field_mismatch("Pair", Pair::FIELDS, &layout::ElementType::Composite).as_deref(),
        Some(
            "has elements that are not a structure, and the bound buffer has elements of the Rust struct `Pair`"
        )
    );
}

#[test]
fn a_field_of_another_type_than_a_plain_value_or_a_structure_matches_no_generated_field() {
    let reflected = element(layout::Structure {
        name: "Pair".to_owned(),
        size: 8,
        fields: vec![
            layout::Field {
                name: "weight".to_owned(),
                offset: 0,
                ty: layout::FieldType::Other {
                    name: "half2".to_owned(),
                },
            },
            uint_field("id", 4),
        ],
    });
    assert_eq!(
        field_mismatch("Pair", Pair::FIELDS, &reflected).as_deref(),
        Some(
            "has elements of the structure `Pair` with the field `weight` of the Slang type `half2`, and the bound buffer has elements of the Rust struct `Pair` with that field of the Slang type `float`"
        )
    );
}

#[test]
fn the_slang_name_of_a_value_tells_apart_every_scalar_type_and_shape() {
    let named = |scalar, shape| slang_value_type(&ValueType { scalar, shape });
    assert_eq!(named(Scalar::Int32, Shape::Scalar), "int");
    assert_eq!(named(Scalar::Uint32, Shape::Vector { length: 3 }), "uint3");
    assert_eq!(
        named(
            Scalar::Float32,
            Shape::Matrix {
                rows: 2,
                columns: 3
            }
        ),
        "float2x3"
    );
    assert_eq!(
        named(
            Scalar::Float32,
            Shape::Array {
                length: 4,
                stride: 16,
                element: Box::new(Shape::Array {
                    length: 2,
                    stride: 8,
                    element: Box::new(Shape::Vector { length: 2 }),
                }),
            }
        ),
        "float2[4][2]"
    );
    assert_eq!(
        named(
            Scalar::Bool,
            Shape::Array {
                length: 3,
                stride: 4,
                element: Box::new(Shape::Scalar),
            }
        ),
        "bool[3]"
    );
}

fn storage(path: &str, access: layout::Access, element: layout::ElementType) -> layout::Binding {
    layout::Binding {
        path: path.to_owned(),
        set: 0,
        index: 1,
        usage: Usage::Used,
        resource: layout::Resource::StorageBuffer {
            pointees: Vec::new(),
            access,
            stride: 16,
            element,
        },
    }
}

fn resource(path: &str, resource: layout::Resource) -> layout::Binding {
    layout::Binding {
        path: path.to_owned(),
        set: 1,
        index: 0,
        usage: Usage::Used,
        resource,
    }
}

fn plain(path: &str, scalar: layout::Scalar, shape: layout::Shape) -> layout::PlainValue {
    layout::PlainValue {
        path: path.to_owned(),
        offset: 0,
        size: 4,
        scalar,
        scalar_size: 4,
        shape,
    }
}

fn particle() -> layout::Structure {
    layout::Structure {
        name: "Particle".to_owned(),
        size: 16,
        fields: vec![
            layout::Field {
                name: "position".to_owned(),
                offset: 0,
                ty: layout::FieldType::Plain {
                    scalar: layout::Scalar::Float32,
                    shape: layout::Shape::Vector { length: 3 },
                },
            },
            layout::Field {
                name: "small".to_owned(),
                offset: 12,
                ty: layout::FieldType::Other {
                    name: "half".to_owned(),
                },
            },
        ],
    }
}

fn texture(shape: TextureShape, kind: TexelKind, access: layout::Access) -> layout::Resource {
    layout::Resource::Texture(TextureType {
        shape,
        kind,
        access,
    })
}

/// A compilation of one kernel with a parameter of each kind, and of a
/// render entry point, which the description leaves out.
fn compilation() -> Compilation {
    let element = particle();
    let block = layout::UniformBlock {
        size: 64,
        values: vec![
            plain("factor", layout::Scalar::Float32, layout::Shape::Scalar),
            plain(
                "params.rotation",
                layout::Scalar::Float32,
                layout::Shape::Matrix {
                    rows: 2,
                    columns: 2,
                    row_stride: 16,
                },
            ),
        ],
        pointers: Vec::new(),
        handles: Vec::new(),
    };
    let immediates = layout::UniformBlock {
        size: 8,
        values: vec![plain(
            "offsets",
            layout::Scalar::Int32,
            layout::Shape::Array {
                length: 2,
                stride: 4,
                element: Box::new(layout::Shape::Scalar),
            },
        )],
        pointers: Vec::new(),
        handles: Vec::new(),
    };
    let kernel = CompiledKernel {
        layout: KernelLayout {
            uses_heap: false,
            name: "advance".to_owned(),
            thread_group_size: [8, 4, 1],
            bindings: vec![
                resource("", layout::Resource::UniformBuffer(block)),
                storage(
                    "particles",
                    layout::Access::ReadWrite,
                    layout::ElementType::Structure(element),
                ),
                storage(
                    "weights",
                    layout::Access::ReadOnly,
                    layout::ElementType::Plain {
                        scalar: layout::Scalar::Uint32,
                        components: 4,
                    },
                ),
                storage(
                    "halves",
                    layout::Access::ReadOnly,
                    layout::ElementType::OtherPlain {
                        name: "half".to_owned(),
                    },
                ),
                storage(
                    "matrices",
                    layout::Access::ReadOnly,
                    layout::ElementType::Composite,
                ),
                resource("image", layout::Resource::FLOAT_TEXTURE),
                resource("nearest", layout::Resource::PLAIN_SAMPLER),
            ],
            immediates: Some(immediates),
            structures: vec![layout::UniformStructure {
                path: "params".to_owned(),
                name: "Params".to_owned(),
            }],
        },
        spirv: vec![1, 2, 3],
        cooperative_vectors: false,
    };
    Compilation {
        compiled: Compiled {
            kernels: vec![kernel],
            render: vec![layout::CompiledRender {
                name: "vsMain".to_owned(),
                stage: layout::RenderStage::Vertex,
                usable: Err(layout::Rejection {
                    kind: ErrorKind::Compile,
                    detail: "rejected".to_owned(),
                    diagnostics: Diagnostics::new("error 30019".to_owned()),
                }),
            }],
        },
        ray_tracing: Vec::new(),
        dependencies: vec![
            "/tmp/shaders/particles.slang".to_owned(),
            "/tmp/shaders/common.slang".to_owned(),
        ],
        modules: session_modules(),
    }
}

/// The modules of the session of [`compilation`]: the module `particles`,
/// which imports `common`.
fn session_modules() -> Vec<SessionModule> {
    vec![
        SessionModule {
            name: "common".to_owned(),
            path: "/tmp/shaders/common.slang".to_owned(),
            files: vec!["/tmp/shaders/common.slang".to_owned()],
        },
        SessionModule {
            name: "particles".to_owned(),
            path: "/tmp/shaders/particles.slang".to_owned(),
            files: vec![
                "/tmp/shaders/particles.slang".to_owned(),
                "/tmp/shaders/common.slang".to_owned(),
            ],
        },
    ]
}

/// The packed layout of the structure `Particle` of [`compilation`] for the
/// kernel `advance`, and a structure for a kernel and a path that the
/// compilation lacks.
fn packed() -> PackedStructures {
    let mut packed = particle();
    packed.size = 14;
    let kernels = vec![
        (
            "advance".to_owned(),
            buffers(vec![("particles", packed), ("missing", particle())]),
        ),
        ("other".to_owned(), buffers(vec![("particles", particle())])),
    ];
    PackedStructures {
        kernels,
        ray_tracing: PackedParameters::default(),
    }
}

/// The parameters that are read-only buffers of `structures`, by their paths.
fn buffers(structures: Vec<(&str, layout::Structure)>) -> PackedParameters {
    PackedParameters {
        bindings: structures
            .into_iter()
            .map(|(path, structure)| storage(path, layout::Access::ReadOnly, element(structure)))
            .collect(),
        immediates: None,
    }
}

fn parameter(path: &str, kind: ParameterKind) -> Parameter {
    Parameter {
        path: path.to_owned(),
        kind,
    }
}

fn value(scalar: Scalar, shape: Shape) -> ParameterKind {
    ParameterKind::Value(ValueType { scalar, shape })
}

fn pair_of_scalars() -> Shape {
    Shape::Array {
        length: 2,
        stride: 4,
        element: Box::new(Shape::Scalar),
    }
}

/// The description of the structure of [`particle`].
fn described_particle() -> Structure {
    Structure {
        name: "Particle".to_owned(),
        size: 16,
        fields: vec![
            Field {
                name: "position".to_owned(),
                offset: 0,
                ty: FieldType::Value(ValueType {
                    scalar: Scalar::Float32,
                    shape: Shape::Vector { length: 3 },
                }),
            },
            Field {
                name: "small".to_owned(),
                offset: 12,
                ty: FieldType::Other {
                    name: "half".to_owned(),
                },
            },
        ],
    }
}

#[test]
fn the_description_of_a_compilation_lists_each_parameter_of_each_kernel_with_its_kind_and_type() {
    let element = described_particle();
    let mut packed_element = element.clone();
    packed_element.size = 14;
    let buffer = |access, element| ParameterKind::Buffer {
        used: true,
        access,
        element,
        packed: None,
    };
    let expected = Interface {
        kernels: vec![KernelInterface {
            uses_bindless: false,
            name: "advance".to_owned(),
            thread_group_size: [8, 4, 1],
            parameters: vec![
                parameter("factor", value(Scalar::Float32, Shape::Scalar)),
                parameter(
                    "params.rotation",
                    value(
                        Scalar::Float32,
                        Shape::Matrix {
                            rows: 2,
                            columns: 2,
                        },
                    ),
                ),
                parameter(
                    "particles",
                    ParameterKind::Buffer {
                        used: true,
                        access: Access::ReadWrite,
                        element: ElementType::Structure(element),
                        packed: Some(packed_element),
                    },
                ),
                parameter(
                    "weights",
                    buffer(
                        Access::ReadOnly,
                        ElementType::Plain {
                            scalar: Scalar::Uint32,
                            components: 4,
                        },
                    ),
                ),
                parameter(
                    "halves",
                    buffer(
                        Access::ReadOnly,
                        ElementType::OtherPlain {
                            name: "half".to_owned(),
                        },
                    ),
                ),
                parameter("matrices", buffer(Access::ReadOnly, ElementType::Composite)),
                parameter(
                    "image",
                    ParameterKind::Texture {
                        access: Access::ReadOnly,
                        name: "Texture2D".to_owned(),
                        scalar: Scalar::Float32,
                    },
                ),
                parameter("nearest", ParameterKind::Sampler { compares: false }),
                parameter("offsets", value(Scalar::Int32, pair_of_scalars())),
            ],
            structures: vec![UniformStructure {
                path: "params".to_owned(),
                name: "Params".to_owned(),
            }],
        }],
        dependencies: vec![
            PathBuf::from("/tmp/shaders/particles.slang"),
            PathBuf::from("/tmp/shaders/common.slang"),
        ],
        modules: session_modules()
            .into_iter()
            .map(|module| LoadedModule {
                name: module.name,
                path: PathBuf::from(module.path),
                files: module.files.into_iter().map(PathBuf::from).collect(),
            })
            .collect(),
        ray_tracing: RayTracingInterface {
            entry_points: Vec::new(),
            parameters: Vec::new(),
            structures: Vec::new(),
        },
        pointees: Vec::new(),
    };
    assert_eq!(
        describe(&compilation(), &packed()).expect("the description"),
        expected
    );
}

#[test]
fn a_texture_keeps_its_type_and_a_sampler_its_comparison_in_the_description() {
    let mut compilation = compilation();
    let [kernel] = compilation.compiled.kernels.as_mut_slice() else {
        panic!("one kernel");
    };
    kernel.layout.bindings = vec![
        resource(
            "volume",
            texture(TextureShape::D3, TexelKind::Uint, layout::Access::ReadWrite),
        ),
        resource(
            "layers",
            texture(
                TextureShape::D2Array,
                TexelKind::Sint,
                layout::Access::ReadOnly,
            ),
        ),
        resource("nearer", layout::Resource::Sampler { compares: true }),
    ];
    kernel.layout.immediates = None;
    kernel.layout.structures = Vec::new();
    let interface = describe(&compilation, &packed()).expect("the description");
    let expected = [
        parameter(
            "volume",
            ParameterKind::Texture {
                access: Access::ReadWrite,
                name: "RWTexture3D".to_owned(),
                scalar: Scalar::Uint32,
            },
        ),
        parameter(
            "layers",
            ParameterKind::Texture {
                access: Access::ReadOnly,
                name: "Texture2DArray".to_owned(),
                scalar: Scalar::Int32,
            },
        ),
        parameter("nearer", ParameterKind::Sampler { compares: true }),
    ];
    assert_eq!(interface.kernels[0].parameters, expected);
}

#[test]
fn every_scalar_type_keeps_its_meaning_in_the_description() {
    let scalars = [
        (layout::Scalar::Bool, Scalar::Bool),
        (layout::Scalar::Int32, Scalar::Int32),
        (layout::Scalar::Uint32, Scalar::Uint32),
        (layout::Scalar::Float32, Scalar::Float32),
    ];
    for (scalar, expected) in scalars {
        let mut compilation = compilation();
        if let Some(kernel) = compilation.compiled.kernels.first_mut() {
            kernel.layout.bindings = vec![storage(
                "data",
                layout::Access::ReadOnly,
                layout::ElementType::Plain {
                    scalar,
                    components: 1,
                },
            )];
            kernel.layout.immediates = None;
        }
        let parameters = describe(&compilation, &packed())
            .expect("the description")
            .kernels
            .into_iter()
            .flat_map(|kernel| kernel.parameters)
            .collect::<Vec<_>>();
        assert_eq!(
            parameters,
            [parameter(
                "data",
                ParameterKind::Buffer {
                    used: true,
                    access: Access::ReadOnly,
                    element: ElementType::Plain {
                        scalar: expected,
                        components: 1,
                    },
                    packed: None,
                },
            )]
        );
    }
}

#[test]
fn a_rejection_keeps_its_kind_its_text_and_the_messages_of_slang_in_the_error() {
    let mut compilation = compilation();
    compilation.ray_tracing = vec![layout::CompiledRayTracing {
        name: "castRays".to_owned(),
        stage: layout::RayTracingStage::RayGeneration,
        usable: Err(layout::Rejection {
            kind: ErrorKind::Compile,
            detail: "Slang failed on the ray generation entry point `castRays`".to_owned(),
            diagnostics: Diagnostics::new("error 30019".to_owned()),
        }),
    }];
    let error = describe(&compilation, &packed()).expect_err("the entry point is a rejection");
    assert_eq!(error.kind(), ErrorKind::Compile);
    assert_eq!(
        error.to_string(),
        "cannot describe a Slang module: Slang failed on the ray generation entry point `castRays`:
error 30019"
    );
    assert_eq!(error.diagnostics().as_str(), "error 30019");
}

#[test]
#[should_panic(expected = "internal error: a handle names a pointee")]
fn a_handle_of_a_missing_pointee_is_an_internal_error_in_the_description() {
    let handle = HandleType::Buffer {
        access: Access::ReadOnly,
        pointee: 0,
    };
    drop(slang_handle_type(&handle, &[]));
}

#[test]
#[should_panic(expected = "internal error: a handle names a pointee")]
fn a_handle_of_a_missing_pointee_is_an_internal_error_in_the_layout() {
    let handle = layout::HandleType::Buffer {
        access: layout::Access::ReadOnly,
        stride: 4,
        pointee: 0,
    };
    drop(slang_layout_handle(&handle, &[]));
}

#[test]
fn a_handle_has_one_name_in_the_description_and_in_the_layout() {
    let (element, declared) = (
        |scalar, components| ElementType::Plain { scalar, components },
        |scalar, components| layout::ElementType::Plain { scalar, components },
    );
    let named = "half2".to_owned();
    let lamp = "Lamp".to_owned();
    let pairs = [
        (
            element(Scalar::Uint32, 1),
            declared(layout::Scalar::Uint32, 1),
            "uint",
        ),
        (
            element(Scalar::Float32, 3),
            declared(layout::Scalar::Float32, 3),
            "float3",
        ),
        (
            ElementType::OtherPlain {
                name: named.clone(),
            },
            layout::ElementType::OtherPlain { name: named },
            "half2",
        ),
        (
            ElementType::Structure(Structure {
                name: lamp.clone(),
                size: 4,
                fields: Vec::new(),
            }),
            layout::ElementType::Structure(layout::Structure {
                name: lamp,
                size: 4,
                fields: Vec::new(),
            }),
            "Lamp",
        ),
        (
            ElementType::Composite,
            layout::ElementType::Composite,
            "matrix or array",
        ),
        (
            ElementType::Handle(HandleType::Buffer {
                access: Access::ReadWrite,
                pointee: 0,
            }),
            layout::ElementType::Handle(layout::HandleType::Buffer {
                access: layout::Access::ReadWrite,
                stride: 4,
                pointee: 0,
            }),
            "DescriptorHandle<RWStructuredBuffer<uint>>",
        ),
        (
            ElementType::Handle(HandleType::Texture),
            layout::ElementType::Handle(layout::HandleType::Texture),
            "DescriptorHandle<Texture2D>",
        ),
        (
            ElementType::Handle(HandleType::Sampler),
            layout::ElementType::Handle(layout::HandleType::Sampler),
            "DescriptorHandle<SamplerState>",
        ),
        (
            ElementType::Handle(HandleType::AccelerationStructure),
            layout::ElementType::Handle(layout::HandleType::AccelerationStructure),
            "DescriptorHandle<RaytracingAccelerationStructure>",
        ),
    ];
    let mut described = Vec::new();
    let mut laid_out = Vec::new();
    let mut found = Vec::new();
    for (element, declared, name) in pairs {
        described.push(Pointee {
            element,
            packed: None,
        });
        laid_out.push(declared);
        found.push(format!("DescriptorHandle<StructuredBuffer<{name}>>"));
    }
    for (pointee, name) in found.iter().enumerate() {
        let handle = HandleType::Buffer {
            access: Access::ReadOnly,
            pointee,
        };
        assert_eq!(slang_handle_type(&handle, &described), *name);
        let handle = layout::HandleType::Buffer {
            access: layout::Access::ReadOnly,
            stride: 4,
            pointee,
        };
        assert_eq!(slang_layout_handle(&handle, &laid_out), *name);
    }
}
