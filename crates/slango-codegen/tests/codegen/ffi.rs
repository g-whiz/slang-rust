use std::error::Error as _;
use std::path::{Path, PathBuf};

use slango::__private::{
    Access, ElementType, FieldType, ParameterKind, Scalar, Structure, precompile_file,
};
use slango_codegen::{ErrorKind, generate};

use crate::common::{bindings, compile_errors, failure, same_file, shader, shaders};

#[test]
fn generate_includes_each_file_by_its_absolute_path_and_embeds_the_encoded_snapshot() {
    let path = shader("saxpy.slang");
    let tokens = generate(&path)
        .expect("the bindings of the shader")
        .to_string();
    let precompiled = precompile_file(&path).expect("the module compiles");
    let dependencies = &precompiled.interface.dependencies;
    assert!(
        dependencies
            .iter()
            .any(|dependency| same_file(dependency, &path)),
        "{dependencies:?}"
    );
    for dependency in dependencies {
        assert!(dependency.is_absolute(), "{dependency:?}");
        let include = format!(
            "include_str ! ({:?})",
            dependency.to_str().expect("a UTF-8 path")
        );
        assert!(tokens.contains(&include), "{include}\n{tokens}");
    }
    let encoded = proc_macro2::Literal::byte_string(&precompiled.encoded).to_string();
    assert!(tokens.contains(&encoded), "{tokens}");
}

#[test]
fn saxpy_gives_typed_buffers_and_values() {
    insta::assert_snapshot!(bindings("saxpy.slang"));
}

#[test]
fn a_constant_buffer_a_texture_a_sampler_and_two_kernels_give_typed_fields() {
    insta::assert_snapshot!(bindings("resources.slang"));
}

#[test]
fn each_shape_of_a_texture_and_each_sampler_gives_a_documented_field() {
    insta::assert_snapshot!(bindings("textures.slang"));
}

#[test]
fn an_imported_file_is_among_the_files_read_and_included() {
    let precompiled = precompile_file(&shader("imports.slang")).expect("the module compiles");
    let dependencies = &precompiled.interface.dependencies;
    assert_eq!(dependencies.len(), 2, "{dependencies:?}");
    for expected in ["common.slang", "imports.slang"] {
        assert!(
            dependencies
                .iter()
                .any(|dependency| same_file(dependency, &shader(expected))),
            "{expected} in {dependencies:?}"
        );
    }
    let [kernel] = precompiled.interface.kernels.as_slice() else {
        panic!("one kernel: {:?}", precompiled.interface.kernels);
    };
    assert_eq!(kernel.name, "doubleValues");
    assert_eq!(kernel.thread_group_size, [32, 1, 1]);
    assert!(matches!(
        kernel.parameters.as_slice(),
        [parameter] if parameter.path == "data"
            && parameter.kind == ParameterKind::Buffer {
                access: Access::ReadWrite,
                element: ElementType::Plain { scalar: Scalar::Float32, components: 1 },
                packed: None,
                used: true,
            }
    ));
    let text = bindings("imports.slang");
    assert!(
        text.contains("::core::include_str!(\"<shaders>/common.slang\");"),
        "{text}"
    );
    assert!(
        text.contains("::core::include_str!(\"<shaders>/imports.slang\");"),
        "{text}"
    );
}

#[test]
fn a_shader_that_does_not_compile_is_a_compile_error_with_the_messages_of_slang() {
    let (kind, text, causes) = failure("broken.slang");
    assert_eq!(kind, ErrorKind::Compile);
    assert_eq!(text, "cannot generate the bindings of the Slang file");
    assert!(
        causes.iter().any(|cause| cause.contains("undefinedValue")),
        "{causes:?}"
    );
}

#[test]
fn the_report_of_a_shader_that_does_not_compile_holds_the_messages_of_slang_once() {
    let error = generate(shader("broken.slang")).expect_err("the shader does not compile");
    let messages = error
        .source()
        .and_then(|cause| cause.downcast_ref::<slango::Error>())
        .expect("the error of slango")
        .diagnostics()
        .to_string();
    assert!(messages.contains("undefinedValue"), "{messages}");
    let report = error.report();
    assert_eq!(report.matches(messages.trim_end()).count(), 1, "{report}");
}

