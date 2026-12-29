//! Runs Slang compute kernels and draws with Slang shaders on the GPU from
//! Rust.
//!
//! [Slang](https://shader-slang.org) is a language for shaders, the programs
//! that run on a graphics processing unit (GPU). This crate is the
//! high-level library of this repository. It compiles Slang through
//! [`slang-compiler`](slang_compiler), the safe wrappers over the Slang
//! compiler, and runs the result on the GPU through one of two backends:
//! [wgpu](https://wgpu.rs), a graphics library for Vulkan, Direct3D 12, and
//! Metal, by default, or slang-rhi, the render hardware interface of Slang,
//! with the feature `rhi`. Use this crate to run compute kernels, to draw
//! triangles into a texture, and, with the feature `rhi`, to trace rays. With
//! the features `cuda` and `cpu`, the crate also runs compute kernels through
//! CUDA on an NVIDIA GPU and on the central processing unit (CPU), as
//! [`DeviceType`] states. Use `slang-compiler` alone to compile or inspect
//! shaders without a GPU.
//!
//! [`Device::new`] creates a [`Device`], the connection to one adapter, a
//! GPU or a software implementation of one, on the adapter that
//! [`DeviceOptions`] selects. [`Device::load_module`] compiles a Slang module
//! and prepares each of its compute entry points as a [`Kernel`], which
//! [`Module::kernel`] looks up by name, and [`RenderPipeline::new`]
//! creates a [`RenderPipeline`] from a vertex and a fragment entry point of
//! a module. A [`Buffer`] holds elements on the GPU, a [`Texture`] holds an
//! image in a [`TextureFormat`], and a [`Sampler`] states how a shader reads
//! a texture. [`Kernel::call`] starts a [`Call`] and [`RenderPipeline::draw`]
//! starts a [`Draw`]. Each sets the parameters of its shader by name, checks
//! every argument against them before any work reaches the GPU, and then
//! runs the kernel or draws. [`Buffer::read`] and [`Texture::read`] wait for
//! the GPU and copy the results back. [`Module::function`] looks up a
//! [`Function`], a plain function of the module that is no entry point, which
//! a [`FunctionCall`] runs with plain values and with [`Tensor`] values as
//! its arguments, or differentiates, as
//! [Functions and gradients](#functions-and-gradients) describes. Every
//! failure is an [`Error`], whose [`Error::kind`] says what went wrong.
//!
//! [`Module::diagnostics`] and [`Error::diagnostics`] return the
//! [`Diagnostics`](slang_compiler::Diagnostics) of `slang-compiler`. This crate
//! re-exports `slang-compiler`, so a program reaches the matching version as
//! `slango::slang_compiler` without a dependency of its own.
//!
//! A [`Device`], a [`Module`], a [`Kernel`], a [`RenderPipeline`], a
//! [`Buffer`], a [`Texture`], a [`Sampler`], a [`Function`], a [`Tensor`], a
//! [`CooperativeVectorMatrix`], a [`Blas`], a [`Tlas`], a
//! [`RayTracingPipeline`], a [`RayTracingPipelineBuilder`], a
//! [`ResourceTable`], an [`Adam`], a [`Call`], a [`Draw`], a [`Trace`], a
//! [`FunctionCall`], a [`Batch`], a [`Submission`], a [`Readback`], a
//! [`GpuTimer`], a [`LinkSession`], and a [`LinkModule`] hold GPU objects or
//! objects of the Slang compiler, so none of them is [`Send`] or [`Sync`], and
//! each stays on the thread that created its [`Device`]. A program sends
//! results to other threads as plain data. An [`Error`], an [`ErrorKind`], the
//! options structs, the enumerations, and the handles of a table are [`Send`]
//! and [`Sync`].
//!
//! A [`Device`], a [`Module`], a [`Kernel`], a [`RenderPipeline`], a
//! [`Buffer`], a [`Texture`], a [`Sampler`], a [`Function`], a [`Tensor`], a
//! [`CooperativeVectorMatrix`], a [`Blas`], a [`Tlas`], a
//! [`RayTracingPipeline`], a [`LinkSession`], and a [`LinkModule`] are cheap to
//! clone. With the feature `wgpu`, the crate loads every shader through wgpu's
//! validated path. It contains no unsafe code, which says nothing about the
//! shaders: with the features `cpu` and `cuda`, they run like native code, as
//! [Trust in shaders on the CPU and CUDA](#trust-in-shaders-on-the-cpu-and-cuda)
//! states.
//!
//! # Examples
//!
//! This example creates a device on the adapter that the backend chooses,
//! loads the module in `scale.slang`, and runs its kernel `scale` over a
//! buffer of four numbers. The file holds this Slang source:
//!
//! ```slang
//! RWStructuredBuffer<float> data;
//! uniform float factor;
//! uniform uint count;
//!
//! [shader("compute")]
//! [numthreads(64, 1, 1)]
//! void scale(uint3 id : SV_DispatchThreadID)
//! {
//!     if (id.x < count) { data[id.x] *= factor; }
//! }
//! ```
//!
//! The program sets the two uniforms, binds the buffer, runs the kernel on
//! four threads, and reads the result back. It needs a GPU driver or a
//! software driver at run time, so it is compiled but not run:
//!
//! ```no_run
//! use slango::{Buffer, Device, DeviceOptions};
//!
//! let device = Device::new(&DeviceOptions::default())?;
//! let module = device.load_module("/tmp/shaders/scale.slang")?;
//! let scale = module.kernel("scale")?;
//! let data = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0, 4.0])?;
//! scale
//!     .call()
//!     .set("factor", 2.0_f32)
//!     .set("count", 4_u32)
//!     .bind("data", &data)
//!     .dispatch([4, 1, 1])?;
//! let result: Vec<f32> = data.read()?;
//! assert_eq!(result, [2.0, 4.0, 6.0, 8.0]);
//! # Ok::<(), slango::Error>(())
//! ```
//!
//! This example draws a texture of two by two pixels onto a quad that
//! covers a target of 64 by 64 pixels. The file `quad.slang` holds this
//! Slang source:
//!
//! ```slang
//! struct VIn { float2 position : POSITION; float2 uv : TEXCOORD0; };
//! struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };
//!
//! uniform float4x4 transform;
//! Texture2D<float4> image;
//! SamplerState imageSampler;
//!
//! [shader("vertex")]
//! VOut vsMain(VIn input)
//! {
//!     VOut output;
//!     output.position = mul(transform, float4(input.position, 0.0, 1.0));
//!     output.uv = input.uv;
//!     return output;
//! }
//!
//! [shader("fragment")]
//! float4 fsMain(VOut input) : SV_Target
//! {
//!     return image.Sample(imageSampler, input.uv);
//! }
//! ```
//!
//! The program creates the pipeline, the vertex buffers, the index buffer,
//! the texture, the sampler, and the target, draws the two triangles of the
//! quad through the index buffer with the identity transform, and reads the
//! target back. Its upper-left pixel shows the upper-left pixel of the
//! texture, which is red. It needs a GPU driver or a software driver at run
//! time, so it is compiled but not run:
//!
//! ```no_run
//! use slango::{
//!     Buffer, ColourFormat, Device, DeviceOptions, RenderPipeline, RenderPipelineOptions,
//!     Sampler, SamplerOptions, Texture, TextureFormat,
//! };
//!
//! let device = Device::new(&DeviceOptions::default())?;
//! let module = device.load_module("/tmp/shaders/quad.slang")?;
//! let options = RenderPipelineOptions::default();
//! let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
//! let corners = [[-1.0_f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
//! let positions = Buffer::from_slice(&device, &corners)?;
//! let uvs = Buffer::from_slice(&device, &[[0.0_f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]])?;
//! let indices = Buffer::from_slice(&device, &[0_u32, 1, 2, 0, 2, 3])?;
//! let red_and_blue = [[255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 255, 255], [255, 0, 0, 255]];
//! let image = Texture::from_pixels(&device, [2, 2], ColourFormat::Rgba8Unorm, &red_and_blue)?;
//! let sampler = Sampler::new(&device, &SamplerOptions::default())?;
//! let target = Texture::zeroed(&device, [64, 64], TextureFormat::Rgba8Unorm)?;
//! let identity = [
//!     [1.0_f32, 0.0, 0.0, 0.0],
//!     [0.0, 1.0, 0.0, 0.0],
//!     [0.0, 0.0, 1.0, 0.0],
//!     [0.0, 0.0, 0.0, 1.0],
//! ];
//! pipeline
//!     .draw()
//!     .set("transform", identity)
//!     .texture("image", &image)
//!     .sampler("imageSampler", &sampler)
//!     .vertex("input.position", &positions)
//!     .vertex("input.uv", &uvs)
//!     .target(&target)
//!     .clear([0.0, 0.0, 0.0, 1.0])
//!     .submit_indexed(&indices, 6)?;
//! let pixels: Vec<[u8; 4]> = target.read()?;
//! assert_eq!(pixels[0], [255, 0, 0, 255]);
//! # Ok::<(), slango::Error>(())
//! ```
//!
//! The package `slang-rust-examples` in the repository of this crate holds
//! seven complete programs:
//!
//! - `compile-and-reflect` compiles a Slang file and prints its entry points
//!   and parameters with `slang-compiler` alone.
//! - `compute-kernel` runs a kernel with two input buffers, an output buffer,
//!   and two `uniform` values, then calls a plain function with tensors of
//!   different shapes and computes its gradients, and checks every result
//!   against the same computation on the CPU.
//! - `windowed-renderer` draws a rotating textured quad into a window and
//!   loads its shader again whenever the file changes.
//! - `shader-playground` shows what a shader draws in a Slint window with two
//!   sliders, through the crate `slang-slint`, and also reloads its shader.
//! - `typed-kernel` runs a kernel through the typed bindings that the macro
//!   `shader!` of the crate `slango-macros` generates, and checks its
//!   results.
//! - `fit-function` trains a small neural network with [`Adam`] until it fits
//!   a function, and checks its final loss.
//! - `path-tracer`, which builds with the feature `rhi` only, renders a room
//!   with a light and a sphere by path tracing, either through a ray tracing
//!   pipeline or with the ray queries of a kernel, and writes the image to a
//!   PNG file.
//!
//! # Parameters
//!
//! A kernel is a function of the module marked `[shader("compute")]`, and
//! the crate supports these parameters of a kernel:
//!
//! - `StructuredBuffer<T>` and `RWStructuredBuffer<T>`, to which a call binds
//!   a [`Buffer`] of the matching [`Element`] type.
//! - `Texture2D`, `Texture2DArray`, `Texture3D`, `TextureCube`, and
//!   `TextureCubeArray`, whose elements are `float`, `int`, or `uint` or
//!   vectors of them, to which a call binds a [`Texture`] of the shape and the
//!   numbers of the parameter. A kernel has no derivatives, so it samples a
//!   texture with an explicit level of detail, such as
//!   `image.SampleLevel(sampler, uv, 0)`, or reads a pixel with `image.Load`.
//!   With the feature `rhi`, a parameter whose elements are integers names the
//!   format of a texture that has fewer than 32 bits for each channel, such as
//!   `[format("rgba8ui")] Texture2D<uint4>` for [`TextureFormat::Rgba8Uint`],
//!   because Slang otherwise gives it a format of 32 bits, and Vulkan leaves
//!   the values that a shader reads undefined. With the feature `wgpu`, a
//!   kernel that uses a `Texture2DArray` in one of two ways does not load, as
//!   [Functions and gradients](#functions-and-gradients) describes.
//! - `RWTexture2D`, `RWTexture2DArray`, and `RWTexture3D` of the same elements,
//!   to which a call binds one mip level of a [`Texture`] that
//!   [`TextureOptions::with_storage`] lets a shader write. They need the feature
//!   `rhi`. An attribute such as `[format("rgba16f")]` lets the parameter take
//!   that format only. Without it, a parameter of `float` elements takes every
//!   floating-point format. Slang gives a format to integers with 1, 2, or 4
//!   components and to elements with the modifier `unorm` or `snorm`:
//!   `RWTexture2D<uint4>` takes [`TextureFormat::Rgba32Uint`] only, and
//!   `RWTexture2D<unorm float4>` takes [`TextureFormat::Rgba8Unorm`] only.
//! - `SamplerState` and `SamplerComparisonState`, to which a call binds a
//!   [`Sampler`]. [`SamplerOptions`] states which textures a shader may sample
//!   with it.
//! - Plain values of the types `bool`, `int`, `uint`, and `float`, as
//!   scalars, vectors, matrices, arrays of fixed length, and structures of
//!   them, declared as `uniform` globals, as `uniform` parameters of the
//!   entry point, or as fields of a `ConstantBuffer`, a `cbuffer`, or a
//!   `ParameterBlock`, which a call sets from the Rust types that [`Value`]
//!   lists.
//! - Pointers, such as `uniform float* values;`, as plain values are declared,
//!   to which a call gives the address of a [`Buffer`] with
//!   [`Call::address`]. They need the feature `rhi` and a device of Vulkan,
//!   CUDA, or the CPU, and a shader is
//!   [trusted with them](#pointers-in-a-shader).
//! - `ByteAddressBuffer` and `RWByteAddressBuffer`, to which
//!   [`Call::cooperative_vector_matrix`] binds a [`CooperativeVectorMatrix`]
//!   and nothing else, on a device with [cooperative
//!   vectors](#cooperative-vectors).
//! - System values such as `SV_DispatchThreadID`, which the GPU provides.
//!
//! A `Tuple` is no such parameter, because its fields have no names. Declare
//! a structure instead.
//!
//! The vertex and fragment entry points of a render pipeline, functions
//! marked `[shader("vertex")]` and `[shader("fragment")]`, support these
//! parameters:
//!
//! - The parameters of a kernel above, except pointers, `uniform` parameters
//!   of an entry point, and buffers for a cooperative vector matrix. The two
//!   entry points share the global parameters, constant buffers, parameter
//!   blocks, textures, and samplers of the module, and each binding is visible
//!   to the entry points that use it.
//! - Vertex attributes, the inputs of the vertex entry point of the types
//!   `int`, `uint`, and `float` and their vectors of 2 to 4 components, as
//!   separate parameters or as the fields of a structure, to which a draw
//!   gives a [`Buffer`] of the matching [`VertexElement`], such as
//!   `[f32; 3]` for a `float3`. An integer varying, an output of the vertex
//!   entry point, needs `nointerpolation`.
//! - System values such as `SV_Position`, `SV_VulkanVertexID`, and
//!   `SV_VulkanInstanceID`, which the GPU provides. With the feature `rhi`
//!   on Direct3D 12, a vertex entry point that reads `SV_VulkanVertexID` or
//!   `SV_VulkanInstanceID` fails with [`ErrorKind::Compile`], as
//!   [Choosing a backend](#choosing-a-backend) describes.
//!
//! The load of a module fails with [`ErrorKind::UnsupportedParameter`] when a
//! kernel has any other parameter, such as a `Texture1D`, a `Texture2DMS`, a
//! `Sampler2D`, an array of textures, a `double`, or an array of structures. The
//! creation of a render pipeline fails with the same kind when one of its
//! entry points has such a parameter or `uniform` parameters of its own. With
//! the feature `wgpu`, the load fails with [`ErrorKind::Unsupported`] when a
//! kernel has `uniform` parameters of its entry point and the device cannot
//! receive them, and the load and the creation fail with
//! [`ErrorKind::UnsupportedShader`] when wgpu rejects the compiled form of an
//! entry point, or the two entry points of a render pipeline together, such as
//! when their varyings do not match. The feature `rhi` refuses a few more
//! parameters, which [Choosing a backend](#choosing-a-backend) lists, and a
//! device of the type `Cpu` or `Cuda` refuses a resource in the memory of a
//! buffer, as [Pointers in a shader](#pointers-in-a-shader) describes.
//!
//! # Functions and gradients
//!
//! A module needs no entry point for a program to run its code on the GPU.
//! [`Module::function`] looks up a plain function by its name, and
//! [`Function::call`] starts a [`FunctionCall`], which sets every parameter
//! by name. An `in` parameter takes a plain value or a [`Tensor`], a
//! multidimensional array of numbers on the GPU, and an `out` or `inout`
//! parameter takes a [`Tensor`], which the call writes. The call runs the
//! function once for each element of the shape of the call, which follows
//! from the shapes of the tensors as [`FunctionCall`] describes.
//! [`FunctionCall::evaluate`] returns the return values in a new tensor, and
//! [`FunctionCall::run`] writes them into a tensor of the program or discards
//! them.
//!
//! The crate generates a kernel around the function at the first call, which
//! takes the time of a compilation, and the module keeps the kernel for later
//! calls. Every name that the generated Slang source declares begins with
//! `slango_`, so a module that declares such a name can make the first call
//! fail with [`ErrorKind::Compile`].
//!
//! A program can also compute the gradient of a tensor, which holds, for each
//! element of the tensor, the derivative of a weighted sum of the results of a
//! call with respect to that element. The function has the attribute
//! `[Differentiable]` in its Slang source, [`Tensor::attach_gradient`]
//! attaches a tensor for the gradient to an argument, and
//! [`FunctionCall::backward`] adds the derivatives to it.
//!
//! The weights of the sum are the cotangents. [`FunctionCall::cotangent`]
//! gives the weight of each number that the function returns. For a function
//! that returns a `float`, a tensor of the shape `[]` that holds 1 gives the
//! gradient of the sum of the returned numbers.
//!
//! For an `out` or `inout` argument, the gradient of its tensor holds the
//! weights, and for an `inout` argument, the derivatives then replace them.
//! [`FunctionCall::backward`] fails with [`ErrorKind::InvalidArgument`] when
//! the call has neither a cotangent nor such a gradient. The example of that
//! method fits a number to data.
//!
//! The following Slang code compiles and then fails without an error, or
//! with an error that does not name the cause:
//!
//! - With the feature `wgpu`, a kernel or a function with a `continue` in a
//!   `for` loop never finishes, so the next read of a buffer or a tensor
//!   blocks forever. The rest of the loop body under the opposite condition
//!   avoids it. The array element in the second of these loops avoids the
//!   wrong values that [Choosing a backend](#choosing-a-backend) describes:
//!
//!   ```slang
//!   // Never finishes.
//!   float s = x;
//!   for (int i = 0; i < 4; i++) { if (i == 1) continue; s = s * x; }
//!
//!   // Finishes.
//!   float s[1] = { x };
//!   for (int i = 0; i < 4; i++) { if (i != 1) { s[0] = s[0] * x; } }
//!   ```
//!
//! - A gradient is wrong when a loop of the function runs more often than the
//!   `n` of its attribute `[MaxIters(n)]`. A larger `n` avoids it.
//! - A gradient is wrong when a `return` or a `break` leaves a `while` loop of
//!   the function early, and the result or another value used after the loop
//!   differs between that exit and the normal end of the loop. A `for` loop
//!   with the same `return` or `break` avoids it. A `bool` flag that ends the
//!   `while` loop avoids it as well, but a condition such as
//!   `s < 100 && !hit` can crash the compiler, while `(s < 100) & !hit`
//!   compiles.
//! - With the feature `wgpu`, wgpu rejects most kernels that call `bwd_diff`,
//!   the operator of Slang for a backward derivative, on a function with a
//!   loop. The load of the module, or the call of a plain function that uses
//!   `bwd_diff` in this way, fails with [`ErrorKind::UnsupportedShader`] and
//!   a message such as `Expression [31] can't be introduced`.
//!   [`FunctionCall::backward`] on the function itself avoids it.
//! - With the feature `rhi` on Direct3D 12, a call of a function can give a
//!   wrong result without an error, or fail with [`ErrorKind::Compile`], when
//!   its module declares a global `uniform` value. The cause is a defect of
//!   slang-rhi. Put the value into a field of a `ConstantBuffer` instead, and
//!   declare no global `uniform` in the module. A `ParameterBlock` beside the
//!   global `uniform` does not help here, because each call keeps its arguments
//!   in a `ConstantBuffer` of its own. In a test on WARP, the software adapter
//!   of Windows, the module also had a `ConstantBuffer` that the function did
//!   not use. The call returned `Ok` but wrote no result, so the output kept
//!   its old value.
//! - With the feature `wgpu` on macOS, a kernel or a function reads wrong
//!   values from an array in a constant buffer whose elements are smaller
//!   than 16 bytes, such as a `float s[4]` in a `cbuffer`, and from the
//!   fields after the array. An array of `float4` elements or a
//!   `StructuredBuffer` avoids it. The arguments of a [`FunctionCall`] are
//!   not affected.
//! - With the feature `wgpu` on Direct3D 12 and on Metal, a plain variable
//!   that a loop computes from something else that the loop changes, such as a
//!   sum of `a[j]` over the counter `j`, can get a wrong value without an
//!   error. [Choosing a backend](#choosing-a-backend) shows a way around it.
//! - With the feature `wgpu` on Direct3D 12 and on Metal, a kernel does not
//!   load when a loop keeps the result of an atomic operation for its next
//!   round, as the usual compare-exchange loop does. On Direct3D 12, the load
//!   fails with [`ErrorKind::UnsupportedShader`], and on Metal it panics. A
//!   loop that reads the value again in each round avoids it, as in the
//!   example of [`Call::gradient`].
//! - With the feature `wgpu` on Metal, an addition to a gradient could be
//!   lost without an error, both in [`FunctionCall::backward`] and in a kernel
//!   with a compare-exchange loop of its own. This follows from the source of
//!   naga, the shader translator inside wgpu, and was not observed. No way
//!   around it is known with that feature.
//! - With the feature `wgpu`, some reads of a pixel without a sampler stop the
//!   load of a module. These forms work, in which the last number is the mip
//!   level and `id` is the thread index, a `uint3`:
//!   - For a `Texture2D`, `image.Load(int3(id.xy, 0))`.
//!   - For a `Texture3D`, `image.Load(int4(id, 0))`.
//!   - For a `Texture2DArray`, `image.Load(int4(int2(id.xy), id.z, 0))`, or
//!     `image.Load(int4(p, 0, 0))` with a `uniform int2 p`. The first two
//!     coordinates come from an `int2`.
//!
//!   A subscript, such as `image[id.xy]` or `image[id]`, fails for all three with
//!   [`ErrorKind::UnsupportedShader`], or panics for a `Texture2DArray` as follows.
//!   When the code of the kernel has no `int2`, naga panics while the module loads
//!   for every other coordinate of a `Texture2DArray`, such as `int4(id, 0)` or the
//!   constant `int4(0, 0, 0, 0)`.
//! - With the feature `wgpu`, the load of a module fails with
//!   [`ErrorKind::UnsupportedShader`] when a kernel calls `GetDimensions` on a
//!   `Texture2DArray`. Pass the sizes as `uniform` values instead.
//!
//! # Linking user modules
//!
//! A program whose users write Slang code of their own, such as the material
//! of a renderer, combines that code with its shaders through a
//! [`LinkSession`]. The session loads each file as a [`LinkModule`], and
//! [`LinkSession::link`] makes an ordinary [`Module`] of the ones that it
//! lists. [`LinkOptions`] gives the types for generic entry points and the
//! types between which a shader chooses at run time. A type or a constant that
//! a shader declares as `extern` and a user's file defines as `export` needs
//! no option.
//!
//! The session keeps its loaded modules, so a link with one more file does not
//! compile the shaders of the program again. The example of [`LinkSession`]
//! links a kernel with a type of another module.
//!
//! # Training a neural network
//!
//! Training needs gradients and an optimizer. A program attaches a gradient to
//! each tensor of parameters with [`Tensor::attach_gradient`] and gives these
//! tensors to [`Adam::new`].
//!
//! Each round of the training then does two things. It adds the derivative of
//! the error of the network with respect to each parameter to the gradients,
//! and it calls [`Adam::step`], which moves the parameters against their
//! gradients and sets the gradients to 0. The example of [`Adam`] is such a
//! loop, which fits a line to three points.
//!
//! What adds to the gradients depends on where the parameters are:
//!
//! - When they are arguments of a `[Differentiable]` function,
//!   [`FunctionCall::backward`] adds to their gradients.
//! - When they sit in a global buffer, as the weights of a network usually
//!   do, a kernel of the program calls `bwd_diff`, the operator of Slang for
//!   a backward derivative, and adds to the gradients itself.
//!   [`Call::gradient`] binds the gradient of a tensor to that kernel.
//!
//! The layers of a network can come from three places:
//!
//! - Plain Slang runs on both backends and on every device type. A layer is a
//!   function with a derivative written by hand, which reads its weights from
//!   a buffer and adds to their gradient.
//! - [Cooperative vectors](#cooperative-vectors) multiply with the whole
//!   matrix of a layer in one operation. They need the feature `rhi` and a
//!   Vulkan device for which [`CooperativeVectorSupport::training`] returns
//!   `true`. The matrix holds 16-bit numbers, while [`Adam`] keeps the
//!   weights in a [`Tensor`] of `f32`, so each round converts between the
//!   two, as [`CooperativeVectorMatrix`] describes.
//! - [Slang's neural module](#slangs-neural-module) has ready-made layers. It
//!   trains on Vulkan and CUDA with the feature `neural`, and Slang marks it
//!   experimental. A layer reads its weights and adds to their gradient
//!   through pointers, so [`Call::address`] binds the buffers of both, which
//!   [`Tensor::buffer`] returns, in place of [`Call::gradient`].
//!
//! The example `fit-function` trains one network in two modes: `plain`, with
//! layers of plain Slang, and `cooperative`, in which one layer uses
//! cooperative vectors.
//!
//! # Cooperative vectors
//!
//! A cooperative vector is a vector that a kernel multiplies with a whole
//! matrix in one operation, on GPU hardware made for neural networks. The
//! crate offers them on the backend `rhi` on a Vulkan device with the
//! extension `VK_NV_cooperative_vector`, as
//! [`Device::cooperative_vector_support`] reports. A program keeps the matrix
//! in a [`CooperativeVectorMatrix`], which [`CooperativeVectorMatrix::load`]
//! fills from a [`Tensor`] and which [`Call::cooperative_vector_matrix`]
//! binds. The same type collects the gradient of the matrix when a kernel
//! trains it, and [`CooperativeVectorMatrix`] lists the steps of the training.
//!
//! On every other device and on the backend `wgpu`,
//! [`CooperativeVectorMatrix::zeroed`] fails with [`ErrorKind::Unsupported`],
//! and so does [`Module::kernel`] for a kernel that uses cooperative vectors,
//! while the other kernels of its module load. On a device that offers them,
//! [`Module::kernel`] fails in the same way for a kernel with a product of
//! types that the device does not list, such as one with a matrix of `float`.
//!
//! A render or ray tracing pipeline whose entry points use cooperative
//! vectors fails with [`ErrorKind::UnsupportedParameter`].
//!
//! Three device types differ, because Slang has no cooperative vectors for
//! them:
//!
//! - On a Direct3D 12 or CPU device, an entry point that multiplies a matrix
//!   with a cooperative vector makes the load of the whole module fail with
//!   [`ErrorKind::Compile`], whatever the stage of the entry point is. On a
//!   CUDA device, a kernel that does so with the matrix of a structured
//!   buffer has the same effect. Keep such entry points in a module of their
//!   own.
//! - On a Direct3D 12, CPU, or CUDA device, cooperative vectors without a
//!   product become plain vectors. The kernels that use them run there, and
//!   on Direct3D 12 also the render and ray tracing pipelines.
//!
//! # Bindless resources
//!
//! A shader can pick a buffer, a texture, a sampler, or an acceleration
//! structure while it runs, such as the texture of the material that a ray
//! hits. A program adds the resources to a [`ResourceTable`], which returns a
//! small handle for each, and the shader declares each as a
//! `DescriptorHandle<T>`:
//!
//! - A [`Buffer`] holds handles, such as a `Buffer<TextureHandle>`, or structs
//!   that `slango-macros` generates with handles as fields.
//! - [`Call::handle`], [`Draw::handle`], and [`Trace::handle`] set one handle
//!   among the parameters.
//! - [`Call::resources`], [`Draw::resources`], and [`Trace::resources`] attach
//!   the table.
//!
//! The crate checks the handles that the program writes, and
//! [`Call::resources`] lists what the shader has to keep to. The tables need
//! the feature `rhi` and a device for which [`Device::supports_bindless`]
//! returns `true`. Elsewhere, [`ResourceTable::new`] and [`Module::kernel`] for
//! a kernel that reaches a resource through a handle fail with
//! [`ErrorKind::Unsupported`].
//!
//! On Direct3D 12, the tables have been tested only with WARP, the software
//! adapter of Windows. In the WARP of Windows with the file version
//! 10.0.26100.33648 and in version 1.0.13 of the `NuGet` package
//! `Microsoft.Direct3D.WARP`, closest-hit and miss shaders read 0 through every
//! handle, without an error. The changelog of version 1.0.14 names a fix for hit,
//! miss, and intersection shaders. The crate does not guard against the defect,
//! so bind the resources that these shaders read as parameters on an older WARP.
//! For tests, the `d3d10warp.dll` of version 1.0.14 or later beside the
//! executable also avoids it, but the licence of the package forbids its
//! distribution.
//!
//! # Limits
//!
//! The crate has these limits:
//!
//! - It runs the compute, vertex, fragment, and ray tracing entry points that
//!   a module declares, and the plain functions that [`Module::function`]
//!   finds.
//! - With the feature `wgpu`, it compiles every entry point to SPIR-V and
//!   loads it through wgpu's validated path, so it rejects what naga, the
//!   shader translator inside wgpu, rejects, with
//!   [`ErrorKind::UnsupportedShader`]. naga rejects, among other constructs,
//!   an array of buffers or of textures, a call of `frexp`, and
//!   `SV_VertexID` and `SV_InstanceID`, in place of which a vertex entry
//!   point reads `SV_VulkanVertexID` and `SV_VulkanInstanceID`.
//! - One draw is one render pass with one draw command and one colour
//!   target, a [`Texture`] of a colour format of [`TextureFormat`], and at
//!   most one depth target of the format [`TextureFormat::Depth32Float`]. The
//!   draw clears the targets first or keeps their contents.
//! - Each vertex attribute takes its own vertex buffer, at offset 0 with
//!   the size of one element as its stride, so the device's limit on vertex
//!   buffers bounds the attributes of a vertex entry point: with the
//!   feature `wgpu`, those that it uses, 8 by default, and with the feature
//!   `rhi`, all that it declares.
//! - Every pipeline draws a list of triangles with one sample per pixel. The
//!   crate offers no multisampling.
//! - A draw draws into one mip level of a two-dimensional texture, and not into
//!   a layer of an array, a cube, or a three-dimensional texture. A copy of a
//!   level through [`Texture::read_level`] and [`Texture::write_level`] moves
//!   a drawn image into one.
//! - A call that binds one mip level of a texture both to a parameter that
//!   shaders only read and to one that they write fails with
//!   [`ErrorKind::InvalidArgument`], also when the shader reads one layer and
//!   writes another, because a handle to a level covers all of its layers.
//! - In a structure that inherits from another one, a field of the base has
//!   the name `$base` in its path, such as `t.$base.x` for `uniform S t;`.
//!
//! # Conventions of a draw
//!
//! The draws follow the conventions of wgpu on every backend. The y axis of
//! a position in clip space points up, so (-1, 1) is the upper-left corner
//! of the target, and a depth from 0.0, the nearest, to 1.0, the farthest,
//! is drawn, while a depth outside that range is clipped. The one exception
//! is the feature `rhi` on Vulkan, which draws the part of a triangle
//! outside that range with its depth clamped to it. A triangle whose
//! vertices appear counter-clockwise on the target faces the viewer. The
//! texture coordinates (0, 0) address the upper-left pixel of a texture. A
//! matrix is set as its rows, so a transform written in Rust as rows works
//! with `mul(transform, position)` in Slang. A math library that stores a
//! matrix as its columns needs `mul(position, transform)` or a transpose.
//!
//! # Ray tracing
//!
//! Ray tracing runs on the backend `rhi`, on a device that offers what
//! [`Device::ray_tracing_support`] reports. A program builds each
//! bottom-level acceleration structure, a [`Blas`], from triangles,
//! axis-aligned boxes, spheres, or linear swept spheres in host memory with
//! [`Blas::new`], and a top-level one, a [`Tlas`], from [`Instance`] values of
//! them with [`Tlas::new`]. It can update and compact both. After an update of
//! a [`Blas`], it updates each [`Tlas`] that names the [`Blas`], or builds it
//! again, before the next trace. It traces a [`Tlas`] in one of two ways:
//!
//! - A kernel with ray queries, whose `RaytracingAccelerationStructure`
//!   parameter [`Call::tlas`] binds.
//! - A [`RayTracingPipeline`], which [`RayTracingPipeline::builder`] builds
//!   from ray generation, miss, and callable entry points and [`HitGroup`]
//!   values, and whose [`Trace`] sets the parameters by name and dispatches
//!   rays.
//!
//! Spheres, linear swept spheres, and opacity micromaps, which give the parts
//! of a triangle their opacity, are each an optional feature of a device.
//! [`BlasGeometry::spheres`], [`BlasGeometry::linear_swept_spheres`], and
//! [`BlasGeometry::with_opacity_micromap`] describe them. A pipeline states
//! which of them it traces with [`RayTracingPipelineBuilder::flags`].
//!
//! On Vulkan, spheres and linear swept spheres need the extension
//! `VK_NV_ray_tracing_linear_swept_spheres`. No Direct3D 12 device and no CPU
//! device of this crate offers them or opacity micromaps. This project has not
//! run spheres or linear swept spheres on Vulkan hardware. The way to trace
//! them without the extension is a CUDA device with OptiX, with the feature
//! `optix`.
//!
//! On a CUDA device, every ray misses a [`Blas`] of linear swept spheres that
//! was built with [`BuildPreference::FastBuild`], without an error. Build it
//! with the default, [`BuildPreference::FastTrace`].
//!
//! Other options of a [`Blas`] of linear swept spheres, and any options of one
//! of spheres, may also lead to a wrong trace on a CUDA device. The cause may
//! be that slang-rhi creates the built-in intersection of both geometries
//! without build flags, while each preference, an allowed update, and an
//! allowed compaction set a build flag of the structure. The crate does not
//! guard against either case.
//!
//! On WARP, the software adapter of Windows, rays can miss geometry of a
//! compacted copy of a [`Blas`] or a [`Tlas`] after an update of the copy,
//! without an error. On that adapter, do not compact a structure that the
//! program updates. Hardware adapters are not known to be affected, but none
//! was tested on Direct3D 12.
//!
//! Slang reports neither the size of a ray payload nor that of hit
//! attributes, so a pipeline states both. On Direct3D 12, a payload
//! structure carries the attribute `[raypayload]`, as
//! [`RayTracingPipelineBuilder::max_payload_size`] describes. The example
//! `path-tracer` traces one scene in both ways.
//!
//! # Batches
//!
//! A [`Batch`] submits several commands to the GPU at once, in the order in
//! which the program recorded them. Batches need the feature `rhi`. With the
//! feature `wgpu`, [`Device::batch`] fails with [`ErrorKind::Unsupported`].
//!
//! [`Call::record`], [`Draw::record`], and [`Trace::record`] add a command to
//! a batch where [`Call::dispatch`], [`Draw::submit`], and
//! [`Trace::dispatch`] submit it alone. A batch also offers these calls:
//!
//! - [`Batch::read_back`] copies a buffer, and [`Readback::try_read`] returns
//!   the elements once the GPU has finished, without waiting for it.
//! - [`Batch::time`] measures the time that the GPU takes for some of the
//!   commands.
//! - [`Batch::debug_group`] names some of the commands for a graphics
//!   debugger. On Vulkan, the names need [`DeviceOptions::debug_labels`].
//!
//! [`Batch::submit`] returns a [`Submission`], which tells whether the GPU has
//! finished and can wait for it, except on a CUDA device.
//!
//! This example runs two kernels in one batch, does other work on the host
//! until the result is there, and prints the time of the first kernel. It is
//! compiled but not run:
//!
//! ```no_run
//! use slango::{Buffer, Kernel, Result};
//!
//! fn run(blur: &Kernel, sharpen: &Kernel, image: &Buffer<f32>, work: fn()) -> Result<Vec<f32>> {
//!     let mut batch = image.device().batch()?;
//!     let ((), timer) = batch.time(|batch| {
//!         blur.call().bind("image", image).record(batch, [64, 64, 1])
//!     })?;
//!     sharpen.call().bind("image", image).record(&mut batch, [64, 64, 1])?;
//!     let readback = batch.read_back(image)?;
//!     batch.submit()?;
//!     loop {
//!         if let (Some(pixels), Some(time)) = (readback.try_read()?, timer.elapsed()?) {
//!             println!("blur took {time:?}");
//!             return Ok(pixels);
//!         }
//!         work();
//!     }
//! }
//! # let _ = run;
//! ```
//!
//! With the feature `rhi`, the GPU can also decide how much work a command
//! does. An indirect dispatch or draw, such as `Call::record_indirect`, reads
//! its counts from a buffer of [`DispatchArguments`], [`DrawArguments`], or
//! [`DrawIndexedArguments`] when it runs, so an earlier command can write
//! them. The crate cannot check these counts, so the program promises that
//! they are valid with the unsafe function `IndirectPromise::new`, whose
//! documentation lists the conditions.
//!
#![cfg_attr(
    all(feature = "unstable-wgpu-30", not(feature = "rhi")),
    doc = r"
