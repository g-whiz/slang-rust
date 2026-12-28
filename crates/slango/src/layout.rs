use std::cell::{Cell, RefCell};
use std::fmt;
use std::path::PathBuf;

use slang_compiler::reflection::{EntryPointLayout, ProgramLayout, Type, Variable};
use slang_compiler::reflection::{
    LayoutSize, LayoutUnits, ResourceAccess, ResourceBaseShape, ScalarType, TypeKind, TypeLayout,
    VariableLayout,
};
use slang_compiler::{
    BindingIndex, BindingSpace, CompileTarget, CompilerOptions, Component, Diagnostics, EntryPoint,
    GlobalSession, LinkedProgram, MatrixLayoutMode, Metadata, ParameterCategory, Session, Stage,
    Target, TargetIndex, Toggle,
};

use crate::error::{Error, ErrorKind, Result};
use crate::texture::{TexelKind, TextureShape, TextureType};

mod composition;

pub(crate) use composition::{
    Composition, EntryComponent, GenericEntryPoint, entry_point_role, entry_points_of,
    generic_entry_point, is_generic,
};

mod handle;
mod moved;
mod stored;

pub(crate) use handle::MAX_POINTEES;
pub(crate) use stored::stored_resource;

const LOAD: &str = "load a Slang module";

/// The size in bytes of every scalar that the walk records apart from a
/// `bool`, whose size depends on the target.
pub(crate) const SCALAR_SIZE: u64 = 4;

/// The layout snapshot of one kernel, the owned facts from which the
/// backend builds its layouts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KernelLayout {
    pub(crate) name: String,
    pub(crate) thread_group_size: [u32; 3],
    /// The bindings of the kernel, ordered by set and binding.
    pub(crate) bindings: Vec<Binding>,
    /// The `uniform` parameters of the entry point, which the dispatch
    /// passes as immediates, when it has any.
    pub(crate) immediates: Option<UniformBlock>,
    /// The structures among the plain values of the kernel, in the order of
    /// the walk, which the generator of typed bindings reads.
    pub(crate) structures: Vec<UniformStructure>,
    /// Whether the code reads the bindless heap, through which a shader reaches
    /// the resource of a `DescriptorHandle`.
    pub(crate) uses_heap: bool,
}

/// A structure among the plain values of a kernel, whose fields are the
/// plain values under its path, which is also the element of a constant
/// buffer or a parameter block that has a name and holds plain values only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UniformStructure {
    pub(crate) path: String,
    /// The Slang name of the structure.
    pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    /// The parameter path, which is empty for the constant buffer that holds
    /// the global plain values.
    pub(crate) path: String,
    pub(crate) set: u32,
    pub(crate) index: u32,
    pub(crate) usage: Usage,
    pub(crate) resource: Resource,
}

impl AsRef<Self> for Binding {
    fn as_ref(&self) -> &Self {
        self
    }
}

impl Binding {
    /// Returns the paths at which a program can set the binding: those of the
    /// plain values, the pointers, and the handles of a block, or that of a
    /// resource.
    pub(crate) fn settable_paths(&self) -> impl Iterator<Item = &str> {
        let (block, resource) = match &self.resource {
            Resource::UniformBuffer(block) => (Some(block), None),
            Resource::StorageBuffer { .. }
            | Resource::Texture(_)
            | Resource::Sampler { .. }
            | Resource::AccelerationStructure
            | Resource::CooperativeVectorMatrix { .. } => (None, Some(self.path.as_str())),
        };
        block
            .into_iter()
            .flat_map(UniformBlock::paths)
            .chain(resource)
    }
}

/// Where a binding of a kernel sits among the parameters of its program,
/// which the walk records beside the layout snapshot of the kernel for the
/// backend that sets each parameter by its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    /// Whether the binding belongs to the parameters of the entry point,
    /// rather than to the global parameters.
    pub(crate) in_entry_point: bool,
    /// Whether the path of the binding passes through a structure that is
    /// a plain parameter, or a field of one, rather than the element of a
    /// constant buffer or a parameter block.
    pub(crate) in_structure: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Usage {
    Used,
    Unused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Resource {
    StorageBuffer {
        access: Access,
        stride: u64,
        element: ElementType,
        /// The element types of the buffers that the handles in the elements
        /// lead to, as [`HandleType::Buffer`] names them.
        pointees: Vec<ElementType>,
    },
    UniformBuffer(UniformBlock),
    /// A texture that a shader reads, such as a `Texture2D`, or also writes,
    /// such as a `RWTexture2D`.
    Texture(TextureType),
    /// A `SamplerState`, or a `SamplerComparisonState`, which compares.
    Sampler {
        compares: bool,
    },
    /// A `RaytracingAccelerationStructure`, which a top-level acceleration
    /// structure binds.
    AccelerationStructure,
    /// A `ByteAddressBuffer`, or an `RWByteAddressBuffer`, which a
    /// cooperative vector matrix binds.
    CooperativeVectorMatrix {
        access: Access,
    },
}

#[cfg(test)]
impl Resource {
    /// A `Texture2D` with elements of `float`.
    pub(crate) const FLOAT_TEXTURE: Self = Self::Texture(TextureType {
        shape: TextureShape::D2,
        kind: TexelKind::Float,
        access: Access::ReadOnly,
    });

    /// A `SamplerState`.
    pub(crate) const PLAIN_SAMPLER: Self = Self::Sampler { compares: false };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    ReadOnly,
    ReadWrite,
}

/// The element type of a structured buffer, which the check of a bound
/// buffer compares with the element type of the buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ElementType {
    /// A scalar or a vector of `bool`, `int`, `uint`, or `float`, with its
    /// number of components, 1 for a scalar.
    Plain { scalar: Scalar, components: u32 },
    /// A scalar or a vector of another scalar type, such as `half2`, which
    /// no Rust element type has, with the name that Slang gives it.
    OtherPlain { name: String },
    /// A structure, whose bound buffer is checked by its stride alone.
    Structure(Structure),
    /// A matrix, an array, or another type that is neither a scalar, a
    /// vector, nor a structure, whose bound buffer is checked by its stride
    /// alone.
    Composite,
    /// A `DescriptorHandle`.
    Handle(HandleType),
}

/// The type of a `DescriptorHandle<T>`, by its `T`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HandleType {
    /// A `StructuredBuffer` or an `RWStructuredBuffer`, with the stride of
    /// its elements and the position of their type among the `pointees` of the
    /// parameter that holds the handle. A type of the pointees names only
    /// types before it.
    ///
    /// The type is not in place, because many handles can lead to one buffer
    /// type, and a copy for each would double with every level of buffers.
    Buffer {
        access: Access,
        stride: u64,
        pointee: usize,
    },
    /// A `Texture2D` whose result type has the scalar type `float`.
    Texture,
    /// A `SamplerState`.
    Sampler,
    /// A `RaytracingAccelerationStructure`.
    AccelerationStructure,
    /// Any other `T`, a buffer whose elements lead back to it, or an array
    /// that holds handles, with the name that Slang gives the whole type. Behind
    /// more than one handle, the name leaves out the type arguments. No handle
    /// of Rust has this type. The handles of a parameter whose buffer types have
    /// no end also reach this type after a fixed number of them.
    Other { name: String },
}

/// A structure that is the element of a structured buffer, with its layout
/// in the buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Structure {
    /// The Slang name of the structure.
    pub(crate) name: String,
    /// The size of the structure in bytes.
    pub(crate) size: u64,
    pub(crate) fields: Vec<Field>,
}

/// A field of a structure, at its byte offset in the structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Field {
    pub(crate) name: String,
    pub(crate) offset: u64,
    pub(crate) ty: FieldType,
}

/// The type of a field of a structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FieldType {
    /// A scalar, vector, matrix, or array of `bool`, `int`, `uint`, or
    /// `float`.
    Plain {
        scalar: Scalar,
        shape: Shape,
    },
    Structure(Structure),
    /// A `DescriptorHandle`.
    Handle(HandleType),
    /// Any other type, with the name that Slang gives it.
    Other {
        name: String,
    },
}

/// A block of plain values, a uniform buffer or the immediates, with its
/// size in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UniformBlock {
    pub(crate) size: u64,
    pub(crate) values: Vec<PlainValue>,
    /// The pointers of the block, each of which takes the 8 bytes of the
    /// address of a buffer. Only a kernel of the backend rhi can use one, so
    /// the encoding of a module leaves them out.
    pub(crate) pointers: Vec<Pointer>,
    /// The handles of the block, each of which takes 8 bytes.
    pub(crate) handles: Vec<Handle>,
}

/// A `DescriptorHandle` of a block of plain values, or an array of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Handle {
    pub(crate) path: String,
    /// How many of the plain values of the block the shader declares before
    /// the handle.
    pub(crate) values_before: usize,
    pub(crate) ty: HandleType,
    /// The element types of the buffers that the handle leads to, as
    /// [`HandleType::Buffer`] names them.
    pub(crate) pointees: Vec<ElementType>,
    pub(crate) numbers: Numbers,
}

/// The plain numbers that the layout has in the place of a handle, which code
/// that does not read the bindless heap takes instead of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Numbers {
    /// The numbers of a handle or of an array of them, such as a `uint2`.
    Plain(PlainValue),
    /// None, on a target that lays a handle out in another way.
    None,
    /// Numbers that the crate cannot write, of an array of handles, with what
    /// the array is, such as "an array whose length is a link-time constant".
    Unsupported(String),
}

impl UniformBlock {
    /// Returns the paths of the plain values, then of the pointers, and then of
    /// the handles.
    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        let values = self.values.iter().map(|value| value.path.as_str());
        let pointers = self.pointers.iter().map(|pointer| pointer.path.as_str());
        let handles = self.handles.iter().map(|handle| handle.path.as_str());
        values.chain(pointers).chain(handles)
    }
}

/// A pointer of a block of plain values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pointer {
    pub(crate) path: String,
    /// The size in bytes of one value that the pointer points to, or
    /// [`UNKNOWN_POINTEE_SIZE`] when Slang reports none.
    pub(crate) pointee_size: u64,
}

/// The size in bytes that a buffer has at least when its address is given to
/// a pointer whose values have no size, such as a `void*`: that of the
/// largest vector of 32-bit numbers.
pub(crate) const UNKNOWN_POINTEE_SIZE: u64 = 16;

/// A plain value at its byte offset in its block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlainValue {
    pub(crate) path: String,
    pub(crate) offset: u64,
    pub(crate) size: u64,
    pub(crate) scalar: Scalar,
    /// The size in bytes of each scalar of the value: 4, or 1 for a `bool`
    /// on a target that lays a `bool` out in one byte, such as PTX and
    /// host-callable.
    pub(crate) scalar_size: u64,
    pub(crate) shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scalar {
    Bool,
    Int32,
    Uint32,
    Float32,
}

impl Scalar {
    /// Returns the scalar that Slang calls `scalar`, or `None` for one that
    /// the crate cannot carry.
    pub(crate) fn from_slang(scalar: ScalarType) -> Option<Self> {
        match scalar {
            ScalarType::Bool => Some(Self::Bool),
            ScalarType::Int32 => Some(Self::Int32),
            ScalarType::Uint32 => Some(Self::Uint32),
            ScalarType::Float32 => Some(Self::Float32),
            _ => None,
        }
    }
}

pub(crate) fn slang_scalar_name(scalar: Scalar) -> &'static str {
    match scalar {
        Scalar::Bool => "bool",
        Scalar::Int32 => "int",
        Scalar::Uint32 => "uint",
        Scalar::Float32 => "float",
    }
}

/// Returns the name of the Slang type of `components` scalars of the type
/// `scalar`, such as `float2`, or `uint` for one component.
pub(crate) fn slang_type(scalar: Scalar, components: u32) -> String {
    let vector = [components];
    slang_type_name::<_, u64>(scalar, if components == 1 { &[] } else { &vector }, &[])
}