#[test]
fn a_missing_file_or_a_directory_is_an_io_error() {
    let (kind, _, _) = failure("");
    assert_eq!(kind, ErrorKind::Io);
    let (kind, text, causes) = failure("missing.slang");
    assert_eq!(kind, ErrorKind::Io);
    assert_eq!(text, "cannot generate the bindings of the Slang file");
    assert_ne!(causes, Vec::<String>::new());
}

#[test]
fn a_buffer_of_float3_is_unsupported() {
    let (kind, text, causes) = failure("vector3.slang");
    assert_eq!(kind, ErrorKind::Unsupported);
    assert_eq!(
        text,
        "cannot generate the bindings: the parameter `points` of the kernel `move` is not supported, because it is a structured buffer of `float3`, which has no built-in element type in slango"
    );
    assert_eq!(causes, Vec::<String>::new());
}

#[test]
fn a_structure_element_with_padding_gives_a_struct_with_its_layout() {
    insta::assert_snapshot!(bindings("particles.slang"));
}

#[test]
fn a_nested_structure_and_two_kernels_of_one_structure_give_each_struct_once() {
    insta::assert_snapshot!(bindings("nested.slang"));
}

#[test]
fn a_uniform_structure_is_set_field_by_field_and_an_element_serves_as_both() {
    insta::assert_snapshot!(bindings("uniform.slang"));
}

#[test]
fn a_kernel_with_an_acceleration_structure_binds_the_structure_that_it_uses() {
    insta::assert_snapshot!(bindings("acceleration.slang"));
}

