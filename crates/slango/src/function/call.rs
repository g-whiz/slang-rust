use std::fmt;
use std::marker::PhantomData;

use super::generate::{COUNT, Form, GROUP_SIZE, Key, Parts, ROW, Slot, generate};
use super::{Direction, Function, Signature};
use crate::backend;
use crate::buffer::Buffer;
use crate::call::{self, Argument, Bound, CallArgument, Subject, mismatch};
use crate::device::Device;
use crate::error::Result;
use crate::kernel::Kernel;
use crate::layout::Scalar;
use crate::marshal::{
    self, Element, Marshalled, TensorElement, Value, ValueType, marshal, marshal_uints, scalar_type,
};
use crate::sampler::Sampler;
use crate::tensor::Tensor;
use crate::texture::Texture;

/// One run of a [`Function`] on the GPU, as the arguments of its parameters.
///
/// Create one with [`Function::call`], and set every parameter by its name:
///
/// - [`FunctionCall::set`] sets a plain value for an `in` parameter.
/// - [`FunctionCall::tensor`] gives a [`Tensor`] to a parameter. An `in`
///   parameter reads it, an `out` parameter writes it, and an `inout`
///   parameter reads and then writes it.
///
/// The shape of a tensor is exactly that of the type of its parameter:
///
/// | Slang type | Shape |
/// | --- | --- |
/// | `float`, `int`, `uint` | `[]` |
/// | A vector of `N` components, such as `float3` | `[N]` |
/// | A matrix of `R` rows and `C` columns, such as `float2x3` | `[R, C]` |
/// | An array of the length `N` | `[N]`, then the shape of its element |
///
/// A `bool` parameter takes a plain value only.
///
/// A function can read and write the global parameters of its module, such as
/// a `StructuredBuffer`. [`FunctionCall::set`], [`FunctionCall::bind`],
/// [`FunctionCall::texture`], and [`FunctionCall::sampler`] also take the
/// parameter path of a global parameter and set it as a
/// [`Call`](crate::Call) of a kernel does.
///
/// [`FunctionCall::run`] and [`FunctionCall::evaluate`] check every argument
/// before any work reaches the GPU, and then run the function. The first
/// call of a function compiles a kernel that calls it, and the [`Module`]
/// keeps that kernel. A later call compiles another one only when it gives a
/// tensor where the earlier calls gave a plain value or the reverse, or when
/// it keeps the return value where they discarded it or the reverse.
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
    result: Option<View<'a, &'a backend::Buffer>>,
    thread_bound: PhantomData<*const ()>,
}

/// An argument of a call, with the name and the setter that gave it. `B` is
/// the handle of a buffer and `G` an [`Argument`].
#[derive(Debug)]
struct Given<'a, B, G> {
    name: &'a str,
    setter: &'static str,
    argument: Setting<'a, B, G>,
}

#[derive(Debug)]
enum Setting<'a, B, G> {
    /// What a call of a kernel takes as well.
    Shared(G),
    Tensor(View<'a, B>),
}

/// A tensor of a call.
#[derive(Clone, Debug)]
struct View<'a, B> {
    bound: Bound<B>,
    shape: &'a [usize],
    strides: &'a [usize],
    offset: usize,
}

/// The argument of one parameter of the function.
#[derive(Debug)]
enum ParameterArgument<'g, B> {
    Value(&'g Marshalled),
    Tensor(&'g View<'g, B>),
}

