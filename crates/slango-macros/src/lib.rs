//! Compiles a Slang file while a crate builds and generates typed Rust
//! bindings to its compute kernels and ray tracing pipelines, for `slango`.
//!
//! [Slang](https://shader-slang.org) is a language for shaders, the programs
//! that run on a graphics processing unit (GPU). The crate
//! [`slango`](../slango/index.html) runs the compute entry points of a Slang
//! module, its kernels, which are functions that run a general computation on
//! the GPU, and sets each parameter by name. A misspelled name or a value of
//! the wrong type therefore fails only when the program runs.
//!
//! The macro [`shader!`] turns these mistakes into compile errors. It
//! compiles a Slang file while the calling crate builds, and generates a
//! struct `Shader` with a typed kernel for each compute entry point. For a
//! file that traces rays, it also generates the items that
//! [Ray tracing](#ray-tracing) describes. The documentation of [`shader!`]
//! lists every generated item.
//!
//! Use the macro when the Slang file is part of the crate, and the runtime
//! API of `slango` when a program chooses its shaders while it runs. The
//! generator behind the macro is the crate [`slango_codegen`].
//!
//! The generated code names `slango` by the path `::slango`, so the calling
//! crate depends on `slango` directly, under that name, as well as on this
//! crate. `slango` does not re-export the macro.
//!
//! The generated code follows the backend of the `slango` of the calling
//! crate, its feature `wgpu` or `rhi`, as the documentation of [`shader!`]
//! describes, so this crate has no feature that chooses the backend.
//!
//! # Examples
//!
//! This example calls the macro for a Slang file beside the Rust file and
//! runs its kernel `saxpy`, which computes `result = a * x + y`. The macro
//! resolves the path against the directory of the Rust file that calls it.
//! A doctest has no Slang file beside it, so the example is not a doctest:
//!
//! ```text
//! mod saxpy {
//!     slango_macros::shader!("saxpy.slang");
//! }
//!
//! fn run(device: &slango::Device) -> slango::Result<Vec<f32>> {
//!     let x = slango::Buffer::from_slice(device, &[1.0_f32, 2.0, 3.0, 4.0])?;
//!     let y = slango::Buffer::from_slice(device, &[1.0_f32; 4])?;
//!     let result = slango::Buffer::<f32>::zeroed(device, 4)?;
//!     let shader = saxpy::Shader::load(device)?;
//!     let args = saxpy::SaxpyArgs { a: 2.0, count: 4, x: &x, y: &y, result: &result };
//!     shader.saxpy.dispatch(&args, [4, 1, 1])?;
//!     result.read()
//! }
//! ```
//!
//! The example program `typed-kernel` in the repository of this crate calls
//! the macro in the same way, runs the kernel, and checks its results.
//!
//! # Ray tracing
//!
//! A ray tracing pipeline starts rays in a ray generation entry point, a
//! function marked `[shader("raygeneration")]`, and runs other entry points
//! where a ray hits or misses the geometry. For a file with a ray generation
//! entry point, the macro generates an enumeration for each stage that the
//! file has an entry point of, the structs that describe a pipeline, and the
//! struct `RayTracingArgs` with the global parameters of the file. An entry
//! point or a parameter that the Rust code names wrongly is then a compile
//! error.
//!
//! These items exist only when the `slango` of the calling crate has the
//! feature `rhi`, for which
//! [Finding the Slang library](#finding-the-slang-library) shows the
//! dependencies. The device has to offer ray tracing pipelines, which
//! [`slango::Device::ray_tracing_support`](../slango/struct.Device.html#method.ray_tracing_support)
//! reports.
//!
//! A program takes these steps:
//!
//! 1. It builds the acceleration structures, the geometry that rays are
//!    traced through, with `slango`, as the
//!    [ray tracing section of `slango`](../slango/index.html#ray-tracing)
//!    describes.
//! 2. It loads the file with `Shader::load`.
//! 3. It creates a pipeline with `Shader::ray_tracing_pipeline` from a
//!    `RayTracingDesc`, which names the entry points and the hit groups, the
//!    sets of entry points that run where a ray hits a geometry, and states
//!    the limits of the pipeline.
//! 4. It traces rays with `RayTracingPipeline::trace`, which takes a ray
//!    generation entry point, a `RayTracingArgs`, and the number of rays
//!    along each axis. It can trace with one pipeline many times.
//!
//! This example renders one sample of each pixel of an image of 256 by 256
//! pixels with a copy of the Slang file of the example program `path-tracer`.
//! In `scene`, the instance of the room selects the hit group 0, and that of
//! the sphere the hit group 1. The largest payload is the 36 bytes that the
//! callable entry point takes, and the hit attributes are a `float3`.
//!
//! The items need the feature `rhi` of `slango`, and a doctest has no Slang
//! file beside it, so the example is not a doctest:
//!
//! ```text
//! mod path_tracer {
//!     slango_macros::shader!("path-tracer.slang");
//! }
//!
//! use path_tracer::{
//!     Callable, ClosestHit, HitGroup, Intersection, Miss, RayGeneration, RayTracingArgs,
//!     RayTracingDesc, Shader,
//! };
//!
//! fn render(device: &slango::Device, scene: &slango::Tlas) -> slango::Result<Vec<[f32; 4]>> {
//!     let shader = Shader::load(device)?;
//!     let pipeline = shader.ray_tracing_pipeline(&RayTracingDesc {
//!         ray_generation: &[RayGeneration::TracePaths],
//!         miss: &[Miss::MissBlack],
//!         callable: &[Callable::ShadeSurface],
//!         hit_groups: &[
//!             HitGroup {
//!                 name: "room",
//!                 closest_hit: Some(ClosestHit::RoomHit),
//!                 intersection: None,
//!             },
//!             HitGroup {
//!                 name: "sphere",
//!                 closest_hit: Some(ClosestHit::SphereClosestHit),
//!                 intersection: Some(Intersection::SphereIntersect),
//!             },
//!         ],
//!         max_payload_size: 36,
//!         max_attribute_size: 12,
//!         max_recursion: 1,
//!     })?;
//!     let accumulation = slango::Buffer::<[f32; 4]>::zeroed(device, 256 * 256)?;
//!     let args = RayTracingArgs {
//!         scene,
//!         accumulation: &accumulation,
//!         width: 256,
//!         height: 256,
//!         sample_index: 0,
//!         sphere_radius: 0.4,
//!     };
//!     pipeline.trace(RayGeneration::TracePaths, &args, [256, 256, 1])?;
//!     accumulation.read()
//! }
//! ```
//!
//! A kernel can trace rays as well, with ray queries. A kernel with a
//! parameter of an acceleration structure is a method of `Shader` that
//! returns a [`slango::Result`](../slango/type.Result.html), in place of a
//! field. The kernel `traceQueries` of the same file is
//! `shader.trace_queries()?`, whose `dispatch` takes a `TraceQueriesArgs`.
//!
//! The method of a kernel that uses the structure needs the feature `rhi`
//! too. Where the device rejects the kernel, such as a device without ray
//! queries, the method fails with the error kind `Unsupported` of `slango`,
//! and the rest of the file still works.
//!
//! The example program `path-tracer` in the repository of this crate, in
//! `examples/src/bin/path-tracer/`, builds the scene and renders it in both
//! ways. [Limits](#limits) states what is not checked about a pipeline, which
//! files the macro refuses, and which files do not load on a CUDA or CPU
//! device.
//!
//! # Compile errors
//!
//! The macro reports every failure as a compile error at the call. The
//! message is the text of the error and of each of its causes, as
//! [`slango_codegen::Error::report`] gives it, and the causes of a Slang
//! file that does not compile hold the messages of Slang. The documentation
//! of [`shader!`] lists the failures.
//!
//! # Versions
//!
//! This crate requires [`slango_codegen`] of exactly its own version. That
//! crate explains why `slango` must have the same version too, so depend on
//! the `slango` of the same version as this crate.
//!
//! The generated code also checks at compile time that the `slango` it
//! builds against encodes compiled modules as the generator did. A mismatch
//! fails to compile at that check, or fails when `Shader::load` runs.
//!
//! # Lints
//!
//! The generated `Shader` keeps its module in a private field beside the
//! public field of each kernel. A generated struct of the element of a
//! structured buffer keeps its padding, or a field of zero size where its
//! layout has no padding, in private fields. A crate that enables the Clippy
//! lint `clippy::partial_pub_fields` therefore puts an `#[expect]` of that
//! lint, with a reason, on the module that calls the macro.
//!
//! In a file with no kernel, or whose kernels all have a parameter of an
//! acceleration structure, the geometry that rays are traced through,
//! `Shader` has no public field. When such a file also has no structured
//! buffer of a structure, leave the `#[expect]` out, because the compiler
//! reports it as unfulfilled.
//!
//! The generated structs and the enumerations of ray tracing entry points are
//! exhaustive, so a crate that enables `clippy::exhaustive_structs` or
//! `clippy::exhaustive_enums` gets these lints where the module that calls
//! the macro is public. A new entry point then adds a variant to a public
//! enumeration, which can break a crate that matches on it. The first entry
//! point of a stage other than ray generation also adds a public field to
//! `RayTracingDesc`, to `HitGroup`, or to both, and the removal of the last
//! one removes that field. Either change breaks the struct expressions of that
//! struct, also in the crates that depend on the calling crate.
//!
//! A generated `new` with more than seven arguments carries an `#[expect]`
//! of `clippy::too_many_arguments`. A crate that raises the Clippy setting
//! `too-many-arguments-threshold` to that number of arguments or more gets
//! the warning `unfulfilled_lint_expectations` on that `new`.
//!
//! # Limits
//!
//! The macro has these limits:
//!
//! - A C++ exception that escapes Slang during the expansion ends the
//!   compiler, with one line on standard error and no compile error.
//! - The compiled code that the macro embeds depends on the Slang of the
//!   machine that builds the crate.
//! - The generated code holds the absolute paths of the Slang file and of
//!   every file that Slang read for it, on the machine that builds the
//!   crate.
//! - A new file that would change how an `import` resolves does not make
//!   Cargo build the crate again.
//! - Each call runs Slang again on every compilation of the calling crate.
//! - A release build compiles `slango` and its dependencies twice, once for
//!   the program and once for the macro, which runs inside the compiler.
//! - The program loads the Slang library when it starts, through `slango`,
//!   although `Shader::load` makes no call into Slang with the feature `wgpu`
//!   of `slango`.
//! - Each call compiles the Slang file twice, once more for the layout of
//!   structures with the feature `rhi` of `slango`.
//! - That second compilation does not define the preprocessor macros that a
//!   device defines for its graphics API, such as `__VULKAN__` or
//!   `__D3D12__`. Where the structures or the kernels of a file depend on
//!   them, the generated bindings can differ from what `Shader::load`
//!   reflects with the feature `rhi`, and the load or a dispatch then fails
//!   with an error of `slango` instead of running with the wrong layout.
//! - With the feature `rhi` of `slango`, the program holds the text of the
//!   Slang file and of every module that it imports, with their absolute
//!   paths on the machine that built the crate.
//! - With the feature `rhi` of `slango`, a file that the Slang file or a
//!   module that it imports includes with `#include`, or a part of a module
//!   that it adds with `__include`, is not embedded. `Shader::load` reads it
//!   from its path on the machine that built the crate, as it is when the
//!   program runs, and fails with the error kind `Compile` of `slango` where
//!   that file does not exist. A module that `import` names is embedded and
//!   has no such limit.
//! - The method, the kernel struct, and the arguments struct of a kernel that
//!   uses an acceleration structure, and every item for ray tracing
//!   pipelines, exist only with the feature `rhi` of `slango`. With the
//!   feature `wgpu`, a program that names one of them fails to compile with an
//!   error such as `E0432` or `E0599`, whose text does not name the feature.
//! - Three limits that a `RayTracingDesc` states are not checked against the
//!   Slang file. They are the size of the
//!   [ray payload](../slango/struct.RayTracingPipelineBuilder.html#method.max_payload_size),
//!   the data that a ray carries between entry points, the size of the
//!   [hit attributes](../slango/struct.RayTracingPipelineBuilder.html#method.max_attribute_size),
//!   the data that describes a hit, and the
//!   [depth of recursion](../slango/struct.RayTracingPipelineBuilder.html#method.max_recursion).
//!   The order of the [hit groups](../slango/struct.HitGroup.html), the sets
//!   of entry points that run where a ray hits a geometry, is not checked
//!   against the
//!   [offset](../slango/struct.Instance.html#method.with_hit_group_offset)
//!   by which each instance, a placed geometry, selects its group. A limit
//!   that is too small, or another order, can give a wrong image with no
//!   error.
//! - On a CUDA or CPU device, a file does not load when one of its kernels
//!   directly calls `TraceRayInline`, the Slang method that traces a ray
//!   inside a kernel, because Slang refuses the call for these targets. On a
//!   CPU device, a file with a ray generation entry point that calls
//!   `TraceRay` does not load either. `Shader::load` then fails with the
//!   error kind `Compile` of `slango`, also for the other kernels of the
//!   file.
//! - On a CUDA device, a structure in a structured buffer can have another
//!   layout than its generated struct, because the device aligns some vectors
//!   more strictly. A buffer of such a struct then fails to bind with the
//!   error kind `InvalidArgument` of `slango`, so the kernel reads no wrong
//!   data. Either declare the components of the vectors as separate scalars,
//!   or place each vector of two 32-bit components at a multiple of 8 bytes
//!   and each vector of four at a multiple of 16 bytes, and keep the size of
//!   the structure a multiple of the largest of these.
//! - The macro refuses a file with a ray generation entry point, a function
//!   marked `[shader("raygeneration")]` that starts the tracing of rays, when
//!   the file also holds one of two global buffers. One is a buffer of the
//!   shader record, marked `[[vk::shader_record]]`, whose values belong to
//!   one entry of the table of functions that a ray can run. The other is a
//!   push-constant buffer, marked `[[vk::push_constant]]`, a small block of
//!   values that a program passes with each run. The macro refuses the file
//!   even when no ray tracing entry point, a function that a ray tracing
//!   pipeline runs, uses the buffer, and although a CUDA device can load the
//!   file with
//!   [`slango::Device::load_module`](../slango/struct.Device.html#method.load_module).
//!
//! # Features
//!
//! - `vendored`, off by default: enables the feature `vendored` of
//!   slango-codegen, so that the macro compiles with a Slang built from
//!   source and linked statically into the macro, in place of the Slang
//!   shared library of a Vulkan SDK, and the build needs no Vulkan SDK for
//!   the macro. It adds and removes no item of the API.
//!
//! Cargo resolves the features of the macro, which runs on the build
//! machine, apart from those of the program. The feature `vendored` of
//! slango therefore does not reach the Slang that the macro links, and the
//! feature of this crate does not reach the Slang that the program links. A
//! program that needs no Vulkan SDK at build time enables `vendored` on both:
//!
//! ```toml
//! [dependencies]
//! slango = { version = "0.3.0-alpha.1", features = ["vendored"] }
//! slango-macros = { version = "0.3.0-alpha.1", features = ["vendored"] }
//! ```
//!
//! Both copies of Slang are built once from one source tree, because the
//! macro and the program share the shared folder of the Cargo target
//! directory in which the crate slang-src keeps the source tree and the
//! built libraries. The crate documentation of slang-src describes that
//! folder and what the build needs.
//!
//! # Platform support
//!
//! The crate supports the platforms of `slango`, which are Linux on x86-64,
//! Windows on x86-64, and macOS on Apple silicon and on x86-64. The
//! generated code runs on the backend of the program's `slango`, so with
//! its feature `rhi` it builds only where that backend builds, on Linux with
//! the GNU C library and on Windows on x86-64.
//!
//! # Finding the Slang library
//!
//! The macro runs Slang inside the compiler, so building a crate that calls
//! it needs Slang, as building `slango` does. By default, that is the Slang
//! of the Vulkan SDK that `VULKAN_SDK` names, as the crate
//! `slang-compiler-sys` describes. With the feature `vendored`, it is a Slang
//! built from source and linked statically into the macro, as
//! [Features](#features) describes, and the rest of this section does not
//! apply. On a machine without a Vulkan SDK, a build with the feature on only
//! one of `slango` and this crate stops with the error that starts
//! `VULKAN_SDK is not set`, because the other copy of Slang still links the
//! Slang of a Vulkan SDK. A documentation build expands the macro with Slang
//! like any other build.
//!
//! The feature `rhi` of `slango` always builds the program's copy of Slang
//! from source, and it does not reach the macro's copy either. A program on
//! that backend without a Vulkan SDK at build time therefore enables
//! `vendored` on this crate:
//!
//! ```toml
//! [dependencies]
//! slango = { version = "0.3.0-alpha.1", default-features = false, features = ["rhi"] }
//! slango-macros = { version = "0.3.0-alpha.1", features = ["vendored"] }
//! ```
//!
//! The macro's copy of `slango` keeps the backend `wgpu`, because it only
//! compiles the Slang file and creates no device. Cargo resolves the
//! features of the two copies apart, so the program's copy keeps exactly one
//! backend.
//!
//! With the Vulkan SDK, the macro library links the Slang shared library, so
//! the compiler has to find that library when it loads the macro. Without
//! it, every build of a crate that calls the macro fails with error `E0463`,
//! which names the crate `slango_macros` and not the missing library.
//!
//! On Linux and macOS, the build script of this crate stores
//! `$VULKAN_SDK/lib` in the macro library as its rpath, a directory in which
//! the dynamic loader looks, so the build needs no library path. The build
//! script stops when `VULKAN_SDK` is not valid UTF-8 or contains a comma,
//! which the linker would misread.
//!
//! On macOS, also put `$VULKAN_SDK/lib` on `DYLD_LIBRARY_PATH`, because the
//! rpath alone may not suffice there. On Windows, a library has no rpath, so
//! `$VULKAN_SDK\Bin`, which holds `slang-compiler.dll`, has to be on `PATH`
//! when the compiler runs.
//!
//! # Changes from 0.2.0-alpha.1
//!
//! A Slang file with a ray generation entry point, a function marked
//! `[shader("raygeneration")]`, can fail to compile although the published
//! release `0.2.0-alpha.1` of this crate accepted it. The macro reports an
//! error when `slango` does not support one of the ray tracing entry points
//! of the file, for one of these reasons:
//!
//! - A ray tracing entry point has a `uniform` parameter of its own. Declare
//!   it as a global parameter.
//! - The file has a global buffer of the shader record, which `slango` does
//!   not support. The macro also refuses a file with a kernel and such a
//!   buffer when the file has no ray generation entry point. Move the kernels
//!   to a file without the buffer.
//! - The file has a global push-constant buffer, even when only its kernels
//!   use it. Move the ray tracing entry points to a file of their own.
//! - The file has a global parameter of a type that `slango` does not
//!   support, even when no ray tracing entry point uses it.
//!
//! Such a file can also fail in the macro itself, because the macro now
//! generates the items for its ray tracing pipelines:
//!
//! - A global parameter has a type for which the macro has no Rust type, such
//!   as a structured buffer of `float3`, even when no kernel uses it.
//! - A kernel or a structure has the Rust name of one of these items, such as
//!   a kernel `miss` beside a miss entry point, which both give `Miss`, or two
//!   entry points of one stage give one Rust name. Rename one of the two.
//! - In a file without a kernel, the names of the global parameters and of
//!   their structures give no usable Rust names. Two global parameters, or
//!   two fields of one structure, give one name, such as `frameIndex` and
//!   `frame_index`, two different structures have the same name, or a name is
//!   reserved, such as a parameter `self` or a structure `Shader`. Rename one
//!   of the two, or the item with the reserved name.
//!
//! A file that the macro now refuses for one of these reasons still loads
//! with
//! [`slango::Device::load_module`](../slango/struct.Device.html#method.load_module),
//! except a file with a kernel and a global buffer of the shader record.
//! `load_module` refuses that file too, even when the kernel does not use the
//! buffer, on every device for which Slang reports the buffer as one of the
//! shader record. A CUDA device still loads it.
//!
//! The macro still refuses a file with a kernel that has a `Tuple` among its
//! parameters, because the fields of a `Tuple` have no names. Its error now
//! says so, where it was about a Rust name before. `load_module` accepted such
//! a file and now refuses it too. Declare a structure instead.
//!
//! The macro now accepts two kinds of file that the published release
//! refused: a file with a kernel that has a parameter of an acceleration
//! structure, and a file with a global `ByteAddressBuffer` or
//! `RWByteAddressBuffer` that no kernel uses. Each kernel with such a
//! parameter is a method of `Shader`, as the documentation of [`shader!`]
//! describes, and every other kernel stays a field.
//!
//! The generated items for ray tracing pipelines are new, as
//! [Ray tracing](#ray-tracing) describes.

