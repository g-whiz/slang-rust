use std::path::PathBuf;

use slango::__private::{
    Access, ElementType, Field, FieldType, HandleType, Interface, KernelInterface, LoadedModule,
    Parameter, ParameterKind, Precompiled, RayTracingEntryPoint, RayTracingInterface,
    RayTracingStage, Scalar, Shape, Structure, UniformStructure, ValueType,
};

use super::super::tests::{outside_helpers, rhi_form, wgpu_form};
use crate::{ErrorKind, generate_precompiled};

fn value(scalar: Scalar, shape: Shape) -> ValueType {
    ValueType { scalar, shape }
}

fn float(length: u32) -> ValueType {
    if length == 1 {
        value(Scalar::Float32, Shape::Scalar)
    } else {
        value(Scalar::Float32, Shape::Vector { length })
    }
}

fn field(name: &str, offset: u64, ty: FieldType) -> Field {
    Field {
        name: name.to_owned(),
        offset,
        ty,
    }
}

fn plain(name: &str, offset: u64, ty: ValueType) -> Field {
    field(name, offset, FieldType::Value(ty))
}

fn structure(name: &str, size: u64, fields: Vec<Field>) -> Structure {
    Structure {
        name: name.to_owned(),
        size,
        fields,
    }
}

/// The structure `Particle`: a `float3`, a `float`, and a `float2` at the
/// offsets 0, 12, and 16, with 8 bytes of tail padding.
fn particle() -> Structure {
    structure(
        "Particle",
        32,
        vec![
            plain("position", 0, float(3)),
            plain("mass", 12, float(1)),
            plain("velocity", 16, float(2)),
        ],
    )
}

fn motion() -> Structure {
    structure(
        "Motion",
        16,
        vec![plain("velocity", 0, float(2)), plain("drag", 8, float(1))],
    )
}

/// The structure `Body`, which holds `Motion` after a gap of 4 bytes.
fn body() -> Structure {
    structure(
        "Body",
        48,
        vec![
            plain("position", 0, float(3)),
            field("motion", 16, FieldType::Structure(motion())),
            plain("id", 32, value(Scalar::Uint32, Shape::Scalar)),
        ],
    )
}

fn buffer(path: &str, element: Structure) -> Parameter {
    Parameter {
        path: path.to_owned(),
        kind: ParameterKind::Buffer {
            access: Access::ReadWrite,
            packed: Some(element.clone()),
            element: ElementType::Structure(element),
            used: true,
        },
    }
}

fn leaf(path: &str, ty: ValueType) -> Parameter {
    Parameter {
        path: path.to_owned(),
        kind: ParameterKind::Value(ty),
    }
}

fn uniform(path: &str, name: &str) -> UniformStructure {
    UniformStructure {
        path: path.to_owned(),
        name: name.to_owned(),
    }
}

fn kernel(name: &str, parameters: Vec<Parameter>) -> KernelInterface {
    KernelInterface {
        name: name.to_owned(),
        thread_group_size: [64, 1, 1],
        parameters,
        structures: Vec::new(),
        uses_bindless: false,
    }
}

fn with_structures(
    mut kernel: KernelInterface,
    structures: Vec<UniformStructure>,
) -> KernelInterface {
    kernel.structures = structures;
    kernel
}

fn precompiled(kernels: Vec<KernelInterface>) -> Precompiled {
    Precompiled {
        interface: Interface {
            kernels,
            dependencies: vec![PathBuf::from("/tmp/shaders/structs.slang")],
            modules: vec![LoadedModule {
                name: "structs".to_owned(),
                path: PathBuf::from("/tmp/shaders/structs.slang"),
                files: vec![PathBuf::from("/tmp/shaders/structs.slang")],
            }],
            ray_tracing: RayTracingInterface {
                entry_points: Vec::new(),
                parameters: Vec::new(),
                structures: Vec::new(),
            },
            pointees: Vec::new(),
        },
        encoded: vec![1, 2, 3],
    }
}

fn format(kernels: Vec<KernelInterface>) -> String {
    let tokens = generate_precompiled(&precompiled(kernels)).expect("the bindings");
    super::super::pretty::unparse(tokens)
}

fn error(kernels: Vec<KernelInterface>) -> (ErrorKind, String) {
    let error = generate_precompiled(&precompiled(kernels)).expect_err("the generator rejects it");
    (error.kind(), error.to_string())
}