/// Returns the name of a Slang type, such as `float3[4]` or `float2x3[2][5]`:
/// a scalar, vector, or matrix of the scalar type `scalar`, whose dimensions
/// have the sizes `components`, none for a scalar, in nested arrays of the
/// lengths `lengths`, from the outermost to the innermost.
///
/// A vector of one component is `vector<float, 1>`, because Slang has no
/// shorter name for it.
pub(crate) fn slang_type_name<N, L>(scalar: Scalar, components: &[N], lengths: &[L]) -> String
where
    N: fmt::Display + PartialEq + From<u8>,
    L: fmt::Display,
{
    let name = slang_scalar_name(scalar);
    let lengths = subscripts(lengths);
    match components {
        [length] if *length == N::from(1) => format!("vector<{name}, 1>{lengths}"),
        _ => {
            let sizes: Vec<String> = components.iter().map(ToString::to_string).collect();
            format!("{name}{}{lengths}", sizes.join("x"))
        }
    }
}

/// Returns `indexes` as Slang subscripts, such as `[2][3]`.
pub(crate) fn subscripts<T: fmt::Display>(indexes: &[T]) -> String {
    let subscripts: Vec<String> = indexes.iter().map(|index| format!("[{index}]")).collect();
    subscripts.concat()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Scalar,
    Vector {
        length: u32,
    },
    Matrix {
        rows: u32,
        columns: u32,
        row_stride: u64,
    },
    Array {
        length: u64,
        stride: u64,
        element: Box<Shape>,
    },
}

/// The stage of a vertex or fragment entry point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RenderStage {
    Vertex,
    Fragment,
}

/// The stage of an entry point of a ray tracing pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RayTracingStage {
    RayGeneration,
    Miss,
    ClosestHit,
    AnyHit,
    Intersection,
    Callable,
}

impl RayTracingStage {
    /// Returns the noun of an entry point of the stage, such as "miss
    /// entry point".
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::RayGeneration => "ray generation entry point",
            Self::Miss => "miss entry point",
            Self::ClosestHit => "closest-hit entry point",
            Self::AnyHit => "any-hit entry point",
            Self::Intersection => "intersection entry point",
            Self::Callable => "callable entry point",
        }
    }
}

/// One entry point of a ray tracing stage as one compilation yields it: the
/// bindings of the global parameters that it uses, or the rejection that
/// makes it unusable.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CompiledRayTracing {
    pub(crate) name: String,
    pub(crate) stage: RayTracingStage,
    pub(crate) usable: std::result::Result<RayTracingLayout, Rejection>,
}

/// The layout snapshot of an entry point of a ray tracing stage: the
/// bindings of the global parameters, ordered by set and binding, each with
/// the usage of this entry point. The entry point has no parameters of its
/// own that a program sets, because the walk rejects them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RayTracingLayout {
    pub(crate) bindings: Vec<Binding>,
    /// The structures among the global plain values, in the order of the
    /// walk, which the generator of typed bindings reads.
    pub(crate) structures: Vec<UniformStructure>,
    /// Whether the code reads the bindless heap, through which a shader reaches
    /// the resource of a `DescriptorHandle`.
    pub(crate) uses_heap: bool,
}

/// The layout snapshot of one vertex or fragment entry point, the owned facts
/// from which a render pipeline builds its layouts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderLayout {
    /// The bindings of the entry point, ordered by set and binding, each
    /// with the usage of this entry point.
    pub(crate) bindings: Vec<Binding>,
    /// The `uniform` parameters of the entry point, which a render pipeline
    /// rejects, when it has any.
    pub(crate) immediates: Option<UniformBlock>,
    /// The vertex attributes, ordered as the walk visits them, which is
    /// empty for a fragment entry point.
    pub(crate) attributes: Vec<Attribute>,
    /// Whether the code reads the bindless heap, through which a shader reaches
    /// the resource of a `DescriptorHandle`.
    pub(crate) uses_heap: bool,
}

/// One vertex attribute of a vertex entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attribute {
    pub(crate) path: String,
    pub(crate) location: u32,
    pub(crate) scalar: Scalar,
    /// The number of components, 1 for a scalar.
    pub(crate) components: u32,
    pub(crate) usage: Usage,
}

/// The offsets that one variable adds along the path of a walk, in the units
/// of each parameter category.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Offsets {
    pub(crate) set: u64,
    pub(crate) binding: u64,
    pub(crate) byte: u64,
    pub(crate) register_space: u64,
    pub(crate) location: u64,
    pub(crate) registers: Registers,
}

/// The parameter categories of the register classes of a target that places
/// each resource in a register of its class, such as DXIL, in the order of
/// the arrays of [`Registers`].
const REGISTER_CLASSES: [ParameterCategory; 4] = [
    ParameterCategory::ShaderResource,
    ParameterCategory::UnorderedAccess,
    ParameterCategory::ConstantBuffer,
    ParameterCategory::SamplerState,
];

/// The register index and the register space in each register class of
/// [`REGISTER_CLASSES`], which a target such as DXIL reports in place of a
/// set and a binding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Registers {
    pub(crate) index: [u64; 4],
    pub(crate) space: [u64; 4],
}

/// The running sums of a walk at one variable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Position {
    pub(crate) set: u64,
    pub(crate) binding: u64,
    pub(crate) byte: u64,
    pub(crate) register_space: u64,
    /// The location of a varying input.
    pub(crate) location: u64,
    pub(crate) registers: Registers,
}

impl Position {
    pub(crate) fn descend(self, offsets: Offsets) -> Self {
        let mut registers = self.registers;
        for (sum, offset) in registers.index.iter_mut().zip(offsets.registers.index) {
            *sum += offset;
        }
        for (sum, offset) in registers.space.iter_mut().zip(offsets.registers.space) {
            *sum += offset;
        }
        Self {
            set: self.set + offsets.set,
            binding: self.binding + offsets.binding,
            byte: self.byte + offsets.byte,
            register_space: self.register_space + offsets.register_space,
            location: self.location + offsets.location,
            registers,
        }
    }

    /// The position inside a parameter block, whose set and register spaces
    /// are the running sum of the register-space offsets and whose bindings
    /// and registers restart at 0.
    pub(crate) fn parameter_block(self) -> Self {
        Self {
            set: self.register_space,
            binding: 0,
            registers: Registers {
                index: [0; 4],
                space: [self.register_space; 4],
            },
            ..self
        }
    }

    /// The position of the element of a constant buffer or parameter block,
    /// whose byte offsets restart at 0.
    pub(crate) fn block_element(self) -> Self {
        Self { byte: 0, ..self }
    }
}

/// One compute entry point as one compilation yields it: its layout snapshot
/// and its SPIR-V, whose entry point keeps the Slang name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CompiledKernel {
    pub(crate) layout: KernelLayout,
    pub(crate) spirv: Vec<u32>,
    /// Whether the code holds a cooperative vector.
    pub(crate) cooperative_vectors: bool,
}

/// One vertex or fragment entry point as one compilation yields it: its
/// layout snapshot and its SPIR-V, or the rejection that makes it unusable.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CompiledRender {
    pub(crate) name: String,
    pub(crate) stage: RenderStage,
    pub(crate) usable: std::result::Result<UsableRender, Rejection>,
}

/// The layout snapshot of a vertex or fragment entry point and its SPIR-V,
/// whose entry point keeps the Slang name. The SPIR-V is empty on the
/// backend rhi, which creates its pipelines from the linked program.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UsableRender {
    pub(crate) layout: RenderLayout,
    pub(crate) spirv: Vec<u32>,
}

/// Why a vertex or fragment entry point cannot be used: the kind of the
/// failure, [`ErrorKind::UnsupportedParameter`] when the walk refused one of
/// its parameters and [`ErrorKind::Compile`] when Slang failed on it, the
/// text that describes it, and the messages of Slang, if any.
///
/// It is no [`Error`], because a module returns the rejection from every call
/// of [`RenderPipeline::new`](crate::RenderPipeline::new) that names the entry
/// point, and a precompiled module decodes it from bytes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Rejection {
    pub(crate) kind: ErrorKind,
    pub(crate) detail: String,
    pub(crate) diagnostics: Diagnostics,
}

impl Rejection {
    /// Returns the rejection as the error of `operation`.
    pub(crate) fn error(&self, operation: &'static str) -> Error {
        Error::new(self.kind, operation)
            .with_detail(self.detail.clone())
            .with_diagnostics(self.diagnostics.clone())
    }
}

/// Returns the path of the first binding of `bindings` that its entry point
/// uses and that is an acceleration structure, or `None` when it uses none.
pub(crate) fn used_acceleration_structure<P: AsRef<Binding>>(bindings: &[P]) -> Option<&str> {
    used(bindings, |resource| {
        *resource == Resource::AccelerationStructure
    })
}

/// Returns the path of the first binding of `bindings` that its entry point
/// uses and whose resource is one that `wanted` accepts.
pub(crate) fn used<P: AsRef<Binding>>(
    bindings: &[P],
    wanted: impl Fn(&Resource) -> bool,
) -> Option<&str> {
    bindings
        .iter()
        .map(AsRef::as_ref)
        .find(|binding| binding.usage == Usage::Used && wanted(&binding.resource))
        .map(|binding| binding.path.as_str())
}

/// Returns the first path in alphabetical order at which a program can set
/// two parameters among `bindings` and `immediates` that are both used, or
/// `None` when there is none. The usage of a plain value is that of its block.
pub(crate) fn repeated_path<'l, P: AsRef<Binding>>(
    bindings: &'l [P],
    immediates: Option<&'l UniformBlock>,
) -> Option<&'l str> {
    let mut paths: Vec<&str> = bindings
        .iter()
        .map(AsRef::as_ref)
        .filter(|binding| binding.usage == Usage::Used)
        .flat_map(Binding::settable_paths)
        .chain(immediates.into_iter().flat_map(UniformBlock::paths))
        .collect();
    paths.sort_unstable();
    paths
        .iter()
        .zip(paths.iter().skip(1))
        .find_map(|(path, next)| (path == next).then_some(*path))
}

/// Returns the path of the first pointer among the blocks of `bindings` that
/// an entry point uses and in `immediates`, its block of immediates, or
/// `None` when it uses none.
pub(crate) fn used_pointer<'l, P: AsRef<Binding>>(
    bindings: &'l [P],
    immediates: Option<&'l UniformBlock>,
) -> Option<&'l str> {
    bindings
        .iter()
        .map(AsRef::as_ref)
        .filter(|binding| binding.usage == Usage::Used)
        .filter_map(|binding| match &binding.resource {
            Resource::UniformBuffer(block) => Some(block),
            _ => None,
        })
        .chain(immediates)
        .find_map(|block| block.pointers.first())
        .map(|pointer| pointer.path.as_str())
}

/// Returns what an entry point with `bindings` does with cooperative vectors,
/// such as "uses the byte-address buffer `weights`, which only a cooperative
/// vector matrix binds", or `None` when it uses none. `vectors` tells whether
/// its code holds a cooperative vector, which needs no parameter for a matrix.
pub(crate) fn cooperative_use(bindings: &[Binding], vectors: bool) -> Option<String> {
    let matrix = used(bindings, |resource| {
        matches!(resource, Resource::CooperativeVectorMatrix { .. })
    });
    match matrix {
        Some(path) => Some(format!(
            "uses the byte-address buffer `{path}`, which only a cooperative vector matrix binds"
        )),
        None => vectors.then(|| "uses cooperative vectors".to_owned()),
    }
}

/// Fails with [`ErrorKind::UnsupportedParameter`] when the vertex, fragment,
/// or ray tracing entry point `name` of the role `role` with `bindings` uses
/// cooperative vectors, which `vectors` tells of its code.
fn refuse_cooperative(role: Role, name: &str, bindings: &[Binding], vectors: bool) -> Result<()> {
    match cooperative_use(bindings, vectors) {
        None => Ok(()),
        Some(uses) => Err(Error::new(ErrorKind::UnsupportedParameter, LOAD).with_detail(format!(
            "the {} `{name}` {uses}, and slango runs cooperative vectors in compute kernels only",
            role.noun()
        ))),
    }
}

