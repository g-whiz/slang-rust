use std::borrow::Cow;
use std::fmt;
use std::iter;
use std::marker::PhantomData;

use super::generate::{self, COUNT, Form, Key, Parts, ROW, Slot, generate};
use super::shape::{CallShape, Grid, Participant};
use super::{Direction, Function, Mode, Parameter, Signature};
use crate::backend;
use crate::buffer::{self, Buffer};
use crate::call::{self, Argument, Bound, CallArgument, NEW_BUFFER, Plan, Subject, mismatch};
use crate::device::Device;
use crate::error::{Error, ErrorKind, Result};
use crate::kernel::Kernel;
use crate::layout::{Access, Binding, Resource, Scalar, Usage};
use crate::marshal::{
    self, Element, Marshalled, TensorElement, Value, ValueType, marshal, scalar_type,
};
use crate::sampler::Sampler;
use crate::tensor::{Strided, Tensor};
use crate::texture::Texture;

/// One run of a [`Function`] on the GPU, as the arguments of its parameters.
///
/// A call runs inside a kernel, the program that the GPU runs, which this
/// crate generates around the function.
///
/// Create one with [`Function::call`], and set every parameter by its name:
///
/// - [`FunctionCall::set`] sets a plain value for an `in` parameter.
/// - [`FunctionCall::tensor`] gives a [`Tensor`] to a parameter. An `in`
///   parameter reads it, an `out` parameter writes it, and an `inout`
///   parameter reads and then writes it.
///
/// The last dimensions of a tensor are exactly those of the type of its
/// parameter:
///
/// | Slang type | Last dimensions |
/// | --- | --- |
/// | `float`, `int`, `uint` | `[]` |
/// | A vector of `N` components, such as `float3` | `[N]` |
/// | A matrix of `R` rows and `C` columns, such as `float2x3` | `[R, C]` |
/// | An array of the length `N` | `[N]`, then the shape of its element |
///
/// The dimensions before them are the leading dimensions of the tensor. They
/// give the shape of the call, and the function runs once for each element of
/// that shape. A tensor of the shape `[5, 3]` for a `float3` parameter
/// therefore makes a call of the shape `[5]`, which runs the function five
/// times. A call whose tensors have no leading dimension runs it once.
///
/// The leading dimensions of several tensors combine by broadcasting:
///
/// - The last leading dimension of each tensor is the last dimension of the
///   call, the one before it is the one before, and so on. The call has as
///   many dimensions as the tensor with the most leading ones, at most 8.
///   [`FunctionCall::map`] states other dimensions for one tensor.
/// - Along one dimension of the call, all sizes other than 1 are equal. A
///   tensor of size 1, or without the dimension, is stretched: every element
///   of the call along the dimension reads the same element of it. A plain
///   value reaches every element.
/// - A tensor that the call writes, for an `out` or `inout` parameter or for
///   the result, is never stretched.
///
/// This table shows the shape of a call of a function with two parameters:
///
/// | Types | First tensor | Second tensor | Call |
/// | --- | --- | --- | --- |
/// | `float`, `float` | `[4]` | `[4]` | `[4]` |
/// | `float`, `float` | `[3, 1]` | `[4]` | `[3, 4]` |
/// | `float`, `float3` | `[5]` | `[5, 3]` | `[5]` |
/// | `float`, `float3` | `[5]` | `[3]` | `[5]` |
/// | `float`, `float` | `[3]` | `[4]` | An error |
///
/// The result has the shape of the call, then the dimensions of the return
/// type. The order in which the elements of a call run is not defined.
///
/// A `bool` parameter is always an `in` parameter and takes a plain value
/// only.
///
/// A function can read and write the global parameters of its module, such as
/// a `StructuredBuffer`. [`FunctionCall::set`], [`FunctionCall::bind`],
/// [`FunctionCall::texture`], and [`FunctionCall::sampler`] also take the
/// parameter path of a global parameter and set it as a
/// [`Call`](crate::Call) of a kernel does.
///
/// [`FunctionCall::run`] and [`FunctionCall::evaluate`] check every argument
/// before any work reaches the GPU, and then run the function.
/// [`FunctionCall::backward`] does the same with the derivative of the
/// function. The first call of a function compiles its kernel, and the
/// [`Module`] keeps it. A later call compiles another one only when it differs
/// from every earlier one in one of these points:
///
/// - Which parameters have a tensor, and which a plain value.
/// - The number of leading dimensions of a tensor, or the dimensions of the
///   call that they are.
/// - The number of dimensions of the call.
/// - Whether the call keeps the return value.
/// - Whether it runs the function or its derivative, and in the second case
///   which tensors have a gradient, and whether it has a cotangent.
///
/// Sizes and values do not matter, so a loop over data of changing length
/// compiles once.
///
/// Every setter always succeeds, and a later use of the same setter for the
/// same name replaces the earlier one. A call keeps its arguments, so it can
/// run the function again with the same arguments. It borrows its function,
/// the names, the tensors, the buffers, the textures, and the samplers.
///
/// A call is neither [`Send`] nor [`Sync`], because the function that it
/// borrows stays on the thread that created its [`Device`]. This program
/// does not compile, because a call is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::FunctionCall<'static>>();
/// ```
///
/// This program does not compile either, because a call is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::FunctionCall<'static>>();
/// ```
///
/// # Examples
///
/// This example calls a function that updates one tensor in place and
/// writes another. It needs a GPU driver or a software driver at run time,
/// so it is compiled but not run:
///
/// ```no_run
/// use slango::{Device, DeviceOptions, Tensor};
///
/// let device = Device::new(&DeviceOptions::default())?;
/// let module = device.load_module_from_source(
///     "motion",
///     r"
///         void move(inout float3 position, float3 velocity, float time, out float distance)
///         {
///             position += time * velocity;
///             distance = length(position);
///         }
///     ",
/// )?;
/// let position = Tensor::from_slice(&device, &[3], &[1.0_f32, 0.0, 0.0])?;
/// let distance = Tensor::<f32>::zeroed(&device, &[])?;
/// module
///     .function("move")?
///     .call()
///     .tensor("position", &position)
///     .set("velocity", [1.0_f32, 0.0, 0.0])
///     .set("time", 2.0_f32)
///     .tensor("distance", &distance)
///     .run()?;
/// assert_eq!(position.read()?, [3.0, 0.0, 0.0]);
/// assert_eq!(distance.read()?, [3.0]);
/// # Ok::<(), slango::Error>(())
/// ```
///
/// [`Module`]: crate::Module
pub struct FunctionCall<'a> {
    function: &'a Function,
    given: Vec<Given<'a, &'a backend::Buffer, CallArgument<'a>>>,
    maps: Vec<Map<'a>>,
    result: Option<View<&'a backend::Buffer>>,
    cotangent: Option<View<&'a backend::Buffer>>,
    thread_bound: PhantomData<*const ()>,
}

/// An argument of a call, with the name that the setter got. `B` is the
/// handle of a buffer and `G` an [`Argument`].
#[derive(Debug)]
struct Given<'a, B, G> {
    name: &'a str,
    argument: Setting<B, G>,
}

/// The dimensions of the call that the leading dimensions of the tensor for
/// the parameter `name` are.
#[derive(Debug)]
struct Map<'a> {
    name: &'a str,
    dims: Vec<usize>,
}

#[derive(Debug)]
enum Setting<B, G> {
    /// What a call of a kernel takes as well.
    Shared(G),
    Tensor(View<B>),
}

