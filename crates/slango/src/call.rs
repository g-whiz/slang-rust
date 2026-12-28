use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::marker::PhantomData;
use std::mem;

use crate::acceleration::{Needs, ReadUpdates, Tlas};
use crate::backend;
use crate::buffer::Buffer;
use crate::cooperative::{CooperativeVectorMatrix, CooperativeVectorMatrixLayout};
use crate::device::Device;
use crate::error::{Error, ErrorKind, Result};
use crate::kernel::Kernel;
use crate::layout::{
    Access, Binding, ElementType, Handle, KernelLayout, Numbers, PlainValue, Resource, Scalar,
    UniformBlock, Usage,
};
use crate::marshal::{self, BufferElementType, Element, Marshalled, Value};
use crate::resource_table::{ResourceHandle, ResourceTable};
use crate::sampler::Sampler;
use crate::tensor::Tensor;
use crate::texture::{
    SamplerFacts, Texture, TextureFacts, TextureType, UsedTexture, check_bound_sampler,
    check_bound_texture, check_pairs, check_shared_levels,
};

mod record;

mod heap;

#[cfg(feature = "rhi")]
pub(crate) use heap::entry_access;
pub(crate) use heap::{Attached, Given, Heap, attach, attached};
use heap::{
    check_entries, check_handle, check_ray_queries, check_tables, check_texture_entries,
    require_handles, unused_handles,
};

const CALL: &str = "call a kernel";
const DRAW: &str = "draw with a render pipeline";
const CALL_FUNCTION: &str = "call a function";
const TRACE: &str = "trace rays with a ray tracing pipeline";

/// One call of a [`Kernel`], which collects the arguments of the kernel and
/// then runs it on the GPU.
///
/// Get one from [`Kernel::call`]. Give each parameter of the kernel by its
/// parameter path, the name of the parameter in the Slang source, with a full
/// stop between the name of a constant buffer or parameter block and the
/// name of a field, such as `params.scale`:
///
/// - [`Call::set`] sets a plain value, a scalar, vector, matrix, or array
///   that the kernel declares as `uniform`, or as a field of a
///   `ConstantBuffer`, `cbuffer`, or `ParameterBlock`.
/// - [`Call::bind`] binds a [`Buffer`] to a `StructuredBuffer` or
///   `RWStructuredBuffer`.
/// - [`Call::gradient`] binds the gradient of a [`Tensor`] to an
///   `RWStructuredBuffer<uint>`.
/// - [`Call::texture`] binds a [`Texture`] to a parameter such as a
///   `Texture2D` or a `RWTexture2D`.
/// - [`Call::sampler`] binds a [`Sampler`] to a `SamplerState` or a
///   `SamplerComparisonState`.
/// - [`Call::tlas`] binds a [`Tlas`] to a
///   `RaytracingAccelerationStructure`.
/// - [`Call::address`] gives the address of a [`Buffer`] to a pointer, such
///   as `uniform float* values;`.
/// - [`Call::cooperative_vector_matrix`] binds a [`CooperativeVectorMatrix`]
///   to a `ByteAddressBuffer` or `RWByteAddressBuffer`.
/// - [`Call::handle`] gives a handle of a [`ResourceTable`] to a
///   `DescriptorHandle`, and [`Call::resources`] attaches the table.
///
/// Every setter always succeeds, and a later setter for the same path
/// replaces the earlier one. [`Call::dispatch`] or [`Call::dispatch_groups`]
/// then checks every argument against the parameters of the kernel before
/// any work reaches the GPU, and runs the kernel. A call keeps its arguments,
/// so it can run the kernel again with the same arguments.
///
/// A call borrows its kernel, the buffers, the tensors, the textures, the
/// samplers, the acceleration structures, the cooperative vector matrices, and
/// the resource tables. A setter takes the path as text that the call borrows, such as a literal,
/// or as a `String`, such as one that a loop builds with [`format!`].
///
/// A call is neither [`Send`] nor [`Sync`], because the kernel that it
/// borrows stays on the thread that created its [`Device`]. The crate keeps
/// all the GPU objects of a device on one thread whatever graphics library
/// runs them, so a program sends results to other threads as plain data,
/// such as the vector that [`Buffer::read`] returns. This program does not
/// compile, because a call is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Call<'static>>();
/// ```
///
/// This program does not compile either, because a call is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Call<'static>>();
/// ```
///
/// # Examples
///
/// This example binds a list of buffers to the fields of a parameter block by
/// paths that it builds, and [`Kernel::call`] has a whole example. It needs a
/// GPU driver or a software driver at run time, so it is compiled but not run:
///
/// ```no_run
/// use slango::{Buffer, Device, DeviceOptions};
///
/// let device = Device::new(&DeviceOptions::default())?;
/// let module = device.load_module_from_source(
///     "count",
///     r#"
///         struct Lists { RWStructuredBuffer<uint> list0; RWStructuredBuffer<uint> list1; };
///         ParameterBlock<Lists> lists;
///
///         [shader("compute")]
///         [numthreads(1, 1, 1)]
///         void count() { lists.list0[0] = 1; lists.list1[0] = 2; }
///     "#,
/// )?;
/// let buffers = [Buffer::<u32>::zeroed(&device, 1)?, Buffer::zeroed(&device, 1)?];
/// let mut call = module.kernel("count")?.call();
/// for (index, buffer) in buffers.iter().enumerate() {
///     call.bind(format!("lists.list{index}"), buffer);
/// }
/// call.dispatch([1, 1, 1])?;
/// assert_eq!((buffers[0].read()?, buffers[1].read()?), (vec![1], vec![2]));
/// # Ok::<(), slango::Error>(())
/// ```
pub struct Call<'a> {
    pub(crate) kernel: &'a Kernel,
    pub(crate) arguments: Vec<(Cow<'a, str>, CallArgument<'a>)>,
    tables: Vec<&'a ResourceTable>,
    thread_bound: PhantomData<*const ()>,
}

/// An argument of a [`Call`] or a [`Draw`](crate::Draw), with the backend
/// objects that it binds.
pub(crate) type CallArgument<'a> = Argument<
    &'a backend::Buffer,
    &'a backend::Texture,
    &'a backend::Sampler,
    &'a backend::Tlas,
    &'a backend::CooperativeVectorMatrix,
>;

/// One argument of a call, with the handle `B` of a bound buffer, `V` of a
/// bound texture, `S` of a bound sampler, `A` of a bound top-level
/// acceleration structure, and `M` of a bound cooperative vector matrix.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Argument<B, V, S, A, M> {
    Value(Marshalled),
    Buffer(Bound<B>),
    /// The buffer of the gradient of a tensor, or why no call can bind it.
    Gradient(std::result::Result<Bound<B>, &'static str>),
    Texture(BoundTexture<V>),
    Sampler(BoundSampler<S>),
    Tlas(BoundTlas<A>),
    /// The buffer whose address a pointer takes.
    Address(Bound<B>),
    CooperativeVectorMatrix(BoundMatrix<M>),
    Handle(ResourceHandle),
}

impl<B, V, S, A, M> Argument<B, V, S, A, M> {
    /// Returns the argument without its handle, for a check.
    pub(crate) fn facts(&self) -> Argument<(), (), (), (), ()> {
        match self {
            Self::Value(value) => Argument::Value(value.clone()),
            Self::Buffer(bound) => Argument::Buffer(bound.facts()),
            Self::Gradient(bound) => {
                Argument::Gradient(bound.as_ref().map(Bound::facts).map_err(|reason| *reason))
            }
            Self::Texture(bound) => Argument::Texture(BoundTexture {
                handle: (),
                facts: bound.facts,
                on_device: bound.on_device,
            }),
            Self::Handle(handle) => Argument::Handle(*handle),
            Self::Sampler(bound) => Argument::Sampler(BoundSampler {
                handle: (),
                facts: bound.facts,
                on_device: bound.on_device,
            }),
            Self::Tlas(bound) => Argument::Tlas(BoundTlas {
                handle: (),
                updates: bound.updates.clone(),
                needs: bound.needs.clone(),
                on_device: bound.on_device,
            }),
            Self::Address(bound) => Argument::Address(bound.facts()),
            Self::CooperativeVectorMatrix(bound) => {
                Argument::CooperativeVectorMatrix(BoundMatrix {
                    handle: (),
                    layout: bound.layout,
                    on_device: bound.on_device,
                    identity: bound.identity,
                })
            }
        }
    }

    /// Returns the identity of the buffer or the cooperative vector matrix
    /// that the argument binds, if it binds one.
    pub(crate) fn identity(&self) -> Option<usize> {
        match self {
            Self::Buffer(bound) | Self::Gradient(Ok(bound)) => Some(bound.identity),
            Self::CooperativeVectorMatrix(bound) => Some(bound.identity),
            Self::Gradient(Err(_))
            | Self::Value(_)
            | Self::Texture(_)
            | Self::Sampler(_)
            | Self::Tlas(_)
            | Self::Address(_)
            | Self::Handle(_) => None,
        }
    }
}

/// A buffer bound to a parameter, with the facts that the checks of a call
/// need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bound<B> {
    pub(crate) handle: B,
    pub(crate) stride: usize,
    /// The Rust type of the elements of the buffer.
    pub(crate) element: BufferElementType,
    pub(crate) len: usize,
    /// The size of the whole buffer in bytes.
    pub(crate) size: u64,
    pub(crate) on_device: bool,
    /// The identity of the buffer, which its clones share.
    pub(crate) identity: usize,
}

/// The identity of a buffer that does not exist yet, which differs from that
/// of every buffer, because the identity of a buffer is an address.
pub(crate) const NEW_BUFFER: usize = 0;

impl<B> Bound<B> {
    /// Returns the facts of the buffer without its handle, for a check.
    pub(crate) fn facts(&self) -> Bound<()> {
        Bound {
            handle: (),
            stride: self.stride,
            element: self.element.clone(),
            len: self.len,
            size: self.size,
            on_device: self.on_device,
            identity: self.identity,
        }
    }
}

/// A texture bound to a parameter, with the facts that the checks of a call
/// need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundTexture<V> {
    pub(crate) handle: V,
    pub(crate) facts: TextureFacts,
    pub(crate) on_device: bool,
}