/// What one compilation of a module yields for its compute, vertex, and
/// fragment entry points, in the order of the module: the layout snapshot
/// of the module with the SPIR-V of each entry point, from which a load
/// creates a [`Module`](crate::Module).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Compiled {
    pub(crate) kernels: Vec<CompiledKernel>,
    pub(crate) render: Vec<CompiledRender>,
}

/// One compilation of a module: its snapshot, and the records of its entry
/// points of ray tracing stages, the paths of the files that Slang read for
/// it, and the modules of its session, which a load does not need.
#[derive(Debug)]
pub(crate) struct Compilation {
    pub(crate) compiled: Compiled,
    /// The entry points of the ray tracing stages, in the order of the
    /// module, which is empty when the compilation did not collect them.
    pub(crate) ray_tracing: Vec<CompiledRayTracing>,
    pub(crate) dependencies: Vec<String>,
    pub(crate) modules: Vec<SessionModule>,
}

/// The messages that Slang gives for the successful steps of one compilation,
/// which are its warnings.
#[derive(Debug, Default)]
pub(crate) struct Messages {
    texts: RefCell<Vec<String>>,
}

impl Messages {
    /// Returns the value of `compiled` and keeps its messages, unless an
    /// earlier step gave the same, as every step does that generates the code
    /// of one entry point.
    pub(crate) fn keep<T>(&self, compiled: slang_compiler::Compiled<T>) -> T {
        let text = compiled.diagnostics.as_str();
        let mut texts = self.texts.borrow_mut();
        if !text.is_empty() && !texts.iter().any(|kept| kept == text) {
            texts.push(text.to_owned());
        }
        compiled.value
    }

    pub(crate) fn into_diagnostics(self) -> Diagnostics {
        Diagnostics::new(self.texts.into_inner().concat())
    }
}

/// One module that the session of a compilation held after it loaded the
/// module of the source: the module itself or one that it imports, directly
/// or through another module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionModule {
    /// The name of the module, which an `import` of it names.
    pub(crate) name: String,
    /// The path of the file of the module.
    pub(crate) path: String,
    /// The paths of the files that Slang read for the module, which include
    /// the files of the modules that it imports.
    pub(crate) files: Vec<String>,
}

/// The Slang source of one module, with the path that diagnostics name and
/// the directories that the compilation adds as search paths.
pub(crate) struct Source<'a> {
    pub(crate) name: &'a str,
    pub(crate) path: &'a str,
    pub(crate) text: &'a str,
    pub(crate) search_paths: &'a [PathBuf],
}

/// The entry point that a walk describes, which the messages of its
/// rejections name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Kernel,
    Vertex,
    Fragment,
    RayTracing(RayTracingStage),
}

impl Role {
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Kernel => "kernel",
            Self::Vertex => "vertex entry point",
            Self::Fragment => "fragment entry point",
            Self::RayTracing(stage) => stage.noun(),
        }
    }

    /// Returns the entry point `name` of the role as the subject of a message,
    /// such as "the kernel `main`".
    pub(crate) fn subject(self, name: &str) -> String {
        format!("the {} `{name}`", self.noun())
    }
}

/// Asks [`compile`] for the records of the entry points of the ray tracing
/// stages, with every binding taken as used, so that it generates code only
/// for those with a handle, or with a buffer or a pointer that can hide one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RayTracingRecords;

/// Compiles Slang source for SPIR-V and returns the layout snapshot and the
/// SPIR-V of each compute, vertex, and fragment entry point, with the paths
/// of the files that Slang read, and the generic entry points, for which Slang
/// generates no code. It releases every Slang object before it returns.
///
/// With `ray_tracing`, it also returns the record of each entry point of a
/// ray tracing stage. Without it, it ignores those entry points. `messages`
/// keeps the messages of Slang.
///
/// A failure that belongs to one kernel fails the compilation. A failure that
/// belongs to one vertex or fragment entry point, in its metadata, its walk,
/// or its SPIR-V, or to one entry point of a ray tracing stage, becomes the
/// rejection of its record.
pub(crate) fn compile(
    source: &Source<'_>,
    ray_tracing: Option<RayTracingRecords>,
    messages: &Messages,
) -> Result<(Compilation, Vec<GenericEntryPoint>)> {
    let Linked {
        composition,
        program,
        target,
        dependencies,
        modules,
    } = link(source, Target::new(CompileTarget::Spirv), None, messages)?;
    let (compiled, ray_tracing) = compile_program(&program, target, ray_tracing, messages)?;
    let compilation = Compilation {
        compiled,
        ray_tracing,
        dependencies,
        modules,
    };
    Ok((compilation, composition.generic))
}

/// Returns the snapshot of `program`, a program of a session for SPIR-V, and
/// the records of its entry points of ray tracing stages, as [`compile`]
/// does for the program of a source.
pub(crate) fn compile_program(
    program: &LinkedProgram,
    target: TargetIndex,
    ray_tracing: Option<RayTracingRecords>,
    messages: &Messages,
) -> Result<(Compiled, Vec<CompiledRayTracing>)> {
    let mut traced = Vec::new();
    let (kernels, render) = walk_program(
        program,
        target,
        UsageSource::Metadata,
        |at, (layout, _, code, _)| {
            let spirv = spirv(
                at.program,
                at.index,
                at.target,
                &Role::Kernel.subject(&layout.name),
            )?;
            Ok(CompiledKernel {
                layout,
                spirv,
                cooperative_vectors: code.is_some_and(|code| code.cooperative_vectors),
            })
        },
        |at, name, stage| {
            let usage = UsageSource::Metadata;
            render_entry(at, name, stage, usage, None, entry_point_spirv).0
        },
        ray_tracing.map(|RayTracingRecords| (UsageSource::AllUsed, &mut traced)),
        messages,
    )?;
    Ok((Compiled { kernels, render }, records(traced)))
}

/// The parameters of a module that lead to structured buffers, with the
/// offsets and the sizes of the packed layout.
#[derive(Debug)]
pub(crate) struct PackedStructures {
    /// The parameters of each kernel, by the name of the kernel.
    pub(crate) kernels: Vec<(String, PackedParameters)>,
    /// The global parameters that every entry point of a ray tracing stage
    /// shares, which are empty when the module has no such entry point that a
    /// program can use.
    pub(crate) ray_tracing: PackedParameters,
}

/// The parameters of one entry point in the packed layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PackedParameters {
    pub(crate) bindings: Vec<Binding>,
    pub(crate) immediates: Option<UniformBlock>,
}

impl PackedParameters {
    /// Returns the element type of the structured buffer at `path`, with the
    /// element types that its handles lead to.
    pub(crate) fn element(&self, path: &str) -> Option<(&ElementType, &[ElementType])> {
        self.bindings
            .iter()
            .find_map(|binding| match &binding.resource {
                Resource::StorageBuffer {
                    element, pointees, ..
                } if binding.path == path => Some((element, pointees.as_slice())),
                _ => None,
            })
    }

    /// Returns the handle at `path` in a block of plain values.
    pub(crate) fn handle(&self, path: &str) -> Option<&Handle> {
        self.bindings
            .iter()
            .filter_map(|binding| match &binding.resource {
                Resource::UniformBuffer(block) => Some(block),
                _ => None,
            })
            .chain(&self.immediates)
            .flat_map(|block| &block.handles)
            .find(|handle| handle.path == path)
    }
}

/// Compiles Slang source for SPIR-V with the scalar layout of buffers and
/// the row-major matrix layout, as slang-rhi compiles for Vulkan, and
/// returns the parameters that lead to its structured buffers with that
/// layout.
///
/// It reads the layouts of types only, and generates no code, so it reaches
/// no downstream compiler.
pub(crate) fn packed_structures(source: &Source<'_>) -> Result<PackedStructures> {
    let options = CompilerOptions::new().glsl_force_scalar_layout(Toggle::On);
    let target = Target::new(CompileTarget::Spirv).options(options);
    let messages = Messages::default();
    let linked = link(source, target, Some(MatrixLayoutMode::RowMajor), &messages)?;
    let mut traced = Vec::new();
    let (kernels, _) = walk_program(
        &linked.program,
        linked.target,
        UsageSource::ReflectionOnly,
        |_, (layout, ..)| Ok(layout),
        |_, _, _| (),
        Some((UsageSource::ReflectionOnly, &mut traced)),
        &messages,
    )?;
    Ok(PackedStructures {
        kernels: kernels
            .into_iter()
            .map(|kernel| {
                let parameters = PackedParameters {
                    bindings: kernel.bindings,
                    immediates: kernel.immediates,
                };
                (kernel.name, parameters)
            })
            .collect(),
        ray_tracing: records(traced)
            .into_iter()
            .find_map(|record| record.usable.ok())
            .map_or_else(PackedParameters::default, |layout| PackedParameters {
                bindings: layout.bindings,
                immediates: None,
            }),
    })
}

/// One entry point of a linked program, with what its records read.
pub(crate) struct LinkedEntryPoint<'p> {
    program: &'p LinkedProgram,
    layout: ProgramLayout<'p>,
    entry_point: EntryPointLayout<'p>,
    /// The position of the entry point among the entry points of the
    /// program.
    pub(crate) index: usize,
    target: TargetIndex,
    messages: &'p Messages,
}

/// A module linked with all its entry points that are not generic, with the
/// one target of its session, the paths of the files that Slang read, and the
/// modules of the session.
struct Linked {
    composition: Composition,
    program: LinkedProgram,
    target: TargetIndex,
    dependencies: Vec<String>,
    modules: Vec<SessionModule>,
}

/// Compiles the module of `source` as [`load_module`] does and links it with
/// all its entry points that are not generic. `messages` keeps the messages
/// of Slang.
fn link(
    source: &Source<'_>,
    target: Target,
    matrix_layout: Option<MatrixLayoutMode>,
    messages: &Messages,
) -> Result<Linked> {
    let global = GlobalSession::new().map_err(Error::compile)?;
    let module = load_module(&global, source, target, matrix_layout, messages)?;
    let session = module.session();
    let target = session.target_index(0).map_err(Error::compile)?;
    let composition = Composition::of_module(&module)?;
    let program = composition.link_all(messages)?;
    let dependencies = dependencies(&module)?;
    let modules = session
        .loaded_modules()
        .map_err(Error::compile)?
        .map(|loaded| session_module(&loaded))
        .collect::<Result<Vec<_>>>()?;
    Ok(Linked {
        composition,
        program,
        target,
        dependencies,
        modules,
    })
}

/// Composes `modules`, which all belong to `session`, with `entry_points` of
/// them, and links the program. `messages` keeps the messages of Slang.
pub(crate) fn link_program<'e>(
    session: &Session,
    modules: &[&'e slang_compiler::Module],
    entry_points: impl IntoIterator<Item = &'e EntryPoint>,
    messages: &Messages,
) -> Result<LinkedProgram> {
    let components: Vec<Component<'_>> = modules
        .iter()
        .copied()
        .map(Component::Module)
        .chain(entry_points.into_iter().map(Component::EntryPoint))
        .collect();
    link_components(session, &components, messages)
}

