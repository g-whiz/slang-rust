# `slango` Design

| Field | Value |
| --- | --- |
| Status | Draft |
| Date | 2026-12-29 |
| Applies to | `crates/slango`, the compute kernel example, the windowed renderer example, the path tracer example, and the function fitting example |

## Abstract

This document specifies `slango`, the high-level library for running Slang code on a GPU from Rust, as milestones M3 and M4 define it, with the compute kernel example and the windowed renderer example. `slango` calls the existing compute entry points of a Slang module on wgpu, with bindings built from Slang's reflection alone, and draws with existing vertex and fragment entry points into a texture. The design rests on the facts about Slang's SPIR-V on wgpu's validated shader path, loads a module into an owned layout snapshot that frees every Slang object, and uses no unsafe code. The wgpu backend sits behind a default Cargo feature, the functions that take or return a wgpu object sit behind an opt-in feature that is exempt from semantic versioning, and every public option struct and enumeration is non-exhaustive. For M10, it specifies a second backend: slang-rhi behind the opt-in Cargo feature `rhi`, which excludes the feature `wgpu`, so that each build has exactly one backend, at parity with wgpu for compute kernels and for vertex and fragment pipelines, with every public type that holds a GPU object neither `Send` nor `Sync`. For M14, it specifies ray tracing on the backend `rhi`: bottom-level structures of triangles and boxes, top-level structures of instances with their update and compaction, ray tracing pipelines whose hit groups a program names in a builder, the dispatch of rays with parameters set by name, ray queries from compute kernels, and the headless path tracer example, while the backend `wgpu` reports ray tracing as unsupported. For M15, it specifies the opt-in device types CUDA, with ray tracing through OptiX, and the CPU on the backend `rhi`, chosen through an option of the device, with the walk and the marshalling that their targets need and the calls that each type refuses. For M16, it specifies calls of plain Slang functions on both backends: a kernel that `slango` generates and caches for each signature, tensors with views, broadcasting, and reverse-mode gradients that accumulate without an optional device feature. For M17, it specifies the optimizer Adam on both backends, a setter that binds the gradient of a tensor to a kernel, half-precision matrices for cooperative vectors on the backend `rhi`, the opt-in Cargo feature `neural` with Slang's module `slang.neural`, and an example that fits a small network to a function. For M19, it specifies link sessions on both backends, through which a program links Slang modules that its user chooses at run time into its own kernels and pipelines. For M20, it specifies textures of several shapes with mip levels, high dynamic range and integer formats on both backends, and textures that a shader writes on the backend `rhi`. For M21, it specifies bindless resources on the backend `rhi`: a table of resources whose typed handles a shader reads from a buffer or a parameter, with a check at each dispatch that every handle comes from a table of the call. For M22, it specifies the batch, which records several commands for one submission on the backend `rhi`, with indirect commands, completion without a blocking read, read-back, and the GPU time of a range of commands, while the backend `wgpu` reports all of them as unsupported. For M23, it specifies spheres, linear swept spheres, and opacity micromaps from host data on the backend `rhi`.

## 1. Introduction

### 1.1. Problem

`slang-compiler` turns Slang source into SPIR-V and reports the bindings of each parameter, but running that code on a GPU takes much more. A program must open a device, build bind group layouts and a pipeline that match the shader exactly, lay out every plain value by the shader's rules, bind buffers, choose a dispatch size, and copy results back. A mistake in any of these steps fails at run time with a message about descriptor sets and offsets, or computes wrong numbers without any error.

### 1.2. Purpose

`slango` lets a Rust program load a Slang module, look up a compute kernel, set its parameters by name, dispatch it over a number of elements, and read the results, with every binding derived from reflection. For M4, it also lets the program draw with a vertex and a fragment entry point into a texture, with every binding and vertex attribute derived from reflection.

For M8, it settles the forward-compatibility pass that Section 15.11 of the architecture design records as the owner's decision, so that the opt-in backend `rhi` of M10 is an additive change where that is cheap (Sections 4.3, 5.5, and 6).

For M10, it lets a program run the same kernels and draws on slang-rhi, which M12 to M18 extend with pipeline kinds that wgpu does not offer (Section 14.4 of the architecture design).

For M16, it lets a program call a plain Slang function over whole tensors and get the gradients of the call, without an entry point in the shader.

For M17, it lets a program train the parameters of a small neural network on the GPU and run the network with the matrix hardware of a device that has it.

For M19, it lets the user of a program supply Slang modules, such as a material for a renderer, that the program links with its own shaders at run time.

For M22, it lets a program submit several commands together, let the GPU decide how much work a command does, and follow the work and collect its results without blocking the host.

This document implements Section 8 and milestones M3 and M4 (Sections 15.6 and 15.7) of `docs/design/architecture.md`, the pass of `slango` in milestone M8 (Section 15.11), and the backend `rhi` of milestone M10 (Section 15.13), and meets ARCH-15 to ARCH-19. It also implements the ray tracing of M14 (Section 15.17) and the CUDA and CPU device types of M15 (Section 15.18), and it designs the generated kernels, tensors, and gradients of M16 (Section 15.19), the neural primitives of M17 (Section 15.20), the link sessions of M19 (Section 15.26), the textures of M20 (Section 15.24), the bindless resources of M21 (Section 15.27), the commands of M22 (Section 15.25), and the spheres, swept spheres, and opacity micromaps of M23 (Section 15.28). It answers the questions and assumptions of that design that name this document, as Sections 14 and 15 record.

### 1.3. Audience

The primary readers are the coding agents that change `slango` and the reviewers who check their changes. A reader is expected to know Rust but not GPU programming. Section 2.1 defines the terms that such a reader needs.

### 1.4. Scope

This document covers the compute entry points that a Slang module already declares with `[shader("compute")]`, compiled to SPIR-V and loaded through wgpu's validated path. Their parameters are buffers, constant buffers, parameter blocks, and plain `uniform` values. It covers the public types, the backend boundary, loading, the call, errors, threading, device features, tests, continuous integration (CI), the example, and the dependency changes.

For M4, it also covers render pipelines built from the vertex and fragment entry points that a module already declares with `[shader("vertex")]` and `[shader("fragment")]`, drawing into a texture. Vertex attributes, uniforms, textures, and samplers are bound by name from reflection, as M3 binds the parameters of a kernel. Textures and samplers become parameters of kernels too.

It covers the windowed renderer example as well. The rendering design is in Sections 3.9, 5.3, 5.4, 7.4, 7.5, 8.1, 8.2, 9.5, 13.4, and 13.5, and it extends the other sections where they name M4.

For M8, it covers the Cargo feature `wgpu`, the module `slango::wgpu_30` with its feature, and the exhaustiveness of the public types, in Sections 3.10, 4.3 to 4.5, 5.5, 6, and 13.6.

For M10, it covers the backend `rhi`: the facts it relies on, the owner's decisions, the feature, the structure of a crate with one backend for each build, loading, buffers, textures, the call, the draw, errors, threading, the tests, and the migration of a program. The design of M10 is in Sections 3.11, 4.6, 4.7, 6.1 to 6.4, 7.6, 7.7, 8.3, 9.6, 9.7, 13.7, and 17.6, and it changes the other sections where they name M10. The additions to `slang-rhi` that the backend needs are in Section 11 of `docs/design/slang-rhi.md`.

For M14, it covers ray tracing on the backend `rhi` and example 6, in Sections 3.12, 4.8, 5.6, 6.6, 7.8, 8.4, 9.8, 9.9, 13.8, and 13.9, and it changes the other sections where they name M14. The additions to `slang-rhi` are in Section 11.5 of `docs/design/slang-rhi.md`. M14 leaves out motion blur, spheres and swept spheres, which M23 adds, shader records with local parameters, several shader tables for one pipeline, geometries from GPU buffers (SOQ-14), ray queries in render pipelines, and ray tracing on the backend `wgpu`.

For M15, it covers the CUDA and CPU device types, in Sections 3.13, 4.9, 6.7, 7.9, 9.10, and 13.10.

For M16, it covers calls of plain Slang functions through generated kernels, tensors, broadcasting, and reverse-mode gradients on both backends, and the extension of the compute kernel example. The design is in Sections 3.14, 4.10, 5.7, 6.8, 7.10 to 7.12, 8.5, 9.11 to 9.13, 13.3, and 13.11, and it changes the other sections where they name M16.

For M17, it covers the optimizer, the binding of gradients to a kernel, cooperative vectors and `slang.neural` on the backend `rhi`, and example 9. The design is in Sections 3.15, 4.11, 5.8, 6.9, 7.13, 8.6, 9.14, 9.15, 13.12, and 13.13, and it changes the other sections where they name M17. The additions to `slang-rhi` are in Section 11.8 of `docs/design/slang-rhi.md`.

For M19, it covers linking modules at run time on both backends, in Sections 3.16, 5.10, 7.14 to 7.16, and 13.16, and it changes the other sections where they name M19.

For M20, it covers textures of every shape but one-dimensional and multisample ones, with mip levels, high dynamic range and integer formats, writes from a shader on the backend `rhi`, and the remaining settings of samplers. The design is in Sections 8.1.1 to 8.1.6, 8.3, 9.3, and 13.14, and it changes the other sections where they name M20. The additions to `slang-rhi` are in Section 11.10 of `docs/design/slang-rhi.md`.

For M21, it covers bindless resources on the backend `rhi`, in Sections 5.11, 6.11, 8.9, 9.17, and 13.17, and it changes the other sections where they name M21. The additions to `slang-rhi` are in Section 11.11 of `docs/design/slang-rhi.md`.

For M22, it covers the batch, indirect commands, completion, read-back, timers, and debug groups on the backend `rhi`. The design is in Sections 5.9, 6.10, 8.7, 9.16, and 13.15, and it changes the other sections where they name M22. The additions to `slang-rhi` are in Section 11.12 of `docs/design/slang-rhi.md`.

For M23, it covers spheres, linear swept spheres, and opacity micromaps on the backend `rhi`, in Section 8.8, and it changes the other sections where they name M23. The additions to `slang-rhi` are in Section 11.13 of `docs/design/slang-rhi.md`.

### 1.5. Non-Goals

This document designs nothing beyond the milestones that Section 1.4 names. For M8, it designs no `rhi` backend, no backend trait, and no other abstraction over backends, which M10 designs (Section 4.3). The unchecked shader passthrough path belongs to a later milestone.

M4 leaves out these features:

- Generated shaders.
- Stages other than vertex, fragment, and compute, such as geometry, tessellation, and mesh stages.
- Multisampling, and the storage textures, texture arrays, cube maps, and mip levels that M20 adds.
- Several draws in one render pass, and render bundles.

`slango` offers no window, no surface configuration, and no frame loop, which belong to the caller (Section 5.3). Hot reload is no API of `slango`, and the windowed renderer example does it with the existing load (Section 13.5).

M10 leaves out these features:

- A surface or a window on the backend `rhi`. The windowed examples present through wgpu only (Section 4.6).
- A build of `slango` with both backends, and a choice of backend at run time (Section 4.7).
- A public module `slango::rhi` that returns the objects of slang-rhi (SLO-36).
- Pipeline kinds other than compute and vertex plus fragment, which M12 to M14 add on the backend `rhi` only.
- A device backend of slang-rhi other than Vulkan on Linux and D3D12 on x86_64 Windows (Section 7 of `docs/design/slang-rhi-sys.md`).

M16 leaves out these features:

- Typed bindings of plain functions in `slango-macros`. Functions have the run-time API only.
- Forward-mode derivatives, derivatives of the second order, and a tape across several calls. A program chains `backward` calls itself.
- Arithmetic on tensors on the host, and element types other than `f32`, `i32`, and `u32`.
- Structures, textures, buffers, and whole tensors as parameters of a function (SOQ-16), generic functions, and the choice among several functions of one name (SOQ-17).
- Float atomics as a faster accumulation of gradients (Section 9.13).

M17 leaves out these features:

- A library of layers. A program writes its layers in Slang, as example 9 shows (Section 13.12), or uses those of `slang.neural`.
- Optimizers other than Adam, and a trait for optimizers.
- Cooperative vectors on the backend `wgpu` and on D3D12, CUDA, and the CPU, and matrices of a component type other than `half` (Section 3.15).
- Cooperative vectors in render pipelines and ray tracing pipelines.
- The address `BindlessAddress` of `slang.neural`, which needs a descriptor handle. No milestone before M21 offers one.

M19 leaves out these features:

- Value arguments of a generic entry point, because a link-time constant gives a module such a value (Section 3.16).
- A parameter that is an array whose length is a link-time constant. Reflection reports no length for it, so `slango` refuses it as any array without a known length.
- `Module::function` of a linked module.
- A `StructuredBuffer` of an interface, because reflection can give its elements another size than the SPIR-V uses (KB-23 of `docs/design/slang-compiler.md`).

M20 leaves out these features:

- One-dimensional textures and textures with several samples.
- Read-write textures on the backend `wgpu` (SLO-98).
- A draw into one layer of an array, one face of a cube, or a 3D texture.
- Copies between textures, and the generation of the mip levels of a cube (SOQ-30).

M22 leaves out these features:

- Batches and indirect commands on the backend `wgpu`.
- An indirect dispatch of rays, a count buffer, and several draws in one indirect command (Section 11.12.2 of `docs/design/slang-rhi.md`).
- A `FunctionCall` in a batch.
- Timestamps inside a pass, and a second use of a timestamp slot.

A shader target configurable per backend of wgpu is deferred with no milestone assigned. The backend `rhi` compiles to the target that slang-rhi chooses for its device (SLO-37). Slang's SPIR-V loads and runs through wgpu's validated path on Vulkan, Direct3D 12, and Metal (Section 3.8), and a second target would need the passthrough path and unsafe code (SLO-2).

### 1.6. Defects of Third-Party Components and Trusted Input

`slango` follows Hard Rule 14 of `AGENTS.md` and Section 1.6 of `docs/design/slang-compiler.md`, and applies the same stance to naga and wgpu. Shader source and file paths are trusted input. When naga rejects a module, `slango` reports naga's own text and does not screen modules for the constructs of Sections 3.5 and 3.9 in advance.

The checks of the arguments of a call stay, because a safe interface needs them (Section 9.3). A defect of Slang that `slango` finds is recorded in Section 3.12 of `docs/design/slang-compiler.md`, not here.

## 2. Requirements Language

Best Current Practice (BCP) 14 defines the key words in this section.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

### 2.1. Terminology

Section 2.1 of `docs/design/architecture.md` defines adapter, buffer, compute dispatch, compute kernel, device, lavapipe, marshalling, shader passthrough, software adapter, SPIR-V, and wgpu. Section 2.1 of `docs/design/slang-compiler.md` defines descriptor set, layout, parameter category, thread group, type layout, and variable layout. This document adds these terms:

- backend: The GPU library through which a device of `slango` runs its kernels and draws, which is wgpu or slang-rhi. The backend `wgpu` is the one that the feature `wgpu` builds, and the backend `rhi` is the one that the feature `rhi` builds.
- bind group: The wgpu name for the set of bindings that a dispatch uses together. One bind group fills one descriptor set, and its bind group layout states the kind of each binding.
- binding: A numbered slot in a descriptor set through which a kernel reaches a buffer.
- colour target: The texture that a render pass draws its colour output into.
- device session: The Slang session of a device of slang-rhi, which `slang_rhi::Device::slang_session` returns, with the one target of that device (Section 3.11). The backend `rhi` does not compile in it (SLO-37).
- depth target: A texture of depth values that a render pass tests and writes, so that nearer triangles hide farther ones.
- draw: One GPU command that runs a render pipeline over a number of vertices and instances.
- element count: The number of threads a caller asks a dispatch to run along each of three axes.
- error scope: A wgpu mechanism that collects the validation errors of the calls made while it is open and returns them as values.
- fragment entry point: An entry point marked `[shader("fragment")]`, which computes the colour of each pixel that a triangle covers.
- immediate: The wgpu 30 name for a push constant.
- index buffer: A buffer of vertex numbers that selects the vertices of each triangle, so that triangles can share vertices.
- instance: One repetition of the vertices of a draw, which reads its own values from the vertex attributes that step per instance.
- kernel: In this document, one compute entry point of a loaded module, ready to dispatch.
- layout snapshot: The owned Rust data that `slango` copies from Slang's reflection at load time and from which it builds every wgpu layout (Section 7.1).
- mip level: One of the copies of a texture at decreasing sizes. Level 0 is the full size, and each later level has half the extent of the one before it along each axis, rounded down and at least 1. An array keeps its layers in every level.
- naga: The shader translator inside wgpu, which parses SPIR-V, validates it, and translates it for the device's graphics programming interface.
- parameter path: The name of a plain value or a buffer as the call sets it, with a full stop between the name of a constant buffer or parameter block and the name of a field, such as `params.scale`.
- plain value: A scalar, vector, matrix, array, or structure value that a kernel reads from a uniform buffer or a push constant, as opposed to a buffer that it reaches through a binding.
- push constant: A small block of plain values passed with a dispatch instead of through a buffer.
- render pass: The wgpu recording of draws into a colour target and an optional depth target, with the operations that keep or clear each target first.
- sampler: A GPU object that states how a shader reads a texture between and beyond its pixels, through a filter mode and an address mode.
- std140, std430: The two memory layout rules of Vulkan that Slang's SPIR-V uses by default, std140 for uniform buffers and std430 for storage buffers and push constants.
- step mode: Whether a vertex attribute advances once per vertex or once per instance.
- storage buffer: A buffer that a kernel reads and, unless it is read-only, writes.
- texture: An image in GPU memory that a shader samples or writes or a render pass draws into. It has two or three dimensions, or is an array of layers or a cube of six faces.
- uniform buffer: A read-only buffer of plain values. Slang calls it a constant buffer.
- validated path: The loading of SPIR-V through `ShaderSource::SpirV`, in which naga parses and validates the module before the device sees it.
- varying: A value that the vertex entry point outputs and the fragment entry point receives, interpolated across each triangle.
- vertex attribute: One input of the vertex entry point that a buffer provides for each vertex or instance, such as a position.
- vertex entry point: An entry point marked `[shader("vertex")]`, which computes the position of each vertex.
- workgroup: The wgpu name for a thread group.

For M14, it adds these terms of ray tracing:

- acceleration structure: A GPU object that holds geometry in a form that rays search fast. A bottom-level structure (BLAS) holds triangles, axis-aligned bounding boxes, spheres, or linear swept spheres, and a top-level structure (TLAS) holds instances of bottom-level structures.
- axis-aligned bounding box (AABB): A box given by its two corners whose edges follow the axes, which stands for procedural geometry that an intersection entry point tests.
- hit group: The closest-hit, any-hit, and intersection entry points that run for a hit on one kind of geometry, under one name.
- instance of a top-level structure: One placement of a bottom-level structure in a top-level structure, with a transform, an identifier, a mask, and an offset of its hit group. It differs from the instance of a draw.
- payload: The value that a ray carries between the entry points that it runs. Hit attributes are the values that an intersection passes to its hit group.
- ray query: A trace of a ray inside any entry point, such as a compute kernel, without a ray tracing pipeline.
- refit: An update of a structure with moved geometry and the same shape, which is faster than a build.
- shader table: The table of a ray tracing pipeline that holds its ray generation, miss, hit group, and callable shaders in order, through which a trace selects the shader of each event.
- compaction: A copy of a built structure into a smaller one of the size that a query reports.

For M23, it uses the terms linear swept sphere and opacity micromap of Section 2.1 of `docs/design/slang-rhi.md`.

For M16, it adds these terms of functions and tensors:

- argument rank: The number of leading dimensions of a tensor argument.
- broadcasting: Running a function once for each element of a shape that follows from the shapes of its arguments, where a dimension of size 1 or a missing one is stretched.
- call shape: The shape over which a function call runs. Its number of dimensions is the call rank.
- cotangent: The derivative of a final value with respect to an output of a function, from which the backward derivative computes the gradients of the inputs.
- generated kernel: A compute kernel whose Slang text `slango` writes around a plain function.
- GLSL route: The way in which Slang generates GLSL and compiles it to SPIR-V with slang-glslang, instead of generating SPIR-V directly.
- leading dimensions: The dimensions of a tensor argument before its trailing dimensions, which take part in the call.
- plain function: A Slang function that is no entry point.
- primal: The ordinary values and evaluation of a function, as opposed to its derivative.
- stride of a tensor: The distance in elements between two neighbours along one dimension.
- trailing dimensions: The last dimensions of a tensor, which one value of the parameter type consumes, such as one of size 3 for a `float3`.

For M17, it adds these terms of training:

- Adam: An optimizer that scales the step of each parameter by running means of its gradient and of the square of its gradient, the first and the second moment.
- cooperative vector: A vector that a device multiplies with a matrix in memory in one operation, which Slang calls `CoopVec`.
- device address: The 64-bit address of a buffer in the memory of a device, which a shader follows as a pointer.
- layer: One step of a neural network, such as a product with a weight matrix and the addition of a bias vector.
- loss: The one number that training makes smaller, such as the mean squared error.
- optimal layout: An arrangement of the elements of a matrix that the device chooses for cooperative vectors, one for inference and one for training. A program cannot read it and converts a matrix to and from it.
- parameter tensor: A `Tensor<f32>` with a gradient whose elements an optimizer changes.

For M19, it adds these terms of linking:

- generic entry point: An entry point with type parameters, such as `void shade<T : IMaterial>()`, which has no code until each parameter has a type.
- link session: A Slang session of a device that keeps its modules loaded, so that later modules import them and a program links them.
- link-time type, link-time constant: A type or a constant that one module declares `extern` and another defines with `export`.
- linked module: A `Module` that a link session made from several Slang modules.
- specialization: A generic entry point with a type for each of its type parameters.
- type conformance: The statement that a type implements an interface, which lets `createDynamicObject` of Slang select the type at run time by an identifier.
- user module: A Slang module that the user of a program supplies at run time.

For M21, it adds these terms of bindless resources:

- handle: A Rust value of Section 5.11 that stands for one entry of a resource table and that a shader reads as a `DescriptorHandle`.
- record of a buffer: What `slang-rhi` keeps about the handles written into a buffer (RHI-83 of `docs/design/slang-rhi.md`).
- resource table: A `ResourceTable`, which keeps resources alive and issues their handles.

For M22, it uses the terms argument buffer, debug group, indirect command, read-back, and timestamp of Section 2.1 of `docs/design/slang-rhi.md`, and it adds these terms:

- batch: A list of recorded commands that the program submits together. Until then, none of them runs.
- single call: A dispatch, a draw, or a dispatch of rays that `slango` submits on its own.

## 3. Facts the Design Relies On

This section is non-normative. It states each fact about Slang, naga, wgpu, and the platforms that a later section relies on, once, with its consequence for the design.

### 3.1. Sources and Evidence

Each fact was established with wgpu 30.0.1 and its feature `spirv`, naga 30.0.1, and the recorded Slang, compiled with the session settings of Section 7.1. Section 3.5 states the versions of wgpu and naga in `Cargo.lock`. A fact is known in one of three ways:

- Run: A program or a test observed it. Such a fact holds on Vulkan with lavapipe and with a hardware GPU, and on the three adapters of Section 3.8 where it says so. A fact without a mark is of this kind.
- Read: A source states it, and the fact names the source with the mark (read).
- Inferred: It is concluded from other facts and not verified. Every inferred fact that the design depends on is a row of Section 14.

### 3.2. Facts About wgpu and naga

Slang's SPIR-V of compute kernels loads and runs through the validated path, with every bind group layout and pipeline built from reflection alone. This holds for read-only and read-write structured buffers, global `uniform` values, a `ConstantBuffer`, parameter blocks, `uniform` parameters of the entry point, and parameters that the code never uses.

naga also accepts these constructs on the validated path:

- Control flow other than `continue` in a `for` loop (NKB-1 in Section 3.5), and generics with interface constraints.
- `[Differentiable]` functions with `bwd_diff` and `fwd_diff`, except `bwd_diff` of most functions with a loop (NKB-2 in Section 3.5).
- Atomics, matrices, `static const` tables, and uniform arrays, of which Metal misreads those with elements smaller than 16 bytes (NKB-3 in Section 3.5).
- `inout` and `out` parameters, `bool` fields, `cbuffer`, and nested parameter blocks.

None of this needs unsafe code. The passthrough path also runs every such kernel, but it needs unsafe code and `Features::PASSTHROUGH_SHADERS`, so `slango` does not use it (SLO-2). Section 3.5 lists what the validated path rejects.

These facts about wgpu shape the ownership, the identity of a device, and the threading of `slango` (Sections 5.1, 9.3, and 11):

- `Device`, `Queue`, `Buffer`, `ComputePipeline`, and `BindGroup` are `Send` and `Sync`.
- All wgpu types are `Clone` through internal reference counting since wgpu 24 [WGPU-CHANGELOG] (read).
- Two devices from two device requests compare equal with `==`, so `==` cannot tell two wgpu devices apart.
- Error scopes are per thread, because `Device::push_error_scope` pushes onto the device's thread-local stack of error scopes (read, source of wgpu 30.0.2).
- `Device::create_shader_module` passes `ShaderRuntimeChecks::checked()`, whose `bounds_checks` is `true`. The documentation of that field promises that a shader can only read or write the accessible region of the buffers that a bind group binds, through checks that wgpu injects where the platform cannot enforce them itself (read, source of wgpu 30.0.2 and wgpu-types 30.0.2). `slango` creates every shader module through that method.

By default, Slang renames every SPIR-V entry point to `main`. With `vulkan_use_entry_point_name(Toggle::On)`, the SPIR-V entry point keeps the Slang name, as Slang's documentation also states [SLANG-SPIRV] (read).

### 3.3. Mapping From Reflection to wgpu

This table is the core of the crate. "DTS" is `ParameterCategory::DescriptorTableSlot`. A walk starts at `ProgramLayout::global_params_var_layout` and at `EntryPointLayout::var_layout`. Outside a parameter block, the binding of a variable is the sum of `offset(DTS)` along its path, and its set is the sum of `binding_space(DTS)` along its path.

| Slang declaration | What reflection reports | wgpu layout entry |
| --- | --- | --- |
| `RWStructuredBuffer<T>` | `TypeKind::Resource`, access `ReadWrite`, category DTS, binding type `MutableRawBuffer`. Element stride from `element_type_layout().stride(Uniform)`: 4 for `float`, 16 for `float4`, 32 for `{float3, float, float2, uint}` | Storage buffer, not read-only, with `min_binding_size` equal to the stride |
| `StructuredBuffer<T>` | The same, with access `Read` and binding type `RawBuffer` | Read-only storage buffer |
| `ConstantBuffer<S>` or `cbuffer` | `TypeKind::ConstantBuffer`, category DTS. Binding from `container_var_layout()`, size from `element_var_layout().type_layout().size(Uniform)`, field offsets from `offset(Uniform)` | Uniform buffer with `min_binding_size` equal to the size |
| Global `uniform` plain value | The global scope becomes an unnamed `TypeKind::ConstantBuffer` at DTS 0, and every other global binding moves up by one. Fields at `offset(Uniform)` with std140 rounding | One uniform buffer at set 0, binding 0, that `slango` owns and fills |
| `uniform` parameter of the entry point | `TypeKind::ConstantBuffer` with category `PushConstantBuffer` and binding type `PushConstant`, std430 offsets | No binding. The pipeline layout's immediate size, then the immediates of the compute pass. Needs `Features::IMMEDIATES` (Section 12) |
| `ParameterBlock<S>` | `TypeKind::ParameterBlock`, category `SubElementRegisterSpace`. Its set is the sum of `offset(SubElementRegisterSpace)` along the path, including each element variable. Bindings restart at 0, with an implicit uniform buffer first when `S` has plain values. The parent's `descriptor_sets()` leaves the block's set out | One more bind group layout at that set |
| `ParameterBlock` inside a `ParameterBlock` | The inner set is the outer set plus 1, by the same sum | Two bind group layouts |
| System values such as `SV_DispatchThreadID` | The type layout of `uint3 id : SV_DispatchThreadID` has a uniform size of 0 | Nothing. The walk skips every plain value of uniform size 0 |
| `[numthreads(x, y, z)]` | `compute_thread_group_size()` returns `[x, y, z]` | Workgroup counts derived from element counts (Section 9.4) |
| A parameter that the code never uses | Still listed with its binding | The SPIR-V drops it. The layout is accepted with or without its entry |
| `Texture2D`, `SamplerState`, `RWTexture2D` | Binding types `Texture`, `Sampler`, `MutableTexture` | `slango` builds the first two (Sections 3.9 and 8.1). The backend `wgpu` refuses the third (SLO-98) |

For each element type of `Buffer<T>`, the reflected stride of a structured buffer of the matching Slang type equals the stride that `slango` uses for `T`. The size of every buffer, its length times that stride, is therefore a multiple of the stride.

### 3.4. Layout of Plain Values

Slang's default layout of plain values differs from the layout of any Rust struct with the same fields, so `slango` writes every plain value at its reflected offset and never relies on the layout of a Rust struct (SLO-13). These examples show the difference:

- `struct Params { float scale; float3 offset; uint count; float2 pair; }` in a constant buffer has its fields at offsets 0, 16, 28, and 32, with size 48.
- `float c[5]` in a constant buffer takes 80 bytes, with a stride of 16.
- `float4x4`, `float3x3`, `float2x3`, and `float3` in sequence take offsets 0, 64, 112, and 144, with size 160.
- A `bool` takes 4 bytes.
- As `uniform` parameters of an entry point, `float`, `float3`, `float4x4`, a structure of a `float` and a `uint`, and `bool` take offsets 0, 16, 32, 96, 100, and 104 in the immediates. The last value ends at 108, and the block has size 112, because std430 rounds the size of the block up to its alignment of 16.

Slang's default matrix layout is row-major, as `defaultMatrixLayoutMode` in `slang.h` states, and `slango` sets no matrix layout. In that layout, a matrix of R rows and C columns is R rows, each starting at a multiple of the matrix stride. Row r starts at the value's offset plus r times its extent divided by R, and column c of a row follows at 4 bytes times c.

The extent is the reflected size of the value, or the array stride for a matrix inside an array. It is R times 16 bytes in a uniform buffer and R times 8 or 16 bytes in the immediates, for every R and C from 2 to 4. This rule holds for Slang's SPIR-V and not for DXIL, so the walk records the row stride that reflection reports, and marshalling uses it on both backends (SLO-46, Section 3.11).

Kernels that read a `float2x3` and a `float3x2` in the immediates and a `float2x3` in a constant buffer, element by element, read them in row order on every adapter of Section 3.8. The `slangc` command line defaults to the other layout, so an experiment with it must pass `-matrix-layout-row-major` to match what `slango` compiles.

### 3.5. Known Limits of the Validated Path

naga rejects these valid Slang constructs, with the same text on every adapter. `slango` does not screen for them (Section 1.6).

| Construct | naga's error text |
| --- | --- |
| Scalar layout (`glsl_force_scalar_layout`) | `The struct member[1] offset 4 is not a multiple of the required alignment 16` |
| `uint8_t` | `parsing error: UnsupportedCapability(UniformAndStorageBuffer8BitAccess)` |
| `frexp` | `parsing error: UnsupportedExtInst(51)` |
| `ByteAddressBuffer` read as both `uint` and `float` | `Bindings for [2] conflict with other resource` |
| An array of buffers, such as `StructuredBuffer<float> inputs[2]` | `Base type [9] for the array is invalid` |
| An array of textures, sized or unsized | `parsing error: InvalidImage([12])` |
| `RWTexture2D<float4>` without a `[format(...)]` | `parsing error: UnsupportedCapability(StorageImageReadWithoutFormat)` |
| A subscript of a `Texture2D` | `Cannot textureLoad from a mipmapped image without specifying a level.` |
| A matrix whose rows have two components, such as `float2x2`, in a uniform buffer, where its rows are 16 bytes apart | `UnsupportedMatrixStride { stride: 16, columns: 2, rows: 2, width: 4 }` for a `float2x2`, which the load returns as `ErrorKind::UnsupportedShader` |
| `dot` of integer vectors, such as of two `uint3` | `parsing error: UnsupportedCapability(DotProduct)` |

The last two rows were observed in the development container, on the NVIDIA adapter and on lavapipe, and not on the adapters of Section 3.8. A matrix with rows of two components loads among the immediates, where its rows are 8 bytes apart.

`Cargo.lock` has wgpu 30.0.2 and naga 30.0.2. Between naga 30.0.1 and 30.0.2, the only change in the source is one `cfg` for the feature `glsl-in`. The defects below are therefore the same in both, and a line number given for one version holds for the other. On 2026-12-24 in the development container, for the inputs of NKB-1 to NKB-6, both versions wrote byte for byte the same HLSL, MSL, WGSL, and SPIR-V and gave the same messages.

Nine limits of the validated path are defects or look like them: NKB-1 apparently in naga, NKB-2, NKB-8, and NKB-9 in naga or in the SPIR-V of Slang, and NKB-3 to NKB-7 in naga. NKB-6 is the most serious, because it gives a wrong value without an error for common loops. The backend `rhi` runs the constructs of NKB-1, NKB-2, NKB-4, and NKB-6, and so does the backend `wgpu` when Slang generates the SPIR-V through its GLSL route, which `CompilerOptions::emit_spirv_directly(Toggle::Off)` selects. The limits have identifiers, because `docs/upstream-reports.md` cites them:

- NKB-1. A kernel with a `continue` in a `for` loop loads and never finishes, so the next read of a buffer blocks forever. The smallest known input is the function `f` below, called as `r[0] = f(x[0]);` from a kernel.

  ```slang
  float f(float x)
  {
      float s = x;
      for (int i = 0; i < 4; i++)
      {
          if (i == 1)
              continue;
          s = s * x;
      }
      return s;
  }
  ```

  Slang writes the `continue` as an `OpSwitch` with one case inside the loop, and the exit of the loop branches out of that switch. `spirv-val` accepts the module. In the WGSL that naga writes for it, that exit is a `break` inside a `switch`, which leaves only the switch, so the loop never ends.

  The fault therefore appears to lie in naga and not in the SPIR-V of Slang. This was read in the SPIR-V and in the WGSL, and not traced in the source of naga.

  The same loop with `if (i != 1) { s = s * x; }` runs and gives the right value. When the loop also changes a sum outside the `if`, that form gives a wrong value through NKB-6. With `float s[1]`, the form `if (i != 1) { s[0] = s[0] * x; }` avoids both defects.

- NKB-2. naga rejects most kernels that call `bwd_diff` on a function with a loop, with the text `Expression [31] can't be introduced - it's already in scope`, whose number varies. The SPIR-V of Slang 2026.17 passed, and that of Slang 2026.23.1 does not. Every rejected case that was tried again through the GLSL route gave the right values.
- NKB-3. On Metal, a kernel reads wrong values, without an error, from an array of scalars in a constant buffer. naga 30.0.2 ignores the stride of an array when it writes Metal code (`src/back/msl/writer.rs`, line 4745, `stride: _`). The stride is 16 bytes in the SPIR-V, and Metal reads the array with a stride of 4, so every element after the first and every field after the array is misplaced.

  In the smallest known input, which was not run, `args.s[1]` and `args.z` would read wrong values:

  ```slang
  struct A { uint o; uint s[2]; uint z; };
  ConstantBuffer<A> args;
  RWStructuredBuffer<uint> r;
  [shader("compute")]
  [numthreads(1, 1, 1)]
  void m() { r[0] = args.s[0]; r[1] = args.s[1]; r[2] = args.z; }
  ```

  The defect was observed on the hosted macOS runner of CI, in a generated kernel that held its strides in an array and returned the `int3` [15, 0, 0] instead of [5, -10, 15]. The cause was read in naga.

  A kernel of a user with such an array is affected on the backend `wgpu` on macOS. Generated kernels hold no such array (SLO-69).

- NKB-4. A loop that carries the result of an atomic operation into its next round fails on D3D12 and on Metal. On D3D12, naga leaves the value out of the HLSL, as in `phi_17_ = ;`, so the load fails with `ErrorKind::UnsupportedShader` and the text "expected expression" of DXC. On Metal, naga panics with "internal error: entered unreachable code". The smallest known input is this kernel:

  ```slang
  RWStructuredBuffer<uint> r;
  [shader("compute")]
  [numthreads(1, 1, 1)]
  void k()
  {
      uint old = 0;
      for (;;)
      {
          uint seen;
          InterlockedAdd(r[0], old, seen);
          if (seen > 9) break;
          old = seen;
      }
  }
  ```

  The direct SPIR-V of Slang turns `old` into a phi, and the SPIR-V reader of naga stores the next value in the `continuing` block of the loop. The HLSL and MSL writers print that block before the body, where the result of the atomic operation has no name yet. In naga 30.0.2, the code is in `src/back/hlsl/writer.rs`, lines 2610 to 2625 and 4649 to 4654, and in `src/back/msl/writer.rs`, lines 4100 to 4114 and 3031. NKB-6 has the same root cause. The result of an atomic operation cannot be printed a second time as an expression, so NKB-4 fails with an error where NKB-6 gives a wrong value.

  naga 31.0.1 has the defect in HLSL only. Its MSL for a compare-exchange loop that carries the returned value is right, and DXC refuses its HLSL for the same loop. NKB-6 names the change.

  The defect was observed in CI on WARP and on hosted Metal with a compare-exchange loop. The kernel above reproduces it with the writers of naga 30.0.1 and DXC alone. Vulkan is not affected, the validator of naga accepts the module, and the WGSL that naga writes for it is right.

  A loop that reads the old value again in each round, with `InterlockedAdd(x, 0, old)`, carries no such result. Both writers of naga 30.0.1 write it in full, and DXC compiles the HLSL. The kernels that `slango` generates for `backward` are not affected, because the GLSL route keeps the value in a variable.

- NKB-5. By a reading of the source of naga, a compare-exchange loop could lose an addition on Metal. No run showed it. naga maps the strong compare-exchange of SPIR-V to `atomic_compare_exchange_weak_explicit` of Metal (naga 30.0.2, `src/front/spv/next_block.rs`, line 3005, and `src/back/msl/writer.rs`, line 4900).

  Metal allows that call to fail although the values are equal. The returned value then equals the expected one, so a loop that ends when `seen == old` would end without its addition. The smallest known input is the function `accumulate` of Section 13.12.

  This concerns every accumulation by compare-exchange on the backend `wgpu` on macOS, including that of the generated kernels of `backward` (SLO-76). `slango` does not guard against it.

- NKB-6. On D3D12 and on Metal, a plain variable that a loop carries into its next round can get a wrong value, without an error, when its new value is computed from something else that the loop changes. That is one of these:

  - Another such variable, the loop counter included.
  - An element of a buffer, a `groupshared` variable, or an element of a local array that the loop writes after it reads it.

  naga computes the new value only at the start of the next round, when those may have changed already. Some loops of this kind come out right. In the smallest known input, naga writes the sum of `a[1]` to `a[4]` instead of `a[0]` to `a[3]`:

  ```slang
  StructuredBuffer<float> a;
  RWStructuredBuffer<float> r;
  [shader("compute")]
  [numthreads(1, 1, 1)]
  void main()
  {
      float s = 0;
      for (int j = 0; j < 4; ++j) s += a[j];
      r[0] = s;
  }
  ```

  The direct SPIR-V of Slang turns `s` and `j` into phis. The SPIR-V reader of naga stores their next values in the `continuing` block of the loop, which is correct (`src/front/spv/function.rs`, lines 204 to 298).

  The HLSL and MSL writers print that block before the body, where a value that the body computes has no name yet. They therefore print its expression again, and the shader evaluates it after an earlier store of the same block. Here, `a[j]` is read after `j` has its next value. In naga 30.0.2, the code is in `src/back/hlsl/writer.rs`, lines 2588 to 2633, and in `src/back/msl/writer.rs`, lines 4079 to 4118.

  naga 31.0.1 has the defect in HLSL only, in `src/back/hlsl/writer.rs`, lines 2834 to 2879. Pull request 10459 of `gfx-rs/wgpu`, merged on 2026-10-27, changed the MSL writer and says that it fixes issue 4558 partially. wgpu 31.0.0 of 2026-12-04 takes naga 31.

  The defect was observed in CI on WARP, in the first form of example 9 (Section 3.15). A test of 113 loops in the development container, at the default optimization level of Slang, which is the only one that `slango` uses, ran each loop in these ways:

  - Natively on Vulkan on the NVIDIA adapter, where every loop was right.
  - Through the HLSL of naga and DXC to SPIR-V on the same adapter, which is not a D3D12 device. With naga 30.0.1 and with naga 31.0.1, the same 26 loops gave the same wrong values. DXC refused the HLSL of three more loops, because of NKB-4, so these have no result.
  - Through the MSL of naga, compiled with clang++ and a stand-in for the Metal library, on the CPU, for 106 of the 113 loops. naga 30.0.1 gave wrong values for 19 of them, and 13 gave no result. naga 31.0.1 was right for all 106. Nothing ran on Metal.

  It affects every shader that takes the direct route on the backend `wgpu`: the kernels and the vertex and fragment entry points of a user, the kernels that `shader!` embeds, and the functions that `run` and `evaluate` call. Vulkan is not affected, and neither are the kernels of `backward`, whose GLSL route writes no phis, and the kernel of `Adam`. A scan of the 353 SPIR-V modules of the test suite that naga parses found no wrong value besides that of the example.

  One form of the loop was right in every tested case. Every value that the loop carries sits in an array element that is assigned on its own, as in `t[0] += a[j];`, and the only plain variable that the loop carries is one counter that changes by a constant. The function `linear` of Section 13.12 has this form. Some loops that keep the sum in a plain variable were right as well, but the tests gave no rule that tells them from the wrong ones.

  These forms gave wrong values:

  - One sum in an array and a second in a plain variable.
  - A counter in an array with the sum in a plain variable.
  - Two counters where one adds the other.
  - An assignment of the whole array, with a value from a buffer element that the loop then writes.
  - A whole vector, as in `float4 t; t += a[j]`.
  - `[ForceUnroll]` on an inner loop when the loop around it carries the same sum. The loop `for (i < 2) { [ForceUnroll] for (j < 4) t += a[i*4+j]; }` gave 11110000 instead of 11111111. Without a loop around it, the unrolled loop was right.

  `slango` documents the defect and does not guard against it, by the owner's decision of Section 4.12. The fix belongs in naga.

- NKB-7. naga 30.0.2 panics while the module loads when a kernel reads a texel of a `Texture2DArray` and the module has no vector type of two components with the scalar kind of the coordinate. The text is "Required coordinate type should have been set up by `parse_type_image`!" (`src/front/spv/image.rs`, line 93). The smallest known input is this kernel, observed on lavapipe on 2026-12-25:

  ```slang
  Texture2DArray<float4> t;
  RWStructuredBuffer<float4> o;
  [shader("compute")]
  [numthreads(1, 1, 1)]
  void main() { o[0] = t.Load(int4(0, 0, 0, 0)); }
  ```

  A `Texture2DArray<uint>` gave the same panic. The coordinate does not have to be constant. On lavapipe on 2026-12-29, these forms panicked as well, with the thread index `uint3 id` or a `uniform int3 pos`: `t.Load(int4(id, 0))`, `t.Load(int4(pos, 0))`, and `t.Load(int4(id.x, id.y, 0, 0))`. The subscripts `t[uint3(0, 0, 0)]` and `t[id]` did too. The condition on the module comes from a reading of the source of naga. A run confirmed it, because `t.Load(int4(id, 0))` gave the right texel in a kernel that also used an `int2` for something else. The generated SPIR-V was not examined.

  To avoid the panic, build the coordinate from an `int2` value, as in `t.Load(int4(p, 0, 0))` with a `uniform int2 p`, or in `t.Load(int4(int2(id.xy), 0, 0))`. Both forms gave the right texel. A subscript does not work even then (NKB-9).

  `SampleLevel` of the array and `Load` of a `Texture3D` gave the right texel with constant coordinates. The backend `rhi` is not affected, because it does not use naga.

- NKB-8. A kernel that calls `GetDimensions` on a `Texture2DArray` does not load. The smallest known input is `uint w, h, n; t.GetDimensions(w, h, n);` on a `Texture2DArray<float4> t`, whose results the kernel writes to a buffer. The load fails with `ErrorKind::UnsupportedShader` and the text "Index 2 is out of bounds for expression [4]", observed on lavapipe on 2026-12-25.

  Whether naga or the SPIR-V of Slang is at fault was not examined. A program can pass the sizes to the kernel as plain values instead, which was not run.

- NKB-9. A kernel that reads a texel of a sampled texture with a subscript does not load. The smallest known input is `t[uint2(0, 0)]` on a `Texture2D<float4> t`, whose value the kernel writes to a buffer. The load fails with `ErrorKind::UnsupportedShader` and the validation error `MissingImageLevelSelector` of naga, observed on lavapipe on 2026-12-29. A subscript of a `Texture3D`, and one of a `Texture2DArray` in a module without the panic of NKB-7, failed in the same way.

  Whether naga or the SPIR-V of Slang is at fault was not examined. `Load` with a mip level, as in `t.Load(int3(id.xy, 0))`, gave the right texel on all three shapes.

`double`, `int64_t`, and `half` load only on a device with the matching feature. naga otherwise names the missing capability, such as `Using 'f64' values requires the 'naga::valid::Capabilities::FLOAT64' flag`.

16-bit integers belong with them. A kernel with a local `int16_t` on a device without the 16-bit integer feature fails when its shader module is created. The validation error names the capability `SHADER_INT16`.

### 3.6. Costs

The global session dominates the cost of a load, which is why Section 7.2 bounds how often a program can afford to load a module. Each figure is an order of magnitude:

- Creating a global session takes about 100 to 135 ms, and releasing it about 25 ms.
- A session, load, link, code generation, and reflection of a small module take about 10 ms after that.
- A naga shader module, the layouts, and a pipeline each take under 1 ms, and so does a dispatch with its wait. The first dispatch of a pipeline on lavapipe is the exception, at 15 to 20 ms.
- A reload of a module with a vertex and a fragment entry point, global uniforms, a constant buffer, and a parameter block takes about 155 ms with a new global session and about 12 ms with the global session kept. The work of wgpu in it takes under 1 ms.

### 3.7. Versions and Prior Art

Slint 1.19.1 declares the features `unstable-wgpu-29` and `unstable-wgpu-30`, and wgpu 30.0.2 declares `rust-version` 1.87 (read, its manifest). SlangPy's documentation shows kernels generated around plain functions, broadcasting with `map()`, tensors, and differentiation through `bwds` [SLANGPY] (read). Section 3.14 states what its source shows of the kernel cache, broadcasting, and gradients. Its device layer was not read.

vulkano uses `Arc` ownership with children that hold their parents, structs of creation options, and validated calls with named unchecked variants. A maintainer describes `GpuFuture` as hard to chain correctly while building an experimental replacement [VULKANO-2540] (read).

### 3.8. Adapters of the CI Runners

The `gpu` tests run on one adapter on each hosted runner, and each adapter offers `Features::IMMEDIATES`:

| Runner | Adapter | Backend | Device type | `max_immediate_size` |
| --- | --- | --- | --- | --- |
| `ubuntu-latest`, with `mesa-vulkan-drivers` | lavapipe, named `llvmpipe (...)` | Vulkan | `Cpu` | 256 bytes |
| `windows-latest` | WARP, named `Microsoft Basic Render Driver` | Direct3D 12 | `Cpu` | 128 bytes |
| `macos-latest` | `Apple Paravirtual device` | Metal | `IntegratedGpu` | 256 bytes |

lavapipe is the only adapter of the Linux runner, so the default selection also finds it there. Metal offers no software adapter, so `AdapterSelection::Software` returns `ErrorKind::NoAdapter` on the macOS runner (Sections 5.1 and 13.1).

On all three adapters, modules load, and kernels dispatch with correct results for every kind of parameter of Section 7.1 and every element type of `Buffer<T>`. A kernel that calls `frexp` fails with the same backend text on all three. One buffer bound to a read-only and to a read-write parameter of one call fails wgpu's validation on every adapter, which the check of SLO-44 now reaches first (Section 9.3).

### 3.9. Facts for Rendering

This section is non-normative. A fact that names the adapters of Section 3.8 holds on them as well as on the two Vulkan adapters of Section 3.1.

A vertex and a fragment entry point, compiled as Section 7.1 compiles a kernel, into one SPIR-V module for each entry point with `vulkan_use_entry_point_name(Toggle::On)`, load through the validated path and draw the expected pixels into an `Rgba8Unorm` texture. No unsafe code and no other session or target option is needed. `EntryPointLayout::stage` returns `Stage::Vertex` and `Stage::Fragment`, and every fact that rendering needs comes through the safe API of `slang-compiler`.

This table states what reflection reports for the inputs and resources of render entry points, and what wgpu needs for each:

| Slang declaration | What reflection reports | wgpu |
| --- | --- | --- |
| A field of a structure parameter of the vertex entry point, such as `float3 position : POSITION` in `VIn input` | Through `EntryPointLayout::parameter_layouts` and the fields of the parameter's type: the name, the semantic, the scalar type and element count, and the location as the sum of `offset(VaryingInput)` along the path. The locations equal those in the SPIR-V and from `slangc` | A vertex attribute at that location, with the format of the scalar type and count, such as `Float32x3`. Reflection gives no stride, offset, or step mode |
| A vertex attribute that the code never reads | Still listed at its location. `Metadata::is_parameter_location_used` with `ParameterCategory::VaryingInput`, space 0, and the location returns `false`. The SPIR-V drops it and renumbers nothing | Accepted with or without the attribute |
| Attributes that step per instance, such as `float2 offset : INSTANCE_OFFSET`, in the same input structure | Listed like the other attributes, so reflection does not say which attributes step per instance | Correct from a second buffer with `VertexStepMode::Instance`. The step mode is part of the render pipeline (read, `VertexBufferLayout::step_mode` in wgpu 30.0.2) |
| `SV_Position` as a vertex output or a fragment input | No category and no location | Nothing |
| Varyings | Locations in declaration order, within each entry point's own structure | Matched by location. When two structures declare the same varyings in another order, `create_render_pipeline` fails with a validation error that starts `Error matching ShaderStages(FRAGMENT) shader requirements against the pipeline` |
| A global `uniform`, a `ConstantBuffer`, and a `ParameterBlock`, used by two entry points | The bindings of Section 3.3, unchanged. The metadata of each entry point reports which bindings that stage uses | One layout entry for each binding, visible to the stages that use it. A narrower visibility fails `create_render_pipeline` with `Visibility flags don't include the shader stage`, and a wider one is accepted |
| `uniform` parameters of the vertex and of the fragment entry point | One push constant block for each entry point, each at byte offset 0 | The two blocks alias: the fragment stage reads the bytes written for the vertex stage. `RenderPass::set_immediates` takes no stage (read, wgpu 30.0.2) |
| `Texture2D<float4>` | `TypeKind::Resource`, base shape `Texture2d`, not combined, access `Read`, result type `vector<float,4>`, category DTS | A texture entry with `sample_type: Float { filterable: true }` and `view_dimension: D2` |
| `SamplerState` | `TypeKind::SamplerState`, category DTS, at its own binding | A `Filtering` sampler entry |
| `Sampler2D` | `TypeKind::Resource`, combined, with one binding | Rejected by naga, as the last table of this section shows |

The conventions of a draw are the same on every adapter of Section 3.8, so neither Slang nor `slango` flips anything:

- Neither axis is flipped. The y axis of the vertex position points up, so a triangle in the upper left of clip space lands in the upper-left rows of the target.
- Counter-clockwise triangles are front faces, so `CullMode::Back` discards a clockwise triangle.
- The depth range is 0 to 1. A `Depth32Float` depth target with the comparison `Less` keeps the nearer, smaller depth in either order of drawing, and geometry with a depth outside the range is clipped.
- `SV_Position` in the fragment stage has pixel centres at 0.5, with y pointing down from the top row.
- The texture coordinates (0, 0) sample the top-left pixel of a texture in a draw.
- A transform written as rows in Rust translates by the expected pixels with `mul(transform, position)`, as the matrix rule below states.
- `int` and `uint` vertex attributes of one to four components arrive unchanged through `nointerpolation` varyings, including values near the 32-bit limits.
- wgpu rejects one texture that is both sampled and the target of one draw with a validation error about conflicting usages, and the draw returns `ErrorKind::Backend`.

Compute kernels that sample textures with `SampleLevel` behave alike on every adapter of Section 3.8:

- The texture coordinates (0, 0) sample the top-left pixel, with no flipped axis.
- A kernel reads a pixel of `Bgra8Unorm` or `Bgra8UnormSrgb` as red, green, blue, and alpha.
- A channel of 128 in an sRGB format samples to within 1/255 of the 0.2159 that the sRGB formula gives, and to 128/255 in the matching non-sRGB format.
- Linear filtering gives the interpolated value within a tolerance of 0.01.
- `ClampToEdge`, `Repeat`, and `MirrorRepeat` give the expected pixels at coordinates outside the range 0 to 1.
- The four colour formats of 4 channels of 8 bits and `Depth32Float` are created without a device feature.

These rules of wgpu and naga shape the textures of M20 on the backend `wgpu` (read, source of wgpu-core, wgpu-types, and naga 30.0.2):

- The layout entry of a texture must have the shape and the numeric kind of the shader's texture (`wgpu-core/src/validation.rs:640-707`).
- A filtering sampler needs a texture whose entry can be filtered (`wgpu-core/src/validation.rs:1458-1504`). `R32Float`, `Rg32Float`, and `Rgba32Float` bind to such an entry only on a device with `FLOAT32_FILTERABLE`, and a depth texture binds only to a depth entry or to one that cannot be filtered (`wgpu-core/src/device/resource.rs:3706-3717`).
- naga turns a texture that the shader samples with a comparison into a depth texture (`naga/src/front/spv/image.rs:195-233`), so its layout entry must be a depth entry. Slang's reflection does not report that use.
- Without an optional feature, only `R32Uint`, `R32Sint`, and `R32Float` allow a shader to read and write one texture, and `Rg11b10Ufloat` is a render target only with `RG11B10UFLOAT_RENDERABLE` (`wgpu-types/src/texture/format.rs:915-994`).
- An anisotropy above 1 needs linear filters for minification, magnification, and the mip levels (`wgpu-core/src/device/resource.rs:2290-2318`).

The matrix rule of Section 3.4 holds for a `float4x4` global uniform. The Rust value `[[1, 0, 0, tx], [0, 1, 0, ty], [0, 0, 1, 0], [0, 0, 0, 1]]`, written row by row, translates by (tx, ty) with `mul(transform, v)` and does not translate with `mul(v, transform)`. A math type that stores columns, such as the arrays that glam's `Mat4::to_cols_array_2d` returns, therefore needs `mul(v, transform)` or a transpose.

naga rejects these render constructs, with the same text on every adapter, in the form of Section 3.5:

| Construct | naga's error text |
| --- | --- |
| `SV_VertexID` or `SV_InstanceID` in the vertex stage | `Shader '' parsing error: UnsupportedCapability(DrawParameters)` |
| `Sampler2D` | `Shader '' parsing error: InvalidId(12)` |
| An integer varying without `nointerpolation` | `Shader validation error: Entry point vsMain at Vertex is invalid`, followed by `@interpolate(flat) must be explicitly specified for integer I/O` |

`SV_VulkanVertexID` and `SV_VulkanInstanceID` load instead, and the instance number includes the first instance of the draw. A `nointerpolation` integer varying loads. Two colour targets, `discard`, `ddx` and `ddy`, `SV_Position` read in the fragment stage, and attributes that step per instance also work.

`SV_VulkanVertexID` and `SV_VulkanInstanceID`, in a structure or as separate parameters, have no category `VaryingInput` and take no location. The attributes around them therefore keep consecutive locations, and `slangc` decorates them as built-ins without a location. An `int`, `uint`, or `uint2` attribute reflects as a 32-bit signed or unsigned integer with its component count.

Render pipelines are created from Slang's vertex and fragment SPIR-V on every adapter of Section 3.8, including pipelines whose vertex entry point has `int`, `uint`, `uint2`, and `int3` attributes. Varyings of another type at one location fail at `create_render_pipeline` with the text that starts `Error matching ShaderStages(FRAGMENT) shader requirements against the pipeline`. `SV_VertexID` fails at `create_shader_module` with `UnsupportedCapability(DrawParameters)`.

Both texts are the same on every adapter.

### 3.10. Facts for the Backend Feature

This section is non-normative. Unless a fact names another toolchain, it holds for Cargo and Clippy of Rust 1.99.1 and for the configuration of the workspace. The facts shape Sections 4.3, 5.5, and 6.

These facts concern the code:

- Five public functions name a wgpu type in their signatures, and all five are in `src/wgpu_30.rs`: `from_device_and_queue`, `device`, `queue`, `texture`, and `texture_from_view` (read). No other public item names a wgpu type. An error of wgpu is only a source error of type `dyn Error`.
- `Device`, `Buffer<T>`, `Texture`, `Sampler`, `Kernel`, and `RenderPipeline` hold objects of the backend, and `Module` holds kernels (read). The items that hold none, which are `Error`, `ErrorKind`, the options types, the sealed traits, and the crate-private layout snapshot, create nothing on a GPU.
- Of the dependents in the workspace, `slang-slint` and the example `windowed-renderer` call functions of `slango::wgpu_30`. The code that `slango-codegen` generates names no wgpu item (read).

These facts concern the tools:

- A feature that names an optional dependency only as `dep:name` leaves that dependency without an implicit feature of its own name, so a feature `wgpu = ["dep:wgpu", "dep:pollster"]` is valid (read, the Cargo reference, "Optional dependencies"). Section 4.3 of `docs/design/slango-macros.md` states how Cargo resolves the features of host and target dependencies.
- `compile_error!` stops the compilation with its message (read, the documentation of `std::compile_error`).
- The workspace lint table sets `clippy::exhaustive_enums` and `clippy::exhaustive_structs` to `warn`, every member inherits it, and `check-clippy` turns every warning into an error (read, `Cargo.toml` and the `justfile`). In `slango`, only the items of `__private` carry an exception to either lint, so the lints do not fire on a struct whose fields are all private (inferred from the passing check).
- `check-features` runs cargo-hack with `--feature-powerset`, which also checks each package with none of its features. For a `slango` whose only features are `wgpu`, `default`, and an excluded `vendored`, cargo-hack 0.6.46 lists three combinations: `--no-default-features`, `--features wgpu`, and `--features default`, each after `--no-default-features`. It treats `default` as a feature of the powerset (read, by `--print-command-list`). TOOL-48 of `docs/design/tooling.md` states which option of cargo-hack leaves out the first combination.
- `cargo check -p slango --no-default-features` exits with status 101, and the error of SLO-29 is its only error, with Rust 1.99.1 and with Rust 1.100.0. With 1.99.1, it prints no warning. With 1.100.0, Cargo prints the warning "unused dependency `slang-compiler`" after the error. The build compiles `slang-compiler` and runs the build script of `slang-compiler-sys` before it reaches `slango`, so it needs `VULKAN_SDK` and libclang.

### 3.11. Facts for the Backend `rhi`

This section is non-normative. It states the facts about `slang-rhi`, slang-rhi, and Slang that the backend `rhi` relies on, with the place that establishes each. A fact marked (read) was read in the source of slang-rhi at the recorded commit, under `external/slang-rhi` of the Slang tree, or in the Slang source of the recorded commit under `source/slang`. A fact marked (run with `slangc`) was observed with the `slangc` of the recorded Slang. Sections 3.3, 6.1 to 6.4, 7.6, 7.7, 8.3, 9.6, and 9.7 rely on them.

These facts concern the device and the compile:

- `slang-rhi` wraps the compute path and the path of a draw of slang-rhi, and no type of it that holds a native object is `Send` or `Sync`, because slang-rhi documents no threading rule (RHI-13 of `docs/design/slang-rhi.md`).
- A device of `slang-rhi` compiles with the global session that its caller passes (RHI-5), and its device session has exactly one target, the compile target of the device: SPIR-V on Vulkan and DXIL on D3D12. slang-rhi creates that session itself with `forceGLSLScalarBufferLayout` set on its target of either format, DXIL included (`src/slang-context.h:87`, read), and with the row-major matrix layout (`include/slang-rhi.h:3229`, read). The crate sets no target (Section 3 of `docs/design/slang-rhi.md`).
- slang-rhi takes the Slang session from the linked program that a shader program receives, and generates the code for target 0 of that session (`src/shader.cpp:58`, read). Only the crate rule RHI-7 of `docs/design/slang-rhi.md` limits a shader program to a program of the device session, and RHI-30 of that design adds sessions that reproduce the settings of the device session, whose programs become shader programs as well. slang-rhi generates the code of a program when the pipeline is created.
- In one session, a second load of source under a module name that the session holds returns the cached module when the source is the same, and fails with "a module named '...' is already loaded from different source contents in this session" otherwise (`slang-session.cpp:297-317`, read). An `import` resolves first to a module that the session holds under the imported name (`slang-session.cpp:1543`, read). So one session for all loads of a device would fail a reload of a changed file and two files of the same stem, and would reuse a stale imported module, which is why each load creates its own session (owner decision 6 of Section 4.6).
- The metadata of an entry point, from which the walk reads the usage of each parameter, comes from `getEntryPointMetadata`, which generates the code of the entry point (`slang-linkable.cpp:342`, read). So a load generates code for the target of its session, and on DXIL that needs `dxcompiler` (Section 7.6).
- On D3D12, a kernel with a `ConstantBuffer` and a global `uniform` can fail when its compute pipeline is created, which `slango` reports with the kind `Compile`, or run and give wrong results without an error. The creation of a render pipeline whose stages read both can fail in the same way. That a draw can also read wrong values follows from the shared root signature and was not observed. RKB-2 of `docs/design/slang-rhi.md` records what was observed and the calculated condition for the wrong values.
- On Windows, a program that creates a pipeline needs `dxcompiler.dll` on its `PATH` (Section 7.3 of `docs/design/slang-rhi-sys.md`). On Linux, the only `libdxcompiler.so` in reach is the one in `$VULKAN_SDK/lib`, and the vendored Slang of Linux has no DXIL support (SCS-82 of `docs/design/slang-compiler-sys.md`).
- `slang-rhi-sys` builds on Linux with the GNU C library and on x86_64 Windows with the Microsoft toolchain, and its build script stops the build on every other target before anything is cloned (RSYS-13 of that design).

These facts concern layouts, each from `slangc -reflection-json` with `-matrix-layout-row-major` on three targets: SPIR-V with Slang's default layout, SPIR-V with `-force-glsl-scalar-layout`, and DXIL with the profile `sm_6_0` (run with `slangc`):

- The scalar layout of SPIR-V and the layout of DXIL agree for every structure that was measured, in size and in every field offset. They differ from the default layout of SPIR-V, the std430 layout that the backend `wgpu` uses, as this table shows:

  | Structure | std430 size | Scalar SPIR-V and DXIL size | Field offsets that differ |
  | --- | --- | --- | --- |
  | `Particle` of the example `typed-kernel` | 32 | 28 | None, the stride only |
  | `Particle` of the tests of `slango-macros` | 48 | 32 | `id`, 32 against 28 |
  | `Tail` | 16 | 12 | None, the stride only |
  | `Gap` | 32 | 20 | `colour`, 16 against 4 |
  | `Grid` | 48 | 40 | `mask`, 32 against 24 |
  | `Nested` | 80 | 48 | Every field after `position` |
  | `Wide` | 32 | 32 | None |

- For a structure whose fields are 32-bit scalars, vectors, arrays, and such structures, the std430 size equals the packed size exactly when std430 adds no padding, and then every offset is the same. A structure of the wrong layout therefore always has the wrong stride (inferred from the rules of both layouts).
- On DXIL, the rows of a matrix in a uniform buffer are 16 bytes apart and the last row is not padded, so a global `float3x3` has a size of 44, a `float2x3` of 28, and a `float3x2` of 40. The rule of Section 3.4, that row `r` starts at the offset plus `r` times the extent divided by the number of rows, gives other offsets on DXIL. The scalar layout of SPIR-V meets the rule, with 36, 24, and 24.
- `slang-compiler` already reports the row stride of a matrix: `TypeLayout::element_type_layout` of a matrix returns the layout of its row vector, whose `stride(ParameterCategory::Uniform)` is the row stride. In Slang's source, `slang-type-layout.cpp` sets the alignment of the row layout to the matrix alignment so that its stride is the row stride, and `spReflectionTypeLayout_GetElementTypeLayout` returns that row layout for a matrix (read). For global `float3x3`, `float2x3`, and `float3x2` values, the row stride was 16, 16, and 16 on SPIR-V with the default layout, 12, 12, and 8 on SPIR-V with the scalar layout, and 16, 16, and 16 on DXIL with the profile `sm_6_0` (run with `slang-compiler`). This confirmed the former assumption SOA-11 with no change of `slang-compiler`.
- `Element` holds only 4-byte scalars and vectors of them (Section 8), whose stride is the same in every layout.
- On DXIL with the profile `sm_6_0`, reflection reports the outer block of the `uniform` parameters of an entry point as a constant buffer and not as a `PushConstantBuffer`, and a resource reports its register class, `ShaderResource`, `UnorderedAccess`, `ConstantBuffer`, or `SamplerState`, with an index and a space, and no `DescriptorTableSlot` (run with `slango` in the `ffi` tests of the walk, 2026-11-18).
- On DXIL, a `cbuffer Params` with the fields `float gain`, `float3x3`, `float2x3`, `float3x2`, and `uint[3]` has a size of 180, with the elements of the `uint[3]` 16 bytes apart. On SPIR-V with the scalar layout, the uniform blocks are packed as well, so the same fields start at the offsets 4, 40, 64, and 88 (run with `slango`, 2026-11-18).
- With the two rules of Section 7.1 for DXIL, the walk records the same paths, kinds, and usage on SPIR-V with the scalar layout and on DXIL with `sm_6_0` as on the default layout, which `insta` snapshots in the `ffi` tests of the walk check on Linux (Section 13.7). On Vulkan, on the NVIDIA RTX 4070 and on lavapipe, and on D3D12 on WARP in CI run 44398417125 of 2026-11-18, the offset and size of each top-level field that `ShaderObject::offset_of` reports equal those of the walk for every kind of parameter of the compute `gpu` tests, including a constant buffer or `cbuffer` beside `uniform` parameters of the entry point. The three tests of the resources and blocks among the parameters of the entry point passed on Vulkan and on WARP in CI run 44407500494. This confirmed the former assumption SOA-10 for compute (Section 14).

These facts concern the vertex stage on D3D12:

- `slangc` with the target `dxil` and the profile `sm_6_0` rejects `SV_VulkanVertexID` with "invalid semantic 'SV_VulkanVertexID' for vs 6.0" (run with `slangc`), and naga rejects `SV_VertexID` (Section 3.9). So no shader that reads the vertex or instance index runs on both the backend `wgpu` and the backend `rhi` on D3D12.
- A Slang varying without a semantic does not compile to DXIL, with "Semantic must be defined for all outputs" (run with `slangc`), and the D3D12 backend of slang-rhi copies the semantic name of an input element as it is given, including a null name (`src/d3d12/d3d12-device.cpp:1699-1709`, read).

These facts concern the parameters:

- `ShaderObject::offset_of` finds the top-level parameters of an object by name and a field of a nested structure by its path. `set_data` writes the uniform data of one such parameter or field. The root object of a program holds the global parameters of the program as one structure, unwrapped from its container, and the entry point object holds the `uniform` parameters of the entry point (RHI-10, Section 3 of `docs/design/slang-rhi.md`).
- The fields of a `ConstantBuffer` or `ParameterBlock` parameter are set on the object that `ShaderObject::object` returns, and textures and samplers are bound with `set_texture` and `set_sampler` (Section 11 of `docs/design/slang-rhi.md`).
- `IShaderObject::getObject`, behind `ShaderObject::object`, returns the object of such a parameter, by pointer and reference only (`include/slang-rhi.h`, read).
- `offset_of` also finds a resource inside a structure that is a plain parameter by its path. The checks of `set_buffer`, `set_texture`, `set_sampler`, and `object` do not depend on how the offset was found, so they accept it as that of a top-level parameter (read in `slang-rhi`, 2026-12-23). No test binds a resource at such an offset.
- `ShaderOffset` has no constructor for the whole uniform data of a sub-object, so a constant buffer whose element is not a structure has no top-level field to write (read in `slang-rhi`, 2026-11-18).
- One buffer bound to two read-write parameters of one dispatch is valid on Vulkan and on D3D12: the `gpu` test of it passed on the NVIDIA RTX 4070, on lavapipe, and on WARP in CI run 44398417125, where both bindings need the state of unordered access. This confirmed the former assumption SOA-12 for compute (Section 14).

These facts concern rendering, all read in the headers and the backends of slang-rhi:

- Creating a texture, a texture view, a sampler, an input layout, and a render pipeline, beginning a render pass, binding a render pipeline, setting the render state, drawing with and without indices, and reading a texture back all take their descriptors by pointer or reference. None of these methods is a placeholder slot of `slang-rhi-sys` (RSYS-10 of `docs/design/slang-rhi-sys.md`). Initial texture data reaches `createTexture` through its argument `initData`, so no command of the placeholder slots, such as `uploadTextureData`, is needed.
- The Vulkan backend sets every viewport with a negative height, from `originY + extentY` (`src/vulkan/vk-command.cpp:845-851`), so clip space points y up and the framebuffer starts at the top row on Vulkan as on D3D12.
- `FrontFaceMode::CounterClockwise` is the default and maps directly on both backends (`src/vulkan/vk-utils.cpp:815-825`, `src/d3d12/d3d12-pipeline.cpp:270`). A viewport passes its depth range of 0 to 1 unchanged.
- The Vulkan backend always enables depth clamping and ignores `RasterizerDesc::depthClipEnable` (`src/vulkan/vk-pipeline.cpp:634`), while the D3D12 backend honours it, and its default clips (`src/d3d12/d3d12-pipeline.cpp:274`, `include/slang-rhi.h:1866`). A primitive with a depth outside the range 0 to 1 is therefore drawn with its depth clamped on Vulkan and clipped on D3D12, which the `gpu` test of `slang-rhi` observed on both (RKB-9 of `docs/design/slang-rhi.md`).
- `RenderState` holds at most 16 vertex buffers, 16 viewports, and 16 scissor rectangles in fixed arrays (`include/slang-rhi.h:2331`).
- The Vulkan backend does not clear a texture that `createTexture` creates without initial data (`src/vulkan/vk-texture.cpp:290-470`), while wgpu zeroes every new texture. `slang-rhi` refuses initial data for a depth format (RHI-23 of `docs/design/slang-rhi.md`).
- slang-rhi keeps a reference to each view of a render pass and to each vertex and index buffer of a draw until the work completes (`src/command-list.cpp:84-101`, `src/command-buffer.cpp:72-73`), so a draw that returns without waiting is sound.

The headers of slang-rhi document none of these conventions. The `gpu` tests of the rendering phase of `slang-rhi` confirmed them on Vulkan, on the NVIDIA RTX 4070 and on lavapipe, and on D3D12 on WARP in CI run 44431645707 (Section 10.3 of `docs/design/slang-rhi.md`):

- Clip space points y up, and a read-back texture starts at the top row.
- Counter-clockwise triangles face the front, and `Back` culls the others.
- The depth range is 0 to 1, and the depth test `Less` keeps the nearest fragment.
- `SV_Position` has its origin at the top left and texel centres at 0.5, and initial texture data starts at the top row.

This confirmed the former assumption SOA-9 (Section 14). Depth clamping, in the list above, is the one difference between the two backends of slang-rhi.

These facts concern the vertex inputs, which `slang-rhi` checks against reflection (RHI-26 of `docs/design/slang-rhi.md`):

- On D3D12, DXIL keeps a vertex input that the shader declares and does not read in its input signature, so the creation of a render pipeline failed with `ErrorKind::Compile` and no diagnostics when the input layout held no element for it (CI run 44423418363). On SPIR-V, Slang removes such an input. Telling a used input from a declared one would need a code generation pass before slang-rhi compiles the pipeline.
- `create_render_pipeline` of `slang-rhi` therefore refuses, on both backends, a declared input of the vertex entry point without a stream at its location, even one that the shader does not read. It also refuses an input of a type that no vertex format feeds, a stream whose numeric kind differs from that of its input, and a stream whose semantic differs from that of its input.
- That rule is stricter than the backend `wgpu`, where an attribute that the shader does not use needs no buffer (Section 3.9). By the owner's decision 7 of Section 4.6, the backend `rhi` supplies the stream itself (Section 7.7).
- A vertex stream of stride 0 gives every vertex or instance the one attribute at the start of its buffer, and `slang-rhi` accepts it on both graphics APIs (RHI-26 of `docs/design/slang-rhi.md`). Its bound check passes for a buffer of one attribute at any count, and nothing in `slang-rhi` divides by the stride. 16 bytes hold one attribute of every vertex format, the largest being four 32-bit numbers. A stream that steps per instance with the step rate 0 would need a Vulkan extension, so a stride of 0 with a step per vertex is the portable form.
- Slang's metadata reports every declared vertex input as used for the targets of the HLSL family, DXIL included, because an unused parameter of an entry point stays a parameter of the function there, while the legalization of SPIR-V removes it (`source/slang/slang-ir-metadata.cpp`, about lines 204 to 236 and 305 to 311, read). A probe of a review on 2026-11-19, with six inputs of which the shader read three, reported those three as used on SPIR-V and all six on HLSL. The metadata of the device's target therefore tells the used vertex inputs apart on Vulkan only.

These facts concern the bindings on DXIL:

- On a DXIL target, every resource binding reports the descriptor table set 0 and the binding 0, and its position is in its register class, space, and index, as the facts on layouts above state for the register class. A merge of the bindings of two stages keyed by set and binding therefore took any two resources of one pipeline for one binding, and CI run 44464198896 on WARP refused the `gpu` test of a texture that both stages sample with `UnsupportedParameter` and the text "... at set 0, binding 0 with different layouts". Compute was never affected, because a kernel writes each binding by its path (Section 9.6).

These facts concern rendering through the backend `rhi`, all observed on 2026-11-19:

- A review ran about 75 scenarios on the backend `wgpu` and on the backend `rhi` on Vulkan, on the NVIDIA RTX 4070 and on lavapipe: every vertex format, several buffers, instancing, draws with indices, uniforms and blocks that both stages share, resources among the parameters of an entry point, 24 combinations of sampler settings on each colour format, blends, culling, depth, every target format at 5 by 3 and 1 by 1, the read-back, new textures as targets that a draw loads, and compute kernels that sample a texture. The pixels were identical on both backends, and so were the error kinds for bad input. The Khronos validation layer reported no error, also with synchronization validation.
- The one difference in behaviour that the review found: naga rejects a vertex entry point that has the instance index among its inputs, and the backend `rhi` draws it (Section 6.5).
- One buffer bound to two read-write parameters of one draw is written through both on Vulkan, on the NVIDIA RTX 4070 and on lavapipe, with no error of synchronization validation, and on D3D12 on WARP in CI run 44474920321. This confirmed the former assumption SOA-12 for rendering (Section 14).
- In CI run 44474920321, every render, texture, and sample test of `slango` on the backend `rhi` passed on WARP, apart from the skips of Section 13.7, with the walk of the session of the load and exact pixels, and so did the scenes of both windowed examples, which drew byte for byte the same images on both backends on the NVIDIA RTX 4070. This confirmed the former assumption SOA-10 for rendering (Section 14).

These facts concern the commands of M22, read in the source and not run. Section 3 of `docs/design/slang-rhi.md` states the others:

- The usage `INDIRECT_ARGUMENT` does not change the default state of a buffer of `slango`, because slang-rhi derives that state from the first usage that it finds, and the vertex buffer comes first (`src/resource-desc-utils.cpp:5-31`).
- On CUDA, the copy that reads the arguments of an indirect dispatch waits for the earlier work of the queue, which stalls the host inside `submit` (`src/cuda/cuda-command.cpp:701-710`).
- A `slang_rhi::CommandBuffer` keeps the buffers whose addresses it uses, and the acceleration structures that it reads, until after its submission (RHI-21 and RHI-54 of `docs/design/slang-rhi.md`).

### 3.12. Facts for Ray Tracing

These facts concern the ray tracing of M14, read on 2026-11-28 unless a run is named. Section 3 of `docs/design/slang-rhi.md` states the facts of slang-rhi on which `slang-rhi` builds, such as the three features, the build inputs, the record of an instance, the hit group, the shader table, and the dispatch of rays, and this section does not repeat them:

- Slang reflects the six ray tracing stages, `SLANG_STAGE_RAY_GENERATION` with the value 7 to `SLANG_STAGE_CALLABLE` with the value 12 (`include/slang.h:914-919` of the Slang tree), and `slang-compiler` already maps them to `Stage::RayGeneration`, `Intersection`, `AnyHit`, `ClosestHit`, `Miss`, and `Callable` (`crates/slang-compiler/src/enums.rs:236-299`).
- Slang reflects four parameter categories of ray tracing, `RAY_PAYLOAD` with the value 14, `HIT_ATTRIBUTES` 15, `CALLABLE_PAYLOAD` 16, and `SHADER_RECORD` 17 (`include/slang.h:2279-2282`).
- Slang has no reflection of hit groups, which confirms A-23 of the architecture design, and it reports no size of a ray payload or of hit attributes: the size of an entry point skips both categories (`source/slang/slang-reflection-api.cpp:2594-2604` of the Slang tree). A program therefore names its hit groups and states both sizes (Section 7.8).
- The rule set of the bindings includes the ray tracing interfaces of slang-rhi. It excludes the records of instances for their bit-fields and keeps `buildAccelerationStructure` and `getHandle` as placeholder slots, which M14 makes callable through C++ wrapper functions (Section 7.9 of `docs/design/slang-compiler-sys.md`).
- On SPIR-V with the scalar layout, the walk of a kernel with ray queries records each `RaytracingAccelerationStructure` as a binding of its own, with its path, set, binding, and the usage of the metadata, whether it is a global parameter, the field of a `ConstantBuffer`, or the field of a `ParameterBlock`. It records one that the code does not use as unused, as the `ffi` snapshot `ray_queries_scalar_spirv` of Section 13.8 shows. On DXIL with the profile `sm_6_5`, the walk of the same kernel records the same paths, kinds, and usages, and the `gpu` tests of ray queries of Section 13.8 pass on WARP with DXIL, read on 2026-11-29.
- The backend `rhi` of `slango` has no presentation to a window (Section 4.6), so example 6 is headless (Section 13.9).
- Both adapters of the development container, the NVIDIA RTX 4070 and lavapipe, offer the Vulkan extensions of acceleration structures, ray tracing pipelines, and ray queries (Section 3 of `docs/design/slang-rhi.md`).
- The CI workflow runs on the floating images `ubuntu-latest` and `windows-latest` (Section 7.1 of `docs/design/tooling.md`). `ubuntu-latest` is Ubuntu 26.04 with Mesa 26.0, since the migration of 2026-10-19 to 2026-11-19 that the GitHub changelog of 2026-09-17 announced, and the CI of slang-rhi runs its ray tracing tests on lavapipe on `ubuntu-26.04` and on the built-in WARP on `windows-2025`. The built-in WARP of the hosted Windows runner of this repository reports the raytracing tier 1.1, which gives the three features of slang-rhi (TOOL-59 in Section 7.6 of `docs/design/tooling.md`). The NuGet package `Microsoft.Direct3D.WARP` has had DXR 1.1 since version 1.0.8 of 2023-10-30, and its current version is 1.0.22 of 2026-10-27.

### 3.13. Facts for the CUDA and CPU Device Types

These facts concern the device types of M15. They come from a probe in the development container on the NVIDIA RTX 4070 Laptop GPU and its CPU, with `slango` and `slang-rhi` changed by hand for the probe, unless a fact is marked as read. Section 3.2 of `docs/design/slang-rhi.md` states the facts of slang-rhi and of Slang that `slang-rhi` builds on, such as the targets, the limits, the run-time needs, and what each device type runs, and this section does not repeat them:

- Before M15, the private module `rhi_backend` of `slango` fixed the device type of the platform, and `DeviceOptions` and `AdapterSelection` offered no other device type, so the probe changed both by hand.
- On the targets PTX, CUDA source, host-callable, and C++ source, the metadata of Slang reports every binding as unused at the set 0 and the binding 0, and the call and the dispatch of the backend `rhi` skip an unused binding (`crates/slango/src/call.rs:820`, `crates/slango/src/rhi_backend/kernel.rs:220`, read). So a kernel saw no parameter, and a buffer read back `[0, 0, 0, 0, 0]`. With every binding taken as used, 30 of the 38 tests of `gpu::call` passed on the CPU device, against 10 before. The probe did not classify the 8 that still failed.
- Against the scalar layout of SPIR-V, the walk on PTX and on host-callable gave the same layouts of structures, the same row strides of matrices, 12 and 8 bytes, the same strides of arrays, 4 bytes, and the same packed structure `Gap` of 16 bytes. These layouts differ: the constant buffer `params` takes 104 bytes on PTX and CUDA source and 100 on the CPU and SPIR-V, a parameter block takes 32 bytes, and every global uniform sits in one uniform block, such as `factor` at the offset 48 of a block of 80 bytes after slots of 16 bytes for its resources. On the CPU, a `ConstantBuffer` or `ParameterBlock` takes 8 bytes of uniform data in its parent, the size of a pointer, and a buffer takes a pointer and a count.
- On both targets, a `bool` takes 1 byte, and the marshalling of SLO-12 refused it with "places a scalar outside its 1 bytes", because it writes a `bool` as 4 bytes (Section 9.2).
- A module that holds vertex or fragment entry points beside its kernels failed to load on both targets with `internal error[E99999]: ... this target doesn't support this user-defined varying parameter`, because the load generates the code of every render entry point (Section 7.6).
- With these changes by hand, 77 of 152 `gpu` tests of `slango` passed on the CPU device, and the failures were mostly of rendering and sampling. On the CUDA device, 49 of 152 passed, and the failures were mostly of rendering and of global uniforms, which an earlier Slang could not compile for CUDA.

The code that implements SLO-58 to SLO-63 confirmed or corrected these facts on 2026-12-09 in the development container, on the NVIDIA RTX 4070 Laptop GPU and its CPU:

- A module with a vertex and a fragment entry point with user-defined varying parameters beside a kernel loads on both device types once the load generates no code for the render entry points, and its kernel runs (SLO-61). The error of a varying parameter therefore comes from code generation alone, which confirms the former assumption SOA-17.
- With SLO-61 and SLO-62, 31 of the 38 tests of `gpu::call` passed on the CPU device, run by hand with every device of the tests switched to the CPU. All 7 failures are stated differences of these device types and none is a defect: 5 tests leave a parameter that their kernel does not read unset, which SLO-61 requires to be set, 1 expects the refusal of a buffer of `u32` bound to a buffer of `bool` by the element type, which the check of the stride refuses first, because a `bool` element takes 1 byte there, and 1 expects the refusal of a dispatch that no limit of the CPU refuses. The same run on the CUDA device failed the same tests and, in addition, every test whose kernel has a global `uniform`, which an earlier Slang could not compile for CUDA and the recorded Slang can. This settles the former assumption SOA-18. The `gpu` tests of Section 13.10 pass on both device types.
- On PTX and on host-callable, Slang refuses to load a module whose kernel calls `TraceRayInline` directly, with `error[E36107]: unavailable features in entry point` at `load_module_from_source`, and on host-callable also a module whose ray generation entry point calls `TraceRay` (run). Such a load fails with `ErrorKind::Compile` before any walk.
- On PTX, a module whose kernel reaches `TraceRayInline` through an interface can load (run, with the shader of the example `path-tracer`, whose kernel calls it through the interface `ITracer`). The kernel is then a rejected kernel of SLO-60, like every kernel of a module that declares a global acceleration structure on these device types (SLO-61). Which smaller form of such a call Slang accepts is not determined.
- On a CUDA device, a structure of a buffer can have another layout than the scalar layout of SPIR-V. The structure `struct Ray { float3 origin; uint missIndex; float3 direction; int2 tag; }` has 40 bytes there and 36 in the scalar layout, and a buffer of the struct that `slango-macros` generates for it fails to bind with `ErrorKind::InvalidArgument` (run). A structure of a `float4` and a `uint2` has 32 bytes there and 24 in the scalar layout (run). CUDA aligns a vector of two 32-bit components to 8 bytes, one of four to 16, and one of three only to 4 (`vector_types.h` of the CUDA toolkit, read), and the size of a structure is a multiple of its largest alignment. This rule explains both sizes. No run compared such a structure on the CPU device.
- The walk of a `bool` with uniform data on PTX and on host-callable gives a scalar of 1 byte, in a constant buffer, among the global uniforms, and among the `uniform` parameters of the entry point, for a scalar, a `bool2`, and a `bool3`. On SPIR-V with the scalar layout, it gives 4 bytes. A `bool` vertex attribute has no uniform data, so the walk does not measure it (SLO-62).
- slang-rhi reports a CUDA device with 65535 thread groups of a dispatch along y and z, and the check of SLO-40 refuses 70000 there. A CPU device reports 4294967295 along each axis (RKB-17 of `docs/design/slang-rhi.md`), and a dispatch of 70000 thread groups along y ran on it.

### 3.14. Facts for Functions, Tensors, and Gradients

These facts concern M16. They come from probes in the development container with Slang 2026.23.1, on the backend `wgpu` and on the backend `rhi` with Vulkan, CUDA, and the CPU, on the NVIDIA RTX 4070 Laptop GPU and on lavapipe. The backend `rhi` used the slang-rhi of the same Slang tree.

No probe ran on D3D12 or on macOS. The `gpu` tests confirm that generated kernels, each linked from two modules, run on WARP on the backend `rhi` with D3D12, and on the backend `wgpu` on WARP and on hosted Metal. The tests of gradients of Section 13.11 confirm two more facts there:

- Generated kernels run on D3D12 with groupshared memory and with `InterlockedCompareExchange` on a structured buffer of `uint`.
- On the backend `wgpu`, naga accepts the SPIR-V of the GLSL route on WARP and on hosted Metal.

Slang and the generated module:

- A module loaded with `load_module_from_source` can import another one that the session already holds, by the name of that module in quotation marks, also when the name holds a hyphen, a space, or parentheses. The linked program compiles to SPIR-V, PTX, and host-callable code.
- `import` reaches each function of a file that has no `module` declaration and no access modifier. In another file, a function that is not `public` gives `error[E30600]: declaration not accessible`.
- `import` does not reach a function of a module that the imported module imports itself, which gives `error[E30015]`. It reaches what the imported file includes with `__include`.
- The import works beside entry points in the user's module, and with functions in a namespace and static methods. A function that reads global parameters of its module works, and the walk reports them under their own names. A global of the user's module with the name of a generated one gives `ambiguous reference`.
- A method that is not static fails to compile in a generated kernel, although reflection finds it.
- The name of the imported module is taken literally: a backslash needs no escape, and an escaped one names another module. A backslash at the end is the exception, because Slang reads `\"` as an escaped quote when it looks for the end of the string, so no import can write such a name.
- A session returns the loaded module for the same name and source. The same name with another source gives `error[E38202]`, and another name with the same path fails an assertion of Slang.
- Reflection gives the name, the types, the modifiers `in`, `out`, `inout`, and `no_diff`, and the modifier `Differentiable` of a function. It reports `inout` as the modifier `InOut`, and `in out`, which means the same, as the two modifiers `In` and `Out`.
- Reflection does not show `__ref` and `__constref`, a default value, a `no_diff` on the return value, the access, or that a function has a forward derivative only. A generic function must be specialized before its parameter types are known.
- The functions of Slang's core module, such as `step`, `lerp`, and `sign`, count as overloads of a user's function of the same name, and a generated kernel calls the user's function. The declarations of reflection show which module declares each candidate (Section 3.9 of `docs/design/slang-compiler.md`).
- The declaration directly around a function has the kind `Module` or `Namespace` for a free function and `Struct` for a member of a structure. It has the kind `Unsupported` for a member of an `extension`, an `interface`, or a class, and for a free function directly in an included file.
- A lookup finds a member of a type only through the name of the type, such as `Shape::area`, and a free function directly in an included file by one identifier, so the name tells the cases of `Unsupported` apart. Tests confirm this for structures, nested structures, interfaces, and extensions of a structure and of an enumeration, in the module, in a namespace, and in an included file. Classes were only probed.
- A declaration without a body and the definition of the same function are two candidates.
- Reflection gives an array parameter without a length, such as `float x[]`, the length 0.
- A function marked only `[numthreads]` is among the entry points of its module.
- The global parameters of a program include those of the modules that it imports, and a `cbuffer` appears under its own name.
- Every layout of the shape and stride data in uniform memory works, except an array of scalars on Metal (NKB-3).
- The GLSL route works with the slang-glslang of the Vulkan SDK and in a build with the feature `vendored`, where Slang reaches it through the loader of `slang-glslang-sys`.

Gradients:

- `bwd_diff` gives exact values for scalars, vectors, matrices, arrays, structures, `out` and `inout` parameters, and `no_diff` parameters on every tested backend, apart from the loops of NKB-2. No API of Slang returns a derivative, which confirms A-24 of the architecture design.
- Slang infers the number of iterations of a `for` with constant bounds that steps by a constant with `++`, `--`, `+=`, or `-=`. Any other loop, such as a `while` or a `for` up to a parameter, needs `[MaxIters(n)]` or `[ForceUnroll]`, and without either, Slang refuses the differentiable function when its module loads, with E30510. A loop that runs longer than `n` gives a wrong derivative without a message.
- A `while` loop that a `return` or a `break` leaves early gives a wrong backward derivative when a value used after the loop differs between the early and the normal exit (KB-9 of `docs/design/slang-compiler.md`). A `for` loop with the same `return` or `break` was right in every variant tested. A `while` loop that ends through a flag was right as well, but a condition with `&&` can crash the compiler (KB-18 of that design).
- An atomic addition of `float` needs `SHADER_FLOAT32_ATOMIC` on wgpu and fails on the CPU. A compare-exchange loop on `uint`, with a plain addition for the target `cpp`, gave exact sums on every backend and device type of the probes, and so did two passes. The probes ran on Linux only. On the backend `wgpu`, the form of the loop decides whether it loads on D3D12 and on Metal (NKB-4). NKB-5 is a possible loss of an addition on Metal, read in the source of naga and not observed.
- Slang refuses groupshared memory on host-callable code with `error[E36107]`.
- On wgpu, a binding of a storage buffer above the limit of the device, 128 MiB by default, fails the validation of the dispatch, so `slango` checks the size first (Section 9.3). The adapter of lavapipe offers no more than 128 MiB, and without a larger `max_buffer_size`, the creation of a buffer stops at 256 MiB.

Costs, once a session holds the user's module:

- The load and link of one more generated kernel takes 2 to 6 ms.
- Its SPIR-V takes 5 to 9 ms for a primal kernel and 25 to 29 ms for a derivative.
- PTX and host-callable code take 60 to 320 ms.
- A kernel for a parameter that is an array of 512 `float` elements, which it reads and adds in loops, takes 0.7 to 3.2 s for the primal and 1.8 to 5.2 s for the derivative.

The accumulation of the gradient of one scalar that 1,048,576 elements of a call read, with an exact sum in every case, takes these times:

| Accumulation | wgpu | Vulkan | CUDA |
| --- | --- | --- | --- |
| The compare-exchange loop alone | 3.3 s | 6.2 s | 9.6 s |
| A merge within each group of 64 threads, then the loop | 9 ms | 12 ms | 123 ms |

For a `float3` that as many elements read, the loop takes 5.2 s on wgpu, 4.7 s on Vulkan, and 9.2 s on CUDA, and the merge 9 ms, 12 ms, and 110 ms.

The default limit of wgpu for the storage of a workgroup is 16384 bytes. Near it, for an array of 60 `float` values that 17,476 elements read, the two take these times. The columns for wgpu, Vulkan, and CUDA are from the NVIDIA adapter:

| Accumulation | wgpu | Vulkan | CUDA | lavapipe |
| --- | --- | --- | --- | --- |
| The compare-exchange loop alone | 48 ms | 65 ms | 150 ms | 136 ms |
| The merge, then the loop | 9 ms | 5 ms | 265 ms | 177 ms |

The times of the merge above come from an earlier form of it, which scanned the positions of the group once for each value of an element. They show only why a merge comes before the loop, and they are not the times of the present kernel.

A later benchmark compared that form with the present one, which scans the positions once for each element (Section 9.13). It used the NVIDIA adapter, 1,048,576 elements for `float3`, and 17,476 for `float[60]`. Each cell gives the time of one `backward` with one scan for each value, and then with one scan for each element:

| Gradient | wgpu | Vulkan | CUDA |
| --- | --- | --- | --- |
| `float3`, not stretched | 0.555 ms, 0.248 ms | 0.330 ms, 0.252 ms | 0.363 ms, 0.267 ms |
| `float[60]`, not stretched | 0.516 ms, 0.262 ms | 0.390 ms, 0.168 ms | 0.161 ms, 0.099 ms |
| `float[60]`, one that every element reads | 0.477 ms, 0.940 ms | 0.344 ms, 0.248 ms | 0.127 ms, 0.093 ms |

Each time is the minimum of 5 rounds on a loaded machine. The benchmark did not measure the plain loop again, so its times do not compare with those of the earlier tables.

SlangPy 0.43.1 was read in its source and not run [SLANGPY-SRC] (read):

- It generates one kernel as text for each signature, which holds the types, ranks, and usages of the arguments, the name, the options, and the mapping, and no size or value.
- It aligns the leading dimensions of the arguments at the end, stretches a size of 1, adds missing dimensions unless `strict_broadcasting` is set, and takes another alignment from `map()`. Its main branch rejects a mismatch of the trailing dimensions.
- Its `Tensor` is one storage buffer with a type, a shape, strides, and an offset, has views and no arithmetic on the host, and takes its gradients from `with_grads`.
- `bwds` runs the backward derivative only, with no tape. Gradients accumulate, and the caller clears them.
- It accumulates with float atomics only, which gives wrong results without an error on a device that lacks them [SLANGPY-222].

This confirms A-9 of the architecture design for generated kernels, their cache, broadcasting, tensors, and gradients.

### 3.15. Facts for Training, Cooperative Vectors, and `slang.neural`

These facts concern M17. They come from probes in the development container with Slang 2026.23.1 on the adapters and device types of Section 3.14. A fact marked "(run)" was executed, and one marked "(read)" was only read in a source.

No probe ran on D3D12, on Windows, or on macOS, apart from compiles with DXC on Linux. One item below states what CI observed on WARP and on hosted Metal. Section 3.3 of `docs/design/slang-rhi.md` states the facts about slang-rhi, Vulkan, and CUDA that this section builds on.

Adam and layers, with a network of the sizes 1, 16, 16, and 1, the activation `tanh`, 321 parameters, a batch of 256 points of sin(3x), and the rate 0.01:

- For one seed of the initial parameters, the mean squared error fell from 0.392 to about 1.6e-4 after 200 steps and to between 5e-5 and 7e-5 after 500, on the backend `wgpu` and on the backend `rhi` with Vulkan on the NVIDIA adapter and on lavapipe, on CUDA, and on the CPU (run). The shaders of Section 13.12 with the kernel of Section 9.14 ended between 1.7e-5 and 6.7e-5 after 500 steps on the same backends and devices (run).
- The final loss is noisy, because Adam at the rate 0.01 has spikes and the order of the additions varies from run to run. Over more than 300 runs of the mode `plain` and 300 of the mode `cooperative` of Section 13.12, none ended above 0.001, and one seed ended as high as 9.54e-4 (run).
- Against a reference in `f64`, the kernel of Section 9.14 differed by at most 5.1e-8 after 1 step and 2.8e-7 after 20 (run). With an `epsilon` of 1e-40, which is subnormal, it gave NaN on the NVIDIA adapter, which flushes the value to 0 (run).
- The gradient differed by at most 9e-6 from central differences at six of the parameters (run).
- A layer whose derivative is written by hand with `[BackwardDerivative]`, which reads its weights from a global buffer and adds its gradients to a global `RWStructuredBuffer<uint>`, works on every backend and device type of the probes, and naga accepts its direct SPIR-V on Vulkan (run). The loop of the probes carried `seen` into its next round, which fails on the backend `wgpu` on D3D12 and on Metal (NKB-4). The shader of Section 13.12 reads the old value again instead.
- The program of Section 13.12, with that loop, lowered the mean loss from about 0.809 at the first step to between 1.5323e-5 and 1.5324e-5, the lowest of the last 10 of 500 steps, on both backends on the NVIDIA adapter and on lavapipe (run).
- naga writes HLSL and MSL for the kernel of Adam and for the kernel of Section 13.12 with that loop, and DXC compiles the HLSL (run). That code compiles also where NKB-6 makes its values wrong.
- In CI on WARP, a first form of the example, whose `linear` summed in a scalar, printed the first loss 7.1714854e-1 on the backend `wgpu` instead of 8.0919755e-1, because of NKB-6 (run). A model on the CPU that shifts the index of each inner sum by one gives 0.71714882. The same shader, taken through the HLSL of naga and DXC to SPIR-V, gives the same wrong loss on the NVIDIA adapter. On the backend `rhi`, the example was right on WARP in the same CI run. The form of Section 13.12, which sums in an array element, was then right on WARP on both backends and on hosted Metal, where the loss fell from 8.0919755e-1 to 1.5323514e-5 (run). The tests of `Adam` and of `Call::gradient` passed on WARP and on hosted Metal as well (run).
- The start of the parameters decides whether 500 steps are enough. A plain Rust program without Slang trained the network from 100 seeds for each of four starts (run). With weights and biases uniform within `1 / sqrt(inputs)` of 0, the median of the lowest loss of the last 10 steps was 2.6e-5 and the maximum 1.14e-4. With three variants of the Glorot initialization, 12 to 18 of the 100 seeds ended above 0.001.
- A derivative that Slang generates for one structure of all parameters gives the same loss. naga rejects its direct SPIR-V (NKB-2), so on wgpu it runs on the GLSL route only (run).

The next table compares the two forms (run). The machine carried other work, with a load average of 19 to 55, so the times are rough upper bounds. A step was three submissions: the gradient, a copy of the gradient, and Adam.

| Backend and adapter | Load, generated derivative | Load, layers by hand | Step, generated derivative | Step, layers by hand |
| --- | --- | --- | --- | --- |
| `rhi`, Vulkan, NVIDIA | 7.9 to 16 s | 0.5 to 2.3 s | 3.0 to 6.1 ms | 1.8 to 2.0 ms |
| `rhi`, Vulkan, lavapipe | 3.6 to 17 s | 0.6 to 2.2 s | 2.0 to 6.4 ms | 1.8 to 5.7 ms |
| `rhi`, CUDA | 5.9 s | 0.25 s | 1.5 ms | 2.1 ms |
| `rhi`, CPU | 9.5 s | 0.8 s | 25 ms | 0.57 ms |
| `wgpu`, GLSL route, NVIDIA | 7.6 to 30 s | 0.8 to 2.1 s | 5.3 to 11 ms | 2.4 to 7.1 ms |
| `wgpu`, GLSL route, lavapipe | 3.1 to 15 s | 0.9 to 2.5 s | 3.0 to 15 ms | 8.4 to 11 ms |
| `wgpu`, direct route, NVIDIA | Rejected | 1.6 to 1.9 s | Rejected | 3.6 to 6.3 ms |
| `wgpu`, direct route, lavapipe | Not run | 2.4 to 3.0 s | Not run | 3.1 to 14 ms |

The Adam kernel alone took 0.02 to 0.67 ms on the backend `rhi` and 0.3 to 4.5 ms on the backend `wgpu` under the same load (run).

Cooperative vectors in Slang:

- A kernel with `CoopVec` does not compile for WGSL, with `error[E36107]` (run). Its SPIR-V needs an extension of Vulkan that wgpu 30 does not enable (read), so the backend `wgpu` cannot run one. This confirms A-22 of the architecture design for cooperative vectors.
- `bwd_diff` refuses `coopVecMatMul` and the conversion `CoopVec<T, N>(x)` with `error[E41022]`, while reads and writes of single elements differentiate (run). A cooperative layer therefore needs a derivative written by hand.
- Such a layer with `half` matrices in the layout `TrainingOptimal`, whose derivative calls `coopVecOuterProductAccumulate` and `coopVecReduceSumAccumulate`, ran on Vulkan on the NVIDIA adapter (run). Against the same layer in `float`, its largest errors were these, with the largest value of each quantity in parentheses: for one thread 1.2e-4 (0.30) for the weights and 2.4e-4 (0.60) for the bias, and for 64 threads 0.029 (9.6) and 0.027 (36). The loss and the gradient of the input differed by at most 2.1e-4.
- For SPIR-V, the metadata of a kernel reports the combination of each product and each transposed product with the types that the list of the device names. An accumulation reports no combination and sets the flag of training in `cooperative_vector_types` (run).
- For DXIL and for host-callable code, Slang refuses a product of a matrix with a cooperative vector in its front end, with `error[E36107]`. A module with an entry point of any stage that holds or calls such a product fails its load, also when the product is in an imported module. A plain function with a product compiles on its own, and a kernel that calls it fails (run).
- For PTX, a compute kernel with a product whose matrix is in a `StructuredBuffer` or an `RWStructuredBuffer` fails in code generation (KB-14 of `docs/design/slang-compiler.md`, run). A render stage with a product over a `StructuredBuffer` does not fail the load (run).
- For DXIL, PTX, and host-callable code, Slang turns a `CoopVec` that meets no matrix into plain code (run).
- The metadata lists types and combinations only when the target of the session names the capability of cooperative vectors, which is the case only on a device that has them (run). The SPIR-V of a kernel that uses them declares their type with the instruction `OpTypeCooperativeVectorNV` in every session.
- A kernel that holds a `CoopVec` without a product has no matrix parameter, and its metadata lists a type and no combination where it lists the types at all. Without a check, it failed the whole load on lavapipe (run).
- The host conversion of a zero matrix to `TrainingOptimal` gives zero bytes only, and a matrix that holds them is a valid start for an accumulation, also when they are uploaded again before each dispatch (run).
- The training flow of Section 8.6 trains the network of Section 13.12. Over 120 seeds with 500 steps each, the median of the final loss was 2.4e-5 and the maximum 1.65e-4 in the mode `plain`, and 2.8e-5 and 3.7e-4 in the mode `cooperative` (run). No loss scale is needed: the flow trained with every tested scale from 1/256 to 1024 (run).

Pointer parameters:

- Reflection reports a pointer among plain values with the kind `Pointer`, the size 8, and no scalar type, on SPIR-V, PTX, and host-callable code (run). The walk therefore needs a case of its own for it.
- On DXIL, reflection gives a pointer the size 0, no parameter category, and no place in a block (run). Its kind is still `Pointer`, so a walk finds a declared pointer without the code of the entry point.
- For D3D12, Slang writes a pointer as `Ptr<...>` into the HLSL, and DXC refuses it with "unknown type name 'Ptr'" (run with DXC on Linux).
- A program can drop its handle of a buffer right after the submission, as long as the call kept one (run). The run covered Vulkan, CUDA, and the CPU, with 0 of 60 wrong values on each.

The module `slang.neural`:

- The Slang tree holds it in 21 files under `source/standard-modules/neural/`, 293 KB as one text, under the licence `Apache-2.0 WITH LLVM-exception`. It holds layers, activations, and encoders and no optimizer. It carries `[ExperimentalModule]`, and its header says "DO NOT USE IN PRODUCTION" (read). This confirms A-26 of the architecture design.
- Without the experimental option of the session, an import fails with `error[E00104]`. With the option and without the module's files, it fails with `error[E00001]` (run).
- The files in the order of the `__include` lines of `neural.slang`, joined without those lines and without their `implementing` lines, load as one text through `load_module_from_source` under the name `slang/neural`, and `import slang.neural;` then finds them. The name `slang.neural` does not work (run).
- Most `__include` lines quote the name of the file, but line 3 of `activations.slang` is `__include iactivation;` (run).
- The joined text has 7366 lines. Its load took 0.7 to 7 s under the load above. A precompiled module takes about 0.2 s and is 5.5 MB (run).
- Its layers read their parameters through an address type. `PointerAddress`, a device address, gave the right values and gradients on Vulkan on both adapters and on CUDA, and the right values on the CPU, where the backward pass does not compile (KB-11 of `docs/design/slang-compiler.md`) (run).
- On Linux, a session of slang-rhi with the experimental option takes the joined text first and the module of the program second, as SLO-86 orders them. A network of two layers then gives the output of the same network on the host on Vulkan, CUDA, and the CPU. On Vulkan and CUDA, its gradients agree with central differences (run). On x86_64 Windows, the same order and the forward pass work on the CPU device (run). The join of SLO-85 ends every line with a line feed, so the line endings of the clone do not change the joined text (read).
- On wgpu, the layers cannot run. The walk refuses a pointer parameter, naga rejects the descriptor handle of `BindlessAddress`, and the address interface is `sealed`, so a program cannot add an address type. The activations on `InlineVector` work there (run).
- The module uses no cooperative vector (read).

SlangPy, read at the commit `1b8d1825` with its samples at the commit `61837588` [SLANGPY-SRC] (read), has no neural module and no optimizer in its package. A sample holds an `AdamOptimizer` with the options `learning_rate`, `beta1`, `beta2`, and `epsilon`, whose step clears the gradients. For `half` parameters, the sample keeps copies in `float` and optimizes those.

### 3.16. Facts for Linking

The runs of this section used Slang 2026.23.1 through `slang-compiler`, with SPIR-V as the target, on x86_64 Linux. They generated code and ran none of it on a device.

Loading into one session:

- A module imports an earlier one of the session by name, also when neither is a file (run). Section 3.14 states what a session does with a second module of one name or one path.
- After a load that failed with a syntax or a semantic error, the corrected text loads under the same name (run).
- After a load that failed on an import of a module that does not exist, KB-22 of `docs/design/slang-compiler.md` states what a second load of the failed text does. When the corrected text comes first instead, it loads, and the failed text is then refused with `ErrorKind::InvalidArgument` (run through `slango`).
- After a load that failed on an error in an imported file, the corrected imported file does not load, and neither does the importing file, under its own name or another one (run through `slango`).
- Linked programs keep working and give the same code after later loads, also after failed ones (run).
- In one run, a global session took 412 ms, a session with its first load 21 ms, the load of a small user module 1.3 to 14 ms, a link less than 0.1 ms, and the code of one entry point 3 to 9 ms.

Link-time types and constants:

- `extern struct Material : IMaterial = DefaultMaterial;` takes the default when no composed module exports `Material`, and the exported type otherwise, for any order of the modules (run). `extern static const int COUNT = 3;` works the same way (run). The name and the interface must be the same in the `extern` and the `export` declaration (`docs/user-guide/10-link-time-specialization.md:167-168` of the Slang tree, read).
- Without a default and an export, composing, linking, and the layout succeed, and code generation fails with `error[E45001]` (run).
- The layout of the linked program follows the exported type and constant (run). An array whose length is a link-time constant has the right size there, but reflection reports no element count (run).
- When two composed modules export one symbol, the later one in the composition wins, without a message (run).

Generic entry points and type names:

- A generic entry point without type arguments passes linking and the layout, and code generation fails with the internal error E99997, which names no cause that a user can act on (run).
- `specialize` with no arguments succeeds and changes nothing, so a missing argument shows only at code generation (run). A type that does not implement the interface gives `error[E38029]` (run).
- `find_type_by_name` finds a type only through a layout that includes the module that declares it. It finds a type in a namespace, such as `user::Metal`, and gives nothing for a name that two composed modules declare (run).
- Two specializations of one entry point keep its name, so SPIR-V then holds two entry points of one name (run). Section 3.2 of `docs/design/slang-compiler.md` states what renaming one changes.
- slang-rhi names an entry point by its name override and creates a Vulkan pipeline with the fixed name `main` (`external/slang-rhi/src/shader.cpp:161` and `external/slang-rhi/src/vulkan/vk-shader-program.cpp:167` of the Slang tree, read).
- A specialization with a type of an imported module that is not composed can fail or abort the process (KB-21 of `docs/design/slang-compiler.md`).

Type conformances:

- `createDynamicObject` without a conformance to its interface fails at code generation with `error[E50100]`, also when a module with a conforming type is composed (run).
- `type_conformance` with a type that does not implement the interface fails without diagnostics (run).
- Two conformances with one identifier pass linking and fail at code generation with `error[E50105]` (run).
- For an identifier that no conformance has, the generated code selects the type with the largest identifier, without an error (`source/slang/ir-passes/slang-ir-lower-dynamic-dispatch-insts.cpp:1025` of the Slang tree, read).
- A type larger than the `[anyValueSize]` of its interface fails at code generation with `error[E41019]` (run).

## 4. Crate Structure and Dependencies

### 4.1. Package and Dependencies

SLO-1. `slango` MUST depend on `slang-compiler` and on `bitflags`, which gives the set of flags `InstanceFlags` of an instance of a top-level acceleration structure (TYPE-8 of the coding standard, Section 5.6), and, as optional dependencies that only the feature `wgpu` enables (SLO-28), on wgpu of major version 30 with the feature `spirv` and on `pollster`, which blocks on wgpu's futures. As an optional dependency that only the feature `rhi` enables, it MUST depend on `slang-rhi` (SLO-33), and as one that only the feature `neural` enables, on `slang-src` (SLO-85). It MUST depend on no other crate. The list stays short because every dependency runs on every user's machine (DEP-2).

`slango` needs `pollster`, because wgpu 30 offers no blocking form of `Instance::request_adapter`, `Instance::enumerate_adapters`, or `Adapter::request_device`, so `slango` waits on them with `pollster::block_on`. Version 30 is the newest wgpu that the current Slint release supports (ARCH-19, Section 3.7).

The version is checked again at each Slint release. Only the module `slango::wgpu_30`, which is exempt from semantic versioning, names a wgpu type, so an upgrade of wgpu is not a breaking release of `slango` (SLO-31).

SLO-27. `slango` MUST have exactly eight Cargo features beside `default`, `wgpu` of SLO-28, `unstable-wgpu-30` of SLO-31, `rhi` of SLO-33, `cuda`, `optix`, and `cpu` of SLO-58, `neural` of SLO-85, and `vendored = ["slang-compiler/vendored"]`, every one but `wgpu` off by default, and MUST NOT read `vendored` in its own code. The feature `vendored` only forwards the choice of the vendored route to `slang-compiler`, so that a user who depends on `slango` alone can link a statically built Slang (Section 19.1 of the architecture design, SLC-33 of `docs/design/slang-compiler.md`). No `gpu` test of `slango` runs on the vendored route. The forward is checked through the commands of `test-vendored` and `check-vendored` for `slango-macros` and `slang-slint`, which both reach `slang-compiler` through `slango` (TOOL-7 of `docs/design/tooling.md`).

SLO-2. `slango` MUST contain no unsafe code, and the backend `wgpu` MUST load every shader through the validated path only.

The validated path runs every kernel that M3 needs and every render shader that M4 needs without unsafe code (Sections 3.2 and 3.9), so passthrough would add unsafe code for no need. This answers Q-19 of the architecture design for `slango` through M4.

The backend `rhi` calls only the safe API of `slang-rhi`, and Section 11 of `docs/design/slang-rhi.md` adds to that crate what the backend needs. So M10 keeps `slango` free of unsafe code, and the unsafe code of the backend stays in `slang-rhi`, whose design document records its reason (RHI-2 of that design).

### 4.2. Licences and Duplicate Versions

wgpu's dependency tree brings crates under the licences `MIT`, `Unicode-3.0`, and `Zlib`, and duplicate versions of `foldhash`, `hashbrown`, and `syn`. The licence allow-list of `deny.toml` holds the three licences, and its `[bans]` table holds a `skip` entry with a reason for each duplicate version, as TOOL-24 and TOOL-26 require.

`slango` is under `MIT OR Apache-2.0`, which it inherits from the workspace (ARCH-36 of the architecture design). None of these crates is under the GPL, as TOOL-34 of `docs/design/tooling.md` requires of the dependencies of `slango`. Section 8 of `docs/design/tooling.md` records which crates need each licence, the evidence for it, and the reason for each skip.

### 4.3. The Backend Feature

SLO-28. The manifest of `slango` MUST declare `default = ["wgpu"]` and `wgpu = ["dep:wgpu", "dep:pollster"]`, with `wgpu` and `pollster` as optional dependencies. The crate root MUST put every module declaration and every re-export, including the hidden module `__private`, behind the condition that exactly one backend feature is on, `#[cfg(any(all(feature = "wgpu", not(feature = "rhi")), all(feature = "rhi", not(feature = "wgpu"))))]`, the private backend module of wgpu behind `#[cfg(all(feature = "wgpu", not(feature = "rhi")))]` (SLO-34), and the public module `wgpu_30` behind `#[cfg(all(feature = "unstable-wgpu-30", not(feature = "rhi")))]` (SLO-31). Otherwise a program that enables only the backend `rhi` still builds wgpu, and a user cannot leave it out without a breaking release.

The feature gates the whole crate and not only the module `slango::wgpu_30`, because every type that runs on a GPU holds the objects of its backend (Section 3.10). The items of `slango::wgpu_30` are the only public items that name a wgpu type, and SLO-4 keeps it so.

SLO-29. When the features `wgpu` and `rhi` are both off or both on, the crate root of `slango` MUST stop the compilation with one `compile_error!` and exactly this message: "slango needs exactly one backend: keep its default Cargo feature `wgpu`, or turn the default features off and enable its Cargo feature `rhi`, but not both". With SLO-28, it is then the only error of the build of `slango` (Section 3.10). Otherwise a build with `default-features = false` fails with hundreds of unresolved names, and a build with both features fails with conflicting definitions, neither of which says what to change. The second exception of DEP-1 of the coding standard permits this one stop.

The two features are mutually exclusive by the owner's decision 5 of Section 4.6. With both on, Cargo still builds wgpu and, through `rhi`, Slang and slang-rhi from source before it reaches the error, because the features enable those dependencies. The design accepts that cost of a build that cannot succeed.

This is a choice of the design. The other option, a crate that compiles without a backend to its errors, options, and loading, was rejected for two reasons:

- It would need a `cfg` in each module that holds a wgpu object, which is most of the crate (Section 3.10).
- The part that remains could create no device, so it could run nothing.

A compile error states what is missing instead.

`cargo check -p slango --no-default-features` therefore fails with that one error. With Rust 1.100.0, Cargo also warns that `slang-compiler` is unused (Section 3.10). The design accepts that warning, because the build fails with the error anyway, and keeps `slang-compiler` a required dependency.

The crate root imports the private module `rhi_backend` as `backend` under `#[cfg(all(feature = "rhi", not(feature = "wgpu")))]`, beside `wgpu_backend` under the condition of the feature `wgpu`.

The section "Drawing into a window" of the crate-level documentation exists only in the build with `unstable-wgpu-30`, through `cfg_attr` on its `doc` attribute, because its intra-doc links name `slango::wgpu_30`, which every other build lacks. The documentation of other items names `slango::wgpu_30` in code spans and not in links, for the same reason.

`check-features` checks every combination of the features of each package (Section 3.10), so the recipe leaves out the one combination of `slango` without `wgpu`, the one with no features, and checks every combination that contains `wgpu`. It also leaves out `rhi`, which builds Slang and slang-rhi from source and cannot be combined with `wgpu`, and the recipes of the backend `rhi` check the build with `rhi` alone instead (Section 4.7). TOOL-48 of `docs/design/tooling.md` specifies the recipe.

SLO-30. Every member of the workspace that depends on `slango` MUST name the backend feature of `slango` that it builds with, and MUST NOT rely on the default feature alone. Otherwise a later change that turns the default features off, in the entry of `[workspace.dependencies]` or elsewhere, removes the backend from that member without an error at the place of the change. The members write these entries:

| Member | Entry |
| --- | --- |
| `slang-slint` | `slango = { workspace = true, features = ["unstable-wgpu-30"] }`, which implies `wgpu` |
| `slango-codegen` | The entry of SLM-2 of `docs/design/slango-macros.md`, with `features = ["wgpu"]` added |
| `slango-macros`, as a development dependency | `slango = { workspace = true, features = ["wgpu"] }` |
| The examples package | `slango = { workspace = true, default-features = false }`, with its own features `wgpu = ["slango/unstable-wgpu-30", ...]`, the default, and `rhi = ["slango/rhi"]` (Section 13.7) |

The entry of `slango` in `[workspace.dependencies]` keeps the default features. `slang-slint` needs wgpu for good, because it passes wgpu objects between `slango` and Slint, so it cannot be built with the backend `rhi` (owner decision 5 of Section 4.6). The windowed programs of the examples need wgpu for the same reason, and Section 13.7 states how the examples package builds with `rhi` without them.

`slango-codegen` needs a backend only so that its copy of `slango` compiles, because `precompile_file` creates no device. That copy is a host dependency of the macro, so its feature does not reach the `slango` of the user's program (Section 4.3 of `docs/design/slango-macros.md`).

The `# Features` section of the crate-level documentation of `slango` names every feature, as Section 7.8 of the writing guide requires and `check-feature-docs` checks. It describes `wgpu` with these points:

- It is on by default.
- It runs the kernels and draws of every device on wgpu.
- The crate needs exactly one backend, so a build with neither `wgpu` nor `rhi`, or with both, stops with the error of SLO-29.

It describes `unstable-wgpu-30` with the points of SLO-31 (Section 6) and `rhi` with those of Section 4.7.

The module `slango::wgpu_30` says in its documentation that it is available only with the feature `unstable-wgpu-30`. `IndirectPromise` and the indirect methods say in the same way that they need the feature `rhi` (SLO-120). Every other public item exists in both builds, so the other items do not repeat such a sentence. This is a choice of the design. Where an item behaves differently on the two backends, such as `AdapterSelection::Software`, its documentation states the behaviour of each backend.

A program that writes `default-features = false, features = ["rhi"]` builds neither wgpu nor `pollster`, because only the feature `wgpu` enables them.

### 4.4. Semantic Versioning of the Features

These changes break users of a release:

- Putting an existing item behind a new default feature removes the item from a dependent that already builds `slango` with `default-features = false`.
- Adding `#[non_exhaustive]` to an existing type breaks every struct literal of it and every `match` on it without a wildcard arm. Every type that needs it has it (Section 5.5).

These changes do not:

- A new field or variant of a non-exhaustive type of Section 5.5.
- A relaxed compile error of SLO-29.
- A change or the removal of `slango::wgpu_30` and its feature, which SLO-31 exempts from semantic versioning.

### 4.5. What the Features Leave Out

`slango` has no backend trait, no enumeration of backends, and no field of `DeviceOptions` that chooses a backend (SIMP-2). No item inside a shared module carries a `cfg` of a backend (Section 6.1).

`from_device_and_queue` and `texture_from_view` take wgpu objects, so both stay specific to wgpu, and a device that `from_device_and_queue` returns is always backed by wgpu.

### 4.6. Owner Decisions for M10

The owner decided on 2026-11-18:

1. Every public type of `slango` that holds a GPU object loses `Send` and `Sync`, on both backends, in the breaking version 0.2 that Section 15.11 of the architecture design accepts, and `slango` implements neither trait by hand (SLO-17). This answers SOQ-4.
2. On the backend `wgpu`, the code that `slango-macros` generates loads the embedded, precompiled SPIR-V as before. On the backend `rhi`, it compiles the embedded Slang source when the module loads. The macro still compiles the shader at build time, to check it and to generate the typed bindings (SLM-24 of `docs/design/slango-macros.md`).
3. The backend `rhi` reaches parity with the backend `wgpu` for compute kernels first, and then for rendering, which is textures, samplers, and vertex and fragment pipelines. Both phases belong to M10, and each code step merges when it is verified (Section 15.13 of the architecture design).
4. The scenes of the examples `windowed-renderer` and `shader-playground` draw offscreen on the backend `rhi` in the `gpu` tests. The windowed programs stay on wgpu, and `slang-rhi` gets no surface in M10. `slang-slint` stays on wgpu only (ARCH-20 of the architecture design).
5. The Cargo features `wgpu` and `rhi` of `slango` are mutually exclusive. A build with both, or with neither, stops with one `compile_error!` that says so (SLO-29). This replaces a choice of backend for each device at run time.
6. Each load of a module on the backend `rhi` creates its own Slang session, configured like the session of the slang-rhi device, as each load on the backend `wgpu` creates its own session. Reloads and files of the same name then behave as on the backend `wgpu` (SLO-37).

The owner decided on 2026-11-19:

7. On the backend `rhi`, `slango` supplies a vertex stream itself for an attribute that the vertex entry point declares and does not use, so that a draw needs the same buffers on both backends. This answers SOQ-12, and Section 7.7 states how.

The owner made decisions 1 to 4 and, later the same day, decisions 5 and 6, and decision 7 the next day. Other documents cite these decisions here and do not repeat them.

The design reads decision 1 as covering only the types that hold a GPU object, together with `Call` and `Draw`, which record the commands of their backend. `Error`, `ErrorKind`, the options types, and the enumerations hold no GPU object and stay `Send` and `Sync` (SLO-17). A type that callers send between threads to report a failure loses nothing by staying `Send`, and ERR-1 of the coding standard models the error type on `std::io::Error`, which is both. The owner was told of this reading and did not object.

### 4.7. The Feature `rhi`

SLO-33. The manifest of `slango` MUST declare `rhi = ["dep:slang-rhi", "vendored"]`, off by default, with `slang-rhi` as an optional dependency for every target, inherited from `[workspace.dependencies]` by path and exact version. The crate MUST NOT check the target itself.

`slang-rhi-sys` always enables `vendored` on `slang-compiler-sys`, so the feature `rhi` builds the vendored Slang in any case (Section 4.1 of `docs/design/slang-rhi-sys.md`). Naming `vendored` in the feature also makes `slang-compiler` install the loader of `slang-glslang-sys` on the global sessions of the backend `wgpu`, which Cargo would otherwise do only through the unification of the features of `slang-rhi`.

The exact version and the path let M11 publish `slango` after `slang-rhi`, in the order of `release_packages` (TOOL-35 of `docs/design/tooling.md`). Cargo packages `slango` only once `slang-rhi` is on crates.io or in the local registry of `publish-dry-run` (Section 9.10.2 of `docs/design/tooling.md`).

The build script of `slang-rhi-sys` stops the build on every target other than Linux with the GNU C library and x86_64 Windows with the Microsoft toolchain, with a message that names the supported targets (RSYS-13 of `docs/design/slang-rhi-sys.md`). A second check in `slango` would repeat that message in a second place that can diverge, so the crate adds none, by a choice of the design. A program on macOS that enables `rhi` therefore gets the error of `slang-rhi-sys`.

The features combine as this table states:

| Features | Backend of every device | Builds Slang and slang-rhi from source |
| --- | --- | --- |
| `wgpu`, the default | `wgpu` | No, unless `vendored` is on |
| `rhi`, with `default-features = false` | `rhi` | Yes |
| `wgpu` and `rhi` | None. The build stops with the error of SLO-29 | Yes, before the error |
| Neither | None. The build stops with the error of SLO-29 | Not reached |

A build of `slango` with its default features builds no slang-rhi, as the exit criteria of M10 require, because only `rhi` enables `slang-rhi`.

A program that wants the backend `rhi` therefore writes `default-features = false` and `features = ["rhi"]` in its dependency on `slango`, because `wgpu` stays the default feature.

The exclusion has these consequences, which the owner accepts with decision 5 of Section 4.6:

- Cargo unifies the features of one package across a build graph. Two crates of one graph that ask `slango` for different backends, or one that keeps the default features beside one that asks for `rhi`, give `slango` both features, and the build stops with the error of SLO-29. A library that depends on `slango` and works on either backend therefore turns the default features off and forwards the choice through features of its own, `default = ["wgpu"]`, `wgpu = ["slango/wgpu"]`, and `rhi = ["slango/rhi"]`. The crate documentation and the README show this manifest.
- `slang-slint` enables `wgpu` (SLO-30), so it cannot sit in a program that uses the backend `rhi`.
- The procedural macro of `slango-macros` builds its own copy of `slango` as a host dependency, whose features Cargo resolves apart from those of the program's copy (Section 4.3 of `docs/design/slango-macros.md`). The macro's copy keeps `wgpu` while the program's copy has `rhi`, so the exclusion does not reach the macro.

The `# Features` section describes `rhi` with these points:

- It is off by default, it excludes `wgpu`, so a program turns the default features off to enable it, and it implies `vendored`.
- It runs the kernels and draws of every device on slang-rhi, with Vulkan on Linux and D3D12 on x86_64 Windows.
- It builds Slang and slang-rhi from source, and the build stops on every other target.

The section "Choosing a backend" of the crate-level documentation states the rest, so that the list of features stays short:

- How a program enables `rhi`, the tools of the build, which `slang-rhi-sys` names, the supported targets, and `dxcompiler.dll`, which a program on Windows needs at run time.
- The consequences of the exclusion above, among them that `slang-slint` cannot sit in a program on `rhi`.
- That every public item apart from `slango::wgpu_30`, `IndirectPromise`, and the indirect methods exists on both backends, and each difference of Section 6.5 in plain words, including the defect RKB-2 of `docs/design/slang-rhi.md` on D3D12 of Section 6.4.

The crate-level documentation has one section of changes for each published release that a program can come from. "Changes from 0.1.0-alpha.1" states every row of the table of Section 17.6, which the release `0.2.0-alpha.1` carries. "Changes from 0.2.0-alpha.1" states what the release `1.0.0` changed, which the second table of that section and the paragraphs after it hold. "Changes from 1.0.0" states what came after that release, and it does not name the version that carries these changes, because the release procedure chooses it (TOOL-37 of `docs/design/tooling.md`). It is the one list of what changes for a program with a `DescriptorHandle` in a shader.

### 4.8. Owner Decisions for M14

The owner's decisions 1 to 5 of 2026-11-28, on the hit groups, example 6, the scope of M14, the adapters of the tests, and their skips, are in Section 15.17 of the architecture design, and this design cites them there. Section 7.8 designs the builder of decision 1, Section 13.9 example 6 of decision 2, Section 6.6 the backends of decision 3, Section 7.6 of `docs/design/tooling.md` the adapters of decision 4, and Section 10 the kind that decision 5 returns.

Later on 2026-11-28, after the review of the first draft of this design, the owner decided these points:

6. Example 6 does not refit a structure. It stays a fixed scene, and the `gpu` tests cover the update, the refit, and the compaction (Sections 13.8 and 13.9). This answers SOQ-15.
7. `slang-rhi` and `slango` pass the maximum recursion of a ray tracing pipeline unchecked, and the API documentation states that a depth above the limit of the device is not valid use of the graphics API. The owner chose this knowingly over the sound alternative of refusing a depth above the one that the graphics API guarantees, which is 1 on Vulkan and 31 on D3D12, because slang-rhi reports no limit of the recursion (RHI-38 of `docs/design/slang-rhi.md`). This answers RHQ-22 of that design.
8. The payload size and the size of hit attributes of a ray tracing pipeline are required, with no default, in `slango` and in `slang-rhi` (SLO-53, RHI-38 of `docs/design/slang-rhi.md`). SOQ-13, and RHQ-23 of that design, stayed open only for the probe of whether reflection can derive the sizes, so that both crates can check them, and the probe found that it cannot (Section 3 of `docs/design/slang-rhi.md`).
9. In M14, a `Blas` takes its geometries from host data only (Section 8.4). SOQ-14 stays open, with no milestone.
10. The other choices of this design stand: each pipeline of `slango` builds one shader table (SLO-54), a structure counts as built only once its build is submitted (RHI-33 of `docs/design/slang-rhi.md`), the backend `wgpu` returns `ErrorKind::Unsupported` for a kernel that uses an acceleration structure (Section 6.6), RHQ-21 of `docs/design/slang-rhi.md` stays open, and only CI sets `SLANG_RUST_REQUIRE_RAY_TRACING` (SLO-56).

Other documents cite decisions 6 to 10 here and do not repeat them.

The design reads decision 1 of Section 15.17 of the architecture design as a builder that borrows the `Module`, because a module holds the entry points that the hit groups name, and reads the shader table as part of the pipeline, built from the same builder (SLO-54).

### 4.9. The Features `cuda`, `optix`, and `cpu`

Section 15.18 of the architecture design records the owner's decisions of 2026-12-08 for M15. This section designs the features of decision 1, and Sections 6.7, 7.9, 9.10, and 13.10 design the rest.

SLO-58. The manifest of `slango` MUST declare `cuda = ["rhi", "slang-rhi/cuda"]`, `optix = ["cuda", "slang-rhi/optix"]`, and `cpu = ["rhi", "slang-rhi/cpu"]`, each off by default.

Each feature implies `rhi`, because only the backend `rhi` runs on slang-rhi, so a program that enables one of them turns the default features off, as for `rhi`, or the build stops with the error of SLO-29. The features add device types to the backend `rhi` and keep Vulkan and D3D12 as the device types of the platforms, by decision 1. They do not exclude each other or `rhi`, so two crates of one build graph that ask for different device types get both, and the error of SLO-29 stays the only stop of a combination. The second exception of DEP-1 of the coding standard covers the features `wgpu` and `rhi` only, and these features need no exception, because they exclude nothing.

The `# Features` section describes each of the three in one line, with its default, its implication of `rhi`, and, for `optix`, the licence of the OptiX headers that a program then takes on, with a link to the crate documentation of `slang-rhi-sys` (RSYS-22 of `docs/design/slang-rhi-sys.md`). The section "Choosing a backend" of the crate-level documentation states how a program chooses a device type (Section 6.7) and points to the documentation of `DeviceType`. That documentation states once what each type needs at run time and the differences of Section 6.5 for that type, and links the crate documentation of `slang-rhi` for the differences of ray tracing on OptiX that `slango` passes through.

### 4.10. Owner Decisions for M16

Section 15.19 of the architecture design records the owner's decisions of 2026-12-22, and this design cites them by the numbers there. Decision 1 orders M16 to M18 and the third release. Decision 2 gives both backends and every device type the features of M16, and sends each `backward` kernel on the backend `wgpu`, and no other kernel, through Slang's GLSL route (SLO-65).

M16 adds no dependency and no Cargo feature.

### 4.11. The Feature `neural`

Decisions 3 and 4 of Section 15.19 of the architecture design bound M17: the optimizer works wherever the gradients of M16 do, cooperative vectors and `slang.neural` exist on the backend `rhi` only, and a test of cooperative vectors may skip under a stated exception. Adam and cooperative vectors need no Cargo feature, because they add no dependency and no code of a third party.

SLO-85. The manifest of `slango` MUST declare `neural = ["rhi", "dep:slang-src"]`, off by default, with `slang-src` as an optional dependency of the exact version (SRC-14 of `docs/design/slang-src.md`). With the feature, the build script of `slango` MUST join the module `slang.neural` from the tree of `slang-src` into one text in `OUT_DIR`, and the crate MUST embed it with `include_str!`. Without the feature, the build script MUST read and write nothing. No file of the module may be checked in or packaged, because a copy would diverge from the Slang that the crate links.

The dependency is direct because Cargo passes the `links` metadata of `slang-src` only to direct dependents (SRC-1 of `docs/design/slang-src.md`). The build script reads `DEP_SLANG_SRC_ROOT`, reaches no network, and starts no process. The crate root names the crate with `use slang_src as _;` under the feature (DEP-2 of the coding standard).

The build script joins the module by these steps:

1. It reads `source/standard-modules/neural/neural.slang`.
2. It writes the lines of that file in order. It replaces each `__include "name";` or `__include name;` line outside `#ifdef UNIT_TEST` by the text of `name.slang` of the same directory, and leaves out the block of `#ifdef UNIT_TEST`.
3. In each included text, it leaves out every line that starts with `implementing` or with `__include`.
4. It stops the build with the path of the file when a file is missing, when an `__include` line is neither `__include "name";` nor `__include name;`, when an `#ifdef UNIT_TEST` has no `#endif` after it, or when a file that an included text names is not among the files of `neural.slang`.
5. It emits `cargo::rerun-if-changed` for each file that it read, and in every build, with or without the feature, for `build.rs` and `neural_source.rs`.

Its logic sits in `neural_source.rs`, which the build script and a test both include (SYS-8 of the coding standard). The function `embed` runs all steps and returns the instructions for Cargo or the error that stops the build. It reads environment variables and reads and writes files through the trait `Host`. The build script implements `Host` on the real system, and the test on a fake. Cargo compiles and runs the build script in a build without the feature as well, where `embed` returns only the instructions for these two files.

The text is under the licence `Apache-2.0 WITH LLVM-exception`, while `slango` is under `MIT OR Apache-2.0`. The package holds no part of the text, but a program built with the feature does. The `# Features` section and a section "Slang's neural module" of the crate documentation therefore state these points:

- The feature is off by default, implies `rhi`, and embeds the source of `slang.neural` with its licence, which a distributor of the program carries as for the Slang that the program links.
- Slang marks the module experimental and warns against production use, and the module can change with each Slang.
- The device types on which its layers run (Section 7.13).

### 4.12. Owner Decision on NKB-6

On 2026-12-23, the owner decided that `slango` documents NKB-6 of Section 3.5 and that the fix goes upstream into naga. `slango` neither rewrites the SPIR-V of a program's shaders nor sends more kernels through Slang's GLSL route to avoid the defect, so decision 2 of Section 15.19 of the architecture design and SLO-65 stay as they are.

The decision has two reasons. This project documents the defects of other projects and does not guard against them, as Hard Rule 14 of `AGENTS.md` states for Slang, and it does not want to maintain a rewriter of shaders.

A move to wgpu 31 does not avoid the defect, because naga 31.0.1 is right for MSL only. Slint 1.19.1, the latest, offers wgpu 29 and 30 only, so `slang-slint` cannot move to wgpu 31 either.

The fix is open upstream as the draft pull request 11561 of `gfx-rs/wgpu`. Section 9.3 of `docs/upstream-reports.md` holds what it covers and what is left to the owner.

## 5. Public Types and Ownership

### 5.1. Types

SLO-3. `slango` MUST provide the public types `Device`, `Module`, `Kernel`, and `Buffer<T>`, each of which holds its parent by value and is cheap to clone. It MUST create `Device` and the call through structs of options that implement `Default`.

A value that holds its parent can be stored without a lifetime (OWN-3), and options can grow without a breaking change (API-6).

- `Device`: A wgpu device and its queue, or, on the backend `rhi`, a device of `slang-rhi`, its queue, and its global session (SLO-37). It is created from options or, on the backend `wgpu` in the module of Section 6, from wgpu objects that the caller already holds.
- `Module`: One loaded Slang module, or for M19 a linked module (Section 5.10). It holds its `Device` and one `Kernel` for each compute entry point.
- `Kernel`: One compute entry point, with its layout snapshot, its bind group layouts, and its compute pipeline. It holds its `Device`.
- `Buffer<T>`: A storage buffer of elements of type `T`, with its length. It holds its `Device`.

On the backend `wgpu`, `Device::new` searches the primary backends of wgpu, which are Vulkan, Metal, Direct3D 12, and WebGPU in a browser, and never OpenGL. Section 6.2 states the search on the backend `rhi`, where `Software` selects a software adapter of slang-rhi instead of wgpu's fallback adapter. When a selection finds no adapter, the error of kind `NoAdapter` lists the adapters of the device type. The field `adapter` of `DeviceOptions` selects the adapter with an `AdapterSelection`:

- `Default`, the default: The first adapter that wgpu finds. `Device::new` sets no power preference, so wgpu does not prefer a hardware GPU.
- `Software`: wgpu's fallback adapter, which is a software adapter such as lavapipe or WARP. Metal has none, so on macOS this selection returns `ErrorKind::NoAdapter` unless a Vulkan driver provides one (Section 3.8).
- `Name`: The first adapter whose name contains the given text, which also makes `ErrorKind::NoAdapter` testable.

`DeviceOptions` and `AdapterSelection` are non-exhaustive, so both can grow without a breaking change. `Device::adapter_name` returns the name of the adapter, and `Device::adapter_names` returns the names of all adapters of a `DeviceType` before a device exists.

`DeviceOptions::search_paths`, to which `with_search_path` appends, holds the directories in which Slang searches for the files that a module imports or includes. Every compile of a module uses them on both backends: a load from a file or from source, the lookup of a function, and a derivative kernel. A device that `slango::wgpu_30::from_device_and_queue` or `slang_slint::device` returns has none, because neither takes options.

`Device::new` returns `ErrorKind::InvalidArgument` for a search path that is not valid UTF-8 or holds a NUL byte, because Slang cannot take such a path. The check runs before the backend opens a device, so it is the same on both backends.

From M22, `DeviceOptions` has the field `debug_labels: bool` with the method `with_debug_labels`, `false` by default. SLO-127 states its effect. The field exists on both backends (SLO-36), and the backend `wgpu` ignores it, because it has no `Batch`. The documentation of the field MUST say so, because no error reports it.

`Device` implements `PartialEq`, `Eq`, and `Hash` by identity: two values are equal when one is a clone of the other. Every type that holds a GPU object returns its device through `device()`, so a program can compare the devices of two objects before it combines them.

`Module::kernels` returns the named iterator `Kernels`, and `Module::diagnostics` returns the warnings of a successful load. The crate root re-exports `slang_compiler`, so a program names the type `Diagnostics` through the version that `slango` uses.

wgpu's types are already reference counted clones (Section 3.2), so `slango` wraps no wgpu object in an `Arc` of its own. The handles of `slang-rhi` are reference-counted clones as well (Section 6.4 of `docs/design/slang-rhi.md`), so the backend `rhi` holds them directly. It shares its own state of a device, a module, a kernel, and a render pipeline through `Rc`, because that state holds objects that are neither `Send` nor `Sync` (Section 6.1). It shares its own owned data, such as a layout snapshot, through `Arc`. This follows the vulkano pattern of children that hold their parents (Section 3.7) and adopts nothing of `GpuFuture` (ARCH-16): every wait is a blocking call (CONC-6).

### 5.2. Usage Illustration

This illustration shows the whole flow of a compute kernel. It shows the form only. The kernel `scale` in `scale.slang` multiplies each element of a buffer by a factor:

```slang
RWStructuredBuffer<float> data;
uniform float factor;
uniform uint count;

[shader("compute")]
[numthreads(64, 1, 1)]
void scale(uint3 id : SV_DispatchThreadID)
{
    if (id.x < count) { data[id.x] *= factor; }
}
```

The Rust program creates a device, loads the module, gets the kernel, creates a buffer, sets the uniforms, binds the buffer, dispatches, and reads the result back:

```rust
use slango::{Buffer, Device, DeviceOptions};

fn main() -> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let module = device.load_module("scale.slang")?;
    let scale = module.kernel("scale")?;
    let data = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0, 4.0])?;
    scale
        .call()
        .set("factor", 2.0_f32)
        .set("count", 4_u32)
        .bind("data", &data)
        .dispatch([4, 1, 1])?;
    let result: Vec<f32> = data.read()?;
    assert_eq!(result, [2.0, 4.0, 6.0, 8.0]);
    Ok(())
}
```

### 5.3. Types for Rendering

SLO-19. `slango` MUST provide the public types `RenderPipeline`, `Texture`, and `Sampler`, each cheap to clone and holding its `Device` and no Slang object. It MUST create `RenderPipeline` and `Sampler` through options structs that implement `Default`.

As for SLO-3, a value without its parent would need a lifetime, and options without `Default` could not grow without a breaking change.

These are the public items of rendering:

- `RenderPipeline`: A render pipeline built from a vertex and a fragment entry point of a `Module`, with the merged layout snapshot of both, its bind group layouts, and its wgpu render pipeline (Section 7.5).
- `RenderPipelineOptions`, `Blend`, and `CullMode`: The options of a render pipeline (Section 7.5).
- `Texture`, `TextureFormat`, `ColourFormat`, and `DepthFormat`: A texture with its size and format, and the two subsets of the formats that a colour target and a depth target take (Section 8.1).
- `TextureOptions`, `TextureShape`, `TextureElement`, and `FormatSupport`: The options and the shape of a texture, the sealed trait of the elements of its data, and the uses of a format that a device supports, from M20 (Sections 8.1.1 and 8.1.2).
- `Sampler`, `SamplerOptions`, `FilterMode`, `AddressMode`, and from M20 `CompareFunction`: A sampler and its options (Sections 8.1 and 8.1.5).
- `Draw`: The builder of one draw, which `RenderPipeline::draw` returns (Section 9.5).
- `VertexElement`: The sealed trait of the element types that a vertex attribute and a buffer accept (Section 8.2).

`RenderPipeline::new` takes the module, the names of the two entry points, and the options. Every options type and enumeration is non-exhaustive, as `DeviceOptions` is (Section 5.1). An options type has public fields, a `Default`, and one `with_` method for each field, apart from `TextureOptions`, which has no `Default` because a texture needs a size and a format, and the private field of `SamplerOptions` (SLO-97). A function takes it by reference, so that a later field of any type changes no signature. `slango` owns no window, surface, or frame loop, and depends on no windowing crate (SLO-1).

A caller that renders to a window configures the surface with wgpu and wraps the view of each frame's surface texture as a `Texture` through `slango::wgpu_30::texture_from_view` (Section 8.1). It then draws into it and presents the frame itself.

### 5.4. Usage Illustration for Rendering

This illustration shows the form of a draw. A `gpu` test runs the program with the path of its test shader. The file `quad.slang` samples a texture onto a quad and transforms its vertices by a uniform matrix:

```slang
struct VIn { float2 position : POSITION; float2 uv : TEXCOORD0; };
struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };

uniform float4x4 transform;
Texture2D<float4> image;
SamplerState imageSampler;

[shader("vertex")]
VOut vsMain(VIn input)
{
    VOut output;
    output.position = mul(transform, float4(input.position, 0.0, 1.0));
    output.uv = input.uv;
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return image.Sample(imageSampler, input.uv);
}
```

The Rust program creates the pipeline, the buffers, the texture, the sampler, and a target, draws two triangles through an index buffer, and reads the target back:

```rust
use slango::{
    Buffer, ColourFormat, Device, DeviceOptions, RenderPipeline, RenderPipelineOptions, Sampler,
    SamplerOptions, Texture, TextureFormat,
};

fn main() -> slango::Result<()> {
    let device = Device::new(&DeviceOptions::default())?;
    let module = device.load_module("quad.slang")?;
    let options = RenderPipelineOptions::default();
    let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
    let corners = [[-1.0_f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let positions = Buffer::from_slice(&device, &corners)?;
    let uvs = Buffer::from_slice(&device, &[[0.0_f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]])?;
    let indices = Buffer::from_slice(&device, &[0_u32, 1, 2, 0, 2, 3])?;
    let red_and_blue = [[255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 255, 255], [255, 0, 0, 255]];
    let image =
        Texture::from_pixels(&device, [2, 2], ColourFormat::Rgba8Unorm, &red_and_blue)?;
    let sampler = Sampler::new(&device, &SamplerOptions::default())?;
    let target = Texture::zeroed(&device, [64, 64], TextureFormat::Rgba8Unorm)?;
    let identity = [
        [1.0_f32, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    pipeline
        .draw()
        .set("transform", identity)
        .texture("image", &image)
        .sampler("imageSampler", &sampler)
        .vertex("input.position", &positions)
        .vertex("input.uv", &uvs)
        .target(&target)
        .clear([0.0, 0.0, 0.0, 1.0])
        .submit_indexed(&indices, 6)?;
    let pixels: Vec<[u8; 4]> = target.read()?;
    assert_eq!(pixels[0], [255, 0, 0, 255]);
    Ok(())
}
```

### 5.5. Exhaustiveness of the Public Types

SLO-32. Every public enumeration, and every public struct whose fields are all public, of `slango` outside `__private` MUST be `#[non_exhaustive]`, or else adding the option or variant that a later backend or Slang needs is a breaking release. Every such type of `__private` MUST instead carry an exception to `clippy::exhaustive_enums` or `clippy::exhaustive_structs`, or else `slango-codegen`, which builds them with struct literals and matches them without a wildcard arm, does not compile. A struct with a private field needs neither, because no other crate can write a literal of it.

The three argument types of SLO-123 are the one exception outside `__private`. A program writes literals of them, and the graphics APIs fix their fields, so each carries a lint exception under the second case of API-9.

The rule follows API-9 of the coding standard, whose third case covers the hidden module, which is exempt from semantic versioning (SLM-6 of `docs/design/slango-macros.md`). This table lists each public type that the rule concerns, as the code has it. Section 5.6 states the attribute of the types of ray tracing, and Section 5.11 that of the types of bindless resources:

| Type | File | Kind | `#[non_exhaustive]` |
| --- | --- | --- | --- |
| `DeviceOptions` | `src/device.rs` | Options struct with public fields | Yes |
| `AdapterSelection` | `src/device.rs` | Enumeration | Yes |
| `DeviceType` | `src/device.rs` | Enumeration | Yes |
| `AdamOptions` | `src/adam.rs` | Options struct with public fields | Yes |
| `CooperativeVectorMatrixLayout` | `src/cooperative.rs` | Enumeration | Yes |
| `RenderPipelineOptions` | `src/render.rs` | Options struct with public fields | Yes |
| `Blend`, `CullMode` | `src/render.rs` | Enumerations | Yes |
| `SamplerOptions` | `src/sampler.rs` | Options struct with public fields, and from M20 also a private one | Yes |
| `FilterMode`, `AddressMode`, and from M20 `CompareFunction` | `src/sampler.rs` | Enumerations | Yes |
| `TextureFormat`, `ColourFormat`, `DepthFormat` | `src/texture.rs` | Enumerations | Yes |
| `TextureShape`, from M20 | `src/texture/options.rs` | Enumeration | Yes |
| `TextureOptions`, from M20 | `src/texture/options.rs` | Options struct with private fields | Yes |
| `ErrorKind` | `src/error.rs` | Enumeration of error kinds (ERR-1) | Yes |
| `DispatchArguments`, `DrawArguments`, `DrawIndexedArguments` | `src/indirect.rs` | Structs with public fields | No, with an exception |
| `Precompiled`, `EmbeddedSource`, `StructField` | `src/__private.rs` | Structs with public fields | No, with an exception |
| `StructFieldType` | `src/__private.rs` | Enumeration | No, with an exception |
| `Embedded` | `src/wgpu_backend/module.rs`, `src/rhi_backend/module.rs` | Struct with a public field | No, with an exception |
| `Interface`, `RayTracingInterface`, `RayTracingEntryPoint`, `LoadedModule`, `KernelInterface`, `Parameter`, `ValueType`, `Structure`, `Field`, `UniformStructure`, `Pointee` | `src/__private/interface.rs` | Structs with public fields | No, with an exception |
| `RayTracingStage`, `ParameterKind`, `Scalar`, `Shape`, `Access`, `ElementType`, `FieldType`, `HandleType` | `src/__private/interface.rs` | Enumerations | No, with an exception |

`Device`, `Module`, `Kernel`, `Buffer<T>`, `RenderPipeline`, `Texture`, `Sampler`, `Call`, `Draw`, and `Error` have only private fields. The enumeration `ValueType` of the private module `marshal::sealed` is reachable by no other crate, so neither lint reports it.

The check is a tool check already, as Hard Rule 4 of `AGENTS.md` requires. `clippy::exhaustive_enums` and `clippy::exhaustive_structs` report every public enumeration and every public struct with only public fields that has neither the attribute nor an exception, in every crate of the workspace, and `check-clippy` fails on them (Section 3.10). A new public type therefore cannot reach `main` without a decision.

Clippy cannot judge which of the two a type needs, so that choice stays the judgement rule API-9, which the review of the public API before a release applies (TOOL-43 of `docs/design/tooling.md`). The lints cover the other crates of the release in the same way, so this document asks nothing of them.

### 5.6. Types for Ray Tracing

SLO-47. `slango` MUST provide these public types for ray tracing in the build of either backend: `Blas`, `Tlas`, and `RayTracingPipeline`, each of which is cheap to clone and holds its `Device`, and `BlasGeometry`, `Aabb`, `Instance`, `InstanceFlags`, `BlasOptions`, `TlasOptions`, `BuildPreference`, `HitGroup`, `RayTracingPipelineBuilder`, `Trace`, and `RayTracingSupport`. It MUST also provide `Device::ray_tracing_support`, `Blas::new`, `Tlas::new`, `RayTracingPipeline::builder`, `Call::tlas`, `RayTracingPipeline::trace`, `Blas::update`, `Blas::compact`, `Tlas::update`, and `Tlas::compact`. Every one of them MUST exist with the same signature on both backends, and on the backend `wgpu` each call that would create or use a GPU object of ray tracing MUST return `ErrorKind::Unsupported` (Section 6.6).

`Blas` and `Tlas` are the bottom-level and the top-level acceleration structure, the names that the D3D12 and Vulkan documentation abbreviate them to and that wgpu gives its own types. One type for each level makes a top-level structure where a bottom-level one belongs a compile error (TYPE-3), which one type with a kind would only catch at run time.

The types exist on both backends, as SLO-36 requires, so a program written for one backend still compiles on the other, and the backend `wgpu` holds uninhabited types for them (SIMP-2 of the coding standard). A public module of ray tracing for the backend `rhi` alone would make the API of the two builds differ, which SLO-36 forbids for the same reason.

The types are these:

| Type | Holds or means |
| --- | --- |
| `RayTracingSupport` | Whether the device builds acceleration structures, runs ray tracing pipelines, and runs ray queries, through `acceleration_structures`, `pipelines`, and `ray_queries`, each a `bool` that the method returns from `self`, because the type is `Copy`. On the backend `wgpu`, all are `false` |
| `BlasGeometry<'a>` | One geometry of a bottom-level structure, from host data: `triangles(vertices: &'a [[f32; 3]])` with `with_indices(&'a [u32])`, or `aabbs(boxes: &'a [Aabb])`, each with `with_opaque(bool)`, which is `true` by default. A geometry of boxes with indices is refused by SLO-48. It has `PartialEq` |
| `Aabb` | An axis-aligned bounding box of two corners, `Aabb::new(min: [f32; 3], max: [f32; 3])`, with the layout of the box of slang-rhi |
| `BlasOptions`, `TlasOptions` | The public fields `allow_update`, `allow_compaction`, and `preference`, a `BuildPreference` of `FastTrace`, the default, or `FastBuild`, each with its `with_` method, and `Default`. Both are `Clone` and not `Copy`, so that a later field of any type keeps the signatures that take them by reference |
| `Blas` | A built bottom-level structure, with the shape and options of its build. It offers no accessor of either |
| `Instance<'a>` | One instance of a `&'a Blas`, with `with_transform([[f32; 4]; 3])`, a 3 by 4 matrix by rows, `with_id(u32)`, `with_mask(u8)`, `with_hit_group_offset(u32)`, and `with_flags(InstanceFlags)` |
| `InstanceFlags` | `TRIANGLE_FACING_CULL_DISABLE`, `TRIANGLE_FRONT_COUNTER_CLOCKWISE`, `FORCE_OPAQUE`, and `NO_OPAQUE`, a set of flags of `bitflags` with the values of D3D12 and Vulkan. Its `Default` is the empty set |
| `Tlas` | A built top-level structure, which holds a clone of every `Blas` that its instances name (SLO-49) |
| `HitGroup` | A named hit group with an optional closest-hit, any-hit, and intersection entry point |
| `RayTracingPipelineBuilder<'m>` | The builder of SLO-53, which `RayTracingPipeline::builder` returns and which borrows its `Module`. It is a builder and no options type, because the payload size, the size of hit attributes, and the ray generation entry point have no default |
| `RayTracingPipeline` | A pipeline with its shader table, its merged layout snapshot, and the names of its entry points and hit groups |
| `Trace<'p>` | The builder of a dispatch of rays, which sets parameters by name as a `Call` does (SLO-55) |

M23 adds `LinearSweptSpheresIndexing`, `LinearSweptSpheresEndCaps`, `OpacityMicromapEntry`, `OpacityMicromapIndex`, `RayTracingPipelineFlags`, and `BuiltInIntersection`, and new functions of `RayTracingSupport`, `BlasGeometry`, `InstanceFlags`, and `RayTracingPipelineBuilder` (Section 8.8).

`Blas`, `Tlas`, `RayTracingPipeline`, and `Trace` fall under SLO-17. `Instance` borrows a `Blas`, so it is neither `Send` nor `Sync` either. `BlasGeometry` borrows host data only, and it, `Aabb`, `InstanceFlags`, the options, `BuildPreference`, `HitGroup`, `RayTracingSupport`, and the types of M23 hold no GPU object and are both.

The options structs, `RayTracingSupport`, and `BuildPreference` are `#[non_exhaustive]` (SLO-32). `Aabb` has public fields `min` and `max` and is `#[non_exhaustive]` too, and `Aabb::new` creates one.

This illustration shows the form only: a bottom-level structure of one triangle, a top-level structure of one instance, a ray query in a kernel, and a dispatch of rays. The module is a placeholder, and `hits` and `image` are buffers of the device:

```rust
use slango::{
    Blas, BlasGeometry, BlasOptions, Device, HitGroup, Instance, RayTracingPipeline, Tlas,
    TlasOptions,
};

let device = Device::new(&Default::default())?;
let support = device.ray_tracing_support();
assert!(support.acceleration_structures() && support.pipelines());

let vertices = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
let blas =
    Blas::new(&device, &[BlasGeometry::triangles(&vertices)], &BlasOptions::default())?;
let tlas = Tlas::new(&device, &[Instance::new(&blas)], &TlasOptions::default())?;

let module = device.load_module("scene.slang")?;
module.kernel("shadows")?.call().tlas("scene", &tlas).bind("hits", &hits).dispatch([64, 64, 1])?;

let pipeline = RayTracingPipeline::builder(&module)
    .ray_generation("rayGen")
    .miss("miss")
    .hit_group(HitGroup::new("triangle").with_closest_hit("closestHit"))
    .max_payload_size(16)
    .max_attribute_size(8)
    .build()?;
pipeline.trace("rayGen").tlas("scene", &tlas).bind("image", &image).dispatch([64, 64, 1])?;
```

### 5.7. Types for Functions and Tensors

SLO-64. `slango` MUST provide `Function`, `FunctionCall`, `Tensor<T>`, and the sealed trait `TensorElement` on both backends, with the same signatures, so that a program with functions and gradients compiles on either. SLO-17 covers the first three.

These are the signatures, where `'a` is the lifetime of a borrowed name or argument:

```rust
impl Module {
    pub fn function(&self, name: &str) -> Result<Function>;
}

impl Function {
    pub fn name(&self) -> &str;
    pub fn device(&self) -> &Device;
    pub fn call(&self) -> FunctionCall<'_>;
}

impl<'a> FunctionCall<'a> {
    pub fn set<V: Value>(&mut self, name: impl Into<Cow<'a, str>>, value: V) -> &mut Self;
    pub fn tensor<T: TensorElement>(
        &mut self,
        name: impl Into<Cow<'a, str>>,
        tensor: &'a Tensor<T>,
    ) -> &mut Self;
    pub fn map(&mut self, name: impl Into<Cow<'a, str>>, dims: &[usize]) -> &mut Self;
    pub fn result<T: TensorElement>(&mut self, tensor: &'a Tensor<T>) -> &mut Self;
    pub fn cotangent(&mut self, tensor: &'a Tensor<f32>) -> &mut Self;
    pub fn bind<T: Element>(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        buffer: &'a Buffer<T>,
    ) -> &mut Self;
    pub fn texture(&mut self, path: impl Into<Cow<'a, str>>, texture: &'a Texture) -> &mut Self;
    pub fn sampler(&mut self, path: impl Into<Cow<'a, str>>, sampler: &'a Sampler) -> &mut Self;

    pub fn run(&self) -> Result<()>;
    pub fn evaluate<T: TensorElement>(&self) -> Result<Tensor<T>>;
    pub fn backward(&self) -> Result<()>;
}

impl<T: TensorElement> Tensor<T> {
    pub fn from_slice(device: &Device, shape: &[usize], data: &[T]) -> Result<Self>;
    pub fn zeroed(device: &Device, shape: &[usize]) -> Result<Self>;
    pub fn from_buffer(buffer: &Buffer<T>, shape: &[usize]) -> Result<Self>;

    pub fn slice(&self, dim: usize, range: impl RangeBounds<usize>) -> Result<Self>;
    pub fn permute(&self, dims: &[usize]) -> Result<Self>;
    pub fn reshape(&self, shape: &[usize]) -> Result<Self>;
    pub fn broadcast_to(&self, shape: &[usize]) -> Result<Self>;

    pub fn device(&self) -> &Device;
    pub fn shape(&self) -> &[usize];
    pub fn strides(&self) -> &[usize];
    pub fn offset(&self) -> usize;
    pub fn buffer(&self) -> &Buffer<T>;
    pub fn read(&self) -> Result<Vec<T>>;
    pub fn write(&self, data: &[T]) -> Result<()>;
    pub fn fill(&self, value: T) -> Result<()>;
}

impl Tensor<f32> {
    pub fn attach_gradient(&self, gradient: &Self) -> Result<Self>;
    pub fn gradient(&self) -> Option<&Self>;
}
```

The setters return no error, as those of a `Call` (Section 9.1), and the three runners report every mistake. `Function` and `Tensor<T>` are cheap to clone and hold their parents (SLO-3).

Shapes, strides, offsets, and the sizes of a `CooperativeVectorMatrix` are `usize`, the type of a length in Rust. The size of a texture and the counts of a dispatch or a draw stay `u32`, the type in which the graphics APIs take them.

This illustration runs the function `energy` of Section 13.3 and its gradients:

```rust
let module = device.load_module("shaders/energy.slang")?;
let energy = module.function("energy")?;

let v = Tensor::from_slice(&device, &[2, 3], &[1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0])?;
let weight = Tensor::from_slice(&device, &[3, 1], &[1.0_f32, 2.0, 3.0])?;
let result = energy.call().tensor("v", &v).tensor("weight", &weight).evaluate::<f32>()?;
assert_eq!(result.shape(), [3, 2]);

let gradient = Tensor::zeroed(&device, &[2, 3])?;
let v = v.attach_gradient(&gradient)?;
let one = Tensor::from_slice(&device, &[], &[1.0_f32])?;
energy.call().tensor("v", &v).tensor("weight", &weight).cotangent(&one).backward()?;
let values = gradient.read()?;
```

This illustration is a loop of gradient descent that creates no tensor in its body. `descend` is the `Function` of `void descend(inout float p, float g, float rate)`, which subtracts `rate * g` from `p`:

```rust
for _ in 0..100 {
    gradient.fill(0.0)?;
    energy.call().tensor("v", &v).tensor("weight", &weight).cotangent(&one).backward()?;
    descend.call().tensor("p", &v).tensor("g", &gradient).set("rate", 0.01_f32).run()?;
}
```

Arguments by name, and not by position as in SlangPy, keep one call style in the crate. Rust has no variadic functions, so a positional call would need a builder as well.

### 5.8. Types for Training

SLO-80. `slango` MUST provide `Adam`, `AdamOptions`, `CooperativeVectorMatrix`, `CooperativeVectorMatrixLayout`, and `CooperativeVectorSupport` on both backends, with the same signatures, so that one program compiles on either. `Adam::new` MUST keep clones of the parameter tensors, MUST own the moments of every parameter and the count of its steps, and MUST fail with `ErrorKind::InvalidArgument` for the conditions of Section 9.14.

These are the signatures:

```rust
impl Adam {
    pub fn new(
        device: &Device,
        parameters: &[&Tensor<f32>],
        options: &AdamOptions,
    ) -> Result<Self>;
    pub fn step(&mut self) -> Result<()>;
    pub fn steps(&self) -> u32;
    pub fn rate(&self) -> f32;
    pub fn set_rate(&mut self, rate: f32) -> Result<()>;
}

#[non_exhaustive]
pub struct AdamOptions {
    pub rate: f32,
    pub beta1: f32,
    pub beta2: f32,
    pub epsilon: f32,
}

impl AdamOptions {
    pub fn with_rate(self, rate: f32) -> Self;
    pub fn with_beta1(self, beta1: f32) -> Self;
    pub fn with_beta2(self, beta2: f32) -> Self;
    pub fn with_epsilon(self, epsilon: f32) -> Self;
}

#[non_exhaustive]
pub enum CooperativeVectorMatrixLayout {
    Inferencing,
    Training,
}

impl CooperativeVectorMatrix {
    pub fn zeroed(
        device: &Device,
        shape: [usize; 2],
        layout: CooperativeVectorMatrixLayout,
    ) -> Result<Self>;
    pub fn rows(&self) -> usize;
    pub fn columns(&self) -> usize;
    pub fn layout(&self) -> CooperativeVectorMatrixLayout;
    pub fn device(&self) -> &Device;
    pub fn clear(&self) -> Result<()>;
    pub fn load(&self, source: &Tensor<f32>) -> Result<()>;
    pub fn store(&self, target: &Tensor<f32>) -> Result<()>;
}

impl CooperativeVectorSupport {
    pub fn inferencing(self) -> bool;
    pub fn training(self) -> bool;
}

impl Device {
    pub fn cooperative_vector_support(&self) -> CooperativeVectorSupport;
}

impl<'a> Call<'a> {
    pub fn gradient(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        tensor: &'a Tensor<f32>,
    ) -> &mut Self;
    pub fn cooperative_vector_matrix(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        matrix: &'a CooperativeVectorMatrix,
    ) -> &mut Self;
    pub fn address<T: Element>(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        buffer: &'a Buffer<T>,
    ) -> &mut Self;
}
```

The defaults of `AdamOptions` are the usual ones: a rate of 0.001, `beta1` of 0.9, `beta2` of 0.999, and `epsilon` of 1e-8. The struct is non-exhaustive (SLO-32), so another crate cannot write a literal of it and sets its values through the `with_` methods. Like every options type, it is `Clone` and not `Copy`, so that a later field can have any type.

The matrix types carry the words "cooperative vector", because Slang and Vulkan use "cooperative matrix" for another extension. `Adam` is not `Clone`, because two copies would step the same parameters with diverging counts. `CooperativeVectorMatrix` is cheap to clone and holds its `Device`. SLO-17 covers both. `AdamOptions`, `CooperativeVectorMatrixLayout`, and `CooperativeVectorSupport` hold no GPU object and are `Send` and `Sync`.

With the feature `neural`, `DeviceOptions` also has the field `neural: bool` (SLO-86).

This illustration trains a network whose kernel `gradient` adds to the gradients itself. The kernel and the buffers are those of Section 13.12:

```rust
let weight = Tensor::from_slice(&device, &[321], &initial)?;
let weight = weight.attach_gradient(&Tensor::zeroed(&device, &[321])?)?;
let mut adam = Adam::new(&device, &[&weight], &AdamOptions::default().with_rate(0.01))?;
for _ in 0..500 {
    gradient
        .call()
        .bind("parameters", weight.buffer())
        .gradient("gradients", &weight)
        .bind("inputs", &inputs)
        .bind("targets", &targets)
        .bind("losses", &losses)
        .set("batch.count", 256_u32)
        .dispatch([256, 1, 1])?;
    adam.step()?;
}
```

### 5.9. Types for Commands

SLO-120. `slango` MUST provide `Batch`, `Submission`, `Readback<T>`, `GpuTimer`, `DispatchArguments`, `DrawArguments`, and `DrawIndexedArguments`, and the methods of this section apart from the indirect ones, on both backends with the same signatures and without a `cfg`, so that a program that uses them compiles on either. On the backend `wgpu`, `Device::batch` MUST return `ErrorKind::Unsupported` with a message that says that the call needs the backend `rhi`.

The indirect methods of `Call` and `Draw` MUST take an `IndirectPromise` as their last parameter, because `slango` cannot check the values of the arguments (SLO-123). `slango` re-exports the type from `slang-rhi`, so the type and these methods MUST exist only with the feature `rhi`, as SLO-36 allows. Their `impl` blocks sit in the module `rhi_backend`, so they need no further `cfg` (Section 6.1).

These are the signatures. The three argument types have the fields of the types of the same names in Section 11.12.2 of `docs/design/slang-rhi.md`:

```rust
impl Device {
    pub fn batch(&self) -> Result<Batch>;
}

impl Batch {
    pub fn read_back<T: BufferElement>(&mut self, buffer: &Buffer<T>) -> Result<Readback<T>>;
    pub fn time<R>(
        &mut self,
        f: impl FnOnce(&mut Batch) -> Result<R>,
    ) -> Result<(R, GpuTimer)>;
    pub fn debug_group<R>(
        &mut self,
        name: &str,
        colour: [f32; 3],
        f: impl FnOnce(&mut Batch) -> Result<R>,
    ) -> Result<R>;
    pub fn submit(self) -> Result<Submission>;
}

impl Submission {
    pub fn is_complete(&self) -> Result<bool>;
    pub fn wait(&self, timeout: Duration) -> Result<bool>;
}

impl<T: BufferElement> Readback<T> {
    pub fn try_read(&self) -> Result<Option<Vec<T>>>;
}

impl GpuTimer {
    pub fn elapsed(&self) -> Result<Option<Duration>>;
}

impl Call<'_> {
    pub fn record(&self, batch: &mut Batch, elements: [u32; 3]) -> Result<()>;
    pub fn record_groups(&self, batch: &mut Batch, groups: [u32; 3]) -> Result<()>;
}

impl Draw<'_> {
    pub fn record(&self, batch: &mut Batch, vertices: u32) -> Result<()>;
    pub fn record_indexed(
        &self,
        batch: &mut Batch,
        indices: &Buffer<u32>,
        count: u32,
    ) -> Result<()>;
}

impl Trace<'_> {
    pub fn record(&self, batch: &mut Batch, size: [u32; 3]) -> Result<()>;
}
```

These items exist only with the feature `rhi`:

```rust
pub use slang_rhi::IndirectPromise;

impl Call<'_> {
    pub fn record_indirect<T: Element>(
        &self,
        batch: &mut Batch,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()>;
    pub fn dispatch_indirect<T: Element>(
        &self,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()>;
}

impl Draw<'_> {
    pub fn record_indirect<T: Element>(
        &self,
        batch: &mut Batch,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()>;
    pub fn record_indexed_indirect<T: Element>(
        &self,
        batch: &mut Batch,
        indices: &Buffer<u32>,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()>;
    pub fn submit_indirect<T: Element>(
        &self,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()>;
    pub fn submit_indexed_indirect<T: Element>(
        &self,
        indices: &Buffer<u32>,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()>;
}
```

The first four types are not `Clone`, and SLO-17 governs their auto traits. The argument types are `Copy`, `Send`, and `Sync`. Section 8.7 states which buffers an indirect command takes.

In this illustration, the kernel `cull` counts the objects that remain and writes the arguments for the kernel `shade`. The host reads the result once the GPU has finished, and it is free until then:

```rust
let arguments = Buffer::<DispatchArguments>::zeroed(&device, 1)?;
// SAFETY: `cull` clamps the group counts that it writes to the limits of the
// device, and only the dispatch of `shade`, which does not use `arguments`,
// receives the promise.
let promise = unsafe { IndirectPromise::new() };

let mut batch = device.batch()?;
cull.call().bind("arguments", &arguments).bind("visible", &visible).record(&mut batch, [4096, 1, 1])?;
let ((), timer) = batch.time(|batch| {
    shade.call().bind("visible", &visible).bind("shaded", &shaded).record_indirect(batch, &arguments, 0, promise)
})?;
let readback = batch.read_back(&shaded)?;
let submission = batch.submit()?;

if submission.wait(Duration::from_secs(1))? {
    let values = readback.try_read()?;
    let time = timer.elapsed()?;
}
```

### 5.10. Types for Linking

SLO-100. `slango` MUST offer linking on both backends through `LinkSession` and `LinkModule`, and through the options `LinkOptions`, `Specialization`, and `TypeConformance`, and a link MUST return an ordinary `Module`. The kernels, pipelines, and calls of the other sections then work on a linked module without a second API.

- `LinkSession`: One Slang session for a device, created by `LinkSession::new(&device)`. A clone is a handle to the same session.
- `LinkModule`: One Slang module of a link session, which `load`, `load_from_source`, and `load_as` return (Section 7.14). It has `name()` and `diagnostics()`, and it is `Clone`.
- `LinkOptions`: What a link adds to its modules, and which entry points it compiles (Section 7.15).
- `Specialization`: A generic entry point, the names of its type arguments, and with `with_name` a new name for the result.
- `TypeConformance`: The names of a type and an interface, and with `with_id` the identifier by which `createDynamicObject` selects the type.

This illustration links a user module, whose text the program holds in `text`, into a renderer. `Checker` is a type of `tracer.slang`, `Stripes` is one of the user module, and `Rgb` is the argument of a global `type_param`:

```rust
let session = LinkSession::new(&device)?;
let tracer = session.load("shaders/tracer.slang")?;
let user = session.load_from_source("stripes", text)?;
let module = session.link(
    &[&tracer, &user],
    &LinkOptions::new()
        .with_type_conformance(TypeConformance::new("Checker", "ITexture").with_id(0))
        .with_type_conformance(TypeConformance::new("Stripes", "ITexture").with_id(1))
        .with_specialization(Specialization::new("evalGeneric", ["Stripes"]).with_name("evalStripes"))
        .with_global_arguments(["Rgb"])
        .with_entry_points(["evalDynamic", "evalStripes"]),
)?;
let kernel = module.kernel("evalStripes")?;
```

The alternative was one call that takes all sources and returns the `Module`. With a session, the modules of the program load once and take part in every later link, and an error of a user module appears at its load (Section 7.14).

Types are given by name and not as reflection handles, because a program gets the names from its user and a handle would borrow from a layout of Slang.

### 5.11. Types for Bindless Resources

SLO-110. `slango` MUST provide `ResourceTable`, `BindlessLimits`, and the one generic handle type `Handle<R>`, with the same signatures in the build of either backend, so that a program written for one backend compiles on the other (SLO-36).

The bound of `R` is the sealed trait `HandleTarget`, which `Buffer<T>`, `Texture`, `Sampler`, `Tlas`, and `ReadWrite<Buffer<T>>` implement. `ReadWrite<R>` is a marker without values that names the read-write access of a shader. The shorter names are aliases, so every kind of handle shares one implementation:

```rust
pub type BufferHandle<T> = Handle<Buffer<T>>;
pub type RwBufferHandle<T> = Handle<ReadWrite<Buffer<T>>>;
pub type TextureHandle = Handle<Texture>;
pub type SamplerHandle = Handle<Sampler>;
pub type TlasHandle = Handle<Tlas>;
```

This illustration shows the rest of the interface:

```rust
impl Device {
    pub fn supports_bindless(&self) -> bool;
}

impl DeviceOptions {
    pub fn with_bindless_limits(self, limits: BindlessLimits) -> Self;
}

impl ResourceTable {
    pub fn new(device: &Device) -> Result<Self>;
    pub fn add_buffer<T: Element>(&mut self, buffer: &Buffer<T>) -> Result<BufferHandle<T>>;
    pub fn add_read_write_buffer<T: Element>(
        &mut self,
        buffer: &Buffer<T>,
    ) -> Result<RwBufferHandle<T>>;
    pub fn add_texture(&mut self, texture: &Texture) -> Result<TextureHandle>;
    pub fn add_sampler(&mut self, sampler: &Sampler) -> Result<SamplerHandle>;
    pub fn add_tlas(&mut self, tlas: &Tlas) -> Result<TlasHandle>;
    pub fn device(&self) -> &Device;
}

// `Draw` and `Trace` have the same two setters.
impl<'a> Call<'a> {
    pub fn resources(&mut self, table: &'a ResourceTable) -> &mut Self;
    pub fn handle(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        handle: impl Into<ResourceHandle>,
    ) -> &mut Self;
}
```

`ResourceHandle` is a `Copy` value that holds a handle of any kind, and every `Handle<R>` converts into it.

`BindlessLimits` has the counts and the defaults of the type of the same name of `slang-rhi` (RHI-81 of `docs/design/slang-rhi.md`) and is `#[non_exhaustive]` (SLO-32). `ResourceTable` and the handles have only private fields. SLO-17 covers `ResourceTable`. The handles hold no GPU object, so they are `Copy`, `Send`, and `Sync`. They also implement `Debug`, `PartialEq`, `Eq`, and `Hash`, which the generated structs that hold them derive (Section 7.3 of `docs/design/slango-macros.md`).

This illustration samples many textures in one dispatch. The kernel reads `textures` as a `StructuredBuffer<DescriptorHandle<Texture2D>>`:

```rust
let mut table = ResourceTable::new(&device)?;
let handles = textures
    .iter()
    .map(|texture| table.add_texture(texture))
    .collect::<slango::Result<Vec<_>>>()?;
let handles = Buffer::from_slice(&device, &handles)?;
kernel
    .call()
    .resources(&table)
    .bind("textures", &handles)
    .sampler("point", &sampler)
    .bind("image", &image)
    .dispatch([64, 64, 1])?;
```

## 6. Backend Boundary

SLO-4. Every public item of `slango` that names a wgpu type MUST be in the public module `slango::wgpu_30` (SLO-31), which holds the constructors from wgpu objects and the accessors that return them. Every other use of wgpu MUST stay private, because a later backend then changes no other part of the public API (ARCH-15).

The layout snapshot is the boundary inside the crate. The reflection walk above it knows Slang and no wgpu type, and the code below it turns the snapshot into wgpu layouts, bind groups, and dispatches, or, on the backend `rhi`, into the shader objects and pipelines of `slang-rhi` (Sections 7.6 and 9.6).

No public backend trait exists. The two backends share the code above the boundary, and each build compiles the private module of its one backend below it (SLO-34). This answers Q-17 of the architecture design.

SLO-31. `slango` MUST offer every item that names a type of wgpu in the one public module `slango::wgpu_30`, behind the feature `unstable-wgpu-30`, which is off by default and implies `wgpu`. The module MUST be exempt from semantic versioning, and its documentation and the `# Features` section MUST say so and tell a program that uses it to pin the minor version of `slango`, such as with `~1.1`. No other public item of `slango` may name a type of wgpu.

wgpu publishes major versions faster than `slango` does, so a wgpu type in the stable API would force a major version of `slango` with each of them. With the module apart, a move to a later wgpu is a minor release that replaces the module with one that has the number of that wgpu in its name.

The module holds these items:

| Item | Purpose |
| --- | --- |
| `pub use ::wgpu` | The wgpu of `slango`, so that a program needs no dependency of its own that could differ in version |
| `from_device_and_queue(device: wgpu::Device, queue: wgpu::Queue) -> Device` | Makes a `Device` from the wgpu objects of the program |
| `device(device: &Device) -> &wgpu::Device` | The wgpu device of a `Device` |
| `queue(device: &Device) -> &wgpu::Queue` | The wgpu queue of a `Device` |
| `texture(texture: &Texture) -> &wgpu::Texture` | The wgpu texture of a `Texture` |
| `texture_from_view(device: &Device, view: &wgpu::TextureView) -> Result<Texture>` | Wraps a view of a wgpu texture, such as that of the surface of a window |

The three accessors return plain references. The module exists only in a build whose one backend is wgpu (SLO-28 and SLO-29), so every `Device` and `Texture` that they receive holds its wgpu object. `from_device_and_queue` cannot fail for the same reason.

`slang-slint` and the windowed examples enable the feature. The code that `slango-codegen` generates names no wgpu item (Section 3.10), so a program that calls `shader!` does not need it.

### 6.1. One Backend for Each Build

SLO-34. `slango` MUST hold the objects and calls of each backend in one private backend module, compiled only under the `cfg` of its feature, and MUST compile the shared modules in every build. Each public type that holds a GPU object, which are `Device`, `Module`, `Kernel`, `Buffer<T>`, `Texture`, `Sampler`, and `RenderPipeline`, MUST hold the objects of the build's backend through a crate-private type of that backend module with the same name in each module, where that backend keeps objects for the type. The public `Module` holds a `backend::Module` in both builds, so that its field needs no `cfg`: on the backend `wgpu` it keeps the source of the module and the Slang module that the first lookup of a function compiles from it (SLO-66), and on the backend `rhi` it keeps the Slang session and the Slang module of its load. On both, it also keeps the program that the first lookup links from the Slang module. `slango` MUST NOT add a public trait or a private enumeration over the backends. `Call` and `Draw` MUST keep the arguments that a caller gives them in the backend-neutral form of Section 9.1 and pass them to the backend only when they submit or record. Section 6.10 lists the types of M22, for which the same rule holds.

A build has exactly one backend (SLO-29), so nothing chooses between backends while the program runs, and neither a trait nor an enumeration has a second case to serve. The public API stays one set of concrete types, so a program written for one backend compiles on the other, apart from the module `slango::wgpu_30` and the exception of SLO-36.

A public trait would freeze the shape of the boundary and invite a third implementation outside the crate, which nothing needs (SIMP-1 of the coding standard). SIMP-2 of the coding standard requires this structure, because its condition, a second backend, holds.

The crate root declares the backend module of the enabled feature under one name, so the shared modules name `backend::Device` and the like without a `cfg` of their own. The module of the backend `wgpu` is `wgpu_backend` and that of the backend `rhi` is `rhi_backend`, and the crate root imports the one of the build as `backend`. Only the crate root, the two backend modules, and the tests hold a `cfg` of a backend feature, and only the backend modules, the public module `slango::wgpu_30`, and tests use wgpu or `slang-rhi` (SIMP-2 of the coding standard). The boundary has these parts:

| Part | Shared by both backends | Backend `wgpu` | Backend `rhi` |
| --- | --- | --- | --- |
| Reflection walk, `layout` | Paths, kinds, element types, strides, plain values with the row stride of each matrix, vertex attributes, and usage (Section 7.1), and, outside the snapshot, the place of each binding and the semantic of each vertex attribute. `render_entry` walks a vertex or fragment entry point for both backends with the code generator that each passes | Reads set and binding for its bind group layouts, and passes the generator of SPIR-V to `render_entry` | Reads set and binding only to order its bindings, and passes a generator of empty code to `render_entry` (Section 7.6) |
| Merge of the bindings of a render pipeline, `render` | The merge of Section 7.5 by a key that the backend chooses, its conflict check, and its message | The key is the set and the binding | The key is the set and the binding, the scope, and the parameter path (Section 7.7) |
| Marshalling, `marshal` | `Value`, `BufferElement`, `Element`, `VertexElement`, and the writing of plain values at reflected offsets (Section 9.2) | Writes into the uniform buffers and the immediates of a call | Writes into the uniform data of shader objects (Section 9.6) |
| Checks of a call and a draw | Every check of SLO-14, SLO-26, and SLO-44, before any work of the backend | The workgroup and buffer limits of wgpu | The thread group and buffer limits of `slang-rhi` |
| Encoding, `encoding` | The encoded snapshot of `slango-macros` (Section 7.1) | Decodes it for `load_embedded` | Does not read it (Section 7.6), so the decoder is dead code in this build, which an `expect(dead_code)` on the module at the crate root records |
| Hidden module, `__private` | `precompile_file`, the interface description, `StructElement` with `StructField`, `EmbeddedSource`, and the helper macros of SLM-25 of `docs/design/slango-macros.md` | `Embedded` holds the encoded snapshot, and `load_embedded` decodes and loads it | `Embedded` holds the embedded sources, and `load_embedded` compiles them (SLM-24 of `docs/design/slango-macros.md`) |
| Functions, `function` and `tensor` | `Module::function`, its checks, and the signature that it reads by reflection (SLO-67), the generator, the kernel cache, the call shape with its dispatch grid, the function call, and `Tensor` with its views | Compiles the kept source at the first lookup, keeps the module and its linked program (SLO-66), compiles the source once more for the first `backward` (SLO-65), and creates each generated kernel | Gives the module of the load, keeps its linked program, and creates each generated kernel |
| Errors, `error` | `Error` and `ErrorKind` (Section 10) | Maps the errors of wgpu | Maps the errors of `slang-rhi` (SLO-42) |

Each public type holds these objects of the build's backend:

| Type | Backend `wgpu` | Backend `rhi` |
| --- | --- | --- |
| `Device` | `wgpu::Device` and `wgpu::Queue` | `slang_rhi::Device`, its `slang_rhi::CommandQueue`, the `slang_compiler::GlobalSession` of SLO-37, and the buffer of 16 zero bytes of Section 7.7, which the first draw that needs it creates, and the fence of SLO-124, together in one `Rc` that the clones of the device share |
| `Module` | The kernels and the render records of the snapshot, and a `backend::Module` that keeps the source, unless the module was embedded, the `slang_compiler::Module` that the first lookup of a function compiles from it, the `slang_compiler::LinkedProgram` that this lookup links, and the second `slang_compiler::Module` that the first `backward` compiles for derivatives (SLO-65), all shared by the clones of the module (SLO-66) | The kernels, the render records, and a `backend::Module` that keeps the name of the load, its `slang_rhi::CompileSession`, the `slang_compiler::Module` of that session, the `slang_compiler::LinkedProgram` that the first lookup of a function links from it (SLO-66), and a render entry point for each usable vertex and fragment record, with its name, stage, `slang_compiler::EntryPoint`, places, and semantics (SLO-37) |
| `Kernel` | Its layout snapshot, bind group layouts, and compute pipeline | Its layout snapshot and its `slang_rhi::ComputePipeline` |
| `Buffer<T>` | `wgpu::Buffer` | `slang_rhi::Buffer`, or none for a buffer of length zero (SLO-40) |
| `Texture` | `wgpu::Texture` and its view | A `slang_rhi::Texture`, whose default view slang-rhi keeps, and for the handle of one mip level a `slang_rhi::TextureView` (Section 8.3) |
| `Sampler` | `wgpu::Sampler` | A `slang_rhi::Sampler` |
| `RenderPipeline` | Its merged snapshot, bind group layouts, and render pipeline | Its merged snapshot, its shader program and `slang_rhi::RenderPipeline`, the source of each vertex stream, and the scope of each binding (Section 7.7) |

A `Module` also keeps its cache of generated kernels (SLO-68), which its clones share. Every type also keeps the identity of its device, which its clones share (Section 9.3), on both backends. A `Buffer<T>` also keeps an identity of its own, which its clones share, for the check of SLO-44.

The shared modules call each backend type only through these functions, which both backend modules define with the same signatures:

| Backend type | What the shared modules call |
| --- | --- |
| `backend::Device` | `new` with the `DeviceOptions`, `adapter_name`, `adapter_names` with a `DeviceType`, `max_buffer_size`, `max_storage_buffers` for a function call (SLO-74), `max_storage_buffer_size` for a dispatch, a function call, and `Adam::new` (Sections 9.3 and 9.14), `max_groupshared_size`, which returns `None` on a device whose target has no groupshared memory (SLO-76), `texture_limits`, which returns the largest extents and the largest count of layers, `format_support`, `max_workgroups`, which returns the limit of each axis, `refuses_declared_pointers` for a function call (Section 6.9), `check_rendering` and `check_textures`, which fail with the refusals of SLO-60 on the backend `rhi` and succeed on the backend `wgpu`, and `clone` |
| `backend::Module` | `load` with the source of a module and `load_embedded` with the `Embedded` of the backend (SLM-24 of `docs/design/slango-macros.md`), which both return the kernels and the render records of the load (Section 7.6), `link` with the device, the `backend::LinkSession`, the composition of the link, the repeated names of its global parameters, and the messages of Slang so far, which returns the kernels and the render records of the link (Section 7.15), `records_ray_tracing` with the device, which returns whether a load records the entry points of ray tracing stages (SLO-105), `functions`, which returns the name of the module and the compiled module for a lookup (Section 7.10), `generated_kernel` with the device, the key of the call, and the name and the text of a generated module, which returns the layout snapshot and the `backend::Kernel`, and `clone`. The backend `wgpu` keeps its `load_compiled`, which loads a decoded snapshot, private |
| `backend::Kernel` | `dispatch` with the device, the subject that an error names, the layout snapshot of the kernel, and a list of dispatches, each with its plan, arguments, and workgroup counts, and `clone` |
| `backend::Buffer` | `from_elements`, `zeroed` with the size and the element size, `read_bytes` with the device, an offset, and a size, `write` with the device, the operation that an error names, and the offset and the bytes of each run (SLO-79), and `clone` |
| `backend::Texture` | `check_storage`, which refuses a read-write texture on the backend `wgpu`, `create` with the layout, the support of the format, and the data of level 0, `part`, which returns the handle of a level or of one layer of it, `write` and `read` for one level of one layer, where `read` leaves out the padding of the rows, `can_copy_from`, `can_copy_to`, `is_sampleable`, `is_attachable`, `has_storage`, and `is_filterable` |
| `backend::Sampler` | `new` |
| `backend::RenderPipeline` | `binding_keys` with the backend `Module`, the two render records, and the names of the entry points, which returns one key of the merge for each binding of each stage, `create` with the backend `Module`, the merged snapshot, and the merged keys, and `draw`, whose recording also holds the bindings of the pipeline |
| `backend::LinkSession` | `new` with the device and the search paths, and `session`, which returns the Slang session |
| `backend::Batch` | `new` with the device, `check_intact`, which fails after a failed recording (SLO-122), `dispatch`, `draw`, and `trace` for a recorded command, `read_back`, `start_timer` and `stop_timer`, `push_group` and `pop_group`, and `submit`, which returns the `backend::Submission` |
| `backend::Submission` | `is_complete` and `wait` |
| `backend::Readback` | `try_read` |
| `backend::GpuTimer` | `elapsed` |
| The backend module | `unsupported_storage_texture`, which returns the path of a used read-write texture on the backend `wgpu` and nothing on the backend `rhi`. The constants `SAMPLE_USAGE`, `TARGET_USAGE`, `COPY_USAGE`, and `WRITE_USAGE`, the names of the usages that the messages of a texture that cannot be sampled, drawn into, read, or written name |

The plan of a call is neutral. It holds one entry for each used binding, in binding order, with the index of the binding in the snapshot and the source of its value, and the immediates. The backend `wgpu` groups the entries into one bind group for each set itself, and the backend `rhi` writes each entry by its parameter path (Section 9.6). The layout walk is shared and serves the SPIR-V of the backend `wgpu`, `precompile_file` with its second compile for the packed layouts, and the load of the backend `rhi` (Section 7.1).

Beside the snapshot, and outside its encoding, the walk records the place of each binding: whether it belongs to a parameter of the entry point, and whether it sits inside a structure. The backend `rhi` starts the descent of a binding of the entry point from the entry point object, and every other binding from the root object (Section 9.6). The walk of a vertex entry point also records the semantic name and index of each vertex attribute. Neither list is encoded.

No shared module holds a piece that wgpu shaped. The read of a texture, with the row alignment of wgpu and the padding and unpadding of its rows, is in `wgpu_backend/texture.rs`, and the shared `Texture::read` and `Texture::read_level` run only the shared checks before `backend::Texture::read`. The messages of a texture that cannot be sampled, drawn into, read, or written name the usage constant of the backend: `TEXTURE_BINDING`, `RENDER_ATTACHMENT`, `COPY_SRC`, and `COPY_DST` on the backend `wgpu`, and `SHADER_RESOURCE`, `RENDER_TARGET or DEPTH_STENCIL`, `COPY_SOURCE`, and `COPY_DESTINATION` on the backend `rhi`. A texture that `slango` creates lacks the usage of a target when its format or its shape cannot be drawn into (Section 8.1), and a depth texture on the backend `rhi` lacks `SHADER_RESOURCE` when the device cannot sample it (Section 8.3). Every other usage that a message names is missing only from a texture of `slango::wgpu_30::texture_from_view`.

The merge of the bindings of a render pipeline is shared and takes its key from the backend, because on DXIL every binding reports the set 0 and the binding 0 (Section 3.11). On the backend `wgpu`, the key is the set and the binding, and its conflict message names them, such as "at set 0, binding 1".

On the backend `rhi`, the key is the set and the binding, then the scope, then the parameter path. The scope is the global parameters or the parameters of the vertex or the fragment entry point. The set and the binding sort first, so the order of the merged bindings on SPIR-V is that of the backend `wgpu`. The conflict message names the scope, such as "among the global parameters" or "among the parameters of the vertex entry point", and the scope of each binding of the pipeline comes from its key.

### 6.2. The Device on the Backend `rhi`

`DeviceOptions` has no choice of backend, because the build fixes it (SLO-29). On the backend `rhi`, `Device::new` creates the global session and then the device of `slang-rhi` of the device type of the platform, which is Vulkan on Linux and D3D12 on Windows, unless the options name the device type CUDA or the CPU (Section 6.7). The device type is chosen by `cfg(target_os = "windows")` in the private module of the backend, because `AdapterSelection::Name` and `Software` need the adapters of one device type. The field `adapter` selects the adapter in this way:

- `Default`: The adapter that slang-rhi chooses, when the options name none.
- `Software`: The first adapter of `slang_rhi::adapters` whose adapter type is a software adapter, such as lavapipe or WARP, or `ErrorKind::NoAdapter` when there is none.
- `Name`: The first adapter of `slang_rhi::adapters` whose name contains the given text, or `ErrorKind::NoAdapter`. `Device::adapter_names` lists the names that it can match.

A failure of `slang_rhi::Device::new` of the kind `NoDevice` gives `ErrorKind::NoAdapter`, one of the kind `InvalidArgument`, such as for a directory of the OptiX headers for another device type, gives `ErrorKind::InvalidArgument`, and every other failure gives `ErrorKind::DeviceRequest` with the error of `slang-rhi` as its source. `Device::adapter_name` returns the adapter name of `DeviceInfo`. The device keeps the debug device of slang-rhi off and passes no closure of its own, so `slang-rhi` keeps only the diagnostics of Slang that it collects and drops every other message (RHI-6).

### 6.3. No Module for the Objects of `slang-rhi`

SLO-36. `slango` MUST NOT offer a public module that returns the objects of `slang-rhi`, or any other public item that exists only with the feature `rhi`. The one exception is `IndirectPromise` with the indirect methods of `Call` and `Draw` (SLO-120), because the type comes from `slang-rhi` and `slango` has no unsafe code of its own to offer one.

A module `slango::rhi` would put `slang-rhi` into the public API of `slango`, and no program needs its objects: no window and no Slint view runs on the backend `rhi` (Section 4.6). It can be added later without a breaking change, so the design leaves it out (SIMP-1). A build with `rhi` therefore has the public items of a build with `wgpu`, without the module `slango::wgpu_30` and with the items of that exception.

### 6.4. What the Backend `rhi` Does Not Offer

The backend `rhi` offers every public item of Sections 5 and 7 to 9, except these:

- `slango::wgpu_30`, which a build with `rhi` does not have (SLO-31).
- The immediates feature of wgpu, which the backend does not need. A `uniform` parameter of an entry point reaches the entry point object instead (Section 9.6), so SLO-18 concerns the backend `wgpu` only.
- The validated path of naga. The backend loads what slang-rhi generates, so `ErrorKind::UnsupportedShader` concerns the backend `wgpu` only.
- A kernel or a render pipeline with a `ConstantBuffer` and a global `uniform` on D3D12. Because of RKB-2 of `docs/design/slang-rhi.md`, the load of the kernel and `RenderPipeline::new` can fail with `ErrorKind::Compile`, or succeed and leave wrong results without an error (Section 3.11). `slango` guards against neither (Section 1.6).

These differences of shaders between the backends stay, and the crate documentation states them:

- A shader that reads the vertex index or the instance index cannot run on both the backend `wgpu` and the backend `rhi` on D3D12: DXIL rejects `SV_VulkanVertexID` and `SV_VulkanInstanceID`, and naga rejects `SV_VertexID` (Section 3.11). A shader that both backends run on every platform takes such values from a vertex buffer instead, as the shader of the example `shader-playground` does (Section 13.7).
- On the backend `rhi`, every vertex attribute and every varying needs a semantic, which D3D12 matches by name and DXIL requires (Section 3.11). The backend `wgpu` matches by location and needs none.

The backend `rhi` offers textures, samplers, render pipelines, and draws. From M20, the checks of formats, of read-write textures, and of the generation of mip levels return `ErrorKind::Unsupported` where the device or the backend lacks what they need (Section 10). From M14, the checks of ray tracing return that kind on the backend `wgpu` and on a device of the backend `rhi` without the feature that they need (Section 6.6). `__private::load_embedded` loads on both backends (SLM-24 of `docs/design/slango-macros.md`).

### 6.5. Stated Differences Between the Backends

The crate documentation states these differences, and this list is their one place in the design. Apart from them, the same program gives the same results and the same error kinds and texts on both backends:

- The items of Section 6.4 that concern one backend only.
- The backend `rhi` hands the code that Slang generates to the driver without the validation of naga. It therefore runs some kernels that the backend `wgpu` rejects, such as kernels that use 64-bit integers, half-precision floats, or wave operations, where the device supports them. For the same reason, on Vulkan it draws with a vertex entry point that reads the instance index as `SV_InstanceID`, which naga rejects (Section 3.11), while on D3D12 a vertex entry point that reads `SV_VulkanVertexID` or `SV_VulkanInstanceID`, which the backend `wgpu` draws, fails with `ErrorKind::Compile` (Section 6.4).
- On the backend `rhi`, two kinds of used parameter, which the backend `wgpu` runs, give `ErrorKind::UnsupportedParameter`, from the load for a kernel and from `RenderPipeline::new` for a render pipeline:
  - A resource inside a structure that is not the element of a constant buffer or a parameter block.
  - A constant buffer whose element is not a structure.

  `slango` does not bind the first, although `ShaderObject::offset_of` finds it by its path (Section 3.11). The second needs an offset for the whole uniform data of a sub-object, for which `ShaderOffset` has no constructor (Section 9.6). An unused parameter of either shape works on both backends. SOQ-11 asks whether `slango` closes this difference.
- A kernel whose thread group exceeds the limits of the device fails to load with `ErrorKind::Backend` on the backend `wgpu` and on the backend `rhi` on Vulkan, and with `ErrorKind::Compile` on the backend `rhi` on D3D12, where the DXIL compiler refuses it first (Section 7.6).
- On the backend `rhi`, a vertex attribute without a semantic makes `RenderPipeline::new` fail with `ErrorKind::UnsupportedParameter` for its vertex entry point, on Vulkan as on D3D12, while the module loads and its other entry points stay usable (Section 7.7). The backend `wgpu` needs no semantic.
- The limit on vertex attributes counts different attributes on each backend. On the backend `wgpu`, the attributes that a vertex entry point uses take one vertex buffer each, up to wgpu's limit of vertex buffers, 8 by default (Section 7.5). On the backend `rhi`, every attribute that it declares, used or not, takes a vertex stream, up to the limit of vertex streams of the device and at most 16, and the locations up to the highest declared one count against the limit of vertex input elements, otherwise `RenderPipeline::new` fails with `ErrorKind::InvalidArgument` (Section 7.7).
- The depth clamping of Section 9.7: on the backend `rhi` on Vulkan, the part of a primitive outside the depth range 0 to 1 is drawn with its depth clamped, while the backend `wgpu` and the backend `rhi` on D3D12 clip it. The `gpu` tests of `slang-rhi` observed both (Section 3.11).
- The messages of a texture that cannot be sampled, drawn into, read, or written name the usages of the backend (Section 6.1).
- Read-write textures exist on the backend `rhi` only. On the backend `wgpu`, `with_storage` and `Module::kernel` for a kernel that uses one return `ErrorKind::Unsupported`, and `RenderPipeline::new` returns `ErrorKind::UnsupportedParameter`. `generate_mip_levels` therefore serves a 3D texture on the backend `rhi` only (SLO-93, SLO-98).
- On the backend `wgpu`, only an entry point with a `SamplerComparisonState` can read a depth texture, and a 32-bit floating-point texture binds to any other entry point only on a device that can filter it (SLO-98). The backend `rhi` has neither limit.
- On the backend `rhi`, a texture for a read-only parameter with integer elements must have the format that the parameter declares or that Slang adds. The backend `wgpu` does not compare the two (SLO-95).
- An anisotropy above 1 works on the backend `wgpu` only. On the backend `rhi`, `Sampler::new` returns `ErrorKind::Unsupported` for it, and `ErrorKind::InvalidArgument` for a range of levels that starts above 1000 (SLO-97).
- The formats that a device supports differ between the backends and the adapters. A CUDA device lacks the BGRA formats and `R11G11B10Float` (Section 11.10.1 of `docs/design/slang-rhi.md`), and `Device::format_support` reports the formats of each device.
- On a CUDA device, the sampler of a call has no effect on the values that a shader reads, and samples of textures of integers and `Gather` have limits. Section 12 of `docs/design/slang-rhi.md` states these limits and how a shader reads a texture there.
- Ray tracing exists on the backend `rhi` only, and there only on a device whose features of slang-rhi offer it. On the backend `wgpu`, every call of Section 6.6 returns `ErrorKind::Unsupported`, and so does `Module::kernel` for a kernel that uses an acceleration structure among its parameters. The module of such a kernel still loads with its other kernels, and the backend `rhi` runs the kernel. On the backend `rhi`, a ray tracing pipeline takes any maximum recursion unchecked, and a depth above the limit of the device is not valid use of the graphics API (SLO-53).
- On a device of the type `Cuda` or `Cpu` (Section 6.7), every parameter that a kernel declares counts as used, so a call sets every one of them, and a parameter of the two shapes of the third item of this list gives `UnsupportedParameter` also when the kernel does not use it (SLO-61). A `bool` takes 1 byte there, which the marshalling writes as such (SLO-62), and a structured buffer of `bool` takes elements of 1 byte, so the check of the stride refuses a buffer of the Rust `bool`, `u32`, or `i32` for it. The uniform data of a module has the layout of the target, which the walk reads (Section 3.13). A device of either type does not report every limit, and `slango` checks nothing against a limit that is not reported.
- On those device types, a render entry point never loads, and `RenderPipeline::new` returns `ErrorKind::Unsupported` for it. On the CPU device, every call that creates a texture or a sampler returns `Unsupported`, and so does every call of ray tracing. On the CUDA device, ray tracing pipelines run through OptiX with the feature `optix`, and a kernel that declares an acceleration structure is a rejected kernel of the kind `Unsupported`, because CUDA has no ray queries (Section 6.7). On both device types, a module whose kernel calls `TraceRayInline` directly, and on the CPU device a module whose ray generation entry point calls `TraceRay`, fails to load with `ErrorKind::Compile`, because Slang refuses its code for the target when it loads the module (Section 3.13).
- On the CUDA and the CPU device, an entry point named `main` fails (RKB-15 of `docs/design/slang-rhi.md`). `slango` does not guard against it (Section 1.6).
- `Module::function` works on a module that `slango-macros` embedded on the backend `rhi` only, because the snapshot of the backend `wgpu` holds no source (Section 7.10).
- The count and the size of the storage buffers of a kernel and of a function call are checked on the backend `wgpu` only, against the limits of the device (Sections 7.3 and 9.3 and SLO-74). slang-rhi reports no such limit.
- A generated kernel holds a constant buffer, so on D3D12 a call of a function in a module with a global `uniform` fails with `ErrorKind::Compile`, or returns `Ok` without the right result. The second was observed for a module with a `ConstantBuffer` that the function does not use (RKB-2 of `docs/design/slang-rhi.md`). A `ParameterBlock` in place of that `ConstantBuffer` does not avoid the defect, because the generated kernel keeps its own. A module of functions that runs everywhere puts its global values in a `ConstantBuffer` of its own.
- A `continue` in a `for` loop never finishes on the backend `wgpu` and runs on the backend `rhi` (NKB-1 in Section 3.5).
- On the backend `wgpu` on macOS, a kernel reads wrong values, without an error, from an array in a constant buffer whose elements are smaller than 16 bytes, and from the fields after it (NKB-3 in Section 3.5). `slango` does not guard against it.
- On the backend `wgpu`, a loop that carries the result of an atomic operation into its next round fails to load on D3D12 and panics on Metal (NKB-4 in Section 3.5). The backend `rhi` runs it. On Metal, a compare-exchange loop could also lose an addition, which was read in the source of naga and not observed (NKB-5).
- On the backend `wgpu` on D3D12 and on Metal, a plain variable that a loop carries into its next round can get a wrong value, without an error, when its new value is computed from something else that the loop changes, such as the loop counter (NKB-6 in Section 3.5). The backend `rhi` runs such a loop correctly.
- On the backend `wgpu`, a kernel does not load when it reads a texel of a `Texture2DArray` and its module has no `int2`, when it calls `GetDimensions` on one, or when it reads a texel of any sampled texture with a subscript (NKB-7 to NKB-9 in Section 3.5).
- Cooperative vectors work on the backend `rhi` on Vulkan only, on a device that offers them, and pointer parameters on that backend on every device type but D3D12. Elsewhere, the calls of Section 6.9 return `ErrorKind::Unsupported`, and so does `Module::kernel` for a kernel that needs either. Where Slang refuses the code of the module first, as for a cooperative product on D3D12 and the CPU, the load fails with `ErrorKind::Compile` instead. A cooperative vector that meets no matrix runs as plain code on D3D12, CUDA, and the CPU (Section 6.9). On D3D12, a pointer parameter counts also when the entry point declares it and does not use it, and a pipeline with a vertex, fragment, or ray tracing entry point that declares one fails with `ErrorKind::UnsupportedParameter`.
- The layers of `slang.neural` need pointer parameters, and their backward pass fails to compile on the CPU device with `ErrorKind::Compile` (KB-11 of `docs/design/slang-compiler.md`).
- Bindless resources exist on the backend `rhi` only, on a Vulkan or Direct3D 12 device that offers them (Section 6.11).
- The batch and the indirect commands of M22 exist on the backend `rhi` only, and SLO-129 states what each device type offers.
- On a device of the type `Cpu`, a call aborts the process when the program of the kernel has an array of descriptor handles whose length is a link-time constant, also when the kernel does not use the array (RKB-26 of `docs/design/slang-rhi.md`). `slango` does not guard against it. A fixed length works.
- On a device of the type `Cpu` or `Cuda`, a parameter that SLO-140 refuses, such as one with a `DifferentialPair` or one that leads to memory with a resource, gives `UnsupportedParameter`, also when the entry point does not use it. On Vulkan, Slang itself refuses a resource in the element of a buffer.

An attribute that the vertex entry point declares and does not use needs no buffer on either backend, by the owner's decision 7 of Section 4.6, and a buffer that a draw gives for it is ignored on both (Section 7.7).

### 6.6. Ray Tracing and the Backends

Each public type of Section 5.6 that holds a GPU object holds the objects of the build's backend through a crate-private type of the same name, as SLO-34 requires:

| Type | Backend `wgpu` | Backend `rhi` |
| --- | --- | --- |
| `Blas` | An uninhabited type, because no call of the backend creates one | A `slang_rhi::AccelerationStructure` and, with `allow_compaction`, its `slang_rhi::CompactedSizeQuery` in an `Rc` |
| `Tlas` | An uninhabited type | The same as a `Blas`, of the top level |
| `RayTracingPipeline` | An uninhabited type | Its merged snapshot, its `slang_rhi::RayTracingPipeline`, its `slang_rhi::ShaderTable`, and the names of its ray generation, miss, and callable shaders and of its hit groups in the order of the table |

Each backend holds one crate-private type `Structure` for both levels, which it names `Blas` and `Tlas` as well, because a structure of either level needs the same objects of `slang-rhi`. The shared types hold what is the same on both backends:

- A `Blas` holds its `Device` and its options, and, only when its options allow an update, the shape of its build in an `Rc`.
- A `Tlas` holds its `Device`, the count of its instances, its options, and the clones of its `Blas` values in one `Rc<RefCell<Vec<Blas>>>` that its clones share, so that an update through one clone replaces them for all (OWN-8 of the coding standard).

The backend `rhi` keeps no `slang_rhi::InstanceBuffer`, because a build of `slang-rhi` moves the references of the instance buffer into the top-level structure.

Each backend defines the record of one instance, `InstanceRecord`, and the function `instance_record`, which the shared check of SLO-49 calls for each checked instance, so the shared module holds no field that only one backend reads. On the backend `rhi`, the record is the `slang_rhi::Instance` of the instance, and on the backend `wgpu`, it is a reference to the uninhabited structure of its `Blas`.

On the backend `wgpu`, `Device::ray_tracing_support` returns `false` for every feature, and `Blas::new`, `Tlas::new`, and `RayTracingPipelineBuilder::build` run the shared checks of their arguments and then return `ErrorKind::Unsupported` with a message that says that ray tracing needs the backend `rhi`. wgpu 30 offers ray tracing only as an experimental feature (A-22 of the architecture design), which the owner's decision 3 of Section 15.17 of that design leaves out.

The walk records an acceleration structure among the parameters of a kernel on both backends (SLO-51). The load of the backend `wgpu` keeps a kernel that uses one as a rejected kernel, of the kind `ErrorKind::Unsupported` with a message that names the kernel and the parameter, and creates every other kernel of the module. For the name of such a kernel, `Module::kernel` returns the error of the rejection, with the operation "find a kernel". A kernel that does not use the parameter loads, because Slang leaves an unused binding out of the SPIR-V. `Call::tlas` exists on the backend `wgpu`, but no `Tlas` exists there to pass to it.

A module keeps a list of rejected kernels, which both backends fill and `Module::kernel` reads, so that a kernel that the backend or the device cannot run leaves the other kernels usable (SLO-8). The record of a rejected kernel holds a `Rejection`, the type that a rejected render entry point holds, so every rejection has one form (Section 7.1).

On the backend `rhi`, `Device::ray_tracing_support` returns the features of RHI-31 and RHI-100 of `docs/design/slang-rhi.md`, which `slango` reads from the `DeviceInfo` of its device. Each call that needs a feature that the device lacks returns `ErrorKind::Unsupported` before any call into `slang-rhi`, with a message that names the feature and the adapter, so that the kind and the text are those of `slango` and not of `slang-rhi`. The shared checks of the arguments run first, on both backends, so a call with bad arguments gives `InvalidArgument` whatever the device offers, apart from the data that `slang-rhi` checks (Section 8.8).

The load of a kernel that uses an acceleration structure on a device without `RayQuery` keeps the kernel as a rejected kernel, as the backend `wgpu` does, before `slang-rhi` creates its pipeline. Each call needs one feature:

| Call | Feature |
| --- | --- |
| `Blas::new`, `Tlas::new`, `Blas::update`, `Blas::compact`, `Tlas::update`, `Tlas::compact` | `acceleration_structures` |
| `RayTracingPipelineBuilder::build` | `pipelines` |
| The load of a kernel that uses an acceleration structure | `ray_queries` |
| A call that uses spheres, linear swept spheres, or an opacity micromap | The feature of SLO-130 as well |

A kernel that uses a ray query can also fail earlier, with `ErrorKind::Compile`, when Slang refuses to generate its code for a device without the capability, which SOA-14 states.

`RayTracingPipelineBuilder::build` checks the feature `pipelines` through one crate-private method of the device of each backend, `check_ray_tracing_pipelines`, which fails with `ErrorKind::Unsupported` on the backend `wgpu` and on a device of the backend `rhi` without `RayTracing`. It runs after the checks of SLO-53 that need no record of an entry point and before the checks of the names against the records, on both backends. The checks of the names cannot run on the backend `wgpu`, whose load records no entry point of a ray tracing stage (SLO-52), so both backends share this one order.

`slang-slint` does not show ray tracing, because it builds on the backend `wgpu` only (ARCH-20 of the architecture design). A program on the backend `rhi` reads the image of a dispatch of rays from a buffer, as example 6 does (Section 13.9).

### 6.7. The CUDA and CPU Device Types

SLO-59. `slango` MUST offer the public `#[non_exhaustive]` enumeration `DeviceType` with the variant `Platform`, its default, in every build, the variant `Cuda` only with the feature `cuda`, and the variant `Cpu` only with the feature `cpu`, and `DeviceOptions` MUST hold it in the field `device_type`. With the feature `optix`, `DeviceOptions` MUST also hold the field `optix_include_dir: Option<PathBuf>`, whose default is `None`. On the backend `rhi`, `Device::new` MUST open a device of `slang-rhi` of the type `Vulkan` on Linux and `D3D12` on Windows for `Platform`, of the type `Cuda` for `Cuda`, and of the type `Cpu` for `Cpu`, and MUST pass `optix_include_dir` to the option of RHI-44 of `docs/design/slang-rhi.md`. On the backend `wgpu`, `Platform` is the only variant.

The variants follow the features, so a program names only a device type that its build can open, and the enumeration is non-exhaustive, so each variant is an additive change. `DeviceType` exists on both backends, so that a program that sets `device_type: DeviceType::Platform` compiles on either. SLO-36 does not cover the variants and the field of `optix`, because each exists with a feature of its own and not with `rhi` alone.

`AdapterSelection` selects among the adapters of the chosen device type, as Section 6.2 states for the device type of the platform. `slango` reads every limit of the device through the `DeviceInfo` of `slang-rhi`, which returns `None` for a limit that the device does not report, so the checks of SLO-39 and SLO-40 skip that limit as RHI-45 of `docs/design/slang-rhi.md` does. Without the option of `optix`, Slang searches its own fallbacks for the OptiX headers, which the crate documentation names (RHI-44 of `docs/design/slang-rhi.md`). An option for another device type gives `ErrorKind::InvalidArgument` from `Device::new`, through the mapping of SLO-42.

SLO-60. On a device of the type `Cuda` or `Cpu`, `slango` MUST return `ErrorKind::Unsupported`, with a message that names the call and the device type, before any call into `slang-rhi`, for `RenderPipeline::new`, and on a device of the type `Cpu` also for every call that creates a texture, `Device::format_support`, and `Sampler::new`. A kernel that uses an acceleration structure on a CUDA device MUST be a rejected kernel of that kind, as on the backend `wgpu` (Section 6.6), and so on a CPU device.

These are the refusals of RHI-46 of `docs/design/slang-rhi.md`, stated by `slango` itself, so that the kind and the text are those of `slango`, as for the features of ray tracing (Section 6.6). The calls of ray tracing need no rule here: `Device::ray_tracing_support` reports what `DeviceInfo` reports, which is no feature on the CPU device, and acceleration structures and ray tracing pipelines without ray queries on the CUDA device with `optix`, so the checks of Section 6.6 refuse the rest, apart from the update of a `Tlas` on CUDA that SLO-50 refuses. The records of Section 7.9 make a render entry point a rejection of the kind `Unsupported`, which `RenderPipeline::new` reports.

On the CUDA device, a `Tlas` is built from instances that `slang-rhi` writes in the record of OptiX, after a wait for the queue (RHI-47 of `docs/design/slang-rhi.md`), so `Tlas::new` pauses the host until the builds of its `Blas` values have run. Apart from the refusal of `Tlas::update` of SLO-50, every other call of Section 6.6 works as on Vulkan and D3D12. The crate documentation states the differences of Section 6.5 for ray tracing on CUDA.

### 6.8. Functions and Gradients on Each Backend

Functions, tensors, and gradients are shared code on both backends. The shared modules hold the types, the reflection of a signature, the call shape, the generator, and the cache key, and a backend adds only these parts under the names of Section 6.1:

| Part | Backend `wgpu` | Backend `rhi` |
| --- | --- | --- |
| The session of functions | Created at the first lookup, and a second one for derivatives (Section 7.10) | The session of the module |
| The creation of a generated kernel | Links the generated module, generates SPIR-V, and creates the kernel as a load does | Creates the shader program from the generated module and its entry point in the `CompileSession`, as a load does |
| The limits of storage buffers | `max_storage_buffers_per_shader_stage` and `max_storage_buffer_binding_size` of the device | None |
| The limit of groupshared memory (SLO-76) | `max_compute_workgroup_storage_size` of the device | slang-rhi reports none, so Vulkan, D3D12, and CUDA use the 16384 bytes of SLO-76. The CPU device uses no groupshared memory and adds plainly |
| A write into a tensor (SLO-79) | `Queue::write_buffer_with` for each write of Section 8.5 | The uploads of RHI-49 of `docs/design/slang-rhi.md` for all of them, in one encoder that is submitted once |

SLO-65. On the backend `wgpu`, `slango` MUST generate the SPIR-V of a `backward` kernel through Slang's GLSL route, with `CompilerOptions::emit_spirv_directly(Toggle::Off)`, and MUST generate every other kernel on the direct route. naga rejects most derivative kernels with a loop on the direct route (NKB-2 in Section 3.5), and the direct route is the one that every load of the crate uses and that needs no slang-glslang for its code.

This is the owner's decision 2 (Section 4.10). The backend `rhi` keeps the direct route for all kernels, because the driver runs its SPIR-V.

The mode of the call alone decides. A primal call of a function that itself calls `bwd_diff` or `fwd_diff` takes the direct route, as does a kernel of the user that does so, and naga can reject both (NKB-2).

The direct route also exposes every kernel other than those of `backward` to NKB-1, NKB-4, and NKB-6. They stay on that route by the owner's decision of Section 4.12.

The GLSL route needs slang-glslang, which the Vulkan SDK ships as a library beside Slang and which the feature `vendored` links with its loader. The route works in both builds, and naga accepts its SPIR-V on Vulkan, on WARP, and on hosted Metal (Section 3.14).

SLO-78. The crate-level documentation of `slango` MUST have a section on functions and gradients that states the failures that give no error or a surprising one, because a program cannot find their cause from a message:

- A `continue` in a `for` loop hangs on the backend `wgpu`. The section shows the form of NKB-1 with the opposite condition and an array element, which avoids NKB-6 as well.
- A loop that runs longer than its `[MaxIters]` bound gives a wrong gradient, and so can a `while` loop that a `return` or a `break` leaves early (KB-9 of `docs/design/slang-compiler.md`). The section advises a `for` loop for the second case, and says that a condition with `&&` and a flag can crash the compiler while `&` compiles (KB-18 of that design).
- naga can reject a kernel that calls `bwd_diff` itself on the backend `wgpu`.
- On D3D12, a call of a function in a module with a global `uniform` fails or gives a wrong result without an error (Section 6.5).
- On the backend `wgpu` on macOS, a constant buffer with an array of elements smaller than 16 bytes reads wrong values (NKB-3).
- On the backend `wgpu` on D3D12 and on Metal, a plain variable that a loop computes from something else that the loop changes can get a wrong value (NKB-6). The section "Choosing a backend" MUST hold this warning, because it concerns every entry point and not only functions, and the section on functions links it. The warning names the condition, the platforms, that no error appears, and the one form of the loop that was right in every test.
- On the backend `wgpu` on D3D12 and on Metal, a kernel with a loop that keeps the result of an atomic operation for its next round does not load (NKB-4). The section links the example of `Call::gradient`, whose loop avoids it.
- On the backend `wgpu` on Metal, an addition to a gradient could be lost without an error (NKB-5). The section says that this comes from a reading of naga and was not observed.
- On the backend `wgpu`, the load of a module panics or fails for some reads of a texel and for `GetDimensions` of a `Texture2DArray` (NKB-7 to NKB-9). The list of the parameters links this item, because it concerns every kernel.

The documentation MUST also have a section on training a neural network, which leads from a differentiable function to a step of `Adam`. It states when a program uses `Call::gradient` instead of `backward`, and which of plain Slang, cooperative vectors, and `slang.neural` fits which case, because the documentation of each item covers only its own part.

### 6.9. Training on Each Backend

Adam and the setter `gradient` are shared code. The shared module `adam` holds the type, its checks, and the source of its kernel, which it loads and dispatches through the crate's own `Device`, `Module`, and `Call`, so no backend adds a part. The shared module `cooperative` holds the types and the checks of Section 8.6, and a backend adds these parts under the names of Section 6.1:

| Part | Backend `wgpu` | Backend `rhi` |
| --- | --- | --- |
| `CooperativeVectorMatrix` | An uninhabited type, because no call of the backend creates one | A `slang_rhi::Buffer`, the zero matrix as bytes, and the `slang_rhi::CooperativeVectorMatrixDesc` of the matrix |
| `Device::cooperative_vector_support` | Two `false` values | The two features of RHI-50 of `docs/design/slang-rhi.md` |
| The combinations of the device | None | The list of RHI-51 of that design, read once, at the first kernel whose metadata reports a combination |
| The address of a buffer in a call | None | `ShaderObject::set_buffer_address` and the barriers of Section 9.15 |

`CooperativeVectorMatrix::zeroed` runs the shared checks of its arguments first and then returns `ErrorKind::Unsupported` on the backend `wgpu` and on a device without the feature, with a message that names the feature and the adapter, as the calls of ray tracing do (Section 6.6). On Vulkan, a device can offer inference without training, so the layout `Training` needs the feature of training.

The list is not read when the device opens, because slang-rhi aborts the process for a component type that it does not know (Section 3.3 of `docs/design/slang-rhi.md`). A program without cooperative vectors then never reaches that call.

A kernel that the build or the device cannot run becomes a rejected kernel of the kind `Unsupported` before the load creates its pipeline, as for an acceleration structure (Section 6.6). These kernels are rejected:

- A kernel that uses a parameter for a cooperative matrix, on the backend `wgpu` and on a device without cooperative vectors. Every used `ByteAddressBuffer` or `RWByteAddressBuffer` counts as one, whatever the shader reads from it.
- A kernel whose SPIR-V declares a cooperative vector type, on the backend `wgpu` and on a Vulkan device without cooperative vectors. A kernel can hold a `CoopVec` and have no matrix parameter, and the metadata does not list the type there (Section 3.15).
- A kernel that uses a pointer parameter, on the backend `wgpu`.
- A kernel that declares a pointer parameter, a global one included, on D3D12.
- A kernel with a product or a training operation that the device does not list (SLO-83).

On the CUDA and CPU device types, every binding counts as used (SLO-61). The cost is that a global `ByteAddressBuffer` or `RWByteAddressBuffer` rejects every kernel of its module there, and one among the parameters of a kernel rejects that kernel, whether or not the kernel uses it. Every function call of a module with such a global fails with `ErrorKind::Unsupported` as well, because its generated kernel imports the module (run on both). On the CUDA device type, a ray tracing entry point of such a module becomes a rejected record of the kind `UnsupportedParameter` for the same reason.

On D3D12, the rule for pointer parameters covers every entry point and not only kernels. The load decides from reflection, before it generates code for the entry point, as it does for an acceleration structure on CUDA (Section 7.9). A vertex, fragment, or ray tracing entry point that declares a pointer parameter, a global one included, becomes a rejected record of the kind `UnsupportedParameter` (Sections 7.4 and 7.8), and the pipeline that names it fails with that kind.

The walk reads the usage of a parameter from the generated DXIL, and DXC refuses the code of an entry point with a pointer (Section 3.15). A check after the generation would therefore fail the whole load for a kernel, and would give the record of a vertex or fragment entry point the kind `Compile` (Section 7.4). The cost is that an entry point there is rejected for a pointer that it declares and does not use, so a global pointer rejects every entry point of its module. A global pointer of an imported module counts as well, because the globals are those of the linked program (Section 7.10).

On the backend `wgpu` and on Vulkan, and on D3D12 for cooperative vectors, the load reads which parameters a kernel uses from the metadata of its generated code. Where Slang refuses to generate that code, the whole load fails with `ErrorKind::Compile` instead, as for a ray query (SOA-14).

The device types other than Vulkan treat a cooperative vector as Slang does (Section 3.15), and `slango` adds no check there:

| Device type | An entry point with a product, such as `coopVecMatMul` | A cooperative vector without a product |
| --- | --- | --- |
| D3D12 | The load of the whole module fails with `ErrorKind::Compile`, whatever the stage | Plain code. Kernels and function calls run, and render and ray tracing pipelines are accepted |
| CPU | As on D3D12 | Plain code. Kernels and function calls run |
| CUDA | A kernel with the matrix in a `StructuredBuffer` or an `RWStructuredBuffer` fails the load of the whole module with `ErrorKind::Compile` (KB-14 of `docs/design/slang-compiler.md`). With a byte-address buffer, the module loads and `Module::kernel` returns `ErrorKind::Unsupported`. A render stage does not fail the load | Plain code. Kernels and function calls run |

On D3D12, the `gpu` tests observed on WARP that a render stage with a product fails the load of its module, that a render pipeline with a vector alone is created, and that a function with a vector alone runs. No test created a ray tracing pipeline with a vector alone there, so that part of the row rests on compiles to DXIL and on the code.

A plain function with a product does not fail the load on these device types. Its call fails with `ErrorKind::Compile` instead, wherever the table gives that kind for a kernel with the same product. A program therefore keeps kernels with cooperative vectors in a module of their own, which the documentation of `Call::cooperative_vector_matrix` states.

A render pipeline on both backends, and a ray tracing pipeline on the backend `rhi`, fails with `ErrorKind::UnsupportedParameter` when a stage uses a parameter for a cooperative matrix or a pointer parameter. On D3D12, a pointer parameter that a stage only declares is enough. On Vulkan and on the backend `wgpu`, a pipeline with an entry point whose SPIR-V declares a cooperative vector type fails in the same way, whatever kind of parameter holds the matrix (SLO-83).

On the backend `wgpu`, `RayTracingPipelineBuilder::build` returns `ErrorKind::Unsupported` for every ray tracing pipeline after its checks of the lists and the sizes (SLO-53).

On D3D12, the second compile to SPIR-V that reads the usage of the vertex attributes (Section 7.6) skips a vertex entry point with a cooperative vector. Its attributes keep the usage of DXIL, which counts each one as used, so a draw needs a buffer for every attribute that the entry point declares (read in the code, not run).

`slango::__private::precompile_file` refuses, with `ErrorKind::Unsupported`, every kernel that the list above rejects on the backend `wgpu`. The encoding leaves out a parameter for a cooperative matrix that a kernel declares and does not use, so the snapshot has no kind for it. The interface description for `shader!` holds such a buffer as a parameter of the kind `ParameterKind::UnusedCooperativeMatrix`, from which the generator makes the kernel a method (SLM-29 of `docs/design/slango-macros.md`). In a module with a ray generation entry point, a global buffer for a cooperative matrix makes `precompile_file` fail with `ErrorKind::UnsupportedParameter`, even when no entry point uses it. When a kernel uses it, the refusal of that kernel with `ErrorKind::Unsupported` comes first.

The message for a kernel that uses a pointer names `Call::address`. In a module with a ray generation entry point, a global pointer that no kernel uses fails with `ErrorKind::UnsupportedParameter`.

`Module::function` refuses neither kind of parameter among the globals of the module. What a call of a function that uses one returns is in Section 9.15.

On D3D12, the rule for pointer parameters covers generated kernels too, because a generated kernel imports the module with its global pointers, those of the modules that it imports included. `Module::function` still finds the function, and each call of it fails with `ErrorKind::Unsupported` before `slango` generates a kernel and before the check for parameters that are not set (SLO-74). The lookup keeps the path of the first global pointer with the signature of the function, and the error of each call names it.

### 6.10. Commands on Each Backend

Each type of Section 5.9 that holds a GPU object holds the objects of the build's backend through a crate-private type of the same name, as SLO-34 requires:

| Type | Backend `wgpu` | Backend `rhi` |
| --- | --- | --- |
| `Batch` | An uninhabited type, because no call of the backend creates one | Its `Device`, a `slang_rhi::CommandEncoder`, and a mark that a recording failed (SLO-122). The public type holds the identity of SLO-127 |
| `Submission` | An uninhabited type | Its `Device` and the value that the submission signals, or no value on a device without fences (SLO-124) |
| `Readback<T>` | An uninhabited type | A `slang_rhi::Readback` and its size in bytes. For a buffer of length zero, the public type holds no object of the backend (SLO-125) |
| `GpuTimer` | An uninhabited type | A `slang_rhi::TimestampPool` of two slots and the frequency of the device (SLO-126) |

SLO-129. `slango` MUST offer the calls of Section 5.9 on each backend and device type as this table states, and MUST return each `Unsupported` of the table itself, before any call into `slang-rhi`, so that the text of the error names the call and what it needs:

| Call | Backend `wgpu` | Vulkan, D3D12 | CUDA | CPU |
| --- | --- | --- | --- | --- |
| `Device::batch`, and with it `record` and `record_groups` of a `Call` | `Unsupported` | Yes | Yes | Yes |
| `record_indirect` and `dispatch_indirect` of a `Call` | No such method (SLO-120) | Yes | Yes, and `submit` waits for the earlier work | `Unsupported` |
| `record`, `record_indexed`, and the indirect methods of a `Draw` | No `Batch`, and no indirect method | Yes | No render pipeline (SLO-60) | No render pipeline (SLO-60) |
| `Trace::record` | No ray tracing pipeline | With the feature `pipelines` (Section 6.6) | With the feature `pipelines` | No ray tracing pipeline |
| `Submission::is_complete` and `Submission::wait` | No `Submission` | Yes | `Unsupported` | Yes |
| `Batch::read_back` and `Batch::time` | No `Batch` | Yes | Yes | Yes |
| `Batch::debug_group` | No `Batch` | On Vulkan, accepted, but without effect unless `DeviceOptions::debug_labels` is on (SLO-127). On D3D12, yes, with the limits of Section 3 of `docs/design/slang-rhi.md` | Accepted without effect | Accepted without effect |

On CUDA, the two calls of `Submission` return `Unsupported` because `slang-rhi` offers no fence there, by the owner's decision that RKB-131 of `docs/design/slang-rhi.md` states. A Vulkan device without timeline semaphores answers them in the same way (RHI-90 of that design). On the backend `wgpu`, a method that records needs a `Batch`, which does not exist there, so only `Device::batch` can return the error.

`Batch::read_back` and `Batch::time` pass on the `Unsupported` that `slang-rhi` returns for a device without timestamps (RHI-96 and RHI-97 of that design). The table leaves this case out, because the recorded slang-rhi reports the feature on every device.

### 6.11. Bindless Resources on Each Backend

SLO-111. `Device::supports_bindless` MUST return what `DeviceInfo::bindless` of `slang-rhi` reports on the backend `rhi` (RHI-80 of `docs/design/slang-rhi.md`), and `false` on the backend `wgpu`. Where it returns `false`, `ResourceTable::new` MUST fail with `ErrorKind::Unsupported` before any call of the backend, with a message that names the feature and the adapter, so that a program learns the reason before it builds a table.

These are the outcomes of the other calls:

| Item | Backend `wgpu` | Backend `rhi` with the feature | Backend `rhi` without it |
| --- | --- | --- | --- |
| `ResourceTable` | An uninhabited type, as `Tlas` is | A `slang_rhi::ResourceTable` and clones of its entries | None exists |
| `Device::new` with `with_bindless_limits` | `Unsupported` | Opens the device with the counts | Opens the device, and the counts have no effect apart from the refusals of RHI-81 of that design |
| A kernel whose code uses the bindless heap | A rejected kernel, for which `Module::kernel` returns `Unsupported` | Runs | As on the backend `wgpu` |
| A render pipeline with such an entry point | `RenderPipeline::new` fails with `UnsupportedParameter` | Draws | `RenderPipeline::new` fails with `Unsupported` |
| A ray tracing pipeline with such an entry point | `RayTracingPipelineBuilder::build` fails with `Unsupported`, as for every pipeline | Runs | `RayTracingPipelineBuilder::build` fails with `Unsupported` |

Where the backend or the device cannot run a kernel or a pipeline that uses the bindless heap, `slango` MUST refuse that kernel or pipeline alone and load the rest of its module, as it does for an acceleration structure (Section 6.6, SLO-51), so that one shader does not make the others unusable. It refuses it before `slang-rhi` creates a pipeline (RHI-87 of that design).

`Device::new` returns `ErrorKind::InvalidArgument` for the counts that RHI-81 of that design refuses, and the documentation of `with_bindless_limits` states its maximums.

## 7. Loading a Module

### 7.1. Compile and Snapshot

SLO-5. `Device::load_module` MUST compile the module on the calling thread and copy into a layout snapshot the facts that the kernels need. On the backend `wgpu`, it MUST release every Slang object before it returns, because no Slang object then outlives the call or ties the module to the global session of the load (Section 11). The backend `rhi` keeps the objects that SLO-37 names instead. A link session keeps Slang objects on both backends (SLO-101).

The load reads the file as text and compiles it with `Session::load_module_from_source`, with the path of the file as the path of the module and the directory of the file as the first search path. A variant takes the source text and a module name instead of a path.

The session targets `CompileTarget::Spirv` with Slang's default layout, and sets `vulkan_use_entry_point_name(Toggle::On)` so that every message of wgpu names the Slang function (Section 3.2). The load generates one SPIR-V module for each entry point through `LinkedProgram::entry_point_code`.

The load follows these rules:

- `Device::load_module` takes the file stem as the module name, and the directory of the file, or `.` when the path has none, as the first search path. The directories of `DeviceOptions::search_paths` follow it in their order.
- `Device::load_module_from_source` takes the module name and the source text, sets only the search paths of the device, and gives Slang the path `{name}.slang`.
- A path that is not valid UTF-8, which Slang needs, gives `ErrorKind::InvalidArgument`. A file that cannot be read as text gives `ErrorKind::Io`, with the I/O error as the source error.
- `Module::diagnostics` returns the messages that Slang gave for a load that succeeded, such as its warnings. A module that `shader!` compiled has none on the backend `wgpu`, because Slang compiled it when the program was built.

For an `import`, Slang first takes a module that the session already holds under that name. Otherwise, it searches for a file in this order, on both backends:

| Load | Directories, in order |
| --- | --- |
| `Device::load_module`, `LinkSession::load`, or `LinkSession::load_as` with an absolute path | The directory of the file, then the search paths of the device. The working directory is not searched |
| The same loads with a relative path of a file in the working directory, such as `scale.slang` | The working directory, which is the directory of the file, then the search paths of the device |
| `Device::load_module_from_source` or `LinkSession::load_from_source` | The working directory, then the search paths of the device |

The load has two parts, so that a module compiled ahead of time loads through the same code (SLM-6 of `docs/design/slango-macros.md`):

- The compile reads the file, when there is one, compiles the module, and walks it into the layout snapshot with the SPIR-V of each entry point. It also returns the paths of the files that Slang read, which the load does not need. It releases every Slang object before it returns, so SLO-5 holds for it.
- The load creates the module on the device from the snapshot, with no call into Slang.

`Device::load_module` and `Device::load_module_from_source` compile and then load. `slango::__private::precompile_file` compiles a file with the same code as `Device::load_module`, and `slango::__private::load_embedded` loads a snapshot that it decodes on the backend `wgpu`, or compiles the embedded sources and loads them through the load of Section 7.6 on the backend `rhi` (Section 5.2 of `docs/design/slango-macros.md`).

SLO-6. The layout snapshot MUST hold only owned data and MUST be private to `slango`.

The data is the thread group size, the immediate size, the structures among the plain values, and, for each parameter, its parameter path, its kind, its set and binding, and whether the code uses it. Each parameter also holds either its element stride and element type, with the layout of a structure element, or the scalar type, shape, offset, and size of each plain value. The snapshot is the backend-neutral boundary of Section 6, and a public snapshot would freeze its shape.

The walk MUST follow the rules of Section 3.3, including the shift of global bindings for global plain values and the sum of `SubElementRegisterSpace` offsets for parameter blocks.

This answers Q-31 of the architecture design, and CQ-4 of `docs/design/slang-compiler.md`, for M3. It also makes Q-30 of the architecture design, and CQ-1 of `docs/design/slang-compiler.md`, unnecessary for M3, because no Slang object leaves `load_module`.

The snapshot holds one record for each compute entry point, and one for each vertex and fragment entry point (Section 7.4). The record of a kernel holds:

- The name of the entry point and its thread group size.
- Its bindings, sorted by set and binding, each with its parameter path and a usage flag. A binding is either a storage buffer with its access, read-only or read-write, its element stride, its element type, and its list `pointees`, or a uniform buffer with its size, its plain values, its pointers, and its handles. A pointer has its path and the size of its pointee, and a handle has its path, its type, and its list `pointees`.
- An optional block of immediates with its size, its plain values, its pointers, and its handles, as for a uniform buffer.
- The structures among its plain values, in the order of the walk, each with its parameter path and Slang name, such as `params` with `Params` and `params.inner` with `Inner`. The structure that is the element of a `ConstantBuffer<S>` or a `ParameterBlock<S>` is not one of them, because its fields are parameters of their own. These records serve the generator of `slango-macros`, and the runtime does not read them.

The walk reads the element type of a storage buffer from the element type layout from which it reads the stride, and the check of Section 9.3 reads it (SLM-5 of `docs/design/slango-macros.md`). An element type is one of these:

- A scalar or a vector of `bool`, `int`, `uint`, or `float`, with its number of components, 1 for a scalar.
- A scalar or a vector of another scalar type, such as `half2`, `double`, or `uint8_t4`, with the name that Slang gives it, such as `vector<half,2>`.
- A structure, with its Slang name, its size, and its fields, each with its name, its byte offset, and its type. A field type is a scalar, vector, matrix, or array of `bool`, `int`, `uint`, or `float`, a nested structure, a descriptor handle, or any other type with the name that Slang gives it, such as `half` or `Inner[2]`. A structure with a field of another type still loads.
- A descriptor handle, with the type of its resource as a `HandleType` (Section 8.9).
- A composite, which is a matrix, an array, or any other type that is neither a scalar, a vector, a structure, nor a handle. The snapshot records no name, size, or fields for it.

A `HandleType::Buffer` holds the access and the element stride of the buffer that the handle names, and the index of its element type in the list `pointees` of its parameter. The walk MUST describe each buffer type once in that list, because many handles can name one buffer type and a copy for each would double with every level of buffers. Each element type in the list MUST name only earlier ones, so that no type leads to itself and the work on a snapshot grows linearly with the list.

When Slang reports no type for the elements of a scalar or vector element, the load gives `ErrorKind::UnsupportedParameter`, as the walk's other checks for a missing answer of Slang do.

Each plain value has its parameter path, offset, size, scalar type, and shape. A shape is a scalar, a vector with its length, a matrix with its rows, columns, and row stride (SLO-46), or an array with its length, stride, and element shape. The walk flattens a structure into one plain value for each leaf, with a dotted path such as `params.scale`.

A constant buffer or parameter block that holds no plain value, pointer, or handle gets no uniform buffer.

The walk names parameters and records their usage by these rules:

- A field of a named `cbuffer` gets the path `Name.field`, such as `Arrays.c` for `cbuffer Arrays { float c[5]; }`, although the shader reads it as `c`.
- A parameter of the entry point has a path without a prefix, so `uniform float factor` has the path `factor`, as a global has.
- The unnamed uniform buffer of the global plain values has the empty path.
- The usage of a binding comes from the metadata of the entry point, through `Metadata::is_parameter_location_used` with the category that the type of the binding reports. When it reports `DescriptorTableSlot` or no register class, the walk passes that category with the set and binding, so the SPIR-V targets keep their usage. On DXIL, the walk passes the register class of the binding, which is one of `ShaderResource`, `UnorderedAccess`, `ConstantBuffer`, and `SamplerState`, with its index and space, because DXIL reports no `DescriptorTableSlot` and would otherwise read every binding as unused (Section 3.11). A plain value has the usage of the uniform buffer that holds it. The immediates carry no usage flag, so a call treats them as used.
- The outermost block of the parameters of the entry point is the immediates, also when its category is not `PushConstantBuffer`, because DXIL reports it as a constant buffer (Section 3.11).
- A kernel has at most one block of immediates, which is a push-constant block or the `uniform` parameters of its entry point. The walk rejects a second one that the kernel declares and does not use, with `ErrorKind::UnsupportedParameter`. Slang itself refuses a kernel that uses two push-constant blocks, with the error `E39033`, because Vulkan allows one for each entry point, so that load fails with `ErrorKind::Compile`.
- Beside the snapshot of a kernel, the walk records the place of each binding in the order of the bindings: whether it belongs to the parameters of the entry point, and whether its path passes through a structure that is a plain parameter or a field of one, rather than the element of a constant buffer or a parameter block. Only the backend `rhi` reads the places, and the encoding holds none (Section 9.6).
- The walk does not record the matrix layout mode, because every session of `slango` and of slang-rhi keeps the row-major layout (Sections 3.4 and 3.11). It records the row stride of each matrix as SLO-46 states.

SLO-46. The walk MUST record, for each matrix among the plain values, the stride between its rows that reflection reports for the target of the session, and marshalling MUST write row `r` of the matrix at its offset plus `r` times that stride, on both backends. The rule of Section 3.4, which derives the row stride from the extent of the matrix, holds for Slang's SPIR-V but not for DXIL, where the last row is not padded (Section 3.11). The shape of a matrix in the snapshot, and in its encoding, therefore holds its row stride.

Section 5.3 of `docs/design/slango-macros.md` states the version of the encoding, `ENCODING_VERSION`.

The walk reads the row stride from the type layout of the matrix, as the stride of the layout of its row vector, which `slang-compiler` reports (Section 3.11).

The walk supports these parameters and rejects every other with `ErrorKind::UnsupportedParameter`, whose text names the parameter and the kernel, the vertex entry point, or the fragment entry point:

| Parameter | Snapshot |
| --- | --- |
| `StructuredBuffer<T>`, `RWStructuredBuffer<T>` | A read-only or read-write storage buffer |
| `ConstantBuffer<S>`, `cbuffer`, global `uniform` plain values | A uniform buffer |
| `ParameterBlock<S>`, nested to any depth | Its bindings in its own set |
| `uniform` parameters of the entry point | The immediates |
| `bool`, `int`, `uint`, and `float` as scalars, vectors, matrices, and arrays of fixed length, including arrays of arrays | Plain values |
| A structure of supported values | One plain value for each leaf |
| A system value | Nothing (Section 3.3) |
| The textures and samplers of SLO-94 | A sampled texture, a storage texture, or a sampler (Section 8.1.4) |
| `RaytracingAccelerationStructure` | An acceleration structure binding (SLO-51) |
| `ByteAddressBuffer`, `RWByteAddressBuffer` | A read-only or read-write binding for a cooperative matrix (Section 8.6) |
| A pointer among the plain values, by a case of its own, because reflection gives it the kind `Pointer` and no scalar type | The parameter path of the pointer and the size of its pointee, in the list of pointers of its block (Section 9.15) |

Among the rejected parameters are every other resource, such as a `Texture1D` or `Sampler2D`, a plain value of another scalar type, such as `double`, an array of structures, of resources, or of pointers, and an array without a fixed length. A structure with a field that has no name, such as a `Tuple`, is rejected as well, because a call sets each field by its name. This includes a tuple of one element. The rejected arrays include arrays of arrays of a resource and a `ConstantBuffer` in an array of structures, so KB-16 of `docs/design/slang-compiler.md` and RKB-21 of `docs/design/slang-rhi.md` do not reach a user of `slango`. A failure of Slang to compile, link, or reflect the module is `ErrorKind::Compile`.

A structure that inherits loads, and the paths name its base `$base`, such as `t.$base.x`. On the backend `rhi`, a dispatch finds such a path through `find_offset` of `slang-rhi` (RHI-10 of `docs/design/slang-rhi.md`).

### 7.2. The Global Session for Each Load

SLO-7. On the backend `wgpu`, `Device::load_module` MUST create its own global session and release it before it returns. `slango` MUST keep no global session in a `static`, a `thread_local!`, or any hidden state, because CONC-4 forbids hidden library state. A device of the backend `rhi` holds its own global session as a field, which is no hidden state, and each load on it creates its own session from that global session (SLO-37).

The simplest form also has no state to invalidate or to clean up at thread exit.

The global session makes up most of the cost of each load, well over 100 ms (Section 3.6). That is acceptable for a program that loads a few modules once, and for the hot reload of a development tool after each save of a file, such as the example of Section 13.5.

SLO-7 therefore stays through M4. A caller-held compiler or a cache of global sessions becomes an open question again only when a later need, such as loading many modules, makes the cost matter.

### 7.3. Kernels and Pipelines

SLO-8. `Device::load_module` MUST create the shader module, the bind group layouts, and the compute pipeline of every compute entry point before it returns. It MUST fail as a whole when any of them fails, because every error of a module then surfaces at one call. The only exceptions are the kernels of this list. The load keeps each as a rejected kernel without creating it, `Module::kernel` returns its error, and the other kernels of the module load:

- A kernel that uses an acceleration structure on a backend or device that runs no ray queries, with the kind `Unsupported` (Section 6.6).
- The kernels that Sections 6.9 and 6.10 name, with the kind `Unsupported`.
- On the backend `wgpu`, a kernel that uses a read-write texture, with the kind `Unsupported` (SLO-98).
- On the backend `wgpu`, a kernel that uses more storage buffers than `max_storage_buffers_per_shader_stage` of the device, with the kind `InvalidArgument` and a message that names the count and the limit. The limit depends on the adapter, so one large kernel does not make the module unusable on a smaller device. The backend `rhi` checks no such limit, because slang-rhi reports none.
- A generic entry point without a specialization, with the kind `InvalidArgument` (SLO-106).
- A kernel that uses two parameters with one path, with the kind `InvalidArgument` (SLO-105).
- On a device of the type `Cuda` or `Cpu`, a kernel with a parameter that SLO-140 refuses, with the kind `UnsupportedParameter`.
- On a device of the type `Cuda` or `Cpu`, a kernel for which the search of SLO-140 ends with an error of its own, with that error, whatever its kind.
- On a device of the type `Cuda` or `Cpu`, a kernel whose pipeline `slang-rhi` refuses with the kind `Unsupported`, with the same kind and the error of `slang-rhi`. SLO-140 names the parameters that only `slang-rhi` refuses. An error of another kind fails the load.

Each creation costs under 1 ms (Section 3.6).

SLO-9. `slango` MUST create each shader module inside an error scope and MUST return a rejection by naga as `ErrorKind::UnsupportedShader`, with naga's text returned unchanged as the source error (Section 10), because the text names the construct that the user must change (Section 3.5). An error that wgpu reports to its uncaptured-error handler is lost to the caller.

The bind group layouts leave out every binding that the code does not use, which wgpu accepts (Section 3.3), so that the caller binds only what the kernel reads or writes. A kernel has one bind group layout for each set from 0 to the last set that holds a used binding, and a set between them with no used binding gets an empty layout. A parameter that the walk rejects fails the load with `ErrorKind::UnsupportedParameter` (Section 7.1).

The load checks SLO-18 before it creates the shader module of a kernel. It fails with `ErrorKind::Unsupported` when the kernel has immediates and the device lacks `Features::IMMEDIATES`, or when the reflected size of the immediates exceeds the device's `max_immediate_size`. Section 10 states how the load maps the errors of wgpu.

`Module::kernel` looks a kernel up by its Slang name and returns a reference to it. For a name that is no compute entry point of the module, it returns `ErrorKind::NotFound`. `Module::kernels` returns an iterator over the kernels in the order of their entry points in the source, without the rejected ones.

### 7.4. Vertex and Fragment Entry Points

SLO-20. `Device::load_module` MUST also record the layout snapshot and the SPIR-V of every vertex and fragment entry point, and MUST NOT create their shader modules or fail on their parameters. Otherwise a render entry point that `slango` rejects would make the kernels of its module unusable.

The load compiles every entry point as Section 7.1 states, with one SPIR-V module for each (Section 3.9), and ignores the entry points of other stages. The record of a vertex or fragment entry point holds its name, its stage, and its bindings and plain values as Section 7.1 defines them, with the usage of each binding from that entry point's metadata. The record of a vertex entry point also holds its vertex attributes.

A failure that belongs to one such entry point becomes the rejection on its record, and the load goes on (SLO-20). The rejection is `ErrorKind::UnsupportedParameter` for a parameter that the walk refuses. It is `ErrorKind::Compile` for a failure of Slang to reflect the entry point, report its metadata, or generate its SPIR-V, and `ErrorKind::InvalidArgument` for a generic entry point without a specialization (SLO-106) or an entry point that uses two parameters with one path (SLO-105). A rejection holds its kind, its detail, and the `Diagnostics` of Slang, which are empty when Slang reported none. `RenderPipeline::new` returns them as the error of Section 10, so `Error::diagnostics` gives the messages of Slang for a rejected entry point as for a failed load.

The rejection keeps the text of the messages and not the error of `slang-compiler`, because every call of `RenderPipeline::new` returns the record, and a precompiled module decodes it from bytes (Section 5.3 of `docs/design/slango-macros.md`).

A rejected record keeps no SPIR-V, and `RenderPipeline::new` returns its rejection.

The load skips an entry point whose name Slang cannot report. It fails as a whole only for a failure of the whole compilation or of a kernel that SLO-8 does not except, and compute kernels keep their pipelines at load (SLO-8).

SLO-21. The walk MUST record each vertex attribute of a vertex entry point with its parameter path, location, scalar type, component count, and usage, because the render pipeline builds its vertex layout from reflection alone and the draw checks each buffer against it.

The walk records the vertex attributes by these rules:

- It visits the parameters that `EntryPointLayout::parameter_layouts` returns with the category `VaryingInput`, and the fields of a structure, recursively.
- The parameter path is the dotted path from the parameter's name, such as `input.position` for the field `position` of the parameter `input`. A parameter that is not a structure has its own name as its path.
- The location is the sum of `offset(VaryingInput)` along the path (Section 3.9).
- A field without the category `VaryingInput`, such as `SV_Position`, `SV_VulkanVertexID`, or `SV_VulkanInstanceID`, is skipped (Section 3.9). That every other system value lacks the category is assumed (SOA-6).
- A `float`, `int`, or `uint` scalar, or a vector of 1 to 4 of them, is supported, and a vector of one component is an attribute like a scalar. Every other type, such as a matrix, an array, or a `bool`, is a rejection of the walk.
- The usage comes from `Metadata::is_parameter_location_used` with `ParameterCategory::VaryingInput`, space 0, and the location.

The walk records no varying and no output of the fragment entry point, because wgpu matches the varyings by location (Section 3.9). `SamplerState` and `SamplerComparisonState` reflect with the same kind, so the walk tells them apart by the name of their type (SLO-94).

### 7.5. Render Pipelines

`RenderPipeline::new` takes the module, the name of a vertex entry point, the name of a fragment entry point, and a `RenderPipelineOptions`, and returns a `RenderPipeline`. It is a constructor and not a method of `Module`, because it compiles shaders in the driver at every call, while `Module::kernel` only looks a kernel up.

A name that is no entry point of that stage gives `ErrorKind::NotFound`, as `Module::kernel` does (Section 7.3). Each call creates a new pipeline, and `slango` keeps no cache, because a cache is hidden state (CONC-4).

The fixed-function state of a render pipeline is this:

- The topology is always a list of triangles, and front faces are counter-clockwise, which is wgpu's default.
- `Blend::Replace` sets no blend state, and every colour channel is written.
- The depth test has wgpu's default stencil and bias state.
- The other primitive fields and the multisample state, with one sample, are wgpu's defaults.

These are the fields of `RenderPipelineOptions`, each with its default:

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `colour_format` | `ColourFormat` | `Rgba8Unorm` | The format of the colour target |
| `depth_format` | `Option<DepthFormat>` | `None` | `Some(DepthFormat::Depth32Float)` adds a depth test with the comparison `Less` and depth writes |
| `blend` | `Blend` | `Blend::Replace` | `Replace` writes the colour of the fragment entry point, and `Alpha` blends it over the target with wgpu's `BlendState::ALPHA_BLENDING` |
| `cull_mode` | `CullMode` | `CullMode::None` | `Back` discards the triangles that face away |
| `instance_attributes` | `Vec<String>` | Empty | The parameter paths of the vertex attributes that step per instance. Every other attribute steps per vertex. A path that names no vertex attribute gives `ErrorKind::InvalidArgument`, and a path of an attribute that the vertex entry point does not use is accepted and has no effect |

The step mode is an option of the pipeline, not of the draw, because wgpu fixes it when it creates the pipeline (Section 3.9).

The two format types keep a depth format out of the colour target and a colour format out of the depth target, so no check at run time is needed.

SLO-22. `RenderPipeline::new` MUST create both shader modules, the bind group layouts, the pipeline layout, and the render pipeline inside error scopes. It MUST fail as a whole, so that every error of a pipeline surfaces at one call, as SLO-8 requires for kernels.

`RenderPipeline::new` runs these checks in this order, before any call of wgpu, and returns the first failure with a message that names both entry points:

1. The vertex name, then the fragment name, names an entry point of that stage, otherwise `ErrorKind::NotFound`.
2. The record of the vertex, then of the fragment entry point, holds no rejection (Section 7.4), otherwise the kind of the rejection.
3. The vertex, then the fragment entry point, has no `uniform` parameters of its own and uses no acceleration structure, otherwise `ErrorKind::UnsupportedParameter` (SLO-23, SLO-51).
4. Each path of `instance_attributes` names a vertex attribute of the vertex entry point, otherwise `ErrorKind::InvalidArgument`.
5. Each vertex attribute has a vertex format (Section 8.2), otherwise `ErrorKind::UnsupportedParameter`. The walk records only attributes that have one.
6. The bindings of the two entry points merge, otherwise `ErrorKind::UnsupportedParameter`.
7. No two different parameters that the entry points use have one path, otherwise `ErrorKind::InvalidArgument`.

The pipeline merges the bindings of its two entry points, which share every global binding (Section 3.9), by a key that the backend chooses: set and binding on the backend `wgpu`, and set and binding with the scope and the parameter path on the backend `rhi` (Section 6.1). A key that both entry points report must describe the same parameter path and the same resource, or the merge fails. Each merged binding is visible to exactly the stages whose metadata reports it used.

Check 7 covers linked and ordinary modules. For example, `RenderPipeline::new` refuses a vertex and a fragment entry point that each use a constant buffer `p` of their own with a field `k`, because a draw could set the value `p.k` of only one of them and the other stage would read zero. A global parameter that both stages use is one parameter after the merge, so it passes the check.

A binding that neither stage uses gets no bind group layout entry, as Section 7.3 states for kernels. It stays known to the pipeline, so that a draw can accept and ignore an argument for it (Section 9.5). The bind group layouts cover the sets as Section 7.3 states for kernels.

The vertex state has one vertex buffer for each used attribute, in slots numbered from 0 in the order of locations. Each attribute sits at offset 0, with a stride equal to the size of its format, and the step mode `Instance` when `instance_attributes` names its path, otherwise `Vertex`. An unused attribute gets no vertex buffer (Section 3.9).

The backend `wgpu` returns `ErrorKind::UnsupportedParameter` for a used attribute with no vertex format, with the text of check 5, instead of leaving it out, because a missing attribute would shift the slots of the later ones (`crates/slango/src/wgpu_backend/render.rs`). Check 5 already refuses such an attribute, so the backend only repeats it.

Because each used attribute takes its own vertex buffer, the device's limit on vertex buffers bounds the attributes that a vertex entry point may use, and creation fails when it uses more. Section 10 states how the errors of creation map to kinds.

SLO-23. When check 2 finds no rejection, `RenderPipeline::new` MUST return `ErrorKind::UnsupportedParameter` for a vertex or fragment entry point with `uniform` parameters of its own, because their push constant blocks alias at offset 0 and wgpu sets immediates without a stage (Section 3.9).

The uniforms of a render pipeline are therefore global uniforms, constant buffers, and parameter blocks, and its pipeline layout has no immediates.

### 7.6. Loading on the Backend `rhi`

SLO-37. A device of the backend `rhi` MUST create one `slang_compiler::GlobalSession` and pass it to `slang_rhi::Device::new`, and MUST hold it for its whole life. Each load on that device MUST create a session of its own with `slang_rhi::Device::create_slang_session` (RHI-30 of `docs/design/slang-rhi.md`) or, under the option of SLO-86, with `create_slang_session_with`, in both cases with the search paths of Section 7.1, MUST compile the module in that session, MUST walk the reflection of the program linked in that session into the layout snapshot, and MUST keep the `slang_rhi::CompileSession`, the `slang_compiler::Module`, and the vertex and fragment entry points in the `Module` for the whole life of the `Module`. It MUST create every shader program through that `CompileSession`, and MUST set no target and no layout option itself.

This implements the owner's decision 6 of Section 4.6. A session of its own for each load makes a reload of a changed file, two files of the same stem on one device, and a changed imported file behave as on the backend `wgpu`, which one session for all loads of a device cannot do (Section 3.11). `create_slang_session` reproduces the target, the profile, the scalar layout, the row-major matrix layout, and the other settings with which slang-rhi creates its device session, so the code that a shader program gets is what the device session would give, and `slang-rhi` accepts a program of such a session through `CompileSession::create_shader_program` (RHI-30 of `docs/design/slang-rhi.md`). A test of that crate showed that the reproduced settings give the same layouts and code on Vulkan and with DXIL on WARP (Section 11.1 of that design).

The target is the one that the device runs, SPIR-V on Vulkan and DXIL on D3D12 (Section 3.11). This answers Q-36 of the architecture design: the backend `rhi` compiles to the target that slang-rhi chooses for each device type, and that answer leaves Q-23, the shader target of the backend `wgpu`, deferred as it was.

The Slang objects of a load have these lifetimes:

- The `Device` holds the global session, and every `Module` holds its `Device`, so the global session outlives every session made from it.
- The `Module` holds the `CompileSession` of its load, which holds the session, so a `Module` keeps the session of its load alive, with the entry points of its render records, because a render pipeline is created after the load from a vertex and a fragment entry point (Section 7.7).
- Each shader program of `slang-rhi` holds its linked program, so a `Kernel` or `RenderPipeline` keeps what it was created from even after its `Module` is dropped.
- When the last `Module`, `Kernel`, and `RenderPipeline` of a load are dropped, the session of the load is released. A program that reloads a shader therefore does not grow the memory of the device with each load.

One global session for each device replaces the global session for each load of SLO-7, so a load on the backend `rhi` creates a session but no global session, which costs less (Section 3.6).

The load on the backend `rhi` follows Section 7.1 with these differences:

- `Device::load_module` reads the file and loads it with `Session::load_module_from_source` in the session of the load, with the path of the file and the file stem as the module name, and with the search paths that the backend `wgpu` sets. Slang resolves an `import` of a sibling file relative to the path of the importing file (Section 7.1), so that `import` resolves on both backends.
- The walk runs on the `ProgramLayout`, the `EntryPointLayout`, and the metadata of target 0 of the program linked in the session of the load, so every offset, size, and stride in the snapshot is that of the device's target. The walk is a function of these reflection handles alone, so the backend reuses it, with the one change of the usage flag in the last item of this list.
- The snapshot holds no SPIR-V. The walk reads the metadata of each entry point, which makes Slang generate the code of the entry point for the target (Section 3.11), so the load generates code. On D3D12, a load therefore needs `dxcompiler.dll` as the creation of a pipeline does. Whether Slang reuses that code when slang-rhi creates the pipeline, or generates it a second time, is not verified, and only the cost depends on it.
- The usage flag of a binding comes from `Metadata::is_parameter_location_used` with the register class of the binding on DXIL, as Section 7.1 states. The backend `rhi` reads no set and no binding of the snapshot.
- The load walks every vertex and fragment entry point through the shared `layout::render_entry` with a generator of empty code, so a render record holds no code, and `UsableRender::spirv` is empty on this backend. The metadata of each entry point still generates code, as for a kernel. For each usable record, the module keeps a render entry point with its name, stage, `slang_compiler::EntryPoint`, places, and semantics (Section 6.1).
- Before any code generation, the walk of each vertex entry point looks for a vertex attribute without a semantic, through reflection without metadata. The first one that it finds makes the record a rejection of the kind `UnsupportedParameter` with the text "the vertex attribute `{path}` has no semantic, which slango with the feature `rhi` needs, because Direct3D 12 matches vertex attributes by semantic". The load succeeds, the other entry points and the kernels of the module stay usable, and `RenderPipeline::new` reports the rejection for that vertex entry point (check 2 of Section 7.5). On D3D12, Slang cannot generate DXIL for such an attribute (Section 3.11), so a check after the code generation would come too late and give `Compile`. The check runs on Vulkan too, so that one shader behaves alike on both platforms of the backend.
- On a D3D12 device, the metadata of DXIL reports every declared vertex attribute as used (Section 3.11). The private module `rhi_backend::varying` therefore compiles the vertex entry points that have attributes once more, for SPIR-V, in a session of the device's global session with the scalar layout, row-major matrices, the search paths of the load, and the macro `__D3D12__` defined, and replaces the usage of each vertex attribute with what that compile reports. It reads nothing else from that compile. It is skipped on Vulkan and when no vertex entry point has attributes, and it took about 11 ms for each load in a debug build on Linux. When that compile fails, every attribute keeps the usage of DXIL and counts as used, so a draw then needs a buffer for each. The session does not reproduce the capability options of the device session, so a shader that chooses its attributes for each target through a target switch could get another answer (SOA-13).

SLO-38. For each compute entry point, the load on the backend `rhi` MUST compose the module with that entry point alone, link it in the session of the load, and create its shader program and its compute pipeline before it returns. It MUST fail as a whole when any of them fails, with the exceptions of SLO-8. For a linked module, "the module" in this rule, in SLO-41, and in SLO-53 is the composition of SLO-103 without its entry points.

slang-rhi needs a program with exactly one compute entry point for each compute pipeline (Section 3.11), and creating every pipeline at load makes every error of a module surface at one call, as on the backend `wgpu`. The load maps the errors of `slang-rhi` as SLO-42 states.

Before it creates the pipeline of a kernel, the load checks that slang-rhi can address every used binding by name, and fails with `ErrorKind::UnsupportedParameter` for a resource inside a structure that is not the element of a constant buffer or a parameter block, and for a constant buffer whose element is not a structure (Sections 6.5 and 9.6). Unused bindings of these shapes load.

A kernel whose thread group exceeds the limits of the device fails to load. On the backend `rhi`, `Device::create_compute_pipeline` of `slang-rhi` refuses it before any call into slang-rhi (RHI-7 of `docs/design/slang-rhi.md`), because slang-rhi checks no thread group without its debug device, and a dispatch of such a pipeline broke the device so that every later read failed. The kind of the failure depends on the graphics API:

- On the backend `wgpu`, and on the backend `rhi` on Vulkan, the load fails with `ErrorKind::Backend`.
- On the backend `rhi` on D3D12, the load fails earlier with `ErrorKind::Compile`, because it generates DXIL when it walks the reflection (the list above), and the DXIL compiler refuses `[numthreads(2048, 1, 1)]`, over its limit of 1024 threads along an axis, before the check of `slang-rhi` is reached. WARP behaves this way too, so it is a difference of the graphics APIs and not a defect.

The `gpu` test of the load expects `Compile` on the backend `rhi` on Windows and `Backend` elsewhere, and checks that the device keeps working after the refusal.

The snapshot of a module from `slango::__private::load_embedded` on the backend `rhi` is the one that this load builds from the embedded sources (SLM-24 of `docs/design/slango-macros.md`). A build with `rhi` embeds no encoded snapshot.

### 7.7. Render Pipelines on the Backend `rhi`

SLO-41. On the backend `rhi`, `RenderPipeline::new` MUST run the checks of Section 7.5 in their order, and then the checks of this section, before any call into `slang-rhi`, MUST compose the module with the vertex and the fragment entry point, link it in the session of the load of the module, and create a shader program and a render pipeline of `slang-rhi` from it. The render pipeline MUST have the fixed-function state of Section 7.5, one vertex stream for each attribute that the vertex entry point declares, used or not, in the order of locations, and the options of `RenderPipelineOptions` mapped as this section states. It MUST fail as a whole, as SLO-22 requires.

The backend reuses the merge of the bindings, with the key of Section 6.1, and every check of Section 7.5, which read only the snapshot. The options map to the render pipeline of `slang-rhi` (RHI-26 of `docs/design/slang-rhi.md`) in this way:

| Option or state | Render pipeline of `slang-rhi` |
| --- | --- |
| Topology | A list of triangles |
| Front face | Counter-clockwise |
| `colour_format` | The format of the one colour target, by the mapping of Section 8.3 |
| `depth_format` | `Some(Depth32Float)` gives a depth test with the comparison `Less` and depth writes, and `None` gives no depth test |
| `blend` | `Replace` turns blending off and writes every channel. `Alpha` blends the colour with the source alpha and its inverse, and the alpha with one and the inverse source alpha, as wgpu's `BlendState::ALPHA_BLENDING` does |
| `cull_mode` | `None` or `Back`, with the same meaning |
| `instance_attributes` | The step of each vertex stream, per instance for a named attribute and per vertex otherwise |

Each used attribute sits at offset 0 of its own vertex stream, with the stride of its format and the step that `instance_attributes` gives it, as on the backend `wgpu` (Section 7.5), and the draw feeds that stream from the buffer of the attribute's slot. `slang-rhi` also needs the semantic name and index of each attribute, by which D3D12 matches it, and a stream for every attribute that the vertex entry point declares, used or not (RHI-26 of `docs/design/slang-rhi.md`, Section 3.11). The load reads the semantics from reflection into the render entry point of the module, outside the layout snapshot, which the backend `rhi` never encodes (Section 7.6).

By the owner's decision 7 of Section 4.6, the backend supplies the stream of an attribute that the shader declares and does not use, which the shared snapshot gives no slot. That stream has the attribute's own format, so that its numeric kind matches the input as `slang-rhi` requires, its semantic, the stride 0, and the step per vertex, and the device's buffer of 16 zero bytes feeds it. Every vertex or instance then reads the one attribute at the start of that buffer, which holds one attribute of every format, and the bound check of `slang-rhi` passes at any count (Section 3.11).

The zeros feed an unused attribute even when the draw gives a buffer for it, because the shader never reads it and a given buffer can be shorter than the count, which the shared checks accept. The device creates the buffer on the first draw that needs it and keeps it. On Vulkan, the Khronos validation layer reports only the performance warning `WARNING-Shader-OutputNotConsumed` for such a stream.

`RenderPipeline::new` reports the rejection of a vertex entry point that has an attribute without a semantic among the checks of Section 7.5 (Section 7.6). After those checks, `RenderPipeline::new` on the backend `rhi` runs these checks and returns the first failure with a message that names both entry points:

1. Each vertex attribute has a semantic, otherwise `ErrorKind::UnsupportedParameter` that names the attribute. The load has already refused such an entry point, so this check repeats it.
2. The declared attributes number at most the limit of vertex streams of the device and at most `slang_rhi::MAX_VERTEX_STREAMS`, which is 16, and the input elements, one for each location from 0 to the highest declared location, number at most the limit of vertex input elements of the device (RHI-26, RHI-29 of `docs/design/slang-rhi.md`), otherwise `ErrorKind::InvalidArgument`.
3. slang-rhi can address every used binding of both entry points, otherwise `ErrorKind::UnsupportedParameter`, by the rule that the load applies to a kernel (Section 7.6). The render records are not checked for it at load.

`slango` runs these checks before the call, so that `slang-rhi`, which refuses the same cases with its own kind `InvalidArgument`, is not reached with them, and the kind is not the `Backend` of SLO-42. A failure of slang-rhi to create the program or the pipeline maps by SLO-42 with the detail "for `v` and `f`, slang-rhi cannot create the render pipeline", where `v` and `f` are the names of the entry points.

The render pipeline is created from the module, the vertex entry point, and the fragment entry point, composed in that order in the session of the load and linked, through `CompileSession::create_shader_program` and `Device::create_render_pipeline`. A resource or a block among the parameters of a render entry point is bound as on the backend `wgpu`: the draw writes it into the entry point object of its stage, `entry_point(0)` for the vertex and `entry_point(1)` for the fragment entry point, in the order of the composition. A `gpu` test covers a texture and a sampler among the parameters of the fragment entry point, on Vulkan and on WARP.

`uniform` parameters of a render entry point stay rejected by SLO-23 on both backends, so that one shader behaves alike on both, although the backend `rhi` could set them through the entry point objects.

### 7.8. Ray Tracing Entry Points and Pipelines

SLO-52. On the backend `rhi`, `Device::load_module` MUST record every entry point of the ray tracing stages `RayGeneration`, `Miss`, `ClosestHit`, `AnyHit`, `Intersection`, and `Callable`, with its name, its stage, and the bindings and plain values of its global parameters by the walk of Section 7.1, and MUST NOT fail on them. The walk MUST skip the parameters of the categories `RAY_PAYLOAD`, `HIT_ATTRIBUTES`, and `CALLABLE_PAYLOAD`, which are the payload and attributes that the stages pass to each other and no program sets. A ray tracing entry point with `uniform` parameters of its own or a parameter of the category `SHADER_RECORD` MUST become a rejected record, which `RayTracingPipelineBuilder::build` reports with `ErrorKind::UnsupportedParameter`, so that the rest of the module stays usable, as SLO-20 requires of a render entry point. On the backend `wgpu`, the load ignores the entry points of these stages, as it ignores every entry point of a stage that it does not run (Section 7.4).

The parameters of an entry point of a ray tracing stage would be the local root arguments of its shader record, which the shader table of `slango` does not write (SLO-54), so the walk rejects them instead of dropping them. The global parameters, which every stage of the pipeline shares, are set by name on a `Trace` (SLO-55).

As built, the walk reads the categories of the type layout of each parameter of such an entry point and walks none of them:

- A parameter whose categories are all among the three skipped ones passes.
- Any other parameter makes the record a rejection, whose message calls it a `uniform` parameter of its own and advises a global parameter. The walk does not tell a `uniform` parameter from one of the category `SHADER_RECORD`, so one message covers every such parameter.

The walk also refuses two kinds of global buffer, whether or not the entry point uses the buffer, because a trace writes neither. The load on CUDA accepts a file with such a buffer (run):

- A buffer of the category `SHADER_RECORD`, such as a `[[vk::shader_record]] cbuffer`, which it refuses as a buffer of the shader record.
- A push-constant buffer of such an entry point, which it refuses as a push-constant buffer. Without that refusal, the buffer would land among the immediates of the walk, which a trace does not write. `RenderPipeline::new` refuses a vertex or fragment entry point whose walk holds immediates in the same way, with `ErrorKind::UnsupportedParameter` (SLO-23).

The walk checks the parameters from reflection alone before it reads the metadata, because the metadata generates the code of the entry point for the target and could fail on a refused parameter first, as it does for a vertex attribute without a semantic (Section 7.6). The ffi snapshot `ray_tracing_scalar_spirv` of Section 13.8 shows the records of every stage, the skipped payload, attributes, and callable data, and the rejection. Every binding of a usable record is a global parameter, so its place has no scope of an entry point.

`layout::walk_program` takes the records of these stages as an optional output. The backend `rhi` passes a vector and gets the record of each entry point with its position among the entry points of the program. The load on the backend `wgpu` and the second compile of Section 7.6 pass none, so their walk reads no metadata of a ray tracing stage.

Both compiles of `precompile_file` collect the records, with every binding taken as used (SLM-27 of `docs/design/slango-macros.md`).

The module keeps every record, usable or not, in the shared list from which `RayTracingPipelineBuilder::build` reads, and the backend `rhi` keeps the Slang entry point and the places of each usable record beside it.

SLO-53. `RayTracingPipeline::builder(module: &Module) -> RayTracingPipelineBuilder<'_>` MUST return a builder with these methods, each of which takes and returns the builder: `ray_generation(name: &str)`, `miss(name: &str)`, `callable(name: &str)`, `hit_group(group: HitGroup)`, `max_payload_size(bytes: u32)`, `max_attribute_size(bytes: u32)`, and `max_recursion(depth: u32)`, whose default is 1. M23 adds `flags` and `built_in_intersection` (Section 8.8.3). `RayTracingPipelineBuilder::build(self) -> Result<RayTracingPipeline>` MUST check, before any call into `slang-rhi`, every condition of this list, and MUST fail when one does not hold, with `ErrorKind::NotFound` for a name that is no entry point of its stage and with `ErrorKind::InvalidArgument` for every other condition, with a message that names the entry point, the hit group, or the setter:

- The builder has at least one ray generation shader, and each name of each list is used once in that list.
- Each name of a ray generation, miss, or callable shader is an entry point of the module of that stage, and each hit group has a name that no other hit group has and at least one entry point, each an entry point of the module of the stage of its place.
- `max_payload_size` and `max_attribute_size` were called. The payload size is at least 4 and a multiple of 4, and the size of hit attributes is from 4 to 32 and a multiple of 4.

The builder MUST pass the recursion to `slang-rhi` unchecked, by the owner's decision 7 of Section 4.8, and the documentation of `max_recursion` MUST state that a depth above the limit of the device is not valid use of the graphics API, which neither crate detects (RHI-38 of `docs/design/slang-rhi.md`).

After the checks of the list, `build` MUST do these steps. It MUST fail as a whole, and each error of `slang-rhi` maps by SLO-42.

- Fail with the kind of the rejection when a named entry point is a rejected record (SLO-52, SLO-140, Section 7.15).
- Merge the global bindings of every named entry point by the key of the backend `rhi` (Section 6.1), with the conflict check and message of the merge of a render pipeline.
- Create the pipeline in the session of the load. It composes the module with every named entry point, links the program, and creates the shader program, the ray tracing pipeline with the hit groups in the order of the builder (RHI-38), and the shader table of SLO-54 (RHI-39).

The builder mirrors the hit group descriptor of slang-rhi, by the owner's decision 1 of Section 15.17 of the architecture design: `HitGroup::new(name: &str)` with `with_closest_hit(name: &str)`, `with_any_hit(name: &str)`, and `with_intersection(name: &str)`. A hit group of triangles names a closest-hit or any-hit entry point, a hit group of boxes also names its intersection entry point, and one of spheres or linear swept spheres takes a built-in intersection (SLO-137), which the geometry decides and no check can see before a trace.

As built, `build` runs the checks in this order: the lists and the sizes, which need no record, then the feature of Section 6.6, then the names against the records, then the rejected records, and then the merge. Besides the conditions of SLO-53, `build` refuses those of SLO-136 and SLO-137 and the three of this list, each with `ErrorKind::InvalidArgument`. slang-rhi refuses the first two of the list itself, so `slango` checks them first to give `InvalidArgument` rather than the kind `Backend` of a refusal of slang-rhi (SLO-42). slang-rhi does not detect the third:

- A hit group has a name that is not empty and holds no NUL byte, among the checks that need no record.
- A hit group does not take the name of an entry point of the pipeline, because on Vulkan the entry point would shadow the group in slang-rhi (Section 11.5 of `docs/design/slang-rhi.md`). The check reads the named entry points, so it runs with the checks of the names.
- The lists do not name one name in two stages. Slang accepts two overloaded functions of one name with different stages, such as a miss and a closest-hit entry point named `shade`, and records each, as the ffi test `one_name_of_two_ray_tracing_stages_gives_a_record_for_each_stage` shows. slang-rhi finds the entry points of its hit groups and of its shader table by name alone, as the exports of Direct3D 12 do. A probe on the NVIDIA adapter ran the miss entry point where the hit group named the closest-hit entry point, while lavapipe ran neither. Such a pipeline is not valid use of the graphics API, so the builder refuses it.

The checks of the names compare each name with the records of its stage, so a miss entry point named where a callable one belongs fails as a name that the module lacks for that stage.

The pipeline composes each named entry point once, in the order in which the ray generation, miss, and callable lists and then the hit groups first name it, so one closest-hit entry point can serve several hit groups. The snapshot keeps the stage and the name of each composed entry point, and the backend `rhi` keeps the stage beside each usable entry point and finds it by both, as it finds the entry points of a render pipeline. The merge of the bindings is the generic merge of the module `render`, `merge_keyed`, which the merge of a render pipeline also calls, with one visibility for every entry point, so a merged binding is used when any named entry point uses it. On the backend `rhi`, its key is the key of a global binding of Section 6.1, and on the backend `wgpu` the set and the binding, which no build reaches there.

The payload size and the size of hit attributes have no default, by the owner's decision 8 of Section 4.8, because Slang reflects neither (Section 3.12), and a default smaller than the payload of a shader is not valid use of D3D12, which `slango` could not detect. A program states both, and the documentation of both setters says that a value smaller than the largest payload or attribute structure of the named entry points breaks valid use. Reflection cannot derive them to check the stated sizes, as the probe of Section 3 of `docs/design/slang-rhi.md` found. Under the owner's decision 3 of Section 15.17 of the architecture design, a builder on the backend `wgpu` runs the checks of this rule that need no record of an entry point, which are the counts of the lists and the sizes, and then returns `ErrorKind::Unsupported` (Section 6.6).

SLO-54. Each `RayTracingPipeline` MUST own one shader table, created from the lists of its builder, in which the ray generation shaders, the miss shaders, the hit groups, and the callable shaders each keep the order of the calls of the builder that added them. The documentation of each method of the builder MUST state that the position of a miss shader is its index for `TraceRay`, that the position of a hit group is its index in the table, which the offset of an instance and the contribution of a ray select, and that the position of a callable shader is its index for `CallShader`.

A program that names its hit groups in the builder needs no second list of the same names, so `slango` offers no shader table of its own, by a choice of the design. A program that needs two tables for one pipeline builds two pipelines. The table writes no shader record, because the walk rejects every local parameter (SLO-52).

### 7.9. Loading on the CUDA and CPU Device Types

SLO-61. On a device of the type `Cuda` or `Cpu`, the load of the backend `rhi` MUST record every binding of the walk as used and MUST NOT read the metadata of an entry point for the usage. It MUST record every vertex and fragment entry point as a rejection of the kind `Unsupported` without generating its code, and on a device of the type `Cpu` it MUST record no entry point of a ray tracing stage, as the backend `wgpu` does (SLO-52). Apart from the search of SLO-140, every other step of Section 7.6 MUST stay as it is.

The targets of these device types, PTX and host-callable, carry no usage in their metadata, which reports every binding as unused, so a load that read it would bind nothing (Section 3.13). Taking every binding as used is the reading that keeps a kernel correct: the call then sets and binds every parameter that the kernel declares, and SLO-14 requires every one of them to be set. The cost is that a program sets a parameter that its kernel does not read, and that the checks of Section 7.6 for the shapes that slang-rhi cannot address refuse such a parameter also when it is unused. Section 6.5 states both.

Without the metadata, the walk generates no code on these device types, so the code of a kernel is generated once, when slang-rhi creates its pipeline. The exception is a kernel that declares a handle, or a buffer or a pointer that can hide one, which compiles twice unless SLO-140 refuses it. The walk reads its use of the bindless heap from the metadata of the program of all entry points (`link_all`), `create_kernels` links another program for the kernel alone, and Slang keeps generated code for each linked program. On the CPU, a module of seven kernels, two of them of this kind, ran `g++` 9 times instead of 7. Reading the metadata from the program of the kernel in `create_kernels` would save the second compile, but the walk would have to hand over what it found about handles, which it does not do.

A render entry point cannot be compiled for either target, and its code generation failed the whole load (Section 3.13), so the load records it as a rejection and generates nothing for it, and the kernels of the module stay usable, which a `gpu` test of Section 13.10 confirms on both device types. The rejection holds the refusal of `check_rendering` of the device, so `RenderPipeline::new` reports the text of SLO-60. The CPU device has no ray tracing, so its load skips those entry points, while the CUDA device with OptiX records them as Section 7.8 states, from the walk without the metadata, and `RayTracingPipelineBuilder::build` checks them there.

The walk of a program takes where it reads the usage as an argument, the metadata or nowhere, and the load of the backend `rhi` chooses it from the device type. A kernel that declares an acceleration structure becomes a rejected kernel by its bindings, before the creation of its pipeline (SLO-60), because neither device type offers ray queries, and every binding counts as used. Its record comes from reflection, which needs no code generation. A kernel that calls `TraceRayInline` directly never reaches the walk, because Slang refuses the module at its load, while one that reaches the call through an interface can reach the walk on PTX and is rejected there (Section 3.13).

SLO-140. On a device of the type `Cuda` or `Cpu`, `slango` MUST refuse a kernel, the generated kernel of a function, and a ray tracing entry point with `ErrorKind::UnsupportedParameter` when RHI-110 of `docs/design/slang-rhi.md` refuses one of its parameters, used or not. The load itself MUST succeed, and `Module::kernel`, the call of the `Function`, and `RayTracingPipelineBuilder::build` MUST return the error, so the entry points without such a parameter stay usable. A global parameter belongs to every entry point of its module.

RHI-110 gives the reasons and the parameters that stay accepted. The messages of `slango` MUST give the same advice as RHI-110. `slango` runs a search of its own before any call into `slang-rhi`, so that the kind and the text are those of `slango`. Two of the refused parameters pass that search, so `slang-rhi` refuses them with the kind `Unsupported` (SLO-8): a `Tuple` with an `Optional` or another `Tuple` behind more than 8 links, whose name the search does not read, and an array in memory to which a link gives the length 0. For a ray tracing entry point, the search covers the global parameters only, because SLO-52 already rejects every other one that a program could set.

The walk MUST run the search before it asks for the metadata of an entry point, and MUST NOT ask for it when the search finds such a type. The metadata needs generated code, which Slang cannot generate for some of these parameters, and in a kernel this would fail the load of the whole module. A refused entry point therefore needs neither generated code nor a C++ compiler or NVRTC.

The search does not find the forms that Section 11.6.7 of that design lists. The section "Trust in shaders on the CPU and CUDA" of the crate documentation MUST name them as a duty of whoever loads the shader. The section "Pointers in a shader" MUST list the refused types with what to declare instead, and MUST state that no call sets a `TensorView`, which stays accepted as a parameter.

A call fails at its dispatch when a parameter is a structure with a `TensorView` and a plain value but no pointer or handle, such as `struct { float a; TensorView<float> v; }`. `slango` writes that structure as a whole, and `set_data` of `slang-rhi` refuses bytes that cover a `TensorView`. This was read in the code and not run.

### 7.10. Functions of a Module

A generated kernel is a second Slang module that imports the user's module, so both must be in one Slang session that lives as long as the module.

SLO-66. On the backend `wgpu`, a `Module` MUST keep its source text, name, path, and search paths, and MUST create the global session and the session of its functions only at the first `Module::function`. A module whose functions nobody asks for then loads as Section 7.1 states, at the same cost, and keeps no Slang object.

The load makes the kept path and search paths absolute, so that a later change of the working directory does not change the files that the lookup reads. When one of them cannot be made absolute or is not UTF-8, such as when the working directory cannot be read, all stay as the load got them.

On the backend `wgpu`, the first lookup loads the user's module again from the kept text, with the settings of Section 7.1. On both backends, the first lookup that passes the checks of both names in SLO-67 links the module, and every later lookup reuses that program. A load or a link that fails is not kept, so the next lookup tries again.

The first `backward` creates a second session from the same global session, with the option of SLO-65, and loads the module there once more.

Slang reads the imported files again at each of the two loads. A file that changed in between gives functions of its new text, or fails the lookup or the first `backward` with `Compile`. The documentation of `Module::function` and of `backward` states this.

The option belongs to a session, and one session for both routes would send primal kernels through slang-glslang as well.

On the backend `rhi`, a `Module` already keeps its session and its Slang module (SLO-37), and functions use both. This includes a module whose source `slango-macros` embedded. On the backend `wgpu`, such a module holds an encoded snapshot and no source, so `Module::function` fails with `ErrorKind::Unsupported`.

SLO-67. `Module::function` MUST read the signature by reflection into owned data and MUST refuse, before any code is generated, a function that no call could serve. It fails with `ErrorKind::NotFound` when the module itself declares no function of the name, with `ErrorKind::InvalidArgument` for every other fault of the name of the function or of the module, and with `ErrorKind::UnsupportedParameter` for a type:

- The name is one or more identifiers joined by `::`, such as `energy` or `Noise::value`. It names a function of the module itself, which is its file and what the file includes with `__include`.
- Exactly one candidate for the name belongs to the module itself. It is not generic, not an entry point, and not a member of a type without the modifier `Static`. A candidate belongs to the module when the outermost parent of its declaration is the declaration of the module, compared by identity and not by name (SLC-44 of `docs/design/slang-compiler.md`).
- Every parameter, and the return type unless it is `void`, has a type of the table below, where a `bool` is allowed for an `in` parameter only, and no parameter has the name of a global parameter. The error for such a name has the kind `UnsupportedParameter`, because a call could not tell the two apart.
- Reflection reports a name for every parameter, because a call sets its arguments by name. A parameter without one fails with the kind `UnsupportedParameter`. Slang itself names a parameter that the source leaves unnamed, such as `SLANG_anonymous_0`, so a function with one passes the lookup.
- A parameter marked `inout`, or both `in` and `out`, is an `inout` parameter.
- Slang reports a result type for the function. A function without one fails with the kind `UnsupportedParameter`.
- The name of the module holds no double quote and no line break and does not end in a backslash, because the import of SLO-69 cannot write such a name (Section 3.14). This check runs before that of the function's name, and the message of its error names the module and not the function.

The immediate parent of a function's declaration decides whether the function is a member of a type (Section 3.14):

| Kind of the parent | Function |
| --- | --- |
| `Module` or `Namespace` | Free function |
| `Unsupported`, and the looked-up name is one identifier | Free function directly in an included file |
| `Unsupported`, and the looked-up name holds `::` | Member of an `extension`, an `interface`, or a class |
| Any other kind, such as `Struct` | Member of a type |

These consequences follow from what reflection reports (Section 3.14):

- A forward declaration and its definition are two candidates, so the lookup refuses the function.
- An array of length 0 is refused, because Slang reports that length for `float x[]`.
- A function marked only `[numthreads]` counts as an entry point.
- The global parameters of a function, which a call sets by name, include those of imported modules, and a `cbuffer` counts under its own name.

Functions of the core module, such as `step`, `lerp`, and `sign`, and functions of imported modules can share the name, and the rule passes over them. A program reaches a function that the rules refuse through a wrapper function in Slang with one signature.

| Slang type | Trailing dimensions of a tensor | Plain value |
| --- | --- | --- |
| `float`, `int`, `uint` | None | Yes |
| `bool`, for an `in` parameter only | No tensor | Yes |
| A vector of `N` components, from 1 to 4, of `float`, `int`, or `uint` | `[N]` | Yes |
| A matrix of `R` rows and `C` columns, each from 2 to 4, of `float`, `int`, or `uint` | `[R, C]` | Yes |
| An array of fixed length `N` of a type above other than `bool` | `[N]`, then those of its element | Yes |

A result and an `out` or `inout` parameter need a tensor, so a `bool` can only be an `in` parameter. Structures, textures, samplers, buffers, and tensors as parameters are refused, and a function reaches such data through the global parameters of its module.

An array has no maximum length, but a kernel with a large one compiles slowly (Section 3.14).

Two kinds of function pass the lookup, and their first call fails with `Compile` and the diagnostics of Slang:

- A function that is not `public`, in a file with a `module` declaration or an access modifier. In any other file, `import` reaches every function.
- A function whose name and signature a function of an imported module shares, when that makes the call of the generated kernel ambiguous.

Reflection does not report that a parameter is marked `__ref` or `__constref`. `slango` passes such an argument as an `in` argument, so what the function writes to a `__ref` parameter is lost. The documentation of `Module::function` states the two cases above, the cost of large arrays, `__ref`, and the default values, which reflection does not report, so a call sets every parameter.

### 7.11. The Kernel Cache

SLO-68. A module MUST keep each generated kernel in a cache under its signature and MUST reuse it for every call with an equal signature. The signature MUST hold everything that the generated text depends on and that can differ between two calls of one module, and nothing else, because a missing part would run the wrong kernel and an extra part would compile without need. It holds these parts:

- The name of the function.
- The mode, primal or backward.
- For each `in` parameter, whether it is a tensor or a plain value. A tensor adds the list of its call dimensions, and in `backward` whether a gradient is bound.
- For each `out` or `inout` parameter, one of three states: absent, a tensor without a gradient, or a tensor with a gradient. A tensor adds the list of its call dimensions.
- The call rank, and whether a result or, in `backward`, a cotangent is bound.

Outside `backward`, a gradient counts as absent. In `backward`, an `out` tensor without a gradient counts as absent, although it still shapes the call.

The list of call dimensions of a tensor gives the dimension of the call for each of its leading dimensions (SLO-72). The key does not record whether `map` or the default alignment gave the list, so a `map` that equals the default alignment uses the same kernel.

The rank of a result or a cotangent is not in the signature, because the host pads its strides with 0 up to the call rank. Sizes, strides, offsets, and values travel in the constant buffer, so a loop over data of changing size compiles once. The types of the parameters follow from the function and need no part of their own.

The cache belongs to the module and is shared by the `Function` values from it, which hold the module. It drops no kernel before that. A generation that fails enters nothing, so the next call tries again and reports the same error.

### 7.12. Generated Code

The generator is a pure function to Slang text. Its inputs are the name of the module, the signature of the function, the key of the call, and the limit of the device on groupshared memory in bytes, which is absent on the CPU device (SLO-76). It uses no Slang object, so unit tests cover it without a device.

SLO-69. Generated code MUST keep these rules, so that it runs on every backend and never collides with the user's module:

- Every name that it declares begins with `slango_`, and it names arguments by position. A user's module MUST NOT declare a name with this prefix, or the generated code can fail with `Compile` as ambiguous.
- Each generated module has the name `slango_generated_<n>` and the path `slango_generated_<n>.slang`, with a number that the session never uses twice, because Slang refuses a second module of one name with another source and fails an assertion when two modules share a path (Section 3.14).
- It imports the user's module with the string form, `import "<name>";`, where the name is the one under which the session loaded the module, inserted as it is, because Slang takes a backslash in it literally (Section 3.14). The lookup refuses a name that ends in a backslash (SLO-67). That form also serves a file name that is no identifier.
- The entry point is `slango_main`, never `main` (RKB-15 of `docs/design/slang-rhi.md`).
- All its plain data sits in one `ConstantBuffer` of a structure, and it declares no global `uniform`, so its layout does not depend on the global parameters of the user's module.
- It reads, writes, and adds the elements of an array dimension in a loop, because a statement for each element would make the text grow with the array.
- It contains no `continue` and no `dot` of integers, which the validated path does not run (Section 3.5).
- `slango_Arguments` holds no array whose innermost elements are not 16 bytes, because on Metal a kernel reads such an array, and every field after it, from the wrong places (NKB-3 in Section 3.5).

Each size, offset, and stride is therefore a scalar field, such as `shape0` and `a0_stride1`. A plain array travels as an array of four-component vectors, one for each scalar or vector element, and the host pads each vector with zeros. The kernel reads the components that it needs, such as `.xy`.

A matrix travels as an array of its rows in the same form, because naga rejects a matrix whose rows have two components in a uniform buffer (Section 3.5). A `bool` travels as a `uint` that the kernel compares with 0. The structure is written with the offsets of the walk (SLO-13), so the layout of each target needs no rule.

This illustration is the primal kernel for `energy(float3 v, float weight)` of Section 13.3 in a call of rank 2, with both arguments as tensors and a result. The one leading dimension of `v` aligns with the last dimension of the call:

```slang
import "energy";

struct slango_Arguments
{
    uint count;
    uint row;
    uint shape0;
    uint shape1;
    uint a0_offset;
    uint a0_stride0;
    uint a0_stride1;
    uint a1_offset;
    uint a1_stride0;
    uint a1_stride1;
    uint r_offset;
    uint r_stride0;
    uint r_stride1;
};

ConstantBuffer<slango_Arguments> slango_arguments;
StructuredBuffer<float> slango_a0;
StructuredBuffer<float> slango_a1;
RWStructuredBuffer<float> slango_r;

[shader("compute")]
[numthreads(64, 1, 1)]
void slango_main(uint3 slango_id : SV_DispatchThreadID)
{
    uint slango_rest = slango_id.y * slango_arguments.row + slango_id.x;
    if (slango_rest >= slango_arguments.count)
        return;
    uint slango_i1 = slango_rest % slango_arguments.shape1;
    uint slango_i0 = slango_rest / slango_arguments.shape1;

    uint slango_p0 = slango_arguments.a0_offset + slango_i1 * slango_arguments.a0_stride0;
    uint slango_s0 = slango_arguments.a0_stride1;
    float3 slango_v0 = float3(slango_a0[slango_p0], slango_a0[slango_p0 + slango_s0], slango_a0[slango_p0 + 2 * slango_s0]);

    uint slango_p1 = slango_arguments.a1_offset + slango_i0 * slango_arguments.a1_stride0 + slango_i1 * slango_arguments.a1_stride1;
    float slango_v1 = slango_a1[slango_p1];

    uint slango_pr = slango_arguments.r_offset + slango_i0 * slango_arguments.r_stride0 + slango_i1 * slango_arguments.r_stride1;
    slango_r[slango_pr] = energy(slango_v0, slango_v1);
}
```

The strides of a tensor cover its leading and then its trailing dimensions. The host writes the stride 0 for a leading dimension of size 1, so a stretched dimension needs no code of its own and no part of the signature.

The last dimension of the call varies fastest. In a call of rank 3, the indexes are `slango_rest % shape2`, `slango_rest / shape2 % shape1`, and `slango_rest / shape2 / shape1`, from the last to the first, and a higher rank continues the pattern. The first index needs no remainder, so the kernel declares `shape0` and never reads it.

In a primal kernel, these names carry the position of an argument as `<i>`, or `r` for the result:

| Name | Meaning |
| --- | --- |
| `slango_p<i>` | Position of the first scalar of the argument or the result in its tensor |
| `slango_s<i>` | Stride of the components of a vector or of the columns of a matrix |
| `slango_w<i>` | Stride of the rows of a matrix |
| `slango_e<i>` | Position of one element of an array, inside the loops over its dimensions |
| `slango_v<i>` | Value of the argument. `slango_vr` holds a result that is not a scalar, and a scalar result has no variable |

The index of the loop over the array dimension `n` is `slango_k<n>`.

The second illustration is the whole backward kernel, on a GPU target, for this function of the module `blend`:

```slang
[Differentiable]
float blend(float w, inout float y, out int n)
{
    n = int(y);
    float mixed = w * y;
    y = y * y;
    return mixed;
}
```

The call has the rank 1. `w` is a tensor of rank 0 with a gradient, `y` is a tensor of rank 1 with a gradient, `n` is unset, and `cotangent` is set:

```slang
import "blend";

struct slango_Arguments
{
    uint count;
    uint row;
    uint shape0;
    uint a0_offset;
    uint g0_offset;
    uint a1_offset;
    uint a1_stride0;
    uint g1_offset;
    uint g1_stride0;
    uint r_offset;
    uint r_stride0;
};

ConstantBuffer<slango_Arguments> slango_arguments;
StructuredBuffer<float> slango_a0;
RWStructuredBuffer<uint> slango_g0;
StructuredBuffer<float> slango_a1;
RWStructuredBuffer<float> slango_g1;
StructuredBuffer<float> slango_gr;

groupshared uint slango_at_g0[64];
groupshared float slango_sum_g0[64];

void slango_add_g0(uint slango_at, float slango_value)
{
    uint slango_old = slango_g0[slango_at];
    for (;;)
    {
        uint slango_seen;
        InterlockedCompareExchange(slango_g0[slango_at], slango_old, asuint(asfloat(slango_old) + slango_value), slango_seen);
        if (slango_seen == slango_old)
            break;
        slango_old = slango_seen;
    }
}

void slango_merge_g0(uint slango_l)
{
    uint slango_at = slango_at_g0[slango_l];
    if (slango_at == 0xffffffff)
        return;
    for (uint slango_k = 0; slango_k < slango_l; slango_k++)
        if (slango_at_g0[slango_k] == slango_at)
            return;
    float slango_sum = 0;
    for (uint slango_k = slango_l; slango_k < 64; slango_k++)
    {
        if (slango_at_g0[slango_k] == slango_at)
        {
            slango_sum += slango_sum_g0[slango_k];
        }
    }
    slango_add_g0(slango_at, slango_sum);
}

[shader("compute")]
[numthreads(64, 1, 1)]
void slango_main(uint3 slango_id : SV_DispatchThreadID, uint slango_l : SV_GroupIndex)
{
    uint slango_rest = slango_id.y * slango_arguments.row + slango_id.x;
    slango_at_g0[slango_l] = 0xffffffff;
    if (slango_rest < slango_arguments.count)
    {
        uint slango_i0 = slango_rest;

        uint slango_p0 = slango_arguments.a0_offset;
        uint slango_pg0 = slango_arguments.g0_offset;
        float slango_v0 = slango_a0[slango_p0];
        float slango_z0 = (float)0;
        var slango_d0 = diffPair(slango_v0, slango_z0);

        uint slango_p1 = slango_arguments.a1_offset + slango_i0 * slango_arguments.a1_stride0;
        uint slango_pg1 = slango_arguments.g1_offset + slango_i0 * slango_arguments.g1_stride0;
        float slango_v1 = slango_a1[slango_p1];
        float slango_z1 = slango_g1[slango_pg1];
        var slango_d1 = diffPair(slango_v1, slango_z1);

        uint slango_pr = slango_arguments.r_offset + slango_i0 * slango_arguments.r_stride0;
        float slango_c = slango_gr[slango_pr];

        bwd_diff(blend)(slango_d0, slango_d1, slango_c);

        slango_g1[slango_pg1] = slango_d1.d;
        slango_sum_g0[slango_l] = slango_d0.d;
        slango_at_g0[slango_l] = slango_pg0;
    }
    GroupMemoryBarrierWithGroupSync();
    slango_merge_g0(slango_l);
}
```

The parts of the kernel follow these rules:

- Each offset and each stride is a `uint` field of its own, such as `a1_stride0`, because `slango_Arguments` holds no array of scalars (SLO-69).
- A gradient and a cotangent have an offset and strides of their own, because each is a tensor of its own. An argument tensor of rank 0 and its gradient have no strides. The strides of a result or a cotangent always cover the call rank, then the trailing dimensions.
- The groupshared values of a gradient that is not a scalar have a second dimension, and `slango_sum` in the merge function is then an array of the same length (SLO-76).
- The position 0xffffffff marks an invocation past the end of the call. No element has it, because a buffer holds at most 2^32 - 1 elements (Section 8.5).
- The pair of an `inout` argument starts with the cotangent as its derivative and ends with the gradient, which replaces the cotangent. The primal value is not written.
- The derivative takes no argument for an `out` parameter that is `no_diff` or of an integer type, such as `n`, nor a cotangent for a return value of such a type. An argument without a derivative, such as a `no_diff` one, goes in as its value. A differentiable `out` parameter takes its cotangent instead of a pair, and a differentiable plain value gets a pair whose derivative the kernel discards.
- The zero of a scalar, a vector, or a matrix is the cast of 0 to its type, such as `(matrix<float, 2, 3>)0`, and the zero of an array is its empty initializer, `{}`.

The kernel above runs on every GPU target, D3D12 included (Section 3.14). On host-callable code, the kernel has no groupshared memory, no barrier, and no merge. It calls `slango_add_g0` directly after the derivative, and the function holds one plain addition.

The device type and the bound of the groupshared memory are fixed for the device of a module, so neither needs a part in the signature of SLO-68.

A generated kernel takes the path of a kernel of the user from there: the walk of Section 7.1, or of Section 7.6 on the backend `rhi`, reads its bindings, and the call writes them with the marshalling of Section 9.2.

The gradient of an `in` argument is a `RWStructuredBuffer<uint>` on every target, the CPU included, over a buffer of `f32`. The call passes that buffer as one of `uint`, so the element check of Section 9.3 runs for it as for every other binding.

The gradient of an `out` or `inout` argument is a buffer of `float`, and the cotangent of the return value is the buffer `slango_gr`. An `out` tensor without a gradient has no binding, because `backward` neither reads nor writes it.

These alternatives were considered:

- Text that includes or repeats the user's source puts two entry points or helpers of one name into one module, which Slang refuses.
- Slang's generics and a fixed library of kernels would generate less text, but they give one kernel no list of buffers whose number depends on the call.
- Offsets and strides as constants in the text would give faster kernels, and one compile for each size.

### 7.13. Loading With `slang.neural`

SLO-86. With the feature `neural`, `DeviceOptions` MUST have the field `neural: bool`, `false` by default. On a device opened with `true`, each load MUST create its session with the experimental features of Slang through `Device::create_slang_session_with` (RHI-56 of `docs/design/slang-rhi.md`), and MUST load the embedded text of SLO-85 into that session under the module name `slang/neural` before it loads the user's module. The load of the kernel of `Adam` (Section 9.14) is the exception: it MUST create its session as Section 7.6 states and MUST NOT load the embedded text, which the kernel does not use. On a device opened with `false`, every load MUST stay as Section 7.6 states.

The option belongs to the device, because it is a cost and a loosening of Slang's checks that a program chooses once. It adds the load of the module to every load of a program's module on that device, 0.7 to 7 s in the probes (Section 3.15), whether or not the shader imports the module. A program that uses `slang.neural` for one shader opens a second device for it.

A program imports the module as Slang documents it, with `import slang.neural;`. The option `ExperimentalFeature` also lets the shader use every other experimental part of Slang, which the documentation of the field states.

The layers run where a pointer parameter does (Section 9.15):

| Device type | Layers | Backward pass of a layer |
| --- | --- | --- |
| Vulkan, CUDA | Yes | Yes |
| CPU | Yes | Fails with `ErrorKind::Compile` (KB-11 of `docs/design/slang-compiler.md`) |
| D3D12 | No | No |

`Device::new` MUST return `ErrorKind::Unsupported` for `neural: true` on D3D12, with a message that names the option and Direct3D 12, before it opens the device. No layer could run there, so the error comes before the cost.

When Slang refuses the embedded text, the load fails with `ErrorKind::Compile` and a message that names `slang.neural`, not the user's module. This can only follow a change of the recorded Slang, and a `gpu` test finds it (Section 13.13).

These alternatives were rejected:

- A precompiled module loads in about 0.2 s, but it is 5.5 MB and works with one Slang only, and a build script would have to run Slang to make it.
- A search path into the clone of `slang-src` needs no build script, but the program would then depend on a directory of the build machine.
- A copy of the files in the package would diverge from the recorded Slang.

### 7.14. Loading Into a Link Session

SLO-101. A `LinkSession` MUST create one Slang session with the settings of a load on its device, which are the target, the search paths, and `slang.neural` (Sections 7.1, 7.6, and 7.13), and MUST keep that session with its modules until the last handle is dropped. A module whose session was gone could not be imported or linked any more. On the backend `wgpu`, the link session also owns the global session of its Slang session, which is no hidden state (SLO-7).

A load runs only the front end of Slang and creates nothing on the device, so an error of a user module appears before any pipeline exists. The memory of a session grows with each module and each link. A program that loads many versions of its user modules, such as an editor, replaces its session from time to time to free that memory.

- `load(path)` reads a file, and the module name is the file stem. When the session already imported the file, the name is the one that Slang gave that module, such as `my_shapes` for an `import my_shapes;` that found `my-shapes.slang`.
- `load_from_source(name, source)` takes text. The module can import every module that the session already holds, by name.
- `load_as(name, path)` reads a file and gives the module another name, so that a program can load a changed file into the same session.

Slang accepts one module for each path (Section 3.14), so `slango` gives Slang a path with a number in the file name, such as `stripes (2).slang`, in these cases:

- Every `load_as`.
- A `load` of a file whose earlier load failed.
- A `load_from_source` or a load of an embedded module (SLM-40 of `docs/design/slango-macros.md`), when a file has its path or the session loaded a module of another name with that path. The path of a `load_from_source` is `{name}.slang`.

The diagnostics of Slang show the numbered path. The directory is unchanged, so an import of a file beside it resolves.

SLO-102. A load under a name that the session holds MUST return the module of that name when the text is the same. When the text differs, `slango` MUST fail with `ErrorKind::InvalidArgument` and a message that names `load_as` and a new session as the ways out. When Slang refuses the text for any other reason, `slango` MUST fail with `ErrorKind::Compile` and the messages of Slang for that text, also when an earlier text of the name failed.

`slango` compares the text with that of its own earlier load of the name. For a name that it has not loaded, it takes Slang's error E38202 to mean that the session holds another text. Such a name belongs to a module that Slang loaded through an import, to Slang's core module `core`, or in some cases to a module whose load failed on an import.

`slango` does not replace the module, because modules loaded earlier can have imported the old text.

A session keeps the first text of every file that a module includes or imports. `load_as` of a changed file therefore still sees the old text of a changed include or import, and such a change needs a new session. So does the correction of an error in an imported file, because neither the corrected file nor its importer then loads in the old session, not even through `load_as` (Section 3.16).

A program also opens a new session after a load that failed on an import of a module that does not exist, because of KB-22 of `docs/design/slang-compiler.md`.

An error of a user module names the module and carries the diagnostics of Slang, so that a program can show them to the user who wrote it.

### 7.15. Linking

SLO-103. `LinkSession::link` MUST compose exactly the listed modules, in the order of the list, with their entry points, specializations, and type conformances. It MUST fail with `ErrorKind::InvalidArgument` for an empty list, for a module of another session, and for a module that the list holds twice.

`slango` adds no imported module on its own. The list decides which `export` a link-time type takes and which entry points the result has, so a module that joined without being listed could change both unseen. An imported module works without being listed, and its entry points are then not in the result.

The documentation of `link` states what the order and the list decide:

- A type or constant declared `extern` needs no option. The program lists the module that exports it.
- Of two modules that export one symbol, the later one in the list wins, without a message from Slang (Section 3.16).
- A program lists every module whose types a specialization names. Otherwise, the link can fail or abort the process (KB-21 of `docs/design/slang-compiler.md`).

SLO-104. `slango` MUST look up each type name of the options in the layout of each listed module on its own, and MUST compare the types that it finds by identity. In a layout of all modules, Slang returns nothing for a name that two modules declare, so the user would read that the type does not exist (Section 3.16). The lookup has these outcomes:

| Types found | Result |
| --- | --- |
| None | `ErrorKind::NotFound`, with the name of the type and the names of the modules searched |
| One, in one or more modules | That type |
| Two or more different ones | `ErrorKind::InvalidArgument`, with the advice to put the types into namespaces |

A generic type over two unrelated modules, such as `Coat<Wood>` with `Coat` from one and `Wood` from the other, is found in neither of them. The link that worked listed a third module, which imports both and declares a `typealias` of the specialized type, such as `public typealias CoatWood = Coat<Wood>;`. No run shows whether the two imports are enough without the `typealias`.

Type names are trusted input, and an invalid one can end the process (KB-3 and KB-28 to KB-30 of `docs/design/slang-compiler.md`).

A type that does not implement the interface that the link needs gives `ErrorKind::Compile` with a message that names both. Slang adds diagnostics for a specialization and none for a type conformance.

SLO-105. `slango` MUST check the specializations, the global arguments, and the selected entry points before it generates code, because Slang accepts a missing type argument and two entry points of the same name and stage without a message (Section 3.16):

- A `Specialization` names an entry point of a listed module, otherwise `NotFound`. Of the entry points with that name, exactly one is generic, and the number of type names is the number of its type parameters, otherwise `InvalidArgument`.
- The generic parameters of that entry point are types. A value parameter, such as `let N : int`, gives `InvalidArgument`. A program chooses a value through an `extern static const` that another module exports.
- The number of names in `with_global_arguments` is the number of global parameters that Slang specializes in the listed modules, otherwise `InvalidArgument`, also when the options give no name. The names follow the order of the parameters. The parameters of a module that is only imported do not count, so the program lists each module with a `type_param`.
- No two entry points of the result have the same name in the same stage, otherwise `InvalidArgument`. The same name in different stages is allowed, as in an ordinary load, and so is a shared name in a stage that the load does not record. Mesh and amplification are such stages, and so are the ray tracing stages on the backend `wgpu` and on the CPU device.
- The new name of a `Specialization` is not empty, and no name of the options holds a NUL byte, otherwise `InvalidArgument`.
- `with_entry_points` names entry points of the result by their new names, otherwise `NotFound`. Without it, the link compiles every entry point.

The count includes each global parameter of an interface type, which `slango` does not support. Without an argument for it, the link fails with `InvalidArgument`, and with one it fails with `UnsupportedParameter`.

In a load and in a link, `slango` MUST keep a rejected record of the kind `InvalidArgument` for an entry point that uses two parameters with one path, such as a global `uniform float x` and a `uniform float x` of its own. In a link, it MUST also keep one for an entry point that uses at least one of several global parameters with one name. The other entry points stay usable. Without the rejection, a call could set only one of the parameters and succeed, while the entry point reads zero from another.

Both backends refuse such a kernel before they create its pipeline, because a pipeline that fails would fail the whole load or link. They report the repeated path or name before a resource that the device or the backend refuses, because the program can correct the name. Render and ray tracing entry points are refused when their pipelines are created. A record that the walk already rejected keeps its rejection, so a ray tracing entry point with a `uniform` parameter of its own stays `UnsupportedParameter` (SLO-52).

For a link, `slango` counts the names of the global parameters in the reflection of the linked program, which includes those of imported modules. On both backends, the name decides and not the path, because slang-rhi finds a parameter by its name and would reach the first of two structures even for a field that only the second one has.

The rule also refuses entry points that would lose no value:

- The usage of a global `uniform` value is known only for the whole block of such values (Section 7.1). An entry point that uses one of them is therefore refused when any of them has a repeated name in a link, or the path of another parameter that the entry point uses.
- On the device types `Cuda` and `Cpu`, every parameter counts as used (SLO-61), so every entry point of a link with a repeated name is refused. This was observed on the CPU device and on CUDA with an NVIDIA RTX 4070. A kernel with a parameter of its own that has the path of a global one is refused too, as a test on the CPU device checks.
- An entry point with a resource `x` of its own is refused when the link has two global parameters named `x`, even if it uses neither.

`Device::load_module` does not report an entry point that uses only one of two global parameters with one name, from two imported modules. The entry point can then read zero from it. Section 7.5 states the check across the two entry points of a render pipeline.

By a reading of the registers in the generated HLSL, RKB-2 of `docs/design/slang-rhi.md` also applies to a link on D3D12. When one listed module has a `ConstantBuffer` and another has a global `uniform`, a kernel that uses the constant buffer fails the whole link, as it fails an ordinary load. Under the condition that RKB-2 states, the link succeeds and the kernel reads the values of another constant buffer without an error. Neither was run for a link.

Each `Specialization` adds one entry point, under the name of the generic one or that of `with_name`. One hit shader can therefore appear in a ray tracing pipeline once for each material.

SLO-106. `Device::load_module` and `LinkSession::link` MUST NOT fail for a generic entry point without a specialization. They MUST keep a rejected record of the kind `ErrorKind::InvalidArgument`, with a message that says to specialize the entry point, for a kernel, a render entry point, and a ray tracing entry point. Slang would fail with an internal error that names no cause, and the other entry points of the module would be lost with it.

A module that `slango-macros` embedded has no such record on the backend `wgpu`, because the encoded snapshot holds none. `Module::kernel` therefore returns `NotFound` for a generic kernel there.

SLO-107. `slango` MUST fail with `ErrorKind::InvalidArgument` when two type conformances of a link to the same interface have the same explicit identifier, because Slang reports it only when it generates code. `slango` MUST compare the interfaces by identity, as SLO-104 does for types, because the name of one interface can be written in several ways. The documentation of `TypeConformance::with_id` MUST state that `createDynamicObject` with an identifier that no conformance has runs one of the types without an error, because no check on the host sees the identifier that a shader computes.

An unresolved `extern` symbol gives `ErrorKind::Compile` with the E45001 of Slang. For a kernel, the link fails. For a vertex, fragment, or ray tracing entry point, the error becomes the rejection of its record (Sections 7.4 and 7.8). On a CUDA device, the load generates no code for a ray tracing entry point (Section 7.9), so the link succeeds and the pipeline fails with `Compile` when it is built. This was observed for a closest-hit shader on OptiX.

SLO-109. A `LinkSession` MUST keep each `Module` that it linked, under the modules in their order and the options, and MUST return it again for an equal link. A program that switches between materials then creates the pipelines of each combination once. The kept modules live as long as the last handle of the session.

### 7.16. Linked Modules on Each Backend

SLO-108. On both backends, the walk MUST take the name of an entry point from its name override in reflection. The name that reflection gives is that of the source, so two renamed specializations would otherwise share one name. The session of the backend `rhi` MUST keep the option `vulkan_use_entry_point_name` off, because slang-rhi asks Vulkan for an entry point named `main` (Section 3.16). The session of the backend `wgpu` keeps it on, as Section 7.1 states.

On the backend `wgpu`, a linked `Module` holds a layout snapshot and no Slang object, as after an ordinary load. On the backend `rhi`, it keeps the session as SLO-37 states, together with what SLO-103 composes.

On Direct3D 12, the second compile of Section 7.6 does not run for a linked module, because it compiles one source and not a composition. Every declared vertex attribute then counts as used, so a draw needs a buffer for each.

`Module::function` of a linked module returns `ErrorKind::Unsupported` on both backends. A generated kernel imports one module by name (SLO-69), which does not carry the other modules and the options of a link.

## 8. Buffers

SLO-10. A call MUST accept as the element type `T` of a bound `Buffer<T>` only the types of a sealed trait whose byte representation equals the std430 layout of the matching Slang element type without padding. Each such type MUST have a test that checks its size against the stride that reflection reports, because a Rust type with another layout would place every element after the first at a wrong offset (Section 3.4).

The sealed trait is `Element`, and it holds exactly these types, whose strides the test of SLO-10 checks against reflection (Section 3.3):

| Rust type | Slang type | Stride in bytes |
| --- | --- | --- |
| `f32`, `i32`, `u32` | `float`, `int`, `uint` | 4 |
| `[f32; 4]`, `[i32; 4]`, `[u32; 4]` | `float4`, `int4`, `uint4` | 16 |
| From M21, each handle of Section 5.11 | The `DescriptorHandle` of Section 8.9 | 8 |
| `DispatchArguments` | A structure with three fields of the type `uint` (SLO-123) | 12 |
| `DrawArguments` | A structure with its four fields | 16 |
| `DrawIndexedArguments` | A structure with its five fields | 20 |

None of these types has the stride of a larger matrix, such as the 64 bytes of `float4x4`. A buffer of such matrices, bound or behind a handle, therefore fails the check of the stride (Section 9.3). The program wraps the matrix in a shader structure instead and uses the Rust struct that `slango-macros` generates for it.

A further type joins `Element` only with the test of SLO-10. A call or a draw compares `T` with the element of its parameter as Section 9.3 states.

`Element` is a subtrait of `BufferElement`, the sealed trait of everything that a `Buffer<T>` can hold (Section 8.2). Both have blanket implementations for every type that implements the hidden trait `slango::__private::StructElement`, which the structs that `slango-macros` generates implement (SLM-8 of `docs/design/slango-macros.md`). The traits stay sealed for users (API-8), because the hidden trait is not part of the API.

Such a type has no test of SLO-10. The generated code asserts its size and field offsets against Slang's layout instead (SLM-18 of that design).

A buffer of such a type binds only to a structure (Section 9.3). Such a type implements neither `Value` nor `VertexElement`, so a program that gives one to `set` or as a vertex buffer does not compile.

Each of these traits has a `diagnostic::on_unimplemented` message that names what the trait holds and what to write instead, so the compiler reports a wrong type in terms of the shader.

The size of a buffer is its length times the stride. Elements and the scalars of plain values (Section 9.2) are written little-endian, and elements are read the same way. These rules settle the creation of a buffer and its contents:

- `Buffer::from_slice` creates a buffer that holds a copy of a slice, and `Buffer::zeroed` creates one of a given length whose bytes are zero.
- A buffer has the usages `STORAGE`, `COPY_SRC`, `COPY_DST`, `VERTEX`, and `INDEX`, the last two for the draw (Section 8.2).
- A buffer of length zero is allowed, and `read` returns it as an empty vector without work on the GPU. A call rejects it as an argument (Section 9.3).
- An element of 0 bytes gives `ErrorKind::InvalidArgument` from `Buffer::from_slice` and `Buffer::zeroed`. No built-in element has 0 bytes, but a wrong implementation of `StructElement` with a stride of 0 would otherwise make `Buffer::read` panic.
- `Buffer::write` replaces all elements by those of a slice of the same length, after every dispatch submitted before and before every later one. Another length gives `ErrorKind::InvalidArgument`. The write takes the path of `Tensor::write` (SLO-79), so a loop can load new input without a new buffer.

SLO-11. `Buffer::read` MUST block until every dispatch submitted before it has finished and MUST return the elements as a `Vec<T>`, because a caller must not observe a partial result.

A blocking read is the only synchronization that `slango` offers on both backends. From M22, the backend `rhi` also offers the completion of a batch (SLO-124) and results that do not block (SLO-125). The blocking read copies the buffer to a staging buffer, maps it, and blocks the calling thread until the device has finished.

### 8.1. Textures and Samplers

SLO-24. The walk MUST accept the textures and samplers of SLO-94 in every stage. It MUST reject every other texture or sampler kind, including `Sampler2D`, with `ErrorKind::UnsupportedParameter`, because only these are in the supported set of parameters (Section 7.1).

This is the walk's own check of that set and no screen for a defect of naga (Section 1.6).

The snapshot records each texture and sampler as SLO-94 states, with its parameter path, set, binding, and usage. The backend builds the layout entries of Section 3.9, visible to the compute stage in a kernel and as Section 7.5 states in a render pipeline. The setters `texture` and `sampler` are in Sections 9.1 and 9.5.

One-dimensional textures, textures with several samples, rasterizer-ordered textures, and elements of other types, such as `half`, stay rejected. On the backend `wgpu`, a subscript of a texture fails as Section 3.5 states.

These rules settle textures, and Sections 8.1.1 to 8.1.6 add those of M20:

- `Texture::from_pixels` takes a device, a size `[width, height]`, a `ColourFormat`, and a slice of `[u8; 4]` pixels in rows from the top, in the byte order of the format. `Texture::zeroed` takes a device, a size, and a `TextureFormat`, and creates a texture whose bytes are zero, as `Buffer::zeroed` does for a buffer.
- `ColourFormat` has the formats `Rgba8Unorm`, `Rgba8UnormSrgb`, `Bgra8Unorm`, and `Bgra8UnormSrgb`, `DepthFormat` has `Depth32Float`, and `TextureFormat` has all five. M20 adds formats (Section 8.1.1). Each of the first two converts into a `TextureFormat`, and the conversion back fails with `ErrorKind::InvalidArgument` for a format of the other kind.
- A texture of a colour format has the usages `TEXTURE_BINDING`, `COPY_SRC`, and `COPY_DST`, and `RENDER_ATTACHMENT` when its format is a `ColourFormat` that the device can draw into and its shape is `D2` or `D2Array`. A `Depth32Float` texture has `RENDER_ATTACHMENT` and `TEXTURE_BINDING`, so it is a depth target that a shader can sample.
- A width or height of zero, a size over the device's limit, or a number of pixels other than the width times the height gives `ErrorKind::InvalidArgument`.
- Every texture has one sample.
- `Texture::size` and `Texture::format` return the size and the format.
- `Texture::read` returns the pixels of level 0 of a 2D texture whose format has 4 channels of 8 bits as a `Vec<[u8; 4]>` in rows from the top, in the byte order of its format, and blocks as `Buffer::read` does (SLO-11). It gives `ErrorKind::InvalidArgument` for a `Depth32Float` texture, even a wrapped one with `COPY_SRC`, and for a texture without `COPY_SRC`.

These rules settle samplers. `Sampler::new` takes a device and a `SamplerOptions`, whose fields are these:

- `filter`: A `FilterMode`, `Nearest` by default or `Linear`, for magnification and minification.
- `address_mode`: An `AddressMode`, `ClampToEdge` by default, `Repeat`, or `MirrorRepeat`, for every axis.

SLO-97 adds the mip filter, the anisotropy, the range of levels, and the comparison.

The module `slango::wgpu_30` has `texture`, which returns a reference to the wgpu texture of a `Texture` (SLO-31), and `texture_from_view`, which wraps a wgpu texture view of a device, such as the view of a surface texture, as a `Texture` (SLO-4). No function returns the view of a `Texture`. `texture_from_view` takes the size, format, and usages from the viewed texture through `TextureView::texture` (read, wgpu 30.0.2).

`texture_from_view` gives `ErrorKind::InvalidArgument` for a format that `TextureFormat` lacks. It does the same for a texture that is not two-dimensional with one sample, one mip level, and one array layer, so that `size` and `read` describe what a kernel samples.

It does not check which device the view belongs to. A call, a draw, a read, or a write that needs a usage that such a texture lacks gives `ErrorKind::InvalidArgument`.

#### 8.1.1. Shapes and Formats for M20

SLO-90. `Texture::new(device, &options)` and `Texture::from_data(device, &options, data)` MUST create the texture that a `TextureOptions` describes. They MUST fail with `ErrorKind::InvalidArgument` for an extent, a count of layers, or a count of mip levels of 0 or above what the device or the shape allows, and with `ErrorKind::Unsupported`, naming the format and the use, when the device lacks one that the options ask for. The one other case is a Vulkan device of the backend `rhi` that does not support `D32Float` as a depth target. `slang-rhi` returns `InvalidArgument` there (RHI-23), which SLO-42 maps to `ErrorKind::Backend`, the kind that `1.0.0` gave. Every level of a new texture MUST have defined contents, because a shader could otherwise read old GPU memory: `Texture::new` fills every level with zeros, and `Texture::from_data` fills level 0 of every layer from `data` and every other level with zeros.

`TextureOptions` is `#[non_exhaustive]` with private fields, and these functions build it:

| Function | Texture |
| --- | --- |
| `new_2d([width, height], format)` | A `Texture2D` |
| `new_2d_array([width, height], layers, format)` | A `Texture2DArray` |
| `new_3d([width, height, depth], format)` | A `Texture3D` |
| `new_cube(edge, format)` | A `TextureCube` |
| `new_cube_array(edge, cubes, format)` | A `TextureCubeArray` |
| `with_mip_levels(n)`, `with_all_mip_levels()` | The same texture with `n` mip levels, or with every level down to one texel. The default is one |
| `with_storage()` | The same texture for a read-write parameter as well |

`Texture::shape` returns a `TextureShape`, which is `D2`, `D2Array`, `D3`, `Cube`, or `CubeArray`. `extent` returns `[u32; 3]`, `layers` counts 6 for each cube, and `mip_levels` returns the count of levels. `size` keeps returning the width and the height, and `Texture::zeroed` and `Texture::from_pixels` keep creating a 2D texture with one level.

`TextureFormat` gains the formats of the table in RHI-60 of `docs/design/slang-rhi.md` under the same names, and the block-compressed ones when `slang-rhi` has them. `ColourFormat` gains the normalized and the floating-point ones only. A draw into integers would need clear values of its own, which `Draw::clear` does not have. `Texture::from_pixels` MUST fail with `ErrorKind::InvalidArgument` for a `ColourFormat` that does not have 4 channels of 8 bits, because its pixels are `[u8; 4]`.

A depth texture is a 2D texture with one mip level and without storage, and other options with `Depth32Float` give `ErrorKind::InvalidArgument`. It can be sampled, and its depths cannot be written or read by the program.

`Device::format_support(TextureFormat) -> Result<FormatSupport>` reports the uses of a format as the flags of RHI-66 of that design, on both backends. It names `SAMPLED` and `STORAGE` what `slang-rhi` names `SHADER_RESOURCE` and `UNORDERED_ACCESS`. It leaves out `RENDER_TARGET` and `BLEND` for the formats of integers, because no `ColourFormat` has integers. On the backend `wgpu`, no format has `STORAGE`. `RenderPipeline::new` MUST return `ErrorKind::Unsupported` for a colour format that the device cannot draw into, or cannot blend with `Blend::Alpha`.

#### 8.1.2. Data of a Texture

SLO-91. The element type of the data of a texture MUST be a type of the sealed trait `TextureElement`, and `Texture::from_data`, `Texture::write_level`, and `Texture::read_level` MUST fail with `ErrorKind::InvalidArgument` when it does not match the format, because data of another type would reach the GPU as wrong numbers without an error. This table states which elements match which formats:

| Elements | Formats |
| --- | --- |
| `u8`, `[u8; 2]`, `[u8; 4]` | The formats of 1, 2, and 4 channels of 8 bits |
| `u16`, `[u16; 2]`, `[u16; 4]` | `R16Uint` and the floating-point formats of 16 bits, whose values are given as their bits |
| `u32`, `[u32; 2]`, `[u32; 4]` | The formats of unsigned integers of 32 bits, and `u32` also for the packed bits of `R11G11B10Float` |
| `i32`, `[i32; 4]` | `R32Sint`, `Rgba32Sint` |
| `f32`, `[f32; 2]`, `[f32; 4]` | The floating-point formats of 32 bits |

The trait also holds `[i32; 2]`, which no format takes yet. The type `f16` would need a new dependency, so 16-bit floating-point values are their bits.

These calls move data, each with the texels in rows from the top and the slices of a 3D texture from the first:

- `from_data` takes level 0 of each layer, one layer after the other.
- `write_level(level, layer, data)` replaces one level of one layer, after every dispatch and draw submitted before and before every later one.
- `read_level(level, layer)` returns one level of one layer as a `Vec<T>` and blocks as `Buffer::read` does (SLO-11).

A level or a layer that does not exist, data of another length, a depth format, and texels for which the host has no memory give `ErrorKind::InvalidArgument`. `Texture::read` gives the same kind for every texture that Section 8.1 does not let it read. For a texture of another shape or colour format, the message names `read_level`. The message does not name it for a depth texture or for one without the usage for a copy, because `read_level` refuses these as well.

#### 8.1.3. Mip Levels

SLO-92. `Texture::level(n) -> Result<Texture>` MUST return a handle of mip level `n` of the same texture with all its layers, and MUST fail with `ErrorKind::InvalidArgument` when the level does not exist. The handle is a `Texture` with one mip level, whose extent is that of the level and whose level 0 is level `n`. A program can therefore bind it, read it, write it, and draw into it like any texture, and `Call`, `Draw`, `Trace`, `FunctionCall`, and the generated code need no method for it.

On a CUDA device, the call MUST fail with `ErrorKind::Unsupported` for a texture of the shape `Cube` with several mip levels, because `slang-rhi` refuses the view of one level there (RHI-66 of `docs/design/slang-rhi.md`). `write_level` and `read_level` still work for such a texture, and a kernel reads its levels through the whole texture.

SLO-93. `Texture::generate_mip_levels(&self) -> Result<()>` MUST compute each level from the level before it with a linear filter, and MUST submit the work without waiting. slang-rhi has no such helper (Section 11.10.8 of `docs/design/slang-rhi.md`). The shape decides how `slango` computes a level:

| Texture | How |
| --- | --- |
| 2D and 2D array | One draw for each level and layer, which samples the level before it. The GPU converts an sRGB format on the way |
| 3D | One dispatch for each level, which samples the level before it. The texture needs `with_storage` |

For a texture with one mip level, the call MUST succeed for every shape and format, because it has no level to compute. This check comes before every refusal, so it also covers cubes, formats of integers, and textures on a CUDA device.

For a texture with several mip levels, the call MUST return `ErrorKind::Unsupported`, with a message that names the reason, in these cases, because neither way exists:

- A cube or a cube array (SOQ-30).
- A 3D texture without storage, and so every 3D texture on the backend `wgpu`.
- A format that the device cannot filter linearly, or, for a draw, cannot draw into. This covers the formats of integers.
- Every texture on a CUDA device, which offers no render pipeline (SLO-60) and no texture with storage (RHI-66 of `docs/design/slang-rhi.md`). For every shape, the message MUST name the device type as the reason, because the remedy for another case, such as `with_storage` for a 3D texture, does not work there.

Each texel is sampled at its centre. Where every extent of the level before is even, the texel is the mean of the 4 texels that it covers, or of 8 in a 3D texture, which is a box filter. Along an odd extent, the filter weights the two nearest texels by their distance and leaves out the others that the texel covers. The documentation MUST state this, because a program that needs another filter writes its levels with `write_level`.

The draw takes its triangle from a vertex buffer, because no semantic of a vertex index works on both backends (Section 6.4). The device keeps one kernel for 3D textures and, for each format, one pipeline for 2D textures and one for 2D arrays, so only the first call that needs one of them pays for a compile.

#### 8.1.4. Texture Parameters

SLO-94. The walk MUST accept these parameters in every stage, with elements of `float`, `int`, or `uint` and vectors of them, and record them in the snapshot:

| Slang parameter | Record |
| --- | --- |
| `Texture2D`, `Texture2DArray`, `Texture3D`, `TextureCube`, `TextureCubeArray` | A sampled texture with its shape and its scalar kind |
| `RWTexture2D`, `RWTexture2DArray`, `RWTexture3D` | A storage texture with its shape and its scalar kind |
| `SamplerState`, `SamplerComparisonState` | A sampler, with whether it compares |

The checks of SLO-95 read these records. The snapshot does not hold the format of a parameter, because `slang-compiler` offers only an unsafe accessor for it and `slango` has no unsafe code. On the backend `rhi`, `slang-rhi` compares the format when the backend binds the texture, for a read-write parameter and for a read-only one with integer elements (SLO-95).

The setter `texture` of a `Call`, a `Draw`, a `Trace`, and a `FunctionCall` takes every shape and serves read-only and read-write parameters alike. RHI-63 of `docs/design/slang-rhi.md` states which formats a parameter accepts with and without a `[format(...)]` attribute, and what a read-write parameter without a format needs of the device. The attribute also applies when another module of a link declares the texture.

#### 8.1.5. Sampler Settings

SLO-97. `SamplerOptions` MUST offer the settings of this table, and `Sampler::new` MUST fail with `ErrorKind::InvalidArgument` for a value outside its bounds, so that both backends refuse the same options, apart from the two that the text after the table names:

| Method | Bounds | Default |
| --- | --- | --- |
| `with_mip_filter(FilterMode)` | None | `Nearest` |
| `with_max_anisotropy(u32)` | 1 to 16, and above 1 only when `filter` and `mip_filter` are `Linear`, which wgpu requires (Section 3.9) | 1 |
| `with_level_range(min: f32, max: f32)` | Both finite, and 0 <= `min` <= `max` | 0 to 32 on the backend `wgpu`, which is wgpu's default, and 0 to 1000 on the backend `rhi` |
| `with_compare(CompareFunction)` | None | No comparison |

On the backend `rhi`, `Sampler::new` MUST return `ErrorKind::Unsupported` for an anisotropy above 1. slang-rhi does not report whether the device supports it, so `slang-rhi` offers it through an unsafe function only (RHI-68 of `docs/design/slang-rhi.md`), and a safe call of `slango` cannot make that promise. wgpu checks the device itself.

On the backend `rhi`, `Sampler::new` also returns `ErrorKind::InvalidArgument` for a `min` above 1000, which `slang-rhi` refuses (RHI-68 of that design). `slango` has no check of its own, and the backend `wgpu` accepts such a range.

Both default ranges cover every mip level that a texture can have, so they do not differ in effect. Every setting except the range is a public field, so a program can read it back. The range is a private field, stored as the bits of its numbers, so that `SamplerOptions` stays `Eq` and `Hash`. There is no bias of the level, because slang-rhi ignores it on Vulkan (RKB-111 of `docs/design/slang-rhi.md`).

#### 8.1.6. Textures of M20 on the Backend `wgpu`

SLO-98. The backend `wgpu` MUST offer the shapes, formats, levels, data, and samplers of M20, and MUST NOT offer read-write textures. wgpu allows a shader to read and write a texture for three formats only without an optional feature (Section 3.9), so a portable rule would exclude the formats that a renderer needs. The refusals are these:

- `with_storage` gives `ErrorKind::Unsupported` from `Texture::new` and `Texture::from_data`.
- The load keeps a kernel that uses a read-write texture as a rejected kernel of the kind `Unsupported` and creates the other kernels, as for an acceleration structure (Section 6.6).
- `RenderPipeline::new` returns `ErrorKind::UnsupportedParameter` when a stage uses one.

`Device::new` MUST request the features `FLOAT32_FILTERABLE`, `FLOAT32_BLENDABLE`, and `RG11B10UFLOAT_RENDERABLE` when the adapter offers them, and `format_support` MUST report the uses from the features of the device. Without the first, wgpu refuses to bind a 32-bit floating-point texture to a layout entry that can be filtered. A dispatch or a draw with the layouts of `slango` MUST then fail with `ErrorKind::Unsupported` for such a texture, because the walk cannot see whether the shader filters it.

The layout entry of a texture has the shape and the scalar kind of its record, and `float` gives the entry of Section 3.9. The rules for a depth texture come from naga and wgpu (Section 3.9):

- A kernel or a render pipeline that uses a `SamplerComparisonState` takes the layouts that wgpu derives from the code of its shader, because reflection does not say which texture the shader compares, and wgpu needs a depth entry for that texture (SOA-44). `slango` then makes no check of its own for depth and 32-bit floating-point textures, and a mismatch gives `ErrorKind::Backend` with the text of wgpu.
- A kernel or a render pipeline without one cannot bind a depth texture, because the layout entry of `slango` is for numbers that can be filtered. The call MUST fail with `ErrorKind::InvalidArgument`, because the texture suits only another parameter. On the backend `rhi`, a depth texture binds to a `Texture2D` of `float` elements, and the shader reads its depths as numbers.

### 8.2. Vertex and Index Buffers

SLO-25. `slango` MUST provide a sealed trait `VertexElement` for `f32`, `i32`, and `u32` and the packed arrays of 2, 3, and 4 of each, because a vertex attribute reads packed vectors, such as `Float32x3`.

These types have the packed strides 4, 8, 12, and 16 bytes. `Element` keeps its own types and their strides (Section 8). Both traits are subtraits of `BufferElement`, which holds every vertex element and every generated struct.

The methods of `Buffer<T>` take the bound `BufferElement`. `Call::bind` has the bound `Element`, because only those types have the stride test of SLO-10, and `Draw::vertex` has the bound `VertexElement`. Every buffer has the usages `VERTEX` and `INDEX` (Section 8).

The reflected scalar type and component count of an attribute map to its vertex format, such as `float` to `Float32`, `float2` to `Float32x2`, `int3` to `Sint32x3`, and `uint4` to `Uint32x4`. The draw checks the element type of a vertex buffer against its attribute, such as `[f32; 2]` for a `float2` (Section 9.5).

An index buffer is a `Buffer<u32>`, read with `IndexFormat::Uint32`.

### 8.3. Buffers, Textures, and Samplers on the Backend `rhi`

SLO-40. On the backend `rhi`, a `Buffer<T>` of a length above zero MUST be one buffer of `slang-rhi` in `DeviceLocal` memory with the size of Section 8, the element size of `T`, and the usages `SHADER_RESOURCE`, `UNORDERED_ACCESS`, `VERTEX_BUFFER`, `INDEX_BUFFER`, `INDIRECT_ARGUMENT`, `COPY_SOURCE`, and `COPY_DESTINATION`. A buffer of length zero MUST hold no buffer of `slang-rhi`. `Buffer::read` MUST wait on the device's queue with `CommandQueue::wait_on_host` and then read the whole buffer with `Device::read_buffer`.

These usages give a buffer every use that a call and a draw make of it on the backend `wgpu` (Section 8), and the use as an argument buffer (SLO-123). `slang-rhi` checks each use against them (RHI-11). `slang-rhi` refuses a buffer of size 0 (RHI-8), while `slango` allows one that no call binds (Section 8), so the backend creates nothing for it and `read` returns an empty vector without work on the GPU, as on the backend `wgpu`. The wait on the host makes `read` see every dispatch and draw submitted before it, which SLO-11 requires.

`Buffer::from_slice` passes the bytes of the slice as initial data, and `Buffer::zeroed` passes as many zero bytes. The shared `Buffer::zeroed` passes the stride of `T` to the backend as the element size, which the backend `wgpu` ignores. A failed read on either backend gives `ErrorKind::Backend` with the text "the backend read {} bytes, which are not {} elements of {} bytes". The creation checks the size against the largest buffer that the device allows, from the limits of `slang-rhi` (RHI-29 of `docs/design/slang-rhi.md`), and fails with `ErrorKind::InvalidArgument` as on the backend `wgpu`. That limit is the 2 GiB that slang-rhi assumes on both of its backends, not a value that the driver reports (RHI-29), so a buffer below it can still exceed what a device allows. Every other rule of Section 8 holds on both backends.

Every element type of `Element` has the same stride under the layouts of the backend `rhi`, because a scalar of 4 bytes and a vector of four of them are packed in every layout of Section 3.11. The check of SLO-10 against reflection runs on both backends, so a difference shows as a failed test (Section 13.7).

A structure has the layout of the build's backend: std430 on the backend `wgpu`, and the packed layout that the scalar layout of SPIR-V and the layout of DXIL share on the backend `rhi` (Section 3.11). A build has one backend (SLO-29), so every structure in it has one layout. This rule answers the question of the layout of structures on the backend `rhi`, by the owner's decision 5 of Section 4.6:

- The offsets and the stride of a structure in a buffer always come from the reflection of the program on the build's target, and never from a layout that `slango` assumes.
- A generated struct of `slango-macros` has the layout of the build's backend, because the macro generates one form of the struct for each backend and the build compiles one (SLM-26 of `docs/design/slango-macros.md`).
- A buffer of a generated struct whose stride or field paths, offsets, or types differ from the reflected structure fails the check of its element at the call or the draw with `ErrorKind::InvalidArgument` (SLM-26 of that design), so a mismatch of a generated struct never corrupts the elements. A buffer of scalars or arrays bound to a structure keeps the check of its stride alone, which SLMQ-5 of that design records as a gap.
- A test that writes the bytes of a structure by hand, such as with a hand-written stride, writes them for the build's backend, under the `cfg` of the backend feature.

SLO-45. On the backend `rhi`, `Texture::zeroed` and, from M20, `Texture::new` MUST fill a texture of a colour format with zero bytes, and clear a texture of `Depth32Float` to the depth 0 in one render pass that draws nothing, before it returns. Every new texture then holds only zero bytes on both backends, as the documentation of `Texture::zeroed` promises and as wgpu does, while the Vulkan backend of slang-rhi leaves a texture without initial data undefined and `slang-rhi` refuses initial data for a depth format (Section 3.11). A draw that loads the depth of a new depth target without `clear_depth` therefore starts from 0 on both backends.

The backend creates the depth texture, and then records and submits one render pass with only that depth target and `DepthLoad::Clear(0.0)` before the call returns. The `gpu` test `a_new_depth_target_holds_the_depth_0_so_a_draw_that_loads_it_draws_nothing` checks it on both backends.

On the backend `rhi`, a `Texture` is a texture of `slang-rhi` with its default view, or, for the handle of one mip level, with a `TextureView` of that level and all its layers. A `Sampler` is a sampler of `slang-rhi` (RHI-23, RHI-24, and RHI-60 to RHI-69 of `docs/design/slang-rhi.md`). They follow every rule of Section 8.1, with these mappings:

| `slango` | `slang-rhi` |
| --- | --- |
| Every colour format of `TextureFormat` | The format of the same name |
| `TextureFormat::Depth32Float` | `D32Float` |
| The usages of a colour texture | `SHADER_RESOURCE`, `COPY_SOURCE`, and `COPY_DESTINATION`, with `RENDER_TARGET` by the rule after this table |
| `with_storage` | `UNORDERED_ACCESS` |
| The usages of a depth texture | `DEPTH_STENCIL`, and `SHADER_RESOURCE` when `format_support` of `slang-rhi` reports that use |
| `FilterMode::Nearest`, `Linear` | `Point` or `Linear`, for `filter` in minification and magnification and for `mip_filter` in the mip filter |
| `AddressMode::ClampToEdge`, `Repeat`, `MirrorRepeat` | `ClampToEdge`, `Wrap`, or `MirrorRepeat` on every axis |
| `with_level_range`, `with_compare` | `with_level_range`, `with_comparison` |
| `with_max_anisotropy` | None. `Sampler::new` refuses a value above 1 (SLO-97) |

A texture has `RENDER_TARGET` when its format is a `ColourFormat`, its shape is `D2` or `D2Array`, and `format_support` reports the use. The four formats with 4 normalized channels of 8 bits need no such report. On a CUDA device, where no format reports the use, a 2D texture of `Rgba8Unorm` or `Rgba8UnormSrgb` therefore keeps the usage, as RHI-66 allows. The other two are BGRA formats, which CUDA lacks (Section 6.5), so `slang-rhi` refuses to create a texture of them with `Unsupported`. By RHI-66, it also refuses storage and a sampler with a comparison on CUDA with that kind.

For a colour format, `Texture::new` and `Texture::from_data` create the texture without initial data and then upload every mip level of every layer, zeros included (SLO-45). The driver can therefore refuse the texture before any texel is uploaded. One buffer of zeros on the host serves every level and layer.

Each layer is a submission of its own, because slang-rhi keeps a copy of the texels until their submission has finished. The copy of a layer can therefore be freed before the last layer is done. The submissions do not wait for each other, so the copies of several layers can still exist at once.

`write_level` records `upload_texture` in a command encoder of its own and submits it, so two writes into one level are separate submissions. `read_level` waits on the queue and calls `read_texture_level`.

`Texture::from_pixels` passes its pixels as level 0 in the same way, and `Texture::zeroed` creates its texture as SLO-45 states. `Texture::read` runs the shared check of a readable texture and then reads level 0 as `read_level` does. `read_texture_level` already drops the padding of the rows and returns them from the top, as Section 8.1 states. The capabilities of a texture come from `slang_rhi::Texture::usage`. The backend sets every setting of a sampler explicitly, also those at the defaults of Section 8.1, because the defaults of slang-rhi differ: its address mode is `Wrap` and its filters are `Linear` by default (Section 11 of `docs/design/slang-rhi.md`).

### 8.4. Acceleration Structures

SLO-48. `Blas::new(device: &Device, geometries: &[BlasGeometry<'_>], options: &BlasOptions) -> Result<Blas>` MUST check, before any call into `slang-rhi`, every condition of this list, and MUST fail with `ErrorKind::InvalidArgument` naming the geometry when one does not hold:

- The list is not empty, and its geometries have one kind: triangles, boxes, or one of the kinds of M23 (Section 8.8.1).
- Each geometry of triangles has at least one vertex. With indices, its index count is above 0 and a multiple of 3, and each index is below its vertex count. Without indices, its vertex count is a multiple of 3.
- Each geometry of boxes has at least one box and no indices, and no box has a `min` above its `max` on an axis.
- Each count fits a `u32`.

On the backend `rhi`, it MUST then create one buffer of `slang-rhi` for each list of vertices, indices, and boxes, with `ACCELERATION_STRUCTURE_BUILD_INPUT` and the data as initial data, or the data types of Section 8.8 for the geometries of M23, ask for the sizes, create the structure and a scratch buffer of the build scratch size, record one build in one command encoder, submit it to the queue of the device, and return the `Blas`, which a later call can use at once, because every later call of `slango` runs on the same queue after it (RHI-33 of `docs/design/slang-rhi.md`).

The check refuses indices on a geometry of boxes, because `with_indices` exists on every `BlasGeometry` and a geometry of boxes has no use for them, so they would otherwise pass unread.

Every build and update of `slango` records its one build command in a command encoder of its own with a scratch buffer of its own. A compaction records one copy in a command encoder of its own and creates no scratch buffer, because a copy needs none. No two builds therefore share a scratch buffer, in one command buffer or across submissions, whose accesses slang-rhi does not order on Vulkan (RKB-14 of `docs/design/slang-rhi.md`). A scratch size of 0 gives a buffer of 1 byte, because `slang-rhi` creates no buffer of size 0 (RHI-8 of that design).

A build asks `slang-rhi` for its sizes once and creates the structure and the scratch buffer from them, and an update asks for the sizes of its update scratch. Each input buffer is written from the host data in one copy into a vector of its size, because `slango` holds no unsafe code that could view the slices as bytes.

The geometries come from host data only in M14, by the owner's decision 9 of Section 4.8, and `slango` writes every buffer of an input itself. A kernel that moves vertices on the GPU before a refit is therefore not possible in M14, which SOQ-14 asks about for later.

`slango` reads every index that it writes, so it refuses one past the vertex count, which `slang-rhi` does not check (RHI-33 of `docs/design/slang-rhi.md`). A box with `min` above `max` on an axis breaks valid use of Vulkan (Section 3 of that design), so the check refuses it. The check is written so that a comparison with a value that is not a number does not refuse the box, because SOA-16 states that both graphics APIs treat such a box as an inactive primitive, and `slango` does not refuse a value on an unverified rule.

The options map to the build flags of `slang-rhi`: `allow_update` to `ALLOW_UPDATE`, `allow_compaction` to `ALLOW_COMPACTION`, and the `BuildPreference` to `PREFER_FAST_TRACE` or `PREFER_FAST_BUILD`. A geometry with `with_opaque(true)` gets the flag `OPAQUE`, so that its any-hit entry point does not run, and with `false` it gets no flag.

SLO-49. `Tlas::new(device: &Device, instances: &[Instance<'_>], options: &TlasOptions) -> Result<Tlas>` MUST check, before any call into `slang-rhi`, that the list is not empty and its count fits a `u32`, that each `Blas` belongs to the device, that each identifier and each offset of a hit group is below 2^24, that each value of each transform is finite, that the first three columns of each transform do not have the determinant 0, computed in `f64`, and that the flags hold no bit that `InstanceFlags` does not define and not both `FORCE_OPAQUE` and `NO_OPAQUE`, and MUST fail with `ErrorKind::InvalidArgument` naming the instance otherwise. On the backend `rhi`, it MUST create the instance buffer of RHI-34 of `docs/design/slang-rhi.md`, build and submit the structure as SLO-48 does, and return a `Tlas` that holds a clone of every `Blas` that its instances name, so that a bottom-level structure lives while any top-level structure that names it does.

An instance without `with_id` takes its position in the list as its identifier, which `InstanceID()` returns in a shader, and its mask defaults to `0xFF`, so that every ray with a mask of `0xFF` sees it. Its transform defaults to the identity, and its offset of a hit group to 0. The check of the identifier applies to the identifier that the position gives as well, and its message says which of the two it is.

The check of the flags exists because `InstanceFlags` is a set of `bitflags`, whose `from_bits_retain` makes a value with an undefined bit, which the record of an instance would carry to the device, and which `slang-rhi` refuses with `InvalidArgument` that `slango` would report as `Backend`. `slango` checks the determinant and the two opacity flags itself for the same reason, and RHI-34 of `docs/design/slang-rhi.md` states why `slang-rhi` refuses them.

SLO-50. `Blas::update(&self, geometries: &[BlasGeometry<'_>]) -> Result<()>` and `Tlas::update(&self, instances: &[Instance<'_>]) -> Result<()>` MUST refit the structure in place with the new data. On the backend `rhi`, each MUST record `CommandEncoder::global_barrier` after the update in the same command encoder, because slang-rhi records no barrier after an update in place on Vulkan (RKB-24 of `docs/design/slang-rhi.md`). Each MUST fail with `ErrorKind::InvalidArgument` when its options lack `allow_update`, which it checks first, when the new data fails the checks of SLO-48 or SLO-49, or when that data does not have the shape of the build. For a `Blas`, the shape is the same number and kind of geometries with the same counts, the same indices where the build had them and none where it had none, and the same opacity. For a `Tlas`, it is the same number of instances. The message names the first geometry that differs and in what: its kind, its vertex count, its indices, its count of boxes, or its opacity. `Tlas::update` MUST then replace the clones of the `Blas` values that it holds with those of the new instances. `Blas::compact(&self) -> Result<Blas>` and `Tlas::compact(&self) -> Result<Tlas>` MUST fail with `ErrorKind::InvalidArgument` when the options lack `allow_compaction`, and otherwise wait on the queue of the device, read the compacted size that the query of the last build or update holds (RHI-35 of `docs/design/slang-rhi.md`), create a structure of that size, record a compacting copy, submit it, and return a new value with the shape and options of the original and, for a `Tlas`, its clones of `Blas` values.

A dispatch or a trace with a `Tlas` that names a `Blas` updated after the last build or update of the `Tlas` MUST fail with `ErrorKind::InvalidArgument`, naming the parameter, before the work reaches the backend. RHI-36 of `docs/design/slang-rhi.md` gives the reason, and `slango` checks it itself, because the refusal of `slang-rhi` would reach the program as `Backend` (SLO-42). Clones of a `Blas` share its count of updates, and clones of a `Tlas` share the counts that its last build or update read.

`Tlas::compact` copies those counts, so a copy of a stale `Tlas` is stale, and a later update of the original does not change the copy. `Blas::compact` returns a new structure, so it makes no `Tlas` stale.

On a device of the type `Cuda`, `Tlas::update` MUST fail with `ErrorKind::Unsupported` when the instance at some position names another `Blas` than at the last build or update, because OptiX does not let an update change the handles of the instances (RHI-47 of `docs/design/slang-rhi.md`). A clone counts as the same `Blas`, and a copy that `Blas::compact` returns as another one. A program builds the `Tlas` again there.

The shape holds the opacity of each geometry, because the flags of a geometry are part of the shape that `slang-rhi` requires of an update (RHI-33 of `docs/design/slang-rhi.md`), and an update with other opacity would reach `slang-rhi` and fail there with `Backend`.

A `Blas` keeps the shape of its build only when its options allow an update, with a copy of the indices of each geometry of triangles. An update checks `allow_update` first, and then the checks of SLO-48 compare the indices of each geometry of triangles with those of the build in the same pass that checks each index against the vertex count, and fail with the message of SLO-50 when they differ. The comparison of the rest of the shape needs no copy of the data of the update.

A `Blas` or a `Tlas` that a compaction returned has its own query of the compacted size, which its later builds and updates write. Until one of them writes it, the query holds no size, so a compaction of such a copy copies it with `CopyMode::Clone` at its own size, which is already compact, and returns a new value as SLO-50 requires. A program can update such a copy when it can update the original, because the copy has the same options and shape, and an update needs no more than the size of its source (RHI-33 of `docs/design/slang-rhi.md`).

On WARP, rays can miss geometry of a compacted copy after its update (WKB-2 of `docs/design/slang-rhi.md`), and `slango` does not guard against this defect.

An update keeps the handle of a structure, so a `Tlas` that names an updated `Blas` can itself be updated and need not be built again. Both graphics APIs allow an update only with the shape of the build, so the check of the shape keeps the native call valid, and `slango` keeps the shape of each build for it. A compaction returns a new value and leaves the original as it is, because a `Tlas` built from the original still names it, so a program rebuilds the top-level structure from the compacted `Blas` values to save their memory.

The barrier after an update is no guard against RKB-24, because it refuses no input. The crate `slang-rhi` documents that it leaves the barrier to its caller, so an update without it is a defect of `slango`.

`slango` does not guard against the other part of RKB-24, a compacted size that can be wrong after an update, which can affect `Blas::compact` and `Tlas::compact`. The documentation of both methods states this limit and that a full build before the compaction avoids it.

The row of RKB-24 names the versions of Slang that have a fix. The change that moves the recorded Slang to one of them checks whether this limit and the barrier after an update are still needed.

A refit is valid only while no dispatch that reads the structure runs on the GPU, which the queue order of `slango` ensures, because every call submits to the one queue of the device and an update follows every earlier dispatch there (Section 3 of `docs/design/slang-rhi.md`).

### 8.5. Tensors

A `Tensor<T>` is a view of one `Buffer<T>`: a shape, a stride for each dimension, and an offset, all counted in elements, and an optional gradient. It has no arithmetic on the host. A clone shares the buffer and the gradient.

SLO-70. Every element that a `Tensor<T>` can address MUST lie in its buffer, and two different indexes MUST address one element only through a dimension of stride 0. The indexes of a generated kernel are then in bounds without a check on the GPU, and SLO-73 can find an overlap from the strides alone.

These functions create a tensor and keep that rule, so no function takes strides from the caller:

- `from_slice` copies a slice whose length is the product of the shape, and `zeroed` creates a tensor of zeros.
- `from_buffer` views a whole buffer, whose length is the product of the shape, without a copy.
- `slice(dim, range)` keeps the indexes of `range`, which is not empty and lies in the dimension.
- `permute(dims)` reorders the dimensions. `dims` names each one once.
- `reshape(shape)` gives another shape with the same number of elements. It fails on a tensor whose elements are not contiguous in row-major order, because it never copies. That check ignores the strides of dimensions of size 1.
- `broadcast_to(shape)` stretches dimensions of size 1 and adds leading ones, all with the stride 0.

`Tensor` is `#[must_use]`, because a method that returns a tensor leaves the one that it was called on as it is.

Each of the functions above returns `ErrorKind::InvalidArgument` when a condition fails, when a size is 0, or when a shape has more than 2^32 - 1 elements, because the kernels index with `uint`. The bound also holds for the shapes of `reshape` and `broadcast_to`, although a stretched view takes no storage.

A size of 0 has no use in a call, and a `Buffer<T>` of length 0 cannot be bound. An empty shape is a tensor of rank 0 with one element.

`read` returns the elements in row-major order of the shape. It copies only the span of the buffer from the first to the last element of the view, in the way of `Buffer::read` (SLO-11), and gathers the elements on the host only when the view is not contiguous. The returned vector has the full shape, so a read of a broadcast view allocates every repeated element.

`buffer` returns the buffer, so a kernel can use the storage of a tensor.

SLO-79. `Tensor::write` MUST replace the elements of the tensor by a slice in row-major order of the shape, and `Tensor::fill` by one value. Both MUST change only the elements that the view addresses, after every dispatch submitted before and before every later one, and MUST create no `Tensor<T>` and no `Buffer<T>`, so that a loop can clear its gradients and load new inputs in the storage that it has. Neither touches the gradient of the tensor.

`write` fails with `ErrorKind::InvalidArgument` when the length of the slice is not the product of the shape, or when a dimension has the stride 0 and a size above 1, because two values would go to one element. `fill` accepts such a view.

A write of the backend is `Queue::write_buffer_with` on the backend `wgpu` and the upload of RHI-49 of `docs/design/slang-rhi.md` on the backend `rhi`. The staging memory belongs to the backend.

`write` makes one write of the backend for each contiguous run of the view, in row-major order of the shape. A view whose elements lie apart can need one write for each element, which the documentation states.

`fill` ignores the order of the dimensions: it skips those of stride 0 and sorts the others by stride before it looks for runs, so a permuted view of a contiguous tensor is one run.

`fill` builds one block of at most 1 MiB on the host, cuts each run into disjoint pieces of at most that size, and writes the block to each piece. The host memory that `fill` prepares is therefore bounded, whatever the size of the tensor.

On the backend `rhi`, one `write` or `fill` records all its uploads in one command encoder and submits it once. The runs of one view are disjoint, because two indexes address one element only through a dimension of stride 0 (SLO-70), which `fill` skips and `write` refuses when its size is above 1, and so are the pieces of a run. RKB-20 of `docs/design/slang-rhi.md`, which concerns overlapping uploads in one encoder, therefore cannot arise.

Two writes are two submissions. slang-rhi returns a buffer to its default state at the end of a command buffer, and the default state of a tensor's buffer is never `CopyDestination` (`src/state-tracking.h:232` and `src/resource-desc-utils.cpp:5` of slang-rhi, read), so a barrier orders the two writes.

On the backend `wgpu`, a `write` or `fill` on a lost device fails with `ErrorKind::Backend`. An error scope of wgpu does not see the loss, but `Queue::write_buffer_with` then returns no staging memory. No other call of `slango` checks for the loss.

`slango` sets no device-lost callback to close that gap. wgpu keeps one callback for each device, so `slango` would replace that of a program that passes its own device, such as the one that Slint creates.

`TensorElement` is sealed and holds `f32`, `i32`, and `u32`. A vector, a matrix, or an array is a trailing dimension instead of an element type, so one tensor of `f32` serves `float`, `float3`, and `float3x3` parameters, and the padding of a `float3` in std430 never appears. The types `f16` and `f64` need device features that `slango` does not request (Section 12) and wait for SOQ-16.

SLO-71. `Tensor<f32>::attach_gradient` MUST return a tensor of the same storage with the given gradient, and MUST fail with `ErrorKind::InvalidArgument` when the gradient has another shape, belongs to another device, or shares the buffer of the tensor. `slice`, `permute`, `reshape`, and `broadcast_to` MUST each apply to the gradient as well, so that a slice of a tensor collects its gradient in the matching slice.

A view fails when only its gradient cannot be viewed, such as a `reshape` whose gradient is not contiguous. The message then says "the view of the gradient fails". The gradient of a gradient tensor is dropped, because `backward` has no second order.

A separate gradient tensor, instead of one that the tensor allocates, lets a program share, clear, and read gradients with the functions of this section. SlangPy attaches gradients in the same way (Section 3.14).

### 8.6. Matrices for Cooperative Vectors

A `CooperativeVectorMatrix` is one matrix of `half` elements in an optimal layout, alone in a buffer of its own from the offset 0. It has one component type, because no combination of the tested device takes a `float` matrix, and only a matrix of `half` with `half` vectors allows the transposed product that a backward pass needs (Section 3.3 of `docs/design/slang-rhi.md`).

`CooperativeVectorMatrix::zeroed` creates a matrix with every element 0. It MUST fail with `ErrorKind::InvalidArgument` when a count of rows or columns is outside 1 to 128 (RHI-52 of that design), and then with `ErrorKind::Unsupported` as Section 6.9 states.

The size of the buffer comes from `Device::cooperative_vector_matrix_size`. The bytes of a zero matrix come from one conversion on the host from zeros in `RowMajor` (RHI-53), because the program cannot know what an optimal layout stores. The matrix keeps those bytes, and `clear` uploads them again (RHI-49).

SLO-83. On the backend `rhi` on Vulkan, the load MUST compare each combination of cooperative vectors that the metadata of a kernel reports with the list of the device, before it creates the pipeline of the kernel. It MUST make the kernel a rejected kernel of the kind `Unsupported`, with a message that names the kernel and the types of the first combination that the list lacks. The same holds for a kernel that uses a training operation on a device without the feature of training.

Whether an entry point uses cooperative vectors at all MUST come from its SPIR-V and not from the metadata, which stays silent on a device without them (Section 3.15). The load looks for the type instruction `OpTypeCooperativeVectorNV` in the generated code. Every module that uses a cooperative vector declares that type, so the one check covers a product, an accumulation, and a `CoopVec` alone.

The load MUST make the same check for every vertex, fragment, and ray tracing entry point on Vulkan. An entry point that declares the type MUST become a rejected record, and a pipeline that names it fails with `ErrorKind::UnsupportedParameter`, because M17 leaves out cooperative vectors in these pipelines. The kind of the parameter does not decide this, because a shader can also read a matrix from a `StructuredBuffer`. On the backend `wgpu`, a vertex or fragment entry point that declares the type MUST become a rejected record of the kind `UnsupportedParameter` too.

A driver can end the process while it creates the compute or render pipeline of an unlisted combination, with no message before (Section 3.3 of `docs/design/slang-rhi.md`). A combination outside the list is not valid use of Vulkan, so this check keeps the safe interface within valid use and is no guard against a defect.

The combinations come from `Metadata::cooperative_types` through `cooperative_vector_combinations`, and the use for training from `cooperative_vector_types`, because an accumulation reports no combination (Section 3.15). A combination matches an entry of the list under these rules:

- The input type, the matrix interpretation, and the result type are equal, where a `ScalarType` of `slang-compiler` maps to the `CooperativeVectorComponentType` of the same type, such as `Int8` to `Sint8`. A type with no counterpart matches no entry.
- The input interpretation is equal. With a packing factor above 1, `Int8` maps to `Sint8Packed` and `Uint8` to `Uint8Packed`.
- The bias interpretation is equal, or the combination has none, which Slang reports as `None`.
- The entry allows a transposed matrix when the combination uses one.

The comparison with the list covers Vulkan only, because no other device offers the feature (RHI-50 of `docs/design/slang-rhi.md`).

SLO-84. `CooperativeVectorMatrix::load` MUST replace the elements of the matrix by those of a `Tensor<f32>`, and `CooperativeVectorMatrix::store` MUST replace the elements of a `Tensor<f32>` by those of the matrix. Both MUST convert on the GPU through `CommandEncoder::convert_cooperative_vector_matrices` (RHI-53 of `docs/design/slang-rhi.md`) in a submission of their own, after every dispatch submitted before and before every later one, with no copy through the host. Both MUST fail with `ErrorKind::InvalidArgument` before the submission in these cases:

- The tensor belongs to another device, or its shape is not `[rows, columns]`.
- Its elements are not contiguous in row-major order.
- Its offset is not a multiple of 16 elements, which are 64 bytes (Section 3.3 of `docs/design/slang-rhi.md`).

The layout of a matrix never changes. A program that needs the same weights in both layouts creates two matrices and calls `load` on each.

Neither call reads or changes the gradient of the tensor. `load` rounds each element to the nearest `half`, so a magnitude of 65520 or more becomes infinite, and the sign of a zero is lost. `store` replaces and does not add, so a gradient that one kernel accumulates into a matrix and another adds to the tensor directly needs two tensors.

A `Call` binds a matrix with `cooperative_vector_matrix`, to a `ByteAddressBuffer` for reading or to an `RWByteAddressBuffer` for accumulation. The dispatch checks these conditions with the others of SLO-14, each with `ErrorKind::InvalidArgument`:

- The parameter is of one of these two types. No other setter fills such a parameter.
- The matrix belongs to the device.
- A matrix bound to an `RWByteAddressBuffer` has the layout `Training`, the only one into which Vulkan accumulates.
- One matrix is not bound to a read-only and to a read-write parameter (SLO-44).

`slango` cannot check the rest, because neither reflection nor metadata tells how the shader reads the buffer. The documentation of `cooperative_vector_matrix` states these duties of the shader, whose breach gives wrong values and no error:

- It names the component type `Float16`, the layout of the matrix, which is `InferencingOptimal` or `TrainingOptimal`, and the stride 0.
- It reads and accumulates at the offset 0, with the rows and columns of the matrix.
- It changes the matrix only through `coopVecOuterProductAccumulate`.

The parameters that train stay a `Tensor<f32>` under `Adam`, so training needs no optimizer for `half` parameters and small steps do not vanish in the rounding of `half`. Each step follows this order:

1. `weights.load(&weight)` converts the `f32` weights into the matrix that the kernel multiplies with.
2. `gradients.clear()` sets the gradient matrix to 0.
3. The kernel runs. Its hand-written derivative accumulates into the gradient matrix.
4. `gradients.store(gradient)` writes the `f32` gradient of the tensor, where `gradient` is the tensor that `weight.gradient()` returns.
5. `adam.step()` updates the weights.

A bias stays in `f32`. The layer reads it from the storage of its tensor, adds it element by element after the product, and accumulates its gradient through the compare-exchange loop of Section 13.12. It then needs no conversion and no second kind of matrix for a vector.

The flow trains as well as the plain layers do and needs no loss scale (Section 3.15).

Five submissions for each step and matrix cost more than one command buffer would. Separate calls were chosen because each is simple on its own, and a program that only runs a trained network needs the first alone, once. A call that records the whole step can follow when a measurement asks for it.

These alternatives were rejected:

- `half` parameters with an optimizer of their own, which SlangPy's sample wraps around an `f32` copy (Section 3.15), hold the same two copies and add an optimizer type.
- A matrix type that is generic over its component type would offer types that no listed combination trains with.
- A conversion on the host in each step would copy every weight and gradient through host memory.

### 8.7. Arguments of Indirect Commands

`DispatchArguments`, `DrawArguments`, and `DrawIndexedArguments` are built-in types of `Element` (Section 8), so a program creates a `Buffer` of them from host values and binds it to a kernel that writes them. The kernel declares a structure of its own with the same layout:

```slang
struct DispatchArguments
{
    uint threadGroupCountX;
    uint threadGroupCountY;
    uint threadGroupCountZ;
}

RWStructuredBuffer<DispatchArguments> arguments;
```

A buffer of such a type binds only to a structure of the same stride that holds a scalar of the same type at the offset of each argument (Section 9.3). The names and the nesting of the fields in the shader are free, and a vector can stand for several arguments. The sign counts, so the fourth argument of `DrawIndexedArguments` needs an `int`, and every other argument a `uint`. A structure of floats, a matrix, or an array as the element is refused with `ErrorKind::InvalidArgument`. The check cannot find two fields of the same type in the wrong order. The types belong to `slango`, because they exist on both backends (SLO-120).

A typed kernel takes a buffer of the struct that `slango-macros` generates for the structure of the shader instead. An indirect command accepts that buffer too, because it checks the layout of the element and not its type (SLO-123).

### 8.8. Spheres, Swept Spheres, and Opacity Micromaps

This section is the design of M23 for the backend `rhi`. It adds to the types of Section 5.6 and to the calls of Section 8.4, and every signature exists on the backend `wgpu` too, where each call fails as Section 6.6 states. Section 11.13 of `docs/design/slang-rhi.md` holds the facts and the checks of `slang-rhi`.

`slango` MUST pass its host data to `slang-rhi` only through the data types and the `from_data` constructors of that section, which gives the reason. These types check the data, so `slango` checks only the rest. `slango` MUST put the position of the geometry before the text of their error, whose kind SLO-42 maps. On the backend `wgpu`, which has no such types, data that only they would refuse gives `Unsupported`.

SLO-130. `RayTracingSupport` MUST gain the methods `spheres`, `linear_swept_spheres`, and `opacity_micromaps`. Each geometry, flag, and built-in intersection of this section MUST fail with `ErrorKind::Unsupported` when the device lacks its feature, in the order of checks that Section 6.6 gives. No D3D12 device offers any of the three. RHI-100 of `docs/design/slang-rhi.md` gives the reason for micromaps.

The crate documentation MUST state that no D3D12 device offers spheres or linear swept spheres, and that this project has not run them on Vulkan hardware (Section 10.4 of `docs/design/slang-rhi.md`), so that a user does not take them as available or tested there.

#### 8.8.1. Geometries

SLO-131. `BlasGeometry::spheres(centres: &'a [[f32; 3]], radii: &'a [f32])` MUST describe one sphere for each centre. `SphereData` of `slang-rhi` checks both slices (RHI-101 of `docs/design/slang-rhi.md`). `Blas::new` itself MUST refuse indices on the geometry with `ErrorKind::InvalidArgument`, for the reason that SLO-48 gives for boxes.

SLO-132. `BlasGeometry::linear_swept_spheres(vertices: &'a [[f32; 3]], radii: &'a [f32], indices: &'a [u32], mode: LinearSweptSpheresIndexing)` MUST describe the segments that the indices give in the mode `List` or `Successive` (RHI-102 of `docs/design/slang-rhi.md`). `with_end_caps(LinearSweptSpheresEndCaps)` sets the end caps, which are `Chained` by default and can be `None`. On a geometry that does not hold linear swept spheres, `Blas::new` and `Blas::update` MUST refuse `with_end_caps` with `ErrorKind::InvalidArgument`, for the reason that SLO-48 gives for indices on boxes.

`LinearSweptSpheresData` of `slang-rhi` checks the vertices, the radii, and the indices. On a device of the type `Cuda`, the mode `List` and the end caps `None` MUST fail with `Unsupported`, for the reason of RHI-102.

The shape of an update (SLO-50) also holds the count of spheres, and for linear swept spheres the indices, the mode, and the end caps. An update can move the centres and change the radii. It cannot change the indices, which `slang-rhi` refuses on every device type (RHI-102 of `docs/design/slang-rhi.md`).

The options of a `Blas` of spheres or linear swept spheres map to build flags as those of any other `Blas` do (Section 8.4), on every device type. `slango` always sets a build preference, `FastTrace` by default, and each preference is a build flag. On OptiX, rays miss a `Blas` of linear swept spheres built with `FastBuild` (RKB-141 of `docs/design/slang-rhi.md`), and the remedy is `FastTrace`.

`slango` does not guard against this defect. The API documentation of linear swept spheres MUST state the failure and its remedy, because no error tells the user of it. The documentation of both geometries MUST also state that other options for linear swept spheres, and any options for spheres, may lead to a wrong trace on OptiX, for the reason that RHI-101 of `docs/design/slang-rhi.md` gives.

#### 8.8.2. Opacity Micromaps

SLO-133. `BlasGeometry::with_opacity_micromap(entries: &'a [OpacityMicromapEntry<'a>], indices: &'a [OpacityMicromapIndex])` MUST give each triangle of a geometry its opacity. An entry is `OpacityMicromapEntry::two_state(level: u32, bits: &'a [u8])` or `four_state(level: u32, bits: &'a [u8])`, whose bits hold 1 or 2 bits for each micro-triangle, packed from the least significant bit of each byte, with the length that RHI-104 of `docs/design/slang-rhi.md` gives.

An index is `OpacityMicromapIndex::Entry(u32)`, or one of `Transparent`, `Opaque`, `UnknownTransparent`, and `UnknownOpaque`, which give the whole triangle one state and need no entry.

`Blas::new` MUST fail with `InvalidArgument`, naming the geometry, when one of these conditions does not hold:

- The geometry holds triangles, and there is one index for each triangle.
- At least one index is an `Entry`. The message of this refusal tells the program to use an opaque geometry or to leave the geometry out, because `slang-rhi` takes no link without an entry (RHI-105).
- The geometry is not opaque.

`with_opacity_micromap` turns the opacity of the geometry off, so that its unknown micro-triangles reach the any-hit entry point. A later `with_opaque(true)` makes the geometry invalid, because the two settings contradict each other and SOA-74 leaves open which of them a device follows.

`MicromapData` and `OpacityMicromapLinkData` of `slang-rhi` check the bits, the levels, and the entry that each index names. The documentation of `with_opacity_micromap` MUST state the largest level of each device type (RHI-104), above which `Blas::new` fails with `Unsupported`.

The micromap comes from host data and is no public GPU object. `BlasGeometry` is `Copy`, `PartialEq`, `Send`, and `Sync` in the release `1.0.0`, and a reference to a GPU object would take the last two away, which is a breaking change. A micromap that several structures share can be added later.

SLO-134. `Blas::new` MUST build the micromap in a submission of its own before that of the structure, because a link needs a micromap that a submitted command buffer has built (RHI-105).

`Blas::update` keeps the micromap of the build and the entry of each triangle, so it can move the vertices and cannot change the opacity. It MUST fail with `InvalidArgument` when a geometry of the update names a micromap, and a `Blas` whose options allow an update keeps what the backend needs to link the same one again (RHI-106). For the comparison of the opacity in SLO-50, a geometry that was built with a micromap counts as not opaque. `Blas::compact` returns a structure that keeps the micromap alive.

SLO-135. `InstanceFlags` MUST gain `FORCE_OPACITY_MICROMAP_2_STATE`, with which a ray reads the unknown states of a 4-state micromap as transparent or opaque. `Tlas::new` and `Tlas::update` MUST fail with `Unsupported` for the flag on a device without opacity micromaps.

The ray flag `RAY_FLAG_FORCE_OMM_2_STATE` of Slang has the same purpose, and the recorded Slang emits invalid SPIR-V for it (KB-61 of `docs/design/slang-compiler.md`). The documentation MUST NOT recommend it, and no test uses it.

#### 8.8.3. Pipelines and Traces

SLO-136. `RayTracingPipelineBuilder::flags(flags: RayTracingPipelineFlags)` MUST state which geometry a pipeline can trace beside triangles and boxes, with the flags `SPHERES`, `LINEAR_SWEPT_SPHERES`, and `OPACITY_MICROMAPS` and none by default. `build` MUST fail with `InvalidArgument` when the value holds a bit that `RayTracingPipelineFlags` does not define, for the reason that Section 8.4 gives for `InstanceFlags`.

SLO-137. `RayTracingPipelineBuilder::built_in_intersection(hit_group: &str, intersection: BuiltInIntersection)` MUST give the named hit group the intersection of `Spheres` or `LinearSweptSpheres`, which a hit group for such a geometry needs. `build` MUST fail with `InvalidArgument` when no hit group has the name, when two calls give the same name, when the hit group names an intersection entry point, or when the builder lacks the matching flag.

The setter is on the builder and takes a name, so `HitGroup` keeps its form. The same program works on every device type, because `slang-rhi` passes the built-in intersection to OptiX only (RHI-108). `slango` does not detect the hit group that RHI-108 leaves undetected either, and the documentation of the setter MUST state this.

SLO-138. `Trace::dispatch` and `Trace::record` MUST fail with `ErrorKind::InvalidArgument`, naming the missing flag, when a `Blas` of one of these `Tlas` holds geometry whose flag the pipeline lacks:

- Each bound `Tlas`. The message also names the parameter.
- Each `Tlas` in every table of the trace, when the code of an entry point of the pipeline uses the bindless heap. The check covers an entry that the shader does not use, because the code can reach any entry. The message says that the structure is in a table of the trace.

An entry of a table shares the record of the needed flags with its `Tlas`, so the check sees an update that follows the addition to the table.

`slang-rhi` makes the same check at the submission (RHI-109). `slango` also checks, because its error names the method of the builder that sets the flag, and comes before any call into `slang-rhi`, so a batch stays usable (SLO-122).

Only the check of `slang-rhi` finds a missing flag in these cases, so `Batch::submit` can refuse a trace that `Trace::record` accepted:

- An update after `Trace::record` makes a `Tlas` need a flag that the pipeline lacks.
- The code of the pipeline uses the bindless heap, and an earlier command of the batch attached a table with a `Tlas` that needs such a flag. The table stays attached (SLO-122), and `slango` checks only the tables of the trace itself.

`Batch::submit` then fails with `ErrorKind::InvalidArgument` (SLO-122). A kernel with a ray query needs no flag.

#### 8.8.4. Tests of the Geometries

SLO-139. Every `gpu` test of M23 MUST name the features of SLO-130 that it needs to the helper that gives it its device. On Vulkan and D3D12, that is the helper of SLO-56, which skips the test under ARCH-82 of the architecture design when the device lacks one of them. On OptiX, it is the helper of SLO-63, which MUST fail the test when the device lacks one of them and `SLANG_RUST_REQUIRE_RAY_TRACING` holds `1`, because ARCH-82 does not cover a CUDA device with OptiX. A test that also uses a table takes its device under both this rule and SLO-119.

The tests cover these cases:

- Unit tests of each refusal that `slango` makes itself under SLO-131 to SLO-138.
- On a device with the feature, a refusal of each data type of `slang-rhi`, with the kind and the geometry that the error names, and a level above the bound of the device type.
- On Vulkan, a micromap that a ray query and a pipeline read, an update and a compaction of its structure, the instance flag, and the special indices, each compared with computed values.
- On Vulkan, the failure of `Batch::submit`, with an unchanged result buffer, when the `Tlas` of a recorded trace gains a micromap and the pipeline lacks the flag.
- On Vulkan, each state of a micromap that a trace reaches only through a table, with and without the instance flag, and its refusal without the pipeline flag, in `a_trace_reads_each_state_of_a_micromap_through_a_handle`.
- On Vulkan, the hits of spheres and of linear swept spheres that a trace reaches only through a table, and its refusal without the flag, in `a_trace_hits_spheres_of_a_table_and_needs_their_flag` and `a_trace_hits_linear_swept_spheres_of_a_table_and_needs_their_flag`.
- On Vulkan, the failure of `Batch::submit` when a `Tlas` in a table gains spheres or a micromap after the recording, in `a_submission_fails_when_a_structure_of_a_table_gains_spheres_after_the_recording` and `a_submission_fails_when_a_structure_of_a_table_gains_a_micromap_after_the_recording`. Batches with one table record a pipeline without the flag alone, and before and after one with it. Each of them fails and leaves the result buffer unchanged, and a batch with only the pipeline that has the flag succeeds. A trace that is refused when it is recorded leaves its batch usable.
- On a CUDA device with OptiX, the hit distances and primitive indices of spheres and linear swept spheres, also after an update and a compaction. The test of spheres without an update or a compaction builds with `FastBuild`, and every test of linear swept spheres keeps `FastTrace` because of RKB-141 of `docs/design/slang-rhi.md`. The tests there also cover a micromap, the refusal of a trace without the flag, and the refusals of SLO-132 for OptiX.
- On a Vulkan device without the extension of spheres, the `Unsupported` errors and their text. The tests that trace spheres or linear swept spheres on Vulkan skip there. Section 10.4 of `docs/design/slang-rhi.md` states which adapters lack the extension.
- On the backend `wgpu`, `RayTracingSupport` and the `Unsupported` errors.

### 8.9. Resource Tables and Handles

SLO-112. A `ResourceTable` MUST hold a clone of each `Buffer`, `Texture`, `Sampler`, and `Tlas` that a program adds, for as long as the table lives, and MUST offer no way to remove one. A handle of a live table therefore always names a live resource. When a program adds a resource again with the same access, the table MUST return the handle of the existing entry and record nothing new, because the table of a program that adds one in each frame would otherwise grow without bound. The program can drop its own clones of the resources, and also the table once the call that uses it has returned (RHI-84 of `docs/design/slang-rhi.md`).

`add_texture` takes a whole texture or one mip level from `Texture::level` (SLO-92), which the shader sees as the level 0. The backend passes one level as a view (RHI-82 of that design). The table MUST treat a whole texture and each of its levels as separate resources, and MUST recognize a level by its texture and its number, because each call of `Texture::level` creates a new view of the same level.

The design also defines these uses of the textures of M20, and the project status in `AGENTS.md` states which of them exist:

- `add_read_write_texture` adds a read-write texture or one level of it, and returns an `RwTextureHandle`, an alias of `Handle<ReadWrite<Texture>>`. The backend passes both as a view.
- A `TextureHandle` stands for a read-only texture of any shape and numeric kind of Section 11.10 of that design, and an `RwTextureHandle` for a read-write texture of any such shape but a cube. The checks of SLO-115 and SLO-117 also compare the shape and the numeric kind, and the message of SLO-118 names the mip level.

The descriptors of dropped views become free only when a call waits for the queue, as `Buffer::read` does (SLO-40, RHI-84 of that design). Those of a dropped buffer, sampler, or whole texture become free at the first submission or wait after the GPU has finished the work submitted before the drop (Section 11.11.1 of that design). A wait therefore frees every kind.

Each method that adds an entry MUST return `ErrorKind::InvalidArgument` and `ErrorKind::Unsupported` in the cases in which RHI-82 of that design gives these kinds, so `add_sampler` refuses a comparison sampler. It maps the failure of a full range of descriptors by the table of SLO-42, with the text of `slang-rhi`, which names the count to raise.

SLO-113. Each handle MUST hold its native value and the identity of the table that issued it. Each handle MUST implement `Element` with a stride of 8 bytes, which are the native value alone, and with the alignment 4 in shader memory (Section 11.11.1 of `docs/design/slang-rhi.md`), because a handle can lie at an offset that is not a multiple of 8. No public function MUST build a handle from a number, because the checks of SLO-114 and SLO-117 rest on what the handle holds.

Each handle stands for one Slang type:

| Rust type | Slang type |
| --- | --- |
| `BufferHandle<T>` | `DescriptorHandle<StructuredBuffer<S>>`, with `S` the Slang type that `T` matches |
| `RwBufferHandle<T>` | `DescriptorHandle<RWStructuredBuffer<S>>`, with an `S` that holds no handle (SLO-115) |
| `TextureHandle` | `DescriptorHandle<Texture2D>`, with a texture that gives `float` values |
| `SamplerHandle` | `DescriptorHandle<SamplerState>` |
| `TlasHandle` | `DescriptorHandle<RaytracingAccelerationStructure>` |

`T` matches `S` under the rules of a bound buffer (Section 9.3, SLO-115). For a matrix or an array without handles, only the stride is therefore checked. The same rules MUST apply to a handle in a field of a structure, because two modules can give different structures the same name. The load describes an `S` that can hide a handle like any other, and `slang-rhi` refuses it (SLO-115).

To describe `S`, the load asks Slang for the layout of the buffer that the handle names, whether or not the code uses the heap, because the layout of the program does not hold it. KB-43 of `docs/design/slang-compiler.md` applies to that request, and `slango` does not guard against it.

The snapshot records a handle that no Rust type matches as `HandleType::Other`. It stands for these handles:

- The handle of any other resource, or of a buffer without a layout or a finite stride.
- The handle of a buffer whose elements lead back to a handle of the same buffer type, because the description of `S` would not end.
- The handle of a further buffer type when the handles of one parameter already lead to 128 of them, nested or side by side. A generic structure can name itself with a larger type argument in its handle, such as a `Grow<T>` with a handle of a buffer of `Grow<Box<T>>`, so the list `pointees` (Section 7.1) would not end. The name of this handle leaves out the type arguments of the elements, and the load still succeeds.
- An array of handles, and in a structured buffer also an array of structures that hold handles.

Behind more than one handle, the snapshot MUST record the name of a type without its type arguments, because the name of a generic type can grow exponentially with each handle. The name of an array there is that of its element type with the lengths, such as `DescriptorHandle[3][2]`.

SLO-114. For a `Buffer<T>` whose element holds a handle, `Buffer::from_slice` and `Buffer::write` MUST write the data through `create_buffer_with_handles` and `upload_buffer_with_handles` of `slang-rhi`, with the stride of the element and each handle at the offset that `Element` or `StructElement` gives. `slang-rhi` then records the handles in the buffer and checks them at each bind and submission (RHI-83 and RHI-88 of `docs/design/slang-rhi.md`), so `slango` keeps no record of its own. `Buffer::write` covers the whole buffer, so a later call needs only the tables of the handles last written.

A handle that `Buffer::read` returns has no table, because the bytes of the GPU do not name one. `Buffer::from_slice` and `Buffer::write` MUST fail with `ErrorKind::InvalidArgument` for a slice that holds such a handle.

A call MUST return a refusal of that check as `ErrorKind::InvalidArgument`, by the table of SLO-42. A wrong implementation of `StructElement` can only cause such a refusal, because `slang-rhi` compares the bytes, the offsets, and the declared types itself.

A buffer from `Buffer::zeroed` has no record until `Buffer::write` writes handles into it. A call that could write the buffer from a shader clears the record (RHI-83 of that design), so a later call that reads its handles is refused until `Buffer::write` writes them again.

## 9. The Call

### 9.1. Arguments by Name

A kernel's parameters are named globals and named parameters of the entry point, with no positional order, so the call addresses each one by its parameter path. `Kernel::call` returns a builder.

Its setter `set` records a plain value at a parameter path, its setter `bind` records a buffer for a parameter path, and both are infallible (API-6). This answers Q-18 of the architecture design for M3.

The builder `Call` follows these rules:

- It borrows the kernel and the bound buffers and clones neither. Every setter takes its path as `impl Into<Cow<'a, str>>`, so a path is a borrowed string or an owned one, such as `format!("lights[{i}].colour")` in a loop.
- `set` and `bind` take `&mut self`, and `dispatch` and `dispatch_groups` take `&self`. A dispatch therefore does not consume the call, and the same call can dispatch again with the same arguments.
- A later `set` or `bind` for a path replaces the earlier argument for that path, whichever setter gave it.
- Every mistake in the arguments is reported by the dispatch, never by a setter (Section 9.3).
- A path is looked up first among the used bindings, then among the `uniform` values of the entry point itself, and last among the unused bindings. Otherwise, an unused global parameter could receive the value that the program set for a parameter of the entry point with the same path.

The setters `texture` and `sampler` record a `Texture` or a `Sampler` for a parameter path under the same rules, and are infallible too.

### 9.2. Marshalling

SLO-12. The trait through which `set` takes a value MUST be sealed (API-8). It MUST check the value against the reflected scalar type, shape, and size of the parameter before it writes any byte, because a wrong value otherwise reaches the GPU as wrong numbers with no error.

SLO-13. `slango` MUST write every plain value at its reflected offset, element by element for vectors, matrices, and arrays, and MUST NOT copy the bytes of a Rust struct as a whole, because the reflected layout differs from every Rust layout (Section 3.4).

The sealed trait is `Value`, with `Copy` as a supertrait, so that `set` takes the value itself. It holds `bool`, `i32`, `u32`, and `f32`, which stand for `bool`, `int`, `uint`, and `float`, and arrays `[T; N]` of a value type, nested to any depth. A Rust array stands for any Slang type of the same nesting:

- `[f32; 3]` stands for a vector `float3` or an array `float[3]`.
- `[[f32; 3]; 2]` stands for a matrix `float2x3`, whose first index is the row, an array of vectors `float3[2]`, or an array of arrays `float[2][3]`.

A value matches its parameter when the scalar types are equal and the lengths of the nesting are equal, from the outermost to the innermost. The reflected size enters only when the value is written. A value that does not match gives `ErrorKind::InvalidArgument`, whose message names the parameter path, the Slang type, and the Rust type, and no byte is written.

A generated struct (Section 8) is no `Value`, because a structure among the plain values is set leaf by leaf (Section 7.1).

Each scalar is written at its reflected offset, and a `bool` as a 32-bit 0 or 1. A matrix is written row by row, as Section 3.4 states. Global plain values and plain values in constant buffers and parameter blocks go into uniform buffers that the call owns, and plain values of the entry point go into the immediates of the dispatch.

### 9.3. Validation Before Dispatch

SLO-14. The dispatch MUST check, before it submits any work, that every parameter path names a parameter of the kernel and that every used parameter is set. It MUST check that every value matches its parameter (SLO-12) and that the element stride of every bound buffer equals the reflected stride.

It MUST run the check of the element type of every bound buffer that SLM-5 of `docs/design/slango-macros.md` requires. It MUST check that every buffer belongs to the kernel's device and that every workgroup count is within the device's limit. It MUST return `ErrorKind::InvalidArgument` naming the parameter when a check fails, because wgpu reports these mistakes late, with less context, or not at all.

Each `Device` carries an identity that its clones share, because `==` cannot tell two wgpu devices apart (Section 3.2). A buffer belongs to the device whose identity it holds. Two `Device` values built separately from the same wgpu device therefore count as different devices.

The checks of SLO-14 follow these rules:

- A parameter that the kernel does not use may be omitted. An argument given for one gets every check and is then ignored.
- Every plain value of a used uniform buffer, and every plain value of the immediates, must be set. The immediates count as used (Section 7.1). A `DescriptorHandle` among them follows SLO-117 instead.
- A bound buffer must not be empty.
- An argument of one kind given for a parameter of another kind, among plain values, buffers, textures, and samplers, is rejected.

Textures and samplers follow these further rules:

- A texture or a sampler must belong to the kernel's device, as a buffer does.
- A bound texture and sampler must match the parameter (SLO-95). Only a texture from `slango::wgpu_30::texture_from_view` can lack the usage `TEXTURE_BINDING`.
- Every texture and sampler that the kernel uses must be given.

The check of the element type of a bound buffer (SLM-5 of `docs/design/slango-macros.md`) reads the element type that Section 7.1 records, with these rules:

- When the element of the parameter is a scalar or a vector of `bool`, `int`, `uint`, or `float`, the Rust element type of the buffer must have the same scalar type and number of components, such as `f32` for `float` or `[u32; 4]` for `uint4`. Otherwise the error names the parameter, the Slang type, such as `float`, and the Rust type, such as `u32`.
- When the element of the parameter is a scalar or a vector of another scalar type, no Rust element type matches it, and the error names it with the name that Slang gives it.
- When the element of the parameter is a structure, a matrix, or an array, the stride alone is checked for a buffer of scalars or arrays, so a `Buffer<[f32; 4]>` binds to a `StructuredBuffer<float2x2>` and to a buffer of a structure of 16 bytes. An element that holds a handle is the exception (SLO-115).
- A buffer of a generated struct (Section 8) binds only to a structure, by its stride and by the path, the offset, and the Slang type of each field at every depth (SLM-26 of `docs/design/slango-macros.md`), on both backends. It does not bind to an element that is not a structure. The error names the parameter, the structure, the Rust struct, and the first field that differs, and SLM-26 lists its texts. A nested structure is compared by its fields and not by its name.
- A buffer of the arguments of an indirect command binds only to a structure, by its stride and by the scalar type at the offset of each argument (Section 8.7). The error names the parameter and the Rust type, and for a structure also the first offset that differs.

By the owner's decision, a buffer of a plain type such as `[f32; 4]` matches a scalar or vector element exactly and a structure by its stride alone. That decision does not cover the argument types, which M22 adds. Their check is stricter, because an indirect command reads their values as counts.

The exact check also covers `bool` and every scalar type that no `Element` has, such as `half`, `double`, and the 8-bit and 16-bit integers, because SLM-5 covers every scalar and vector and the exact check is the sounder choice.

No `Buffer<T>` can therefore be bound to such a parameter, such as a `Buffer<u32>` to a `StructuredBuffer<bool>`. For a buffer of a plain type, matrices and arrays keep the check of the stride alone, as structures do, because SLM-5 requires the exact check only for scalars and vectors.

The dispatch runs the checks in this order and returns the first failure, all before any call of wgpu:

1. Each given argument, in the order given: its path, the kind of its parameter, and its value, its buffer, or its texture or sampler. A buffer is checked for its device, then that it is not empty, then its stride, then its element type, then, for a buffer of a generated struct or of the arguments of an indirect command, its fields, so a buffer of another stride gets the error about its stride. A texture is checked for its device, then by the conditions of SLO-95 in their order.
2. Each used parameter that no argument gives, in the order of the bindings, followed by the immediates.
3. One buffer bound to a read-only and to a read-write parameter, both used (SLO-44), then the same for the mip levels of the textures (SLO-96), and then each used sampler for a used read-only texture that it can sample (SLO-95).
4. The size in bytes of each buffer bound to a used parameter against `max_storage_buffer_binding_size` of the device, on the backend `wgpu` only, because slang-rhi reports no such limit. The size is that of the whole buffer, because a binding covers it whole.
5. The workgroup count along each axis against the device's limit for that axis. The backend reports one limit for each axis: slang-rhi reports them apart, such as 2147483647 along x on the NVIDIA RTX 4070, and the backend `wgpu` reports its one limit three times, so its messages do not change.

A mistake of the caller in these checks gives `ErrorKind::InvalidArgument`, whose message names the kernel and the parameter. The message for an unknown path lists the parameters of the kernel. For the path of a structure or an array, it names a field or an element that a call can set. A reflected layout that cannot hold a value gives `ErrorKind::UnsupportedParameter`.

SLO-44. A dispatch and a draw MUST fail with `ErrorKind::InvalidArgument`, naming both parameters, when one buffer is bound to a read-only and to a read-write parameter of the same call or draw, on both backends, in the shared checks. A draw MUST fail the same way when a buffer that it takes as a vertex buffer or as its index buffer is also bound to a read-write parameter of that draw. The check considers only the parameters that the kernel or the pipeline uses, so a buffer given for an unused parameter, which is then ignored (Section 9.3), takes no part in it. It finds the same buffer through an identity that each `Buffer<T>` keeps and its clones share, so a clone of a buffer counts as that buffer. SLO-118 extends the check to the entries of resource tables.

The shared check, `check_shared_buffers` in `crates/slango/src/call.rs`, follows these rules:

- It compares each buffer of a used read-only parameter with the buffers of the used read-write parameters.
- A draw also passes its reads: the vertex buffer of each used attribute and the index buffer of `submit_indexed`. The check compares them with the buffers of the used read-write parameters. The buffer of an unused attribute is not compared.
- A vertex or index buffer that is also bound to a read-only parameter is valid, because both uses only read it.
- The message names both uses, in one of three forms: a read-only parameter, the vertex buffer of an attribute, or the index buffer, each with the read-write parameter. The form for a parameter reads "one buffer is bound to the read-only parameter `x` and to the read-write parameter `y` of" the kernel or pipeline, and goes on to say that one buffer cannot be both read only and written in one dispatch or draw, so separate buffers are bound.

Without this check, wgpu's validation rejects such a dispatch, which would give `ErrorKind::Backend` (Section 3.8). On D3D12, the read-only binding needs a shader-resource state and the read-write binding the state of unordered access, which one buffer cannot hold at once, and slang-rhi keeps one required state for each resource, so the later binding would win without an error (inferred, not run). One shared check ahead of both backends gives the same kind and text on both and closes that gap of RHI-20 of `docs/design/slang-rhi.md`. Two parameters that are both read-only, or a buffer bound to one read-write parameter, stay valid. One buffer bound to two read-write parameters also stays valid, because wgpu allows it and slang-rhi writes through both on Vulkan and on D3D12, for a dispatch and for a draw (Section 3.11).

SLO-95. A dispatch, a draw, a trace, and a function call MUST check each bound texture and sampler against its parameter, in the shared checks on both backends, and MUST fail with `ErrorKind::InvalidArgument` and the name of the parameter when one of these conditions does not hold. A resource that does not match its parameter is not valid use of the graphics API:

- The shape of the texture is that of the parameter, and its numeric kind is that of the elements of the parameter. Normalized, floating-point, and depth formats read as `float`.
- A texture for a read-only parameter can be sampled. One for a read-write parameter was created with `with_storage` and has one mip level or is the handle of one.
- A sampler with a comparison is bound to a `SamplerComparisonState`, and every other sampler to a `SamplerState`.

The shared checks do not compare the format of a texture with that of its parameter, because the snapshot does not hold it (SLO-94). `slang-rhi` refuses another format at the bind (RHI-63 of `docs/design/slang-rhi.md`), and the backend `rhi` MUST report that refusal with `ErrorKind::InvalidArgument` and the name of the parameter, because the cause is also a texture that does not match its parameter. The refusal covers read-write parameters and read-only ones with integer elements.

On the backend `wgpu`, `slango` compares no format. It has no read-write textures (SLO-98), and a format that Slang writes for a read-only texture does not reach the driver: the SPIR-V of Slang goes through naga, which writes the format `Unknown` for every sampled image (read, `naga/src/back/spv/mod.rs:368-373` of naga 30.0.2, the output was not inspected).

The calls MUST also fail with that kind, naming the parameter of the sampler, when a used sampler can validly sample none of the used read-only textures and there is at least one. This is the rule of RHI-69 of `docs/design/slang-rhi.md`:

- A sampler with a linear `filter` or `mip_filter` needs a texture whose format has `LINEAR_FILTER`.
- A sampler with a comparison needs a depth texture.

This check of the pairs MUST NOT run for a kernel or a pipeline that uses the bindless heap, for the reason that RHI-87 of that design gives.

The shader decides which sampler meets which texture, and shader source is trusted input (Section 1.6), so the check refuses only a call in which no pair can be valid. A mixed call, such as a shadow map beside colour textures, and a call with samplers and no texture are accepted. The documentation of `SamplerOptions` MUST state which textures the shader may sample through each kind of sampler. On the backend `rhi`, no check finds a wrong pair in a mixed call, while wgpu checks the pairs that the shader uses.

SLO-96. The calls of SLO-95 MUST fail with `ErrorKind::InvalidArgument`, naming both parameters and the mip level, when a read-only and a read-write parameter hold a common mip level of the same layer of one texture. The check MUST compare only the textures of parameters that the entry points of the call use, because the texture of an unused parameter cannot conflict: the backend never passes it to slang-rhi (Section 9.6). Two read-write parameters may hold the same mip level.

This is the rule of RHI-64 of `docs/design/slang-rhi.md`, reported before the backend so that the message names the parameters. Every `Texture` of `slango` holds all layers of its mip levels, so two of them that share a mip level always share its layers. The check finds the same texture through an identity that every clone and every handle of a level shares.

SLO-15. The dispatch MUST open an error scope around the work it records and submits, and MUST return each validation error that remains as `ErrorKind::Backend`, because an error that reaches wgpu's uncaptured-error handler is lost to the caller.

### 9.4. Dispatch and Results

`dispatch` takes the element counts of three axes and derives each workgroup count by rounding the element count divided by the thread group size up. The kernel therefore guards the threads past the end itself, as the illustration of Section 5.2 does.

`dispatch_groups` takes the workgroup counts directly. A workgroup count over the device's limit is an error (Section 9.3).

A count of zero along any axis runs no thread, and the dispatch succeeds once the arguments pass the checks. A dispatch returns once its work is submitted, without waiting for it. Its results come back through `Buffer::read` on a buffer that the caller bound (SLO-11), which sees them because it submits its copy on the same queue after the dispatch.

### 9.5. The Draw

`RenderPipeline::draw` returns the builder `Draw`, which follows the rules of Section 9.1 for `Call`. Its setters `set`, `bind`, `texture`, and `sampler` record parameters as those of a call do (Sections 8.1 and 9.1).

A matrix is set row by row (Section 9.2), so a transform written in Rust as rows works with `mul(transform, vector)` in Slang (Section 3.9). These setters record the rest of a draw:

- `vertex`: The buffer of a vertex attribute, named by its parameter path (Section 7.4).
- `target`: The colour target, a `Texture`, which every draw needs.
- `clear`: A colour as `[f32; 4]`, to which the draw clears the colour target first. Without it, the draw keeps the target's contents.
- `depth`: The depth target, a `Texture`, which a pipeline with a depth format needs and every other pipeline rejects.
- `clear_depth`: A depth as `f32`, to which the draw clears the depth target first. Without it, the draw keeps its contents.
- `instances`: The count of instances, 1 by default. It is a setter, because most draws have one instance and a second bare number beside the count of vertices is easy to swap.

The arguments of parameters and the vertex buffers are separate namespaces. A later `vertex` for a path replaces an earlier `vertex` for that path, and the setters of parameters replace each other as those of a call do.

The draw ends with `submit`, which takes a count of vertices, or with `submit_indexed`, which takes a `Buffer<u32>` of indices and a count of indices. Each records one render pass with one draw, submits it, and returns once the work is submitted, without waiting, as a dispatch does (Section 9.4). A count of zero is a successful draw once the arguments pass the checks, and it still clears the targets that the draw clears.

SLO-26. The draw MUST run the checks of SLO-14 on its parameters and the checks below before it submits any work. It MUST return `ErrorKind::InvalidArgument` naming the pipeline's entry points and the parameter or target, because wgpu reports these mistakes late, with less context, or not at all.

The draw shares the checks of its parameters with a call, so every rule of Section 9.3 for a parameter holds for a draw. It runs the checks in this order and returns the first failure, all before any call of wgpu:

1. The given arguments: each argument of a parameter, in the order given, as Section 9.3 states, then each vertex buffer, in the order given. A vertex buffer names a vertex attribute, belongs to the device, is not empty, and has the attribute's scalar type and component count.
2. The missing arguments of parameters: each used parameter that no argument gives, as Section 9.3 states.
3. The shared buffers of SLO-44, with the vertex buffers of the used attributes and the index buffer among the reads.
4. The missing vertex buffers: each used vertex attribute without a buffer, in the order of locations. An unused parameter or attribute may be omitted. An argument or a vertex buffer given for one gets the checks of step 1 and is then ignored, so it takes no part in step 3 and its length does not count in step 6.
5. The targets. A colour target is required, and it belongs to the device, is a 2D texture with one mip level or the handle of one level of a 2D texture (SLO-92), has the pipeline's colour format, and has the usage `RENDER_ATTACHMENT`. The size of the draw is that of the level.

   A depth target is required exactly when the pipeline has a depth format. It is checked as the colour target is, against the depth format, and must have the size of the colour target.

   A depth given to `clear_depth` must be from 0.0 to 1.0, otherwise `ErrorKind::InvalidArgument`. This check runs even when the draw has no depth target, and such a draw ignores a valid depth.
6. The counts. The used vertex buffers that step per vertex must have one length, and so must those that step per instance.

   With `submit`, the count of vertices is at most the length of the buffers per vertex. With `submit_indexed`, the index buffer belongs to the device and is not empty, and the count of indices is at most its length and is not bounded by the vertex buffers. The count of instances is at most the length of the buffers per instance, when there are any.

The draw does not read the values of an index buffer (Section 16). It records and submits its work inside an error scope, and returns each error that remains as `ErrorKind::Backend`, as SLO-15 states for a dispatch.

`slango` makes no check of its own that one mip level is both bound and a target of one draw. wgpu's validation rejects it (Section 3.9), and on the backend `rhi`, `slang-rhi` refuses it (Section 9.7). A draw checks one buffer bound to a read-only and to a read-write parameter as a dispatch does, in step 3 above, and also refuses a vertex or index buffer that is bound to a read-write parameter of the draw (SLO-44).

### 9.6. The Call on the Backend `rhi`

SLO-39. On the backend `rhi`, a dispatch MUST run every check of SLO-14 in the order of Section 9.3 before any call into `slang-rhi`, with the limit of thread groups that `slang-rhi` reports for the device (RHI-29 of `docs/design/slang-rhi.md`). It MUST then build the same byte image of each uniform block and of the immediates that the backend `wgpu` builds (Section 9.2), and write each used argument into the shader objects of the kernel's pipeline by the rules of this section, all inside one compute pass of one command encoder, before it submits the command buffer.

The checks and the marshalling read only the snapshot and the arguments, so both backends share them, and a mistake gets the same kind and text on both.

The backend reaches each parameter through the objects of `slang-rhi` in this way:

- The root object of the bound pipeline holds the global parameters. The object of the entry point, `ShaderObject::entry_point(0)`, holds the parameters of the entry point: its `uniform` plain values, which the backend `wgpu` passes as immediates, and its resources and blocks. The place of each binding that the walk records (Section 7.1) says which object a binding starts from.
- A parameter path is resolved one segment at a time from the object that its place names. A segment that names a constant buffer, a named `cbuffer`, or a parameter block descends into its object with `ShaderObject::object` (RHI-22 of `docs/design/slang-rhi.md`). The segment that names a buffer, a texture, a sampler, or the outermost structure or value of a plain value ends the descent, and `offset_of` gives its offset in the object that the descent reached.
- A plain value is written as part of its top-level field. For each top-level field of an object that holds plain values, the backend writes the bytes of the byte image from the field's uniform offset, for its uniform size, with one `set_data`. The offsets of the snapshot and of the shader object come from the same reflection of the same program, so the slice holds exactly the leaves of that field, which the former assumption SOA-10 stated and Section 3.11 confirms. A matrix among them is written row by row at its reflected row stride (SLO-46). A top-level field that holds a pointer is the exception: the backend writes each of its plain values alone, because `set_data` refuses bytes that cover a pointer (RHI-11 of `docs/design/slang-rhi.md`).
- A buffer is written with `set_buffer`, a texture with `set_texture` or, for the handle of one mip level, `set_texture_view`, and a sampler with `set_sampler`, each at array index 0 (RHI-25, RHI-63).
- A parameter that the kernel does not use gets the checks of SLO-14 and is then not written, as on the backend `wgpu`.

`slang-rhi` refuses a bind that leaves a needed parameter unset. That refusal never reaches a caller of `slango`, because the shared check of the missing arguments runs first and names the parameter (Section 9.3).

A lookup that finds no parameter for a path of the snapshot would be a defect of `slango`, because both come from one program. The dispatch then fails with `ErrorKind::Backend` and a message that names the path, and it submits nothing. The same holds for a mismatch between the plan of the call and the bindings of the kernel: a plan entry past the bindings, plain values for a binding that holds none, or no argument at the position of an entry. Each is an error of the kind `Backend` that names the kernel, and the dispatch never skips a binding. A slice of the byte image outside its block and a bound buffer that holds no buffer of slang-rhi are errors of that kind too.

A load refuses what this descent does not reach, before any dispatch (Section 7.6): a resource inside a structure that is a plain parameter or a field of one, for which the descent has no step, and a constant buffer whose element is not a structure, which has no top-level field to write with `set_data` (Section 3.11). Both work on the backend `wgpu` (Section 6.5).

The dispatch derives its thread group counts as Section 9.4 states and calls `ComputePass::dispatch`, finishes the encoder, and submits the command buffer to the queue of the device. It returns once the work is submitted, without waiting, as on the backend `wgpu`. `Buffer::read` waits on the host (SLO-40).

One buffer bound to a read-only and to a read-write parameter of one call fails the shared check of SLO-44 before any call into `slang-rhi`, as on the backend `wgpu`.

### 9.7. The Draw on the Backend `rhi`

SLO-41 creates the render pipeline. A draw on the backend `rhi` runs every check of SLO-26 in the order of Section 9.5 before any call into `slang-rhi`, and then records one render pass with `CommandEncoder::render_pass` (RHI-27 of `docs/design/slang-rhi.md`) with these parts:

- The colour attachment is the view of the colour target. It is cleared to the colour of `clear` when the draw has one, and otherwise keeps its contents.
- The depth attachment, when the pipeline has a depth format, is the view of the depth target. It is cleared to the depth of `clear_depth` when the draw has one, and otherwise keeps its contents.
- The render state, which `slang-rhi` sets at each draw, has one viewport from the origin over the whole colour target with the depth range 0 to 1, one scissor rectangle over the whole target, one vertex buffer for each stream, which is the buffer that the draw gives for the slot of a used attribute or the device's buffer of zeros for an unused one (Section 7.7), and, for `submit_indexed`, the index buffer with 32-bit indices.
- The parameters are written with the same writer as a call, into the root object of the bound pipeline for the global parameters, and into the entry point object of the stage for the parameters of a render entry point, by the scope of each binding (Sections 7.7 and 9.6).
- `submit` draws the count of vertices and the count of instances, and `submit_indexed` draws the count of indices and the count of instances.

The draw then finishes the encoder and submits the command buffer, and returns without waiting, as on the backend `wgpu`. An error of `slang-rhi` during the draw maps by SLO-42 with the detail "slang-rhi rejected the draw of the render pipeline of `v` and `f`", so an `InvalidArgument` of `slang-rhi` becomes `Backend`, or stays `InvalidArgument` when the code of the pipeline uses the bindless heap.

The writer of a call also sets textures with `set_texture` and samplers with `set_sampler`, so a compute kernel that samples a texture runs on the backend `rhi` as well.

The conventions of a draw of Section 3.9 are conventions of `slango` on both backends, by the decision of the design that answers SOQ-9 (Section 15). On the backend `rhi`, slang-rhi meets them through the negative viewport height of its Vulkan backend and the native conventions of D3D12, which the `gpu` tests of `slang-rhi` confirmed on both (Section 3.11), and the `gpu` tests of Section 13.7 check each convention on both backends of `slango`. One convention differs: on Vulkan, slang-rhi clamps a depth outside the range 0 to 1 instead of clipping the geometry (Section 3.11). The crate documentation states that difference, and the `gpu` test of the clipping skips the backend `rhi` on Vulkan (Section 13.7).

`slang-rhi` refuses a mip level that the pass both binds and draws into, because that breaks valid use of the graphics API (RHI-27). The draw then fails with `ErrorKind::Backend`, as on the backend `wgpu`, or with `ErrorKind::InvalidArgument` when the code of the pipeline uses the bindless heap (SLO-42).

### 9.8. The Dispatch of Rays

SLO-55. `RayTracingPipeline::trace(&self, ray_generation: &str) -> Trace<'_>` MUST return a builder with the setters `set`, `bind`, `texture`, and `sampler` of a `Call` (Section 9.1) and `tlas` of SLO-51, for the global parameters of the merged snapshot of the pipeline. `Trace::dispatch(&self, size: [u32; 3]) -> Result<()>` MUST run every check of SLO-14 and SLO-44 on the merged snapshot before any call into `slang-rhi`, and MUST fail with `ErrorKind::NotFound` when the name is not a ray generation shader of the pipeline, and with `ErrorKind::InvalidArgument` when the size breaks the limits of RHI-40 of `docs/design/slang-rhi.md` for the device. It MUST then write the arguments into the root object of a ray tracing pass with the writer of a call (Section 9.6), dispatch the rays with the position of the ray generation shader in the table, finish the encoder, submit the command buffer, and return once the work is submitted, without waiting.

The setters of a `Trace` take `&mut self` and its dispatch takes `&self`, as those of a `Call` do (Section 9.1), so a dispatch of rays does not consume the trace, which can dispatch again with the same arguments.

As built, the dispatch checks in this order: the name of the ray generation entry point, the arguments by `check_arguments` and `finish` of the module `call` on the merged bindings with no immediates, as a call does, and then the size. Because the checks run on the merged snapshot, a trace needs every global parameter that an entry point of the pipeline uses, also one that only another ray generation entry point reaches, and the documentation of `Trace::dispatch` says so. The graphics API binds the parameters of the whole pipeline, so the design keeps that rule rather than a set of parameters for each ray generation entry point. The flags of the pipeline are checked with the arguments (SLO-138). The errors name the subject "the ray tracing pipeline traced from" the ray generation entry point, with the operation "trace rays with a ray tracing pipeline".

The check of the size is the shared function `check_rays`, which checks two bounds:

- Each extent is at most the largest extent along its axis. The backend pipeline returns that extent from the limits of a compute dispatch of the device, as the largest number of thread groups times the largest size of a thread group, as RHI-40 of `docs/design/slang-rhi.md` computes it.
- The product of the three extents is at most 2^26, the constant `MAX_RAYS` of `slango`, which repeats the bound of RHI-40.

On the backend `wgpu`, the pipeline is uninhabited, so the method that returns the extents has no body to run.

After the checks, the backend `rhi` records one ray tracing pass, binds the pipeline with its shader table, writes the arguments with the writer of a call, dispatches, and submits. The backend `rhi` converts the position of the ray generation entry point to the index that slang-rhi takes and fails with `ErrorKind::Backend` for a position past it, which a table that slang-rhi created cannot hold. The dispatch of a kernel, the draw, and the trace record their pass through shared functions of the module `kernel` of the backend `rhi`. A recording step runs the closure that records the pass and maps a failure of the writer of a call to the error of the subject, and a submitting step creates the encoder, runs the recording step, and finishes and submits the work. A batch uses the recording step alone (SLO-121). Each caller keeps only the closure of its own kind of pass, because the three passes of `slang-rhi` are different types with different binds and commands.

The size of a dispatch of rays counts rays, one for each element, and not thread groups, so `slango` does not divide it as it divides the element count of a call (Section 9.4). A size with an extent of 0 runs nothing and is valid, as a dispatch of 0 groups is.

The image of a dispatch is a buffer that the ray generation shader writes, such as a `RWStructuredBuffer<float4>`, or from M20 a read-write texture (SLO-94). An accumulation across dispatches, as example 6 does, keeps such a buffer and binds it to each dispatch.

### 9.9. Ray Queries

SLO-51. The walk MUST accept, as a parameter of every stage that it walks, a `RaytracingAccelerationStructure` among the global parameters, in a constant buffer, or in a parameter block, as a binding of its own kind with its path and usage. `Call::tlas(&mut self, path: impl Into<Cow<'a, str>>, tlas: &'a Tlas) -> &mut Self`, which follows the setters of a `Call` (Section 9.1), and `Trace::tlas` MUST bind a `Tlas` to such a parameter, and the checks of SLO-14 MUST treat it as a binding: an unknown path, a path of another kind, a `Tlas` of another device, a stale `Tlas` (SLO-50), and a used parameter that no call sets each fail with `ErrorKind::InvalidArgument`. The backend `rhi` MUST write it with `set_acceleration_structure` (RHI-36 of `docs/design/slang-rhi.md`). A render pipeline whose stages use such a parameter MUST fail at `RenderPipeline::new` with `ErrorKind::UnsupportedParameter`, because the owner's decision 3 of Section 15.17 of the architecture design covers ray queries from compute kernels only.

The walk records the binding with the variant `Resource::AccelerationStructure`, whose encoding is the tag 4 after the tags of the other resources. `__private::precompile_file` describes such a parameter and whether the kernel uses it, and an encoded snapshot can hold the binding, so the load of the snapshot on the backend `wgpu` rejects a kernel that uses it as `Device::load_module` does (SLM-27 of `docs/design/slango-macros.md`).

The refusal of a render pipeline concerns an acceleration structure that a stage uses, as the rule states, so that a module whose kernels use a global acceleration structure still creates render pipelines from its other entry points.

The ray queries of a kernel need no pipeline of their own: a kernel that declares `RayQuery` and calls `TraceRayInline` on a bound top-level structure is a compute kernel, loaded and dispatched as Sections 7.6 and 9.6 state, with the feature check of Section 6.6 at its load. A `Tlas` holds the clones of its `Blas` values, the top-level structure of `slang-rhi` holds clones of the bottom-level structures that it names (RHI-37 of `docs/design/slang-rhi.md`), and slang-rhi defers the deletion of every object until the GPU has finished with it (Section 3 of that design), so a program that drops its `Tlas` after a call is sound.

### 9.10. Plain Values on the CUDA and CPU Device Types

SLO-62. The marshalling MUST write a `bool` as one byte, 0 or 1, where the walk records the size of its scalar as 1, and as a 32-bit 0 or 1 where it records 4, and MUST refuse any other size of a `bool` with `ErrorKind::UnsupportedParameter` at load.

On PTX and host-callable, a `bool` takes 1 byte (Section 3.13), and the walk records the size of the scalars of each plain value of `bool` with uniform data from the layout of its scalar, through the layouts of its elements, rows, and components, so the marshalling knows the width of every `bool` that it writes. Every other scalar takes 4 bytes. The encoding of a layout snapshot gives a `bool` of 1 byte a code of its own beside the four scalar types, although no snapshot of SPIR-V holds one. Writing the reflected width supports the type on these device types with no change of `Value`, while a refusal would make every kernel with a `bool` parameter fail there for a width that the marshalling can write. The writer still checks that the bytes stay within the scalar, so a width that no target gives cannot write outside it.

The other differences of layout on these targets, such as the sizes of constant buffers and parameter blocks and the one block of global uniforms, need no rule, because `slango` writes every plain value at the offset that the walk reads from the target (SLO-13). The element structures that the probe compared have the scalar layout of SPIR-V on both targets, and a generated struct of `slango-macros` for such a structure binds there. On CUDA, other structures can have a different layout (Section 3.13), and the check of Section 9.3 then refuses the buffer, because the stride or the offset of a field differs.

### 9.11. The Call Shape and Broadcasting

A function call runs the function once for each element of its call shape. Only the leading dimensions of a tensor take part in it, and Section 7.10 gives the trailing dimensions of each parameter type.

SLO-72. A function call MUST derive the call shape by these rules, before it generates a kernel, and MUST fail with `ErrorKind::InvalidArgument` where a rule is broken, because a wrong shape would index past a tensor:

1. The trailing dimensions of a tensor equal those of the parameter type exactly. They never stretch.
2. Without a mapping, the leading dimensions of a tensor align with the last dimensions of the call, so a tensor of a smaller argument rank lacks the first ones.
3. With `map`, the leading dimension at position `i` is the dimension `dims[i]` of the call. The list has one entry for each leading dimension, and its entries are distinct and from 0 to 7.
4. The call rank is the smallest rank that holds every leading dimension, and at most 8. Every dimension of the call has a tensor that takes part in it.
5. The sizes that the tensors give to one dimension of the call are equal, or 1. The size of the dimension is the one that is not 1, or 1.
6. A plain value takes part in no dimension.
7. These rules cover the tensors of the parameters, `out` and `inout` included, and not a result. The shape of a result is the call shape followed by the trailing dimensions of the return type, where the result may lack first dimensions of size 1. `map` does not apply to it.

A tensor of size 1 in a dimension, or without it, is stretched: every element of the call along that dimension reads the same element. A call without a tensor has the rank 0 and one element.

A `map` can come before or after the `tensor` of its parameter, and a later `map` of the same name replaces the earlier one. A `map` for a parameter with a plain value, or for a global parameter, fails with `ErrorKind::InvalidArgument` when the call runs.

This table gives examples of the rules. `scalar` and `float3` are the types of the parameters `a` and `b`.

| Types | Shape of `a` | Shape of `b` | Call shape |
| --- | --- | --- | --- |
| `scalar`, `scalar` | `[4]` | `[4]` | `[4]` |
| `scalar`, `scalar` | `[3, 1]` | `[4]` | `[3, 4]` |
| `scalar`, `scalar` | `[]` | `[2, 4]` | `[2, 4]` |
| `scalar`, `float3` | `[5]` | `[5, 3]` | `[5]` |
| `scalar`, `float3` | `[5]` | `[3]` | `[5]` |
| `scalar`, `scalar` with `map("a", &[0])` | `[3]` | `[3, 4]` | `[3, 4]` |
| `scalar`, `scalar` with `map("a", &[1])` and `map("b", &[0])` | `[4]` | `[3]` | `[3, 4]` |
| `scalar`, `scalar` | `[3]` | `[4]` | Error of rule 5 |
| `scalar`, `float3` | `[5]` | `[5, 4]` | Error of rule 1 |

SLO-73. A tensor that a call writes, which is the result, an `out` or `inout` argument, or in `backward` the gradient of an `inout` argument, MUST take part in every dimension of the call whose size is above 1, with that size, and MUST have no dimension of stride 0 and a size above 1. Otherwise the call MUST fail with `ErrorKind::InvalidArgument`, because two writes would go to one element of the tensor in no defined order.

The rule on the stride 0 covers the trailing dimensions as well. A view that `broadcast_to` stretched along the components of a `float3` is refused for an `out` or `inout` parameter, although each element of the call has a place of its own.

The gradient of an `in` argument is no written tensor under this rule, because SLO-76 adds the values of several elements to one location, so a stretched input gets the sum of the gradients of all elements that read it.

The rules are those of SlangPy (Section 3.14), except that a mismatch of a trailing dimension is an error and that the padding of missing dimensions is always on. `map` states another alignment where padding would hide a mistake.

### 9.12. The Function Call

A `FunctionCall` sets the arguments by the names of the parameters, as a `Call` does. A name that no parameter has can name a global parameter of the user's module or of a module that it imports, which `set`, `bind`, `texture`, and `sampler` set under the rules of Section 9.1. No name is both, because SLO-67 refuses such a function.

A function that reads a global parameter which the call does not set fails as a used parameter of a kernel does (SLO-14). On the CUDA and CPU device types, that covers every global parameter that the module and its imported modules declare (SLO-61).

A `FunctionCall` borrows its tensors, so a program builds a new one in each iteration of a loop whose body creates a tensor for it.

SLO-74. A function call MUST make these checks in this order, before it generates a kernel, and MUST report each failure with `ErrorKind::InvalidArgument` and the name of the argument. Check 8 MUST run again after the generation, and `evaluate` MUST allocate its result only after every check has passed. A call that fails before the generation costs no compile.

On D3D12, a call of a function whose module, or a module that it imports, declares a global pointer MUST fail before all of them with `ErrorKind::Unsupported`, with a message that names the parameter (Section 6.9). The checks are these:

1. Every name is known, no name is set twice in two ways, such as by `set` and `tensor`, and every parameter is set. In `backward`, an `out` parameter may stay unset.
2. An `out` or `inout` parameter that is set has a tensor, and every `map` names a tensor argument. `result` is set only for `run`, on a function that does not return `void`, and `cotangent` only for `backward`.
3. Every tensor belongs to the device, and its element type is the scalar type of the parameter. Every plain value matches its parameter under Section 9.2. No value is converted.
4. In `backward`, the call keeps the conditions of SLO-75 that need no shape. The shapes then keep SLO-72 and SLO-73, and the cotangent stretches to the call.
5. The call has at most 2^31 elements, and its dispatch grid fits the limit of the device.
6. The storage buffers that the generated kernel declares, with those of the global parameters that the call binds, are at most as many as the device allows for a shader stage, where the backend reports that limit.
7. Each of those buffers is at most as large as the device can bind as a storage buffer, where the backend reports that limit. The size is that of the whole buffer, because a binding covers it whole.
8. No buffer that the kernel writes, that of a gradient included, is bound to a second parameter of the kernel, global parameters included.

`evaluate` has two checks of its own. It checks that `T` is the scalar type of the return type before check 3, and that its new tensor is within the bound of Section 8.5 and the largest buffer of the device after check 5.

Every product and sum of sizes, strides, and offsets in these checks and in Section 8.5 MUST be computed with checked arithmetic, and an overflow MUST fail as the check that needs the number does. A wrapped number would pass a check and index outside a tensor.

Before the generation, check 8 covers the tensors and the result, whose access the signature gives, and takes each buffer of a global parameter as read. After the generation and before the dispatch, it runs again with the access of each global parameter, because only the compiled kernel shows whether the function writes a global buffer. That second run leaves out the global buffers that the compiled kernel does not use.

The checks of SLO-14 on the global parameters that the function reads need the generated kernel as well, so they run after the second run of check 8 and before the dispatch. A function that uses a global acceleration structure fails when its kernel is generated, with `ErrorKind::Unsupported`, because a `FunctionCall` has no setter for one. No failed check reaches the device, so each leaves every tensor unchanged.

The generated kernel declares one storage buffer for each argument tensor that it reads or writes, for the result or the cotangent, and for each bound gradient.

On a device with the default limit of wgpu, 8, a `backward` call with three `in` tensors that have gradients and a cotangent takes 7 and fits, and one with four takes 9 and fails. `Device::new` requests the adapter's values of the limits in checks 6 and 7 instead, and a device that the caller supplies keeps its own (Section 12). The backend `rhi` reports neither limit, so checks 6 and 7 do not run there.

Check 8 is stricter than SLO-44, which lets two read-write parameters share a buffer, because the code of Slang promises the driver nothing about two aliased bindings, and both would write. Two views of one buffer count as the same buffer, with these consequences:

- `f(x, x)` with a gradient needs one gradient tensor for each argument, whose sum the caller takes.
- A program that packs its parameters into one buffer can pass slices of it as inputs of one call, but the gradient of each slice needs a buffer of its own. A call that updates the packed parameters takes them as one tensor, not as several slices.

The dispatch has the size `[64, 1, 1]` for each group. With `g` groups needed and a limit of `m` groups along the first axis, the grid is `[g, 1, 1]` when `g` is at most `m` or the device reports no limit, and otherwise `[m, ceil(g / m), 1]`.

The `row` of the generated kernel is 64 times the first count. The bound of 2^31 elements keeps the flat index within `uint` for the unused invocations of the last row.

`run` executes the call and discards the return value unless `result` names a tensor for it. `evaluate` returns a new tensor of the call shape followed by the trailing dimensions of the return type. It fails with `InvalidArgument` when `T` is not the scalar type of the return type, when the function returns `void`, or when `result` is also set.

Both `run` and `evaluate` ignore the gradients of their tensors, so a program can pass one tensor to a primal call and to `backward`.

An `inout` argument has one binding, which each element reads and then writes. A `FunctionCall` keeps its arguments after a run, as a `Call` does, so a program can run it again.

### 9.13. Gradients

`backward` runs the backward derivative of the function, the vector-Jacobian product, for every element of the call. Forward mode is not offered (Section 1.5).

SLO-75. `backward` MUST treat the gradients of the arguments by the table after this paragraph, MUST take the cotangent of the return value from `cotangent`, MUST write no primal value, and MUST never set a gradient to zero by itself. A caller can then sum the gradients of several calls, as an optimizer needs, and clears them with `Tensor::fill`.

| Argument | Primal tensor | Gradient tensor |
| --- | --- | --- |
| `in`, differentiable | Read | The call adds the gradient to it. Without one, the gradient is discarded |
| `in`, a plain value | Read | None. Its gradient needs a tensor of rank 0 instead of the value |
| `in`, `no_diff` | Read | An attached gradient is an error |
| `in`, of an integer or `bool` type | Read | None. Only a `Tensor<f32>` can have a gradient, and a `bool` takes no tensor |
| `out` | Not read and not bound. It still shapes the call | Read as the cotangent. Without one, the cotangent is zero |
| `inout` | Read, as the value before the call | Read as the cotangent of the output, then replaced by the gradient with respect to the input. Without one, the cotangent is zero |
| `out` or `inout`, `no_diff` or of an integer type | As in the two rows above | None. An attached gradient of a `no_diff` one is an error. The derivative leaves such an `out` argument out |

The return value has no argument, so `cotangent` gives its cotangent directly, and a program needs no tensor for a result that `backward` does not write. Without it, the cotangent of a differentiable return value is zero.

A cotangent is only read, so it stretches: each of its leading dimensions aligns as in rule 2 of SLO-72 and has the size of the dimension of the call or the size 1. It does not shape the call. A tensor of rank 0 that holds 1 therefore gives the gradient of the sum of a scalar result.

`backward` MUST fail with `ErrorKind::InvalidArgument` in these cases, because the call would have no meaning or no effect:

- The function lacks the modifier `Differentiable` in reflection.
- Every cotangent would be zero, because `cotangent` is not set and no `out` or `inout` argument has a gradient.
- `cotangent` is set, and the return type is `void` or holds integers.
- The cotangent does not stretch to the call, because it has more leading dimensions than the call, has one whose size is neither 1 nor that of the call, or lacks the trailing dimensions of the return type.
- No `in` or `inout` argument has a gradient.
- A `no_diff` parameter has a gradient attached.
- `result` is set, because `backward` computes no result.

In the same way, `run` and `evaluate` MUST fail with `ErrorKind::InvalidArgument` when `cotangent` is set, because only `backward` reads it.

Reflection reports a function with only a forward derivative as differentiable (Section 3.14), so `backward` on one fails with `ErrorKind::Compile` and the text of Slang. A differentiable function with a loop that needs `[MaxIters]` or `[ForceUnroll]` and has neither never reaches `backward`, because its module fails to load (Section 3.14).

A program that calls `run` and then `backward` on a function with an `inout` parameter passes the value from before the `run`, because `run` has replaced it. The documentation of `backward` states this.

SLO-76. The generated kernel MUST add to the gradient of an `in` argument without an optional feature of the device, because a device without float atomics would otherwise give no gradients, or wrong ones as SlangPy does (Section 3.14). It MUST use one of these forms:

- On a GPU target, each invocation stores its values and their position in groupshared memory. After a barrier, the first invocation of each distinct position sums the values of that position and adds the sum to the gradient through a compare-exchange loop on a `RWStructuredBuffer<uint>` over the storage of the gradient.
- On a GPU target, for a gradient whose groupshared memory would exceed the bound, each invocation runs the compare-exchange loop for each of its values.
- On host-callable code, each invocation adds with a plain addition. Slang refuses groupshared memory for that target.

Both forms for a GPU target run on D3D12 as well (Section 3.14). On Metal, their compare-exchange could lose an addition through a defect that was read in the source of naga and not observed (NKB-5 in Section 3.5).

The loop of the generated kernel carries `slango_seen` into its next round. The GLSL route of SLO-65 keeps that value in a variable, so NKB-4 does not affect it.

A gradient of `E` values for each element of the call takes `256 * (E + 1)` bytes of groupshared memory: 64 positions, and `64 * E` values. All values of one element share a position, the one of the first value, because two elements of the call read either the same trailing values or none in common (SLO-70).

The values are declared as `groupshared float slango_sum_g<i>[64][E]`, in row-major order of the trailing dimensions, and never as vectors or matrices, whose alignment would take more. A scalar has no second dimension.

The merge function returns unless its invocation is the first one of its position. It then scans the matching positions once, sums all `E` values of each into a local array, and adds each sum at the position plus its trailing offset.

An earlier form scanned the positions once for each value. The present form was faster in every measured case but one (Section 3.14). A large element that every invocation adds to takes about twice as long on the backend `wgpu` with the NVIDIA adapter.

The generator goes through the gradients in the order of the parameters and gives each one the merge if the total with it stays within the bound. A gradient that does not fit uses the plain loop, and the later ones are still tried.

The bound is 16384 bytes, the default limit of wgpu for the storage of a workgroup, or the limit of the device where the backend reports a smaller one (Section 6.8). It is fixed for a module (Section 7.12), so the choice follows from the signature.

Near the bound, the earlier form of the merge was faster than the loop on wgpu and Vulkan and somewhat slower on CUDA and lavapipe (Section 3.14). One bound serves all of them, because the loss there was small against what the merge saves for a small parameter. The present form was not compared with the loop.

Without a merge, a weight that every element of the call reads makes all invocations retry on one location. The call then took seconds, where the earlier form of the merge took milliseconds (Section 3.14).

The order of the additions is not defined, so the sum of a stretched gradient can differ in its last bits between two runs.

These alternatives were considered:

- Float atomics are one instruction, but they need the device feature `SHADER_FLOAT32_ATOMIC` on wgpu and fail on the CPU device type. They can replace the loop later on a device that has them, with the same results up to the order.
- Two passes, which store one gradient for each element of the call and then sum them, need storage of the size of the call and a second kernel for each signature.
- A merge can also sum in place in groupshared memory, or mark the matching positions in a bit mask, and no form is the fastest everywhere. For a `float[60]` that every element reads, sums in place took 0.38 ms on the backend `wgpu` with the NVIDIA adapter, where the present form took 0.96 ms, but about twice as long as the present form on CUDA, and also on lavapipe for a `float` that is not stretched. The bit mask was the fastest in that case on lavapipe and more than three times as slow as the present form for the `float[60]` on Vulkan and CUDA (minimum of 2 rounds on a loaded machine). The present form was chosen because it does not slow down a gradient that is not stretched, which is the most common case.
- A plain addition where no input is stretched would save the merge and the loop in that case. It needs one more form of the code and a proof that no two elements share a location, so it waits for a measured need.

Two behaviours of Slang reach the caller, and SLO-78 documents both. A loop that runs longer than its `[MaxIters(n)]` bound gives a wrong derivative silently (Section 3.14), and so can a `while` loop that a `return` or a `break` leaves early (KB-9 of `docs/design/slang-compiler.md`).

### 9.14. Adam

`Adam::new` takes the tensors to train, each with the gradient that `step` consumes. A program attaches it with `attach_gradient`, fills it with `backward` or with a kernel of its own (Section 9.15), and calls `step`.

`Adam::new` MUST fail with `ErrorKind::InvalidArgument` in these cases, which it checks in this order:

1. `rate` is negative, `beta1` or `beta2` is outside 0 up to and excluding 1, `epsilon` is not a normal positive `f32`, or a value is not finite. A device can flush a subnormal `epsilon` to 0, and an element whose gradient is 0 then becomes NaN (Section 3.15).
2. The list is empty.
3. A tensor belongs to another device or has no gradient, or its elements or those of its gradient are not contiguous in row-major order. A view with an offset is allowed. The check takes the tensors in the order of the list.
4. Two of the ranges that `step` writes, which are the values and the gradients of all parameters, overlap in one buffer. A shared element would be stepped twice, or lose its gradient before its second use.
5. A tensor has more than 2^31 elements or needs more thread groups than the device allows, by check 5 of Section 9.12. Then the buffer of the tensor, of its gradient, or of one of its moments is larger than the device can bind as a storage buffer, or a moment exceeds the largest buffer of the device.

An error about a tensor names it as `parameters[i]` with its index in the list, and an overlap names both tensors. Check 5 runs in `new`, so that a tensor that no dispatch can cover or bind fails before the training starts and not in the first `step`. The kernel loads after all checks.

The bound of a storage buffer applies to the whole buffer, also for a view, because a binding covers it whole. The check comes before the moments of the tensor are allocated. The backend `rhi` reports no such limit, so it refuses nothing there.

`set_rate` checks its argument as `new` does and leaves the rate unchanged on a failure.

SLO-81. `Adam::step` MUST update every parameter by the rule of Adam with the correction of the bias of both moments, and MUST set the gradient of every parameter to 0 in the same dispatch that reads it. It MUST run one dispatch for each parameter on the kernel of this section, on every backend and device type, and MUST count a step only when every dispatch was submitted.

Clearing the gradient in the kernel saves a write from the host in each step, and a program that forgets to clear would otherwise train on the sum of all steps. SlangPy's sample does the same (Section 3.15).

The source of the kernel is a private text of the crate, which `Adam::new` loads once as `Device::load_module_from_source` does, but without `slang.neural` on a device with that option (SLO-86):

```slang
struct AdamParams
{
    uint count, row, param_offset, grad_offset;
    float rate, beta1, beta2, epsilon, correct1, correct2;
};
ConstantBuffer<AdamParams> adam;
RWStructuredBuffer<float> param;
RWStructuredBuffer<float> grad;
RWStructuredBuffer<float> mean;
RWStructuredBuffer<float> variance;

[shader("compute")]
[numthreads(64, 1, 1)]
void slango_adam(uint3 id : SV_DispatchThreadID)
{
    uint i = id.y * adam.row + id.x;
    if (i >= adam.count) return;
    float g = grad[adam.grad_offset + i];
    float m = adam.beta1 * mean[i] + (1.0 - adam.beta1) * g;
    float v = adam.beta2 * variance[i] + (1.0 - adam.beta2) * g * g;
    mean[i] = m;
    variance[i] = v;
    param[adam.param_offset + i] -= adam.rate * (m * adam.correct1) / (sqrt(v * adam.correct2) + adam.epsilon);
    grad[adam.grad_offset + i] = 0.0;
}
```

For the step `k`, which counts from 1, the host computes `correct1 = 1 / (1 - beta1^k)` and `correct2 = 1 / (1 - beta2^k)` in `f64` and rounds them to `f32`. The count of steps is a `u32` that stays at `u32::MAX` once it reaches it. Both corrections are 1 by then for every allowed `beta1` and `beta2`.

`row` and the dispatch grid are those of Section 9.12, so a parameter can have more elements than one axis of a dispatch covers.

The kernel follows from facts of the backends: all plain values sit in one constant buffer because of RKB-2 of `docs/design/slang-rhi.md`, the name is not `main` because of RKB-15 of that design, and the early `return` is outside a loop. It has no derivative, so the backend `wgpu` takes the direct route (SLO-65).

The gradient of a tensor is an `f32` buffer that `backward` accumulates into through `uint` (SLO-76), so the kernel reads it as `float` with no copy. The moments are one `Buffer<f32>` of `count` zeros each for every parameter, so Adam holds twice the memory of the parameters beside them and their gradients.

A failed dispatch leaves the parameters before it updated, those after it unchanged, and the count of steps as it was. The documentation of `step` states that a program does not continue training after an error.

The moments are not readable, so a program cannot save the state of a training run and resume it exactly. SOQ-18 asks whether it needs to.

A trait for optimizers was rejected, because one implementation shows no shape that a second one would share. A generated function kernel over tensors (Section 9.12) could run Adam too, but its cache, its shape rules, and its merge serve nothing here.

### 9.15. Gradients and Addresses as Parameters

SLO-82. `Call::gradient(path, tensor)` MUST bind the storage of the gradient of a `Tensor<f32>` to a global or entry point parameter of the type `RWStructuredBuffer<uint>`, whose elements the shader reads and writes as the bits of `float`. It is the one exception to the exact check of the element type of Section 9.3. The dispatch MUST fail with `ErrorKind::InvalidArgument` in these cases:

- The parameter is not a read-write storage buffer of `uint`.
- The tensor has no gradient or belongs to another device.
- The gradient is not contiguous or has an offset other than 0.

As every setter does, `gradient` returns no error itself. The call holds the reason for a refusal until the dispatch (Section 9.1).

A kernel that accumulates a gradient by hand needs the compare-exchange loop on `uint`, because no atomic addition of `float` works everywhere (Section 3.14), while the gradient of a tensor is a buffer of `f32` that Adam reads as `float`. Without the setter, the program would accumulate into a buffer of `u32` of its own and copy it in each step, as the probe of Section 3.15 did.

The loop reads the old value in each round with `InterlockedAdd(x, 0, old)`, as the shader of Section 13.12 and the example of `Call::gradient` do. A loop that keeps `seen` as the `old` of its next round saves that operation, but on the backend `wgpu` it fails to load on D3D12 and panics on Metal (NKB-4 in Section 3.5). The documentation of the setter states this. NKB-5, which was read in the source of naga and not observed, concerns both forms on Metal.

Slang refuses `InterlockedCompareExchange` for host-callable code. A shader that also runs on the CPU device therefore chooses a plain addition there, through `__target_switch` with `case cpp`, as the shader of Section 13.12 does. The threads of that device run one after the other, so the addition loses nothing.

The setter takes the tensor and not its gradient, so that a program cannot pass the weights by mistake. The weights themselves bind with `bind(path, tensor.buffer())` to a `StructuredBuffer<float>`, which needs nothing new. The binding of the gradient counts as read-write for SLO-44.

The kernel indexes the buffer from 0, so a gradient with an offset is refused instead of misread. A contiguous gradient at the offset 0 can be the first part of a longer buffer. The shader then sees the whole buffer, and nothing keeps it within the gradient.

`FunctionCall` does not get the setter. `backward` accumulates the gradients of its arguments itself.

`FunctionCall` has no setter for a cooperative matrix or for an address either. On a device that can run a kernel with such a parameter, a call of a function that uses a global one fails with `ErrorKind::InvalidArgument`, because the parameter is not set. Where the load would reject that kernel (Section 6.9), the call fails with `ErrorKind::Unsupported`, because its generated kernel is rejected first. Section 6.9 also states where a global byte-address buffer refuses every function of its module, and where a function with a cooperative product fails with `ErrorKind::Compile`.

SLO-87. `Call::address(path, buffer)` MUST write the device address of the buffer into a pointer parameter through `ShaderObject::set_buffer_address` (RHI-54 of `docs/design/slang-rhi.md`), on Vulkan, CUDA, and the CPU, and MUST keep the buffer alive until the submission of the call or of its batch. The backend `rhi` MUST record `CommandEncoder::global_barrier` before and after the compute pass of a call that sets an address (RHI-55), because slang-rhi orders no access through an address. The dispatch MUST fail with `ErrorKind::InvalidArgument` in these cases:

- The parameter is not a pointer. A value that `set` gives for a pointer parameter fails in the same way, and the last setter for a path counts, as for every other argument.
- The buffer belongs to another device, is empty, or has fewer bytes than one value of the pointee. Where Slang gives the pointee no size, as for `void*`, the buffer needs 16 bytes.
- The same buffer is also bound to a buffer parameter that the kernel uses, because slang-rhi would track one of the two uses only. Two addresses of one buffer are allowed.

On Vulkan, the barriers make earlier writes visible to later reads only, so a call that writes elements by address is not ordered by the rules of Vulkan after an earlier call that wrote the same elements, by address or through a bound parameter (RKB-19 of `docs/design/slang-rhi.md`). `slango` does not guard against this defect.

The program can drop its handle right after the call. slang-rhi defers the deletion of a released buffer past the submission that was last submitted at its release, and the call releases its reference only after its own submission. This is the mechanism that Section 11.5 of `docs/design/slang-rhi.md` states for acceleration structures under RHI-36, from a reading of the Vulkan and D3D12 sources. The run of Section 3.15 confirmed the outcome on Vulkan, CUDA, and the CPU.

A pointer can sit among the global uniforms, in a constant buffer, or among the `uniform` parameters of the entry point. The walk records its parameter path and the size of its pointee in the list `pointers` of the `UniformBlock` that holds it, and not as a plain value. A pointer inside a structure has the path of its leaf, such as `weights.ptr` for a `uniform PointerAddress<float> weights`.

The list holds no offset, because only the backend `rhi` writes an address, and it finds the place by name with `ShaderObject::offset_of`. A structure with a pointer is written value by value (Section 9.6), and each address with its own call. The encoding leaves the list out, because `precompile_file` refuses every kernel that uses a pointer.

On D3D12, reflection gives a pointer no place (Section 3.15), so no block can list it. The walk of an entry point therefore also returns the path of the first pointer that it declares, and the refusals of Section 6.9 name that path.

The address is that of the first element. A shader that wants a part of the buffer adds an offset to the pointer.

The call does not compare the element type of the buffer with that of the pointer, and nothing bounds an access through a pointer. The documentation of `address` states that the shader has to stay within the buffer (Section 16).

This illustration binds the parameters of a layer of `slang.neural` that the shader builds from `uniform float* parameters` and `uniform float* gradients`:

```rust
kernel
    .call()
    .address("parameters", weight.buffer())
    .address("gradients", gradient.buffer())
    .bind("losses", &losses)
    .dispatch([256, 1, 1])?;
```

Here, `gradient` is the gradient tensor itself. The layer accumulates with its own atomic additions of `float`, so its kernel needs a device that has them.

### 9.16. Batches and Indirect Commands

SLO-121. Each method that records MUST run every check of the single call that it stands for, in the same order, and then add its commands to the batch through the same recording code as that call. A recorded command and a single call then differ only in when they are submitted. The commands of a batch MUST take effect as if they ran one after the other in the order of their recording, except in two cases on Vulkan, which are defects of slang-rhi that `slango` does not guard against:

- A command that writes elements by address is not ordered after an earlier command that wrote the same elements, by address or through a bound parameter (RKB-19 of `docs/design/slang-rhi.md`).
- A draw that keeps the contents of a target is not ordered after the draw into the same target directly before it, so it could load old colour or depth (RKB-139 of `docs/design/slang-rhi.md`). For depth, this also holds for two calls of `Draw::submit`.

That order comes from the state tracking of slang-rhi, which records a barrier between two commands that need one, and from the global barriers around each command that sets an address (SLO-87). Nothing else separates the commands of a batch, so a batch meets both defects more easily than single calls do.

The methods take `&self`, as `dispatch` does (Section 9.1), so one `Call`, `Draw`, or `Trace` can record several times. The plain values are copied when the command is recorded. The contents of a buffer are read when the command runs, and the program can drop its handle of the buffer at once, because the batch keeps what its commands use (Section 3.11). Each recorded draw has a render pass of its own.

SLO-122. These rules hold for every method that takes a `Batch`:

- `slango` MUST refuse a batch of another device than that of the kernel, pipeline, or buffer with `ErrorKind::InvalidArgument`.
- An error of a check that runs before any call into `slang-rhi` MUST leave the batch as it was, so that the program can correct the call and go on.
- After a failure of `slang-rhi` while a command is recorded, the batch can hold a part of that command. `slango` MUST then fail every later call on the batch, `submit` included, with `ErrorKind::Backend`, or else it would run half a command.
- A resource table stays attached for the later commands of the batch. The checks of `slango` cover only the tables of the command itself, so `slang-rhi` finds a conflict with a table of an earlier command, and the batch is then unusable. When `slang-rhi` refuses a later dispatch, draw, or trace with its kind `InvalidArgument`, `slango` MUST return `ErrorKind::InvalidArgument`, whether or not that command uses handles. The message MUST advise another batch in case the table is the cause, because `slang-rhi` does not tell this cause from others. A program records the command that writes the resource first, or uses another batch.

For `read_back`, every error that `slang-rhi` returns counts as such a failure, also `Unsupported` and a failed creation of the buffer for the host. SLO-126 states the one case in which a failure in `time` leaves the batch usable.

A batch that is dropped runs nothing. A batch without commands can be submitted.

The check of a stale `Tlas` (SLO-50) runs when a command is recorded. When the program updates a `Blas` between the recording and the submission, `slang-rhi` checks the structures again and refuses the command buffer (RHI-36 of `docs/design/slang-rhi.md`).

`submit` MUST return every refusal of `slang-rhi` with its kind `InvalidArgument` as `ErrorKind::InvalidArgument`, because each one reports a mistake of the caller, such as an acceleration structure that it updated after the recording. When a command of the batch reaches resources through handles, `slang-rhi` also checks the handles that the buffers hold (RHI-88 of that design). It then refuses the batch when a write between the recording and the submission gives a buffer one of these handles:

- A handle of a table that neither the command that reads the buffer nor an earlier one of the batch attached.
- A handle of an entry that joined its table after the recording.

A recorded command holds the list of the entries of its table as it was, so the first addition after a recording copies the whole list. A program avoids this cost when it adds the entries before it records the first command with the table.

SLO-123. An indirect command MUST read its arguments from the element `index` of its argument buffer. It MUST run the checks of the direct command apart from those of the count, and then fail with `ErrorKind::InvalidArgument`, before any call into `slang-rhi`, in these cases:

- The element type of the argument buffer does not have the size of the arguments of the command, which is 12 bytes for a dispatch, 16 for a draw, and 20 for a draw with indices.
- The element type holds something other than a 32-bit integer, signed or unsigned, at the offset of a field of the arguments. A vector or an array of such integers counts as its components.
- The argument buffer belongs to another device.
- `index` is not below the length of the buffer.
- The same command also uses the argument buffer in another way: bound to a parameter that the kernel or pipeline uses, through its address, as the vertex buffer of a used attribute, or as the index buffer.
- The argument buffer is a read-write entry of a table of the call. A read-only entry is allowed, because `slang-rhi` keeps it in a state that includes that of an argument buffer.

The first two checks read the size and the scalar types that every `Element` carries, with the fields of a generated struct (Section 8). They compare neither the name of the struct nor those of its fields, so a generated struct needs no link to the types of `slango`, and a `Buffer<[f32; 4]>` is refused for a draw while a `Buffer<[u32; 4]>` is accepted. They cannot find fields in the wrong order.

The last two checks find a buffer by its identity, as SLO-44 does. Without the check of the other uses, slang-rhi could record a barrier inside a render pass, which Vulkan forbids, and no barrier would cover the access of the shader of a dispatch (RHI-95 of `docs/design/slang-rhi.md`). The check cannot find an address that the shader reads from a buffer or computes, so the promise below covers that case. Two commands of one batch can use the buffer in different ways, such as a dispatch that writes the arguments and one that reads them.

The setter `instances` has no effect on an indirect draw, because the arguments hold the count of instances. The counts of an indirect dispatch are thread groups and not elements.

`slango` cannot check the values in the buffer, and values that break the contract of RHI-95 are undefined behaviour. Each method therefore takes an `IndirectPromise` and passes it to `slang-rhi`. The program makes the promise with the unsafe `IndirectPromise::new`, so `slango` itself stays free of unsafe code (SLO-2). The documentation of each method MUST link to the contract of `IndirectPromise::new`, because the caller has to keep it for every command that receives the value.

SLO-124. The device of the backend `rhi` MUST keep one fence of `slang-rhi`, which the first `Batch::submit` creates. Each `Batch::submit` MUST signal the next value of it, and that value MUST exceed every value that an earlier submission tried to signal, also one that failed, because `slang-rhi` refuses any other (RHI-92 of `docs/design/slang-rhi.md`). Where `slang-rhi` offers no fence, `submit` MUST submit the batch without one, and both calls of its `Submission` return `ErrorKind::Unsupported`.

`Submission::is_complete` MUST compare the current value of the fence with the value of the submission. `Submission::wait` MUST return `true` only when that comparison holds. When the wait of the fence ends early (RKB-132 of `docs/design/slang-rhi.md`), it MUST compare again and wait for the rest of the timeout. It returns `false` when the timeout has passed. Both calls MUST return an error of the fence as an error and never as `false`, or else a program would wait for work that cannot finish.

Both calls report progress to the program. `slango` MUST NOT use their result as proof, for soundness, that a submission has finished, because a value of a fence never proves that (RHI-94 of `docs/design/slang-rhi.md`). `Readback` and `GpuTimer` do not read the fence.

A single call signals no value, so a program that wants to follow one records it in a batch. Dropping a `Submission` neither waits nor cancels anything. After the first batch, dropping the last clone of a `Device` and of everything created from it waits until the queue has finished, because the fence does (RHI-93 of `docs/design/slang-rhi.md`), and the documentation of `Device::batch` MUST state this.

SLO-125. `Batch::read_back` MUST record a copy of the whole buffer at its place in the batch, and `Readback::try_read` MUST return `None`, without a wait, until the submission has finished, and the elements after that. `try_read` MUST take the bytes from `Readback::read` of `slang-rhi`, which allocates memory only once the copy has arrived, because a program can call `try_read` in a loop. It works without a fence (RHI-97 of `docs/design/slang-rhi.md`), so it also works on CUDA. It can be called again and then returns the same elements. An error of `slang-rhi` MUST reach the caller as an error and never as `None`, and the same holds for `GpuTimer::elapsed`.

The copy holds what the earlier commands of the batch wrote, also through an address, because the global barrier after a call that sets an address (SLO-87) orders its writes before the copy.

The read-back of a buffer without elements is the one exception. It MUST record nothing, and its `try_read` MUST return an empty vector at once, even when the batch is never submitted, because there is nothing to copy.

Every other `Readback`, and every `GpuTimer`, of a batch that was never submitted returns `None` forever, and one of a batch whose submission failed can do so. The documentation of both types MUST state this, because a loop that waits for a result would not end.

A batch cannot read back a mip level of a texture, which is left for later. A program submits the batch and then calls `Texture::read_level`, which waits for the GPU.

SLO-126. `Batch::time` MUST write one timestamp before it runs `f` and one after `f` succeeds, and MUST return the value of `f` with a `GpuTimer`. When `f` fails, `time` MUST return that error, and what `f` has recorded stays in the batch. `time` creates the pool of the timestamps before it records anything, so the batch stays usable when the creation fails.

`f` receives the batch itself, so it can swap it for another one with `std::mem::swap`. `time` MUST then fail with `ErrorKind::InvalidArgument`, because the two timestamps would belong to different submissions.

`GpuTimer::elapsed` MUST return `None` until the submission has finished, and then the difference of the two timestamps as a `Duration`, converted with the frequency of the device in 128-bit arithmetic, so that no product overflows. It MUST fail with `ErrorKind::Backend` when the second timestamp is below the first, as after a wrap of the clock (Section 3 of `docs/design/slang-rhi.md`), or when the device reports no frequency, or else it would panic or return a wrong time.

The time runs from the end of the commands before the range to the end of the last command in it. Commands that no barrier separates from the range can overlap it, so the time of a small range is an estimate.

SLO-127. `Batch::debug_group` MUST begin a group, run `f`, and end the group whether `f` succeeds, fails, or panics. Before `f` runs, it MUST itself refuse a name with a NUL byte or a colour value outside 0 to 1 with `ErrorKind::InvalidArgument`, because a refusal by `slang-rhi` would count as a failed recording and make the batch unusable (SLO-122). A panic of `f` MUST continue after the group has ended.

The backend pushes the group before `f` and pops it after `f`. When `f` leaves another batch in place, `debug_group` MUST NOT pop a group of that other batch, or else it would end a group that it did not begin. It MUST then fail with `ErrorKind::InvalidArgument`, as `time` does, unless `f` itself fails or panics. The count of RHI-98 of `docs/design/slang-rhi.md` ends the group when its own batch is submitted.

`debug_group` and `time` recognize their own batch by an identity that each batch gets when it is created.

On the backend `rhi`, `Device::new` MUST pass `DeviceOptions::debug_labels` to `DeviceDesc::with_debug_labels` of `slang-rhi`, because on Vulkan a group reaches a tool only on a device with that option (RHI-98 of `docs/design/slang-rhi.md`). Without it, `debug_group` still runs `f` and makes every check, and the group has no effect on Vulkan. The documentation of `debug_group` MUST name the option, because nothing reports a group that has no effect.

SLO-128. Every call that does not take the batch MUST stay outside it. `Buffer::write`, `Buffer::read`, a single call, a function call, and a build of an acceleration structure submit their own work at once, so they take effect before every command of a batch that is still open. The documentation of `Batch` MUST state this with the case of a `Buffer::write` between two recorded commands, because both commands then see the new contents.

### 9.17. Resource Tables and Handles as Arguments

SLO-115. The check of the element type of a bound buffer MUST compare handles exactly. When the element of the parameter holds a `DescriptorHandle` at any depth, the Rust element type MUST have a handle of the matching type of Section 8.9 at the same offset, and no other handle, or else the dispatch MUST fail with `ErrorKind::InvalidArgument` naming the parameter. A Rust element type with a handle MUST NOT bind to an element without one at that offset.

The check of the stride alone (Section 9.3) would let a `Buffer<[u32; 4]>` bind to a structure of two handles, which `slang-rhi` would refuse only later and without the Rust type in the message. Every element without a handle keeps the rules of Section 9.3.

A comparison of two Rust element types, or of a Rust element type with a Slang one, MUST compare each pair of structures once, because several handles can lead to one structure and a structure can lead to itself.

The checks of SLO-115 and SLO-117 MUST find a handle by the walk of declared types that RHI-88 of `docs/design/slang-rhi.md` states, because the type of the layout shows a plain `uint2`. For a structured buffer, the walk starts at the element type of the declared type of the buffer. The layout gives the offsets and the fields of a structure, because the declared type leaves out the fields that it inherits.

The walk MUST follow a pointer to its pointee. The load MUST NOT refuse a handle whose target can hide another handle, because the bind of `slang-rhi` checks that target (RHI-88 of that design). The dispatch or the draw then fails with `ErrorKind::InvalidArgument`. The load reads the layout of the target only to describe its element type (Section 8.9).

The walk of the load MUST refuse with `ErrorKind::UnsupportedParameter` a parameter that can hide a handle, when the code of an entry point uses both the parameter and the bindless heap, because the call could not check the hidden handle. The message MUST name the parameter, the entry point, and the type of a structured buffer. A parameter can hide a handle in these cases:

- Its value or its element holds, at any depth, an `Optional` or a `Tuple` that can hold a handle, by the rules of RHI-88 of that design. An `Optional<uint2>` therefore passes, also inside another `Optional`. A `Tuple` with a `uint2` does not, and neither does a `uint2` or a `uint64_t` that a link gives for a type parameter or an `extern` type. Reflection does not show the handles there, so `slango` has nothing to check.
- Its value or its element holds a value whose contents reflection does not describe, such as an interface, for the same reason.
- Its value or its element is or holds a pointer that leads to a handle at any depth.

The search for these cases MUST visit each structure type once and MUST NOT limit the number of types, because a program can declare many types that hide no handle.

A value in a constant buffer counts as used when the code uses the buffer, and a `uniform` parameter of the entry point always counts, because the metadata reports no use of a single value.

For a kernel, the load of the module fails. For any other entry point, creating the pipeline fails (Sections 7.4 and 7.8). An entry point that does not use the heap or does not use that parameter does not fail the load.

`slang-rhi` refuses more parameters in code that uses the heap (RHI-88 of that design), such as a read-write structured buffer of handles, and the dispatch or the draw then fails with `ErrorKind::InvalidArgument`.

RHI-88 also covers a global parameter that the module declares and the kernel does not use. A kernel that uses the heap then loads, and its call fails, while a kernel of the module that does not use the heap runs. The documentation of `resources` MUST tell a program to declare such a buffer in a module of its own, because the error names a parameter that the kernel does not use.

The Rust type `TextureHandle` names no format, so `slang-rhi` compares the format from the record of the buffer (SLO-114, RHI-88 of that design).

SLO-116. `Call`, `Draw`, and `Trace` MUST have the setter `resources(table)`, which attaches a table to the call (RHI-84 of `docs/design/slang-rhi.md`). A call can attach several tables, so a second `resources` adds a table and replaces none. The dispatch or the draw MUST fail with `ErrorKind::InvalidArgument` in these cases:

- A table belongs to another device.
- The kernel or the pipeline uses the bindless heap and the call has no table, so nothing would keep the resources alive that the shader reaches.
- The kernel or the pipeline uses the bindless heap, a table holds a `Tlas`, and the call is a `Draw` (RHI-87 of that design).
- A table holds a stale `Tlas` (SLO-50).
- The call is a `Trace`, and a table holds a `Tlas` that SLO-138 refuses for the pipeline.

A dispatch of a `Call` MUST fail with `ErrorKind::Unsupported` when the kernel uses the bindless heap, a table holds a `Tlas`, and the device has no ray queries, because the device lacks a feature and the caller made no mistake (RHI-87 of that design).

SLO-117. `Call`, `Draw`, and `Trace` MUST have the setter `handle(path, handle)` for a `DescriptorHandle` among the plain values, which the backend `rhi` writes with `ShaderObject::set_descriptor_handle` (RHI-88 of that design). The dispatch or the draw MUST fail with `ErrorKind::InvalidArgument` in these cases:

- The declared type of the parameter is not a `DescriptorHandle` of the type of the handle, or its texture has another format than RHI-88 of that design accepts.
- The handle has no table, or its table is not one of the call.
- The kernel or the pipeline uses the bindless heap, and `set` gave a value for the path of a `DescriptorHandle`, because a plain number names no table.
- The kernel or the pipeline uses the bindless heap, and no setter gave a `DescriptorHandle` that it declares (Section 11.11.6 of that design).

Two blocks of plain values can each declare a handle at one path, such as a global parameter that the kernel does not use and a parameter of the kernel itself. When the code uses the bindless heap, `handle` MUST set the handle at that path in every block, because `slang-rhi` needs a value for each declared handle. When the argument for the path is not a handle, or does not match the type of a handle at that path that the code does not use, the call MUST fail with `ErrorKind::InvalidArgument` and a message that asks the program to rename one of the parameters.

The call MUST fail in the same way when the handle at that path has no Rust type. The message then gives the path and the Slang type of the handle, and also asks the program to put the handle into a structured buffer, because no call can set the handle after a rename either.

A kernel or a pipeline that does not use the bindless heap may leave every handle unset, on any device and backend, as SLO-14 allows for an unused parameter. There, `set` MUST accept a `[u32; 2]` for a handle on either backend, as version 1.0.0 did, because the code reaches no resource through it. The snapshot and its encoding therefore record, with each handle among the plain values, the plain value that the layout has in its place, with the exceptions below.

The snapshot MUST record no plain value for an array of handles on a target that lays a handle out in another way, which is CUDA or the CPU. On any other target, it MUST record the reason in place of the plain value when `slango` cannot write the array, such as "an array whose length is a link-time constant (`extern static const`)". In both cases the module still loads, because a kernel that does not use the array needs no value for it. On Vulkan, such a kernel also runs. Section 6.5 states the case in which its call aborts the process on the CPU.

`handle` cannot set an element of an array of handles among the plain values (Section 11.11.6 of that design). A dispatch of a kernel that declares one and uses the bindless heap therefore always fails, and the shader declares a structured buffer of handles instead.

Code can also use such an array without the heap, for example when it takes only the bits of a handle. A call, a draw, or a trace whose code uses the block of an array with a recorded reason MUST then fail with `ErrorKind::InvalidArgument` and that reason, because the code would read numbers that `slango` did not write. Slang reports the usage of a whole block, so the rule also refuses a kernel that uses only another value of the block.

SLO-118. The check of SLO-44 MUST also count the buffers of the tables of a call: an entry of `add_buffer` as a buffer of a used read-only parameter, and an entry of `add_read_write_buffer` as one of a used read-write parameter. Every entry counts, because reflection does not tell which entries a shader reaches.

A dispatch or a draw that binds a buffer as a parameter, a vertex buffer, or an index buffer MUST also fail with `ErrorKind::InvalidArgument` when that buffer is a read-write entry. It MUST fail the same way when an entry shares a mip level of one texture with another entry, a used parameter, or a target that needs another state. A texture that the call writes therefore conflicts with an entry only when the two share a level. `slang-rhi` refuses the same conflicts (RHI-86 of that design), and the shared check runs first and gives them the kind of a mistake of the caller.

RHI-86 also compares layers. A `Texture` of `slango` holds every layer of its mip levels, so two of its uses that share a mip level always share a layer.

A dispatch MUST also fail with `ErrorKind::InvalidArgument` when `Call::address` gives a buffer that is an entry of a table of the call, with either access, because slang-rhi would track one of the two uses only (SLO-87).

`FunctionCall` has no setter for a resource table or a handle, as it has none for an address (Section 9.15). A call of a function whose generated kernel uses the bindless heap MUST fail with `ErrorKind::InvalidArgument` and a message that says that a function call takes no resource table, so that the program moves the work to a kernel. A global `DescriptorHandle` that the function does not use blocks no call. Where a kernel that uses the heap would be a rejected kernel (Section 6.11), the call of such a function fails with `ErrorKind::Unsupported`.

The duties of the shader that Section 11.11.7 of that design lists are not checked, and the documentation of `resources` MUST state them, because only the shader can keep them.

## 10. Errors

SLO-16. `slango` MUST have one public error type as ERR-1 defines, with these kinds of `ErrorKind`, because callers match on the kind (ERR-1):

| Kind | Meaning |
| --- | --- |
| `Compile` | Slang failed to compile or link the module, or an entry point of a render pipeline (Section 7.4). `Error::diagnostics` returns the messages of Slang, as the text after this table states |
| `NoAdapter` | The backend found no adapter that matches the options |
| `DeviceRequest` | The adapter refused the device that the options request |
| `UnsupportedShader` | The backend rejected a kernel at load, or a render pipeline at its creation, as the text after this table states. The source error carries the backend's text |
| `UnsupportedParameter` | A kernel or a render pipeline has a parameter that the walk, SLO-23, or, for a render pipeline on the backend `wgpu`, SLO-98 rejects, or whose two stages' bindings conflict (Sections 7.1, 7.4, and 7.5), or, on the backend `rhi`, a vertex attribute without a semantic or a used parameter that slang-rhi cannot address (Sections 7.6 and 7.7), or, from M17, a render pipeline, or a ray tracing pipeline on the backend `rhi`, has an entry point that uses a parameter for a cooperative matrix or a pointer parameter, whose SPIR-V declares a cooperative vector type, or that declares a pointer parameter on D3D12 (Section 6.9), or, from M21, a render pipeline uses the bindless heap on the backend `wgpu` (Section 6.11), or, at a call or a draw, the reflected layout of a plain value cannot hold the value (Section 9.3) |
| `NotFound` | The module has no kernel, function, or entry point of the name and stage that a call gave, or a ray tracing pipeline has no ray generation entry point of the name (Sections 7.3, 7.5, 7.8, 7.10, and 9.8). A program can match on it to try another name |
| `Io` | A Slang file cannot be read as text. `source()` returns the `std::io::Error` (Section 7.1) |
| `InvalidArgument` | A check of Section 9.3 or of SLO-26, including a value that does not match its parameter (Section 9.2), a wrong option of a render pipeline, a path that is not UTF-8, on the backend `wgpu` a kernel with more storage buffers than the device allows (Section 7.3), a buffer larger than the device's limit, whose size overflows, or whose elements have 0 bytes, or a texture or a sampler whose options or data Section 8.1 rejects, or, on the backend `rhi`, a vertex entry point with more attributes or locations than the device's vertex streams or input elements (Section 7.7) |
| `Backend` | wgpu reported a validation or out-of-memory error in an error scope at load or at the creation of a render pipeline, as the text after this table states, any error while a buffer, texture, or sampler is created or read, or any error that wgpu reports during a dispatch or a draw (SLO-15). On the backend `rhi`, `slang-rhi` failed as SLO-42 states |
| `Unsupported` | The backend, slang-rhi, or the device does not support what a call asked, such as a kernel with immediates on a device of the backend `wgpu` that lacks the feature or allows fewer bytes (SLO-18), or a load on a Direct3D 12 device below shader model 6.0, for which `create_slang_session` of `slang-rhi` fails, and from M14 a call of ray tracing on the backend `wgpu` or on a device of the backend `rhi` without the feature that it needs (Section 6.6, SLO-42), and from M15 an update of a `Tlas` on CUDA that names another `Blas` at a position (SLO-50), rendering on the CUDA and CPU device types, and textures and samplers on the CPU device type (SLO-60), and from M16 the lookup of a function in a module that `slango-macros` embedded on the backend `wgpu` (Section 7.10) and a call of a function that uses an acceleration structure (Section 9.12), and from M17 a matrix for cooperative vectors where the backend or the device does not offer them, a kernel that the load rejects for cooperative vectors or a pointer parameter (Section 6.9), a function call on D3D12 on a module that declares or imports a global pointer (SLO-74), and the option `neural` on D3D12 (SLO-86), and from M20 a format or a use of a texture that the device lacks (SLO-90), a handle of one of several mip levels of a cube on a CUDA device (SLO-92), mip levels that `slango` cannot generate (SLO-93), an anisotropy above 1 on the backend `rhi` (SLO-97), and a read-write texture on the backend `wgpu` (SLO-98), and from M21 bindless resources where Section 6.11 gives this kind, and from M22 the calls that SLO-129 names |

An error for a failure of Slang holds the messages of Slang as `Diagnostics` of `slang-compiler`, which `Error::diagnostics` returns, empty for every other error. The `Display` text is "cannot {operation}: {detail}:" followed by the messages on their own lines, and the detail names the module. A program that prints the error therefore shows what is wrong in the shader without a walk through its sources.

Such an error has no `source()` on either backend, because its text would repeat the messages. An error of wgpu, of slang-rhi, or of the file system stays the source of the `slango` error.

The error keeps its detail, messages, and source in one box, so a `Result` of `slango` stays small.

The load creates every shader module, bind group layout, pipeline layout, and compute pipeline inside error scopes for validation, internal, and out-of-memory errors, so that no error reaches wgpu's uncaptured-error handler. It maps each error that a scope returns to a kind:

- Any error while the shader module is created gives `UnsupportedShader`.
- An internal error while the layouts or the pipeline are created gives `UnsupportedShader`, because a shader that the backend cannot translate is reported as an internal error.
- A validation or out-of-memory error while the layouts or the pipeline are created gives `Backend`.

The message names the kernel, and the backend's text is returned unchanged as the source error.

`RenderPipeline::new` creates the vertex shader module, the fragment shader module, the layouts, and the render pipeline, each in its own error scope, and maps each error that a scope returns to a kind:

- Any error while a shader module is created gives `UnsupportedShader`.
- An error while the bind group layouts and the pipeline layout are created maps as for a kernel.
- A validation or internal error while the render pipeline itself is created gives `UnsupportedShader`, and an out-of-memory error gives `Backend`. Such a validation error reports a mismatch between the two stages or with the pipeline, such as varyings in another order or of another type (Section 3.9), which only a change of the shader fixes.

The message names both entry points, and the backend's text is returned unchanged as the source error. Every other failure of rendering has the kind that Sections 7.4 to 9.5 state.

`NoAdapter` answers Q-22 of the architecture design.

SLO-42. `ErrorKind` MUST have the kind `Unsupported` for a call that the backend, slang-rhi, or the device does not support. On the backend `rhi`, `slango` MUST map each error of `slang-rhi` to a kind by this table, in one crate-private function. The error of `slang-rhi` MUST be the source error, unless it holds messages of Slang, which the `slango` error then holds itself:

| Kind of `slang-rhi` | Where | Kind of `slango` |
| --- | --- | --- |
| `NoDevice` | `Device::new` | `NoAdapter` |
| `InvalidArgument` | `Device::new` | `InvalidArgument`, which slang-rhi gives for an option that does not fit the device type, such as the directory of the OptiX headers of SLO-59 |
| `InvalidArgument` | The data types of Section 11.13 of `docs/design/slang-rhi.md` | `InvalidArgument`, which names the element that the program passed |
| Any other kind | `Device::new` | `DeviceRequest` |
| `Compile` | The creation of a shader program or a pipeline | `Compile`, with the messages of Slang in `Error::diagnostics` |
| `Slang` | Any call | `Compile` |
| `Unsupported` | Any call | `Unsupported` |
| `InvalidArgument` | The bind or the submission of a call whose code uses the bindless heap, the submission of a batch, the recording of a dispatch, a draw, or a trace after a command of the same batch that attached a table (SLO-122), the two calls that write handles into a buffer (RHI-83), the methods that add an entry to a table (RHI-82), and `Sampler::new` (RHI-68) | `InvalidArgument`, because the handles, the resources, or the options that the caller gave do not fit (SLO-97, SLO-114, and SLO-122) |
| `InvalidArgument`, `OutOfMemory`, `Failed`, and `Unrecognized` | Any call that no row above names for the kind | `Backend` |

A code generation that fails for the target of the device is the failure of Slang to compile that `Compile` already names on the backend `wgpu`, so a shader with an error gets one kind on both backends. Apart from the data that the data types of the table check, `slango` checks every argument before it calls `slang-rhi`, so any other `InvalidArgument` of `slang-rhi` reports a condition of valid use that only `slang-rhi` checks, such as a texture both sampled and drawn into (Section 9.7), and it is `Backend` as wgpu's validation errors are, except where a row of the table maps it to `InvalidArgument`.

Only the backend `wgpu` returns the kind `UnsupportedShader` (Section 6.4).

Three failures on the backend `rhi` have no kind of `slang-rhi` to map, so the design chose these kinds:

- A failure to create the global session in `Device::new` gives `DeviceRequest`.
- A failure of `slang_rhi::adapters` gives `NoAdapter`, with the detail "slang-rhi cannot list the adapters".
- A failure of `create_slang_session` maps by the table, as any other call.

A level above the bound of SLO-133 tests the mapping from `Unsupported`. The mappings from the kinds `Compile` and `NoDevice` of `slang-rhi` have no test, because no well-formed input produces them, and `slang_rhi::Error` has no public constructor for a unit test.

`ErrorKind` is `#[non_exhaustive]`, so a new kind is no breaking change for a caller who matches with a wildcard arm (SLO-32). One kind covers everything that a backend or a device lacks, because a caller reacts in the same way, with another device or another shader. With one backend for each build, no operation meets a backend whose feature is off, so the only checks of `slango` that return the kind are those of the immediates (SLO-18), of ray tracing, of the device types of SLO-60, of functions (Sections 7.10, 7.16, and 9.12), of M17 (Section 6.9, SLO-86), of the textures of M20 (SLO-90, SLO-93, SLO-97, and SLO-98), of M21 (Section 6.11), and of M22 (SLO-129). The kind is for these cases:

- An error of the kind `Unsupported` of `slang-rhi`, which the table maps to it on the backend `rhi`, such as a device or graphics API that does not support an operation.
- M12 to M14 add pipeline kinds on the backend `rhi` only and report them with this kind on the backend `wgpu` (Section 15.13 of the architecture design). The typed bindings of M18 do not exist on the backend `wgpu`, so they report nothing there (SLM-30 of `docs/design/slango-macros.md`).

The documentation of `ErrorKind::Unsupported` states both cases, and the crate-level documentation states in which release each began (Section 4.7). The documentation of the kind gives the first with the example of a Direct3D 12 device below shader model 6.0 and advises another adapter or avoiding what the call asked for. For the second, ray tracing, it states that every call of Section 6.6 returns the kind on the backend `wgpu`, and on the backend `rhi` on a device without the feature that the call needs, which `Device::ray_tracing_support` reports beforehand.

Ray tracing adds no other kind. A check of the arguments of a structure, an instance, a builder, or a dispatch of rays gives `InvalidArgument`, a rejected ray tracing entry point and a parameter of an acceleration structure in a render pipeline give `UnsupportedParameter`, a failure to create a ray tracing pipeline gives `Compile` by the table of SLO-42, and every other failure of `slang-rhi` gives `Backend`.

Functions, tensors, and gradients add no kind either. Sections 7.10, 8.5, and 9.11 to 9.13 give each refusal its kind, and a generated kernel fails as a kernel of the user does at load: `Compile` when Slang refuses it, `UnsupportedShader` when naga or wgpu does, `Unsupported` for a device feature that the user's function needs and for an acceleration structure (Section 9.12), `UnsupportedParameter` for a global parameter that SLO-140 refuses, and `Backend` otherwise. The message names the user's function and never a name of the generated code. `Error::diagnostics` holds the text of Slang, and the source error that of the backend.

M17 adds no kind. A check of the arguments of `Adam`, of a `CooperativeVectorMatrix`, or of the setters of Section 9.15 gives `InvalidArgument`, a feature that the backend or the device lacks gives `Unsupported`, a render pipeline, or a ray tracing pipeline on the backend `rhi`, that Section 6.9 refuses for cooperative vectors or a pointer parameter gives `UnsupportedParameter`, a cooperative product that Slang refuses gives `Compile` from the load of the module or from the call of the function, a kernel that Slang refuses, such as the backward pass of `slang.neural` on the CPU, gives `Compile`, and every other failure of `slang-rhi` gives `Backend`. The text of a failure of the kernel of Adam begins with "cannot create an optimizer" or "cannot step an optimizer".

M19 adds no kind. Sections 7.14 to 7.16 give each refusal of a link session its kind. `Compile` also covers a type that does not implement the interface that a link needs.

M21 adds no kind. Sections 6.11, 8.9, and 9.17 give each refusal its kind, and every other failure of `slang-rhi` maps by the table of SLO-42.

M22 adds no kind. Section 9.16 gives each refusal its kind, and every other failure maps by the table of SLO-42.

The warnings of Slang from a load that succeeds are in `Module::diagnostics` (Section 7.1), and no other call returns warnings on success. They come from `slang-compiler` on both backends, so the backend `rhi` needs none from `slang-rhi` (RHQ-4 of `docs/design/slang-rhi.md`, which Section 6.5 of that design answers).

## 11. Threading

SLO-17. `Device`, `Module`, `Kernel`, `Buffer<T>`, `RenderPipeline`, `Texture`, `Sampler`, `Call`, and `Draw`, from M14 `Blas`, `Tlas`, `RayTracingPipeline`, and `Trace`, from M16 `Function`, `FunctionCall`, and `Tensor<T>`, from M17 `Adam` and `CooperativeVectorMatrix`, from M19 `LinkSession` and `LinkModule`, from M21 `ResourceTable`, and from M22 `Batch`, `Submission`, `Readback<T>`, and `GpuTimer`, MUST be neither `Send` nor `Sync` in the build of either backend, and each MUST hold a private marker field of the type `PhantomData<*const ()>` that makes it so. `Error`, `ErrorKind`, every options type, and every enumeration MUST be `Send` and `Sync`. `slango` MUST implement neither trait by hand. Each auto trait that a type implements gets a compile-time assertion test, and each that it lacks gets a `compile_fail` doctest (CONC-1, CONC-9).

This is the owner's decision 1 of Section 4.6, with the types that it covers as the design reads it there. The objects of `slang-rhi` are neither `Send` nor `Sync` (Section 3.11), and FFI-9 of the coding standard forbids an `unsafe impl` without a threading rule of slang-rhi. A type whose auto traits followed its backend would be `Send` in a build with `wgpu` and not in a build with `rhi`, so a program that compiles on one backend could fail to compile on the other. The marker makes the traits one fact of the API in both builds.

The marker follows CONC-9 of the coding standard, a project-defined rule, which CONC-1 names for a type that its design makes neither `Send` nor `Sync`. Section 17 of the coding standard records this departure from the source that asks for public types that are `Send`.

A program that used `slango` on several threads moves each device and everything created from it to one thread, and sends results as plain data, such as the `Vec<T>` that `Buffer::read` returns. Section 17.6 states the migration. `Error` stays `Send` and `Sync`, so an error can still cross a thread.

`load_module` uses Slang only on the calling thread. On the backend `wgpu`, the Slang objects of a load never leave the call (SLO-5), and a module holds Slang objects only from its first `Module::function` (SLO-66). On the backend `rhi`, the device and its modules hold Slang objects. A link session and its modules hold them on both backends. The types that hold them are not `Send`, so they stay on the thread that created them, which keeps every rule of Section 10 of `docs/design/slang-compiler.md`.

Several threads that load modules at once on devices of their own each use their own global session, which Slang supports (Section 3.5 of `docs/design/slang-compiler.md`), and the sessions of the loads of one device all stay on its thread. `slango` starts no thread (CONC-4).

## 12. Device Features

SLO-18. On the backend `wgpu`, `Device::new` MUST request `Features::IMMEDIATES` with the adapter's maximum immediate size when the adapter offers the feature, and MUST request the adapter's own values of `max_storage_buffers_per_shader_stage`, `max_storage_buffer_binding_size`, and `max_buffer_size`. The load MUST fail with `ErrorKind::Unsupported` when a kernel has `uniform` parameters of its entry point and the device lacks the feature or a large enough immediate size.

Without the feature, naga rejects the module with a message about `entryPointParams` that does not name the cause, `Capability Capabilities(IMMEDIATES) is not supported`.

The default immediate size of wgpu is 0, and the adapters of the CI runners offer 128 or 256 bytes (Section 3.8). Apart from the features of formats of SLO-98, `Device::new` requests no other optional feature, such as the ones that `double`, `int64_t`, and `half` need (Section 3.5). `DeviceOptions` has no field for them, because a field of type `wgpu::Features` would name a wgpu type outside the module of SLO-4.

The defaults of wgpu, 8 storage buffers for each stage, 128 MiB for each binding, and 256 MiB for each buffer, are too small for the generated kernels of M16, which bind a whole buffer for each tensor and each gradient. A larger limit of the binding alone would not help, because the creation of a buffer would still stop at 256 MiB.

Every other limit keeps its default. Because these three limits follow the adapter, a program that needs more than the defaults can run on one adapter and fail on another.

A caller who needs another feature creates the wgpu device with it and passes the device and its queue to `slango::wgpu_30::from_device_and_queue`. A `Device` built that way uses the features and the limits that its device has, and Sections 7.3 and 9.3 state how a kernel or a buffer over a limit on storage buffers is refused. Rendering needs no optional feature, because a render pipeline has no immediates (SLO-23) and the formats of 4 channels of 8 bits and `Depth32Float` need none (Section 3.9).

## 13. Tests, CI, and the Example

### 13.1. Tests

`slango` has one integration-test binary (TEST-10). Every test that needs an adapter sits in a module named `gpu`, selects any adapter, and fails when it finds none (ARCH-22, ARCH-23).

The tests of the reflection walk call Slang and need no adapter, so they sit in the module `layout::tests::ffi` in the default tier and check their snapshots with `insta`. They are unit tests inside the crate, not tests of the integration-test binary, because the snapshot is private and TEST-1 limits integration tests to the public API.

The tests of marshalling, of the checks of a call, and of the workgroup counts are pure and run natively. Miri does not run them, because the crate holds no unsafe code (TEST-12 of the coding standard).

The tests of loading and of the call are `gpu` tests of the integration-test binary, in the modules `gpu::load` and `gpu::call`, with the shader files that they load under `tests/slango/shaders/`. The tests of the call dispatch kernels and assert every result. They also assert the kind and text of each error of Section 9.3, and that a rejected call leaves its output buffer unchanged.

The test of `AdapterSelection::Software` is compiled out on macOS, because Metal has no software adapter (Section 3.8), and every other `gpu` test runs on all three platforms.

### 13.2. Continuous Integration

The `check` and `coverage` jobs on Linux install lavapipe from Mesa's package `mesa-vulkan-drivers` and run the `gpu` tier. The jobs on Windows and macOS run `just test-gpu`, so they run the same tests on WARP and on hosted Metal.

The tier creates devices, loads modules, dispatches kernels, samples textures, creates render pipelines, and draws offscreen on all three platforms (Sections 3.8 and 3.9). This answers Q-21 of the architecture design.

### 13.3. The Example

Example 2 of the architecture design is the headless binary target `compute-kernel` of the package `slang-rust-examples`, with its source at `examples/src/bin/compute-kernel.rs`. It takes one argument, the path of a Slang file, and runs the kernel `saxpy` of that file. Its shader, `examples/shaders/saxpy.slang`, computes `result = a * x + y` for each element of two input buffers, with the global `uniform` values `a` and `count`.

The example prints the name of the adapter on standard error, and the inputs and results on standard output. It compares the results exactly with the values that it computes on the CPU. That is valid because the inputs are small whole numbers and `a` is 2.5, so every result is exact.

It exits with a failure status on a mismatch or an error, and on an error it prints the error and each of its source errors on standard error. A user runs it from the workspace root, with the Slang library on the library path as the example's documentation describes:

```sh
cargo run -p slang-rust-examples --bin compute-kernel -- examples/shaders/saxpy.slang
```

Its `gpu` tests sit in the integration-test binary `examples/tests/examples/`, so they run on any adapter, on lavapipe in CI (ARCH-21). One runs the program on `saxpy.slang` and compares its whole standard output, of the kernel and of the function call below, with one `insta` snapshot, which is the same on both backends. The others check that a compile error and a missing file fail with the error on standard error. The error tests need an adapter too, because the example creates the device before it loads the file.

The tests in `ffi/compute_kernel.rs` check `--help` and a wrong number of arguments, which fail before the example creates the device, so they need no adapter.

After its kernel, the example calls a plain function with broadcasting, and then computes the gradients of the call. The function sits in a file of its own, `examples/shaders/energy.slang`, which the program embeds with `include_str!` and loads with `Device::load_module_from_source`, so the command above does not change:

```slang
[Differentiable]
float energy(float3 v, float weight)
{
    return weight * dot(v, v);
}
```

The function cannot sit in `saxpy.slang`, because a generated kernel holds a constant buffer, which does not work beside the global `uniform` values of that file on D3D12 (RKB-2 of `docs/design/slang-rhi.md`).

This table gives the values, all exact in `f32`, which the example prints and compares exactly. The cotangent is a tensor of rank 0 that holds 1, which stretches over the call.

| Tensor | Shape | Values |
| --- | --- | --- |
| `v` | `[2, 3]` | 1, 2, 3 and 4, 5, 6 |
| `weight` | `[3, 1]` | 1, 2, 3 |
| Result | `[3, 2]` | 14, 77 and 28, 154 and 42, 231 |
| Gradient of `v` | `[2, 3]` | 12, 24, 36 and 48, 60, 72 |
| Gradient of `weight` | `[3, 1]` | 91, 91, 91 |

### 13.4. Tests of Rendering

The tests of the walk for vertex and fragment entry points, vertex attributes, textures, and samplers are `ffi` unit tests in `layout::tests::ffi` with `insta` snapshots, as Section 13.1 states for the walk. The merging of the bindings of two stages and the checks of SLO-26 are pure unit tests in `render::tests` and `draw::tests`.

The `gpu` tests of rendering sit in the module `gpu::render` of the integration-test binary. They create render pipelines, render offscreen into a `Texture`, read its pixels back, and assert them, on lavapipe, WARP, and hosted Metal in CI (Section 13.2). Their shaders, as source text in the tests or under `tests/slango/shaders/`, cover these cases:

- The conventions of Section 3.9 and a matrix transform.
- Uniforms, a constant buffer, and a parameter block used by one or both stages.
- A sampled texture, a depth target, and an indexed draw.
- Attributes per instance, integer attributes, alpha blending, and back-face culling.

Further `gpu` tests assert the kind and text of each error of SLO-23 and SLO-26, and that a rejected draw leaves its target unchanged. The tests of textures and samplers sit in `gpu::texture`, and `gpu::sample` checks that a compute kernel reads a texture through a sampler.

These tests are the headless check of rendering that Q-24 of the architecture design asks for, as far as `slango` goes. Q-24 stays open for the windowed example itself, which no CI runner can show (Section 13.5).

### 13.5. The Windowed Renderer Example

Example 3 of the architecture design is the binary target `windowed-renderer` of the package `slang-rust-examples`. Its source is the directory `examples/src/bin/windowed-renderer/`, with these files, of which the tests also compile the three modules:

- `main.rs`: The window and the frame loop.
- `scene.rs`: The scene and its reload.
- `format.rs`: The choice of the surface's colour format, as a pure function.
- `retry.rs`: The retry of a frame for which the surface gave no texture, and the time at which the event loop wakes.

`main.rs` also includes two shared modules with a `#[path]` attribute, which example 4 shares (Section 10 of `docs/design/slang-slint.md`). `examples/src/shared/frames.rs` parses the arguments and counts the frames of `--frames`. `examples/src/shared/watched.rs` checks the modification time of the shader.

Its shader is `examples/shaders/textured-quad.slang`, with the vertex entry point `vsMain` and the fragment entry point `fsMain`. The example takes the path of a Slang file and the option `--frames N`.

With `--frames`, it closes the window after `N` drawn frames, prints one line with the number of frames drawn on standard output, and exits, so that the example runs without a person. It then also fails with a message on standard error and a non-zero exit status when it draws no frame for 10 seconds, so that an unattended run cannot wait forever. A user runs it from the workspace root, with the Slang library on the library path and a display:

```sh
cargo run -p slang-rust-examples --bin windowed-renderer -- examples/shaders/textured-quad.slang
```

The example creates the window with winit, and the wgpu instance, surface, adapter, and device itself. It prints the adapter's name on standard error and hands the device and its queue to `slango` with `slango::wgpu_30::from_device_and_queue`. It configures the surface with the first format, in the surface's own order of preference, that is one of the four formats of `ColourFormat` with 4 channels of 8 bits (Section 8.1).

When the surface offers none of them, the example exits with an error that lists the formats that the surface offers.

In each frame, the example wraps the view of the surface texture with `slango::wgpu_30::texture_from_view` and draws one indexed quad into it, with a checkerboard texture that it creates with `Texture::from_pixels` and a `float4x4` transform. The transform rotates the quad by an angle that grows with time and keeps it square at the aspect ratio of the target. The example keeps clones of the wgpu device and queue that it hands to `slango`, configures the surface through its device, and presents the surface texture through its queue, because wgpu 30 presents through the queue (SLO-31).

The example reloads its shader without a file-watching dependency. Before each frame, it compares the modification time of the file with the time of the last load. When the time changed, it records the new time, loads the module, and creates the pipeline again.

When either fails, the example prints the error and each error that caused it on standard error and keeps drawing with the old pipeline. It does not load the file again until its time changes once more.

A file whose modification time cannot be read counts as unchanged, as it can be while an editor replaces it. Section 7.2 states why the cost of each reload is acceptable.

The window loop and the integration-test binary `examples/tests/examples/` both use `scene.rs`, so that the tests run the code that the window runs (TEST-1 of the coding standard). The tests cover the example in these modules:

- `gpu::windowed_renderer`: Draws the scene offscreen with the example's own shader on any adapter. It checks exact texels, a rotation that is not symmetric, and a quad that stays square in pixels on a wide and a tall target. It also checks a failed reload that keeps the old pipeline and is not tried again, and a successful reload.
- `ffi::windowed_renderer` and `colour_format`: Start the binary to check `--help` and each argument error, which need no window, and check the choice of the colour format.
- `unattended`: Checks the parsing of the arguments, the frame count, and the 10-second bound of `frames.rs` with given times and no window.
- `redraw_retry`: Checks the retry of `retry.rs` and the time at which the event loop wakes, in the same way.
- `ffi::watched`: Checks `watched.rs` on a file in a scratch directory, including a file that is removed and written again.

No test opens a window, because the Linux runner has no display, so example 3 runs with a window locally only (ARCH-21 of the architecture design). CI builds the example, because `check-clippy` compiles every target of the workspace, and runs its scene on the three adapters of Section 3.8. The example has these known limits with a window:

- On the Wayland socket of the development container, with the software adapter, it draws a few frames and then stops, so `--frames` ends with the error of the 10-second bound. The cause is unknown. Under a nested Wayland compositor, it draws, reloads, and exits as this section states.
- On X11, it needs the Xlib library, which the development container lacks.

winit 0.30.13, the version line that the examples of wgpu 30 use, is a dependency of the examples package only. It builds on all three CI runners with no package added to the Linux runners. Section 8 of `docs/design/tooling.md` records its features and the duplicate versions that it brings.

### 13.6. Tests of the Forward-Compatibility Pass

The pass adds no test module to `slango`. Its parts are proved in these ways:

- The accessors of SLO-31: `gpu` assertions compare the reference that an accessor returns for an object of `from_device_and_queue` or `texture_from_view` with the wgpu object that it wraps. `tests/slango/gpu.rs` asserts it for `device` and `queue`, and `tests/slango/gpu/texture.rs` asserts it for `texture`. They run on lavapipe, WARP, and hosted Metal (Section 13.2).
- The build with the feature `wgpu`: every recipe that compiles the workspace, which builds `slango` with its default features, and `check-features` for every combination that contains `wgpu` (SLO-29).
- The feature documentation: `check-feature-docs`, which fails when the `# Features` section does not name a feature.
- The exhaustiveness of SLO-32: `check-clippy`. No trybuild case is added, because the compiler itself rejects a struct literal of a `#[non_exhaustive]` type in another crate.

These stay unproven by any automated check:

- The single error of SLO-29 without a backend or with both, because `check-features` skips both combinations. Section 3.10 records what one run by hand of `cargo check -p slango --no-default-features` reported before M10.
- SLO-30. No check fails when a dependent drops `features = ["wgpu"]`, because the entry of `slango` in `[workspace.dependencies]` keeps the default features, so `wgpu` stays on for that dependent. `check-features` runs cargo-hack on each package, but `--no-default-features` there turns off only the features of that package and not the default features of its dependency `slango`. A whole-workspace build would hide the omission anyway, because Cargo unifies the features that the other members request. Review of the four manifests is the check.

SLO-32 needs no change of the code, because every type already follows it.

### 13.7. Tests of the Backend `rhi`

SLO-43. Every `gpu` test of `slango` and of the examples MUST run its assertions on a device of the build's one backend, created through one helper of each test binary, and every failure MUST name that backend. A test that the backend `rhi` cannot run MUST carry a skip under the `cfg` of the feature `rhi`, with a reason that names the limit, and MUST still run on the backend `wgpu`.

One test source then checks whichever backend the build has, and the build with the default features runs the tests of the backend `wgpu`. The helper creates the device with `AdapterSelection::Default`, and the name of the backend that failures show comes from a constant of the test binary under the `cfg` of each feature. A test that calls `slango::wgpu_30`, or that holds a hand-written stride or offset of a structure, is compiled under the `cfg` of its backend (Section 8.3).

A skip reason states the limit in plain words, such as the defect of slang-rhi on D3D12 below, and never a milestone or a step, which Hard Rule 15 of `AGENTS.md` forbids in code.

The recipes run the tests of the backend `rhi` (TOOL-53 of `docs/design/tooling.md`):

- `test-rhi` runs the `gpu` tests and the doctests of `slango` with `--no-default-features --features rhi`, and the tests of the examples package with its features `optix`, which implies `rhi`, and `vendored` and without its default features.
- `check-rhi` runs Clippy and the documentation build on `slango` with `--no-default-features --features rhi`, and on the examples package with `rhi` and `vendored`. It also builds the documentation of the generated code, once for each backend, and runs Clippy on the examples package once more with the features of `test-rhi`.
- Both recipes also build `slango` with the features of the device types, as TOOL-60 of that design states.
- `just check`, `test-gpu`, and every other recipe keep the default features, so they build no slang-rhi.

The recipes pass no filter of nextest. The tests of textures, samplers, render pipelines, and both scenes run on the backend `rhi` like every other `gpu` test, and none of those of M10 asserts `ErrorKind::Unsupported`. The tests of Section 13.8 assert that kind for ray tracing on the backend `wgpu` (SLO-56), and those of Section 13.14 for the textures of M20.

These tests of `slango` skip the backend `rhi`, each under a `cfg` of the platform, because of a limit of slang-rhi on one graphics API:

| Test | Where it skips | Reason |
| --- | --- | --- |
| `a_kernel_with_buffers_a_global_uniform_a_constant_buffer_and_a_parameter_block_loads` of `gpu/load.rs` | Windows | RKB-2 of `docs/design/slang-rhi.md` for a compute pipeline |
| `stages_that_share_uniforms_buffers_a_block_a_texture_and_a_sampler_become_a_pipeline` of `gpu/render.rs` | Windows | RKB-2 for a render pipeline |
| `uniforms_used_by_one_or_both_stages_are_set_by_name_and_unused_ones_may_be_omitted` of `gpu/render/uniforms.rs` | Windows | RKB-2 for a render pipeline |
| `depths_outside_zero_to_one_are_clipped` of `gpu/render/conventions.rs` | Linux, which is Vulkan | The depth clamping of RKB-9 of `docs/design/slang-rhi.md` |

The test `a_path_that_is_not_utf8_is_an_invalid_argument` of `gpu/load.rs` compiles only on Unix, because it builds a path from bytes that are not UTF-8 with `std::os::unix::ffi::OsStrExt`, so on Windows the backend `rhi` has one test fewer than on Linux.

Each reason states the limit in plain words, such as "slang-rhi fails to create the render pipeline of a shader with a constant buffer and a global uniform on Direct3D 12". No test of the examples skips the backend `rhi`.

These tests of `slango` compile only with the feature `wgpu`, because what they check exists only there (SLO-43):

- `varyings_of_another_type_at_one_location_are_an_unsupported_shader` and `a_vertex_entry_point_that_naga_rejects_is_an_unsupported_shader` of `gpu/render.rs`, because naga validates only on the backend `wgpu`.
- `the_vertex_and_instance_indices_among_the_vertex_inputs_need_no_buffer` of `gpu/render/inputs.rs`, which reads `SV_VulkanVertexID` and `SV_VulkanInstanceID`, which DXIL refuses.

These tests concern rendering on the backend `rhi`:

- The module `gpu/render/streams.rs`, on both backends: attributes that the shader declares and does not use, an unused `float4` field of a structure and an unused `uint3` parameter, need no buffer in draws with and without indices, with 1, 3, 5, and 7 instances, when they are named as instance attributes, and when a draw gives a buffer of one element for them. A new depth target holds the depth 0, so a draw that loads it draws nothing (SLO-45). A texture and a sampler among the parameters of the fragment entry point are bound by name. On the backend `rhi` only, a vertex attribute without a semantic gives `UnsupportedParameter` with its exact text, and 17 vertex attributes give `InvalidArgument`.
- In `gpu/render.rs`, the vertex entry point `vsShifted` takes a `SHIFT` attribute from a vertex buffer in place of the vertex and instance indices. `stages_that_share_a_constant_buffer_a_block_a_texture_and_a_sampler_become_a_pipeline` shares those resources between the stages without a global uniform and runs on both backends on every platform, beside the test with a global uniform that skips Windows.
- In `gpu/render/conventions.rs`, `depths_inside_zero_to_one_are_drawn` runs on both backends, and `depths_outside_zero_to_one_are_clipped` skips the backend `rhi` on Vulkan.
- In `gpu/render/rejections.rs`, `one_buffer_bound_to_two_read_write_parameters_of_a_draw_is_written_through_both` (Section 3.11).
- The unit tests of the backend `rhi` in `rhi_backend/render/tests.rs`, of the streams and their buffers with the stride 0 of an unused attribute, a missing semantic, the vertex formats, the scopes, the keys of the merge, among them a texture and a sampler and a global and a parameter of an entry point that DXIL reports at one binding, and the text of a conflict. The unit tests of `rhi_backend/varying/tests.rs` check that the usage of each named attribute is replaced and that a rejected record stays rejected, and its `ffi` test in `varying/tests/ffi.rs` checks that SPIR-V reports the attributes that the vertex entry point reads, under the macro of the device.
- The unit tests of the readback layout are in `wgpu_backend/texture/tests.rs`, beside the code of the backend `wgpu` that they test, and the unit tests of `call`, `draw`, and `texture` format the expected text of a usage with the constant of the backend.
- In the examples, the scene tests of `windowed-renderer` run on both backends, and `gpu/shader_playground.rs` compiles on both backends, with the helper `scene_texture`, which returns the texture of the view on the backend `wgpu` and the texture of the scene on the backend `rhi`. Its assertions on `slango::wgpu_30::texture` compile only with the feature `wgpu`.

These tests concern the code that `slango-macros` generates, on both backends:

- In `gpu/precompiled.rs`, every test runs on both backends through `__private::load_embedded`, with a `Particle` of the stride of each backend under the `cfg` of its feature. Tests also check a struct of the right stride with a field elsewhere, which is refused, and, on the backend `rhi`, an embedded module without a source and embedded sources at paths that do not exist, which load under their module names. The test of the encoding version runs on the backend `wgpu` only.
- The unit tests of `__private` check the fields of a struct with nested paths and types and the description with its modules and packed layouts, and its `ffi` tests check the packed `Particle` of 24 bytes and the modules of `two_kernels.slang`, `helpers` then `two_kernels`.
- The unit tests of `call` check that a struct of an equal stride with a field elsewhere or of another type fails the check of Section 9.3 and that matching fields bind.
- In the examples test binary, the module `gpu/generated.rs` runs the generated code of Section 10 of `docs/design/slango-macros.md` on the build's backend. The helper `device()` of the examples names the backend and the adapter.

These tests concern compute on the backend `rhi`:

- In `gpu/load.rs`, a changed file that loads again under the same name on one device, two files of the same stem on one device, and a kernel whose thread group exceeds the device, which fails to load while the device keeps working.
- In `gpu/call/validation.rs`, one buffer bound to two read-write parameters, which is written through both (Section 3.11).
- In `gpu/call/matrices.rs`, matrices of two columns in each kind of uniform, row by row, on the backend `rhi` only, because naga rejects them in uniform buffers (Section 3.5).
- In `gpu/call/entry_point.rs`, a structured buffer, a constant buffer, and a parameter block with a buffer among the parameters of the entry point, on both backends.
- In `gpu.rs`, the selection of a software adapter and of an adapter by name on the backend `rhi`, through `slang_rhi::adapters`.
- The unit tests of the backend `rhi` in `rhi_backend/kernel/tests.rs`, and the unit tests of the grouping of the plan into bind groups in `wgpu_backend/submit/tests.rs`, so that the shared tests of the plan assert no grouping.

The helper of the device prints a line "slango gpu test backend: {backend}, device type: {type}, adapter: {name}", which nextest shows for every failing test, so every failure names the backend. A test that the backend `rhi` cannot run because it calls `slango::wgpu_30` or reads the limits or features of wgpu compiles only with the feature `wgpu`, and the tests of the buffer, texture, and workgroup limits read the limit from `slang-rhi` under the feature `rhi`.

The CI job `vendored` runs both recipes on Linux, where lavapipe provides a Vulkan adapter, and on Windows, where WARP provides a D3D12 adapter (Section 7.4 of `docs/design/tooling.md`). These are the adapters that the exit criteria of M10 name.

The tests of the backend `rhi` cover these cases:

- Every `gpu` test of Sections 13.1 and 13.4 on the backend `rhi`, which includes each kind of parameter of Section 7.1, every element type, every check of SLO-14, SLO-26, and SLO-44 with its kind and text, the conventions of Section 3.9, and the reads of buffers and textures.
- Each mapping of SLO-42 that a test can produce, such as a shader that fails code generation for the target.
- A reload of a changed file under the same module name on one device, and two files of the same stem on one device, which SLO-37 makes work.
- The marshalling of matrices of every shape in a constant buffer, in a parameter block, and as `uniform` parameters of the entry point, at the reflected row stride (SLO-46). On the backend `rhi`, this includes the matrices of two columns that the backend `wgpu` cannot take.
- A new colour texture and a new depth texture that read as zero, and a draw that loads the depth of a new depth target without `clear_depth` (SLO-45).
- A vertex attribute without a semantic, which the backend `rhi` rejects (Section 7.7), and a vertex entry point with more attributes than the device's vertex streams.
- Attributes that the shader declares and does not use, which need no buffer on either backend (Section 7.7).

The tests of the backend `wgpu` gain the cases of SLO-44, SLO-45, and SLO-46 on that backend:

- SLO-44: unit tests of a call and of a draw that bind one buffer read only and read-write, that bind it to two read-only parameters, that give it for an unused parameter, which is not compared, and that leave an argument missing, which is reported first. The unit tests of a draw also bind a vertex buffer and an index buffer to a read-write parameter, which is rejected with both uses named, and to a read-only parameter, which is valid, and give the buffer of an unused attribute, which is not compared. The `gpu` tests cover the rejection, with the output buffer unchanged, a clone of the output bound as the input, and, in `a_vertex_or_index_buffer_also_written_by_a_parameter_is_rejected_and_also_read_is_drawn` of `gpu/render/rejections.rs`, a vertex or index buffer that a parameter also writes, which is rejected, or also reads, which is drawn.
- The unit test of the backend in `wgpu_backend/render/tests.rs` checks that a used attribute without a vertex format gives `ErrorKind::UnsupportedParameter` and an unused one is left out.
- SLO-46: unit tests of marshalling with an explicit row stride, including a `float3x3` of DXIL, of size 44 with a stride of 16, a `float3x3` of the scalar layout, with a stride of 12, and a row past the reflected size, and the `insta` snapshots of `layout::tests::ffi`, which show the row stride of each matrix. The `gpu` test module `gpu/call/matrices.rs` reads back matrices of every row count with three or four columns in a `ConstantBuffer` and a `ParameterBlock`, and `float2x3`, `float3x2`, and `float3x3` as `uniform` parameters of the entry point. Matrices with two columns stay out of its uniform buffers, which naga rejects (Section 3.5). The encoding test pins a snapshot that holds a `float2x3`, so the pinned bytes cover the row stride.
- SLO-45: the `gpu` test of a new depth target in `gpu/render/streams.rs`, which runs on both backends.

A test whose kernel or render pipeline combines a `ConstantBuffer` and a global `uniform` meets RKB-2 of `docs/design/slang-rhi.md` on D3D12. On the backend `rhi` on Windows, such a test is skipped, leaves out only the run that meets the defect, or runs the shader twice, each time without one of the two parameters. It prints a reason that says so. On that backend on Linux, it runs in full. Hard Rule 14 of `AGENTS.md` forbids a new test of the defect, so no test asserts the failure or the wrong results. The resources that such a render test shares between the stages are covered on D3D12 by a test without the global uniform.

Two tests of `gpu/texture_shapes.rs` leave out only that run: `a_comparison_goes_with_values_unused_parameters_and_other_sets` for a compute pipeline and `a_render_pipeline_compares_a_shadow_map_beside_values_and_other_sets` for a render pipeline. Each runs its shader with a `ParameterBlock` beside the global uniforms on every platform. It runs the shader once more with a `ConstantBuffer` in place of the `ParameterBlock`, except on the backend `rhi` on Windows.

The shader `examples/shaders/playground.slang` of the example `shader-playground`, whose vertex entry point is `vsMain(float2 corner : POSITION)`, and the vertex entry point `vsShifted` of `tests/slango/gpu/render.rs` take their values from a vertex buffer instead of the vertex or instance index, because no shader that reads those indices runs on both backends on D3D12 (Section 6.4). The scene of `shader-playground` holds a buffer of the three corners and gives it as `corner` in each draw, so the program needed no change.

The examples run on both backends in this way, which meets the exit criterion of M10 under the owner's decisions 4 and 5 of Section 4.6:

- The examples package turns the default features of `slango` off and gains its own features: `wgpu`, its default, which enables `slango/unstable-wgpu-30`, and with it `slango/wgpu`, and the optional dependencies `pollster`, `slang-slint`, `slint`, `wgpu`, and `winit`, and `rhi`, which enables `slango/rhi`. Section 13.10 states its feature `optix`. Its feature `vendored` forwards to `slang-slint` only when that dependency is on. A build of the examples package with both `wgpu` and `rhi` stops with the error of SLO-29.
- The binaries `windowed-renderer` and `shader-playground` declare `required-features = ["wgpu"]`, so a build with `rhi` leaves them out, and their windows stay on wgpu.
- `compute-kernel` and `typed-kernel` build with either feature and run on the build's backend. They take no new option, and their `gpu` tests run them as before.
- The scenes of `windowed-renderer` and `shader-playground` draw offscreen on the build's backend in their `gpu` tests (SLO-43). The scene of `shader-playground` draws into a `slang_slint::View` with the feature `wgpu`, and, under the `cfg` of the feature `rhi`, holds its own `RenderPipeline` and a `slango::Texture` of `Rgba8Unorm`, which a resize to another size replaces and a reload replaces together with the pipeline, because `slang-slint` cannot be built with `rhi`. The scene offers `view()` with `wgpu` and `texture()` with `rhi`, and the tests compare the pixels of either. On the NVIDIA RTX 4070, the scenes of both windowed examples drew byte for byte the same images on both backends: the checkerboard quad of `windowed-renderer` at two angles and the colour gradient of `shader-playground`.
- The tests that compile the modules `format.rs` and `retry.rs` of `windowed-renderer`, which name wgpu or winit, and the assertions that call `slango::wgpu_30`, compile only with the feature `wgpu`.
- The examples test binary gains a module of `gpu` tests that call `slango_macros::shader!` on the test shaders of `slango-macros`, including a shader with two levels of `import` and the structures with padding, so that the generated code runs on the backend `rhi` (Section 10 of `docs/design/slango-macros.md`).
- `compile-and-reflect` creates no device, so it runs unchanged on either build.

The tests of the walk on the layouts of the backend `rhi` are `ffi` unit tests in `layout::tests::ffi` with `insta` snapshots. They compile the test shaders of Section 13.1 in a session of `slang-compiler` with the SPIR-V target and the scalar layout, and in one with the DXIL target, and walk them. The walk reads the metadata of each entry point, which generates code (Section 3.11), so the DXIL cases need `dxcompiler`:

- The cases of the scalar layout of SPIR-V run in the default tier on every platform, because they need no slang-rhi and no `dxcompiler`.
- The DXIL cases compile only for Linux in a build with the feature `wgpu`. There the recipes put `$VULKAN_SDK/lib`, which holds `libdxcompiler.so`, on the library path, so they run in the default tier of `just check` and of the CI job on Linux. Whether the Vulkan SDKs of Windows and macOS put `dxcompiler` where a test finds it is not verified, so the DXIL cases do not compile there. They do not compile in a build with `rhi` either, because `test-rhi` runs without the SDK, and the vendored Slang of Linux has no DXIL support (Section 3.11).

These tests checked SOA-10 for the layouts, and the `gpu` tests on WARP checked it for D3D12 (Section 3.11). Each compares the paths, kinds, and usage of the walk, sorted, with those of the default layout.

The pure tests of the marker of SLO-17 are `compile_fail` doctests, one for `Send` and one for `Sync` of each type, as `slang-rhi` has them (RHI-13 of `docs/design/slang-rhi.md`). No `gpu` test dispatches or draws from several threads, because the types are not `Send`. `one_module_creates_several_pipelines` of `gpu/render.rs` creates several pipelines on one thread, and `a_kernel_fills_a_vertex_buffer_and_another_reads_the_target_of_a_draw` of `gpu/render/draw.rs` draws from a vertex buffer that a kernel fills and gives the target of the draw to another kernel, on one thread.

The unit tests keep their assertions of `Send` and `Sync` for `Error`, `ErrorKind`, the options types, and the enumerations, and their assertions of `Clone` for every type that had one.

### 13.8. Tests of Ray Tracing

SLO-56. Every `gpu` test of ray tracing of `slango` and of the examples MUST take its device through one helper of its test binary, which creates the device of SLO-43 and then returns it, or skips the test under ARCH-38 of the architecture design when `Device::ray_tracing_support` lacks the feature that the test names. The helper MUST fail the test when it finds no adapter or the device does not open (ARCH-23 of that design). Every test that builds a structure, a pipeline, or a dispatch of rays MUST compile only with the feature `rhi`, and the tests that assert `ErrorKind::Unsupported` on the backend `wgpu` MUST compile only with the feature `wgpu`.

The line of a skip is "slango ray tracing test skipped: {test} needs {feature}, which {adapter} lacks", which nextest shows for a test whose output it keeps. With `SLANG_RUST_REQUIRE_RAY_TRACING=1`, which the CI job `vendored` sets on Linux and on Windows (TOOL-58 of `docs/design/tooling.md`), the helper panics with that text instead, so no test of ray tracing can skip in CI, except one of M23 (SLO-139). The tests of ray tracing run on lavapipe and on WARP in CI, and locally on the NVIDIA RTX 4070 and on lavapipe, by the owner's decision 4 of Section 15.17 of the architecture design.

The helper of `tests/slango/` is `common::ray_tracing_device`, which takes the name of the test and the parts that it needs, acceleration structures, ray tracing pipelines, or ray queries, by the names of `RayTracingSupport`. The override of `.config/nextest.toml` that keeps the output of every `gpu` test of `slango` also keeps the line of a skip, so the tests of ray tracing need no override of their own (Section 4 of `docs/design/tooling.md`). The test of a render pipeline with an acceleration structure builds no structure, so it compiles with either feature.

The tests sit in the module `gpu/ray_tracing.rs` of the binary `tests/slango/` and in its submodules, and they cover these cases on the backend `rhi`:

- `Device::ray_tracing_support` on each adapter, and a structure of triangles with and without indices and a structure of boxes, each queried by a kernel with ray queries that writes the hit distance and the primitive of each ray into a buffer.
- A `Tlas` of three instances of two `Blas` values with distinct transforms, identifiers, masks, and offsets of hit groups, which a kernel and a dispatch of rays both read back, so that the record of an instance is checked through `slango`.
- A ray tracing pipeline with two ray generation shaders, two miss shaders, two callable shaders, and three hit groups, in the submodule `gpu/ray_tracing/pipeline.rs`: a hit group of triangles with a closest-hit and an any-hit entry point, a hit group of boxes with an intersection and a closest-hit entry point, and a hit group whose closest-hit entry point traces one more ray, with a recursion of 2. Four instances select the groups by their offsets, the any-hit entry point ignores the hits of one instance, the parity of a ray selects its miss shader, and a uniform selects the callable shader, so that the output buffer shows which shader ran for each ray at the positions that SLO-54 gives them. A trace from the second ray generation shader runs that shader. The submodule also holds these tests:
  - A trace after which every handle is dropped before `Buffer::read`.
  - A trace whose ray generation entry point samples a texture through a sampler, with the refusal of a texture and of a sampler of another device.
  - The refusals of a builder and of a trace, among them an entry point with a resource inside a structure and one name in two stages.
- An update of a `Blas` and of a `Tlas` with moved data, which the next query hits at the new place, and a compaction of each, which gives a structure that the query hits as the original does.
- Two updates of a `Blas`, two of a `Tlas`, and a ray query in a batch, which a long dispatch before them keeps waiting on the GPU, in `a_batch_traces_what_the_updates_right_before_it_wrote`. The values are also right without the barrier of SLO-50, so they do not show a missing one.
- The order of that barrier, in the unit test `a_barrier_follows_an_update_and_no_first_build` of `rhi_backend/acceleration/tests.rs`, which needs no device. It fails when the recording leaves the barrier out, puts it before the update, or adds it to a first build. It does not cover the arguments that the caller passes to the recording. Only a run under the validation layer does (Section 13.15).
- Updates of a compacted `Blas` and a compacted `Tlas` over three frames, each of which the next query hits at the new place, and another compaction of the updated `Tlas`, whose copy the query hits at the same place. The `Blas` holds 128 triangles, and one on Windows, where the tests run on WARP (WKB-2 of `docs/design/slang-rhi.md`).
- A dispatch with a `Tlas` whose `Blas` was updated through a clone, which is refused until the `Tlas` is updated, also when the call bound the `Tlas` before the update. A compacted copy of the `Tlas` stays refused, and a `Tlas` over a compacted copy of the `Blas` stays valid. An update of the `Tlas` may name that compacted copy instead.
- A `Tlas` that keeps a dropped `Blas` alive, and a call after which every handle is dropped before `Buffer::read`.
- Each refusal of SLO-48 to SLO-55 with its kind and text, among them these:
  - Of structures: an index past the vertex count, a box with `min` above `max`, an identifier of 2^24, an update of another shape and one without `allow_update`, and a compaction without `allow_compaction`.
  - Of a builder: one without a ray generation shader, with a name twice in a list, with an unknown name, with a name of another stage, with a hit group of the name of an entry point, without the stated sizes, and with a size out of its range.
  - Of a trace: a trace from a name that is no ray generation shader, a dispatch of more than 2^26 rays, and one past the extent of each axis.
  - Of the parameters: a ray tracing entry point with a `uniform` parameter of its own, a call and a trace that set no `Tlas` for a used parameter, a call and a trace with a `Tlas` of another device, a trace that sets no parameter that only another ray generation shader reaches, and a render pipeline with a parameter of an acceleration structure.

On the backend `wgpu`, the module `gpu/ray_tracing.rs` holds the tests that `Device::ray_tracing_support` reports no feature and that each call of Section 6.6 returns `ErrorKind::Unsupported` with its text, including the load of a kernel that uses an acceleration structure, while the other kernels of its module load. These tests run in `test-gpu` and in `just check`, and they need no feature of the device.

Unit tests of the shared checks of SLO-48 to SLO-55 run natively, without an adapter: the checks of geometries, instances, the shape of an update, a stale `Tlas` with its clones and copies, the lists and sizes of a builder, the names against the records, one name in two stages, and the order in which the pipeline composes its entry points, the error of a rejected record, the merge of the bindings of several entry points, the position of a ray generation shader, and the limits of a dispatch of rays. The order of the shader table itself is checked on the GPU, by the pipeline test above. The `insta` snapshots of `layout::tests::ffi` gain a module with ray tracing entry points and a `RaytracingAccelerationStructure`, compiled to SPIR-V with the scalar layout, which show the records of the walk and the skipped categories. Further `ffi` tests of that module check the refusal of a buffer of the shader record and of a push-constant buffer, and the two records of one name in two stages.

### 13.9. Example 6, the Path Tracer

SLO-57. The examples package MUST hold example 6 as the binary `path-tracer`, with `required-features = ["rhi"]`, which renders one fixed scene with progressive accumulation and writes it to a PNG file. It MUST offer the mode `pipeline`, which traces through a ray tracing pipeline, and the mode `query`, which traces the same paths in a compute kernel with ray queries, and its `gpu` test MUST run both modes and check the file.

The program takes these options, each with a default, and prints a usage text for a wrong argument as the other examples do (Section 13.6 of `docs/design/slang-compiler.md`):

| Option | Meaning | Default |
| --- | --- | --- |
| `--width`, `--height` | The size of the image in pixels | 256 by 256 |
| `--samples` | The number of dispatches whose samples accumulate | 64 |
| `--mode` | `pipeline` or `query` | `pipeline` |
| `--output` | The path of the PNG file | `path-tracer.png` |

The binary is `examples/src/bin/path-tracer/main.rs`, and it calls `slango_macros::shader!` on its shader, `examples/shaders/path-tracer.slang`. The macro embeds the source, so the program runs from any directory and takes no file argument. One load of the generated `Shader` serves both modes: the mode `pipeline` uses the typed ray tracing items, and the mode `query` the method of the kernel (Sections 7.7 and 7.8 of `docs/design/slango-macros.md`).

The module `pixels.rs` of the program maps the accumulated samples to 8-bit sRGB, and the examples test binary includes it with `#[path]`.

The program creates the output file before it opens a device, so a path that it cannot write fails at once, and it removes the file when the render or the write fails afterwards, so no partial file stays. A file that the path already names is truncated at the start of the run.

The scene is a closed room of 12 triangles in one `Blas`, which the program compacts, a sphere as one box in a second `Blas` with an intersection entry point, and a `Tlas` of two instances, one of each. A square light in the ceiling emits light, and the materials are diffuse. In the mode `pipeline`, a ray generation shader traces every bounce of a path itself, with a recursion of 1, a miss shader returns black, the hit group of the room has a closest-hit entry point, the hit group of the sphere has an intersection and a closest-hit entry point, and a callable shader evaluates the material of a hit, so that the example shows every kind of shader of a pipeline. In the mode `query`, one compute kernel traces the same paths with `RayQuery`, with the intersection of the sphere written in the kernel for its candidates.

Both modes share the path in one generic Slang function over an interface with two implementations, one that calls `TraceRay` and `CallShader` and one that runs a `RayQuery` and evaluates the material directly, so that the arithmetic of a path is the same in both. The room takes the hit group at the offset 0 and the identifier 0 of its instance, and the sphere the offset 1 and the identifier 1. The program sets the radius of the sphere, which also sizes its box, as the uniform `sphereRadius`, while the identifier of the room and the order of its faces are fixed on both sides, which the documentation of the module `path_tracer` in the program states. The shader takes the normal and the material of a wall from the index of its primitive, two triangles to a face. The light is the part of the ceiling within the square, with the radiance 1, and a path ends where it reaches the light, so a pixel that sees the light is white and every other pixel is darker, because each bounce scales the throughput by an albedo below 1. A path ends after four bounces otherwise. The payload holds 24 bytes and the data of the callable entry point 36, so the pipeline states a payload size of 36, and the attributes of the sphere, its normal, take 12 bytes.

Each dispatch adds one sample per pixel into a `RWStructuredBuffer<float4>` that the program keeps across dispatches, and the random numbers of a pixel come from a hash of the pixel and the index of the sample, so that a run gives the same image on the same adapter. After the last dispatch, the program reads the buffer, divides by the count of samples, maps each colour to 8-bit sRGB, and writes the PNG file with the crate `png`, which the examples package takes from `[workspace.dependencies]` under DEP-2 of the coding standard and whose licence `check-deny` checks (Section 8 of `docs/design/tooling.md`). The lock file already holds `png` 0.18.1, which the crate `image` of Slint brings, under the licence `MIT OR Apache-2.0`, so the example adds no crate to the build graph. The feature `rhi` of the examples package enables it as an optional dependency, and the test binary takes it as a development dependency to decode the files. The example needs no window and no texture.

The `gpu` test in `gpu/path_tracer.rs` of the examples test binary runs the built program at 32 by 32 with 4 samples in both modes into a scratch directory and checks these points of each file:

- The file decodes as a PNG of 32 by 32 pixels of 8-bit RGBA.
- The probe of the light is brighter than the probes of the back wall, the red wall, the green wall, and the floor, and the probe of the centre of the sphere differs from the probe of the wall behind it in a render without the sphere, which the test runs with the hidden option `--no-sphere` of the program.
- A second run of the same mode on the same adapter writes the same bytes.
- The two modes agree at every probe within a tolerance of 2 of 255 for each channel, because their arithmetic can differ in its last bits.

A probe is the mean colour of the 3 by 3 pixels around a fixed pixel, because with 4 samples a single pixel of a wall is often black, when none of its paths reached the light. The test prints the mean of each probe. A second `gpu` test asks for an image too large for a buffer of the device and checks that the run fails and leaves no file. In the `ffi` tests of the same binary, `ffi/path_tracer.rs` checks the usage text, the refusal of each wrong argument, and the failure on an output path in a missing directory before any device opens. The tests in `path_tracer_pixels.rs` check the mapping to sRGB at 0, at 1, beyond both ends, in the linear segment, and at one half, which gives 188, and that each colour is divided by its count of samples with an alpha of 255.

Both `gpu` tests take their device through the helper of SLO-56, `common::ray_tracing_device` of the examples test binary, and skip under ARCH-38 when the device lacks `acceleration_structures`, or, for the test of both modes, `pipelines` or `ray_queries`. A fourth override of `.config/nextest.toml` keeps the line of a skip (Section 4 of `docs/design/tooling.md`). The CI job `vendored` runs both through `test-rhi` on lavapipe and on WARP (Section 7.6 of `docs/design/tooling.md`). By the owner's decision 6 of Section 4.8, the example does not refit a structure, and Section 13.8 tests the update, the refit, and the compaction of SLO-50.

### 13.10. Tests of the CUDA and CPU Device Types

The `gpu` tests of the device types sit in the binary `tests/slango/`, in the module `gpu/cpu.rs`, which compiles with the feature `cpu` only, and in the module `gpu/cuda.rs`, which compiles with the feature `cuda` only. The submodule `gpu/cuda/optix.rs`, which compiles with `optix`, holds the tests of OptiX, and the submodule `gpu/cuda/textures.rs` holds those of textures with several mip levels and of textures of integers. Each test creates its device with the `DeviceType` of its module, and the shaders that run on CUDA hold no entry point named `main` (Section 6.5).

The tests of the CPU device cover the call with scalars, vectors, matrices, arrays, structures, global uniforms, constant buffers, parameter blocks, the `uniform` parameters of the entry point, and structured buffers, with values read back, `bool` values of one byte as scalars and vectors (SLO-62), a kernel that must set a parameter that it does not read (SLO-61), a module with a vertex and a fragment entry point whose kernel loads and runs while `RenderPipeline::new` returns `Unsupported`, a dispatch that the limits of 0 do not refuse, and the refusals of SLO-60 and of ray tracing, among them a kernel that declares an acceleration structure and a module with a ray generation entry point, which fails to load with `Compile`. They follow ARCH-23 and run in CI on Linux and Windows through `test-rhi`.

The tests of the CUDA device cover the same call without global uniforms, the same module with render entry points, the same kernel with an unread parameter, the limits of the device, the rejection of a kernel that declares an acceleration structure, and the failed load of a module whose kernel calls `TraceRayInline`.

With OptiX, they trace the program and the scene of the tests of ray tracing pipelines of Section 13.8, which run every kind of record. The intersection entry point of that program calls `ReportHit` with float attributes, and its table has two callable records. The tests also cover a trace with an extent of 0 followed by one that runs, and the update and compaction of a `Blas`, with the refusal of a trace until the `Tlas` is updated, and the refusal of an update of the `Tlas` with the compacted copy, while one with a clone of the `Blas` is accepted (SLO-50). Another test traces the updates of a compacted `Blas` and `Tlas` of Section 13.8. A unit test checks that only the device type `Cuda` refuses an update with another `Blas`.

A test of the CPU device also checks that `Device::new` refuses a directory of the OptiX headers with `InvalidArgument` in a build with `optix`, so a test in CI covers the row of SLO-42 for the creation of a device. The tests that both device types share are helpers of `common.rs` that each module calls with its device. Every device of the test binary, of every device type, comes from one helper of `common.rs` that applies the options of its caller, and the skips of a test of ray tracing and of a test of the CUDA device share one helper that fails instead of skipping when the variable of the skip holds `1`.

SLO-63. Every `gpu` test of the CUDA device of `slango` and of the examples MUST take its device through one helper of its test binary, which follows RHI-48 of `docs/design/slang-rhi.md`: it skips the test under ARCH-39 of the architecture design when slang-rhi lists no CUDA adapter, unless `SLANG_RUST_REQUIRE_CUDA` holds `1`, fails the test when the device does not open, and passes the directory of `SLANG_RUST_OPTIX_INCLUDE_DIR` as `optix_include_dir` to a test of OptiX, which fails with a message that names the variable when slang-rhi lists a CUDA adapter and the variable is unset.

The line of a skip is "slango CUDA test skipped: {test} found no CUDA adapter". The hosted runners of CI have no NVIDIA adapter, so the CUDA tests skip there, and they run in the development container on the NVIDIA RTX 4070 with the variable set (TOOL-60 of `docs/design/tooling.md`). A test of ray tracing on CUDA also takes the features through the helper of SLO-56, so it skips under ARCH-38 as well on a device without them. The override of `.config/nextest.toml` that keeps the output of every `gpu` test of `slango` keeps the line of a skip.

Example 6 stays on Vulkan and D3D12, because it has no mode `query` on CUDA (Section 6.5). The examples package has the feature `optix`, off by default, which implies its feature `rhi` and turns on `slango/optix`. Only the `gpu` tests of the typed bindings use it, through the helper `optix_device` of that package (Section 10 of `docs/design/slango-macros.md`).

Unit tests cover the reading of usage of SLO-61 on a snapshot of each target, the width of a `bool` of SLO-62 in the walk, for scalars, vectors, arrays, and matrices, in the check of its size, in the marshalling, and in the encoding, the refusals of SLO-60 in `rhi_backend/device/tests.rs`, and the mapping of an `InvalidArgument` of slang-rhi from the creation of a device in `rhi_backend/error/tests/ffi.rs`. The `insta` snapshots `targets_ptx` and `targets_host_callable` of `layout::tests::ffi::targets` hold the walk of the test shader of every kind of parameter on PTX and on host-callable without the metadata, which show the layouts of Section 3.13.

The unit tests of SLO-140 in `layout/tests/ffi/stored.rs` run the search on both targets, also for arrays without a length in memory, for types with a hidden or a wrong size in a parameter, for values that move on CUDA, and for values behind a pointer that move on CUDA or the CPU, with a handle to each kind of resource among them. `gpu/buffer_resources.rs` holds the `gpu` tests that both device types call. They check the refusal of kernels, of functions, and of types that a link gives, that a module loads when Slang cannot generate the code of its refused kernel, and that a kernel with resources in constant buffers and parameter blocks runs.

### 13.11. Tests of Functions, Tensors, and Gradients

SLO-77. Every `gpu` test of functions, broadcasting, and gradients MUST compare its results with values computed by hand or on the host, so that a wrong derivative fails a test instead of passing unseen. The cases of the shared set below MUST live in helpers that each backend and device type calls with its device, so that one set of cases shows that the backends agree.

The modules `gpu/function.rs` and, for gradients, `gpu/gradient.rs` run every case on the device of the build, and `gpu/cpu.rs` and `gpu/cuda.rs` call the helpers of the shared set.

These cases are in the shared set:

- The lookup of free functions and of static methods, with each refusal of a name of SLO-67.
- Scalars, vectors, matrices, and arrays as values and as tensors, in a module whose name holds a space.
- `out` and `inout` parameters, results by `evaluate` and by `result`, a `run` that discards the return value, a second run of one call, a function that returns `void`, and refused calls, which write nothing.
- Global parameters in a `cbuffer` and in buffers that the function writes, and the refusal of one buffer in two places of which the call writes one (check 8 of SLO-74).
- Each row of the table of Section 9.11, two tensors that `map` places in different dimensions of the call, and broadcasting in a call of rank 3.
- A call of 64 * 65535 + 65 elements. It needs a second row of the dispatch grid where the limit of an axis is 65535, as on the backend `wgpu` and on lavapipe. The NVIDIA adapter reports a larger limit on Vulkan, so the call takes one row there.
- Views that a call reads and writes: with an offset, with strides, stretched as an input, and with a mapping that transposes, after which the elements beside a written view are unchanged. A stretched `out` tensor, a stretched `inout` tensor, and a result of another shape are refused.
- `write` and `fill` through a contiguous view and through a permuted one, and `fill` through a stretched one and over several blocks, after which the elements outside the view are unchanged. Each also runs between two calls, of which the earlier reads the old elements and the later the new ones.
- The shared cases of gradients below.

These cases run on the device of the build only:

- A function whose name a function of the core module and one of an imported module share, one of an included file, one in a namespace, a static method, and a function that reads a global buffer.
- A global texture and sampler, with the error for a sampler that the call does not set.
- A function that is not `public`, which fails with `Compile` at each call, a global parameter that no call can give, and one that is an acceleration structure (Section 9.12).
- A later setter that replaces an earlier one, `map` included, the shapes and buffers that a tensor refuses, and a function that outlives its module.
- An `evaluate` whose result no tensor can hold, and one that also has a wrong argument, whose error comes first.
- On the backend `wgpu`, a construct that naga rejects, a call over each limit of the device on storage buffers, and a `write` and a `fill` on a lost device.
- On the backend `wgpu`, a first lookup that fails on a changed import and a next one that reads the import again and succeeds, and on the backend `rhi`, a lookup that reads no file again (SLO-66).

The shared cases of gradients are these:

- Gradients of a scalar, a vector, a matrix, and an array function, of a function with a loop under `[MaxIters]`, with `no_diff`, `out`, and `inout`, and with an integer `out` that is left out of the derivative, and of two `backward` calls that accumulate. An `out` argument is also left unset and given without a gradient, and an `inout` argument is given without one.
- A derivative that reads a global buffer and a field of a global `cbuffer`.
- The contended sum: the gradient of a rank-0 scalar, of a vector, and of an array over a call of many thread groups, on both sides of the bound of SLO-76.
- A loop of gradient descent of `fill`, `backward`, and an update in place, which reaches the parameters that the host computes.

These cases of gradients run on the device of the build only:

- The sum along each stretched dimension of a call of rank 2, with a stretched cotangent, and a view that collects its gradient in the same view of the gradient tensor.
- A gradient whose layout differs from that of its tensor, and the gradients of a `reshape` view and of a `broadcast_to` view.
- A comparison of gradients with central finite differences.
- The refusals of `attach_gradient`, a `reshape` whose gradient has gaps, and a gradient that no write to its tensor changes.
- The refusals of `backward`, `cotangent`, and `result`, and a function with only a forward derivative, which fails with `Compile`.
- A first `backward`, which reads the imported files again on the backend `wgpu` and reads no file on the backend `rhi` (SLO-66), and a second derivative with a kernel of its own, which succeeds on both after the import is removed.

A test of the gradient of a stretched input uses values whose sum in `f32` is exact in every order, because the order of the additions is not defined.

Pure unit tests cover the call shape and every refusal of Sections 7.10, 9.11, and 9.12, with a product and an offset that overflow, the views, the spans, the contiguous runs, and the pieces of Section 8.5, and the grid of Section 9.12. They also cover the bindings and the refusals of a derivative call and the choice of the gradients that take the merge. For the key of Section 7.11, they compare keys that differ in one part, such as the call dimensions of one tensor, the rank of the call, or the state of one output.

The `ffi` tests of the module `function` read signatures through Slang. They cover each direction and type of a parameter, the refused types, a forward declaration, and the members of interfaces, nested structures, and extensions.

Two `gpu` tests of the module `function` count the kernels that the cache holds after calls with equal and with different signatures, among them calls of other sizes, of views, of another rank, and with results of two ranks. They sit in the crate, because the cache is private, and run on the device of the build only.

A unit test of the backend `wgpu` checks that the kept paths of a module are absolute.

`insta` snapshots hold the output of the generator for primal kernels with plain values of every kind of type, with tensors of every kind of type, and with mapped leading dimensions in a call of rank 3. Others hold a derivative kernel in each of the three forms of SLO-76, and one whose first gradient exceeds the bound and whose second takes the merge. A unit test generates kernels for scalars, for vectors of each length, for matrices of each shape, and for arrays of them, and checks that every array in the constant buffer has elements of 16 bytes (SLO-69).

The `ffi` tests of the module `function::generate` compile the generated text, one test for each target: SPIR-V, SPIR-V through the GLSL route, PTX, host-callable code, and DXIL. The function has a parameter of every kind of type, its module has a name with a space, and the calls have the ranks 0 and 3. Each test compiles primal kernels and derivatives, and the derivatives take each form of SLO-76 that the target has.

The tests for PTX, host-callable code, and DXIL print a line and return when Slang finds no downstream compiler for the target. In a build with `vendored`, the test for host-callable code does not skip, because that build needs a C++ compiler anyway.

No test covers NKB-1 to NKB-9, KB-9, KB-18 to KB-20, or a loop that passes its `[MaxIters]` bound. The last is behaviour of Slang, and the others are defects of other projects (Hard Rule 14 of `AGENTS.md`).

The integration tests of `compute-kernel` run on every backend that Sections 13.3 and 13.7 name for it.

### 13.12. Example 9, Function Fitting

SLO-88. The examples package MUST hold example 9 as the binary `fit-function`, which fits a small network to sin(3x) with `Adam` and fails when the loss does not fall far enough. It MUST offer the mode `plain`, which runs on both backends, and the mode `cooperative`, which multiplies with cooperative vectors where the device offers their training. Its `gpu` tests MUST run both modes and check the loss.

The program takes one option besides `--help`, `--mode`, which is `plain` by default. For a wrong argument, it prints an error and exits with a failure. In the mode `cooperative` on a device without the training of cooperative vectors, the program fails with the error of `CooperativeVectorMatrix::zeroed`, because it creates both matrices before it loads the shader.

The binary is `examples/src/bin/fit-function/main.rs`. It embeds its shader with `include_str!`, builds with either backend feature, runs on the default device, and needs no window. Its module `checks.rs` reads the arguments and checks the last losses, so tests without a device cover both.

The network has the sizes 1, 16, 16, and 1 with `tanh` after each hidden layer, which makes 321 parameters. The batch is the 256 points `x = i / 128 - 1`, the rate of Adam is 0.01, and the run takes 500 steps.

Each initial weight and bias is uniform within `1 / sqrt(inputs)` of 0, where `inputs` is the count of inputs of its layer. With this start, every tested seed ended below the bound, and with each tested variant of the Glorot initialization some did not (Section 3.15). The numbers come from a generator of the program with the seed 1, so two runs start alike.

The program prints the mean loss of the first step and of every 100th step, and then the lowest of the mean losses of the last 10 steps. It exits with a failure when that lowest loss is above 0.001 or when one of the ten is not a number. The lowest of ten hides a spike of Adam in the last step.

The last digits of the losses vary from run to run, because the order of the additions to a gradient does (Section 3.15). The program reads the losses back only in the steps that it prints or checks.

A layer is a function of plain Slang with a derivative written by hand. It reads its weights from a global buffer and adds its gradients to another, which a function under `bwd_diff` can do without any support of `slango` beyond the setter of SLO-82. In the probes, this form loaded about 3 to 24 times faster than a derivative that Slang generates for a structure of all parameters, on a machine that carried other work, so the ratio is rough. naga accepts this form on Vulkan (Section 3.15), and the loop of `accumulate` below carries no result of an atomic operation into its next round, because of NKB-4 (Section 9.15). `slango` therefore has no library of layers.

The function `linear` below adds into the array element `y.v[i]`, because a scalar sum that its inner loop carries beside the counter gives wrong values on the backend `wgpu` on D3D12 and on Metal (NKB-6).

The shader `examples/shaders/fit-function.slang` holds the mode `plain`:

```slang
static const int H = 16;

struct Vec<int N> : IDifferentiable { float v[N]; }
struct Batch { uint count; };

ConstantBuffer<Batch> batch;
StructuredBuffer<float> parameters;
RWStructuredBuffer<uint> gradients;
StructuredBuffer<float> inputs;
StructuredBuffer<float> targets;
RWStructuredBuffer<float> losses;

void accumulate(int i, float value)
{
    __target_switch
    {
    case cpp:
        gradients[i] = asuint(asfloat(gradients[i]) + value);
        return;
    default:
        for (;;)
        {
            uint old, seen;
            InterlockedAdd(gradients[i], 0, old);
            InterlockedCompareExchange(gradients[i], old, asuint(asfloat(old) + value), seen);
            if (seen == old) break;
        }
    }
}

[BackwardDerivative(linear_backward<N, M>)]
Vec<M> linear<int N, int M>(Vec<N> x, int offset)
{
    Vec<M> y;
    for (int i = 0; i < M; ++i)
    {
        y.v[i] = parameters[offset + M * N + i];
        for (int j = 0; j < N; ++j) y.v[i] += parameters[offset + i * N + j] * x.v[j];
    }
    return y;
}

void linear_backward<int N, int M>(inout DifferentialPair<Vec<N>> x, int offset, Vec<M>.Differential d)
{
    Vec<N>.Differential dx;
    for (int j = 0; j < N; ++j) dx.v[j] = 0;
    for (int i = 0; i < M; ++i)
    {
        accumulate(offset + M * N + i, d.v[i]);
        for (int j = 0; j < N; ++j)
        {
            accumulate(offset + i * N + j, d.v[i] * x.p.v[j]);
            dx.v[j] += d.v[i] * parameters[offset + i * N + j];
        }
    }
    x = diffPair(x.p, dx);
}
```

The rest of the shader holds the activation with a derivative of the same form, the differentiable `loss` of one point, and the kernel. The kernel writes the loss of each point and calls `bwd_diff(loss)` with the cotangent `1 / batch.count`, so the gradients are those of the mean:

```slang
[Differentiable]
float loss(Vec<1> x, no_diff float target)
{
    let a = activate<H>(linear<1, H>(x, 0));
    let b = activate<H>(linear<H, H>(a, 2 * H));
    let y = linear<H, 1>(b, 2 * H + H * H + H);
    float e = y.v[0] - target;
    return e * e;
}

[shader("compute")]
[numthreads(32, 1, 1)]
void gradient(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= batch.count) return;
    Vec<1> x;
    x.v[0] = inputs[id.x];
    losses[id.x] = loss(x, targets[id.x]);
    var pair = diffPair(x);
    bwd_diff(loss)(pair, targets[id.x], 1.0 / float(batch.count));
}
```

The program runs the loop of Section 5.8. The constant buffer, and not a global `uniform`, holds the size of the batch, because a module that has both fails or gives wrong results on D3D12 (RKB-2 of `docs/design/slang-rhi.md`).

The mode `cooperative` has a shader of its own, `examples/shaders/fit-function-cooperative.slang`, because Slang may refuse a module with cooperative vectors on a device without them (Section 6.9). It has the same network, whose middle layer takes its weights from a `CooperativeVectorMatrix` of 16 by 16:

- `Adam` gets two tensors, the middle weights with the shape `[16, 16]`, and the 65 parameters of the other weights and of every bias.
- The middle layer converts its input to `CoopVec<half, 16>`, calls `coopVecMatMul`, converts the result to `float`, and adds the bias from `parameters`.
- Its derivative calls `coopVecOuterProductAccumulate` into the gradient matrix, adds the gradient of the bias with `accumulate`, and multiplies by the transposed matrix for the gradient of the input.
- Each step follows the order of Section 8.6.

These declarations, `accumulate`, the middle layer, and the loss differ from the mode `plain`:

```slang
static const CoopVecComponentType HALF = CoopVecComponentType.Float16;
static const CoopVecMatrixLayout TRAINING = CoopVecMatrixLayout.TrainingOptimal;

struct Batch { uint count; float scale; };

ByteAddressBuffer weights;
RWByteAddressBuffer weight_gradients;

void accumulate(int i, float scaled)
{
    float value = scaled / batch.scale;
    for (;;)
    {
        uint old, seen;
        InterlockedAdd(gradients[i], 0, old);
        InterlockedCompareExchange(gradients[i], old, asuint(asfloat(old) + value), seen);
        if (seen == old) break;
    }
}

CoopVec<half, H> pack(float v[H])
{
    var packed = CoopVec<half, H>();
    for (int i = 0; i < H; ++i) packed[i] = half(v[i]);
    return packed;
}

[BackwardDerivative(middle_backward)]
Vec<H> middle(Vec<H> x, int bias)
{
    let product = coopVecMatMul<half, H, H>(pack(x.v), HALF, weights, 0, HALF, TRAINING, false, 0);
    Vec<H> y;
    for (int i = 0; i < H; ++i) y.v[i] = float(product[i]) + parameters[bias + i];
    return y;
}

void middle_backward(inout DifferentialPair<Vec<H>> x, int bias, Vec<H>.Differential d)
{
    let gradient = pack(d.v);
    coopVecOuterProductAccumulate(gradient, pack(x.p.v), weight_gradients, 0, 0, TRAINING, HALF);
    for (int i = 0; i < H; ++i) accumulate(bias + i, d.v[i]);
    let product = coopVecMatMul<half, H, H>(gradient, HALF, weights, 0, HALF, TRAINING, true, 0);
    Vec<H>.Differential dx;
    for (int j = 0; j < H; ++j) dx.v[j] = float(product[j]);
    x = diffPair(x.p, dx);
}

// parameters: W1 b1 b2 W3 b3
[Differentiable]
float loss(Vec<1> x, no_diff float target)
{
    let a = activate<H>(linear<1, H>(x, 0));
    let b = activate<H>(middle(a, 2 * H));
    let y = linear<H, 1>(b, 3 * H);
    float e = y.v[0] - target;
    return e * e;
}
```

`batch.scale` is a loss scale. The kernel passes the cotangent `batch.scale / float(batch.count)`, and `accumulate` divides each value that it adds by `batch.scale`. The matrix `weight_gradients` keeps the scaled gradients.

This shader runs only on the backend `rhi` on Vulkan. Its `accumulate` therefore has no `case cpp`, and its `linear` sums in a scalar, which NKB-6 affects on the backend `wgpu` only.

The program sets the scale to 1, because the flow needs no other (Section 3.15), so it divides nothing after `store`.

One cooperative layer shows the whole flow, and the first and the last layer are vectors, for which a matrix product gains nothing.

The test binary of the examples compiles `checks.rs` and tests the reading of the mode and the check of the losses at the bound, above it, and with a loss that is not a number. The `ffi` tests check the usage text and the refusal of a wrong mode and of an unknown argument.

The module `gpu/fit_function.rs` runs the built program in both modes. The test of each mode checks that the program succeeds and prints every loss, that the first loss is above 0.1, and that the lowest of the last ten is at most 0.001. The test of the mode `cooperative` compiles with the feature `rhi` only and takes its device through the helper of SLO-89.

A third test runs the mode `cooperative` on both backends on a device without the training, and checks that the program fails with the message that it cannot create a cooperative matrix. On a device that offers the training, it prints a line and returns.

### 13.13. Tests of Training and of `slang.neural`

SLO-89. Every `gpu` test of cooperative vectors of `slango` and of the examples MUST take its device through one helper of its test binary, which skips the test under ARCH-40 of the architecture design when `Device::cooperative_vector_support` lacks the part that the test needs, and fails it instead when `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is `1`. The helper MUST fail the test when it finds no adapter or the device does not open. The tests of the refusals of Section 6.9 MUST NOT skip.

The line of a skip is "slango cooperative vector test skipped: {test} needs {part}, which {adapter} lacks". No adapter of CI offers the feature, so these tests run in the development container only, on the NVIDIA RTX 4070 (TOOL-62 of `docs/design/tooling.md`).

The tests of Adam and of `Call::gradient` sit in the module `gpu/adam.rs`. These cases are helpers that each backend and device type calls with its device, as those of SLO-77 are, so they also run on the CPU and CUDA devices:

- Four steps on three parameters, compared with the same rule computed on the host, with a change of the rate before the third, and the gradients read as 0 after each step. One parameter is a contiguous view with an offset, after which the elements outside the view and their gradients are unchanged.
- `Call::gradient` with a kernel that accumulates by hand from every thread of its groups, through a global parameter and one of the entry point, and a step that reads the sums.
- A loop of `backward` and `step` on a function of Section 7.10, which reaches a known minimum.

These cases run on the device of the build only:

- The first two steps, compared with values computed by hand, which differ without the correction of the bias.
- A parameter of 64 * 65535 + 65 elements, which needs a second row of the dispatch grid on the devices that Section 13.11 names for a call of that size.
- Each refusal of checks 2 to 4 of Section 9.14, one of check 1, and a refused `set_rate`, which leaves the rate unchanged. The unit tests of the grid cover the bounds of check 5 on elements and thread groups.
- On the backend `wgpu`, a step on a destroyed device, which fails with `Backend`, names the tensor, and is not counted.
- Each refusal of Section 9.15 for `Call::gradient`, and a gradient that is the first part of a longer buffer, which gets the sums while the rest of the buffer stays 0.

The tests of cooperative vectors sit in the module `gpu/cooperative.rs`. These cases take their device through the helper of SLO-89, `cooperative_device` of `common.rs`:

- `load` and `store` in each layout that the device offers, whose round trip gives the values rounded to `half`, with a view that starts at the element 16, and `clear`.
- A product and a transposed product in each of these layouts, and an accumulation from 48 threads in two dispatches after a `clear`, compared with values computed on the host.
- Each refusal of a dispatch and of `load` and `store` in Section 8.6, with a matrix in place of a buffer among them.
- A function that uses a cooperative matrix, whose call fails with `InvalidArgument` (Section 9.15).

These cases run on every device and on both backends:

- A matrix of a wrong size, which gives `InvalidArgument`, and one in a layout that the device does not offer, which gives `Unsupported`.
- A module with a kernel whose combination no tested device lists, with a matrix of `float` from a `StructuredBuffer`, a kernel that holds a `CoopVec` without a product, and a plain kernel. `Module::kernel` reports the first with `Unsupported`, and SLO-83 keeps its pipeline from being created, so the process survives. It reports the second with `Unsupported` on a device without cooperative vectors and on the backend `wgpu`, and the plain kernel runs. On D3D12, the load of this module fails with `Compile`.
- A vertex and a fragment entry point with a `CoopVec` without a product, each of which makes `RenderPipeline::new` fail with `UnsupportedParameter`, while D3D12 creates the pipeline.
- A vertex and a fragment entry point with a product, each of which makes `RenderPipeline::new` fail with `UnsupportedParameter`, while on D3D12 the load of the module fails with `Compile`.
- A module with a global `ByteAddressBuffer`, in which only the kernel and the function that read it are refused.
- A function with a `CoopVec` without a product, which runs on D3D12 and on a device with cooperative vectors, and gives `Unsupported` elsewhere.
- A function with a product that no tested device lists, whose module loads and whose call fails with `Compile` on D3D12 and with `Unsupported` elsewhere.

On the CPU and CUDA devices, `gpu/cpu.rs` and `gpu/cuda.rs` each check that a global `ByteAddressBuffer` refuses every kernel and function of its module, and that a function with a `CoopVec` without a product runs.

The `ffi` tests in `src/layout/tests/ffi/targets.rs` check the outcomes of DXIL on every platform and without DXC: Slang refuses a product in an entry point of each stage, also through an imported module, and compiles a function with a product on its own. On Linux with the backend `wgpu`, another test walks entry points with a `CoopVec` without a product as plain code. A third test, on every platform, checks the rejection of a ray tracing entry point with cooperative vectors.

No test runs a device that offers inference without training, or a draw on D3D12 with a vertex entry point that holds a cooperative vector.

The tests of pointer parameters read and write through an address on Vulkan, on CUDA, and on the CPU, with a dispatch before and a dispatch and a read after that see the data in order. On D3D12 and on the backend `wgpu`, they check that `Module::kernel` returns `Unsupported`.

The tests on Vulkan, CUDA, and the CPU also set the plain values and the pointers of one structure, in a constant buffer of the entry point and as a plain parameter beside it.

On Vulkan, they also check that a dispatch refuses a buffer that gives its address and is also bound, that it refuses a buffer of 28 bytes for a pointer to a structure of 32 bytes and takes one of 32, and that a call of a function that reads a global pointer fails with `InvalidArgument`. On the backend `wgpu`, that call fails with `Unsupported`.

On Vulkan and on the backend `wgpu`, a render pipeline that uses a pointer fails with `UnsupportedParameter`, while an entry point or a function that uses none runs in a module that declares or imports one.

On D3D12, they also check these cases, each with a global pointer that no entry point uses, in a module that loads:

- A kernel, for which `Module::kernel` returns `Unsupported`.
- A vertex and a fragment entry point, whose render pipeline fails with `UnsupportedParameter`.
- A ray tracing entry point, whose ray tracing pipeline fails with `UnsupportedParameter`.
- A function, which `Module::function` finds and whose call fails with `Unsupported`, also when the call leaves an argument unset.
- A kernel and a function of a module that declares no pointer and imports a module with a global pointer, for which `Module::kernel` and the call of the function return `Unsupported`.

The tests of the feature `neural` load a module that imports `slang.neural`, run a network of two layers, and compare its gradients with central differences on Vulkan and CUDA. On the CPU they run the forward pass only, because its backward pass meets KB-11 of `docs/design/slang-compiler.md`, for which no test is written (Hard Rule 14 of `AGENTS.md`). On Vulkan and CUDA, they also train the network with `Adam`, with the buffers of the weights and of their gradient bound through `Call::address`, and check that the loss falls. On Vulkan, they also run `Adam` alone on a device with the option, and check that a shader on a device without it does not find the module.

A unit test checks that the option is refused on D3D12, and another that only a load of the program's own module gets `slang.neural`. The walk of pointers, with the size of the pointee and the first declared pointer, has `ffi` tests in `src/layout/tests/ffi/targets.rs`. The `ffi` tests in `src/layout/tests/ffi.rs` check the refusal of a `Tuple` parameter and of a `Tuple` field in a constant buffer. The checks of an address and the writing of a structure with a pointer value by value have unit tests in `call` and `rhi_backend::kernel`.

Pure unit tests cover the join of SLO-85 on texts, with both forms of an `__include` line, every form of line that it drops, and each failure, such as an `#ifdef UNIT_TEST` without its `#endif`. They run `embed` against a fake `Host` without the feature, with it, without the variable of `slang-src`, and with a file that cannot be read or written. Other unit tests cover the mapping of combinations of SLO-83, the options of Adam with a subnormal `epsilon`, the overlap of ranges, the corrections of the moments, the bound of a storage buffer for each buffer of a step, and the thread group size of the kernel of Adam against that of the grid. Those of `call` cover the binding of a gradient, its refusal for a read-only buffer of `uint` and for read-write buffers of `float` and of `uint2`, and SLO-44 for it.

### 13.14. Tests of Textures for M20

SLO-99. The `gpu` tests of M20 MUST compare the contents of textures exactly with known values, on both backends where the feature exists on both, because a tolerance could hide a wrong format or a wrong level. Only a test that reads through a sampler with several mip levels, or that reads levels which `generate_mip_levels` computed, MAY allow a tolerance, because a device filters with a limited precision. A test that needs a format or a use that the device lacks MUST skip with a printed line that names the format and the adapter.

These cases run on the backend `rhi`, and those without a read-write texture also on the backend `wgpu`:

- A kernel writes `Rgba32Float`, `Rgba16Float`, and `R32Uint` textures with values that each format represents exactly, and `read_level` returns them.
- A kernel reads and writes a texture through a parameter without a declared format, for elements of one and four components.
- A kernel writes an `RWTexture3D`, and a kernel writes a texture that the next dispatch samples.
- A kernel reads mip level 0 through `Texture::level` while it writes mip level 1.
- `SampleLevel` returns the known contents of each mip level, and `with_level_range` clamps the level.
- The levels that `generate_mip_levels` computes match those of a linear filter on the CPU (Section 8.1.3), for a 2D texture, a 2D array, and a 3D texture, each with even and with odd extents.
- A comparison sampler reads a depth texture that a draw cleared, in a kernel that also filters a colour texture.
- A draw fills one mip level of a texture and leaves the others unchanged.
- A 3D texture at its texel centres, each face of a cube by its direction, and each layer of a 2D array return the known values.
- A new texture of each shape holds zeros in every level, and `write_level` changes one level of one layer only.

Other tests assert the kind and the text of each refusal of SLO-90 to SLO-98. On the backend `wgpu`, a test checks that a module with a read-write texture loads and that `Module::kernel` returns `Unsupported` for its kernel.

On a CUDA device, tests read each mip level of a 2D texture through the texture and through `Texture::level`, and read 2D textures of integers. They also assert the refusals of SLO-92 and SLO-93 there. A test MUST check that `Texture::level` accepts a cube array and that a kernel reads each level through the handle, because the refusal of SLO-92 covers the shape `Cube` only. The tests of `slang-rhi` cover the reads of the other shapes (Section 11.10.9 of `docs/design/slang-rhi.md`).

The `ffi` tests of the walk take a snapshot of each parameter of SLO-94, on SPIR-V and on DXIL. Pure unit tests cover the lengths of the levels, the match of `TextureElement` and format, the encoding of the new records, and the check of SLO-96, which ignores an unused parameter and accepts two read-write parameters with one mip level. They also cover a sampler that can sample no texture of the call, which SLO-95 refuses, and the mixed calls and the call without a texture, which it accepts. A `gpu` test runs a mixed call. On the backend `rhi`, a test checks that `Sampler::new` returns `Unsupported` for an anisotropy above 1.

### 13.15. Tests of Commands

The automated `gpu` tests on the backend `rhi` check computed values and errors. In `test-rhi` and in CI, they run without a validation layer, which `slango` cannot turn on (Section 6.2). The recipe `test-rhi-validation` runs every `gpu` test of `slango` on Vulkan under the Khronos validation layer, with the limits that Section 3.1 of `docs/design/tooling.md` states. On lavapipe, the layer gave no message in 4 runs of 383 tests. The 383 include tests that skip themselves there, such as those of cooperative vectors, but none of the tests of M23.

These tests are the exit criteria of M22:

- A kernel writes `DispatchArguments`, the next one runs with them, and an atomic counter equals the expected number of threads. The test runs in one batch and again as separate submissions. The same runs for a draw, checked by pixels.
- Two batches are in flight, each with a `Readback`. The test reads them in the reverse order and finds the right values in both, and a third batch reads what the second wrote.
- After one dispatch without a timer, a timed costly dispatch takes longer than the shortest of five timed cheap ones. Section 11.12.7 of `docs/design/slang-rhi.md` states why the comparison holds on a busy machine. The test claims nothing more about the times.

These cases have `gpu` tests as well:

- The refusals of SLO-122, SLO-123, SLO-126, and SLO-127. After a refused command or label, the batch still records and runs a correct call. The test `a_draw_that_uses_its_own_arguments_is_refused` covers an argument buffer that is also a vertex buffer. Only unit tests cover one that is also the index buffer, because the check of the element size refuses a buffer of indices first.
- A kernel that writes the arguments through an address, a read-back of them, and the dispatch that runs with them, in one batch.
- A dropped batch, whose commands do not run and whose `Readback` and `GpuTimer` return `None`.
- A batch after a failure of `slang-rhi`, whose `submit` fails with `Backend`.
- Buffers that are dropped right after `submit`, and between the recording and `submit`, one of them bound by its address.
- A chain of kernels in one batch that each write the buffer that the one before wrote.
- Nested debug groups whose closure returns a value, fails, panics, or leaves another batch in place, which fails with `InvalidArgument`. Every batch can still be submitted and computes the right values.
- The read-back of a buffer without elements, which gives an empty vector although the batch is never submitted.

These cases concern textures. Each runs with direct and with indirect commands, apart from the trace, which has no indirect form:

- A kernel writes a texture twice in one batch, and the call or the draw after each write samples the texels of that write.
- A draw into one mip level fills it and leaves the other levels unchanged.
- The program drops its handles of the textures before `submit`, and the commands still compute the right values.
- A call or a draw that `slango` refuses with `InvalidArgument` (SLO-95, SLO-96), or a draw into a target of another shape or with several levels, leaves the batch usable. So does a trace with a texture of another shape.
- A texture of another format than its parameter takes, and a draw that samples its own target, are refused by `slang-rhi`. The first gives `InvalidArgument` and the second `Backend`, and every later call on the batch fails with `Backend` (SLO-122).

The tests of the CUDA and CPU devices cover their columns in the table of SLO-129. On the backend `wgpu`, a test checks that `Device::batch` returns `Unsupported`.

Unit tests cover the conversion of ticks to a `Duration` with its three failures, the check of the argument buffer against each other use, the check of its element type with a built-in type, a generated struct, a wrong size, and a `float`, and the strides of the three argument types (SLO-10).

### 13.16. Tests of Linking

The `gpu` tests of linking run on the device of the build and compare the values that a dispatch, a trace, or a draw writes. They cover these cases on both backends, apart from the ray tracing pipelines, which need the backend `rhi`, and the cases that name a backend:

- A link-time type and a link-time constant, each with its default and with the export of a user module, and a user module that changes the layout of a parameter.
- A type of a user module that `createDynamicObject` selects by the identifier of its conformance.
- Two specializations of one generic entry point under two names, in one module and, as hit shaders, in one ray tracing pipeline.
- A global `type_param`, and a selection of entry points.
- A second equal link, which returns the same kernels, and an earlier linked module that still runs after a later load that failed.
- `Device::load_module` on a module with a generic entry point, whose other kernels run.
- A kernel that reads a texture of its own module, and a fragment shader and a closest hit shader that each read a texture of another module.
- A kernel that writes a texture whose `[format(...)]` another module declares. On the backend `rhi`, it accepts a texture of that format and refuses one of another. On the backend `wgpu`, `Module::kernel` returns `Unsupported` for it, and another kernel of the link runs.
- On the backend `rhi`, kernels of two links in one batch, with direct and indirect dispatches.

Each refusal of Sections 7.14 to 7.16 has a test of its kind and text. A test of a faulty user module checks that the error names the module and holds the diagnostics of Slang. No test covers KB-21 to KB-31 of `docs/design/slang-compiler.md` (Hard Rule 14 of `AGENTS.md`).

### 13.17. Tests of Bindless Resources

SLO-119. Every `gpu` test of bindless resources of `slango` and of the examples MUST take its device through one helper of its test binary. The helper MUST skip the test under ARCH-62 of the architecture design when `Device::supports_bindless` is false, and MUST fail it instead when `SLANG_RUST_REQUIRE_BINDLESS` is `1`, so that a lost feature does not pass unseen. It MUST fail the test when it finds no adapter or the device does not open. The tests of the refusals of Section 6.11 MUST NOT skip, except the test of the refusal of a render pipeline on the backend `rhi`.

On the backend `rhi`, the refusals of a table and of a kernel are therefore tested on the CPU device type, which never offers the feature (Section 13.10). The refusal of a render pipeline needs a device that draws and lacks the feature, so its test runs only where the default device is one, and prints a line elsewhere.

The line of a skip under SLO-119 is "slango bindless test skipped: {test} needs bindless resources, which {adapter} lacks". A test that reads a handle from a buffer follows the rule on the index in Section 11.11.8 of `docs/design/slang-rhi.md`.

The `gpu` tests sit in the module `gpu/bindless.rs` and its submodules, and cover these cases through the API of `slango`:

- These cases of Section 11.11.8 of `docs/design/slang-rhi.md`: the textures chosen for each pixel, the buffers of different lengths in a compute shader and in a closest-hit shader, the texture that is drawn and then read, the dropped resources, the ray traced through a handle, the handle at an offset that is not a multiple of 8, and the exhausted limits.
- A plain `uint2` and a user's own structure with the name `DescriptorHandle`, which are not handles. The structure has a field of plain numbers, no field, or an inherited handle. With an inherited handle, it takes no handle of its type argument.
- A table with a whole texture and each of its mip levels, in which each handle reads its own level and a level added again gives the same handle.
- A depth texture that a shader reads through a handle.
- The refusal of a handle of a texture of another shape than the parameter declares.
- A draw into a mip level and a kernel that writes one, each beside a level that is an entry, and the refusal of each when its level is part of an entry.
- These cases of the same section, once a table takes read-write textures (Section 8.9): the write of one mip level, a read and a write of levels in one dispatch, the conflict on one, and the view dropped after the submission.
- An indirect dispatch and both indirect draws with their arguments in a read-only entry, as single commands and in a batch. The refusal of a read-write entry leaves the batch usable.
- A kernel, a draw, and an indexed draw of a batch that read through a handle what an earlier kernel of the batch wrote. For the kernel, the tables are dropped before `submit`.
- A recorded trace through a handle of an acceleration structure.
- A table that stays attached for the later commands of a batch, whose conflict makes the batch unusable (SLO-122). Two more tests cover a later command without handles: `a_command_without_handles_refuses_to_write_an_entry_of_an_earlier_table` in `gpu/bindless/commands.rs` for a buffer, and `a_command_refuses_a_written_mip_level_that_is_an_entry_of_an_earlier_table` in `gpu/bindless/textures.rs` for a mip level.
- Arrays of handles that the code uses, of a fixed and of a link-time length, for code that uses the heap and for code that takes only the bits of a handle (SLO-117). `gpu/bindless/arrays.rs` checks each refusal in `no_dispatch_runs_with_an_array_of_handles_that_the_kernel_uses`, `no_draw_runs_with_an_array_of_handles_that_the_shader_uses`, and `no_trace_runs_with_an_array_of_handles_that_the_shader_uses`, for direct and recorded commands, and for the indirect forms of the first two. A refused command leaves its batch usable.
- An unused array of handles, beside which a kernel runs, in `a_kernel_runs_beside_an_array_of_handles_that_it_does_not_use` of the same file.
- The refusal by `submit` of a buffer that after the recording got a handle of another table or of a later entry, and of a structure behind a handle that became stale after the recording (SLO-122).
- A linked kernel that reads through a handle with a function of another module.
- A handle at a path that an unused global handle also has, in a kernel, a linked kernel, and a draw, and the refusal when the types differ or the argument is no handle (SLO-117).
- A kernel and a function that ignore a global handle, which run without a table, and a function that uses one, which is refused.
- A handle as an element of a buffer, as a field of a structure in a buffer, and as a parameter through `handle`.
- A buffer with handles of a dropped table, of a table that the call lacks, and from `Buffer::zeroed`, each refused with `InvalidArgument`, also when the shader reaches the buffer only through a handle.
- A buffer of handles that an earlier call bound to a read-write parameter, which is refused until `Buffer::write` writes the handles again.
- A module whose kernel reads a handle from a `Tuple` or an `Optional` in a structured buffer, which does not load, and a kernel that uses a handle beside a `Tuple` and an `Optional` of numbers, which reads the right values.
- A kernel that uses a handle and declares a read-write structured buffer of handles, or whose module declares a buffer that can hide a handle and that the kernel does not use. Each call is refused with the parameter in the message, and a kernel of the second module that uses no handle runs.
- A write of a handle that `Buffer::read` returned, which is refused.
- A `Buffer::write` that replaces the handles by those of a second table, after which a call with only the second table reads the new ones, also when the first table was dropped.
- A `Buffer<[u32; 4]>` for a structure of two handles, and a handle of another type, each refused.
- Once a handle records the shape of its texture (Section 8.9), a handle of a cube in a buffer of `DescriptorHandle<Texture2D>`, which is refused, also in a nested buffer that the shader reaches only through a handle in another buffer.
- Each refusal of SLO-116 to SLO-118.

On Windows, these tests take a D3D12 device on WARP. They leave out these cases there and print a line for each:

- The array of handles whose shader takes only the bits of a handle with `bit_cast` (KB-64 of `docs/design/slang-compiler.md`).
- The kernels whose structure leads to itself through a handle (KB-65 of that design).
- The call of a function beside a global `uniform` handle (RKB-2 of `docs/design/slang-rhi.md`).
- The buffers of different lengths in a closest-hit shader, only on an old WARP (ARCH-83 of the architecture design). Another test checks which versions count as old.

On the backend `wgpu`, a test checks that `ResourceTable::new` returns `Unsupported`, that a module with a kernel that uses a handle loads, that `Module::kernel` returns `Unsupported` for this kernel while another kernel of the module runs, and that a render pipeline that uses a handle fails with `UnsupportedParameter`. Unit tests cover the conflicts of mip levels of SLO-118 and two read-write uses of one level, which are accepted, the offsets and handles that SLO-114 takes from an element and from a structure, the check of SLO-115 on layouts built by hand, and the refusals of SLO-115 at load. The tests of these refusals cover each kind of hidden handle, one in an inherited field of a pointee, and the entry points that still load.

Tests of the walk check the list `pointees` (Sections 7.1 and 8.9): a buffer type that two handles name, which it holds once, generic structures that name themselves with larger type arguments, nested and side by side, whose list ends after 128 buffer types, and the names of types and arrays behind a chain of handles. Two more load an unused array of handles: one for a SPIR-V, a PTX, and a host-callable target, and one with a link-time length, which checks the recorded reason for the SPIR-V target and that the PTX target records none.

Unit tests compare a generated struct with 40 levels of buffers, each named by two handles, with the Slang type and with another Rust type, and a structure that leads to itself. Others check that an index that names no pointee panics (Section 5.2 of `docs/design/slango-macros.md`).

## 14. Assumptions to Confirm

Each row is a statement that this design relies on and that no test or source establishes. A section that relies on one cites its identifier. The change in the last column confirms or corrects it, states the result in Section 3 and in the section that relies on it, and removes the row.

An identifier is never reused.

| Identifier | Assumption | What depends on it | Where it is confirmed |
| --- | --- | --- | --- |
| SOA-6 | A system value other than `SV_Position`, `SV_VulkanVertexID`, and `SV_VulkanInstanceID` lacks the category `VaryingInput`. An index past the end of a vertex buffer reaches only the backend's own handling | Sections 7.4 and 16 | For another system value, the change that first uses it. For an index past the end, deferred with no change assigned |
| SOA-13 | On a D3D12 device, the compile to SPIR-V of Section 7.6, in a session with the scalar layout, row-major matrices, and the macro `__D3D12__` but without the capability options of the device session, reports the same used vertex attributes as the code that the device runs. A shader that chooses its attributes for each target through a target switch or a capability could get another answer, and an attribute that it reports unused but the device code reads would read zeros | Section 7.6 | Deferred with no change assigned. A shader with such a switch, if one appears, decides it |
| SOA-14 | On a device of the backend `rhi` without `RayQuery`, the load of a kernel that uses a ray query reaches the check of Section 6.6 and fails with `ErrorKind::Unsupported`, unless Slang refuses its code first for a missing capability of the device session, which gives `ErrorKind::Compile`. Which of the two a device without the feature gives is not known, because both adapters of the development container and the adapters of CI offer it | Section 6.6 | A device without `RayQuery`, if one becomes available. The documentation of the load names both kinds until then |
| SOA-16 | A box of a `Blas` with a coordinate that is not a number is valid use of Vulkan and of D3D12. A reviewer recalls that Vulkan treats a box whose `minX` is not a number as an inactive primitive, and no specification text was read for it. The check of SLO-48 therefore lets such a box pass and refuses only a `min` above its `max` | SLO-48 | A reading of the Vulkan specification and of the D3D12 ray tracing specification on inactive primitives, by the change that first needs it. A rule that such a box breaks valid use makes SLO-48 refuse it |
| SOA-24 | naga accepts, through the GLSL route, the derivative kernels that a user writes beyond the cases of Section 3.14 | Section 6.8 | Not confirmable in general. A rejected kernel gives `UnsupportedShader` with the text of naga |
| SOA-44 | On the backend `wgpu`, an entry point that uses a `SamplerComparisonState` can take its bind group layouts from a pipeline that wgpu creates without a given layout, also with immediates and with bindings in several sets. If this is wrong, the backend refuses such an entry point with `Unsupported` | SLO-98 | The `gpu` tests of the comparison sampler of SLO-99 on the backend `wgpu`. They passed on lavapipe for kernels and render pipelines with plain values, a constant buffer, a second set, and unused parameters. They have not run on another adapter |
| SOA-74 | Which of the two a device follows when a geometry has the flag `OPAQUE` and a micromap is not known, because no specification text was read for it. `slango` refuses the combination, so no program depends on the answer | SLO-133 | A `gpu` test of `slang-rhi`, which accepts the combination, on Vulkan and on OptiX, if it is cheap to write. Otherwise, the change that first allows the combination in `slango` |

SOA-7, SOA-8, SOA-9, SOA-10, SOA-11, SOA-12, SOA-17, SOA-18, SOA-19, SOA-20, SOA-21, SOA-22, SOA-23, SOA-25, SOA-26, SOA-27, SOA-28, SOA-29, SOA-30, SOA-31, SOA-32, SOA-33, and SOA-54 are retired. A probe confirmed SOA-54, that reflection shows a handle inside an element, for the declared type only (Section 11.11.1 of `docs/design/slang-rhi.md`), so SLO-115 rests on that type. Section 3.15 confirms SOA-28, SOA-29, SOA-30, SOA-31, SOA-32, and SOA-33, the last on the CPU device, the only device type on Windows that ran the module. Section 3.14 confirms SOA-20, SOA-21, SOA-22, SOA-23, SOA-25, and SOA-26. It corrects SOA-27, because the kind of a parent alone does not tell a member of an `extension` from a function of an included file, and Section 7.10 states the rule. Section 3.13 confirms SOA-17 and settles SOA-18 by the classification of each failure, and a run on CUDA refuted SOA-19 (Section 3.13). Section 3.11 confirms SOA-10 and SOA-12 for compute and for rendering, on Vulkan and on D3D12. The `gpu` tests of `slang-rhi` confirmed SOA-9, the conventions of a draw through slang-rhi on Vulkan and on D3D12, with depth clamping as their one difference (Section 3.11). The owner's decision 6 of Section 4.6 removed the loads in one device session that SOA-7 concerned, and a reflection of DXIL refuted SOA-8, which SLO-46 replaces (Section 3.11). A reading of Slang's source and a run with `slang-compiler` confirmed SOA-11, that `slang-compiler` reports the row stride of a matrix, with no change of that crate (Section 3.11).

Of the assumptions of the architecture design that name this document, Sections 3.3 to 3.5 confirm A-12, Section 3.7 confirms A-13, and Section 3.2 confirms A-11 for M3. M4 does not need A-11, because it keeps the validated path and defers other shader targets (Section 1.5).

Section 3.7 confirms A-10 in part, for the first three patterns of Section 8.3 of that design and the description of `GpuFuture`, with "replacing" read as "building an experimental replacement". A-10 stays for typed shader interfaces generated from reflection. Section 3.14 confirms A-9 from SlangPy's source, and A-24 by probes.

## 15. Open Questions

Each row is a question that this document leaves open. The owner in the third column answers it in the milestone of the last column, and the change that answers it removes the row.

The owner's decision 1 of Section 4.6 answers SOQ-4: the backend `rhi` cannot keep `Send` and `Sync` of the types that hold GPU objects, so these types have neither on either backend (SLO-17), while `from_device_and_queue` stays infallible and `Device::new` serves the backend of the build (SLO-29).

The owner's decision 6 of Section 4.8 answers SOQ-15, whose row is removed: example 6 does not refit a structure and stays a fixed scene, and the `gpu` tests of Section 13.8 cover the update, the refit, and the compaction.

The probe of the fourth code step of M14 answers SOQ-13, whose row is removed: Slang's reflection gives no size of a ray payload or of hit attributes that `slango` could check, so the stated sizes stay unchecked (Section 3 of `docs/design/slang-rhi.md`).

The owner's decision 7 of Section 4.6 answers SOQ-12, whose row is removed: the backend `rhi` supplies a stream over zeros of stride 0 for a vertex attribute that the shader declares and does not use (Section 7.7).

The owner's decision 5 of Section 4.6 answers SOQ-10, on the layout of structures on the backend `rhi`, whose row is removed: a build has one backend, so a structure has the one layout of that backend, a generated struct has the encoding of that layout, and a mismatch fails the check of its element (Section 8.3).

The owner's decision of Section 4.12 answers SOQ-19, whose row is removed: the kernels and render entry points on the backend `wgpu` do not avoid NKB-6, `slango` documents the defect, and the fix belongs in naga.

SOQ-42 asked whether `slango` refuses a buffer whose element type holds a resource on a device of the type `Cpu` or `Cuda`. The decision is to refuse it, and its row is removed (SLO-140).

The design of M10 answers SOQ-9, as far as the backend `rhi` needs it, by these choices:

- The conventions of a draw of Section 3.9 become conventions of `slango` that every backend keeps, because a shader written for one backend then draws the same pixels on the other, and the `gpu` tests check them on both (Section 9.7). The depth clamping of slang-rhi on Vulkan is their one stated difference, which Section 6.5 lists with the other differences between the backends.
- The statements about naga, the validated path, the immediates of wgpu, and the adapters of wgpu become statements about the backend `wgpu`, because the backend `rhi` has none of them (Section 6.4).
- The statement that every type is `Send` and `Sync` follows SLO-17.

| Identifier | Question | Owner | Milestone |
| --- | --- | --- | --- |
| SOQ-3 | How large must a kernel be before naga's parsing at load or lavapipe's first dispatch takes long enough to matter? | This document | The milestone that first loads kernels larger than those of the example |
| SOQ-11 | On the backend `rhi`, a load refuses a used resource inside a structure that is not the element of a constant buffer or a parameter block, and a used constant buffer whose element is not a structure, both of which the backend `wgpu` runs (Section 6.5). For the first, `ShaderObject::offset_of` already finds the resource by its path, but no test binds one (Section 3.11). The second needs `slang-rhi` to write the whole uniform data of a sub-object, which RHQ-11 of `docs/design/slang-rhi.md` asks about. Should `slango` close the difference, or keep it? | The owner of the project, by a decision | Not assigned |
| SOQ-14 | Should a `Blas` also take its geometries from a `Buffer<T>`, so that a kernel can move vertices on the GPU before a refit? A `Buffer<T>` with the usage of a shader resource is already a valid build input on both backends: slang-rhi adds the usage of a build input to every such buffer on a Vulkan device with acceleration structures, and D3D12 has no such usage (Section 3 of `docs/design/slang-rhi.md`). Only the usage check of RHI-33 of that design blocks it, so the option is that `slang-rhi` accepts a buffer with `SHADER_RESOURCE` as a build input on a device with `acceleration_structures`, and that `slango` checks the indices of such a buffer by other means or leaves them to RHQ-21 of that design. The owner deferred the option by decision 9 of Section 4.8 (Section 8.4) | The owner of the project, by a decision | Not assigned |
| SOQ-16 | Which parameter types of a function come after those of Section 7.10? The candidates are structures, a tensor passed whole, textures and buffers, and the element types `f16` and `f64`, which need device features. M17 needs none of them, because a layer reads its weights from a global buffer (Section 13.12) | The owner of the project, by a decision | Not assigned |
| SOQ-17 | Should `Module::function` accept a generic function with its arguments written out, such as `lerp<float3>`, and choose among several functions of one name in the module by the types of the arguments, as SlangPy does? A wrapper function serves both today | The owner of the project, by a decision | Not assigned |
| SOQ-18 | Should a program be able to read and restore the moments and the step count of an `Adam`, so that a training run can stop and resume exactly (Section 9.14)? Without it, a program saves the parameters only and starts the moments anew | The owner of the project, by a decision | Not assigned |
| SOQ-30 | How should `generate_mip_levels` serve a cube texture? `slang-rhi` offers no draw into one face, because slang-rhi documents views of whole cubes only (RHI-62 and RHQ-37 of `docs/design/slang-rhi.md`). Slang has no read-write cube texture for a kernel. The call returns `Unsupported` for a cube on both backends (SLO-93), and the backend `wgpu` alone could draw the levels | The owner of the project, by a decision | Not assigned |
| SOQ-41 | Should a shader be able to write handles into a buffer that a later call reads? `slang-rhi` cannot tell which handles a shader wrote, so only the CPU writes handles, and code that reads them from a read-write buffer is refused (SLO-114, SLO-115) | The owner of the project, by a decision | Not assigned |

Of the questions of the architecture design that name this document, these sections answer or defer each:

- Section 17.5 answers Q-16 for `slango` through M4.
- Section 6 answers Q-17.
- Section 9.1 answers Q-18 for M3.
- SLO-2 answers Q-19 for `slango` through M4.
- SLO-1 answers Q-20.
- Section 13.2 answers Q-21.
- Section 10 answers Q-22.
- Section 1.5 defers Q-23 with the configurable shader target.
- Section 13.4 answers Q-24 for `slango`.
- Section 7.1 answers Q-31 and makes Q-30 unnecessary for M3.

## 16. Security Considerations

The threat model treats the shader source, the file paths, and the options that a program passes as trusted input from the program itself, as Hard Rule 14 of `AGENTS.md` states. It covers mistakes in the arguments of a call, which Section 9.3 checks. On a CPU device, a module runs as native code in the process and can do everything that the program can.

`slango` has no unsafe code (SLO-2). Its build script does nothing without the feature `neural`, and with it only reads the clone of `slang-src` and writes one text into `OUT_DIR` (SLO-85). Its memory safety rests on the safe APIs of wgpu and `slang-compiler`, and on the backend `rhi` on the safe API of `slang-rhi`, which checks the conditions of valid use of the graphics API that it can check before each call into slang-rhi (RHI-20 of `docs/design/slang-rhi.md`).

The next paragraph holds for the backend `wgpu` only. The backend `rhi` hands the code that Slang generates to the driver without the validation of naga and without injected bounds checks (Section 6.5), so the safety of the GPU's memory accesses there rests on Slang, slang-rhi, and the driver.

The safety of the GPU's memory accesses rests on naga's validation and on the bounds checks that wgpu promises on the validated path, which it injects where the platform cannot enforce them itself (Section 3.2). Slang is linked as `docs/design/slang-compiler-sys.md` specifies, and `Cargo.lock` and `cargo-deny` fix and check the versions of wgpu's dependency tree (Section 4.2).

These attacks are out of scope, because a program that loads them has already chosen to run them: a malicious shader, a shader that reaches a defect of Slang, naga, wgpu, or a driver, and a kernel that never finishes, which blocks `Buffer::read`.

A user module of a link session is trusted in the same way, although the user of the program and not its author chose it. It runs with the rights of every other shader, it can replace each `extern` symbol of the program, and some inputs abort or crash the process (KB-21, KB-24, and KB-25 of `docs/design/slang-compiler.md`, and the type names of Section 7.15). A program that accepts modules from others warns its user or runs them in a process of their own.

Rendering adds textures, samplers, and vertex and index buffers, whose sizes and formats the draw checks (SLO-26). The draw does not read the values of an index buffer, so an index past the end of a vertex buffer reaches the backend, and what a vertex fetch then reads rests on wgpu and the driver (SOA-6).

On the backend `rhi`, no naga validation and no bounds checks of wgpu run, and slang-rhi checks nothing unless its debug device is on (Section 3 of `docs/design/slang-rhi.md`). `slango` keeps every check of SLO-14 and SLO-26 on that backend, and `slang-rhi` checks every condition of valid use of the graphics API that it can check before each native call (RHI-20 of that design). The memory accesses of a shader then rest on the driver, so a kernel that indexes past the end of a buffer on the backend `rhi` reads or writes what the driver lets it, which the shader's author chose to run.

The arguments of an indirect command reach the driver unchecked as well, whether a shader or the host wrote them. The caller of the unsafe `IndirectPromise::new` answers for them (SLO-123), so a program that takes them from an untrusted source has to check them before it makes the promise.

Generated kernels add no untrusted text. The generator writes the name of the module, which `Module::function` refuses when it could end the string of the import (SLO-67), the name of the function, which reflection has resolved, and numbers and names of its own, and every value of a call travels in a buffer.

The indexes of a generated kernel stay inside each tensor by SLO-70, SLO-72, and SLO-74, on the backend `rhi` as well, where no bounds check of wgpu runs. The code of the user's function keeps the risks above.

A pointer parameter widens those risks, because the shader can compute any address from the one that `Call::address` gives, and no feature of a device bounds the access. A cooperative product or accumulation reads and writes where the shader says, with the shape that it names. Both rest on the shader, which the threat model trusts, and the documentation of both setters states the duties of the shader (Sections 8.6 and 9.15).

A program sets a pointer parameter only with `Call::address`, which takes the address from a `Buffer`. On a device of the type `Cpu` or `Cuda`, SLO-140 refuses a type whose size or alignment Slang reports wrongly, because the shader would read a pointer after it from another place. Section 11.6.7 of `docs/design/slang-rhi.md` lists the forms that the search does not find.

The crate does not recognize a pointer that a shader reads from the contents of a buffer or computes from an integer. Such a shader trusts those contents, and a wrong address among them makes it read or write any memory, on the CPU that of the program. The section "Pointers in a shader" of the crate documentation states this, and tells a program to load such a shader only when it controls what the buffer holds. On a device of the type `Cpu` or `Cuda`, SLO-140 refuses a resource in such contents, and whoever loads the shader answers for the forms that it does not find.

A handle comes only from a `ResourceTable`, and the checks of SLO-115, SLO-117, and `slang-rhi` (RHI-83 and RHI-88 of `docs/design/slang-rhi.md`) keep a number and a handle of another table from reaching a shader as a descriptor. The index with which the shader chooses a handle, and a handle that it builds itself or turns into a resource with `bit_cast` (Section 11.11.7 of that design), rest on the shader, which the threat model trusts.

The residual risk is a defect of naga, wgpu, slang-rhi, or a GPU driver that lets a kernel or a draw read or write outside its buffers and textures, and on the backend `rhi` a shader that indexes out of bounds. A crash that a defect of Slang causes is also residual, and Section 3.12 of `docs/design/slang-compiler.md` records each such defect.

## 17. Operational Considerations

### 17.1. Cargo Features and Environment Variables

`slango` has eight Cargo features (SLO-27). `unstable-wgpu-30`, off by default, adds the module `slango::wgpu_30` (SLO-4). `wgpu`, on by default, builds the backend `wgpu`, and `rhi`, off by default, builds the backend `rhi` and implies `vendored`. Exactly one of the two must be on, or the crate does not compile (SLO-28, SLO-29). `cuda`, `optix`, and `cpu`, off by default, imply `rhi` and add the device types of Section 6.7, and `optix` implies `cuda` (SLO-58). `neural`, off by default, implies `rhi` and embeds `slang.neural` (SLO-85). `vendored`, off by default, only forwards to `slang-compiler`. Section 4.7 states how the features combine. The crate reads no environment variable at run time. Without the feature `vendored`, its build needs `VULKAN_SDK` and libclang, and its programs need the Slang shared library on the library path. With it, its build clones and builds Slang through `slang-src` and its programs need no Slang library (Section 4.1 of the architecture design, Section 18.4 of `docs/design/slang-compiler-sys.md`).

### 17.2. Platforms and Minimum Supported Rust Version

The crate runs on Linux with Vulkan, on a software and on a hardware adapter. On Windows with Direct3D 12 and on macOS with Metal, it creates a device, loads modules, dispatches kernels, samples textures in them, and draws offscreen in CI, with the same conventions of a draw on all three (Sections 3.8 and 3.9).

The backend `rhi` builds and runs on Linux with the GNU C library with Vulkan and on x86_64 Windows with D3D12, where a program needs `dxcompiler.dll` at run time, and on no other platform (Section 3.11). CI runs its `gpu` tests on lavapipe and on WARP (Section 13.7). With the features of SLO-58, it also opens CUDA and CPU devices on both platforms. CI runs the tests of the CPU device on Linux and Windows, and the tests of the CUDA device run in the development container only (Section 13.10).

wgpu 30.0.2 declares `rust-version` 1.87, below the workspace's minimum supported Rust version (MSRV) of 1.99.

### 17.3. Failure Modes

| Failure | Reported as | Recovery |
| --- | --- | --- |
| `slango` is built with neither the feature `wgpu` nor `rhi` | The compile error of SLO-29 | Keep the default features, or turn them off and enable `rhi` |
| `slango` is built with both features, such as when two crates of one build graph ask for different backends | The compile error of SLO-29 | Make every crate of the graph ask for the same backend, and turn the default features off wherever `rhi` is wanted |
| `slango` is built with the feature `rhi` on a target other than Linux with the GNU C library or x86_64 Windows | The error of the build script of `slang-rhi-sys` (RSYS-13 of `docs/design/slang-rhi-sys.md`) | Use the backend `wgpu` on that target |
| A load or a pipeline on the backend `rhi` on Windows finds no `dxcompiler.dll` | `Compile`, with the diagnostics of Slang (SLO-42) | Put the directory of `dxcompiler.dll` of the Windows SDK on `PATH` |
| A kernel or a render pipeline with a `ConstantBuffer` and a global `uniform` on the backend `rhi` on D3D12 | `Compile`, at load for a kernel and from `RenderPipeline::new` for a render pipeline, or no error and wrong results (RKB-2 of `docs/design/slang-rhi.md`) | Use a `ParameterBlock`, or no global `uniform` beside the constant buffer |
| A call of a function in a module with a global `uniform` on the backend `rhi` on D3D12 | `Compile` from the call, or `Ok` and a wrong result (Section 6.5) | Declare no global `uniform`, and put the value into a `ConstantBuffer` |
| A kernel with a `ParameterBlock` and a `uniform` parameter of its entry point, and nothing else in descriptor set 0, on the backend `rhi` on Vulkan | No error. The dispatch returns `Ok` and the kernel writes nothing, or the process crashes (RKB-123 of `docs/design/slang-rhi.md`) | Move the value into a `ParameterBlock`, or add a global `uniform` |
| A trace with a callable entry point in a program whose global parameters are only `ParameterBlock`s, on the backend `rhi` on Vulkan | No error. The trace returns `Ok` and writes nothing (KB-51 of `docs/design/slang-compiler.md`) | Add a global `uniform`, a global buffer, or a global `ConstantBuffer` |
| A kernel or a render pipeline on the backend `rhi` uses a resource inside a structure that is not the element of a constant buffer or a parameter block, or a constant buffer whose element is not a structure | `UnsupportedParameter` at load for a kernel, and from `RenderPipeline::new` for a render pipeline (Section 6.5) | Move the resource into a constant buffer or a parameter block, or wrap the element in a structure |
| A vertex entry point on the backend `rhi` declares more attributes than the device's vertex streams or 16, or has locations past the device's vertex input elements | `InvalidArgument` from `RenderPipeline::new` (Section 7.7) | Declare fewer attributes, also counting those that the shader does not use |
| Two bindings of a render pipeline that both stages report under one key describe different parameters | `UnsupportedParameter` from `RenderPipeline::new`, whose text names the set and binding on the backend `wgpu` and the scope on the backend `rhi` (Section 6.1) | Give the parameters distinct bindings or names |
| A kernel's thread group exceeds the limits of the device | `Backend` at load on the backend `wgpu` and on the backend `rhi` on Vulkan, and `Compile` at load on the backend `rhi` on D3D12 (Sections 6.5 and 7.6) | Use a smaller thread group |
| A buffer of a generated struct whose layout differs from the reflected structure | `InvalidArgument` at the call, which names the stride or the field (Section 8.3) | Rebuild with matching versions of `slango-macros` and `slango` |
| A vertex attribute without a semantic on the backend `rhi` | `UnsupportedParameter` from `RenderPipeline::new` for its vertex entry point, while the module loads (Section 7.6) | Give every vertex attribute a semantic |
| A shader reads `SV_VulkanVertexID` or `SV_VulkanInstanceID` on the backend `rhi` on D3D12 | `Compile` (Section 6.4) | Take the value from a vertex buffer |
| No adapter exists, such as on a machine without a GPU driver or software adapter | `NoAdapter` | Install a driver or lavapipe |
| A CUDA device without the NVIDIA driver or the CUDA toolkit, or a CPU device without `g++` on `PATH` on Linux or a Visual Studio that Slang finds on Windows | `NoAdapter` without the driver or the toolkit, because `slang_rhi::Device::new` then returns `NoDevice` (Section 3.2 of `docs/design/slang-rhi.md`), which SLO-42 maps to `NoAdapter`. An empty list of CUDA adapters also gives `NoAdapter` for `Software` and `Name` (Section 6.2). `Compile` at load without the C++ compiler | Install the driver and the CUDA toolkit, or `g++` or Visual Studio |
| A render pipeline on a CUDA or CPU device, or a texture or sampler on a CPU device | `Unsupported` (SLO-60) | Use the device type `Platform` for these calls |
| A load on a CUDA or CPU device of a module whose kernel calls `TraceRayInline` directly, or on a CPU device of one whose ray generation entry point calls `TraceRay` | `Compile`, with the diagnostics of Slang (Section 3.13) | Load the module on a device of the type `Platform` with ray queries, or move the ray tracing into a module of its own |
| A dispatch or a trace with a `Tlas` after a `Blas::update` of a structure that it names | `InvalidArgument`, naming the parameter (SLO-50) | Call `Tlas::update`, or build the `Tlas` again |
| `Tlas::update` on CUDA with another `Blas` at a position | `Unsupported` (SLO-50) | Build the `Tlas` again |
| `Blas::update` with other indices of linear swept spheres, or with a geometry that names a micromap | `InvalidArgument`, naming the geometry (SLO-50, SLO-134) | Leave the micromap out of the update, or build a new `Blas` to change the indices or the opacity |
| Spheres, linear swept spheres, or an opacity micromap on a device without the feature, such as every D3D12 device, or linear swept spheres in the mode `List` or without end caps on CUDA | `Unsupported` (SLO-130, SLO-132) | Ask `Device::ray_tracing_support` first, and use the mode `Successive` with the default end caps |
| A trace on CUDA of a `Blas` of linear swept spheres that was built with `BuildPreference::FastBuild` (RKB-141 of `docs/design/slang-rhi.md`) | Not detected. Every ray misses the structure (Section 8.8.1) | Build with `BuildPreference::FastTrace`, the default |
| A trace of spheres, linear swept spheres, or a micromap with a pipeline without the matching flag | `InvalidArgument`, naming the flag, and the parameter unless the structure is in a table (SLO-138) | Set the flag with `RayTracingPipelineBuilder::flags`, or keep the structure in a table that the trace does not attach |
| A `Tlas` gains such geometry after a trace of it was recorded with a pipeline without the matching flag | `InvalidArgument` from `Batch::submit`, which submits nothing (SLO-138) | Set the flag, or submit the batch before the update |
| An earlier command of the batch attached a table with such geometry, and a trace whose code uses handles has a pipeline without the matching flag | `InvalidArgument` from `Batch::submit`, which submits nothing (SLO-138) | Set the flag, or record the trace in another batch |
| A subdivision level of a micromap above the bound of the device type | `Unsupported` from `Blas::new` (SLO-133) | Use a lower level |
| A sphere or a swept sphere that a ray reaches through a hit group without the matching built-in intersection | Not detected (SLO-137) | Match the offsets of the instances to the hit groups |
| A ray tracing pipeline on CUDA finds no OptiX headers | `Compile`, with the message of NVRTC (RHI-44 of `docs/design/slang-rhi.md`) | Set `optix_include_dir` to the `include` directory of the OptiX headers |
| `optix_include_dir` set for a device type other than `Cuda` | `InvalidArgument` from `Device::new` (Section 6.7) | Leave the field `None` for other device types |
| The Slang shared library is not on the library path | The program stops before `main`, as `slang-compiler-sys` describes | Run through the recipes, or set the library path |
| The module does not compile | `Compile`, with Slang's diagnostics | Fix the shader |
| naga or the backend rejects a kernel | `UnsupportedShader`, with the backend's text as the source error (Section 10) | Avoid the construct (Section 3.5) |
| A kernel has a parameter that the walk rejects (Section 7.1) | `UnsupportedParameter` | Wait for the milestone that supports it |
| A parameter of a kernel, or a global parameter of a vertex entry point, is or holds a `Tuple` or another structure whose fields have no names (Section 7.1) | `UnsupportedParameter`, naming the path of the structure, from the load for a kernel and from `RenderPipeline::new` for a vertex entry point | Declare a structure with named fields instead |
| On a device of the type `Cuda` or `Cpu`, a parameter that RHI-110 of `docs/design/slang-rhi.md` refuses | `UnsupportedParameter` from `Module::kernel`, the call of a function, and `RayTracingPipelineBuilder::build`, naming the parameter, while the module loads (SLO-140) | Follow the row of RHI-110 in Section 14.4 of `docs/design/slang-rhi.md` |
| A kernel needs a feature the device lacks | `Unsupported` | Create the wgpu device with the feature and pass it to `slango::wgpu_30::from_device_and_queue` (Section 12), or use another adapter |
| A kernel uses more storage buffers than the wgpu device allows for a shader stage | `InvalidArgument` from `Module::kernel`, with both numbers, while the other kernels of the module work (SLO-8) | Use fewer buffers, or create the wgpu device with a higher limit |
| A dispatch binds a buffer larger than the wgpu device allows for a storage buffer | `InvalidArgument`, with both sizes in bytes (Section 9.3) | Bind a smaller buffer, or create the wgpu device with a higher limit |
| The file of a module cannot be read, or its bytes are not UTF-8 | `Io` (Section 7.1) | Correct the path or the file |
| A module has no kernel, function, or entry point of the given name and stage | `NotFound` (Sections 7.3, 7.5, 7.8, and 7.10) | Correct the name. `Module::kernels` lists the kernels |
| A call has a wrong name, value, buffer, texture, or sampler, or more workgroups than the device allows (Section 9.3) | `InvalidArgument`, naming the parameter | Fix the call |
| A call or a draw binds one buffer to a read-only and to a read-write parameter | `InvalidArgument`, naming both parameters (SLO-44) | Bind separate buffers |
| A buffer would be larger than the device allows | `InvalidArgument` | Create a smaller buffer |
| A render entry point has a parameter that the walk rejects, or `uniform` parameters of its own, none with the path of another used parameter (Sections 7.4 and 7.5) | `UnsupportedParameter` | Use global uniforms, constant buffers, or parameter blocks, or wait for the milestone that supports the parameter |
| naga or the backend rejects a render pipeline, such as for `SV_VertexID` or varyings in another order | `UnsupportedShader`, with the backend's text as the source error (Section 10) | Avoid the construct (Section 3.9), or declare the varyings in one order |
| A draw has a wrong name, value, buffer, texture, target, or count (SLO-26) | `InvalidArgument`, naming the entry points and the parameter or target | Fix the draw |
| A draw binds the mip level that it draws into | `Backend`, with the text of wgpu or of `slang-rhi` as the source error | Draw into another texture or another mip level |
| A texture has a format or a use that the device lacks | `Unsupported` from the call that creates it, which names both, or `Backend` for a depth texture on the backend `rhi` (SLO-90) | Ask `Device::format_support` first, and choose another format |
| A call binds a texture of another shape or kind than its parameter, a texture without storage to a read-write parameter, or a texture with several mip levels to one | `InvalidArgument`, naming the parameter (SLO-95) | Create the texture as the parameter needs it, or pass `Texture::level` |
| A call binds one mip level of a texture to a read-only and to a read-write parameter, both used | `InvalidArgument`, naming both parameters (SLO-96) | Use another texture or another mip level |
| A call uses read-only textures, and a linear sampler while none of their formats has `LINEAR_FILTER`, or a comparison sampler while none is a depth texture | `InvalidArgument`, naming the parameter of the sampler (SLO-95) | Use a sampler with the filter `Nearest` or another format, or bind a depth texture |
| On the backend `rhi`, a shader samples a texture through a sampler that its format does not support, in a call that also holds a valid texture for the sampler | Not detected (SLO-95) | Correct the shader |
| On the backend `wgpu`, a call binds a depth texture, and the kernel or the render pipeline uses no `SamplerComparisonState` | `InvalidArgument`, naming the parameter (SLO-98) | Compare the depths through a `SamplerComparisonState`, or use the backend `rhi` |
| On the backend `wgpu`, a call binds a 32-bit floating-point texture that the device cannot filter, and the kernel or the render pipeline uses no `SamplerComparisonState` | `Unsupported`, naming the parameter (SLO-98) | Use another format, or use the backend `rhi` |
| A sampler with an anisotropy above 1 on the backend `rhi` | `Unsupported` from `Sampler::new` (SLO-97) | Use an anisotropy of 1, or the backend `wgpu` |
| A sampler whose range of levels starts above 1000 on the backend `rhi` | `InvalidArgument` from `Sampler::new` (SLO-97) | Use a smallest level of at most 1000 |
| A kernel uses a read-write texture on the backend `wgpu` | `Unsupported` from `Module::kernel` (SLO-98) | Use the backend `rhi`, or write into a buffer |
| `generate_mip_levels` on a texture with several mip levels that is a cube, that is a 3D texture without storage, whose format the device cannot filter or draw into, such as one of integers, or that belongs to a CUDA device | `Unsupported` (SLO-93) | Compute the levels in the program and write them with `Texture::write_level` |
| `Texture::level` on a texture of the shape `Cube` with several mip levels on a CUDA device | `Unsupported` (SLO-92) | Bind the whole texture, and name the level in the shader with `SampleLevel` |
| On the backend `rhi`, a call binds a texture whose format is not the one that a read-write parameter, or a read-only one with integer elements, declares or that Slang adds or derives for it (RHI-63 of `docs/design/slang-rhi.md`) | `InvalidArgument`, naming the parameter, with the error of `slang-rhi` as the source error (SLO-95) | Create the texture with the format of the parameter, or write the `[format(...)]` that the error names |
| A call binds a texture to a read-write parameter, or to a read-only parameter with integer elements, whose format the reflection of Slang does not tell | `InvalidArgument`, naming the parameter, with the error of `slang-rhi` as the source error (RHI-63 of `docs/design/slang-rhi.md`) | Write the `[format(...)]` that the error names. When the texture is itself the element of a block, the attribute alone does not help, so declare a structure that has the texture as a field |
| A name given to `Module::function` names several functions of the module itself, a generic function, an entry point, or a method without `static` | `InvalidArgument` (SLO-67) | Correct the name, or call a wrapper function in the module that has one signature |
| `Module::function` on a module whose name holds a double quote or a line break or ends in a backslash | `InvalidArgument`, naming the module (SLO-67) | Load the module under another name |
| A function has a parameter or a result of a type that no tensor or value carries, or a parameter with the name of a global parameter | `UnsupportedParameter` from `Module::function` (SLO-67) | Write a wrapper that takes scalars, vectors, matrices, or arrays, or rename the parameter |
| A generated kernel cannot reach the function, because its file has a `module` declaration or an access modifier and the function is not `public`, or because an imported module declares a function of the same name and signature | `Compile` at the first call, with Slang's text, such as "declaration not accessible" | Mark the function `public`, or write a wrapper function of another name in the module |
| A call gives `Compile` although the module loaded | An imported file changed between the load and the first lookup or the first `backward` (Section 7.10) | Load the module again |
| `Module::function` on the backend `wgpu` on a module loaded from an encoded snapshot | `Unsupported` (Section 7.10) | Load the shader with `Device::load_module` |
| Shapes do not broadcast, or a written tensor does not have the shape of the call or repeats elements | `InvalidArgument`, naming the arguments and the sizes or shapes that do not fit (Section 9.11) | Reshape or map the argument, or write into a tensor that is not stretched |
| A call needs more storage buffers than the device allows for a shader stage, or a buffer larger than it can bind | `InvalidArgument`, with both numbers (SLO-74) | Pass fewer or smaller tensors, or create the wgpu device with higher limits |
| Two arguments of a call share a buffer that the call writes | `InvalidArgument` (SLO-74) | Give each written argument and each gradient a buffer of its own |
| `backward` on a function without `[Differentiable]`, without a cotangent, with one that does not stretch to the call, without an input that has a gradient, or with `result` set, and `run` or `evaluate` with `cotangent` set | `InvalidArgument` (SLO-75) | Add the attribute, set or reshape the cotangent, attach the gradients, or leave out the setter that the call does not take |
| A module with a differentiable function fails to load with E30510 | `Compile`, with Slang's text (Section 3.14) | Add `[MaxIters(n)]` or `[ForceUnroll]` to the loop |
| A gradient is wrong although every call succeeds | Not reported. Slang ends a loop silently at its `[MaxIters]` bound, and for a `while` loop that a `return` or a `break` leaves early, the backward pass can take the value of the normal exit (KB-9 of `docs/design/slang-compiler.md`) | Raise the bound, and write a `while` loop with an early exit as a `for` loop |
| A kernel with `continue` in a `for` never finishes on the backend `wgpu` | Not reported. The next read of a buffer blocks (NKB-1 in Section 3.5) | Put the rest of the loop body under the opposite condition, and keep each value that the loop carries in an array element, because of NKB-6 |
| A kernel reads wrong values from an array in a constant buffer, or from the fields after it, on the backend `wgpu` on macOS | Not reported (NKB-3 in Section 3.5) | Make the elements four-component vectors, or move the array to a structured buffer |
| A kernel with a loop that carries the result of an atomic operation into its next round, on the backend `wgpu` on D3D12 or on Metal | `UnsupportedShader` from the load on D3D12, with the text of DXC, and a panic of naga on Metal (NKB-4 in Section 3.5) | Read the old value again in each round with `InterlockedAdd(x, 0, old)` (Section 9.15) |
| A gradient could lack an addition on the backend `wgpu` on macOS, which was read in the source of naga and not observed (NKB-5 in Section 3.5) | Not reported | None is known on that backend |
| A plain variable that a loop computes from something else that the loop changes, such as a sum of `a[j]` over the counter `j`, gets a wrong value on the backend `wgpu` on D3D12 or on Metal | Not reported (NKB-6 in Section 3.5) | Keep every value that the loop carries in an array element that is assigned on its own, apart from one counter that changes by a constant |
| A kernel reads a texel of a `Texture2DArray` on the backend `wgpu`, and its module has no `int2` | A panic of naga while the module loads (NKB-7 in Section 3.5) | Build the coordinate from an `int2` value, in one of the two forms that NKB-7 gives |
| A kernel reads a texel of a sampled texture with a subscript on the backend `wgpu` | `UnsupportedShader` from the load, or the panic of NKB-7 for a `Texture2DArray` (NKB-9 in Section 3.5) | Call `Load` with a mip level |
| A kernel calls `GetDimensions` on a `Texture2DArray` on the backend `wgpu` | `UnsupportedShader` from the load (NKB-8 in Section 3.5) | Pass the sizes as plain values |
| `Adam::new` gets a tensor without a gradient, one that is not contiguous, or two that share elements | `InvalidArgument`, naming the tensor as `parameters[i]` (Section 9.14) | Attach a gradient, or train the whole tensor instead of its views |
| A cooperative matrix, or a kernel that uses one, on the backend `wgpu` or on a device without the feature | `Unsupported` from `CooperativeVectorMatrix::zeroed` and `Module::kernel`. Where Slang refuses the product first, `Compile` from the load of the whole module or from the call of a function, as on D3D12, on the CPU, and on CUDA with the matrix in a `StructuredBuffer` or an `RWStructuredBuffer` (Section 6.9) | Ask `Device::cooperative_vector_support` first, use a plain layer without it, and keep the kernel in a module of its own |
| A module has a global `ByteAddressBuffer` or `RWByteAddressBuffer`, on a CUDA or CPU device | `Unsupported` from `Module::kernel` for every kernel and from every function call of the module (Section 6.9) | Move the buffer and the kernels that use it to a module of their own |
| A kernel multiplies with types that the device does not list, such as a matrix of `float` | `Unsupported` from `Module::kernel` (SLO-83) | Use `half` for the matrix and the vectors |
| A render pipeline, or a ray tracing pipeline on the backend `rhi`, has an entry point that uses cooperative vectors | `UnsupportedParameter` when the pipeline is created, on Vulkan and on the backend `wgpu`. On D3D12, `Compile` from the load for a product, and no error for a vector without one (Section 6.9) | Compute the product in a kernel and pass the result in a buffer |
| A kernel uses a pointer parameter on the backend `wgpu`, or declares one on D3D12, used or not | `Unsupported` from `Module::kernel` (Section 6.9) | Bind the buffer to a structured buffer instead, and on D3D12 keep a global pointer out of the module and of those that it imports |
| A render pipeline, or a ray tracing pipeline on the backend `rhi`, has an entry point that uses a pointer parameter, or that declares one on D3D12, used or not | `UnsupportedParameter` when the pipeline is created (Section 6.9) | Bind the buffer to a structured buffer instead, and on D3D12 keep a global pointer out of the module and of those that it imports |
| `Call::address` gets a buffer smaller than one value of the pointer | `InvalidArgument` from the dispatch, with both sizes in bytes (SLO-87) | Pass a buffer that holds at least one value of the type that the pointer points to |
| A function is called on D3D12 on a module that declares or imports a global pointer | `Unsupported` from the call, before a kernel is generated (Section 6.9, SLO-74) | Keep the global pointer in a module that this one does not import |
| A cooperative product gives wrong values although every call succeeds | Not reported. The shader names another layout, shape, offset, or component type than the matrix has (Section 8.6), or a value exceeds the range of `half` | Match the constants of the shader to the `CooperativeVectorMatrix`, or scale the values |
| `import slang.neural` fails | `Compile`, because the device was opened without the option `neural` | Enable the feature `neural` and set `DeviceOptions::neural` (SLO-86) |
| The backward pass of a layer of `slang.neural` on a CPU device | `Compile` (KB-11 of `docs/design/slang-compiler.md`) | Train on Vulkan or CUDA, or with layers written by hand |
| A resource table on the backend `wgpu` or on a device without bindless resources | `Unsupported` from `ResourceTable::new` (SLO-111) | Ask `Device::supports_bindless` first, and bind each resource to a parameter where it returns `false` |
| A kernel or a pipeline uses handles on the backend `wgpu` or on a device without bindless resources | `Unsupported` from `Module::kernel`, `RayTracingPipelineBuilder::build`, and `RenderPipeline::new`, except that `RenderPipeline::new` gives `UnsupportedParameter` on the backend `wgpu` (Section 6.11) | Use an adapter with bindless resources, or bind each resource to a parameter |
| A declared handle is not set, and the code uses the bindless heap | `InvalidArgument` (SLO-117) | Set it with `handle`, and declare a structured buffer in place of an array of handles |
| The code uses the block of an array of handles whose length is a link-time constant, but not the bindless heap | `InvalidArgument` with the reason, also when the code uses only another value of the block (SLO-117) | Put the handles into a structured buffer |
| A program for a device of the type `Cpu` has an array of handles whose length is a link-time constant, also one that the kernel does not use | Not detected. The process aborts in the call (Section 6.5) | Give the array a fixed length, or put the handles into a structured buffer |
| The path of an argument also names a handle of another type that the shader does not use, and the code uses the bindless heap | `InvalidArgument` (SLO-117) | Rename one of the two parameters. When the handle has no Rust type, also put it into a structured buffer |
| A table with a `Tlas` is given to a draw, or to a kernel on a device without ray queries, whose code uses handles | `InvalidArgument` for the draw, and `Unsupported` for the kernel (SLO-116) | Keep each `Tlas` in a table of its own |
| A resource table is full | `Backend` from the method that adds the entry, with the count of the device (SLO-112) | Raise the count with `DeviceOptions::with_bindless_limits`, or read a buffer back after dropping texture levels, which frees their descriptors (Section 8.9) |
| A kernel or a pipeline that uses handles is called without a table | `InvalidArgument` (SLO-116) | Pass the table through `resources` |
| A buffer holds handles of a table that the call lacks or that was dropped, handles that no write set, or texture handles of another format than RHI-88 of `docs/design/slang-rhi.md` accepts | `InvalidArgument` from the call (SLO-114) | Attach every table whose handles the buffer holds, and write the handles that the table returned for textures of the declared type |
| An earlier call could write a buffer of handles from a shader | `InvalidArgument` from the call that reads the handles (SLO-114) | Write the handles again with `Buffer::write`, or use another buffer |
| An entry point that uses handles also uses a parameter that can hide a handle in an `Optional`, a `Tuple`, or an interface, or behind a pointer | `UnsupportedParameter` from the load for a kernel, and when the pipeline is created for any other entry point (SLO-115) | Declare a structured buffer of a structure with named fields |
| A structured buffer whose elements can hide a handle, behind a handle that the shader declares | `InvalidArgument` from the call (SLO-115) | As in the row above |
| A handle names a structured buffer whose element is a type to which KB-43 of `docs/design/slang-compiler.md` applies | Not detected. The process can crash when the module is loaded (Section 8.9) | Name a type and a length that the module defines |
| A handle names a structured buffer whose elements lead back to a handle of the same buffer type, or the handles of one parameter lead to more than 128 buffer types | `InvalidArgument` from a call that sets the handle or binds a buffer that holds it (Section 8.9) | Store an index into the buffer instead of the handle. For more than 128 buffer types, the handles can also be split over several parameters, because the limit counts for each parameter |
| A kernel or a pipeline that uses handles declares a read-write structured buffer of handles | `InvalidArgument` from the call (SLO-115) | Declare a `StructuredBuffer` |
| The module of a kernel that uses handles declares a buffer that can hide a handle or a read-write structured buffer of handles, and the kernel does not use it | `InvalidArgument` from the call, with the name of the buffer (SLO-115) | Declare the buffer in a module of its own |
| A structured buffer of handles names another data layout than the default or the scalar one | Not detected. The shader can read bytes that nothing checked as a handle (Section 11.11.7 of `docs/design/slang-rhi.md`) | Name no data layout |
| A handle that `Buffer::read` returned is written into a buffer | `InvalidArgument` from `Buffer::from_slice` or `Buffer::write` (SLO-114) | Keep the handles that the table returned |
| A buffer without handles, or with handles of another type, is bound where the shader declares handles | `InvalidArgument` (SLO-115) | Use the handle types of Section 8.9, or a struct that `slango-macros` generates |
| A buffer, a mip level of a texture, or a target of a call is also an entry of its table and needs another state there, or the call gives the address of an entry | `InvalidArgument` (SLO-118) | Use the resource in one way in each call, or use different mip levels |
| A link session gets a changed text under a name that it holds, which can also be the name of a module whose load failed on an import | `InvalidArgument` (SLO-102) | Create a new session after a failed import. Otherwise, use `load_as` with another name or create a new session |
| A changed include or import has no effect in a link session | Not reported (Section 7.14) | Create a new session |
| A listed module has a global `type_param`, and the options give no type for it | `InvalidArgument` (SLO-105) | Name the type in `LinkOptions::with_global_arguments` |
| An entry point uses two parameters with one path, or a linked one uses one of several global parameters with one name | `InvalidArgument` from `Module::kernel` or when a pipeline is created (SLO-105) | Rename one of them, or declare a shared one in a module that the others import |
| The vertex and the fragment entry point of a render pipeline use two different parameters with one path | `InvalidArgument` from `RenderPipeline::new` (Section 7.5) | Rename one of them, or declare one global parameter that both use |
| An entry point of an ordinary load uses one of two global parameters with one name, from two imported modules, and reads zero from it | Not reported (Section 7.15) | Rename one of them |
| A module does not load after the correction of an error in an imported file | Not detected as such (Section 7.14) | Create a new session |
| A text that failed on an import of a module that does not exist is loaded again | Not reported (KB-22 of `docs/design/slang-compiler.md`) | Create a new session after the first failure |
| A kernel is generic and has no specialization | `InvalidArgument` from `Module::kernel` (SLO-106) | Link it with a `Specialization` |
| A link names a type that no listed module declares, or one name for two types | `NotFound` or `InvalidArgument` (SLO-104) | List the module that declares the type, or put the types into namespaces |
| Nothing defines an `extern` symbol without a default | `Compile` with E45001 (Section 7.15) | List the module that exports it |
| A linked kernel uses the wrong type or constant | Not reported. Two listed modules export one symbol, and the later one wins (Section 7.15) | List one of them |
| `createDynamicObject` gives an object of the wrong type | Not reported. No conformance has the identifier (SLO-107) | Pass only identifiers given with `with_id` |
| A program on the backend `wgpu` names `IndirectPromise` or an indirect method | An error of rustc, because the item does not exist (SLO-120) | Build with the feature `rhi` |
| `Device::batch` on the backend `wgpu`, an indirect dispatch on the CPU device, or a `Submission` on CUDA | `Unsupported` (SLO-129) | Use single calls, or, for the completion on CUDA, `Readback::try_read` |
| A batch belongs to another device, or an indirect command also uses its argument buffer in another way, such as a read-write entry of its table, or gets one whose elements do not have the layout of the arguments | `InvalidArgument` (SLO-122, SLO-123) | Fix the call. The batch stays usable |
| The closure of `Batch::time` or `Batch::debug_group` leaves another batch in place | `InvalidArgument` (SLO-126, SLO-127) | Record into the batch that the closure receives |
| `Batch::debug_group` gets a name with a NUL byte or a colour value outside 0 to 1 | `InvalidArgument` (SLO-127) | Fix the call. The batch stays usable |
| No tool shows the groups of `Batch::debug_group` on Vulkan | Not reported. The device was opened without `DeviceOptions::debug_labels` (SLO-127) | Set the option |
| `DeviceOptions::debug_labels` with a Vulkan loader that lacks `VK_EXT_debug_utils` | An error of `Device::new`, as Section 6.2 maps it | Leave the option off |
| A command of a batch uses a resource in another way than a table of an earlier command of the batch | `InvalidArgument`, whether or not the later command uses handles. Every later call on the batch gives `Backend` (SLO-122) | Record the command that writes the resource first, or use another batch |
| `slang-rhi` fails for another reason while a command is recorded | The error of that call, as SLO-42 maps it, such as `Unsupported` for a read-back that the device does not offer, and `Backend` from every later call on the batch (SLO-122) | Record the commands again in a new batch |
| `Readback::try_read` or `GpuTimer::elapsed` returns `None` forever | Not reported. The batch was never submitted, or its submission failed (SLO-125) | Submit the batch, and stop waiting when `submit` fails |
| `Batch::submit` fails with an error of `slang-rhi` on D3D12 or CUDA | `Backend`, although the GPU can have run a part of the batch or all of it (Section 10.4 of `docs/design/slang-rhi.md`) | Write the buffers and textures of the batch again before repeating it |
| On D3D12, `Readback::try_read` or `GpuTimer::elapsed` returns the result of a batch that never finished, because the device was removed (RKB-138 of `docs/design/slang-rhi.md`) | Not reported by either call. Read in the source and never observed | Call `Submission::is_complete` after the read. When it fails, create a new device, and repeat the work |
| An indirect command gets arguments that break the contract of `IndirectPromise::new`, such as counts over the limits of the device | Not detected, and undefined behaviour. On CUDA, the process aborts in `submit` (RHI-95 of `docs/design/slang-rhi.md`) | Clamp the counts in the shader |
| wgpu reports a validation or out-of-memory error (Section 10), or an error while a buffer, texture, or sampler is created or read | `Backend` | Report a validation error as a defect of `slango` |

### 17.4. Costs

Each load of a module pays for its own global session, well over 100 ms, plus about 10 ms for a small module (Sections 3.6 and 7.2). A program that reloads a shader therefore waits on the order of 150 ms for each reload.

On the backend `rhi`, a device creates its global session once, and each load costs a new session and the compile, code generation, and reflection of the module without a new global session. The cost of a load on the backend `rhi` has not been measured, apart from the second compile to SPIR-V of a load on D3D12, about 11 ms in a debug build (Section 7.6). Each load keeps its session until its module, kernels, and render pipelines are dropped (Section 7.6).

The first call of a function with a new signature pays for its generated kernel, which Section 3.14 measures, and every later call with that signature pays for the dispatch only. An array parameter of hundreds of elements raises that first cost to seconds.

On the backend `wgpu`, the first `Module::function` also pays for a global session and a second compile of the module, and the first `backward` for one more compile (Section 7.10). The cache never drops a kernel before its module, so a program that calls functions with an unbounded number of signatures grows its memory.

Each `Adam::new` loads one small module, which on the backend `wgpu` includes a global session, and each step submits one dispatch for each parameter tensor. Packing the parameters into one tensor therefore makes a step cheaper. A device with the option `neural` adds 0.7 to 7 s to every load except that of `Adam::new` (Section 7.13).

A batch replaces the submission of each command with one submission for all of them. Each `Readback` holds a copy of its buffer in host-visible memory until it is dropped. No cost of M22 has been measured.

### 17.5. Logs

`slango` emits no logs in M3 and M4 and has no logging dependency, as `slang-compiler` does. This answers Q-16 of the architecture design for `slango` through M4. The backend `rhi` emits none either, and the messages of slang-rhi other than the diagnostics of Slang are dropped (Section 6.2).

### 17.6. Migration from a Published Release

This section is non-normative. The first table lists the changes of M10 that break a program written for version 0.1, which the release `0.2.0-alpha.1` carries. The second table and the paragraphs after it state what a program written for `0.2.0-alpha.1` meets in the release `1.0.0`. The paragraphs on M21 and M20 at the end state what changes after `1.0.0`. Section 4.7 names the section of the crate documentation that states each part.

| Change | What a program does |
| --- | --- |
| `Device`, `Module`, `Kernel`, `Buffer<T>`, `Texture`, `Sampler`, `RenderPipeline`, `Call`, and `Draw` are neither `Send` nor `Sync` (SLO-17) | Keeps each device and everything created from it on one thread, and moves results between threads as plain data |
| `ErrorKind` has the kind `Unsupported` (SLO-42) | Nothing, when it matches with a wildcard arm, as `#[non_exhaustive]` requires |
| One buffer bound to a read-only and to a read-write parameter that the kernel or pipeline uses gives `InvalidArgument` instead of `Backend`, and so does a vertex or index buffer of a draw that is also bound to a read-write parameter of it (SLO-44) | Matches the new kind, if it matched `Backend` for these cases |
| A program that sets `default-features = false` and names neither `wgpu` nor `rhi`, or a build graph that enables both | Names exactly one of `wgpu` and `rhi` (SLO-29) |
| The generated code of `slango-macros` loads through `load_embedded`, carries the loading path and the struct layouts of the backend of the program's `slango` only, and embeds the Slang source on the backend `rhi` (SLM-24 to SLM-26 of `docs/design/slango-macros.md`) | Rebuilds with the matching versions of `slango-macros` and `slango`, which SLM-2 requires anyway. `Shader` and the kernel structs are no longer `Send` or `Sync` |
| `slang_slint::View` is no longer `Send` or `Sync` (SLS-14 of `docs/design/slang-slint.md`) | Keeps the view on the thread of the user interface, where Slint already requires its image |
| The text of a failed buffer read on the backend `wgpu` is "the backend read {} bytes, which are not {} elements of {} bytes" instead of "wgpu mapped {} bytes, which are not {} elements of {} bytes" (Section 8.3) | Nothing, unless it compares the text |
| A program that moves to the backend `rhi` | Expects the differences of Section 6.5, among them kernels that run on `rhi` although wgpu rejects them, such as kernels with 64-bit integers, half-precision floats, or wave operations, the parameters that `rhi` refuses, a semantic on every vertex attribute, the limit of vertex streams over every declared attribute, and the depth clamping on Vulkan |

A program that only uses `slango` on one thread with its default features needs no change of its code.

These changes stop the build of a program written for `0.2.0-alpha.1` that uses what they name:

| Change | What a program does |
| --- | --- |
| The module `wgpu` is `wgpu_30`, behind the feature `unstable-wgpu-30`, and `device`, `queue`, and `texture` return a reference instead of an `Option` (SLO-31) | Enables the feature, renames the path, and drops the handling of `None` |
| `Module::render_pipeline` is `RenderPipeline::new`, with the module as its first argument (Section 7.5) | Calls the constructor |
| `Draw::submit` and `Draw::submit_indexed` take no number of instances (Section 9.5) | Calls `Draw::instances` for a draw of more than one instance |
| `Texture::from_pixels` takes the `ColourFormat` of the pixels after the size, and the `Texture::new` of the release is `Texture::zeroed` (Section 8.1). `Texture::new` now takes a `TextureOptions` (SLO-90) | Names the format, which was `Rgba8Unorm`, and renames the call |
| The options of a render pipeline take a `ColourFormat` and a `DepthFormat` instead of a `TextureFormat` (Section 7.5) | Names the format of the narrower type, or converts with `ColourFormat::try_from` |
| `Buffer<T>` takes a `BufferElement`, and a generated struct is neither a `Value` nor a `VertexElement` (Section 8) | Writes the bound `BufferElement` in a function that is generic over any buffer |
| `Device::adapter_name` returns a `&str` instead of a `String` | Adds `to_owned` where it needs a `String` |
| `ErrorKind` has no kind `MissingFeature` (Section 10) | Matches `Unsupported` |
| The setters take a path as `impl Into<Cow<'a, str>>` (Section 9.1) | Dereferences a `&&str`. A literal, a `&str`, and a `String` need no change |

These changes of behaviour concern the errors:

- A file that cannot be read gives `Io`, and a name that a module lacks gives `NotFound`, where both gave `InvalidArgument`.
- An error of Slang holds the messages of Slang in its `Display` text and in `Error::diagnostics`, and has no `source()`, where the source held them.
- On the backend `wgpu`, a kernel with more storage buffers than the device allows is rejected alone with `InvalidArgument`, where the load failed with `Backend`. A dispatch with a buffer over the limit of a storage buffer gives `InvalidArgument` instead of `Backend`.
- The error for an unknown path lists the parameters of the kernel (Section 9.3).

The load of a module with a kernel and a global buffer of the shader record now fails with `ErrorKind::UnsupportedParameter`, where such a module could load in the release. A module with a kernel that uses a `RaytracingAccelerationStructure` failed to load with that kind in the release. On the backend `wgpu`, and on the backend `rhi` on a device without ray queries, the load succeeds and `Module::kernel` returns `ErrorKind::Unsupported` for that kernel, and on such a device of the backend `rhi` the load can fail with `ErrorKind::Compile` first (SOA-14, Section 6.6).

A program that matched `UnsupportedParameter` for such a kernel matches `Unsupported`, and `Compile` on the backend `rhi`. On the backend `rhi`, two errors of a dispatch have other texts, the rejection by slang-rhi and the missing parameter.

M15 adds the features `cuda`, `optix`, and `cpu` with `DeviceType` and `DeviceOptions::device_type`. A program that enables none of them needs no change (SLO-58 and SLO-59).

M16 adds calls of plain functions, tensors, and gradients (Section 5.7), which need no change of a program. One behaviour changes on the backend `wgpu`: `Device::new` requests the adapter's limits on the size of a buffer, on the size of a storage buffer, and on the number of storage buffers of one kernel, where the device had the defaults of wgpu (SLO-18). A program can then create buffers that failed with `InvalidArgument` before. On the backend `wgpu`, `Module::function` returns `Unsupported` for a module that `shader!` compiled (SLO-66).

The recorded Slang moved to `2026.23.1` after the release, so a build with `vendored` or `rhi` compiles a newer Slang, and a build with `rhi` on Linux no longer needs the Xlib headers.

The load of a module with a kernel that has a `Tuple` among its parameters now fails with `UnsupportedParameter`. Before, the load succeeded, and a call could set a field without a name only through a path that ends in a full stop, such as `p.`, which all fields of a tuple share.

A module with only vertex or ray tracing entry points still loads, but `RenderPipeline::new` fails with `UnsupportedParameter` for a vertex entry point with a global `Tuple`.

A module whose kernel uses a `ByteAddressBuffer` or a pointer failed to load with `UnsupportedParameter` before. It now loads where the device runs such a kernel, and elsewhere `Module::kernel` returns `Unsupported` for the kernels that Section 6.9 names.

M21 changes only programs written for `1.0.0` with a `DescriptorHandle` in a shader. The section "Changes from 1.0.0" of the documentation of `slango` lists the changes, and the same section of `slango-macros` lists those of the generated code.

The part of M20 in `slango` adds textures of other shapes, formats, and levels, which need no change of a program. Three behaviours change with it:

- A module whose kernel uses one of the textures or samplers that SLO-94 adds loads, where the load failed with `UnsupportedParameter`. On the backend `wgpu`, `Module::kernel` returns `Unsupported` for a kernel with a read-write texture.
- A `Depth32Float` texture can be bound to a parameter, which gave `InvalidArgument`. On the backend `wgpu`, only a kernel or a render pipeline that uses a `SamplerComparisonState` takes one, and any other still gives `InvalidArgument` (SLO-98).
- On the backend `wgpu`, `Device::new` requests three optional features of formats when the adapter offers them (SLO-98).

## 18. References

### 18.1. Normative References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.

### 18.2. Informative References

- [SLANG-SPIRV] The Slang project, "SPIR-V specific functionalities", `docs/user-guide/a2-01-spirv-target-specific.md` in Slang's source tree at the recorded commit, read on 2026-11-11.
- [SLANGPY] The Slang project, "SlangPy documentation", <https://slangpy.shader-slang.org/en/latest/>, read on 2026-11-11.
- [SLANGPY-SRC] The Slang project, "SlangPy" source code at version 0.43.1, `slangpy/core/function.py`, `slangpy/core/calldata.py`, `slangpy/core/generator.py`, `slangpy/slang/callshape.slang`, and `src/slangpy_ext/utils/slangpy.cpp`, <https://github.com/shader-slang/slangpy/tree/v0.43.1>, read on 2026-12-22. Section 3.15 names the later commits that it cites.
- [SLANGPY-222] Issue 222 of the shader-slang/slangpy repository on GitHub, <https://github.com/shader-slang/slangpy/issues/222>, read on 2026-12-22.
- [VULKANO-2540] Pull request 2540 of the vulkano-rs/vulkano repository on GitHub, <https://github.com/vulkano-rs/vulkano/pull/2540>, read on 2026-11-11.
- [WGPU-CHANGELOG] The wgpu project, "Changelog", <https://raw.githubusercontent.com/gfx-rs/wgpu/trunk/CHANGELOG.md>, read on 2026-11-11.

## Appendix A. Requirement Summary

This table lists every labelled requirement of this document with a one-line summary. SLO-35, a choice of backend for each device that the owner's decision 5 of Section 4.6 replaced, is retired, and its identifier is not reused.

| Label | Section | Summary |
| --- | --- | --- |
| SLO-1 | 4.1 | Depend on `slang-compiler` and `bitflags`, under the feature `wgpu` on wgpu 30 with `spirv` and `pollster`, under the feature `rhi` on `slang-rhi`, under the feature `neural` on `slang-src`, and on no other crate. |
| SLO-2 | 4.1 | No unsafe code, and every shader of the backend `wgpu` through the validated path. |
| SLO-3 | 5.1 | `Device`, `Module`, `Kernel`, and `Buffer<T>`, cheap to clone, holding their parents, created through options. |
| SLO-4 | 6 | wgpu types appear only in the public module `slango::wgpu_30`. |
| SLO-5 | 7.1 | `load_module` compiles on the calling thread, and on the backend `wgpu` releases every Slang object before it returns. |
| SLO-6 | 7.1 | The private layout snapshot holds only owned data and follows the walk rules of Section 3.3. |
| SLO-7 | 7.2 | A new global session for each load on the backend `wgpu`, and no hidden Slang state. |
| SLO-8 | 7.3 | Every shader module, layout, and pipeline is created at load, and any failure of a kernel fails the load, apart from a kernel with an acceleration structure, a feature of Section 6.9, or a number of storage buffers that the backend or the device cannot run, a generic kernel without a specialization, a kernel that uses two parameters with one path, and, on a device of the type `Cuda` or `Cpu`, a kernel that SLO-140 or `slang-rhi` refuses or for which the search of SLO-140 fails, which `Module::kernel` reports. |
| SLO-9 | 7.3 | A naga rejection is caught in an error scope and returned as `UnsupportedShader` with naga's text. |
| SLO-10 | 8 | The element types of a buffer bound to a kernel come from a sealed trait, each with a test of its stride. |
| SLO-11 | 8 | `Buffer::read` blocks until earlier dispatches finish and returns the elements. |
| SLO-12 | 9.2 | The value trait is sealed and checks each value against its reflected type before writing. |
| SLO-13 | 9.2 | Plain values are written at reflected offsets, never as Rust struct bytes. |
| SLO-14 | 9.3 | Names, presence, values, the strides and element types of buffers, devices, and workgroup limits are checked before dispatch. |
| SLO-15 | 9.3 | Remaining wgpu validation errors are caught in an error scope and returned as `Backend`. |
| SLO-16 | 10 | One `Error` type with the ten kinds of Section 10. |
| SLO-17 | 11 | The types that hold GPU objects, with those of ray tracing, of functions and tensors, of training, of linking, and of batches, and `Call`, `Draw`, `Trace`, and `FunctionCall` are neither `Send` nor `Sync` on every backend through a marker field, the other public types are both, and each trait is asserted. |
| SLO-18 | 12 | On the backend `wgpu`, request immediates and the features of SLO-98 when offered and the adapter's own limits of storage buffers and of the size of a buffer, and fail the load with `Unsupported` when a kernel needs immediates that the device lacks. |
| SLO-19 | 5.3 | `RenderPipeline`, `Texture`, and `Sampler`, cheap to clone, holding their device, with options for pipelines and samplers. |
| SLO-20 | 7.4 | The load records vertex and fragment entry points without creating their shader modules or failing on them. |
| SLO-21 | 7.4 | The walk records each vertex attribute with its path, location, type, and usage. |
| SLO-22 | 7.5 | A render pipeline is created inside error scopes and fails as a whole. |
| SLO-23 | 7.5 | `uniform` parameters of a render entry point give `UnsupportedParameter`, unless a record holds a rejection. |
| SLO-24 | 8.1 | The textures and samplers of SLO-94 are parameters of every stage, and every other kind, such as `Sampler2D`, is rejected. |
| SLO-25 | 8.2 | The sealed trait `VertexElement`, a subtrait of `BufferElement` like `Element`, covers packed vectors of 2, 3, and 4 components. |
| SLO-26 | 9.5 | A draw checks its parameters, attributes, targets, and counts before any work and reports `InvalidArgument`. |
| SLO-27 | 4.1 | Eight Cargo features, `wgpu`, `unstable-wgpu-30`, `rhi`, `cuda`, `optix`, `cpu`, `neural`, and `vendored`, of which only `wgpu` is on by default and `vendored` only forwards to `slang-compiler`. |
| SLO-28 | 4.3 | The default feature `wgpu` enables wgpu and `pollster`, exactly one backend feature gates the declarations of the crate root, and `unstable-wgpu-30` alone gates the module `slango::wgpu_30`. |
| SLO-29 | 4.3 | With neither `wgpu` nor `rhi`, or with both, the crate stops compiling with one `compile_error!` that names both features. |
| SLO-30 | 4.3 | Every member of the workspace that depends on `slango` names the backend feature that it builds with. |
| SLO-31 | 6 | Every item that names a type of wgpu is in `slango::wgpu_30`, behind the feature `unstable-wgpu-30`, off by default and exempt from semantic versioning. |
| SLO-32 | 5.5 | Public enumerations and structs with only public fields are `#[non_exhaustive]`, except those of `__private` and the argument types of SLO-123, which carry a lint exception. |
| SLO-33 | 4.7 | The feature `rhi` enables the optional `slang-rhi`, by path and exact version, and `vendored`, and the crate does not check the target. |
| SLO-34 | 6.1 | Each backend lives in one private module under the `cfg` of its feature, the public types hold the objects of the build's backend, and no trait or enumeration over backends exists. |
| SLO-36 | 6.3 | No public module that returns the objects of `slang-rhi`, and no other public item of `rhi` alone, except `IndirectPromise` and the indirect methods. |
| SLO-37 | 7.6 | A device of the backend `rhi` owns its global session, and each load creates its own session like the device session, walks its program, and keeps its Slang objects. |
| SLO-38 | 7.6 | The load on the backend `rhi` creates a shader program and a compute pipeline for each compute entry point and fails as a whole, with the exceptions of SLO-8. |
| SLO-39 | 9.6 | A dispatch on the backend `rhi` runs the checks of SLO-14 first and writes the byte images and arguments into the shader objects by parameter path. |
| SLO-40 | 8.3 | A buffer of the backend `rhi` is one buffer of `slang-rhi` with every usage of a call, a draw, and an indirect command, none for length zero, and `read` waits on the host. |
| SLO-41 | 7.7 | A render pipeline of the backend `rhi` runs the checks of Section 7.5 and of its semantics, streams, and addressing first, has the fixed-function state and options of `slango` and a stream for every declared attribute, and fails as a whole. |
| SLO-42 | 10 | The kind `Unsupported`, and one mapping of the errors of `slang-rhi` to the kinds of `slango`. |
| SLO-43 | 13.7 | Each `gpu` test runs on the build's backend through one helper, names the backend in a failure, and skips only under the `cfg` of `rhi` with a reason. |
| SLO-44 | 9.3 | One buffer bound to a read-only and to a read-write used parameter, or a vertex or index buffer of a draw also bound to a read-write parameter, gives `InvalidArgument` on both backends. |
| SLO-45 | 8.3 | On the backend `rhi`, `Texture::zeroed` and `Texture::new` fill a colour texture with zero bytes and clear a depth texture to 0. |
| SLO-46 | 7.1 | The walk records the reflected row stride of each matrix, and marshalling writes each row at it on both backends. |
| SLO-47 | 5.6 | The types and calls of ray tracing exist with one signature on both backends, and on the backend `wgpu` each call that would create or use a GPU object of ray tracing returns `Unsupported`. |
| SLO-48 | 8.4 | `Blas::new` checks its geometries of host data, with every index and box, then builds and submits one bottom-level structure from buffers that it writes itself. |
| SLO-49 | 8.4 | `Tlas::new` checks its instances, builds from an instance buffer, and returns a `Tlas` that keeps each named `Blas` alive. |
| SLO-50 | 8.4 | An update needs `allow_update` and the shape of the build, and on CUDA the same `Blas` at each position of a `Tlas`. It records a global barrier after itself. A compaction needs `allow_compaction`, waits, and returns a new value. A dispatch or a trace refuses a `Tlas` whose `Blas` was updated after its last build or update. |
| SLO-51 | 9.9 | The walk accepts a top-level structure as a binding, `tlas` binds one under the checks of SLO-14, and a render pipeline that uses one is refused. |
| SLO-52 | 7.8 | The load of the backend `rhi` records each ray tracing entry point with its global parameters, skips payloads and attributes, and rejects local parameters without failing the load. |
| SLO-53 | 7.8 | The builder of a ray tracing pipeline checks its lists, hit groups, and stated sizes, passes the recursion unchecked, merges the global bindings, and creates the pipeline and its table as a whole. |
| SLO-54 | 7.8 | Each pipeline owns one shader table in the order of its builder, whose positions are the indices of a shader. |
| SLO-55 | 9.8 | `trace` sets parameters by name, and `dispatch` checks them, the ray generation shader, and the limits, then dispatches and submits without waiting. |
| SLO-56 | 13.8 | Each `gpu` test of ray tracing takes its device through one helper that skips on a missing feature under ARCH-38 and fails without an adapter, and the backend `wgpu` asserts `Unsupported`. |
| SLO-57 | 13.9 | Example 6 renders the fixed scene in both modes, writes a PNG file, builds on the backend `rhi` only, and a `gpu` test checks its probe pixels. |
| SLO-58 | 4.9 | The features `cuda`, `optix`, and `cpu`, each off by default, imply `rhi` and forward to `slang-rhi`, and `optix` implies `cuda`. |
| SLO-59 | 6.7 | `DeviceType` with `Platform` by default and `Cuda` and `Cpu` behind their features chooses the device type of `slang-rhi`, and `optix_include_dir` reaches the device with `optix`. |
| SLO-60 | 6.7 | Rendering on CUDA and the CPU, textures, samplers, and the query of format support on the CPU, and a kernel with an acceleration structure on either give `Unsupported` before any call into `slang-rhi`. |
| SLO-61 | 7.9 | On CUDA and the CPU, the walk takes every binding as used without metadata, records render entry points as rejections without code, and the CPU load skips ray tracing entry points. |
| SLO-62 | 9.10 | The marshalling writes a `bool` in the width that the walk records, 1 byte or 4. |
| SLO-63 | 13.10 | Each `gpu` test of the CUDA device of `slango` and of the examples takes its device through one helper of its test binary that skips without a CUDA adapter under ARCH-39 unless `SLANG_RUST_REQUIRE_CUDA` is `1`, and passes the OptiX headers of `SLANG_RUST_OPTIX_INCLUDE_DIR`. |
| SLO-64 | 5.7 | `Function`, `FunctionCall`, `Tensor<T>`, and the sealed trait `TensorElement` exist on both backends with the same signatures, and SLO-17 covers the first three. |
| SLO-65 | 6.8 | On the backend `wgpu`, a `backward` kernel generates SPIR-V through Slang's GLSL route, and every other kernel on the direct route. |
| SLO-66 | 7.10 | The backend `wgpu` creates the Slang session of functions only at the first `Module::function`, from the source that the module keeps, so a module whose functions nobody asks for keeps no Slang object. |
| SLO-67 | 7.10 | `Module::function` finds the only candidate for a name that the module itself declares, by the identity of its declaration, checks its whole signature by reflection, and refuses what no call could serve, such as a `bool` that is not an `in` parameter. |
| SLO-68 | 7.11 | A module caches one generated kernel for each signature, whose key holds the state of every output that the kernel binds and no size, value, or rank of a result or cotangent. |
| SLO-69 | 7.12 | Generated code keeps to the reserved prefix `slango_` and to the constructs that its target runs, with loops for array dimensions and no array in its constant buffer whose innermost elements are not 16 bytes. |
| SLO-70 | 8.5 | Every element that a `Tensor<T>` can address lies in its buffer, and only a dimension of stride 0 repeats an element. |
| SLO-71 | 8.5 | A gradient has the shape and device of its tensor and another buffer, and a view applies to both. |
| SLO-72 | 9.11 | The call shape follows from the leading dimensions of the argument tensors by the broadcasting rules, before any code is generated, and a result matches it. |
| SLO-73 | 9.11 | A tensor that a call writes has a separate place for each element of the call and repeats no element along any dimension. |
| SLO-74 | 9.12 | A function call checks its arguments, shapes, and limits before it generates a kernel, with checked arithmetic, and checks the buffers of global parameters for aliasing once more after it. `evaluate` allocates its result only after every check has passed. On D3D12, a call on a module that declares or imports a global pointer fails with `Unsupported` first. |
| SLO-75 | 9.13 | `backward` reads the cotangent of the return value from `cotangent`, which does not shape the call, and those of `out` and `inout` arguments from their gradients. It adds to the gradients of `in` arguments, replaces those of `inout` arguments, and writes no primal value. |
| SLO-76 | 9.13 | Gradients of `in` arguments accumulate without an optional device feature: on a GPU, through a compare-exchange loop, after a merge within each thread group for each gradient that fits the bound on groupshared memory, and on host-callable code, through a plain addition. |
| SLO-77 | 13.11 | One set of `gpu` tests with checked values covers functions, broadcasting, and gradients on every backend and device type. |
| SLO-78 | 6.8 | The crate-level documentation states the failures of functions and gradients that give no error or a surprising one. |
| SLO-79 | 8.5 | `Tensor::write` and `Tensor::fill` change the elements of a view in place, in queue order, and create no tensor and no buffer. `write` makes one write for each contiguous run, and `fill` cuts each run into writes of at most 1 MiB. |
| SLO-80 | 5.8 | `Adam`, `AdamOptions`, `CooperativeVectorMatrix`, `CooperativeVectorMatrixLayout`, and `CooperativeVectorSupport` exist on both backends with the same signatures, and `Adam` keeps its parameters, moments, and step count. |
| SLO-81 | 9.14 | `Adam::step` updates each parameter and clears its gradient in one dispatch of one elementwise kernel, on every backend. |
| SLO-82 | 9.15 | `Call::gradient` binds the gradient of a tensor to an `RWStructuredBuffer<uint>`, the one exception to the exact check of the element type. |
| SLO-83 | 8.6 | On Vulkan, the load refuses a kernel whose combination of cooperative vectors the device does not list, or that trains on a device without that feature, before it creates the pipeline, and every render and ray tracing entry point that uses cooperative vectors. The backend `wgpu` refuses such a vertex or fragment entry point too. |
| SLO-84 | 8.6 | `load` and `store` convert between a `Tensor<f32>` and a cooperative matrix on the GPU, in queue order. |
| SLO-85 | 4.11 | The feature `neural` implies `rhi`, and a build script joins `slang.neural` from the tree of `slang-src` into `OUT_DIR`, with no copy checked in. |
| SLO-86 | 7.13 | `DeviceOptions::neural` turns on the experimental features of Slang and loads the embedded module in each load except that of the kernel of `Adam`, and D3D12 refuses it. |
| SLO-87 | 9.15 | `Call::address` writes the address of a buffer into a pointer parameter on Vulkan, CUDA, and the CPU, refuses a buffer smaller than one value of the pointee, keeps the buffer alive until the submission, and orders the pass with global barriers. |
| SLO-88 | 13.12 | Example 9 fits a network to a function in a plain and a cooperative mode and fails when the loss stays above a bound. |
| SLO-89 | 13.13 | Each `gpu` test of cooperative vectors takes its device through one helper that skips under ARCH-40 unless `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is `1`. |
| SLO-90 | 8.1.1 | `Texture::new` and `Texture::from_data` create a texture of any of five shapes from `TextureOptions`, check it first, and leave no undefined contents. |
| SLO-91 | 8.1.2 | The sealed trait `TextureElement` types the data of a texture, and `from_data`, `write_level`, and `read_level` check its kind, size, and length. |
| SLO-92 | 8.1.3 | `Texture::level` returns a handle of one mip level, which a program binds, reads, writes, and draws into like any texture. |
| SLO-93 | 8.1.3 | `generate_mip_levels` fills each level from the level before it with a linear filter, succeeds for every texture with one level, and returns `Unsupported` where a draw or a kernel cannot. |
| SLO-94 | 8.1.4 | The walk accepts textures of five shapes and three numeric kinds, read-write textures of three shapes, and both kinds of samplers, and records what the checks of a call need. |
| SLO-95 | 9.3 | A texture or a sampler that does not match its parameter gives `InvalidArgument`, and so does a used sampler when it can sample none of the used read-only textures. |
| SLO-96 | 9.3 | One mip level bound to a read-only and to a read-write parameter, both used, gives `InvalidArgument`. |
| SLO-97 | 8.1.5 | `SamplerOptions` has a mip filter, an anisotropy, a range of levels, and a comparison, and `Sampler::new` checks them and refuses an anisotropy above 1 on the backend `rhi`. |
| SLO-98 | 8.1.6 | The backend `wgpu` refuses read-write textures, requests the optional features of formats that the adapter offers, and builds each layout entry from the reflected parameter. |
| SLO-99 | 13.14 | The `gpu` tests of M20 compare exact values on both backends, with a tolerance only for blended ones, and skip a missing format with a printed line. |
| SLO-100 | 5.10 | `LinkSession`, `LinkModule`, and the link options exist on both backends, and a link returns an ordinary `Module`. |
| SLO-101 | 7.14 | A link session holds one Slang session with the settings of a load on its device until its last handle is dropped. |
| SLO-102 | 7.14 | A name that the session holds, also through an import, returns the same module for the same text and fails with `InvalidArgument` for another. A refusal by Slang for any other reason gives `Compile` with its messages for that text. |
| SLO-103 | 7.15 | A link composes exactly the listed modules in their order, and refuses an empty list, a module of another session, and a module listed twice. |
| SLO-104 | 7.15 | A type name is looked up in each listed module on its own, and two different types of one name are refused. |
| SLO-105 | 7.15 | Specializations, global arguments, and entry point names are checked before code is generated. An entry point that uses two parameters with one path, or a linked one that uses one of several global parameters with one name, is a rejected record of the kind `InvalidArgument`. |
| SLO-106 | 7.15 | A generic entry point without a specialization is a rejected record of the kind `InvalidArgument` and fails no load or link. |
| SLO-107 | 7.15 | Two type conformances to one interface with one explicit identifier are refused, and the documentation states what an unknown identifier does. |
| SLO-108 | 7.16 | The walk reads the name override of an entry point, and only the backend `wgpu` sets `vulkan_use_entry_point_name`. |
| SLO-109 | 7.15 | A link session returns the same `Module` for an equal link. |
| SLO-110 | 5.11 | `ResourceTable`, `BindlessLimits`, and the generic `Handle<R>` with its aliases exist on both backends with the same signatures. |
| SLO-111 | 6.11 | `Device::supports_bindless` reports the feature. Without it, `ResourceTable::new` fails with `Unsupported`, and only the kernels and pipelines that use the bindless heap are refused. |
| SLO-112 | 8.9 | A `ResourceTable` holds a clone of each entry, removes none, and refuses what the table of `slang-rhi` refuses. A resource added again with the same access gives the handle of the existing entry, and each mip level counts as a resource of its own. |
| SLO-113 | 8.9 | A handle holds its native value and its table, is an `Element` of 8 bytes with the alignment 4, and cannot be built from a number. |
| SLO-114 | 8.9 | `Buffer::from_slice` and `Buffer::write` give each handle and its offset to `slang-rhi`, which records and checks them, and refuse a handle that `Buffer::read` returned. A call that could write the buffer from a shader clears the record. |
| SLO-115 | 9.17 | The check of the element type compares handles exactly, at any depth of a structure or an array, and finds them by the declared type. An entry point that uses the bindless heap and a parameter that can hide a handle, also behind a pointer, gives `UnsupportedParameter`. `slang-rhi` checks the target of a handle. |
| SLO-116 | 9.17 | `resources` attaches one or more tables to a call, and code that uses the bindless heap needs one, without a `Tlas` in a draw or in a kernel on a device without ray queries. |
| SLO-117 | 9.17 | `handle` sets a `DescriptorHandle` parameter from a table of the call. When the code uses the bindless heap, `set` cannot, every declared handle must be set, and one argument sets the handles of its path in every block. A call is refused when its code uses the block of an array of handles that `slango` cannot write. |
| SLO-118 | 9.17 | The check for one buffer or mip level in two uses that need different states also counts the entries of the tables of the call, and refuses an entry that is also given by address. |
| SLO-119 | 13.17 | Each `gpu` test of bindless resources takes its device through one helper that skips without the feature under ARCH-62 unless `SLANG_RUST_REQUIRE_BINDLESS` is `1`. |
| SLO-120 | 5.9 | The types and methods of batches exist on both backends with the same signatures, and `Device::batch` returns `Unsupported` on `wgpu`. The indirect methods take an `IndirectPromise` and exist only with the feature `rhi`. |
| SLO-121 | 9.16 | A recorded command runs the checks and the recording code of its single call, and the commands of a batch take effect in order, except for the writes by address and the draws into one target that RKB-19 and RKB-139 leave unordered. |
| SLO-122 | 9.16 | A batch of another device is refused, a failed check leaves the batch usable, and a failure of `slang-rhi` makes every later call on it fail. A resource table stays attached for the later commands, and a conflict with it gives `InvalidArgument`. |
| SLO-123 | 9.16 | An indirect command reads one element of an argument buffer of any element type with the layout of the arguments, which it uses in no other way except as a read-only entry of a table, and an `IndirectPromise` of the caller covers the values. |
| SLO-124 | 9.16 | Each batch signals the next value of the one fence of its device, and `Submission` reads the current value of that fence to report progress, never as proof for soundness. |
| SLO-125 | 9.16 | `read_back` records a copy, and `try_read` returns `None` without a wait until the submission has finished. For a buffer without elements, it returns an empty vector at once. |
| SLO-126 | 9.16 | `time` writes a timestamp on each side of its closure, and `elapsed` converts the difference with 128-bit arithmetic into a `Duration`. |
| SLO-127 | 9.16 | `debug_group` ends its group whether its closure succeeds, fails, or panics, and refuses a name with a NUL byte, a colour value outside 0 to 1, and a closure that leaves another batch in place. On Vulkan, it has an effect only with `DeviceOptions::debug_labels`. |
| SLO-128 | 9.16 | Every call that does not take the batch takes effect before every command of a batch that is still open. |
| SLO-129 | 6.10 | A table states what each backend and device type offers, and `slango` returns each `Unsupported` itself. |
| SLO-130 | 8.8 | `RayTracingSupport` reports spheres, linear swept spheres, and opacity micromaps, and each use without its feature fails with `Unsupported`. |
| SLO-131 | 8.8.1 | `BlasGeometry::spheres` takes centres and radii from host data, which `slang-rhi` checks. |
| SLO-132 | 8.8.1 | `BlasGeometry::linear_swept_spheres` takes vertices, radii, indices, a mode, and end caps, which `slang-rhi` checks, with the limits of OptiX on CUDA. |
| SLO-133 | 8.8.2 | `BlasGeometry::with_opacity_micromap` takes packed opacity values and one index for each triangle from host data, with levels up to the bound of the device type, and the geometry is not opaque. |
| SLO-134 | 8.8.2 | `Blas::new` builds the micromap before the structure, and an update keeps the micromap of the build. |
| SLO-135 | 8.8.2 | `InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE` makes an instance read a 4-state micromap as a 2-state one. |
| SLO-136 | 8.8.3 | `RayTracingPipelineBuilder::flags` states which of the new geometries a pipeline traces. |
| SLO-137 | 8.8.3 | `RayTracingPipelineBuilder::built_in_intersection` gives a hit group the intersection of spheres or linear swept spheres. |
| SLO-138 | 8.8.3 | A trace fails with `InvalidArgument` when a `Blas` of a bound `Tlas`, or of one in a table that the code can reach, needs a flag that the pipeline lacks. |
| SLO-139 | 8.8.4 | Each `gpu` test of M23 names the features that it needs to the helper of its device. Without one, it skips under ARCH-82 on Vulkan and D3D12, and on OptiX it fails when `SLANG_RUST_REQUIRE_RAY_TRACING` is `1`. |
| SLO-140 | 7.9 | On a device of the type `Cuda` or `Cpu`, a kernel, a function, or a ray tracing entry point with a parameter that RHI-110 refuses gives `UnsupportedParameter`, while the load succeeds and generates no code for it. |