/// A sampler bound to a parameter, with the facts that the checks of a call
/// need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundSampler<S> {
    pub(crate) handle: S,
    pub(crate) facts: SamplerFacts,
    pub(crate) on_device: bool,
}

/// The arguments of a call or draw, each with its parameter path, in the
/// order in which the setters gave them.
pub(crate) type Arguments<N, B, V, S, A, M> = [(N, Argument<B, V, S, A, M>)];

/// A top-level acceleration structure bound to a parameter, with the facts
/// that the checks of a call need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundTlas<A> {
    pub(crate) handle: A,
    /// The updates of its bottom-level structures that the structure has
    /// read, which show at the dispatch whether it is stale.
    pub(crate) updates: ReadUpdates,
    /// The flags of a ray tracing pipeline that can trace the structure at the
    /// dispatch.
    pub(crate) needs: Needs,
    pub(crate) on_device: bool,
}

/// A cooperative vector matrix bound to a parameter, with the facts that the
/// checks of a call need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundMatrix<M> {
    pub(crate) handle: M,
    pub(crate) layout: CooperativeVectorMatrixLayout,
    pub(crate) on_device: bool,
    /// The identity of the matrix, which its clones share.
    pub(crate) identity: usize,
}

/// What a dispatch binds: each used binding with what it holds, in the
/// order of the bindings, and the bytes of the immediates, which are empty
/// when the kernel has none.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) entries: Vec<Entry>,
    pub(crate) immediates: Vec<u8>,
    /// The addresses of buffers, in the order of the arguments, which are
    /// written after the bytes of the block that holds each.
    pub(crate) addresses: Vec<Address>,
    /// The handles, in the order of the arguments, which are written as the
    /// addresses are.
    pub(crate) handles: Vec<Address>,
    /// Whether the code reads the bindless heap.
    pub(crate) uses_heap: bool,
}

/// One pointer or handle of a block of a [`Plan`], which takes the address of
/// the buffer of an argument or the handle of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    /// The index of the uniform buffer that holds the parameter among the
    /// bindings of the kernel, or `None` for the immediates.
    pub(crate) binding: Option<usize>,
    /// The index of the argument, whose path is that of the parameter.
    pub(crate) argument: usize,
}

/// One used binding of a [`Plan`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The index of the binding among the bindings of the kernel or render
    /// pipeline.
    pub(crate) binding: usize,
    pub(crate) source: Source,
}

/// What a binding of a [`Plan`] holds.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// A uniform buffer that the dispatch fills with these bytes.
    Uniform(Vec<u8>),
    /// The buffer, texture, sampler, acceleration structure, or cooperative
    /// vector matrix of the argument at this index.
    Argument(usize),
}

impl Kernel {
    /// Starts a call of the kernel, to which the returned [`Call`] adds the
    /// arguments before it runs the kernel.
    ///
    /// The setters take the call by `&mut` and return it, so a chain sets up and
    /// dispatches a call in one expression. To set arguments in a loop or to
    /// dispatch one call more than once, keep the call in a variable first, as
    /// in `let mut call = kernel.call();`. The result of a chain is only a
    /// reference to a call that no longer exists after the statement. The
    /// calls of a function, the draws, and the traces work the same way.
    ///
    /// # Examples
    ///
    /// This example loads a kernel that scales the elements of a buffer by a
    /// factor, runs it over the four elements of a buffer, and reads the
    /// results back. It needs a GPU driver or a software driver at run time,
    /// so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "scale",
    ///     r#"
    ///         RWStructuredBuffer<float> data;
    ///         uniform float factor;
    ///         uniform uint count;
    ///
    ///         [shader("compute")]
    ///         [numthreads(64, 1, 1)]
    ///         void scale(uint3 id : SV_DispatchThreadID)
    ///         {
    ///             if (id.x < count) { data[id.x] *= factor; }
    ///         }
    ///     "#,
    /// )?;
    /// let scale = module.kernel("scale")?;
    /// let data = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0, 4.0])?;
    /// scale
    ///     .call()
    ///     .set("factor", 2.0_f32)
    ///     .set("count", 4_u32)
    ///     .bind("data", &data)
    ///     .dispatch([4, 1, 1])?;
    /// assert_eq!(data.read()?, [2.0, 4.0, 6.0, 8.0]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn call(&self) -> Call<'_> {
        Call {
            kernel: self,
            arguments: Vec::new(),
            tables: Vec::new(),
            thread_bound: PhantomData,
        }
    }
}

impl<'a> Call<'a> {
    /// Sets the plain value at a parameter path to `value`.
    ///
    /// [`Value`] lists the Rust types that stand for the plain values of
    /// Slang. The dispatch checks that the value matches the Slang type of
    /// the parameter, and writes it where the kernel reads it.
    ///
    /// # Examples
    ///
    /// See the example of [`Kernel::call`].
    pub fn set<V: Value>(&mut self, path: impl Into<Cow<'a, str>>, value: V) -> &mut Self {
        insert(
            &mut self.arguments,
            path.into(),
            Argument::Value(marshal::marshal(&value)),
        );
        self
    }