# Drawing into a window

The crate draws into a texture and owns no window, surface, or frame
loop. A program that draws into a window creates the window, the wgpu
surface, and the wgpu device itself, and hands the device and its queue
to this crate with [`wgpu_30::from_device_and_queue`]. In each frame, it
wraps the view of the surface texture as a [`Texture`] with
[`wgpu_30::texture_from_view`], draws into it, and presents the frame with
wgpu. The example `windowed-renderer` does this with winit.
"
)]
//!
//! # Features
//!
//! The crate needs exactly one backend, so a build with neither `wgpu` nor
//! `rhi`, or with both, stops with a compile error that says so.
//!
//! - `wgpu`, on by default: runs every kernel and every draw on wgpu.
//! - `unstable-wgpu-30`, off by default: implies `wgpu` and adds the module
//!   `slango::wgpu_30`, the boundary to wgpu code of your own, such as the frame loop
//!   of a window. **The module and this feature are exempt from semantic
//!   versioning.** wgpu publishes a new major version every few months, and a
//!   minor release of this crate that moves to one removes both. A program
//!   that enables the feature therefore requires this crate with `~`, such as
//!   `~1.1`, and no other item of the crate names a type of wgpu.
//! - `rhi`, off by default: runs every kernel and every draw on slang-rhi,
//!   the render hardware interface of Slang, with Vulkan on Linux and
//!   Direct3D 12 on Windows on x86-64. It excludes `wgpu`, so a program
//!   turns the default features off to enable it, and it implies
//!   `vendored`. It builds Slang and slang-rhi from source, and the build
//!   stops on every other target. [Choosing a backend](#choosing-a-backend)
//!   says what else follows from it.
//! - `cuda`, off by default: implies `rhi` and adds `DeviceType::Cuda`,
//!   which runs kernels through CUDA on an NVIDIA GPU.
//! - `optix`, off by default: implies `cuda`, adds the field
//!   `DeviceOptions::optix_include_dir`, and runs ray tracing pipelines
//!   through OptiX on a device of the type `DeviceType::Cuda`. A program
//!   built with it holds code compiled from the OptiX headers of NVIDIA and
//!   takes on the terms of their licence, which the section "The OptiX
//!   headers" of the [crate documentation of
//!   slang-rhi-sys](https://g-whiz.github.io/slang-rust/slang_rhi_sys/#the-optix-headers)
//!   states.
//! - `cpu`, off by default: implies `rhi` and adds `DeviceType::Cpu`,
//!   which runs kernels on the central processing unit.
//! - `neural`, off by default: implies `rhi`, adds the field
//!   `DeviceOptions::neural`, and embeds the source of Slang's module
//!   `slang.neural` in the program, under the licence
//!   `Apache-2.0 WITH LLVM-exception`.
//!   [Slang's neural module](#slangs-neural-module) says what follows from
//!   it.
//! - `vendored`, off by default: enables the feature `vendored` of
//!   slang-compiler, so that a program that depends on this crate alone
//!   links a Slang built from source statically, in place of the Slang shared
//!   library of a Vulkan SDK. It adds and removes no item of the API. The
//!   crate documentation of slang-compiler says what that build needs.
//!
//! # Slang's neural module
//!
//! `slang.neural` is a module of Slang with the layers, activation functions,
//! and encodings of small neural networks that run inside a shader. With the
//! feature `neural`, a program opens a device with the option
//! `DeviceOptions::neural`, and every shader that it loads on that device
//! can import the module:
//!
//! ```slang
//! import slang.neural;
//! ```
//!
//! A layer reads its weights through a pointer, to which [`Call::address`]
//! gives the address of a [`Buffer`].
//!
//! Slang marks the module as experimental and warns against its use in
//! production, and the module can change with each version of Slang.
//!
//! The feature is off by default and implies `rhi`. The build joins the
//! source of the module from the Slang source tree that it links and embeds
//! it in the program. That source is under the licence
//! `Apache-2.0 WITH LLVM-exception`, while this crate is under
//! `MIT OR Apache-2.0`, so a program that is distributed carries the licence
//! of the module, as it does for the Slang that it links.
//!
//! The layers run on these devices:
//!
//! - On Vulkan and on CUDA, with their backward pass.
//! - On the CPU, without it: the load of a module with the backward pass of a
//!   layer fails with [`ErrorKind::Compile`].
//! - Not on Direct3D 12, for which Slang compiles no pointers.
//!   [`Device::new`] fails there with [`ErrorKind::Unsupported`] for the
//!   option.
//!
//! # Trust in shaders on the CPU and CUDA
//!
//! On a device of the type `Cpu` or `Cuda`, a shader runs like native code of
//! the process: on the CPU with everything that the process can reach, and on
//! CUDA with the memory of the process on the GPU. Whoever loads the Slang code
//! answers for its undefined behaviour, as for that of a C++ library. The crate
//! checks the parameters that Slang reflects, and not what the code does. Never
//! load Slang code that the program does not trust on such a device.
//!
//! Code can turn plain values into an address or a resource in forms that the
//! crate does not recognize. This list gives examples and is not complete,
//! because no reflection, metadata, or generated source shows every such form
//! reliably:
//!
//! - The generic loads of a byte-address buffer, of a type that holds a
//!   resource or an interface
//! - `reinterpret` and `bit_cast`
//! - Casts to a pointer
//! - `createDynamicObject`
//! - `__intrinsic_asm`
//!
//! # Pointers in a shader
//!
//! Neither this crate nor the device checks an access through a pointer, so a
//! shader has to stay within the buffer whose address it gets. A program sets a
//! pointer parameter only with [`Call::address`], which takes the address from a
//! [`Buffer`].
//!
//! The crate does not check a pointer that a shader reads from the contents of a
//! buffer, on Vulkan as little as on the devices of
//! [Trust in shaders](#trust-in-shaders-on-the-cpu-and-cuda), so the program has
//! to control what such a buffer holds.
//!
//! On a device of the type `Cpu` or `Cuda`, the crate refuses an entry point with
//! one of the parameter types below, whether or not its code uses the parameter.
//!
//! These types are refused anywhere in a parameter, also in an array, a
//! constant buffer, or a parameter block, and in memory that it leads to.
//! Slang reports a wrong size or place for them, so the shader would read values
//! from other places than the ones that the program set, and could follow plain
//! numbers as an address:
//!
//! - A `CoopVec`. Declare a structure with an array of the numbers instead, and
//!   set each element of the `CoopVec` from it in the shader.
//! - A `DifferentialPair<T>` or a `DifferentialPtrPair<T>`, also one of plain
//!   numbers. Declare a structure with separate fields of the types `T` and
//!   `T.Differential` instead, and make the pair in the shader, with `diffPair` or
//!   with the constructor of `DifferentialPtrPair`.
//! - Any other type of Slang itself that reflection shows as an empty structure of
//!   the size 0, such as a `NativeString`. Use a type that Slang describes instead.
//! - Any other value that reflection shows with the size 0 without describing its
//!   contents, such as an `OutputVertices`, an `OutputIndices`, or an
//!   `OutputPrimitives`. Use a plain array instead. An empty structure of your own
//!   is not affected.
//! - An `Optional` of another `Optional`, such as `Optional<Optional<float>>`. Use
//!   one `Optional`, or a structure with a flag for each level, instead. An
//!   `Optional<Optional<float*>>` is not affected.
//! - An `Optional` of a type that only stands for a pointer, such as an `extern` type
//!   that a [link](#linking-user-modules) replaces by `float*`. Use the pointer
//!   alone, which can be null, or name the pointer type, as in `Optional<float*>`,
//!   instead.
//! - On a device of the type `Cuda`, a vector of 4 `BFloat16`, a vector of 2 or 4
//!   `FloatE4M3` or `FloatE5M2`, or a matrix stored in such vectors, when a value is
//!   then at another place than Slang reports. Use an array of the numbers instead.
//! - On a device of the type `Cuda`, a `column_major` matrix that is not square
//!   among the `uniform` parameters of a kernel, when a value is then at another
//!   place than Slang reports. Use a `row_major` matrix, or declare it as a global
//!   parameter, instead.
//! - A pointer to a type when a value in it, or the next value of the type, is at
//!   another place than Slang reports. The table below says what to declare
//!   instead.
//!
//! These types can put a value at another place behind a pointer:
//!
//! | Behind the pointer | Device type | Declare instead |
//! | --- | --- | --- |
//! | A vector or a matrix, such as a `float2` or a `float4` | `Cuda` | The same fields, reordered or padded, or a `StructuredBuffer` |
//! | `half3` | `Cuda` | `half4` |
//! | A nested structure | `Cuda` and `Cpu` | The same structure, padded at its end, or a `StructuredBuffer` |
//! | `bool` | `Cuda` and `Cpu` | `uint8_t` or `uint` |
//! | `DescriptorHandle` | `Cuda` and `Cpu` | A `StructuredBuffer` of the handles, without the pointer. The next paragraphs name kinds of handles that need another type |
//! | `Tuple` or `Optional` | `Cuda` and `Cpu` | A structure with fields of its own |
//! | A field whose type leads back, through a pointer, to the structure that holds the field, such as `n` in `struct Link { Node n; double a; }` with `struct Node { float g; Link* l; }` | `Cuda` and `Cpu` | A pointer to that type |
//!
//! A plain `float4*` is accepted. A plain `bool*` is not, and neither is a plain
//! `half3*` on a device of the type `Cuda`.
//!
//! In this example, `vertices` is refused on a device of the type `Cuda`, because
//! Slang reports `uv` at the byte offset 12, and the code reads it at 16. With `uv`
//! as the last field, it is accepted. On both device types, `instances` is refused,
//! because Slang reports `material` at 12, and the code reads it at 16. With another
//! `uint` at the end of `Mesh`, it is accepted:
//!
//! ```slang
//! struct Vertex { float3 position; float2 uv; float3 normal; };
//! uniform Vertex* vertices;
//!
//! struct Mesh { float* vertices; uint count; };
//! struct Instance { Mesh mesh; uint material; };
//! uniform Instance* instances;
//! ```
//!
//! The crate does not find an `Optional` of an `Optional` that a link or the program
//! gives as a whole for a type, or an `Optional<Ref<float>>`. Do not declare these.
//!
//! In the elements of a `StructuredBuffer`, the crate also does not find a
//! `DescriptorHandle` to an `AppendStructuredBuffer` or a
//! `ConsumeStructuredBuffer`, and on a device of the type `Cpu` one to a `Buffer` or
//! an `RWBuffer`. There and behind a pointer, use a handle to a `StructuredBuffer`
//! or an `RWStructuredBuffer` instead, passed in a `StructuredBuffer`.
//!
//! The types below are refused only in memory that a parameter leads to, which is
//! the elements of a structured buffer, or what a pointer or a `DescriptorHandle`
//! leads to. Such a device stores a resource there as an address:
//!
//! - A resource at any depth, such as in a
//!   `StructuredBuffer<StructuredBuffer<float>>`. Declare it as a parameter, or as
//!   a field of a constant buffer or a parameter block, instead.
//! - An interface, because the crate cannot see which types implement
//!   it, and one of them can hold a resource. Use a concrete type, or an
//!   `extern` type or a generic parameter that a
//!   [link](#linking-user-modules) replaces by one.
//! - A `Tuple` or a `Conditional` with a `DescriptorHandle`, which Slang
//!   shows as the resource itself. The same holds for a `DescriptorHandle` that the
//!   program gives for a type parameter. Declare a structure with the handle
//!   instead.
//! - An array without a length, such as `float x[]`, or one of the length 0,
//!   because the shader finds it through an address in the memory. Declare a
//!   separate pointer or `StructuredBuffer` as a parameter instead, or give the
//!   array a fixed length above 0.
//! - A value that Slang does not describe, such as a `TensorView`. Use a type that
//!   Slang describes instead.
//! - Types that nest deeper than 64 levels, counted from the buffer, the
//!   pointer, or the handle.
//! - A `Tuple` with an `Optional` or another `Tuple` behind more than 8 buffers,
//!   pointers, or handles. Use a structure instead.
//!
//! [`Module::kernel`], the calls of a [`Function`], and
//! [`RayTracingPipelineBuilder::build`] then fail with
//! [`ErrorKind::UnsupportedParameter`]. For the `Tuple` of the last item, and for an
//! array to which a link gives the length 0, the kind is
//! [`ErrorKind::Unsupported`].
//!
//! The crate accepts a `TensorView` as a parameter, or in a constant buffer or a
//! parameter block that is one, but no call can set it, so its data pointer is null.
//! In a structure that also holds plain values, it can make the call fail. Declare
//! a buffer or a pointer instead.
//!
//! # Choosing a backend
//!
//! A backend is the graphics library through which the crate runs kernels
//! and draws. Every build has exactly one, which a Cargo feature chooses:
//!
//! - wgpu, through the feature `wgpu`, which is on by default. A program
//!   that keeps the default features uses it.
//! - slang-rhi, through the feature `rhi`. A program turns the default
//!   features off and enables `rhi` in its dependency:
//!
//! ```toml
//! [dependencies]
//! slango = { version = "1.1", default-features = false, features = ["rhi"] }
//! ```
//!
//! **With the default feature `wgpu`, a loop in a shader can compute a wrong
//! value on Direct3D 12 and on Metal, and no error appears.** This can happen
//! to a plain variable, such as a `float` or a `float4`, that keeps its value
//! from one round to the next, when the loop computes it from something else
//! that the loop changes. That is one of these:
//!
//! - The loop counter, or another such variable.
//! - An element of a buffer or an array, or a `groupshared` variable, that
//!   the loop reads and then writes.
//!
//! To avoid it, use the form that was right in every test. Keep every value
//! that lasts from one round to the next in an array element, and assign each
//! element on its own, never the whole array. The only plain variable that
//! lasts is then one counter that changes by a constant:
//!
//! ```slang
//! // Wrong: adds a[1] to a[4] where it should add a[0] to a[3].
//! float s = 0;
//! for (int j = 0; j < 4; ++j) s += a[j];
//!
//! // Right: keeps the sum in an array element.
//! float t[1];
//! t[0] = 0;
//! for (int j = 0; j < 4; ++j) t[0] += a[j];
//! ```
//!
//! The defect concerns kernels, vertex and fragment entry points, the kernels
//! that the macro `shader!` of `slango-macros` compiles, and the functions
//! that [`FunctionCall::run`] and [`FunctionCall::evaluate`] call. Vulkan, the
//! feature `rhi`, [`FunctionCall::backward`], and [`Adam`] are not affected.
//! The cause is in naga, the shader translator inside wgpu.
//!
//! With `rhi`, the build clones the Slang source tree and builds Slang and
//! slang-rhi from it, which takes minutes on the first build in a Cargo
//! target directory and needs the tools that the crate documentation of
//! slang-rhi-sys lists. It builds on Linux with the GNU C library, where it
//! runs on Vulkan, and on Windows on x86-64 with the Microsoft toolchain,
//! where it runs on Direct3D 12. On every other target, macOS included, the
//! build stops with an error.
//!
//! With the features `cuda` and `cpu`, which imply `rhi`, a program also
//! opens a device on CUDA or on the central processing unit by setting
//! [`DeviceOptions::device_type`]. [`DeviceType`] states what each device
//! type needs at run time and what it does not offer. Such a device takes only
//! Slang code that the program
//! [trusts](#trust-in-shaders-on-the-cpu-and-cuda).
//!
//! A program on Windows that loads a module needs `dxcompiler.dll`, the
//! DirectX Shader Compiler, on its `PATH` or beside its executable at run
//! time. The Windows SDK ships it.
//!
//! Cargo enables the features of one crate for the whole build, so every
//! crate of a program that depends on this crate shares one backend. When
//! two crates of one build ask for different backends, or one keeps the
//! default features while another enables `rhi`, the build stops with a
//! compile error.
//!
//! A library that depends on this crate forwards the choice to the program
//! with features of its own, so that it builds alone and with either backend:
//!
//! ```toml
//! [features]
//! default = ["wgpu"]
//! rhi = ["slango/rhi"]
//! wgpu = ["slango/wgpu"]
//!
//! [dependencies]
//! slango = { version = "1.1", default-features = false }
//! ```
//!
//! A program on `rhi` then turns off the default features of that library
//! too, and enables its feature `rhi`. Without `default-features = false` in
//! the library, no program that uses it can choose `rhi`. The author tests
//! the library once with each feature, such as with `cargo test` and with
//! `cargo test --no-default-features --features rhi`, and never with
//! `--all-features`, which enables both backends and stops the build.
//!
//! The crate slang-slint always uses the backend `wgpu`, so a program on `rhi`
//! cannot use it. The macro of the crate slango-macros works on both
//! backends, and the code that it generates follows the backend of the
//! program's copy of this crate.
//!
//! Every type, function, and check of the crate exists on both backends,
//! apart from the module `wgpu_30`, which exists only with the feature
//! `unstable-wgpu-30`, and `IndirectPromise` with the indirect dispatches and
//! draws, which exist only with the feature `rhi`. A program without these
//! compiles on both backends, and the same program gives the same results, and
//! the same error kinds and texts for bad arguments, on both, apart from these
//! differences:
//!
//! - The module `wgpu_30` and its functions, the section on drawing into a
//!   window, and the error kind [`ErrorKind::UnsupportedShader`] concern the
//!   backend `wgpu` only. The backend `rhi` draws into textures only and
//!   offers no window.
//! - The backend `rhi` hands the code that Slang generates to the driver
//!   without the validation of wgpu, and without the checks of memory
//!   accesses that wgpu adds to a shader. It therefore runs some kernels that
//!   wgpu rejects, such as kernels that use 64-bit integers, half-precision
//!   floats, or wave operations, where the device supports them, and a shader
//!   that reads or writes past the end of a buffer reaches whatever the
//!   driver allows.
//! - No shader that reads the index of a vertex or of an instance runs on
//!   both backends on Direct3D 12. wgpu rejects `SV_VertexID` and
//!   `SV_InstanceID`, while the backend `rhi` on Direct3D 12 fails with
//!   [`ErrorKind::Compile`] on `SV_VulkanVertexID` and
//!   `SV_VulkanInstanceID`. A shader for both backends takes such values from
//!   a vertex buffer instead. The backend `rhi` on Vulkan draws a vertex
//!   entry point that reads `SV_InstanceID`.
//! - The backend `rhi` needs a semantic, such as `POSITION` or `TEXCOORD0`,
//!   on every vertex attribute, because Direct3D 12 matches attributes by
//!   their semantics. Without one, the module still loads, and
//!   [`RenderPipeline::new`] fails for that vertex entry point with
//!   [`ErrorKind::UnsupportedParameter`].
//! - The backend `wgpu` counts the vertex attributes that a vertex entry
//!   point uses against its limit of vertex buffers, 8 by default. The
//!   backend `rhi` counts every attribute that the entry point declares, used
//!   or not, against the vertex streams of the device, at most 16, and
//!   [`RenderPipeline::new`] fails with [`ErrorKind::InvalidArgument`]
//!   when they do not fit. On both backends, an attribute that the shader
//!   declares and does not use needs no buffer.
//! - The backend `rhi` refuses two shapes of parameter that the backend
//!   `wgpu` runs: a resource inside a structure that is not the element of a
//!   constant buffer or a parameter block, and a constant buffer whose
//!   element is not a structure. A kernel that uses one fails to load, and a
//!   render pipeline that uses one fails to be created, with
//!   [`ErrorKind::UnsupportedParameter`]. Such a parameter that the shader
//!   does not use works on both backends.
//! - A kernel whose thread group is larger than the device allows fails to
//!   load with [`ErrorKind::Backend`], except on the backend `rhi` on
//!   Direct3D 12, where the DXIL compiler refuses it first with
//!   [`ErrorKind::Compile`].
//! - On the backend `rhi` on Vulkan, the part of a triangle outside the depth
//!   range 0 to 1 is drawn with its depth clamped, while the backend `wgpu`
//!   and the backend `rhi` on Direct3D 12 clip it.
//! - On the backend `rhi` on Direct3D 12, a shader that declares both a
//!   `ConstantBuffer` and a global `uniform` can give wrong results without an
//!   error, through a defect of slang-rhi. Use a `ParameterBlock` in place of
//!   each `ConstantBuffer`, or declare no global `uniform` beside them. In a
//!   test on WARP, the software adapter of Windows, a kernel that used only the
//!   second of two `ConstantBuffer` parameters read the values of the first. For
//!   other such shaders, the load of the kernel and [`RenderPipeline::new`] can
//!   fail with [`ErrorKind::Compile`]. Without a global `uniform`, the creation
//!   of the pipeline can also fail for a `ConstantBuffer` that holds both plain
//!   values and another `ConstantBuffer`. This was observed only with slang-rhi
//!   on Linux through vkd3d-proton, which implements Direct3D 12 on Vulkan.
//! - Some Slang code runs on the backend `rhi` and hangs, is rejected, or
//!   reads wrong values on the backend `wgpu`. On the backend `rhi` on Direct3D
//!   12, a call of a function in a module with a global `uniform` can fail or
//!   give a wrong result without an error.
//!   [Functions and gradients](#functions-and-gradients) lists these cases.
//! - Cooperative vectors need the backend `rhi`, and there a Vulkan device
//!   that offers them, as [Cooperative vectors](#cooperative-vectors)
//!   describes.
//! - Batches need the backend `rhi`, as [Batches](#batches) describes.
//! - Ray tracing needs the backend `rhi`, and there a device that offers it,
//!   as [`Device::ray_tracing_support`] reports. On the backend `wgpu`, every
//!   build of a [`Blas`] or of a [`RayTracingPipeline`] fails with
//!   [`ErrorKind::Unsupported`], and so does [`Module::kernel`] for a kernel
//!   that uses an acceleration structure, while the other kernels of its
//!   module load. The load ignores the entry points of ray tracing stages
//!   there. A render pipeline whose entry points use an acceleration
//!   structure fails on both backends with
//!   [`ErrorKind::UnsupportedParameter`].
//! - On the backend `wgpu`, [`Module::function`] fails with
//!   [`ErrorKind::Unsupported`] for a module that `shader!` compiled, and for
//!   any other module the first lookup compiles the module again, which reads
//!   its imported and included files again. On the backend `rhi`, it finds
//!   the functions of both and reads no file.
//! - On the backend `wgpu`, [`Module::kernel`] for a kernel that uses more
//!   storage buffers than the device allows, a [`Call`] that binds a larger
//!   one, and a [`FunctionCall`] that needs more or larger ones fail with
//!   [`ErrorKind::InvalidArgument`]. slang-rhi reports no such limit, so the
//!   backend `rhi` does not check one.
//! - On the backend `wgpu`, no shader writes a texture: [`Texture::new`] fails
//!   with [`ErrorKind::Unsupported`] for a texture with storage, and so does
//!   [`Module::kernel`] for a kernel that uses a parameter such as a
//!   `RWTexture2D`. A render pipeline that uses one fails with
//!   [`ErrorKind::UnsupportedParameter`].
//! - On the backend `wgpu`, a kernel or a render pipeline reads a texture of a
//!   depth format only when it uses a `SamplerComparisonState`, and a texture
//!   of 32-bit floating-point numbers only when it uses one or when the device
//!   can filter the format. A call or a draw fails otherwise, with
//!   [`ErrorKind::InvalidArgument`] for the depth format and with
//!   [`ErrorKind::Unsupported`] for the other one. The backend `rhi` has no such
//!   limit.
//! - An anisotropy above 1 of a [`Sampler`], and a smallest mip level above 1000,
//!   need the backend `wgpu`.
//! - A message about a texture that cannot be sampled, drawn into, read, or
//!   written names the usages of the backend. A texture that the function
//!   `wgpu_30::texture_from_view` makes can lack each of them, and a texture
//!   that this crate makes can lack only the usage of a target.
//!
//! On the backend `rhi`, a load compiles the module for the graphics API of
//! the device, SPIR-V on Vulkan and DXIL on Direct3D 12, and the module keeps
//! the Slang session of its load until the module and every kernel and
//! render pipeline from it are dropped.
//!
//! # Platform support
//!
//! The crate supports the platforms of `slang-compiler`, which are Linux on
//! x86-64, Windows on x86-64, and macOS on Apple silicon and on x86-64. With
//! the feature `wgpu`, it searches the adapters of whichever of Vulkan,
//! Direct3D 12, and Metal wgpu offers on the platform. Its tests create
//! devices, run kernels, sample textures, and draw in continuous integration
//! on three adapters: lavapipe on Vulkan on Linux, the Windows Advanced
//! Rasterization Platform (WARP) on Direct3D 12 on Windows, and the Apple
//! paravirtual device on Metal on macOS. On macOS, Metal offers no software
//! adapter, so [`AdapterSelection::Software`] finds none there.
//!
//! With the feature `rhi`, the crate builds only on Linux with the GNU C
//! library, where it runs on Vulkan, and on Windows on x86-64 with the
//! Microsoft toolchain, where it runs on Direct3D 12. Its tests run in
//! continuous integration on lavapipe and on WARP.
//!
//! The features `cuda`, `optix`, `cpu`, and `neural` build on the same two
//! targets as `rhi`. The tests of the CPU device run in continuous
//! integration on both, and those of the CUDA device, with OptiX, run only on
//! Linux on an NVIDIA GPU.
//!
//! # Finding the Slang library
//!
//! `slang-compiler` links the Slang library through `slang-compiler-sys`, as
//! the [crate documentation of `slang-compiler`](slang_compiler) describes.
//! By default, that is the Slang shared library of the Vulkan SDK of the build,
//! which the dynamic loader has to find when the program starts. With the
//! feature `vendored`, it is a Slang built from source and linked
//! statically, and the build needs no Vulkan SDK. The feature `rhi` implies
//! `vendored`, so a build with `rhi` always links a Slang built from source.
//! A program that also calls the macro of `slango-macros` enables `vendored`
//! there as well when it builds without a Vulkan SDK, because the macro
//! links its own copy of Slang, as the crate documentation of
//! `slango-macros` explains.
//!
//! # Stability
//!
//! This crate follows [Semantic Versioning](https://semver.org/) for its
//! documented public API, safe and unsafe functions alike, and for the names
//! and meanings of its Cargo features. An incompatible change of these comes
//! only with a new major version. Cargo features whose name starts with
//! `unstable-` are the exception and can change in a minor release. A minor
//! release can also raise the minimum supported Rust version, and a patch
//! release does not.
//!
//! All crates of the slang-rust project share one version and require each
//! other at exactly that version. A program that depends on several of them
//! keeps them at the same version and updates them together.
//!
//! The promise of Semantic Versioning does not cover these parts, which can
//! change incompatibly in a minor release:
//!
//! - The module `wgpu_30` and its Cargo feature `unstable-wgpu-30`. They
//!   expose types of wgpu 30, and wgpu releases incompatible versions more
//!   often than this crate does. A minor release can replace them with those
//!   of a later wgpu.
//! - Every item that the documentation hides. Only the code that
//!   `slango-macros` and `slango-codegen` generate uses them.
//! - The parts of the re-exported crate [`slang_compiler`] that its own
//!   promise does not cover, such as its raw-pointer methods.
//! - The value of `all()` and of a complement, such as `!flags`, of a flag type,
//!   such as [`InstanceFlags`]. A minor release can add a flag, which both
//!   values then hold.
//!
//! A minor or patch release may refuse input that an earlier release accepted
//! when that input let a program reach memory it must not reach, or gave wrong
//! results without an error.
//!
//! The release `1.1.0` makes an exception to the promise for a program whose
//! shader has a `DescriptorHandle`. [Changes from 1.0.0](#changes-from-100) says
//! what to change in a program that was written for `1.0.0`.
//!
//! # Changes from 0.1.0-alpha.1
//!
//! The published release `0.1.0-alpha.1` of this crate had the backend
//! `wgpu` only. A program written for it needs these changes for the release
//! `0.2.0-alpha.1`, and then those of
//! [Changes from 0.2.0-alpha.1](#changes-from-020-alpha1):
//!
//! - [`Device`], [`Module`], [`Kernel`], [`Buffer`], [`Texture`], [`Sampler`],
//!   [`RenderPipeline`], [`Call`], and [`Draw`] are no longer [`Send`] or
//!   [`Sync`]. A program keeps each device, and everything created from it,
//!   on the thread that created the device, and sends results to other
//!   threads as plain data. [`Error`], [`ErrorKind`], the options structs,
//!   and the enumerations stay [`Send`] and [`Sync`].
//! - A call or a draw that binds one buffer to a parameter that the shader
//!   only reads and to one that it writes, or that gives a vertex or index
//!   buffer that is also bound to a parameter that the shader writes, fails
//!   with [`ErrorKind::InvalidArgument`] before any work reaches the GPU,
//!   where it failed with [`ErrorKind::Backend`] before. Separate buffers
//!   avoid it.
//! - [`ErrorKind`] has the new kind [`ErrorKind::Unsupported`]. The
//!   release `0.2.0-alpha.1` returns it only in a build with the feature
//!   `rhi`, when slang-rhi or the device does not support what a call asked.
//!   A `match` with a wildcard arm, which the non-exhaustive enumeration
//!   already requires, needs no change.
//! - The text of the error of a buffer read whose bytes do not fit its
//!   elements begins with "the backend read" where it began with "wgpu
//!   mapped". Code that matches on the kind needs no change.
//! - The module `wgpu` exists only with the feature `wgpu`. Its functions
//!   keep their signatures, and its accessors `device`, `queue`, and
//!   `texture` still return an `Option`, which is always `Some` in a build
//!   with that feature.
//! - A program that turns the default features off names exactly one of
//!   `wgpu` and `rhi`, and a build that enables neither or both stops with a
//!   compile error.
//! - The code that the macro of `slango-macros` generates calls this crate
//!   in a new way, so a program rebuilds it with the `slango-macros` of the
//!   same version as this crate. The generated `Shader`, kernel structs, and
//!   arguments structs are no longer [`Send`] or [`Sync`] either.
//! - The `View` of the crate slang-slint is no longer [`Send`] or [`Sync`],
//!   and stays on the thread of the user interface.
//!
//! A program that uses the crate on one thread with its default features
//! needs no change of its code. A program that moves to the backend `rhi`
//! also meets the differences of [Choosing a backend](#choosing-a-backend).
//!
//! # Changes from 0.2.0-alpha.1
//!
//! This section describes the release `1.0.0`. The section
//! [Changes from 1.0.0](#changes-from-100) lists what came after it.
//!
//! These changes of the API stop the build of a program that was written for
//! the published release `0.2.0-alpha.1` of this crate and uses what they
//! name:
//!
//! - The module `wgpu` is `wgpu_30`, and exists only with the feature
//!   `unstable-wgpu-30`, which is off by default. Its accessors `device`,
//!   `queue`, and `texture` return a reference where they returned an
//!   `Option`, and it re-exports the crate `wgpu` that its signatures name.
//! - `Module::render_pipeline` is [`RenderPipeline::new`], which takes the
//!   module as its first argument, because it compiles shaders in the driver
//!   at every call and is no cheap lookup.
//! - [`Draw::submit`] and [`Draw::submit_indexed`] take no number of instances.
//!   A draw of more than one instance calls [`Draw::instances`] first.
//! - [`Texture::from_pixels`] takes the [`ColourFormat`] of the pixels after
//!   the size, where every texture had the format
//!   [`TextureFormat::Rgba8Unorm`].
//! - `Texture::new` is [`Texture::zeroed`], the name that [`Buffer`] uses.
//! - [`Buffer`] takes elements of the new trait [`BufferElement`]. The
//!   structs that `slango-macros` generates for the elements of a buffer
//!   implement it and [`Element`], and no longer [`Value`] or
//!   [`VertexElement`], so passing one as a plain value or as a vertex
//!   attribute no longer compiles, where the call failed before. The bound of
//!   a function that is generic over any [`Buffer`] is [`BufferElement`], and
//!   the bound [`Element`] no longer implies [`VertexElement`].
//! - [`Device::adapter_name`] returns a `&str` where it returned a `String`.
//! - The options of a render pipeline take a [`ColourFormat`] and a
//!   [`DepthFormat`] where they took a [`TextureFormat`], so a pipeline cannot
//!   have a colour target of a depth format. Both convert into a
//!   [`TextureFormat`] with `into`, and `ColourFormat::try_from` gives the
//!   format of an existing texture, such as
//!   `ColourFormat::try_from(texture.format())?`.
//! - [`ErrorKind`] has no kind `MissingFeature`. A device without the
//!   immediates feature that a kernel needs gives [`ErrorKind::Unsupported`].
//! - A setter of a [`Call`] or a [`Draw`] takes its path as
//!   `impl Into<Cow<str>>`, so that a program can pass a `String` that it
//!   builds. A literal or a `&str` needs no change, and a program that passes a
//!   `&&str`, such as from a loop over a list of names, dereferences it.
//!
//! Such a program can also notice these changes, of which the first two make a
//! load fail that succeeded before:
//!
//! - The load of a module with a kernel that has a `Tuple` among its
//!   parameters now fails with [`ErrorKind::UnsupportedParameter`]. Before,
//!   it succeeded, but a call could not tell the fields apart, because they
//!   have no names. Declare a structure instead. A module with only vertex or
//!   ray tracing entry points still loads, but [`RenderPipeline::new`]
//!   fails with the same kind for a vertex entry point with a global `Tuple`.
//! - The load of a module with a kernel and a global buffer of the shader
//!   record, the data that a ray tracing pipeline keeps for each of its
//!   entry points, now fails with [`ErrorKind::UnsupportedParameter`], even
//!   when the kernel does not use the buffer. Before, such a module could
//!   load. Move the kernel to a module without the buffer.
//! - The load of a module with a kernel and a `ByteAddressBuffer` or an
//!   `RWByteAddressBuffer` failed with [`ErrorKind::UnsupportedParameter`].
//!   The load now succeeds, and [`Module::kernel`] fails with
//!   [`ErrorKind::Unsupported`] for a kernel that uses the buffer on a device
//!   without cooperative vectors, and for every kernel of the module on a CUDA
//!   or CPU device.
//! - The load of a module with a kernel that uses a
//!   `RaytracingAccelerationStructure` failed with
//!   [`ErrorKind::UnsupportedParameter`]. With the feature `wgpu`, and with
//!   the feature `rhi` on a device without ray queries, the load now
//!   succeeds, and [`Module::kernel`] fails with [`ErrorKind::Unsupported`]
//!   for that kernel alone. With the feature `rhi`, the kernel loads on a
//!   device with ray queries, and the load fails with [`ErrorKind::Compile`]
//!   when Slang cannot generate the code of the ray queries for the device.
//! - [`ErrorKind::Unsupported`] also occurs with the feature `wgpu`, for ray
//!   tracing and for a function of a module that the macro `shader!` of
//!   `slango-macros` compiled.
//! - The load of a module with a kernel that uses a pointer failed with
//!   [`ErrorKind::UnsupportedParameter`]. The load now succeeds, and with the
//!   feature `wgpu`, [`Module::kernel`] fails with
//!   [`ErrorKind::Unsupported`] for that kernel alone. With the feature `rhi`
//!   on Direct3D 12, where such a load could also fail with
//!   [`ErrorKind::Compile`], [`Module::kernel`] now fails with
//!   [`ErrorKind::Unsupported`] for each kernel that declares a pointer or
//!   whose module has a global one, whether or not the kernel uses it.
//! - With the feature `wgpu`, a device that [`Device::new`] creates has the
//!   limits of its adapter on the size of a buffer, on the size of a storage
//!   buffer, and on the number of storage buffers of one kernel, where it
//!   had the default limits of wgpu. A program can therefore create buffers
//!   that failed with [`ErrorKind::InvalidArgument`] before. A device from
//!   `wgpu_30::from_device_and_queue`, or from the function `device` of the crate
//!   `slang-slint`, keeps the limits with which its wgpu device was created.
//! - With the feature `wgpu`, a kernel that uses more storage buffers than the
//!   device allows made the load of its module fail with
//!   [`ErrorKind::Backend`]. The load now succeeds, and [`Module::kernel`]
//!   fails with [`ErrorKind::InvalidArgument`] for that kernel alone. A
//!   dispatch with a buffer larger than the device allows for a storage buffer
//!   fails with the same kind, where it failed with [`ErrorKind::Backend`].
//! - A file that cannot be read gives [`ErrorKind::Io`], and a name that the
//!   module does not have gives [`ErrorKind::NotFound`], where both gave
//!   [`ErrorKind::InvalidArgument`].
//! - The text of an error of Slang holds the messages of Slang after the
//!   failed operation, and [`Error::diagnostics`] returns them alone. Such an
//!   error has no `source()`, where it had one that held the messages.
//! - The error for a path at which a kernel has no parameter lists the
//!   parameters, and that for the path of a structure names one of its fields.
//! - With the feature `rhi`, two errors of a dispatch have other texts: the
//!   one for a dispatch that slang-rhi rejects and the one for a parameter
//!   that slang-rhi does not find. Code that matches on the kind needs no
//!   change.
//! - With the feature `vendored`, which `rhi` implies, the build compiles a
//!   newer Slang. On Linux, a build with `rhi` no longer needs the
//!   development headers of Xlib, the C library of the X Window System.
//!
//! That release did not have these parts, which change nothing for a program
//! that does not use them:
//!
//! - [`Device::adapter_names`], which lists the adapters of a [`DeviceType`].
//! - The directories of [`DeviceOptions::search_paths`], in which Slang looks
//!   for imported and included files.
//! - The warnings of a load in [`Module::diagnostics`], the iterator
//!   [`Module::kernels`], and [`Buffer::write`].
//! - The method `device` of each object of a device, and
//!   [`RenderPipeline::depth_format`].
//! - Ray tracing, through [`Blas`], [`Tlas`], [`Call::tlas`], and
//!   [`RayTracingPipeline::builder`], as [Ray tracing](#ray-tracing)
//!   describes.
//! - The features `cuda`, `optix`, and `cpu`, with [`DeviceType`] and the
//!   field [`DeviceOptions::device_type`], whose default keeps the graphics
//!   API of the platform.
//! - Calls of plain functions, through [`Module::function`],
//!   [`FunctionCall`], and [`Tensor`], and their gradients, through
//!   [`Tensor::attach_gradient`] and [`FunctionCall::backward`], as
//!   [Functions and gradients](#functions-and-gradients) describes.
//! - The optimizer [`Adam`] and the setter [`Call::gradient`], as
//!   [Training a neural network](#training-a-neural-network) describes.
//! - Cooperative vectors, through [`CooperativeVectorMatrix`] and
//!   [`Call::cooperative_vector_matrix`], as
//!   [Cooperative vectors](#cooperative-vectors) describes.
//! - Pointer parameters of a kernel, through [`Call::address`], and the
//!   feature `neural`, as [Slang's neural module](#slangs-neural-module)
//!   describes.
//!
//! # Changes from 1.0.0
//!
//! A program that was written for `1.0.0` needs a change in five cases. In the
//! first one, an entry point, or the two entry points of a render pipeline
//! together, use two parameters with one path. A program can set only one of
//! the two, and with `1.0.0` the shader could read 0 from the other without an
//! error. Rename one of them, because these calls now fail with
//! [`ErrorKind::InvalidArgument`]:
//!
//! - [`Module::kernel`], for a kernel that uses two such parameters, such as a
//!   global `uniform float x` and a `uniform float x` of its own.
//! - [`RenderPipeline::new`] and [`RayTracingPipelineBuilder::build`], for an
//!   entry point that does.
//! - [`RenderPipeline::new`], for two entry points that use different
//!   parameters with one path, such as a constant buffer `p` of each.
//!
//! In the second one, a shader has a `DescriptorHandle`, which `1.0.0` took for a
//! `uint2`. These changes affect only such a program:
//!
//! - When the code of a kernel or a pipeline reads a resource through any
//!   handle, each of its handles takes a [`Handle`] of a [`ResourceTable`],
//!   which [`Call::handle`] sets, and the call takes the table with
//!   [`Call::resources`]. A `[u32; 2]` fails with
//!   [`ErrorKind::InvalidArgument`]. Other code still takes a `[u32; 2]` with
//!   [`Call::set`], or no value.
//! - The load of a module fails with [`ErrorKind::UnsupportedParameter`] when a
//!   kernel reads a resource through a handle and uses a parameter that can hide
//!   another one, such as a structured buffer of a `Tuple` with a `uint2`, or a
//!   `uint2` that a link gives for an `extern` type.
//!   Declare a structure instead, or move the kernel to a module of its own.
//! - With the feature `wgpu`, and with the feature `rhi` on a device without
//!   bindless resources, [`Module::kernel`] fails with
//!   [`ErrorKind::Unsupported`] for a kernel that reads a resource through a
//!   handle. The other kernels of the module still run.
//! - A buffer of the elements that `slango-macros` generates for a structure
//!   with a handle holds handles, as the section of the same name in the
//!   documentation of that crate describes.
//!
//! In the third one, a shader for a device of the type `Cpu` or `Cuda` has a
//! parameter that [Pointers in a shader](#pointers-in-a-shader) lists as refused.
//! The shader could follow a plain number as an address, so each kernel, function,
//! and ray tracing pipeline with such a parameter, which `1.0.0` accepted, now
//! fails with the kind that the section states. The section also says what to declare
//! instead.
//!
//! In the fourth one, a shader for a device of the type `Cuda` has a structure with a
//! `TensorView` and a plain value, but no pointer or handle. A call that sets the
//! structure now fails. Declare a buffer or a pointer instead of the `TensorView`.
//!
//! In the fifth one, with the feature `rhi`, on every device type, [`Call::address`]
//! sets a pointer to a type whose size Slang does not know, because the length of an
//! array in it is computed from a constant that a link gives, as in
//! `float weights[Width * Width]`. The call now fails with
//! [`ErrorKind::Unsupported`]. Give the array a length that is a number or a single
//! constant instead.
//!
//! These behaviours changed too:
//!
//! - A module whose kernel uses one of the new kinds of textures or samplers
//!   loads, where the load failed with [`ErrorKind::UnsupportedParameter`].
//! - A texture of the format [`TextureFormat::Depth32Float`] can be bound to a
//!   parameter, which failed with [`ErrorKind::InvalidArgument`]. With the
//!   feature `wgpu`, only a kernel or a render pipeline that uses a
//!   `SamplerComparisonState` takes one.
//! - With the feature `wgpu`, [`Device::new`] requests three more optional
//!   features, which offer more formats, when the adapter has them.
//! - [`Tlas::new`] and [`Tlas::update`] fail with [`ErrorKind::Unsupported`] on a
//!   device without opacity micromaps when an instance takes its flags from
//!   [`InstanceFlags::all`], even without one of the two flags that exclude each
//!   other, because `all` now holds
//!   [`InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE`], so name each flag instead.
//!
//! The crate gained bindless resources, with the feature `rhi` only, through
//! [`ResourceTable`], [`Call::resources`], and [`Call::handle`], as
//! [Bindless resources](#bindless-resources) describes.
//! [`DeviceOptions::bindless_limits`] sets how many entries the tables of a
//! device can hold. It also gained these parts for textures:
//!
//! - Shapes and mip levels: [`Texture::new`] and [`Texture::from_data`] take
//!   [`TextureOptions`] with a [`TextureShape`]. [`Texture::level`] returns a
//!   handle to one mip level, and [`Texture::generate_mip_levels`],
//!   [`Texture::write_level`], and [`Texture::read_level`] fill and read the
//!   levels. On a CUDA device, [`Texture::generate_mip_levels`] fails with
//!   [`ErrorKind::Unsupported`] for a texture of several levels, and so does
//!   [`Texture::level`] for a [`TextureShape::Cube`] of several levels.
//! - More formats of [`TextureFormat`] and [`ColourFormat`], among them
//!   floating-point and integer ones. [`Device::format_support`] reports what
//!   the device does with a format, as a [`FormatSupport`].
//! - Textures that a shader writes, with the feature `rhi` only, through
//!   [`TextureOptions::with_storage`].
//! - Samplers with a filter between mip levels, a range of levels, a
//!   comparison, and an anisotropy, through [`SamplerOptions`].
//!
//! It also gained these parts, which [Batches](#batches) describes and which
//! need the feature `rhi`:
//!
//! - Batches: [`Device::batch`] creates a [`Batch`], and [`Batch::submit`]
//!   returns a [`Submission`]. [`Call::record`], [`Call::record_groups`],
//!   [`Draw::record`], [`Draw::record_indexed`], and [`Trace::record`] add a
//!   command to a batch.
//! - Indirect commands: `Call::record_indirect`,
//!   `Call::dispatch_indirect`, `Draw::record_indirect`,
//!   `Draw::record_indexed_indirect`, `Draw::submit_indirect`, and
//!   `Draw::submit_indexed_indirect` take an `IndirectPromise`. A buffer of
//!   [`DispatchArguments`], [`DrawArguments`], or [`DrawIndexedArguments`]
//!   holds their arguments.
//! - Read-backs: [`Batch::read_back`] returns a [`Readback`].
//! - Timers: [`Batch::time`] returns a [`GpuTimer`].
//! - Debug groups: [`Batch::debug_group`] names commands of a batch, and
//!   [`DeviceOptions::debug_labels`], which
//!   [`DeviceOptions::with_debug_labels`] sets, turns the names on for Vulkan.
//!
//! It also gained these parts for linking:
//!
//! - Links: [`LinkSession::link`] makes a [`Module`] of several [`LinkModule`]s,
//!   with the types that [`LinkOptions`] gives as a [`Specialization`] or a
//!   [`TypeConformance`], as [Linking user modules](#linking-user-modules)
//!   describes.
//! - Links with the file of the macro `shader!` of `slango-macros`, with the
//!   feature `rhi` only: the generated `Shader::link_modules` loads the file
//!   into a [`LinkSession`], and `Shader::from_module` returns the `Shader` of a
//!   linked module.
//!
//! It also gained these parts for ray tracing, which
//! [Ray tracing](#ray-tracing) describes:
//!
//! - Geometry: [`BlasGeometry::spheres`],
//!   [`BlasGeometry::linear_swept_spheres`], and
//!   [`BlasGeometry::with_opacity_micromap`]. [`RayTracingSupport`] reports
//!   which of them the device offers.
//! - Pipelines: [`RayTracingPipelineBuilder::flags`] takes the
//!   [`RayTracingPipelineFlags`] of the geometry that a pipeline traces, and
//!   [`RayTracingPipelineBuilder::built_in_intersection`] gives a hit group a
//!   [`BuiltInIntersection`].
//!
//! On Vulkan, a later ray query, trace, update, or build that reads a [`Blas`]
//! or a [`Tlas`] now waits on the device for an earlier update of it. The
//! release `1.0.0` did not order the two correctly.

