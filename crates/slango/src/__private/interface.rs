use std::collections::HashMap;
use std::path::PathBuf;

use crate::error::Result;
use crate::layout::{
    self, Binding, Compilation, CompiledKernel, CompiledRayTracing, KernelLayout, PackedParameters,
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
    /// The elements of the buffers that the handles of the parameters name,
    /// each once, and each after those that its own handles name.
    pub pointees: Vec<Pointee>,
}

/// The elements of a structured buffer that a [`HandleType::Buffer`] names.
#[expect(
    clippy::exhaustive_structs,
    reason = "the module has no stability promise, and the tests of the generator build it with a literal"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointee {
    /// The type of the elements of the buffer, as for
    /// [`ParameterKind::Buffer`].
    pub element: ElementType,
    /// The structure of the elements with the packed layout, as for
    /// [`ParameterKind::Buffer`].
    pub packed: Option<Structure>,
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
    /// Whether the compiled code of the entry point reaches a resource through
    /// a `DescriptorHandle`, so that a trace needs a
    /// [`ResourceTable`](crate::ResourceTable). It is `false` for an entry
    /// point that a program cannot use.
    pub uses_bindless: bool,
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
    /// Whether the compiled code of the kernel reaches a resource through a
    /// `DescriptorHandle`, so that a call needs a
    /// [`ResourceTable`](crate::ResourceTable).
    pub uses_bindless: bool,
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
        /// Whether the compiled code of the kernel uses the buffer. It is
        /// always `true` for a parameter of the ray tracing entry points,
        /// whose use of a buffer is not known.
        used: bool,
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
        /// whose use of a structure is not known.
        used: bool,
    },
    /// A `ByteAddressBuffer` or `RWByteAddressBuffer`, which
    /// [`Call::cooperative_vector_matrix`](crate::Call::cooperative_vector_matrix)
    /// binds and the compiled code of the kernel does not use, because
    /// [`precompile_file`](super::precompile_file) refuses a kernel that uses
    /// one.
    UnusedCooperativeMatrix,
    /// A `DescriptorHandle`, which [`Call::handle`](crate::Call::handle)
    /// gives, or an array of them, which no call can set.
    Handle(HandleType),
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
    /// A `DescriptorHandle`.
    Handle(HandleType),
}

/// The type of a `DescriptorHandle`, by the type of the resource that it
/// names.
#[expect(
    clippy::exhaustive_enums,
    reason = "the module has no stability promise, and the generator matches every variant"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandleType {
    /// A `StructuredBuffer` or an `RWStructuredBuffer`, which a
    /// [`BufferHandle`](crate::BufferHandle) or an
    /// [`RwBufferHandle`](crate::RwBufferHandle) names.
    Buffer {
        /// Whether the shader can write the buffer.
        access: Access,
        /// The position of the elements of the buffer in
        /// [`Interface::pointees`].
        pointee: usize,
    },
    /// A `Texture2D` with `float` results, which a
    /// [`TextureHandle`](crate::TextureHandle) names.
    Texture,
    /// A `SamplerState`, which a [`SamplerHandle`](crate::SamplerHandle)
    /// names.
    Sampler,
    /// A `RaytracingAccelerationStructure`, which a
    /// [`TlasHandle`](crate::TlasHandle) names.
    AccelerationStructure,
    /// Any other resource, a buffer whose elements lead back to it, or an
    /// array that holds handles, none of which a handle of Rust names. It is
    /// also a buffer that the description leaves out, because the handles of
    /// its parameter lead to more buffer types than it holds.
    Other {
        /// The name that Slang gives the whole type, such as
        /// `DescriptorHandle<SamplerComparisonState>`. Behind more than one
        /// handle, the name leaves out the type arguments.
        name: String,
    },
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
    /// A `DescriptorHandle`.
    Handle(HandleType),
}