    /// Binds a buffer to the buffer parameter at a parameter path.
    ///
    /// The dispatch checks that the buffer belongs to the device of the
    /// kernel, is not empty, and has elements of the size of the elements of
    /// the parameter. When the elements of the parameter are scalars or
    /// vectors, it also checks that the elements of the buffer have their
    /// scalar type and number of components, such as `f32` for `float` or
    /// `[u32; 4]` for `uint4`. A buffer of any of these built-in element types
    /// of the right size binds to a parameter whose elements are structures,
    /// matrices, or arrays.
    ///
    /// A buffer of a struct that the macro `shader!` of the crate
    /// `slango-macros` generated binds only to a parameter whose elements are
    /// structures. The dispatch also checks that the struct and the structure
    /// have the same fields, each with the same path, offset, and type.
    ///
    /// # Examples
    ///
    /// See the example of [`Kernel::call`].
    pub fn bind<T: Element>(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        buffer: &'a Buffer<T>,
    ) -> &mut Self {
        let argument = buffer_argument(buffer, &self.kernel.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds the gradient of `tensor` to the `RWStructuredBuffer<uint>`
    /// parameter at a parameter path, for a kernel that adds to the gradient
    /// itself.
    ///
    /// The gradient holds numbers of type `f32`, and the shader reads and
    /// writes their bits, with `asfloat` and `asuint`. No atomic addition of
    /// `float` works on every device, so a kernel whose threads add to one
    /// element needs `InterlockedCompareExchange` on `uint`, as the example
    /// shows. Slang does not compile that function for the device type
    /// `DeviceType::Cpu`, whose threads run one after the other, so a shader
    /// that runs there as well chooses a plain addition with
    /// `__target_switch` and `case cpp`.
    ///
    /// Write the loop as the example does, which adds 0 to read the element
    /// again in each round. With the feature `wgpu`, a loop that keeps `seen`
    /// as the `old` of the next round fails to load on Direct3D 12 and panics
    /// on Metal, because wgpu cannot translate a loop that carries the result
    /// of an atomic operation into its next round.
    ///
    /// The shader indexes the gradient from 0, so the gradient must start at
    /// the first element of its buffer and lie there in row-major order
    /// without gaps. The elements of the tensor itself bind with
    /// [`Call::bind`] and [`Tensor::buffer`].
    ///
    /// The dispatch checks that the tensor belongs to the device of the
    /// kernel and has such a gradient.
    ///
    /// # Examples
    ///
    /// This example adds the derivative of the square of `x` to the gradient
    /// of `x` from each of the 64 threads of a group. It needs a GPU driver
    /// or a software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "square",
    ///     r#"
    ///         StructuredBuffer<float> x;
    ///         RWStructuredBuffer<uint> gradient;
    ///
    ///         void accumulate(uint i, float value)
    ///         {
    ///             for (;;)
    ///             {
    ///                 uint old, seen;
    ///                 InterlockedAdd(gradient[i], 0, old);
    ///                 InterlockedCompareExchange(
    ///                     gradient[i], old, asuint(asfloat(old) + value), seen);
    ///                 if (seen == old) break;
    ///             }
    ///         }
    ///
    ///         [shader("compute")]
    ///         [numthreads(64, 1, 1)]
    ///         void square() { accumulate(0, 2.0 * x[0]); }
    ///     "#,
    /// )?;
    /// let gradient = Tensor::zeroed(&device, &[1])?;
    /// let x = Tensor::from_slice(&device, &[1], &[3.0_f32])?.attach_gradient(&gradient)?;
    /// module
    ///     .kernel("square")?
    ///     .call()
    ///     .bind("x", x.buffer())
    ///     .gradient("gradient", &x)
    ///     .dispatch_groups([1, 1, 1])?;
    /// assert_eq!(gradient.read()?, [384.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    pub fn gradient(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        tensor: &'a Tensor<f32>,
    ) -> &mut Self {
        let argument = gradient_argument(tensor, &self.kernel.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a texture to the texture parameter at a parameter path, such as a
    /// `Texture2D` or a `RWTexture3D`.
    ///
    /// The dispatch checks these rules:
    ///
    /// - The texture belongs to the device of the kernel.
    /// - Its shape is the one of the parameter, so a `Texture2DArray` takes only
    ///   a texture of [`TextureShape::D2Array`](crate::TextureShape::D2Array).
    /// - A parameter with elements of `float`, `int`, or `uint` takes a format
    ///   that a shader reads as such numbers, as
    ///   [`TextureFormat`](crate::TextureFormat) states.
    /// - A parameter that the kernel writes, such as a `RWTexture2D`, takes one
    ///   mip level, which [`Texture::level`] gives, of a texture with
    ///   [`TextureOptions::with_storage`](crate::TextureOptions::with_storage).
    /// - No mip level of a texture goes to a parameter that the kernel only
    ///   reads and to one that it writes. Separate levels of one texture may.
    /// - No mip level that goes to a parameter that the kernel writes is a part
    ///   of an entry of an attached [`ResourceTable`].
    ///
    /// # Examples
    ///
    /// This example samples the pixel of a texture of two by one pixels at
    /// the coordinates (0.75, 0.5), the centre of its right pixel, and writes
    /// it to a buffer. It needs a GPU driver or a software driver at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, ColourFormat, Device, DeviceOptions, Sampler, SamplerOptions, Texture};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "pick",
    ///     r#"
    ///         Texture2D<float4> image;
    ///         SamplerState nearest;
    ///         RWStructuredBuffer<float4> output;
    ///
    ///         [shader("compute")]
    ///         [numthreads(1, 1, 1)]
    ///         void pick() { output[0] = image.SampleLevel(nearest, float2(0.75, 0.5), 0); }
    ///     "#,
    /// )?;
    /// let pixels = [[0, 0, 0, 255], [255, 0, 0, 255]];
    /// let image = Texture::from_pixels(&device, [2, 1], ColourFormat::Rgba8Unorm, &pixels)?;
    /// let nearest = Sampler::new(&device, &SamplerOptions::default())?;
    /// let output = Buffer::<[f32; 4]>::zeroed(&device, 1)?;
    /// module
    ///     .kernel("pick")?
    ///     .call()
    ///     .texture("image", &image)
    ///     .sampler("nearest", &nearest)
    ///     .bind("output", &output)
    ///     .dispatch([1, 1, 1])?;
    /// assert_eq!(output.read()?, [[1.0, 0.0, 0.0, 1.0]]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn texture(&mut self, path: impl Into<Cow<'a, str>>, texture: &'a Texture) -> &mut Self {
        let argument = texture_argument(texture, &self.kernel.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a sampler to the `SamplerState` or `SamplerComparisonState`
    /// parameter at a parameter path.
    ///
    /// The dispatch checks that the sampler belongs to the device of the
    /// kernel, that it has a comparison exactly when the parameter is a
    /// `SamplerComparisonState`, and that the kernel reads a texture that the
    /// sampler can sample, when it reads any.
    /// [`SamplerOptions`](crate::SamplerOptions) states which textures those
    /// are, a rule that the shader has to keep.
    ///
    /// # Examples
    ///
    /// See the example of [`Call::texture`].
    pub fn sampler(&mut self, path: impl Into<Cow<'a, str>>, sampler: &'a Sampler) -> &mut Self {
        let argument = sampler_argument(sampler, &self.kernel.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a top-level acceleration structure to the
    /// `RaytracingAccelerationStructure` parameter at a parameter path, for
    /// the ray queries of the kernel.
    ///
    /// The dispatch checks that the structure belongs to the device of the
    /// kernel, and that no [`Blas`](crate::Blas) that its instances name was
    /// updated since the last build or update of the structure. The structure
    /// stays alive while the work that reads it runs, even when the program
    /// drops every handle to it after the dispatch.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    pub fn tlas(&mut self, path: impl Into<Cow<'a, str>>, tlas: &'a Tlas) -> &mut Self {
        let argument = tlas_argument(tlas, &self.kernel.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Gives the address of a buffer to the pointer parameter at a parameter
    /// path, for a kernel that reads or writes the buffer through the
    /// pointer.
    ///
    /// The parameter is a pointer such as `uniform float* values;`, or a
    /// pointer in a structure, whose path names the field, such as
    /// `weights.ptr` for a `uniform PointerAddress<float> weights` of
    /// `slang.neural`. The address is that of the first element of the
    /// buffer.
    ///
    /// The shader has to stay within the buffer. Nothing checks an access
    /// through a pointer, as [Pointers in a shader](crate#pointers-in-a-shader)
    /// states, and the dispatch does not compare the type of the pointer with
    /// the elements of the buffer.
    ///
    /// The dispatch checks that the buffer belongs to the device of the
    /// kernel, has at least the bytes of one value of the type that the
    /// pointer points to, and is not also bound to a buffer parameter of the
    /// same call. For a type without a size, such as that of a `void*`, the
    /// buffer has at least 16 bytes. Two pointers can take the address of one
    /// buffer. The buffer stays alive while the work that uses it runs, even
    /// when the program drops every handle to it after the dispatch.
    ///
    /// # Examples
    ///
    /// This example doubles the elements of a buffer through a pointer. It
    /// needs the feature `rhi` and a Vulkan driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "double",
    ///     r#"
    ///         uniform float* values;
    ///
    ///         [shader("compute")]
    ///         [numthreads(4, 1, 1)]
    ///         void double_each(uint3 id : SV_DispatchThreadID) { values[id.x] *= 2.0; }
    ///     "#,
    /// )?;
    /// let values = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0, 4.0])?;
    /// module
    ///     .kernel("double_each")?
    ///     .call()
    ///     .address("values", &values)
    ///     .dispatch([4, 1, 1])?;
    /// assert_eq!(values.read()?, [2.0, 4.0, 6.0, 8.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Platform support
    ///
    /// A kernel with a pointer runs with the feature `rhi` on Vulkan, on CUDA,
    /// and on the CPU. With the feature `wgpu`, and on Direct3D 12, for which
    /// Slang compiles no pointers, [`Module::kernel`](crate::Module::kernel)
    /// returns an error of kind [`ErrorKind::Unsupported`] for it.
    ///
    /// The dispatch runs after the work that was submitted before it and
    /// before the work submitted after it, as far as one of the two reads what
    /// the other writes. On Vulkan, a dispatch that writes elements through an
    /// address is not ordered after an earlier one that wrote the same
    /// elements, through an address or a bound parameter, so which of the two
    /// values stays is undefined.
    pub fn address<T: Element>(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        buffer: &'a Buffer<T>,
    ) -> &mut Self {
        let argument = Argument::Address(bound(buffer, &self.kernel.device));
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a cooperative vector matrix to the `ByteAddressBuffer` or
    /// `RWByteAddressBuffer` parameter at a parameter path.
    ///
    /// A kernel reads the matrix of a `ByteAddressBuffer`, such as with
    /// `coopVecMatMul`, and adds to that of an `RWByteAddressBuffer` with
    /// `coopVecOuterProductAccumulate`. The dispatch checks that the matrix
    /// belongs to the device of the kernel, that a matrix bound to an
    /// `RWByteAddressBuffer` has the layout
    /// [`CooperativeVectorMatrixLayout::Training`], the only one into which a
    /// device accumulates, and that no matrix is bound for reading and for
    /// accumulation at once. No other setter takes a parameter of these two
    /// types.
    ///
    /// This crate cannot check how the shader uses the matrix. A shader that
    /// breaks one of these rules computes wrong values without an error:
    ///
    /// - It names the component type `CoopVecComponentType.Float16`, the
    ///   stride 0, and the layout of the matrix, which is
    ///   `CoopVecMatrixLayout.InferencingOptimal` for
    ///   [`CooperativeVectorMatrixLayout::Inferencing`] and
    ///   `CoopVecMatrixLayout.TrainingOptimal` for
    ///   [`CooperativeVectorMatrixLayout::Training`].
    /// - It reads and accumulates at the offset 0, with the counts of rows and
    ///   columns of the matrix.
    /// - It changes the matrix only through `coopVecOuterProductAccumulate`.
    ///
    /// Keep kernels that multiply with a matrix in a module of their own.
    /// Slang refuses such a kernel for some devices, those of Direct3D 12
    /// among them, and the load of the whole module then fails with
    /// [`ErrorKind::Compile`]. On other devices without cooperative vectors,
    /// [`Module::kernel`](crate::Module::kernel) fails with
    /// [`ErrorKind::Unsupported`] for that kernel alone.
    ///
    /// # Examples
    ///
    /// See the example of [`CooperativeVectorMatrix`].
    pub fn cooperative_vector_matrix(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        matrix: &'a CooperativeVectorMatrix,
    ) -> &mut Self {
        let argument = matrix_argument(matrix, &self.kernel.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Attaches a resource table, whose entries the kernel reaches through
    /// handles.
    ///
    /// A kernel that reaches a resource through a handle needs the table that
    /// issued it. A call can have several tables. Each use of the method adds
    /// one, and adding a table again changes nothing. A table can be dropped
    /// after the dispatch, with every resource in it, although the GPU may
    /// still run the kernel.
    ///
    /// A table that a recorded call attaches stays attached for the later
    /// commands of the batch, as [`Batch`](crate::Batch) describes. A later
    /// command that conflicts with it makes the batch unusable.
    ///
    /// The dispatch checks the handles that the program gives. Each handle
    /// that [`Call::handle`] sets, and each one in a buffer that the kernel
    /// reaches, comes from an attached table and has the type that the shader
    /// declares. This crate knows the handles of a buffer from
    /// [`Buffer::from_slice`] and [`Buffer::write`], so only the program writes
    /// handles, and a shader does not:
    ///
    /// - A kernel cannot read handles from a buffer that [`Buffer::zeroed`]
    ///   created, or through a pointer.
    /// - After a call that can write a buffer, such as one that binds it to an
    ///   `RWStructuredBuffer` or has it as a read-write entry of an attached
    ///   table, the buffer counts as one without handles until
    ///   [`Buffer::write`] writes them again.
    /// - A kernel that reaches resources through handles cannot use an
    ///   `RWStructuredBuffer` whose elements hold handles.
    ///
    /// The load of a module fails with [`ErrorKind::UnsupportedParameter`]
    /// when a kernel reaches resources through handles and uses a parameter that
    /// can lead to a handle where this crate cannot check it. Slang does not
    /// tell this crate where such a handle is, or no call sets it:
    ///
    /// - An element of a structured buffer is an interface, or holds a handle in
    ///   a `Tuple` or an `Optional`. A `uint2` or a `uint64_t` in a `Tuple`
    ///   counts as a handle, because Slang shows both alike.
    /// - A link gives a handle, a `uint2`, or a `uint64_t` for a `type_param` or an
    ///   `extern` type.
    /// - A pointer leads to a handle.
    ///
    /// Declare a structure with the handles as its fields instead.
    ///
    /// The call also counts the global parameters that the kernel does not
    /// use. A kernel that reaches resources through handles therefore loads,
    /// but its call fails with [`ErrorKind::InvalidArgument`], when its module
    /// declares such a buffer, or an `RWStructuredBuffer` whose elements hold
    /// handles, for another kernel. Declare the buffer in a module of its own.
    ///
    /// Nothing checks what the shader does with the handles. A shader that
    /// breaks one of these rules has undefined behaviour on the GPU, as one
    /// that leaves a buffer through a pointer has:
    ///
    /// - An index into a buffer of handles stays within the buffer.
    /// - A handle that differs between the threads of one dispatch, the pixels
    ///   of one draw, or the rays of one trace is marked with `nonuniform`, as
    ///   in `nonuniform(images[id.x]).Load(texel)`.
    /// - A handle that the shader builds from numbers, loads from a
    ///   `ByteAddressBuffer`, or reads through an address that it takes from
    ///   data names an entry of an attached table, of the declared type.
    /// - The shader does not turn a handle into a resource with `bit_cast`, such
    ///   as `bit_cast<StructuredBuffer<float>>(handle)`. On a device of the type
    ///   `Cpu` or `Cuda`, Slang does not report that such code uses a handle, so
    ///   the call does not fail there, and the shader can crash the process.
    /// - A structured buffer whose elements hold a handle has the default data
    ///   layout or `ScalarDataLayout`. For any other one, Slang reports other
    ///   offsets than the shader reads, so this crate would check other bytes
    ///   than the shader uses.
    /// - No field of a structure that holds a handle has the attribute
    ///   `[[vk::offset(n)]]`. Slang reports another place for such a field than
    ///   the one that the shader reads, and this crate cannot find the
    ///   attribute, so it would check the handles at the wrong offsets.
    /// - A sampler fits the texture that it samples when the shader reaches
    ///   either through a handle.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`].
    pub fn resources(&mut self, table: &'a ResourceTable) -> &mut Self {
        attach(&mut self.tables, table);
        self
    }

    /// Gives a handle of a [`ResourceTable`] to the `DescriptorHandle`
    /// parameter at a parameter path.
    ///
    /// The dispatch checks that the handle has the type of the parameter, such
    /// as a [`TextureHandle`](crate::TextureHandle) for a
    /// `DescriptorHandle<Texture2D>`, and that [`Call::resources`] attached the
    /// table that issued it. When the kernel reaches a resource through any
    /// handle, every handle among its parameters needs a value from this
    /// method, also one that the kernel does not use.
    ///
    /// A parameter of the entry point can have the path of a global one that the
    /// kernel does not use. The kernel then reads the value of its own
    /// parameter, and the handle goes to both. When the two have different
    /// types, no value suits both, so the dispatch fails with
    /// [`ErrorKind::InvalidArgument`]. Rename one of them.
    ///
    /// A kernel that reaches no resource through a handle needs no value for
    /// one. Each handle among its parameters is then a plain `uint2`, so
    /// [`Call::set`] with a `[u32; 2]` can also give it one, whose numbers have
    /// no meaning.
    ///
    /// No call sets an array of handles in a kernel that reaches a resource
    /// through a handle, or one whose length is a link-time constant
    /// (`extern static const`) in any kernel. The dispatch then fails. In a
    /// kernel that reaches no resource through a handle, it fails only when the
    /// kernel uses the block of plain values that holds the array, also when it
    /// uses only another value of that block. Declare a
    /// `StructuredBuffer<DescriptorHandle<T>>` instead, and bind a buffer of
    /// the handles to it.
    ///
    /// On a device of the type `Cpu`, a call aborts the process when the module
    /// declares an array of handles whose length is a link-time constant, also
    /// when the kernel does not use the array or only another entry point does.
    /// The crate does not refuse such a kernel. An array with a fixed length
    /// does not abort.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable::add_texture`].
    pub fn handle(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        handle: impl Into<ResourceHandle>,
    ) -> &mut Self {
        insert(
            &mut self.arguments,
            path.into(),
            Argument::Handle(handle.into()),
        );
        self
    }

    /// Runs the kernel on at least as many threads as `elements` gives
    /// along each of the three axes.
    ///
    /// The kernel runs in whole thread groups, so the dispatch rounds the
    /// number of thread groups along each axis up, and the kernel must
    /// ignore the threads past the end itself, such as with
    /// `if (id.x < count)`. A count of zero along any axis runs no thread,
    /// after the arguments have been checked.
    ///
    /// The dispatch submits the work to the GPU and returns without waiting
    /// for it. [`Buffer::read`] waits for it and returns the results.
    ///
    /// # Examples
    ///
    /// See the example of [`Kernel::call`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds, before any work reaches the GPU
    /// unless the kind is [`ErrorKind::Backend`]:
    ///
    /// - [`ErrorKind::InvalidArgument`] when a path names no parameter of the
    ///   kernel, a parameter that the kernel uses is not given, a value does
    ///   not match the Slang type of its parameter, an argument of one kind is
    ///   given for a parameter of another, such as a value for a buffer
    ///   parameter or a sampler for a texture, a buffer, texture, sampler,
    ///   acceleration structure, or cooperative vector matrix belongs to
    ///   another device, a [`Blas`](crate::Blas) that an acceleration
    ///   structure names was updated after the last build or update of that
    ///   structure, a cooperative vector matrix without the layout
    ///   [`CooperativeVectorMatrixLayout::Training`] is bound for
    ///   accumulation, a buffer is empty, has elements of another size than
    ///   the parameter, or has elements of another scalar type or number of
    ///   components than the scalars or vectors of the parameter, a buffer of
    ///   a generated struct or of the arguments of an indirect command does
    ///   not match the structure of the parameter, a tensor whose gradient is
    ///   bound belongs to another device, has no gradient, or has one that
    ///   [`Call::gradient`] does not take, one buffer or cooperative vector
    ///   matrix is bound to a parameter that the kernel only reads and to one
    ///   that it writes, one buffer gives its address to a pointer and is
    ///   bound to a parameter, a bound buffer is larger than the device allows
    ///   for a storage buffer, which only a build with the feature `wgpu`
    ///   checks, a texture breaks a rule of [`Call::texture`], a kernel
    ///   without a `SamplerComparisonState` reads a texture of a depth format,
    ///   which only a build with the feature `wgpu` refuses, a sampler breaks
    ///   one of [`Call::sampler`], or the number of thread groups along an axis
    ///   exceeds the limit of the device. It also returns this kind for the
    ///   misuse of a [`ResourceTable`]: a kernel that reaches a resource
    ///   through a handle has no table or has a handle among its parameters
    ///   without a value, a handle has another type than its parameter, was
    ///   read back from a buffer, or comes from a table that the call lacks, a
    ///   buffer that the kernel reaches holds such a handle or none, a table
    ///   belongs to another device or holds an acceleration structure that is
    ///   stale, or a buffer is an entry of a table and is used in another way
    ///   by the same call while a shader writes it in either.
    /// - [`ErrorKind::Unsupported`] when the kernel reaches a resource through
    ///   a handle, a table of the call holds an acceleration structure, and
    ///   the device has no ray queries. With the feature `wgpu`, it is also
    ///   returned when a kernel without a `SamplerComparisonState` reads a
    ///   texture of 32-bit floating-point numbers that the device cannot
    ///   filter.
    /// - [`ErrorKind::UnsupportedParameter`] when the reflected layout of a
    ///   plain value does not hold the value.
    /// - [`ErrorKind::Backend`] when the backend reports an error while it
    ///   prepares or submits the work.
    pub fn dispatch(&self, elements: [u32; 3]) -> Result<()> {
        self.dispatch_groups(self.groups_of(elements)?)
    }

    /// Runs the kernel in `groups` thread groups along each of the three
    /// axes, each of the size that [`Kernel::thread_group_size`] returns.
    ///
    /// It works as [`Call::dispatch`] does, without the rounding.
    ///
    /// # Examples
    ///
    /// This example runs a kernel of thread groups of 64 threads in two
    /// thread groups, over 128 elements. It needs a GPU driver or a software
    /// driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "fill",
    ///     r#"
    ///         RWStructuredBuffer<uint> data;
    ///
    ///         [shader("compute")]
    ///         [numthreads(64, 1, 1)]
    ///         void fill(uint3 id : SV_DispatchThreadID) { data[id.x] = id.x; }
    ///     "#,
    /// )?;
    /// let data = Buffer::<u32>::zeroed(&device, 128)?;
    /// module.kernel("fill")?.call().bind("data", &data).dispatch_groups([2, 1, 1])?;
    /// assert_eq!(data.read()?, (0..128).collect::<Vec<u32>>());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`Call::dispatch`] returns.
    pub fn dispatch_groups(&self, groups: [u32; 3]) -> Result<()> {
        run(self.kernel, &[(self, groups)])
    }

    pub(crate) fn subject(&self) -> Subject<'_> {
        Subject::Kernel(&self.kernel.layout.name)
    }

    pub(crate) fn given(&self) -> Given<'_, 'a> {
        Given {
            arguments: &self.arguments,
            tables: &self.tables,
        }
    }

    /// Makes every check of a dispatch of `groups` thread groups, and returns
    /// what it binds.
    fn prepare_groups(&self, groups: [u32; 3]) -> Result<Plan> {
        let subject = self.subject();
        let plan = prepare(subject, self.kernel, self.given())?;
        check_workgroups(
            subject,
            groups,
            self.kernel.device.backend().max_workgroups(),
        )?;
        Ok(plan)
    }

    /// Returns the number of thread groups that cover `elements` threads
    /// along each axis.
    fn groups_of(&self, elements: [u32; 3]) -> Result<[u32; 3]> {
        workgroup_counts(elements, self.kernel.layout.thread_group_size).ok_or_else(|| {
            Error::new(ErrorKind::InvalidArgument, CALL).with_detail(format!(
                "the kernel `{}` has a thread group size of zero along an axis",
                self.kernel.layout.name
            ))
        })
    }
}

/// Checks `given` against the parameters of `kernel` and the limits of
/// its device, for `subject`, and returns what a dispatch binds.
pub(crate) fn prepare(subject: Subject<'_>, kernel: &Kernel, given: Given<'_, '_>) -> Result<Plan> {
    let tables = attached(given.tables, &kernel.device);
    let plan = plan(subject, &kernel.layout, given.arguments, &tables)?;
    let heap = Heap {
        uses: plan.uses_heap,
        tables: &tables,
    };
    check_ray_queries(
        subject,
        heap,
        kernel.device.ray_tracing_support().ray_queries(),
        kernel.device.adapter_name(),
    )?;
    let max_size = kernel.device.backend().max_storage_buffer_size();
    check_storage_sizes(subject, &plan, given.arguments, max_size)?;
    Ok(plan)
}

/// Runs each of `calls`, which are calls of `kernel`, over its number of
/// elements, in their order and in one submission.
pub(crate) fn dispatch_all(kernel: &Kernel, calls: &[(Call<'_>, [u32; 3])]) -> Result<()> {
    let calls = calls
        .iter()
        .map(|(call, elements)| Ok((call, call.groups_of(*elements)?)))
        .collect::<Result<Vec<_>>>()?;
    run(kernel, &calls)
}

/// Checks the arguments of each of `calls` against the parameters of `kernel`
/// and dispatches its number of thread groups.
fn run(kernel: &Kernel, calls: &[(&Call<'_>, [u32; 3])]) -> Result<()> {
    let plans = calls
        .iter()
        .map(|(call, groups)| call.prepare_groups(*groups))
        .collect::<Result<Vec<_>>>()?;
    let dispatches: Vec<Dispatch<'_, '_>> = calls
        .iter()
        .zip(&plans)
        .map(|((call, groups), plan)| Dispatch {
            plan,
            given: call.given(),
            groups: *groups,
        })
        .collect();
    kernel.inner.dispatch(
        kernel.device.backend(),
        Subject::Kernel(&kernel.layout.name),
        &kernel.layout,
        &dispatches,
    )
}

/// What the backend records for one dispatch: `groups` thread groups with
/// `given`, which `plan` planned.
pub(crate) struct Dispatch<'r, 'a> {
    pub(crate) plan: &'r Plan,
    pub(crate) given: Given<'r, 'a>,
    pub(crate) groups: [u32; 3],
}

/// Runs `dispatches` of `kernel` for `subject`, in their order and in one
/// submission.
pub(crate) fn submit(
    subject: Subject<'_>,
    kernel: &Kernel,
    dispatches: &[Dispatch<'_, '_>],
) -> Result<()> {
    let device = kernel.device.backend();
    for dispatch in dispatches {
        check_workgroups(subject, dispatch.groups, device.max_workgroups())?;
    }
    kernel
        .inner
        .dispatch(device, subject, &kernel.layout, dispatches)
}

/// Records `argument` for `path`, in place of an earlier argument for the
/// same path, whichever setter gave it.
pub(crate) fn insert<N: PartialEq, T>(arguments: &mut Vec<(N, T)>, path: N, argument: T) {
    match arguments.iter_mut().find(|(given, _)| *given == path) {
        Some((_, slot)) => *slot = argument,
        None => arguments.push((path, argument)),
    }
}

/// Returns the argument that binds `buffer`, for a call or draw on `device`.
pub(crate) fn buffer_argument<'a, T: Element>(
    buffer: &'a Buffer<T>,
    device: &Device,
) -> CallArgument<'a> {
    Argument::Buffer(bound(buffer, device))
}

/// Returns the argument that binds the gradient of `tensor`, for a call on
/// `device`.
fn gradient_argument<'a>(tensor: &'a Tensor<f32>, device: &Device) -> CallArgument<'a> {
    let gradient = match tensor.gradient() {
        _ if !tensor.buffer().is_on(device) => Err("belongs to another device"),
        None => Err("has no gradient"),
        Some(gradient) if gradient.offset() != 0 || !gradient.strided().is_contiguous() => Err(
            "has a gradient that does not lie in its buffer in row-major order without gaps from the first element",
        ),
        Some(gradient) => Ok(bound(gradient.buffer(), device)),
    };
    Argument::Gradient(gradient)
}

/// Returns the facts of `buffer` that a check on `device` reads.
pub(crate) fn bound<'a, T: Element>(
    buffer: &'a Buffer<T>,
    device: &Device,
) -> Bound<&'a backend::Buffer> {
    Bound {
        handle: buffer.backend(),
        stride: T::STRIDE,
        element: T::element_type(),
        len: buffer.len(),
        size: buffer.size(),
        on_device: buffer.is_on(device),
        identity: buffer.identity(),
    }
}

/// Returns the argument that binds `texture`, for a call or draw on
/// `device`.
pub(crate) fn texture_argument<'a>(texture: &'a Texture, device: &Device) -> CallArgument<'a> {
    Argument::Texture(BoundTexture {
        handle: texture.backend(),
        facts: texture.facts(),
        on_device: texture.is_on(device),
    })
}

/// Returns the argument that binds `tlas`, for a call on `device`.
pub(crate) fn tlas_argument<'a>(tlas: &'a Tlas, device: &Device) -> CallArgument<'a> {
    Argument::Tlas(BoundTlas {
        handle: tlas.backend(),
        updates: tlas.updates().clone(),
        needs: tlas.needs().clone(),
        on_device: tlas.is_on(device),
    })
}

/// Returns the argument that binds `matrix`, for a call on `device`.
fn matrix_argument<'a>(matrix: &'a CooperativeVectorMatrix, device: &Device) -> CallArgument<'a> {
    Argument::CooperativeVectorMatrix(BoundMatrix {
        handle: matrix.backend(),
        layout: matrix.layout(),
        on_device: matrix.is_on(device),
        identity: matrix.identity(),
    })
}

/// Returns the argument that binds `sampler`, for a call or draw on
/// `device`.
pub(crate) fn sampler_argument<'a>(sampler: &'a Sampler, device: &Device) -> CallArgument<'a> {
    Argument::Sampler(BoundSampler {
        handle: sampler.backend(),
        facts: sampler.facts(),
        on_device: sampler.is_on(device),
    })
}