#[cfg(not(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
)))]
compile_error!(
    "slango needs exactly one backend: keep its default Cargo feature `wgpu`, or turn the default features off and enable its Cargo feature `rhi`, but not both"
);

/// Expands to the items that it is given in a build with the feature `wgpu`,
/// and to nothing in a build with the feature `rhi`.
///
/// The code that `slango-macros` generates puts every item that only the
/// backend wgpu needs inside this macro, and names it through the slango of
/// the crate that calls the macro of `slango-macros`, so that the items
/// follow the backend of that slango. It is not part of the API of this
/// crate.
#[cfg(all(feature = "wgpu", not(feature = "rhi")))]
#[doc(hidden)]
#[macro_export]
macro_rules! wgpu_only {
    ($($item:item)*) => {
        $($item)*
    };
}

/// Expands to the items that it is given in a build with the feature `wgpu`,
/// and to nothing in a build with the feature `rhi`.
///
/// The code that `slango-macros` generates puts every item that only the
/// backend wgpu needs inside this macro, and names it through the slango of
/// the crate that calls the macro of `slango-macros`, so that the items
/// follow the backend of that slango. It is not part of the API of this
/// crate.
#[cfg(all(feature = "rhi", not(feature = "wgpu")))]
#[doc(hidden)]
#[macro_export]
macro_rules! wgpu_only {
    ($($item:item)*) => {};
}