/// Composes `components`, which all belong to `session`, and links the
/// program. `messages` keeps the messages of Slang.
pub(crate) fn link_components(
    session: &Session,
    components: &[Component<'_>],
    messages: &Messages,
) -> Result<LinkedProgram> {
    let composed = messages.keep(session.compose(components).map_err(Error::compile)?);
    Ok(messages.keep(composed.link().map_err(Error::compile)?))
}

/// Compiles the module of `source` in a session of its own from `global` with
/// `target` and, when given, the matrix layout `matrix_layout`. The module
/// keeps its session alive, and `messages` keeps the messages of Slang.
pub(crate) fn load_module(
    global: &GlobalSession,
    source: &Source<'_>,
    target: Target,
    matrix_layout: Option<MatrixLayoutMode>,
    messages: &Messages,
) -> Result<slang_compiler::Module> {
    let session = session(global, target, matrix_layout, source.search_paths)?;
    let loaded = session
        .load_module_from_source(source.name, source.path, source.text)
        .map_err(Error::compile)?;
    Ok(messages.keep(loaded))
}

/// Creates a session from `global` with `target`, the search paths, and, when
/// given, the matrix layout `matrix_layout`, whose SPIR-V keeps the names of
/// the entry points.
pub(crate) fn session(
    global: &GlobalSession,
    target: Target,
    matrix_layout: Option<MatrixLayoutMode>,
    search_paths: &[PathBuf],
) -> Result<Session> {
    let options = CompilerOptions::new().vulkan_use_entry_point_name(Toggle::On);
    let mut builder = Session::builder(global).target(target).options(options);
    if let Some(matrix_layout) = matrix_layout {
        builder = builder.matrix_layout_mode(matrix_layout);
    }
    for search_path in search_paths {
        builder = builder.search_path(search_path);
    }
    builder.build().map_err(Error::compile)
}

/// Returns the record of one module that a session holds.
fn session_module(module: &slang_compiler::Module) -> Result<SessionModule> {
    let missing = |what: &str| {
        Error::new(ErrorKind::Compile, LOAD).with_detail(format!(
            "Slang reports no {what} for a module of the session"
        ))
    };
    Ok(SessionModule {
        name: module
            .name()
            .map_err(Error::compile)?
            .ok_or_else(|| missing("name"))?
            .to_owned(),
        path: module
            .file_path()
            .map_err(Error::compile)?
            .ok_or_else(|| missing("file path"))?
            .to_owned(),
        files: dependencies(module)?,
    })
}

/// Returns the role of an entry point by its stage, or `None` for a stage
/// that the load ignores.
pub(crate) fn role_of(entry_point: EntryPointLayout<'_>) -> Result<Option<Role>> {
    Ok(match entry_point.stage().map_err(Error::compile)? {
        Some(Stage::Compute) => Some(Role::Kernel),
        Some(Stage::Vertex) => Some(Role::Vertex),
        Some(Stage::Fragment) => Some(Role::Fragment),
        Some(Stage::RayGeneration) => Some(Role::RayTracing(RayTracingStage::RayGeneration)),
        Some(Stage::Miss) => Some(Role::RayTracing(RayTracingStage::Miss)),
        Some(Stage::ClosestHit) => Some(Role::RayTracing(RayTracingStage::ClosestHit)),
        Some(Stage::AnyHit) => Some(Role::RayTracing(RayTracingStage::AnyHit)),
        Some(Stage::Intersection) => Some(Role::RayTracing(RayTracingStage::Intersection)),
        Some(Stage::Callable) => Some(Role::RayTracing(RayTracingStage::Callable)),
        _ => None,
    })
}

/// Returns the name of an entry point, the new one when it was renamed, or
/// `None` for a vertex or fragment entry point whose name Slang cannot
/// report, which the load skips, and fails for such a kernel.
fn entry_point_name(entry_point: EntryPointLayout<'_>, role: Role) -> Result<Option<String>> {
    let name = match entry_point.name_override() {
        Ok(None) => entry_point.name(),
        name => name,
    }
    .map_err(Error::compile);
    if !matches!(role, Role::Kernel) {
        return Ok(name.ok().flatten().map(str::to_owned));
    }
    match name? {
        Some(name) => Ok(Some(name.to_owned())),
        None => Err(Error::new(ErrorKind::Compile, LOAD)
            .with_detail("Slang reports no name for an entry point".to_owned())),
    }
}

/// What the load reads of the code that Slang generates for an entry point.
pub(crate) struct Code {
    pub(crate) metadata: Metadata,
    /// Whether the code is SPIR-V that holds a cooperative vector. The
    /// metadata lists the vectors only when the target of the session names
    /// their capability, which is the case only on a device that has them.
    pub(crate) cooperative_vectors: bool,
}

/// Generates the code of the entry point `at`.
fn generate(at: &LinkedEntryPoint<'_>) -> Result<Code> {
    let metadata = at
        .program
        .entry_point_metadata(at.index, at.target)
        .map_err(Error::compile)?;
    let metadata = at.messages.keep(metadata);
    let code = at
        .program
        .entry_point_code(at.index, at.target)
        .map_err(Error::compile)?;
    let code = at.messages.keep(code);
    Ok(Code {
        metadata,
        cooperative_vectors: code
            .as_spirv_words()
            .is_some_and(declares_cooperative_vector),
    })
}

/// Returns whether `words` is SPIR-V that declares a type of cooperative
/// vectors, which every module that uses one does.
fn declares_cooperative_vector(words: &[u32]) -> bool {
    const MAGIC: u32 = 0x0723_0203;
    const OP_TYPE_COOPERATIVE_VECTOR: u32 = 5288;
    let [MAGIC, _, _, _, _, rest @ ..] = words else {
        return false;
    };
    let mut rest = rest;
    while let Some(instruction) = rest.first() {
        if instruction & 0xffff == OP_TYPE_COOPERATIVE_VECTOR {
            return true;
        }
        let length = usize::try_from(instruction >> 16).unwrap_or(usize::MAX);
        rest = rest.get(length.max(1)..).unwrap_or_default();
    }
    false
}

/// Where the walk of a program reads whether the code of an entry point uses
/// each of its bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsageSource {
    /// The metadata of the entry point, which generates its code for the
    /// target.
    Metadata,
    /// Nowhere: every binding counts as used, and the walk generates code only
    /// for an entry point with a handle, or with a buffer or a pointer that can
    /// hide one, whose metadata tells whether the code reads the bindless heap.
    AllUsed,
    /// Nowhere, as for [`UsageSource::AllUsed`], for a target such as PTX and
    /// host-callable, whose code follows a resource in memory as an address.
    /// The metadata of these targets reports every binding as unused, so a walk
    /// that read it would bind nothing. The walk generates no code for an entry
    /// point with a parameter that leads to such a resource, because the
    /// generation could fail, and the caller refuses the entry point.
    AllUsedWithoutStored,
    /// Nowhere, as for [`UsageSource::AllUsed`], and the walk generates no
    /// code at all, so every entry point counts as one that does not read the
    /// bindless heap.
    ReflectionOnly,
    /// The metadata of the entry point, for a target such as DXIL for which
    /// Slang compiles no pointers. The walk first looks for a declared pointer
    /// with reflection alone, and generates no code for an entry point that
    /// declares one, because the generation would fail.
    MetadataWithoutPointers,
}

/// Fails when the entry point `at`, whose name is `name`, declares a pointer,
/// a global one included, for a target for which Slang compiles none, or has
/// a parameter that the walk refuses. The check reads reflection alone and
/// generates no code.
fn refuse_declared_pointer(at: &LinkedEntryPoint<'_>, name: &str, role: Role) -> Result<()> {
    match walk(at.layout, at.entry_point, None, &role.subject(name), role)?.pointer {
        Some(path) => Err(pointer_declared(role, name, &path)),
        None => Ok(()),
    }
}

/// Returns the path of the first pointer among the global parameters of the
/// program of `layout`, or `None` without one before the first parameter that
/// the walk refuses, which the walk of a kernel reports.
pub(crate) fn global_pointer(layout: ProgramLayout<'_>) -> Option<String> {
    let mut walk = Walk::new(layout, "", Role::Kernel, None);
    match walk.globals(layout) {
        Ok(()) | Err(_) => walk.pointer,
    }
}

fn pointer_declared(role: Role, name: &str, path: &str) -> Error {
    Error::new(ErrorKind::UnsupportedParameter, LOAD).with_detail(format!(
        "the {} `{name}` declares the pointer `{path}`, and Slang compiles no pointers for the device",
        role.noun()
    ))
}

/// Fails with [`ErrorKind::UnsupportedParameter`] when an entry point of
/// `role`, which is not a kernel, uses a pointer of `bindings` or
/// `immediates`, because only a call of a kernel takes the address of a
/// buffer.
fn refuse_pointer(
    role: Role,
    name: &str,
    bindings: &[Binding],
    immediates: Option<&UniformBlock>,
) -> Result<()> {
    match used_pointer(bindings, immediates) {
        None => Ok(()),
        Some(path) => Err(
            Error::new(ErrorKind::UnsupportedParameter, LOAD).with_detail(format!(
                "the {} `{name}` uses the pointer `{path}`, and slango takes the address of a buffer in compute kernels only",
                role.noun()
            )),
        ),
    }
}

/// The layout snapshot of a kernel, the place of each of its bindings, in the
/// order of the bindings, what the load reads of its code, or `None` when the
/// walk generated no code, and the path of the first pointer that the kernel
/// declares, a global one included, whether or not its code uses it.
pub(crate) type WalkedKernel = (KernelLayout, Vec<Place>, Option<Code>, Option<String>);

/// Returns the walk of the kernel `at`, whose name is `name` and which a
/// message names as `subject`, with the usage of each binding from `usage`.
/// Under [`UsageSource::MetadataWithoutPointers`], every binding of a kernel
/// that declares a pointer counts as used, and the caller refuses the kernel.
fn kernel_layout(
    at: &LinkedEntryPoint<'_>,
    name: String,
    subject: &str,
    usage: UsageSource,
) -> Result<WalkedKernel> {
    let walked = |metadata| walk(at.layout, at.entry_point, metadata, subject, Role::Kernel);
    let declared = match usage {
        UsageSource::Metadata => None,
        UsageSource::AllUsed
        | UsageSource::AllUsedWithoutStored
        | UsageSource::ReflectionOnly
        | UsageSource::MetadataWithoutPointers => Some(walked(None)?),
    };
    let generates = match (&declared, usage) {
        (
            _,
            UsageSource::AllUsed | UsageSource::AllUsedWithoutStored | UsageSource::ReflectionOnly,
        ) => false,
        (Some(declared), _) => declared.pointer.is_none(),
        (None, _) => true,
    };
    let code = generates.then(|| generate(at)).transpose()?;
    let walk = match (&code, declared) {
        (None, Some(declared)) => declared,
        (code, _) => walked(code.as_ref().map(|code| &code.metadata))?,
    };
    let [x, y, z] = at.entry_point.compute_thread_group_size();
    let thread_group_size = [
        walk.narrow(x, "", "a thread group size")?,
        walk.narrow(y, "", "a thread group size")?,
        walk.narrow(z, "", "a thread group size")?,
    ];
    let uses_heap = match &code {
        Some(code) => walk.uses_heap(&code.metadata)?,
        None => heap_use(at, &walk, usage)?,
    };
    let (places, pointer) = (walk.places, walk.pointer);
    let layout = KernelLayout {
        thread_group_size,
        bindings: walk.bindings,
        immediates: walk.immediates,
        structures: walk.structures,
        uses_heap,
        name,
    };
    Ok((layout, places, code, pointer))
}

/// Returns whether the code of the entry point `at`, whose walk `walk` read no
/// metadata by `usage`, reads the bindless heap. It generates the code only
/// when the walk met a handle or a buffer that can hide one, without which no
/// parameter leads to the heap. It generates none under a `usage` other than
/// [`UsageSource::AllUsed`] and [`UsageSource::AllUsedWithoutStored`], or for an
/// entry point that the caller refuses by the latter, which count as not reading
/// the heap. An error of the search for a stored resource counts as a refusal,
/// because the caller repeats the search and rejects that entry point alone.
fn heap_use(at: &LinkedEntryPoint<'_>, walk: &Walk<'_>, usage: UsageSource) -> Result<bool> {
    let reads_code = matches!(
        usage,
        UsageSource::AllUsed | UsageSource::AllUsedWithoutStored
    );
    if !reads_code || (!walk.declares_handle.get() && walk.unchecked.is_empty()) {
        return Ok(false);
    }
    if usage == UsageSource::AllUsedWithoutStored
        && !matches!(
            stored_resource(at.program, at.target, at.index, walk.role, &walk.subject),
            Ok(None)
        )
    {
        return Ok(false);
    }
    let metadata = at
        .program
        .entry_point_metadata(at.index, at.target)
        .map_err(Error::compile)?;
    walk.uses_heap(&at.messages.keep(metadata))
}