impl fmt::Debug for Call<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let paths: Vec<&str> = self.arguments.iter().map(|(path, _)| &**path).collect();
        f.debug_struct("Call")
            .field("kernel", &self.kernel.layout.name)
            .field("arguments", &paths)
            .finish_non_exhaustive()
    }
}

/// Returns the number of thread groups along each axis that cover
/// `elements` threads in groups of `group_size`, rounded up, or `None` when
/// a group size is zero.
///
/// The rounding cannot overflow, because the result never exceeds
/// `elements`.
pub(crate) fn workgroup_counts(elements: [u32; 3], group_size: [u32; 3]) -> Option<[u32; 3]> {
    let mut groups = [0; 3];
    for ((count, &elements), &size) in groups.iter_mut().zip(&elements).zip(&group_size) {
        let whole = elements.checked_div(size)?;
        *count = if elements.checked_rem(size)? == 0 {
            whole
        } else {
            whole.checked_add(1)?
        };
    }
    Some(groups)
}

/// Returns what is wrong when a device that binds at most `max_count` storage
/// buffers to one kernel gets `count` of them, or `None` when it binds them.
/// `user` names what needs them with its verb, and `counted` says after the
/// number which ones count, unless it is empty.
pub(crate) fn excess_storage_buffers(
    user: impl fmt::Display,
    count: usize,
    counted: &str,
    max_count: u32,
) -> Option<String> {
    let allowed = u32::try_from(count).is_ok_and(|count| count <= max_count);
    (!allowed).then(|| {
        format!("{user} {count} storage buffers{counted}, and the device allows {max_count}")
    })
}

