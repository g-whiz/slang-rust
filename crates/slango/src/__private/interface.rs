use std::path::PathBuf;

use crate::error::Result;
use crate::layout::{
    self, Binding, Compilation, CompiledKernel, CompiledRayTracing, ElementStructure, KernelLayout,
    PackedStructures, Resource, Usage,
};
use crate::texture::TexelKind;

const DESCRIBE: &str = "describe a Slang module";

/// The description of a compiled Slang module that the generator of
/// `slango-codegen` reads: its kernels, its ray tracing entry points, the
/// files that Slang read, and the modules that it loaded.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    /// The compute entry points of the module, the functions that a dispatch
    /// runs, in the order of the module.
    pub kernels: Vec<KernelInterface>,
    /// The paths of the files that Slang read to compile the module: the
    /// file itself and every file that it imports.
    pub dependencies: Vec<PathBuf>,
    /// The module and every module that it imports, directly or through
    /// another module, in the order in which Slang lists the modules of its
    /// session.
    pub modules: Vec<LoadedModule>,
    /// The ray tracing entry points of the module and the global parameters
    /// that they share.
    pub ray_tracing: RayTracingInterface,
}

/// The description of the ray tracing entry points of a module, the
/// functions that the stages of a ray tracing pipeline run.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RayTracingInterface {
    /// The ray tracing entry points, in the order of the module.
    pub entry_points: Vec<RayTracingEntryPoint>,
    /// The global parameters of the module, which every ray tracing entry
    /// point shares, including the parameters that no entry point uses, in
    /// the order of their bindings, with the plain values of each uniform
    /// buffer at the place of the buffer. It is empty for a module without a
    /// ray generation entry point, which no program can trace.
    pub parameters: Vec<Parameter>,
    /// The structures among the plain values of the parameters, in the order
    /// of the walk of the parameters, an outer structure before the
    /// structures inside it. It is empty where `parameters` is.
    pub structures: Vec<UniformStructure>,
}

/// One ray tracing entry point of a module.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RayTracingEntryPoint {
    /// The name of the entry point in the Slang source.
    pub name: String,
    /// The stage of a ray tracing pipeline that runs the entry point.
    pub stage: RayTracingStage,
}

/// The stage of a [`RayTracingEntryPoint`].
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RayTracingStage {
    /// The stage of `[shader("raygeneration")]`, which a trace starts and
    /// which casts rays.
    RayGeneration,
    /// The stage of `[shader("miss")]`, which runs for a ray that hits
    /// nothing.
    Miss,
    /// The stage of `[shader("closesthit")]`, which runs for the hit nearest
    /// to the origin of a ray.
    ClosestHit,
    /// The stage of `[shader("anyhit")]`, which accepts or ignores each hit
    /// that a ray may have.
    AnyHit,
    /// The stage of `[shader("intersection")]`, which finds where a ray hits
    /// the geometry inside a box.
    Intersection,
    /// The stage of `[shader("callable")]`, which another entry point calls
    /// by its index.
    Callable,
}

/// A module that Slang loaded to compile a module: the module itself or one
/// that it imports.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedModule {
    /// The name of the module, which an `import` of it names, such as
    /// `my_helpers` for the file `my-helpers.slang`.
    pub name: String,
    /// The path of the file of the module.
    pub path: PathBuf,
    /// The paths of the files that Slang read for the module: its own file,
    /// the files that it includes, and the files of the modules that it
    /// imports.
    pub files: Vec<PathBuf>,
}

/// The description of one kernel, a compute entry point of a module.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelInterface {
    /// The name of the entry point in the Slang source.
    pub name: String,
    /// The number of threads in each thread group, along x, y, and z.
    pub thread_group_size: [u32; 3],
    /// Every parameter of the kernel, including the parameters that its
    /// compiled code does not use, in the order of their bindings, with the
    /// plain values of each uniform buffer at the place of the buffer and the
    /// `uniform` parameters of the entry point last.
    pub parameters: Vec<Parameter>,
    /// The structures among the plain values of the kernel, in the order of
    /// the walk of its parameters, an outer structure before the structures
    /// inside it.
    pub structures: Vec<UniformStructure>,
}