fn assert_contains(text: &str, lines: &[&str]) {
    for line in lines {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

/// Returns a buffer of `element` whose packed layout is `packed`.
fn packed_buffer(path: &str, element: Structure, packed: Structure) -> Parameter {
    Parameter {
        path: path.to_owned(),
        kind: ParameterKind::Buffer {
            access: Access::ReadWrite,
            element: ElementType::Structure(element),
            packed: Some(packed),
            used: true,
        },
    }
}

/// The structure `Particle` of [`particle`] in the packed layout, with no
/// tail padding.
fn packed_particle() -> Structure {
    let mut packed = particle();
    packed.size = 24;
    packed
}

#[test]
fn an_element_gets_fields_at_its_offsets_with_tail_padding_and_layout_assertions() {
    let text = format(vec![kernel("step", vec![buffer("particles", particle())])]);
    assert!(
        text.contains("pub particles: &'a ::slango::Buffer<Particle>,"),
        "{text}"
    );
    assert_contains(
        &wgpu_form(&text),
        &[
            "#[repr(C)]\n#[derive(Clone, Copy, Debug, PartialEq)]\npub struct Particle {\n    /// The field `position` of the Slang structure.\n    pub position: [f32; 3],\n    /// The field `mass` of the Slang structure.\n    pub mass: f32,\n    /// The field `velocity` of the Slang structure.\n    pub velocity: [f32; 2],\n    _padding0: [u8; 8],\n}",
            "pub const fn new(position: [f32; 3], mass: f32, velocity: [f32; 2]) -> Self {\n        Self {\n            position,\n            mass,\n            velocity,\n            _padding0: [0; 8],\n        }\n    }",
            "::core::mem::size_of:: < Particle > () == 32,",
            "::core::mem::offset_of!(Particle, position) == 0,",
            "::core::mem::offset_of!(Particle, mass) == 12,",
            "::core::mem::offset_of!(Particle, velocity) == 16,",
            "impl ::slango::__private::StructElement for Particle {\n    const SLANG_NAME: &'static str = \"Particle\";\n    const STRIDE: usize = 32;\n    const FIELDS: &'static [::slango::__private::StructField] = &[\n        ::slango::__private::StructField {\n            name: \"position\",\n            offset: 0,\n            ty: ::slango::__private::StructFieldType::Plain(\"float3\"),\n        },\n        ::slango::__private::StructField {\n            name: \"mass\",\n            offset: 12,\n            ty: ::slango::__private::StructFieldType::Plain(\"float\"),\n        },\n        ::slango::__private::StructField {\n            name: \"velocity\",\n            offset: 16,\n            ty: ::slango::__private::StructFieldType::Plain(\"float2\"),\n        },\n    ];",
        ],
    );
}

#[test]
fn each_backend_gets_the_element_form_of_its_layout_inside_its_helper_macro() {
    let text = format(vec![kernel(
        "step",
        vec![packed_buffer("particles", particle(), packed_particle())],
    )]);
    let (wgpu, rhi) = (wgpu_form(&text), rhi_form(&text));
    for form in [&wgpu, &rhi] {
        assert_eq!(form.matches("pub struct Particle {").count(), 1, "{text}");
        assert_contains(
            form,
            &[
                "pub const fn new(position: [f32; 3], mass: f32, velocity: [f32; 2]) -> Self {",
                "::core::mem::offset_of!(Particle, velocity) == 16,",
                "impl ::slango::__private::StructElement for Particle {",
            ],
        );
    }
    assert_contains(
        &wgpu,
        &[
            "_padding0: [u8; 8],",
            "::core::mem::size_of:: < Particle > () == 32,",
            "const STRIDE: usize = 32;",
            "out.extend_from_slice(&[0_u8; 8]);",
        ],
    );
    assert_contains(
        &rhi,
        &[
            "pub velocity: [f32; 2],\n    _padding0: [u8; 0],\n}",
            "/// Returns the structure with the given fields.\n    #[must_use]",
            "velocity,\n            _padding0: [],\n        }",
            "The layout has no padding, and a private field of zero size rules out a struct expression",
            "::core::mem::size_of:: < Particle > () == 24,",
            "const STRIDE: usize = 24;",
            "if bytes.len() != 24 {",
        ],
    );
    assert!(!rhi.contains("[0_u8;"), "{rhi}");
    assert!(!rhi.contains("private fields hold the padding"), "{rhi}");
    assert!(
        wgpu.contains("private fields hold the padding") && !wgpu.contains("zero size"),
        "{wgpu}"
    );
    assert!(
        wgpu.contains("std430 layout") && rhi.contains("packed layout"),
        "{text}"
    );
    assert!(
        !outside_helpers(&text).contains("pub struct Particle"),
        "{text}"
    );
}

#[test]
fn the_fields_of_an_element_list_each_nested_field_by_its_path_and_its_offset_from_the_start() {
    let text = format(vec![kernel("settle", vec![buffer("bodies", body())])]);
    assert_contains(
        &wgpu_form(&text),
        &[
            "name: \"motion\",\n            offset: 16,",
            "name: \"motion.velocity\",\n            offset: 16,",
            "name: \"motion.drag\",\n            offset: 24,",
            "name: \"id\",\n            offset: 32,",
        ],
    );
}

#[test]
fn an_element_without_a_packed_layout_or_with_other_packed_fields_is_unsupported() {
    let mut without = buffer("particles", particle());
    if let ParameterKind::Buffer { packed, .. } = &mut without.kind {
        *packed = None;
    }
    assert_eq!(
        error(vec![kernel("step", vec![without])]),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the parameter `particles` of the kernel `step` is not supported, because Slang reports no packed layout of the structure `Particle`".to_owned()
        )
    );
    let mut renamed = packed_particle();
    if let Some(field) = renamed.fields.first_mut() {
        field.name = "place".to_owned();
    }
    assert_eq!(
        error(vec![kernel(
            "step",
            vec![packed_buffer("particles", particle(), renamed)]
        )]),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the parameter `particles` of the kernel `step` is not supported, because Slang gives the structure `Particle` other fields in the packed layout".to_owned()
        )
    );
}

#[test]
fn write_bytes_appends_each_scalar_and_zero_padding_in_the_order_of_the_offsets() {
    let text = format(vec![kernel("step", vec![buffer("particles", particle())])]);
    assert_contains(
        &wgpu_form(&text),
        &[
            "fn write_bytes(&self, out: &mut ::std::vec::Vec<u8>) {\n        for item0 in self.position {\n            out.extend_from_slice(&item0.to_le_bytes());\n        }\n        out.extend_from_slice(&self.mass.to_le_bytes());\n        for item0 in self.velocity {\n            out.extend_from_slice(&item0.to_le_bytes());\n        }\n        out.extend_from_slice(&[0_u8; 8]);\n    }",
        ],
    );
}

#[test]
fn read_bytes_reads_each_scalar_at_its_offset_after_checking_the_length() {
    let text = format(vec![kernel("step", vec![buffer("particles", particle())])]);
    assert_contains(
        &wgpu_form(&text),
        &[
            "if bytes.len() != 32 {\n            return ::core::option::Option::None;\n        }",
            "position: [\n                f32::from_le_bytes(*bytes.get(0..)?.first_chunk()?),\n                f32::from_le_bytes(*bytes.get(4..)?.first_chunk()?),\n                f32::from_le_bytes(*bytes.get(8..)?.first_chunk()?),\n            ],",
            "mass: f32::from_le_bytes(*bytes.get(12..)?.first_chunk()?),",
            "f32::from_le_bytes(*bytes.get(20..)?.first_chunk()?),\n            ],\n            _padding0: [0; 8],",
        ],
    );
}