impl<B, C, V, S, A, M> Setting<B, Argument<C, V, S, A, M>> {
    fn setter(&self) -> Setter {
        match self {
            Self::Tensor(_) => Setter::Tensor,
            Self::Shared(Argument::Value(_)) => Setter::Set,
            Self::Shared(Argument::Buffer(_)) => Setter::Bind,
            Self::Shared(Argument::Gradient(_)) => Setter::Gradient,
            Self::Shared(Argument::Texture(_)) => Setter::Texture,
            Self::Shared(Argument::Sampler(_)) => Setter::Sampler,
            Self::Shared(Argument::Tlas(_)) => Setter::Tlas,
            Self::Shared(Argument::Address(_)) => Setter::Address,
            Self::Shared(Argument::CooperativeMatrix(_)) => Setter::CooperativeMatrix,
        }
    }
}

/// The method that gives an argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setter {
    Set,
    Tensor,
    Bind,
    Gradient,
    Texture,
    Sampler,
    Tlas,
    Address,
    CooperativeMatrix,
}

impl fmt::Display for Setter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Set => "set",
            Self::Tensor => "tensor",
            Self::Bind => "bind",
            Self::Gradient => "gradient",
            Self::Texture => "texture",
            Self::Sampler => "sampler",
            Self::Tlas => "tlas",
            Self::Address => "address",
            Self::CooperativeMatrix => "cooperative_matrix",
        })
    }
}

/// A tensor of a call.
#[derive(Clone, Debug)]
struct View<B> {
    bound: Bound<B>,
    strided: Strided,
    gradient: Option<Box<Self>>,
}

impl<B> View<B> {
    /// Returns the tensor without the handle of its buffer and without its
    /// gradient, for a check of a tensor for the return value.
    fn facts(&self) -> View<()> {
        View {
            bound: self.bound.facts(),
            strided: self.strided.clone(),
            gradient: None,
        }
    }
}

/// The shape of a call that passed the checks of its arguments.
#[derive(Debug)]
struct Shaped {
    mode: Mode,
    /// The size of each dimension.
    sizes: Vec<usize>,
    /// The form of the argument of each parameter.
    forms: Vec<Form>,
    grid: Grid,
}

/// A call that passed every check, without the buffer for its return value.
struct Prepared<'a> {
    kernel: Kernel,
    groups: [u32; 3],
    /// What the buffer for the return value holds.
    returned: Slot,
    /// What the dispatch binds, where the buffer for the return value follows
    /// `arguments`.
    plan: Plan,
    arguments: Vec<(Cow<'a, str>, CallArgument<'a>)>,
}

/// The argument of one parameter of the function.
#[derive(Debug)]
enum ParameterArgument<'g, B> {
    /// No argument, which only an `out` parameter in a derivative can have.
    Absent,
    Value(&'g Marshalled),
    Tensor {
        tensor: &'g View<B>,
        map: Option<&'g [usize]>,
    },
}

impl Function {
    /// Starts a call of the function, which sets its arguments by name and
    /// then runs it.
    ///
    /// # Examples
    ///
    /// This example computes one energy on the GPU. It needs a GPU driver or
    /// a software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "energy",
    ///     "float energy(float3 v, float weight) { return weight * dot(v, v); }",
    /// )?;
    /// let v = Tensor::from_slice(&device, &[3], &[1.0_f32, 2.0, 3.0])?;
    /// let energy = module
    ///     .function("energy")?
    ///     .call()
    ///     .tensor("v", &v)
    ///     .set("weight", 0.5_f32)
    ///     .evaluate::<f32>()?;
    /// assert_eq!(energy.read()?, [7.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn call(&self) -> FunctionCall<'_> {
        FunctionCall {
            function: self,
            given: Vec::new(),
            maps: Vec::new(),
            result: None,
            cotangent: None,
            thread_bound: PhantomData,
        }
    }
}

impl<'a> FunctionCall<'a> {
    /// Sets the `in` parameter `name`, or the plain value at the parameter
    /// path `name` of a global parameter, to `value`.
    ///
    /// [`Value`] lists the Rust types that stand for the plain values of
    /// Slang, such as `[f32; 3]` for a `float3`.
    ///
    /// # Examples
    ///
    /// See the example of [`Function::call`].
    pub fn set(&mut self, name: &'a str, value: impl Value) -> &mut Self {
        self.give(name, Setting::Shared(Argument::Value(marshal(&value))))
    }

    /// Gives `tensor` to the parameter `name`, which reads it, writes it, or
    /// both.
    ///
    /// The elements of the tensor have the scalar type of the parameter, and
    /// its last dimensions are those that the table of [`FunctionCall`] lists
    /// for the type of the parameter. The dimensions before them take part in
    /// the shape of the call.
    ///
    /// # Examples
    ///
    /// See the example of [`FunctionCall`].
    pub fn tensor<T: TensorElement>(&mut self, name: &'a str, tensor: &'a Tensor<T>) -> &mut Self {
        let view = view(tensor, self.device());
        self.give(name, Setting::Tensor(view))
    }