/// Expands to the items that it is given in a build with the feature `rhi`,
/// and to nothing in a build with the feature `wgpu`.
///
/// The code that `slango-macros` generates puts every item that only the
/// backend rhi needs inside this macro, and names it through the slango of
/// the crate that calls the macro of `slango-macros`, so that the items
/// follow the backend of that slango. It is not part of the API of this
/// crate.
#[cfg(all(feature = "rhi", not(feature = "wgpu")))]
#[doc(hidden)]
#[macro_export]
macro_rules! rhi_only {
    ($($item:item)*) => {
        $($item)*
    };
}

/// Expands to the items that it is given in a build with the feature `rhi`,
/// and to nothing in a build with the feature `wgpu`.
///
/// The code that `slango-macros` generates puts every item that only the
/// backend rhi needs inside this macro, and names it through the slango of
/// the crate that calls the macro of `slango-macros`, so that the items
/// follow the backend of that slango. It is not part of the API of this
/// crate.
#[cfg(all(feature = "wgpu", not(feature = "rhi")))]
#[doc(hidden)]
#[macro_export]
macro_rules! rhi_only {
    ($($item:item)*) => {};
}

#[cfg(feature = "neural")]
use slang_src as _;

#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
#[doc(hidden)]
pub mod __private;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod acceleration;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod adam;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod batch;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod buffer;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod call;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod cooperative;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod device;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod draw;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
#[cfg_attr(
    all(feature = "rhi", not(feature = "wgpu"), not(test)),
    expect(
        dead_code,
        reason = "only the backend wgpu decodes the encoded snapshot that generated code embeds, while the backend rhi compiles the embedded sources"
    )
)]
mod encoding;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod error;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod function;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod indirect;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod kernel;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod layout;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod link;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod marshal;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod module;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod ray_tracing;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod render;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod resource_table;
#[cfg(all(feature = "rhi", not(feature = "wgpu")))]
mod rhi_backend;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod sampler;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod tensor;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
mod texture;
#[cfg(all(feature = "unstable-wgpu-30", not(feature = "rhi")))]
pub mod wgpu_30;
#[cfg(all(feature = "wgpu", not(feature = "rhi")))]
mod wgpu_backend;