use proc_macro::TokenStream;
use syn::LitStr;

const EXPECTED: &str = "shader! takes one string literal, the path of a Slang file";

/// Compiles the Slang file at a path and generates typed bindings to its
/// compute kernels and ray tracing pipelines where the macro is called.
///
/// Call the macro once in a module of its own, with one string literal, the
/// path of the `.slang` file, relative to the directory of the Rust file
/// that calls the macro, as for [`include_str!`]. A compute entry point, or
/// kernel, is a function of the file marked `[shader("compute")]`, which
/// runs as a general computation on the graphics processing unit (GPU). The
/// macro generates these items in the module:
///
/// - `Shader`, with `Shader::load`, which loads the module on a
///   [`slango::Device`](../slango/struct.Device.html) from what the crate
///   embeds, and `Shader::module`, which returns the
///   [`slango::Module`](../slango/struct.Module.html).
/// - For each compute entry point, a kernel struct whose name is the name of
///   the entry point in upper camel case, such as `Saxpy` for `saxpy`, and
///   a public field of `Shader` for it whose name is the name in snake case.
///   The kernel struct has `THREAD_GROUP_SIZE`, `dispatch`, which runs the
///   kernel on a number of threads, `dispatch_groups`, which runs it on a
///   number of thread groups, and `kernel`, which returns the
///   [`slango::Kernel`](../slango/struct.Kernel.html). A thread group is a
///   set of threads that run together on the GPU, whose size the attribute
///   `[numthreads]` of the entry point sets.
/// - For a kernel with a parameter of an acceleration structure, the geometry
///   that rays are traced through, a method of `Shader` in place of the
///   field. The method has the name that the field would have, looks the
///   kernel up, and returns a [`slango::Result`](../slango/type.Result.html)
///   of the kernel struct, because a device can reject such a kernel while it
///   runs the rest of the file. A global acceleration structure is a
///   parameter of every kernel of the file. The method, the kernel struct,
///   and the arguments struct of a kernel that uses the structure exist only
///   with the feature `rhi` of `slango`. A program that calls the kernel
///   often keeps the returned struct.
/// - For a kernel with a `ByteAddressBuffer` or an `RWByteAddressBuffer` that
///   it does not use, a method of `Shader` in place of the field as well. The
///   method exists with both backend features, and it fails with the error
///   kind `Unsupported` of `slango` on a CUDA or CPU device, which rejects
///   every kernel of a file with such a global buffer. The macro refuses a
///   file with a kernel that uses such a buffer.
/// - For each kernel, an arguments struct, such as `SaxpyArgs`, with one
///   public field for each parameter, named after its path in snake case. A
///   plain value is a `bool`, `i32`, `u32`, or `f32`, or an array of them for
///   a vector, a matrix, or an array. A structured buffer, a buffer in GPU
///   memory that holds an array of elements of one type, is a
///   [`&slango::Buffer`](../slango/struct.Buffer.html) of `i32`, `u32`,
///   `f32`, or an array of four of them. A texture, an image in GPU memory,
///   is a [`&slango::Texture`](../slango/struct.Texture.html), and a sampler,
///   which describes how a shader reads a texture, is a
///   [`&slango::Sampler`](../slango/struct.Sampler.html). An acceleration
///   structure that the kernel uses is a
///   [`&slango::Tlas`](../slango/struct.Tlas.html). An acceleration structure
///   or a byte-address buffer that the kernel does not use has no field. A
///   structure among the values or the elements of a structured buffer has
///   the generated struct of that structure as its type.
/// - For a file with a ray generation entry point, a function marked
///   `[shader("raygeneration")]` that starts the tracing of rays, the items for
///   its ray tracing pipelines, which exist only with the feature `rhi` of
///   `slango`:
///   - An enumeration for each stage that the file has an entry point of,
///     which are `RayGeneration`, `Miss`, `ClosestHit`, `AnyHit`,
///     `Intersection`, and `Callable`. It has one variant for each entry point,
///     such as `Miss::MissSky` for `missSky`, and `name` returns the Slang
///     name.
///   - `HitGroup`, which names the entry points that run where a ray hits a
///     geometry, when the file has one that a hit group can name.
///   - `RayTracingDesc`, the entry points, hit groups, and limits of a
///     pipeline, which `Shader::ray_tracing_pipeline` takes. `HitGroup` and
///     `RayTracingDesc` have a field for a stage only when the file has an
///     entry point of the stage, and no field has a default.
///   - `RayTracingPipeline`, whose method `trace` traces rays from a ray
///     generation entry point, and whose method `pipeline` returns the
///     [`slango::RayTracingPipeline`](../slango/struct.RayTracingPipeline.html).
///   - `RayTracingArgs`, the arguments of a trace, with one public field for
///     each global parameter of the file, by the rules of the arguments of a
///     kernel. A parameter that no entry point uses has a field too.
/// - For each Slang structure that a kernel or a trace takes, a struct of the
///   same name with one public field for each field of the structure and a
///   `const fn new` that takes them all. Each structure is generated once,
///   however many kernels and traces take it.
///
/// A structure that is the element of a structured buffer gets the layout
/// that Slang gives it there, the size of the structure and the offset in
/// bytes of each field. Its struct is `#[repr(C)]`, holds private padding,
/// unused bytes, wherever the layout has a gap, and asserts its size and the
/// offset of each field at compile time. Where the layout has no gap, the
/// struct holds instead one private field of zero size, which changes
/// neither its size nor its layout. It binds as the element of a
/// [`slango::Buffer`](../slango/struct.Buffer.html), and code creates it with
/// `new`, because the private field rules out a struct literal, so the same
/// code compiles with either layout.
///
/// For a structure `Wide` of eight 4-byte fields, which has no gap in either
/// layout, `new` creates a value:
///
/// ```no_run
/// # mod layouts {
/// #     slango_macros::shader!("../tests/macros/shaders/layouts.slang");
/// # }
/// let wide = layouts::Wide::new(0.0, 0.0, 0.0, 0.0, 0, 0, 0, 0);
/// ```
///
/// A struct expression does not compile, because of the private field. The
/// compiler gives that error no error code:
///
/// ```compile_fail
/// # mod layouts {
/// #     slango_macros::shader!("../tests/macros/shaders/layouts.slang");
/// # }
/// let wide = layouts::Wide { a: 0.0, b: 0.0, c: 0.0, d: 0.0, e: 0, f: 0, g: 0, h: 0 };
/// ```
///
/// A structure that is only a value has no padding, because a dispatch sets
/// each of its fields by its path through the runtime API of `slango`, so
/// every check of `slango` still runs.
///
/// The generated code follows the backend of the `slango` of the calling
/// crate, which a build has exactly one of:
///
/// - With the feature `wgpu` of `slango`, the crate embeds the code that the
///   macro compiled, and `Shader::load` creates it on the device with no call
///   into Slang. A struct of the element of a structured buffer has the
///   std430 layout that Slang gives the structure for the GPU code of wgpu.
/// - With the feature `rhi` of `slango`, the crate embeds the Slang source of
///   the file and of every module that it imports, and `Shader::load`
///   compiles them for the device, so each load takes about as long as a load
///   of the file with [`slango::Device::load_module`](../slango/struct.Device.html#method.load_module).
///   A struct of the element of a structured buffer has the packed layout
///   that Slang gives the structure there, in which a structure has no
///   padding between scalars, vectors, and arrays.
///
/// The macro still compiles the file while the crate builds, so that a
/// mistake in the file is a compile error on either backend. A dispatch
/// checks that the stride of a struct and the offset and the type of each of
/// its fields match those that the load reflects, and fails with the error
/// kind `InvalidArgument` of `slango`, naming the struct and the field, where
/// they differ. A field of another scalar type or number of components, such
/// as an `int3` where the struct holds a `float3`, fails even at the same
/// offset.
///
/// `Shader`, the kernel structs, `RayTracingPipeline`, and the arguments
/// structs that refer to a buffer or another resource hold objects of `slango`
/// that stay on the thread of their device, so none of them is [`Send`] or
/// [`Sync`].
///
/// The crate builds again whenever the Slang file or a file that it imports
/// changes.
///
/// The macro reports each of these failures as a compile error at the call:
///
/// - Input other than one string literal.
/// - A Slang file that cannot be read or compiled.
/// - A parameter for which the macro has no Rust type, such as a structured
///   buffer of `float3` or a 64-bit scalar.
/// - A kernel that uses a pointer, a `ByteAddressBuffer`, an
///   `RWByteAddressBuffer`, or cooperative vectors. A program loads such a file
///   with
///   [`slango::Device::load_module`](../slango/struct.Device.html#method.load_module)
///   and sets a pointer with
///   [`Call::address`](../slango/struct.Call.html#method.address).
/// - A global buffer of the shader record, marked `[[vk::shader_record]]`, in
///   a file with a kernel or a ray generation entry point.
/// - In a file with a ray generation entry point, a global push-constant
///   buffer, marked `[[vk::push_constant]]`, a global parameter of a type that
///   `slango` does not support, or a `uniform` parameter of a ray tracing
///   entry point, a function that a ray tracing pipeline runs.
/// - A field of a structure in a structured buffer that a Rust struct cannot
///   lay out as Slang does, such as a `bool`, a matrix, or a `float3[2]`.
/// - Two Slang names that give the same Rust name, such as two different
///   structures of one name, a Slang name that gives the name of another
///   generated item, such as a kernel `miss` beside a miss entry point, or a
///   Slang name that gives no usable Rust name, such as `self`.
///
/// # Examples
///
/// See the example of the [crate].
#[proc_macro]
pub fn shader(input: TokenStream) -> TokenStream {
    match parse(input).and_then(|literal| expand(&literal)) {
        Ok(tokens) => tokens,
        Err(error) => error.to_compile_error().into(),
    }
}

