use slango::__private::{
    Access, ElementType, Field, FieldType, HandleType, KernelInterface, Parameter, ParameterKind,
    RayTracingStage, Scalar, Shape, Structure, UniformStructure, ValueType,
};

use super::super::tests::{
    buffer, error, format, kernel, outside_helpers, parameter, precompiled, ray_tracing, rhi_form,
    scalar, wgpu_form,
};
use crate::ErrorKind;

const FLOAT: ElementType = ElementType::Plain {
    scalar: Scalar::Float32,
    components: 1,
};

fn to_buffer(access: Access, element: ElementType) -> HandleType {
    HandleType::Buffer {
        access,
        packed: match &element {
            ElementType::Structure(structure) => Some(structure.clone()),
            _ => None,
        },
        element: Box::new(element),
    }
}

fn other(name: &str) -> HandleType {
    HandleType::Other {
        name: name.to_owned(),
    }
}

fn handle(path: &str, handle: HandleType) -> Parameter {
    parameter(path, ParameterKind::Handle(handle))
}

fn buffer_of(path: &str, element: ElementType, used: bool) -> Parameter {
    parameter(
        path,
        ParameterKind::Buffer {
            access: Access::ReadOnly,
            packed: match &element {
                ElementType::Structure(structure) => Some(structure.clone()),
                _ => None,
            },
            element,
            used,
        },
    )
}

fn field(name: &str, offset: u64, ty: FieldType) -> Field {
    Field {
        name: name.to_owned(),
        offset,
        ty,
    }
}

fn value(scalar: Scalar, shape: Shape) -> FieldType {
    FieldType::Value(ValueType { scalar, shape })
}

fn structure(name: &str, size: u64, fields: Vec<Field>) -> Structure {
    Structure {
        name: name.to_owned(),
        size,
        fields,
    }
}

/// The structure `Material`: a `uint`, a handle of a texture at the offset 4,
/// which is no multiple of 8, and a `uint2`, which has the layout of a handle.
fn material() -> Structure {
    structure(
        "Material",
        20,
        vec![
            field("flags", 0, value(Scalar::Uint32, Shape::Scalar)),
            field("colour", 4, FieldType::Handle(HandleType::Texture)),
            field(
                "size",
                12,
                value(Scalar::Uint32, Shape::Vector { length: 2 }),
            ),
        ],
    )
}

fn bindless(name: &str, parameters: Vec<Parameter>) -> KernelInterface {
    let mut kernel = kernel(name, parameters);
    kernel.uses_bindless = true;
    kernel
}

fn text(kernels: Vec<KernelInterface>) -> String {
    format(&precompiled(kernels))
}