    /// Makes the leading dimension at the position `i` of the tensor for the
    /// parameter `name` the dimension `dims[i]` of the call, where the first
    /// dimension of the call is 0.
    ///
    /// The leading dimensions are those before the dimensions of the type of
    /// the parameter. Without this method, the last one of them is the last
    /// dimension of the call. A later use for the same name replaces the
    /// earlier one, and the tensor can be given before or after it.
    ///
    /// # Examples
    ///
    /// This example adds a weight for each row to a matrix, and multiplies
    /// each number of one list by each of another. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "arithmetic",
    ///     "float add(float x, float y) { return x + y; }\nfloat mul(float x, float y) { return x * y; }",
    /// )?;
    /// let matrix = Tensor::from_slice(&device, &[2, 3], &[1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0])?;
    /// let rows = Tensor::from_slice(&device, &[2], &[10.0_f32, 20.0])?;
    /// let columns = Tensor::from_slice(&device, &[3], &[1.0_f32, 2.0, 3.0])?;
    ///
    /// let add = module.function("add")?;
    /// let sums =
    ///     add.call().tensor("x", &matrix).tensor("y", &rows).map("y", &[0]).evaluate::<f32>()?;
    /// assert_eq!(sums.read()?, [11.0, 12.0, 13.0, 24.0, 25.0, 26.0]);
    ///
    /// let mul = module.function("mul")?;
    /// let products = mul
    ///     .call()
    ///     .tensor("x", &rows)
    ///     .map("x", &[0])
    ///     .tensor("y", &columns)
    ///     .map("y", &[1])
    ///     .evaluate::<f32>()?;
    /// assert_eq!(products.shape(), [2, 3]);
    /// assert_eq!(products.read()?, [10.0, 20.0, 30.0, 20.0, 40.0, 60.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    pub fn map(&mut self, name: &'a str, dims: &[usize]) -> &mut Self {
        let map = Map {
            name,
            dims: dims.to_vec(),
        };
        match self.maps.iter_mut().find(|earlier| earlier.name == name) {
            Some(earlier) => *earlier = map,
            None => self.maps.push(map),
        }
        self
    }

    /// Makes [`FunctionCall::run`] write the return value of the function
    /// into `tensor`, in place of the tensor of an earlier use.
    ///
    /// The shape of the tensor is the shape of the call, then the dimensions
    /// of the return type. First dimensions of size 1 may be missing. The
    /// tensor does not take part in the shape of the call.
    ///
    /// # Examples
    ///
    /// This example runs a function twice and keeps both results in one
    /// tensor, the second in place of the first. It needs a GPU driver or a
    /// software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module =
    ///     device.load_module_from_source("twice", "float2 twice(float2 x) { return 2.0 * x; }")?;
    /// let twice = module.function("twice")?;
    /// let doubled = Tensor::<f32>::zeroed(&device, &[2])?;
    /// twice.call().set("x", [1.0_f32, 2.0]).result(&doubled).run()?;
    /// assert_eq!(doubled.read()?, [2.0, 4.0]);
    /// twice.call().set("x", [3.0_f32, 4.0]).result(&doubled).run()?;
    /// assert_eq!(doubled.read()?, [6.0, 8.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    pub fn result<T: TensorElement>(&mut self, tensor: &'a Tensor<T>) -> &mut Self {
        self.result = Some(view(tensor, self.device()));
        self
    }

    /// Makes [`FunctionCall::backward`] take `tensor` as the cotangent of the
    /// return value, in place of the tensor of an earlier use.
    ///
    /// The cotangent holds the factor by which `backward` multiplies the
    /// derivative of each number that the function returns. A cotangent of
    /// ones gives the derivative of the sum of these numbers.
    ///
    /// The shape of the tensor is the shape of the call, then the dimensions
    /// of the return type, which are always all there. Of the dimensions of
    /// the call, first ones may be missing, and each other one may have the
    /// size 1 instead, along which every element of the call reads the same
    /// cotangent. The tensor does not take part in the shape of the call. For
    /// a function that returns a `float`, a tensor of the empty shape that
    /// holds 1 therefore fits every call.
    ///
    /// # Examples
    ///
    /// See the example of [`FunctionCall::backward`].
    pub fn cotangent(&mut self, tensor: &'a Tensor<f32>) -> &mut Self {
        self.cotangent = Some(view(tensor, self.device()));
        self
    }

    /// Binds a buffer to the `StructuredBuffer` or `RWStructuredBuffer` at
    /// the parameter path `path` of a global parameter of the module.
    ///
    /// # Examples
    ///
    /// This example calls a function that looks a number up in a global
    /// buffer. It needs a GPU driver or a software driver at run time, so it
    /// is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "table",
    ///     "StructuredBuffer<float> table;\nfloat entry(uint at) { return table[at]; }",
    /// )?;
    /// let table = Buffer::from_slice(&device, &[10.0_f32, 20.0, 30.0])?;
    /// let entry =
    ///     module.function("entry")?.call().set("at", 2_u32).bind("table", &table).evaluate::<f32>()?;
    /// assert_eq!(entry.read()?, [30.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    pub fn bind<T: Element>(&mut self, path: &'a str, buffer: &'a Buffer<T>) -> &mut Self {
        let argument = call::buffer_argument(buffer, self.device());
        self.give(path, Setting::Shared(argument))
    }

    /// Binds a texture to the `Texture2D` at the parameter path `path` of a
    /// global parameter of the module.
    ///
    /// # Examples
    ///
    /// This example calls a function that samples a global texture through a
    /// global sampler. It needs a GPU driver or a software driver at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Sampler, SamplerOptions, Texture};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "look",
    ///     r"
    ///         Texture2D<float4> image;
    ///         SamplerState nearest;
    ///         float4 look(float2 uv) { return image.SampleLevel(nearest, uv, 0); }
    ///     ",
    /// )?;
    /// let image = Texture::from_pixels(&device, [2, 1], &[[0, 0, 0, 255], [255, 0, 0, 255]])?;
    /// let nearest = Sampler::new(&device, &SamplerOptions::default())?;
    /// let colour = module
    ///     .function("look")?
    ///     .call()
    ///     .set("uv", [0.75_f32, 0.5])
    ///     .texture("image", &image)
    ///     .sampler("nearest", &nearest)
    ///     .evaluate::<f32>()?;
    /// assert_eq!(colour.read()?, [1.0, 0.0, 0.0, 1.0]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    pub fn texture(&mut self, path: &'a str, texture: &'a Texture) -> &mut Self {
        let argument = call::texture_argument(texture, self.device());
        self.give(path, Setting::Shared(argument))
    }

    /// Binds a sampler to the `SamplerState` at the parameter path `path` of
    /// a global parameter of the module.
    ///
    /// # Examples
    ///
    /// See the example of [`FunctionCall::texture`].
    pub fn sampler(&mut self, path: &'a str, sampler: &'a Sampler) -> &mut Self {
        let argument = call::sampler_argument(sampler, self.device());
        self.give(path, Setting::Shared(argument))
    }

    /// Checks every argument and runs the function once for each element of
    /// the shape of the call, and writes its return values into the tensor
    /// that [`FunctionCall::result`] gave, or discards them without one.
    ///
    /// The call returns when the work is submitted. [`Tensor::read`] waits
    /// for it. It ignores the gradients of the tensors.
    ///
    /// # Examples
    ///
    /// See the example of [`FunctionCall`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when a name is neither a parameter
    ///   of the function nor a global parameter of its module, when two
    ///   different setters set one name, when a parameter of the function or a
    ///   global parameter that it uses is not set, when an `out` or `inout`
    ///   parameter has no tensor, when [`FunctionCall::map`] names a parameter
    ///   without a tensor, when a type does not match, when
    ///   an argument belongs to another device, when a tensor for the
    ///   result is given to a function that returns `void`, or when
    ///   [`FunctionCall::cotangent`] gave a tensor. It is also the
    ///   kind when the shapes of the tensors do not combine by the rules of
    ///   [`FunctionCall`], when the call has more than 2^31 elements or more
    ///   than the device can run at once, or when a tensor that the call
    ///   writes is stretched or repeats its elements. It is also the
    ///   kind when a buffer that the call writes is given to it twice, and,
    ///   with the feature `wgpu`, when the call needs more storage buffers or
    ///   a larger one than the device allows. A storage buffer is a buffer
    ///   that a shader reads or writes as an array, one for each tensor and
    ///   each bound buffer.
    /// - [`ErrorKind::Compile`] when Slang cannot compile the kernel that
    ///   calls the function, for the reasons that
    ///   [`Module::function`](crate::Module::function) lists, and on a
    ///   Direct3D 12, CUDA, or CPU device also when the function multiplies a
    ///   matrix with a cooperative vector.
    /// - [`ErrorKind::UnsupportedShader`], with the feature `wgpu` only, when
    ///   wgpu rejects that kernel, such as for a construct in the function
    ///   that naga, the shader translator inside wgpu, does not know.
    /// - [`ErrorKind::UnsupportedParameter`] when the function uses a global
    ///   parameter of a type that no kernel of this crate can have.
    /// - [`ErrorKind::Unsupported`] when the function uses a global
    ///   `RaytracingAccelerationStructure`, which a call cannot bind, or uses
    ///   cooperative vectors in a way that
    ///   [`Module::kernel`](crate::Module::kernel) refuses for a kernel. On a
    ///   device with cooperative vectors, a function that uses a global
    ///   `ByteAddressBuffer` fails with [`ErrorKind::InvalidArgument`]
    ///   instead, because a call cannot bind a cooperative matrix. A CUDA or
    ///   CPU device refuses every function of a module with a global
    ///   `ByteAddressBuffer` or `RWByteAddressBuffer`, also one that does not
    ///   use it. A Direct3D 12 device refuses in the same way every function of
    ///   a module with a global pointer, because Slang compiles no pointers for
    ///   Direct3D 12.
    /// - [`ErrorKind::Backend`] when the backend reports another error.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    /// [`ErrorKind::Compile`]: crate::ErrorKind::Compile
    /// [`ErrorKind::UnsupportedShader`]: crate::ErrorKind::UnsupportedShader
    /// [`ErrorKind::UnsupportedParameter`]: crate::ErrorKind::UnsupportedParameter
    /// [`ErrorKind::Unsupported`]: crate::ErrorKind::Unsupported
    /// [`ErrorKind::Backend`]: crate::ErrorKind::Backend
    pub fn run(&self) -> Result<()> {
        self.refuse_global_pointers()?;
        let signature = &*self.function.signature;
        let arguments = parameter_arguments(signature, &self.given, &self.maps, Mode::Primal)?;
        if self.result.is_some() {
            returned(signature)?;
        }
        self.refuse_cotangent()?;
        self.run_in(Mode::Primal, &arguments, self.result.as_ref())
    }

    /// Checks every argument and runs the backward derivative of the function
    /// once for each element of the shape of the call, and adds the
    /// derivatives to the gradients of the tensors.
    ///
    /// The method computes, for every number that the call reads through a
    /// differentiable parameter, how a weighted sum of everything that the
    /// function returns and writes changes with that number. The weights are
    /// the cotangents: that of the return value comes from
    /// [`FunctionCall::cotangent`], and that of an `out` or `inout` parameter
    /// from the gradient of its tensor, which [`Tensor::with_grad`] attaches.
    /// A cotangent that is not given is zero.
    ///
    /// A parameter is differentiable when its type consists of `float` and it
    /// is not marked `no_diff`. The method treats the arguments of the
    /// parameters as this table states:
    ///
    /// | Parameter | Tensor | Gradient of the tensor |
    /// | --- | --- | --- |
    /// | `in` | Read | The derivative is added to it |
    /// | `out` | Not used, and may be left out | Read as the cotangent |
    /// | `inout` | Read, as the value before the call | Read as the cotangent, then replaced by the derivative |
    ///
    /// The method writes only the gradients of `in` and `inout` parameters. It
    /// never clears the gradient of an `in` parameter, so the derivatives of
    /// several calls add up there until the program clears it with
    /// [`Tensor::fill`]. A tensor that is stretched along a dimension of the
    /// call gets the sum of the derivatives of every element that reads it.
    /// The order of these additions is not defined, so the last bits of such a
    /// sum can differ between two runs.
    ///
    /// The tensor of an `inout` parameter has to hold the value from before
    /// the call. A program that also calls [`FunctionCall::run`], which
    /// replaces that value, calls `backward` first or keeps a copy.
    ///
    /// The function has the attribute `[Differentiable]` in its Slang source.
    /// A `for` loop in it with constant bounds that steps by a constant with
    /// `++`, `--`, `+=`, or `-=` needs no other attribute. Any other loop, such
    /// as a `while` loop, a `for` loop up to a parameter, or one that steps with
    /// `*=`, needs the attribute `[MaxIters(n)]` or `[ForceUnroll]`, without
    /// which the module does not load.
    ///
    /// A loop that runs more often than `n` times gives wrong derivatives
    /// without an error. So does a `while` loop that a `return` or a `break`
    /// leaves early, when the result or another value used after the loop
    /// differs between that exit and the normal end of the loop. A `for` loop
    /// with the same `return` or `break` avoids it.
    ///
    /// The call returns when the work is submitted. [`Tensor::read`] waits
    /// for it.
    ///
    /// # Examples
    ///
    /// This example fits the slope of a line to three points by gradient
    /// descent. The slope is one number that every point reads, so its
    /// gradient is the sum over the points. The example needs a GPU driver or
    /// a software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Tensor};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "line",
    ///     r"
    ///         [Differentiable]
    ///         float error(float slope, float x, float y)
    ///         {
    ///             float difference = slope * x - y;
    ///             return difference * difference;
    ///         }
    ///         void descend(inout float value, float gradient, float rate) { value -= rate * gradient; }
    ///     ",
    /// )?;
    /// let error = module.function("error")?;
    /// let descend = module.function("descend")?;
    ///
    /// let x = Tensor::from_slice(&device, &[3], &[1.0_f32, 2.0, 3.0])?;
    /// let y = Tensor::from_slice(&device, &[3], &[2.0_f32, 4.0, 6.0])?;
    /// let gradient = Tensor::zeroed(&device, &[])?;
    /// let slope = Tensor::zeroed(&device, &[])?.with_grad(&gradient)?;
    /// let one = Tensor::from_slice(&device, &[], &[1.0_f32])?;
    /// for _ in 0..20 {
    ///     gradient.fill(0.0)?;
    ///     error
    ///         .call()
    ///         .tensor("slope", &slope)
    ///         .tensor("x", &x)
    ///         .tensor("y", &y)
    ///         .cotangent(&one)
    ///         .backward()?;
    ///     descend
    ///         .call()
    ///         .tensor("value", &slope)
    ///         .tensor("gradient", &gradient)
    ///         .set("rate", 0.02_f32)
    ///         .run()?;
    /// }
    /// assert!((slope.read()?[0] - 2.0).abs() < 0.001);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`FunctionCall::run`] returns,
    /// for the same reasons apart from those of the result and the cotangent,
    /// and of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the function has no attribute
    ///   `[Differentiable]`, when every cotangent is missing, when no `in` or
    ///   `inout` parameter has a tensor with a gradient, or when a parameter
    ///   that is marked `no_diff` has one. It is also the kind when the
    ///   cotangent does not fit the return type and the shape of the call,
    ///   when the gradient of an `inout` parameter repeats its elements or is
    ///   stretched, or when [`FunctionCall::result`] gave a tensor. Each
    ///   gradient and the cotangent count as storage buffers. The tensor of an
    ///   `out` parameter does not, but its gradient does.
    /// - [`ErrorKind::Compile`] when Slang cannot generate the derivative,
    ///   such as for a function that defines only a forward derivative.
    ///
    /// # Platform support
    ///
    /// With the feature `wgpu`, the first derivative of a module compiles the
    /// module once more, and Slang reads the imported and included files
    /// again at that time. When one of them changed since the lookup of the
    /// function, the derivative is that of its new text, or the call fails
    /// with [`ErrorKind::Compile`]. With the feature `rhi`, the call reads no
    /// file.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    /// [`ErrorKind::Compile`]: crate::ErrorKind::Compile
    pub fn backward(&self) -> Result<()> {
        self.refuse_global_pointers()?;
        let signature = &*self.function.signature;
        let arguments = parameter_arguments(signature, &self.given, &self.maps, Mode::Backward)?;
        if self.result.is_some() {
            let subject = Subject::Function(&signature.name);
            return Err(subject.invalid(format!(
                "the call of {subject} gives a tensor for the result, which `backward` does not compute"
            )));
        }
        self.run_in(Mode::Backward, &arguments, self.cotangent.as_ref())
    }

    /// Makes every check that follows those of [`parameter_arguments`], and
    /// runs the kernel for `mode`. `returned` is the tensor for the return
    /// value.
    fn run_in(
        &self,
        mode: Mode,
        arguments: &[ParameterArgument<'_, &'a backend::Buffer>],
        returned: Option<&View<&'a backend::Buffer>>,
    ) -> Result<()> {
        let facts = returned.map(View::facts);
        let limits = self.device().backend().max_workgroups();
        let signature = &self.function.signature;
        let shaped = check_arguments(signature, arguments, mode, facts.as_ref(), limits)?;
        let prepared = self.prepare(shaped, arguments, facts.as_ref())?;
        self.submit(&prepared, returned.map(|view| view.bound.clone()))
    }

    /// Fails with [`ErrorKind::Unsupported`] when the module of the function
    /// has a global pointer and the device cannot run a kernel that declares
    /// one, as the generated kernel does.
    fn refuse_global_pointers(&self) -> Result<()> {
        let Function {
            module, signature, ..
        } = self.function;
        if !module.device.backend().refuses_declared_pointers() {
            return Ok(());
        }
        let Some(path) = &signature.global_pointer else {
            return Ok(());
        };
        let subject = Subject::Function(&signature.name);
        Err(
            Error::new(ErrorKind::Unsupported, subject.operation()).with_detail(format!(
                "the module of {subject} has the global pointer `{path}`, and Slang compiles no pointers for Direct3D 12"
            )),
        )
    }

    /// Fails when the call has a cotangent, which a run of the function
    /// itself does not use.
    fn refuse_cotangent(&self) -> Result<()> {
        if self.cotangent.is_none() {
            return Ok(());
        }
        let subject = Subject::Function(&self.function.signature.name);
        Err(subject.invalid(format!(
            "the call of {subject} gives a cotangent, which only `backward` takes"
        )))
    }

    /// Checks every argument, runs the function once for each element of the
    /// shape of the call, and returns its return values in a new tensor.
    ///
    /// The shape of the tensor is the shape of the call, then the dimensions
    /// that the table of [`FunctionCall`] lists for the return type.
    ///
    /// # Examples
    ///
    /// See the example of [`Function::call`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`FunctionCall::run`] returns.
    /// The kind is also
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// `T` does not stand for the scalar type of the return type, when the
    /// function returns `void`, when [`FunctionCall::result`] gave a tensor as
    /// well, or when the new tensor would have more elements than
    /// [`Tensor::zeroed`] allows.
    pub fn evaluate<T: TensorElement>(&self) -> Result<Tensor<T>> {
        self.refuse_global_pointers()?;
        let signature = &*self.function.signature;
        let subject = Subject::Function(&signature.name);
        let arguments = parameter_arguments(signature, &self.given, &self.maps, Mode::Primal)?;
        let ty = returned(signature)?;
        self.refuse_cotangent()?;
        if self.result.is_some() {
            return Err(subject.invalid(format!(
                "`evaluate` returns the result of {subject} in a new tensor, and the call also gives a tensor for it, which only `run` takes"
            )));
        }
        check_element(subject, "the result", &T::value_type(), &ty)?;
        let device = self.device();
        let limits = device.backend().max_workgroups();
        let shaped = check_arguments(signature, &arguments, Mode::Primal, None, limits)?;
        let strided = Strided::whole(&[&*shaped.sizes, &ty.dims()].concat())?;
        let len = strided.count();
        let result = View {
            bound: Bound {
                handle: (),
                stride: T::STRIDE,
                element: T::value_type(),
                len,
                size: buffer::checked_size(device, len, T::STRIDE)?,
                on_device: true,
                identity: NEW_BUFFER,
            },
            strided,
            gradient: None,
        };
        let prepared = self.prepare(shaped, &arguments, Some(&result))?;
        let tensor = Tensor::zeroed(device, &result.strided.shape)?;
        self.submit(&prepared, Some(call::bound(tensor.buffer(), device)))?;
        Ok(tensor)
    }

    fn device(&self) -> &'a Device {
        &self.function.module.device
    }

    /// Records an argument, in place of an earlier one for the same name by
    /// the same setter. One by another setter stays, so that the run finds
    /// both.
    fn give(
        &mut self,
        name: &'a str,
        argument: Setting<&'a backend::Buffer, CallArgument<'a>>,
    ) -> &mut Self {
        let setter = argument.setter();
        let given = Given { name, argument };
        match self
            .given
            .iter_mut()
            .find(|earlier| earlier.name == name && earlier.argument.setter() == setter)
        {
            Some(earlier) => *earlier = given,
            None => self.given.push(given),
        }
        self
    }

    /// Makes the checks that follow those of [`check_arguments`], which gave
    /// `shaped`, creates the generated kernel, and plans its dispatch.
    /// `returned` is the tensor for the return value.
    fn prepare(
        &self,
        shaped: Shaped,
        arguments: &[ParameterArgument<'_, &'a backend::Buffer>],
        returned: Option<&View<()>>,
    ) -> Result<Prepared<'a>> {
        let Function {
            module, signature, ..
        } = self.function;
        let subject = Subject::Function(&signature.name);
        let globals: Vec<(&'a str, &CallArgument<'a>)> = self
            .given
            .iter()
            .filter(|given| !signature.has_parameter(given.name))
            .filter_map(|given| match &given.argument {
                Setting::Shared(argument) => Some((given.name, argument)),
                Setting::Tensor(_) => None,
            })
            .collect();
        let buffers = storage(signature, arguments, shaped.mode, returned, &globals);
        let device = module.device.backend();
        check_limits(
            subject,
            &buffers,
            device.max_storage_buffers(),
            device.max_storage_buffer_size(),
        )?;
        check_written_once(subject, &buffers)?;
        let given = kernel_arguments(signature, arguments, returned, &shaped);
        let key = Key {
            function: signature.name.clone(),
            mode: shaped.mode,
            arguments: shaped.forms,
            rank: shaped.sizes.len(),
            result: returned.is_some(),
        };
        let kernel = module
            .generated
            .get_or_create(key, |key, name| self.create(key, name))?;
        check_written_once(subject, &with_access(buffers, &kernel.layout.bindings))?;
        let given: Vec<(Cow<'a, str>, CallArgument<'a>)> = given
            .into_iter()
            .map(|(path, argument)| (Cow::Owned(path), argument))
            .chain(
                globals
                    .into_iter()
                    .map(|(path, argument)| (Cow::Borrowed(path), argument.clone())),
            )
            .collect();
        let slot = returned_slot(shaped.mode);
        let name = slot.buffer();
        let facts: Vec<_> = given
            .iter()
            .map(|(path, argument)| (&**path, argument.facts()))
            .chain(returned.map(|view| (name.as_str(), Argument::Buffer(view.bound.clone()))))
            .collect();
        let plan = call::plan(subject, &kernel.layout, &facts)?;
        Ok(Prepared {
            kernel,
            groups: shaped.grid.groups,
            returned: slot,
            plan,
            arguments: given,
        })
    }

    /// Runs the kernel of `prepared` with the buffer `returned` for the
    /// return value.
    fn submit(
        &self,
        prepared: &Prepared<'_>,
        returned: Option<Bound<&backend::Buffer>>,
    ) -> Result<()> {
        let name = prepared.returned.buffer();
        let arguments: Vec<(&str, CallArgument<'_>)> = prepared
            .arguments
            .iter()
            .map(|(path, argument)| (&**path, argument.clone()))
            .chain(returned.map(|bound| (name.as_str(), Argument::Buffer(bound))))
            .collect();
        call::submit(
            Subject::Function(&self.function.signature.name),
            &prepared.kernel,
            &prepared.plan,
            &arguments,
            prepared.groups,
        )
    }

    /// Creates the kernel of `key` from a generated module named `name`.
    fn create(&self, key: &Key, name: &str) -> Result<Kernel> {
        let Function {
            module, signature, ..
        } = self.function;
        let functions = module.inner.functions()?;
        let device = module.device.backend();
        let groupshared = device.max_groupshared_size();
        let text = generate(functions.name, signature, key, groupshared);
        let subject = Subject::Function(&signature.name);
        let (layout, inner) = module
            .inner
            .generated_kernel(device, key.mode, name, &text)
            .map_err(|error| {
                error.during(
                    subject.operation(),
                    format!("cannot create the kernel that calls {subject}"),
                )
            })?;
        Ok(Kernel::from_backend(&module.device, layout, inner))
    }
}

