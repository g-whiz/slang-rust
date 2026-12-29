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
//!     shader.saxpy()?.dispatch(&args, [4, 1, 1])?;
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
//! entry point, the macro generates an enumeration for each ray tracing
//! stage, the structs that describe a pipeline, and the struct
//! `RayTracingArgs` with the global parameters of the file. An entry point or
//! a parameter that the Rust code names wrongly is then a compile error.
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
//!    `RayTracingPipelineOptions`, which names the entry points and the hit
//!    groups, the sets of entry points that run where a ray hits a geometry,
//!    and states the limits of the pipeline. `Shader::ray_tracing_pipeline_with`
//!    also takes a closure that changes the
//!    [`slango::RayTracingPipelineBuilder`](../slango/struct.RayTracingPipelineBuilder.html)
//!    before the creation, for what the options do not have, such as the
//!    [flags of the pipeline](../slango/struct.RayTracingPipelineBuilder.html#method.flags)
//!    for spheres and opacity micromaps.
//! 4. It traces rays with `ShaderRayTracingPipeline::trace`, which takes a ray
//!    generation entry point, a `RayTracingArgs`, and the number of rays
//!    along each axis. It can trace with one pipeline many times.
//!
//! This example renders one sample of each pixel of an image of 256 by 256
//! pixels with a copy of the Slang file of the example program `path-tracer`.
//! In `scene`, the instance of the room selects the hit group 0, and that of
//! the sphere the hit group 1. The ray payload takes 32 bytes, and the stated
//! size is the 36 bytes of the data that the callable entry point takes, which
//! needs no padding on CUDA. The hit attributes are a `float3`.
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
//!     Callable, ClosestHit, Intersection, Miss, RayGeneration, RayTracingArgs,
//!     RayTracingPipelineOptions, Shader, ShaderHitGroup,
//! };
//!
//! fn render(device: &slango::Device, scene: &slango::Tlas) -> slango::Result<Vec<[f32; 4]>> {
//!     let shader = Shader::load(device)?;
//!     let pipeline = shader.ray_tracing_pipeline(
//!         &RayTracingPipelineOptions::new(&[RayGeneration::TracePaths])
//!             .with_miss(&[Miss::MissBlack])
//!             .with_callable(&[Callable::ShadeSurface])
//!             .with_hit_groups(&[
//!                 ShaderHitGroup::new("room").with_closest_hit(ClosestHit::RoomHit),
//!                 ShaderHitGroup::new("sphere")
//!                     .with_closest_hit(ClosestHit::SphereClosestHit)
//!                     .with_intersection(Intersection::SphereIntersect),
//!             ])
//!             .with_max_payload_size(36)
//!             .with_max_attribute_size(12),
//!     )?;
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
//! A kernel can trace rays as well, with ray queries. The kernel
//! `traceQueries` of the same file is `shader.trace_queries()?`, whose
//! `dispatch` takes a `TraceQueriesArgs`.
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
//! # Descriptor handles
//!
//! A `DescriptorHandle` is a Slang value of 8 bytes that names a buffer, a
//! texture, a sampler, or an acceleration structure, so a shader can choose
//! one resource of many while it runs. A program adds the resources to a
//! [`slango::ResourceTable`](../slango/struct.ResourceTable.html), which
//! returns a handle for each, and gives the handles to a kernel or a trace.
//!
//! The macro gives each handle its type of `slango`, such as
//! [`slango::TextureHandle`](../slango/type.TextureHandle.html), as an
//! argument, as the element of a structured buffer, and as a field of a
//! structure. The arguments struct of a kernel whose code reads a resource
//! through a handle has the field `resources` for the table, so a program
//! cannot forget it.
//!
//! This example adds up the colours of many textures. The kernel reads
//! `textures` as a `StructuredBuffer<DescriptorHandle<Texture2D>>`. The items
//! need the feature `rhi` of `slango`, and a doctest has no Slang file beside
//! it, so the example is not a doctest:
//!
//! ```text
//! mod blend {
//!     slango_macros::shader!("blend.slang");
//! }
//!
//! fn blend(device: &slango::Device, images: &[slango::Texture]) -> slango::Result<Vec<[f32; 4]>> {
//!     let mut table = slango::ResourceTable::new(device)?;
//!     let handles = images
//!         .iter()
//!         .map(|image| table.add_texture(image))
//!         .collect::<slango::Result<Vec<_>>>()?;
//!     let textures = slango::Buffer::from_slice(device, &handles)?;
//!     let sums = slango::Buffer::<[f32; 4]>::zeroed(device, 64 * 64)?;
//!     let args = blend::BlendArgs { resources: &table, textures: &textures, sums: &sums };
//!     blend::Shader::load(device)?.blend()?.dispatch(&args, [64, 64, 1])?;
//!     sums.read()
//! }
//! ```
//!
//! Every generated item that takes a handle exists only with the feature `rhi`
//! of `slango`, and the device has to offer bindless resources, which
//! [`slango::Device::supports_bindless`](../slango/struct.Device.html#method.supports_bindless)
//! reports. On another device, the method of a kernel that reads a resource
//! through a handle fails with the error kind `Unsupported` of `slango`.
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
//! The generated code is part of what this crate promises: a later minor
//! version keeps the names, the signatures, and the fields that the macro
//! generates for a Slang file. The release `1.1.0` makes an exception to the
//! promise for a file with descriptor handles.
//! [Changes from 1.0.0](#changes-from-100) says what to change in a program that
//! was written for `1.0.0`.
//!
//! A later minor version can add these:
//!
//! - Methods and trait implementations of the generated types, and new items.
//!   Reach the items through the module that holds them or import them by
//!   name, because a glob import can then meet a name of yours. Implement no
//!   trait of the standard library or of `slango` for a generated type,
//!   because a later version can implement it. Add no inherent method to a
//!   generated type either, because a later version can add a method of that
//!   name.
//! - Fields of `ShaderHitGroup` and `RayTracingPipelineOptions`. Create both
//!   with `new` and the `with_*` methods and not with a struct expression.
//!
//! An added item could take the name of a kernel or a structure of your Slang
//! file. The macro therefore refuses the names that a later version is likely
//! to use: a kernel whose method would be `device`, `new`, or
//! `render_pipeline`, and a kernel or a structure whose type would be
//! `RenderPipelineOptions` or `ShaderRenderPipeline`.
//!
//! A kernel whose method is `link_modules` or `from_module` compiles and keeps
//! that name. The file then gets no generated method of that name for a link,
//! and every other item stays the same.
//!
//! A kernel whose method is `ray_tracing_pipeline_with` compiles and keeps
//! that name. The file then gets no generated `ray_tracing_pipeline_with`, and
//! every other item stays the same.
//!
//! The private items of the generated code, and whatever it names in the
//! hidden module of `slango`, can change in every version.
//!
//! # Lints
//!
//! A generated struct of the element of a structured buffer keeps its
//! padding, or a field of zero size where its layout has no padding, in
//! private fields beside its public ones. For a file with a structured buffer
//! of a structure, a crate that enables the Clippy lint
//! `clippy::partial_pub_fields` therefore puts an `#[expect]` of that lint,
//! with a reason, on the module that holds the generated items. The form
//! `shader!(#[expect(...)] mod blur = "blur.slang")` takes it with the
//! module. Leave the `#[expect]` out for any other file, because the compiler
//! reports it as unfulfilled.
//!
//! The generated structs and the enumerations of ray tracing entry points are
//! exhaustive, so a crate that enables `clippy::exhaustive_structs` or
//! `clippy::exhaustive_enums` gets these lints where the module that holds
//! them is public. A new entry point in the Slang file then adds a variant to
//! a public enumeration, which can break a crate that matches on it.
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
//! - Two Slang files cannot share a structure. Each call generates its own
//!   struct for a structure, also for one that both files import, so a
//!   [`slango::Buffer`](../slango/struct.Buffer.html) of the struct of one
//!   call does not fit the arguments of the other, and the mismatch is the
//!   compile error `E0308`. Keep the kernels that share a buffer of a
//!   structure in one Slang file, or import the modules that hold their code
//!   into one.
//! - A structure that holds a plain value, such as a `float`, becomes a
//!   generated struct, which holds only plain values and descriptor handles. So
//!   does a global structure beside a global plain value, and a structure that
//!   is a parameter of an entry point beside a plain parameter of that entry
//!   point. A value inside a `ConstantBuffer` of its own does not count. The
//!   macro refuses a texture or another resource at any depth inside such a
//!   structure, and a `ConstantBuffer` or `ParameterBlock` that holds more than
//!   these. It leaves out an acceleration structure, a `ByteAddressBuffer`, or
//!   an `RWByteAddressBuffer` that the kernel does not use, at any depth.
//!
//!   The macro refuses this file, because `scene` holds `bias` and a buffer
//!   with a texture:
//!
//!   ```slang
//!   struct Material { float factor; Texture2D<float4> image; };
//!   struct Scene { float bias; ConstantBuffer<Material> material; };
//!   uniform Scene scene;
//!   ```
//!
//!   Declare the resource, or the whole buffer, outside the structure. A
//!   buffer there can hold both plain values and resources:
//!
//!   ```slang
//!   struct Material { float factor; Texture2D<float4> image; };
//!   struct Scene { float bias; };
//!   uniform Scene scene;
//!   ConstantBuffer<Material> material;
//!   ```
//!
//!   The documentation of [`shader!`] states when the refusal applies only
//!   with the feature `rhi` of `slango`.
//!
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
//! - With the feature `rhi` of `slango`, a Slang file or a module that it
//!   imports cannot include a file with `#include` or `__include`, because the
//!   program embeds modules only. The macro reports each included file as a
//!   compile error. Make the included file a module and `import` it, or use
//!   the feature `wgpu`, with which such a file works. The macro does not
//!   report a file that is both included and imported.
//! - With the feature `wgpu` of `slango`, `Shader` takes no module of a user,
//!   because the crate embeds compiled code. Load the Slang file at run time
//!   into a [`slango::LinkSession`](../slango/struct.LinkSession.html) instead.
//! - A type or a constant that the Slang file declares as `extern` and a
//!   kernel uses needs a default, such as `extern struct Tint : ITint =
//!   Plain;`, because the macro compiles the file without the module that
//!   exports it.
//! - A generic entry point gets no item, because it has no code until a link
//!   gives it its types. Reach its specialization through `Shader::module`.
//! - The method, the kernel struct, and the arguments struct of a kernel that
//!   uses an acceleration structure or takes descriptor handles, the struct of
//!   a structure that holds a handle, the methods `record_indirect` and
//!   `dispatch_indirect` of every kernel struct, and every item for ray
//!   tracing pipelines, exist only with the feature `rhi` of `slango`. With the
//!   feature `wgpu`, a program that names one of them fails to compile with an
//!   error such as `E0432` or `E0599`, whose text does not name the feature.
//! - The field `resources` takes one resource table. A call with handles of
//!   several tables uses the runtime API of `slango`, which the method
//!   `kernel` or `pipeline` of the generated struct gives.
//! - Three limits that a `RayTracingPipelineOptions` states are not checked
//!   against the Slang file. They are the size of the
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
//! slango = { version = "1.1", features = ["vendored"] }
//! slango-macros = { version = "1.1", features = ["vendored"] }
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
//! slango = { version = "1.1", default-features = false, features = ["rhi"] }
//! slango-macros = { version = "1.1", features = ["vendored"] }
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
//! The promise of Semantic Versioning covers the input that [`shader!`]
//! accepts and the generated items that its documentation describes, with
//! their names, fields, and signatures. The rest of the generated code can
//! change in a minor release. [Versions](#versions) states the exception of the
//! release `1.1.0` for descriptor handles.
//!
//! A minor or patch release may refuse input that an earlier release accepted
//! when that input let a program reach memory it must not reach, or gave wrong
//! results without an error.
//!
//! The generated items follow the Slang file. A change of the file can change
//! them, whatever the version of this crate.
//!
//! # Changes from 0.2.0-alpha.1
//!
//! This section describes the release `1.0.0`. The section
//! [Changes from 1.0.0](#changes-from-100) lists what came after it.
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
//!   a kernel `miss`, which gives `Miss`, the enumeration of the miss entry
//!   points that every such file has, or two entry points of one stage give
//!   one Rust name. Rename one of the two.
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
//! Names of generated items changed where the release `0.2.0-alpha.1` did not
//! split an acronym or a name in capitals. A kernel `CSMain`, whose struct was
//! `CSMain` and whose field was `csmain`, is now `CsMain` and `cs_main`, and a
//! parameter `gHDRScale` is now the field `g_hdr_scale`. The struct of a
//! structure had the Slang name and now has it in upper camel case, such as
//! `GridCell` for `grid_cell`. The documentation of [`shader!`] gives the
//! rules. A file in which two names now give one Rust name fails to compile
//! with an error that names both, so rename one of them.
//!
//! With the feature `rhi` of `slango`, a Slang file that includes a file with
//! `#include` or `__include` fails to compile, where the release
//! `0.2.0-alpha.1` read the included file on the machine that ran the program.
//! Make the included file a module and `import` it.
//!
//! The macro now accepts two kinds of file that the release `0.2.0-alpha.1`
//! refused: a file with a kernel that has a parameter of an acceleration
//! structure, and a file with a global `ByteAddressBuffer` or
//! `RWByteAddressBuffer` that no kernel uses.
//!
//! These changes affect the Rust code that uses the generated items:
//!
//! - Every kernel is a method of `Shader` that returns a
//!   [`slango::Result`](../slango/type.Result.html), where it was a field.
//!   Write `shader.saxpy()?.dispatch(..)` for `shader.saxpy.dispatch(..)`.
//! - A constant buffer or a parameter block whose element is a structure with
//!   a name, and with plain values only, is one field of the arguments. For
//!   `ConstantBuffer<Settings> block;`, write `block: Settings::new(..)`,
//!   where each field of the structure was a field such as `block_scale`. The
//!   struct of the structure is new, so its name must differ from that of
//!   every kernel.
//! - The struct of a structure implements `Default`, and `Eq` and `Hash` when
//!   it holds no `f32`. Remove an implementation of your own.
//! - The macro refuses the names that [Versions](#versions) lists. Rename the
//!   kernel or the structure.
//!
//! The generated items for ray tracing pipelines are new, as
//! [Ray tracing](#ray-tracing) describes.
//!
//! # Changes from 1.0.0
//!
//! The generated structs gained methods. A program that defines an inherent
//! method of its own with the name of one of them on the same struct no longer
//! compiles, because the name is then defined twice. Rename that method. The
//! new methods are these:
//!
//! - `record` and `record_groups` of each kernel struct and, with the feature
//!   `rhi` of `slango`, `record_indirect` and `dispatch_indirect`.
//! - `record` of `ShaderRayTracingPipeline`.
//! - `Shader::ray_tracing_pipeline_with`. When a kernel has this name, `Shader`
//!   has the method that returns the kernel instead.
//! - `Shader::link_modules` and `Shader::from_module`, with the feature `rhi`
//!   of `slango`. When a kernel has one of these names, `Shader` has the
//!   method that returns the kernel, and not the link method of that name.
//!
//! The macro now reports a kernel that uses two parameters with one path with
//! an error that names the kernel and the path. In most cases, the release
//! `1.0.0` reported two items that become one Rust name instead. Rename one of
//! the two parameters.
//!
//! The macro now refuses a `ConstantBuffer` or `ParameterBlock` that holds
//! more than plain values and descriptor handles inside a structure that
//! becomes a generated struct, and [Limits](#limits) shows what to write
//! instead. With the release `1.0.0`, the compiler reported a missing field
//! inside the generated code. A file that compiled with the feature `wgpu` of
//! `slango` still does.
//!
//! With the feature `wgpu`, the macro no longer refuses a parameter without a
//! Rust type, such as a structured buffer of `float3`, when only a kernel that
//! uses an acceleration structure or takes descriptor handles, or the items
//! for ray tracing pipelines, take it. The documentation of [`shader!`] has the
//! rule.
//!
//! A structure that becomes a generated struct can now have a member that is
//! an acceleration structure, a `ByteAddressBuffer`, or an
//! `RWByteAddressBuffer` when the kernel does not use that member. The release
//! `1.0.0` refused it.
//!
//! The macro also generates code for these files, which the release `1.0.0`
//! refused:
//!
//! - A file with a generic entry point. The entry point itself gets no item, as
//!   [Limits](#limits) describes.
//! - A file whose kernels take textures of other shapes than a `Texture2D`, such
//!   as a `Texture2DArray`, a `Texture3D`, or a `TextureCube`. With the feature
//!   `rhi` of `slango`, a kernel can also take a texture that it writes, such as
//!   an `RWTexture2D`.
//!
//! The release `1.0.0` of this crate took a `DescriptorHandle` in a Slang file
//! for a `uint2`. The macro now gives a handle its own type, which changes the
//! generated items of such a file, as [Descriptor handles](#descriptor-handles)
//! describes:
//!
//! - A handle among the parameters of a kernel had a field `[u32; 2]`. When the
//!   kernel reads a resource through any handle, the field now has a handle
//!   type of `slango`, such as
//!   [`slango::TextureHandle`](../slango/type.TextureHandle.html), and the
//!   arguments have the field `resources`. Give both the table and its handles.
//!   Any other kernel has no field for the handle, so remove it from the struct
//!   expression.
//! - The macro refuses a kernel that has the field `resources` for the table and
//!   also a parameter of that name, because both would become one field. Rename
//!   the parameter in the Slang file.
//! - A structure of plain values with a handle was one field of the arguments,
//!   such as `frame`. Where the arguments have no field for the handle, each
//!   other field of the structure is now a field of its own, such as
//!   `frame_exposure`, so set these.
//! - The struct of a structure in a structured buffer has a field of the handle
//!   type instead of `[u32; 2]`, and no implementation of [`Default`]. Create it
//!   with `new`. The struct exists only with the feature `rhi` of `slango`, and
//!   so does each kernel that uses a buffer of it. For a program with the
//!   feature `wgpu`, declare the field as a `uint2` in the Slang file.
//! - With the feature `rhi`, the macro refuses a file with a kernel that reads
//!   a resource through a handle and has a handle for which `slango` has no
//!   type, such as one of a `TextureCube`, among its parameters. With both
//!   features, it also refuses such a kernel with a parameter that can hide a
//!   handle, such as a structured buffer of a `Tuple` with a `uint2`. Move the
//!   kernel to a file of its own, and load that file with
//!   [`slango::Device::load_module`](../slango/struct.Device.html#method.load_module)
//!   when `slango` accepts it.
//! - With the feature `rhi`, the macro refuses a file with a kernel that uses a
//!   structured buffer of handles for which `slango` has no type, of arrays of
//!   handles, or of a structure with a field of either, even when the kernel
//!   reads no resource through a handle. Where no kernel reads through such a
//!   handle, declare it as a `uint2`.

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Attribute, Ident, LitStr, Token, Visibility};