/// One parameter of a kernel, or of the ray tracing entry points of a module,
/// that a call or a trace sets or binds by its path.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    /// The path by which a call or a trace sets or binds the parameter, such
    /// as `scale`, `params.offset`, or `data`.
    pub path: String,
    /// What the parameter is, with its type.
    pub kind: ParameterKind,
}

/// What a parameter is, and so which method of [`Call`](crate::Call) gives it
/// to a kernel, and which method of the same name of
/// [`Trace`](crate::Trace) gives it to the ray tracing entry points.
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParameterKind {
    /// A plain value, such as a `float` or a `uint3`, which
    /// [`Call::set`](crate::Call::set) gives. A plain value inside a
    /// structure has the dotted path of its field.
    Value(ValueType),
    /// A structured buffer, which [`Call::bind`](crate::Call::bind) binds.
    Buffer {
        /// Whether the kernel can write the buffer.
        access: Access,
        /// The type of the elements of the buffer, with the layout of a
        /// structure that `slango` with the feature `wgpu` gives it.
        element: ElementType,
        /// The structure of the elements with the packed layout that
        /// `slango` with the feature `rhi` gives it, the scalar layout of
        /// SPIR-V, when the elements are a structure, and `None` otherwise.
        packed: Option<Structure>,
    },
    /// A texture, which [`Call::texture`](crate::Call::texture) binds.
    Texture {
        /// Whether the kernel can write the texture.
        access: Access,
        /// The Slang name of the type without its elements, such as
        /// `Texture2D` or `RWTexture3D`.
        name: String,
        /// The scalar type of the elements of the texture.
        scalar: Scalar,
    },
    /// A sampler, which [`Call::sampler`](crate::Call::sampler) binds.
    Sampler {
        /// Whether it is a `SamplerComparisonState`, which takes a sampler
        /// with a comparison, and not a `SamplerState`.
        compares: bool,
    },
    /// A `RaytracingAccelerationStructure`, which
    /// [`Call::tlas`](crate::Call::tlas) binds.
    AccelerationStructure {
        /// Whether the compiled code of the kernel uses the structure. It is
        /// always `true` for a parameter of the ray tracing entry points,
        /// whose code is not compiled for the description.
        used: bool,
    },
    /// A `ByteAddressBuffer` or `RWByteAddressBuffer`, which
    /// [`Call::cooperative_vector_matrix`](crate::Call::cooperative_vector_matrix)
    /// binds and the compiled code of the kernel does not use, because
    /// [`precompile_file`](super::precompile_file) refuses a kernel that uses
    /// one.
    UnusedCooperativeMatrix,
}

/// The type of a plain value: a scalar, a vector, a matrix, or an array of
/// fixed length of one of them.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueType {
    /// The scalar type of every component of the value.
    pub scalar: Scalar,
    /// How the scalars of the value are arranged.
    pub shape: Shape,
}

/// The scalar type of a plain value, the Slang `bool`, `int`, `uint`, or
/// `float`.
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    /// The Slang `bool`, a [`bool`] in Rust.
    Bool,
    /// The Slang `int`, an [`i32`] in Rust.
    Int32,
    /// The Slang `uint`, a [`u32`] in Rust.
    Uint32,
    /// The Slang `float`, an [`f32`] in Rust.
    Float32,
}

/// Returns the name of the Slang type of `components` scalars of the type
/// `scalar`, such as `float3`, or `uint` for one component, as this crate
/// names the type in its errors.
#[must_use]
pub fn slang_type(scalar: Scalar, components: u32) -> String {
    layout::slang_type(layout_scalar(scalar), components)
}