/// Walks each entry point of `program`, such as a module linked with all its
/// entry points in the order of the module, for the target `target` of its
/// session, and returns what `kernel` makes of each kernel and its walk and
/// what `render` makes of each vertex and fragment entry point, its name, and
/// its stage, in the order of the module.
///
/// With `ray_tracing`, the walk also pushes there the record of each entry
/// point of a ray tracing stage that [`ray_tracing_entry`] returns, with its
/// position among the entry points of the program, in the order of the
/// module. Without it, the walk ignores those entry points.
///
/// Every offset, size, and stride of a snapshot is that of the target. The
/// usage of each binding of a kernel comes from `usage`, and that of each
/// binding of an entry point of a ray tracing stage from the source beside
/// the vector of `ray_tracing`. With [`UsageSource::Metadata`], it is the one
/// that the metadata of the target reports, and the walk generates the code
/// of the entry point for the target, which its metadata needs. With
/// [`UsageSource::AllUsed`] or [`UsageSource::AllUsedWithoutStored`], every
/// binding is used, and the walk generates code only for an entry point with a
/// handle, or with a buffer or a pointer that can hide one. A failure of a
/// kernel fails the walk. `messages` keeps the messages of Slang.
pub(crate) fn walk_program<K, R>(
    program: &LinkedProgram,
    target: TargetIndex,
    usage: UsageSource,
    mut kernel: impl FnMut(&LinkedEntryPoint<'_>, WalkedKernel) -> Result<K>,
    mut render: impl FnMut(&LinkedEntryPoint<'_>, String, RenderStage) -> R,
    mut ray_tracing: Option<(UsageSource, &mut Vec<RayTracingEntry>)>,
    messages: &Messages,
) -> Result<(Vec<K>, Vec<R>)> {
    let layout = messages.keep(program.layout(target).map_err(Error::compile)?);
    let mut kernels = Vec::new();
    let mut records = Vec::new();
    for (index, entry_point) in layout.entry_point_layouts().enumerate() {
        let Some(role) = role_of(entry_point)? else {
            continue;
        };
        let Some(name) = entry_point_name(entry_point, role)? else {
            continue;
        };
        let at = LinkedEntryPoint {
            program,
            layout,
            entry_point,
            index,
            target,
            messages,
        };
        match role {
            Role::Kernel => {
                let subject = role.subject(&name);
                let walked = kernel_layout(&at, name, &subject, usage)?;
                kernels.push(kernel(&at, walked)?);
            }
            Role::Vertex => records.push(render(&at, name, RenderStage::Vertex)),
            Role::Fragment => records.push(render(&at, name, RenderStage::Fragment)),
            Role::RayTracing(stage) => {
                if let Some((usage, traced)) = &mut ray_tracing {
                    traced.push(ray_tracing_entry(&at, name, stage, *usage));
                }
            }
        }
    }
    Ok((kernels, records))
}

/// Walks the first entry point of `program`, a kernel that this crate wrote,
/// as [`walk_program`] does, and returns its walk, or `None` when the program
/// has no entry point. A message names the kernel as `subject`, such as "the
/// function `f`", because the user does not know its own name.
pub(crate) fn walk_generated(
    program: &LinkedProgram,
    target: TargetIndex,
    usage: UsageSource,
    subject: &str,
) -> Result<Option<WalkedKernel>> {
    let messages = Messages::default();
    let layout = messages.keep(program.layout(target).map_err(Error::compile)?);
    let Some(entry_point) = layout.entry_point_layouts().next() else {
        return Ok(None);
    };
    let Some(name) = entry_point_name(entry_point, Role::Kernel)? else {
        return Ok(None);
    };
    let at = LinkedEntryPoint {
        program,
        layout,
        entry_point,
        index: 0,
        target,
        messages: &messages,
    };
    kernel_layout(&at, name, subject, usage).map(Some)
}

/// What the walk of an entry point of a ray tracing stage yields: its
/// position among the entry points of the program, its record, and the
/// place of each binding of the record, in the order of the bindings, which
/// is empty when the record holds a rejection.
pub(crate) type RayTracingEntry = (usize, CompiledRayTracing, Vec<Place>);

/// Returns the record of each entry point of a ray tracing stage in
/// `traced`, without its position and its places.
fn records(traced: Vec<RayTracingEntry>) -> Vec<CompiledRayTracing> {
    traced.into_iter().map(|(_, record, _)| record).collect()
}

/// Returns the walk of the entry point `at` of the ray tracing stage
/// `stage`, whose name is `name`, with the usage of each binding from
/// `usage` and the first failure of its metadata or its walk as the
/// rejection of its record.
///
/// The parameters of the entry point are checked from reflection alone
/// before the metadata, which generates the code of the entry point for the
/// target and could fail on a refused parameter first.
fn ray_tracing_entry(
    at: &LinkedEntryPoint<'_>,
    name: String,
    stage: RayTracingStage,
    usage: UsageSource,
) -> RayTracingEntry {
    let role = Role::RayTracing(stage);
    let subject = role.subject(&name);
    let walked = walk(at.layout, at.entry_point, None, &subject, role).and_then(|checked| {
        if usage == UsageSource::MetadataWithoutPointers
            && let Some(path) = &checked.pointer
        {
            return Err(pointer_declared(role, &name, path));
        }
        let code = match usage {
            UsageSource::AllUsed
            | UsageSource::AllUsedWithoutStored
            | UsageSource::ReflectionOnly => None,
            UsageSource::Metadata | UsageSource::MetadataWithoutPointers => Some(generate(at)?),
        };
        let uses_heap = match &code {
            Some(code) => checked.uses_heap(&code.metadata)?,
            None => heap_use(at, &checked, usage)?,
        };
        let used = match &code {
            None => checked,
            Some(code) => walk(
                at.layout,
                at.entry_point,
                Some(&code.metadata),
                &subject,
                role,
            )?,
        };
        refuse_pointer(role, &name, &used.bindings, None)?;
        let vectors = code.as_ref().is_some_and(|code| code.cooperative_vectors);
        refuse_cooperative(role, &name, &used.bindings, vectors)?;
        let layout = RayTracingLayout {
            bindings: used.bindings,
            structures: used.structures,
            uses_heap,
        };
        Ok((layout, used.places))
    });
    match walked {
        Ok((layout, places)) => {
            let record = CompiledRayTracing {
                name,
                stage,
                usable: Ok(layout),
            };
            (at.index, record, places)
        }
        Err(error) => {
            let rejection = rejection(&error, role, &name);
            let record = CompiledRayTracing {
                name,
                stage,
                usable: Err(rejection),
            };
            (at.index, record, Vec::new())
        }
    }
}

/// Returns `size`, the size in bytes of one `bool` that Slang reports, when
/// the marshalling can write a `bool` of that size, which is 1 or 4 bytes,
/// or `None` otherwise.
fn written_bool_size(size: u64) -> Option<u64> {
    matches!(size, 1 | SCALAR_SIZE).then_some(size)
}

/// The semantic name and index of a vertex attribute, such as `POSITION`
/// and 0 for `float3 position : POSITION`, by which Direct3D 12 matches the
/// attribute to its vertex stream.
pub(crate) type Semantic = (String, u32);

/// What the walk of a vertex or fragment entry point yields: its record,
/// the place of each binding of the record, in the order of the bindings,
/// and the semantic of each vertex attribute of the record, in the order of
/// the attributes, or `None` for one without a semantic. Both lists are
/// empty when the record holds a rejection.
pub(crate) type RenderEntry = (CompiledRender, Vec<Place>, Vec<Option<Semantic>>);

/// Returns the record of the vertex or fragment entry point `at`, whose
/// name is `name`, with the code that `code` generates for it and the first
/// failure as its rejection, and the facts of [`RenderEntry`].
///
/// With `without_semantic`, the record of a vertex entry point with an
/// attribute that has no semantic holds a rejection of kind
/// [`ErrorKind::UnsupportedParameter`] whose detail `without_semantic`
/// returns for the path of the first such attribute. That check reads
/// reflection alone and runs before the metadata, which generates the code
/// of the entry point for the target and can fail on such an attribute
/// first.
///
/// With [`UsageSource::MetadataWithoutPointers`] as `usage`, the record of an
/// entry point that declares a pointer, or a parameter that the walk refuses,
/// holds a rejection of the same kind, and no code is generated for it. The
/// other sources read the metadata.
pub(crate) fn render_entry(
    at: &LinkedEntryPoint<'_>,
    name: String,
    stage: RenderStage,
    usage: UsageSource,
    without_semantic: Option<fn(&str) -> String>,
    code: impl FnOnce(&LinkedEntryPoint<'_>, &str) -> Result<Vec<u32>>,
) -> RenderEntry {
    let role = match stage {
        RenderStage::Vertex => Role::Vertex,
        RenderStage::Fragment => Role::Fragment,
    };
    if let (Role::Vertex, Some(problem)) = (role, without_semantic)
        && let Some(path) = attribute_without_semantic(at, &name)
    {
        let rejection = Rejection {
            kind: ErrorKind::UnsupportedParameter,
            detail: problem(&path),
            diagnostics: Diagnostics::default(),
        };
        let record = CompiledRender {
            name,
            stage,
            usable: Err(rejection),
        };
        return (record, Vec::new(), Vec::new());
    }
    if usage == UsageSource::MetadataWithoutPointers
        && let Err(error) = refuse_declared_pointer(at, &name, role)
    {
        let record = render_record(name, role, Err(error), Ok(Vec::new()));
        return (record, Vec::new(), Vec::new());
    }
    let walked = generate(at).and_then(|code| {
        let subject = role.subject(&name);
        let walk = walk(
            at.layout,
            at.entry_point,
            Some(&code.metadata),
            &subject,
            role,
        )?;
        refuse_pointer(role, &name, &walk.bindings, walk.immediates.as_ref())?;
        refuse_cooperative(role, &name, &walk.bindings, code.cooperative_vectors)?;
        let uses_heap = walk.uses_heap(&code.metadata)?;
        let layout = RenderLayout {
            bindings: walk.bindings,
            immediates: walk.immediates,
            attributes: walk.attributes,
            uses_heap,
        };
        Ok((layout, walk.places, walk.semantics))
    });
    let code = code(at, &name);
    match walked {
        Ok((layout, places, semantics)) => {
            let record = render_record(name, role, Ok(layout), code);
            if record.usable.is_ok() {
                (record, places, semantics)
            } else {
                (record, Vec::new(), Vec::new())
            }
        }
        Err(error) => (
            render_record(name, role, Err(error), code),
            Vec::new(),
            Vec::new(),
        ),
    }
}

/// Returns the path of the first attribute of the vertex entry point `at`
/// that has no semantic, from a walk without metadata, or `None` when every
/// attribute has one or that walk fails, in which case the walk with the
/// metadata reports the failure.
fn attribute_without_semantic(at: &LinkedEntryPoint<'_>, name: &str) -> Option<String> {
    let subject = Role::Vertex.subject(name);
    let walk = walk(at.layout, at.entry_point, None, &subject, Role::Vertex).ok()?;
    walk.attributes
        .into_iter()
        .zip(walk.semantics)
        .find_map(|(attribute, semantic)| semantic.is_none().then_some(attribute.path))
}

/// Returns the SPIR-V of the entry point `at`, whose name is `name`.
fn entry_point_spirv(at: &LinkedEntryPoint<'_>, name: &str) -> Result<Vec<u32>> {
    let subject = format_args!("the entry point `{name}`");
    spirv(at.program, at.index, at.target, &subject)
}

/// Returns the paths of the files that Slang read to compile `module`.
fn dependencies(module: &slang_compiler::Module) -> Result<Vec<String>> {
    module
        .dependency_file_paths()
        .map_err(Error::compile)?
        .filter_map(|path| path.map(|path| path.map(str::to_owned)).transpose())
        .collect::<slang_compiler::Result<Vec<String>>>()
        .map_err(Error::compile)
}

/// Returns the record of a vertex or fragment entry point from the outcome of
/// its walk and of the generation of its SPIR-V, with the first failure as
/// its rejection.
fn render_record(
    name: String,
    role: Role,
    layout: Result<RenderLayout>,
    spirv: Result<Vec<u32>>,
) -> CompiledRender {
    let stage = if matches!(role, Role::Vertex) {
        RenderStage::Vertex
    } else {
        RenderStage::Fragment
    };
    let usable = layout
        .and_then(|layout| spirv.map(|spirv| UsableRender { layout, spirv }))
        .map_err(|error| rejection(&error, role, &name));
    CompiledRender {
        name,
        stage,
        usable,
    }
}

/// Returns the rejection of the entry point `name` of `role` from the error that
/// made it unusable, with the detail and the messages of the error.
pub(crate) fn rejection(error: &Error, role: Role, name: &str) -> Rejection {
    let detail = match error.detail() {
        Some(detail) if error.is_of_slang() => {
            format!("Slang failed on the {} `{name}`: {detail}", role.noun())
        }
        Some(detail) => detail.to_owned(),
        None => format!("{error}, for the {} `{name}`", role.noun()),
    };
    Rejection {
        kind: error.kind(),
        detail,
        diagnostics: error.diagnostics().clone(),
    }
}

/// Walks the parameters of one entry point, and its vertex attributes when
/// it is a vertex entry point, and returns the walk with its bindings sorted
/// by set and binding. Without `metadata`, every binding and attribute counts
/// as used. A message names the entry point as `subject`.
fn walk<'a>(
    layout: ProgramLayout<'a>,
    entry_point: EntryPointLayout<'_>,
    metadata: Option<&'a Metadata>,
    subject: &'a str,
    role: Role,
) -> Result<Walk<'a>> {
    let mut walk = Walk::new(layout, subject, role, metadata);
    walk.globals(layout)?;
    if matches!(role, Role::RayTracing(_)) {
        walk.ray_tracing_parameters(entry_point)?;
    } else if let Some(parameters) = entry_point.var_layout() {
        walk.in_entry_point = true;
        let declared = declared_type(parameters);
        walk.variable(parameters, declared, "", Position::default(), None)?;
        walk.in_entry_point = false;
    }
    if matches!(role, Role::Vertex) {
        for parameter in entry_point.parameter_layouts() {
            let path = name_of(parameter)?;
            walk.attribute(parameter, &path, Position::default())?;
        }
    }
    let mut placed: Vec<(Binding, Place)> = std::mem::take(&mut walk.bindings)
        .into_iter()
        .zip(std::mem::take(&mut walk.places))
        .collect();
    placed.sort_by_key(|(binding, _)| (binding.set, binding.index));
    (walk.bindings, walk.places) = placed.into_iter().unzip();
    Ok(walk)
}

/// Returns the SPIR-V words of the entry point at `index`, which a message
/// names as `subject`.
pub(crate) fn spirv(
    program: &LinkedProgram,
    index: usize,
    target: TargetIndex,
    subject: &dyn fmt::Display,
) -> Result<Vec<u32>> {
    let code = program
        .entry_point_code(index, target)
        .map_err(Error::compile)?
        .into_value();
    Ok(code
        .as_spirv_words()
        .ok_or_else(|| {
            Error::new(ErrorKind::Compile, LOAD).with_detail(format!(
                "Slang generated code for {subject} that is not a sequence of SPIR-V words"
            ))
        })?
        .to_vec())
}

/// Returns the scalar type and the component count of a vertex attribute
/// whose type has the scalar type `scalar` and `components` components, or
/// `None` when no vertex format holds it.
pub(crate) fn attribute_type(scalar: ScalarType, components: u64) -> Option<(Scalar, u32)> {
    let scalar = Scalar::from_slang(scalar).filter(|scalar| *scalar != Scalar::Bool)?;
    let components = u32::try_from(components)
        .ok()
        .filter(|components| (1..=4).contains(components))?;
    Some((scalar, components))
}

/// The start of each name that Slang gives a structure without a name in the
/// source, such as the one of the fields of a `cbuffer`.
const GENERATED_NAME: &str = "SLANG_";

struct Walk<'a> {
    /// The layout of the program, which lays out the elements of the buffer
    /// that a handle names.
    program: ProgramLayout<'a>,
    /// How a message names the entry point.
    subject: &'a str,
    role: Role,
    /// The metadata of the entry point, from which the walk reads the usage
    /// of each binding and attribute, or `None` when it reads no usage.
    metadata: Option<&'a Metadata>,
    bindings: Vec<Binding>,
    /// The place of each binding, in the order of `bindings`.
    places: Vec<Place>,
    immediates: Option<UniformBlock>,
    attributes: Vec<Attribute>,
    /// The semantic of each attribute, in the order of `attributes`.
    semantics: Vec<Option<Semantic>>,
    structures: Vec<UniformStructure>,
    /// The path of the first pointer that the walk met.
    pointer: Option<String>,
    /// Whether the walk met a handle, also in the elements of a buffer or in
    /// what a pointer points to.
    declares_handle: Cell<bool>,
    /// The parameters that lead to handles that no call can check.
    unchecked: Vec<handle::Unchecked>,
    /// The buffers that the handles of the current parameter name.
    pointees: RefCell<handle::Pointees>,
    /// Whether the walk is at the parameters of the entry point, whose
    /// outermost block holds its `uniform` parameters, which become the
    /// immediates also on a target that does not place them in push
    /// constants, such as DXIL.
    in_entry_point: bool,
    /// The number of structures that are plain parameters, or fields of
    /// one, around the current parameter.
    structure_depth: u32,
}