const EXPECTED: &str = "shader! takes the path of a Slang file as a string literal, alone or after a module, such as `pub mod blur = \"blur.slang\"`";

const EXPECTED_PATH: &str =
    "expected the path of a Slang file, as a string literal with no suffix, after the module";

/// Compiles the Slang file at a path and generates typed bindings to its
/// compute kernels and ray tracing pipelines where the macro is called.
///
/// The macro takes the path of the `.slang` file as a string literal,
/// relative to the directory of the Rust file that calls the macro, as for
/// [`include_str!`]. It has two forms:
///
/// - `shader!("blur.slang")` generates the items where the macro is called.
///   Call it once in a module of its own, because every Slang file gives an
///   item `Shader`.
/// - `shader!(pub mod blur = "blur.slang")` generates a module of that name,
///   which holds the items. Attributes, documentation comments among them, and
///   a visibility can precede `mod`, and both apply to the module.
///
/// The items are `pub` in both forms, so the visibility of the module that
/// holds them decides who can use them. With `pub(crate) mod blur`, that is
/// the calling crate, and with no visibility, the module that calls the macro
/// and the modules inside it.
///
/// A compute entry point, or kernel, is a function of the file marked
/// `[shader("compute")]`, which runs as a general computation on the graphics
/// processing unit (GPU). The macro generates these items:
///
/// - `Shader`, with `Shader::load`, which loads the module on a
///   [`slango::Device`](../slango/struct.Device.html) from what the crate
///   embeds, and `Shader::module`, which returns the
///   [`slango::Module`](../slango/struct.Module.html). With the feature `rhi`
///   of `slango` only, `Shader::link_modules` loads the Slang file and the
///   modules that it imports into a
///   [`slango::LinkSession`](../slango/struct.LinkSession.html), and
///   `Shader::from_module` returns the `Shader` of the result of a link with
///   the modules of a user. A file with a kernel whose method has one of these
///   two names gets the method of the kernel instead. Rename the kernel to get
///   both.
/// - For each compute entry point, a kernel struct whose name is the name of
///   the entry point in upper camel case, such as `Saxpy` for `saxpy`, and
///   a method of `Shader` that returns it, whose name is the name in snake
///   case. The kernel struct has `THREAD_GROUP_SIZE`, `dispatch`, which runs the
///   kernel on a number of threads, `dispatch_groups`, which runs it on a
///   number of thread groups, and `kernel`, which returns the
///   [`slango::Kernel`](../slango/struct.Kernel.html). A thread group is a
///   set of threads that run together on the GPU, whose size the attribute
///   `[numthreads]` of the entry point sets.
///
///   The method returns a [`slango::Result`](../slango/type.Result.html),
///   because a device can reject one kernel while it runs the rest of the
///   file. A device without ray queries rejects a kernel with a parameter of
///   an acceleration structure, the geometry that rays are traced through,
///   and a CUDA or CPU device every kernel of a file with a global
///   `ByteAddressBuffer` or `RWByteAddressBuffer`, both with the error kind
///   `Unsupported` of `slango`. The method only looks up what `Shader::load`
///   created, and a program can keep the kernel struct, which holds no
///   reference to the `Shader`.
///
///   The method, the kernel struct, and the arguments struct of a kernel that
///   uses an acceleration structure or takes a descriptor handle, a value of 8
///   bytes that names a buffer, a texture, a sampler, or an acceleration
///   structure, exist only with the feature `rhi` of `slango`.
///
///   The methods `record` and `record_groups` of the kernel struct add the
///   same runs to a [`slango::Batch`](../slango/struct.Batch.html), which
///   submits several commands together. `record_indirect` and
///   `dispatch_indirect` read the number of thread groups from an element of
///   a buffer, which another kernel can write, and exist only with the
///   feature `rhi` of `slango`.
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
///
///   A `DescriptorHandle` is a
///   [`slango::BufferHandle`](../slango/type.BufferHandle.html), a
///   [`slango::RwBufferHandle`](../slango/type.RwBufferHandle.html), a
///   [`slango::TextureHandle`](../slango/type.TextureHandle.html), a
///   [`slango::SamplerHandle`](../slango/type.SamplerHandle.html), or a
///   [`slango::TlasHandle`](../slango/type.TlasHandle.html), also as the
///   element of a structured buffer. A kernel whose code reads a resource
///   through a handle has the field `resources`, a
///   [`&slango::ResourceTable`](../slango/struct.ResourceTable.html). Any
///   other kernel has no field for a handle, for a buffer of handles that it
///   does not use, or for a structure among the values that holds a handle,
///   and has a field for each other member of that structure.
///
///   A constant buffer or a parameter block whose element is a structure with
///   a name in the file, such as `ConstantBuffer<Settings> block;`, is one
///   field of the struct of that structure, such as `block: Settings`, when
///   the structure and those inside it hold only plain values and, for a
///   kernel whose code reads a resource through a handle, descriptor handles.
///   In every other case, such as a `cbuffer` or a parameter block that also
///   holds a texture, each member is a field of its own, such as
///   `block_scale`. The section Limits of the [crate] states where the macro
///   refuses such a buffer.
/// - For a file with a ray generation entry point, a function marked
///   `[shader("raygeneration")]` that starts the tracing of rays, the items for
///   its ray tracing pipelines, which exist only with the feature `rhi` of
///   `slango`:
///   - The enumerations `RayGeneration`, `Miss`, `ClosestHit`, `AnyHit`,
///     `Intersection`, and `Callable`, one for each stage. Each has one
///     variant for each entry point of the stage, such as `Miss::MissSky` for
///     `missSky`, and `name` returns the Slang name. The enumeration of a
///     stage that the file has no entry point of has no variant.
///   - `ShaderHitGroup`, which names the entry points that run where a ray
///     hits a geometry, with `new` and a `with_*` method for each stage.
///   - `RayTracingPipelineOptions`, the entry points, hit groups, and limits
///     of a pipeline, which `Shader::ray_tracing_pipeline` takes, with `new`
///     and `with_*` methods. The two sizes, set with `with_max_payload_size`
///     and `with_max_attribute_size`, have no default, and the creation of a
///     pipeline without one of them fails. `Shader::ray_tracing_pipeline_with`
///     takes the same options and a closure that changes the
///     [`slango::RayTracingPipelineBuilder`](../slango/struct.RayTracingPipelineBuilder.html).
///     A file with a kernel whose method has that name gets the method of the
///     kernel instead. Rename the kernel to get both.
///   - `ShaderRayTracingPipeline`, whose method `trace` traces rays from a ray
///     generation entry point, whose method `record` adds such a trace to a
///     [`slango::Batch`](../slango/struct.Batch.html), and whose method
///     `pipeline` returns the
///     [`slango::RayTracingPipeline`](../slango/struct.RayTracingPipeline.html).
///   - `RayTracingArgs`, the arguments of a trace, with one public field for
///     each global parameter of the file, by the rules of the arguments of a
///     kernel. A parameter that no entry point uses has a field too, except
///     a handle when no entry point reads a resource through one.
/// - For each Slang structure that a kernel or a trace takes, a struct whose
///   name is the name of the structure in upper camel case, with one public
///   field for each field of the structure and a `const fn new` that takes
///   them all. It implements `Default` with zero in every number and `false`
///   in every `bool`, and `Eq` and `Hash` when neither it nor a structure
///   inside it holds an `f32`. Each structure is generated once, however many
///   kernels and traces take it.
///
///   The struct of a structure that holds a descriptor handle, also in a
///   structure inside it, exists only with the feature `rhi` of `slango`. It
///   has no `Default`, because only a resource table issues a handle.
///
/// Every generated name splits the Slang name into words at `_` and `.`,
/// between a lowercase letter or a digit and an uppercase letter, and before
/// the last capital of an acronym that a lowercase letter follows. A type has
/// the words in upper camel case, and a field or a method has them in snake
/// case. The kernel `CSMain` therefore gives the struct `CsMain` and the
/// method `cs_main`, and the parameter `gHDRScale` the field `g_hdr_scale`. A name
/// that is a Rust keyword becomes a raw identifier, such as `r#type`.
///
/// A structure that is the element of a structured buffer gets the layout
/// that Slang gives it there, the size of the structure and the offset in
/// bytes of each field. Its struct is `#[repr(C)]`, holds private padding,
/// unused bytes, wherever the layout has a gap, and asserts its size and the
/// offset of each field at compile time. Where the layout has no gap, the
/// struct holds instead one private field of zero size, which changes
/// neither its size nor its layout. It binds as the element of a
/// [`slango::Buffer`](../slango/struct.Buffer.html), and code creates it with
/// `new` or `default`, because the private field rules out a struct literal,
/// so the same code compiles with either layout.
///
/// For a structure `Wide` of eight 4-byte fields, which has no gap in either
/// layout, `new` creates a value, and a change of the fields of the default
/// value names each field that it sets:
///
/// ```no_run
/// # mod layouts {
/// #     slango_macros::shader!("../tests/macros/shaders/layouts.slang");
/// # }
/// let wide = layouts::Wide::new(1.0, 0.0, 0.0, 0.0, 0, 0, 0, 0);
/// let mut same = layouts::Wide::default();
/// same.a = 1.0;
/// assert_eq!(wide, same);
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
/// The struct of an element that holds a descriptor handle has fields at
/// offsets of its own and no assertion, because a handle in Rust also names the
/// table that issued it and is larger than its 8 bytes in GPU memory. A
/// `slango::Buffer` of it still holds the layout that Slang gives the
/// structure, and only `new` creates a value.
///
/// A structure that is only a value has no padding, because a dispatch sets
/// each of its fields by its path through the runtime API of `slango`, so
/// every check of `slango` still runs. All its fields are public, so a struct
/// expression compiles, but it stops compiling when a structured buffer of
/// the file takes the structure as its element. `new`, and `default` where the
/// struct has it, are the stable ways to create a value of every generated
/// struct of a structure.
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
/// `Shader`, the kernel structs, `ShaderRayTracingPipeline`, and the arguments
/// structs that refer to a buffer or another resource hold objects of `slango`
/// that stay on the thread of their device, so none of them is [`Send`] or
/// [`Sync`].
///
/// The crate builds again whenever the Slang file or a file that it imports
/// changes.
///
/// The macro reports each of these failures as a compile error at the call:
///
/// - Input of neither form.
/// - A Slang file that cannot be read or compiled.
/// - A kernel that uses two parameters with one path, such as a global
///   `uniform float x` and a `uniform float x` of its own.
/// - With the feature `rhi` of `slango`, a file that the Slang file or a
///   module that it imports includes with `#include` or `__include`. Such a
///   file works with the feature `wgpu`.
/// - A parameter for which the macro has no Rust type, such as a structured
///   buffer of `float3`, a 64-bit scalar, or a texture inside a structure
///   that becomes a generated struct.
/// - In code that reads a resource through a descriptor handle, a handle of any
///   type but a structured buffer, a `Texture2D` with `float` results, a
///   `SamplerState`, or an acceleration structure. Examples are a handle of a
///   comparison sampler, of a combined texture and sampler, or of a read-write
///   texture, and an array of handles. Use a structured buffer of handles in
///   place of an array.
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
///   generated item, such as a kernel `miss` in a file with a ray generation
///   entry point or a parameter `resources` of a kernel that has the field for
///   the resource table, a name reserved for a later version, as the section
///   Versions of the [crate] lists them, or a Slang name that gives no usable
///   Rust name, such as `self`.
///
/// A parameter or a field without a Rust type is an error only with the feature
/// `rhi` of `slango` when it belongs to a kernel that uses an acceleration
/// structure or takes descriptor handles, or to the items for ray tracing
/// pipelines, because these exist only with that feature. With the feature
/// `wgpu`, the file compiles. The generated code then leaves out only the
/// kernel or those items, and the documentation of `Shader` does not name the
/// kernel.
///
/// A structure that only they take still gets its struct, except in these
/// cases, which cause no error:
///
/// - It holds a descriptor handle, or the shader reaches it only through one.
/// - The macro cannot generate its struct, for example because a field has no
///   Rust type.
/// - Its name, or the name of one of its fields, gives a Rust name that is
///   taken or not usable.
/// - It holds a structure to which one of these cases applies.
///
/// Every kernel takes each global parameter, so a global parameter without a
/// Rust type is an error with both features when the file also has a kernel
/// that does neither. What `slango` itself refuses, such as a 64-bit scalar or
/// a pointer, is always an error with both features.
///
/// # Examples
///
/// See the example of the [crate] for a kernel that runs. The second form
/// documents the module and restricts it to the calling crate here:
///
/// ```no_run
/// slango_macros::shader!(
///     /// The kernels that scale a buffer.
///     pub(crate) mod saxpy = "../tests/macros/shaders/saxpy.slang"
/// );
///
/// fn load(device: &slango::Device) -> slango::Result<saxpy::Shader> {
///     saxpy::Shader::load(device)
/// }
/// ```
///
/// With no visibility, the module is private, so code outside the module that
/// calls the macro cannot name its items:
///
/// ```compile_fail,E0603
/// mod kernels {
///     slango_macros::shader!(mod saxpy = "../tests/macros/shaders/saxpy.slang");
/// }
///
/// use kernels::saxpy::Shader;
/// ```
#[proc_macro]
pub fn shader(input: TokenStream) -> TokenStream {
    match syn::parse::<Input>(input).and_then(Input::expand) {
        Ok(tokens) => tokens,
        Err(error) => error.to_compile_error().into(),
    }
}