/// A Slang structure among the plain values of a kernel or of the ray tracing
/// entry points, such as the type of `uniform Params params;`, whose fields
/// are the parameters under its path.
///
/// The element of a constant buffer or a parameter block, such as `Params` of
/// `ConstantBuffer<Params> params;`, is such a structure when it has a name in
/// the source and holds plain values and handles only, also in the structures inside it.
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
    let mut pointees = Vec::new();
    let none = PackedParameters::default();
    let kernels = compilation
        .compiled
        .kernels
        .iter()
        .map(|compiled| {
            let packed = packed
                .kernels
                .iter()
                .find(|(name, _)| *name == compiled.layout.name)
                .map_or(&none, |(_, packed)| packed);
            kernel(compiled, packed, &mut pointees)
        })
        .collect();
    let ray_tracing = ray_tracing(&compilation.ray_tracing, &packed.ray_tracing, &mut pointees)?;
    Ok(Interface {
        kernels,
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
        ray_tracing,
        pointees,
    })
}

/// Returns the description of the ray tracing entry points of `records`,
/// whose walks took every binding as used, so that each of them holds the
/// same global parameters.
fn ray_tracing(
    records: &[CompiledRayTracing],
    packed: &PackedParameters,
    pointees: &mut Vec<Pointee>,
) -> Result<RayTracingInterface> {
    let entry_points: Vec<RayTracingEntryPoint> = records
        .iter()
        .map(|record| RayTracingEntryPoint {
            name: record.name.clone(),
            stage: ray_tracing_stage(record.stage),
            uses_bindless: record.usable.as_ref().is_ok_and(|layout| layout.uses_heap),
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
            for at in &layout.bindings {
                parameters.extend(binding(at, packed, pointees));
            }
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

fn kernel(
    kernel: &CompiledKernel,
    packed: &PackedParameters,
    pointees: &mut Vec<Pointee>,
) -> KernelInterface {
    let KernelLayout {
        name,
        thread_group_size,
        bindings,
        immediates,
        structures,
        uses_heap,
    } = &kernel.layout;
    let mut parameters = Vec::new();
    for at in bindings {
        parameters.extend(binding(at, packed, pointees));
    }
    if let Some(block) = immediates {
        parameters.extend(values(block, packed, pointees));
    }
    KernelInterface {
        name: name.clone(),
        thread_group_size: *thread_group_size,
        parameters,
        structures: uniform_structures(structures),
        uses_bindless: *uses_heap,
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
fn binding(
    binding: &Binding,
    packed: &PackedParameters,
    pointees: &mut Vec<Pointee>,
) -> Vec<Parameter> {
    let parameter = |kind| {
        vec![Parameter {
            path: binding.path.clone(),
            kind,
        }]
    };
    match &binding.resource {
        Resource::StorageBuffer {
            access,
            element,
            pointees: own,
            ..
        } => {
            let packed = packed.element(&binding.path);
            let mut describer = Describer {
                own,
                packed: packed.map_or(&[], |(_, pointees)| pointees),
                known: HashMap::new(),
                pointees,
            };
            let (element, packed) = describer.element(element, packed.map(|(element, _)| element));
            parameter(ParameterKind::Buffer {
                access: self::access(*access),
                element,
                packed,
                used: binding.usage == Usage::Used,
            })
        }
        Resource::UniformBuffer(block) => values(block, packed, pointees),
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

/// Returns the plain values and the handles of `block` in the order in which
/// the shader declares them.
fn values(
    block: &layout::UniformBlock,
    packed: &PackedParameters,
    pointees: &mut Vec<Pointee>,
) -> Vec<Parameter> {
    let mut handle_parameter = |handle: &layout::Handle| {
        let packed = packed.handle(&handle.path);
        let mut describer = Describer {
            own: &handle.pointees,
            packed: packed.map_or(&[], |packed| &packed.pointees),
            known: HashMap::new(),
            pointees: &mut *pointees,
        };
        let (ty, _) = describer.handle(&handle.ty, packed.map(|packed| &packed.ty));
        Parameter {
            path: handle.path.clone(),
            kind: ParameterKind::Handle(ty),
        }
    };
    let mut handles = block.handles.iter().peekable();
    let mut parameters = Vec::with_capacity(block.values.len() + block.handles.len());
    for (index, value) in block.values.iter().enumerate() {
        while let Some(handle) = handles.next_if(|handle| handle.values_before <= index) {
            parameters.push(handle_parameter(handle));
        }
        parameters.push(Parameter {
            path: value.path.clone(),
            kind: ParameterKind::Value(value_type(value.scalar, &value.shape)),
        });
    }
    parameters.extend(handles.map(handle_parameter));
    parameters
}

fn access(access: layout::Access) -> Access {
    match access {
        layout::Access::ReadOnly => Access::ReadOnly,
        layout::Access::ReadWrite => Access::ReadWrite,
    }
}

fn layout_access(access: Access) -> layout::Access {
    match access {
        Access::ReadOnly => layout::Access::ReadOnly,
        Access::ReadWrite => layout::Access::ReadWrite,
    }
}

/// Describes the types of one parameter in the layout of the backend wgpu and
/// in the packed layout side by side, each pair of element types once.
struct Describer<'a> {
    /// The element types that the handles of the parameter lead to.
    own: &'a [layout::ElementType],
    /// Those of the parameter in the packed layout.
    packed: &'a [layout::ElementType],
    /// The position in `pointees` of each described pair of a position in
    /// `own` and one in `packed`.
    known: HashMap<(usize, Option<usize>), usize>,
    /// The described elements of the whole module.
    pointees: &'a mut Vec<Pointee>,
}

impl Describer<'_> {
    /// Returns the description of `element`, with the packed structure of the
    /// element `packed` when both are structures.
    fn element(
        &mut self,
        element: &layout::ElementType,
        packed: Option<&layout::ElementType>,
    ) -> (ElementType, Option<Structure>) {
        let element = match element {
            layout::ElementType::Plain { scalar, components } => ElementType::Plain {
                scalar: self::scalar(*scalar),
                components: *components,
            },
            layout::ElementType::OtherPlain { name } => {
                ElementType::OtherPlain { name: name.clone() }
            }
            layout::ElementType::Structure(structure) => {
                let packed = match packed {
                    Some(layout::ElementType::Structure(packed)) => Some(packed),
                    _ => None,
                };
                let (structure, packed) = self.structure(structure, packed);
                return (ElementType::Structure(structure), packed);
            }
            layout::ElementType::Composite => ElementType::Composite,
            layout::ElementType::Handle(handle) => {
                let packed = match packed {
                    Some(layout::ElementType::Handle(packed)) => Some(packed),
                    _ => None,
                };
                ElementType::Handle(self.handle(handle, packed).0)
            }
        };
        (element, None)
    }

    fn structure(
        &mut self,
        structure: &layout::Structure,
        packed: Option<&layout::Structure>,
    ) -> (Structure, Option<Structure>) {
        let other = packed.map_or(&[][..], |packed| &packed.fields);
        let mut packed_fields = Vec::with_capacity(other.len());
        let mut fields = Vec::with_capacity(structure.fields.len());
        for (index, field) in structure.fields.iter().enumerate() {
            let other = other.get(index);
            let (ty, packed_ty) = self.field(&field.ty, other.map(|other| &other.ty));
            fields.push(self::field(field, ty));
            packed_fields.extend(
                other
                    .zip(packed_ty)
                    .map(|(other, ty)| self::field(other, ty)),
            );
        }
        for other in other.iter().skip(fields.len()) {
            packed_fields.push(field(other, self.lone_field(&other.ty)));
        }
        let described = |structure: &layout::Structure, fields| Structure {
            name: structure.name.clone(),
            size: structure.size,
            fields,
        };
        (
            described(structure, fields),
            packed.map(|packed| described(packed, packed_fields)),
        )
    }

    fn field(
        &mut self,
        ty: &layout::FieldType,
        packed: Option<&layout::FieldType>,
    ) -> (FieldType, Option<FieldType>) {
        match (ty, packed) {
            (
                layout::FieldType::Structure(structure),
                Some(layout::FieldType::Structure(packed)),
            ) => {
                let (structure, packed) = self.structure(structure, Some(packed));
                (
                    FieldType::Structure(structure),
                    packed.map(FieldType::Structure),
                )
            }
            (layout::FieldType::Handle(handle), Some(layout::FieldType::Handle(packed))) => {
                let (handle, packed) = self.handle(handle, Some(packed));
                (FieldType::Handle(handle), packed.map(FieldType::Handle))
            }
            _ => {
                let packed = packed.map(|packed| self.lone_field(packed));
                let ty = match ty {
                    layout::FieldType::Plain { scalar, shape } => {
                        FieldType::Value(value_type(*scalar, shape))
                    }
                    layout::FieldType::Structure(structure) => {
                        FieldType::Structure(self.structure(structure, None).0)
                    }
                    layout::FieldType::Handle(handle) => {
                        FieldType::Handle(self.handle(handle, None).0)
                    }
                    layout::FieldType::Other { name } => FieldType::Other { name: name.clone() },
                };
                (ty, packed)
            }
        }
    }

    /// Returns the description of the handle `handle`, and of the handle
    /// `packed` of the same place in the packed layout. When both name a
    /// buffer, they name one described pair of elements.
    fn handle(
        &mut self,
        handle: &layout::HandleType,
        packed: Option<&layout::HandleType>,
    ) -> (HandleType, Option<HandleType>) {
        let layout::HandleType::Buffer {
            access, pointee, ..
        } = handle
        else {
            return (
                without_elements(handle, self.own),
                packed.map(|packed| without_elements(packed, self.packed)),
            );
        };
        let (packed_access, packed_pointee) = match packed {
            Some(layout::HandleType::Buffer {
                access, pointee, ..
            }) => (Some(*access), Some(*pointee)),
            _ => (None, None),
        };
        let pointee = self.pointee(*pointee, packed_pointee);
        let buffer = |access| HandleType::Buffer {
            access: self::access(access),
            pointee,
        };
        let packed = match packed_access {
            Some(access) => Some(buffer(access)),
            None => packed.map(|packed| without_elements(packed, self.packed)),
        };
        (buffer(*access), packed)
    }

    /// Returns the position in the pointees of the module of the pair of the
    /// element types at `own` and at `packed`.
    fn pointee(&mut self, own: usize, packed: Option<usize>) -> usize {
        if let Some(known) = self.known.get(&(own, packed)) {
            return *known;
        }
        let packed_element = packed.map(|packed| pointee(self.packed, packed));
        let (element, structure) = self.element(pointee(self.own, own), packed_element);
        let described = Pointee {
            element,
            packed: structure,
        };
        let found = self.pointees.iter().position(|known| *known == described);
        let position = found.unwrap_or(self.pointees.len());
        if found.is_none() {
            self.pointees.push(described);
        }
        self.known.insert((own, packed), position);
        position
    }

    /// Returns the description of the type of a field that only the packed
    /// layout has, or has with another type.
    fn lone_field(&self, ty: &layout::FieldType) -> FieldType {
        match ty {
            layout::FieldType::Plain { scalar, shape } => {
                FieldType::Value(value_type(*scalar, shape))
            }
            layout::FieldType::Structure(structure) => FieldType::Structure(Structure {
                name: structure.name.clone(),
                size: structure.size,
                fields: structure
                    .fields
                    .iter()
                    .map(|field| self::field(field, self.lone_field(&field.ty)))
                    .collect(),
            }),
            layout::FieldType::Handle(handle) => {
                FieldType::Handle(without_elements(handle, self.packed))
            }
            layout::FieldType::Other { name } => FieldType::Other { name: name.clone() },
        }
    }
}

fn field(field: &layout::Field, ty: FieldType) -> Field {
    Field {
        name: field.name.clone(),
        offset: field.offset,
        ty,
    }
}

/// Returns the description of a handle that names no described elements, which
/// for a buffer is that of another type.
fn without_elements(handle: &layout::HandleType, pointees: &[layout::ElementType]) -> HandleType {
    match handle {
        layout::HandleType::Texture => HandleType::Texture,
        layout::HandleType::Sampler => HandleType::Sampler,
        layout::HandleType::AccelerationStructure => HandleType::AccelerationStructure,
        layout::HandleType::Buffer { .. } | layout::HandleType::Other { .. } => HandleType::Other {
            name: slang_layout_handle(handle, pointees),
        },
    }
}

/// Returns the element type at the position `index` of `pointees`, which are
/// [`Interface::pointees`] of a description or those of one parameter of a
/// layout, for an index that a handle of the same description or parameter
/// holds.
///
/// # Panics
///
/// Panics when the list has no such position, which no description has.
#[expect(
    clippy::expect_used,
    reason = "the walk makes each index with the element type that it names, and the decoder refuses any other"
)]
#[must_use]
pub fn pointee<T>(pointees: &[T], index: usize) -> &T {
    pointees
        .get(index)
        .expect("internal error: a handle names a pointee of its own description or parameter")
}

/// Returns the name of the Slang type of a handle, such as
/// `DescriptorHandle<StructuredBuffer<float4>>` or
/// `DescriptorHandle<Texture2D>`, in which a structure has its Slang name.
///
/// `pointees` is [`Interface::pointees`] of the description that holds the
/// handle.
///
/// # Panics
///
/// Panics when the handle names no element of `pointees`, as [`pointee`] does.
#[must_use]
pub fn slang_handle_type(handle: &HandleType, pointees: &[Pointee]) -> String {
    let (access, element) = match handle {
        HandleType::Buffer { access, pointee } => {
            (*access, &self::pointee(pointees, *pointee).element)
        }
        HandleType::Texture => return TEXTURE_HANDLE.to_owned(),
        HandleType::Sampler => return SAMPLER_HANDLE.to_owned(),
        HandleType::AccelerationStructure => return STRUCTURE_HANDLE.to_owned(),
        HandleType::Other { name } => return name.clone(),
    };
    let element = match element {
        ElementType::Plain { scalar, components } => slang_type(*scalar, *components),
        ElementType::OtherPlain { name } => name.clone(),
        ElementType::Structure(structure) => structure.name.clone(),
        ElementType::Handle(handle) => slang_handle_type(handle, pointees),
        ElementType::Composite => COMPOSITE.to_owned(),
    };
    slang_buffer_handle(layout_access(access), &element)
}

/// Returns the name of the Slang type of `handle`, whose buffers have the
/// element types `pointees`, as [`slang_handle_type`] gives it.
pub(crate) fn slang_layout_handle(
    handle: &layout::HandleType,
    pointees: &[layout::ElementType],
) -> String {
    let (access, element) = match handle {
        layout::HandleType::Buffer {
            access, pointee, ..
        } => (*access, self::pointee(pointees, *pointee)),
        layout::HandleType::Texture => return TEXTURE_HANDLE.to_owned(),
        layout::HandleType::Sampler => return SAMPLER_HANDLE.to_owned(),
        layout::HandleType::AccelerationStructure => return STRUCTURE_HANDLE.to_owned(),
        layout::HandleType::Other { name } => return name.clone(),
    };
    let element = match element {
        layout::ElementType::Plain { scalar, components } => {
            slang_type(self::scalar(*scalar), *components)
        }
        layout::ElementType::OtherPlain { name } => name.clone(),
        layout::ElementType::Structure(structure) => structure.name.clone(),
        layout::ElementType::Handle(handle) => slang_layout_handle(handle, pointees),
        layout::ElementType::Composite => COMPOSITE.to_owned(),
    };
    slang_buffer_handle(access, &element)
}

const TEXTURE_HANDLE: &str = "DescriptorHandle<Texture2D>";

const SAMPLER_HANDLE: &str = "DescriptorHandle<SamplerState>";

const STRUCTURE_HANDLE: &str = "DescriptorHandle<RaytracingAccelerationStructure>";

/// What stands for the name of an element type that is neither a scalar, a
/// vector, a structure, nor a handle.
pub(crate) const COMPOSITE: &str = "matrix or array";

/// Returns the name of the type of a handle of a structured buffer with
/// `access` whose elements have the type `element`.
pub(crate) fn slang_buffer_handle(access: layout::Access, element: &str) -> String {
    let prefix = match access {
        layout::Access::ReadOnly => "",
        layout::Access::ReadWrite => "RW",
    };
    format!("DescriptorHandle<{prefix}StructuredBuffer<{element}>>")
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