impl<'a> Walk<'a> {
    /// Returns a walk at the start of the global parameters.
    fn new(
        program: ProgramLayout<'a>,
        subject: &'a str,
        role: Role,
        metadata: Option<&'a Metadata>,
    ) -> Self {
        Self {
            program,
            subject,
            role,
            metadata,
            bindings: Vec::new(),
            places: Vec::new(),
            immediates: None,
            attributes: Vec::new(),
            semantics: Vec::new(),
            structures: Vec::new(),
            pointer: None,
            declares_handle: Cell::new(false),
            unchecked: Vec::new(),
            pointees: RefCell::default(),
            in_entry_point: false,
            structure_depth: 0,
        }
    }
}

impl Walk<'_> {
    /// Walks the global parameters of the program of `layout`.
    fn globals(&mut self, layout: ProgramLayout<'_>) -> Result<()> {
        match layout.global_params_var_layout() {
            Some(globals) => {
                let declared = declared_type(globals);
                self.variable(globals, declared, "", Position::default(), None)
            }
            None => Ok(()),
        }
    }

    /// Returns whether the code of the entry point uses the location, or
    /// `true` when the walk reads no usage.
    fn is_used(
        &self,
        category: ParameterCategory,
        space: BindingSpace,
        index: BindingIndex,
    ) -> Result<bool> {
        self.metadata.map_or(Ok(true), |metadata| {
            metadata
                .is_parameter_location_used(category, space, index)
                .map_err(Error::compile)
        })
    }

    /// Walks the parameter, or the part of one, `variable` at `path`, whose
    /// declared type is `declared`.
    fn variable(
        &mut self,
        variable: VariableLayout<'_>,
        declared: Option<Type<'_>>,
        path: &str,
        base: Position,
        block: Option<&mut UniformBlock>,
    ) -> Result<()> {
        let Some(layout) = variable.type_layout() else {
            return Err(self.unsupported(path, "Slang reports no layout for it"));
        };
        let here = base.descend(offsets(variable));
        if let Some(ty) = self.handle(declared, path)? {
            let Some(block) = block else {
                return Err(self.unsupported(path, "a handle outside a constant buffer"));
            };
            let numbers = if handle::is_laid_out_as_numbers(layout)? {
                match self.plain_value(layout, path, here) {
                    Ok(plain) => Numbers::Plain(plain),
                    Err(error) => Numbers::Unsupported(self.problem(path, error)?),
                }
            } else {
                Numbers::None
            };
            block.handles.push(Handle {
                path: path.to_owned(),
                values_before: block.values.len(),
                ty,
                pointees: self.take_pointees(),
                numbers,
            });
            return Ok(());
        }
        match layout.kind().map_err(Error::compile)? {
            TypeKind::Struct => {
                if block.is_some() {
                    let name = self.structure_name(layout, path)?;
                    self.structures.push(UniformStructure {
                        path: path.to_owned(),
                        name,
                    });
                }
                if path.is_empty() {
                    return self.fields(layout, path, here, block);
                }
                self.structure_depth += 1;
                let walked = self.fields(layout, path, here, block);
                self.structure_depth -= 1;
                walked
            }
            kind @ (TypeKind::ConstantBuffer | TypeKind::ParameterBlock) => {
                self.block(layout, kind, path, here)
            }
            TypeKind::Resource => self.resource(layout, path, here),
            TypeKind::SamplerState => self.sampler(layout, path, here),
            TypeKind::Scalar | TypeKind::Vector | TypeKind::Matrix | TypeKind::Array => {
                let value = self.plain_value(layout, path, here)?;
                if value.size == 0 {
                    return Ok(());
                }
                let Some(block) = block else {
                    return Err(self.unsupported(path, "a plain value outside a constant buffer"));
                };
                block.values.push(value);
                self.note_unchecked_value(layout, declared, path)
            }
            TypeKind::Pointer => self.pointer(layout, declared, path, block),
            other => Err(self.unsupported(path, &format!("a parameter of kind {other:?}"))),
        }
    }

    /// Records the pointer at `path`. For a target for which Slang compiles
    /// no pointers, reflection gives it no place and the size 0, so the walk
    /// keeps its path alone.
    fn pointer(
        &mut self,
        layout: TypeLayout<'_>,
        declared: Option<Type<'_>>,
        path: &str,
        block: Option<&mut UniformBlock>,
    ) -> Result<()> {
        let size = self.finite(layout.size(ParameterCategory::Uniform), path)?;
        self.pointer.get_or_insert_with(|| path.to_owned());
        self.note_unchecked_value(layout, declared, path)?;
        match (block, size) {
            (_, 0) => Ok(()),
            (Some(block), 8) => {
                let pointee_size =
                    layout.element_type_layout().map_or(0, |pointee| {
                        match pointee.size(ParameterCategory::Uniform).amount {
                            LayoutSize::Finite(size) => size,
                            _ => 0,
                        }
                    });
                block.pointers.push(Pointer {
                    path: path.to_owned(),
                    pointee_size: if pointee_size == 0 {
                        UNKNOWN_POINTEE_SIZE
                    } else {
                        pointee_size
                    },
                });
                Ok(())
            }
            _ => Err(self.unsupported(path, "a pointer that is not 8 bytes of a constant buffer")),
        }
    }

    /// Walks the fields of a structure, and refuses one with a field without
    /// a name, because a call sets a field by its name.
    fn fields(
        &mut self,
        layout: TypeLayout<'_>,
        path: &str,
        here: Position,
        mut block: Option<&mut UniformBlock>,
    ) -> Result<()> {
        for field in layout.field_layouts() {
            let name = name_of(field)?;
            if name.is_empty() {
                return Err(self.unsupported(
                    path,
                    "a tuple or another structure whose fields have no names",
                ));
            }
            let field_path = join(path, &name);
            let declared = declared_type(field);
            self.variable(field, declared, &field_path, here, block.as_deref_mut())?;
        }
        Ok(())
    }

    fn block(
        &mut self,
        layout: TypeLayout<'_>,
        kind: TypeKind,
        path: &str,
        here: Position,
    ) -> Result<()> {
        if categories(layout)?.contains(&ParameterCategory::ShaderRecord) {
            return Err(self.unsupported(
                path,
                "a buffer of the shader record of a ray tracing pipeline",
            ));
        }
        let (Some(container), Some(element)) =
            (layout.container_var_layout(), layout.element_var_layout())
        else {
            return Err(self.unsupported(path, "Slang reports no layout for its contents"));
        };
        let Some(element_layout) = element.type_layout() else {
            return Err(self.unsupported(path, "Slang reports no layout for its contents"));
        };
        let inner = if kind == TypeKind::ParameterBlock {
            here.parameter_block()
        } else {
            here
        };
        let size = self.finite(element_layout.size(ParameterCategory::Uniform), path)?;
        let unchecked = self.unchecked.len();
        let mut block = UniformBlock {
            size,
            values: Vec::new(),
            pointers: Vec::new(),
            handles: Vec::new(),
        };
        if element_layout.kind().map_err(Error::compile)? == TypeKind::Struct {
            let here = inner.block_element().descend(offsets(element));
            let (structures, resources) = (self.structures.len(), self.bindings.len());
            self.fields(element_layout, path, here, Some(&mut block))?;
            let holds_values = !block.values.is_empty() || !block.handles.is_empty();
            let is_plain = self.bindings.len() == resources && holds_values;
            if is_plain && block.pointers.is_empty() && !path.is_empty() {
                let name = self.structure_name(element_layout, path)?;
                if !name.starts_with(GENERATED_NAME) {
                    let path = path.to_owned();
                    self.structures
                        .insert(structures, UniformStructure { path, name });
                }
            }
        } else {
            let declared = layout.ty().and_then(Type::element_type);
            let here = inner.block_element();
            self.variable(element, declared, path, here, Some(&mut block))?;
        }
        let is_push_constant = categories(layout)?.contains(&ParameterCategory::PushConstantBuffer)
            || (self.in_entry_point && path.is_empty());
        if is_push_constant {
            if matches!(self.role, Role::RayTracing(_)) {
                return Err(
                    self.unsupported(path, "a push-constant buffer of a ray tracing pipeline")
                );
            }
            if self.immediates.is_some() {
                return Err(self.unsupported(path, "a second block of immediates"));
            }
            self.immediates = Some(block);
        } else if size > 0 {
            let at = inner.descend(offsets(container));
            let categories = match container.type_layout() {
                Some(container) => categories(container)?,
                None => Vec::new(),
            };
            self.locate_unchecked(unchecked, &categories, at);
            self.push_binding(path, at, &categories, Resource::UniformBuffer(block))?;
        }
        Ok(())
    }

    fn resource(&mut self, layout: TypeLayout<'_>, path: &str, here: Position) -> Result<()> {
        let Some(ty) = layout.ty() else {
            return Err(self.unsupported(path, "Slang reports no type for it"));
        };
        let shape = ty.resource_shape().base().map_err(Error::compile)?;
        let access = ty.resource_access().map_err(Error::compile)?;
        let access = match (shape, access) {
            (ResourceBaseShape::StructuredBuffer, ResourceAccess::Read) => Access::ReadOnly,
            (ResourceBaseShape::StructuredBuffer, ResourceAccess::ReadWrite) => Access::ReadWrite,
            (
                ResourceBaseShape::Texture2d
                | ResourceBaseShape::Texture3d
                | ResourceBaseShape::TextureCube,
                ResourceAccess::Read,
            ) => return self.texture(layout, ty, path, here, Access::ReadOnly),
            (
                ResourceBaseShape::Texture2d | ResourceBaseShape::Texture3d,
                ResourceAccess::ReadWrite,
            ) => return self.texture(layout, ty, path, here, Access::ReadWrite),
            (ResourceBaseShape::ByteAddressBuffer, ResourceAccess::Read) => {
                return self.matrix(layout, path, here, Access::ReadOnly);
            }
            (ResourceBaseShape::ByteAddressBuffer, ResourceAccess::ReadWrite) => {
                return self.matrix(layout, path, here, Access::ReadWrite);
            }
            (ResourceBaseShape::AccelerationStructure, _) => {
                return self.push_binding(
                    path,
                    here,
                    &categories(layout)?,
                    Resource::AccelerationStructure,
                );
            }
            (shape, access) => {
                return Err(self.unsupported(
                    path,
                    &format!("a resource of shape {shape:?} with access {access:?}"),
                ));
            }
        };
        let Some(element) = layout.element_type_layout() else {
            return Err(self.unsupported(path, "Slang reports no layout for its elements"));
        };
        let stride = self.finite(element.stride(ParameterCategory::Uniform), path)?;
        let categories = categories(layout)?;
        self.note_unchecked(ty, element, path, &categories, here)?;
        let element = self.element_type(element, ty.structured_buffer_element(), path)?;
        let pointees = self.take_pointees();
        self.push_binding(
            path,
            here,
            &categories,
            Resource::StorageBuffer {
                access,
                stride,
                element,
                pointees,
            },
        )
    }

    fn matrix(
        &mut self,
        layout: TypeLayout<'_>,
        path: &str,
        here: Position,
        access: Access,
    ) -> Result<()> {
        self.push_binding(
            path,
            here,
            &categories(layout)?,
            Resource::CooperativeVectorMatrix { access },
        )
    }

    /// Returns the element type of a structured buffer whose elements have
    /// the layout `element` and the declared type `declared`.
    fn element_type(
        &self,
        element: TypeLayout<'_>,
        declared: Option<Type<'_>>,
        path: &str,
    ) -> Result<ElementType> {
        if let Some(handle) = self.element_handle(element, declared, path)? {
            return Ok(ElementType::Handle(handle));
        }
        let kind = element.kind().map_err(Error::compile)?;
        if kind == TypeKind::Struct {
            return self.structure(element, path).map(ElementType::Structure);
        }
        if !matches!(kind, TypeKind::Scalar | TypeKind::Vector) {
            return Ok(ElementType::Composite);
        }
        let Some(ty) = element.ty() else {
            return Err(self.unsupported(path, "Slang reports no type for its elements"));
        };
        let components = if kind == TypeKind::Vector {
            self.length(ty.element_count(), path)?
        } else {
            1
        };
        let Some(scalar) = Scalar::from_slang(ty.scalar_type().map_err(Error::compile)?) else {
            let name = self.type_name(ty)?;
            return Ok(ElementType::OtherPlain { name });
        };
        Ok(ElementType::Plain { scalar, components })
    }

    /// Returns the layout of a structure that is, or is inside, the element
    /// of the structured buffer at `path`.
    fn structure(&self, layout: TypeLayout<'_>, path: &str) -> Result<Structure> {
        let name = self.structure_name(layout, path)?;
        let size = self.finite(layout.size(ParameterCategory::Uniform), path)?;
        let mut fields = Vec::new();
        for field in layout.field_layouts() {
            let name = name_of(field)?;
            let Some(field_layout) = field.type_layout() else {
                return Err(self.unsupported(path, "a structure whose field has no layout"));
            };
            let offset = self.finite(field.offset(ParameterCategory::Uniform), path)?;
            let ty = self.field_type(field_layout, declared_type(field), path)?;
            fields.push(Field { name, offset, ty });
        }
        Ok(Structure { name, size, fields })
    }

    /// Returns the type of a field of the declared type `declared` of a
    /// structure in the structured buffer at `path`. A type that a plain value
    /// cannot have is recorded by its Slang name, because only the generator of
    /// typed bindings reads it.
    fn field_type(
        &self,
        layout: TypeLayout<'_>,
        declared: Option<Type<'_>>,
        path: &str,
    ) -> Result<FieldType> {
        if let Some(handle) = self.element_handle(layout, declared, path)? {
            return Ok(FieldType::Handle(handle));
        }
        if layout.kind().map_err(Error::compile)? == TypeKind::Struct {
            return self.structure(layout, path).map(FieldType::Structure);
        }
        match self.value_type(layout, path) {
            Ok((scalar, shape)) => Ok(FieldType::Plain { scalar, shape }),
            Err(error) if error.kind() == ErrorKind::UnsupportedParameter => {
                let Some(ty) = layout.ty() else {
                    return Err(self.unsupported(path, "a structure whose field has no type"));
                };
                let name = self.type_name(ty)?;
                Ok(FieldType::Other { name })
            }
            Err(error) => Err(error),
        }
    }

    /// Returns the Slang name of the structure whose layout is `layout`.
    fn structure_name(&self, layout: TypeLayout<'_>, path: &str) -> Result<String> {
        let Some(ty) = layout.ty() else {
            return Err(self.unsupported(path, "a structure without a type"));
        };
        match ty.name().map_err(Error::compile)? {
            Some(name) => Ok(name.to_owned()),
            None => self.type_name(ty),
        }
    }

    /// Records a two-dimensional or three-dimensional texture, a cube, or an
    /// array of them, whose elements are `float`, `int`, or `uint` or vectors
    /// of them.
    fn texture(
        &mut self,
        layout: TypeLayout<'_>,
        ty: Type<'_>,
        path: &str,
        here: Position,
        access: Access,
    ) -> Result<()> {
        let shape = ty.resource_shape();
        let flags = [
            (shape.is_combined(), "a texture combined with a sampler"),
            (shape.is_multisample(), "a multisampled texture"),
            (shape.is_shadow(), "a shadow texture"),
            (shape.is_feedback(), "a feedback texture"),
        ];
        if let Some((_, what)) = flags.iter().find(|(flag, _)| *flag) {
            return Err(self.unsupported(path, what));
        }
        let Some(result) = ty.resource_result_type() else {
            return Err(self.unsupported(path, "a texture without a result type"));
        };
        let kind = match result.scalar_type().map_err(Error::compile)? {
            ScalarType::Float32 => TexelKind::Float,
            ScalarType::Int32 => TexelKind::Sint,
            ScalarType::Uint32 => TexelKind::Uint,
            scalar => {
                return Err(self.unsupported(
                    path,
                    &format!("a texture with results of scalar type {scalar:?}"),
                ));
            }
        };
        let base = shape.base().map_err(Error::compile)?;
        let shape = match (base, shape.is_array()) {
            (ResourceBaseShape::Texture2d, false) => TextureShape::D2,
            (ResourceBaseShape::Texture2d, true) => TextureShape::D2Array,
            (ResourceBaseShape::Texture3d, false) => TextureShape::D3,
            (ResourceBaseShape::TextureCube, false) => TextureShape::Cube,
            (ResourceBaseShape::TextureCube, true) => TextureShape::CubeArray,
            (base, _) => {
                return Err(
                    self.unsupported(path, &format!("an array of textures of shape {base:?}"))
                );
            }
        };
        let ty = TextureType {
            shape,
            kind,
            access,
        };
        self.push_binding(path, here, &categories(layout)?, Resource::Texture(ty))
    }

    fn sampler(&mut self, layout: TypeLayout<'_>, path: &str, here: Position) -> Result<()> {
        let name = layout
            .ty()
            .map(Type::name)
            .transpose()
            .map_err(Error::compile)?
            .flatten();
        let compares = match name {
            Some("SamplerState") => false,
            Some("SamplerComparisonState") => true,
            name => {
                let name = name.unwrap_or("an unnamed sampler type");
                return Err(self.unsupported(path, &format!("a sampler of type {name}")));
            }
        };
        let resource = Resource::Sampler { compares };
        self.push_binding(path, here, &categories(layout)?, resource)
    }

    /// Records the vertex attributes of `variable`, a parameter of a vertex
    /// entry point or a field of one.
    fn attribute(
        &mut self,
        variable: VariableLayout<'_>,
        path: &str,
        base: Position,
    ) -> Result<()> {
        let Some(layout) = variable.type_layout() else {
            return Err(self.unsupported(path, "Slang reports no layout for it"));
        };
        let here = base.descend(offsets(variable));
        let kind = layout.kind().map_err(Error::compile)?;
        if kind == TypeKind::Struct {
            for field in layout.field_layouts() {
                let field_path = join(path, &name_of(field)?);
                self.attribute(field, &field_path, here)?;
            }
            return Ok(());
        }
        let is_varying_input = categories(layout)?.contains(&ParameterCategory::VaryingInput);
        if !is_varying_input {
            return Ok(());
        }
        let Some(ty) = layout.ty() else {
            return Err(self.unsupported(path, "Slang reports no type for it"));
        };
        let components = match kind {
            TypeKind::Scalar => 1,
            TypeKind::Vector => match ty.element_count() {
                LayoutSize::Finite(length) => length,
                _ => 0,
            },
            other => {
                return Err(
                    self.unsupported(path, &format!("a vertex attribute of kind {other:?}"))
                );
            }
        };
        let scalar_type = ty.scalar_type().map_err(Error::compile)?;
        let Some((scalar, components)) = attribute_type(scalar_type, components) else {
            return Err(self.unsupported(
                path,
                &format!(
                    "a vertex attribute of scalar type {scalar_type:?} with {components} components"
                ),
            ));
        };
        let location = self.narrow(here.location, path, "a location")?;
        let used = self.is_used(
            ParameterCategory::VaryingInput,
            BindingSpace::new(0),
            BindingIndex::new(here.location),
        )?;
        self.attributes.push(Attribute {
            path: path.to_owned(),
            location,
            scalar,
            components,
            usage: if used { Usage::Used } else { Usage::Unused },
        });
        let semantic = variable.semantic_name().ok().flatten().and_then(|name| {
            Some((
                name.to_owned(),
                u32::try_from(variable.semantic_index()).ok()?,
            ))
        });
        self.semantics.push(semantic);
        Ok(())
    }

    fn plain_value(
        &self,
        layout: TypeLayout<'_>,
        path: &str,
        here: Position,
    ) -> Result<PlainValue> {
        let (scalar, shape) = self.value_type(layout, path)?;
        let size = self.finite(layout.size(ParameterCategory::Uniform), path)?;
        let scalar_size = if scalar == Scalar::Bool && size > 0 {
            self.bool_size(layout, path)?
        } else {
            SCALAR_SIZE
        };
        Ok(PlainValue {
            path: path.to_owned(),
            offset: here.byte,
            size,
            scalar,
            scalar_size,
            shape,
        })
    }

    /// Returns the size in bytes of one `bool` of a plain value of `bool`
    /// with uniform data, whose layout is `layout`, from the layouts of its
    /// elements, rows, and components down to the scalar, and fails with
    /// [`ErrorKind::UnsupportedParameter`] for a size other than 1 or 4,
    /// which the marshalling cannot write.
    fn bool_size(&self, layout: TypeLayout<'_>, path: &str) -> Result<u64> {
        let mut scalar = layout;
        while scalar.kind().map_err(Error::compile)? != TypeKind::Scalar {
            let Some(element) = scalar.element_type_layout() else {
                return Err(self.unsupported(path, "Slang reports no layout for its `bool`"));
            };
            scalar = element;
        }
        let size = self.finite(scalar.size(ParameterCategory::Uniform), path)?;
        written_bool_size(size)
            .ok_or_else(|| self.unsupported(path, &format!("a `bool` of {size} bytes")))
    }

    fn value_type(&self, layout: TypeLayout<'_>, path: &str) -> Result<(Scalar, Shape)> {
        let Some(ty) = layout.ty() else {
            return Err(self.unsupported(path, "Slang reports no type for it"));
        };
        let kind = layout.kind().map_err(Error::compile)?;
        let shape = match kind {
            TypeKind::Scalar => Shape::Scalar,
            TypeKind::Vector => Shape::Vector {
                length: self.length(ty.element_count(), path)?,
            },
            TypeKind::Matrix => {
                let Some(row) = layout.element_type_layout() else {
                    return Err(self.unsupported(path, "Slang reports no layout for its rows"));
                };
                Shape::Matrix {
                    rows: self.narrow(ty.row_count(), path, "a row count")?,
                    columns: self.narrow(ty.column_count(), path, "a column count")?,
                    row_stride: self.finite(row.stride(ParameterCategory::Uniform), path)?,
                }
            }
            TypeKind::Array => {
                let Some(element) = layout.element_type_layout() else {
                    return Err(self.unsupported(path, "Slang reports no layout for its elements"));
                };
                let length = match ty.element_count() {
                    LayoutSize::Finite(length) => length,
                    LayoutSize::Unknown => {
                        return Err(self.unsupported(
                            path,
                            "an array whose length is a link-time constant (`extern static const`)",
                        ));
                    }
                    _ => return Err(self.unsupported(path, "an array without a fixed length")),
                };
                let stride =
                    self.finite(layout.element_stride(ParameterCategory::Uniform), path)?;
                let (scalar, element) = self.value_type(element, path)?;
                return Ok((
                    scalar,
                    Shape::Array {
                        length,
                        stride,
                        element: Box::new(element),
                    },
                ));
            }
            other => {
                return Err(
                    self.unsupported(path, &format!("an array of elements of kind {other:?}"))
                );
            }
        };
        let slang_scalar = ty.scalar_type().map_err(Error::compile)?;
        let scalar = Scalar::from_slang(slang_scalar).ok_or_else(|| {
            self.unsupported(
                path,
                &format!("a plain value of scalar type {slang_scalar:?}"),
            )
        })?;
        Ok((scalar, shape))
    }

    fn push_binding(
        &mut self,
        path: &str,
        at: Position,
        categories: &[ParameterCategory],
        resource: Resource,
    ) -> Result<()> {
        let (category, space, index) = location_of(categories, at);
        let used = self.is_used(category, BindingSpace::new(space), BindingIndex::new(index))?;
        self.bindings.push(Binding {
            path: path.to_owned(),
            set: self.narrow(at.set, path, "a set")?,
            index: self.narrow(at.binding, path, "a binding")?,
            usage: if used { Usage::Used } else { Usage::Unused },
            resource,
        });
        self.places.push(Place {
            in_entry_point: self.in_entry_point,
            in_structure: self.structure_depth > 0,
        });
        Ok(())
    }

    fn finite(&self, units: LayoutUnits, path: &str) -> Result<u64> {
        match units.amount {
            LayoutSize::Finite(amount) => Ok(amount),
            _ => Err(self.unsupported(path, "a size that is not finite")),
        }
    }

    fn length(&self, length: LayoutSize, path: &str) -> Result<u32> {
        match length {
            LayoutSize::Finite(length) => self.narrow(length, path, "a length"),
            _ => Err(self.unsupported(path, "a length that is not finite")),
        }
    }

    fn narrow<T>(&self, value: T, path: &str, what: &str) -> Result<u32>
    where
        T: TryInto<u32> + Copy + fmt::Display,
    {
        let Ok(narrow) = value.try_into() else {
            return Err(self.unsupported(path, &format!("{what} of {value}, above 32 bits")));
        };
        Ok(narrow)
    }

    /// Checks the parameters of an entry point of a ray tracing stage, which
    /// may only be the ray payload, the hit attributes, or the callable data
    /// that the stages pass to each other and no program sets. Any other
    /// parameter, a `uniform` parameter or one of the shader record, would
    /// be a local argument of the shader record, which the shader table of
    /// a pipeline does not write.
    fn ray_tracing_parameters(&self, entry_point: EntryPointLayout<'_>) -> Result<()> {
        const PASSED: [ParameterCategory; 3] = [
            ParameterCategory::RayPayload,
            ParameterCategory::HitAttributes,
            ParameterCategory::CallablePayload,
        ];
        for parameter in entry_point.parameter_layouts() {
            let Some(layout) = parameter.type_layout() else {
                continue;
            };
            let categories = categories(layout)?;
            if categories.iter().all(|category| PASSED.contains(category)) {
                continue;
            }
            let path = name_of(parameter)?;
            let subject = self.subject;
            return Err(
                Error::new(ErrorKind::UnsupportedParameter, LOAD).with_detail(format!(
                    "the parameter `{path}` of {subject} is a `uniform` parameter of its own, which a ray tracing pipeline of slango does not support, so declare it as a global parameter and set it on the trace"
                )),
            );
        }
        Ok(())
    }

    fn unsupported(&self, path: &str, what: &str) -> Error {
        let [before, after] = self.around_problem(path);
        Error::new(ErrorKind::UnsupportedParameter, LOAD)
            .with_detail(format!("{before}{what}{after}"))
    }

    /// Returns what the parameter at `path` is from `error`, an error of
    /// [`Walk::unsupported`], without the name of the entry point, because the
    /// entry points of a pipeline have equal layouts of the parameters that
    /// they share. It fails with any other error.
    fn problem(&self, path: &str, error: Error) -> Result<String> {
        let [before, after] = self.around_problem(path);
        let what = error
            .detail()
            .and_then(|detail| detail.strip_prefix(&before)?.strip_suffix(&after))
            .filter(|_| error.kind() == ErrorKind::UnsupportedParameter)
            .map(str::to_owned);
        what.ok_or(error)
    }

    /// Returns the text of the error of [`Walk::unsupported`] before and after
    /// what the parameter at `path` is.
    fn around_problem(&self, path: &str) -> [String; 2] {
        let subject = self.subject;
        [
            format!("the parameter `{path}` of {subject} is "),
            ", which slango does not support".to_owned(),
        ]
    }
}