#[test]
fn a_gap_between_fields_gets_its_own_padding_and_an_array_is_read_at_its_stride() {
    let grid = value(
        Scalar::Int32,
        Shape::Array {
            length: 2,
            stride: 8,
            element: Box::new(Shape::Array {
                length: 2,
                stride: 4,
                element: Box::new(Shape::Scalar),
            }),
        },
    );
    let gap = structure(
        "Gap",
        32,
        vec![
            plain("weight", 0, float(1)),
            plain(
                "colour",
                16,
                value(Scalar::Uint32, Shape::Vector { length: 4 }),
            ),
        ],
    );
    let grid = structure("Grid", 16, vec![plain("cells", 0, grid)]);
    let text = format(vec![kernel(
        "main",
        vec![buffer("gaps", gap), buffer("grids", grid)],
    )]);
    assert_contains(
        &wgpu_form(&text),
        &[
            "pub weight: f32,\n    _padding0: [u8; 12],\n    /// The field `colour` of the Slang structure.\n    pub colour: [u32; 4],\n}",
            "out.extend_from_slice(&self.weight.to_le_bytes());\n        out.extend_from_slice(&[0_u8; 12]);\n        for item0 in self.colour {",
            "pub cells: [[i32; 2]; 2],\n    _padding0: [u8; 0],\n}",
            "ty: ::slango::__private::StructFieldType::Plain(\"int[2][2]\"),",
            "ty: ::slango::__private::StructFieldType::Plain(\"uint4\"),",
            "for item0 in self.cells {\n            for item1 in item0 {\n                out.extend_from_slice(&item1.to_le_bytes());\n            }\n        }",
            "i32::from_le_bytes(*bytes.get(12..)?.first_chunk()?),\n                ],\n            ],",
        ],
    );
}

#[test]
fn a_nested_element_is_its_own_struct_written_and_read_through_its_implementation() {
    let text = format(vec![kernel("settle", vec![buffer("bodies", body())])]);
    assert_contains(
        &wgpu_form(&text),
        &[
            "pub struct Motion {",
            "pub position: [f32; 3],\n    _padding0: [u8; 4],\n    /// The field `motion` of the Slang structure.\n    pub motion: Motion,\n    /// The field `id` of the Slang structure.\n    pub id: u32,\n    _padding1: [u8; 12],\n}",
            "::core::mem::offset_of!(Body, motion) == 16,",
            "::slango::__private::StructElement::write_bytes(&self.motion, out);",
            "motion: <Motion as ::slango::__private::StructElement>::read_bytes(\n                bytes.get(16..32)?,\n            )?,",
            "impl ::slango::__private::StructElement for Motion {",
        ],
    );
    assert!(
        text.find("pub struct Motion").unwrap() < text.find("pub struct Body").unwrap(),
        "{text}"
    );
}

#[test]
fn a_structure_that_two_kernels_and_a_nested_field_use_is_emitted_once() {
    let text = format(vec![
        kernel("push", vec![buffer("motions", motion())]),
        kernel("settle", vec![buffer("bodies", body())]),
        kernel("again", vec![buffer("bodies", body())]),
    ]);
    for form in [wgpu_form(&text), rhi_form(&text)] {
        assert_eq!(form.matches("pub struct Motion {").count(), 1, "{text}");
        assert_eq!(form.matches("pub struct Body {").count(), 1, "{text}");
    }
    assert_contains(
        &text,
        &[
            "pub motions: &'a ::slango::Buffer<Motion>,",
            "pub bodies: &'a ::slango::Buffer<Body>,",
        ],
    );
}

fn light_leaves(path: &str) -> Vec<Parameter> {
    vec![
        leaf(&format!("{path}.colour"), float(3)),
        leaf(&format!("{path}.intensity"), float(1)),
    ]
}

/// A kernel with `uniform Params params`, whose structure `Params` holds a
/// `float`, a nested `Light`, a `bool`, and a matrix.
fn shade() -> KernelInterface {
    let mut parameters = vec![leaf("params.scale", float(1))];
    parameters.extend(light_leaves("params.light"));
    parameters.push(leaf("params.enabled", value(Scalar::Bool, Shape::Scalar)));
    parameters.push(leaf(
        "params.rotation",
        value(
            Scalar::Float32,
            Shape::Matrix {
                rows: 2,
                columns: 2,
            },
        ),
    ));
    parameters.push(leaf("count", value(Scalar::Uint32, Shape::Scalar)));
    with_structures(
        kernel("shade", parameters),
        vec![
            uniform("params", "Params"),
            uniform("params.light", "Light"),
        ],
    )
}

#[test]
fn a_uniform_structure_is_a_plain_struct_whose_leaves_are_set_by_their_paths() {
    let text = format(vec![shade()]);
    assert_contains(
        &text,
        &[
            "/// A dispatch sets each field of the value by its path, so the\n/// struct has no padding.\n///\n/// Create a value with [`Self::new`], or change the fields of the\n/// value of [`Default`](::core::default::Default). A struct\n/// expression stops compiling when a structured buffer of the\n/// shader takes the structure as its element, because the struct\n/// then has private fields.\n#[derive(Clone, Copy, Debug, PartialEq)]\npub struct Params {\n    /// The field `scale` of the Slang structure.\n    pub scale: f32,\n    /// The field `light` of the Slang structure.\n    pub light: Light,\n    /// The field `enabled` of the Slang structure.\n    pub enabled: bool,\n    /// The field `rotation` of the Slang structure.\n    pub rotation: [[f32; 2]; 2],\n}",
            "pub const fn new(\n        scale: f32,\n        light: Light,\n        enabled: bool,\n        rotation: [[f32; 2]; 2],\n    ) -> Self {",
            "pub struct Light {\n    /// The field `colour` of the Slang structure.\n    pub colour: [f32; 3],\n    /// The field `intensity` of the Slang structure.\n    pub intensity: f32,\n}",
            "pub struct ShadeArgs {\n    /// The value of the parameter `params`, whose fields the call sets one by one.\n    pub params: Params,\n    /// The value of the parameter `count`.\n    pub count: u32,\n}",
            ".set(\"params.scale\", args.params.scale)\n            .set(\"params.light.colour\", args.params.light.colour)\n            .set(\"params.light.intensity\", args.params.light.intensity)\n            .set(\"params.enabled\", args.params.enabled)\n            .set(\"params.rotation\", args.params.rotation)\n            .set(\"count\", args.count)",
        ],
    );
    assert!(!text.contains("repr(C)"), "{text}");
    assert!(!text.contains("StructElement"), "{text}");
}