fn parse(input: TokenStream) -> syn::Result<LitStr> {
    let literal =
        syn::parse::<LitStr>(input).map_err(|error| syn::Error::new(error.span(), EXPECTED))?;
    if literal.suffix().is_empty() {
        Ok(literal)
    } else {
        Err(syn::Error::new(literal.span(), EXPECTED))
    }
}

fn expand(literal: &LitStr) -> syn::Result<TokenStream> {
    let path = resolve(literal)?;
    slango_codegen::generate(&path)
        .map(Into::into)
        .map_err(|error| syn::Error::new(literal.span(), error.report()))
}

/// Returns the absolute path that a path literal names, relative to the
/// directory of the Rust file that calls the macro.
fn resolve(literal: &LitStr) -> syn::Result<std::path::PathBuf> {
    let error = |text: String| syn::Error::new(literal.span(), text);
    let file = proc_macro::Span::call_site().local_file().ok_or_else(|| {
        error("cannot resolve the path of the Slang file, because the compiler gives no Rust file for the call of shader!".to_owned())
    })?;
    let directory = file.parent().map_or_default(std::path::PathBuf::from);
    std::path::absolute(directory.join(literal.value())).map_err(|cause| {
        error(format!(
            "cannot resolve the path of the Slang file against the working directory of the compiler\n  caused by: {cause}"
        ))
    })
}