/// Returns the declared type of `variable`, which the type of its layout does
/// not tell for a handle.
fn declared_type(variable: VariableLayout<'_>) -> Option<Type<'_>> {
    variable.variable().and_then(Variable::ty)
}

/// Returns the layout and the declared type of the value of `declared` when it is
/// an `Optional` with the layout `layout`, or `None` for another type.
///
/// Slang lays out an `Optional` as a `Tuple` of the value and a flag, or as the
/// value alone when the value has a pattern for its absence, as a pointer, an
/// interface, and another `Optional` do.
fn optional_value<'l>(
    layout: TypeLayout<'l>,
    declared: Type<'l>,
) -> Result<Option<(TypeLayout<'l>, Type<'l>)>> {
    let inner = |ty: Type<'l>| ty.optional_value().map_err(Error::compile);
    let Some(value) = inner(declared)? else {
        return Ok(None);
    };
    let is_alone = matches!(
        value.kind().map_err(Error::compile)?,
        TypeKind::Pointer | TypeKind::Interface
    ) || inner(value)?.is_some();
    if is_alone || !is_tuple(layout)? {
        return Ok(Some((layout, value)));
    }
    let first = layout.field_layouts().next();
    let first = first.and_then(VariableLayout::type_layout);
    Ok(Some((first.unwrap_or(layout), value)))
}

