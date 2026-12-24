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
//! use slang_compiler::{Component, GlobalSession};
//! use slang_rhi::{BufferDesc, BufferUsage, Device, DeviceOptions, DeviceType};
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
//! let mut options = DeviceOptions::new(GlobalSession::new()?);
//! options.device_type(DeviceType::Vulkan);
//! let device = Device::new(&options)?;
//!
//! let session = device.slang_session();
//! let module = session
//!     .load_module_from_source("double", "double.slang", KERNEL)?
//!     .into_value();
//! let entry_point = module.entry_point("main")?;
//! let linked = session
//!     .compose(&[Component::Module(&module), Component::EntryPoint(&entry_point)])?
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
//! let mut encoder = queue.encoder()?;
//! encoder.compute_pass(|pass| {
//!     let mut root = pass.bind_pipeline(&pipeline)?;
//!     if let Some(factor) = root.offset_of("factor")? {
//!         root.set_data(factor, &2.0_f32.to_le_bytes())?;
//!     }
//!     if let Some(target) = root.offset_of("values")? {
//!         root.set_buffer(target, &values)?;
//!     }
//!     drop(root);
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
//! # Ownership and threads
//!
//! Every object that a device creates holds the device, so a device lives as
//! long as any of its objects. A compute pass exists only inside the closure
//! of [`CommandEncoder::compute_pass`], a render pass only inside the closure
//! of [`CommandEncoder::render_pass`], a ray tracing pass only inside the
//! closure of [`CommandEncoder::ray_tracing_pass`], and a shader object
//! borrows its pass, so neither can be used after the pass ends.
//!
//! No type that holds an object of slang-rhi is [`Send`] or [`Sync`], because
//! slang-rhi documents no rule for the use of its objects from several
//! threads. A program that uses several threads opens a device on each. The
//! calls of the crate through the one instance of slang-rhi of the process,
//! which [`adapters`] and [`Device::new`] make, run one at a time.
//!
//! The crate keeps the debug callback object of each device until the
//! process exits, together with the closure that
//! [`DeviceOptions::debug_callback`] sets, because slang-rhi gives no notice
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
//! [`DeviceOptions::debug_callback`], which gets each one as a
//! [`DebugMessage`]. A device works without a closure.
//!
//! slang-rhi calls the closure from the thread of the call that caused the
//! message or from a thread of the driver, and from several threads at once.
//!
//! The messages that Slang reports while slang-rhi compiles a kernel also
//! become the diagnostics of the error of the failed call, which
//! [`Error::diagnostics`] returns, whether or not the program sets a closure.
//!
//! [`DeviceOptions::validation`] turns on the debug device of slang-rhi,
//! which checks each call against the rules of slang-rhi and reports a
//! violation through the debug callback. It does not turn on the validation
//! layer of Vulkan or the debug layer of Direct3D 12.
//!
//! # What the crate does not cover
//!
//! The crate wraps the compute path, the path of a draw, ray tracing with
//! acceleration structures, ray queries, and ray tracing pipelines, and the
//! matrices of cooperative vectors only. It has no surfaces or windows,
//! fences, mapped buffers, indirect dispatches or draws, or queries other than
//! that of the compacted size of an acceleration structure. Its only copy
//! commands are the upload into a buffer, the copy of an acceleration
//! structure, and the conversion of matrices, and it has no clear commands. A
//! program that needs one of them calls the raw bindings of `slang-rhi-sys`
//! under their safety contract. These limits also apply:
//!
//! - A device opens only with [`DeviceType::Vulkan`] on Linux and
//!   [`DeviceType::D3d12`] on Windows, or with [`DeviceType::Default`], which
//!   selects that API, and on both platforms with [`DeviceType::Cuda`] and
//!   [`DeviceType::Cpu`] in a build with their features, as the section
//!   Features states. A device of any other type fails to open.
//! - The crate creates no buffer with a format, so a parameter takes only a
//!   raw buffer, such as a `StructuredBuffer`, a `RWStructuredBuffer`, or a
//!   `ByteAddressBuffer`, and not a typed buffer such as `RWBuffer<float>`.
//! - A texture is two-dimensional with one mip level, one layer, and one
//!   sample, of one of the formats of [`Format`]. A shader reads it through a
//!   parameter such as a `Texture2D` and a separate `SamplerState`. A texture
//!   that a shader writes, such as a `RWTexture2D`, and a texture combined
//!   with a sampler, such as a `Sampler2D`, are refused.
//! - On Vulkan, a texture created without initial data has undefined
//!   contents until a render pass clears or draws into it. A texture of
//!   [`Format::D32Float`] takes no initial data, so a render pass with that
//!   texture as its only target clears it.
//! - A render pipeline draws lists of triangles into one colour target and
//!   an optional depth target, with counter-clockwise front faces. Each
//!   vertex stream holds one attribute at the start of each element and
//!   names the semantic of its input, because Direct3D 12 matches inputs by
//!   semantic.
//! - A draw refuses a texture that a shader object of its pass binds and
//!   that is also a target of the pass. The crate does not read the values of
//!   an index buffer, so an index past the end of a vertex buffer reaches the
//!   device, which reads zeros or values from within the buffer for it.
//! - On Vulkan, slang-rhi clamps the depth of a fragment outside the range
//!   from 0 to 1 instead of clipping the triangle, as Direct3D 12 does.
//! - On Direct3D 12, slang-rhi fails to create a compute or render pipeline
//!   from a program with both a `ConstantBuffer` parameter and a global
//!   `uniform` parameter, and returns an error with no diagnostics. The same
//!   program with a `ParameterBlock` in place of the `ConstantBuffer`, or
//!   without the global `uniform`, works.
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
//! - [`ShaderObject::offset_of`] crashes the process inside Slang when it looks
//!   for any field, also one that exists, of a structure that inherits from
//!   another one, such as `struct S : B { float y; };`. Give the structure a
//!   field of the type of the base instead of inheriting. Otherwise, a
//!   parameter `uniform S t;` can only be set as a whole, with
//!   [`ShaderObject::set_data`] at the offset of `t`, and the contents of a
//!   `ConstantBuffer<S>` cannot be set.
//! - On Vulkan, slang-rhi binds an array of `ConstantBuffer` parameters, such
//!   as `ConstantBuffer<Params> constants[3];`, as if it had one element, so
//!   every element after the first holds wrong values in the kernel.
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
//! - On Vulkan, a parameter that is left without a buffer works only on a
//!   driver with the feature `nullDescriptor`, which the crate does not check.
//!   On CUDA and the CPU, a kernel that uses such a parameter fails, as
//!   [`ShaderObject::set_buffer`] describes.
//! - A build of an acceleration structure does not read its indices, so an
//!   index past the vertex count of its geometry reaches the device, which is
//!   not valid use of the graphics API.
//! - On Vulkan, slang-rhi orders no two builds of acceleration structures
//!   that share a scratch buffer, no read after an update in place, and no two
//!   builds of one command buffer into one structure.
//!   [`CommandEncoder::build_acceleration_structure`] states what a program
//!   does instead. The crate does not refuse these uses.
//! - On WARP, the software adapter of Windows, rays can miss geometry of an
//!   acceleration structure after an update of a compacted or cloned copy, or
//!   after an update into another structure, without an error.
//!   [`BuildMode::Update`] states what a program does instead. Hardware
//!   adapters are not known to be affected, but none was tested on Direct3D 12.
//! - On Vulkan, slang-rhi orders no two uploads into one buffer that follow
//!   each other in one command buffer, so give such uploads ranges that do
//!   not overlap. The crate does not refuse an overlap.
//! - The crate does not read what a shader does with cooperative vectors. A
//!   combination of component types that
//!   [`Device::cooperative_vector_properties`] does not list can end the
//!   process when a pipeline is created. The offset of a matrix that a shader
//!   passes must be a multiple of 64 bytes and that of a vector a multiple of
//!   16. The product is otherwise undefined, and no message says so.
//! - On Vulkan, slang-rhi does not order a conversion of matrices in a command
//!   encoder with the commands around it, as
//!   [`CommandEncoder::convert_cooperative_vector_matrices`] states.
//! - A shader has to stay within the buffer whose address
//!   [`ShaderObject::set_buffer_address`] wrote. The crate checks no access
//!   through a pointer, and it does not recognize an address that a shader
//!   computes from an integer or reads from the contents of a buffer, as
//!   [`ShaderObject::set_data`] states.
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
//! `DeviceOptions::optix_include_dir`, because NVRTC needs the headers to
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
//! [`DeviceType::Default`] never selects either type. A CUDA device offers
//! no render pipelines, render passes, or ray queries, and it offers
//! acceleration structures and ray tracing pipelines only in a build with
//! `optix`. A CPU device offers none of these and no textures or samplers
//! either. A call that needs one returns an error of kind
//! [`ErrorKind::Unsupported`]. The CPU device reports every limit of
//! [`DeviceInfo`] as 0 except the largest count of thread groups, and the
//! crate reads a 0 as a limit that the device does not report.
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
//! CUDA limits the uniform data of a program. The global `uniform` parameters
//! take at most 65536 bytes, above which the creation of the pipeline fails
//! with an error of CUDA about invalid PTX. The `uniform` parameters of an entry
//! point take at most about 32 KB, above which the kernel fails. Move larger
//! data to a buffer.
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
//!   with [`BuildMode::Build`] instead.
//! - An update works only in place, and a copy with [`CopyMode::Clone`] needs
//!   a source that was built with [`BuildFlags::ALLOW_COMPACTION`].
//! - OptiX refuses a ray tracing pipeline whose payload is larger than the
//!   payload size of its [`RayTracingPipelineDesc`], with the kind
//!   [`ErrorKind::Compile`], where Vulkan runs it. Slang rounds a payload
//!   with a `float4` field up to a multiple of 16 bytes.
//! - Slang does not compile `TraceRayInline` for CUDA, and slang-rhi reports
//!   no ray queries there, so a compute kernel on CUDA cannot trace rays.
//!
//! NVRTC compiles the OptiX modules of a ray tracing pipeline when the
//! pipeline is created, so the creation needs the OptiX headers that
//! `DeviceOptions::optix_include_dir` names. Without them, it fails with the
//! kind [`ErrorKind::Compile`] and the message of NVRTC.
//!
//! # Features
//!
//! The crate has three Cargo features, all off by default, which forward to
//! the features of the same names of the crate of raw bindings:
//!
//! - `cuda` adds [`DeviceType::Cuda`].
//! - `optix` turns on `cuda`, compiles OptiX into slang-rhi, and adds
//!   `DeviceOptions::optix_include_dir`.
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
//! # Changes from 0.2.0-alpha.1
//!
//! The crate gained ray tracing, the CUDA and CPU devices behind the features
//! `cuda`, `optix`, and `cpu`, uploads into an existing buffer, addresses of
//! buffers for the pointers of a shader, and cooperative vectors.
//!
//! One call refuses what the published release `0.2.0-alpha.1` accepted:
//! [`ShaderObject::set_data`] now fails with
//! [`ErrorKind::InvalidArgument`] when its bytes cover a pointer. Set the
//! pointer with [`ShaderObject::set_buffer_address`] instead.
//!
//! On Linux, the build no longer needs the development headers of Xlib, the C
//! library of the X Window System.