impl<B> ParameterArgument<'_, B> {
    fn form(&self) -> Form {
        match self {
            Self::Value(_) => Form::Value,
            Self::Tensor(_) => Form::Tensor,
        }
    }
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
            result: None,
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
        self.give(
            name,
            "set",
            Setting::Shared(Argument::Value(marshal(&value))),
        )
    }

    /// Gives `tensor` to the parameter `name`, which reads it, writes it, or
    /// both.
    ///
    /// The elements of the tensor have the scalar type of the parameter, and
    /// its shape is the one that the table of [`FunctionCall`] lists for the
    /// type of the parameter.
    ///
    /// # Examples
    ///
    /// See the example of [`FunctionCall`].
    pub fn tensor<T: TensorElement>(&mut self, name: &'a str, tensor: &'a Tensor<T>) -> &mut Self {
        let view = view(tensor, self.device());
        self.give(name, "tensor", Setting::Tensor(view))
    }

    /// Makes [`FunctionCall::run`] write the return value of the function
    /// into `tensor`, in place of the tensor of an earlier use.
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
        self.give(path, "bind", Setting::Shared(argument))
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
        self.give(path, "texture", Setting::Shared(argument))
    }

    /// Binds a sampler to the `SamplerState` at the parameter path `path` of
    /// a global parameter of the module.
    ///
    /// # Examples
    ///
    /// See the example of [`FunctionCall::texture`].
    pub fn sampler(&mut self, path: &'a str, sampler: &'a Sampler) -> &mut Self {
        let argument = call::sampler_argument(sampler, self.device());
        self.give(path, "sampler", Setting::Shared(argument))
    }

    /// Checks every argument and runs the function, and writes its return
    /// value into the tensor that [`FunctionCall::result`] gave, or discards
    /// it without one.
    ///
    /// The call returns when the work is submitted. [`Tensor::read`] waits
    /// for it.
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
    ///   parameter has no tensor, when a type or a shape does not match, when
    ///   an argument belongs to another device, or when a tensor for the
    ///   result is given to a function that returns `void`. It is also the
    ///   kind when a buffer that the call writes is given to it twice, and,
    ///   with the feature `wgpu`, when the call needs more storage buffers or
    ///   a larger one than the device allows.
    /// - [`ErrorKind::Compile`] when Slang cannot compile the kernel that
    ///   calls the function, for the reasons that
    ///   [`Module::function`](crate::Module::function) lists.
    /// - [`ErrorKind::UnsupportedShader`], with the feature `wgpu` only, when
    ///   wgpu rejects that kernel, such as for a construct in the function
    ///   that naga rejects.
    /// - [`ErrorKind::UnsupportedParameter`] when the function uses a global
    ///   parameter of a type that no kernel of this crate can have.
    /// - [`ErrorKind::Backend`] when the backend reports another error.
    ///
    /// [`Error`]: crate::Error
    /// [`ErrorKind::InvalidArgument`]: crate::ErrorKind::InvalidArgument
    /// [`ErrorKind::Compile`]: crate::ErrorKind::Compile
    /// [`ErrorKind::UnsupportedShader`]: crate::ErrorKind::UnsupportedShader
    /// [`ErrorKind::UnsupportedParameter`]: crate::ErrorKind::UnsupportedParameter
    /// [`ErrorKind::Backend`]: crate::ErrorKind::Backend
    pub fn run(&self) -> Result<()> {
        let signature = &*self.function.signature;
        let arguments = parameter_arguments(signature, &self.given)?;
        if self.result.is_some() {
            returned(signature)?;
        }
        self.execute(&arguments, self.result.as_ref())
    }

    /// Checks every argument, runs the function, and returns its return
    /// value in a new tensor, whose shape is the one that the table of
    /// [`FunctionCall`] lists for the return type.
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
    /// function returns `void`, or when [`FunctionCall::result`] gave a
    /// tensor as well.
    pub fn evaluate<T: TensorElement>(&self) -> Result<Tensor<T>> {
        let signature = &*self.function.signature;
        let subject = Subject::Function(&signature.name);
        let arguments = parameter_arguments(signature, &self.given)?;
        let ty = returned(signature)?;
        if self.result.is_some() {
            return Err(subject.invalid(format!(
                "`evaluate` returns the result of {subject} in a new tensor, and the call also gives a tensor for it, which only `run` takes"
            )));
        }
        check_element(subject, "the result", &T::value_type(), &ty)?;
        let tensor = Tensor::zeroed(self.device(), &ty.dims())?;
        self.execute(&arguments, Some(&view(&tensor, self.device())))?;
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
        setter: &'static str,
        argument: Setting<'a, &'a backend::Buffer, CallArgument<'a>>,
    ) -> &mut Self {
        let given = Given {
            name,
            setter,
            argument,
        };
        match self
            .given
            .iter_mut()
            .find(|earlier| earlier.name == name && earlier.setter == setter)
        {
            Some(earlier) => *earlier = given,
            None => self.given.push(given),
        }
        self
    }

    /// Makes the checks that follow those of [`parameter_arguments`], and
    /// runs the generated kernel, which writes the return value into
    /// `result`.
    fn execute(
        &self,
        arguments: &[ParameterArgument<'_, &'a backend::Buffer>],
        result: Option<&View<'_, &'a backend::Buffer>>,
    ) -> Result<()> {
        let Function {
            module, signature, ..
        } = self.function;
        let subject = Subject::Function(&signature.name);
        check_types(signature, arguments, result)?;
        let globals: Vec<(&str, &CallArgument<'a>)> = self
            .given
            .iter()
            .filter(|given| !signature.has_parameter(given.name))
            .filter_map(|given| match &given.argument {
                Setting::Shared(argument) => Some((given.name, argument)),
                Setting::Tensor(_) => None,
            })
            .collect();
        check_storage(
            subject,
            &storage(signature, arguments, result, &globals),
            module.device.backend().max_storage_buffers(),
            module.device.backend().max_storage_buffer_size(),
        )?;
        let key = Key {
            function: signature.name.clone(),
            arguments: arguments.iter().map(ParameterArgument::form).collect(),
            result: result.is_some(),
        };
        let kernel = module
            .generated
            .get_or_create(key, |key, name| self.create(key, name))?;
        let (paths, values): (Vec<String>, Vec<CallArgument<'a>>) =
            kernel_arguments(subject, arguments, result)?
                .into_iter()
                .unzip();
        let bound: Vec<(&str, CallArgument<'a>)> = paths
            .iter()
            .map(String::as_str)
            .zip(values)
            .chain(
                globals
                    .into_iter()
                    .map(|(path, argument)| (path, argument.clone())),
            )
            .collect();
        call::run(subject, &kernel, &bound, [1, 1, 1])
    }

    /// Creates the kernel of `key` from a generated module named `name`.
    fn create(&self, key: &Key, name: &str) -> Result<Kernel> {
        let Function {
            module, signature, ..
        } = self.function;
        let functions = module.inner.functions()?;
        let text = generate(functions.name, signature, key);
        let subject = Subject::Function(&signature.name);
        let (layout, inner) = module
            .inner
            .generated_kernel(module.device.backend(), name, &text)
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
            .finish_non_exhaustive()
    }
}

fn view<'a, T: TensorElement>(
    tensor: &'a Tensor<T>,
    device: &Device,
) -> View<'a, &'a backend::Buffer> {
    View {
        bound: call::bound(tensor.buffer(), device),
        shape: tensor.shape(),
        strides: tensor.strides(),
        offset: tensor.offset(),
    }
}

/// An argument of a call under the name that the caller gave it.
type GivenArgument<'a, B, V, S, A> = Given<'a, B, Argument<B, V, S, A>>;

/// An argument for the global parameter at a path.
type GlobalArgument<'a, B, V, S, A> = (&'a str, &'a Argument<B, V, S, A>);

/// An argument of a generated kernel with the path of its parameter.
type KernelArgument<B, V, S, A> = (String, Argument<B, V, S, A>);

/// Returns the argument of each parameter of the function, in the order of
/// the parameters, once every name is known and set in one way, every
/// parameter is set, and each has an argument of the kind that its direction
/// takes.
fn parameter_arguments<'g, B, V, S, A>(
    signature: &Signature,
    given: &'g [GivenArgument<'_, B, V, S, A>],
) -> Result<Vec<ParameterArgument<'g, B>>> {
    let subject = Subject::Function(&signature.name);
    for (position, argument) in given.iter().enumerate() {
        let name = argument.name;
        if !signature.has_parameter(name) && !signature.has_global(name) {
            return Err(subject.invalid(format!(
                "{subject} has no parameter `{name}`, and its module has no global parameter at that path"
            )));
        }
        if let Some(other) = given
            .iter()
            .skip(position + 1)
            .find(|other| other.name == name)
        {
            return Err(subject.invalid(format!(
                "the call of {subject} sets the parameter `{name}` both with `{}` and with `{}`",
                argument.setter, other.setter
            )));
        }
    }
    let settings = signature
        .parameters
        .iter()
        .map(|parameter| {
            given
                .iter()
                .find(|given| given.name == parameter.name)
                .map(|given| &given.argument)
                .ok_or_else(|| {
                    subject.invalid(format!(
                        "the parameter `{}` of {subject} is not set",
                        parameter.name
                    ))
                })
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
    signature
        .parameters
        .iter()
        .zip(settings)
        .map(
            |(parameter, setting)| match (parameter.direction, setting) {
                (_, Setting::Tensor(tensor)) => Ok(ParameterArgument::Tensor(tensor)),
                (Direction::In, Setting::Shared(Argument::Value(value))) => {
                    Ok(ParameterArgument::Value(value))
                }
                (direction, Setting::Shared(argument)) => {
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

/// Checks that each argument and the tensor of the result fit the type of
/// their parameter or of the return value: first that every tensor belongs to
/// the device and every element or value has the right type, then the shape
/// of every tensor.
fn check_types<B>(
    signature: &Signature,
    arguments: &[ParameterArgument<'_, B>],
    result: Option<&View<'_, B>>,
) -> Result<()> {
    let subject = Subject::Function(&signature.name);
    let mut tensors = Vec::new();
    for (parameter, argument) in signature.parameters.iter().zip(arguments) {
        let ty = Parts::of(&parameter.ty);
        let what = format!("the parameter `{}`", parameter.name);
        match argument {
            ParameterArgument::Value(value) => check_value(subject, &what, &value.ty, &ty)?,
            ParameterArgument::Tensor(tensor) => tensors.push((what, *tensor, ty)),
        }
    }
    if let Some((tensor, ty)) = result.zip(signature.result.as_ref()) {
        tensors.push(("the result".to_owned(), tensor, Parts::of(ty)));
    }
    for (what, tensor, ty) in &tensors {
        if !tensor.bound.on_device {
            return Err(subject.invalid(format!(
                "the tensor for {what} of {subject} belongs to another device"
            )));
        }
        check_element(subject, what, &tensor.bound.element, ty)?;
    }
    for (what, tensor, ty) in &tensors {
        let dims = ty.dims();
        if tensor.shape != dims {
            return Err(subject.invalid(format!(
                "{what} of {subject} has the Slang type `{}`, which takes a tensor of the shape {dims:?}, and the tensor has the shape {:?}",
                ty.name(),
                tensor.shape
            )));
        }
    }
    Ok(())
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

/// One storage buffer of a generated kernel.
#[derive(Clone, Debug)]
struct Storage {
    /// What the buffer is bound to, for a message.
    what: String,
    /// The size of the whole buffer in bytes, or `None` when it overflows.
    size: Option<u64>,
    identity: usize,
    written: bool,
}

impl Storage {
    fn new<B>(what: String, bound: &Bound<B>, written: bool) -> Self {
        Self {
            what,
            size: bound
                .len
                .checked_mul(bound.stride)
                .and_then(|size| u64::try_from(size).ok()),
            identity: bound.identity,
            written,
        }
    }
}

/// Returns the storage buffers of a call: one for each tensor, for the
/// result, and for each buffer that is bound to a global parameter. The call
/// cannot tell whether the function writes a global one, whose access only
/// the compiled kernel shows.
fn storage<B, V, S, A>(
    signature: &Signature,
    arguments: &[ParameterArgument<'_, B>],
    result: Option<&View<'_, B>>,
    globals: &[GlobalArgument<'_, B, V, S, A>],
) -> Vec<Storage> {
    let tensors =
        signature.parameters.iter().zip(arguments).filter_map(
            |(parameter, argument)| match argument {
                ParameterArgument::Value(_) => None,
                ParameterArgument::Tensor(tensor) => Some(Storage::new(
                    format!("the parameter `{}`", parameter.name),
                    &tensor.bound,
                    parameter.direction != Direction::In,
                )),
            },
        );
    let result = result.map(|tensor| Storage::new("the result".to_owned(), &tensor.bound, true));
    let globals = globals
        .iter()
        .filter_map(|(path, argument)| match argument {
            Argument::Buffer(bound) => Some(Storage::new(
                format!("the global parameter `{path}`"),
                bound,
                false,
            )),
            _ => None,
        });
    tensors.chain(result).chain(globals).collect()
}

/// Checks that a device that binds at most `max_count` storage buffers to one
/// kernel, each of at most `max_size` bytes, can bind `buffers`, and that no
/// buffer that the call writes is among them twice.
fn check_storage(
    subject: Subject<'_>,
    buffers: &[Storage],
    max_count: u32,
    max_size: u64,
) -> Result<()> {
    if !u32::try_from(buffers.len()).is_ok_and(|count| count <= max_count) {
        return Err(subject.invalid(format!(
            "the call of {subject} binds {} storage buffers, one for each tensor and each buffer of a global parameter, and the device allows {max_count}",
            buffers.len()
        )));
    }
    if let Some(buffer) = buffers
        .iter()
        .find(|buffer| buffer.size.is_none_or(|size| size > max_size))
    {
        let size = buffer
            .size
            .map_or_else(|| "too many".to_owned(), |size| size.to_string());
        return Err(subject.invalid(format!(
            "the buffer for {} of {subject} has {size} bytes, and the device can bind at most {max_size} bytes",
            buffer.what
        )));
    }
    for (position, first) in buffers.iter().enumerate() {
        if let Some(second) = buffers
            .iter()
            .skip(position + 1)
            .find(|second| second.identity == first.identity && (first.written || second.written))
        {
            return Err(subject.invalid(format!(
                "one buffer is given for {} and for {} of {subject}, and the call writes it, so give separate buffers",
                first.what, second.what
            )));
        }
    }
    Ok(())
}

/// Returns the arguments of the parameters that a generated kernel declares,
/// with their paths, for a call of one element.
fn kernel_arguments<B: Clone, V, S, A>(
    subject: Subject<'_>,
    arguments: &[ParameterArgument<'_, B>],
    result: Option<&View<'_, B>>,
) -> Result<Vec<KernelArgument<B, V, S, A>>> {
    let uint = |value: u32| Argument::Value(marshal(&value));
    let mut bound = vec![
        (COUNT.to_owned(), uint(1)),
        (ROW.to_owned(), uint(GROUP_SIZE)),
    ];
    let mut tensors = Vec::new();
    for (position, argument) in arguments.iter().enumerate() {
        let slot = Slot::Argument(position);
        match argument {
            ParameterArgument::Value(value) => {
                bound.push((slot.value(), Argument::Value(field_value(value))));
            }
            ParameterArgument::Tensor(tensor) => tensors.push((slot, *tensor)),
        }
    }
    tensors.extend(result.map(|tensor| (Slot::Result, tensor)));
    for (slot, tensor) in tensors {
        let index = |value: usize| {
            u32::try_from(value).map_err(|error| {
                subject
                    .invalid(format!(
                        "a tensor of {subject} has the offset or stride {value}, which a kernel cannot index with"
                    ))
                    .with_source(error)
            })
        };
        let strides = tensor
            .strides
            .iter()
            .copied()
            .map(index)
            .collect::<Result<Vec<u32>>>()?;
        bound.push((slot.offset(), uint(index(tensor.offset)?)));
        if !strides.is_empty() {
            bound.push((slot.strides(), Argument::Value(marshal_uints(&strides))));
        }
        bound.push((slot.buffer(), Argument::Buffer(tensor.bound.clone())));
    }
    Ok(bound)
}

/// Returns the value of the field that carries `value`, in which a `bool` is
/// a `uint` of 0 or 1, the scalar as which a `bool` is marshalled.
fn field_value(value: &Marshalled) -> Marshalled {
    let mut value = value.clone();
    if value.ty == scalar_type(Scalar::Bool) {
        value.ty = scalar_type(Scalar::Uint32);
    }
    value
}

#[cfg(test)]
mod tests;