#[test]
fn every_struct_has_a_default_with_zero_in_every_scalar() {
    let table = Shape::Array {
        length: 40,
        stride: 8,
        element: Box::new(Shape::Vector { length: 2 }),
    };
    let table = structure(
        "Table",
        320,
        vec![plain("cells", 0, value(Scalar::Uint32, table))],
    );
    let text = format(vec![
        shade(),
        kernel(
            "settle",
            vec![buffer("bodies", body()), buffer("tables", table)],
        ),
    ]);
    let outside = outside_helpers(&text);
    for (name, arguments) in [
        (
            "Params",
            "0.0, ::core::default::Default::default(), false, [[0.0; 2]; 2]",
        ),
        ("Light", "[0.0; 3], 0.0"),
        ("Body", "[0.0; 3], ::core::default::Default::default(), 0"),
        ("Motion", "[0.0; 2], 0.0"),
        ("Table", "[[0; 2]; 40]"),
    ] {
        let start = format!("impl ::core::default::Default for {name} {{\n");
        let (_, rest) = outside.split_once(&start).expect("the default");
        let (block, _) = rest.split_once("\n}\n").expect("the end of the default");
        let compact = |text: &str| text.split_whitespace().collect::<String>();
        assert!(
            compact(block).contains(&compact(&format!("Self::new({arguments})"))),
            "{block}"
        );
    }
}

#[test]
fn a_struct_without_a_float_in_it_or_in_a_nested_struct_has_total_equality_and_a_hash() {
    let count = || plain("count", 0, value(Scalar::Uint32, Shape::Scalar));
    let holder = |name: &str, inner: Structure| {
        structure(
            name,
            4,
            vec![field("inner", 0, FieldType::Structure(inner))],
        )
    };
    let whole = structure("Whole", 4, vec![count()]);
    let real = structure("Real", 4, vec![plain("mass", 0, float(1))]);
    let text = format(vec![
        kernel(
            "main",
            vec![
                buffer("wholes", holder("WholeHolder", whole)),
                buffer("reals", holder("RealHolder", real)),
            ],
        ),
        with_structures(
            kernel(
                "other",
                vec![
                    leaf("flags.enabled", value(Scalar::Bool, Shape::Scalar)),
                    leaf("flags.id", value(Scalar::Int32, Shape::Scalar)),
                    leaf("tint.colour", float(3)),
                ],
            ),
            vec![uniform("flags", "Flags"), uniform("tint", "Tint")],
        ),
    ]);
    for (name, total, count) in [
        ("Whole", true, 2),
        ("WholeHolder", true, 2),
        ("Real", false, 2),
        ("RealHolder", false, 2),
        ("Flags", true, 1),
        ("Tint", false, 1),
    ] {
        let traits = if total { ", Eq, Hash" } else { "" };
        let forms = [wgpu_form(&text), rhi_form(&text), outside_helpers(&text)].concat();
        let line =
            format!("#[derive(Clone, Copy, Debug, PartialEq{traits})]\npub struct {name} {{");
        assert_eq!(forms.matches(&line).count(), count, "{line}\n{text}");
    }
}

#[test]
fn the_structure_of_a_constant_buffer_is_one_argument_set_by_the_paths_of_its_fields() {
    let mut parameters = vec![leaf("block.scale", float(1))];
    parameters.extend(light_leaves("block.light"));
    let text = format(vec![with_structures(
        kernel("tint", parameters),
        vec![
            uniform("block", "Settings"),
            uniform("block.light", "Light"),
        ],
    )]);
    assert_contains(
        &text,
        &[
            "pub scale: f32,\n    /// The field `light` of the Slang structure.\n    pub light: Light,\n}",
            "pub block: Settings,\n}",
            ".set(\"block.scale\", args.block.scale)",
            ".set(\"block.light.colour\", args.block.light.colour)",
        ],
    );
    assert!(!text.contains("block_"), "{text}");
}

#[test]
fn a_uniform_structure_inside_a_constant_buffer_without_a_struct_is_named_by_its_whole_path() {
    let mut parameters = vec![leaf("settings.tint", float(4))];
    parameters.extend(light_leaves("settings.light"));
    let text = format(vec![with_structures(
        kernel("tint", parameters),
        vec![uniform("settings.light", "Light")],
    )]);
    assert_contains(
        &text,
        &[
            "pub settings_tint: [f32; 4],\n    /// The value of the parameter `settings.light`, whose fields the call sets one by one.\n    pub settings_light: Light,",
            ".set(\"settings.light.intensity\", args.settings_light.intensity)",
        ],
    );
}

#[test]
fn an_element_that_is_also_a_uniform_value_is_emitted_once_in_the_element_form() {
    let light = structure(
        "Light",
        16,
        vec![
            plain("colour", 0, float(3)),
            plain("intensity", 12, float(1)),
        ],
    );
    let uniform_light = with_structures(
        kernel("glow", light_leaves("extra")),
        vec![uniform("extra", "Light")],
    );
    for kernels in [
        vec![
            kernel("lit", vec![buffer("lights", light.clone())]),
            uniform_light.clone(),
        ],
        vec![
            uniform_light.clone(),
            kernel("lit", vec![buffer("lights", light.clone())]),
        ],
    ] {
        let text = format(kernels);
        assert_eq!(text.matches("pub struct Light {").count(), 2, "{text}");
        for form in [wgpu_form(&text), rhi_form(&text)] {
            assert_contains(
                &form,
                &[
                    "#[repr(C)]\n#[derive(Clone, Copy, Debug, PartialEq)]\npub struct Light {",
                    "impl ::slango::__private::StructElement for Light {",
                ],
            );
        }
        assert_contains(
            &text,
            &[
                "pub extra: Light,",
                ".set(\"extra.intensity\", args.extra.intensity)",
            ],
        );
    }
}

#[test]
fn a_uniform_structure_without_leaves_still_gets_its_field() {
    let text = format(vec![with_structures(
        kernel(
            "main",
            vec![leaf("count", value(Scalar::Uint32, Shape::Scalar))],
        ),
        vec![uniform("marker", "Marker")],
    )]);
    assert_contains(
        &text,
        &[
            "pub struct Marker {}",
            "pub count: u32,\n    /// The value of the parameter `marker`, whose fields the call sets one by one.\n    pub marker: Marker,\n}",
        ],
    );
}

fn unsupported_field(ty: FieldType) -> (ErrorKind, String) {
    error(vec![kernel(
        "step",
        vec![buffer(
            "particles",
            structure(
                "Particle",
                16,
                vec![plain("mass", 0, float(1)), field("extra", 4, ty)],
            ),
        )],
    )])
}

fn unsupported_message(what: &str) -> (ErrorKind, String) {
    (
        ErrorKind::Unsupported,
        format!(
            "cannot generate the bindings: the parameter `particles` of the kernel `step` is not supported, because the field `extra` of the structure `Particle` is {what}, which a generated struct does not support"
        ),
    )
}