/// Returns the name of the Slang type of a plain value, such as `float3`,
/// `float2x3`, or `int3[4]`, with the lengths of nested arrays from the
/// outermost to the innermost.
///
/// The name tells apart every scalar type, vector, matrix, and array, so two
/// plain values have the same name exactly when they have the same type.
#[must_use]
pub fn slang_value_type(value: &ValueType) -> String {
    let mut lengths = Vec::new();
    let mut shape = &value.shape;
    while let Shape::Array {
        length, element, ..
    } = shape
    {
        lengths.push(*length);
        shape = element;
    }
    let components = match *shape {
        Shape::Scalar | Shape::Array { .. } => Vec::new(),
        Shape::Vector { length } => vec![length],
        Shape::Matrix { rows, columns } => vec![rows, columns],
    };
    layout::slang_type_name(layout_scalar(value.scalar), &components, &lengths)
}

/// Returns the name that [`slang_value_type`] gives a reflected plain value
/// of `scalar` and `shape`.
pub(crate) fn slang_layout_type(scalar: layout::Scalar, shape: &layout::Shape) -> String {
    slang_value_type(&value_type(scalar, shape))
}

/// How the scalars of a plain value are arranged.
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    /// One scalar.
    Scalar,
    /// A vector of `length` scalars, such as a `float3`.
    Vector {
        /// The number of components.
        length: u32,
    },
    /// A matrix of `rows` rows of `columns` scalars, such as a `float2x3`.
    Matrix {
        /// The number of rows.
        rows: u32,
        /// The number of columns of each row.
        columns: u32,
    },
    /// An array of fixed length.
    Array {
        /// The number of elements.
        length: u64,
        /// The distance in bytes from one element to the next.
        stride: u64,
        /// The shape of each element.
        element: Box<Shape>,
    },
}

/// Whether a kernel can write a structured buffer.
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// A `StructuredBuffer`, which the kernel only reads.
    ReadOnly,
    /// A `RWStructuredBuffer`, which the kernel reads and writes.
    ReadWrite,
}

/// The type of the elements of a structured buffer.
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElementType {
    /// A scalar or a vector of `bool`, `int`, `uint`, or `float`.
    Plain {
        /// The scalar type of each component.
        scalar: Scalar,
        /// The number of components, 1 for a scalar.
        components: u32,
    },
    /// A scalar or a vector of another scalar type, such as `half2`.
    OtherPlain {
        /// The name that Slang gives the type, such as `vector<half,2>`.
        name: String,
    },
    /// A structure.
    Structure(Structure),
    /// A matrix, an array, or another type that is neither a scalar, a
    /// vector, nor a structure.
    Composite,
}

/// A Slang structure that is the element of a structured buffer, or a field
/// of one, with its layout in the buffer.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Structure {
    /// The name of the structure in the Slang source.
    pub name: String,
    /// The size of the structure in bytes, which is its stride in the
    /// buffer.
    pub size: u64,
    /// The fields of the structure, in the order of the Slang source.
    pub fields: Vec<Field>,
}

/// A field of a [`Structure`].
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// The name of the field in the Slang source.
    pub name: String,
    /// The offset of the field from the start of the structure, in bytes.
    pub offset: u64,
    /// The type of the field.
    pub ty: FieldType,
}

/// The type of a [`Field`].
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldType {
    /// A plain value.
    Value(ValueType),
    /// A structure inside the structure.
    Structure(Structure),
    /// Any other type, such as a `half` or an array of structures.
    Other {
        /// The name that Slang gives the type.
        name: String,
    },
}

/// A Slang structure among the plain values of a kernel or of the ray tracing
/// entry points, such as the type of `uniform Params params;`, whose fields
/// are the parameters under its path.
///
/// The element of a constant buffer or a parameter block, such as `Params` of
/// `ConstantBuffer<Params> params;`, is such a structure when it has a name in
/// the source and holds plain values only, also in the structures inside it.
/// The fields of any other element, such as those of a `cbuffer`, are
/// parameters of no structure, with the name of the buffer as the first part
/// of their paths.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniformStructure {
    /// The path of the value of the structure, such as `params`.
    pub path: String,
    /// The name of the structure in the Slang source.
    pub name: String,
}