/// Returns whether `layout` is that of a `Tuple`, as which Slang also lays out an
/// `Optional` with a flag.
fn is_tuple(layout: TypeLayout<'_>) -> Result<bool> {
    let name = layout.ty().map(Type::name).transpose();
    Ok(name.map_err(Error::compile)?.flatten() == Some("Tuple"))
}

fn name_of(variable: VariableLayout<'_>) -> Result<String> {
    Ok(variable
        .variable()
        .map(Variable::name)
        .transpose()
        .map_err(Error::compile)?
        .flatten()
        .unwrap_or_default()
        .to_owned())
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

fn offsets(variable: VariableLayout<'_>) -> Offsets {
    let amount = |units: LayoutUnits| match units.amount {
        LayoutSize::Finite(amount) => amount,
        _ => 0,
    };
    let space = |category| {
        variable
            .binding_space(category)
            .map_or(0, BindingSpace::get)
    };
    Offsets {
        set: space(ParameterCategory::DescriptorTableSlot),
        binding: amount(variable.offset(ParameterCategory::DescriptorTableSlot)),
        byte: amount(variable.offset(ParameterCategory::Uniform)),
        register_space: amount(variable.offset(ParameterCategory::SubElementRegisterSpace)),
        location: amount(variable.offset(ParameterCategory::VaryingInput)),
        registers: Registers {
            index: REGISTER_CLASSES.map(|category| amount(variable.offset(category))),
            space: REGISTER_CLASSES.map(space),
        },
    }
}

/// Returns the parameter categories that the type of `layout` uses.
fn categories(layout: TypeLayout<'_>) -> Result<Vec<ParameterCategory>> {
    layout
        .categories()
        .collect::<slang_compiler::Result<Vec<_>>>()
        .map_err(Error::compile)
}

/// Returns the category, the space, and the index at which the metadata of an
/// entry point reports whether its code uses a binding at `at` whose type
/// uses the parameter categories `categories`.
///
/// A target of descriptor sets, such as SPIR-V, places the binding by its
/// set and binding. A target of register classes, such as DXIL, places it by
/// the register space and the index of its class, which the binding's type
/// names among its categories.
fn location_of(categories: &[ParameterCategory], at: Position) -> (ParameterCategory, u64, u64) {
    if !categories.contains(&ParameterCategory::DescriptorTableSlot) {
        let class = REGISTER_CLASSES
            .iter()
            .position(|class| categories.contains(class));
        if let Some(class) = class {
            return (
                REGISTER_CLASSES[class],
                at.registers.space[class],
                at.registers.index[class],
            );
        }
    }
    (ParameterCategory::DescriptorTableSlot, at.set, at.binding)
}

#[cfg(test)]
mod tests;