#[test]
fn a_bool_field_of_an_element_is_unsupported() {
    assert_eq!(
        unsupported_field(FieldType::Value(value(Scalar::Bool, Shape::Scalar))),
        unsupported_message("a `bool`")
    );
    assert_eq!(
        unsupported_field(FieldType::Value(value(
            Scalar::Bool,
            Shape::Vector { length: 2 }
        ))),
        unsupported_message("made of `bool` values")
    );
}

#[test]
fn a_matrix_field_of_an_element_is_unsupported() {
    assert_eq!(
        unsupported_field(FieldType::Value(value(
            Scalar::Float32,
            Shape::Matrix {
                rows: 2,
                columns: 2
            }
        ))),
        unsupported_message("a matrix")
    );
}

#[test]
fn an_array_field_whose_stride_exceeds_its_element_is_unsupported() {
    let array = Shape::Array {
        length: 2,
        stride: 16,
        element: Box::new(Shape::Vector { length: 3 }),
    };
    assert_eq!(
        unsupported_field(FieldType::Value(value(Scalar::Float32, array))),
        unsupported_message(
            "an array whose stride of 16 bytes differs from the 12 bytes of its element"
        )
    );
}

#[test]
fn a_field_of_a_16_bit_or_64_bit_scalar_or_an_array_of_structures_is_unsupported() {
    for name in ["half", "vector<double,2>", "uint64_t", "Motion[2]"] {
        assert_eq!(
            unsupported_field(FieldType::Other {
                name: name.to_owned()
            }),
            unsupported_message(&format!("of the type `{name}`"))
        );
    }
}

#[test]
fn an_unsupported_field_of_a_nested_structure_names_the_nested_structure() {
    let inner = structure(
        "Motion",
        16,
        vec![plain("alive", 0, value(Scalar::Bool, Shape::Scalar))],
    );
    let outer = structure(
        "Body",
        16,
        vec![field("motion", 0, FieldType::Structure(inner))],
    );
    assert_eq!(
        error(vec![kernel("settle", vec![buffer("bodies", outer)])]),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the parameter `bodies` of the kernel `settle` is not supported, because the field `alive` of the structure `Motion` is a `bool`, which a generated struct does not support".to_owned()
        )
    );
}

#[test]
fn an_element_of_0_bytes_or_with_overlapping_fields_is_unsupported() {
    let message = |reason: &str| {
        (
            ErrorKind::Unsupported,
            format!(
                "cannot generate the bindings: the parameter `particles` of the kernel `step` is not supported, because {reason}"
            ),
        )
    };
    assert_eq!(
        error(vec![kernel(
            "step",
            vec![buffer("particles", structure("Empty", 0, Vec::new()))]
        )]),
        message("it is a structured buffer of the structure `Empty`, whose size is 0 bytes")
    );
    assert_eq!(
        error(vec![kernel(
            "step",
            vec![buffer(
                "particles",
                structure(
                    "Particle",
                    16,
                    vec![plain("position", 0, float(3)), plain("mass", 8, float(1))]
                )
            )]
        )]),
        message(
            "the field `mass` of the structure `Particle` is at the offset 8, inside the field before it, which a generated struct does not support"
        )
    );
}

#[test]
fn an_element_whose_size_ends_before_its_last_field_is_unsupported() {
    assert_eq!(
        error(vec![kernel(
            "step",
            vec![buffer(
                "particles",
                structure(
                    "Particle",
                    8,
                    vec![plain("mass", 0, float(1)), plain("velocity", 4, float(2))]
                )
            )]
        )]),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the parameter `particles` of the kernel `step` is not supported, because the structure `Particle` has a size of 8 bytes, which ends before its last field".to_owned()
        )
    );
}

fn image(path: &str) -> Parameter {
    Parameter {
        path: path.to_owned(),
        kind: ParameterKind::Texture {
            access: Access::ReadOnly,
            name: "Texture2D".to_owned(),
            scalar: Scalar::Float32,
        },
    }
}

#[test]
fn a_resource_inside_a_uniform_structure_is_unsupported() {
    let kernel = with_structures(
        kernel(
            "sample",
            vec![leaf("material.scale", float(1)), image("material.image")],
        ),
        vec![uniform("material", "Material")],
    );
    assert_eq!(
        error(vec![kernel]),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the parameter `material.image` of the kernel `sample` is not supported, because it is a resource inside the structure `Material`, which a generated struct does not hold, so declare it outside the structure".to_owned()
        )
    );
}

#[test]
fn a_resource_in_a_buffer_inside_a_uniform_structure_is_unsupported() {
    let kernel = with_structures(
        kernel(
            "sample",
            vec![
                leaf("scene.bias", float(1)),
                leaf("scene.material.scale", float(1)),
                image("scene.material.image"),
            ],
        ),
        vec![uniform("scene", "Scene")],
    );
    assert_eq!(
        error(vec![kernel]),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the parameter `scene.material.image` of the kernel `sample` is not supported, because it is a resource inside the structure `Scene`, which a generated struct does not hold, so declare it outside the structure".to_owned()
        )
    );
}

#[test]
fn a_resource_two_levels_deep_in_a_uniform_structure_is_unsupported() {
    let kernel = with_structures(
        kernel(
            "sample",
            vec![
                leaf("scene.bias", float(1)),
                leaf("scene.object.weight", float(1)),
                leaf("scene.object.material.scale", float(1)),
                image("scene.object.material.image"),
            ],
        ),
        vec![uniform("scene", "Scene"), uniform("scene.object", "Object")],
    );
    let (kind, text) = error(vec![kernel]);
    assert_eq!(kind, ErrorKind::Unsupported);
    assert!(
        text.contains("the parameter `scene.object.material.image` of the kernel `sample`"),
        "{text}"
    );
}

#[test]
fn a_value_beside_a_structure_in_a_buffer_inside_a_uniform_structure_is_unsupported() {
    let kernel = with_structures(
        kernel(
            "sample",
            vec![
                leaf("scene.bias", float(1)),
                leaf("scene.object.weight", float(1)),
                leaf("scene.object.material.scale", float(1)),
            ],
        ),
        vec![
            uniform("scene", "Scene"),
            uniform("scene.object.material", "Material"),
        ],
    );
    assert_eq!(
        error(vec![kernel]),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the parameter `scene.object.weight` of the kernel `sample` is not supported, because it is in a buffer that holds more than plain values inside the structure `Scene`, which a generated struct does not hold, so declare the buffer outside the structure".to_owned()
        )
    );
}