/// The input of [`shader!`].
struct Input {
    /// The module that holds the generated items, or `None` when they go
    /// where the macro is called.
    module: Option<Module>,
    path: LitStr,
}

struct Module {
    attributes: Vec<Attribute>,
    visibility: Visibility,
    name: Ident,
}

impl Parse for Input {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let parsed = if input.fork().parse::<LitStr>().is_ok() {
            Self {
                module: None,
                path: path(input, EXPECTED)?,
            }
        } else {
            let module = input.parse()?;
            expect::<Token![=]>(
                input,
                "expected `=` and the path of a Slang file after the name of the module",
            )?;
            Self {
                module: Some(module),
                path: path(input, EXPECTED_PATH)?,
            }
        };
        if input.is_empty() {
            Ok(parsed)
        } else {
            Err(input.error("expected nothing after the path of the Slang file"))
        }
    }
}

impl Parse for Module {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let attributes = Attribute::parse_outer(input)?;
        let visibility = input.parse()?;
        let bare = attributes.is_empty() && matches!(visibility, Visibility::Inherited);
        expect::<Token![mod]>(
            input,
            if bare {
                EXPECTED
            } else {
                "expected `mod` and the name of the module that the attributes and the visibility apply to"
            },
        )?;
        let name = expect(input, "expected the name of the module after `mod`")?;
        Ok(Self {
            attributes,
            visibility,
            name,
        })
    }
}