impl fmt::Debug for FunctionCall<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.given.iter().map(|given| given.name).collect();
        f.debug_struct("FunctionCall")
            .field("function", &self.function.signature.name)
            .field("arguments", &names)
            .field("result", &self.result.is_some())
            .field("cotangent", &self.cotangent.is_some())
            .finish_non_exhaustive()
    }
}

fn view<'a, T: TensorElement>(tensor: &'a Tensor<T>, device: &Device) -> View<&'a backend::Buffer> {
    View {
        bound: call::bound(tensor.buffer(), device),
        strided: tensor.strided().clone(),
        gradient: tensor
            .gradient()
            .map(|gradient| Box::new(view(gradient, device))),
    }
}

/// An argument of a call under the name that the caller gave it.
type GivenArgument<'a, B, V, S, A, M> = Given<'a, B, Argument<B, V, S, A, M>>;

/// An argument for the global parameter at a path.
type GlobalArgument<'a, 'g, B, V, S, A, M> = (&'a str, &'g Argument<B, V, S, A, M>);

/// An argument of a generated kernel with the path of its parameter.
type KernelArgument<B, V, S, A, M> = (String, Argument<B, V, S, A, M>);

/// Returns the argument of each parameter of the function, in the order of
/// the parameters, once every name is known and set in one way, every
/// parameter is set that `mode` needs, each has an argument of the kind that
/// its direction takes, and each of `maps` is for a tensor.
fn parameter_arguments<'g, B, V, S, A, M>(
    signature: &Signature,
    given: &'g [GivenArgument<'_, B, V, S, A, M>],
    maps: &'g [Map<'_>],
    mode: Mode,
) -> Result<Vec<ParameterArgument<'g, B>>> {
    let subject = Subject::Function(&signature.name);
    let names = given.iter().map(|given| given.name);
    if let Some(name) = names
        .chain(maps.iter().map(|map| map.name))
        .find(|name| !signature.has_parameter(name) && !signature.has_global(name))
    {
        return Err(subject.invalid(format!(
            "{subject} has no parameter `{name}`, and its module has no global parameter at that path"
        )));
    }
    for (position, argument) in given.iter().enumerate() {
        let name = argument.name;
        if let Some(other) = given
            .iter()
            .skip(position + 1)
            .find(|other| other.name == name)
        {
            return Err(subject.invalid(format!(
                "the call of {subject} sets the parameter `{name}` both with `{}` and with `{}`",
                argument.argument.setter(),
                other.argument.setter()
            )));
        }
    }
    let settings = signature
        .parameters
        .iter()
        .map(|parameter| {
            let setting = given
                .iter()
                .find(|given| given.name == parameter.name)
                .map(|given| &given.argument);
            if setting.is_none() && (mode, parameter.direction) != (Mode::Backward, Direction::Out)
            {
                return Err(subject.invalid(format!(
                    "the parameter `{}` of {subject} is not set",
                    parameter.name
                )));
            }
            Ok(setting)
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(global) = given.iter().find(|given| {
        matches!(given.argument, Setting::Tensor(_)) && !signature.has_parameter(given.name)
    }) {
        return Err(subject.invalid(format!(
            "`{}` is a global parameter of the module of {subject}, and a tensor goes only to a parameter of the function, so bind the buffer of the tensor",
            global.name
        )));
    }
    if let Some(map) = maps.iter().find(|map| {
        !given
            .iter()
            .any(|given| given.name == map.name && matches!(given.argument, Setting::Tensor(_)))
    }) {
        return Err(subject.invalid(format!(
            "the call of {subject} maps the dimensions of `{}`, which has no tensor",
            map.name
        )));
    }
    signature
        .parameters
        .iter()
        .zip(settings)
        .map(
            |(parameter, setting)| match (parameter.direction, setting) {
                (_, None) => Ok(ParameterArgument::Absent),
                (_, Some(Setting::Tensor(tensor))) => Ok(ParameterArgument::Tensor {
                    tensor,
                    map: maps
                        .iter()
                        .find(|map| map.name == parameter.name)
                        .map(|map| &*map.dims),
                }),
                (Direction::In, Some(Setting::Shared(Argument::Value(value)))) => {
                    Ok(ParameterArgument::Value(value))
                }
                (direction, Some(Setting::Shared(argument))) => {
                    let takes = match direction {
                        Direction::In => "an `in` parameter, which takes a plain value or a tensor",
                        Direction::Out => "an `out` parameter, which takes a tensor",
                        Direction::InOut => "an `inout` parameter, which takes a tensor",
                    };
                    Err(mismatch(subject, &parameter.name, takes, argument))
                }
            },
        )
        .collect()
}

/// Returns the return type of a function whose return value a call keeps.
fn returned(signature: &Signature) -> Result<Parts> {
    let subject = Subject::Function(&signature.name);
    signature.result.as_ref().map(Parts::of).ok_or_else(|| {
        subject.invalid(format!(
            "{subject} returns `void`, so a call of it has no result"
        ))
    })
}

/// Returns the shape of a call in `mode` once each argument and the tensor
/// for the return value fit it and the type of their parameter or of the
/// return value. It checks first that every tensor belongs to the device and
/// every element or value has the right type, then what a derivative needs
/// beside them, then the shape of every tensor, and then that a device that
/// takes at most `limits` thread groups along each axis can run the call.
fn check_arguments<B>(
    signature: &Signature,
    arguments: &[ParameterArgument<'_, B>],
    mode: Mode,
    returned: Option<&View<()>>,
    limits: [u32; 3],
) -> Result<Shaped> {
    let subject = Subject::Function(&signature.name);
    let result = returned.zip(signature.result.as_ref().map(Parts::of));
    for (parameter, argument) in signature.parameters.iter().zip(arguments) {
        let what = Place::Parameter(&parameter.name).to_string();
        let ty = Parts::of(&parameter.ty);
        match argument {
            ParameterArgument::Absent => {}
            ParameterArgument::Value(value) => check_value(subject, &what, &value.ty, &ty)?,
            ParameterArgument::Tensor { tensor, .. } => {
                check_tensor(subject, &what, &tensor.bound, &ty)?;
            }
        }
    }
    if let Some((tensor, ty)) = &result {
        let place = match mode {
            Mode::Primal => Place::Result,
            Mode::Backward => Place::Cotangent,
        };
        check_tensor(subject, &place.to_string(), &tensor.bound, ty)?;
    }
    if mode == Mode::Backward {
        check_derivative(signature, arguments, returned.is_some())?;
    }
    let participants = signature
        .parameters
        .iter()
        .zip(arguments)
        .filter_map(|(parameter, argument)| match argument {
            ParameterArgument::Absent | ParameterArgument::Value(_) => None,
            ParameterArgument::Tensor { tensor, map } => {
                Some(participant(subject, parameter, tensor, *map, mode))
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let shape = CallShape::of(subject, &participants)?;
    if let Some((tensor, ty)) = &result {
        let (name, dims) = (ty.name(), ty.dims());
        match mode {
            Mode::Primal => shape.check_result(subject, &name, &tensor.strided, &dims)?,
            Mode::Backward => shape.check_cotangent(subject, &name, &tensor.strided, &dims)?,
        }
    }
    let grid = Grid::of(subject, &shape.sizes, limits)?;
    let mut leading = shape.leading.into_iter();
    let forms = signature
        .parameters
        .iter()
        .zip(arguments)
        .map(|(parameter, argument)| match argument {
            ParameterArgument::Absent => Form::Absent,
            ParameterArgument::Value(_) => Form::Value,
            ParameterArgument::Tensor { tensor, .. } => {
                let leading = leading.next().unwrap_or_default();
                let gradient = mode == Mode::Backward && tensor.gradient.is_some();
                if gradient || uses_primal(mode, parameter.direction) {
                    Form::Tensor { leading, gradient }
                } else {
                    Form::Absent
                }
            }
        })
        .collect();
    Ok(Shaped {
        mode,
        sizes: shape.sizes,
        forms,
        grid,
    })
}

/// Returns `tensor`, the argument of `parameter` in a call in `mode`, with the
/// mapping `map`, as the shape of the call sees it, once its last dimensions
/// are those of the type.
fn participant<'g, B>(
    subject: Subject<'_>,
    parameter: &Parameter,
    tensor: &'g View<B>,
    map: Option<&'g [usize]>,
    mode: Mode,
) -> Result<Participant<'g>> {
    let place = Place::Parameter(&parameter.name);
    let what = place.to_string();
    let strided = &tensor.strided;
    let leading = leading(subject, &what, &strided.shape, &Parts::of(&parameter.ty))?;
    let written = match (mode, parameter.direction) {
        (Mode::Primal, Direction::Out | Direction::InOut) => Some((place, strided)),
        (Mode::Backward, Direction::InOut) => tensor
            .gradient
            .as_ref()
            .map(|gradient| (Place::Gradient(&parameter.name), &gradient.strided)),
        (Mode::Primal, Direction::In) | (Mode::Backward, Direction::In | Direction::Out) => None,
    };
    Ok(Participant {
        what,
        leading,
        map,
        written: written.map(|(place, strided)| (place.to_string(), strided)),
    })
}

/// Whether a kernel for `mode` uses the value of an argument for a parameter
/// of `direction`.
fn uses_primal(mode: Mode, direction: Direction) -> bool {
    mode == Mode::Primal || direction != Direction::Out
}

/// Returns what the tensor for the return value holds in `mode`.
fn returned_slot(mode: Mode) -> Slot {
    match mode {
        Mode::Primal => Slot::Result,
        Mode::Backward => Slot::Cotangent,
    }
}

/// Checks that the function has a backward derivative, and that the call of
/// it with `arguments`, and with a tensor for the cotangent of the return
/// value when `has_cotangent` is set, reads a cotangent and writes a
/// gradient.
fn check_derivative<B>(
    signature: &Signature,
    arguments: &[ParameterArgument<'_, B>],
    has_cotangent: bool,
) -> Result<()> {
    let subject = Subject::Function(&signature.name);
    if !signature.differentiable {
        return Err(subject.invalid(format!(
            "{subject} has no attribute `[Differentiable]`, so it has no derivative"
        )));
    }
    if has_cotangent && signature.result.is_none() {
        return Err(subject.invalid(format!(
            "{subject} returns `void`, so a call of it has no cotangent"
        )));
    }
    let with_gradient: Vec<&Parameter> = signature
        .parameters
        .iter()
        .zip(arguments)
        .filter_map(|(parameter, argument)| match argument {
            ParameterArgument::Tensor { tensor, .. } => tensor.gradient.as_ref().map(|_| parameter),
            ParameterArgument::Absent | ParameterArgument::Value(_) => None,
        })
        .collect();
    if let Some(parameter) = with_gradient
        .iter()
        .find(|parameter| !parameter.is_differentiable())
    {
        return Err(subject.invalid(format!(
            "the parameter `{}` of {subject} is marked `no_diff`, and its tensor has a gradient, which the derivative cannot give",
            parameter.name
        )));
    }
    let has_gradient_except = |direction| {
        with_gradient
            .iter()
            .any(|parameter| parameter.direction != direction)
    };
    if !has_cotangent && !has_gradient_except(Direction::In) {
        return Err(subject.invalid(format!(
            "the call of {subject} has no cotangent and no tensor with a gradient for an `out` or `inout` parameter, so every derivative would be zero"
        )));
    }
    if !has_gradient_except(Direction::Out) {
        return Err(subject.invalid(format!(
            "the call of {subject} has no tensor with a gradient for an `in` or `inout` parameter, so no derivative would be kept"
        )));
    }
    Ok(())
}

/// Returns the sizes of the dimensions of a tensor of the shape `shape` for
/// `what` before those of the type `ty`.
fn leading<'s>(
    subject: Subject<'_>,
    what: &str,
    shape: &'s [usize],
    ty: &Parts,
) -> Result<&'s [usize]> {
    let dims = ty.dims();
    shape.strip_suffix(&*dims).ok_or_else(|| {
        subject.invalid(format!(
            "{what} of {subject} has the Slang type `{}`, which takes a tensor whose last dimensions are {dims:?}, and the tensor has the shape {shape:?}",
            ty.name()
        ))
    })
}

fn check_tensor<B>(subject: Subject<'_>, what: &str, bound: &Bound<B>, ty: &Parts) -> Result<()> {
    if !bound.on_device {
        return Err(subject.invalid(format!(
            "the tensor for {what} of {subject} belongs to another device"
        )));
    }
    check_element(subject, what, &bound.element, ty)
}

fn check_value(subject: Subject<'_>, what: &str, value: &ValueType, ty: &Parts) -> Result<()> {
    let expected = ValueType::Plain {
        scalar: ty.scalar,
        dims: ty.dims(),
    };
    if *value == expected {
        return Ok(());
    }
    Err(subject.invalid(format!(
        "{what} of {subject} has the Slang type `{}`, and the value has the Rust type `{}`",
        ty.name(),
        marshal::rust_type_name(value)
    )))
}

fn check_element(subject: Subject<'_>, what: &str, element: &ValueType, ty: &Parts) -> Result<()> {
    if *element == scalar_type(ty.scalar) {
        return Ok(());
    }
    Err(subject.invalid(format!(
        "{what} of {subject} has the Slang type `{}`, and the tensor has elements of the Rust type `{}`",
        ty.name(),
        marshal::rust_type_name(element)
    )))
}

/// What a storage buffer of a generated kernel is given for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place<'a> {
    /// The parameter of the function with this name.
    Parameter(&'a str),
    /// The gradient of the tensor for the parameter of the function with this
    /// name.
    Gradient(&'a str),
    Result,
    Cotangent,
    /// The global parameter at this path.
    Global(&'a str),
}

impl fmt::Display for Place<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter(name) => write!(f, "the parameter `{name}`"),
            Self::Gradient(name) => write!(f, "the gradient of the parameter `{name}`"),
            Self::Result => f.write_str("the result"),
            Self::Cotangent => f.write_str("the cotangent"),
            Self::Global(path) => write!(f, "the global parameter `{path}`"),
        }
    }
}

/// One storage buffer of a generated kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Storage<'a> {
    place: Place<'a>,
    /// The size of the whole buffer in bytes.
    size: u64,
    identity: usize,
    written: bool,
}