#[test]
fn an_unused_resource_at_any_depth_inside_a_uniform_structure_is_left_out() {
    for path in ["scene.unused", "scene.world.unused"] {
        for kind in [
            ParameterKind::AccelerationStructure { used: false },
            ParameterKind::UnusedCooperativeMatrix,
        ] {
            let unused = Parameter {
                path: path.to_owned(),
                kind,
            };
            let kernel = with_structures(
                kernel("sample", vec![leaf("scene.bias", float(1)), unused]),
                vec![uniform("scene", "Scene")],
            );
            let text = format(vec![kernel]);
            assert_contains(
                &text,
                &[
                    "pub const fn new(bias: f32) -> Self {",
                    ".set(\"scene.bias\", args.scene.bias)",
                ],
            );
            assert!(!text.contains("unused:"), "{path}\n{text}");
            assert!(!text.contains(path), "{path}\n{text}");
        }
    }
}

#[test]
fn a_keyword_field_becomes_a_raw_identifier_in_the_struct_and_in_the_call() {
    let element = structure(
        "Tagged",
        8,
        vec![
            plain("type", 0, value(Scalar::Uint32, Shape::Scalar)),
            plain("matchCount", 4, value(Scalar::Uint32, Shape::Scalar)),
        ],
    );
    let uniform_kernel = with_structures(
        kernel(
            "pick",
            vec![
                leaf("filter.type", value(Scalar::Uint32, Shape::Scalar)),
                leaf("filter.matchCount", value(Scalar::Uint32, Shape::Scalar)),
            ],
        ),
        vec![uniform("filter", "Tagged")],
    );
    let text = format(vec![
        kernel("tag", vec![buffer("tags", element)]),
        uniform_kernel,
    ]);
    assert_contains(
        &text,
        &[
            "pub r#type: u32,",
            "pub match_count: u32,",
            "::core::mem::offset_of!(Tagged, r#type) == 0,",
            "::core::mem::offset_of!(Tagged, match_count) == 4,",
            ".set(\"filter.type\", args.filter.r#type)",
            ".set(\"filter.matchCount\", args.filter.match_count)",
        ],
    );
}

#[test]
fn two_fields_with_one_rust_name_conflict() {
    let element = structure(
        "Pair",
        8,
        vec![plain("fooBar", 0, float(1)), plain("foo_bar", 4, float(1))],
    );
    assert_eq!(
        error(vec![kernel("main", vec![buffer("pairs", element)])]),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the field `fooBar` of the structure `Pair` and the field `foo_bar` of the structure `Pair` both become the Rust name `foo_bar`".to_owned()
        )
    );
}

#[test]
fn a_uniform_structure_named_like_a_parameter_conflicts() {
    let with_leaf = with_structures(
        kernel(
            "main",
            vec![
                leaf("cb.params.scale", float(1)),
                leaf("cb_params", float(1)),
            ],
        ),
        vec![uniform("cb.params", "Params")],
    );
    let without_leaves = with_structures(
        kernel("main", vec![leaf("Marker", float(1))]),
        vec![uniform("marker", "Marker")],
    );
    for (kernel, detail) in [
        (
            with_leaf,
            "the parameter `cb.params` of the kernel `main` and the parameter `cb_params` of the kernel `main` both become the Rust name `cb_params`",
        ),
        (
            without_leaves,
            "the parameter `Marker` of the kernel `main` and the parameter `marker` of the kernel `main` both become the Rust name `marker`",
        ),
    ] {
        assert_eq!(
            error(vec![kernel]),
            (
                ErrorKind::NameConflict,
                format!("cannot name an item of the bindings: {detail}")
            )
        );
    }
}

#[test]
fn a_leaf_inside_a_uniform_structure_that_cannot_be_a_rust_identifier_conflicts() {
    let kernel = with_structures(
        kernel("main", vec![leaf("params.super", float(1))]),
        vec![uniform("params", "Params")],
    );
    assert_eq!(
        error(vec![kernel]),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the parameter `params.super` of the kernel `main` becomes the Rust name `super`, which is not a Rust identifier".to_owned()
        )
    );
}

/// A kernel that the generator leaves out, because it uses an acceleration
/// structure and a texture in a buffer inside the structure `Scene`, with
/// `parameters` and `structures` of its own.
fn left_out(
    mut parameters: Vec<Parameter>,
    mut structures: Vec<UniformStructure>,
) -> KernelInterface {
    parameters.extend([
        Parameter {
            path: "world".to_owned(),
            kind: ParameterKind::AccelerationStructure { used: true },
        },
        leaf("scene.bias", float(1)),
        image("scene.material.image"),
    ]);
    structures.push(uniform("scene", "Scene"));
    with_structures(kernel("trace", parameters), structures)
}

fn assert_lacks(text: &str, names: &[&str]) {
    for name in names {
        assert!(!text.contains(name), "{name}\n{text}");
    }
}

#[test]
fn a_kernel_that_is_left_out_leaves_the_structs_of_its_values_and_elements() {
    let mut parameters = vec![buffer("bodies", body())];
    parameters.extend(light_leaves("scene.light"));
    parameters.extend([leaf("material.scale", float(1)), image("material.image")]);
    let text = format(vec![left_out(
        parameters,
        vec![
            uniform("scene.light", "Light"),
            uniform("material", "Material"),
        ],
    )]);
    assert_contains(
        &outside_helpers(&text),
        &[
            "pub const fn new(light: Light, bias: f32) -> Self {",
            "pub const fn new(colour: [f32; 3], intensity: f32) -> Self {",
        ],
    );
    assert_contains(
        &wgpu_form(&text),
        &[
            "impl ::slango::__private::StructElement for Motion {",
            "impl ::slango::__private::StructElement for Body {",
        ],
    );
    assert_lacks(&text, &["struct Trace", "struct Material"]);
}

#[test]
fn the_ray_tracing_items_that_are_left_out_leave_the_structs_of_their_structures() {
    let mut module = precompiled(Vec::new());
    let KernelInterface {
        parameters,
        structures,
        ..
    } = left_out(vec![buffer("motions", motion())], Vec::new());
    module.interface.ray_tracing = RayTracingInterface {
        entry_points: vec![RayTracingEntryPoint {
            name: "castRays".to_owned(),
            stage: RayTracingStage::RayGeneration,
            uses_bindless: false,
        }],
        parameters,
        structures,
    };
    let tokens = generate_precompiled(&module).expect("the bindings");
    let text = super::super::pretty::unparse(tokens);
    assert_contains(
        &text,
        &[
            "pub struct Motion {",
            "pub struct Scene {",
            "compile_error!",
        ],
    );
    assert_lacks(&text, &["RayTracingArgs"]);
}

