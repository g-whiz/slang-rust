//! Safe Rust wrappers over slang-rhi, the render hardware interface of Slang,
//! for compute dispatches, draws, and ray tracing on a graphics processing
//! unit (GPU).
//!
//! slang-rhi is the C++ library of the Slang source tree that gives one API
//! over several graphics APIs, such as Vulkan. This crate wraps its raw
//! bindings, which `slang-rhi-sys` holds, for the path of one compute
//! dispatch, which runs a compute kernel on the GPU, for the path of one
//! draw, which draws triangles into a texture, and for ray tracing. With its
//! features, it also runs compute kernels on a CUDA device, where OptiX adds
//! ray tracing, and on the central processing unit (CPU), as the section
//! [CUDA and CPU devices](#cuda-and-cpu-devices) states.
//!
//! A program lists the adapters, opens a device, creates a shader program and
//! a compute pipeline from a program that `slang-compiler` linked, and creates
//! buffers. It then records a compute pass, the commands of one or more
//! dispatches, in which it binds the parameters of the kernel by name and
//! dispatches the kernel, submits the work, and reads a buffer back.
//!
//! To draw, a program creates a render pipeline from a program with a vertex
//! and a fragment entry point, textures, and samplers, and records a render
//! pass into a colour target and an optional depth target, in which it binds
//! the parameters, textures, and samplers of the shaders by name, sets the
//! vertex and index buffers, and draws. It then reads the colour target back
//! with [`Device::read_texture`]. The example of
//! [`CommandEncoder::render_pass`] draws a triangle.
//!
//! A compute kernel writes a texture through a parameter such as a
//! `RWTexture2D`. A program asks [`Device::format_support`] whether the device
//! supports that use of a format, creates the texture with
//! [`TextureUsage::UNORDERED_ACCESS`], and binds it with
//! [`ShaderObject::set_texture`], or one of its mip levels with
//! [`ShaderObject::set_texture_view`]. [`TextureDesc`] describes textures of
//! other shapes and with several mip levels.
//!
//! For the ray queries of a compute kernel, a program builds acceleration
//! structures with [`CommandEncoder::build_acceleration_structure`] on a
//! device whose [`DeviceInfo`] reports them, and binds a top-level structure
//! to a kernel with [`ShaderObject::set_acceleration_structure`]. The example
//! of [`CommandEncoder::build_acceleration_structure`] builds one triangle.
//!
//! To dispatch rays, a program creates a [`RayTracingPipeline`] with its hit
//! groups and a [`ShaderTable`] from a shader program of ray tracing entry
//! points, on a device whose [`DeviceInfo`] reports ray tracing pipelines. It
//! then records a ray tracing pass with [`CommandEncoder::ray_tracing_pass`],
//! in which it binds the pipeline with the table, binds the top-level
//! structure and the other parameters by name, and dispatches rays. The
//! example of [`Device::create_ray_tracing_pipeline`] traces a scene.
//!
//! For cooperative vectors, vectors that a shader multiplies with a matrix of
//! a buffer in one operation, a program checks
//! [`DeviceInfo::cooperative_vectors`], which only a Vulkan device whose
//! driver has them reports, and looks for the component types of its shader in
//! [`Device::cooperative_vector_properties`]. It then converts the matrix into
//! a layout of the driver, on the host with
//! [`Device::convert_cooperative_vector_matrix`] or on the device with
//! [`CommandEncoder::convert_cooperative_vector_matrices`], and binds the
//! buffer of the converted matrix to the shader like any other. On every other
//! device, these calls return an error of kind [`ErrorKind::Unsupported`].
//!
//! For a shader that takes a pointer to a buffer, a program writes the address
//! of the buffer with [`ShaderObject::set_buffer_address`], on every device
//! but one of Direct3D 12, and orders the accesses through the address with
//! [`CommandEncoder::global_barrier`].
//!
//! To wait for one submission instead of the whole queue, a program creates a
//! [`Fence`], a counter that the queue raises, and submits with
//! [`CommandQueue::submit_with`] and a [`SubmitDesc`] that names the fence and
//! the value to signal. [`Fence::wait`] then waits on the host for a value,
//! and [`Fence::current_value`] returns at once the value that the fence has
//! reached.
//!
//! These calls let the device work ahead of the host:
//!
//! - [`ComputePassEncoder::dispatch_indirect`],
//!   [`RenderPassEncoder::draw_indirect`], and
//!   [`RenderPassEncoder::draw_indexed_indirect`] read their arguments from a
//!   buffer that an earlier pass can write. Each takes an [`IndirectPromise`]
//!   from an unsafe constructor, with which the program promises that the
//!   arguments are valid when the device reads them and that no shader uses
//!   their buffer in a way that conflicts with that read.
//!   [`IndirectPromise::new`] states the full conditions.
//! - [`CommandEncoder::read_back`] copies bytes for the host, which reads them
//!   through a [`Readback`] without a wait.
//! - [`CommandEncoder::write_timestamp`] writes the time of the device into a
//!   [`TimestampPool`]. [`TimestampPool::read`] does not wait, and returns the
//!   results once every slot has one.
//!
//! [`CommandEncoder::push_debug_group`] names a part of a command buffer for a
//! graphics debugger. On Vulkan, the names reach a tool only on a device that
//! was opened with [`DeviceDesc::with_debug_labels`].
//!
//! Everything that concerns Slang, the shader compiler, such as loading and
//! linking modules, goes through `slang-compiler`. Use `slango` for a
//! higher-level API that sets parameters by name and checks them. It runs on
//! wgpu by default and on this crate with its feature `rhi`. Use this crate
//! to drive slang-rhi itself.
//!
//! # Examples
//!
//! This example doubles four `float` values with a compute kernel, a function
//! that the GPU runs once for each thread. It needs a Vulkan driver at run
//! time, so it is compiled but not run. On Windows, a program names
//! [`DeviceType::D3d12`] instead:
//!
//! ```no_run
//! use slang_rhi::slang_compiler::{Component, GlobalSession};
//! use slang_rhi::{BufferDesc, BufferUsage, Device, DeviceDesc, DeviceType};
//!
//! const KERNEL: &str = r#"
//! RWStructuredBuffer<float> values;
//! uniform float factor;
//!
//! [shader("compute")]
//! [numthreads(4, 1, 1)]
//! void main(uint3 thread : SV_DispatchThreadID)
//! {
//!     values[thread.x] = values[thread.x] * factor;
//! }
//! "#;
//!
//! let desc = DeviceDesc::new(GlobalSession::new()?).with_device_type(DeviceType::Vulkan);
//! let device = Device::new(&desc)?;
//!
//! let session = device.slang_session();
//! let module = session
//!     .load_module_from_source("double", "double.slang", KERNEL)?
//!     .into_value();
//! let entry_point = module.entry_point("main")?;
//! let linked = session
//!     .compose(&[
//!         Component::Module(&module),
//!         Component::EntryPoint(&entry_point),
//!     ])?
//!     .into_value()
//!     .link()?
//!     .into_value();
//! let program = device.create_shader_program(&linked)?;
//! let pipeline = device.create_compute_pipeline(&program)?;
//!
//! let input: Vec<u8> = [1.0_f32, 2.0, 3.0, 4.0]
//!     .iter()
//!     .flat_map(|value| value.to_le_bytes())
//!     .collect();
//! let desc = BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE)
//!     .with_element_size(4);
//! let values = device.create_buffer(&desc, Some(&input))?;
//!
//! let queue = device.queue()?;
//! let mut encoder = queue.create_command_encoder()?;
//! encoder.compute_pass(|pass| {
//!     pass.bind_pipeline(&pipeline, |root| {
//!         root.set_data(root.offset_of("factor")?, &2.0_f32.to_le_bytes())?;
//!         root.set_buffer(root.offset_of("values")?, &values)
//!     })?;
//!     pass.dispatch([1, 1, 1])
//! })?;
//! queue.submit([encoder.finish()?])?;
//! queue.wait_on_host()?;
//!
//! let mut output = vec![0_u8; 16];
//! device.read_buffer(&values, 0, &mut output)?;
//! let doubled: Vec<f32> = output
//!     .chunks_exact(4)
//!     .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
//!     .collect();
//! assert_eq!(doubled, [2.0, 4.0, 6.0, 8.0]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A device receives the global session of `slang-compiler` that the program
//! creates, and compiles through a session of its own, which
//! [`Device::slang_session`] returns. Load and link every program of the
//! device through that session, because a shader program takes only a
//! program of the device's session, or through a [`CompileSession`] that
//! [`Device::create_slang_session`] creates with the settings of the device's
//! session, whose own shader programs take its programs. The global sessions
//! that `slang-compiler` creates carry the loader of the SPIR-V optimizer, so
//! the SPIR-V code of a Vulkan device is optimized. SPIR-V is the shader code
//! format of Vulkan.
//!
//! The crate re-exports [`slang_compiler`], whose types its API takes and
//! returns, so a program reaches the matching version of that crate through
//! `slang_rhi::slang_compiler` without a dependency of its own.
//!
//! # Ownership and threads
//!
//! Every object that a device creates holds the device, so a device lives as
//! long as any of its objects. A compute pass exists only inside the closure
//! of [`CommandEncoder::compute_pass`], a render pass only inside the closure
//! of [`CommandEncoder::render_pass`], a ray tracing pass only inside the
//! closure of [`CommandEncoder::ray_tracing_pass`], and the root shader
//! object of a pipeline only inside the closure of the `bind_pipeline` method
//! of its pass, so none of them can be used after the pass ends.
//!
//! No type that holds an object of slang-rhi is [`Send`] or [`Sync`], because
//! slang-rhi documents no rule for the use of its objects from several
//! threads. A program that uses several threads opens a device on each. The
//! calls of the crate through the one instance of slang-rhi of the process,
//! which [`adapters`] and [`Device::new`] make, run one at a time.
//!
//! The crate keeps the debug callback object of each device until the
//! process exits, together with the closure that
//! [`DeviceDesc::with_debug_callback`] sets, because slang-rhi gives no notice
//! when it stops calling it. Each device costs one small allocation that is
//! never freed.
//!
//! The crate aborts the process, instead of returning an error, when a C++
//! exception escapes a call into slang-rhi or into Slang, after it writes one
//! line to standard error that names the call. It also aborts the process when
//! the closure of a debug callback panics, because the panic reaches the
//! boundary of slang-rhi, and when that closure uses an object of this crate
//! or of `slang-compiler` while slang-rhi is inside a call of the same thread,
//! which panics in the closure.
//!
//! # Debug messages
//!
//! slang-rhi reports errors, warnings, and information through a debug
//! callback, a function that it calls with each message. A program receives
//! these messages by setting a closure with
//! [`DeviceDesc::with_debug_callback`], which gets each one as a
//! [`DebugMessage`]. A device works without a closure.
//!
//! slang-rhi calls the closure from the thread of the call that caused the
//! message or from a thread of the driver, and from several threads at once.
//!
//! The messages that Slang reports while slang-rhi compiles a kernel also
//! become the diagnostics of the error of the failed call, which
//! [`Error::diagnostics`] returns, whether or not the program sets a closure.
//!
//! [`DeviceDesc::with_validation`] turns on the debug device of slang-rhi,
//! which checks each call against the rules of slang-rhi and reports a
//! violation through the debug callback. It does not turn on the validation
//! layer of Vulkan or the debug layer of Direct3D 12.
//!
//! # Errors in the closure of a pass
//!
//! The methods of [`CommandEncoder`] that record a pass, and the
//! `bind_pipeline` of each pass, take a closure whose error is of any type
//! that an [`Error`] of this crate converts into. The closure can therefore
//! use `?` on the errors of this crate and on its own errors, such as with
//! `Box<dyn std::error::Error>`.
//!
//! The compiler takes the type from the last expression of the closure, such
//! as a call of this crate, or from the caller that returns the result of the
//! method. Where neither names it, such as in a closure that ends with
//! `Ok(())` and whose result the caller handles with `?`, the compiler reports
//! "type annotations needed". Two forms always name it:
//!
//! - A closure with a return type, such as
//!   `|pass| -> Result<(), MyError> { .. }`.
//! - A last expression that names the type, such as
//!   `slang_rhi::Result::Ok(())` for the error of this crate.
//!
//! ```
//! use slang_rhi::{CommandEncoder, ComputePipeline};
//!
//! fn record(
//!     encoder: &mut CommandEncoder,
//!     pipeline: &ComputePipeline,
//! ) -> Result<(), Box<dyn std::error::Error>> {
//!     encoder.compute_pass(|pass| -> slang_rhi::Result<()> {
//!         pass.bind_pipeline(pipeline, |_root| slang_rhi::Result::Ok(()))?;
//!         pass.dispatch([1, 1, 1])?;
//!         Ok(())
//!     })?;
//!     Ok(())
//! }
//! # let _ = record;
//! ```
//!
//! # Unset parameters
//!
//! A bind of a pipeline fails with [`ErrorKind::InvalidArgument`] and names
//! the parameter when the closure leaves a parameter of the program unset that
//! the device needs. What it needs depends on the type of the device:
//!
//! - On the CPU and on CUDA, every buffer, texture, sampler, acceleration
//!   structure, and pointer that the program declares, and every element of an
//!   array of them. Code for these devices reads the address of each from the
//!   uniform data, where an unset one is null. The rule covers parameters that
//!   the code does not use, because Slang does not report the use there. An
//!   array without a length, such as `uniform float values[]`, is itself such
//!   an address, which no call sets, so a program that declares one cannot be
//!   bound.
//! - On Vulkan and Direct3D 12, every buffer, texture, sampler, and
//!   acceleration structure that the generated code uses. An array counts as
//!   set once one of its elements is set, because Slang reports the use of the
//!   whole array. A shader that reads another element needs that one set as
//!   well, which the crate checks only for the elements that can hold a
//!   `DescriptorHandle`, as below.
//!
//! The crate does not check that a plain value, such as a `float`, is set. On
//! Vulkan, it does not check that a pointer is set either, because Slang does
//! not report the use of uniform data, so set each pointer that the shader
//! reads.
//!
//! A `DescriptorHandle`, which the section
//! [Resource tables](#resource-tables) describes, is needed when the generated
//! code reaches any resource through a handle. The rule then covers every
//! parameter of this type that the program declares, and every element of an
//! array of structured buffers with handles in their contents, or of constant
//! buffers that lead to a handle, because an element that is not set reads as the
//! handle zero. Such an array cannot be bound when Slang does not give its
//! length. No call sets a handle in an array of handles or in an array of
//! structures, so keep such handles in a structured buffer.
//!
//! # Resource tables
//!
//! A program can put many buffers, textures, samplers, and acceleration
//! structures into a [`ResourceTable`], and a shader picks among them by a
//! value of the type `DescriptorHandle<T>`, instead of a parameter for each of
//! them. Slang calls these resources bindless.
//! [`Device::create_resource_table`] creates a table on a device whose
//! [`DeviceInfo::bindless`] returns `true`, and
//! [`CommandEncoder::attach_resource_table`] makes its entries available to
//! the later passes of an encoder. A handle reaches the shader through a
//! parameter, with [`ShaderObject::set_descriptor_handle`], or through the
//! contents of a structured buffer, with [`Device::create_buffer_with_handles`]
//! or [`CommandEncoder::upload_buffer_with_handles`].
//!
//! The crate checks each of these handles against the attached tables and the
//! type that the shader declares, when a closure binds it and again when
//! [`CommandQueue::submit`] receives the commands. It does not check which
//! handle a shader picks, as [`CommandEncoder::attach_resource_table`] states.
//! A creation of a pipeline whose code reaches a resource through a handle
//! fails with [`ErrorKind::Unsupported`] on a device without bindless
//! resources.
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
//! # What the crate does not cover
//!
//! The crate wraps the compute path, the path of a draw, ray tracing with
//! acceleration structures, ray queries, and ray tracing pipelines, the
//! matrices of cooperative vectors, resource tables, fences, indirect
//! dispatches and draws, timestamps, read-backs, and debug groups only. It has
//! no surfaces or windows, mapped buffers, indirect dispatches of rays, or
//! queries other than timestamps and that of the compacted size of an
//! acceleration structure. Its only copy commands are the uploads into a
//! buffer and into a texture, the read-back of a buffer, the copy of an
//! acceleration structure, and the conversion of matrices, and it has no clear
//! commands. A program that needs one of them calls the raw bindings of
//! `slang-rhi-sys` under their safety contract. These limits also apply:
//!
//! - A device opens only with [`DeviceType::Vulkan`] on Linux and
//!   [`DeviceType::D3d12`] on Windows, or with [`DeviceType::Default`], which
//!   selects that API, and on both platforms with [`DeviceType::Cuda`] and
//!   [`DeviceType::Cpu`] in a build with their features, as the section
//!   Features states. A device of a type that the build leaves out fails to
//!   open.
//! - The crate creates no buffer with a format, so a parameter takes only a
//!   raw buffer, such as a `StructuredBuffer`, a `RWStructuredBuffer`, or a
//!   `ByteAddressBuffer`, and not a typed buffer such as `RWBuffer<float>`.
//! - A texture has one of the shapes of [`TextureDimension`], one of the formats
//!   of [`Format`], and one sample for each texel. It has no other format or
//!   shape in a view. A texture combined with a sampler, such as a `Sampler2D`,
//!   is refused. A rasterizer-ordered texture, such as a
//!   `RasterizerOrderedTexture2D`, binds as a read-write texture, which no test
//!   of the crate covers.
//! - A cube, a three-dimensional texture, and a texture of integers are no
//!   target of a render pass, and no shader writes a cube.
//! - The crate does not generate the mip levels of a texture. A kernel or a
//!   draw can compute each level from the one before it.
//! - On Vulkan and D3D12, slang-rhi changes the state of every later layer of a
//!   mip level together with the state of a layer. A bind that reads one layer
//!   and writes an earlier layer of the same mip level is therefore not handled
//!   correctly, and the crate does not refuse it. The same holds for the entries
//!   of a resource table. Use different mip levels or textures instead.
//! - On Vulkan, slang-rhi orders no two uploads into one layer of one mip level
//!   that follow each other, as [`CommandEncoder::upload_texture`] states.
//! - On Vulkan, a texture created without initial data has undefined
//!   contents until a render pass, a shader, or an upload writes it. A texture of
//!   [`Format::D32Float`] takes no initial data, so a render pass with that
//!   texture as its only target clears it.
//! - A render pipeline draws lists of triangles into one colour target and
//!   an optional depth target, with counter-clockwise front faces. Each
//!   vertex stream holds one attribute at the start of each element and
//!   names the semantic of its input, because Direct3D 12 matches inputs by
//!   semantic.
//! - A draw refuses a texture that a shader object of its pass binds with a
//!   mip level and a layer that is also a target of the pass. The crate does
//!   not read the values of an index buffer, so an index past the end of a
//!   vertex buffer reaches the device, which reads zeros or values from within
//!   the buffer for it.
//! - On Vulkan, slang-rhi clamps the depth of a fragment outside the range
//!   from 0 to 1 instead of clipping the triangle, as Direct3D 12 does.
//! - On Direct3D 12, a shader with both a `ConstantBuffer` parameter and a
//!   global `uniform` parameter can give wrong results without an error,
//!   through a defect of slang-rhi. Use a `ParameterBlock` in place of each
//!   `ConstantBuffer`, or declare no global `uniform` beside them. In a test on
//!   WARP, the software adapter of Windows, a kernel that used only the second
//!   of two `ConstantBuffer` parameters read the values of the first, and the
//!   debug device of slang-rhi reported nothing. For other such shaders,
//!   slang-rhi can fail to create the program or its compute or render
//!   pipeline, and the error of the pipeline has no diagnostics. Without a
//!   global `uniform`, the creation of the pipeline can also fail for a
//!   `ConstantBuffer` that holds both plain values and another
//!   `ConstantBuffer`. This was observed only on Linux with vkd3d-proton, which
//!   implements Direct3D 12 on Vulkan.
//! - On Direct3D 12, slang-rhi takes the descriptors of every command buffer
//!   from one heap of 1,000,000 descriptors and does not check that the heap
//!   is full. A program that keeps thousands of finished command buffers, or
//!   dispatches a very large number of times in one pass, can exhaust it.
//!   The command that needs more descriptors then fails with an error and
//!   writes none, and slang-rhi aborts the process when it later resets that
//!   command buffer. This was read in the source of slang-rhi and not
//!   observed.
//! - [`ShaderObject::offset_of`] finds a parameter and a field of a structure
//!   by its path, and not an element of an array. The fields of a
//!   `ConstantBuffer` or a `ParameterBlock` parameter are found and set on the
//!   object that [`ShaderObject::object`] returns.
//! - A parameter that is a structure of several resources, such as a structure
//!   with a `ConstantBuffer` and a buffer, cannot be set as a whole, so set
//!   each of its fields by the path of the field. In an array of such
//!   structures, no field has a path, so declare an array of its own for each
//!   resource.
//! - [`ShaderObject::offset_of`] finds no part of a `Tuple` or an `Optional`, and
//!   finds an inherited field only with the name `$base` in its path, such as
//!   `t.$base.x`. For an inherited field, the message of the error gives the path.
//! - On Vulkan, slang-rhi binds an array of `ConstantBuffer` parameters, such
//!   as `ConstantBuffer<Params> constants[3];`, as if it had one element. Any
//!   element can then hold wrong values in the shader, and the process can
//!   crash when the elements hold textures. The same holds for such an array
//!   inside a structure, a constant buffer, or a parameter block, and for an
//!   array of structures that hold a `ConstantBuffer`.
//! - On Vulkan, an array of arrays of a resource, such as
//!   `RWStructuredBuffer<float> table[2][2];` or `Texture2D images[2][2];`,
//!   gives wrong values without an error or crashes the process, because Slang
//!   generates invalid SPIR-V for it. An array of resources inside an array of
//!   structures has the same fault. A one-dimensional array of buffers or
//!   textures works.
//! - On CUDA and the CPU, a `ConstantBuffer` inside an array of structures
//!   crashes the process, because slang-rhi binds it at the wrong place. An
//!   array of `ConstantBuffer` parameters that is not in a structure works
//!   there.
//! - Push-constant buffers, which a kernel declares with
//!   `[vk::push_constant]`, are not supported, because the crate offers no
//!   call that sets their values.
//! - A compute pipeline takes a program with exactly one compute entry point,
//!   a render pipeline one with exactly one vertex and one fragment entry
//!   point, and both no specialization parameter left.
//! - A parameter that the crate cannot set keeps a program from binding, as
//!   [Unset parameters](#unset-parameters) states. These are such parameters:
//!   - A typed buffer, a texture combined with a sampler, and a texture of a
//!     shape that the crate does not create, such as a `Texture2DMS`, on every
//!     device type.
//!   - A texture that a shader writes, and a comparison sampler, on CUDA.
//!   - A pointer in an array on the CPU and on CUDA.
//!   - A resource in an array of structures that each hold several resources,
//!     on every device type.
//!   - A texture, a sampler, and an acceleration structure on the CPU, which
//!     offers none of them.
//!   - An acceleration structure in a compute pass on CUDA, which offers no ray
//!     queries.
//!   - An acceleration structure in a render pass, on every device type.
//!   - An array of plain numbers without a length on the CPU and on CUDA.
//! - A bind of a program with an array of resources that has no length, such
//!   as `StructuredBuffer<float> table[]`, or whose length is a link-time
//!   constant, declared with `extern static const`, aborts the process inside
//!   slang-rhi. On the CPU, an array of `DescriptorHandle` with a link-time
//!   length does so too, also when the kernel does not use the array or only
//!   another entry point does. The crate does not refuse such a program. An
//!   array of handles with a fixed length works, and so does an array of plain
//!   numbers with a link-time length.
//! - A build of an acceleration structure does not read its indices, so an
//!   index past the vertex count of its geometry reaches the device, which is
//!   not valid use of the graphics API.
//! - On Vulkan, slang-rhi orders no two builds of acceleration structures
//!   that share a scratch buffer, no read after an update in place, and no two
//!   builds of one command buffer into one structure.
//!   [`CommandEncoder::build_acceleration_structure`] states what a program
//!   does instead. The crate does not refuse these uses.
//! - On a CUDA device, every ray misses a structure of linear swept spheres
//!   that was built with
//!   [`AccelerationStructureBuildFlags::PREFER_FAST_BUILD`], without an error.
//!   Build it with [`AccelerationStructureBuildFlags::PREFER_FAST_TRACE`] or
//!   without a preference. Other flags on linear swept spheres, and any flag
//!   on spheres, may also lead to a wrong trace, as
//!   [`AccelerationStructureBuildFlags`] states.
//! - On WARP, the software adapter of Windows, rays can miss geometry of an
//!   acceleration structure after an update of a compacted or cloned copy, or
//!   after an update into another structure, without an error.
//!   [`AccelerationStructureBuildMode::Update`] states what a program does
//!   instead. Hardware adapters are not known to be affected, but none was
//!   tested on Direct3D 12.
//! - On Vulkan, slang-rhi orders no two uploads into one buffer that follow
//!   each other in one command buffer, so give such uploads ranges that do
//!   not overlap. The crate does not refuse an overlap.
//! - On Vulkan, slang-rhi does not synchronize two render passes into the same
//!   target, as [`CommandEncoder::render_pass`] states.
//! - The crate does not read what a shader does with cooperative vectors. A
//!   combination of component types that
//!   [`Device::cooperative_vector_properties`] does not list can end the
//!   process when a pipeline is created. The offset of a matrix that a shader
//!   passes must be a multiple of 64 bytes and that of a vector a multiple of
//!   16. The product is otherwise undefined, and no message says so.
//! - On Vulkan, slang-rhi does not order a conversion of matrices in a command
//!   encoder with the commands around it, as
//!   [`CommandEncoder::convert_cooperative_vector_matrices`] states.
//! - On Vulkan, a fence that a submission waits for is not guaranteed to hold
//!   back its commands, as [`SubmitDesc::with_wait`] states.
//! - A shader has to stay within the buffer whose address
//!   [`ShaderObject::set_buffer_address`] wrote. The crate checks no access
//!   through a pointer, and it does not recognize an address that a shader
//!   computes from an integer or reads from the contents of a buffer, as
//!   [`ShaderObject::set_data`] states.
//! - On the CPU and on CUDA, the crate creates no pipeline for some parameters
//!   that lead to resources in memory, and it cannot find every such resource,
//!   as [CUDA and CPU devices](#cuda-and-cpu-devices) states.
//! - Slang reports no size of a ray payload or of hit attributes, and
//!   slang-rhi reports no limit of the recursion of rays, so the crate checks
//!   neither the payload and attribute structures of the entry points of a
//!   ray tracing pipeline against the sizes of its
//!   [`RayTracingPipelineDesc`] nor its largest depth of recursion against
//!   the device. A size or a depth beyond the limit is not valid use of the
//!   graphics API.
//! - The records of a [`ShaderTable`] take no parameters of their own, and
//!   the crate does not check the index of a miss, hit group, or callable
//!   record that a shader names when it traces a ray or calls a callable
//!   entry point. An index past the records of the table is not valid use
//!   of the graphics API.
//!
//! # How the crate gets slang-rhi
//!
//! The crate always builds Slang and slang-rhi from source and links them
//! statically, through `slang-rhi-sys` and the feature `vendored` of
//! `slang-compiler`, and never uses the Slang of a Vulkan SDK. The first build
//! in a Cargo target directory clones the Slang source tree, which needs git
//! and network access, and builds Slang, its SPIR-V optimizer, and slang-rhi,
//! which takes minutes.
//!
//! The build needs libclang, `cmake` 3.22 or later, Ninja, a C++20 compiler,
//! and Python 3. On Windows, it also needs an installation of Visual Studio or
//! its Build Tools with the C++ tools and a Windows SDK, as the documentation
//! of `slang-rhi-sys` states.
//!
//! On Linux, a program that opens a device needs the Vulkan loader
//! `libvulkan.so.1` and a Vulkan driver at run time, such as lavapipe, the
//! software driver of Mesa. On Windows, a program that creates a pipeline
//! needs `dxcompiler.dll` of the DirectX Shader Compiler on its `PATH` or
//! beside its executable, through which Slang compiles the kernels to DXIL,
//! the shader code format of Direct3D 12. The program provides it, and the
//! Windows SDK ships it.
//!
//! # CUDA and CPU devices
//!
//! A CUDA device runs compute kernels on an NVIDIA GPU. It needs the NVIDIA
//! driver and the CUDA toolkit with NVRTC at run time. With the feature
//! `optix`, a program passes the directory of the OptiX headers with
//! `DeviceDesc::with_optix_include_dir`, because NVRTC needs the headers to
//! compile code that includes them. The crate names no directory of its
//! own, and it does not rely on the places where Slang looks for the headers
//! without the option, such as `$HOME/NVIDIA-OptiX-SDK-*/include` on Linux.
//! A program built with `optix` links code under the NVIDIA SDK licence, as
//! the [documentation of `slang-rhi-sys`](slang_rhi_sys#the-optix-headers)
//! states.
//!
//! A CPU device runs compute kernels on the host. At run time, it needs
//! `g++` on `PATH` on Linux, or a Visual Studio that Slang finds on Windows.
//!
//! On both types, a shader runs like native code of the process. The crate
//! checks the parameters that the reflection of Slang shows, and not what the
//! code of the shader does. Do not load Slang code that you do not trust, and
//! treat the accesses of a shader as you treat those of unsafe code: whoever
//! loads the shader answers for them. The crate cannot refuse a shader whose code
//! makes a resource or an address out of plain bytes. These forms are examples,
//! and the list is not complete, because no reflection, metadata, or generated
//! source shows every such form reliably:
//!
//! - The generic loads of a byte-address buffer, of a type that holds a resource
//!   or an interface.
//! - `reinterpret` and `bit_cast`.
//! - Casts to a pointer.
//! - `createDynamicObject`.
//! - `__intrinsic_asm`.
//!
//! Such a shader can access memory outside its buffers, on the CPU that of the
//! program.
//!
//! The creation of a pipeline fails with [`ErrorKind::Unsupported`] for the
//! parameter types below, also when the shader does not use the parameter.
//!
//! These types are refused anywhere in a parameter, also in an array, a
//! `ConstantBuffer`, or a `ParameterBlock`, and in memory that it leads to.
//! Slang reports a wrong size or place for them, so the shader would read values
//! from other places than the ones that the program set, and could follow plain
//! numbers as an address:
//!
//! - A `CoopVec`. Declare a structure with an array of the numbers instead, and set
//!   each element of the `CoopVec` from it in the shader.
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
//! - An `Optional` of a type that only stands for a pointer, such as a type
//!   parameter or an `extern` type that the link replaces by `float*`. Use the
//!   pointer alone, which can be null, or name the pointer type, as in
//!   `Optional<float*>`, instead.
//! - On CUDA, a vector of 4 `BFloat16`, a vector of 2 or 4 `FloatE4M3` or
//!   `FloatE5M2`, or a matrix stored in such vectors, when a value is then at
//!   another place than Slang reports. Use an array of the numbers instead.
//! - On CUDA, a `column_major` matrix that is not square among the `uniform`
//!   parameters of a compute entry point, when a value is then at another place than
//!   Slang reports. Declare the matrix `row_major`, or make it a global parameter,
//!   instead.
//! - A pointer to a type when a value in it, or the next value of the type, is at
//!   another place than Slang reports. The table below says what to declare
//!   instead.
//!
//! These types can put a value at another place behind a pointer:
//!
//! | Behind the pointer | On | Declare instead |
//! | --- | --- | --- |
//! | A vector or a matrix, such as a `float2` or a `float4` | CUDA | The same fields, reordered or padded, or a `StructuredBuffer` |
//! | `half3` | CUDA | `half4` |
//! | A nested structure | CUDA and the CPU | The same structure, padded at its end, or a `StructuredBuffer` |
//! | `bool` | CUDA and the CPU | `uint8_t` or `uint` |
//! | `DescriptorHandle` | CUDA and the CPU | A `StructuredBuffer` of the handles, without the pointer. The next paragraphs name kinds of handles that need another type |
//! | `Tuple` or `Optional` | CUDA and the CPU | A structure with fields of its own |
//! | A field whose type leads back, through a pointer, to the structure that holds the field, such as `n` in `struct Link { Node n; double a; }` with `struct Node { float g; Link* l; }` | CUDA and the CPU | A pointer to that type |
//!
//! A plain `float4*` is accepted. A plain `bool*` is not, and neither is a plain
//! `half3*` on CUDA.
//!
//! In this example, `vertices` is refused on CUDA, because Slang reports `uv` at the
//! byte offset 12, and the code reads it at 16. With `uv` as the last field, it is
//! accepted. On CUDA and the CPU, `instances` is refused, because Slang reports
//! `material` at 12, and the code reads it at 16. With another `uint` at the end of
//! `Mesh`, it is accepted:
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
//! The crate does not find an `Optional` of an `Optional` that the link or the
//! program gives as a whole for a type, or an `Optional<Ref<float>>`. Do not
//! declare these.
//!
//! In the elements of a `StructuredBuffer`, the crate also does not find a
//! `DescriptorHandle` to an `AppendStructuredBuffer` or a
//! `ConsumeStructuredBuffer`, and on the CPU one to a `Buffer` or an `RWBuffer`.
//! There and behind a pointer, use a handle to a `StructuredBuffer` or an
//! `RWStructuredBuffer` instead, passed in a `StructuredBuffer`.
//!
//! The types below are refused only in memory that a parameter leads to. That is
//! the memory of a buffer, or the memory behind a pointer or a `DescriptorHandle`,
//! including the contents of a `ConstantBuffer` behind a `DescriptorHandle`. A
//! resource there is an address, which the shader follows whatever number a program
//! wrote:
//!
//! - A type that is or holds a resource, such as a structure with a buffer as a
//!   field. Declare the resource as a parameter or in a `ParameterBlock` or a
//!   `ConstantBuffer` instead, which are not affected when they are parameters
//!   themselves.
//! - A `Tuple` or a `Conditional` with a `DescriptorHandle`, because Slang shows
//!   the resource in place of the handle. The same holds for a `DescriptorHandle`
//!   that the program gives for a type parameter. Declare the handle as a field of
//!   a structure instead.
//! - An array without a length, such as `float x[]`, or one of the length 0, because
//!   the shader finds it through an address in the memory. Declare a separate
//!   pointer or `StructuredBuffer` as a parameter instead, or give the array a fixed
//!   length above 0.
//! - A type that is or holds an interface, also when no type that implements it
//!   holds a resource, because Slang does not show these types. Use a concrete
//!   type, a generic parameter that the program specializes, or an
//!   `extern struct` that the link replaces by a concrete type.
//! - A type that Slang does not describe, which can hold a resource, such as a
//!   type parameter that the program leaves open, or a `TensorView`. Use a type that
//!   Slang describes instead. The pointee of a `void*` is not affected.
//! - A type that nests more than 64 levels deep, in which the crate stops its
//!   search. The levels count from the buffer, the pointer, or the
//!   `DescriptorHandle` that the program sets, and not from a structure around it.
//! - A `Tuple` with an `Optional` or another `Tuple` behind more than 8 buffers,
//!   pointers, or handles. Use a structure instead.
//!
//! On CUDA, the crate accepts a `TensorView` as a parameter, or in a
//! `ConstantBuffer` or a `ParameterBlock` that is one, but no call can set it, so its
//! data pointer is null. Declare a buffer or a pointer instead.
//!
//! [`DeviceType::Default`] never selects either type. A CUDA device offers
//! no render pipelines, render passes, or ray queries, and it offers
//! acceleration structures and ray tracing pipelines only in a build with
//! `optix`. A CPU device offers none of these and no textures or samplers
//! either. A CPU device offers fences, and a CUDA device does not. A CUDA
//! device offers indirect dispatches, and a CPU device does not. A call that
//! needs what the device does not offer returns an error of kind
//! [`ErrorKind::Unsupported`]. On the CPU device, every limit of
//! [`DeviceInfo`] is `None` except the largest count of thread groups, and the
//! crate does not check a limit that is `None`.
//!
//! Timestamps and read-backs work on every device type. On a device for which
//! slang-rhi reports no support of timestamps, both fail with the kind
//! [`ErrorKind::Unsupported`]. CUDA and CPU devices accept debug groups and
//! markers without effect.
//!
//! On CUDA and the CPU, a resource, such as a buffer, takes bytes of the
//! uniform data, which hold its address or handle. [`ShaderObject::set_data`]
//! therefore refuses the bytes of a structure as a whole when the structure
//! holds a resource. Set each field of such a structure by its path, such as
//! `parameters.gain`, which works on every device type.
//!
//! In an array of structures that hold a resource, such as `uniform S s[2];`
//! with `struct S { float g; RWStructuredBuffer<float> a; };`, the plain values
//! cannot be set on CUDA and the CPU, because no path reaches `s[1].g`. Vulkan
//! accepts the bytes of the whole array. To run on every device type, declare
//! an array of its own for the plain values, beside the array that holds the
//! resources, such as `uniform float g[2];` beside
//! `RWStructuredBuffer<float> a[2];`.
//!
//! A texture on CUDA has one of the formats that [`Device::format_support`]
//! reports there, and no shader writes it. [`Texture::view`] refuses a view of
//! only some of the mip levels of a [`TextureDimension::Cube`] as unsupported
//! there. To read one level of such a cube, bind the whole texture and name the
//! level in the shader with `SampleLevel`. An array of cubes has no such limit.
//!
//! Samplers have no effect on the values that a shader reads on CUDA, also
//! between two mip levels, and a texture of integers needs `Load` or samples at
//! the texel centres, as [`ShaderObject::set_sampler`] states.
//!
//! `Gather` is the method of a texture that returns one component of each of
//! the four texels around a coordinate. Its result is not specified on CUDA,
//! because slang-rhi creates the texture without the flag that CUDA requires
//! for it. This follows from the source of slang-rhi and was not observed.
//!
//! CUDA limits the uniform data of a program. The global `uniform` parameters
//! take at most 65536 bytes, above which the creation of the pipeline fails
//! with an error of CUDA about invalid PTX. The `uniform` parameters of an
//! entry point take at most about 32 KB, above which the kernel fails. Move
//! larger data to a buffer.
//!
//! On CUDA and the CPU, an entry point named `main` fails, because slang-rhi
//! looks it up under a name that Slang changes.
//!
//! # Ray tracing on CUDA
//!
//! In a build with `optix`, a CUDA device traces rays through OptiX with the
//! same calls and checks as Vulkan and Direct3D 12, with these differences:
//!
//! - [`Device::create_instance_buffer`] writes the instance record of OptiX,
//!   80 bytes, in place of the record of 64 bytes of Vulkan and Direct3D 12.
//!   A bottom-level structure on CUDA gets its handle only when its build has
//!   run on the device, so the call first waits on the host until the queue
//!   of the device has run every command buffer that it received. A later
//!   build of the structure, or a copy into it, may change the handle, so
//!   create the [`InstanceBuffer`] again after it.
//! - An update of a top-level structure cannot change the handles of its
//!   instances, so [`CommandEncoder::build_acceleration_structure`] refuses
//!   one whose instance names another bottom-level structure than before, or
//!   one that was built or copied into since. Build the top-level structure
//!   with [`AccelerationStructureBuildMode::Build`] instead.
//! - An update works only in place, and a copy with
//!   [`AccelerationStructureCopyMode::Clone`] needs a source that was built
//!   with [`AccelerationStructureBuildFlags::ALLOW_COMPACTION`].
//! - OptiX refuses a ray tracing pipeline whose payload is larger than the
//!   payload size of its [`RayTracingPipelineDesc`], with the kind
//!   [`ErrorKind::Compile`], where Vulkan runs it. Slang rounds a payload
//!   with a `float4` field up to a multiple of 16 bytes, and
//!   [`RayTracingSizes::max_payload_size`] names the payloads that a program
//!   has to pad.
//! - Slang does not compile `TraceRayInline` for CUDA, and slang-rhi reports
//!   no ray queries there, so a compute kernel on CUDA cannot trace rays.
//!
//! NVRTC compiles the OptiX modules of a ray tracing pipeline when the
//! pipeline is created, so the creation needs the OptiX headers that
//! `DeviceDesc::with_optix_include_dir` names. Without them, it fails with the
//! kind [`ErrorKind::Compile`] and the message of NVRTC.
//!
//! # Spheres, linear swept spheres, and opacity micromaps
//!
//! Three features of ray tracing are optional. [`DeviceInfo::spheres`],
//! [`DeviceInfo::linear_swept_spheres`], and [`DeviceInfo::opacity_micromaps`]
//! report them, and each use of a feature that the device lacks fails with
//! [`ErrorKind::Unsupported`] before any call into slang-rhi. No Direct3D 12
//! device offers any of the three.
//!
//! - A geometry of spheres or of linear swept spheres comes from host data
//!   through [`SphereData`] or [`LinearSweptSpheresData`].
//! - An opacity [`Micromap`] comes from host data through [`MicromapData`], and
//!   [`OpacityMicromapLinkData`] says which entry each triangle uses. These
//!   take subdivision levels up to 3 on Vulkan and up to 12 on CUDA. A micromap
//!   is built at most once, so a program that needs other contents creates
//!   another.
//! - A ray tracing pipeline that traces one of the three needs its flag of
//!   [`RayTracingPipelineFlags`], and [`CommandQueue::submit`] refuses a pass
//!   that lacks it. A ray query on Vulkan needs no flag.
//!
//! The data types check their values, so a program that uses them needs no
//! unsafe code. The unsafe functions, such as [`SphereVertices::new`] and
//! [`MicromapBuildDesc::new`], take buffers whose contents the crate cannot
//! read.
//!
//! The shader decides which hit group a ray reaches. The crate cannot detect a
//! sphere or a linear swept sphere that a ray reaches through a hit group
//! without the matching [`BuiltInIntersection`], which is not valid use of the
//! graphics API.
//!
//! The support of spheres and of linear swept spheres on Vulkan is untested,
//! because no test of this crate has run them on Vulkan hardware.
//!
//! # Features
//!
//! The crate has three Cargo features, all off by default, which forward to
//! the features of the same names of the crate of raw bindings:
//!
//! - `cuda` adds [`DeviceType::Cuda`].
//! - `optix` turns on `cuda`, compiles OptiX into slang-rhi, and adds
//!   `DeviceDesc::with_optix_include_dir`.
//! - `cpu` adds [`DeviceType::Cpu`].
//!
//! # Platform support
//!
//! The crate builds where `slang-rhi-sys` builds, which is Linux with the GNU
//! C library, with the Vulkan backend of slang-rhi, and `x86_64` Windows with
//! the Microsoft toolchain, with its Direct3D 12 backend. On every other
//! target, the build of `slang-rhi-sys` stops at once with an error that
//! names the target, before anything is cloned or built. The crate is tested
//! on `x86_64` Linux, on lavapipe and on a hardware GPU, and on `x86_64`
//! Windows on WARP, the software adapter of Direct3D 12.
//!
//! The features build on both targets. The CPU device is tested on both, and
//! the CUDA device, with OptiX, only on `x86_64` Linux on an NVIDIA GPU.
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
//! This crate re-exports [`slang_compiler`]. The parts that the promise of
//! `slang_compiler` does not cover, such as its raw-pointer methods, are not
//! covered here either and can change in a minor release.
//!
//! The promise also does not cover the value of `all()` and of a complement,
//! such as `!flags`, of a flag type, such as [`TextureUsage`]. A minor release
//! can add a flag, which both values then hold.
//!
//! A minor or patch release may refuse input that an earlier release accepted
//! when that input let a program reach memory it must not reach, or gave wrong
//! results without an error.
//!
//! The release `1.1.0` makes an exception to the promise for a program whose
//! shader reaches a resource through a `DescriptorHandle`.
//! [Changes from 1.0.0](#changes-from-100) says what to change in a program that
//! was written for `1.0.0`.
//!
//! # Changes from 0.2.0-alpha.1
//!
//! This section describes the release `1.0.0`. The section
//! [Changes from 1.0.0](#changes-from-100) lists what came after it, such as
//! the flag `INDIRECT_ARGUMENT`, which `1.0.0` lacks.
//!
//! The crate gained ray tracing, the CUDA and CPU devices behind the features
//! `cuda`, `optix`, and `cpu`, uploads into an existing buffer, addresses of
//! buffers for the pointers of a shader, and cooperative vectors.
//!
//! These changes stop a program that was written for the published release
//! `0.2.0-alpha.1` from compiling:
//!
//! - The closures of [`CommandEncoder::compute_pass`] and
//!   [`CommandEncoder::render_pass`] return an error of any type that
//!   [`Error`] converts into. Where the compiler asks for that type, name it
//!   as [Errors in the closure of a pass](#errors-in-the-closure-of-a-pass)
//!   states.
//! - [`ComputePassEncoder::bind_pipeline`] and
//!   [`RenderPassEncoder::bind_pipeline`] take a closure that sets the
//!   parameters on the root shader object, instead of returning that object.
//!   When the closure fails, no pipeline is bound.
//! - [`RenderPassDesc::colour`] and [`RenderPassDesc::depth`] replace
//!   `RenderPassDesc::new` and its `Default`, so a pass always has a target.
//! - [`Error::diagnostics`] returns
//!   [`&Diagnostics`](slang_compiler::Diagnostics), which is empty when Slang
//!   reported nothing, instead of an `Option<&str>`.
//! - [`DeviceDesc`] replaces `DeviceOptions`. Its methods take and return the
//!   value, and their names start with `with_`, such as
//!   [`DeviceDesc::with_device_type`] for `device_type`.
//!   [`DeviceDesc::with_adapter`] also sets the device type, and
//!   [`DeviceDesc::with_validation`] takes a `bool`.
//! - [`DeviceType`] has no variants `D3d11`, `Metal`, and `Wgpu`, because the
//!   crate opens no device of these types.
//! - [`Device::create_slang_session`] takes a [`CompileSessionDesc`] instead
//!   of search paths.
//! - More types have the names of the C++ library: [`CommandQueue`] was
//!   `Queue`, [`ComputePassEncoder`] was `ComputePass`, [`RenderPassEncoder`]
//!   was `RenderPass`, [`ColourLoadOp`] was `ColourLoad`, [`DepthLoadOp`] was
//!   `DepthLoad`, [`TextureAddressingMode`] was `AddressMode`,
//!   [`TextureFilteringMode`] was `FilterMode`, [`VertexStreamDesc`] was
//!   `VertexStream`, and [`InputSlotClass`] was `StepMode`. Its variants
//!   `PerVertex` and `PerInstance` were `Vertex` and `Instance`, and
//!   [`VertexStreamDesc::with_slot_class`] was `VertexStream::with_step`. The
//!   variants of [`VertexFormat`] name their channels, such as `Rg32Float` in
//!   place of `Float32x2`.
//! - [`CommandQueue::create_command_encoder`] was `Queue::encoder`, and
//!   [`BufferDesc::with_memory_type`] was `BufferDesc::with_memory`.
//! - [`ShaderObject::offset_of`] returns the offset and fails when the object
//!   has no parameter of the name. [`ShaderObject::find_offset`] returns an
//!   `Option` instead.
//! - [`VertexStreamDesc::new`] takes the name and the index of the semantic,
//!   and `VertexStream::with_semantic` is gone, because every stream needs a
//!   semantic.
//! - The limits of [`DeviceInfo`], such as [`DeviceInfo::max_buffer_size`],
//!   are an `Option`, which is `None` for a limit that the device does not
//!   report, instead of 0.
//! - [`BufferUsage`] has no flags `CONSTANT_BUFFER` and `INDIRECT_ARGUMENT`,
//!   and [`MemoryType`] has no variant `ReadBack`, because no call of the
//!   crate uses such a buffer.
//!
//! Some calls refuse what that release accepted, with
//! [`ErrorKind::InvalidArgument`]:
//!
//! - [`ShaderObject::set_data`] fails when its bytes cover a pointer. Set the
//!   pointer with [`ShaderObject::set_buffer_address`] instead.
//! - A bind of a pipeline fails when a parameter that the program uses is not
//!   set, as [Unset parameters](#unset-parameters) states.
//!
//! The crate also re-exports [`slang_compiler`], so a program no longer needs
//! a dependency on it with the matching version.
//!
//! On Linux, the build no longer needs the development headers of Xlib, the C
//! library of the X Window System.
//!
//! # Changes from 1.0.0
//!
//! The changes before the list of new calls can affect a program that was written
//! for `1.0.0`.
//!
//! A program needs a change when it builds its flags from `all` of one of these
//! types, even when it then removes some of them. Name each flag instead:
//!
//! - [`BufferUsage::all`] now holds [`BufferUsage::MICROMAP_BUILD_INPUT`], which
//!   [`Device::create_buffer`] refuses on a device without opacity micromaps.
//! - [`TextureUsage::all`] now holds [`TextureUsage::UNORDERED_ACCESS`], which
//!   [`Device::create_texture`] refuses for a format or a device that does not
//!   support it.
//! - [`AccelerationStructureInstanceFlags::all`] now holds
//!   [`AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE`],
//!   which [`Device::create_instance_buffer`] refuses on a device without
//!   opacity micromaps.
//!
//! On a CPU or CUDA device, the creation of a pipeline fails with
//! [`ErrorKind::Unsupported`] when a parameter holds, or leads to memory that
//! holds, a type that [CUDA and CPU devices](#cuda-and-cpu-devices) lists for that
//! place. That section states what to declare instead. This also stops programs
//! that `1.0.0` accepted and that follow no wrong address: one that never uses the
//! parameter, one that never reads the handle, one whose interface has only
//! implementations without a resource, and one with no value after a `CoopVec`.
//!
//! On a CUDA device, [`ShaderObject::set_data`] fails with
//! [`ErrorKind::InvalidArgument`] when its bytes cover a `TensorView`. Declare a
//! buffer or a pointer instead.
//!
//! On every device type, [`ShaderObject::set_buffer_address`] fails with
//! [`ErrorKind::Unsupported`] when Slang does not know the size of the values of
//! the pointer, because the length of an array in them is computed from a constant
//! that the link gives, as in `float weights[Width * Width]`. Give the array a
//! length that is a number or a single constant instead.
//!
//! On a device whose [`DeviceInfo::bindless`] returns `false`, the closure of
//! [`DeviceDesc::with_debug_callback`] no longer receives the messages of Slang
//! for a program that does not compile. Read them from the error of the call that
//! creates the pipeline, with [`Error::diagnostics`].
//!
//! The crate gained [resource tables](#resource-tables), which give a shader the
//! resources behind a `DescriptorHandle`. The release `1.0.0` did not check a
//! handle, and took it for the bytes that [`ShaderObject::set_data`] wrote.
//! These changes apply to a program whose generated code reaches a resource
//! through a handle:
//!
//! - [`ShaderObject::set_data`] fails when its bytes cover a handle. Add the
//!   resource to a [`ResourceTable`], and set the handle that the table returns
//!   with [`ShaderObject::set_descriptor_handle`].
//! - A bind of the pipeline fails when a handle that the program declares is not
//!   set, and a draw or a dispatch fails without a table. Attach the table with
//!   [`CommandEncoder::attach_resource_table`] before the pass.
//! - A bind of a structured buffer with handles in its contents fails when the
//!   crate does not know them. Write the buffer with
//!   [`Device::create_buffer_with_handles`] or
//!   [`CommandEncoder::upload_buffer_with_handles`].
//! - A bind of the pipeline fails when a parameter can lead to a handle that the
//!   crate does not find, also when no shader uses the parameter.
//!   [`CommandEncoder::attach_resource_table`] lists these parameters, such as
//!   an interface, a `Tuple` or an `Optional` with a handle, and a read-write
//!   structured buffer of handles. Declare a structure instead of the `Tuple` or
//!   the `Optional`, and keep handles in read-only structured buffers.
//! - A program cannot set a parameter that is an array of handles or of
//!   structures with handles, so its bind fails. Keep these handles in a
//!   read-only structured buffer.
//! - The creation of the pipeline fails with [`ErrorKind::Unsupported`] on a
//!   device whose [`DeviceInfo::bindless`] returns `false`, such as a CPU device.
//!
//! The crate also gained these calls, which change nothing for a program that
//! was written for `1.0.0`:
//!
//! - Textures: [`TextureDesc`] describes textures of every shape of
//!   [`TextureDimension`] with several mip levels, and [`Format`] has more
//!   formats, whose support [`Device::format_support`] returns.
//!   [`Device::create_texture_with_data`] creates a texture from the data of
//!   each mip level and layer, [`CommandEncoder::upload_texture`] uploads one
//!   of them, and [`Device::read_texture_level`] reads one back.
//!   [`Texture::view`] returns a [`TextureView`] of a part of a texture, which
//!   [`ShaderObject::set_texture_view`] and [`RenderPassDesc::colour_view`]
//!   take. A shader writes a texture with the new usage
//!   [`TextureUsage::UNORDERED_ACCESS`]. [CUDA and CPU
//!   devices](#cuda-and-cpu-devices) states the limits on CUDA.
//!   [`DeviceInfo::max_texture_dimension_3d`],
//!   [`DeviceInfo::max_texture_dimension_cube`], and
//!   [`DeviceInfo::max_texture_layers`] give the limits of the device.
//! - Render passes: [`RenderPassDesc::with_colour_target_view`] adds a colour
//!   target that is a [`TextureView`].
//! - Samplers: [`SamplerDesc::with_comparison`] compares with a
//!   [`ComparisonFunc`], [`SamplerDesc::with_level_range`] limits the mip
//!   levels, and [`SamplerDesc::with_max_anisotropy`] sets the anisotropy.
//! - Resource tables: [`DeviceDesc::with_bindless_limits`] sets the
//!   [`BindlessLimits`], the number of entries that the tables of a device can
//!   hold.
//! - Fences: [`Device::create_fence`] creates a [`Fence`] from a
//!   [`FenceDesc`], and [`CommandQueue::submit_with`] submits with the fences
//!   of a [`SubmitDesc`].
//! - Indirect commands: [`ComputePassEncoder::dispatch_indirect`],
//!   [`RenderPassEncoder::draw_indirect`], and
//!   [`RenderPassEncoder::draw_indexed_indirect`] take an
//!   [`IndirectPromise`] and read their arguments from a buffer with the new
//!   usage [`BufferUsage::INDIRECT_ARGUMENT`]. [`DispatchArguments`],
//!   [`DrawArguments`], and [`DrawIndexedArguments`] give the bytes of these
//!   arguments.
//! - Timestamps: [`Device::create_timestamp_pool`] creates a
//!   [`TimestampPool`], [`CommandEncoder::write_timestamp`] writes into it,
//!   and [`DeviceInfo::timestamp_frequency`] gives the ticks in one second.
//! - Read-backs: [`CommandEncoder::read_back`] returns a [`Readback`].
//!   [`Readback::is_ready`] says whether the copy has arrived,
//!   [`Readback::read`] returns its bytes, [`Readback::read_into`] copies them
//!   into memory of the program, and [`Readback::size`] gives their number.
//! - Debug groups: [`CommandEncoder::push_debug_group`],
//!   [`CommandEncoder::pop_debug_group`], and
//!   [`CommandEncoder::insert_debug_marker`] name parts of a command buffer,
//!   and [`DeviceDesc::with_debug_labels`] turns the names on for Vulkan.
//! - Ray tracing: [`SphereData`] and [`LinearSweptSpheresData`] give new kinds
//!   of geometry, [`CommandEncoder::build_micromap`] builds a [`Micromap`],
//!   and [`RayTracingPipelineDesc::with_flags`] and
//!   [`HitGroupDesc::with_built_in_intersection`] let a pipeline trace them, as
//!   [Spheres, linear swept spheres, and opacity micromaps](#spheres-linear-swept-spheres-and-opacity-micromaps)
//!   describes. The flag
//!   [`AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE`]
//!   makes each unknown state of a micromap count as opaque or transparent.
//!
//! [`Operation`] gained a variant for each new call that reports errors of
//! its own:
//!
//! - Textures: `CreateTextureView`, `GetFormatSupport`, and `UploadTexture`.
//! - Fences: `CreateFence`, `GetFenceValue`, and `WaitForFence`. An error of
//!   [`CommandQueue::submit_with`] reports [`Operation::Submit`].
//! - Indirect commands: `DispatchIndirect`, `DrawIndirect`, and
//!   `DrawIndexedIndirect`.
//! - Timestamps: `CreateTimestampPool`, `WriteTimestamp`, and
//!   `ReadTimestamps`.
//! - Read-backs: `RecordReadback` and `ReadReadback`.
//! - Debug groups: `PushDebugGroup`, `PopDebugGroup`, and
//!   `InsertDebugMarker`.
//! - Ray tracing: `CreateSphereData`, `CreateLinearSweptSpheresData`,
//!   `CreateMicromapData`, `GetMicromapSizes`, `CreateMicromap`,
//!   `BuildMicromap`, `CreateOpacityMicromapLinkData`, and
//!   `LinkOpacityMicromap`.
//! - Resource tables: `CreateResourceTable`, `GetDescriptorHandle`,
//!   `AttachResourceTable`, and `SetDescriptorHandle`.