/// Returns the description of the kernels and of the ray tracing entry points
/// of a compilation, of the files that Slang read for it, and of the modules
/// that it loaded, with the packed structure of each structured buffer.
///
/// It fails for a module with a ray generation entry point when the walk
/// refused one of its ray tracing entry points, with the kind and the text of
/// that rejection.
pub(super) fn describe(compilation: &Compilation, packed: &PackedStructures) -> Result<Interface> {
    Ok(Interface {
        kernels: compilation
            .compiled
            .kernels
            .iter()
            .map(|compiled| {
                let structures = packed
                    .kernels
                    .iter()
                    .find(|(name, _)| *name == compiled.layout.name)
                    .map_or(&[][..], |(_, structures)| structures.as_slice());
                kernel(compiled, structures)
            })
            .collect(),
        dependencies: compilation.dependencies.iter().map(PathBuf::from).collect(),
        modules: compilation
            .modules
            .iter()
            .map(|module| LoadedModule {
                name: module.name.clone(),
                path: PathBuf::from(&module.path),
                files: module.files.iter().map(PathBuf::from).collect(),
            })
            .collect(),
        ray_tracing: ray_tracing(&compilation.ray_tracing, &packed.ray_tracing)?,
    })
}

/// Returns the description of the ray tracing entry points of `records`,
/// whose walks took every binding as used, so that each of them holds the
/// same global parameters.
fn ray_tracing(
    records: &[CompiledRayTracing],
    packed: &[ElementStructure],
) -> Result<RayTracingInterface> {
    let entry_points: Vec<RayTracingEntryPoint> = records
        .iter()
        .map(|record| RayTracingEntryPoint {
            name: record.name.clone(),
            stage: ray_tracing_stage(record.stage),
        })
        .collect();
    let mut parameters = Vec::new();
    let mut structures = Vec::new();
    if entry_points
        .iter()
        .any(|entry_point| entry_point.stage == RayTracingStage::RayGeneration)
    {
        let layouts = records
            .iter()
            .map(|record| {
                record
                    .usable
                    .as_ref()
                    .map_err(|rejection| rejection.error(DESCRIBE))
            })
            .collect::<Result<Vec<_>>>()?;
        if let Some(layout) = layouts.first() {
            parameters.extend(layout.bindings.iter().flat_map(|at| binding(at, packed)));
            structures = uniform_structures(&layout.structures);
        }
    }
    Ok(RayTracingInterface {
        entry_points,
        parameters,
        structures,
    })
}

fn ray_tracing_stage(stage: layout::RayTracingStage) -> RayTracingStage {
    match stage {
        layout::RayTracingStage::RayGeneration => RayTracingStage::RayGeneration,
        layout::RayTracingStage::Miss => RayTracingStage::Miss,
        layout::RayTracingStage::ClosestHit => RayTracingStage::ClosestHit,
        layout::RayTracingStage::AnyHit => RayTracingStage::AnyHit,
        layout::RayTracingStage::Intersection => RayTracingStage::Intersection,
        layout::RayTracingStage::Callable => RayTracingStage::Callable,
    }
}

fn kernel(kernel: &CompiledKernel, packed: &[ElementStructure]) -> KernelInterface {
    let KernelLayout {
        name,
        thread_group_size,
        bindings,
        immediates,
        structures,
    } = &kernel.layout;
    let mut parameters: Vec<Parameter> =
        bindings.iter().flat_map(|at| binding(at, packed)).collect();
    parameters.extend(immediates.iter().flat_map(values));
    KernelInterface {
        name: name.clone(),
        thread_group_size: *thread_group_size,
        parameters,
        structures: uniform_structures(structures),
    }
}

fn uniform_structures(structures: &[layout::UniformStructure]) -> Vec<UniformStructure> {
    structures
        .iter()
        .map(|structure| UniformStructure {
            path: structure.path.clone(),
            name: structure.name.clone(),
        })
        .collect()
}