impl<'a> Storage<'a> {
    fn new<B>(place: Place<'a>, bound: &Bound<B>, written: bool) -> Self {
        Self {
            place,
            size: bound.size,
            identity: bound.identity,
            written,
        }
    }
}

/// Returns the storage buffers of a call in `mode`: one for each tensor and
/// each gradient that its kernel uses, for the tensor `returned` for the
/// return value, and for each buffer that is bound to a global parameter. A
/// global one counts as only read, because only the compiled kernel shows whether
/// the function writes it, which [`with_access`] adds.
fn storage<'a, B, V, S, A, M>(
    signature: &'a Signature,
    arguments: &[ParameterArgument<'_, B>],
    mode: Mode,
    returned: Option<&View<()>>,
    globals: &[GlobalArgument<'a, '_, B, V, S, A, M>],
) -> Vec<Storage<'a>> {
    let tensors = signature
        .parameters
        .iter()
        .zip(arguments)
        .filter_map(|(parameter, argument)| match argument {
            ParameterArgument::Absent | ParameterArgument::Value(_) => None,
            ParameterArgument::Tensor { tensor, .. } => Some((parameter, tensor)),
        })
        .flat_map(|(parameter, tensor)| {
            let (name, direction) = (&parameter.name, parameter.direction);
            let primal = uses_primal(mode, direction).then(|| {
                let written = mode == Mode::Primal && direction != Direction::In;
                Storage::new(Place::Parameter(name), &tensor.bound, written)
            });
            let gradient = tensor
                .gradient
                .as_ref()
                .filter(|_| mode == Mode::Backward)
                .map(|gradient| {
                    let written = direction != Direction::Out;
                    Storage::new(Place::Gradient(name), &gradient.bound, written)
                });
            primal.into_iter().chain(gradient)
        });
    let returned = returned.map(|tensor| match mode {
        Mode::Primal => Storage::new(Place::Result, &tensor.bound, true),
        Mode::Backward => Storage::new(Place::Cotangent, &tensor.bound, false),
    });
    let globals = globals
        .iter()
        .filter_map(|(path, argument)| match argument {
            Argument::Buffer(bound) => Some(Storage::new(Place::Global(path), bound, false)),
            _ => None,
        });
    tensors.chain(returned).chain(globals).collect()
}