#![expect(
    unsafe_code,
    reason = "the crate calls the generated bindings of slang-rhi and the reflection functions of Slang, which only unsafe code can do"
)]

mod acceleration;
mod buffer;
mod buffer_handles;
mod callback;
mod code_layout;
mod command;
mod compile_session;
mod cooperative_vector;
mod debug;
mod device;
mod error;
#[cfg(test)]
mod fake;
mod fence;
mod format;
mod geometry_feature;
mod guard;
mod indirect;
mod instance;
mod lookup;
mod owned;
mod parameters;
mod program;
mod query;
mod ray_tracing;
mod readback;
mod render_pass;
mod render_pipeline;
mod resource_table;
mod sampler;
mod shader_object;
mod texture;
mod texture_access;
mod texture_upload;
mod texture_view;
mod timestamp;

pub use acceleration::{
    AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputLinearSweptSpheres,
    AccelerationStructureBuildInputProceduralPrimitives, AccelerationStructureBuildInputSpheres,
    AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputs,
    AccelerationStructureBuildMode, AccelerationStructureCopyMode,
    AccelerationStructureGeometryFlags, AccelerationStructureInstanceDesc,
    AccelerationStructureInstanceFlags, AccelerationStructureKind, AccelerationStructureSizes,
    CompactedSizeQuery, InstanceBuffer, LinearSweptSpheresData, LinearSweptSpheresEndCaps,
    LinearSweptSpheresIndexingMode, Micromap, MicromapBuildDesc, MicromapBuildFlags, MicromapData,
    MicromapEntry, MicromapSizes, MicromapTriangle, MicromapUsage, OpacityMicromapFormat,
    OpacityMicromapIndex, OpacityMicromapLink, OpacityMicromapLinkData,
    OpacityMicromapSpecialIndex, SphereData, SphereVertices,
};
pub use buffer::{Buffer, BufferDesc, BufferUsage, MemoryType};
pub use callback::{DebugMessage, DebugMessageSource, DebugMessageType};
pub use command::{CommandBuffer, CommandEncoder, CommandQueue, ComputePassEncoder};
pub use compile_session::{CompileSession, CompileSessionDesc};
pub use cooperative_vector::{
    CooperativeVectorComponentType, CooperativeVectorConversionDesc, CooperativeVectorMatrixDesc,
    CooperativeVectorMatrixLayout, CooperativeVectorProperties,
};
pub use device::{Adapter, AdapterType, Device, DeviceDesc, DeviceInfo, DeviceType, adapters};
pub use error::{Error, ErrorKind, Operation, Result};
pub use fence::{Fence, FenceDesc, SubmitDesc};
pub use format::{Format, FormatSupport};
pub use indirect::{DispatchArguments, DrawArguments, DrawIndexedArguments, IndirectPromise};
pub use program::{ComputePipeline, ShaderProgram};
pub use ray_tracing::{
    BuiltInIntersection, HitGroupDesc, RayTracingPassEncoder, RayTracingPipeline,
    RayTracingPipelineDesc, RayTracingPipelineFlags, RayTracingSizes, ShaderTable, ShaderTableDesc,
};
pub use readback::Readback;
pub use render_pass::{ColourLoadOp, DepthLoadOp, RenderPassDesc, RenderPassEncoder};
pub use render_pipeline::{
    Blend, CullMode, InputSlotClass, MAX_VERTEX_STREAMS, RenderPipeline, RenderPipelineDesc,
    VertexFormat, VertexStreamDesc,
};
pub use resource_table::{BindlessLimits, DescriptorHandle, DescriptorHandleKind, ResourceTable};
pub use sampler::{
    ComparisonFunc, Sampler, SamplerDesc, TextureAddressingMode, TextureFilteringMode,
};
pub use shader_object::{ShaderObject, ShaderOffset};
pub use slang_compiler;
pub use texture::{Texture, TextureDesc, TextureDimension, TextureUsage};
pub use texture_view::{TextureView, TextureViewDesc};
pub use timestamp::TimestampPool;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;