#[test]
fn a_kernel_with_an_unused_byte_address_buffer_is_generated_without_an_argument_for_it() {
    let text = bindings("byte_address.slang");
    for line in [
        "pub fn double_values(&self) -> ::slango::Result<DoubleValues> {",
        "pub struct Shader {\n    module: ::slango::Module,\n}",
        ".call().bind(\"values\", args.values).dispatch(elements)",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert!(!text.contains("weights"), "{text}");
}

#[test]
fn a_kernel_that_uses_a_byte_address_buffer_is_unsupported() {
    let (kind, text, causes) = failure("byte_address_used.slang");
    assert_eq!(kind, ErrorKind::Unsupported);
    assert_eq!(text, "cannot generate the bindings of the Slang file");
    assert!(
        causes.iter().any(|cause| cause
            .contains("the kernel `copyWeights` uses the byte-address buffer `weights`")),
        "{causes:?}"
    );
}

#[test]
fn a_kernel_that_uses_a_pointer_is_unsupported() {
    let (kind, text, causes) = failure("pointer.slang");
    assert_eq!(kind, ErrorKind::Unsupported);
    assert_eq!(text, "cannot generate the bindings of the Slang file");
    assert!(
        causes
            .iter()
            .any(|cause| cause.contains("the kernel `fillValues` uses the pointer `values`")),
        "{causes:?}"
    );
}

#[test]
fn a_kernel_that_uses_two_parameters_of_one_name_is_refused_with_its_path() {
    let (_, text, causes) = failure("shared_name.slang");
    assert_eq!(text, "cannot generate the bindings of the Slang file");
    assert!(
        causes.iter().any(|cause| cause
            .contains("the kernel `addFactors` uses two parameters at the path `factor`")),
        "{causes:?}"
    );
}

#[test]
fn a_texture_in_a_constant_buffer_beside_a_value_of_its_structure_or_a_global_one_is_unsupported() {
    for name in [
        "texture_beside_value.slang",
        "texture_beside_global_value.slang",
    ] {
        let (kind, text, _) = failure(name);
        assert_eq!(kind, ErrorKind::Unsupported, "{name}");
        assert!(
            text.contains("the parameter `scene.material.image` of the kernel `shade`")
                && text.contains("declare it outside the structure"),
            "{name}: {text}"
        );
    }
}

#[test]
fn a_kernel_that_is_left_out_leaves_the_structs_of_its_structures() {
    let text = bindings("../../../../slango-macros/tests/macros/shaders/refused-kernel.slang");
    for line in [
        "the parameter `scene.material.image` of the kernel `shade` is not supported",
        "pub const fn new(position: [f32; 3], power: f32) -> Self {",
        "impl ::slango::__private::StructElement for Light {",
        "pub const fn new(bias: f32, sun: Light) -> Self {",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    for name in ["ShadeArgs", "Material", "Unnamed"] {
        assert!(!text.contains(name), "{name}\n{text}");
    }
}

#[test]
fn a_file_with_only_ray_tracing_entry_points_gives_the_items_of_its_pipelines() {
    insta::assert_snapshot!(bindings("ray_tracing.slang"));
}

#[test]
fn a_generic_entry_point_gets_no_item() {
    let bindings = bindings("generic_entry_points.slang");
    for name in ["CastRays", "HitPlain", "fn clear_results"] {
        assert!(bindings.contains(name), "{name}\n{bindings}");
    }
    for name in ["HitMaterial", "ShadeMaterial", "shade_material"] {
        assert!(!bindings.contains(name), "{name}\n{bindings}");
    }
}

#[test]
fn the_shader_of_the_path_tracer_gives_its_kernel_and_the_items_of_its_pipelines() {
    insta::assert_snapshot!(bindings(
        "../../../../../examples/shaders/path-tracer.slang"
    ));
}

#[test]
fn a_handle_at_each_place_gives_its_handle_type_and_the_field_for_the_resource_table() {
    insta::assert_snapshot!(bindings("handles.slang"));
}

#[test]
fn a_structure_with_a_handle_before_a_value_serves_as_a_uniform_and_as_an_element() {
    insta::assert_snapshot!(bindings("handle_order.slang"));
}

#[test]
fn a_uint2_and_a_structure_named_descriptor_handle_stay_plain_values() {
    let text = bindings("no_handles.slang");
    for line in [
        "pub table: &'a ::slango::Buffer<DescriptorHandle>,",
        "pub offset: [u32; 2],",
        "pub index: [u32; 2],",
        ".set(\"offset\", args.offset)",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert!(!text.contains("ResourceTable"), "{text}");
    assert!(!text.contains("StructFieldType::Handle"), "{text}");
}

#[test]
fn a_used_handle_that_slango_has_no_type_for_is_a_compile_error_that_names_it() {
    for (name, parameter, ty) in [
        ("handle_array.slang", "choices", "Texture2D"),
        ("handle_combined.slang", "choice", "Sampler2D"),
        (
            "handle_comparison_sampler.slang",
            "choice",
            "SamplerComparisonState",
        ),
        ("handle_read_write_texture.slang", "choice", "RWTexture2D"),
    ] {
        let errors = compile_errors(&shader(name));
        let [text] = errors.as_slice() else {
            panic!("{name}: {errors:?}");
        };
        assert!(
            text.starts_with(&format!(
                "cannot generate the bindings: the parameter `{parameter}` of the kernel `sampleImage` is not supported, because it is the descriptor handle `DescriptorHandle<{ty}"
            )) && text.ends_with("which has no handle type in slango"),
            "{name}: {text}"
        );
    }
}

#[test]
fn a_handle_in_a_buffer_beside_a_value_is_a_field_and_one_beside_a_texture_is_refused() {
    let text = bindings("handle_beside_value.slang");
    for line in [
        "pub image: ::slango::TextureHandle,",
        "pub material: Material,",
        ".handle(\"scene.material.image\", args.scene.material.image)",
        ".set(\"scene.bias\", args.scene_bias)",
        ".set(\"scene.material.factor\", args.scene_material_factor)",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert!(!text.contains("compile_error"), "{text}");
    let errors = compile_errors(&shader("handle_beside_texture.slang"));
    let [text] = errors.as_slice() else {
        panic!("{errors:?}");
    };
    assert!(
        text.contains("the parameter `scene.material.mask` of the kernel `shade`")
            && text.contains("declare it outside the structure"),
        "{text}"
    );
}

#[test]
fn a_64_bit_scalar_is_unsupported() {
    let (kind, text, causes) = failure("double.slang");
    assert_eq!(kind, ErrorKind::Unsupported);
    assert_eq!(text, "cannot generate the bindings of the Slang file");
    assert!(
        causes.iter().any(|cause| cause.contains("factor")),
        "{causes:?}"
    );
}

#[test]
fn a_tuple_is_unsupported() {
    let (kind, text, causes) = failure("tuple.slang");
    assert_eq!(kind, ErrorKind::Unsupported);
    assert_eq!(text, "cannot generate the bindings of the Slang file");
    assert!(
        causes.iter().any(|cause| cause.contains(
            "the parameter `pair` of the kernel `addPair` is a tuple or another structure whose fields have no names"
        )),
        "{causes:?}"
    );
}

#[test]
fn each_field_kind_that_a_generated_struct_does_not_support_is_unsupported() {
    let shaders = [
        ("field_bool.slang", "a `bool`"),
        ("field_matrix.slang", "a matrix"),
        (
            "field_array.slang",
            "an array whose stride of 16 bytes differs from the 12 bytes of its element",
        ),
        ("field_half.slang", "of the type `half`"),
        ("field_double.slang", "of the type `double`"),
    ];
    for (name, what) in shaders {
        let (kind, text, causes) = failure(name);
        assert_eq!(kind, ErrorKind::Unsupported, "{name}");
        assert_eq!(
            text,
            format!(
                "cannot generate the bindings: the parameter `cells` of the kernel `grow` is not supported, because the field `extra` of the structure `Cell` is {what}, which a generated struct does not support"
            ),
            "{name}"
        );
        assert_eq!(causes, Vec::<String>::new(), "{name}");
    }
}

#[test]
fn a_structure_that_inherits_from_another_is_unsupported() {
    for (name, parameter) in [
        ("inherited_element.slang", "particles"),
        ("inherited_uniform.slang", "particle"),
    ] {
        let (kind, text, causes) = failure(name);
        assert_eq!(kind, ErrorKind::Unsupported, "{name}: {text}");
        assert_eq!(
            text,
            format!(
                "cannot generate the bindings: the parameter `{parameter}` of the kernel `move` is not supported, because the structure `Particle` inherits from another structure, and such a structure has no generated struct"
            ),
            "{name}"
        );
        assert_eq!(causes, Vec::<String>::new(), "{name}");
    }
    assert_eq!(
        compile_errors(&shader("inherited_handle.slang")),
        [
            "cannot generate the bindings: the parameter `entries` of the kernel `move` is not supported, because the structure `Particle` inherits from another structure, and such a structure has no generated struct"
        ]
    );
}

#[test]
fn two_structures_of_one_name_in_two_namespaces_conflict() {
    let (kind, text, _) = failure("same_name.slang");
    assert_eq!(kind, ErrorKind::NameConflict);
    assert_eq!(
        text,
        "cannot name an item of the bindings: the structure `Item` of the parameter `weights` of the kernel `tally` and the structure `Item` of the parameter `counts` of the kernel `tally` are different structures that both become the Rust name `Item`"
    );
}

#[test]
fn generate_resolves_a_relative_path_and_includes_each_file_by_an_absolute_path() {
    let relative = Path::new("tests/codegen/shaders/imports.slang");
    let absolute = shader("imports.slang");
    assert!(
        same_file(
            &std::env::current_dir()
                .expect("a working directory")
                .join(relative),
            &absolute
        ),
        "the test runs in the directory of the package"
    );
    let tokens = generate(relative)
        .expect("the bindings of the shader")
        .to_string();
    let includes = tokens
        .split("include_str ! (")
        .skip(1)
        .map(|rest| {
            let literal = rest.split(')').next().expect("a closing parenthesis");
            PathBuf::from(literal.trim().trim_matches('"'))
        })
        .collect::<Vec<_>>();
    assert_eq!(includes.len(), 4, "{tokens}");
    for include in &includes {
        assert!(include.is_absolute(), "{include:?}");
    }
    assert!(
        includes.iter().any(|include| same_file(include, &absolute)),
        "{includes:?}"
    );
    assert_eq!(
        tokens,
        generate(&absolute)
            .expect("the bindings of the shader")
            .to_string()
    );
}

#[test]
fn generate_reports_a_path_that_cannot_be_resolved_as_an_io_error() {
    let error = generate("").expect_err("an empty path names no file");
    assert_eq!(error.kind(), ErrorKind::Io);
    assert!(
        error
            .to_string()
            .contains("cannot resolve `` against the working directory"),
        "{error}"
    );
}

/// Returns the name, the offset, and the nesting of each field of a
/// structure, each nested field after the field that holds it.
fn layout(structure: &Structure) -> Vec<(String, u64)> {
    let mut fields = Vec::new();
    for field in &structure.fields {
        fields.push((field.name.clone(), field.offset));
        if let FieldType::Structure(inner) = &field.ty {
            fields.extend(
                layout(inner)
                    .into_iter()
                    .map(|(name, offset)| (format!("{}.{name}", field.name), offset)),
            );
        }
    }
    fields
}

#[test]
fn the_packed_layout_of_each_element_structure_is_the_scalar_layout_of_spirv() {
    let precompiled = precompile_file(&shader("nested.slang")).expect("the module compiles");
    let mut elements = Vec::new();
    for kernel in &precompiled.interface.kernels {
        for parameter in &kernel.parameters {
            if let ParameterKind::Buffer {
                element: ElementType::Structure(element),
                packed: Some(packed),
                ..
            } = &parameter.kind
            {
                elements.push((parameter.path.clone(), element.clone(), packed.clone()));
            }
        }
    }
    let bodies = elements
        .iter()
        .find(|(path, ..)| path == "bodies")
        .expect("the buffer of bodies");
    let motions = elements
        .iter()
        .find(|(path, ..)| path == "motions")
        .expect("the buffer of motions");
    let named = |fields: &[(&str, u64)]| -> Vec<(String, u64)> {
        fields
            .iter()
            .map(|(name, offset)| ((*name).to_owned(), *offset))
            .collect()
    };
    assert_eq!(bodies.1.size, 48);
    assert_eq!(
        layout(&bodies.1),
        named(&[
            ("position", 0),
            ("motion", 16),
            ("motion.velocity", 0),
            ("motion.drag", 8),
            ("id", 32)
        ])
    );
    assert_eq!(bodies.2.size, 28);
    assert_eq!(
        layout(&bodies.2),
        named(&[
            ("position", 0),
            ("motion", 12),
            ("motion.velocity", 0),
            ("motion.drag", 8),
            ("id", 24)
        ])
    );
    assert_eq!((motions.1.size, motions.2.size), (16, 12));
}

#[test]
fn the_modules_of_an_import_are_recorded_and_embedded_with_the_shader_last() {
    let precompiled = precompile_file(&shader("imports.slang")).expect("the module compiles");
    let names: Vec<&str> = precompiled
        .interface
        .modules
        .iter()
        .map(|module| module.name.as_str())
        .collect();
    assert_eq!(names, ["common", "imports"]);
    for module in &precompiled.interface.modules {
        assert!(module.path.is_absolute(), "{}", module.path.display());
        assert!(
            module
                .files
                .iter()
                .any(|file| same_file(file, &module.path)),
            "{module:?}"
        );
    }
    let text = bindings("imports.slang");
    let common = text
        .find("name: \"common\",\n                    path: \"<shaders>/common.slang\",")
        .expect("the embedded module common");
    let imports = text
        .find("name: \"imports\",\n                    path: \"<shaders>/imports.slang\",")
        .expect("the embedded shader");
    assert!(common < imports, "{text}");
}

#[test]
fn each_way_to_include_a_file_is_a_compile_error_that_names_the_file() {
    let errors = compile_errors(&shader("includes.slang"));
    assert_eq!(errors.len(), 2, "{errors:?}");
    for file in ["textual.slang", "part.slang"] {
        assert!(
            errors.iter().any(
                |error| error.contains("includes.slang` includes the file `")
                    && error.contains(&format!("{file}` with `#include` or `__include`"))
            ),
            "{file} in {errors:?}"
        );
    }
}

#[test]
fn an_import_through_a_path_with_parent_components_is_no_include() {
    let path = shaders().join("../shaders/imports.slang");
    assert_eq!(compile_errors(&path), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn an_import_through_a_symbolic_link_is_embedded_before_the_shader_and_is_no_include() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("linked-shaders");
    if directory.is_symlink() {
        std::fs::remove_file(&directory).expect("a removable link");
    }
    std::os::unix::fs::symlink(shaders(), &directory).expect("a symbolic link");
    let path = directory.join("imports.slang");
    assert_eq!(compile_errors(&path), Vec::<String>::new());
    let text = generate(&path)
        .expect("the bindings of the shader")
        .to_string();
    let position = |name: &str| {
        text.find(&format!("name : \"{name}\""))
            .expect("an embedded module")
    };
    assert!(position("common") < position("imports"), "{text}");
}