fn assert_contains(text: &str, lines: &[&str]) {
    for line in lines {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

fn handles_of_each_type() -> [(&'static str, HandleType, &'static str); 7] {
    [
        (
            "weights",
            to_buffer(Access::ReadOnly, FLOAT),
            "::slango::BufferHandle<f32>",
        ),
        (
            "sums",
            to_buffer(Access::ReadWrite, FLOAT),
            "::slango::RwBufferHandle<f32>",
        ),
        (
            "tables",
            to_buffer(Access::ReadOnly, ElementType::Handle(HandleType::Texture)),
            "::slango::BufferHandle<::slango::TextureHandle>",
        ),
        (
            "materials",
            to_buffer(Access::ReadOnly, ElementType::Structure(material())),
            "::slango::BufferHandle<Material>",
        ),
        ("colour", HandleType::Texture, "::slango::TextureHandle"),
        ("point", HandleType::Sampler, "::slango::SamplerHandle"),
        (
            "scene",
            HandleType::AccelerationStructure,
            "::slango::TlasHandle",
        ),
    ]
}

#[test]
fn a_handle_of_each_type_is_an_argument_given_by_handle() {
    let parameters = handles_of_each_type()
        .into_iter()
        .map(|(path, ty, _)| handle(path, ty))
        .collect();
    let text = text(vec![bindless("shade", parameters)]);
    let rhi = rhi_form(&text);
    for (path, _, ty) in handles_of_each_type() {
        assert_contains(
            &rhi,
            &[
                &format!("pub {path}: {ty},"),
                &format!(".handle(\"{path}\", args.{path})"),
            ],
        );
    }
    assert!(!text.contains(".set("), "{text}");
}

#[test]
fn a_structured_buffer_of_handles_of_each_type_is_bound() {
    let parameters = handles_of_each_type()
        .into_iter()
        .map(|(path, ty, _)| buffer_of(path, ElementType::Handle(ty), true))
        .collect();
    let text = text(vec![bindless("shade", parameters)]);
    let rhi = rhi_form(&text);
    for (path, _, ty) in handles_of_each_type() {
        let field = format!("pub {path}: &'a ::slango::Buffer<{ty}>,");
        let field: String = field.split_whitespace().collect();
        let compact: String = rhi.replace(",\n    >,", ">,").split_whitespace().collect();
        assert!(compact.contains(&field), "{field}\n{text}");
        assert_contains(&rhi, &[&format!(".bind(\"{path}\", args.{path})")]);
    }
}

#[test]
fn a_kernel_that_uses_the_heap_takes_its_resource_table_first_on_the_backend_rhi_only() {
    let text = text(vec![
        bindless("shade", vec![handle("colour", HandleType::Texture)]),
        bindless("index", Vec::new()),
        kernel("scale", vec![parameter("factor", scalar(Scalar::Float32))]),
    ]);
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    assert_contains(
        &rhi,
        &[
            "pub struct ShadeArgs<'a> {\n    /// The resource table that issued the descriptor handles that the kernel uses, which keeps their resources alive.\n    pub resources: &'a ::slango::ResourceTable,\n    /// The descriptor handle for the parameter `colour`",
            ".resources(args.resources)\n            .handle(\"colour\", args.colour)",
            "pub struct IndexArgs<'a> {",
            "pub fn shade(&self) -> ::slango::Result<Shade> {",
            "pub fn index(&self) -> ::slango::Result<Index> {",
        ],
    );
    assert_contains(
        &outside,
        &[
            "The method `shade` returns the kernel `shade`, which takes descriptor handles, so the method exists only with the feature `rhi` of `slango`.",
            "pub struct ScaleArgs {",
        ],
    );
    for name in ["ShadeArgs", "IndexArgs", "ResourceTable", "TextureHandle"] {
        assert!(!outside.contains(name), "{name}\n{text}");
        assert!(!wgpu_form(&text).contains(name), "{name}\n{text}");
    }
    assert!(!rhi.contains("ScaleArgs"), "{text}");
}

#[test]
fn a_parameter_named_resources_conflicts_with_the_resource_table_only_where_there_is_one() {
    let count = || parameter("resources", scalar(Scalar::Uint32));
    assert_eq!(
        error(&precompiled(vec![bindless("shade", vec![count()])])),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the resource table of the kernel `shade` and the parameter `resources` of the kernel `shade` both become the Rust name `resources`".to_owned()
        )
    );
    assert!(text(vec![kernel("shade", vec![count()])]).contains("pub resources: u32,"));
}

#[test]
fn a_kernel_that_does_not_use_the_heap_gets_no_field_for_a_handle_on_either_backend() {
    let text = text(vec![kernel(
        "clear",
        vec![
            handle("colour", HandleType::Texture),
            handle("shadow", other("DescriptorHandle<SamplerComparisonState>")),
            buffer_of("table", ElementType::Handle(HandleType::Texture), false),
            buffer_of("materials", ElementType::Structure(material()), false),
            parameter("results", buffer(Access::ReadWrite, Scalar::Float32, 1)),
        ],
    )]);
    assert_contains(
        &outside_helpers(&text),
        &[
            "pub struct ClearArgs<'a> {\n    /// The buffer bound to the parameter `results`, which the kernel reads and writes.\n    pub results: &'a ::slango::Buffer<f32>,\n}",
            "/// A descriptor handle, and a buffer of handles that the kernel does not use, has no field, because the kernel reaches no resource through a handle.",
            ".call().bind(\"results\", args.results).dispatch(elements)",
        ],
    );
    for name in ["Handle", "ResourceTable", "Material"] {
        assert!(!text.contains(name), "{name}\n{text}");
    }
}

#[test]
fn a_used_buffer_of_handles_keeps_its_field_without_the_heap_on_the_backend_rhi() {
    let text = text(vec![kernel(
        "copy",
        vec![buffer_of(
            "table",
            ElementType::Handle(HandleType::Texture),
            true,
        )],
    )]);
    assert_contains(
        &rhi_form(&text),
        &["pub table: &'a ::slango::Buffer<::slango::TextureHandle>,"],
    );
    assert!(!outside_helpers(&text).contains("CopyArgs"), "{text}");
    assert!(!text.contains("ResourceTable"), "{text}");
}

#[test]
fn a_struct_with_a_handle_writes_its_layout_and_gives_each_handle_with_its_offset() {
    let scene = structure(
        "Scene",
        40,
        vec![
            field("point", 0, FieldType::Handle(HandleType::Sampler)),
            field("material", 12, FieldType::Structure(material())),
            field("count", 32, value(Scalar::Uint32, Shape::Scalar)),
        ],
    );
    let text = text(vec![bindless(
        "shade",
        vec![buffer_of("scenes", ElementType::Structure(scene), true)],
    )]);
    let rhi = rhi_form(&text);
    assert_contains(
        &rhi,
        &[
            "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\npub struct Material {\n    /// The field `flags` of the Slang structure.\n    pub flags: u32,\n    /// The field `colour` of the Slang structure.\n    pub colour: ::slango::TextureHandle,\n    /// The field `size` of the Slang structure.\n    pub size: [u32; 2],\n    _padding0: [u8; 0],\n}",
            "const STRIDE: usize = 20;",
            "name: \"colour\",\n            offset: 4,\n            ty: ::slango::__private::StructFieldType::Handle(\n                \"DescriptorHandle<Texture2D>\",\n            ),",
            "name: \"size\",\n            offset: 12,\n            ty: ::slango::__private::StructFieldType::Plain(\"uint2\"),",
            "name: \"material.colour\",\n            offset: 16,\n            ty: ::slango::__private::StructFieldType::Handle(",
            "::slango::__private::HandleElement::to_bytes(self.colour)",
            "out.extend_from_slice(&[0_u8; 4]);\n        ::slango::__private::StructElement::write_bytes(&self.material, out);\n        out.extend_from_slice(&self.count.to_le_bytes());\n        out.extend_from_slice(&[0_u8; 4]);\n    }",
            "colour: <::slango::TextureHandle as ::slango::__private::HandleElement>::from_bytes(\n                *bytes.get(4..)?.first_chunk()?,\n            ),",
            "out.push((base + 4, ::core::convert::Into::into(self.colour)));\n    }",
            "out.push((base, ::core::convert::Into::into(self.point)));\n        ::slango::__private::StructElement::handles(&self.material, base + 12, out);\n    }",
        ],
    );
    for absent in [
        "repr(C)",
        "size_of",
        "offset_of",
        "Default for",
        "::default()",
    ] {
        assert!(!rhi.contains(absent), "{absent}\n{text}");
    }
    assert!(!outside_helpers(&text).contains("Material"), "{text}");
    assert!(!wgpu_form(&text).contains("Material"), "{text}");
}

#[test]
fn a_structure_that_only_a_handle_names_gets_its_struct_with_its_layout_on_both_backends() {
    let light = structure(
        "Light",
        4,
        vec![field("power", 0, value(Scalar::Float32, Shape::Scalar))],
    );
    let text = text(vec![bindless(
        "shade",
        vec![handle(
            "lights",
            to_buffer(Access::ReadOnly, ElementType::Structure(light)),
        )],
    )]);
    for form in [wgpu_form(&text), rhi_form(&text)] {
        assert_contains(
            &form,
            &["#[repr(C)]\n#[derive(Clone, Copy, Debug, PartialEq)]\npub struct Light {"],
        );
        assert!(!form.contains("fn handles("), "{text}");
    }
}

#[test]
fn a_uint2_and_a_structure_named_descriptor_handle_are_no_handles() {
    let named = structure(
        "DescriptorHandle",
        8,
        vec![field(
            "index",
            0,
            value(Scalar::Uint32, Shape::Vector { length: 2 }),
        )],
    );
    let text = text(vec![kernel(
        "count",
        vec![
            parameter(
                "pair",
                ParameterKind::Value(ValueType {
                    scalar: Scalar::Uint32,
                    shape: Shape::Vector { length: 2 },
                }),
            ),
            buffer_of("handles", ElementType::Structure(named), true),
        ],
    )]);
    assert_contains(
        &outside_helpers(&text),
        &[
            "pub pair: [u32; 2],",
            "pub handles: &'a ::slango::Buffer<DescriptorHandle>,",
            ".set(\"pair\", args.pair)",
            "impl ::core::default::Default for DescriptorHandle {",
        ],
    );
    assert_contains(
        &rhi_form(&text),
        &["::slango::__private::StructFieldType::Plain(\"uint2\")"],
    );
    assert!(!text.contains("StructFieldType::Handle"), "{text}");
    assert!(!text.contains("fn handles("), "{text}");
}

fn uniform_material(mut kernel: KernelInterface) -> KernelInterface {
    kernel.parameters = vec![
        parameter("frame.scale", scalar(Scalar::Float32)),
        parameter("frame.sky.power", scalar(Scalar::Float32)),
        handle("frame.colour", HandleType::Texture),
    ];
    kernel.structures = [("frame", "Frame"), ("frame.sky", "Sky")]
        .map(|(path, name)| UniformStructure {
            path: path.to_owned(),
            name: name.to_owned(),
        })
        .to_vec();
    kernel
}

#[test]
fn a_handle_in_a_uniform_structure_is_a_field_of_its_struct_given_by_its_path() {
    let text = text(vec![uniform_material(bindless("shade", Vec::new()))]);
    let rhi = rhi_form(&text);
    assert_contains(
        &rhi,
        &[
            "/// Create a value with [`Self::new`]. The struct has no\n/// default value, because only a resource table issues its\n/// descriptor handles.",
            "pub struct Frame {",
            "pub colour: ::slango::TextureHandle,",
            "pub frame: Frame,",
            ".set(\"frame.scale\", args.frame.scale)",
            ".set(\"frame.sky.power\", args.frame.sky.power)",
            ".handle(\"frame.colour\", args.frame.colour)",
        ],
    );
    assert!(!text.contains("Default for Frame"), "{text}");
    assert_contains(
        &outside_helpers(&text),
        &["pub struct Sky {", "Default for Sky {"],
    );
}

#[test]
fn without_the_heap_a_uniform_structure_with_a_handle_gives_each_other_field_its_own_argument() {
    let text = text(vec![uniform_material(kernel("clear", Vec::new()))]);
    assert_contains(
        &outside_helpers(&text),
        &[
            "pub frame_scale: f32,",
            "pub frame_sky: Sky,",
            ".set(\"frame.scale\", args.frame_scale)",
            ".set(\"frame.sky.power\", args.frame_sky.power)",
        ],
    );
    assert!(!text.contains("struct Frame"), "{text}");
    assert!(!text.contains("Handle"), "{text}");
}

#[test]
fn a_trace_takes_handles_and_the_resource_table_when_one_entry_point_uses_the_heap() {
    let stages = [
        (RayTracingStage::RayGeneration, "tracePaths"),
        (RayTracingStage::ClosestHit, "shade"),
    ];
    let parameters = || {
        vec![
            parameter("scene", ParameterKind::AccelerationStructure { used: true }),
            handle("colour", HandleType::Texture),
            buffer_of("materials", ElementType::Structure(material()), true),
        ]
    };
    let mut described = ray_tracing(&stages, parameters(), Vec::new());
    if let Some(shade) = described.interface.ray_tracing.entry_points.last_mut() {
        shade.uses_bindless = true;
    }
    let text = format(&described);
    assert_contains(
        &rhi_form(&text),
        &[
            "pub struct RayTracingArgs<'a> {\n    /// The resource table that issued the descriptor handles that a ray tracing entry point uses, which keeps their resources alive.\n    pub resources: &'a ::slango::ResourceTable,",
            "pub colour: ::slango::TextureHandle,",
            "pub materials: &'a ::slango::Buffer<Material>,",
            ".resources(args.resources)\n            .tlas(\"scene\", args.scene)\n            .handle(\"colour\", args.colour)\n            .bind(\"materials\", args.materials)",
        ],
    );

    let mut without = parameters();
    without.pop();
    let text = format(&ray_tracing(&stages, without, Vec::new()));
    assert_contains(
        &rhi_form(&text),
        &[
            "/// A descriptor handle, and a buffer of handles that the code of the ray tracing entry points does not use, has no field,",
            "pub scene: &'a ::slango::Tlas,\n}",
        ],
    );
    assert!(!text.contains("ResourceTable"), "{text}");
}

#[test]
fn a_handle_without_a_handle_type_is_unsupported_and_named_at_every_place() {
    let refused = || other("DescriptorHandle<SamplerComparisonState>");
    let with_field = |ty| {
        ElementType::Structure(structure(
            "Material",
            8,
            vec![field("shadow", 0, FieldType::Handle(ty))],
        ))
    };
    let float3 = || {
        to_buffer(
            Access::ReadOnly,
            ElementType::Plain {
                scalar: Scalar::Float32,
                components: 3,
            },
        )
    };
    for (parameter, reason) in [
        (
            handle("p", refused()),
            "it is the descriptor handle `DescriptorHandle<SamplerComparisonState>`, which has no handle type in slango",
        ),
        (
            buffer_of("p", ElementType::Handle(refused()), true),
            "it is a structured buffer of the descriptor handle `DescriptorHandle<SamplerComparisonState>`, which has no handle type in slango",
        ),
        (
            buffer_of("p", with_field(refused()), true),
            "the field `shadow` of the structure `Material` is the descriptor handle `DescriptorHandle<SamplerComparisonState>`, which has no handle type in slango",
        ),
        (
            handle("p", float3()),
            "it is a descriptor handle of a structured buffer of `float3`, which has no built-in element type in slango",
        ),
        (
            buffer_of("p", with_field(float3()), true),
            "the field `shadow` of the structure `Material` is a descriptor handle of a structured buffer of `float3`, which has no built-in element type in slango",
        ),
    ] {
        assert_eq!(
            error(&precompiled(vec![bindless("shade", vec![parameter])])),
            (
                ErrorKind::Unsupported,
                format!(
                    "cannot generate the bindings: the parameter `p` of the kernel `shade` is not supported, because {reason}"
                )
            )
        );
    }
}