/// Checks that a device that binds storage buffers of at most `max_size` bytes
/// can bind each buffer of `arguments` that `plan` binds.
fn check_storage_sizes<N: AsRef<str>, B, V, S, A, M>(
    subject: Subject<'_>,
    plan: &Plan,
    arguments: &Arguments<N, B, V, S, A, M>,
    max_size: u64,
) -> Result<()> {
    for entry in &plan.entries {
        let Source::Argument(index) = entry.source else {
            continue;
        };
        if let Some((path, Argument::Buffer(bound) | Argument::Gradient(Ok(bound)))) =
            arguments.get(index)
        {
            let place = format_args!("the parameter `{}`", path.as_ref());
            check_storage_size(subject, place, bound.size, max_size)?;
        }
    }
    Ok(())
}

/// Checks that a device that binds storage buffers of at most `max_size` bytes
/// can bind the buffer of `size` bytes for `place`, a part of `subject`.
pub(crate) fn check_storage_size(
    subject: Subject<'_>,
    place: impl fmt::Display,
    size: u64,
    max_size: u64,
) -> Result<()> {
    if size > max_size {
        return Err(subject.invalid(format!(
            "the buffer for {place} of {subject} has {size} bytes, and the device can bind at most {max_size} bytes"
        )));
    }
    Ok(())
}

/// Fails with [`ErrorKind::InvalidArgument`] when the number of thread
/// groups along an axis exceeds the device's limit along that axis in
/// `limits`.
pub(crate) fn check_workgroups(
    subject: Subject<'_>,
    groups: [u32; 3],
    limits: [u32; 3],
) -> Result<()> {
    for ((axis, count), limit) in ["x", "y", "z"].into_iter().zip(groups).zip(limits) {
        if count > limit {
            return Err(subject.invalid(format!(
                "the dispatch of {subject} needs {count} thread groups along the {axis} axis, and the device allows {limit}"
            )));
        }
    }
    Ok(())
}

/// What a check of arguments belongs to, which every error of the check
/// names: a kernel or a function by its name, a render pipeline by its two
/// entry points, or a ray tracing pipeline by the ray generation entry point of
/// a trace.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Subject<'s> {
    Kernel(&'s str),
    Function(&'s str),
    Pipeline { vertex: &'s str, fragment: &'s str },
    RayTracing(&'s str),
}

impl Subject<'_> {
    pub(crate) fn operation(self) -> &'static str {
        match self {
            Self::Kernel(_) => CALL,
            Self::Function(_) => CALL_FUNCTION,
            Self::Pipeline { .. } => DRAW,
            Self::RayTracing(_) => TRACE,
        }
    }

    /// Returns the noun of the request that gives the arguments.
    pub(crate) fn request(self) -> &'static str {
        match self {
            Self::Kernel(_) | Self::Function(_) => "call",
            Self::Pipeline { .. } => "draw",
            Self::RayTracing(_) => "trace",
        }
    }

    /// Returns the subject as the one that runs a shader, such as "a
    /// kernel".
    pub(crate) fn runner(self) -> &'static str {
        match self {
            Self::Kernel(_) => "a kernel",
            Self::Function(_) => "a function",
            Self::Pipeline { .. } => "a render pipeline",
            Self::RayTracing(_) => "a ray tracing pipeline",
        }
    }

    /// Returns an error of [`ErrorKind::InvalidArgument`] with `detail`.
    pub(crate) fn invalid(self, detail: String) -> Error {
        Error::new(ErrorKind::InvalidArgument, self.operation()).with_detail(detail)
    }
}