#[test]
fn a_structure_of_a_kernel_that_is_left_out_gives_way_when_its_name_is_taken() {
    let other = || structure("Body", 4, vec![plain("mass", 0, float(1))]);
    let holder = structure(
        "Holder",
        48,
        vec![field("body", 0, FieldType::Structure(body()))],
    );
    let text = format(vec![
        kernel("motion", vec![buffer("data", other())]),
        left_out(
            vec![
                buffer("holders", holder),
                buffer(
                    "pairs",
                    structure("Pair<float>", 4, vec![plain("a", 0, float(1))]),
                ),
                buffer(
                    "shaders",
                    structure("Shader", 4, vec![plain("a", 0, float(1))]),
                ),
            ],
            Vec::new(),
        ),
    ]);
    assert_contains(
        &text,
        &[
            "pub const fn new(mass: f32) -> Self {",
            "pub struct Motion {\n    kernel: ::slango::Kernel,",
            "pub struct Scene {",
        ],
    );
    assert_lacks(&text, &["Holder", "Pair", "for Shader"]);
}

#[test]
fn a_structure_that_holds_one_without_a_struct_has_none_either() {
    let mut parameters = light_leaves("outer.group.light");
    parameters.push(leaf("outer.group.scale", float(1)));
    parameters.push(leaf("outer.scale", float(1)));
    let text = format(vec![
        kernel("light", vec![buffer("data", motion())]),
        left_out(
            parameters,
            vec![
                uniform("outer", "Outer"),
                uniform("outer.group", "Group"),
                uniform("outer.group.light", "Light"),
            ],
        ),
    ]);
    assert_contains(
        &text,
        &[
            "pub struct Light {\n    kernel: ::slango::Kernel,",
            "pub struct Scene {",
        ],
    );
    assert_lacks(&text, &["Group", "Outer"]);
}

#[test]
fn two_different_structures_of_one_name_in_kernels_that_are_left_out_get_no_struct() {
    let other = structure("Body", 4, vec![plain("mass", 0, float(1))]);
    let text = format(vec![
        left_out(vec![buffer("bodies", body())], Vec::new()),
        left_out(vec![buffer("bodies", other)], Vec::new()),
    ]);
    assert_contains(&text, &["pub struct Motion {", "pub struct Scene {"]);
    assert_lacks(&text, &["struct Body"]);
}

#[test]
fn a_structure_that_gets_no_struct_leaves_its_rust_name_to_another_one() {
    let different = |field| {
        let light = structure("Light_Data", 8, vec![plain(field, 0, float(2))]);
        left_out(vec![buffer("lights", light)], Vec::new())
    };
    let holding = |inner, parameter| {
        left_out(
            vec![leaf("first.scale", float(1)), parameter],
            vec![
                uniform("first", "Light_Data"),
                uniform("first.inner", inner),
            ],
        )
    };
    let named_like_padding = structure("Light_Data", 8, vec![plain("_padding0", 4, float(1))]);
    for mut kernels in [
        vec![different("x"), different("y")],
        vec![left_out(
            vec![buffer("lights", named_like_padding)],
            Vec::new(),
        )],
        vec![holding("Shader", leaf("first.inner.scale", float(1)))],
        vec![holding("Material", image("first.inner.image"))],
    ] {
        kernels.push(left_out(
            vec![leaf("second.power", float(1))],
            vec![uniform("second", "LightData")],
        ));
        assert_contains(
            &format(kernels),
            &[
                "pub struct LightData {",
                "pub const fn new(power: f32) -> Self {",
            ],
        );
    }
}

#[test]
fn an_empty_structure_gets_a_struct_as_a_field_and_none_as_the_element_of_a_buffer() {
    let empty = |name| structure(name, 0, Vec::new());
    let holder = structure(
        "Holder",
        4,
        vec![
            field("marker", 0, FieldType::Structure(empty("Marker"))),
            plain("mass", 0, float(1)),
        ],
    );
    let text = format(vec![left_out(
        vec![buffer("empties", empty("Empty")), buffer("holders", holder)],
        Vec::new(),
    )]);
    assert_contains(
        &text,
        &[
            "pub const fn new(marker: Marker, mass: f32) -> Self {",
            "pub struct Scene {",
        ],
    );
    assert_lacks(&text, &["struct Empty"]);
}

#[test]
fn a_structure_of_a_kernel_that_is_left_out_has_no_field_for_an_unused_resource() {
    let unused = Parameter {
        path: "holder.world".to_owned(),
        kind: ParameterKind::AccelerationStructure { used: false },
    };
    let text = format(vec![left_out(
        vec![leaf("holder.weight", float(1)), unused],
        vec![uniform("holder", "Holder")],
    )]);
    assert_contains(&text, &["pub const fn new(weight: f32) -> Self {"]);
}

#[test]
fn a_value_that_is_an_element_only_in_a_kernel_that_is_left_out_gets_the_element_form() {
    let light = structure(
        "Light",
        16,
        vec![
            plain("colour", 0, float(3)),
            plain("intensity", 12, float(1)),
        ],
    );
    let text = format(vec![
        shade(),
        left_out(vec![buffer("lights", light)], Vec::new()),
    ]);
    assert_eq!(
        text.matches("StructElement for Light {").count(),
        2,
        "{text}"
    );
    assert_contains(&outside_helpers(&text), &["pub struct Params {"]);
}

#[test]
fn a_value_whose_element_form_has_a_name_conflict_keeps_the_form_of_a_value() {
    let padded = structure("Padded", 8, vec![plain("_padding0", 4, float(1))]);
    let text = format(vec![
        with_structures(
            kernel("main", vec![leaf("data._padding0", float(1))]),
            vec![uniform("data", "Padded")],
        ),
        left_out(vec![buffer("elements", padded)], Vec::new()),
    ]);
    assert_contains(
        &outside_helpers(&text),
        &[
            "pub const fn new(_padding0: f32) -> Self {",
            "pub struct Scene {",
        ],
    );
    assert_lacks(&text, &["StructElement"]);
}