/// Returns the parameters that a binding gives.
fn binding(binding: &Binding, packed: &[ElementStructure]) -> Vec<Parameter> {
    let parameter = |kind| {
        vec![Parameter {
            path: binding.path.clone(),
            kind,
        }]
    };
    match &binding.resource {
        Resource::StorageBuffer {
            access, element, ..
        } => parameter(ParameterKind::Buffer {
            access: self::access(*access),
            element: element_type(element),
            packed: packed
                .iter()
                .find(|(path, _)| *path == binding.path)
                .map(|(_, structure)| self::structure(structure)),
        }),
        Resource::UniformBuffer(block) => values(block),
        Resource::Texture(ty) => parameter(ParameterKind::Texture {
            access: access(ty.access),
            name: ty.to_string(),
            scalar: match ty.kind {
                TexelKind::Float => Scalar::Float32,
                TexelKind::Sint => Scalar::Int32,
                TexelKind::Uint => Scalar::Uint32,
            },
        }),
        Resource::Sampler { compares } => parameter(ParameterKind::Sampler {
            compares: *compares,
        }),
        Resource::CooperativeVectorMatrix { .. } => {
            parameter(ParameterKind::UnusedCooperativeMatrix)
        }
        Resource::AccelerationStructure => parameter(ParameterKind::AccelerationStructure {
            used: match binding.usage {
                Usage::Used => true,
                Usage::Unused => false,
            },
        }),
    }
}

fn access(access: layout::Access) -> Access {
    match access {
        layout::Access::ReadOnly => Access::ReadOnly,
        layout::Access::ReadWrite => Access::ReadWrite,
    }
}

fn values(block: &layout::UniformBlock) -> Vec<Parameter> {
    block
        .values
        .iter()
        .map(|value| Parameter {
            path: value.path.clone(),
            kind: ParameterKind::Value(value_type(value.scalar, &value.shape)),
        })
        .collect()
}

fn value_type(scalar: layout::Scalar, shape: &layout::Shape) -> ValueType {
    ValueType {
        scalar: self::scalar(scalar),
        shape: self::shape(shape),
    }
}

fn scalar(scalar: layout::Scalar) -> Scalar {
    match scalar {
        layout::Scalar::Bool => Scalar::Bool,
        layout::Scalar::Int32 => Scalar::Int32,
        layout::Scalar::Uint32 => Scalar::Uint32,
        layout::Scalar::Float32 => Scalar::Float32,
    }
}

fn layout_scalar(scalar: Scalar) -> layout::Scalar {
    match scalar {
        Scalar::Bool => layout::Scalar::Bool,
        Scalar::Int32 => layout::Scalar::Int32,
        Scalar::Uint32 => layout::Scalar::Uint32,
        Scalar::Float32 => layout::Scalar::Float32,
    }
}

fn shape(shape: &layout::Shape) -> Shape {
    match shape {
        layout::Shape::Scalar => Shape::Scalar,
        layout::Shape::Vector { length } => Shape::Vector { length: *length },
        layout::Shape::Matrix { rows, columns, .. } => Shape::Matrix {
            rows: *rows,
            columns: *columns,
        },
        layout::Shape::Array {
            length,
            stride,
            element,
        } => Shape::Array {
            length: *length,
            stride: *stride,
            element: Box::new(self::shape(element)),
        },
    }
}

fn element_type(element: &layout::ElementType) -> ElementType {
    match element {
        layout::ElementType::Plain { scalar, components } => ElementType::Plain {
            scalar: self::scalar(*scalar),
            components: *components,
        },
        layout::ElementType::OtherPlain { name } => ElementType::OtherPlain { name: name.clone() },
        layout::ElementType::Structure(inner) => ElementType::Structure(structure(inner)),
        layout::ElementType::Composite => ElementType::Composite,
    }
}

fn structure(structure: &layout::Structure) -> Structure {
    Structure {
        name: structure.name.clone(),
        size: structure.size,
        fields: structure
            .fields
            .iter()
            .map(|field| Field {
                name: field.name.clone(),
                offset: field.offset,
                ty: match &field.ty {
                    layout::FieldType::Plain { scalar, shape } => {
                        FieldType::Value(value_type(*scalar, shape))
                    }
                    layout::FieldType::Structure(inner) => {
                        FieldType::Structure(self::structure(inner))
                    }
                    layout::FieldType::Other { name } => FieldType::Other { name: name.clone() },
                },
            })
            .collect(),
    }
}