impl fmt::Display for Subject<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kernel(name) => write!(f, "the kernel `{name}`"),
            Self::Function(name) => write!(f, "the function `{name}`"),
            Self::Pipeline { vertex, fragment } => {
                write!(f, "the render pipeline of `{vertex}` and `{fragment}`")
            }
            Self::RayTracing(ray_generation) => {
                write!(f, "the ray tracing pipeline traced from `{ray_generation}`")
            }
        }
    }
}

/// The parameters of a kernel or a render pipeline that the checks of a call
/// or draw read: the bindings, in the order of the snapshot, each with its
/// usage, and the block of immediates, when there is one.
pub(crate) struct Parameters<'l, P> {
    pub(crate) subject: Subject<'l>,
    pub(crate) bindings: &'l [P],
    pub(crate) immediates: Option<&'l UniformBlock>,
    pub(crate) heap: Heap<'l>,
}

impl<P> Clone for Parameters<'_, P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P> Copy for Parameters<'_, P> {}

impl<'l> Parameters<'l, Binding> {
    /// Returns the parameters of the kernel of `layout`, which runs for
    /// `subject`.
    fn of_kernel(
        subject: Subject<'l>,
        layout: &'l KernelLayout,
        tables: &'l [Attached<'l>],
    ) -> Self {
        Self {
            subject,
            bindings: &layout.bindings,
            immediates: layout.immediates.as_ref(),
            heap: Heap {
                uses: layout.uses_heap,
                tables,
            },
        }
    }
}

/// Where a parameter path leads in the parameters.
#[derive(Clone, Copy)]
enum Target<'l> {
    /// The storage buffer at this index of the bindings, with the stride and
    /// the element type of its elements, and the element types that the
    /// handles in them lead to.
    Buffer(usize, u64, &'l ElementType, &'l [ElementType]),
    /// The texture at this index of the bindings, with its type.
    Texture(usize, TextureType),
    /// The sampler at this index of the bindings, and whether it compares.
    Sampler(usize, bool),
    /// The acceleration structure at this index of the bindings.
    Tlas(usize),
    /// The cooperative vector matrix at this index of the bindings, with the
    /// access of the shader to it.
    CooperativeVectorMatrix(usize, Access),
    /// A plain value of the uniform buffer at this index of the bindings, or of
    /// the immediates for `None`.
    Plain(Option<usize>, &'l PlainValue),
    /// A pointer of the uniform buffer at this index of the bindings, or of
    /// the immediates for `None`, and the size in bytes of one of its values.
    Pointer(Option<usize>, u64),
    /// A handle of the uniform buffer at this index of the bindings, or of the
    /// immediates for `None`.
    Handle(Option<usize>, &'l Handle),
}

impl Target<'_> {
    /// Returns the target of `argument`: for a value, a handle is a plain value
    /// when the code does not read the bindless heap.
    fn for_argument<B, V, S, A, M>(
        self,
        argument: &Argument<B, V, S, A, M>,
        heap: Heap<'_>,
    ) -> Self {
        match (self, argument) {
            (Self::Handle(binding, handle), Argument::Value(_)) if !heap.uses => {
                match &handle.numbers {
                    Numbers::Plain(plain) => Self::Plain(binding, plain),
                    Numbers::None | Numbers::Unsupported(_) => Self::Handle(binding, handle),
                }
            }
            (target, _) => target,
        }
    }
}

/// The state of the checks after each given argument passed: the bytes of
/// each binding, which are empty for a binding that is no uniform buffer, and
/// of the immediates, the argument that gives each binding, the paths of
/// the plain values, the pointers, and the handles that the arguments set,
/// and the addresses and the handles for them.
pub(crate) struct Checked<'p> {
    blocks: Vec<Vec<u8>>,
    immediates: Vec<u8>,
    given: Vec<Option<usize>>,
    set: HashSet<&'p str>,
    addresses: Vec<Address>,
    handles: Vec<Address>,
}

/// A use of a buffer that the work only reads.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Read<'p> {
    /// The read-only parameter at this path.
    Parameter(&'p str),
    /// The vertex buffer of the attribute at this path.
    Vertex(&'p str),
    /// The index buffer of a draw.
    Index,
}

/// Checks the arguments of a call against the layout snapshot of its kernel
/// and returns what the dispatch binds.
///
/// It runs [`check_arguments`] and then [`finish`].
pub(crate) fn plan<N: AsRef<str>, B, V, S, A, M>(
    subject: Subject<'_>,
    layout: &KernelLayout,
    arguments: &Arguments<N, B, V, S, A, M>,
    tables: &[Attached<'_>],
) -> Result<Plan> {
    let parameters = Parameters::of_kernel(subject, layout, tables);
    let checked = check_arguments(parameters, arguments)?;
    finish(parameters, arguments, checked, &[])
}

/// Returns the bytes of the uniform block of each of `bindings`, all 0, which
/// are none for a binding of another resource.
fn zeroed_blocks<P: AsRef<Binding>>(bindings: &[P]) -> Vec<Vec<u8>> {
    bindings
        .iter()
        .map(|binding| match &binding.as_ref().resource {
            Resource::UniformBuffer(block) => zeroed(block),
            Resource::StorageBuffer { .. }
            | Resource::Texture(_)
            | Resource::Sampler { .. }
            | Resource::AccelerationStructure
            | Resource::CooperativeVectorMatrix { .. } => Vec::new(),
        })
        .collect()
}

/// Checks the tables of the call and then each given argument, in the order
/// of the arguments.
///
/// It fails with [`ErrorKind::InvalidArgument`] on the first argument whose
/// path names no parameter, whose kind differs from that of its parameter,
/// whose value does not match, whose buffer, texture, sampler, acceleration
/// structure, or cooperative vector matrix belongs to another device, whose
/// acceleration structure is stale, whose cooperative vector matrix does not
/// have the layout that the access of its parameter needs, whose buffer is
/// empty, has another stride, or has elements of another scalar or vector
/// type, or whose texture or sampler does not suit its parameter.
/// An argument for a parameter that
/// is not used gets the same checks. A handle fails when its type is not that
/// of its parameter, or when no table of the call issued it.
pub(crate) fn check_arguments<'p, P: AsRef<Binding>, N: AsRef<str>, B, V, S, A, M>(
    parameters: Parameters<'_, P>,
    arguments: &'p Arguments<N, B, V, S, A, M>,
) -> Result<Checked<'p>> {
    let subject = parameters.subject;
    check_tables(subject, parameters.heap)?;
    let mut blocks = zeroed_blocks(parameters.bindings);
    let mut immediates = parameters.immediates.map_or_default(zeroed);
    let mut given: Vec<Option<usize>> = vec![None; parameters.bindings.len()];
    let mut set: HashSet<&str> = HashSet::new();
    let mut addresses = Vec::new();
    let mut handles = Vec::new();
    for (index, (path, argument)) in arguments.iter().enumerate() {
        let path = path.as_ref();
        let target = find(parameters, path).ok_or_else(|| unknown_path(parameters, path))?;
        let target = target.for_argument(argument, parameters.heap);
        let refuse = |expected| Err(mismatch(subject, path, expected, argument));
        let binding = match target {
            Target::Buffer(binding, stride, element, pointees) => {
                match argument {
                    Argument::Buffer(bound) => {
                        check_buffer(subject, path, stride, (element, pointees), bound)?;
                    }
                    Argument::Gradient(gradient) => {
                        let resource = &parameters.bindings[binding].as_ref().resource;
                        check_gradient(subject, path, resource, gradient.as_ref().err())?;
                    }
                    _ => return refuse("a buffer"),
                }
                Some(binding)
            }
            Target::Texture(binding, declared) => {
                let Argument::Texture(bound) = argument else {
                    return refuse("a texture");
                };
                check_on_device(subject, path, "texture", bound.on_device)?;
                check_bound_texture(subject, path, declared, &bound.facts)?;
                Some(binding)
            }
            Target::Sampler(binding, compares) => {
                let Argument::Sampler(bound) = argument else {
                    return refuse("a sampler");
                };
                check_on_device(subject, path, "sampler", bound.on_device)?;
                check_bound_sampler(subject, path, compares, bound.facts)?;
                Some(binding)
            }
            Target::Tlas(binding) => {
                let Argument::Tlas(bound) = argument else {
                    return refuse("an acceleration structure");
                };
                check_on_device(subject, path, "acceleration structure", bound.on_device)?;
                check_not_stale(subject, path, &bound.updates)?;
                Some(binding)
            }
            Target::CooperativeVectorMatrix(binding, access) => {
                let Argument::CooperativeVectorMatrix(bound) = argument else {
                    return refuse("a cooperative vector matrix");
                };
                check_matrix(subject, path, access, bound)?;
                Some(binding)
            }
            Target::Plain(binding, plain) => {
                let Argument::Value(value) = argument else {
                    return refuse("a plain value");
                };
                let block = match binding {
                    Some(binding) => &mut blocks[binding],
                    None => &mut immediates,
                };
                write(subject, path, value, plain, block)?;
                None
            }
            Target::Pointer(binding, pointee_size) => {
                check_address(subject, path, pointee_size, argument)?;
                addresses.push(Address {
                    binding,
                    argument: index,
                });
                None
            }
            Target::Handle(binding, handle) => {
                check_handle(subject, path, handle, argument, parameters.heap)?;
                handles.push(Address {
                    binding,
                    argument: index,
                });
                None
            }
        };
        if let Some(binding) = binding {
            given[binding] = Some(index);
        } else {
            set.insert(path);
        }
    }
    Ok(Checked {
        blocks,
        immediates,
        given,
        set,
        addresses,
        handles,
    })
}