/// Returns `buffers` with the access of each global one in the kernel with
/// `bindings`, and without those that the kernel does not use.
fn with_access<'a>(buffers: Vec<Storage<'a>>, bindings: &[Binding]) -> Vec<Storage<'a>> {
    buffers
        .into_iter()
        .filter_map(|buffer| {
            let Place::Global(path) = buffer.place else {
                return Some(buffer);
            };
            let binding = bindings
                .iter()
                .find(|binding| binding.path == path && binding.usage == Usage::Used)?;
            let written = matches!(
                binding.resource,
                Resource::StorageBuffer {
                    access: Access::ReadWrite,
                    ..
                }
            );
            Some(Storage { written, ..buffer })
        })
        .collect()
}

/// Checks that a device that binds at most `max_count` storage buffers to one
/// kernel, each of at most `max_size` bytes, can bind `buffers`.
fn check_limits(
    subject: Subject<'_>,
    buffers: &[Storage<'_>],
    max_count: u32,
    max_size: u64,
) -> Result<()> {
    if !u32::try_from(buffers.len()).is_ok_and(|count| count <= max_count) {
        return Err(subject.invalid(format!(
            "the call of {subject} binds {} storage buffers, one for each tensor, each gradient, and each buffer of a global parameter, and the device allows {max_count}",
            buffers.len()
        )));
    }
    buffers.iter().try_for_each(|buffer| {
        call::check_storage_size(subject, buffer.place, buffer.size, max_size)
    })
}

/// Checks that no buffer that the call writes is among `buffers` twice.
fn check_written_once(subject: Subject<'_>, buffers: &[Storage<'_>]) -> Result<()> {
    for (position, first) in buffers.iter().enumerate() {
        if let Some(second) = buffers
            .iter()
            .skip(position + 1)
            .find(|second| second.identity == first.identity && (first.written || second.written))
        {
            return Err(subject.invalid(format!(
                "one buffer is given for {} and for {} of {subject}, and the call writes it, so give separate buffers",
                first.place, second.place
            )));
        }
    }
    Ok(())
}

