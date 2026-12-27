use std::path::PathBuf;

use slango::__private::{
    Access, ElementType, Interface, KernelInterface, LoadedModule, Parameter, ParameterKind,
    Precompiled, RayTracingEntryPoint, RayTracingInterface, RayTracingStage, Scalar, Shape,
    Structure, UniformStructure, ValueType,
};

use crate::names::snake_case;
use crate::{ErrorKind, generate_precompiled};

pub(super) fn value(scalar: Scalar, shape: Shape) -> ParameterKind {
    ParameterKind::Value(ValueType { scalar, shape })
}

pub(super) fn scalar(scalar: Scalar) -> ParameterKind {
    value(scalar, Shape::Scalar)
}

pub(super) fn buffer(access: Access, scalar: Scalar, components: u32) -> ParameterKind {
    ParameterKind::Buffer {
        access,
        element: ElementType::Plain { scalar, components },
        packed: None,
        used: true,
    }
}

pub(super) fn parameter(path: &str, kind: ParameterKind) -> Parameter {
    Parameter {
        path: path.to_owned(),
        kind,
    }
}

pub(super) fn kernel(name: &str, parameters: Vec<Parameter>) -> KernelInterface {
    KernelInterface {
        name: name.to_owned(),
        thread_group_size: [64, 1, 1],
        parameters,
        structures: Vec::new(),
        uses_bindless: false,
    }
}