/// Checks the argument `argument` for the pointer at `path`, whose pointee
/// has `pointee_size` bytes.
fn check_address<B, V, S, A, M>(
    subject: Subject<'_>,
    path: &str,
    pointee_size: u64,
    argument: &Argument<B, V, S, A, M>,
) -> Result<()> {
    let Argument::Address(bound) = argument else {
        return Err(mismatch(subject, path, "a pointer", argument));
    };
    check_on_device(subject, path, "buffer", bound.on_device)?;
    check_not_empty(subject, path, bound)?;
    check_holds_one_value(subject, path, bound, pointee_size)
}

/// Fails on the first parameter, in the order of the bindings and then the
/// immediates, that is used and that no argument gives, then on a buffer or a
/// mip level of a texture that the work both reads and writes, then on a
/// sampler that can sample none of the textures, and otherwise returns what the
/// work binds.
///
/// `reads` holds the buffers that the work reads outside its parameters,
/// each with its identity, which are the vertex buffers of the used
/// attributes and the index buffer of a draw.
pub(crate) fn finish<P: AsRef<Binding>, N: AsRef<str>, B, V, S, A, M>(
    parameters: Parameters<'_, P>,
    arguments: &Arguments<N, B, V, S, A, M>,
    checked: Checked<'_>,
    reads: &[(Read<'_>, usize)],
) -> Result<Plan> {
    let Checked {
        mut blocks,
        immediates,
        given,
        set,
        mut addresses,
        mut handles,
    } = checked;
    addresses.retain(|address| {
        address
            .binding
            .is_none_or(|binding| parameters.bindings[binding].as_ref().usage == Usage::Used)
    });
    require_arguments(parameters, &given, &set)?;
    handles.extend(unused_handles(parameters, arguments, &handles)?);
    require_handles(parameters, &set)?;
    check_shared_buffers(parameters, arguments, &given, reads)?;
    check_addressed_buffers(parameters, arguments, &given, &addresses)?;
    check_entries(parameters, arguments, &given, &addresses, reads)?;
    let (textures, samplers) = used_textures_and_samplers(parameters, arguments, &given);
    check_texture_entries(parameters.subject, parameters.heap, &textures)?;
    check_shared_levels(parameters.subject, &textures)?;
    check_pairs(parameters.subject, &textures, &samplers)?;
    let entries = parameters
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, binding)| binding.as_ref().usage == Usage::Used)
        .map(|(binding, _)| Entry {
            binding,
            source: match given[binding] {
                Some(argument) => Source::Argument(argument),
                None => Source::Uniform(mem::take(&mut blocks[binding])),
            },
        })
        .collect();
    Ok(Plan {
        entries,
        immediates,
        addresses,
        handles,
        uses_heap: parameters.heap.uses,
    })
}

/// Fails with [`ErrorKind::InvalidArgument`] on the first parameter, in the
/// order of the bindings and then the immediates, that is used and that no
/// argument gives, where `given` holds the argument of each binding and
/// `set` the paths of the plain values and the pointers that the arguments
/// set.
fn require_arguments<P: AsRef<Binding>>(
    parameters: Parameters<'_, P>,
    given: &[Option<usize>],
    set: &HashSet<&str>,
) -> Result<()> {
    let subject = parameters.subject;
    for (binding, given) in parameters.bindings.iter().zip(given) {
        let binding = binding.as_ref();
        if binding.usage == Usage::Unused {
            continue;
        }
        let what = match &binding.resource {
            Resource::StorageBuffer { .. } => "buffer",
            Resource::Texture(_) => "texture",
            Resource::Sampler { .. } => "sampler",
            Resource::AccelerationStructure => "acceleration structure",
            Resource::CooperativeVectorMatrix { .. } => "cooperative vector matrix",
            Resource::UniformBuffer(block) => {
                require_values(subject, block, set)?;
                continue;
            }
        };
        if given.is_none() {
            return Err(subject.invalid(format!(
                "no {what} is bound to the parameter `{}` of {subject}",
                binding.path
            )));
        }
    }
    if let Some(block) = parameters.immediates {
        require_values(subject, block, set)?;
    }
    Ok(())
}

/// Fails with [`ErrorKind::InvalidArgument`] when one buffer or cooperative
/// vector matrix is bound to a used read-write parameter and also to a used
/// read-only parameter or given in `reads`, naming both, where `given` holds
/// the argument of each binding.
///
/// The work would read a buffer through one binding while it writes it
/// through another, which a graphics library either rejects or lets race,
/// so the check runs before any backend sees the work. Two read-only uses
/// of one buffer stay valid, and a parameter that the work does not use
/// binds nothing, so its buffer is not compared.
fn check_shared_buffers<P: AsRef<Binding>, N, B, V, S, A, M>(
    parameters: Parameters<'_, P>,
    arguments: &Arguments<N, B, V, S, A, M>,
    given: &[Option<usize>],
    reads: &[(Read<'_>, usize)],
) -> Result<()> {
    let bound = |access: Access| {
        parameters
            .bindings
            .iter()
            .zip(given)
            .filter_map(move |(binding, given)| {
                let binding = binding.as_ref();
                if binding.usage != Usage::Used {
                    return None;
                }
                let (Resource::StorageBuffer { access: of, .. }
                | Resource::CooperativeVectorMatrix { access: of }) = &binding.resource
                else {
                    return None;
                };
                let identity = arguments.get((*given)?)?.1.identity()?;
                (*of == access).then_some((binding, identity))
            })
    };
    let written = |identity: usize| {
        bound(Access::ReadWrite)
            .find(|(_, other)| *other == identity)
            .map(|(binding, _)| binding)
    };
    let subject = parameters.subject;
    let request = subject.request();
    let read_only = bound(Access::ReadOnly)
        .map(|(binding, identity)| (Read::Parameter(&binding.path), identity));
    for (read, identity) in read_only.chain(reads.iter().copied()) {
        let Some(read_write) = written(identity) else {
            continue;
        };
        let use_of = match read {
            Read::Parameter(path) => format!("is bound to the read-only parameter `{path}` and to"),
            Read::Vertex(path) => {
                format!("is the vertex buffer of the attribute `{path}` and is bound to")
            }
            Read::Index => "is the index buffer and is bound to".to_owned(),
        };
        let (one, several) = if matches!(
            read_write.resource,
            Resource::CooperativeVectorMatrix { .. }
        ) {
            ("cooperative vector matrix", "matrices")
        } else {
            ("buffer", "buffers")
        };
        return Err(subject.invalid(format!(
            "one {one} {use_of} the read-write parameter `{}` of {subject}, and a {one} cannot be both read only and written in one {request}, so bind separate {several}",
            read_write.path
        )));
    }
    Ok(())
}

/// Fails with [`ErrorKind::InvalidArgument`] when a buffer whose address one
/// of `addresses` gives is also bound to a used parameter, naming both, where
/// `given` holds the argument of each binding. A backend tracks the uses of a
/// bound buffer, and would not see the one through the address.
fn check_addressed_buffers<P: AsRef<Binding>, N: AsRef<str>, B, V, S, A, M>(
    parameters: Parameters<'_, P>,
    arguments: &Arguments<N, B, V, S, A, M>,
    given: &[Option<usize>],
    addresses: &[Address],
) -> Result<()> {
    let subject = parameters.subject;
    for address in addresses {
        let Some((pointer, Argument::Address(target))) = arguments.get(address.argument) else {
            continue;
        };
        let bound = parameters
            .bindings
            .iter()
            .zip(given)
            .find(|(binding, given)| {
                binding.as_ref().usage == Usage::Used
                    && given
                        .and_then(|argument| arguments.get(argument)?.1.identity())
                        .is_some_and(|identity| identity == target.identity)
            });
        if let Some((binding, _)) = bound {
            return Err(subject.invalid(format!(
                "one buffer gives its address to the pointer `{}` and is bound to the parameter `{}` of {subject}, so use separate buffers or two pointers",
                pointer.as_ref(),
                binding.as_ref().path
            )));
        }
    }
    Ok(())
}

/// Returns the textures and the samplers of the used parameters, where `given`
/// holds the argument of each binding.
fn used_textures_and_samplers<'l, P: AsRef<Binding>, N, B, V, S, A, M>(
    parameters: Parameters<'l, P>,
    arguments: &Arguments<N, B, V, S, A, M>,
    given: &[Option<usize>],
) -> (Vec<UsedTexture<'l>>, Vec<(&'l str, SamplerFacts)>) {
    let mut textures = Vec::new();
    let mut samplers = Vec::new();
    for (binding, given) in parameters.bindings.iter().map(AsRef::as_ref).zip(given) {
        if binding.usage != Usage::Used {
            continue;
        }
        let argument = given.and_then(|index| arguments.get(index));
        match (&binding.resource, argument) {
            (Resource::Texture(ty), Some((_, Argument::Texture(bound)))) => {
                textures.push((binding.path.as_str(), ty.access, bound.facts));
            }
            (Resource::Sampler { .. }, Some((_, Argument::Sampler(bound)))) => {
                samplers.push((binding.path.as_str(), bound.facts));
            }
            _ => {}
        }
    }
    (textures, samplers)
}

/// Returns the parameter at `path`. Of several with that path, it takes one
/// that is used: a global parameter that an entry point does not use can share
/// the path of a parameter of the entry point, and so can a parameter of the
/// other entry point of a render pipeline. The immediates count as used.
fn find<'l, P: AsRef<Binding>>(parameters: Parameters<'l, P>, path: &str) -> Option<Target<'l>> {
    let bound = |usage| {
        parameters
            .bindings
            .iter()
            .map(AsRef::as_ref)
            .enumerate()
            .filter(move |(_, binding)| binding.usage == usage)
            .find_map(|(index, binding)| find_in_binding(index, binding, path))
    };
    bound(Usage::Used)
        .or_else(|| find_in_immediates(parameters.immediates?, path))
        .or_else(|| bound(Usage::Unused))
}