/// Returns the arguments of the parameters that a generated kernel declares,
/// with their paths, for a call of the shape `shaped`, apart from the buffer
/// of `returned`, the tensor for the return value. The buffer of a gradient to
/// which the kernel adds has elements of type `uint`, as the kernel declares
/// it.
fn kernel_arguments<B: Clone, V, S, A, M>(
    signature: &Signature,
    arguments: &[ParameterArgument<'_, B>],
    returned: Option<&View<()>>,
    shaped: &Shaped,
) -> Vec<KernelArgument<B, V, S, A, M>> {
    let rank = shaped.sizes.len();
    let mut given = vec![
        uint(COUNT.to_owned(), shaped.grid.count),
        uint(ROW.to_owned(), shaped.grid.row),
    ];
    let sizes = shaped.grid.sizes.iter().enumerate();
    given.extend(sizes.map(|(dimension, &size)| uint(generate::size(dimension), size)));
    for (position, (parameter, argument)) in signature.parameters.iter().zip(arguments).enumerate()
    {
        let slot = Slot::Argument(position);
        let parts = Parts::of(&parameter.ty);
        match argument {
            ParameterArgument::Absent => {}
            ParameterArgument::Value(value) => {
                given.push((slot.value(), Argument::Value(parts.field_value(value))));
            }
            ParameterArgument::Tensor { tensor, .. } => {
                let leading = tensor.strided.shape.len() - parts.dims().len();
                if uses_primal(shaped.mode, parameter.direction) {
                    given.extend(places(slot, &tensor.strided, leading, 0));
                    given.push((slot.buffer(), Argument::Buffer(tensor.bound.clone())));
                }
                if let (Mode::Backward, Some(gradient)) = (shaped.mode, &tensor.gradient) {
                    let slot = Slot::Gradient(position);
                    given.extend(places(slot, &gradient.strided, leading, 0));
                    let mut bound = gradient.bound.clone();
                    if parameter.direction == Direction::In {
                        bound.element = scalar_type(Scalar::Uint32);
                    }
                    given.push((slot.buffer(), Argument::Buffer(bound)));
                }
            }
        }
    }
    if let Some((tensor, ty)) = returned.zip(signature.result.as_ref()) {
        let strided = &tensor.strided;
        let leading = strided.shape.len() - Parts::of(ty).dims().len();
        let slot = returned_slot(shaped.mode);
        given.extend(places(slot, strided, leading, rank - leading));
    }
    given
}

/// Returns the offset and the strides of the tensor of `slot`, whose first
/// `leading` dimensions take part in the shape of the call, after `missing`
/// dimensions that the tensor lacks. A dimension that is missing or stretched
/// has the stride 0, so that every element of the call reads the same place.
fn places<B, V, S, A, M>(
    slot: Slot,
    strided: &Strided,
    leading: usize,
    missing: usize,
) -> Vec<KernelArgument<B, V, S, A, M>> {
    let own = strided.shape.iter().zip(&*strided.strides).enumerate().map(
        |(dimension, (&size, &stride))| {
            if dimension < leading && size == 1 {
                0
            } else {
                stride
            }
        },
    );
    let steps = iter::repeat_n(0, missing).chain(own).enumerate();
    iter::once(uint(slot.offset(), strided.offset))
        .chain(steps.map(|(dimension, stride)| uint(slot.stride(dimension), stride)))
        .collect()
}

fn uint<B, V, S, A, M>(path: String, value: u32) -> KernelArgument<B, V, S, A, M> {
    (path, Argument::Value(marshal(&value)))
}

#[cfg(test)]
mod tests;