impl Input {
    fn expand(self) -> syn::Result<TokenStream> {
        let Self { module, path } = self;
        let items = slango_codegen::generate(&resolve(&path)?)
            .map_err(|error| syn::Error::new(path.span(), error.report()))?;
        Ok(match module {
            None => items.into(),
            Some(Module {
                attributes,
                visibility,
                name,
            }) => quote! {
                #(#attributes)*
                #visibility mod #name {
                    #items
                }
            }
            .into(),
        })
    }
}

/// Parses a `T`, and reports `expected` where the input holds something else.
fn expect<T: Parse>(input: ParseStream<'_>, expected: &str) -> syn::Result<T> {
    let span = input.span();
    input
        .parse()
        .map_err(|_error| syn::Error::new(span, expected))
}

/// Parses a string literal with no suffix, and reports `expected` where the
/// input holds something else.
fn path(input: ParseStream<'_>, expected: &str) -> syn::Result<LitStr> {
    let literal: LitStr = expect(input, expected)?;
    if literal.suffix().is_empty() {
        Ok(literal)
    } else {
        Err(syn::Error::new(literal.span(), expected))
    }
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

#[cfg(test)]
mod tests {
    use quote::quote;

    use super::{EXPECTED, EXPECTED_PATH, Input, Module};

    #[test]
    fn input_that_ends_too_early_names_what_is_missing() {
        for (input, expected) in [
            ("", EXPECTED),
            (
                "pub(crate)",
                "expected `mod` and the name of the module that the attributes and the visibility apply to",
            ),
            ("mod", "expected the name of the module after `mod`"),
            (
                "pub mod blur",
                "expected `=` and the path of a Slang file after the name of the module",
            ),
            ("mod blur =", EXPECTED_PATH),
        ] {
            let error = syn::parse_str::<Input>(input).err();
            assert_eq!(
                error.map(|error| error.to_string()).as_deref(),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn a_module_takes_every_visibility_and_a_raw_name() {
        for (input, visibility, name) in [
            ("mod blur = \"blur.slang\"", "", "blur"),
            ("pub mod r#type = r\"blur.slang\"", "pub", "r#type"),
            (
                "/// Blurs an image.\n#[cfg(test)] pub(in crate::effects) mod blur = \"blur.slang\"",
                "pub (in crate :: effects)",
                "blur",
            ),
        ] {
            let parsed = syn::parse_str::<Input>(input).expect("the input parses");
            assert_eq!(parsed.path.value(), "blur.slang", "{input}");
            let Module {
                visibility: parsed,
                name: ident,
                ..
            } = parsed.module.expect("the input names a module");
            assert_eq!(quote!(#parsed).to_string(), visibility, "{input}");
            assert_eq!(ident, name, "{input}");
        }
    }

    #[test]
    fn a_path_alone_names_no_module() {
        let parsed = syn::parse_str::<Input>("\"blur.slang\"").expect("the input parses");
        assert_eq!(parsed.path.value(), "blur.slang");
        assert!(parsed.module.is_none());
    }
}