#![expect(
    unsafe_code,
    reason = "the crate calls the generated bindings of slang-rhi and the reflection functions of Slang, which only unsafe code can do"
)]

mod acceleration;
mod buffer;
mod callback;
mod command;
mod compile_session;
mod cooperative_vector;
mod device;
mod error;
#[cfg(test)]
mod fake;
mod guard;
mod instance;
mod lookup;
mod owned;
mod program;
mod ray_tracing;
mod render_pass;
mod render_pipeline;
mod sampler;
mod shader_object;
mod texture;

pub use acceleration::{
    AabbGeometry, AccelerationStructure, AccelerationStructureKind, AccelerationStructureSizes,
    Build, BuildFlags, BuildInputs, BuildMode, CompactedSizeQuery, CopyMode, GeometryFlags,
    Instance, InstanceBuffer, InstanceFlags, TriangleGeometry,
};
pub use buffer::{Buffer, BufferDesc, BufferUsage, MemoryType};
pub use callback::{DebugMessage, DebugMessageSource, DebugMessageType};
pub use command::{CommandBuffer, CommandEncoder, ComputePass, Queue};
pub use compile_session::{CompileSession, CompileSessionDesc};
pub use cooperative_vector::{
    CooperativeVectorComponentType, CooperativeVectorConversionDesc, CooperativeVectorMatrixDesc,
    CooperativeVectorMatrixLayout, CooperativeVectorProperties,
};
pub use device::{Adapter, AdapterType, Device, DeviceInfo, DeviceOptions, DeviceType, adapters};
pub use error::{Error, ErrorKind, Operation, Result};
pub use program::{ComputePipeline, ShaderProgram};
pub use ray_tracing::{
    HitGroupDesc, RayTracingPass, RayTracingPipeline, RayTracingPipelineDesc, ShaderTable,
    ShaderTableDesc,
};
pub use render_pass::{ColourLoad, DepthLoad, RenderPass, RenderPassDesc};
pub use render_pipeline::{
    Blend, CullMode, MAX_VERTEX_STREAMS, RenderPipeline, RenderPipelineDesc, StepMode,
    VertexFormat, VertexStream,
};
pub use sampler::{AddressMode, FilterMode, Sampler, SamplerDesc};
pub use shader_object::{ShaderObject, ShaderOffset};
pub use texture::{Format, Texture, TextureDesc, TextureUsage};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;