fn find_in_binding<'l>(index: usize, binding: &'l Binding, path: &str) -> Option<Target<'l>> {
    let target = match &binding.resource {
        Resource::UniformBuffer(block) => {
            let value = block.values.iter().find(|plain| plain.path == path);
            let pointer = block.pointers.iter().find(|pointer| pointer.path == path);
            let handle = block.handles.iter().find(|handle| handle.path == path);
            return value
                .map(|plain| Target::Plain(Some(index), plain))
                .or_else(|| {
                    pointer.map(|pointer| Target::Pointer(Some(index), pointer.pointee_size))
                })
                .or_else(|| handle.map(|handle| Target::Handle(Some(index), handle)));
        }
        Resource::StorageBuffer {
            stride,
            element,
            pointees,
            ..
        } => Target::Buffer(index, *stride, element, pointees),
        Resource::Texture(ty) => Target::Texture(index, *ty),
        Resource::Sampler { compares } => Target::Sampler(index, *compares),
        Resource::AccelerationStructure => Target::Tlas(index),
        Resource::CooperativeVectorMatrix { access } => {
            Target::CooperativeVectorMatrix(index, *access)
        }
    };
    (binding.path == path).then_some(target)
}

fn find_in_immediates<'l>(immediates: &'l UniformBlock, path: &str) -> Option<Target<'l>> {
    let pointer = immediates
        .pointers
        .iter()
        .find(|pointer| pointer.path == path);
    let handle = immediates.handles.iter().find(|handle| handle.path == path);
    let value = immediates.values.iter().find(|plain| plain.path == path);
    pointer
        .map(|pointer| Target::Pointer(None, pointer.pointee_size))
        .or_else(|| handle.map(|handle| Target::Handle(None, handle)))
        .or_else(|| value.map(|plain| Target::Plain(None, plain)))
}

/// Returns the paths of all parameters that an argument can name, in the order
/// of the bindings, with those of the immediates at the end.
fn known_paths<P: AsRef<Binding>>(parameters: Parameters<'_, P>) -> Vec<&str> {
    parameters
        .bindings
        .iter()
        .flat_map(|binding| binding.as_ref().settable_paths())
        .chain(
            parameters
                .immediates
                .into_iter()
                .flat_map(UniformBlock::paths),
        )
        .collect()
}

/// Returns the error for an argument at `path`, at which there is no
/// parameter that an argument can set. It names what the caller can set
/// instead.
fn unknown_path<P: AsRef<Binding>>(parameters: Parameters<'_, P>, path: &str) -> Error {
    let subject = parameters.subject;
    let known = known_paths(parameters);
    let inside = |opening| {
        known
            .iter()
            .find(|known| {
                known
                    .strip_prefix(path)
                    .is_some_and(|rest| rest.starts_with(opening))
            })
            .copied()
    };
    let detail = if let Some(field) = inside('.') {
        format!("`{path}` of {subject} is a structure, so set its fields, such as `{field}`")
    } else if let Some(element) = inside('[') {
        format!("`{path}` of {subject} is an array, so set its elements, such as `{element}`")
    } else if known.is_empty() {
        format!("{subject} has no parameter at the path `{path}`, because it has no parameters")
    } else {
        format!(
            "{subject} has no parameter at the path `{path}`, and its parameters are `{}`",
            known.join("`, `")
        )
    };
    subject.invalid(detail)
}

/// Checks that the buffer `bound`, whose address the pointer at `path` takes,
/// holds at least one value of the pointer, which has `pointee_size` bytes.
fn check_holds_one_value<B>(
    subject: Subject<'_>,
    path: &str,
    bound: &Bound<B>,
    pointee_size: u64,
) -> Result<()> {
    if bound.size < pointee_size {
        return Err(subject.invalid(format!(
            "the buffer for the pointer `{path}` of {subject} has {} bytes, less than the {pointee_size} bytes of one value of the pointer",
            bound.size
        )));
    }
    Ok(())
}

fn check_not_empty<B>(subject: Subject<'_>, path: &str, bound: &Bound<B>) -> Result<()> {
    if bound.len == 0 {
        return Err(subject.invalid(format!(
            "the buffer bound to the parameter `{path}` of {subject} is empty"
        )));
    }
    Ok(())
}

fn check_buffer<B>(
    subject: Subject<'_>,
    path: &str,
    stride: u64,
    (element, pointees): (&ElementType, &[ElementType]),
    bound: &Bound<B>,
) -> Result<()> {
    check_on_device(subject, path, "buffer", bound.on_device)?;
    check_not_empty(subject, path, bound)?;
    if !u64::try_from(bound.stride).is_ok_and(|given| given == stride) {
        return Err(subject.invalid(format!(
            "the parameter `{path}` of {subject} has elements of {stride} bytes, and the bound buffer has elements of {} bytes",
            bound.stride
        )));
    }
    if let Some(name) = marshal::element_mismatch(&bound.element, element, pointees) {
        return Err(subject.invalid(format!(
            "the parameter `{path}` of {subject} has elements of the Slang type `{name}`, and the bound buffer has elements of the Rust type `{}`",
            marshal::rust_type_name(&bound.element)
        )));
    }
    let difference = match &bound.element {
        BufferElementType::Plain(_) | BufferElementType::Handle(_) => None,
        BufferElementType::Structure { name, fields } => {
            marshal::field_mismatch(name, fields, element, pointees)
        }
        BufferElementType::Arguments { name, scalars } => {
            marshal::arguments_mismatch(name, scalars, element)
        }
    };
    if let Some(difference) = difference {
        return Err(subject.invalid(format!("the parameter `{path}` of {subject} {difference}")));
    }
    Ok(())
}

/// Checks that the gradient of a tensor fits the buffer parameter `resource`,
/// where `refusal` says why no call can bind it.
fn check_gradient(
    subject: Subject<'_>,
    path: &str,
    resource: &Resource,
    refusal: Option<&&str>,
) -> Result<()> {
    let accumulates = matches!(
        resource,
        Resource::StorageBuffer {
            access: Access::ReadWrite,
            element: ElementType::Plain {
                scalar: Scalar::Uint32,
                components: 1,
            },
            ..
        }
    );
    if !accumulates {
        return Err(subject.invalid(format!(
            "the parameter `{path}` of {subject} is not an `RWStructuredBuffer<uint>`, which the gradient of a tensor needs"
        )));
    }
    match refusal {
        Some(reason) => Err(subject.invalid(format!(
            "the tensor whose gradient is bound to the parameter `{path}` of {subject} {reason}"
        ))),
        None => Ok(()),
    }
}

fn check_matrix<M>(
    subject: Subject<'_>,
    path: &str,
    access: Access,
    bound: &BoundMatrix<M>,
) -> Result<()> {
    check_on_device(subject, path, "cooperative vector matrix", bound.on_device)?;
    if access == Access::ReadWrite && bound.layout != CooperativeVectorMatrixLayout::Training {
        return Err(subject.invalid(format!(
            "the cooperative vector matrix bound to the parameter `{path}` of {subject} has the layout {:?}, and {} accumulates into the layout Training only",
            bound.layout,
            subject.runner()
        )));
    }
    Ok(())
}

fn check_on_device(subject: Subject<'_>, path: &str, what: &str, on_device: bool) -> Result<()> {
    if on_device {
        return Ok(());
    }
    Err(subject.invalid(format!(
        "the {what} bound to the parameter `{path}` of {subject} belongs to another device"
    )))
}

fn check_not_stale(subject: Subject<'_>, path: &str, updates: &ReadUpdates) -> Result<()> {
    if !updates.is_stale() {
        return Ok(());
    }
    Err(subject.invalid(format!(
        "the acceleration structure bound to the parameter `{path}` of {subject} is stale, because a bottom-level structure that its instances name was updated after its last build or update, so update it with `Tlas::update` or build it again before the dispatch"
    )))
}

/// Returns the error of an argument whose kind differs from that of its
/// parameter, which is `parameter`, such as "a buffer".
pub(crate) fn mismatch<B, V, S, A, M>(
    subject: Subject<'_>,
    path: &str,
    parameter: &str,
    argument: &Argument<B, V, S, A, M>,
) -> Error {
    let given = match argument {
        Argument::Value(_) => "sets a value for it",
        Argument::Buffer(_) => "binds a buffer to it",
        Argument::Gradient(_) => "binds the gradient of a tensor to it",
        Argument::Texture(_) => "binds a texture to it",
        Argument::Sampler(_) => "binds a sampler to it",
        Argument::Tlas(_) => "binds an acceleration structure to it",
        Argument::Address(_) => "gives the address of a buffer for it",
        Argument::CooperativeVectorMatrix(_) => "binds a cooperative vector matrix to it",
        Argument::Handle(_) => "gives a descriptor handle for it",
    };
    subject.invalid(format!(
        "the parameter `{path}` of {subject} is {parameter}, and the {} {given}",
        subject.request()
    ))
}

fn require_values(subject: Subject<'_>, block: &UniformBlock, set: &HashSet<&str>) -> Result<()> {
    let mut paths = block
        .values
        .iter()
        .map(|plain| plain.path.as_str())
        .chain(block.pointers.iter().map(|pointer| pointer.path.as_str()));
    match paths.find(|path| !set.contains(path)) {
        Some(path) => {
            Err(subject.invalid(format!("the parameter `{path}` of {subject} is not set")))
        }
        None => Ok(()),
    }
}

fn write(
    subject: Subject<'_>,
    path: &str,
    value: &Marshalled,
    plain: &PlainValue,
    block: &mut [u8],
) -> Result<()> {
    marshal::write(path, value, plain, block).map_err(|error| {
        Error::new(error.kind(), subject.operation())
            .with_detail(format!(
                "{subject} cannot take the value of the parameter `{path}`"
            ))
            .with_source(error)
    })
}

/// Returns a zeroed block of the reflected size of `block`, or an empty one
/// when the size does not fit in memory, which no reflected layout reaches.
fn zeroed(block: &UniformBlock) -> Vec<u8> {
    vec![0; usize::try_from(block.size).unwrap_or(0)]
}

#[cfg(test)]
mod tests;