#[test]
fn a_structure_beside_a_handle_in_an_unused_buffer_gets_its_struct() {
    let entry = structure(
        "Entry",
        24,
        vec![
            field("image", 0, FieldType::Handle(HandleType::Texture)),
            field("motion", 8, FieldType::Structure(motion())),
        ],
    );
    let mut entries = buffer("entries", entry);
    if let ParameterKind::Buffer { used, .. } = &mut entries.kind {
        *used = false;
    }
    let text = format(vec![kernel("main", vec![entries])]);
    assert_contains(
        &wgpu_form(&text),
        &["impl ::slango::__private::StructElement for Motion {"],
    );
    assert_lacks(&text, &["Entry"]);
}

#[test]
fn a_field_named_like_the_padding_conflicts() {
    let element = structure("Padded", 8, vec![plain("_padding0", 4, float(1))]);
    assert_eq!(
        error(vec![kernel("main", vec![buffer("data", element)])]),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the field `_padding0` of the structure `Padded` and the padding of the structure `Padded` both become the Rust name `_padding0`".to_owned()
        )
    );
}

#[test]
fn a_structure_named_like_a_kernel_or_shader_conflicts() {
    let cases = [
        (
            "Step",
            "the kernel `step` and the structure `Step` both become the Rust name `Step`",
        ),
        (
            "StepArgs",
            "the arguments of the kernel `step` and the structure `StepArgs` both become the Rust name `StepArgs`",
        ),
        (
            "Shader",
            "the struct `Shader` and the structure `Shader` both become the Rust name `Shader`",
        ),
        (
            "SHADER",
            "the struct `Shader` and the structure `SHADER` both become the Rust name `Shader`",
        ),
    ];
    for (name, detail) in cases {
        let element = structure(name, 4, vec![plain("mass", 0, float(1))]);
        assert_eq!(
            error(vec![kernel("step", vec![buffer("data", element)])]),
            (
                ErrorKind::NameConflict,
                format!("cannot name an item of the bindings: {detail}")
            )
        );
    }
}

#[test]
fn a_structure_name_that_is_no_rust_identifier_conflicts() {
    let element = structure("Pair<float>", 4, vec![plain("first", 0, float(1))]);
    assert_eq!(
        error(vec![kernel("main", vec![buffer("pairs", element)])]),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the structure `Pair<float>` becomes the Rust name `Pair<float>`, which is not a Rust identifier".to_owned()
        )
    );
}

#[test]
fn a_structure_gets_a_type_in_upper_camel_case_and_keeps_its_slang_name() {
    let element = structure(
        "CELL_State",
        8,
        vec![
            field(
                "inner",
                0,
                FieldType::Structure(structure("gpuHDRInner", 4, vec![plain("a", 0, float(1))])),
            ),
            plain("b", 4, float(1)),
        ],
    );
    let step = with_structures(
        kernel(
            "step",
            vec![buffer("cells", element), leaf("params.scale", float(1))],
        ),
        vec![uniform("params", "step_params")],
    );
    assert_contains(
        &format(vec![step]),
        &[
            "pub struct CellState {",
            "const SLANG_NAME: &'static str = \"CELL_State\";",
            "pub struct GpuHdrInner {",
            "const SLANG_NAME: &'static str = \"gpuHDRInner\";",
            "pub inner: GpuHdrInner,",
            "pub cells: &'a ::slango::Buffer<CellState>,",
            "pub struct StepParams {",
            "pub params: StepParams,",
        ],
    );
}

#[test]
fn two_structures_whose_names_give_one_type_name_conflict() {
    let first = structure("GridCell", 4, vec![plain("a", 0, float(1))]);
    let second = structure("GRID_CELL", 4, vec![plain("a", 0, float(1))]);
    assert_eq!(
        error(vec![kernel(
            "main",
            vec![buffer("first", first), buffer("second", second)]
        )]),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the structure `GridCell` and the structure `GRID_CELL` both become the Rust name `GridCell`".to_owned()
        )
    );
}

#[test]
fn two_different_structures_with_one_name_conflict() {
    let first = structure("Item", 4, vec![plain("weight", 0, float(1))]);
    let second = structure(
        "Item",
        4,
        vec![plain("count", 0, value(Scalar::Uint32, Shape::Scalar))],
    );
    let moved = structure("Item", 8, vec![plain("weight", 4, float(1))]);
    let detail = "cannot name an item of the bindings: the structure `Item` of the parameter `items` of the kernel `first` and the structure `Item` of the parameter `others` of the kernel `second` are different structures that both become the Rust name `Item`";
    for other in [second, moved] {
        assert_eq!(
            error(vec![
                kernel("first", vec![buffer("items", first.clone())]),
                kernel("second", vec![buffer("others", other)]),
            ]),
            (ErrorKind::NameConflict, detail.to_owned())
        );
    }
    let uniform_item = with_structures(
        kernel(
            "second",
            vec![leaf("others.count", value(Scalar::Uint32, Shape::Scalar))],
        ),
        vec![uniform("others", "Item")],
    );
    assert_eq!(
        error(vec![
            kernel("first", vec![buffer("items", first)]),
            uniform_item
        ]),
        (ErrorKind::NameConflict, detail.to_owned())
    );
}

#[test]
fn new_of_more_than_seven_fields_expects_the_lint_of_too_many_arguments() {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let fields = |count: usize| {
        names
            .iter()
            .take(count)
            .zip(0..)
            .map(|(name, index)| plain(name, index * 4, float(1)))
            .collect::<Vec<_>>()
    };
    let expect = "#[expect(\n        clippy::too_many_arguments,\n        reason = \"`new` takes one argument for each field of the Slang structure\"\n    )]\n    pub const fn new(";
    let eight = structure("Eight", 32, fields(8));
    let seven = structure("Seven", 28, fields(7));
    let text = format(vec![kernel(
        "main",
        vec![buffer("eights", eight), buffer("sevens", seven)],
    )]);
    let text = wgpu_form(&text);
    assert_eq!(text.matches(expect).count(), 1, "{text}");
    assert!(
        text.find(expect).unwrap() < text.find("pub struct Seven").unwrap(),
        "{text}"
    );
    let mut parameters: Vec<Parameter> = names
        .iter()
        .map(|name| leaf(&format!("wide.{name}"), float(1)))
        .collect();
    parameters.truncate(8);
    let text = format(vec![with_structures(
        kernel("main", parameters),
        vec![uniform("wide", "Wide")],
    )]);
    assert_eq!(text.matches(expect).count(), 1, "{text}");
}