#[cfg(all(feature = "rhi", not(feature = "wgpu")))]
use rhi_backend as backend;
#[cfg(all(feature = "wgpu", not(feature = "rhi")))]
use wgpu_backend as backend;

#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use acceleration::{
    Aabb, Blas, BlasGeometry, BlasOptions, BuildPreference, Instance, InstanceFlags,
    LinearSweptSpheresEndCaps, LinearSweptSpheresIndexing, OpacityMicromapEntry,
    OpacityMicromapIndex, RayTracingSupport, Tlas, TlasOptions,
};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use adam::{Adam, AdamOptions};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use batch::{Batch, GpuTimer, Readback, Submission};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use buffer::Buffer;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use call::Call;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use cooperative::{
    CooperativeVectorMatrix, CooperativeVectorMatrixLayout, CooperativeVectorSupport,
};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use device::{AdapterSelection, Device, DeviceOptions, DeviceType};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use draw::Draw;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use error::{Error, ErrorKind, Result};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use function::{Function, FunctionCall};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use indirect::{DispatchArguments, DrawArguments, DrawIndexedArguments};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use kernel::Kernel;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use link::{LinkModule, LinkOptions, LinkSession, Specialization, TypeConformance};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use marshal::{BufferElement, Element, TensorElement, Value, VertexElement};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use module::{Kernels, Module};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use ray_tracing::{
    BuiltInIntersection, HitGroup, RayTracingPipeline, RayTracingPipelineBuilder,
    RayTracingPipelineFlags, Trace,
};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use render::{Blend, CullMode, RenderPipeline, RenderPipelineOptions};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use resource_table::{
    BindlessLimits, BufferHandle, Handle, HandleTarget, ReadWrite, ResourceHandle, ResourceTable,
    RwBufferHandle, SamplerHandle, TextureHandle, TlasHandle,
};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use sampler::{AddressMode, CompareFunction, FilterMode, Sampler, SamplerOptions};
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use tensor::Tensor;
#[cfg(any(
    all(feature = "wgpu", not(feature = "rhi")),
    all(feature = "rhi", not(feature = "wgpu"))
))]
pub use texture::{
    ColourFormat, DepthFormat, FormatSupport, Texture, TextureElement, TextureFormat,
    TextureOptions, TextureShape,
};

pub use slang_compiler;
#[cfg(all(feature = "rhi", not(feature = "wgpu")))]
pub use slang_rhi::IndirectPromise;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;