pub(super) fn precompiled(kernels: Vec<KernelInterface>) -> Precompiled {
    Precompiled {
        interface: Interface {
            kernels,
            dependencies: vec![PathBuf::from("/tmp/shaders/saxpy.slang")],
            modules: vec![LoadedModule {
                name: "saxpy".to_owned(),
                path: PathBuf::from("/tmp/shaders/saxpy.slang"),
                files: vec![PathBuf::from("/tmp/shaders/saxpy.slang")],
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

pub(super) fn format(precompiled: &Precompiled) -> String {
    let tokens = generate_precompiled(precompiled).expect("the bindings of the interface");
    super::pretty::unparse(tokens)
}

pub(super) fn error(precompiled: &Precompiled) -> (ErrorKind, String) {
    let error = generate_precompiled(precompiled).expect_err("the generator rejects the interface");
    (error.kind(), error.to_string())
}

fn saxpy() -> KernelInterface {
    kernel(
        "saxpy",
        vec![
            parameter("x", buffer(Access::ReadOnly, Scalar::Float32, 1)),
            parameter("y", buffer(Access::ReadOnly, Scalar::Float32, 1)),
            parameter("result", buffer(Access::ReadWrite, Scalar::Float32, 1)),
            parameter("a", scalar(Scalar::Float32)),
            parameter("count", scalar(Scalar::Uint32)),
        ],
    )
}

const SAXPY: &str = r#"const _: &str = ::core::include_str!("/tmp/shaders/saxpy.slang");
::slango::__private::wgpu_only! {
    const _: () = ::core::assert!(
        ::slango::__private::ENCODING_VERSION == 5,
        "the bindings were generated for another version of slango, so the versions of slango and slango-macros differ"
    );
    impl Shader {
        /// The module of the bindings for slango with the feature
        /// `wgpu`: its layout snapshot with its SPIR-V, encoded when
        /// the crate was built.
        const EMBEDDED: ::slango::__private::Embedded<'static> = ::slango::__private::Embedded {
            encoded: b"\x01\x02\x03",
        };
    }
}
::slango::__private::rhi_only! {
    impl Shader {
        /// The module of the bindings for slango with the feature
        /// `rhi`: the Slang source of the module and of each module
        /// that it imports, each after the modules that it imports,
        /// which a load compiles for the device.
        const EMBEDDED: ::slango::__private::Embedded<'static> = ::slango::__private::Embedded {
            sources: &[
                ::slango::__private::EmbeddedSource {
                    name: "saxpy",
                    path: "/tmp/shaders/saxpy.slang",
                    text: ::core::include_str!("/tmp/shaders/saxpy.slang"),
                },
            ],
        };
    }
}
/// The arguments of the kernel `saxpy`, one field for each parameter.
///
/// Each field holds the value or the resource that the call gives the
/// parameter of the same name. A parameter that the compiled kernel
/// does not use has a field too, so the fields do not change when the
/// compiler drops a parameter.
#[derive(Clone, Copy, Debug)]
pub struct SaxpyArgs<'a> {
    /// The buffer bound to the parameter `x`, which the kernel reads.
    pub x: &'a ::slango::Buffer<f32>,
    /// The buffer bound to the parameter `y`, which the kernel reads.
    pub y: &'a ::slango::Buffer<f32>,
    /// The buffer bound to the parameter `result`, which the kernel reads and writes.
    pub result: &'a ::slango::Buffer<f32>,
    /// The value of the parameter `a`.
    pub a: f32,
    /// The value of the parameter `count`.
    pub count: u32,
}
"#;

#[test]
fn saxpy_gives_tracking_the_version_check_and_typed_arguments() {
    let text = format(&precompiled(vec![saxpy()]));
    assert!(text.starts_with(SAXPY), "{text}");
    assert!(
        text.contains("pub const THREAD_GROUP_SIZE: [u32; 3] = [64, 1, 1];"),
        "{text}"
    );
    assert!(
        text.contains(
            "pub fn dispatch(\n        &self,\n        args: &SaxpyArgs<'_>,\n        elements: [u32; 3],\n    ) -> ::slango::Result<()> {\n        self.kernel\n            .call()\n            .bind(\"x\", args.x)\n            .bind(\"y\", args.y)\n            .bind(\"result\", args.result)\n            .set(\"a\", args.a)\n            .set(\"count\", args.count)\n            .dispatch(elements)\n    }"
        ),
        "{text}"
    );
    assert!(text.contains(".dispatch_groups(groups)"), "{text}");
    assert!(
        text.contains("pub struct Shader {\n    module: ::slango::Module,\n}"),
        "{text}"
    );
    assert!(
        text.contains(
            "let module = ::slango::__private::load_embedded(device, &Self::EMBEDDED)?;\n        ::core::result::Result::Ok(Self { module })"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "pub fn saxpy(&self) -> ::slango::Result<Saxpy> {\n        ::core::result::Result::Ok(Saxpy {\n            kernel: ::core::clone::Clone::clone(self.module.kernel(\"saxpy\")?),\n        })\n    }"
        ),
        "{text}"
    );
}

#[test]
fn each_scalar_maps_to_its_rust_type_and_is_set() {
    let text = format(&precompiled(vec![kernel(
        "scalars",
        vec![
            parameter("flag", scalar(Scalar::Bool)),
            parameter("offset", scalar(Scalar::Int32)),
            parameter("count", scalar(Scalar::Uint32)),
            parameter("scale", scalar(Scalar::Float32)),
        ],
    )]));
    for (field, ty) in [
        ("flag", "bool"),
        ("offset", "i32"),
        ("count", "u32"),
        ("scale", "f32"),
    ] {
        assert!(text.contains(&format!("pub {field}: {ty},")), "{text}");
        assert!(
            text.contains(&format!(".set(\"{field}\", args.{field})")),
            "{text}"
        );
    }
    assert!(text.contains("pub struct ScalarsArgs {"), "{text}");
    assert!(text.contains("args: &ScalarsArgs,"), "{text}");
}

#[test]
fn vectors_matrices_and_arrays_map_to_arrays_nested_from_the_outermost_length() {
    let array = |length, element| Shape::Array {
        length,
        stride: 16,
        element: Box::new(element),
    };
    let text = format(&precompiled(vec![kernel(
        "shapes",
        vec![
            parameter(
                "direction",
                value(Scalar::Float32, Shape::Vector { length: 3 }),
            ),
            parameter(
                "transform",
                value(
                    Scalar::Float32,
                    Shape::Matrix {
                        rows: 2,
                        columns: 3,
                    },
                ),
            ),
            parameter(
                "pairs",
                value(Scalar::Uint32, array(4, Shape::Vector { length: 2 })),
            ),
            parameter(
                "grid",
                value(Scalar::Int32, array(2, array(3, Shape::Scalar))),
            ),
        ],
    )]));
    for line in [
        "pub direction: [f32; 3],",
        "pub transform: [[f32; 3]; 2],",
        "pub pairs: [[u32; 2]; 4],",
        "pub grid: [[i32; 3]; 2],",
        ".set(\"transform\", args.transform)",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn buffers_of_built_in_elements_are_borrowed_and_bound() {
    let text = format(&precompiled(vec![kernel(
        "buffers",
        vec![
            parameter("ints", buffer(Access::ReadOnly, Scalar::Int32, 1)),
            parameter("uints", buffer(Access::ReadOnly, Scalar::Uint32, 1)),
            parameter("floats4", buffer(Access::ReadWrite, Scalar::Float32, 4)),
            parameter("ints4", buffer(Access::ReadWrite, Scalar::Int32, 4)),
            parameter("uints4", buffer(Access::ReadWrite, Scalar::Uint32, 4)),
        ],
    )]));
    for line in [
        "pub ints: &'a ::slango::Buffer<i32>,",
        "pub uints: &'a ::slango::Buffer<u32>,",
        "pub floats4: &'a ::slango::Buffer<[f32; 4]>,",
        "pub ints4: &'a ::slango::Buffer<[i32; 4]>,",
        "pub uints4: &'a ::slango::Buffer<[u32; 4]>,",
        ".bind(\"floats4\", args.floats4)",
        "The buffer bound to the parameter `ints`, which the kernel reads.",
        "The buffer bound to the parameter `uints4`, which the kernel reads and writes.",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn textures_and_samplers_are_borrowed_and_given_by_their_own_calls() {
    let text = format(&precompiled(vec![kernel(
        "sample",
        vec![
            parameter(
                "image",
                ParameterKind::Texture {
                    access: Access::ReadOnly,
                    name: "Texture2D".to_owned(),
                    scalar: Scalar::Float32,
                },
            ),
            parameter(
                "target",
                ParameterKind::Texture {
                    access: Access::ReadWrite,
                    name: "RWTexture3D".to_owned(),
                    scalar: Scalar::Uint32,
                },
            ),
            parameter("linear", ParameterKind::Sampler { compares: false }),
            parameter("nearer", ParameterKind::Sampler { compares: true }),
        ],
    )]));
    for line in [
        "pub struct SampleArgs<'a> {",
        "pub image: &'a ::slango::Texture,",
        "The texture bound to the parameter `image`, a `Texture2D` with elements of `float`, which the kernel reads.",
        "The texture bound to the parameter `target`, a `RWTexture3D` with elements of `uint`, which the kernel reads and writes.",
        "pub target: &'a ::slango::Texture,",
        "pub linear: &'a ::slango::Sampler,",
        "The sampler bound to the parameter `linear`, which states how the kernel reads a texture. The parameter is a `SamplerState`, which needs a sampler without a comparison.",
        "The sampler bound to the parameter `nearer`, which states how the kernel reads a texture. The parameter is a `SamplerComparisonState`, which needs a sampler with a comparison.",
        ".texture(\"image\", args.image)",
        ".sampler(\"linear\", args.linear)",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn a_field_of_a_named_constant_buffer_is_its_own_field_set_by_its_path() {
    let text = format(&precompiled(vec![kernel(
        "tint",
        vec![parameter("Settings.colourScale", scalar(Scalar::Float32))],
    )]));
    assert!(text.contains("pub settings_colour_scale: f32,"), "{text}");
    assert!(
        text.contains(".set(\"Settings.colourScale\", args.settings_colour_scale)"),
        "{text}"
    );
}

#[test]
fn a_kernel_without_parameters_has_empty_arguments_that_its_dispatch_reads() {
    let text = format(&precompiled(vec![kernel("clear", Vec::new())]));
    assert!(text.contains("pub struct ClearArgs {}"), "{text}");
    assert!(
        text.contains("let ClearArgs {} = args;\n        self.kernel.call().dispatch(elements)"),
        "{text}"
    );
}

/// The start of each method of a kernel struct that records into a batch,
/// with the call of `slango` that ends it.
const RECORDING: [(&str, &str); 2] = [
    ("pub fn record(", ".record(batch, elements)"),
    ("pub fn record_groups(", ".record_groups(batch, groups)"),
];

/// The start of each indirect method of a kernel struct, with the call of
/// `slango` that ends it.
const INDIRECT: [(&str, &str); 2] = [
    (
        "pub fn record_indirect<T: ::slango::Element>(",
        ".record_indirect(batch, indirect, index, promise)",
    ),
    (
        "pub fn dispatch_indirect<T: ::slango::Element>(",
        ".dispatch_indirect(indirect, index, promise)",
    ),
];

/// Returns the text of the method of `text` that starts with `start`, up to
/// its closing brace.
fn method<'a>(text: &'a str, start: &str) -> &'a str {
    let (_, rest) = text.split_once(start).expect("the method");
    let (body, _) = rest.split_once("\n    }\n").expect("the end of the method");
    assert!(
        !body.contains("pub fn "),
        "the text of more than one method:\n{body}"
    );
    body
}

#[test]
fn a_kernel_records_on_both_backends_and_runs_indirectly_on_the_backend_rhi_only() {
    let text = format(&precompiled(vec![saxpy()]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for (methods, inside, other) in [(RECORDING, &outside, &rhi), (INDIRECT, &rhi, &outside)] {
        for (start, call) in methods {
            assert_eq!(inside.matches(start).count(), 1, "{start}\n{text}");
            assert!(!other.contains(start), "{start}\n{text}");
            let body = method(inside, start);
            for part in [
                "args: &SaxpyArgs<'_>,",
                ".bind(\"x\", args.x)",
                ".bind(\"y\", args.y)",
                ".bind(\"result\", args.result)",
                ".set(\"a\", args.a)",
                ".set(\"count\", args.count)",
                call,
            ] {
                assert!(body.contains(part), "{part}\n{text}");
            }
        }
    }
    assert!(!outside.contains("IndirectPromise"), "{text}");
    assert!(
        outside.contains("/// The methods `record_indirect` and `dispatch_indirect`, which read"),
        "{text}"
    );
}

#[test]
fn each_method_that_records_reads_the_empty_arguments_of_a_kernel_without_parameters() {
    let text = format(&precompiled(vec![kernel("clear", Vec::new())]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for (methods, inside) in [(RECORDING, &outside), (INDIRECT, &rhi)] {
        for (start, call) in methods {
            let body = method(inside, start);
            assert!(body.contains("let ClearArgs {} = args;"), "{start}\n{text}");
            assert!(body.contains(call), "{call}\n{text}");
        }
    }
}

#[test]
fn a_kernel_that_uses_an_acceleration_structure_records_on_the_backend_rhi_only() {
    let text = format(&precompiled(vec![kernel(
        "traceQueries",
        vec![scene(true), results()],
    )]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for (start, call) in RECORDING.into_iter().chain(INDIRECT) {
        assert!(!outside.contains(start), "{start}\n{text}");
        let body = method(&rhi, start);
        assert!(body.contains(".tlas(\"scene\", args.scene)"), "{text}");
        assert!(body.contains(call), "{call}\n{text}");
    }
}

#[test]
fn a_pipeline_records_a_trace_with_the_arguments_of_the_single_trace() {
    let text = format(&ray_tracing(
        &STAGES[..1],
        vec![scene(true), results()],
        Vec::new(),
    ));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    let body = method(&rhi, "pub fn record(");
    for part in [
        "batch: &mut ::slango::Batch,\n        ray_generation: RayGeneration,\n        args: &RayTracingArgs<'_>,\n        size: [u32; 3],",
        ".trace(ray_generation.name())",
        ".tlas(\"scene\", args.scene)",
        ".bind(\"results\", args.results)",
        ".record(batch, size)",
    ] {
        assert!(body.contains(part), "{part}\n{text}");
    }
    assert!(!outside.contains("::slango::Batch"), "{text}");
}

#[test]
fn shader_returns_every_kernel_from_a_method_with_its_snake_case_name() {
    let mut second = kernel("scaleTwice", Vec::new());
    second.thread_group_size = [8, 4, 2];
    let text = format(&precompiled(vec![saxpy(), second]));
    for line in [
        "pub fn saxpy(&self) -> ::slango::Result<Saxpy> {",
        "pub fn scale_twice(&self) -> ::slango::Result<ScaleTwice> {",
        "::core::clone::Clone::clone(self.module.kernel(\"scaleTwice\")?),",
        "pub struct ScaleTwiceArgs {}",
        "pub const THREAD_GROUP_SIZE: [u32; 3] = [8, 4, 2];",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn every_file_that_slang_read_is_included_to_track_it() {
    let mut precompiled = precompiled(Vec::new());
    precompiled.interface.dependencies = vec![
        PathBuf::from("/tmp/shaders/main.slang"),
        PathBuf::from("/tmp/shaders/common.slang"),
    ];
    let text = format(&precompiled);
    assert!(
        text.starts_with(
            "const _: &str = ::core::include_str!(\"/tmp/shaders/main.slang\");\nconst _: &str = ::core::include_str!(\"/tmp/shaders/common.slang\");\n"
        ),
        "{text}"
    );
}

fn module(name: &str, files: &[&str]) -> LoadedModule {
    let path = |file: &str| PathBuf::from(format!("/tmp/shaders/{file}.slang"));
    LoadedModule {
        name: name.replace('-', "_"),
        path: path(name),
        files: files.iter().map(|file| path(file)).collect(),
    }
}

/// Returns the names of the embedded sources of formatted bindings, in their
/// order.
fn embedded_names(text: &str) -> Vec<&str> {
    text.split("::slango::__private::EmbeddedSource {\n                    name: \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect()
}

#[test]
fn the_embedded_sources_put_each_module_after_the_modules_that_it_imports() {
    let mut precompiled = precompiled(vec![saxpy()]);
    precompiled.interface.modules = vec![
        module("main", &["main", "lighting", "colour-space", "noise"]),
        module("noise", &["noise"]),
        module("lighting", &["lighting", "colour-space"]),
        module("colour-space", &["colour-space"]),
    ];
    let text = format(&precompiled);
    assert_eq!(
        embedded_names(&text),
        ["noise", "colour_space", "lighting", "main"]
    );
    assert!(
        text.contains(
            "name: \"colour_space\",\n                    path: \"/tmp/shaders/colour-space.slang\",\n                    text: ::core::include_str!(\"/tmp/shaders/colour-space.slang\"),"
        ),
        "{text}"
    );
}

#[test]
fn a_file_that_a_module_includes_is_a_compile_error_with_the_feature_rhi_only() {
    let mut precompiled = precompiled(vec![saxpy()]);
    precompiled.interface.modules = vec![
        module("main", &["main", "part", "lighting", "constants"]),
        module("lighting", &["lighting", "constants"]),
    ];
    let text = format(&precompiled);
    let (wgpu, rhi) = text
        .split_once("::slango::__private::rhi_only! {")
        .expect("the items of the feature rhi");
    assert!(!wgpu.contains("compile_error"), "{wgpu}");
    let error = |module: &str, file: &str| {
        format!(
            "\"the Slang file `/tmp/shaders/{module}.slang` includes the file `/tmp/shaders/{file}.slang` with `#include` or `__include`, but the bindings embed only modules when slango has the feature `rhi`, so make the included file a module and `import` it\""
        )
    };
    for expected in [error("main", "part"), error("lighting", "constants")] {
        assert!(rhi.contains(&expected), "{expected}\n{rhi}");
    }
    assert_eq!(rhi.matches("::core::compile_error!").count(), 2, "{rhi}");
    assert_eq!(embedded_names(&text), ["lighting", "main"]);
}

#[test]
fn a_module_that_only_imports_gives_no_compile_error() {
    let mut precompiled = precompiled(vec![saxpy()]);
    precompiled.interface.modules = vec![
        module("main", &["main", "lighting"]),
        module("lighting", &["lighting"]),
    ];
    let text = format(&precompiled);
    assert!(!text.contains("compile_error"), "{text}");
}

#[test]
fn the_import_order_puts_each_module_after_the_modules_that_it_imports() {
    let modules = [
        module("main", &["main", "lighting", "colour-space", "noise"]),
        module("noise", &["noise"]),
        module("lighting", &["lighting", "colour-space"]),
        module("colour-space", &["colour-space"]),
    ];
    let ordered = super::in_import_order(&modules).expect("the modules import no cycle");
    let names: Vec<&str> = ordered.iter().map(|module| module.name.as_str()).collect();
    assert_eq!(names, ["noise", "colour_space", "lighting", "main"]);
}

#[test]
fn modules_that_import_each_other_or_no_module_are_a_compile_error() {
    let mut cyclic = precompiled(vec![saxpy()]);
    cyclic.interface.modules = vec![
        module("main", &["main", "left", "right"]),
        module("left", &["left", "right"]),
        module("right", &["right", "left"]),
    ];
    assert_eq!(
        error(&cyclic),
        (
            ErrorKind::Compile,
            "cannot generate the bindings: the modules `main`, `left`, `right` import each other, so no order loads each after the modules that it imports".to_owned()
        )
    );
    let mut empty = precompiled(vec![saxpy()]);
    empty.interface.modules.clear();
    assert_eq!(
        error(&empty),
        (
            ErrorKind::Compile,
            "cannot generate the bindings: Slang reports no module for the shader".to_owned()
        )
    );
}

#[test]
fn shader_loads_its_embedded_module_and_names_no_item_of_one_backend_outside_its_helper() {
    let text = format(&precompiled(vec![saxpy()]));
    let outside = outside_helpers(&text);
    assert!(
        text.contains("::slango::__private::load_embedded(device, &Self::EMBEDDED)"),
        "{text}"
    );
    assert_eq!(text.matches("const EMBEDDED:").count(), 2, "{text}");
    assert!(!outside.contains("ENCODING_VERSION =="), "{text}");
}

#[cfg(unix)]
#[test]
fn a_file_whose_path_is_not_utf8_is_unsupported() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let mut precompiled = precompiled(Vec::new());
    precompiled.interface.dependencies = vec![PathBuf::from(OsStr::from_bytes(b"/tmp/\xff.slang"))];
    assert_eq!(
        error(&precompiled),
        (
            ErrorKind::Unsupported,
            "cannot generate the bindings: the path `/tmp/\u{fffd}.slang` of a file that Slang read is not valid UTF-8".to_owned()
        )
    );
}

#[test]
fn a_keyword_becomes_a_raw_identifier_set_by_its_slang_name() {
    let text = format(&precompiled(vec![kernel(
        "loop",
        vec![parameter("type", scalar(Scalar::Uint32))],
    )]));
    for line in [
        "pub r#type: u32,",
        ".set(\"type\", args.r#type)",
        "pub fn r#loop(&self) -> ::slango::Result<Loop> {",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn a_buffer_without_a_built_in_element_type_is_unsupported() {
    let cases = [
        (
            ElementType::Plain {
                scalar: Scalar::Float32,
                components: 3,
            },
            "it is a structured buffer of `float3`, which has no built-in element type in slango",
        ),
        (
            ElementType::Plain {
                scalar: Scalar::Uint32,
                components: 2,
            },
            "it is a structured buffer of `uint2`, which has no built-in element type in slango",
        ),
        (
            ElementType::Plain {
                scalar: Scalar::Bool,
                components: 1,
            },
            "it is a structured buffer of `bool`, which has no built-in element type in slango",
        ),
        (
            ElementType::OtherPlain {
                name: "half".to_owned(),
            },
            "it is a structured buffer of `half`, which has no built-in element type in slango",
        ),
        (
            ElementType::OtherPlain {
                name: "vector<double,2>".to_owned(),
            },
            "it is a structured buffer of `vector<double,2>`, which has no built-in element type in slango",
        ),
        (
            ElementType::Composite,
            "it is a structured buffer of a matrix, an array, or another composite type, which has no built-in element type in slango",
        ),
    ];
    for (element, reason) in cases {
        let interface = precompiled(vec![kernel(
            "main",
            vec![parameter(
                "data",
                ParameterKind::Buffer {
                    access: Access::ReadWrite,
                    element,
                    packed: None,
                    used: true,
                },
            )],
        )]);
        assert_eq!(
            error(&interface),
            (
                ErrorKind::Unsupported,
                format!(
                    "cannot generate the bindings: the parameter `data` of the kernel `main` is not supported, because {reason}"
                )
            )
        );
    }
}

fn scene(used: bool) -> Parameter {
    parameter("scene", ParameterKind::AccelerationStructure { used })
}

fn results() -> Parameter {
    parameter("results", buffer(Access::ReadWrite, Scalar::Float32, 1))
}

/// Splits formatted bindings into the items inside every call of the helper
/// macro `helper` of `slango`, without the indentation of the call, and the
/// text outside those calls.
fn split_at(text: &str, helper: &str) -> (String, String) {
    let start = format!("::slango::__private::{helper}! {{\n");
    let mut calls = text.split(&start);
    let mut outside = calls.next().unwrap_or_default().to_owned();
    let mut items = String::new();
    for call in calls {
        let (body, rest) = call.split_once("\n}\n").unwrap_or((call, ""));
        for line in body.lines() {
            items.push_str(line.strip_prefix("    ").unwrap_or(line));
            items.push('\n');
        }
        outside.push_str(rest);
    }
    (items, outside)
}

pub(super) fn wgpu_form(text: &str) -> String {
    split_at(text, "wgpu_only").0
}

pub(super) fn rhi_form(text: &str) -> String {
    split_at(text, "rhi_only").0
}

/// Returns the text of formatted bindings outside every helper macro.
pub(super) fn outside_helpers(text: &str) -> String {
    let (_, text) = split_at(text, "wgpu_only");
    split_at(&text, "rhi_only").1
}

#[test]
fn a_kernel_that_uses_an_acceleration_structure_is_a_method_on_the_backend_rhi_only() {
    let text = format(&precompiled(vec![
        saxpy(),
        kernel("traceQueries", vec![scene(true), results()]),
    ]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for line in [
        "pub struct TraceQueriesArgs<'a> {",
        "pub scene: &'a ::slango::Tlas,",
        "pub struct TraceQueries {",
        "impl TraceQueries {",
        ".tlas(\"scene\", args.scene)",
        ".bind(\"results\", args.results)",
        "pub fn trace_queries(&self) -> ::slango::Result<TraceQueries> {",
        "::core::clone::Clone::clone(self.module.kernel(\"traceQueries\")?),",
    ] {
        assert!(rhi.contains(line), "{line}\n{text}");
        assert!(!outside.contains(line), "{line}\n{text}");
    }
    assert!(!outside.contains("::slango::Tlas"), "{text}");
    assert!(
        outside.contains("pub fn saxpy(&self) -> ::slango::Result<Saxpy> {"),
        "{text}"
    );
}

#[test]
fn an_unsupported_parameter_beside_an_acceleration_structure_leaves_the_other_kernels() {
    let mut trace = kernel(
        "traceQueries",
        vec![
            scene(true),
            parameter("holder.weight", scalar(Scalar::Float32)),
            parameter("holder.material.factor", scalar(Scalar::Float32)),
        ],
    );
    trace.structures = vec![UniformStructure {
        path: "holder".to_owned(),
        name: "Holder".to_owned(),
    }];
    let text = format(&precompiled(vec![saxpy(), trace]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    let error =
        "the parameter `holder.material.factor` of the kernel `traceQueries` is not supported";
    assert!(rhi.contains(error), "{text}");
    assert_eq!(text.matches("::core::compile_error!").count(), 1, "{text}");
    assert!(!outside.contains("compile_error"), "{text}");
    assert!(!text.contains("TraceQueries"), "{text}");
    assert!(
        outside.contains("pub fn saxpy(&self) -> ::slango::Result<Saxpy> {"),
        "{text}"
    );
}

#[test]
fn a_kernel_that_does_not_use_the_acceleration_structure_of_a_uniform_structure_is_generated() {
    let with_bvh = |name: &str, used: bool| {
        let mut kernel = kernel(
            name,
            vec![
                parameter("scene.bias", scalar(Scalar::Float32)),
                parameter("scene.bvh", ParameterKind::AccelerationStructure { used }),
            ],
        );
        kernel.structures = vec![UniformStructure {
            path: "scene".to_owned(),
            name: "Scene".to_owned(),
        }];
        kernel
    };
    let text = format(&precompiled(vec![
        with_bvh("traceQueries", true),
        with_bvh("clearResults", false),
    ]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for line in [
        "pub const fn new(bias: f32) -> Self {",
        "pub fn clear_results(&self) -> ::slango::Result<ClearResults> {",
        ".set(\"scene.bias\", args.scene.bias)",
    ] {
        assert!(outside.contains(line), "{line}\n{text}");
    }
    assert!(!text.contains("args.scene.bvh"), "{text}");
    assert!(
        rhi.contains("the parameter `scene.bvh` of the kernel `traceQueries` is not supported"),
        "{text}"
    );
}

#[test]
fn an_unsupported_parameter_that_a_plain_kernel_shares_with_rhi_only_items_is_an_error() {
    let points = || parameter("points", buffer(Access::ReadOnly, Scalar::Float32, 3));
    let plain = || kernel("clearResults", vec![points(), results()]);
    let trace = kernel("traceQueries", vec![scene(true), points()]);
    for precompiled in [
        ray_tracing(&STAGES, vec![scene(true), points()], vec![plain()]),
        precompiled(vec![trace, plain()]),
    ] {
        assert_eq!(
            error(&precompiled),
            (
                ErrorKind::Unsupported,
                "cannot generate the bindings: the parameter `points` of the kernel `clearResults` is not supported, because it is a structured buffer of `float3`, which has no built-in element type in slango".to_owned()
            )
        );
    }
}

#[test]
fn a_kernel_that_does_not_use_its_acceleration_structure_has_no_argument_for_it() {
    let text = format(&precompiled(vec![kernel(
        "clearResults",
        vec![scene(false), results()],
    )]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    assert!(!rhi.contains("pub struct ClearResults"), "{text}");
    assert!(!rhi.contains("pub fn clear_results("), "{text}");
    for line in [
        "pub struct ClearResultsArgs<'a> {",
        "pub fn clear_results(&self) -> ::slango::Result<ClearResults> {",
        "pub struct Shader {\n    module: ::slango::Module,\n}",
        ".call().bind(\"results\", args.results).dispatch(elements)",
    ] {
        assert!(outside.contains(line), "{line}\n{text}");
    }
    assert!(!text.contains("Tlas"), "{text}");
    assert!(!text.contains("args.scene"), "{text}");
}

#[test]
fn one_used_acceleration_structure_keeps_the_kernel_on_the_backend_rhi_in_either_order() {
    let unused = || {
        parameter(
            "spare",
            ParameterKind::AccelerationStructure { used: false },
        )
    };
    for parameters in [vec![scene(true), unused()], vec![unused(), scene(true)]] {
        let text = format(&precompiled(vec![kernel("trace", parameters)]));
        let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
        assert!(rhi.contains("pub scene: &'a ::slango::Tlas,"), "{text}");
        assert!(!text.contains("args.spare"), "{text}");
        assert!(!outside.contains("pub struct Trace"), "{text}");
    }
}

#[test]
fn a_method_of_a_kernel_takes_part_in_the_search_for_conflicts() {
    assert_eq!(
        error(&precompiled(vec![
            kernel("CSMain", Vec::new()),
            kernel("cs_main", vec![scene(false)]),
        ])),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the kernel `CSMain` and the kernel `cs_main` both become the Rust name `CsMain`".to_owned()
        )
    );
}

#[test]
fn the_methods_of_a_link_exist_on_the_backend_rhi_only() {
    let text = format(&precompiled(vec![saxpy()]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for signature in ["pub fn link_modules(", "pub fn from_module("] {
        assert!(rhi.contains(signature), "{signature}\n{text}");
        assert!(!outside.contains(signature), "{signature}\n{text}");
        assert!(!wgpu_form(&text).contains(signature), "{signature}\n{text}");
    }
}

#[test]
fn a_kernel_with_the_name_of_a_link_method_replaces_it() {
    let link_modules = "pub fn link_modules(\n";
    let from_module = "pub fn from_module(module: ::slango::Module)";
    for (names, kept, absent) in [
        (
            &["linkModules"][..],
            &[from_module][..],
            &[link_modules][..],
        ),
        (&["from_module"], &[link_modules], &[from_module]),
        (
            &["link_modules", "fromModule"],
            &[],
            &[link_modules, from_module],
        ),
    ] {
        let kernels = names.iter().map(|name| kernel(name, Vec::new())).collect();
        let text = format(&precompiled(kernels));
        for name in names {
            let method = format!("pub fn {}(&self)", snake_case(name));
            assert_eq!(text.matches(&method).count(), 1, "{method}\n{text}");
            assert!(
                !text.contains(&format!("[`Shader::{}`]", snake_case(name))),
                "{text}"
            );
        }
        for signature in kept {
            assert!(rhi_form(&text).contains(signature), "{signature}\n{text}");
        }
        for signature in absent {
            assert!(!text.contains(signature), "{signature}\n{text}");
        }
    }
}

#[test]
fn the_documentation_of_shader_names_the_method_of_each_kernel() {
    let text = format(&precompiled(vec![
        saxpy(),
        kernel("loop", vec![scene(false)]),
        kernel("traceQueries", vec![scene(true)]),
    ]));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for line in [
        "/// The method [`saxpy`](Self::saxpy) returns the kernel `saxpy`.",
        "pub fn r#loop(&self) -> ::slango::Result<Loop> {",
        "/// The method [`r#loop`](Self::loop) returns the kernel `loop`.",
        "/// The method `trace_queries` returns the kernel `traceQueries`, which",
    ] {
        assert!(outside.contains(line), "{line}\n{text}");
    }
    assert!(
        rhi.contains("pub fn trace_queries(&self) -> ::slango::Result<TraceQueries> {"),
        "{text}"
    );
    assert_eq!(text.matches("self.module.kernel(").count(), 3, "{text}");
}

const STAGES: [(RayTracingStage, &str); 6] = [
    (RayTracingStage::RayGeneration, "castRays"),
    (RayTracingStage::Miss, "missBlack"),
    (RayTracingStage::ClosestHit, "roomHit"),
    (RayTracingStage::AnyHit, "rejectOne"),
    (RayTracingStage::Intersection, "sphereIntersect"),
    (RayTracingStage::Callable, "shade_surface"),
];

pub(super) fn ray_tracing(
    entry_points: &[(RayTracingStage, &str)],
    parameters: Vec<Parameter>,
    kernels: Vec<KernelInterface>,
) -> Precompiled {
    let mut precompiled = precompiled(kernels);
    precompiled.interface.ray_tracing = RayTracingInterface {
        entry_points: entry_points
            .iter()
            .map(|(stage, name)| RayTracingEntryPoint {
                name: (*name).to_owned(),
                stage: *stage,
                uses_bindless: false,
            })
            .collect(),
        parameters,
        structures: Vec::new(),
    };
    precompiled
}

/// The text by which each ray tracing item starts, apart from the
/// enumerations of the stages.
const RAY_TRACING_ITEMS: [&str; 9] = [
    "pub struct ShaderHitGroup<'a> {",
    "impl<'a> ShaderHitGroup<'a> {",
    "pub struct RayTracingPipelineOptions<'a> {",
    "impl<'a> RayTracingPipelineOptions<'a> {",
    "pub struct RayTracingArgs",
    "pub struct ShaderRayTracingPipeline {",
    "impl ShaderRayTracingPipeline {",
    "pub fn ray_tracing_pipeline(",
    "pub fn ray_tracing_pipeline_with(",
];

#[test]
fn a_module_with_every_stage_gets_every_ray_tracing_item_on_the_backend_rhi_only() {
    let text = format(&ray_tracing(
        &STAGES,
        vec![scene(true), results()],
        vec![saxpy()],
    ));
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    for line in RAY_TRACING_ITEMS.into_iter().chain([
        "pub enum RayGeneration {\n    /// The entry point `castRays`.\n    CastRays,",
        "pub enum Miss {",
        "Self::MissBlack => \"missBlack\",",
        "pub enum ClosestHit {",
        "Self::RoomHit => \"roomHit\",",
        "pub enum AnyHit {",
        "Self::RejectOne => \"rejectOne\",",
        "pub enum Intersection {",
        "Self::SphereIntersect => \"sphereIntersect\",",
        "pub enum Callable {",
        "Self::ShadeSurface => \"shade_surface\",",
        "pub closest_hit: ::core::option::Option<ClosestHit>,",
        "pub any_hit: ::core::option::Option<AnyHit>,",
        "pub intersection: ::core::option::Option<Intersection>,",
        "hit_group = hit_group.with_closest_hit(entry.name());",
        "hit_group = hit_group.with_any_hit(entry.name());",
        "hit_group = hit_group.with_intersection(entry.name());",
        "pub miss: &'a [Miss],",
        "pub callable: &'a [Callable],",
        "pub hit_groups: &'a [ShaderHitGroup<'a>],",
        "builder = builder.miss(entry.name());",
        "builder = builder.callable(entry.name());",
        "self.ray_tracing_pipeline_with(options, |builder| builder)",
        "let builder = configure(builder.max_recursion(options.max_recursion));",
        "args: &RayTracingArgs<'_>,",
        "which a ray tracing entry point reads and writes.",
        "through which a ray tracing entry point traces rays.",
    ]) {
        assert!(rhi.contains(line), "{line}\n{text}");
        assert!(!outside.contains(line), "{line}\n{text}");
    }
    for name in ["RayGeneration", "Tlas", "HitGroup"] {
        assert!(!outside.contains(name), "{name}\n{text}");
    }
    assert!(
        outside.contains(
            "such as\n/// `ray_tracing_pipeline` and `RayTracingPipelineOptions`, exist only when"
        ),
        "{text}"
    );
    assert!(outside.contains("pub fn saxpy(&self)"), "{text}");
}

/// Returns the text of `text` from `start` to the end of the item that starts
/// there.
fn item<'a>(text: &'a str, start: &str) -> &'a str {
    let (_, rest) = text.split_once(start).expect("the item");
    rest.split_once("\n}\n").expect("the end of the item").0
}

#[test]
fn a_module_gets_the_same_ray_tracing_types_whichever_stages_it_has() {
    let every = rhi_form(&format(&ray_tracing(&STAGES, Vec::new(), Vec::new())));
    let one = rhi_form(&format(&ray_tracing(&STAGES[..1], Vec::new(), Vec::new())));
    for start in [
        "pub struct ShaderHitGroup<'a> {",
        "impl<'a> ShaderHitGroup<'a> {",
        "pub struct RayTracingPipelineOptions<'a> {",
        "impl<'a> RayTracingPipelineOptions<'a> {",
        "pub struct ShaderRayTracingPipeline {",
    ] {
        assert_eq!(item(&every, start), item(&one, start), "{start}");
    }
    for (name, words) in [
        ("Miss", "miss"),
        ("ClosestHit", "closest-hit"),
        ("AnyHit", "any-hit"),
        ("Intersection", "intersection"),
        ("Callable", "callable"),
    ] {
        assert!(every.contains(&format!("pub enum {name} {{\n")), "{every}");
        for line in [
            format!(
                "/// The {words} entry points of the module, which has none, so no value exists.\n"
            ),
            format!("pub enum {name} {{}}\n"),
        ] {
            assert!(one.contains(&line), "{line}\n{one}");
        }
    }
    assert_eq!(one.matches("match self {}").count(), 5, "{one}");
}

#[test]
fn the_pipeline_passes_on_only_the_entry_points_of_a_stage_that_the_module_has() {
    let text = format(&ray_tracing(
        &[
            (RayTracingStage::RayGeneration, "castRays"),
            (RayTracingStage::ClosestHit, "roomHit"),
        ],
        Vec::new(),
        Vec::new(),
    ));
    for line in [
        "let mut hit_group = ::slango::HitGroup::new(group.name);",
        "hit_group = hit_group.with_closest_hit(entry.name());",
        "= options.max_payload_size {",
        "builder = builder.max_payload_size(bytes);",
        "= options.max_attribute_size {",
        "builder = builder.max_attribute_size(bytes);",
        "let builder = configure(builder.max_recursion(options.max_recursion));",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    for absent in [
        "options.miss",
        "options.callable",
        "group.any_hit",
        "group.intersection",
    ] {
        assert!(!text.contains(absent), "{absent}\n{text}");
    }
    assert!(text.contains("pub struct RayTracingArgs {}"), "{text}");
    assert!(
        text.contains("args: &RayTracingArgs,\n            size: [u32; 3],"),
        "{text}"
    );
    assert!(text.contains("let RayTracingArgs {} = args;"), "{text}");
}

#[test]
fn a_hit_group_of_a_module_without_hit_stages_reaches_slango_with_its_name() {
    let text = format(&ray_tracing(&STAGES[..1], Vec::new(), Vec::new()));
    assert!(
        text.contains("let hit_group = ::slango::HitGroup::new(group.name);"),
        "{text}"
    );
}

#[test]
fn a_module_without_a_ray_generation_entry_point_gets_no_ray_tracing_item() {
    let without = format(&ray_tracing(&STAGES[1..], Vec::new(), vec![saxpy()]));
    assert_eq!(without, format(&precompiled(vec![saxpy()])));
}

#[test]
fn a_structure_that_only_a_trace_takes_gets_its_struct_and_is_set_field_by_field() {
    let mut precompiled = ray_tracing(
        &STAGES[..1],
        vec![parameter("fade.near", scalar(Scalar::Float32))],
        Vec::new(),
    );
    precompiled.interface.ray_tracing.structures = vec![UniformStructure {
        path: "fade".to_owned(),
        name: "Fade".to_owned(),
    }];
    let text = format(&precompiled);
    let (rhi, outside) = (rhi_form(&text), outside_helpers(&text));
    assert!(rhi.contains("pub fade: Fade,"), "{text}");
    assert!(
        rhi.contains(".set(\"fade.near\", args.fade.near)"),
        "{text}"
    );
    assert!(
        outside.contains("which a trace takes as a plain value."),
        "{text}"
    );
    assert!(outside.contains("pub struct Fade {"), "{text}");
}

#[test]
fn the_names_of_the_ray_tracing_items_take_part_in_the_search_for_conflicts() {
    let with_kernel = |name: &str| ray_tracing(&STAGES, Vec::new(), vec![kernel(name, Vec::new())]);
    let cases = [
        (
            with_kernel("miss"),
            "the enumeration `Miss` of the miss entry points and the kernel `miss` both become the Rust name `Miss`",
        ),
        (
            with_kernel("shaderHitGroup"),
            "the struct `ShaderHitGroup` of the ray tracing pipelines and the kernel `shaderHitGroup` both become the Rust name `ShaderHitGroup`",
        ),
        (
            with_kernel("rayTracing"),
            "the struct `RayTracingArgs` of the ray tracing pipelines and the arguments of the kernel `rayTracing` both become the Rust name `RayTracingArgs`",
        ),
        (
            with_kernel("rayTracingPipelineOptions"),
            "the struct `RayTracingPipelineOptions` of the ray tracing pipelines and the kernel `rayTracingPipelineOptions` both become the Rust name `RayTracingPipelineOptions`",
        ),
        (
            with_kernel("ray_tracing_pipeline"),
            "the method `ray_tracing_pipeline` of `Shader` and the kernel `ray_tracing_pipeline` both become the Rust name `ray_tracing_pipeline`",
        ),
        (
            with_kernel("shaderRayTracingPipeline"),
            "the struct `ShaderRayTracingPipeline` of the ray tracing pipelines and the kernel `shaderRayTracingPipeline` both become the Rust name `ShaderRayTracingPipeline`",
        ),
        (
            ray_tracing(
                &[
                    (RayTracingStage::RayGeneration, "castRays"),
                    (RayTracingStage::Miss, "missBlack"),
                    (RayTracingStage::Miss, "miss_black"),
                ],
                Vec::new(),
                Vec::new(),
            ),
            "the miss entry point `missBlack` and the miss entry point `miss_black` both become the Rust name `MissBlack`",
        ),
        (
            ray_tracing(
                &[(RayTracingStage::RayGeneration, "self")],
                Vec::new(),
                Vec::new(),
            ),
            "the ray generation entry point `self` becomes the Rust name `Self`, which is not a Rust identifier",
        ),
        (
            ray_tracing(
                &STAGES,
                vec![
                    parameter("cb.scale", scalar(Scalar::Float32)),
                    parameter("cb_scale", scalar(Scalar::Float32)),
                ],
                Vec::new(),
            ),
            "the parameter `cb.scale` of the ray tracing entry points and the parameter `cb_scale` of the ray tracing entry points both become the Rust name `cb_scale`",
        ),
    ];
    for (precompiled, detail) in cases {
        assert_eq!(
            error(&precompiled),
            (
                ErrorKind::NameConflict,
                format!("cannot name an item of the bindings: {detail}")
            )
        );
    }
}

#[test]
fn a_kernel_named_ray_tracing_pipeline_with_replaces_the_method_with_the_closure() {
    for name in ["ray_tracing_pipeline_with", "rayTracingPipelineWith"] {
        for parameters in [Vec::new(), vec![scene(true)]] {
            let text = format(&ray_tracing(
                &STAGES,
                Vec::new(),
                vec![kernel(name, parameters)],
            ));
            assert_eq!(
                text.matches("fn ray_tracing_pipeline_with(").count(),
                1,
                "{text}"
            );
            for line in [
                "pub fn ray_tracing_pipeline_with(&self) -> ::slango::Result<RayTracingPipelineWith> {",
                "pub fn ray_tracing_pipeline(",
                "builder = builder.miss(entry.name());",
                "let builder = builder.max_recursion(options.max_recursion);",
                "let pipeline = builder.build()?;",
            ] {
                assert!(text.contains(line), "{line}\n{text}");
            }
            for absent in ["self.ray_tracing_pipeline_with(", "configure"] {
                assert!(!text.contains(absent), "{absent}\n{text}");
            }
        }
    }
}

#[test]
fn a_ray_tracing_name_is_taken_in_every_module_with_a_ray_generation_entry_point_only() {
    let kernels = || vec![kernel("miss", Vec::new())];
    assert_eq!(
        error(&ray_tracing(&STAGES[..1], Vec::new(), kernels())),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the enumeration `Miss` of the miss entry points and the kernel `miss` both become the Rust name `Miss`".to_owned()
        )
    );
    let text = format(&precompiled(kernels()));
    assert!(
        text.contains("pub fn miss(&self) -> ::slango::Result<Miss> {"),
        "{text}"
    );
}

#[test]
fn a_structure_named_like_a_ray_tracing_item_conflicts() {
    let mut precompiled = ray_tracing(&STAGES, Vec::new(), Vec::new());
    precompiled.interface.ray_tracing.structures = vec![UniformStructure {
        path: "group".to_owned(),
        name: "ShaderHitGroup".to_owned(),
    }];
    assert_eq!(
        error(&precompiled),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the struct `ShaderHitGroup` of the ray tracing pipelines and the structure `ShaderHitGroup` both become the Rust name `ShaderHitGroup`".to_owned()
        )
    );
}

#[test]
fn an_unsupported_parameter_of_a_trace_is_a_compile_error_with_the_feature_rhi_only() {
    let empty = Structure {
        name: "Empty".to_owned(),
        size: 0,
        fields: Vec::new(),
    };
    let cases = [
        (
            buffer(Access::ReadOnly, Scalar::Float32, 3),
            "it is a structured buffer of `float3`, which has no built-in element type in slango",
        ),
        (
            ParameterKind::Buffer {
                access: Access::ReadOnly,
                element: ElementType::Structure(empty),
                packed: None,
                used: true,
            },
            "it is a structured buffer of the structure `Empty`, whose size is 0 bytes",
        ),
    ];
    for (kind, reason) in cases {
        let text = format(&ray_tracing(
            &STAGES,
            vec![parameter("data", kind)],
            Vec::new(),
        ));
        let error = format!(
            "\"cannot generate the bindings: the parameter `data` of the ray tracing entry points is not supported, because {reason}\""
        );
        assert!(rhi_form(&text).contains(&error), "{error}\n{text}");
        assert_eq!(text.matches("::core::compile_error!").count(), 1, "{text}");
        assert!(!outside_helpers(&text).contains("compile_error"), "{text}");
        assert!(!text.contains("RayTracingArgs"), "{text}");
    }
}

#[test]
fn two_kernels_with_one_rust_name_conflict() {
    assert_eq!(
        error(&precompiled(vec![
            kernel("scale_twice", Vec::new()),
            kernel("scaleTwice", Vec::new()),
        ])),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the kernel `scale_twice` and the kernel `scaleTwice` both become the Rust name `ScaleTwice`".to_owned()
        )
    );
}

#[test]
fn a_kernel_named_like_the_arguments_of_another_conflicts() {
    assert_eq!(
        error(&precompiled(vec![
            kernel("scale", Vec::new()),
            kernel("scaleArgs", Vec::new()),
        ])),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the arguments of the kernel `scale` and the kernel `scaleArgs` both become the Rust name `ScaleArgs`".to_owned()
        )
    );
}

#[test]
fn a_kernel_named_like_an_item_of_shader_conflicts() {
    let cases = [
        (
            "shader",
            "the struct `Shader` and the kernel `shader` both become the Rust name `Shader`",
        ),
        (
            "load",
            "an item of `Shader` and the kernel `load` both become the Rust name `load`",
        ),
        (
            "module",
            "an item of `Shader` and the kernel `module` both become the Rust name `module`",
        ),
        (
            "device",
            "an item of `Shader` reserved for a later version and the kernel `device` both become the Rust name `device`",
        ),
        (
            "render_pipeline",
            "an item of `Shader` reserved for a later version and the kernel `render_pipeline` both become the Rust name `render_pipeline`",
        ),
        (
            "shaderRenderPipeline",
            "a type reserved for a later version and the kernel `shaderRenderPipeline` both become the Rust name `ShaderRenderPipeline`",
        ),
    ];
    for (name, detail) in cases {
        assert_eq!(
            error(&precompiled(vec![kernel(name, Vec::new())])),
            (
                ErrorKind::NameConflict,
                format!("cannot name an item of the bindings: {detail}")
            )
        );
    }
}

#[test]
fn two_parameters_with_one_rust_name_conflict() {
    assert_eq!(
        error(&precompiled(vec![kernel(
            "main",
            vec![
                parameter("cb.scale", scalar(Scalar::Float32)),
                parameter("cb_scale", scalar(Scalar::Float32)),
            ],
        )])),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the parameter `cb.scale` of the kernel `main` and the parameter `cb_scale` of the kernel `main` both become the Rust name `cb_scale`".to_owned()
        )
    );
}

#[test]
fn a_parameter_that_cannot_be_a_rust_identifier_conflicts() {
    assert_eq!(
        error(&precompiled(vec![kernel(
            "main",
            vec![parameter("self", scalar(Scalar::Float32))],
        )])),
        (
            ErrorKind::NameConflict,
            "cannot name an item of the bindings: the parameter `self` of the kernel `main` becomes the Rust name `self`, which is not a Rust identifier".to_owned()
        )
    );
}
