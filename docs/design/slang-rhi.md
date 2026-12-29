# `slang-rhi` Design

| Field | Value |
| --- | --- |
| Status | Draft |
| Date | 2026-12-29 |
| Applies to | `crates/slang-rhi` |

## Abstract

This document specifies `slang-rhi`, the safe Rust crate over the raw bindings of `slang-rhi-sys`, in the scope of milestone M9: the path of one compute dispatch. A program lists the adapters of a backend, opens a device with a global session of `slang-compiler`, creates a shader program from a linked Slang program of the device's session and a compute pipeline from it, creates buffers, encodes a compute pass that binds parameters by name and dispatches, submits the work, and reads a buffer back. The document defines the ownership of every object, the borrows that turn the unowned pointers of slang-rhi into lifetimes, the checks that keep a safe call within valid use of the graphics API, the errors, the threading rules that follow from slang-rhi documenting none, the guards around calls into native code, the tests, and the additions of M10. M10 adds what the backend `rhi` of `slango` needs, in two phases: sessions of their own that reproduce the device session, the objects of constant buffers and parameter blocks, and the limits of a device for compute, and then textures, samplers, render pipelines, render passes, and the reading of textures for rendering. M14 adds the ray tracing that `slango` needs: acceleration structures of triangles, boxes, and instances with their build, update, and compaction, ray tracing pipelines with hit groups, shader tables, the ray tracing pass, and the binding of a top-level structure for ray queries. M15 adds the opt-in device types CUDA, with ray tracing through OptiX, and the CPU, behind Cargo features, with the compile target of each, the directory of the OptiX headers as a device option, the reading of a limit that a device does not report, the refusal of what a device type does not offer, and the instance record of OptiX. M16 adds the upload of data into an existing buffer. M17 adds what the neural primitives of `slango` need: cooperative vectors with the conversion of their matrices, the address of a buffer as a shader parameter, and a compile session with the experimental features of Slang. M20 adds textures of every shape but one-dimensional and multisample ones, with mip levels, views, high dynamic range and integer formats, writes from a shader, the query of format support, and the remaining settings of samplers. M21 adds bindless resources: a table that issues descriptor handles, its attachment to a command encoder, and a handle as a shader parameter. M22 adds fences, which let a program follow its submissions and wait for one of them, dispatches and draws whose arguments the device writes, timestamps, read-back without a wait, and debug groups. M23 adds spheres, linear swept spheres, and opacity micromaps to acceleration structures, with the pipeline flags that a trace of them needs.

## 1. Introduction

### 1.1. Problem

The raw bindings of `slang-rhi-sys` require a caller to count references, to keep the owner of every unowned pointer alive, to build parameter bindings whose fields hold references, and to decide which objects may be used from which threads, while slang-rhi documents almost none of these rules (Section 3.3 of `docs/design/slang-rhi-sys.md`). A mistake is undefined behaviour that a test on one driver may not show.

### 1.2. Purpose

`slang-rhi` gives Rust users a safe API for the compute path of slang-rhi, and from M10 for the draws that `slango` needs, built on `slang-compiler` for everything that concerns Slang. The `rhi` backend of `slango` in M10 builds on it (Section 15.13 of the architecture design).

This document implements the part of Section 15.12 of the architecture design that concerns `slang-rhi`, within the owner's decisions of Section 4.1 of `docs/design/slang-rhi-sys.md`. It answers Q-16 of the architecture design for this crate (Section 14.5).

### 1.3. Audience

The primary readers are the coding agents that implement the crate and the `rhi` backend of `slango`. The secondary readers are the reviewers of those changes and the owner. A reader is expected to know Rust and the ownership model of `docs/design/slang-compiler.md`, but not slang-rhi.

### 1.4. Scope

This document covers the crate and its dependencies, the ownership model, the public API of the compute path, of the rendering phase of M10, of the ray tracing of M14, of the CUDA and CPU device types of M15, of the upload into a buffer of M16, of the cooperative vectors and device addresses of M17, of the textures of M20, of the bindless resources of M21, of the commands and synchronization of M22, and of the spheres, swept spheres, and opacity micromaps of M23, errors, threading, the guards around calls into native code, the soundness invariants, the tests, the crate documentation, and the security and operational considerations.

### 1.5. Non-Goals

This document does not cover, in M9:

- Rendering, textures, samplers, fences, mapped buffers, copy commands, and every other part of the API of slang-rhi that the compute path does not need. Section 11 adds the parts that later milestones need.
- Backends other than Vulkan on Linux and D3D12 on Windows, which follow the platforms of Section 7 of `docs/design/slang-rhi-sys.md`, apart from the CUDA and CPU device types that M15 adds behind features (Section 11.6).
- A version of the API whose types are `Send` or `Sync`, which slang-rhi's missing threading rules forbid (Section 7).
- The raw bindings and the native build, which `docs/design/slang-rhi-sys.md` specifies.

## 2. Requirements Language

Best Current Practice (BCP) 14 defines the key words in this section.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

### 2.1. Terminology

This document uses the terms that these documents define:

- Section 2.2 of `docs/writing-documentation.md`, such as agent, role, and user.
- Section 2.2 of `docs/rust-coding-standards.md`, such as interface, interface pointer, result code, and safe crate.
- Section 2.1 of `docs/design/architecture.md`, such as adapter, buffer, compute dispatch, compute kernel, device, global session, lavapipe, session, and slang-rhi.
- Section 2.1 of `docs/design/slang-compiler.md`, such as Slang call guard and wrapper.
- Section 2.1 of `docs/design/slang-rhi-sys.md`, such as backend.

This document calls those files the writing guide, the coding standard, the architecture design, the `slang-compiler` design, and the sys design. It adds these terms:

- abort guard: The crate-private function of this crate that runs one call into native code and aborts the process when a C++ exception reaches it, as FFI-7 of the coding standard requires (Section 8.1).
- command buffer: A recorded list of GPU commands that a queue executes.
- command encoder: The object that records commands into a command buffer.
- compute pass: The part of a command encoder in which compute pipelines are bound and dispatched.
- compute pipeline: A GPU object that holds a compiled compute shader.
- cooperative vector: A vector of a shader whose product with a matrix in a buffer the device computes with dedicated hardware. Its matrix is in one of four layouts, two of which, `InferencingOptimal` and `TrainingOptimal`, only the device knows.
- debug callback: The object through which slang-rhi reports its own messages, those of its debug device among them, and the messages of the driver and of Slang (Section 3.3 of the sys design). Section 3 states when it reports those of a validation layer.
- debug group: A named range of the commands of a command encoder, which a tool that captures or validates a frame shows under its name.
- debug device: The layer of slang-rhi that wraps a device when `DeviceDesc::enableValidation` is set and checks each call into slang-rhi against slang-rhi's own rules (`src/rhi.cpp:341-356`). It is not a validation layer of the graphics API.
- descriptor handle: A value of 8 bytes with which a shader names a resource of the bindless heap, the Slang type `DescriptorHandle<T>`.
- fence: An object of a device that holds a 64-bit value. A submission signals a fence, which raises its value once the work of the submission has finished, and the host or a later submission waits until the fence reaches a value. On Vulkan, a fence of slang-rhi is a timeline semaphore and not a `VkFence`.
- indirect command: A dispatch or a draw whose counts the device reads from a buffer, the argument buffer, when it runs the command.
- linear swept sphere: The solid that a sphere covers when it moves along a segment while its radius changes linearly. It is a primitive for hair and curves.
- opacity micromap: A GPU object that gives the opacity of small parts of a triangle, so that a ray can pass or hit a part without an any-hit entry point. Each of its entries covers one triangle, which the subdivision level `n` divides into 4^`n` micro-triangles. The 2-state format stores transparent or opaque for each micro-triangle, and the 4-state format can also store that the state is unknown, which leaves the decision to the any-hit entry point.
- per-thread guard: The crate-private mark of this crate that records, for each thread, whether a call of the crate into slang-rhi is in progress on it (Section 8.2).
- queue: The object of a device that executes command buffers.
- read-back: A copy of a range of a buffer into memory that the host can map, which a program reads once the submission of the copy has finished.
- record of a buffer: What this crate knows about the descriptor handles in the contents of a buffer (RHI-83).
- resource table: The object of this crate that keeps resources alive and issues their descriptor handles (Section 11.11.3).
- root shader object: The shader object that holds the global parameters of the program of a bound pipeline.
- shader object: The slang-rhi object that holds the values and resources of the parameters of a program or of one of its entry points.
- shader offset: The position of a parameter in a shader object, made of a byte offset of uniform data, a binding range index, and an index in the array of that range.
- shader program: The slang-rhi object that holds a linked Slang program for a device.
- timestamp: A count of the clock of the device, which a command writes into a slot of a pool when the device reaches it.
- valid use: The conditions that the specification of the graphics API places on each call, such as the valid usage rules of Vulkan. A call that breaks one has undefined behaviour by that specification.

## 3. Facts

This section is non-normative. Section 3 of the sys design states the facts about slang-rhi on which this design relies, and this section adds the facts of the compute path, of rendering, of ray tracing, and of the commands and synchronization of M22. Section 11.13.1 holds the facts of M23.

Paths are in the slang-rhi tree of the sys design. Unless a citation says otherwise, its line numbers are those of the slang-rhi in the tree of the Slang commit `c7954ebd1f1984ad2bfde15f76248db41dc34aa3`, and the same code can sit on other lines of the recorded slang-rhi.

The path of one compute dispatch is the one of `tests/test-compute-trivial.cpp:6-45`. It creates a device, takes the Slang session of the device with `IDevice::getSlangSession` (`include/slang-rhi.h:3401`), loads and links a program there, creates a shader program (`:3618`) and a compute pipeline (`:3656`), creates buffers (`:3456`), takes a queue (`:3555`) and a command encoder (`:2862`), begins a compute pass (`:2608`), binds the pipeline, which returns the root shader object (`:2528`), sets the parameters, dispatches (`:2531`), ends the pass (`:2496`), finishes the encoder (`:2769`), submits (`:2886`), waits (`:2902`), and reads the result (`:3704`).

Every descriptor on that path is passed by `const` reference, and no method on it takes an aggregate by value. `ShaderOffset` holds three `uint32_t` (`:1655`). `IShaderObject` sets data by `setData(const ShaderOffset&, const void*, Size)` and a resource by `setBinding(const ShaderOffset&, const Binding&)` (`:1750`, `:1753`), and offers no lookup by name. The helper `ShaderCursor` finds a field by name through the reflection of the element type layout of the object: `findFieldIndexByName`, the field's uniform offset, and `getFieldBindingRangeOffset` (`include/slang-rhi/shader-cursor.h:87`, `:169-194`). When a lookup at the root fails, `ShaderCursor` also searches the entry points (`include/slang-rhi/shader-cursor.h:245-262`).

The element type layout of a root shader object is the struct of the global parameters of the program, unwrapped from its container (`src/shader-object.h:132-166`, `src/vulkan/vk-shader-object-layout.cpp:901-903`). `ShaderObject::setData` clamps a size that runs past the uniform data of the object on purpose (`src/shader-object.cpp:67-72`).

`createShaderProgram` takes an optional out-parameter for diagnostics (`:3618`), which the Vulkan backend never fills (`src/vulkan/vk-device.cpp:2521-2538`). Code generation reports the errors of Slang only through the debug callback (`src/shader.cpp:200-207`). slang-rhi reports other messages through the debug callback of the device, from the calling thread or from a thread of the driver (`docs/error-handling.md:39-63`). A device whose `DeviceDesc::debugCallback` is null gets the static `NullDebugCallback`, which drops every message (`src/device.cpp:493`, `src/device.h:139-158`).

`ShaderProgram::compileShaders` holds a `std::mutex` while it compiles (`src/shader.cpp:113`), and the debug callback runs while that mutex is held. A second lock of a `std::mutex` by the thread that holds it is undefined behaviour.

slang-rhi checks the arguments of a call against the rules of the graphics API only in its debug device. Without the debug device, it passes them to the driver unchecked. The validation layer of Vulkan, which checks valid use, is turned on only through `IRHI::enableDebugLayers` (`src/vulkan/vk-device.cpp:382-449`), which affects the whole process and cannot be turned off again.

The recorded slang-rhi registers a callback for the messages of the Khronos validation layer or of the D3D12 debug layer in two cases only: when its own option for these layers is on, or, on Vulkan, when `DeviceDesc::enableRayTracingValidation` is set (`src/vulkan/vk-device.cpp:515-534`, `src/d3d12/d3d12-device.cpp:553-617`). The crate sets neither, so the messages of a layer that the environment turns on do not reach the debug callback.

slang-rhi would report such messages with the source `Driver` (`src/vulkan/vk-device.cpp:275`, `src/d3d12/d3d12-device.cpp:270`). It gives the source `Layer` only to its own messages, which come from the debug device (`src/debug-layer/debug-helper-functions.h:62`) and, without it, from the code of its backends (such as `src/vulkan/vk-shader-object-layout.cpp:24-28`).

The `IRHI` instance is one object of the process, which any thread reaches through `rhiGetInstance`, and slang-rhi documents no threading rule for it (Section 3.3 of the sys design).

A device whose `SlangDesc::slangGlobalSession` is null creates a global session of its own (Section 3.3 of the sys design), and that session has no loader of `slang-glslang-sys`. A C++ program outside the repository, linked against the vendored Slang and slang-rhi, created such a device and compiled a compute shader through `IDevice::getSlangSession`. Its debug callback received `error[E00100]: failed to load downstream compiler 'spirv-opt'` with `note[E99996]: failed to load dynamic library 'slang-glslang-<version>'`, with the version of Slang in the name, and the SPIR-V, which was not optimized, still ran and gave the expected results.

The device's session has exactly one target, the device's compile target, with `forceGLSLScalarBufferLayout` set whatever the format of the target, DXIL included (`src/slang-context.h:78-92`, `:87`), and slang-rhi generates the code of a program for the target at index 0 of the program's session (`src/shader.cpp:150-156`).

A native shader program holds the Slang session of its program through its root shader object layout, whose field `ShaderObjectLayout::m_slangSession` (`src/shader-object.h:128`) is set from the program's session (`src/shader-object.cpp:18-25`), and `createShaderProgram` creates that layout at once (`src/vulkan/vk-device.cpp:2520-2534`, `src/d3d12/d3d12-device.cpp:1795-1801`). A pipeline, a shader object, or a deferred compilation therefore keeps the session alive after every Rust value that held it is dropped. A Slang component type holds only a raw pointer to its linkage (`source/slang/slang-linkable.h:416` of the Slang tree), so without that native reference every Rust object made from a program would have to hold the session.

When a root shader object is created, `ShaderObject::init` creates one object for each binding of each range of sub-objects that has a layout, recursively (`src/shader-object.cpp:515-547`). The layouts give a sub-object index to the ranges of the binding types `ConstantBuffer`, `ParameterBlock`, and `ExistentialValue` (`src/vulkan/vk-shader-object-layout.cpp:334-340`, `src/d3d12/d3d12-shader-object-layout.cpp:148-154`), and a range of `ExistentialValue` has no layout and gets no object, so its entry stays null (`src/shader-object.cpp:527-532`). `getObject` indexes the objects with no check of the kind of the range or of the array index (`src/shader-object.cpp:121-130`).

A `[vk::push_constant]` buffer gives a range of the binding type `PushConstant`, to which the layouts of the recorded slang-rhi give a sub-object index on Vulkan as well (`src/vulkan/vk-shader-object-layout.cpp:368-376` of the recorded slang-rhi). A `cbuffer` and a `ConstantBuffer` both reflect as the binding type `CONSTANT_BUFFER`.

`createDevice` creates the device session from `DeviceDesc::slang`, which the crate leaves at its defaults apart from the global session (`include/slang-rhi.h:3224-3247`), and from the arguments of each backend (`src/slang-context.h:17-94`):

- The matrix layout is row-major, the default of `SlangDesc` (`include/slang-rhi.h:3229`), and the session has no search path.
- The one macro is `__VULKAN__` on Vulkan and `__D3D12__` on D3D12, each with the value `1` (`src/vulkan/vk-device.cpp:1809`, `src/d3d12/d3d12-device.cpp:1239`).
- The session options hold one `Capability` entry for each capability of the device, in ascending order, with the name from `IRHI::getCapabilityName` and the identifier from `IGlobalSession::findCapability` (`src/slang-context.h:52-66`, `src/device.cpp:523-534`, `src/rhi.cpp:271-279`). The capabilities are final before the session is created on both backends (`src/vulkan/vk-device.cpp:1658-1661`, `src/d3d12/d3d12-device.cpp:839-1215`).
- The target is SPIR-V with no profile on Vulkan (`src/vulkan/vk-device.cpp:1804-1810`). On D3D12, it is DXIL with the profile of the highest known shader model of the device from 6.0 up, for which slang-rhi reports a feature `SM_6_0` to `SM_6_10` for each known shader model at or below it, and DXBC below shader model 6.0 (`src/d3d12/d3d12-device.cpp:45-71`, `:1205-1240`).
- The floating-point mode, the line directive mode, and the target flags are the defaults (`src/slang-context.h:84-86`). slang-rhi does not pass `SlangDesc::optimizationLevel` to the session.

The facts that the checks of the buffers and of the dispatch rely on are these:

- `createBuffer` maps each flag of `BufferUsage` to a Vulkan buffer usage bit (`src/vulkan/vk-utils.cpp:479-494`). `ShaderResource` and `UnorderedAccess` both give `STORAGE_BUFFER`, and `ConstantBuffer` gives only `UNIFORM_BUFFER`. `AccelerationStructure`, `AccelerationStructureBuildInput`, and `ShaderTable` map to bits of extensions, and `Shared` to external memory (`src/vulkan/vk-buffer.cpp:424-434`), which a plain compute device need not enable.
- `createBuffer` adds `TRANSFER_DST` itself when initial data is given (`src/vulkan/vk-buffer.cpp:408-411`). The memory types `Upload` and `ReadBack`, and the usage `ConstantBuffer`, select host-visible coherent memory, into which initial data is copied through a mapping, and `DeviceLocal` memory receives initial data through a staging copy (`src/vulkan/vk-buffer.cpp:413-421`, `:443-460`). A memory type that the device lacks makes the call fail.
- `readBuffer` copies with `vkCmdCopyBuffer` for every memory type (`src/vulkan/vk-device.cpp:1869-1918`), which needs `TRANSFER_SRC` on the buffer.
- A command buffer that the queue has run is recycled by slang-rhi for a later encoder (`src/vulkan/vk-command.cpp:1912-1937`), and the queue keeps its own reference to each command buffer in flight (`src/vulkan/vk-command.cpp:1996-2003`).
- `DeviceInfo::limits.maxComputeDispatchThreadGroups` holds the Vulkan limit `maxComputeWorkGroupCount` (`src/vulkan/vk-device.cpp:1613-1615`), and `maxTextureDimension2D`, `maxVertexStreams`, and `maxVertexInputElements` also come from the driver (`:1599-1615`).
- `DeviceInfo::limits.maxBufferSize` is 2 GiB on both backends, a value that slang-rhi assumes and does not ask the device for (`src/vulkan/vk-device.cpp:1597`, `src/d3d12/d3d12-device.cpp:796`).
- With the linking style `SingleProgram` and no separate entry points, `ShaderProgram::_isSpecializable` checks the specialization parameter count of the global scope (`src/shader.h:132-146`). For a specializable program, `createComputePipeline` creates a virtual pipeline whose code slang-rhi generates at the first dispatch (`src/device.cpp:758-764`, `src/pipeline-resolver.cpp:96-106`).
- The Vulkan backend of `createComputePipeline` asserts that the program has an entry point, and the failed assertion aborts the process (`src/vulkan/vk-pipeline.cpp:836`, Section 3.3 of the sys design).

The D3D12 backend differs from the Vulkan backend on the compute path in these facts, which a reading of the D3D12 backend established:

- On the heaps of the memory types `Upload` and `ReadBack`, `createBuffer` clears the resource flags, which drops `ALLOW_UNORDERED_ACCESS` (`src/d3d12/d3d12-device.cpp:1311-1324`). A buffer with `UnorderedAccess` in such memory is then created, and a later unordered access view of it is not valid use of D3D12.
- `createBuffer` asserts that a `ReadBack` buffer gets no initial data, and the assertion is compiled into every build type and aborts the process (`src/d3d12/d3d12-device.cpp:1314`).
- On D3D12, slang-rhi creates a `ReadBack` buffer only with the state of a copy destination, so a `ReadBack` buffer with `CopySource` fails at creation, and `readBuffer` cannot read any `ReadBack` buffer that the crate can create. The call fails with an error.
- `readBuffer` copies a buffer in another memory type into a staging buffer in `ReadBack` memory and needs no usage flag of the buffer (`src/d3d12/d3d12-device.cpp:1739-1765`). It records no transition of the source buffer into the copy source state. Whether that breaks valid use of D3D12, or the implicit promotion of a buffer from the common state covers it, is not verified.
- slang-rhi never transitions a buffer in `Upload` or `ReadBack` memory (`src/core/state-tracking.h:41-46`).
- A buffer parameter without a bound buffer gets a null descriptor, which reads zeros and drops writes (`src/d3d12/d3d12-shader-object.cpp:456-459`).
- `DeviceInfo::limits.maxComputeDispatchThreadGroups` is 65535 along each axis, the limit of D3D12 (`src/d3d12/d3d12-device.cpp:812-814`), and `maxTextureDimension2D`, `maxVertexStreams`, and `maxVertexInputElements` are the constants of the API as well, 16384, 32, and 32 (`:798-814`).
- On a device of shader model 6 or later, which WARP is, the device compiles every program to DXIL through Slang, which loads `dxcompiler.dll` (Section 7.3 of the sys design). The crate forces no target, and the device's session holds the DXIL target that slang-rhi chose.

The raw types of the compute path in `slang-rhi-sys` have these shapes (RSYS-10 of the sys design), and a `gpu` test of that crate runs the whole compute path through them (Section 9 of the sys design):

- `DeviceDesc`, `BufferDesc`, `SubmitDesc`, and the other descriptors of the compute path implement `Default` with the C++ defaults, so the crate writes `..T::default()` for every field that it does not set. The default `cudaStream` of `SubmitDesc` is `kInvalidCUDAStream`.
- `Binding` holds its two resources as the raw pointers `resource` and `resource2` of type `*mut IResource`, and the range in a field of an anonymous union. slang-rhi adds its own references during `setBinding`, so the crate keeps its own reference through the call (Section 6.7).
- The struct constant `kEntireBuffer` has no binding, so the crate writes the range of a whole buffer itself, as an offset of 0 and a size of `u64::MAX`.
- `ShaderOffset` is a plain record of three `u32` fields.
- The methods of the placeholder slots have no thunk, except those that Section 6.5 of the sys design wraps. No placeholder slot is on the compute path.

The rendering phase of Section 11.2 relies on these facts of both backends, read in the source unless a test is named:

- `ITexture::getDefaultView` returns its view with a reference added (`src/vulkan/vk-texture.cpp:112-122`, `src/d3d12/d3d12-texture.cpp:91-101`).
- `beginRenderPass` copies the attachments of its descriptor and retains their views (`src/command-list.cpp:84-101`). `IRenderPassEncoder::setRenderState` retains the vertex and index buffers, `bindPipeline` creates a new root shader object on each call, and each draw writes the render state that was set last (`src/command-buffer.cpp:26-97`).
- `uploadTextureData` copies, for each row, the smaller of the row pitch of the source and of the staging memory (`src/command-buffer.cpp:578-660`), and both backends use it for the initial data of `createTexture`.
- `ITexture::getSubresourceLayout` with `kDefaultAlignment` aligns each row to the alignment of the platform, which is 256 bytes on D3D12 (`src/rhi-shared.cpp:197-207`, `src/d3d12/d3d12-device.cpp:1399-1403`). `readTexture` copies `sizeInBytes` of the layout that the caller passes, on a generic path that both backends share (`src/device.cpp:905-945`).
- The Vulkan backend gives each input element the location of its index and the binding of its `bufferSlotIndex` (`src/vulkan/vk-device.cpp:2502-2506`). The D3D12 backend copies the semantic name and index, the `InputSlot` from `bufferSlotIndex`, and the step rate of the stream, and does not check `bufferSlotIndex` against the number of streams (`src/d3d12/d3d12-device.cpp:1699-1714`).
- On D3D12, DXIL keeps a vertex input that the shader declares and does not read in its input signature. A render pipeline whose input layout held no element for it failed to be created, with `SLANG_FAIL` and no diagnostics (CI run 44423418363, on WARP). On SPIR-V, Slang removes such an input. Telling a used input from a declared one would need a code generation pass before slang-rhi compiles the pipeline.
- The Vulkan backend reads every core feature that the device supports with `vkGetPhysicalDeviceFeatures` and enables them all (`src/vulkan/vk-api.cpp:176`, `src/vulkan/vk-device.cpp:603`), so `robustBufferAccess`, which core Vulkan requires every device to support, is enabled, and so is `VK_EXT_vertex_attribute_robustness` where the device has it (`src/vulkan/vk-device.cpp:864-869`). A draw with the index 100000 into a buffer of 3 vertices ran on the NVIDIA RTX 4070 and on lavapipe with no loss of the device and no error of the Khronos validation layer, and a draw after it was exact. This confirmed the former assumption RHA-7.
- The Vulkan backend always enables depth clamping (`src/vulkan/vk-pipeline.cpp:634`), while the D3D12 backend clips by `RasterizerDesc::depthClipEnable`, whose default is on (`src/d3d12/d3d12-pipeline.cpp:274`, `include/slang-rhi.h:1866`). A primitive outside the depth range 0 to 1 is therefore drawn with its depth clamped on Vulkan and not drawn on D3D12, which the `gpu` test `a_triangle_outside_the_depth_range_is_clamped_on_vulkan_and_clipped_on_direct3d_12` observed on both (RKB-9 in Section 3.1).
- `getFormatSupport` is wrong on both backends for some bits (RKB-7 and RKB-8 in Section 3.1). A `D32Float` depth target is mandatory on D3D12, while Vulkan does not guarantee a `D32_SFLOAT` depth attachment. Sampling and drawing into the four colour formats of 4 channels of 8 bits are mandatory on both.

The `gpu` tests of Section 10.3 confirmed these conventions on Vulkan, on the NVIDIA RTX 4070 and on lavapipe with the debug device of slang-rhi off and on, and on D3D12 on WARP in CI run 44431645707:

- Clip space points y up, and the top row of a target comes first, as the negative viewport height of the Vulkan backend predicts (`src/vulkan/vk-command.cpp:845-851`). `read_texture` returns the rows from the top, also with the row pitch of 256 bytes of D3D12.
- Counter-clockwise triangles face the front, and `CullMode::Back` culls the others.
- The depth range of the viewport is 0 to 1, and the depth test `Less` keeps the nearest fragment, after a clear and after a load.
- `SV_Position` has its origin at the top left with texel centres at 0.5, and initial texture data starts at the top row.
- A pass with only a depth target clears a new depth texture.
- A stream that steps per instance with the step rate 1, and `Blend::Alpha`, give the expected values.

A probe of 2026-11-22 for M12 (Section 15.15 of the architecture design) created render pipelines with the further stages of slang-rhi through the raw bindings of `slang-rhi-sys`, and established these facts:

- A pipeline of a vertex, a geometry, and a fragment stage drew correctly into a texture on Vulkan, on the NVIDIA RTX 4070 and on lavapipe, with no message of the Khronos validation layer.
- A pipeline with a hull and a domain stage fails on Vulkan (RKB-10 and RKB-11 in Section 3.1), and the D3D12 backend does not translate the topology `PatchList` (RKB-12).
- No backend of slang-rhi reports a capability `hull`, `domain`, or `geometry`, or a feature for tessellation or for geometry stages, so a program cannot ask slang-rhi whether a device supports them.

The ray tracing of Section 11.5 relies on these facts of the headers and the source of slang-rhi, read on 2026-11-28 unless a run is named:

- A device reports ray tracing through three features, `AccelerationStructure`, `RayTracing`, and `RayQuery` (`include/slang-rhi.h:122`, `:125`, `:126`), which `IDevice::hasFeature` answers. `DeviceDesc::enableRayTracing` defaults to `true` (`:3365`). The Vulkan backend sets the features from the extensions of the device (`src/vulkan/vk-device.cpp:883-921`), and the D3D12 backend sets `AccelerationStructure` and `RayTracing` from the raytracing tier 1.0 and `RayQuery` from tier 1.1 (`src/d3d12/d3d12-device.cpp:975-989`). D3D12 has no motion blur. By `docs/api.md` of the tree, ray tracing pipelines run on CUDA, D3D12, and Vulkan. The pull request 831 of slang-rhi of 2026-08-13, which concerns its own CI, reports that ray tracing is hidden on lavapipe on ARM64. The recorded tree holds no such rule, and the x86_64 runners of this repository do not meet the case.
- `DeviceLimits` holds no limit of ray tracing: no recursion depth, no payload size, no size of hit attributes, no size of a dispatch of rays, and no alignment of a scratch buffer (`:3123-3171`). The entry REQ-2 of `docs/upstream-reports.md` asks slang-rhi to report them.
- `BufferUsage::AccelerationStructureBuildInput` maps to `VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR` (`src/vulkan/vk-utils.cpp:491-492`). The Vulkan backend also adds that bit to every buffer with `ShaderResource` on a device with `accelerationStructure` (`src/vulkan/vk-buffer.cpp:403-407`), and it adds `SHADER_DEVICE_ADDRESS` to every buffer on a device with `bufferDeviceAddress` (`:399-402`). D3D12 has no usage of a build input. A buffer with `ShaderResource` is therefore already a valid build input on both backends.
- slang-rhi does not align the offset of a scratch buffer. `minAccelerationStructureScratchOffsetAlignment` is 8 on lavapipe and 128 on the NVIDIA RTX 4070.
- `getAccelerationStructureSizes` takes an `AccelerationStructureBuildDesc` and returns the size of the structure, of the scratch of a build, and of the scratch of an update (`:3715-3718`, `:1440-1445`). `createAccelerationStructure` takes a kind of `BottomLevel` or `TopLevel`, a size, and build flags (`:3725-3728`, `:1455-1474`).
- `ICommandEncoder::buildAccelerationStructure` takes the build descriptor, the destination, an optional source, the scratch as a `BufferOffsetPair` by value, and optional queries of properties (`:2714-2721`). Its descriptor holds build inputs of one type, a mode of `Build` or `Update`, and the flags `AllowUpdate`, `AllowCompaction`, `PreferFastTrace`, `PreferFastBuild`, `MinimizeMemory`, and `CreateMotion` (`:1403-1438`). Vulkan makes `PREFER_FAST_TRACE` together with `PREFER_FAST_BUILD` invalid (`VUID-VkAccelerationStructureBuildGeometryInfoKHR-flags-03796`). Whether D3D12 forbids the pair is not verified.
- Within one command buffer, the Vulkan backend issues no barrier on the bottom-level structures that a build of a top-level structure reads (`src/vulkan/vk-command.cpp:1225-1335`, `src/core/state-tracking.h:127-143`), so a bottom-level structure must be built in an earlier submission.
- A build input is a tagged union of instances, triangles, procedural primitives, spheres, and linear swept spheres (`:1286-1401`). Triangles take up to two vertex buffers, one for each motion step, with a format, a count, and a stride, an optional index buffer, an optional buffer of a 3 by 4 transform, and geometry flags (`:1304-1321`). Procedural primitives take buffers of `AccelerationStructureAABB`, six `float` values of 24 bytes (`:1276-1284`, `:1323-1332`). A box whose minimum exceeds its maximum on an axis is not valid use of Vulkan (`VUID-VkAabbPositionsKHR-minX-03546` and the rules of `minY` and `minZ`). Instances take a buffer, a stride, and a count (`:1295-1300`).
- The generic instance record is 64 bytes: a `float[3][4]` transform, then `instanceID` of 24 bits and `instanceMask` of 8 bits in one `uint32_t`, then `instanceContributionToHitGroupIndex` of 24 bits and `flags` of 8 bits in another, and an `AccelerationStructureHandle` of one `uint64_t` (`:1266-1274`). The header states that its layout is that of `D3D12_RAYTRACING_INSTANCE_DESC` and `VkAccelerationStructureInstanceKHR`, and `convertAccelerationStructureInstanceDescs` copies it unchanged for D3D12 and Vulkan (`include/slang-rhi/acceleration-structure-utils.h:120-141`). The instance flags have the values of both APIs (`include/slang-rhi.h:1242-1251`). A check with the LLVM IR of Clang gave the same layout on MSVC x64, System V x64, AArch64 Linux, and AArch64 MSVC: 64 bytes, the handle at the offset 56, the identifier in the low 24 bits and the mask in the high 8 bits of the first `uint32_t`, and the contribution in the low 24 bits and the flags in the high 8 bits of the second. That layout equals `VkAccelerationStructureInstanceKHR`.
- `copyAccelerationStructure` copies in the mode `Clone` or `Compact` (`:2723-2727`, `:2344-2348`), and a query pool of the type `AccelerationStructureCompactedSize` receives the compacted size from a build or from `queryAccelerationStructureProperties` (`:2729-2734`, `:2250-2255`), which `IQueryPool::getResult` reads (`:2305`).
- `HitGroupDesc` names a hit group and its closest-hit, any-hit, and intersection entry points (`:2005-2011`). `RayTracingPipelineDesc` takes the program, the hit groups, `maxRecursion` with the default 0, `maxRayPayloadSize` with the default 0, and `maxAttributeSizeInBytes` with the default 8 (`:2013-2030`).
- `ShaderTableDesc` names the ray generation, miss, and callable shaders by entry point name and the hit groups by hit group name, each list with optional overwrites of 8 bytes of a record (`:2032-2065`). A shader table is created from a program, not from a pipeline (`:3613-3616`).
- `ICommandEncoder::beginRayTracingPass` returns a pass encoder (`:2609`), whose `bindPipeline` takes a pipeline and a shader table and returns the root shader object, and whose `dispatchRays` takes the index of a ray generation shader in the table and a width, a height, and a depth (`:2540-2555`). `Binding` has a constructor for an `IAccelerationStructure` (`:1736`).
- Every backend of the crate defers the deletion of a resource until the GPU has finished with it. On Vulkan and D3D12, the last release of an acceleration structure, a buffer, a texture, or a sampler calls `deleteThis`, which calls `deferDelete(this)` (`src/vulkan/vk-acceleration-structure.cpp:28`, `src/d3d12/d3d12-acceleration-structure.cpp:30`, `src/vulkan/vk-buffer.cpp:184`, `src/d3d12/d3d12-buffer.cpp:47`), and the queue releases the deferred objects once the GPU has finished its last submission (`src/vulkan/vk-command.cpp:1952-1971`). A command list retains the destination, the source, the scratch, and every input of a build (`src/command-list.cpp:205-258`), and a submitted command buffer stays in `m_commandBuffersInFlight` until it completes (`src/vulkan/vk-command.cpp:1923-1944`, `:2003`, and the same in the D3D12 backend).
- A top-level structure names its bottom-level structures only by their device addresses, so slang-rhi keeps no bottom-level structure alive for a top-level structure. Once the last reference to a bottom-level structure drops and the GPU is idle, slang-rhi frees it, and a later trace of the top-level structure reads freed memory.
- `deferDelete` tags a released resource with the identifier of the submission that was last submitted at that moment, and the queue deletes it once that submission has finished (`src/vulkan/vk-command.cpp:1952-1971`, `src/d3d12/d3d12-command.cpp:1995-2002`). A resource whose last reference drops before the submission that reads it is therefore deleted without waiting for that submission, which RHI-36 rules out for the bottom-level structures of a bound top-level structure.
- A query slot holds the result of its most recent submission, which `getResult` returns, and `getResultState` reports `Reset` until a submission writes the slot (`include/slang-rhi.h:2282-2305`). A build that writes a query of a compacted size resets the slot first on Vulkan (`src/vulkan/vk-command.cpp:1840`).
- The ray tracing tests of slang-rhi skip on a device without the feature that they need (`tests/test-ray-tracing-common.h:1034-1146` and `tests/test-ray-tracing*.cpp`). Their pipelines use `maxRayPayloadSize` 128, `maxAttributeSizeInBytes` 8, and `maxRecursion` 2.

On 2026-11-29 in the development container, the `gpu` tests of `gpu/ray_tracing.rs` passed on the NVIDIA RTX 4070 Laptop GPU and on lavapipe with the Khronos validation layer and its synchronization validation turned on, and the layer reported no error. That confirms on Vulkan the alignment of the scratch buffers that slang-rhi creates, which is the Vulkan part of RHA-9, and the barriers between a build, an update, or a copy and a later build or trace in a later submission, the former RHA-12, except after an update in place (RKB-24 in Section 3.1). A ray query of Slang reads the identifier, the mask, and the offset of the hit group of an instance through `CommittedInstanceID`, the instance mask of `TraceRayInline`, and `CommittedInstanceContributionToHitGroupIndex` on both adapters, which checks every field of the record of RHI-34 but the flags on the device.

On 2026-11-28 in the development container, the NVIDIA RTX 4070 Laptop GPU with the driver 620.70.06 and lavapipe of Mesa 25.0.7 with LLVM 19.1.7 both listed `VK_KHR_acceleration_structure`, `VK_KHR_ray_tracing_pipeline`, and `VK_KHR_ray_query`. lavapipe gained the three extensions in Mesa 24.1.0 of 2024-05-22, on by default. Both adapters report a `maxRayRecursionDepth` of 31. `vulkaninfo` reported a `maxRayDispatchInvocationCount` of 1073741824, which is 2^30, on the NVIDIA RTX 4070, and of 67108864, which is 2^26, on lavapipe.

The ray tracing pipelines, shader tables, and ray tracing passes of RHI-38 to RHI-40 also rely on these facts of the source of slang-rhi, read on 2026-11-29:

- slang-rhi names each entry point of a shader program by `getNameOverride` of its reflection (`src/shader.cpp:155`), which is its name unless the component type renamed it. The crate reads the same name with `EntryPointLayout::name_override`.
- The Vulkan backend keeps one map from names to shader groups, in which each ray generation, miss, and callable entry point takes its name before the hit groups take theirs (`src/vulkan/vk-pipeline.cpp:955-1013`). The D3D12 backend exports each entry point and each hit group under its own name (`src/d3d12/d3d12-pipeline.cpp:622-666`). A hit group with the name of an entry point is therefore shadowed on Vulkan and breaks the distinct export names of D3D12.
- A pipeline copies the names of its hit groups (`src/pipeline.cpp:92-107`), and a shader table copies its names into strings (`src/rhi-shared.cpp:471-511`, `src/rhi-shared.h:317-319`). A table writes its records for a pipeline only when it is first bound with that pipeline, and leaves the record of a name that the pipeline does not know zeroed (`src/vulkan/vk-shader-table.cpp:113-125`).
- `IRayTracingPassEncoder::bindPipeline` keeps references to the pipeline and the table, and each dispatch retains both in the command list (`src/command-buffer.cpp:354-394`, `src/command-list.cpp:186-191`). The Vulkan backend skips a dispatch whose index is past the ray generation records of its table (`src/vulkan/vk-command.cpp:1137-1138`).
- The Vulkan backend passes neither size of the descriptor to the driver, and the D3D12 backend passes both in `D3D12_RAYTRACING_SHADER_CONFIG` (`src/d3d12/d3d12-pipeline.cpp:670-676`). The D3D12 ray tracing specification counts the size of a payload as its scalars, 4 bytes each, and ignores `MaxPayloadSizeInBytes` for payloads with payload access qualifiers, which are the default from shader model 6.7. The DirectX Shader Compiler 1.9 refuses a payload structure without the attribute `[raypayload]` on WARP, with "type 'Payload_0' used as payload requires that it is annotated with the [raypayload] attribute", so `create_ray_tracing_pipeline` fails with the kind `Compile` and that diagnostic. The API documentation of `RayTracingPipelineDesc` states the requirement.
- On Vulkan, the barrier that slang-rhi records for the scratch buffer of a build covers the shader stages and not the stage of an acceleration structure build, so two builds that share a scratch buffer race (RKB-14 in Section 3.1).

A probe of RHQ-23 compiled programs whose payloads are `struct { float extra; float4 value; }` and `struct { half a; half b; float extra; float4 value; }`, whose box attributes are a `float3`, and whose triangle hit takes the built-in attributes. It compiled them for SPIR-V and for DXIL, each with and without the scalar layout that slang-rhi forces on every target (Section 3). Its results are these:

- The type layout of each payload parameter reports the size 2 in the category `RAY_PAYLOAD`, and that of each attribute parameter the size 1 in `HIT_ATTRIBUTES`. These count slots, not bytes, and both layouts report the uniform size 0.
- Only a separate type layout of the type of the parameter, through `ProgramLayout::type_layout`, reports a size in bytes, by the uniform rules of the target. On DXIL, both payloads take 32 bytes with and without the scalar layout, because the option of the scalar layout changes only the layout of SPIR-V. On SPIR-V, they take 32 bytes without it, and 20 and 24 bytes with it.
- D3D12 counts each scalar of a payload as 4 bytes, so the two payloads take 20 and 28 bytes there.

So on D3D12, the one backend that passes the sizes to the driver, the size that reflection reports exceeds the count of D3D12, and a check against it would refuse valid sizes, such as 20 bytes for the first payload. Under the scalar layout of SPIR-V, the size falls short of that count for a payload with 16-bit scalars, and Vulkan does not use the sizes at all. From shader model 6.7, D3D12 also ignores `MaxPayloadSizeInBytes` for payloads with access qualifiers, which DXC requires. Reflection therefore gives no size that RHI-38 could check, and the crate keeps both sizes unchecked. This answers RHQ-23, and SOQ-13 of `docs/design/slango.md`.

A reading confirmed the bounds of RHA-11 in these sources:

- In the Vulkan specification, `VUID-vkCmdTraceRaysKHR-width-03638`, `VUID-vkCmdTraceRaysKHR-height-03639`, and `VUID-vkCmdTraceRaysKHR-depth-03640` bound each extent of a dispatch of rays by the product of `maxComputeWorkGroupCount` and `maxComputeWorkGroupSize` along its axis, and `VUID-vkCmdTraceRaysKHR-width-03641` bounds the product of the three extents by `maxRayDispatchInvocationCount`. The table of required limits of the chapter "Limits" requires a `maxRayDispatchInvocationCount` of at least 2^30 and a `maxRayHitAttributeSize` of at least 32.
- In the D3D12 ray tracing specification, version 1.49 of 2026-10-19, the section `DispatchRays` requires `width*height*depth <= 2^30`, and the section `D3D12_RAYTRACING_SHADER_CONFIG` bounds `MaxAttributeSizeInBytes` by `D3D12_RAYTRACING_MAX_ATTRIBUTE_SIZE_IN_BYTES`, which is 32. `D3D12_RAYTRACING_MAX_DECLARABLE_TRACE_RECURSION_DEPTH` is 31.

lavapipe reports a `maxRayDispatchInvocationCount` of 2^26, below the minimum of 2^30 that Vulkan requires, so the bound of RHI-40 holds on every Vulkan device that meets the specification and on lavapipe. This retires RHA-13.

Because of RKB-14, a program uses a scratch buffer for a second build only once the device has finished the first, and every test of this crate gives each build of one command encoder its own scratch buffer.

The fences of Section 11.12.1 rely on these facts. They were read in the source of the recorded slang-rhi, whose line numbers they give, and in the Vulkan specification where they name it. Apart from the probes of RKB-130 and RKB-135 in Section 3.1, nothing was run:

- `FenceDesc` holds `initialValue`, `isShared`, and `label` (`include/slang-rhi.h:1818-1828`), and `IFence` offers `getCurrentValue`, `setCurrentValue`, and the native and shared handles (`:1830-1843`). `IDevice::createFence` creates a fence (`:4120`), and `IDevice::waitForFences` waits on the host with a timeout in nanoseconds (`:4131`), where `kTimeoutInfinite`, the largest `uint64_t`, sets no limit (`:60`).
- `SubmitDesc` holds one pair of parallel arrays of fences and values to wait for and one to signal (`:3104-3119`).
- On Vulkan, a fence is a timeline semaphore, and its creation returns `SLANG_E_NOT_AVAILABLE` on a device without the feature `timelineSemaphore` (`src/vulkan/vk-fence.cpp:22-38`).
- `ICommandQueue::submit` keeps no reference to the fences of its descriptor on Vulkan and D3D12 (`src/vulkan/vk-command.cpp:2112-2215`, `src/d3d12/d3d12-command.cpp:2157-2211`). On Vulkan, the destructor of a fence calls `vkDestroySemaphore` at once and defers nothing (`src/vulkan/vk-fence.cpp:12-20`), while the Vulkan specification requires that every submitted batch that refers to a semaphore has completed before the semaphore is destroyed (`VUID-vkDestroySemaphore-semaphore-05149`).
- By the Vulkan specification, the value that a submission signals must be greater than the current value of the semaphore and than every pending signal of it. No value that a submission waits for or signals may differ by more than `maxTimelineSemaphoreValueDifference`, which is at least 2^31 - 1, from the current value of the semaphore or from the value of any outstanding wait or signal of it (`VUID-VkSubmitInfo-pWaitSemaphores-03243`, `VUID-VkSubmitInfo-pSignalSemaphores-03244`). slang-rhi checks none of this and does not report the limit.
- A wait on the host that times out returns `SLANG_E_TIME_OUT` (`src/vulkan/vk-device.cpp:2920-2921`, `src/d3d12/d3d12-device.cpp:2213-2214`). D3D12 truncates the timeout to whole milliseconds (`src/d3d12/d3d12-device.cpp:2211`), and its wait has the defect RKB-132 in Section 3.1.
- When a D3D12 device is removed, D3D12 completes each of its fences, and `ID3D12Fence::GetCompletedValue` returns `UINT64_MAX`, which is its documented behaviour. slang-rhi passes the value on with a success code (`src/d3d12/d3d12-fence.cpp:54-55`). Not observed.
- On CUDA, `submit` sets the values to signal before the GPU has finished (`src/cuda/cuda-command.cpp:1316-1320`), and it fails when a fence has not reached a value to wait for (`:1260-1269`). The CPU backend has the same two loops, but it runs each submission inside `submit`, so the work has finished when it sets a value (`src/cpu/cpu-command.cpp:360-390`).
- On the CPU, a wait on the host for several fences stops its search at the first entry that it has already found signalled, so it never looks at the entries after it (`src/cpu/cpu-fence.cpp:71-81`). The CUDA backend does the same.
- On Vulkan, `submit` waits for the fences of its descriptor at the stage `VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT` (`src/vulkan/vk-command.cpp:2132`, `:2148`), which is RKB-130 in Section 3.1.

Sections 11.12.2 to 11.12.6 rely on these facts, which were read in the same way. Apart from what a fact names as observed, nothing was run:

- `drawIndirect`, `drawIndexedIndirect`, and `dispatchComputeIndirect` take a `BufferOffsetPair` by value (`include/slang-rhi.h:2741`, `:2746`, `:2763`), so the crate calls them through the wrapper functions of RSYS-45 of the sys design. slang-rhi has no indirect dispatch of rays.
- The arguments are structures of 3, 4, and 5 fields of 32 bits (`include/slang-rhi-device.h:19-41`). All fields are `uint32_t`, apart from the signed `baseVertexLocation`.
- On Vulkan, slang-rhi moves the argument buffer into the state `IndirectArgument` itself, for a dispatch in `cmdDispatchComputeIndirect` (`src/vulkan/vk-command.cpp:1082-1092`) and for a draw in the scan before the render pass (`:165-212`). Each indirect draw requires the state again inside the pass (`:946-1022`). When the argument buffer has another role in the same pass, that can record a barrier inside rendering, which Vulkan forbids.
- For an indirect dispatch, slang-rhi moves the argument buffer into the state `IndirectArgument` after it has set the states of the bindings (`src/vulkan/vk-command.cpp:1042-1092`, `src/d3d12/d3d12-command.cpp:1075-1130`). When the shader of the dispatch also uses the buffer, the next barrier does not cover that access. By the reading, this is a data race on Vulkan and a wrong resource state on D3D12.

  Observed on lavapipe in an API dump: the barrier after such a dispatch has only `DRAW_INDIRECT` and `INDIRECT_COMMAND_READ` as its source. No wrong value was seen. The Khronos validation layer reported nothing for the crate, but it reported the same barriers in a plain Vulkan program.
- On Vulkan, a draw count above 1 needs the feature `multiDrawIndirect`, and a first instance other than 0 needs `drawIndirectFirstInstance`. slang-rhi reports neither.
- On CUDA, `submit` reads the arguments of an indirect dispatch on the host while it executes the command buffer (`src/cuda/cuda-command.cpp:696-722`), and an error of CUDA there aborts the process. The indirect draws on CUDA and all three calls on the CPU only print a warning (`src/cpu/cpu-command.cpp:182`).
- The command list keeps a reference to each argument buffer, both buffers of a copy, and each query pool (`src/command-list.cpp:27-28`, `:130-140`, `:170-172`, `:422-427`) until the submission has finished.
- `IQueryPool::getResultState` compares the submission that wrote a query with the semaphore or counter with which slang-rhi tracks its own submissions, on Vulkan (`src/vulkan/vk-query.cpp:55-104`), D3D12 (`src/d3d12/d3d12-query.cpp:77-108`), and CUDA (`src/cuda/cuda-query.cpp:53-93`). The state `Resolved` therefore means that the whole submission has finished, except on a removed D3D12 device (RKB-138 in Section 3.1), and no fence of a program takes part. A query that no submission has written is in the state `Reset`.
- `IQueryPool::getResult` waits while a query is `Pending` and fails for one that is `Reset` (`src/vulkan/vk-query.cpp:106-160`).
- On Vulkan, `writeTimestamp` resets its slot and writes it at the stage `VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT` (`src/vulkan/vk-command.cpp:1682-1690`). `DeviceInfo::timestampFrequency` is 1e9 divided by `timestampPeriod`, cut off to a whole number (`src/vulkan/vk-device.cpp:1816`). slang-rhi does not mask a result with `timestampValidBits`, and it does not check that value either, which is RKB-137 in Section 3.1.
- On Vulkan, `ReadBack` memory is visible to the host, coherent, and cached where the device offers that (`src/vulkan/vk-buffer.cpp:469-483`). slang-rhi records no barrier to the host stage after a copy into it, which is RKB-134 in Section 3.1.
- On Vulkan, debug groups and markers have an effect only when the instance extension `VK_EXT_debug_utils` is on (`src/vulkan/vk-command.cpp:1630-1680`). slang-rhi requests it in two cases: when the debug layers of the graphics API are on, which the crate never turns on (RHQ-6), and when a `VulkanDeviceExtendedDesc` in the chain of the device descriptor lists it (`src/vulkan/vk-device.cpp:395-417`, `:1739-1752`). The debug device of slang-rhi does not request it. When the Vulkan loader does not offer a listed extension, creating the instance fails, and with it the device (`:1777-1781`).
- On Vulkan, slang-rhi can call the label functions even when the extension is off, which is RKB-136 in Section 3.1.
- D3D12 passes a group on through a function that it loads for this purpose, when it finds it (`src/d3d12/d3d12-command.cpp:1683-1702`). CUDA and the CPU ignore both. slang-rhi copies the names.

### 3.1. Known Upstream Bugs

This is the one list of the known defects of the recorded slang-rhi. It has the columns of Section 3.12 of the `slang-compiler` design and follows the rules stated there, and every path in the column "Source" is in the slang-rhi tree.

The line numbers in the table are those of the recorded slang-rhi. The identifiers RKB-6, RKB-13, and RKB-16 belonged to defects that the recorded slang-rhi does not have. The defects that the design of M20 found take RKB-110 to RKB-119 and RKB-129, those of M21 take RKB-120 and RKB-121, those of M22 take RKB-130 to RKB-139, and those of M23 take RKB-140 and RKB-141. RKB-123, RKB-125, and RKB-175 are later defects. A new defect takes an identifier that no document or branch uses, from RKB-142 on.

With ten approved exceptions, the crate does not guard against these defects, as Hard Rule 14 of `AGENTS.md` requires for Slang. The checks of RHI-8, RHI-11, RHI-20, RHI-60, RHI-62, RHI-64, and RHI-65 are not guards, because a safe interface checks the bounds of an index and the valid use of the graphics API whatever slang-rhi does (Section 9.1).

The first three concern the CUDA device type and defects of slang-rhi. The next six concern defects of Slang. The refusals among them apply to the CUDA and CPU device types or to one of them, and the last two of the six apply to every device type. The tenth concerns a defect of slang-rhi on Vulkan and applies to every device type. The owner approved the first two on 2026-12-25, the next seven on 2026-12-27, and the tenth on 2026-12-29:

- The refusal of read-write textures (RHI-66). It is a precaution. slang-rhi never sets the flag for surface access on a texture that the crate creates (RKB-114), and the CUDA guide describes surface access only for arrays created with that flag (Section 11.10.1). The one write that a probe tried was right.
- The refusal of fences (RHI-90). The row of RKB-131 states the reason and what the approval covers.
- The support of several mip levels (RHI-66). The crate gives each texture with more than one mip level a sampler in its description, because a shader would otherwise read the first level instead of the one that it asks for (RKB-117). It also refuses a view of only some of the mip levels of a `Cube`, because the bind of such a view aborts the process (RKB-118).
- The refusal of a shader parameter with a type whose size Slang reports wrongly (RHI-110, and SLO-140 of `docs/design/slango.md`). The shader reads the fields after such a value from other offsets than the ones that reflection gives (KB-66, KB-68, KB-69, and KB-78 of `docs/design/slang-compiler.md`), so it could take plain numbers that the program set for an address.
- The refusal of a shader parameter with a type whose alignment Slang reports wrongly, for the same reason (KB-70 and KB-71 of that design). RHI-110 uses it on CUDA only, because the CPU has neither defect.
- The refusal, on CUDA, of a pointer to values that the code lays out in another way than Slang reports, for the same reason (KB-15 of that design, and RHI-110).
- The same refusal on the CPU, where fewer types differ (KB-15).
- The lookup of a field by name in a structure with a part that no variable declares (RHI-10). The crate compares the names itself there, because the lookup of Slang ends the process (KB-74 of that design). `TypeLayout::find_field_index_by_name` of `slang-compiler` does the same.
- The same lookup in a structure that inherits from another one, in both crates and for the same reason (KB-17 of that design).
- The refusal of a sampler whose smallest level of detail is above 1000 (RHI-68). Without it, a safe call gives Vulkan an invalid sampler (RKB-116). It refuses no useful range, because no texture has so many mip levels.

The approval of the first exception covers read-write textures only. RKB-113 concerns only views that a shader writes, so the same refusal covers it.

The approval of the third exception covers that sampler and that refusal only. The refusal MUST NOT cover a `CubeArray`, because the defect does not affect that shape. The change that records a slang-rhi with a fix of RKB-117 MUST remove the sampler, and the change that records one with a fix of RKB-118 MUST remove the refusal, because neither has another reason.

The change that records a slang-rhi with a fix of RKB-116 MUST remove the tenth exception, because the refusal has no other reason.

The owner approved the fourth to the ninth exception by answering yes to these questions on 2026-12-27:

- Wrong size: "May `slang-rust` refuse every type whose size Slang reports wrongly, such as `NativeString`, `CoopVec` and `DifferentialPair`, in shader parameters on the CPU and CUDA, as an exception to the rule against working around Slang bugs?"
- Wrong alignment: "May `slang-rust` also refuse types whose alignment Slang reports wrongly, in shader parameters on the CPU and CUDA?"
- Pointees on CUDA: "May `slang-rust` refuse structures behind a pointer on CUDA when Slang reports their layout wrongly?"
- Pointees on the CPU: "May `slang-rust` also refuse structures behind a pointer on the CPU when Slang reports their layout wrongly?"
- Field lookup: "May `slang-rust` return an error instead of crashing when a field is looked up inside a tuple or such an optional value?"
- Inheritance: "May the `slang-rust` check that prevents the crash when looking up a field also cover structures that inherit from another one?"

No answer covers a `TensorView`, because reflection gives its size. Section 11.6.7 lists the types that the crate refuses under the first four of these answers.

Slang 2026.24.2 has a fix of KB-68, so the change that records that version or a later one has these duties:

- It MUST remove the refusal of an `Optional` of another `Optional`, because its condition would then refuse types with the right size.
- It MUST narrow the refusal of an `Optional<T>` whose `T` stands for a pointer to the inputs that stay wrong, which KB-69 states.
- It MUST test both on every target that the crates use, because only the CPU and CUDA were compared with that version.

| Identifier | Defect and smallest input | Call | Outcome | Source | Report |
| --- | --- | --- | --- | --- | --- |
| RKB-1 | The range check of `readBuffer` adds `offset` and `size` with no guard against overflow, so a sum that wraps lets a range past the end of the buffer pass. By a reading, the smallest input is a buffer of any size read with `offset` set to `SIZE_MAX` and `size` set to 1, whose sum wraps to 0 | `IDevice::readBuffer` | Not observed, because the defect was read in the source and not reproduced. By the reading, the check passes and the backend reads from `offset` bytes past the start of the buffer, as the CPU backend does with `memcpy` | `if (offset + size > bufferImpl->m_desc.size)` in the Vulkan backend (`src/vulkan/vk-device.cpp:2096`), where `Offset` and `Size` are `size_t` (`include/slang-rhi.h:57-58`) and `m_desc` is a `BufferDesc` (`src/rhi-shared.h:131`) whose `size` is `uint64_t` (`include/slang-rhi.h:759`). The CPU, WebGPU, CUDA, Metal, D3D12, and D3D11 backends have the same check (`src/cpu/cpu-buffer.cpp:60`, `src/wgpu/wgpu-device.cpp:474`, `src/cuda/cuda-device.cpp:578`, `src/metal/metal-device.cpp:395`, `src/d3d12/d3d12-device.cpp:1912`, `src/d3d11/d3d11-device.cpp:572`), and so does the debug layer (`src/debug-layer/debug-device.cpp:1291`, `:1321`) | Not reported |
| RKB-2 | On D3D12, the root signature of a program with a constant buffer and a global uniform declares the constant buffer one register too high. The creation of the program or of its pipeline then fails, or the kernel runs and gives wrong results without an error. The smallest known input for the wrong values is a module with `struct Params { float4 value; };`, `ConstantBuffer<Params> a;`, `ConstantBuffer<Params> b;`, `uniform float scale;`, and `RWStructuredBuffer<float> values;`, and a compute entry point with `[numthreads(1,1,1)]` whose body is `values[0] = scale + b.value.y;`. The smallest input for the failure of a pipeline has `ConstantBuffer<Params> constants;` in place of `a` and `b`, and the body `values[0] = constants.value.x + scale;`. This second kernel works on D3D12 with `ParameterBlock<Params>` in place of `ConstantBuffer<Params>`, and it also works there without the global uniform. All three forms work on Vulkan. A render pipeline fails the same way, such as one whose vertex stage reads `uniform float4x4 transform;` and whose fragment stage reads `ConstantBuffer<Frame> frame;`. When the entry point also has a plain `uniform` parameter of its own, the creation of the program already fails | `IDevice::createShaderProgram`, through `Device::create_shader_program`, `IDevice::createComputePipeline`, through `Device::create_compute_pipeline`, and `IDevice::createRenderPipeline`, through `Device::create_render_pipeline`, on a D3D12 device on WARP on x86_64 Windows, with the vendored Slang built with DXIL support and `dxcompiler.dll` 10.0.26100.0. The wrong results appear after `IComputePassEncoder::dispatchCompute`, through `ComputePassEncoder::dispatch` | Wrong values without an error, observed on WARP in CI on 2026-12-28 with the first input, whose body also wrote `scale`, `b.value.x`, and `b.value.w` to the next three elements. The kernel read `a` in place of `b`. With 0.5 in `scale`, (1, 2, 3, 4) in `a`, and (10, 20, 30, 40) in `b`, it wrote 2.5, 0.5, 1.0, and 4.0 in place of 20.5, 0.5, 10.0, and 40.0. slang-rhi gave no error and no message, with its debug device off and on. The debug layer of D3D12 was not on. The same kernel wrote the right values with `ParameterBlock` in place of both `ConstantBuffer`, and with a constant in place of the global uniform. The calculation that predicted these values gives the reason: the root signature declares `b0`, `u0`, `b2`, and `b3`, for the globals, `values`, `a`, and `b` in this order. The DXIL uses `b0`, `u0`, and `b2`, where `b2` means `b`. Every register that the shader uses is declared, so D3D12 has no reason to refuse the pipeline. By the calculation, the condition is a global `uniform` beside at least two constant buffers, no plain `uniform` parameter of the entry point, and generated code that does not use the first constant buffer. When the code uses it, `b1` is not declared, and the creation of the pipeline fails. The DXIL is that of `slangc` 2026.23.1. The root signature comes from a replay of the code of slang-rhi on the reflection of Slang 2026.23.1 and 2026.24.2, which agree. Missing result without an error, observed in the same CI run through `slango`: the module had `struct Spare { uint count; uint row; float x; uint result_offset; };`, `ConstantBuffer<Spare> spare;`, `uniform float scale;`, and `float shifted(float x) { return x + scale; }`, and the program called `shifted` with 5.0 in `x` and 0.5 in `scale`. The generated kernel holds its arguments in a `ConstantBuffer` of its own and does not use `spare`. The call returned `Ok`, but the output buffer kept its earlier value, -1.0, where 5.5 is right. The calculation gave 100.5, from the values in `spare`, so the mechanism of this case is not established. Failure of the pipeline without a global uniform, observed on Linux through vkd3d-proton, which implements D3D12 on Vulkan, and not run on the runtime of Microsoft: a `ConstantBuffer` that holds both ordinary data and another `ConstantBuffer`. Failure of the program, observed on WARP for an entry point with a plain `uniform` parameter: the result code is 0x80004005, and the text of D3D12 is "Shader register range of type CBV (root parameter [0], descriptor table slot [3]) overlaps with another shader register range (root parameter [0], descriptor table slot [2])". By the replay, the root signature declares `b0`, `u0`, `b2`, and `b2`, while the shader uses `b0`, `b1`, and `b2`. Failure of the pipeline, observed for a compute pipeline in CI run 44282421547, and for two render pipelines of the `gpu` tests of `slango` in CI run 44470355051, where `slango` reported the kind `Compile`: `SLANG_FAIL` (-2147467259), with no diagnostics and no message of the debug callback, while the debug device of slang-rhi was off. The failing `HRESULT` of the creation of the pipeline and the message of the D3D12 debug layer are not captured. The cause of the wrong values and of the failures of a program or a pipeline with a global uniform is in the root signature that slang-rhi builds once from the layout of the program and that both kinds of pipeline use. `addAsConstantBuffer` adds 1 to the register for the buffer of the globals, although the offset of the element already counts that buffer. For the input with one constant buffer, the root signature therefore holds `b0` and `b2`, while the shader uses `b0` and `b1`. A `ParameterBlock` takes the offset of its container and is not affected. A reading of the source and a probe that rebuilds this logic for the profile `sm_6_7` established this. slang-rhi chooses the DXIL target and its options, because the crate accepts only a program of the device's own session (RHI-7) | `RootSignatureDescBuilder::addAsConstantBuffer` adds the 1 (`src/d3d12/d3d12-shader-object-layout.cpp:644-667`, the increment at `:663`). Its caller passes the offset of the element for a `ConstantBuffer` (`:725-744`) and that of the container for a `ParameterBlock` (`:745-781`). The bind writes the descriptors in the order of the table, whatever their registers are (`BindingDataBuilder::bindAsValue` and `bindOrdinaryDataBufferIfNeeded`, `src/d3d12/d3d12-shader-object.cpp:270-627`, `:629-663`). `DeviceImpl::createComputePipeline2` turns any failing `HRESULT` of `CreateComputePipelineState` into `SLANG_FAIL` with no report (`src/d3d12/d3d12-pipeline.cpp:543-544`), and the render path does the same (`:443-444`). Both use the root signature of the program (`src/d3d12/d3d12-pipeline.cpp:245`, `:505-507`, `src/d3d12/d3d12-shader-object-layout.cpp:1001`) | Reported, <https://github.com/shader-slang/slang-rhi/issues/289>. The issue is open, and its reporter saw only the error of the pipeline, not the wrong values |
| RKB-3 | An exhausted GPU descriptor heap on D3D12 leaves an empty chunk in the arena of a command buffer, which aborts the process when the arena is reset. By a reading, the smallest input is about 7,800 finished command buffers that each recorded one dispatch and that the program keeps, or a very large number of dispatches in one pass. The heap holds 1,000,000 descriptors (`src/d3d12/d3d12-device.cpp:697-700`), and the arena of each command buffer takes chunks of 128 (`src/d3d12/d3d12-command.cpp:2398`) | Every call that binds a shader object on D3D12, such as `IComputePassEncoder::dispatchCompute` | Not observed, because the defect was read in the source and not reproduced, which needs Windows. By the reading, `GPUDescriptorHeap::allocate` returns an empty range when the heap is full, and `GPUDescriptorArena::allocate` keeps it as a chunk without a check. The shader object finds the range invalid and the bind fails with `SLANG_E_OUT_OF_MEMORY`, so no descriptor is written through it. The reset of the arena then fails the assertion of `GPUDescriptorHeap::free` for the empty chunk, which aborts the process | `src/d3d12/d3d12-descriptor-heap.cpp:193-209` for the allocation, `:250-267` for the arena, and `:211-220` for the assertion, and `src/d3d12/d3d12-shader-object.cpp:189-193` for the check | Not reported |
| RKB-4 | `readBuffer` on D3D12 ignores `offset` for a buffer in `ReadBack` memory. By a reading, the smallest input is a `ReadBack` buffer of 8 bytes read with `offset` 4 and `size` 4, which returns its first 4 bytes | `IDevice::readBuffer` on D3D12 | Not observed, because the defect was read in the source and not reproduced. `slang-rhi` cannot reach it, because the only buffers of the crate in `ReadBack` memory are private to a `Readback`, which maps them and never calls `readBuffer` (RHI-97) | For a `ReadBack` buffer, the backend maps the buffer itself and copies from its start, with the range `{0, size}` (`src/d3d12/d3d12-device.cpp:1949-1962`), while the copy for other memory types starts at `offset` (`:1943`) | Not reported |
| RKB-5 | On Vulkan, an array of `ConstantBuffer` parameters is bound as if it had one element. The smallest input is a module with `struct P { float v; };`, `ConstantBuffer<P> cbs[3];`, and `RWStructuredBuffer<float> o;`, and a compute entry point that writes `o[i] = cbs[i].v` for each `i` below 3, with `v` of element `i` set to `(i + 1) * 10` through the object that `ShaderObject::object` returns at array index `i`. With textures, the smallest input is `struct Block { Texture2D<float> source; };`, `ConstantBuffer<Block> blocks[2];`, a different texture in each element, and a compute entry point that loads a texel of both | The binding of the root shader object at `IComputePassEncoder::dispatchCompute`, through `ComputePassEncoder::dispatch`, on Vulkan | `o` held `[30.0, 0.0, 0.0]` on the NVIDIA RTX 4070 and `[30.0, 30.0, 0.0]` on lavapipe. The Khronos validation layer reported `VUID-VkComputePipelineCreateInfo-layout-07991`, with an array size of 3 in the SPIR-V against a `descriptorCount` of 1. Reproduced by a probe on 2026-11-18. With textures, a probe on lavapipe on 2026-12-25 got the same message, with an array size of 2 against 1, and the process ended with `SIGSEGV` after the submission. A kernel that loads only from `blocks[0]` read the texel of element 1. The message also came for an array inside a structure, an array of structures that hold a constant buffer, an entry-point parameter, and such an array inside a `ConstantBuffer` or a `ParameterBlock`. An array of one element gave the right texel and no message. A `ParameterBlock` whose element is itself an array of textures, such as `ParameterBlock<RWTexture2D<float4>[2]> block;`, gives the same message when the compute pipeline is created, with an array size of 2 against 1. A `ConstantBuffer` of the same array gives none. Both were observed on the NVIDIA RTX 4070 and on lavapipe on 2026-12-26, and it is not verified that the cause is the same. For `ParameterBlock<Texture2D<float4>[4]>`, the crate accepts element 0 and refuses element 1 with "has no binding 1" (observed on lavapipe). Not observed on D3D12, where no probe ran | The Vulkan backend steps the offset for each element of the range, while the descriptor set layout holds one descriptor for it (`src/vulkan/vk-shader-object.cpp:635-658`, `src/vulkan/vk-shader-object-layout.cpp:298`) | Not reported |
| RKB-7 | On D3D12, `getFormatSupport` reports the support of the shader resource view format of a format, so `D32Float` reports no `DepthStencil`, although D3D12 requires depth-stencil support of `DXGI_FORMAT_D32_FLOAT`. By a reading, the smallest input is `getFormatSupport` with `Format::D32Float` on a D3D12 device | `IDevice::getFormatSupport` on D3D12 | Not observed, because the defect was read in the source and not reproduced. By the reading, the bit `DepthStencil` is missing. The crate asks for the support of a format on Vulkan only, where the format is not guaranteed, so it does not reach the defect (RHI-23) | The loop at `src/d3d12/d3d12-device.cpp:1138-1191` queries `formatMapping.srvFormat`, which is `DXGI_FORMAT_R32_FLOAT` for `D32Float` (`src/d3d/d3d-utils.cpp:89`) | Not reported |
| RKB-8 | On Vulkan, `getFormatSupport` takes the bits `CopySource` and `CopyDestination` from the features of linear tiling, while slang-rhi creates textures with optimal tiling, so both bits can be wrong for a texture. By a reading, the smallest input is `getFormatSupport` for a format whose features of linear and optimal tiling differ on the device | `IDevice::getFormatSupport` on Vulkan | Not observed, because the defect was read in the source and not reproduced. The crate does not read these bits | `src/vulkan/vk-device.cpp:1950-1953` | Not reported |
| RKB-9 | The Vulkan backend always enables depth clamping and ignores `RasterizerDesc::depthClipEnable`, while the D3D12 backend honours it, so the same pipeline draws a primitive outside the depth range 0 to 1 on Vulkan and clips it on D3D12. Depth clamping is also valid use of Vulkan only on a device with the feature `depthClamp`, which slang-rhi enables only where the device supports it (Section 3). The smallest input is the `gpu` test `a_triangle_outside_the_depth_range_is_clamped_on_vulkan_and_clipped_on_direct3d_12`, a triangle whose depth lies outside the range 0 to 1, drawn with its default `RasterizerDesc` | `IDevice::createRenderPipeline` and a draw of it | On Vulkan, on the NVIDIA RTX 4070 and on lavapipe, the triangle is drawn with its depth clamped. On D3D12 on WARP in CI run 44431645707, it is clipped and not drawn. A device without `depthClamp` was not available, so the outcome there, a render pipeline that breaks valid use of Vulkan, is a reading. The crate documentation states the difference, and the crate does not guard against it | `rasterizer.depthClampEnable = VK_TRUE` at `src/vulkan/vk-pipeline.cpp:638`, against `src/d3d12/d3d12-pipeline.cpp:279` and the default of `depthClipEnable` at `include/slang-rhi.h:2056` | Not reported |
| RKB-10 | The Vulkan backend swaps the hull and the domain stage: `translateShaderStage` maps `SLANG_STAGE_DOMAIN` to `VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT` and `SLANG_STAGE_HULL` to `VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT`, the reverse of the correct mapping. The smallest input is a Slang program with a vertex, a hull, a domain, and a fragment entry point, whose hull entry point has `[domain("tri")]`, `[partitioning("integer")]`, `[outputtopology("triangle_ccw")]`, `[outputcontrolpoints(3)]`, and `[patchconstantfunc(...)]`, with one `IShaderProgram` created from the linked program | `IDevice::createRenderPipeline` with `primitiveTopology` set to `PrimitiveTopology::PatchList`, through the raw bindings of `slang-rhi-sys`, on Vulkan | The call returned `0xfffffff3` on the NVIDIA RTX 4070 and on lavapipe, and the Khronos validation layer reported `VUID-VkPipelineShaderStageCreateInfo-pName-00707`, an entry point not found for its stage, for the hull and for the domain stage. Observed in a probe on 2026-11-22. The same call also meets RKB-11 | `src/vulkan/vk-utils.cpp:719-726`, used at `src/vulkan/vk-shader-program.cpp:165` and `src/vulkan/vk-shader-object-layout.cpp:666` | Not reported |
| RKB-11 | The Vulkan backend never sets `pTessellationState` in the create info of a render pipeline, and `RenderPipelineDesc` has no field for the number of control points of a patch, so a render pipeline with a hull stage cannot be valid use of Vulkan. The smallest input is that of RKB-10 | `IDevice::createRenderPipeline` with `primitiveTopology` set to `PrimitiveTopology::PatchList`, through the raw bindings of `slang-rhi-sys`, on Vulkan | The call returned `0xfffffff3` on the NVIDIA RTX 4070 and on lavapipe, and the Khronos validation layer reported `VUID-VkGraphicsPipelineCreateInfo-pStages-09022`, a tessellation control stage with a null `pTessellationState`. Observed in the probe of RKB-10 | `createRenderPipeline2` at `src/vulkan/vk-pipeline.cpp:580`, whose create info at `:756-770` sets no `pTessellationState`, and `RenderPipelineDesc` at `include/slang-rhi.h:2149` | Not reported |
| RKB-12 | On D3D12, `translatePrimitiveTopology` has no case for `PatchList` and returns `D3D_PRIMITIVE_TOPOLOGY_UNDEFINED`, which the render pipeline stores and each draw passes to `IASetPrimitiveTopology`. By a reading, the smallest input is the program of RKB-10 with a render pipeline whose `primitiveTopology` is `PrimitiveTopology::PatchList` and a draw of it | `IDevice::createRenderPipeline` and a draw of it on D3D12 | Not observed, because the defect was read in the source and not reproduced, which needs Windows. By the reading, a draw sets the undefined topology. What D3D12 then does is not established | `src/d3d/d3d-utils.cpp:145-163`, stored at `src/d3d12/d3d12-pipeline.cpp:479` and passed at `src/d3d12/d3d12-command.cpp:867` | Not reported |
| RKB-14 | On Vulkan, the barrier that slang-rhi records before a build for its scratch buffer covers the shader stages and shader accesses only, so two builds that share a scratch buffer are not ordered, whether one command buffer holds both or the next submission reuses the buffer without a wait. The smallest input is two calls of `CommandEncoder::build_acceleration_structure` with the same scratch buffer, such as two builds of bottom-level structures of one triangle, in one encoder or in two submissions with no wait on the host between them | `ICommandEncoder::buildAccelerationStructure`, through `CommandEncoder::build_acceleration_structure`, on Vulkan | The Khronos validation layer with synchronization validation reported `SYNC-HAZARD-WRITE-AFTER-WRITE` for `vkCmdBuildAccelerationStructuresKHR` on the NVIDIA RTX 4070 Laptop GPU and on lavapipe, on 2026-11-29 for two builds in one encoder and on 2026-12-24 for two submissions. No wrong result was observed. The crate does not guard against it, and its documentation states the limit for one command buffer and across submissions | `requireBufferState(scratchBuffer, ResourceState::UnorderedAccess)` at `src/vulkan/vk-command.cpp:1267`, whose barrier takes its accesses and stages from `src/vulkan/vk-utils.cpp:382-383` and `:432-433` | Not reported |
| RKB-15 | On the CUDA and CPU device types, a compute entry point named `main` cannot be found after compilation. Slang renames it, and slang-rhi looks it up under its original name. The smallest known input is any compute entry point named `main`, such as one with `[shader("compute")]` and `[numthreads(4, 1, 1)]` that writes a `RWStructuredBuffer<float>` | `IDevice::createComputePipeline`, through `Device::create_compute_pipeline`, on a device of the type `Cuda` or `Cpu` | Slang reports `warning[E40100]: entry point 'main' has been renamed to 'main_0'`. On CUDA, `cuModuleGetFunction` returns `CUDA_ERROR_NOT_FOUND`, and on the CPU the lookup of the symbol returns null, so the creation fails and the crate reports the kind `Compile`. Observed on the NVIDIA RTX 4070 Laptop GPU and on the CPU of the development container. The same entry point works on Vulkan and D3D12 | The name that slang-rhi keeps at `src/shader.cpp:161`, the lookups by that name at `src/cuda/cuda-pipeline.cpp:85` and `src/cpu/cpu-pipeline.cpp:44`, and the renaming in `source/slang/emission/slang-emit-c-like.cpp:1130` of Slang, read | Not reported |
| RKB-17 | The CPU backend sets only the largest counts of thread groups of a dispatch in `DeviceLimits` and reports every other field as 0, among them the size of a thread group, the number of threads of a group, the size of a buffer, the dimensions of textures, and the vertex streams. The smallest input is any device of the type `Cpu` | `IDevice::getInfo`, which `Device::new` reads for `DeviceInfo` (RHI-29) | Every limit that slang-rhi reports for the CPU is 0, by a reading, apart from the largest counts of thread groups, which are 4294967295 along each axis. A check that took 0 as a limit would refuse every kernel, with "the thread group of the kernel has 4 threads along the axis x, more than the 0 that the device allows". The crate reads a limit of 0 as one that the device does not report (RHI-45), which keeps the checks on the devices that report their limits and is not a guard against this defect | `src/cpu/cpu-device.cpp:35-38`, read | Not reported |
| RKB-18 | On Vulkan, the barriers that slang-rhi records for `convertCooperativeVectorMatrix` cover the shader stages and shader accesses only, while Vulkan runs the conversion in a stage of its own with transfer accesses. By a reading, the smallest input is one command buffer with a dispatch that writes a matrix buffer, a conversion that reads it, and a dispatch that reads the result | `ICommandEncoder::convertCooperativeVectorMatrix`, through `CommandEncoder::convert_cooperative_vector_matrices`, on Vulkan | Not observed, because the defect was read in the source and not reproduced. By the reading, neither dispatch is ordered with the conversion. A probe of the smallest input on the NVIDIA adapter gave no wrong value (Section 3.3) | `src/vulkan/vk-command.cpp:1528-1561` requires the states `UnorderedAccess` and `ShaderResource`, whose stages and accesses come from `src/vulkan/vk-utils.cpp:364-435`. Vulkan names `VK_PIPELINE_STAGE_2_CONVERT_COOPERATIVE_VECTOR_MATRIX_BIT` with `VK_ACCESS_2_TRANSFER_READ_BIT` and `VK_ACCESS_2_TRANSFER_WRITE_BIT` | Not reported |
| RKB-19 | On Vulkan, the global barrier of slang-rhi makes earlier writes visible to later reads only, so it does not cover a write after a write. By a reading, the smallest input is one command buffer with two dispatches that write the same element of a buffer through its device address, with a global barrier between them | `ICommandEncoder::globalBarrier`, through `CommandEncoder::global_barrier`, on Vulkan | Not observed, because the defect was read in the source and no probe gave a wrong value. By the rules of Vulkan, the second write is not ordered with the first | `cmdGlobalBarrier` in `src/vulkan/vk-command.cpp:1605-1628` sets only `VK_ACCESS_MEMORY_READ_BIT` as the access after the barrier | Not reported |
| RKB-20 | On Vulkan, slang-rhi records no barrier between two consecutive uploads of one command encoder into one buffer, so uploads whose ranges overlap are not ordered. The smallest input is two calls of `CommandEncoder::upload_buffer` in one encoder with overlapping ranges of one buffer and no other use of the buffer between them | `ICommandEncoder::uploadBufferData`, through `CommandEncoder::upload_buffer`, on Vulkan | The Khronos validation layer with synchronization validation reported `SYNC-HAZARD-WRITE-AFTER-WRITE` for `vkCmdCopyBuffer` on the NVIDIA adapter and on lavapipe. The probe read the expected bytes on both. The crate does not guard against it, and the documentation of `upload_buffer` states the limit. For handles, the crate trusts an order that slang-rhi does not enforce, because the later upload sets the record (RHI-83). The input is an upload into a buffer, with or without handles, then in the same encoder an `upload_buffer_with_handles` that covers the whole buffer, and after the submission a bind that reads the handles. The shader could then read the handles or other bytes of the earlier upload, or a mix of both, while the crate checked only the handles of the later one. This was derived from the rules of the record and not observed | `StateTracking::setBufferState` at `src/state-tracking.h:53`, which adds a barrier only when the state of the buffer changes or is `UnorderedAccess`, while each upload requires the state `CopyDestination` (`src/vulkan/vk-command.cpp:244`) | Not reported |
| RKB-21 | On the CPU and CUDA, a `ConstantBuffer` inside an array of structures is bound at the wrong place. The smallest input is `struct C { float v; }; struct T { float2 x; ConstantBuffer<C> c; }; uniform T t[2];` and a compute kernel that reads the constant buffer of each element, with both objects set through `ShaderObject::object`. A plain `ConstantBuffer<C> t[2]` is right there. On Vulkan, both shapes meet RKB-5 | The binding of the root shader object at `IComputePassEncoder::dispatchCompute`, through `ComputePassEncoder::dispatch`, on a device of the type `Cpu` or `Cuda` | On the CPU, the process crashes with `SIGSEGV` after the dispatch is recorded. On CUDA, slang-rhi reports "CUDA call failed" and the process aborts. Observed on x86_64 Linux on 2026-12-23 | By a reading: slang-rhi writes the address of each sub-object with `uniformOffset += sizeof(void*)` and ignores the stride of the structure (`src/cpu/cpu-shader-object.cpp:170`, `src/cuda/cuda-shader-object.cpp:245`) | Not reported |
| RKB-22 | On CUDA with OptiX, an update whose source is another structure than its destination ignores the source, so OptiX updates whatever the destination holds. The smallest input is a structure built with `ALLOW_UPDATE` and a build with `AccelerationStructureBuildMode::Update` from it into a second structure, which a ray then traces. An update in place does not meet the defect | `ICommandEncoder::buildAccelerationStructure`, through `CommandEncoder::build_acceleration_structure`, on a device of the type `Cuda` | No error, and every ray misses. Observed on the NVIDIA RTX 4070 Laptop GPU on 2026-12-24. The same program hits on Vulkan. The crate does not guard against it, and its documentation states that an update works only in place there | `buildAccelerationStructure` takes `src` and never reads it, and passes only the buffer of `dst` to `optixAccelBuild` (`src/cuda/optix-api-impl.cpp:1392-1434`) | Not reported |
| RKB-23 | On CUDA with OptiX, a copy with the mode `Clone` runs a compaction. The smallest input is a structure built without `ALLOW_COMPACTION` and a copy of it with `AccelerationStructureCopyMode::Clone`, which a ray then traces | `ICommandEncoder::copyAccelerationStructure`, through `CommandEncoder::copy_acceleration_structure`, on a device of the type `Cuda` | No error, and every ray misses. With a source built with `ALLOW_COMPACTION`, the copy works. Both observed on the NVIDIA RTX 4070 Laptop GPU on 2026-12-24. The crate does not guard against it, and its documentation states that such a copy needs a source built with the flag | The body of the case `Clone`, with its `break`, is inside `#if 0`, so the case falls through to the case `Compact` and its `optixAccelCompact` (`src/cuda/optix-api-impl.cpp:1481-1514`) | Not reported |
| RKB-24 | On Vulkan, slang-rhi records no barrier after an update in place, so a later read of the structure is not ordered with the write of the update. The smallest input is a structure built with `ALLOW_UPDATE`, an update of it in place, and a copy from it in a later submission | `ICommandEncoder::buildAccelerationStructure` with the same structure as source and destination, through `CommandEncoder::build_acceleration_structure`, on Vulkan | The Khronos validation layer with synchronization validation reported `SYNC-HAZARD-READ-AFTER-WRITE` for the copy on the NVIDIA RTX 4070 Laptop GPU on 2026-12-24, and nothing for a copy after a full rebuild. With its setting `syncval_shader_accesses_heuristic`, which is off by default, the layer also reported `SYNC-HAZARD-READ-AFTER-WRITE` for a ray query after an update and `SYNC-HAZARD-WRITE-AFTER-WRITE` for a second update, on lavapipe on 2026-12-27. No wrong value was seen. The crate leaves the barrier to the caller, and its documentation recommends `CommandEncoder::global_barrier` after the update (Section 10.4), which `slango` records (SLO-50 of `docs/design/slango.md`). That barrier covers later reads only (RKB-19). By a reading, it orders a second update only together with the barrier from read to write that slang-rhi records before that update. Also by a reading, no barrier precedes the query of the compacted size that follows an update in the same command, so a compaction after an update can read a wrong size. No caller can put a barrier there, and the layer reports nothing for it | `cmdBuildAccelerationStructure` requires the state `AccelerationStructureWrite` for the destination and then `AccelerationStructureRead` for the source (`src/vulkan/vk-command.cpp:1260-1264`), and commits both barriers before the build (`:1390`). For one buffer, the tracked state is then `AccelerationStructureRead`, which is also its default state (`src/vulkan/vk-device.cpp:2253`), so neither the end of the command buffer nor a later read adds a barrier (`src/state-tracking.h:53`, `:228-236`). The query of the compacted size follows the build (`src/vulkan/vk-command.cpp:1406-1409`) and requires the same state (`:1913-1917`) | Not reported, because commit `280d4d98c732f09e828180c3a62e75076a09a135` of 2026-11-20 fixes it upstream, <https://github.com/shader-slang/slang-rhi/pull/980>. Slang 2026.24.1 and 2026.24.2 contain the commit, and Slang 2026.24 and the recorded 2026.23.1 do not. That it fixes the defect is a reading of the commit, and the fix was not run. By that reading, `cmdBuildAccelerationStructure` requires `AccelerationStructureWrite` for the destination after `AccelerationStructureRead` for the source. An update in place then leaves the buffer tracked as written, so the query of the compacted size, a later read, and a later update each get a barrier. The commit also implements `ICommandEncoder::queryAccelerationStructureProperties` on Vulkan, which the recorded slang-rhi does not |
| RKB-25 | On Vulkan, slang-rhi records no barrier between two builds of one command encoder into the same destination, so their writes are not ordered. The smallest input is two builds of one triangle into one bottom-level structure in one encoder, each with a scratch buffer of its own | `ICommandEncoder::buildAccelerationStructure`, through `CommandEncoder::build_acceleration_structure`, on Vulkan | The Khronos validation layer with synchronization validation reported `SYNC-HAZARD-WRITE-AFTER-WRITE` on the destination on 2026-12-24. The crate does not guard against it, and its documentation tells a program to record the two builds into two command buffers | Each build requires the state `AccelerationStructureWrite` for its destination (`src/vulkan/vk-command.cpp:1260`), and `StateTracking::setBufferState` adds a barrier only when the state changes or is `UnorderedAccess` (`src/state-tracking.h:53`) | Not reported |
| RKB-26 | The bind of a pipeline aborts the process when the program has an array of resources without a length or with a link-time length. The smallest known inputs are a compute kernel with `StructuredBuffer<float> table[];`, and one with `extern static const int N = 2;` and `StructuredBuffer<float> table[N];`, each also with two `uniform float` parameters and one `RWStructuredBuffer<float>` | `IComputePassEncoder::bindPipeline`, through `ComputePass::bind_pipeline`, on a device of the type `Vulkan` or `Cpu` | Without a length, "Assertion failed: index < m_size" (`src/core/short_vector.h:187`), and with the link-time length, "Assertion failed: new_data != nullptr" (`src/core/short_vector.h:582`). Both observed on Vulkan on the NVIDIA adapter. On the CPU, the abort was observed for the array without a length and for a length that another module exports. On a device of the type `Cpu`, an array of `DescriptorHandle` with a link-time length aborts the process as well. It does so also when the kernel does not use the array, when the array is inside a `ConstantBuffer` or a `ParameterBlock`, and when only another entry point uses it. A fixed length works there, and on Vulkan the kernel with the link-time length runs. Not run on CUDA or D3D12. The crate does not guard against it, and its documentation states the limit | Read in the source: Slang reports the binding count of the range as unbounded or unknown, which is -1 or -2, and the shader object layouts add it to their slot count without a check (`src/vulkan/vk-shader-object-layout.cpp:347`, `:362`, `src/cpu/cpu-shader-object-layout.cpp:26`, `:66`, `:70`) | Not reported |
| RKB-110 | A change of the state of one layer of a texture also changes every later layer of the same mip levels, because the loop ignores the count of layers of its range. By a reading, the smallest input is a 2D array of 2 layers and one dispatch that samples layer 1 through one view and then writes layer 0 through another | The binding of the root shader object at `IComputePassEncoder::dispatchCompute`, and every other command that needs a texture in a state, on Vulkan and D3D12 | Not observed, because the defect was read in the source and not reproduced. By the reading, layer 1 is in the state `UnorderedAccess` while the shader samples it as a shader resource. The input is valid use of the graphics API. The crate does not guard against the defect, and its documentation states the limit (Section 12) | `for (uint32_t layer = subresourceRange.layer; layer < layerCount; ...)` at `src/state-tracking.h:90`, where `layerCount` is that of the whole texture (`:89`) | Not reported |
| RKB-111 | The Vulkan backend ignores the bias of the level of detail of a sampler. By a reading, the smallest input is a `SamplerDesc` with `mipLODBias` set to 1 | `IDevice::createSampler` on Vulkan | Not observed, because the defect was read in the source and not reproduced. By the reading, the sampler has the bias 0 and no call fails. The backends for D3D12, D3D11, and CUDA apply the bias. The crate offers no bias (RHI-68) | `src/vulkan/vk-sampler.cpp:60-143` never reads `mipLODBias`, against `src/d3d12/d3d12-device.cpp:1823`, `src/d3d11/d3d11-sampler.cpp:34`, and `src/cuda/cuda-sampler.cpp:45` | Not reported |
| RKB-112 | On Vulkan, a view of one face of a cube texture gets the view type of a cube, also as a render target. Whether Vulkan allows that type only for 6 layers is not confirmed (RHA-34). By a reading, the smallest input is a cube texture with `RenderTarget` and a render pass into a view of its layer 0 | `ITexture::createView` and `ICommandEncoder::beginRenderPass` on Vulkan | Not observed, because the defect was read in the source and not reproduced. If RHA-34 holds, `vkCreateImageView` gets an invalid description. D3D12 gives such a view the dimension of a 2D array. The crate does not reach the defect, because it refuses `RENDER_TARGET` for a cube and a view of one face (RHI-60, RHI-62) | `src/vulkan/vk-texture.cpp:210-215`, which `isRenderTarget` does not change for a cube as it does for a 3D texture (`:206-209`), against `src/d3d12/d3d12-texture.cpp:265-273` | Not reported |
| RKB-113 | On CUDA, a view for a read-write parameter ignores its range of layers. By a reading, the smallest input is a 2D array of 2 layers and a kernel that writes through a view of layer 1 | The binding of the root shader object at `IComputePassEncoder::dispatchCompute` on a device of the type `Cuda` | Not observed, because the defect was read in the source and not reproduced. By the reading, the backend selects layer 0 for the write instead of layer 1. No write through such a view was tried, and the array also lacks the flag of RKB-114. The defect concerns read-write use only. The crate does not reach it, because it refuses `UNORDERED_ACCESS` on CUDA (RHI-66), and the owner's decision on that refusal covers this defect as well | `TextureImpl::getSurfObject` uses only `range.mip` (`src/cuda/cuda-texture.cpp:242-260`) | Not reported |
| RKB-114 | On CUDA, `createTexture` ignores the usage `UnorderedAccess` and creates every array without the flag for surface access. By a reading, the smallest input is a 2D texture of one mip level with `UnorderedAccess` and a kernel that writes it | `IDevice::createTexture` on a device of the type `Cuda` | No wrong result observed. The missing flag was read in the source, and the kernel writes through a surface object of an array that lacks the flag with which CUDA documents such a write. In the one case that a probe tried, every texel was right and no error occurred (Section 11.10.1). The crate does not reach the defect, because it refuses `UNORDERED_ACCESS` on CUDA (RHI-66) by the owner's decision that this section states | `DeviceImpl::createTexture` sets no such flag for any usage or shape (`src/cuda/cuda-texture.cpp:262-494`), against `createTextureFromSharedHandle`, which sets `CUDA_ARRAY3D_SURFACE_LDST` for `UnorderedAccess` (`:559-562`) | Not reported |
| RKB-115 | On Vulkan, `createTexture` ignores the result of the upload of the initial data. By a reading, the smallest input is a texture with initial data whose staging allocation fails | `IDevice::createTexture` on Vulkan | Not observed, because the defect was read in the source and not reproduced. By the reading, the creation succeeds and the contents of the texture are undefined. The crate does not guard against it | The call of `uploadTextureData` in `DeviceImpl::createTexture` drops its result (`src/vulkan/vk-texture.cpp:454-461`) | Not reported |
| RKB-116 | On Vulkan, a sampler whose smallest level of detail is above 1000 is invalid, because slang-rhi limits the largest level to 1000 and leaves the smallest one as it is. The smallest observed input is a sampler with `with_level_range(3e9, 3e9)`. By a reading, every smallest level above 1000 has the same effect | `IDevice::createSampler`, through `Device::create_sampler`, on Vulkan | The Khronos validation layer reported `VUID-VkSamplerCreateInfo-maxLod-01973` on lavapipe on 2026-12-25, "pCreateInfo->minLod (3000000000.000000) is greater than maxLod (1000.000000)". The creation succeeds, and no crash or wrong result is known to come from the defect. A kernel on lavapipe read the first mip level instead of the last one, but it did so also with the valid sampler that the backend `wgpu` of `slango` creates for the same range, so the wrong level is no evidence for this defect. The range itself is valid use of Vulkan. `create_sampler` refuses a smallest level above 1000 (RHI-68, and Section 3.1), so the crate does not reach the defect | `maxLod` is `clamp(desc.maxLOD, samplerInfo.minLod, VK_LOD_CLAMP_NONE)`, and that constant is 1000 (`src/vulkan/vk-sampler.cpp:126-127`). The other backends were not read | Not reported |
| RKB-117 | On CUDA, a texture with several mip levels and no sampler in its description gives the first level for every level that a shader asks for. The smallest input is a 2D texture of `Rgba32Float` with 3 levels and a kernel that calls `SampleLevel` at level 1 | `IDevice::createTexture` on a device of the type `Cuda`, and a read of the texture in a kernel | Wrong values without an error, observed on the NVIDIA RTX 4070 on 2026-12-26 for a 2D texture, an array, a 3D texture, and a cube. For the 3D texture, level 2 gave 12.25, which is the value of level 0, instead of 4096.1875. With a sampler in the description whose largest level of detail is 1000, a kernel read every level correctly. The crate therefore puts such a sampler into the description (RHI-66), which is the third approved exception | slang-rhi leaves the largest level of detail of the texture object at 0 (`src/cuda/cuda-texture.cpp:276-290`) | Fix proposed in the draft pull request <https://github.com/shader-slang/slang-rhi/pull/1055> of 2026-12-27, which gives a texture without a sampler the default largest level of `SamplerDesc`. It is open and not merged |
| RKB-118 | On CUDA, binding a view of some mip levels of a cube aborts the process. The smallest input is a cube of `Rgba32Float` with 3 levels and a view that starts at level 1 | The bind of a view from `ITexture::createView` on a device of the type `Cuda` | `cuTexObjectCreate` returns `CUDA_ERROR_INVALID_VALUE`, and an assertion of slang-rhi aborts the process. Observed on the NVIDIA RTX 4070 on 2026-12-26 in `Rgba32Float`, `Rgba8Unorm`, and `R32Uint`. The same views of 2D, 2D array, and 3D textures work. Those of cube arrays with one cube and with two work as well, observed on the NVIDIA RTX 4070 on 2026-12-27. No program reaches the defect through the crate, because `Texture::view` refuses such a view on CUDA (RHI-66), which is part of the third approved exception | The assertion is at `src/cuda/cuda-texture.cpp:236`. The cause: slang-rhi passes 5 as `lastLayer` for a cube (`:233-234`), whose array lacks the flag `CUDA_ARRAY3D_LAYERED` (`:419`). The reference of the driver API says of `firstLayer` and `lastLayer`: "For non-layered resources, this value has to be zero". With a range of zero in the `main` of slang-rhi at `8f58663`, the view works, as a run on the NVIDIA RTX 4070 on 2026-12-27 confirmed | Fix proposed in the draft pull request <https://github.com/shader-slang/slang-rhi/pull/1056> of 2026-12-27, which passes that range. It also refuses a view of only some faces of a cube on CUDA with `SLANG_E_NOT_AVAILABLE`. It is open and not merged |
| RKB-119 | On CUDA, slang-rhi creates the texture object of a texture of integers with a linear filter. The smallest input is a 2D texture of `R32Uint` and a kernel that samples it 0.25 texels in x away from a texel centre, with a sampler with the filter `Point` | The bind of a texture of integers on a device of the type `Cuda` | The sample does not give the nearest texel, and no error occurs. Observed on one GPU, the NVIDIA RTX 4070, on 2026-12-26 for 2D textures of `R32Uint`, `R32Sint`, and `Rgba8Uint`, where the samples gave a linear blend of the neighbouring texels or a value close to it. CUDA does not specify the value of such a sample, so another GPU or driver can give another one. The CUDA C Programming Guide says: "Linear texture filtering may be done only for textures that are configured to return floating-point data" [CUDA-GUIDE]. The crate still offers textures of integers on CUDA. A refusal would be a guard against this defect, which Hard Rule 14 of `AGENTS.md` allows only with the owner's approval, and the owner has not given it. This applies the rule and is not a decision of the owner. `Load` and samples at the texel centres give exact values (Section 11.10.1), and the documentation of `ShaderObject::set_sampler` states the limit | The default settings hold a linear filter (`src/cuda/cuda-texture.cpp:284-289`), and `getTexObject` adds `CU_TRSF_READ_AS_INTEGER` (`:225-226`) | Not reported |
| RKB-120 | On Vulkan, `getDescriptorHandle` of an acceleration structure returns an index into the bindless descriptor set, while the SPIR-V that Slang generates by default takes the handle as the device address of the structure. By a reading, the smallest input is a compute kernel with a `uniform DescriptorHandle<RaytracingAccelerationStructure>` that traces a ray query, with the handle that `getDescriptorHandle` returns set through `IShaderObject::setDescriptorHandle` | `IAccelerationStructure::getDescriptorHandle` on Vulkan | Observed in part. In a probe, the generated SPIR-V converted the handle with `OpConvertUToAccelerationStructureKHR` and held no variable of a descriptor heap (Section 11.11.1). That `getDescriptorHandle` returns an index was read in the source, and no ray was traced through such a handle. By the reading, the shader traces against a small number as an address, which is not valid use of Vulkan. The crate does not make this call on Vulkan (RHI-82). The interface may be meant for a shader that declares a descriptor heap of its own | `BindlessDescriptorSet::allocAccelerationStructureHandle` returns the slot (`src/vulkan/vk-bindless-descriptor-set.cpp:327-358`). In Slang, `source/slang/hlsl.meta.slang:29747-29748` converts the 8 bytes to a structure, and `docs/user-guide/03-convenience-features.md:810` documents the address | Not reported |
| RKB-121 | On Vulkan, slang-rhi creates the set layout of the bindless descriptors without a call of `vkGetDescriptorSetLayoutSupport`. A layout with more descriptors than `maxPerSetDescriptors`, whose guaranteed minimum is 1024, is valid only when that call reports support (the valid usage rule 09582 of the Vulkan specification). By a reading, the smallest input is a device with the default `DeviceDesc::bindless`, whose 3328 descriptors already exceed 1024 | `IRHI::createDevice`, through `Device::new`, on a Vulkan device with the feature `Bindless` | Not observed, because the defect was read in the source and not reproduced. By the reading, a device with the minimum of `maxPerSetDescriptors` gets a layout that is not valid use of Vulkan. The crate does not guard against it | `BindlessDescriptorSet::initialize` calls `vkCreateDescriptorSetLayout` at `src/vulkan/vk-bindless-descriptor-set.cpp:128-137`. The source names `vkGetDescriptorSetLayoutSupport` only in the list of functions that it loads (`src/vulkan/vk-api.h:303`) | Not reported |
| RKB-123 | On Vulkan, slang-rhi binds each `ParameterBlock` one descriptor set too high when the program also has push constants and nothing else in set 0. The smallest input is `struct O { RWStructuredBuffer<float> c; };`, `ParameterBlock<O> o;`, and a compute entry point with the parameter `uniform uint width` whose body is `o.c[t.x] = width;`. A `[[vk::push_constant]]` buffer in place of the `uniform` parameter has the same effect, and so does a `uniform` parameter of a vertex or fragment entry point beside a global block | `IDevice::createShaderProgram`, whose layout is wrong, and then the binding of the root shader object at `IComputePassEncoder::dispatchCompute` or at a draw, on Vulkan | Run on lavapipe on 2026-12-27: the kernel writes nothing, a draw gives zeros instead of the colour in the block, or the process ends with `SIGSEGV`. Through the safe API of `slango`, a dispatch of the smallest input returned `Ok` without a result in 13 of 20 runs and crashed in 7. The Khronos validation layer reported `VUID-VkComputePipelineCreateInfo-layout-07988` or `VUID-VkComputePipelineCreateInfo-layout-07990` for a dispatch. Two ways around it work in these runs: put the value into a `ParameterBlock`, or add a global parameter that lands in set 0, such as a global `uniform`. An explicit `[[vk::binding(0, 0)]]` on the block does not help. By a reading, D3D12, CUDA, and the CPU do not have the defect. The crate does not guard against it | By a reading that no patch confirmed, and that fits the reflection and the messages of the layer, `_addDescriptorRangesAsValue` gives a set that holds only push constants an index, with an empty layout (`src/vulkan/vk-shader-object-layout.cpp:92-101`), while the SPIR-V keeps the set numbers of Slang | Reported, <https://github.com/shader-slang/slang/issues/12349>, which is open and describes the defect for a storage image in the block. The draft pull request <https://github.com/shader-slang/slang-rhi/pull/810> is open and not merged (both read on 2026-12-27) |
| RKB-125 | On Vulkan, a callable, miss, or closest hit entry point with a `uniform` parameter of its own ends the process. The smallest input is the program of KB-51 of `docs/design/slang-compiler.md` with the parameter `uniform float scale` on its callable entry point and the body `d.v = d.v * scale;`. A miss or closest hit entry point with such a parameter has the same effect, even when no ray reaches it | `IRayTracingPassEncoder::dispatchRays`, which binds the root shader object, on Vulkan | Run on lavapipe on 2026-12-27, with and without a global `uniform` in the program: the process aborts with "Assertion failed: pushConstantRangeIndex < m_pushConstantRanges.size()". With a closest hit entry point and a global `uniform`, 5 of 6 runs ended with `SIGSEGV` or an error of `malloc` instead, which points to heap corruption whose line is not known. `slango` does not reach the defect, because it refuses such an entry point with `UnsupportedParameter`, which was run for a callable entry point and read for the others. The way around it is to declare the value as a global parameter. The crate does not guard against it | The assertion is at `src/vulkan/vk-shader-object.cpp:393`, and its handler calls `std::abort` (`src/core/assert.cpp:27`). The reflection of the program shows the value as a constant buffer. By a reading, `bindAsEntryPoint` sends the data of every stage except ray generation to push constants (`src/vulkan/vk-shader-object.cpp:357-361`) | Not reported |
| RKB-129 | On CUDA, slang-rhi creates every array without the flag for texture gather, although Slang generates `tex2Dgather` for `Gather`. By a reading, the smallest input is a 2D texture of any format, even a floating-point one, and a kernel that calls `Gather` on it | `IDevice::createTexture` on a device of the type `Cuda`, and a `Gather` in a kernel | Not observed, because the defect was read in the source and not reproduced. The CUDA C Programming Guide says: "Texture gather is only supported for CUDA arrays created with the cudaArrayTextureGather flag" [CUDA-GUIDE]. The crate does not guard against the defect | `cuArrayCreate` takes no flags (`src/cuda/cuda-texture.cpp:346-354`), and slang-rhi only defines `CUDA_ARRAY3D_TEXTURE_GATHER` and never uses it (`include/slang-rhi/cuda-driver-api.h:747`). Slang writes `tex2Dgather` at `source/slang/hlsl.meta.slang:5042-5045` of Slang | Not reported |
| RKB-130 | On Vulkan, a submission waits for its fences at the stage `VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT`, which does not order the commands of the submission after the wait. The smallest input is a submission that signals a fence and a second one that waits for that value and reads what the first wrote | `ICommandQueue::submit` with `waitFences`, through `CommandQueue::submit_with` with `SubmitDesc::with_wait`, on Vulkan | An API dump on lavapipe shows that slang-rhi passes this stage. In an equivalent plain Vulkan program, without slang-rhi, synchronization validation reported `SYNC-HAZARD-READ-AFTER-WRITE` for a wait at this stage on the NVIDIA adapter and on lavapipe, and nothing for a wait at `ALL_COMMANDS` or `TRANSFER`. Commands that run before the signal were not observed: through `slang-rhi-sys`, the NVIDIA driver 620.85.02 held them back in 23 of 23 trials and lavapipe in 26 of 26. That is the behaviour of these two drivers and no guarantee, and no other driver was tried. The crate does not guard against it | The default of the parameter `stage` of `addWaitSemaphore` (`src/vulkan/vk-command.cpp:2132`), which the loop over the fences uses (`:2148`) | Not reported |
| RKB-131 | On CUDA, a submission sets the values that it signals before the GPU has finished its work, so a fence reports work as complete too early. By a reading, the smallest input is one submission of a dispatch that signals a fence, followed by a read of the value of the fence | `ICommandQueue::submit` with `signalFences`, on a device of the type `Cuda` | Not observed, because the defect was read in the source and not reproduced. By the reading, the fence holds the value when `submit` returns, whether the dispatch has finished or not. The crate cannot reach it, because `Device::create_fence` fails on CUDA (RHI-90). On 2026-12-25, the owner approved this refusal as an exception to Hard Rule 14 of `AGENTS.md`, because a fence would otherwise report work that still runs as finished. The approval covers only this refusal and no other guard. The refusal can be lifted when slang-rhi signals a CUDA fence only after the work has finished | `submit` calls `setCurrentValue` for each fence right after it has started the command buffers (`src/cuda/cuda-command.cpp:1316-1320`) | Not reported |
| RKB-132 | On D3D12, a wait on the host for a fence can report success before the fence has reached the value, and a long finite timeout can end early. Each fence reuses one auto-reset event, which `waitForFences` never resets. By a reading, the smallest input for the first is a wait for the value 1 that times out, the signal of 1, and then a wait for the value 2, which nothing has reached. For the second, it is a wait with a finite timeout above about 49.7 days | `IDevice::waitForFences`, through `Fence::wait`, on D3D12 | Not observed, because the defect was read in the source and not reproduced. By the reading, the signal of 1 sets the event, so the wait for 2 returns `SLANG_OK` at once. The timeout wraps in the cast to 32-bit milliseconds. The crate does not guard against it, and the documentation of `Fence::wait` names `Fence::current_value` as the authority (RHI-94) | The event at `src/d3d12/d3d12-fence.cpp:44-50`, and the wait at `src/d3d12/d3d12-device.cpp:2200-2215`, with the cast at `:2211` | Not reported |
| RKB-133 | On Vulkan, an indirect draw without indices that has a count buffer reads the count from the wrong place, because slang-rhi passes the offset of the arguments as the offset of the count. By a reading, the smallest input is one such draw whose count buffer has another offset than its argument buffer | `IRenderPassEncoder::drawIndirect` with a count buffer, on Vulkan | Not observed, because the defect was read in the source and not reproduced. The crate cannot reach it, because it passes no count buffer (RHI-95) | `cmdDrawIndirect` passes `cmd.argBuffer.offset` as the offset of the count (`src/vulkan/vk-command.cpp:968`). `cmdDrawIndexedIndirect` passes the right one (`:1007`) | Not reported |
| RKB-134 | On Vulkan, slang-rhi records no barrier that makes a copy into a buffer in `ReadBack` memory visible to the host, which Vulkan requires before the host reads it, also from coherent memory. By the deduction, the smallest input is a copy into such a buffer whose submission has finished, followed by a map and a read of the buffer | `ICommandEncoder::copyBuffer` and `IDevice::mapBuffer`, through `CommandEncoder::read_back`, `Readback::read`, and `Readback::read_into`, on Vulkan | Deduced from the source and the Vulkan specification, and never observed. By the deduction, the host can read stale bytes. The crate does not guard against it | A buffer outside `DeviceLocal` memory never changes its state (`src/state-tracking.h:44-58`), so no barrier follows the copy (`src/vulkan/vk-command.cpp:239-254`) | Not reported |
| RKB-135 | On the CPU, a wait on the host with a finite timeout above a limit between 230 and 240 years reports a value that the fence has already reached as not reached. The smallest known input is a wait for a reached value with a timeout of 240 years | `IDevice::waitForFences`, through `Fence::wait`, on a device of the type `Cpu` | The wait times out at once. Reproduced on Linux on 2026-12-25 with 240 years and with `i64::MAX`, `i64::MAX + 1`, and `u64::MAX - 1` nanoseconds. Zero, 100 years, 230 years, `u64::MAX` nanoseconds, and `Duration::MAX` give the right result. The crate does not guard against it, and the documentation of `Fence::wait` states the limit | Read in the source: the timeout, or its sum with the start time, overflows signed 64 bits, so the end time lies in the past and the loop that reads the fence never runs (`src/cpu/cpu-fence.cpp:66-69`). With libstdc++, the start time counts from 1970, so the overflow begins at about 235 years in 2026 | Not reported |
| RKB-136 | On Vulkan, slang-rhi calls the label functions of `VK_EXT_debug_utils` whenever `vkGetDeviceProcAddr` returns a pointer, also when the extension is off, although Vulkan then forbids the call. The smallest input is a debug group in a command encoder of a device without the extension, under a layer that returns the pointers | `ICommandEncoder::pushDebugGroup`, `popDebugGroup`, and `insertDebugMarker`, on Vulkan | With the extension off, `VK_LAYER_LUNARG_api_dump` and the Khronos validation layer return a pointer, and the API dump layer then crashes with `SIGSEGV` at the call. Without a layer, lavapipe returns null. The NVIDIA driver was not checked. The crate cannot reach the defect, because it makes no native label call on a Vulkan device without `with_debug_labels` (RHI-98) | The only check is that the pointer is not null (`src/vulkan/vk-command.cpp:1640`, `:1661`, `:1670`) | Not reported |
| RKB-137 | On Vulkan, slang-rhi reports the feature `TimestampQuery` on every device and does not check `timestampValidBits` of the queue family that it chooses. By a reading, the smallest input is one timestamp on a device whose first queue family with graphics and compute reports 0 valid bits | `IDevice::hasFeature` with `Feature::TimestampQuery`, and `ICommandEncoder::writeTimestamp`, through `CommandEncoder::write_timestamp` and `CommandEncoder::read_back`, on Vulkan | Not observed, because the defect was read in the source and not reproduced. By the reading, `vkCmdWriteTimestamp` then breaks `VUID-vkCmdWriteTimestamp-timestampValidBits-00829`. The crate cannot detect the case, and Section 9.1 lists it | `addFeature(Feature::TimestampQuery)` without a condition (`src/vulkan/vk-device.cpp:1875`), and the choice of the queue family by its flags alone (`src/vulkan/vk-device.cpp:1568`, `src/vulkan/vk-api.cpp:281`) | Not reported |
| RKB-138 | On D3D12, a query of work that never finished counts as resolved once the device is removed, because slang-rhi takes the value `UINT64_MAX` of its tracking fence as the last finished submission. By a reading, the smallest input is one submission that writes a timestamp, a removal of the device before the submission finishes, and a read of the state of the query | `IQueryPool::getResultState` and `IQueryPool::getResult`, through `TimestampPool::read`, `CompactedSizeQuery::read`, `Readback::is_ready`, `Readback::read`, and `Readback::read_into`, on D3D12 | Not observed, because the defect was read in the source and not reproduced. By the reading, the query then stays resolved. `TimestampPool::read` and `CompactedSizeQuery::read` can return results of work that never finished. `Readback::is_ready` can return `true` for a copy that never finished, and `Readback::read` and `Readback::read_into` can return wrong bytes, unless mapping the buffer fails on the removed device. The values are wrong, and reading them is sound only if a removed device no longer writes to the buffer, which the crate assumes and nothing has verified. The crate does not guard against it, and the documentation of these methods states the limit | `updateLastFinishedID` stores `m_trackingFence->GetCompletedValue()` without a check (`src/d3d12/d3d12-command.cpp:2143-2147`), and `getResultState` compares it with the submission and marks the query as resolved (`src/d3d12/d3d12-query.cpp:98-105`, and `:236-243` for a compacted size) | Not reported |
| RKB-139 | On Vulkan, slang-rhi records no barrier between two render passes that use the same target one after the other, so the load of the second is not ordered with the store of the first. The smallest input is two render passes in one command encoder into one colour and one depth texture, where the second loads what the first stored | `ICommandEncoder::beginRenderPass`, through `CommandEncoder::render_pass`, on Vulkan | The Khronos validation layer reported `SYNC-HAZARD-READ-AFTER-WRITE` at `vkCmdBeginRenderingKHR` twice, once for colour and once for depth, and an API dump shows `vkCmdEndRenderingKHR` directly before the next `vkCmdBeginRenderingKHR`. With one submission for each pass, only the message for depth stays. The layer reports the hazard only with the setting `khronos_validation.syncval_load_op_after_store_op_validation = true`, which is off by default. No wrong pixel was observed, and the pixels were right on lavapipe, but another GPU could load old colour or depth. The crate does not guard against it, and its documentation states the limit | `cmdBeginRenderPass` only requires the state `RenderTarget` or `DepthWrite` (`src/vulkan/vk-command.cpp:625`, `:673-675`), and `setTextureState` adds a barrier only when the state changes or is `UnorderedAccess` (`src/state-tracking.h:75`) | Not reported |
| RKB-140 | On Vulkan, a build of spheres with an index buffer uses the count of vertices as the count of primitives. By a reading, the smallest input is two vertices with an index buffer that holds one index | `ICommandEncoder::buildAccelerationStructure`, through the raw bindings of `slang-rhi-sys`, on Vulkan. The crate takes no indices for spheres (RHI-101) | Not observed. A reproduction needs a device with `VK_NV_ray_tracing_linear_swept_spheres`. By the reading, the build takes two spheres in place of one and reads past the indices | `primitiveCounts[i] = spheres.vertexCount` at `src/vulkan/vk-acceleration-structure.cpp:372`, although the backend passes the index buffer on at `:352-358` | Not reported |
| RKB-141 | On CUDA with OptiX, every ray misses a structure of linear swept spheres that was built with `PreferFastBuild`. The smallest known input is a structure of two separate segments in the successive mode with chained end caps, built with that flag, and a pipeline with `EnableLinearSweptSpheres` that traces one ray at each segment | `ICommandEncoder::buildAccelerationStructure`, through `CommandEncoder::build_acceleration_structure`, and then a dispatch of rays, on a device of the type `Cuda` | Observed on the NVIDIA RTX 4070 with the driver 620.85.02, through `slango` with `BuildPreference::FastBuild` and through the crate `slang-rhi` alone with the same input: each ray ran the miss entry point, and no call returned an error. In `slango`, the same test hits both segments when only the preference changes to `FastTrace`. On the same GPU, rays hit both kinds correctly through `slang-rhi` with `PREFER_FAST_TRACE`, with `ALLOW_UPDATE` after an update, and with `ALLOW_COMPACTION` after a compaction, one flag at a time. Through `slango`, they hit both kinds with `FastTrace` after an update, after a compaction, and after an update of the original of a compacted copy. One test of `slango` also hits spheres built with `FastBuild`. Why it does is open, because the OptiX headers do not say, and one passing test does not guarantee it. The crates do not guard against the defect. A program builds these structures with `PREFER_FAST_TRACE` or without a preference, and in `slango` with `FastTrace`, the default. The documentation of the crates states the limit (RHI-101) | By a reading that no patch confirmed, the cause is the field `buildFlags` of `OptixBuiltinISOptions`, which slang-rhi leaves at 0 for linear swept spheres (`src/cuda/optix-api-impl.cpp:971-980`) and for spheres (`:953-954`). The description of a pipeline has no field for other flags. Section 11.13.1 names the sources for the rule that the flags have to match | Not reported |
| RKB-175 | On the CPU, the bind of a pipeline aborts the process when the program has a `ConstantBuffer` whose contents have a size that Slang does not know. The size is unknown, for example, when the length of an array is computed from a constant that the link gives (RHI-54). The smallest known input is `extern static const int Width = 2; struct Layer { float weights[Width * Width]; }; ConstantBuffer<Layer> layer; RWStructuredBuffer<float> r;` with a compute entry point `run` with `[numthreads(1,1,1)]` whose body is `r[0] = layer.weights[0];` | `IComputePassEncoder::bindPipeline`, through `ComputePass::bind_pipeline`, on a device of the type `Cpu` | "Assertion failed: new_data != nullptr" (`src/core/short_vector.h:582`), which ends the process. Not run on CUDA. The crate does not guard against it | Read in the source: reflection gives the contents the unknown size, which is `0xfffffffffffffffe`. `ShaderObject::init` takes it for a number of bytes and resizes the `short_vector` of its uniform data to it without a check (`src/shader-object.cpp:509-518`). The allocation in `grow` fails, and the assertion follows (`src/core/short_vector.h:576-582`). RKB-26 ends in the same assertion | Not reported |

#### 3.1.1. Defects of the Platform

This table lists the known defects of the platform under slang-rhi, which are defects of neither slang-rhi nor Slang. Its columns are those of the table in Section 3.1, and the next defect takes WKB-5.

| Identifier | Defect and smallest input | Call | Outcome | Source | Report |
| --- | --- | --- | --- | --- | --- |
| WKB-1 | WARP, the software adapter of D3D12, crashes when one thread releases a compute pipeline state while another thread's first dispatch of a pipeline is compiled. The smallest known input is a plain D3D12 program with two threads on the WARP adapter, each with its own queue. Each thread repeats these steps 8 times: `CreateComputePipelineState` from a one-line `cs_6_6` kernel, `Dispatch(1, 1, 1)`, a wait on a fence, and the release of the pipeline | `ID3D12CommandQueue::ExecuteCommandLists`, or work on a thread of WARP's pool, while another thread is in the final `Release` of an `ID3D12PipelineState` | The access violation 0xc0000005 ends the process. Observed with `d3d10warp.dll` 10.0.26100.33648 on the hosted Windows runner. With a different shader in each thread, 440 of 806 processes crashed, and with the same shader 24 of 4131. The process held no code of this project, slang-rhi, Slang, or DXC | Every dump of a crash faults in `d3d10warp!JITBaseVariable::OptimizeCopy` or at `d3d10warp!PixelJitProgram::ClassifyVars+0x223`. The source of WARP is closed | Not reported |
| WKB-2 | On WARP, rays miss some or all of the geometry of an updated acceleration structure, unless the update is in place and the structure is still at the address of its first build. The smallest known input is a bottom-level structure of 2 triangles with `ALLOW_UPDATE` and `ALLOW_COMPACTION`, never compacted, that is updated with the same vertices into a second structure of the full build size | `ID3D12GraphicsCommandList4::BuildRaytracingAccelerationStructure` with `PERFORM_UPDATE`, through `CommandEncoder::build_acceleration_structure` with `AccelerationStructureBuildMode::Update` | No call fails, and the D3D12 debug layer prints nothing for the smallest input. After an update into another structure, every ray misses, even when neither structure is a copy. After an update in place of a compacted copy or of a clone copy, some or all rays miss. An update in place of a structure that is no copy is correct. Observed on 2026-12-24 with `d3d10warp.dll` 10.0.26100.33648 on the hosted Windows runner, in CI runs 51542092427 and 51544291399, with a wait on the host after every submission | The source of WARP is closed | Not reported |
| WKB-3 | The NVIDIA driver crashes when a program opens a Vulkan device on a card that the environment variable `CUDA_VISIBLE_DEVICES` hides from CUDA. The smallest known input is `Device::new` for a Vulkan device on that card with the variable set to `-1` | `vkCreateDevice`, through `Device::new`, on Vulkan | SIGSEGV ends the process. Observed on 2026-12-27 on the NVIDIA RTX 4070 Laptop GPU with the driver 620.85.02, the only version tried. All 17 tests that open such a device crashed, and all of them pass without the variable. `vulkaninfo --summary` works with the variable, so a query of the adapter alone does not crash. The crate does not guard against the defect. A program leaves the variable unset and chooses its device with `DeviceDesc::with_device_type` or `DeviceDesc::with_adapter` | The backtrace goes from the driver library `libnvidia-eglcore` into `libcuda`. The extension or feature that triggers the crash is not known | Not reported |
| WKB-4 | On WARP, a closest-hit or miss shader reads 0 through every handle of the bindless heap, marked `nonuniform` or not. The smallest known input is a ray tracing pipeline with such a shader that reads one resource through a `DescriptorHandle` | A dispatch of rays on D3D12, through `CommandEncoder::attach_resource_table` and a ray tracing pass | No call fails. Bound resources are right in the same shaders, and compute and ray generation shaders read through handles correctly. Observed with `d3d10warp.dll` 10.0.26100.33648 of Windows and with version 1.0.13 of the NuGet package `Microsoft.Direct3D.WARP`. With versions 1.0.14 and 1.0.23, every one of these reads is right. For intersection shaders and for versions of the package before 1.0.13, the only evidence is the changelog. The crates do not guard against the defect, and their documentation warns of it. Three tests skip on a WARP that has it, under ARCH-83 of the architecture design: `a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths_through_their_handles` and `compute_ray_generation_closest_hit_and_miss_shaders_read_the_same_values_through_handles` of `slang-rhi`, and `a_closest_hit_shader_reads_every_value_of_buffers_of_different_lengths` of `slango` | The source of WARP is closed. The changelog of version 1.0.14 of the package names the fix: "Fixed use of SM6.6 descriptor heap indexing in hit/miss/intersection shaders." | None needed, because Microsoft has fixed it in version 1.0.14 |

The stacks suggest that WARP's cleanup of a deleted shader races with a compile on another thread. This is an inference, because the source of WARP is closed. In thousands of runs, no process crashed with one lock around each repetition of the steps, with the pipelines kept until the thread ends, or with one pipeline for each thread.

A program that releases a pipeline on one thread while another thread dispatches on WARP can meet WKB-1. The crate has no guard and needs none, because D3D12 devices and pipeline states are free-threaded, so such a program uses D3D12 correctly.

Another version of WARP, a hardware adapter, and the D3D12 debug layer were not tested for WKB-1.

WKB-2 occurred with bottom-level structures of 2, 8, and 128 triangles and with top-level structures of 2 and 4 instances. With 1 triangle or 1 instance, every case was correct. Moved or unmoved data and the size of the scratch buffer made no difference.

The DXR specification allows these updates. It says of `PERFORM_UPDATE`: "For non-overlapping source and destinations, the source acceleration structure is unmodified. The memory requirement for the output acceleration structure is the same as in the input acceleration structure." It says that a copy with the mode `COMPACT` gives "a functionally equivalent acceleration structure".

By a reading of its source, slang-rhi passes the right addresses, flags, and geometry and records the barriers for unordered access. The same probes were correct on Vulkan on an NVIDIA adapter and on lavapipe. The crate has no guard against WKB-2, because such a program uses D3D12 correctly, and the crate documentation warns of it.

For an update into a structure of the compacted size, the D3D12 debug layer prints an error that starts "ID3D12CommandList::BuildRaytracingAccelerationStructure: pDesc->DestAccelerationStructureData + SizeInBytes - 1" and says that this address "exceeds end of the virtual address range of Resource". Its `SizeInBytes` is the full build size, which contradicts the memory requirement that the specification states. Whether the driver of a hardware adapter writes past the compacted size was not checked.

Hardware adapters are not known to be affected by WKB-2, but none was tested on D3D12. The newer WARP on NuGet, a plain D3D12 program without slang-rhi, and structures of boxes were not tested either.

### 3.2. Facts for the CUDA and CPU Device Types

This section is non-normative. It states what a probe of the CUDA and CPU device types found in the development container, on the NVIDIA RTX 4070 Laptop GPU with the driver 620.70.06 and the CUDA 13.5 toolkit. The probe ran `slang-rhi`, built with the CUDA, OptiX, and CPU backends of Section 3.6 of the sys design and changed by hand where the probe needed it, with the vendored Slang and no Vulkan SDK. A fact marked as read comes from the source only. Apart from the CPU device in CI, which the last paragraph of this section states, nothing in this section was run on Windows.

Devices and their information:

- The enumeration `DeviceType` of the crate already holds `Cuda` and `Cpu`, and a device of each type opens in a build with its feature. `DeviceType::Default` never chooses either of them (`src/rhi.cpp:322-351`, read).
- The `DeviceInfo` of the CUDA device reported the thread group counts `[2147483647, 65535, 65535]`, the thread group size `[1024, 1024, 64]`, 1024 threads of one group, a buffer size of 8238792704, a texture dimension of 65536, vertex limits of 0, `acceleration_structures` and `ray_tracing` true, and `ray_queries` false. slang-rhi never sets `RayQuery` on CUDA (`src/cuda/cuda-device.cpp:275-292`, read).
- The CPU device reports every limit as 0 except the largest counts of thread groups of a dispatch (RKB-17).
- OptiX starts when a CUDA device opens and writes its cache to `/var/tmp/OptixCache_<user>/optix7cache.db`.

Compilation:

- slang-rhi compiles for a CUDA device to the target `SLANG_PTX` with no profile and the macro `__CUDA__`, and for a CPU device to `SLANG_SHADER_HOST_CALLABLE` with no profile and the macro `__CPU__` (`src/cuda/cuda-device.cpp:313-319`, `src/cpu/cpu-device.cpp:56-62`, read).
- The minimal static Slang of the vendored route generates CUDA source and PTX with no change of the route. Its option `SLANG_ENABLE_CUDA=OFF` only concerns the tests and tools of Slang (Slang's `CMakeLists.txt:87-111`, read). The PTX had `.version 9.5` and `.target sm_89`, and the blob ends with a NUL byte.
- Slang loads NVRTC through its shared library loader under the name `nvrtc`, and its search of the CUDA directories returns nothing outside Windows (`source/compiler-core/slang-nvrtc-compiler.cpp:559-640` and `:1606` of Slang, read), so on Linux the dynamic loader finds the library, here through its cache. slang-rhi loads its own NVRTC, which compiles its kernel to clear textures when a CUDA device opens, and searches `CUDA_PATH`, `/usr/local/cuda*`, and `/usr/lib/x86_64-linux-gnu`, and it needs `cuda_runtime.h` (`src/cuda/cuda-nvrtc.cpp:71-118`, `:255-290`, read).
- With `/usr/local/cuda` hidden, a CUDA device does not open: the text "Cannot find CUDA nvrtc. Please ensure that the CUDA Toolkit is installed." appeared, and `Device::new` returned the kind `NoDevice`. With `libcuda.so.1` hidden, `adapters(DeviceType::Cuda)` returned an empty list and `Device::new` returned `NoDevice`, and slang-rhi printed `rhiCudaDriverApiInit(): could not find symbol "cuGetErrorString"` itself, not through the debug callback.
- NVRTC compiles the modules of OptiX from source, which include `optix.h`. Without the OptiX headers, the creation of a ray tracing pipeline fails with "nvrtc 13.5: : error : Failed to locate OptiX headers (optix.h) required for OptiX ray tracing support. Please install OptiX SDK.". Slang searches the include paths of NVRTC, then `<executable>/../../../external/optix-dev/include`, then `$HOME/NVIDIA-OptiX-SDK-*/include` on Linux or a directory under `%PROGRAMDATA%` on Windows (`source/compiler-core/slang-nvrtc-compiler.cpp:839-1071` of Slang, read). A path in `SlangDesc::searchPaths` did not reach NVRTC, because Slang passes search paths to a downstream compiler only for pass-through compilation (`source/slang/slang-code-gen.cpp:478-501` of Slang, read). A compiler option entry `CompilerOptionName::DownstreamArgs` with the strings `nvrtc` and `-I<dir>` in `SlangDesc::compilerOptionEntries` made the pipeline compile.
- The vendored Slang has no slang-llvm, so the CPU device compiles the generated C++ with a C++ compiler of the system. With `PATH` set to a directory that does not exist, Slang reported `error[E52002]: pass-through compiler not found`. With only `g++`, `as`, and `ld` on `PATH`, it built an ELF shared library of 15296 bytes. With only `gcc`, `cc`, `c++`, `clang`, or `clang++`, it reported E52002 again, so Linux needs `g++` on `PATH`. Slang embeds the prelude of the C++ code. On Windows, Slang finds the Microsoft compiler through `vswhere` (`source/compiler-core/windows/slang-win-visual-studio-util.cpp:300-310` of Slang, read).
- On CUDA, the global uniform parameters of a kernel take at most 65536 bytes. A kernel with 65536 bytes worked, and the creation of the pipeline of one with 65552 bytes failed with `CUDA_ERROR_INVALID_PTX`. The `uniform` parameters of an entry point take at most about 32 KB: 32752 bytes worked, and 32768 bytes failed.
- The code of the CPU target is not reproducible byte for byte between two compilations, so the comparison of code of RHI-30 does not hold there, while the layouts do.

What runs:

- On both device types, a compute kernel with two `RWStructuredBuffer<float>` parameters returned the expected values through the crate.
- On CUDA, a compute kernel samples a two-dimensional texture of `Rgba8Unorm` with initial data through a `SamplerState` that `set_texture` and `set_sampler` bind, and `read_texture` reads the texture back unchanged, in the `gpu` test `gpu::cuda::a_compute_kernel_samples_a_texture_and_the_texture_reads_back_on_cuda` on the NVIDIA RTX 4070 on 2026-12-09.
- The entry of `DownstreamArgs` of RHI-44, whose second string is `-I<dir>` followed by a newline, opens a CUDA device whose session compiles PTX with the same layouts and code as a compile session of RHI-43 with the same entry. On the CPU, global uniforms, constant buffers, parameter blocks, and nested objects work as well. On CUDA, global uniforms, uniforms of an entry point, constant buffers, and buffers work.
- The CPU backend creates textures in host memory and has parameter blocks. Its creation of a sampler returns success with a null object, its render pipelines, ray tracing pipelines, acceleration structures, and shader tables return `SLANG_E_NOT_AVAILABLE`, and its commands of draws, rays, and acceleration structures print "... is not supported!" while the submission returns success (`src/cpu/cpu-command.cpp:152-286`, read). Its dispatch runs synchronously on one thread and runs the entry point 0 only (`src/cpu/cpu-command.cpp:215-229`, read).
- On CUDA with OptiX, a bottom-level structure of triangles and a top-level structure of two instances traced correctly only with the instance record of OptiX, 80 bytes (`include/slang-rhi-device.h:168-177`). The record of 64 bytes of RHI-34 gave `cuStreamSynchronize` the CUDA error 700, an illegal memory access. On CUDA, `IAccelerationStructure::getHandle` returns 0 until the build of the structure has executed (`src/cuda/cuda-acceleration-structure.cpp:30-33`, read).
- The instance of OptiX in `include/slang-rhi-device.h:168-177` holds the transform as twelve `f32` values, then `instanceId`, `sbtOffset`, `visibilityMask`, and `flags` as four `u32` values, then `traversableHandle` as a `u64` and two `u32` values of padding, so its size is 80 and its alignment 8. slang-rhi converts its generic instance to it by copying the 8 bits of the generic flags into `flags` unchanged, and its comment maps `TriangleFacingCullDisable` to `OPTIX_INSTANCE_FLAG_DISABLE_TRIANGLE_FACE_CULLING`, `TriangleFrontCounterClockwise` to `OPTIX_INSTANCE_FLAG_FLIP_TRIANGLE_FACING`, `ForceOpaque` to `OPTIX_INSTANCE_FLAG_DISABLE_ANYHIT`, and `NoOpaque` to `OPTIX_INSTANCE_FLAG_ENFORCE_ANYHIT` (`include/slang-rhi/acceleration-structure-utils.h:76-92`, read). `optix_types.h:1133-1166` of `external/optix-dev` gives those four flags the values 1, 2, 4, and 8, the same as the header of slang-rhi.
- On 2026-12-09, on the NVIDIA RTX 4070 Laptop GPU, the `gpu` tests of the portable program of Section 11.6.6 gave the same values on CUDA with OptiX as on Vulkan, on that adapter and on lavapipe. A top-level structure of three instances read back the identifiers 3, 9, and 2^24 - 1, the masks, and the offset 1 of the hit group of a box. Six instances of one triangle, of which four are not opaque, gave the same facing, culling under the ray flags that cull back-facing and front-facing triangles, and runs of the any-hit entry point for the flags `TRIANGLE_FACING_CULL_DISABLE`, `TRIANGLE_FRONT_COUNTER_CLOCKWISE`, `FORCE_OPAQUE`, and `NO_OPAQUE` and for no flag. The triangle of the tests faces away from a ray along +z on both devices.
- OptiX takes from 2 to 8 values of 32 bits for the hit attributes of a pipeline and from 0 to 32 for its payload (`optix_types.h:2605-2611` of `external/optix-dev`), and slang-rhi rounds `maxAttributeSizeInBytes` and `maxRayPayloadSize` up to values of 32 bits (`src/cuda/optix-api-impl.cpp:677-680`, read). A box hit whose intersection entry point calls `ReportHit` with an attribute structure of two `float4` fields, 32 bytes, delivered all eight values to its closest-hit entry point on OptiX and on Vulkan. A dispatch of 8192 by 8192 rays, 2^26, ran on OptiX, and its ray generation entry point wrote the last ray of each of the 8192 rows. `optix_host.h` of `external/optix-dev` states no bound of the size of a launch, and the OptiX programming guide was not read.
- OptiX checks the number of payload values that each `TraceRay` passes against the number that the pipeline configures, which is `maxRayPayloadSize` / 4.
- Because of KB-62 of `docs/design/slang-compiler.md`, a payload structure of at most 128 bytes has to hold 1 to 8, exactly 16, or exactly 32 values of 32 bits, with padding fields where needed, and the pipeline has to state the size of that structure.
- A payload of a `float4` and two `float` values, which Slang rounds to 32 bytes, in a pipeline whose payload size was 24 failed the creation of the pipeline with the kind `Compile` and no diagnostics, and the debug callback received the error "8 payload values specified in optixTrace, but only 6 values are configured for payload type 0". The same pipeline ran on Vulkan.
- A pipeline with a ray generation, a miss, and a closest-hit entry point that reads `InstanceID()` and the barycentrics, with two miss records, gave the same results as on Vulkan.
- An empty launch is an error on CUDA. `cuLaunchKernel` with a count of 0 returns `CUDA_ERROR_INVALID_VALUE`, `optixLaunch` with an extent of 0 returns `OPTIX_ERROR_INVALID_VALUE`, and slang-rhi aborts the process on either. On Vulkan and on the CPU, an empty dispatch ran nothing, and so did a draw of 0 vertices, indices, or instances on Vulkan.
- An intersection entry point reports a hit with `ReportHit` on CUDA with OptiX, as on Vulkan. Slang compiles `ReportHit` for CUDA with float and with integer attributes, and the traced runs used float attributes. `ReportHitOptix` takes integer attributes only.
- Slang refuses `TraceRayInline` in a compute entry point for CUDA with `E36107`, so ray queries do not exist on CUDA.
- Callable entry points work on OptiX, where the index of `CallShader` selects the record of the shader table, and an entry point named `main` fails on both device types (RKB-15).

The time of one process that opens a device and runs one dispatch was about 580 ms on Vulkan, 750 ms on CUDA, where slang-rhi compiles its kernel to clear textures with NVRTC when the device opens (`src/cuda/cuda-device.cpp:365`, read), and 360 ms on the CPU, which includes the run of `g++`.

On the hosted Windows runner of CI, Slang finds the Microsoft compiler for the code of the CPU device, and the `gpu` tests of the CPU device pass there. That runner has no NVIDIA adapter, so nothing of the CUDA device has run on Windows.

### 3.3. Facts for Cooperative Vectors and Device Addresses

This section is non-normative. It states what a probe found on x86_64 Linux, on the NVIDIA RTX 4070 Laptop GPU, whose compute capability is 8.9, on lavapipe, on CUDA 13.5, and on the CPU device, through the raw bindings. A fact is marked "(run)" when it was executed and "(read)" when it was only read in the sources of slang-rhi or Slang, in the headers of OptiX, or in the registry and valid usage rules of Vulkan in the Vulkan SDK 1.4.370.0.

The feature on Vulkan:

- slang-rhi enables cooperative vectors by itself on a device that has them, and `hasFeature(Feature::CooperativeVector)` then returns true (`include/slang-rhi.h:147`, `src/vulkan/vk-device.cpp:1197-1208`, read). It is true on the NVIDIA adapter and false on lavapipe (run).
- The capabilities of the NVIDIA device hold `spvCooperativeVectorNV` and, where the driver supports training, `spvCooperativeVectorTrainingNV` (`src/vulkan/vk-device.cpp:1204`, read). A session of RHI-30 has both there (run).
- `getCooperativeVectorProperties` lists 16 combinations on that device (run). None has a matrix of `Float32`. The floating-point ones take a `Float16` input with a matrix of `Float16`, `FloatE4M3`, or `FloatE5M2`, and only the one that is `Float16` throughout allows a transposed matrix. The others have 8-bit integer matrices and `Sint32` results.
- A kernel with a product that the list lacks, a `Float32` matrix, ended the process with a segmentation fault inside the creation of the compute pipeline, and the Khronos validation layer reported nothing before it (run). Vulkan requires each product to match an entry of the list (read), so this is invalid use and not a defect.
- A render pipeline whose fragment entry point multiplied with a `float` matrix from a `StructuredBuffer<float>` ended the process in its creation as well (run).
- slang-rhi aborts the process when the driver lists a component type that it does not know (`src/vulkan/vk-utils.cpp:1165`, read).

Matrices:

- The size of a matrix depends on its layout and, for the two optimal layouts, on the device. The NVIDIA device gave these sizes in bytes (run):

  | Component type | Rows by columns | `RowMajor`, `ColumnMajor` | `InferencingOptimal` | `TrainingOptimal` |
  | --- | --- | --- | --- | --- |
  | `Float16` | 1 by 1 | 2 | 128 | 128 |
  | `Float16` | 16 by 12 | 384 | 512 | 512 |
  | `Float16` | 32 by 32 | 2048 | 2048 | 3584 |
  | `Float32` | 16 by 12 | 768 | 768 | 768 |

- A product with a `Float16` matrix of 16 by 12 was exact in all four layouts, with no message of the validation layer (run). A buffer with the usages `SHADER_RESOURCE` and `UNORDERED_ACCESS` and those of the copies can hold the matrix, and the shader may declare it as `ByteAddressBuffer`, `RWByteAddressBuffer`, or `StructuredBuffer<half>` (run).
- Vulkan requires the address and the offset of a matrix in a product or in an outer product accumulation to be a multiple of 64 bytes, and those of a vector to be a multiple of 16 bytes (`VUID-RuntimeSpirv-OpCooperativeVectorMatrixMulNV-10097` to `10101`, read). A matrix at the offset 16 gave the right values and one at the offset 2 gave wrong values, both with no message of the validation layer (run), so a driver does not show a breach.
- `IDevice::convertCooperativeVectorMatrix` converts on the host between `RowMajor` and each optimal layout of `Float16` in both directions (run). `ICommandEncoder::convertCooperativeVectorMatrix` converts on the device and gave the same bytes as the host for 9 shapes in both optimal layouts (run).
- A conversion from `Float32` to `Float16` rounds to the nearest value, and a tie to the even one. The conversion back is exact, except that a negative zero loses its sign (run).
- A dispatch that writes a matrix, a conversion, and a dispatch that reads the result gave no wrong value in 600 runs on the NVIDIA adapter, in one command buffer and in separate submissions (run), in spite of RKB-18.
- The Khronos validation layer stayed silent also when a probe left the barriers out, so its silence in these probes says nothing about the order of the commands (run).
- The device addresses of 399 buffers were all multiples of at least 2^17 (run), so a matrix at the offset 0 meets the alignment below.
- Vulkan lets a conversion change the component type between `Float32` or `Float16` and a floating-point type of lower precision, and both device addresses must be multiples of 64 bytes, the ranges must hold their matrices, and the memory of the conversions of one command must not overlap (`VUID-vkCmdConvertCooperativeVectorMatrixEXT-pInfo-10077` to `10088`, read). `FloatE4M3` and `FloatE5M2` need an optimal layout.
- The debug device of slang-rhi requires that the source and the destination have the same counts of rows and columns, each from 1 to 128, a nonzero stride for `RowMajor` and `ColumnMajor`, a stride of 0 and an offset that is a multiple of 64 for the optimal layouts, and ranges inside the buffers (`src/debug-layer/debug-helper-functions.cpp:730-877`, read). It applies the same rules to a conversion on the host (`src/debug-layer/debug-device.cpp:1593`, read). Without it, slang-rhi checks nothing.
- On Vulkan, `IDevice::getCooperativeVectorMatrixSize` asks the driver through `vkConvertCooperativeVectorMatrixNV` with the same component type and layout on both sides, so the rules of a conversion for component types hold for the size as well (`src/vulkan/vk-device.cpp:2759-2769`, read).
- The host conversion passes the driver the address of the field `size` of the destination descriptor and casts its `const` away, so the driver writes that field (`src/vulkan/vk-device.cpp:2794`, read).
- The NVIDIA driver writes zeros into the padding between the rows or columns of a destination whose stride is larger than their length (run).

Accumulation for training:

- The outer product and the sum of a vector accumulated exactly into a `Float16` matrix in `TrainingOptimal`, also from 64 threads at once (run). Accumulation into `RowMajor` gave wrong values with no message (run), and Slang and Vulkan both require `TrainingOptimal` (read).
- slang-rhi does not report the properties of Vulkan that say which component types accumulate, in which shader stages the instructions exist, and how many components a vector may have (read).

Other devices:

- The CUDA device reports the feature, with no transposed product. Its session lacks the capability `optix_coopvec`, which slang-rhi adds from compute capability 9.0 (`src/cuda/cuda-device.cpp:313-323`, read), so Slang lowers a cooperative vector to loops (read).
- Those loops gave the right values in `RowMajor` and `ColumnMajor` and wrong values with no error in the optimal layouts, because they index with the stride, which is 0 there (run). Accumulation from several threads loses updates on CUDA (KB-12 of the `slang-compiler` design), and the native path of OptiX does not compile (KB-13 of that design).
- The CPU device reports no feature, and the three host methods return `SLANG_E_NOT_AVAILABLE` (run).
- slang-rhi reports the feature on D3D12 only through NVAPI (`src/d3d12/d3d12-device.cpp:1100-1112`, read), which the wrapper build turns off (Section 5.2 of the sys design), so a D3D12 device of this crate never has it.

Device addresses:

- `IBuffer::getDeviceAddress` returned addresses through which a kernel with pointer parameters read and wrote buffers on Vulkan on both adapters, on CUDA, and on the CPU (run). slang-rhi gives every buffer the usage of a device address when the device has `bufferDeviceAddress` (`src/vulkan/vk-utils.cpp:513-517`, read).
- slang-rhi tracks the state of a buffer only where it is bound as a resource, so it records no barrier for a buffer that a shader reaches by its address. `ICommandEncoder::globalBarrier` orders every write before it with every read after it on Vulkan, but not with a later write (RKB-19), and does nothing on CUDA, where dispatches run in order (`src/cuda/cuda-command.cpp:845`, read).
- `IBuffer::getDescriptorHandle` returned an error on CUDA and on the CPU (run). Section 11.11 offers descriptor handles on Vulkan and D3D12 only.

## 4. Crate Structure

### 4.1. Package and Dependencies

RHI-1. The crate MUST depend on `slang-rhi-sys`, on `slang-compiler-sys`, on `slang-compiler` with the feature `vendored`, and on `bitflags`, and on no graphics crate. It MUST have exactly the Cargo features of RHI-42.

`slang-rhi-sys` always links the vendored Slang (Section 4.1 of the sys design), and Cargo unifies the feature `vendored` of `slang-compiler-sys` in the whole build graph. `slang-compiler` without its own feature `vendored` would then create global sessions without the loader of `slang-glslang-sys`, and every program would get SPIR-V that is not optimized (SGL-12 of `docs/design/slang-glslang-sys.md`). Enabling the feature here installs the loader on every global session that `slang-compiler` creates.

The crate calls the reflection functions of `slang-compiler-sys` for the lookup of Section 6.7, so it depends on that crate directly. `bitflags` represents the usage flags of a buffer, which a caller combines, as TYPE-8 of the coding standard requires. It is in `[workspace.dependencies]` under DEP-2.

The manifest declares `slang-rhi-sys` and `bitflags` for every target, and `slang-compiler` and `slang-compiler-sys` for Linux with the GNU C library and x86_64 Windows with the Microsoft toolchain only, with the condition of the target table of `slang-rhi-sys` (RSYS-1 of the sys design). On another target, the build script of `slang-rhi-sys` stops the build at once, before anything is cloned, so the crate root carries no `cfg` of its own.

The crate takes the licence `MIT OR Apache-2.0` of the workspace (ARCH-36 of the architecture design). It belongs to the second release, so it sets no `publish = false` and has the `documentation` field of TOOL-40 of `docs/design/tooling.md` (TOOL-35 of that design). It stays out of `default-members` and of every recipe that passes `--workspace`, because building it builds Slang and slang-rhi from source (TOOL-32).

### 4.2. Unsafe Code

RHI-2. The crate root MUST carry the opt-out `#![expect(unsafe_code, reason = "...")]` of Section 4.4 of the coding standard. The owning interface pointer, the abort guard, the debug callback, and the lookup of shader offsets MUST each sit in a private module of their own, as UNS-2 requires, and each private module of a wrapper MUST hold the unsafe calls of the generated thunks that its own wrapper makes, each with its safety comment. The calls that create a query pool, test its state, and read its results MUST sit in the private module `query` instead, because timestamps, read-backs, and compacted sizes share them.

The crate calls the generated thunks of `slang-rhi-sys` and the reflection functions of `slang-compiler-sys`, which are unsafe, as `slang-compiler` calls those of Slang. It therefore joins the crates that may hold unsafe code (Section 3.3 of the architecture design).

The private modules are `owned`, `guard`, `callback`, and `lookup` for the four abstractions, and `instance`, `device`, `buffer`, `program`, `command`, and `shader_object` for the wrappers. The private module `parameters` holds the check of RHI-58 and no unsafe code. A thunk call depends on the invariant of the wrapper that makes it, such as the open pass of a `ComputePassEncoder`, so it sits with that wrapper, as in `slang-compiler`. Moving every thunk call into one module would separate each call from the fields that its safety rests on.

M20 adds one public unsafe function, `SamplerDesc::with_max_anisotropy`, for a condition that the crate cannot check (RHI-68). It holds no unsafe operation itself. M22 adds a second one of this kind, `IndirectPromise::new` (RHI-95). M23 adds unsafe functions for inputs from raw buffers whose contents the crate cannot read (Section 11.13). UNS-3 of the coding standard asks for this form when a wrapper cannot guarantee a requirement.

`ffi_unwind_calls` carries an exception on each direct call of a C function, each inside the abort guard, as in `slang-compiler` (Section 4.4 of the coding standard).

## 5. Ownership

### 5.1. The Owning Interface Pointer

RHI-3. The crate MUST hold every interface of `slang-rhi-sys` with a reference in one crate-private owning interface pointer type, generic over the interface, as COM-1 of the coding standard requires, and MUST call `addRef` and `release` only there.

The type follows the owning interface pointer of `slang-compiler` (SLC-2 of the `slang-compiler` design) without its deferral of releases, because the deferral serves the reentrancy rule of Slang, which Section 8 meets through the guard of `slang-compiler` itself. The crate keeps its own type because the type of `slang-compiler` is private.

The wrappers offer no `from_raw`, `into_raw`, or `as_raw`, which COM-11 of the coding standard asks of every interface wrapper. Whether they get them is RHQ-5.

### 5.2. References Returned by Each Call

This table records, for each call of the compute path and of the rendering phase, whether the returned pointer carries a reference, as COM-2 of the coding standard requires. Section 3.3 of the sys design states where slang-rhi adds the reference of each owned return:

| Call | Returns | Owned or borrowed | Rust type |
| --- | --- | --- | --- |
| `rhiGetInstance` | `IRHI*` | Neither. A process-wide object that is never freed while the crate is in use (RHI-14) | Crate-private |
| `IRHI::getAdapter` | `IAdapter*` | Borrowed from the backend until `rhiDestroyInstance` | None. The crate copies the information into `Adapter` (Section 6.3) |
| `IRHI::createDevice` | `IDevice**` | Owned | `Device` |
| `IDevice::getSlangSession` | `slang::ISession**` | Owned | `slang_compiler::Session`, through `Session::from_raw` with the device's global session |
| `createShaderProgram`, `createComputePipeline`, `createBuffer`, `getQueue`, `createCommandEncoder`, `finish` | An interface through `**` | Owned | `ShaderProgram`, `ComputePipeline`, `Buffer`, `CommandQueue`, `CommandEncoder`, `CommandBuffer` |
| `ICommandEncoder::beginComputePass` | `IComputePassEncoder*` | Borrowed from the encoder | `ComputePassEncoder<'e>`, which borrows the encoder mutably |
| `IComputePassEncoder::bindPipeline` | `IShaderObject*` | Borrowed from the pass until its next `bindPipeline` | `ShaderObject<'p>`, which exists only inside the closure of `bind_pipeline`, while that call borrows the pass mutably |
| `IShaderObject::getEntryPoint` | `IShaderObject**` | Owned, and valid only while its root object is | `ShaderObject<'p>`, which borrows its root object mutably |
| `IShaderObject::getObject` | `IShaderObject**` | Owned, and valid only while its parent object is | `ShaderObject<'p>`, which borrows its parent object mutably (RHI-22) |
| `IShaderObject::getElementTypeLayout` | `slang::TypeLayoutReflection*` | Borrowed from the program of the bound pipeline | Used only inside one call of the crate (Section 6.7) |
| `IDevice::getCapabilities`, `IDevice::hasFeature` | Values, through a buffer of the caller or as the result | Neither. No pointer is returned | Used only inside `create_slang_session` (RHI-30) |
| `IRHI::getCapabilityName` | `const char*` | Borrowed. A static string | Passed to `IGlobalSession::findCapability` inside `create_slang_session` (RHI-30) |
| `createTexture`, `ITexture::getDefaultView`, `createSampler`, `createInputLayout`, `createRenderPipeline` | An interface through `**` | Owned (Section 3) | `Texture`, which holds its default view, `Sampler`, and `RenderPipeline`, which holds its input layout |
| `ICommandEncoder::beginRenderPass` | `IRenderPassEncoder*` | Borrowed from the encoder | `RenderPassEncoder<'e>`, which borrows the encoder mutably |
| `IRenderPassEncoder::bindPipeline` | `IShaderObject*` | Borrowed from the pass until its next `bindPipeline` | `ShaderObject<'p>`, as for a compute pass |
| `ITexture::createView` | `ITextureView**` | Owned (Section 11.10.1) | `TextureView`, which also holds its `Texture` |
| `IDevice::getFormatSupport`, `ITexture::getSubresourceLayout`, `IDevice::readTexture` | Values, through a pointer of the caller | Neither. No pointer is returned | Used only inside the calls that create or read a texture, `create_render_pipeline`, and `format_support` (RHI-23, RHI-28, RHI-61, RHI-66) |

RHI-4. Every wrapper of an owned interface MUST hold the `Device` that created it, as COM-5 of the coding standard requires, and a `Device` MUST hold the `slang_compiler::GlobalSession` that it was created with and its `slang_compiler::Session`. Every pointer that the table marks borrowed MUST be held only by a value whose lifetime borrows its owner as the table states.

A native child holds a strong reference to its device (Section 3.3 of the sys design), so the Rust parent field is not what keeps the device alive. It keeps the field order of COM-5 and makes the device reachable from every object for the checks of RHI-7 and Section 6.7. The borrows make the compiler enforce the validity rules of Section 3.3 of the sys design at no run-time cost, as SLC-19 of the `slang-compiler` design does for reflection handles.

## 6. Public API

### 6.1. Overview

The public items are at the crate root (API-10):

- The free function `adapters` and the type `Adapter`, with the enumerations `DeviceType` and `AdapterType`.
- `DeviceDesc`, `Device`, `DeviceInfo`, `DebugMessage`, `DebugMessageType`, and `DebugMessageSource`.
- `ShaderProgram`, `ComputePipeline`, `CompileSessionDesc`, and `CompileSession`.
- `BufferDesc`, `MemoryType`, `BufferUsage`, and `Buffer`.
- `CommandQueue`, `CommandEncoder`, `ComputePassEncoder`, `ShaderObject`, `ShaderOffset`, and `CommandBuffer`.
- From the rendering phase of Section 11.2, `Format`, `TextureUsage`, `TextureDesc`, and `Texture`, and `TextureFilteringMode`, `TextureAddressingMode`, `SamplerDesc`, and `Sampler`.
- From the same phase, `VertexFormat`, `InputSlotClass`, `VertexStreamDesc`, `Blend`, `CullMode`, `RenderPipelineDesc`, `RenderPipeline`, and the constant `MAX_VERTEX_STREAMS`, and `ColourLoadOp`, `DepthLoadOp`, `RenderPassDesc`, and `RenderPassEncoder`.
- The types of acceleration structures and ray tracing pipelines of Section 11.5.
- From Section 11.8, `CooperativeVectorComponentType`, `CooperativeVectorMatrixLayout`, `CooperativeVectorProperties`, `CooperativeVectorMatrixDesc`, and `CooperativeVectorConversionDesc`.
- From Section 11.12, `FenceDesc`, `Fence`, `SubmitDesc`, `DispatchArguments`, `DrawArguments`, `DrawIndexedArguments`, `IndirectPromise`, `TimestampPool`, and `Readback`.
- From Section 11.10, `TextureDimension`, `TextureViewDesc`, `TextureView`, `FormatSupport`, and `ComparisonFunc`.
- From Section 11.11, `BindlessLimits`, `ResourceTable`, `DescriptorHandle`, and `DescriptorHandleKind`.
- The types of spheres, linear swept spheres, and opacity micromaps of Section 11.13, with `RayTracingPipelineFlags` and `BuiltInIntersection`.
- `Error`, `ErrorKind`, `Operation`, and the alias `Result`.
- The crate `slang_compiler`, re-exported whole.

The crate re-exports `slang_compiler` because its API takes and returns types of that crate, such as `GlobalSession`, `LinkedProgram`, and `Diagnostics`. A program that names them through `slang_rhi::slang_compiler` always gets the matching version and needs no dependency of its own.

A type or method that has a counterpart in `slang-rhi.h` takes the name of that counterpart in Rust case, such as `CommandQueue`, `ComputePassEncoder`, and `AccelerationStructureBuildDesc`, so that a reader finds the C++ documentation of an item by its name. The exceptions are these:

- `TextureDimension` mirrors the C++ `TextureType` (RHI-60).
- `ColourLoadOp` and `DepthLoadOp` each hold their clear value, while the C++ `LoadOp` keeps it apart.
- `VertexFormat` is a subset of the C++ `Format`, and `Blend` is a preset with no counterpart.
- `VertexStreamDesc` merges the C++ `InputElementDesc` and `VertexStreamDesc`, because a stream of the crate holds one attribute.
- `AccelerationStructureBuildInputs` is plural, because it is the whole list of inputs of one kind.
- `compute_pass`, `render_pass`, and `ray_tracing_pass` have no `begin` in their names, because each call also ends its pass.
- `DispatchArguments`, `DrawArguments`, and `DrawIndexedArguments` leave out the `Indirect` of the C++ names, and `TimestampPool` is a C++ `IQueryPool` of timestamps only.
- `Readback` has no counterpart. It holds a buffer and a query pool (RHI-97).
- `IndirectPromise` has no counterpart. It holds no data (RHI-95).

Each enumeration that mirrors an enumeration of slang-rhi follows SLC-14 of the `slang-compiler` design: it is `#[non_exhaustive]`, names its variants after the enumerators in Rust case, and is converted by an explicit `match` in a crate-private function, fallibly with the kind `Unrecognized` from slang-rhi. A list that slang-rhi reports leaves out an entry with such an unknown value, so that one new value does not fail the whole list (Section 6.3, RHI-51).

An enumeration has no variant for a value that the crate cannot use. `DeviceType` has `Default`, `D3d12`, `Vulkan`, `Cpu`, and `Cuda`, and none for the Direct3D 11, Metal, and WebGPU backends, which the crate never builds. `MemoryType` and `BufferUsage` leave out the values of Section 6.6.

### 6.2. Usage Illustration

This illustration shows the compute path. It doubles the values of a buffer with a kernel whose module declares `RWStructuredBuffer<float> values;` and `uniform float factor;`. The crate documentation holds a runnable form of it (RHI-17):

```rust
use slang_rhi::slang_compiler::GlobalSession;
use slang_rhi::{BufferDesc, BufferUsage, Device, DeviceDesc, DeviceType, MemoryType};

fn double(global_session: GlobalSession, linked_source: &str) -> slang_rhi::Result<Vec<f32>> {
    let desc = DeviceDesc::new(global_session)
        .with_device_type(DeviceType::Vulkan)
        .with_validation(false);
    let device = Device::new(&desc)?;

    let program = load_and_link(device.slang_session(), linked_source)?;
    let program = device.create_shader_program(&program)?;
    let pipeline = device.create_compute_pipeline(&program)?;

    let input: Vec<u8> = [1.0_f32, 2.0, 3.0, 4.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    let desc = BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE)
        .with_element_size(4)
        .with_memory_type(MemoryType::DeviceLocal);
    let values = device.create_buffer(&desc, Some(&input))?;

    let queue = device.queue()?;
    let mut encoder = queue.create_command_encoder()?;
    encoder.compute_pass(|pass| {
        pass.bind_pipeline(&pipeline, |root| {
            root.set_data(root.offset_of("factor")?, &2.0_f32.to_le_bytes())?;
            root.set_buffer(root.offset_of("values")?, &values)
        })?;
        pass.dispatch([4, 1, 1])
    })?;
    queue.submit([encoder.finish()?])?;
    queue.wait_on_host()?;

    let mut output = vec![0_u8; 16];
    device.read_buffer(&values, 0, &mut output)?;
    Ok(output.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}
```

In the illustration, `load_and_link` stands for the loading and linking of a module through the API of `slang-compiler` (Section 6.5 of the `slang-compiler` design).

### 6.3. Adapters

`adapters(device_type: DeviceType) -> Result<Vec<Adapter>>` asks `IRHI::getAdapter` for the positions 0, 1, and so on until it returns null, and copies the information of each adapter. `Adapter` is a `Clone` record with the accessors `device_type`, `adapter_type`, `name`, which returns `&str`, `vendor_id`, `device_id`, and `luid`, which returns `[u8; 16]`.

The name is the text of `AdapterInfo::name` (`include/slang-rhi.h:3076`) up to its first NUL byte, or all 128 bytes when it has none, converted with each invalid sequence replaced by U+FFFD. A copy holds no foreign pointer, so `Adapter` is `Send` and `Sync`, and an adapter name that is not UTF-8 does not make the list fail. An adapter whose device type or adapter type the crate does not know is left out of the list, which the documentation of `adapters` states.

### 6.4. Devices and the Debug Callback

`DeviceDesc::new(global_session: slang_compiler::GlobalSession) -> DeviceDesc` takes the global session that the device compiles with. Its setters take and return the value, as those of every other `*Desc` type of the crate do:

| Setter | Default |
| --- | --- |
| `with_device_type(DeviceType)` | `DeviceType::Default` |
| `with_adapter(&Adapter)`, which also sets the device type to that of the adapter | None, which lets slang-rhi choose |
| `with_validation(bool)` | `false` |
| `with_debug_labels(bool)`, from M22 (RHI-98) | `false` |
| `with_debug_callback(impl Fn(&DebugMessage<'_>) + Send + Sync + 'static)` | None |
| `with_optix_include_dir(impl Into<PathBuf>)`, with the feature `optix` only (RHI-44) | None |

The description holds the closure in an `Arc`, so one `DeviceDesc` can open several devices, each of which holds a clone of the `Arc`. `DeviceDesc` is `Clone`, and a clone shares the global session and the closure.

`with_validation` turns the debug device of slang-rhi on or off (Section 3). It takes a `bool`, because validation is a setting of slang-rhi and the name of the method says what `true` means. It turns on no validation layer of the graphics API, and its documentation says so. The documentation of `with_debug_callback` says that the closure receives no message of such a layer (Section 3). Whether the crate offers that layer is RHQ-6.

RHI-5. `Device::new(desc: &DeviceDesc) -> Result<Device>` MUST pass the global session of the description in `SlangDesc::slangGlobalSession`, and MUST NOT let slang-rhi create a global session of its own. With an adapter, it MUST check that its device type equals the device type of the description, or fail with the kind `InvalidArgument`, and MUST fetch the adapter again by its device type and position for the call, failing with `InvalidArgument` when the position no longer exists. It MUST set `pipelineCompilationMode` of the native descriptor to `Serial`.

The two device types differ only when a program calls `with_device_type` after `with_adapter`.

A global session of slang-rhi's own has no loader of `slang-glslang-sys` and emits SPIR-V that is not optimized, after an error through the debug callback (Section 3, Section 4.1). The program of a shader program must come from the device's session (RHI-7), and a global session that the caller holds is the one place where the caller's modules and the device meet.

`Serial` is the default of the header (`include/slang-rhi.h:3350`, `src/device.h:529-542`). The crate sets it explicitly, because with it slang-rhi calls Slang only on the thread of each call of the crate, which the Slang call guard and the collector of Section 8.3 rely on.

`Device` offers `info(&self) -> &DeviceInfo`, a record of the device type, the name of the API, the name of the adapter, and the limits of RHI-29, `slang_session(&self) -> &slang_compiler::Session`, `create_slang_session` (RHI-30), and the methods of Sections 6.5 to 6.8. `info` borrows the record that the device holds, as a getter does (API-1), and `DeviceInfo` stays `Clone` for a caller that keeps a copy.

`Device` is `Clone`, and a clone adds a reference to the same device. `Buffer`, `Texture`, `TextureView`, `Sampler`, `ShaderProgram`, `ComputePipeline`, `RenderPipeline`, `CommandQueue`, and `CompileSession` are `Clone` in the same way. Each holds only reference-counted native objects and its `Device`, so a clone is another handle to the same object, and `Owned::clone` adds a reference under the guards of Section 8. The documentation of each type says so (API-7).

A check of identity, such as that of a texture that a pass both samples and draws into, compares native pointers, which the clones share. `CommandEncoder`, `CommandBuffer`, `ComputePassEncoder`, `RenderPassEncoder`, and `ShaderObject` are not `Clone`. An encoder records into one native command list, a command buffer runs once (RHI-21), and the others are tied to a pass.

`Device::new` reads the limits of RHI-29 once into `DeviceInfo`, and the check of `dispatch` reads the limit of the thread groups there (Section 6.7).

RHI-6. The crate MUST pass every device a heap-allocated `IDebugCallback` object of its own, with or without a closure of the user, whose `handleMessage` is defined `extern "system"` and stored in the generated field through a conversion of the function pointer, and MUST never free that object. `handleMessage` MUST give each message whose source is Slang to the collector of Section 8.3, and MUST build a `DebugMessage<'_>` that borrows the message for the call only and call the user's closure, when the device has one.

The object always exists, because on Vulkan the errors of Slang reach the crate only through the debug callback (Section 3), and RHI-7 returns them as diagnostics. Without the object, slang-rhi would use its `NullDebugCallback` and drop them. With validation on, the debug device receives the same object (`src/rhi.cpp:352`).

slang-rhi gives no notice when a native device is freed, and children keep the native device alive after every Rust wrapper is gone (Section 3.3 of the sys design), so no Rust value knows when the callback can no longer be called. A freed callback object that slang-rhi calls later is a use after free, while a leaked one costs one small allocation for each device, and the user's closure when there is one, which UNS-4 of the coding standard permits (RHQ-3). The object is never unregistered, so FFI-8 holds with the context alive for the life of the process.

The closure takes the bounds `Send + Sync + 'static`, which CONC-6 of the coding standard permits for a callback that a foreign library keeps: slang-rhi calls it from several threads at once and from threads of the driver (Section 3), and keeps it beyond any borrow. A panic of the closure reaches the non-unwinding boundary and aborts the process, as FFI-7 requires for a callback that reports no result code. The crate documentation states this.

`DebugMessage` offers `message_type(&self) -> DebugMessageType`, `source(&self) -> DebugMessageSource`, and `text(&self) -> Cow<'_, str>`, converted with each invalid sequence replaced by U+FFFD, because a message must not be lost to an error about its encoding. A message whose type or source the crate does not know has no variant to represent it, so the closure does not receive it. A message of Slang still reaches the collector.

### 6.5. Shader Programs and Compute Pipelines

RHI-7. `Device::create_shader_program(&self, program: &slang_compiler::LinkedProgram) -> Result<ShaderProgram>` MUST check that the program belongs to the session of the device, by comparing the raw pointer of the session that `LinkedProgram::session` returns with that of `slang_session`, and that the program has no specialization parameter left, and MUST fail with the kind `InvalidArgument` otherwise. It MUST pass the program as `slangGlobalScope` with no entry points and the linking style `SingleProgram`, pass and read the diagnostics out-parameter, and collect the messages of Slang during the call (Section 8.3).

slang-rhi takes the Slang session from the program and generates code for the target at index 0 of that session (`src/shader.cpp:58`, Section 3.3 of the sys design, Section 3). The device's session has exactly one target, the one that the device runs, so a program of that session gets code that the device runs. A program of any other session could get code of another target, which the device would run as if it were its own. From M10, a program of a session that reproduces the device session takes the same checks through `CompileSession::create_shader_program` instead (RHI-30). The crate adopts the session with a target count of 1. With no entry points, slang-rhi uses the linked program as it is (`src/shader.cpp:58-62`), so the program that the caller linked is the program that runs. `LinkedProgram::session` is an addition to `slang-compiler` (SLC-40 of the `slang-compiler` design).

The crate reads the specialization parameter count through `IComponentType::getSpecializationParamCount` of the linked program, inside the guards of Section 8, because `slang-compiler` offers no safe accessor for it. A count other than 0 is the condition under which slang-rhi creates a virtual pipeline and generates its code at the first dispatch (Section 3), outside the collector, where the crate could not return the diagnostics. The refusal names the count and says to specialize the program before it is linked.

`create_shader_program` also reads the stages of the program's entry points through the reflection of `slang-compiler`, for the check of `create_compute_pipeline`, and lists the parameters of the program for RHI-58, so it fails with the kind `Slang` when that reflection fails.

A failure has the kind `Compile` and holds as its diagnostics the text of the out-parameter, when slang-rhi fills it, or else the collected messages of Slang. Warnings on success are dropped, because the result type carries no diagnostics. This answers RHQ-4 by a choice of the design of M10: the one user of the crate, the backend `rhi` of `slango`, returns no warning of Slang on either backend (SLO-42 of `docs/design/slango.md`), so a result type with warnings would carry data that no caller reads. Returning them later is an additive change of the result type of new methods, so the simplest answer costs nothing now.

`Device::create_compute_pipeline(&self, program: &ShaderProgram) -> Result<ComputePipeline>` MUST fail with the kind `InvalidArgument`, before any call into slang-rhi, when the shader program belongs to another device, when its linked program does not have exactly one entry point, whose stage is compute, or when the thread group of that entry point exceeds the limits of the device, along an axis or in its number of threads (RHI-29). Otherwise it creates the pipeline with the default compilation policy and collects the messages of Slang during the call.

slang-rhi aborts the process on a compute pipeline of a program without an entry point (Section 3), and a stage other than compute in a compute pipeline breaks valid use of Vulkan (Section 9.1). `createShaderProgram` generates no code (`src/vulkan/vk-device.cpp:2521-2538`). With the default policy and the pipeline compilation mode `Serial`, `createComputePipeline` generates the code of the program at this call (`src/device.cpp:755-769`, `src/shader.cpp:110`, `src/device.cpp:447`), so a failure of that compile has the kind `Compile` with the collected messages.

`create_shader_program` reads the thread group size of the one compute entry point through the reflection of `slang-compiler` and keeps it in the `ShaderProgram`, and `create_compute_pipeline` compares it with `max_compute_thread_group_size` and `max_compute_threads_per_group` of `DeviceInfo`, with a checked product of the three sizes, so an overflow is refused as well. The two messages name the axis and the limit, or the number of threads and the limit. slang-rhi checks neither limit without its debug device, and a dispatch of a pipeline over them broke the device so that every later read failed (observed through `slango` on 2026-11-18), so this is a check of RHI-20.

### 6.6. Buffers

`BufferDesc::new(size: u64, usage: BufferUsage) -> BufferDesc` creates a descriptor with the element size 0 and the memory type `MemoryType::DeviceLocal`, and `with_element_size(u32)` and `with_memory_type(MemoryType)` return changed copies. `Buffer` offers `size(&self) -> u64`, `memory_type(&self) -> MemoryType`, and `usage(&self) -> BufferUsage`, the usage that the checks of Section 6.7 read, as `Texture` offers its usage (API-3).

`BufferUsage` is a set of flags of `bitflags` with nine flags. Seven of them, `VERTEX_BUFFER`, `INDEX_BUFFER`, `INDIRECT_ARGUMENT`, `SHADER_RESOURCE`, `UNORDERED_ACCESS`, `COPY_SOURCE`, and `COPY_DESTINATION`, each map to a buffer usage bit of core Vulkan 1.0, which is valid on every device. The eighth, `ACCELERATION_STRUCTURE_BUILD_INPUT` of Section 11.5, maps to a usage bit of an extension, so `create_buffer` refuses it with the kind `Unsupported` on a device without the feature `AccelerationStructure` (RHI-31). The ninth, `MICROMAP_BUILD_INPUT` of M23, needs a feature as well (RHI-100). `BufferUsage::all()` includes the uses that need a feature, so a program names the uses that it needs.

The flags `ACCELERATION_STRUCTURE`, `SHADER_TABLE`, and `SHARED` of `rhi::BufferUsage` are left out, because each needs an extension or external memory that a plain compute device need not enable (Section 3), and no call of the crate needs them. `ConstantBuffer` is left out as well, because the crate binds no buffer as a constant buffer.

`MemoryType` has `DeviceLocal` and `Upload` and leaves out `ReadBack` of slang-rhi, because the crate uses that memory only for the private buffer of a `Readback` (RHI-97). A shader cannot write such a buffer, and on D3D12 slang-rhi creates it without `CopySource` and aborts the process on initial data for it (Section 3). `read_buffer` reads a buffer in `DeviceLocal` memory directly, so a program needs no staging buffer.

RHI-8. `Device::create_buffer(&self, desc: &BufferDesc, initial: Option<&[u8]>) -> Result<Buffer>` MUST fail with the kind `InvalidArgument` when the size of the descriptor is 0, when its usage is empty or holds a bit outside `BufferUsage::all()`, when its memory type is `Upload` and its usage holds `UNORDERED_ACCESS`, or when `initial` is given and its length differs from the size of the descriptor. `Device::read_buffer(&self, buffer: &Buffer, offset: u64, out: &mut [u8]) -> Result<()>` MUST fail with `InvalidArgument` when the buffer belongs to another device, when its usage lacks `COPY_SOURCE`, or when `offset` plus the length of `out` exceeds the size of the buffer, with checked arithmetic, before it calls `readBuffer`.

`createBuffer` receives no length for the initial data (`include/slang-rhi.h:3456-3460`), and the Vulkan backend copies the size of the descriptor from it (`src/vulkan/vk-buffer.cpp:390-396`, `:443-447`, `:457`), so a short slice is a read out of bounds in native code. Without the check, creating a buffer of size 0 crashes the process, and a buffer without a usage breaks valid use of Vulkan.

`readBuffer` copies with `vkCmdCopyBuffer` (Section 3), which needs `COPY_SOURCE`, and writes the requested range into the caller's pointer (`include/slang-rhi.h:3704`). The range check of slang-rhi can wrap (RKB-1 in Section 3.1), and the crate checks the range itself in any case, as a safe interface does.

Initial data needs no `COPY_DESTINATION`, because slang-rhi adds the transfer bit itself (Section 3).

D3D12 allows no unordered access to `Upload` memory (Section 3). The crate refuses it on every backend, so that a program behaves the same on Vulkan and on D3D12.

`create_buffer` does not check the size against the largest buffer that the device allows. Whether it does is RHQ-8.

### 6.7. Command Encoding and Parameters

`CommandQueue` comes from `Device::queue(&self) -> Result<CommandQueue>`, which takes the graphics queue, and offers `create_command_encoder(&self) -> Result<CommandEncoder>`, `submit(&self, command_buffers: impl IntoIterator<Item = CommandBuffer>) -> Result<()>`, and `wait_on_host(&self) -> Result<()>`.

RHI-9. `CommandEncoder::compute_pass<R, E: From<Error>>(&mut self, f: impl FnOnce(&mut ComputePassEncoder<'_>) -> std::result::Result<R, E>) -> std::result::Result<R, E>` MUST begin the pass, run `f`, and end the pass whether `f` succeeds, fails, or panics, and MUST NOT offer a pass value that outlives the closure. A panic of `f` MUST continue after the pass has ended. The compute, render, and ray tracing passes run their closures through one crate-private helper, which ends the native pass and only then drops the value of the pass, so that every object that the value keeps alive outlives the end of the pass. `CommandEncoder::finish(self) -> Result<CommandBuffer>` consumes the encoder.

A pass that is begun and never ended leaves the encoder in a state that slang-rhi does not document. A guard that ends the pass in `Drop` would break UNS-4, because a leaked guard skips `end`, so the closure-scoped form that UNS-4 recommends ends it on every path. The method runs `f` under `catch_unwind`, ends the pass, and resumes the panic, because a caller that catches the panic could otherwise keep using the encoder with a pass still open and call `finish` on it.

The error type `E` of the closure is generic, so that a closure can use `?` on the errors of its own program as well as on those of the crate. The compiler needs one place that names `E`: the last expression of the closure, the return type of the closure, or the caller that returns the result. A closure that ends with `Ok(())` and whose result the caller handles with `?` names none, so it ends with `slang_rhi::Result::Ok(())` or states its return type. The section "Errors in the closure of a pass" of the crate documentation shows both forms.

An `impl From<X> for slang_rhi::Error` can break the type inference of a closure that names no error type, so adding one is a breaking change.

RHI-21. `CommandQueue::submit` MUST take ownership of its command buffers, MUST fail with the kind `InvalidArgument`, before any call into slang-rhi, when one of them belongs to another device, and MUST release its own references to them after the native call. RHI-35, RHI-36, and RHI-47 add the checks of the acceleration structures that the command buffers read, and RHI-109 the check of the flags of the ray tracing pipelines that trace them.

slang-rhi recycles the native command buffer once the queue has run it (Section 3), so a command buffer that the caller could submit again would name an object that slang-rhi already reuses. Taking ownership makes a second submission, or a command buffer listed twice, a compile error. The queue keeps its own reference to each command buffer in flight, so the release after the call is sound. The command buffers are consumed even when the check fails, which their documentation states. `submit` passes a `SubmitDesc` with its command buffers and `..SubmitDesc::default()` for every other field.

`ComputePassEncoder` offers `bind_pipeline<R, E: From<Error>>(&mut self, pipeline: &ComputePipeline, f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>) -> std::result::Result<R, E>` and `dispatch(&mut self, thread_groups: [u32; 3]) -> Result<()>`. `bind_pipeline` binds the pipeline, runs `f`, which sets the parameters on the root object, and returns the value of `f`.

The root object exists only inside `f`. `f` gets it through a reference whose lifetimes it cannot name, and the pass stays mutably borrowed for the whole call, so the root object cannot escape, and the pass cannot dispatch or bind again while the object is in use. `compile_fail` doctests check both. A caller therefore has no root object to drop before a dispatch. `f` runs outside the per-thread guard of Section 8, because it calls back into the crate.

`bind_pipeline` fails with the kind `InvalidArgument` when the pipeline belongs to another device, and with `Failed` when slang-rhi returns null, both without running `f`. After `f` returns a value, it makes the check of RHI-58.

The method marks the pass as unbound before its first check and as bound only when everything has succeeded. After a failure of the bind, an error of `f`, or a panic of `f` that the caller catches, no pipeline is bound, not even an earlier one, and `dispatch` fails until a later bind succeeds. So no dispatch runs with parameters that `f` did not finish setting. The references that the encoder took for the resources of a failed closure stay until the submission.

`dispatch` fails with `InvalidArgument` when no pipeline is bound in the pass, and when a count is larger than the limit of the device along its axis, which `Device::new` read and which is 65535 on D3D12 (Section 3).

A count of 0 is valid and runs nothing. After these checks, `dispatch` returns for it without a native call on every device type, because CUDA refuses an empty launch (Section 3.2). A launch that is not empty is a condition of valid use of CUDA (RHI-20), so this return is not a guard against a defect of slang-rhi.

`ShaderObject<'p>` offers `offset_of(&self, name: &str) -> Result<ShaderOffset>`, `find_offset(&self, name: &str) -> Result<Option<ShaderOffset>>`, `set_data(&mut self, offset: ShaderOffset, data: &[u8]) -> Result<()>`, `set_buffer(&mut self, offset: ShaderOffset, buffer: &Buffer) -> Result<()>`, `entry_point(&mut self, index: usize) -> Result<ShaderObject<'_>>`, and `object` (RHI-22).

`ShaderOffset` is a `Copy` record with private fields: the uniform offset, the uniform size, the binding range index, the binding range count, and the binding array index. It offers `uniform_offset`, `uniform_size`, `binding_range_index`, and `binding_array_index`, each returning a `u32`, and `with_binding_array_index(self, u32) -> Self`. Only `offset_of` and `find_offset` create one, and it has no `Default`, because no default offset names a parameter. A caller therefore cannot forge an offset, and every offset describes a parameter that the layout of a program declares.

RHI-10. `find_offset` MUST find a field of the element type layout of the object by name as `ShaderCursor::getField` does (Section 3): the field index through `spReflectionTypeLayout_findFieldIndexByName`, the uniform offset of the field's variable layout, and the binding range through `spReflectionTypeLayout_getFieldBindingRangeOffset`, with `None` for a name that the layout does not have. It MUST also read the uniform size and the binding range count of the field's type layout. `offset_of` MUST make the same lookup and fail with the kind `InvalidArgument` and the operation `FindOffset` where `find_offset` returns `None`.

When a field of the layout has no variable or has the name `$base`, the lookup MUST compare the names of the fields itself and MUST NOT call `spReflectionTypeLayout_findFieldIndexByName`, which would end the process (KB-17 and KB-74 of the `slang-compiler` design, and Section 3.1). The parts of a `Tuple`, and of an `Optional` that Slang lays out as one, have no name, so no path finds them.

The base of a structure that inherits has the name `$base`, so `t.$base.x` finds its field `x`, and a path holds one `$base` for each level of inheritance. When a path names an inherited field without them, `find_offset` and `offset_of` MUST both fail with the kind `InvalidArgument`, because `None` would say that the shader has no such field. The message MUST give the path that finds the field. When the structure and its base both declare a field of the name, the lookup MUST find that of the structure itself.

Most programs know the names of their parameters, so the short name belongs to the method that fails for a wrong one. `find_offset` serves a program that asks whether a shader has a parameter.

A name with full stops, such as `places.count`, MUST name a field of a nested structure. The lookup finds each part in the layout of the field before it and adds the offsets along the path as `ShaderCursor` does. It finds nothing when a part before the last is not a structure, or when a sum does not fit a `u32`. It does not find an element of an array by name, and it does not enter a `ConstantBuffer` or a `ParameterBlock`, whose fields are those of another object (RHI-22).

The offsets of `offset_of` are those that `ShaderCursor` finds, because the element type layout of a root object is the struct of the global parameters (Section 3). Unlike `ShaderCursor`, `offset_of` does not search the entry points when a name is missing at the root. A parameter of an entry point is found through `entry_point`.

For an array, the uniform offset is that of the first element on every device type, and `with_binding_array_index` MUST change the binding array index only. In an array of arrays, the index counts through the elements of the innermost array first.

On Vulkan, a kernel with an array of arrays of a resource does not work, although the crate passes the right index (KB-16 of the `slang-compiler` design).

RHI-11. Each setter MUST make the checks below before its native call, and each check MUST fail with the kind `InvalidArgument`.

`set_data` MUST check these conditions, the first before the others:

- The bytes cover no part of a pointer, also inside a structure or an array. On CUDA and the CPU, they also cover no part of a resource, which takes uniform data there that holds an address or a handle.
- The bytes cover no part of a structure without fields that takes uniform data, also inside a structure or an array. Slang shows a `TensorView` on CUDA this way, although it holds an address.
- The parameter of the offset has uniform data.
- The length of `data` does not exceed the uniform size of the parameter.
- The uniform offset plus that length does not exceed the uniform size of the element type layout.

`set_buffer` MUST check these conditions:

- The buffer belongs to the device of the pass.
- The parameter of the offset has exactly one binding range. A parameter with several is a structure of several resources, such as a structure with a `ConstantBuffer` and a buffer, and names no single resource. `object` refuses it as well, and a path to a field that is a single resource names that resource (RHI-10).
- The binding range index is below the binding range count of the object, and the array index is below the binding count of that range.
- The range is a raw buffer. A typed buffer range, such as one of `RWBuffer<float>`, needs a buffer with a format, and the crate creates none, so the error gives that reason.
- The usage of the buffer suits the access of the range. A mutable range needs `UNORDERED_ACCESS`, and a read-only range needs `SHADER_RESOURCE` or `UNORDERED_ACCESS`, because both give the storage buffer bit that such a range needs (Section 3).

The header states no check of these bounds by slang-rhi, and a write past the uniform data of an object or into a range that does not exist is an access out of bounds in native code. These are the checks of an index that a safe interface needs, so they stay whatever slang-rhi checks (Hard Rule 14 of `AGENTS.md` for the analogous case of Slang). The checks against the parameter's own size and range stop an offset of one parameter from writing into the next parameter, such as an offset of a `float` that names the binding range of the next buffer.

The place of a resource comes from the object and not from the caller. `set_buffer`, `set_texture`, `set_texture_view`, `set_sampler`, `set_acceleration_structure`, and `object` MUST take the uniform offset that they pass to slang-rhi from the layout of their own object, for the binding range index and the binding array index of the caller's offset. They MUST advance it by the element stride of each array around the resource, as `ShaderCursor::getElement` of slang-rhi does. They MUST NOT pass on the uniform offset of the caller, and MUST fail with the kind `InvalidArgument` when the layout gives no place for the binding.

On the CPU and CUDA devices, slang-rhi writes the address or the handle of a resource into the uniform data at that offset without a check. An offset can come from an object with another layout, so safe code could otherwise make slang-rhi write outside the memory of the object or over a pointer. With the derived offset, an offset of another program is either refused or binds the resource that this object has at the same binding range index and array index, and each element of an array gets its own place.

`set_data` refuses the bytes of an address because safe code could otherwise write any number as one, and the shader would read or write memory outside every buffer. The crate finds the addresses in the element type layout of the object. Scalars, vectors, matrices, and enumerations are plain, structures and arrays are searched, and every other kind counts as an address. A structure without fields counts as an address when it takes uniform data, which an empty structure of the user does not. The bytes before a pointer in a structure stay writable, and a program sets the other fields by their paths and the pointer with `set_buffer_address` (RHI-54).

The search has these limits:

- An address that a shader computes from plain numbers or reads from a buffer is not recognized. Shader source is trusted input.
- On the CPU and CUDA, the contents of a buffer can hold a resource, which is an address there. `set_data` does not see those contents, so the creation of a pipeline refuses a parameter that leads to such memory (RHI-110).
- On the CPU and CUDA, a type whose size or alignment Slang reports wrongly shifts the fields after it. The search would then find an address at another place than the one that the shader reads, so the creation of a pipeline refuses a parameter with such a type (RHI-110). Section 11.6.7 lists the forms that it does not find.
- On DXIL, reflection gives a pointer 0 bytes, so no bytes cover one. Slang compiles no pointers there.
- A pointer in an array cannot be set. An element of an array has no path (RHI-10), `set_data` refuses its bytes, and `set_buffer_address` refuses the array, also one of a single element (RHI-54).
- On CUDA and the CPU, a plain value in an array of structures that also hold a resource, such as `s[1].g`, cannot be set. It has no path, and `set_data` refuses the write of the whole array, which covers the resources. RHQ-25 asks for a path to an element.

A `ConstantBuffer` or `ParameterBlock` parameter has a uniform size of 0 at the top level, so `offset_of` finds it and `set_data` refuses it. Its fields are set on the object that `object` returns (RHI-22).

`set_buffer` builds a `Binding` of `slang-rhi-sys` with the type of a buffer, the buffer's interface pointer in `resource`, a null `resource2`, and the range of the whole buffer, which is the offset 0 and the size `u64::MAX` (Section 3), and passes it by pointer while the `Buffer` that it borrows keeps its own reference (Section 6.4 of the sys design).

RHI-58. `bind_pipeline` of each of the three passes MUST fail with the kind `InvalidArgument` when its closure returns a value and leaves a required parameter unset. The message MUST name the first such parameter by its path, such as "the parameter `block.values` is not set", with the entry point that declares it when it is a parameter of an entry point.

The device type decides which parameters are required:

| Device type | Required parameters | An array |
| --- | --- | --- |
| CPU, CUDA | Every buffer, texture, sampler, acceleration structure, and pointer that the program declares, used or not | Each element is required |
| Vulkan, D3D12 | Every buffer, texture, sampler, and acceleration structure that the metadata of the generated code reports as used by any entry point of the program | One set element counts for the whole array |

When the generated code uses the bindless heap, every `DescriptorHandle` that the program declares is also required, and so is every element of an array whose elements hold handles (Section 11.11.6).

The rule covers the global parameters, the parameters of each entry point, and the fields of nested constant buffers and parameter blocks.

On the CPU and CUDA, the rule is one of soundness. The generated code reads the address of each resource from the uniform data, where the address of an unset one is null. On the CPU, a kernel that reads it crashes the process. On CUDA, the wait for the queue fails with an illegal address, every later use of the device fails, and the process can abort when it drops the device. Without the rule, safe code would reach both by leaving out one call.

The rule covers unused parameters there because Slang's metadata reports no use of them, so the crate cannot tell which addresses the code reads.

On Vulkan and D3D12, slang-rhi binds a null descriptor for an unset resource, which reads zeros and drops writes. On Vulkan, that is valid only on a device with the feature `nullDescriptor`. The rule keeps a used resource from reaching that case and reports a forgotten parameter by name. Slang reports the use of a whole array and not of its elements, and a shader may leave elements of an array of descriptors alone, so requiring every element would refuse valid programs.

The private module `parameters` holds the check. `create_shader_program` lists the declared parameters once from the layout of the program. The creation of a pipeline, which generates the code, keeps the whole list on the CPU and CUDA and only the parameters that the code uses on Vulkan and D3D12. Each bind starts an empty record, each setter that succeeds marks its place in it, and the end of the bind compares the record with the list. The rule therefore costs each bind one record with an entry for each required parameter, and each setter one search in the list, with no call into Slang.

A pipeline whose program has a required parameter that the crate cannot set can never be bound. On the CPU and CUDA, that holds even when no code uses the parameter. These are the known cases:

- A typed buffer, a texture combined with a sampler, and a texture of a shape that the crate does not create (RHI-11, RHI-25, RHI-63).
- A pointer in an array (RHI-54).
- An array of descriptor handles, or of structures that hold one, when the code uses the bindless heap (Section 11.11.6).
- A resource in an array of structures that each hold several resources (RHI-11).
- An array of plain values without a length, on the CPU and CUDA, where Slang lays it out as an address and a count. With an array of resources without a length, the bind aborts the process inside slang-rhi instead of returning an error. RKB-26 also names the arrays with a link-time length that abort.
- A texture, a sampler, or an acceleration structure on the CPU, an acceleration structure in a compute pass on CUDA, and one in a render pass on every device type (RHI-31, RHI-36, RHI-46).
- A read-write texture and a comparison sampler on CUDA (RHI-66).

The rule does not cover these cases:

- An unset plain value, such as a `float`, on every device type. Its bytes are 0 and hold no address.
- An unset pointer on Vulkan, because Slang reports no use of uniform data there. The documentation of the crate tells a program to set each pointer that its shader reads.
- An unset element of an array that has another element set, on Vulkan and D3D12, except where RHI-88 requires every element. Such an element is a null descriptor. Whether the crate should require `nullDescriptor` for it on Vulkan is RHQ-7.

### 6.8. Errors

RHI-12. Every failure of the crate MUST be its one type `Error`, which is `Send`, `Sync`, and `'static` and holds an `ErrorKind`, an `Operation` that names the call, the raw result code when slang-rhi returned one, the diagnostics of Slang, and, for a failure of `slang-compiler`, that error as its `source()`. One crate-private function MUST map every result code to an `ErrorKind`, as COM-7 of the coding standard requires.

| Kind | Failure |
| --- | --- |
| `InvalidArgument` | A check of the crate failed, or slang-rhi returned `SLANG_E_INVALID_ARG` |
| `NoDevice` | `createDevice` failed, such as without a Vulkan loader or driver |
| `Compile` | `createShaderProgram`, `createComputePipeline`, `createInputLayout`, or `createRenderPipeline` failed with or without diagnostics |
| `OutOfMemory` | `SLANG_E_OUT_OF_MEMORY` |
| `Unsupported` | `SLANG_E_NOT_IMPLEMENTED` or `SLANG_E_NOT_AVAILABLE`, or a device whose session `create_slang_session` cannot reproduce (RHI-30) |
| `Failed` | Any other failure code that the mapping knows, such as `SLANG_FAIL`, and a null return where the API promises an object |
| `Unrecognized` | A result code or an enumerator that the recorded slang-rhi does not list |
| `Slang` | A failure of `slang-compiler`, such as the adoption of the device's session or the reflection of a program |

`Error::diagnostics(&self) -> &slang_compiler::Diagnostics` returns the messages of Slang, which are empty when Slang reported none. It uses the type with which `slang-compiler` returns the same messages, so a program handles the errors of both crates in one way.

`ErrorKind` and `Operation` are `#[non_exhaustive]`, and `Operation` names each call, such as `GetObject` for `object`, `FindOffset` for `offset_of`, and `CreateSlangSession` for `create_slang_session`. The rendering phase adds `CreateTexture`, `ReadTexture`, `CreateSampler`, `SetTexture`, `SetSampler`, `CreateRenderPipeline`, `BeginRenderPass`, `BindRenderPipeline`, `SetVertexBuffers`, `SetIndexBuffer`, and `Draw`. The bind of a compute pipeline is `BindComputePipeline`, whose text is "bind a compute pipeline", so that it pairs with `BindRenderPipeline` as `CreateComputePipeline` does with `CreateRenderPipeline` (API-3). The `Display` text names the operation and the kind and holds no advice (ERR-4). `Error` holds the error of `slang-compiler` in a `Box`, so that the type stays below the size at which `clippy::result_large_err` fires.

## 7. Threading

RHI-13. No type of the crate that holds a pointer of slang-rhi or a wrapper of `slang-compiler`, which are `DeviceDesc`, `Device`, `ShaderProgram`, `ComputePipeline`, `Buffer`, `CommandQueue`, `CommandEncoder`, `ComputePassEncoder`, `ShaderObject`, and `CommandBuffer`, from M10 `CompileSession`, `Texture`, `Sampler`, `RenderPipeline`, `RenderPassEncoder`, and `RenderPassDesc`, from M20 `TextureView`, from M21 `ResourceTable`, from M22 `Fence`, `SubmitDesc`, `TimestampPool`, and `Readback`, and from M23 the types that Section 11.13.5 names, MUST be `Send` or `Sync`. `Adapter`, `DeviceInfo`, `BufferDesc`, `ShaderOffset`, the enumerations, `BufferUsage`, and `Error`, and from M10 the other value types of Section 11, MUST be `Send` and `Sync`. Each auto trait that a type implements gets a compile-time assertion test (CONC-1).

`RenderPassDesc<'t>` is a value type that borrows its target textures, so it is neither `Send` nor `Sync`. Each `Texture` holds its default view, and a `TextureView` holds a view of a part of a texture (RHI-62). `Texture`, `TextureView`, `Sampler`, `RenderPipeline`, and `RenderPassEncoder` each have two `compile_fail` doctests for the missing traits. Further `compile_fail` doctests show that neither the encoder of a pass nor a root object can leave its closure.

slang-rhi documents no threading rule for its objects (Section 3.3 of the sys design), so FFI-9 of the coding standard forbids `Send` and `Sync` for them. The wrappers of `slang-compiler` that a device holds are neither (SLC-21 of the `slang-compiler` design). The `rhi` backend of `slango` therefore cannot make its public types `Send` and `Sync` on this crate, and the owner decided on 2026-11-18 that `slango` gives up both traits on both backends in version 0.2 (Section 4.6 of `docs/design/slango.md`).

The types that M10 adds follow the same rule, as RHI-13 lists them.

RHI-14. The crate MUST make every call through the `IRHI` instance, which are `rhiGetInstance`, `getAdapter`, `createDevice`, and the `getCapabilityName` of `create_slang_session`, while it holds one crate-private `static` `Mutex<()>`, MUST check the per-thread guard of Section 8.2 before it takes the lock, and MUST NOT call `rhiDestroyInstance`.

The instance is one object of the process that every thread reaches, so a type that is not `Send` does not keep two threads apart, and slang-rhi states no rule for it. The lock makes the calls of this crate on it one at a time. A call of `rhiDestroyInstance` while a device lives aborts the process (Section 3.3 of the sys design), and the crate cannot know whether a device lives, so it never calls it, and the instance lives until the process exits.

CONC-8 of the coding standard permits the lock, as an exception to the ban on library statics of CONC-4. The lock guards no data, so a poisoned lock is recovered with `PoisonError::into_inner`. A debug callback that called `adapters` or `Device::new` during `createDevice` would wait for the lock that its own thread holds, so the check of the per-thread guard comes first and panics instead. The lock holds within one version of the crate only: two versions of the crate in one build each get their own `static`, while the `links` key of `slang-rhi-sys` allows one copy of slang-rhi.

Objects of two devices are used from two threads at once when a program opens a device on each thread. A reading of slang-rhi found that the state that two such devices share is synchronized, apart from the `IRHI` instance:

- The count of live devices is atomic (`src/rhi.h:51`), and the backends sit behind a mutex (`src/rhi.h:52`).
- The adapters of a backend are filled under a `once_flag` (`src/backend.h:24-32`).
- Block allocators lock a mutex (`src/core/block-allocator.h:178`), and the global task pool has a mutex (`src/core/task-pool.cpp:506`).
- Device creation reads the debug layer options of the instance (`src/vulkan/vk-device.cpp:1537`) and the capability names (`src/slang-context.h:55`), and runs under the lock of RHI-14.

The `gpu` test `devices_on_two_threads_run_the_compute_path_at_once` runs the whole compute path on two threads at once. The reading covers the Vulkan backend and the shared code only, and a test can show a race but not prove its absence.

Each thread of the test creates one pipeline and keeps it until both threads have finished, because on WARP the release of a pipeline on one thread during a dispatch on the other can crash the process (WKB-1 in Section 3.1.1). The crash is a defect of WARP, so it does not contradict the reading above.

When each thread released its pipelines as it went, the test crashed in 6 to 11 percent of its runs on WARP when it ran alone. A form equivalent to the present one ran 2907 times without a crash.

## 8. Guards Around Native Calls

### 8.1. The Abort Guard and the Slang Call Guard

RHI-15. Every call of the crate into slang-rhi, and every call of a reflection function of `slang-compiler-sys` or of a method of Slang, MUST run inside the per-thread guard of Section 8.2, inside `slang_compiler::with_slang_call_guard` (SLC-41 of the `slang-compiler` design), and inside the crate-private abort guard as the innermost frame around that one call, as FFI-7 of the coding standard requires.

slang-rhi calls Slang, through which a C++ exception can escape (Section 6.4 of the sys design), and an exception that reaches a destructor of the crate while it unwinds would call native code again in the middle of the unwinding. The abort guard stops the process first, as the guard of `slang-compiler` does (Section 11.6 of the `slang-compiler` design).

slang-rhi calls Slang on the device's session and on programs that `slang-compiler` wraps, and it calls the debug callback, whose closure can call `slang-compiler`, while it is inside Slang. A call of Slang from inside Slang is reentrant, which Slang documents as unsupported. With the Slang call guard of `slang-compiler` raised for the duration of each call into slang-rhi, such a call of the closure into `slang-compiler` panics, which aborts at the boundary of the callback, instead of reentering Slang. The guard also defers the releases that `slang-compiler` would make during the call (SLC-28 of the `slang-compiler` design).

The abort guard of this crate is its own crate-private function, because that of `slang-compiler` is private and frozen (Technology Decisions of `AGENTS.md`). `check-slang-call-guard` checks the guard of `slang-compiler` only, so the placement of this guard is a judgement rule until a tool covers it, as Hard Rule 4 of `AGENTS.md` allows, and whether the checker is extended to this crate is RHQ-1.

### 8.2. The Per-Thread Guard

RHI-18. The crate MUST keep a per-thread mark in a `thread_local!` that is set while a call of the crate into slang-rhi runs on the thread. A call MUST panic before it reaches slang-rhi when the mark is already set, and the panic message MUST name the native function or the public function of the crate that was called.

`with_slang_call_guard` raises the Slang call guard but checks nothing, so a debug callback that reached a `Device` through storage of its own could call slang-rhi again from inside slang-rhi. slang-rhi documents no reentrancy, and the debug callback runs while `ShaderProgram::compileShaders` holds a `std::mutex` (Section 3), so a reentrant call could lock that mutex a second time, which is undefined behaviour. The panic happens inside the debug callback and aborts the process at its non-unwinding boundary.

The guard upholds this invariant, which CONC-4 of the coding standard requires the design to state: no thread is inside two calls of this crate into slang-rhi at once. A value that a call holds clears the mark when it is dropped, so the mark clears on every return and every unwinding.

A leaked value leaves the mark set, after which every later call on that thread panics, which is sound. The guard holds within one version of the crate only, because two versions of the crate in one build each get their own `thread_local!`.

### 8.3. The Collector of Diagnostics

RHI-19. The crate MUST keep the messages of Slang that the debug callback receives during `createShaderProgram` and `createComputePipeline` in a per-thread collector in a `thread_local!`, and MUST return them with the result of that call only.

The collector upholds this invariant: a message of Slang that the debug callback receives on a thread belongs to the call of `create_shader_program` or `create_compute_pipeline` in progress on that thread, and to no other call. The collector is set before the call and taken after it, and a message that arrives while no such call is in progress is dropped. A message that a thread of the driver reports does not reach the collector, which is sound, because with the pipeline compilation mode `Serial` slang-rhi calls Slang on the calling thread (RHI-5). The collector holds within one version of the crate only, as the per-thread guard does.

## 9. Soundness Invariants

### 9.1. Valid Use of the Graphics API

RHI-20. Before each call into slang-rhi, the crate MUST check every condition of valid use of the graphics API that a safe call of its API could otherwise break and that the crate can check from the values that it holds, and MUST fail with the kind `InvalidArgument` when one does not hold.

slang-rhi checks nothing unless its debug device is on (Section 3), and the debug device checks slang-rhi's own rules, not every condition of valid use. A call that breaks valid use has undefined behaviour by the specification of the graphics API, so a safe call must not reach the driver with one. These checks keep the safe interface within valid use, as the bounds checks of RHI-11 do, and they are not guards against defects of slang-rhi under Hard Rule 14 of `AGENTS.md`.

The checks of this kind are the usage checks of RHI-8 and RHI-11, the size 0 of RHI-8, the refusal of unordered access to `Upload` memory of RHI-8, the refusal of a typed buffer range, the refusal of a bind that leaves a required parameter unset (RHI-58), the limit of `dispatch`, the return of an empty dispatch of compute or of rays before the native call, the single compute entry point of RHI-7 and the limits of its thread group, and the ownership of `submit` (RHI-21). The rendering phase adds these checks of Section 11.2:

- The size, format, and usage of a texture, its initial data, and on Vulkan the support of `D32Float` as a depth target (RHI-23).
- A texture parameter and a sampler parameter that match the texture and the sampler, in compute passes and render passes alike (RHI-25).
- The entry points and formats of a render pipeline, the count, stride, location, and semantic of its vertex streams, and a stream for each vertex input that the vertex entry point declares, of the numeric kind and the semantic of that input (RHI-26).
- The targets of a render pass, the formats of the bound pipeline against them, the vertex and index buffers of each draw against its counts, and a mip level of a layer that a pass both samples and draws into (RHI-27).
- The texture and the output of `read_texture` (RHI-28).

The ray tracing of M14 adds the checks of Section 11.5: the features of a device (RHI-31), the sizes, usages, bounds, kinds, and shapes of a build and the built state of what it reads (RHI-32, RHI-33), the fields of an instance (RHI-34), the sizes of a copy and the unchanged source of an update or a copy at the submission (RHI-35), the binding of a top-level structure and, at the submission, that it is not stale (RHI-36), the handles of the instances of a build or an update on CUDA (RHI-47), the hit groups and sizes of a ray tracing pipeline (RHI-38), the names of a shader table (RHI-39), and the limits of a dispatch of rays (RHI-40). The indices of the triangles of a build, index values that an update of triangles changes, and a payload larger than its stated size are not checked (RHQ-21, Section 3). The recursion of a ray tracing pipeline is not checked either, which is the one departure from this rule that the owner chose (RHI-38).

The upload of M16 adds the checks of RHI-49: the device, usage, and memory type of the buffer, data that is not empty, and the alignment and bounds of the range.

The cooperative vectors of M17 add the checks of RHI-52 and RHI-53, and device addresses those of RHI-54 and the refusal of addresses in `set_data` (RHI-11). The setters of resources and `object` take the place of a resource from the layout of their own object (RHI-11). The combinations of component types of a shader, its offsets into a matrix buffer, and its accesses through an address are not checked, and the documentation of the calls states this.

The textures of M20 add the checks of Section 11.10: the shape, size, and mip levels of a texture and its data (RHI-60, RHI-61), the ranges of a view (RHI-62), the shape, elements, and format of a texture parameter (RHI-63), a mip level and layer that one bind or one render pass both reads and writes (RHI-64), the views that a pass draws into (RHI-65), the support of a format (RHI-66), the settings of a sampler (RHI-68), and a sampler that can validly sample no texture of its bind (RHI-69). The feature `samplerAnisotropy` of Vulkan is a promise of the caller of an unsafe function (RHI-68).

The bindless resources of M21 add the checks of RHI-80 to RHI-88, and Section 11.11.7 lists the duties that they leave to the shader.

The fences of M22 add the checks of RHI-92 and the release of a fence only once no submission uses it (RHI-93). The other commands of M22 add the checks of the argument buffer of an indirect command (RHI-95), of the slot of a timestamp (RHI-96), and of the range of a read-back (RHI-97). The conditions of an indirect command that the crate cannot check are those that the caller of the unsafe `IndirectPromise::new` promises (RHI-95).

The spheres, swept spheres, and opacity micromaps of M23 add the checks of RHI-100 to RHI-106, RHI-108, and RHI-109. Unsafe functions take the contents that the crate cannot read (Section 11.13), and RHI-108 names the one condition of these additions that a safe function leaves unchecked. A ray query that meets a micromap on D3D12 would be a second one, so the crate offers no micromaps there (RHI-100).

The crate does not check these conditions:

- An unset element of an array on a Vulkan device without the feature `nullDescriptor` (RHQ-7).
- An unset pointer on Vulkan (RHI-58).
- The size of a buffer against the device (RHQ-8).
- The size of a texture against the limits of its format and against the memory of the device (RHQ-8). The limits of one format can be lower than those of the device that RHI-60 checks, and slang-rhi does not report them. lavapipe reports 32768 for the edge of a cube and allows 16384 for `Rgba32Float`. In the cases that a probe tried, the driver returned an error and the call gave `ErrorKind::Failed`. The validation layer reported `VUID-VkImageCreateInfo-extent-02252` for a texture above the limit of its format, and `VUID-vkAllocateMemory-pAllocateInfo-01713` for one larger than its memory heap.
- The feature `depthClamp` of Vulkan (RHQ-12).
- On Vulkan, whether the queue family supports timestamps, because slang-rhi reports them on every device (RKB-137). Timestamps and read-backs rely on it.
- The pair of a sampler and a texture that a shader samples together, unless no pair of the bind can be valid (RHI-69).
- A read-write texture parameter that has no format by the rule of RHI-63, on a Vulkan device that cannot read or write images without a format. slang-rhi reads all features of the device (`src/vulkan/vk-api.cpp:176`) and enables all of them (`src/vulkan/vk-device.cpp:615`), so the shader works on every device that has the two features that it needs. slang-rhi does not report them to the crate. The shader decides whether it needs this capability of the device, as it does for 64-bit integers, and shader source is trusted input (Hard Rule 14 of `AGENTS.md`).
- The format of a read-write texture parameter whose type names it through a link-time constant. To the crate, such a parameter looks like one without a format, so it takes a texture of any format of its numeric kind.
- The format of a read-only texture parameter with `half`, `unorm`, or `snorm` elements. Slang writes an image format for it (Section 11.10.1), and a texture of another format gives a poison value by the Vulkan specification [VULKAN-IMAGE]. The crate does not refuse it, because programs that bind `Rgba8Unorm` to such a parameter run with version 1.0.0. The rustdoc of the setters MUST tell the program to declare the format of the texture. `[format("unknown")]` also works for `half` elements, but not for `unorm` and `snorm` elements, for which Slang still derives a format of 8 bits for each component. A probe showed this for `unorm` elements. For `snorm` elements, both the format and the effect of the attribute were only read in the source of Slang (Section 11.10.1).
- These features of Vulkan, which slang-rhi also enables when the device has them but does not report. The shader or the program decides whether it needs them, as in the entry on images without a format:
  - `imageCubeArray`, for a view of a cube array.
  - `shaderStorageImageExtendedFormats`, for a read-write parameter with a format such as `rg16f`, `r11f_g11f_b10f`, or `r8`.
  - `fragmentStoresAndAtomics` and `vertexPipelineStoresAndAtomics`, for a read-write texture in a draw.

The checks of RHI-64 and RHI-65 can refuse a valid render pass, because a texture of a successful bind counts for every later draw of the pass, even if no draw comes between that bind and the next one.

The crate does not refuse a buffer that a draw both reads as a vertex or index buffer and writes through a read-write parameter, whose contents that draw reads are undefined. The higher crate `slango` refuses that case itself (SLO-44 of `docs/design/slango.md`). The documentation of `set_buffer`, `set_vertex_buffers`, and `set_index_buffer` states this.

### 9.2. Invariants

These are the invariants on which the unsafe code of the crate relies, each with the requirement that keeps it:

| Invariant | Kept by |
| --- | --- |
| Every interface pointer that the crate dereferences points to a live object | The owning interface pointer (RHI-3) and the borrows of the unowned pointers (RHI-4) |
| No pass encoder or root object is used after its owner ends or rebinds it | The mutable borrows of `ComputePassEncoder`, `RenderPassEncoder`, and `ShaderObject`, the closures of RHI-9 and RHI-27, and the closure of each `bind_pipeline` |
| No kernel on the CPU or CUDA reads a resource or a pointer through the null address of an unset parameter | RHI-58, for every parameter that the program declares |
| No shader on the CPU or CUDA takes a resource from bytes that a program wrote into memory, or reads a parameter at another offset than the one that reflection gives | RHI-110, and the trust in the source of the shader for the forms that Section 11.6.7 lists as not found |
| Every pointer and length passed to slang-rhi is in bounds | RHI-8, RHI-11, with the uniform offset of a resource derived from the layout of its object, RHI-28, RHI-49, RHI-53, and RHI-61 |
| Every object that a `Binding` names lives through the call | The borrow of the `Buffer`, `Texture`, `TextureView`, or `Sampler` in `set_buffer`, `set_texture`, `set_texture_view`, or `set_sampler`, and the default view that each `Texture` holds |
| Every vertex buffer, index buffer, and pipeline of a draw lives until slang-rhi retains it in `setRenderState` | The references that `RenderPassEncoder` holds (RHI-27) |
| No pass binds a mip level of a layer that it draws into | The record of the textures of a pass (RHI-27, RHI-65) |
| No bind and no render pass needs one mip level of one layer in two states | The record of the textures of a bind and of a render pass (RHI-64) |
| No shader samples a texture through a sampler that its format does not support | The trust in the source of the shader. RHI-69 refuses only a bind in which no pair can be valid |
| No sampler has an anisotropy above 1 on a device without that feature | The promise of the caller of the unsafe `SamplerDesc::with_max_anisotropy` (RHI-68) |
| Every view names existing subresources, in a form that the driver accepts | RHI-60, RHI-62, and RHI-65 |
| No command buffer is submitted after slang-rhi has recycled it | RHI-21 |
| Every resource of an attached table lives as long as a submission reads it and is in the state that a shader needs in each pass | RHI-82, RHI-84, and RHI-85 |
| Every handle that a caller passes to a shader names an entry of an attached table, of the declared kind | The checks of `set_descriptor_handle` and of the record of a buffer (RHI-83, RHI-88) |
| No fence is destroyed while a submission uses it | RHI-93 |
| The host maps the buffer of a `Readback` only after the submission that writes it has finished, or after the device was removed (RKB-138) | RHI-97 |
| Every call stays within valid use of the graphics API, as far as the crate can check | RHI-20 |
| The debug callback object lives for every call that slang-rhi makes to it | RHI-6 |
| No object is used from two threads at once | RHI-13 and RHI-14 |
| No thread enters slang-rhi again from inside a call of slang-rhi | RHI-18 |
| No C++ exception unwinds through the crate, and no panic unwinds into slang-rhi | RHI-15, and the non-unwinding callback of RHI-6 |
| Every component that a shader program takes comes from the device's session or from the session of a `CompileSession` of the device | RHI-7 and RHI-30 |
| Every `getObject` reads an existing entry of a range of sub-objects that has a layout | The checks of `object` (RHI-22) |
| The Slang session of a program of a `CompileSession` lives while any native object made from it does | The session that `ShaderProgram` holds, and the native reference of the root layout of slang-rhi (Section 3) |

## 10. Tests

### 10.1. Layout and Tiers

The crate has unit tests in its modules and one integration-test binary, `tests/rhi/`, whose module `gpu` holds the tests that need an adapter (ARCH-22 of the architecture design). The recipe `test-rhi` runs them with the nextest profile `gpu`, which the CI job `vendored` runs on Linux on lavapipe and on Windows on a D3D12 device on WARP, and `check-miri-rhi` runs the unit tests under Miri (TOOL-52 and Section 7.4 of `docs/design/tooling.md`). The tests that call native code without an adapter sit in modules named `ffi`, which Miri leaves out:

- Five unit tests of the module `parameters` and the three tests of `tests/rhi/ffi.rs` (Section 11.13.6) call Slang alone.
- The `ffi` unit tests of the modules `acceleration`, `micromap`, and `sphere_data` open a CPU device, so they need the feature `cpu`.

### 10.2. The Fake for Miri

RHI-16. The unit tests MUST test these parts under Miri:

- The owning interface pointer.
- The helper that runs the closures of RHI-9, RHI-27, and RHI-40, with a value, an error, and a panic of `f`, and that each of the three ends its pass.
- That no pipeline is bound after an error or a panic of the closure of a bind.
- The record of RHI-58.
- The per-thread guard and the collector.
- The bounds and usage checks of RHI-8, RHI-11, RHI-20, RHI-22, RHI-23 to RHI-28, RHI-49, RHI-52 to RHI-54, and RHI-60 to RHI-69.
- The creation and the wait of RHI-90 and RHI-94, and the checks and the release of a fence of RHI-92 and RHI-93.
- The checks of RHI-95 to RHI-97, and the balance of the debug groups of RHI-98.
- The return of an empty dispatch of compute and of rays after its checks and without a native call.
- The choice of the target, profile, and macro of RHI-30.
- The building of `Binding`, the release after `submit`, and the mapping of result codes.

They MUST run against a fake of the fourteen interfaces `IAccelerationStructure`, `IBuffer`, `IComputePassEncoder`, `IDevice`, `IFence`, `IMicromap`, `IQueryPool`, `IRayTracingPassEncoder`, `IRenderPassEncoder`, `IRenderPipeline`, `IShaderObject`, `ICommandBuffer`, `ICommandEncoder`, and `ICommandQueue`, built on the generated vtable structs, with its vtable functions defined `extern "system"`. The unit tests that record a build of an acceleration structure or a micromap use the same fake but do not run under Miri.

TEST-7 of the coding standard asks for a fake of the interfaces, and the fake of `slang-compiler` is the model (SLC-25 of the `slang-compiler` design). The fake covers the interfaces whose counting and borrowing the unsafe code relies on. Its queue records the command buffers of each submission and holds a reference to each until it is freed, as slang-rhi does. Its shader object answers `getObject` from a list of objects keyed by binding range and array index, holds a reference to each, and writes null with `SLANG_OK` for a missing entry, as slang-rhi does. Its render pass records the binds, the render states, and the draws, shares its log with its root objects, and creates a new root object on each `bindPipeline`, as slang-rhi does (Section 3), so a unit test checks that a texture bound on a root object stays in the record of the pass after a rebind and that a draw then refuses it as a target. Its render pipeline exists because a bind holds an owned pipeline.

The command encoder of the fake records only uploads, conversions of matrices, global barriers, states of buffers, copies of buffers, timestamps, debug groups and markers, builds of micromaps, builds of acceleration structures of triangles, and its own finish. It aborts the process on any other call. With it, a unit test shows that a refused upload reaches no native call, and that the offset and the bytes of an accepted one reach slang-rhi unchanged. Another shows that a conversion passes both buffers and every pair of matrices, and a third shows that a global barrier reaches the encoder.

The unit tests of the builds call the private functions `record_build` and `record_micromap_build`. `CommandEncoder::build_acceleration_structure` and `CommandEncoder::build_micromap` pass these functions the information of the device and the query of the sizes. A test passes its own instead, because the fake of `IDevice` does not answer the query of the sizes. The native call of each build goes through a C++ wrapper (Section 6.5 of the sys design), which Miri cannot run, so these tests sit in `ffi` modules (Section 10.1).

The fake of `IDevice` creates fake fences, buffers, and query pools, waits for fences, and maps and unmaps buffers. It aborts the process on any other call, so only the `gpu` tests run the part of `micromap_sizes` and `create_micromap` that follows their check of the feature. A fake of `IRHI`, or of the other creating calls of `IDevice`, would test only that the crate passes descriptors, which the `gpu` tests do on a real device. The bounds checks are pure functions over the numbers that the reflection calls return, so they run under Miri without the reflection of Slang (UNS-2).

The `Clone` of the handle types of Section 6.4 is tested at `Owned`, which each derived `Clone` calls. A unit test clones an `Owned` of the fakes of `IBuffer`, `ICommandQueue`, `IRenderPipeline`, and `IAccelerationStructure`, and checks that the clone adds a reference, that dropping the original releases one, and that the object is freed only when the clone drops. The handle types themselves hold a `Device` of the crate, which the fake of `IDevice` cannot stand in for, so two `gpu` tests of Section 10.3 cover their clones on a real device.

The unit tests of the record of RHI-58 use lists of parameters written by hand and run under Miri. The five `ffi` tests of the module `parameters` build the list from a program that Slang links. They check that the used parameters on Vulkan and D3D12 are those that the SPIR-V or the DXIL reads or writes, and that the CPU requires every declared resource, each element of an array, including one whose length another module gives, and an array without a length as a whole. The test of DXIL prints a line and returns when Slang finds no DXIL compiler.

### 10.3. GPU Tests

The `gpu` tests run on an adapter of the device type of the platform, which is Vulkan on Linux and D3D12 on Windows. In CI, that is lavapipe on Linux and WARP on Windows, and locally the NVIDIA RTX 4070 and lavapipe of the development container, and `test-rhi` runs the tests on each. Each test fails when it finds no adapter (ARCH-23). The only skips are those of a test of ray tracing on a device without the feature that it needs, under ARCH-38 (RHI-41) or ARCH-82 (Section 11.13.6), of a test of cooperative vectors on a device without them, under ARCH-40 (RHI-57), of a test of bindless resources on a device without them, under ARCH-62 (RHI-89), and of two tests of bindless resources on an old WARP, under ARCH-83 (Section 11.11.8). Section 11.10.9 describes the tests of M20, Section 11.11.8 those of M21, and Sections 11.12.1 and 11.12.7 those of M22. Without those and the tests of the CUDA and CPU devices, the module holds 134 tests on Linux and 133 on Windows, 23 in `gpu.rs`, 27 in `gpu/render.rs`, 7 in `gpu/objects.rs`, 7 in `gpu/compile_session.rs`, 5 in `gpu/upload.rs`, 14 in `gpu/ray_tracing.rs`, 6 in `gpu/ray_tracing/pipeline.rs`, 5 in `gpu/ray_tracing/portable.rs`, 12 in `gpu/ray_tracing/stale.rs`, 4 in `gpu/ray_tracing/spheres.rs`, 11 in `gpu/ray_tracing/micromap.rs`, 9 in `gpu/cooperative_vector.rs`, 1 in `gpu/places.rs`, 1 in `gpu/required.rs`, and in `gpu/address.rs` 2 on Linux and 1 on Windows. The 32 tests of ray tracing, its pipelines, and stale recordings cover the cases of Section 11.5.2. Of the 5 tests of the portable program, 4 cover the cases of Section 11.6.6. The fifth and the 15 tests of spheres and micromaps cover those of Section 11.13.6. The tests of `gpu/upload.rs` cover the cases of Section 11.7, and those of `gpu/cooperative_vector.rs` and `gpu/address.rs`, with one of `gpu/compile_session.rs`, cover the cases of Section 11.8.5. The tests of `gpu/places.rs` and `gpu/required.rs` are described at the end of this section. The other 63 cover:

- `adapters` for the device type of the platform returns at least one adapter, and a device opens on each. An adapter of another device type than the description is refused.
- A device of the type `Default` opens on the graphics API of the platform.
- The compute path of Section 6.2 doubles a buffer with optimized code and no message of the debug callback.
- Uniform parameters at distinct offsets, buffers in distinct ranges, and a uniform parameter of an entry point, set through `entry_point(0)`, land where `offset_of` finds them. A name of an entry point is not found at the root.
- A shader program from a program of another session, offsets past the uniform data, past the binding ranges, or of another object, and initial data of the wrong length fail with `InvalidArgument`.
- A kernel that does not generate code for the device fails with `Compile` and holds the diagnostics, also on a device without a debug callback, which keeps working afterwards.
- A program without a compute entry point, and a program with a specialization parameter left, are refused before slang-rhi compiles them.
- Devices on two threads run the compute path at once, and the pipelines live until both threads have finished, which avoids WKB-1 on WARP (Section 7).
- A pipeline of another device is refused, and the pass then has no pipeline bound.
- A panic in a compute pass ends the pass, and the encoder still finishes.
- The objects of a device keep it alive after every `Device` handle is dropped.
- Clones of a `CompileSession`, created with a slice of `PathBuf` as its search paths, a `ShaderProgram`, a `ComputePipeline`, a `Buffer`, and a `CommandQueue` run a dispatch after their originals are dropped, and read back the expected values with no message of the debug callback.
- A submitted dispatch runs exactly once.
- Buffer descriptions of size 0, without a usage, or with an unknown usage are refused, each use of a buffer needs its usage flag, `UNORDERED_ACCESS` in `Upload` memory is refused, and a buffer in `Upload` memory with `SHADER_RESOURCE` and `COPY_SOURCE` and initial data reads back correctly.
- A typed buffer parameter is refused, and the buffer stays unchanged.
- A dispatch past the limit of the device is refused, and a dispatch with a count of 0 along any axis runs nothing while the next dispatch of the pass runs.
- A kernel whose thread group exceeds the device is refused by `create_compute_pipeline`, and the device keeps working.
- The limits of `DeviceInfo` are at least the minimums that both Vulkan and D3D12 guarantee, and the size of a buffer is above 0 (RHI-29).
- The fields of a `ConstantBuffer`, a `cbuffer`, and a `ParameterBlock` are set through `object`, and `set_data` and `set_buffer` on the parameter, `object` past its array, and `object` on a buffer or a uniform field are refused. Only the kernel of the `ParameterBlock` has a global uniform, which avoids RKB-2 on D3D12.
- Nested parameter blocks and constant buffers are reached one object at a time, without a uniform field beside the nested `ConstantBuffer`, once with the debug device off and once with it on. A third test has a uniform field beside it, which has the shape of RKB-2 one level down, and it passed on WARP (Section 10.4).
- A structure of several resources is refused by `object` and by `set_buffer`.
- A `CompileSession` gives the same layouts and code as the device session for the test shaders of `slango` and a kernel with a matrix in a `ConstantBuffer` and a `ParameterBlock` and a branch on the macro of the backend, and a session without the device's settings gives a different result (RHI-30).
- A shader program of a `CompileSession` loads a module by name from a search path, sees the macro of the backend, and runs when the linked program and the `CompileSession` are dropped before the pipeline is created and the shader program before the dispatch.
- Each `create_shader_program` refuses a program of another session, and a search path with a NUL byte fails with the error of `slang-compiler`.

The tests of `gpu/render.rs` cover the rendering phase of Section 11.2:

- The conventions of Section 3: an asymmetric triangle lands with clip space y up and the top row first, with the debug device off and on, counter-clockwise triangles face the front and `Back` culls the others, and the depth test `Less` keeps the nearest fragment.
- A draw with indices takes the vertices that its indices name, and an index past the end of the vertex buffer reaches the device, which keeps working (Section 3).
- A texture sampled with point filters at `SV_Position` gives each texel its quarter of the target.
- A pass with only a depth target clears it and refuses every draw.
- A stream that steps per instance moves each instance, and `Alpha` blends the colour over the target.
- A stream of stride 0 over a buffer of one `float4` gives each of 6 vertices and 3 instances that one attribute, with the debug device on and no message of the debug callback.
- A stream at a location that the shader does not declare, and an input that the shader declares and does not read, which takes a stream, leave the other inputs matched.
- A stream with fewer or more components than its input reads 0 for a missing second or third component and 1 for a missing fourth, and drops the extra ones.
- A triangle outside the depth range is clamped on Vulkan and clipped on D3D12 (RKB-9).
- A texture of each of the four colour formats with initial data reads back without the padding of its rows, at the sizes 3 by 2, 1 by 1, and 67 by 5, and a colour texture created from zeroed data reads back as zeros.
- Each refusal of RHI-23 to RHI-28 is asserted with its kind and operation, among them every refused vertex stream and every refused texture or sampler parameter, a texture that a pass both samples and draws into, and 13 refused draws after which the pass still ends.
- A panic in a render pass ends the pass, and the encoder still finishes.
- Clones of a `RenderPipeline`, a sampled `Texture`, a `Sampler`, the target `Texture`, and a vertex `Buffer` draw the four quarters after their originals are dropped.

Each test that draws asserts that no error message reached the debug callback, and a failed creation of a pipeline prints the error with its diagnostics.

The module `gpu/places.rs` holds two checks of the place of a resource (RHI-11). One test on each of the CPU and CUDA devices runs both, and the test of the platform's device runs the first:

- A kernel finds each of three buffers of an array at the element at which the program bound it.
- An offset of another program, whose uniform offset lies past the uniform data of the object or over a pointer, binds a buffer only at the place of the object's own resource, and the pointer keeps its value. `set_data` and `set_buffer_address` refuse the offset past the uniform data. The kernel also finds the four buffers of an array of two arrays of two structures, in the order of RHI-10.

A unit test checks that each of the five calls passes the place of the layout and refuses a binding without one, and another checks the strides of nested arrays.

The module `gpu/required.rs` holds the checks of RHI-58. The test of the platform's device and one test on each of the CPU and CUDA devices run those that the device type can serve:

- A bind fails and names the parameter when one buffer is missing, at each place that a buffer can have: a global parameter, an element of an array, a field of a structure, a constant buffer, a parameter block and an object nested in it, and a parameter of the entry point. The dispatch that follows is refused as well. On Vulkan and D3D12, one element of the array is enough.
- A second bind of a pipeline does not keep the parameters of the first.
- An unused buffer is required on the CPU and CUDA only.
- A kernel with a typed buffer never binds. CUDA leaves this check out, because Slang refuses typed buffers there.
- A pointer, also one in a nested structure, is required on the CPU and CUDA.
- A texture and a sampler are required, on every device type but the CPU, which has neither.
- A buffer that a structure inherits is required.

A test of `gpu/ray_tracing/portable.rs` checks the same for a ray tracing pipeline (Section 11.6.6).

The tests compile their kernels with the global session of `slang-compiler`, so they also show that the loader of `slang-glslang-sys` serves a device of slang-rhi.

### 10.4. What the Tests Do Not Cover

In `test-rhi` and in CI, the tests run under the debug device of slang-rhi only, without the validation layer of Vulkan or the debug layer of D3D12, which the crate does not turn on (RHQ-6).

The recipe `test-rhi-validation` runs the `gpu` tests on Vulkan under the Khronos validation layer with synchronization validation, and Section 3.1 of `docs/design/tooling.md` states its limits. On lavapipe, the layer gave no message in 4 runs of 183 tests. The 183 include tests that skip themselves there, such as those of cooperative vectors, but none of the tests of M23.

On 2026-11-18 and 2026-11-19, a review ran the 25 tests of `gpu/render.rs` by hand under the Khronos validation layer, which the Vulkan loader inserted, on lavapipe and on the NVIDIA RTX 4070. Before its fixes, the layer reported `VUID-vkCmdDraw-format-10390` for a stride that is not a multiple of 4, `VUID-VkGraphicsPipelineCreateInfo-Input-07904` and `VUID-VkGraphicsPipelineCreateInfo-Input-08733` for vertex inputs without a matching stream, `VUID-vkCmdDraw-viewType-07752` and `VUID-RuntimeSpirv-samples-08726` for texture parameters of other shapes, `VUID-vkCmdDraw-format-07753` for a texture parameter of integer elements, and `VUID-vkCmdDraw-None-06479` for a comparison sampler. The checks of RHI-25 and RHI-26 now refuse each of these. After the fixes, the 25 tests gave no error, and the one message was the performance warning `WARNING-Shader-OutputNotConsumed` for the stream at a location that the shader does not declare.

The layer finds the hazard of RKB-139 only with the setting that its row in Section 3.1 names. With it, the layer reports the hazard for render tests that load a target of an earlier pass.

These are not verified:

- Valid use under the Khronos validation layer in the `gpu` tests that skip themselves on lavapipe, and on a hardware adapter in those that no run by hand covered. Valid use on D3D12 under its debug layer.
- A Vulkan device without the feature `depthClamp`, on which every render pipeline of slang-rhi breaks valid use (RKB-9, RHQ-12).
- A write from a shader on CUDA into a texture of slang-rhi, beyond the one case of the probe in Section 11.10.1. Arrays, 3D textures, and other elements were not tried. The crate refuses to create a read-write texture there (RHI-66, RKB-114).
- On CUDA, a sample of a texture of integers away from the texel centres beyond the formats, the shape, and the GPU that the row of RKB-119 names, a `Gather` (RKB-129), and signed formats of integers of 8 and 16 bits, which the crate does not have.
- A draw into a target of a BGRA or sRGB format, linear filters, and the contents of a texture without initial data, which are undefined on Vulkan and which the crate documentation states.
- A hardware D3D12 adapter, ARM64 Windows, and a program on Windows without `dxcompiler.dll` (Section 7.3 of the sys design).
- A CUDA device on x86_64 Windows. A reading of the source says that it loads `nvcuda.dll` and finds NVRTC, and no Windows machine with an NVIDIA adapter has run the tests (Section 3.2).
- A device whose Vulkan driver lacks `nullDescriptor`, which matters only for the unset elements of an array (RHQ-7).
- RHI-58 on a D3D12 device.
- What slang-rhi and a driver do with a buffer larger than the device allows (RHQ-8).
- Arrays of `ParameterBlock` parameters.
- On D3D12, an array of `ConstantBuffer` parameters whose elements hold different textures or handles (RKB-5), and a `ConstantBuffer` inside an array of structures (RKB-5, RKB-21).
- Arrays of arrays of a resource on Vulkan, which meet KB-16 of the `slang-compiler` design.
- Two consecutive uploads of one encoder into overlapping ranges, which no test records (RKB-20).
- A device with cooperative vectors but without their training.
- Conversions of `FloatE4M3`, `FloatE5M2`, and integer matrices on a device. The unit tests cover only the checks of these types.
- The order of a conversion with the dispatches around it, which no test checks (RKB-18).
- On Vulkan, the order of the commands of a submission after the fences that it waits for, on any driver but the two of RKB-130 (RHA-51). The `gpu` test in which one submission waits for another cannot detect the defect, because the buffer barriers of slang-rhi order its two dispatches without the fence.
- On D3D12, a wait for a fence after a wait for a lower value that timed out, and a finite timeout above about 49.7 days (RKB-132).
- On Vulkan, that the host sees the bytes of a read-back without a barrier to the host stage (RKB-134). Every read of a `Readback` relies on it, and a test that passes does not prove it.
- That a debug group reaches a tool that captures a frame. A check by hand on Vulkan uses a layer that prints the calls, such as `VK_LAYER_LUNARG_api_dump` of the Vulkan SDK: `vkCmdBeginDebugUtilsLabelEXT` has to appear with `with_debug_labels` and not without it.
- That `Device::new` passes the chain of `with_debug_labels` to slang-rhi. A unit test covers only the building of the chain.
- The refusal of a timestamp and of a read-back on a device without the feature `TimestampQuery`, because every device that the crate opens reports it. A unit test covers only the function that checks a feature.
- On D3D12, a query on a removed device (RKB-138).
- On D3D12, that `CommandEncoder::global_barrier` after an update of an acceleration structure in place orders a later read, which is a reading (RKB-24). On Vulkan, the validation layer on lavapipe confirms it for the updates of `slango`: it gave no message in 10 runs with the barrier, and messages in 3 of 3 runs without it.
- On D3D12, an update of a copy, or into another structure, with several triangles or instances. WARP loses geometry there (WKB-2), so the tests of `gpu/ray_tracing/stale.rs` do not cover these cases on Windows, and no hardware D3D12 adapter has run them.
- In CI on D3D12, reads through handles in closest-hit and miss shaders, because the tests skip on the WARP of the Windows runner (ARCH-83). WKB-4 names the versions of WARP that read the right values.
- The rules of OptiX on the handles of bottom-level structures (RHI-47) and on a top-level structure after an update of a child (RHI-36), against the OptiX programming guide, which could not be opened. The rule on an update of a child rests on excerpts of the guide. The rules on the handles rest on `optix_host.h` of `external/optix-dev`, which lists the handle as an output of each build, on an answer of an NVIDIA employee in the developer forum, and on excerpts of the guide.
- The release of a pipeline on one thread while another thread dispatches, which the test of devices on two threads avoids on every adapter (WKB-1). The test also creates one pipeline on each thread, so it covers the concurrent creation of pipelines only once for each thread.
- A rebind for which slang-rhi returns no root object on a real device, which was read in the source and not run.
- A native submission that fails after some of its work has run. By a reading of the source, D3D12 signals its fence after it has executed the command lists (`src/d3d12/d3d12-command.cpp:2183-2195`), and CUDA executes the command buffers one after another (`src/cuda/cuda-command.cpp:1271-1314`), and either can then return an error. The crate leaves the states of its acceleration structures unchanged after every failed submission, so they can then differ from what the device holds.
- Spheres and linear swept spheres on Vulkan hardware, bound or reached through a table, where this project has not run them. No Vulkan adapter of the development container or of CI has the extension.
- The ray flag `RAY_FLAG_FORCE_OMM_2_STATE`, for which the recorded Slang emits invalid SPIR-V (KB-61 of `docs/design/slang-compiler.md`). The tests force two states through the instance flag only.
- Any subdivision level of a micromap on a device. The NVIDIA adapter of the development container reports a largest level of 12 (Section 11.13.1), so no adapter there can show how a device with a lower limit behaves.
- What a driver does when contents break the promise of an unsafe function of Section 11.13, or when a ray reaches a geometry through the undetected hit group of RHI-108.
- A message of the debug callback from a thread of the driver.
- That the SPIR-V that the device runs is optimized, beyond the absence of a message about `spirv-opt`.

In CI run 44388142812 of 2026-11-18, `test-rhi` ran all 143 tests of both crates on WARP and passed them, at the code of the compute phase of Section 11.1 before the limits of the thread group. So on D3D12 a device of the type `Default` opens, `create_slang_session` chooses a target and profile that the device runs, RHA-8 holds with DXIL, and the objects of RHI-22 and the limits of RHI-29 behave as on Vulkan, including the nested test with a uniform field.

In CI run 44407500494 of the same day, `test-rhi` ran all 148 tests of both crates on WARP and passed them, with the limits of the thread group. Among them, the `gpu` test of those limits reads both limits from the D3D12 device, links a kernel over each of them, and creates its shader program, which succeeds. `create_compute_pipeline` then refuses each kernel with the kind `InvalidArgument` and the message that names the limit, so the check of RHI-7 runs on D3D12.

The test generates no code before that call, so the DXIL compiler does not see the oversized kernel first, as it does in a load of `slango` (Section 7.6 of `docs/design/slango.md`). The run does not print the values of the two limits.

CI run 44423418363, for the first commit of the rendering phase, failed on WARP in the test of an input that the shader declares and does not read, which led to the rule of RHI-26 (Section 3). In CI run 44431645707, for the code of the rendering phase with the fixes of its review, `test-rhi` ran all 225 tests of both crates on WARP and passed them. So on D3D12, the conventions of Section 3, the counts of components, a stream at a location that the shader does not declare, an input that the shader declares and does not read, the read-back with the row pitch of D3D12, and the clipping of a triangle outside the depth range behave as Sections 3 and 11.2 state.

In CI run 44474920321 of 2026-11-19, for the rendering step of `slango`, `test-rhi` ran all 226 tests of both crates on WARP and passed them, among them the stream of stride 0 of RHI-26.

On D3D12 on WARP, a ray tracing pipeline with the hit groups of triangles and of boxes, its shader table with several ray generation, miss, and callable records, the masks and offsets of the instances, a trace at the depth 2, and the refusals of RHI-38 to RHI-40 behave as on Vulkan.

In CI run 51537059915, all twelve tests of `gpu/ray_tracing/stale.rs` ran on WARP. Eleven passed, so the checks of stale recordings and structures (RHI-35 to RHI-37) and an update that names other bottom-level structures behave there as on Vulkan. The test of updates in place of compacted structures failed because of WKB-2, with the 128 triangles that it uses on the other platforms (Section 11.5.2).

## 11. Additions for M10, M14 to M17, and M20 to M23

Sections 11.1 to 11.4 hold the additions of M10, Section 11.5 those of M14, Section 11.6 those of M15, Section 11.7 the one of M16, Section 11.8 those of M17, Section 11.10 those of M20, Section 11.11 those of M21, Section 11.12 those of M22, and Section 11.13 those of M23.

M10 adds to the crate what the backend `rhi` of `slango` needs (Sections 7.6 to 9.7 of `docs/design/slango.md`), in the two phases of the owner's decision 3 of Section 4.6 of that design. Every addition keeps the rule of RHI-20: the crate checks every condition of valid use that a safe call could break and that it can check, before the native call, because slang-rhi checks nothing without its debug device.

### 11.1. The Compute Phase

RHI-30. `Device::create_slang_session(&self, desc: &CompileSessionDesc) -> Result<CompileSession>` MUST create a `slang_compiler::Session` from the global session of the device, with exactly the settings with which slang-rhi creates the device session: the one target of the device's compile target and profile, `forceGLSLScalarBufferLayout` on that target of either format, the row-major matrix layout, the macro of the backend, one `Capability` option for each capability of the device, and every other setting of `src/slang-context.h`, which the crate reproduces, and with the search paths of the descriptor. `CompileSession` MUST hold its `Device` and its session, MUST offer `session(&self) -> &slang_compiler::Session`, and MUST offer `create_shader_program(&self, program: &slang_compiler::LinkedProgram) -> Result<ShaderProgram>`, which MUST check that the program belongs to its session, by comparing the raw pointer of the session of the program with that of its own, and MUST then do what `Device::create_shader_program` does under RHI-7.

`CompileSessionDesc::new()` has no search paths, and `with_search_paths` takes any sequence of paths, such as a slice of `PathBuf`, as API-13 and OWN-7 of the coding standard ask. The descriptor also holds the option of RHI-56. One method takes every setting, so a later setting needs no second method.

The backend `rhi` of `slango` creates a session of its own for each load (owner decision 6 of Section 4.6 of `docs/design/slango.md`), because one device session for all loads fails a reload of a changed file and reuses stale imported modules (Section 3.11 of that design). slang-rhi takes the session from the program and generates code for target 0 of that session (`src/shader.cpp:58`), so a program of a session with the device's target and settings gets the code that the device session would give. Only the check of RHI-7 against the device session refuses it.

The `CompileSession` holds its session alive, so the comparison of raw pointers cannot match a later session at the same address. A program of any other session still fails with the kind `InvalidArgument`.

A `CompileSession` keeps its session, and the modules that it loads, until the `CompileSession`, every program of it, and every shader program created from them are dropped, so a program that creates a session for each load releases each load's Slang objects when it drops them. A `ShaderProgram` of a `CompileSession` holds the session and releases its native program first. A pipeline, shader object, or deferred compilation made from it keeps the session through the native reference of slang-rhi (Section 3), so dropping a `CompileSession` and its shader programs early is sound, and `ComputePipeline` holds no session of its own.

The reproduction follows the settings of Section 3. It reads the capabilities through `IDevice::getCapabilities` in the order of slang-rhi, takes each name from `IRHI::getCapabilityName` under the lock of RHI-14, skips a null name, which slang-rhi never returns for a capability of a device, and sets each identifier from `IGlobalSession::findCapability` as a `Capability` option.

On D3D12, it chooses DXIL with the profile `sm_X_Y` of the highest feature `SM_6_0` to `SM_6_10` that `IDevice::hasFeature` reports, rather than the raw shader model of the device. A D3D12 device below shader model 6.0 compiles to DXBC, for which `slang-compiler` has no target format, so `create_slang_session` fails there with the kind `Unsupported`, as it does for every device type other than Vulkan, D3D12, and the CUDA and CPU device types of Section 11.6.

Settings that slang-rhi repeats from its source, rather than reporting them, need the reproduction changed when a newer slang-rhi changes them, which the test of RHA-8 shows.

The `gpu` test of RHA-8 compared the layouts and the code of every entry point of the test shaders of `slango` and of a kernel with a `float3x4` in a `ConstantBuffer` and in a `ParameterBlock` and a branch on the macro of the backend, byte for byte, and found them equal on Vulkan on the NVIDIA RTX 4070 and on lavapipe, and with DXIL on WARP in CI run 44388142812. This confirmed the former assumption RHA-8 on both backends. Without the capability options, with a column-major matrix layout, without the scalar layout, or with another macro, the code differs. A review compared 13 further shaders on both adapters with the same result.

RHI-22. `ShaderObject::object(&mut self, offset: ShaderOffset) -> Result<ShaderObject<'_>>` MUST return the object of a `ConstantBuffer`, `cbuffer`, or `ParameterBlock` parameter through `IShaderObject::getObject`. Before the call, it MUST check that the parameter of the offset has exactly one binding range, that this range is a range of sub-objects of the object and that the array index is below the binding count of that range, and MUST fail with the kind `InvalidArgument` otherwise. The uniform offset that it passes to slang-rhi comes from the layout of the object (RHI-11). A null object from `getObject` MUST give an error of the kind `Failed` instead of a value, because `getObject` itself checks neither the kind of the range nor the array index and returns a null entry for some ranges (`src/shader-object.cpp:121-130`). The returned value MUST own its reference and borrow its parent mutably, as the value of `entry_point` does.

`offset_of`, `set_data`, `set_buffer`, and the setters of Section 11.2 on the returned object find and set the fields of the element type of the parameter under RHI-10 and RHI-11, so a constant buffer and a parameter block, nested to any depth, are reached one object at a time. The crate-private kind of a binding range gains a kind for a range of sub-objects, beside the kinds of buffers, and `set_buffer` keeps refusing that kind. The kind covers the binding types `CONSTANT_BUFFER`, which a `cbuffer` also has, and `PARAMETER_BLOCK` only.

A range of `ExistentialValue` is refused, because slang-rhi creates no object for it, and so is a range of `PushConstant`, because its binding type is neither of the two that the kind covers. The crate therefore cannot set push-constant values, although slang-rhi dispatches a kernel that declares a push-constant buffer. The parameter itself has no uniform data, and its fields are set through its object. Like `set_buffer`, `object` refuses an offset whose parameter has several binding ranges (Section 6.7).

slang-rhi creates the object of each such parameter, at the root and below it, when the pipeline is bound, so `getObject` returns it without a prior `setObject` (Section 3). The `gpu` tests of `object` at the root and two levels down show this on Vulkan. On D3D12, a binding range that is a root parameter by `D3D12DeviceExtendedDesc::rootParameterShaderAttributeName` gets no sub-object index (`src/d3d12/d3d12-shader-object-layout.cpp:96-140`), and the crate never sets that name, whose default is null (`src/d3d12/d3d12-device.h:41`).

So the null object that RHI-22 turns into the kind `Failed` arises only for a range without a layout, which the crate refuses before the call. Under the debug device of slang-rhi, which `DeviceDesc::with_validation` turns on, a missing object would be wrapped in a live object of the debug device, so `object` cannot report it there. That is the one limit of `object` under the debug device, and it has no effect while the crate refuses, before the call, every range for which slang-rhi leaves the object missing. The documentation of `object` states this limit.

RHI-29. `DeviceInfo` MUST offer the limits of the device that the checks of the crate use, which are the maximum thread group counts of a dispatch, the maximum size of a thread group along each axis, the maximum number of threads of a thread group, the maximum size of a buffer, the maximum width and height of a two-dimensional texture, the maximum number of vertex streams, and the maximum number of vertex input elements, read once by `Device::new` from `DeviceInfo::limits` of slang-rhi (`maxComputeDispatchThreadGroups`, `maxComputeThreadGroupSize`, `maxComputeThreadsPerGroup`, `maxBufferSize`, `maxTextureDimension2D`, `maxVertexStreams`, and `maxVertexInputElements` of `include/slang-rhi.h`). Each accessor MUST return an `Option`, which is `None` for a limit that the device does not report (RHI-45).

`slango` runs the checks of a dispatch, a buffer, and a draw before it calls the crate, with the same limits, so that a mistake gets the text and the kind of `slango` on both of its backends (SLO-39 and SLO-40 of `docs/design/slango.md`). The crate itself checks the thread group of a compute pipeline against its two limits (RHI-7). The seven accessors take their names from the fields of slang-rhi:

| Accessor | Type |
| --- | --- |
| `max_compute_dispatch_thread_groups`, `max_compute_thread_group_size` | `Option<[u32; 3]>` |
| `max_compute_threads_per_group`, `max_texture_dimension_2d`, `max_vertex_streams`, `max_vertex_input_elements` | `Option<u32>` |
| `max_buffer_size` | `Option<u64>` |

The six limits other than the size of a buffer come from the driver on Vulkan and are constants of the API on D3D12, which are 1024 threads for each group and 1024, 1024, and 64 along the three axes for a thread group. On Vulkan and D3D12, `maxBufferSize` is the 2 GiB that slang-rhi assumes, not a value of the device (Section 3). On CUDA, it is the total memory of the GPU that the driver reports, and on the CPU slang-rhi reports 0, so the accessor returns `None` (Section 3.2, RKB-17). The documentation of `max_buffer_size` states the value of each device type. The crate does not check the size of a buffer against it (RHQ-8).

On D3D12, the creation of a program or a pipeline with a `ConstantBuffer` and a global `uniform` fails, or a kernel gives wrong results without an error (RKB-2). On Vulkan, an array of `ConstantBuffer` parameters is bound as if it had one element (RKB-5). On the CPU and CUDA, a `ConstantBuffer` inside an array of structures ends the process at the dispatch (RKB-21).

The crate does not guard against these defects (Section 3.1). Its crate documentation states them among the limits of the crate, together with KB-16 of the `slang-compiler` design (RHI-10) and the push-constant buffers whose values the crate cannot set (RHI-22).

### 11.2. The Rendering Phase

The rendering phase covers textures, samplers, render pipelines with a vertex and a fragment entry point, render passes with one colour target and an optional depth target, and the reading of a texture. Section 11.10 extends its textures and samplers to other shapes, mip levels, formats, and settings. Every call that the rendering phase makes takes its descriptors by pointer or reference, and none is a placeholder slot of `slang-rhi-sys` (RSYS-10 of the sys design), so the rendering phase needs no change of the generator (Section 6.2 of the sys design).

The crate writes every field of the raw structs `TextureDesc`, `TextureViewDesc`, `SamplerDesc`, `RenderPassColorAttachment`, `InputElementDesc`, `VertexStreamDesc`, `SubresourceData`, and `SubresourceLayout` without `..T::default()`, using the C++ default for each field that it does not choose. The first four have no `Default`. Unit tests compare the values that it writes into them with the defaults in the documentation of the generated fields.

RHI-23. `Device::create_texture(&self, desc: &TextureDesc, initial: Option<&[u8]>) -> Result<Texture>` MUST create a texture with one sample in `DeviceLocal` memory, after the checks of RHI-60 for the descriptor and of RHI-61 for `initial`, each of which fails with the kind `InvalidArgument` before the native call. On a Vulkan device, it MUST also fail with the kind `InvalidArgument` when `getFormatSupport` does not report `DepthStencil` for `D32Float` as the format of a depth target. `Unsupported` would describe the failure better, because only the device lacks the use, but the documentation of `1.0.0` states `InvalidArgument`, so the promise of ARCH-41 of the architecture design covers it. A `Texture` MUST hold its default view, from `ITexture::getDefaultView`, and offers `size`, `format`, and `usage`, and the getters of RHI-60.

The crate asks for the support of a depth target only on Vulkan, because D3D12 guarantees a `D32Float` depth target and `getFormatSupport` reports it wrongly there (RKB-7), so a query would refuse a valid texture. RHI-66 states the query for every other use, whose lack gives `Unsupported`.

`TextureDesc::new(size: [u32; 2], format: Format, usage: TextureUsage)` is the crate's own descriptor of a two-dimensional texture. `Format` is a `#[non_exhaustive]` enumeration of `Rgba8Unorm`, `Rgba8UnormSrgb`, `Bgra8Unorm`, `Bgra8UnormSrgb`, and `D32Float`, and `TextureUsage` is a set of flags of `bitflags` with `SHADER_RESOURCE`, `RENDER_TARGET`, `DEPTH_STENCIL`, `COPY_SOURCE`, and `COPY_DESTINATION`, with the values of the header. RHI-60 extends both. One `Format` serves colour and depth targets, as in slang-rhi, and its documentation says which formats each target takes.

`createTexture` reads as many bytes from the initial data as the descriptor implies, so a short slice is a read out of bounds in native code, which the length check prevents, as RHI-8 does for buffers. The initial data is one `SubresourceData` for each subresource (RHI-61). Its row pitch is the width of the mip level times the size of a pixel, and its slice pitch is the length of one slice, with rows from the top. slang-rhi copies each row with the smaller of the two row pitches (Section 3). Initial data reaches the texture through `createTexture`, and only an upload into an existing texture needs `uploadTextureData`.

On Vulkan, a texture created without initial data holds undefined contents until a render pass clears it or draws into it, and the documentation of `create_texture`, `ColourLoadOp::Load`, and `DepthLoadOp::Load` states this. A `D32Float` texture takes no initial data, so a pass with that texture as its only target clears it.

RHI-24. `Device::create_sampler(&self, desc: &SamplerDesc) -> Result<Sampler>` MUST create a sampler from the crate's own `SamplerDesc`, whose fields are the filter of minification and magnification, the mip filter, the address mode of each axis, and the settings of RHI-68. For a setting that a program leaves out, it MUST write the default of RHI-68, which without a comparison is the reduction `Average` and the comparison `Never`. It MUST always write a bias of 0 and a border colour of zero.

`SamplerDesc::new` and its builders `with_min_filter`, `with_mag_filter`, `with_mip_filter`, and `with_address_modes` follow `BufferDesc`. `TextureFilteringMode` has `Point` and `Linear`, and `TextureAddressingMode` has `ClampToEdge`, `Wrap`, and `MirrorRepeat`, the modes that `slango` uses, without `ClampToBorder` and `MirrorOnce`. These settings have no value to refuse, unlike those of RHI-68.

The filters of the crate's `SamplerDesc` default to `Point`, and its address modes to `ClampToEdge`, the defaults of wgpu, because the defaults of slang-rhi, `Linear` and `Wrap`, differ from them, and `slango` sets every field anyway (Section 8.3 of `docs/design/slango.md`).

RHI-25. `ShaderObject::set_texture(&mut self, offset: ShaderOffset, texture: &Texture) -> Result<()>` and `ShaderObject::set_sampler(&mut self, offset: ShaderOffset, sampler: &Sampler) -> Result<()>` MUST check, before the call, every condition of RHI-11 that does not concern buffers, that the binding range is a texture range or a sampler range, and that the texture or sampler belongs to the device of the object. RHI-63 states the checks of the shape, the elements, and the usage of a texture, and RHI-68 that of a comparison sampler. They MUST pass a `Binding` of the type `Texture` with the default view, or of the type `Sampler` with the sampler, while the borrowed value keeps its own reference through the call.

A combined texture and sampler, such as `Sampler2D`, stays refused, because `slango` rejects it (SLO-24 of `docs/design/slango.md`).

A draw that reads a texture through a parameter of another shape or numeric kind, or a sampler through a parameter of the other kind, breaks valid use of Vulkan. For a two-dimensional texture of floating-point numbers and a sampler without a comparison, the Khronos validation layer reported `VUID-vkCmdDraw-viewType-07752` for a three-dimensional, cube, array, or one-dimensional parameter, `VUID-RuntimeSpirv-samples-08726` for a multisample parameter, `VUID-vkCmdDraw-format-07753` for a parameter of integer elements, and `VUID-vkCmdDraw-None-06479` for a comparison sampler parameter. The crate reads the shape and the result type of the leaf type of the binding range through `spReflectionTypeLayout_getBindingRangeLeafTypeLayout`, and knows a comparison sampler by the type name `SamplerComparisonState`. The checks run in compute passes and render passes alike, and only a render pass keeps the textures of a bind for its draws (Section 11.10.4).

RHI-26. `Device::create_render_pipeline(&self, program: &ShaderProgram, desc: &RenderPipelineDesc) -> Result<RenderPipeline>` MUST check, before any native call, that the program belongs to the device and has exactly one vertex and one fragment entry point, that the colour format is a colour format and the depth format, when there is one, is `D32Float`, and that the vertex streams number at most the limit of vertex streams of RHI-29 and at most 16, the size of the arrays of `RenderState`, which the public constant `MAX_VERTEX_STREAMS` holds. Each stream MUST have a stride from 0 to 2048 that is a multiple of 4, a semantic name that is not empty and holds no NUL byte, and a location of its own, and the highest location plus one MUST be at most the limit of vertex input elements of RHI-29. For each varying input of the vertex entry point, it MUST check that a stream sits at its location, even when the shader does not read the input, that the input is a scalar or vector of 32-bit floating-point numbers, unsigned integers, or signed integers, which a vertex format feeds, that the format of the stream has the same numeric kind, and, when the input has a semantic, that the stream has the same semantic name, with ASCII case ignored, and the same semantic index. Each check MUST fail with the kind `InvalidArgument`. It MUST create the input layout and the render pipeline with a list of triangles, counter-clockwise front faces, one colour target, and the depth test `Less` with depth writes when the descriptor has a depth format, and MUST collect the messages of Slang during the creation, as RHI-7 does for a compute pipeline.

The crate's `RenderPipelineDesc` holds the colour format, a `Blend` of `Replace` or `Alpha`, an optional depth format, a cull mode of `None` or `Back`, and the vertex streams. Each vertex stream holds one attribute at offset 0, with its format, its stride, its step per vertex or per instance, its location, and its semantic name and index. `VertexStreamDesc::new(format, location, semantic, semantic_index)` gives the stride of the format and the step per vertex. It takes the semantic because every stream needs one. `with_stride` changes the stride, and `with_slot_class` takes an `InputSlotClass`, which is `PerVertex` or `PerInstance`.

`VertexFormat` has 12 formats, one to four components of `f32`, of `u32`, and of `i32`, under the names of slang-rhi, such as `Rgb32Float` and `R32Uint`. The C++ API has no enumeration of blends, so `Blend` takes the name, variants, and meaning of `slango::Blend` of the published `slango`, as API-3 asks of one concept across the crates.

A stride of 0 gives every vertex, or every instance, the one attribute at the start of the buffer. It is valid on both graphics APIs: the stride of a vertex binding of Vulkan has only the upper bound `maxVertexInputBindingStride`, slang-rhi sets static binding strides on Vulkan (`src/vulkan/vk-device.cpp:2493-2498`), and `StrideInBytes` 0 is valid on D3D12, where slang-rhi passes the stride through (`src/d3d12/d3d12-command.cpp:902`, `src/d3d12/d3d12-device.cpp:1717-1720`). The bound check of RHI-27 holds a buffer of one attribute for any count at stride 0, and nothing divides by the stride. The backend `rhi` of `slango` feeds a vertex attribute that the shader declares and does not use from such a stream (Section 7.7 of `docs/design/slango.md`).

Under the Khronos validation layer with synchronization validation, on lavapipe and on the NVIDIA RTX 4070, the stream of stride 0 gave no error, and its `gpu` test passed on WARP in CI run 44474920321.

`create_shader_program` reads the varying inputs of the vertex entry point from reflection and keeps them in the `ShaderProgram`, with the name, location, semantic, and type of each. The fields of a structure become inputs of their own, and system values and uniforms, which have no varying input, are skipped. The rule on these inputs is the same on both backends, for these reasons:

- On D3D12, DXIL keeps a declared input that the shader does not read, and Slang removes it from SPIR-V (Section 3). The crate cannot tell a used input from a declared one without a code generation pass before slang-rhi compiles the pipeline, so it requires a stream for every declared input.
- Before the rule, the Khronos validation layer reported `VUID-VkGraphicsPipelineCreateInfo-Input-07904` and `VUID-VkGraphicsPipelineCreateInfo-Input-08733` for a declared input without a stream and for a stream of integers that fed an input of floating-point numbers, and `VUID-vkCmdDraw-format-10390` for a stride that is not a multiple of 4, the size of the 32-bit numbers of every vertex format.
- The format of a stream may have fewer or more components than its input, as both graphics APIs allow. The shader reads 0 for a missing second or third component and 1 for a missing fourth one, and does not read the components past those of the input.
- A stream always has a semantic name, and an empty one is refused, because the D3D12 backend copies a null semantic name into its input layout and matches inputs by semantic (`src/d3d12/d3d12-device.cpp:1699-1709`).

The crate builds the input layout from the streams by these rules:

- The Vulkan backend gives each input element the location of its index (Section 3), so on Vulkan the crate lists one element for each location from 0 to the highest location of a stream. A location without a stream, which the shader does not declare, gets a filler element of the format `R32Float` that reads the first 4 bytes of each element of the first stream, within its bounds, with the semantic name `SLANG_RHI_UNUSED` and the location as its semantic index.
- The D3D12 backend matches each element by its semantic, so on D3D12 the input layout holds no filler element.
- A stream that steps per vertex has the instance data step rate 0, which D3D12 requires for per-vertex data, and a stream that steps per instance has the rate 1, because the field has no default and D3D12 needs 1 for one value per instance (`src/d3d12/d3d12-device.cpp:1714`).
- With no stream, the pointer to the input layout is null, which both backends accept.
- A pipeline without a depth format turns depth writes off and gives the depth format `Undefined`. `RenderPipeline` holds its input layout, and a failure of `createInputLayout` or `createRenderPipeline` has the kind `Compile`.

These checks replace the former assumption RHA-6, which expected a matched layout from fillers for unused locations on both backends, and which the test of an unused input on WARP refuted (Sections 3 and 11.2).

`Alpha` sets the colour blend to the source alpha and its inverse with the operation `Add`, and the alpha blend to one and the inverse source alpha, which is wgpu's `BlendState::ALPHA_BLENDING`. With the pipeline compilation mode `Serial`, slang-rhi generates the code of the program at this call (RHI-5), so a failure of that compile has the kind `Compile` with the collected messages, as for a compute pipeline.

RHI-27. `CommandEncoder::render_pass<R, E: From<Error>>(&mut self, desc: &RenderPassDesc<'_>, f: impl FnOnce(&mut RenderPassEncoder<'_>) -> std::result::Result<R, E>) -> std::result::Result<R, E>` MUST begin the pass, run `f`, and end the pass on every path, including a panic of `f`, as RHI-9 requires of a compute pass. Before the pass begins, it MUST check that every texture of the descriptor belongs to the encoder's device, that a colour target has a colour format and `RENDER_TARGET`, that a depth target has `D32Float`, `DEPTH_STENCIL`, and, beside a colour target, the size of the colour target, and that a clear depth is from 0 to 1. Before each draw, `RenderPassEncoder` MUST check that a pipeline is bound whose colour format and depth format equal those of the pass, that a buffer with `VERTEX_BUFFER` of the device is set for each vertex stream of the pipeline and holds the count of vertices or instances at its stride, that a buffer with `INDEX_BUFFER` of the device that holds the count of indices is set for a draw with indices, and that no texture or view that a successful bind of the pass left bound holds the mip level and layer of a target of the pass (RHI-65). Each check MUST fail with the kind `InvalidArgument`. The last check MUST cover the objects that `object` returns, because a constant buffer or a parameter block can hold a target as well. Section 11.10.4 states how the pass records the textures.

The crate's `RenderPassDesc` holds an optional colour target with a load of its contents or a clear to a colour, and an optional depth target with a load or a clear to a depth, and at least one of the two. `RenderPassDesc::colour(texture, load)` and `RenderPassDesc::depth(texture, load)` create it with one target, and `with_colour_target` and `with_depth_target` add the other. RHI-65 adds the forms that take a view as the colour target. It has no `new` and no `Default`, so a description without a target cannot be written.

A pass with a depth target alone and no draw is how `slango` clears a new depth texture (SLO-45 of `docs/design/slango.md`), and a draw in such a pass fails the check of the colour format of its pipeline. `RenderPassEncoder` offers `bind_pipeline(&pipeline, |root| ...)`, which lends the root object of the pipeline to a closure as `ComputePassEncoder::bind_pipeline` does (Section 6.7) and follows RHI-58, `set_vertex_buffers`, `set_index_buffer`, `draw(vertex_count, instance_count)`, and `draw_indexed(index_count, instance_count)`. Each draw sets the render state first: one viewport and one scissor rectangle over the whole colour target with the depth range 0 to 1, the vertex buffers, and the index buffer with 32-bit indices.

A mip level of a layer that a pass both samples and draws into breaks valid use of Vulkan and D3D12, and slang-rhi does not check it, so the crate does. The crate does not read the values of an index buffer, so an index past the end of a vertex buffer reaches the driver, which bounds the fetch: slang-rhi enables `robustBufferAccess` on every Vulkan device (Section 3).

The pass as built adds these details:

- The store operation of every target is `Store`, and the load is a load or a clear, as the descriptor states.
- A buffer of a stream holds `count` elements when (`count` - 1) times the stride plus the size of the format fits its size, with checked arithmetic. The count is the vertex count for a stream that steps per vertex in a draw without indices, and the instance count for a stream that steps per instance. In a draw with indices, a stream that steps per vertex needs only a buffer, because the indices decide which vertices it reads.
- An index buffer holds the count of indices times 4 bytes.
- `set_vertex_buffers` takes at most `MAX_VERTEX_STREAMS` buffers, each of the device with `VERTEX_BUFFER`, and a failure leaves the buffers of the pass unchanged. A clear depth that is not a number is refused, and so is a target wider or taller than 65535 texels, which keeps the viewport exact as an `f32`.
- Only a draw reports that a bound texture is a target of the pass, so `set_texture` with a target and its bind succeed and the draw that follows fails.
- `bind_pipeline` reports `Operation::BindRenderPipeline`.
- The pass holds its own reference to each vertex buffer, the index buffer, and the bound pipeline, because a caller can drop a `Buffer` between `set_vertex_buffers` and the draw, while slang-rhi retains them only in `setRenderState` (Section 3).
- On Vulkan, a primitive outside the depth range 0 to 1 is drawn with its depth clamped, and on D3D12 it is clipped (RKB-9). The documentation of `RenderPassEncoder` and `RenderPipelineDesc` states this difference, and the crate does not guard against it.

RHI-28. `Device::read_texture(&self, texture: &Texture, out: &mut [u8]) -> Result<()>` MUST check, before the native call, that the texture belongs to the device, has a colour format and `COPY_SOURCE`, and that the length of `out` is that of mip level 0 of one layer (RHI-61). It MUST read the layout of the texture with `ITexture::getSubresourceLayout` with the row alignment `kDefaultAlignment` of the bindings, and the texture with `IDevice::readTexture` into a buffer of the crate of the `sizeInBytes` of that layout, because `readTexture` copies `sizeInBytes` bytes into it (`src/device.cpp:942`), and copy each row into `out` without the padding of the row pitch.

`readTexture` takes pointers only, so it needs no placeholder slot. The row pitch of slang-rhi is aligned to the platform, 256 bytes on D3D12 (Section 3), so the crate removes the padding, and `out` holds the rows from the top, as `slango` returns them (Section 8.1 of `docs/design/slango.md`). When the layout that `getSubresourceLayout` reports does not describe the texture or does not fit the bytes read, `read_texture` fails with the kind `Failed`.

### 11.3. Not Wrapped in M10

M10 left these parts of slang-rhi unwrapped. Later milestones wrap those that the items name:

- Surfaces, which no window of M10 needs (Section 4.6 of `docs/design/slango.md`).
- Mapped buffers, other queues, and the persistent caches. M22 maps only the private buffer of a `Readback` (RHI-97).
- Fences, a submission with fences, and timestamp queries. M22 adds them, apart from the parts that Section 11.12 leaves out.
- Copy and clear commands, and every other method of a placeholder slot (RSYS-10 of the sys design). M16 and M20 add an upload into a buffer and into a texture (RHI-49, RHI-61), and M22 adds the indirect dispatch, the two indirect draws (RHI-95), and the copy of a read-back (RHI-97).
- Buffers with a format and the typed buffer ranges that need them, and combined textures and samplers.
- The address modes `ClampToBorder` and `MirrorOnce`, and store operations other than `Store`.
- Textures of other shapes, with mip levels, or of integer formats, comparison samplers, and the query of format support. M20 adds them (Section 11.10).
- Lookup of nested fields and of array elements by name, specialization arguments of shader objects, and shader objects that the program does not create.
- Native handles and interoperation with other APIs. M14 adds acceleration structures, ray tracing pipelines, shader tables, and the ray tracing pass (Section 11.5).

A user who needs one of them reaches it through `slang-rhi-sys` under its safety contract.

### 11.4. Tests of the Additions

The additions follow the tiers of Section 10:

- The fake for Miri gains `IRenderPassEncoder` and `IRenderPipeline`, so that the unit tests cover the closure of RHI-27 with a panic of `f`, a recorded draw, refusals before any call, and the record of sampled textures across binds, and the pure checks of RHI-22 to RHI-28 run under Miri as those of RHI-11 do (RHI-16).
- The `gpu` tests cover `create_slang_session` with the comparison of the layouts and code of both sessions (Section 11.1), a shader program of a `CompileSession`, and the refusal of a program of another session by both `create_shader_program` methods (RHI-30).
- The `gpu` tests cover a kernel whose thread group exceeds the limits of the device, and four unit tests cover the check of RHI-7 for each limit and for an overflow of the number of threads.
- The `gpu` tests on lavapipe and WARP cover the fields of a `ConstantBuffer`, a `cbuffer`, and nested parameter blocks set through `object`, and the tests of the rendering phase that Section 10.3 lists.
- The test of the fields of a `ConstantBuffer` checks that `object` sets them instead of `set_data`, in a kernel without a global `uniform`, which avoids RKB-2 on D3D12.
- Unit tests compare the fields that the crate writes into `TextureDesc`, `SamplerDesc`, and `RenderPassColorAttachment` with the C++ defaults that the generated documentation of each field states. The test of `RenderPassColorAttachment` is the unit test of the crate-private function `colour_attachment`, which builds it.

### 11.5. Ray Tracing for M14

M14 adds what the ray tracing of `slango` needs (Sections 5.6 to 9.9 of `docs/design/slango.md`), within the owner's decisions of 2026-11-28 (Section 4.8 of that design): acceleration structures of triangles, of axis-aligned bounding boxes, and of instances, with their build, update, copy, and compaction, ray tracing pipelines with hit groups, shader tables, the ray tracing pass, and the binding of a top-level structure, which serves the ray tracing pass and the ray queries of a compute kernel. Every addition keeps the rule of RHI-20, and Section 3 states the facts that it relies on.

Two of the calls are placeholder slots of the bindings, `buildAccelerationStructure` and `getHandle`, which a C++ wrapper function makes callable (Section 6.5 of the sys design). Every other call takes its descriptors by pointer or reference.

The public items that M14 adds are these, at the crate root:

- `AccelerationStructure`, `AccelerationStructureKind`, `AccelerationStructureSizes`, and `AccelerationStructureCopyMode`.
- The flags `AccelerationStructureBuildFlags`, `AccelerationStructureGeometryFlags`, and `AccelerationStructureInstanceFlags`.
- `AccelerationStructureBuildDesc`, `AccelerationStructureBuildMode`, `AccelerationStructureBuildInputs`, `AccelerationStructureBuildInputTriangles`, and `AccelerationStructureBuildInputProceduralPrimitives`.
- `AccelerationStructureInstanceDesc`, `InstanceBuffer`, and `CompactedSizeQuery`.
- `HitGroupDesc`, `RayTracingPipelineDesc`, `RayTracingSizes`, `RayTracingPipeline`, `ShaderTableDesc`, and `ShaderTable`.
- `RayTracingPassEncoder`.

`BufferUsage` gains `ACCELERATION_STRUCTURE_BUILD_INPUT`, with the value of the header (`include/slang-rhi.h:733`), and `Operation` gains one operation for each new call.

RHI-31. `DeviceInfo` MUST offer whether the device has each of the features `AccelerationStructure`, `RayTracing`, and `RayQuery`, read once by `Device::new` through `IDevice::hasFeature`, as `acceleration_structures`, `ray_tracing`, and `ray_queries`. Each call of this section MUST fail with the kind `Unsupported` before any native call when the device lacks the feature that it needs: `AccelerationStructure` for every call on an acceleration structure, an instance buffer, or a query of a compacted size, `RayTracing` for a ray tracing pipeline, a shader table, and a ray tracing pass, and `RayQuery` for the binding of an acceleration structure in a compute pass.

`create_buffer` also refuses the usage `ACCELERATION_STRUCTURE_BUILD_INPUT` with `Unsupported` on a device without `AccelerationStructure`, because the usage maps to a bit of the extension `VK_KHR_acceleration_structure` (Section 3).

A call of the API of a feature that the device lacks is not valid use of either graphics API, because the extension or the raytracing tier is missing, so the crate refuses it as RHI-20 requires. The kind is `Unsupported` and not `InvalidArgument`, because no argument is wrong and another device can run the call. The crate passes `enableRayTracing` with its default `true` (Section 3), so every device that offers ray tracing has it enabled.

RHI-32. `Device::acceleration_structure_sizes(&self, inputs: &AccelerationStructureBuildInputs<'_>, flags: AccelerationStructureBuildFlags) -> Result<AccelerationStructureSizes>` MUST return the three sizes of `getAccelerationStructureSizes` for the inputs and flags after the checks of RHI-33 that do not concern a destination, a source, or a scratch. `Device::create_acceleration_structure(&self, kind: AccelerationStructureKind, size: u64, flags: AccelerationStructureBuildFlags) -> Result<AccelerationStructure>` MUST create a structure of that kind and size and MUST refuse a size of 0 with `InvalidArgument`. An `AccelerationStructure` MUST hold its `Device`, its kind, its size, its flags, and a state that its clones share, which records whether a submitted command buffer has built it, the count of the submitted builds, updates, and copies that wrote it, the shape and flags of the last of them, the compacted size that a query reported for it, a count of its handles, which leaves out the updates in place and serves OptiX (RHI-47), and, for a top-level structure, the counted references and the counts of RHI-37.

`AccelerationStructureSizes` offers `acceleration_structure_size`, `scratch_size`, and `update_scratch_size`, and `AccelerationStructure` offers `kind`, `size`, and `flags`.

`AccelerationStructureBuildFlags` is a set of flags of `bitflags` with `ALLOW_UPDATE`, `ALLOW_COMPACTION`, `PREFER_FAST_TRACE`, `PREFER_FAST_BUILD`, and `MINIMIZE_MEMORY`, with the values of the header. `CreateMotion` is left out, because no backend of the crate builds motion, and D3D12 has none (Section 3). The crate refuses `PREFER_FAST_TRACE` together with `PREFER_FAST_BUILD` on every backend, because Vulkan makes the pair invalid (Section 3), and a bit outside `AccelerationStructureBuildFlags::all()`, in `acceleration_structure_sizes`, `create_acceleration_structure`, and every build.

`AccelerationStructureBuildInputs<'a>` is a `#[non_exhaustive]` enumeration of `Triangles(&'a [AccelerationStructureBuildInputTriangles<'a>])`, `ProceduralPrimitives(&'a [AccelerationStructureBuildInputProceduralPrimitives<'a>])`, and `Instances { buffer: &'a InstanceBuffer, count: u32 }`, so the inputs of one build always have one type, as the header requires (`:1430`). M23 adds variants for spheres and linear swept spheres (Section 11.13.2).

`AccelerationStructureBuildInputTriangles::new(vertices: &'a Buffer, vertex_count: u32)` takes vertices of three `f32` values with the stride 12 at the offset 0, and its builders `with_stride`, `with_offset`, `with_indices(indices: &'a Buffer, index_count: u32)` of 32-bit indices, and `with_flags(AccelerationStructureGeometryFlags)` change them. `AccelerationStructureBuildInputProceduralPrimitives::new(aabbs: &'a Buffer, count: u32)` takes boxes of six `f32` values with the stride 24 at the offset 0, with `with_stride`, `with_offset`, and `with_flags`. `AccelerationStructureGeometryFlags` has `OPAQUE` and `NO_DUPLICATE_ANY_HIT_INVOCATION`. The crate writes one motion step, no transform buffer, and the vertex format `RGB32Float`, the format that both graphics APIs must support for a build.

RHI-33. `CommandEncoder::build_acceleration_structure(&mut self, build: &AccelerationStructureBuildDesc<'_>) -> Result<()>` MUST check, before the native call, every condition of this list, and MUST fail with the kind `InvalidArgument` when one does not hold:

- Every buffer, structure, instance buffer, and query belongs to the device of the encoder.
- The flags and the geometry flags hold no bit outside their `all()`, and the flags do not hold both preferences.
- The kind of the destination is `BottomLevel` for triangles and boxes and `TopLevel` for instances, the inputs are not empty, and each count is above 0.
- Each vertex and box buffer has `ACCELERATION_STRUCTURE_BUILD_INPUT`. Each geometry fits its buffer: the offset plus (`count` - 1) times the stride plus the size of one element is at most the size of the buffer, with checked arithmetic. A stride is at least the size of its element and a multiple of 4 for vertices and of 8 for boxes, and an offset is a multiple of 4 for vertices and of 8 for boxes.
- Without indices, a vertex count is a multiple of 3. With indices, the index count is a multiple of 3 above 0, and the index buffer has the usage and holds the count at the offset 0.
- The instance count is at most the count of the instance buffer.
- For a build, the destination has at least the structure size that `getAccelerationStructureSizes` reports for these inputs and flags, which the call asks for first. For an update, it has at least the smaller of that size and the size of the source, so that a compacted structure can be updated in place or into a structure of its size.
- The scratch buffer has at least the scratch size that the same call reports for the mode, a build or an update. It has `UNORDERED_ACCESS` and `DeviceLocal` memory, and is not a vertex, index, or box buffer of the build, because the build overwrites it while it reads its inputs.
- For `AccelerationStructureBuildMode::Update { source }`, the source is built, its build had `ALLOW_UPDATE`, the flags equal those of that build, and the inputs have the shape of that build: the same kind and number of geometries, the same counts and geometry flags, and indices where that build had them. The destination is the source or a structure of the same kind. `CommandQueue::submit` checks again that the source is unchanged (RHI-35). On CUDA, each instance keeps its handle (RHI-47).
- A query of the compacted size requires `ALLOW_COMPACTION` in the flags.
- No earlier build or copy of the same encoder writes the source of an update or a bottom-level structure that an instance of the build names.

It MUST then call `buildAccelerationStructure` through its wrapper with the scratch at the offset 0, and record the build for the destination in the command buffer, with the counted references of RHI-37 for a build of instances. `CommandQueue::submit` marks the destination as built with the shape and flags of the build.

The checks of sizes and bounds keep the native build within its buffers, which a build that slang-rhi passes to the driver unchecked would overrun. An update with another shape or other flags than the build of its source breaks valid use of both graphics APIs. The crate refuses a source or an instance whose structure no submitted command buffer has built, because its contents are then undefined, and a build in the same command buffer as its use is not recorded as built until the submission. A program therefore submits a build before it uses the structure, as the tests of slang-rhi do. The rule is required, because within one command buffer, slang-rhi issues no barrier between the build of a bottom-level structure and a build of a top-level structure that reads it (Section 3). For the same reason, the encoder records the destination of each build and copy, and the last check of the list, `copy_acceleration_structure`, and `set_acceleration_structure` refuse to read a structure that the encoder writes, even one that an earlier submission built. Otherwise, the read could see the contents of either the earlier build or the pending write, while the recorded shape stays that of the earlier build.

Vulkan (`VUID-vkCmdBuildAccelerationStructuresKHR-pInfos-10126`) and the DXR specification (`PERFORM_UPDATE`) allow an update whose destination has only the size of its source. The OptiX headers state no output size for an update, so on OptiX the rule rests on the tests of updates in place on an NVIDIA adapter (Section 11.6.6).

On D3D12, the rule rests on the specification alone. The crate accepts the compacted size there although the D3D12 debug layer reports an error for it (Section 3.1.1).

slang-rhi retains every structure and buffer that a build names until the GPU has finished with it (Section 3), so the crate keeps no list of its own for them.

The crate does not read the indices, so an index past the vertex count of a geometry reaches the driver, which is not valid use of either graphics API. An update whose index buffer holds other values than that of the build of its source also reaches the driver, although the update rules of the graphics APIs forbid it, because the shape holds only that a geometry has indices. The crate documentation states the first limit, and RHQ-21 asks whether the crate should check both. `slango` writes the indices from host data and checks them itself (Section 8.4 of `docs/design/slango.md`).

RHI-34. `AccelerationStructureInstanceDesc<'a>` MUST hold a reference to a bottom-level `AccelerationStructure` and the transform, the identifier, the mask, the offset of its hit group, and the `AccelerationStructureInstanceFlags` of one instance. `AccelerationStructureInstanceDesc::new(structure, transform)` gives the identifier 0, the mask `0xFF`, the offset 0, and no flags, and `with_id`, `with_mask`, `with_hit_group_offset`, and `with_flags` change them. `Device::create_instance_buffer(&self, instances: &[AccelerationStructureInstanceDesc<'_>]) -> Result<InstanceBuffer>` MUST refuse, with `InvalidArgument`, an empty list, a structure of another device or kind, a structure that no submitted command buffer has built, an identifier or an offset of the hit group of 2^24 or more, flags with a bit outside `AccelerationStructureInstanceFlags::all()` or with both `FORCE_OPAQUE` and `NO_OPAQUE`, and a transform with a value that is not finite or whose first three columns have the determinant 0, computed in `f64`. It MUST write one record for each instance, of 64 bytes in a crate-private `#[repr(C)]` type that has the layout of Section 3, or on a CUDA device of 80 bytes as RHI-47 states, with the handle from `getHandle` through its wrapper, and MUST create a buffer of `DeviceLocal` memory with `ACCELERATION_STRUCTURE_BUILD_INPUT` and the records as initial data. An `InstanceBuffer` MUST hold that buffer, its count, which `count` returns, and, once for each structure that its instances name, a counted reference to its native object and one to its shared state (RHI-32).

The bindings have no type of the record, because it has bit-fields, which a Rust struct cannot express (RSYS-10 of the sys design), so the crate defines it by hand. The record type holds `transform: [[f32; 4]; 3]`, one `u32` with the identifier in its low 24 bits and the mask in its high 8 bits, one `u32` with the offset of the hit group in its low 24 bits and the flags in its high 8 bits, and the handle as a `u64`, so its size is 64 and its alignment 8. The compilers of the tested targets give the record of slang-rhi exactly this layout, which is the layout that D3D12 and Vulkan define (Section 3). The crate writes the bytes of each record field by field with `to_ne_bytes`, with no unsafe code (FFI-13 of the coding standard). A unit test checks the size, the alignment, the offset of each field, and the bytes of a record with distinct values in each field, and a `gpu` test traces rays that report the identifier, the mask, and the offset of the hit group of each instance back (Section 11.5.2).

Vulkan forbids the two opacity flags together, and a singular transform has no inverse. In `f64`, no product of three `f32` values overflows or underflows, so the determinant of finite values is finite.

The determinant is rounded, so the check does not decide exactly whether a transform is singular. A singular matrix whose columns have very different scales can give a value other than 0 and pass, and an invertible one with entries near 2^30 can give 0 and be refused.

The identifier, the mask, and the offset of the hit group are the only inputs that the record narrows, so the range check prevents a value that would spill into the next field. The counted references keep each bottom-level structure alive while the instance buffer lives, because a native record names a structure only by its device address (Section 3), and a build hands them on to its top-level structure (RHI-37). They count the native object and its shared state and not a handle of `AccelerationStructure`, because the top-level structure needs only the object alive and its count of changes (OWN-8 of the coding standard, RHI-37).

RHI-35. `Device::create_compacted_size_query(&self) -> Result<CompactedSizeQuery>` MUST create a query pool of one query of the type `AccelerationStructureCompactedSize`. An `AccelerationStructureBuildDesc` with that query MUST pass it to the build. `CompactedSizeQuery::read(&self) -> Result<Option<u64>>` MUST return `None` while no submitted build names the query or `IQueryPool::getResultState` reports the result as not resolved, and the size otherwise, and MUST record it in the state of the structure of the last submitted build that used the query. `CommandQueue::submit` names that structure in the query together with the count of the builds and copies of the structure, and `read` records the size only while that count is unchanged, so a size never describes a later build or copy of the structure. `CommandEncoder::copy_acceleration_structure(&mut self, dst: &AccelerationStructure, src: &AccelerationStructure, mode: AccelerationStructureCopyMode) -> Result<()>` MUST check that both belong to the device, are distinct and of the same kind, that the source is built, and that no earlier build or copy of the encoder writes the source, and MUST fail with `InvalidArgument` otherwise. For `AccelerationStructureCopyMode::Compact`, it MUST also check that the build of the source had `ALLOW_COMPACTION`, that a query reported its compacted size, and that the destination has at least that size. For `AccelerationStructureCopyMode::Clone`, the destination MUST have at least the size of the source. The copy MUST record the destination as built by a copy, with the shape and flags of the source and, for a top-level structure, the counted references of RHI-37 that the source holds.

The recording of an update or a copy MUST keep the shared state of its source and the count of RHI-32 that the source has at the recording. Before the native call, `CommandQueue::submit` MUST compare each such count with the current one, in the order of the commands and with the changes that earlier commands of the submission make. When one differs, it MUST fail with `InvalidArgument`, submit nothing, and change no state, or else the device could write past the destination or read a freed bottom-level structure.

The crate refuses such a submission instead of checking it against the new contents. The size of the destination, the compacted size, the shape, and the flags were all checked against the contents at the recording, and the references that the destination receives are those of the same contents. The native command is already recorded, so the program records it again.

As a consequence, two updates in place of one structure that are recorded ahead in different command buffers are refused, because the first changes the source of the second. A program submits each update of a structure before it records the next.

A compacted copy into a smaller destination than the reported size overruns it, and a size from a build that is not the last one describes other contents, so the crate keeps the size with the state of the structure. slang-rhi resets the query in each build that writes it and returns the result of the most recent submission of the query (`src/vulkan/vk-command.cpp:1840`, `include/slang-rhi.h:2282-2305`). Reading the query does not wait, so `slango` waits on the queue first (Section 8.4 of `docs/design/slango.md`).

RHI-36. `ShaderObject::set_acceleration_structure(&mut self, offset: ShaderOffset, structure: &AccelerationStructure) -> Result<()>` MUST check, before the call, every condition of RHI-11 that does not concern buffers, that the binding range has the binding type of an acceleration structure, that the structure is top-level, built, and of the device of the object, and, in a compute pass, that the device has `RayQuery` (RHI-31). It MUST refuse the call on an object of a render pass with `InvalidArgument`, because the crate offers ray queries in compute kernels and ray tracing passes only. It MUST refuse a structure that a build or a copy of the encoder of the pass writes, or whose state names a bottom-level structure that such a build or copy writes (RHI-33). It MUST pass a `Binding` of the type `AccelerationStructure` while the borrowed value keeps its own reference through the call, and the encoder MUST then keep a counted reference to the structure and its shared state until `CommandQueue::submit` has received the command buffer.

A bound structure MAY change between its binding and the submission, and the pass then traces the changed structure. Before the native call, `CommandQueue::submit` MUST refuse with `InvalidArgument`, submitting nothing and changing no state, a bound top-level structure that is stale at its place in the submission. A top-level structure is stale when a bottom-level structure that its contents name was built, updated, or copied into after the build or the update that gave the top-level structure these contents (RHI-37).

The order of the commands in the submission decides, so a change that follows the binding does not count. A frame that changes a bottom-level structure, builds the top-level one, and traces it, each in a command buffer of its own, is therefore valid in one submission and in three. A copy of a stale structure is accepted, and the copy is stale.

A top-level structure holds the bounds that its bottom-level structures had at its last build or update, so a trace of a stale one can miss geometry. The data rules of the DXR specification (<https://microsoft.github.io/DirectX-Specs/d3d/Raytracing.html>) require a rebuild or an update of a top-level structure before its use whenever a bottom-level structure that it references is rebuilt or updated, and OptiX requires the same after an update of a child. Vulkan states no such rule, but traces missed geometry there as well, on the NVIDIA adapter and on lavapipe, so the crate refuses a stale structure on every device type.

slang-rhi defers the deletion of a structure only past the submission that was last submitted when the structure lost its last reference (`src/vulkan/vk-command.cpp:1952-1971`, `src/d3d12/d3d12-command.cpp:1995-2002`), and a top-level structure keeps none of its bottom-level structures alive (Section 3). A program that binds a top-level structure, drops its handle and those of its bottom-level structures, and then submits would otherwise let slang-rhi free the bottom-level structures before the submission that traces them. Because the encoder keeps the shared state, it also keeps the bottom-level structures that a later build of the same top-level structure names in place of those of the binding. The encoder releases what it kept after the submission, so any deletion waits for the submission that reads the structures.

RHI-37. The shared state of a top-level `AccelerationStructure` (RHI-32) MUST hold, for every bottom-level structure that the contents of its last build, update, or copy name, one counted reference to its native object and one to its shared state. A build or an update of instances MUST add these references from its `InstanceBuffer`, and a copy MUST add those that the state of its source holds, when the command is recorded. The command buffer MUST keep them with the record of the command, and `CommandQueue::submit` MUST move them into the state of the destination, where they replace the references of an earlier build.

With each reference, the state MUST hold the count of RHI-32 that the bottom-level structure had when the build or the update that wrote the contents ran, in the order of the commands. A copy MUST take the counts of its source unchanged, or else a copy of a stale structure would count as current. `CommandQueue::submit` finds a stale structure by comparing these counts with the current ones (RHI-36).

A top-level structure names its bottom-level structures only by their device addresses, and slang-rhi keeps none of them alive for it (Section 3). A program that builds a top-level structure, drops the `InstanceBuffer` and every handle of the bottom-level structures, and traces later would otherwise read freed memory on the device. The references are added at recording because the `InstanceBuffer` can drop before the submission, and they move at the submission because a build counts only from then (RHI-33). The references that a copy adds are those of the contents that it copies, because `CommandQueue::submit` refuses a copy whose source has changed since the recording (RHI-35).

Every other object of a submission needs no rule of the crate, because slang-rhi retains what a command buffer names and defers each deletion until the GPU has finished with it (Section 3). The clones replaced by an update drop at once, and slang-rhi defers the deletion of a structure that a submission in flight still reads.

RHI-38. `Device::create_ray_tracing_pipeline(&self, program: &ShaderProgram, desc: &RayTracingPipelineDesc<'_>) -> Result<RayTracingPipeline>` MUST check, before the native call, that the device has `RayTracing`, that the program belongs to the device, that it has at least one entry point of the stage `RayGeneration` and none of a stage that is not a ray tracing stage, and these conditions of the descriptor, and MUST fail with `InvalidArgument` when one does not hold:

- Each hit group has a name that is not empty, holds no NUL byte, and differs from the name of every other hit group and of every entry point of the program, and has at least one of a closest-hit, an any-hit, and an intersection entry point.
- Each entry point that a hit group names is an entry point of the program of the stage `ClosestHit`, `AnyHit`, or `Intersection` that its place names.
- The maximum payload size is at least 4 and a multiple of 4, and the maximum size of hit attributes is from 4 to 32 and a multiple of 4.

It MUST create the pipeline with the hit groups in the order of the descriptor and collect the messages of Slang during the creation, as RHI-7 does for a compute pipeline, and a failure of the creation MUST have the kind `Compile`. A `RayTracingPipeline` MUST hold its `Device`, its shader program, and the names of its hit groups.

`create_shader_program` keeps the name and stage of every entry point of the program, beside the vertex inputs of RHI-26, so that these checks read them from the `ShaderProgram`. The name is the one under which the entry point appears in generated code, which slang-rhi uses (Section 3).

The refusal of a hit group with the name of an entry point was not in the first design. slang-rhi would shadow such a group on Vulkan, so a shader table would write the record of the entry point in its place, and D3D12 requires distinct names (Section 3).

The crate MUST pass the maximum recursion of the descriptor to slang-rhi unchecked, and the documentation of `with_max_recursion` MUST state that a depth above the limit of the device is not valid use of the graphics API.

This is a departure from the default of Hard Rule 7 of `AGENTS.md`, which the owner chose knowingly on 2026-11-28 (decision 7 of Section 4.8 of `docs/design/slango.md`). The sound alternative was to refuse a depth above the one that the graphics API guarantees, which is 1 on Vulkan and 31 on D3D12. The owner chose to trust the program instead, because slang-rhi reports no limit of the recursion (Section 3), so the sound check would refuse a depth of 2 on every Vulkan device. Both adapters of the development container report 31 (Section 3). A program that asks for more than its device allows breaks valid use, and the crate does not detect it. The entry REQ-2 of `docs/upstream-reports.md` asks slang-rhi to report the limit.

The size of hit attributes is at most 32 bytes on D3D12, and Vulkan guarantees a `maxRayHitAttributeSize` of at least 32 (Section 3).

Slang reflects no size of a ray payload or of hit attributes (Section 3.12 of `docs/design/slango.md`), and the probe of Section 3 found that reflection cannot derive either size from the types of the payload and attribute parameters. So the crate cannot check that the payload of a shader fits the size of the descriptor, although a payload that does not fit is not valid use of D3D12. The descriptor states both sizes, and the crate documentation states that a payload larger than the stated size breaks valid use.

`HitGroupDesc::new(name: &'a str)` with `with_closest_hit`, `with_any_hit`, and `with_intersection` mirrors the hit group descriptor of slang-rhi, by the owner's decision 1 of Section 15.17 of the architecture design. `RayTracingPipelineDesc::new(hit_groups: &'a [HitGroupDesc<'a>], sizes: RayTracingSizes)` takes both sizes in a struct with the public fields `max_payload_size` and `max_attribute_size`, whose names keep a program from swapping two numbers of one type. The sizes have no default by the owner's decision 8 of Section 4.8 of `docs/design/slango.md`. The descriptor has the maximum recursion 1 as its default, with `with_max_recursion`. The crate converts each name to a C string once and keeps the strings through the call (SLC-15 of the `slang-compiler` design applies to the conversion).

RHI-39. `Device::create_shader_table(&self, program: &ShaderProgram, desc: &ShaderTableDesc<'_>) -> Result<ShaderTable>` MUST check, before the native call, that the device has `RayTracing`, that the program belongs to the device, that the table has at least one ray generation shader, that each ray generation, miss, and callable name is an entry point of the program of the stage `RayGeneration`, `Miss`, or `Callable` of its list, and that every name is not empty and holds no NUL byte, and MUST fail with `InvalidArgument` otherwise. A `ShaderTable` MUST hold its `Device`, its program, the count of its ray generation shaders, and the names of its hit groups. The table offers no overwrite of a record, because the crate offers no parameter of a shader record.

`ShaderTableDesc::new(ray_generation: &'a [&'a str])` names the ray generation records, and `with_miss`, `with_hit_groups`, and `with_callable` name the records of the other lists. A shader names a miss, hit group, or callable record by its index when it traces a ray or calls a callable entry point, and no reflection reports those indices, so the crate does not check them against the table. An index past the records of the table is not valid use of either graphics API, and the crate documentation states this limit.

RHI-40. `CommandEncoder::ray_tracing_pass<R, E: From<Error>>(&mut self, f: impl FnOnce(&mut RayTracingPassEncoder<'_>) -> std::result::Result<R, E>) -> std::result::Result<R, E>` MUST begin the pass, run `f`, and end the pass on every path, including a panic of `f`, as RHI-9 requires of a compute pass. `RayTracingPassEncoder::bind_pipeline(&pipeline, &table, |root| ...)` MUST check that both belong to the device, that the table was created from the program of the pipeline, and that every hit group name of the table names a hit group of the pipeline. `RayTracingPassEncoder::dispatch_rays(&mut self, ray_generation: u32, size: [u32; 3]) -> Result<()>` MUST check that a pipeline is bound, that the index is below the count of ray generation shaders of its table, that each extent is at most the product of the maximum count of thread groups and the maximum size of a thread group of the device along its axis (RHI-29), and that the product of the three extents, with checked arithmetic, is at most 2^26. Each check MUST fail with `InvalidArgument`.

After these checks, `dispatch_rays` with an extent of 0 along any axis MUST return without a native call, because OptiX refuses an empty launch and slang-rhi then aborts the process (Section 3.2). This is a condition of valid use, as for `dispatch` (Section 6.7).

The limits of a dispatch of rays come from both graphics APIs: D3D12 allows at most 2^30 rays in one dispatch, and Vulkan bounds each extent by the product of `maxComputeWorkGroupCount` and `maxComputeWorkGroupSize` along its axis and the product of the three extents by `maxRayDispatchInvocationCount` (Section 3). slang-rhi reports no `maxRayDispatchInvocationCount` (Section 3), so the crate bounds the product by 2^26, the smallest value among the tested adapters, which lavapipe reports. That bound is within the limit of D3D12 and of every Vulkan device that meets the specification, which requires at least 2^30 (Section 3).

The bind lends the root object to its closure, follows RHI-58, and leaves nothing bound after a failure, as `ComputePassEncoder::bind_pipeline` does (Section 6.7). The root object takes the setters of Sections 6.7 and 11.2 and `set_acceleration_structure`, and `entry_point` reaches the objects of the entry points.

RHI-41. Every `gpu` test of this crate and of `slang-rhi-sys` that needs a feature of RHI-31 MUST take its device through one helper of its test binary, which returns the device, or skips the test with the line and the rule of ARCH-38 of the architecture design when the device lacks the feature. The helper MUST fail the test when no adapter is found or the device does not open, as ARCH-23 requires.

#### 11.5.1. Threading, Invariants, and the Fake

`AccelerationStructure`, `InstanceBuffer`, `CompactedSizeQuery`, `RayTracingPipeline`, `ShaderTable`, `RayTracingPassEncoder`, `AccelerationStructureInstanceDesc`, `AccelerationStructureBuildInputs` with the types of its geometries, and `AccelerationStructureBuildDesc` hold a native object or borrow one, so they are neither `Send` nor `Sync`, and the flags, the enumerations, `AccelerationStructureSizes`, `RayTracingSizes`, `HitGroupDesc`, `RayTracingPipelineDesc`, and `ShaderTableDesc` are both, apart from those that borrow a value that is neither (RHI-13). `AccelerationStructure`, `InstanceBuffer`, `CompactedSizeQuery`, `RayTracingPipeline`, and `ShaderTable` implement `Clone`, which adds a reference to the same object, as the handles of Section 6.4 do. `RayTracingPassEncoder` has the `compile_fail` doctests of RHI-13, and others show that neither it nor its root object can leave its closure.

M14 adds these rows to the invariants of Section 9.2:

| Invariant | Kept by |
| --- | --- |
| Every build stays within its destination, its scratch, and the buffers of its inputs | RHI-33 |
| No build, update, copy, instance, or binding reads a structure that no submitted command buffer has built | The shared state of RHI-32 and the checks of RHI-33 to RHI-36 |
| No update or copy runs on other contents of its source than those that it was checked against | The check of `CommandQueue::submit` of RHI-35 |
| No trace reads a top-level structure whose bottom-level structures changed after its last build or update | The counts of RHI-37 and the check of `CommandQueue::submit` of RHI-36 |
| No build on CUDA reads a handle that a bottom-level structure may have lost, and no update there changes the handle of an instance | The two checks of RHI-47 |
| No record of an instance writes outside its fields | The range checks and the record type of RHI-34 |
| No structure that the GPU may still read is freed | The retention and deferred deletion of slang-rhi (Section 3), the counted references of RHI-34, the references that an encoder keeps (RHI-36), and the counted references of RHI-37, which the check of RHI-35 keeps in step with the contents of a copy |
| No ray tracing pass encoder or its root object is used after the pass ends or rebinds | The closure of RHI-40, the closure of its `bind_pipeline`, and the mutable borrows of Section 6.7 |

The fake of RHI-16 gains `IAccelerationStructure`, so that the unit tests cover the counting of a clone of the native object of an `AccelerationStructure`, the binding of RHI-36 and the reference that the encoder keeps until a submission to the fake queue, and the counted references of RHI-37: those that a build, an update, and a copy add at recording, their move into the state of the destination when the recording of a submitted command buffer is applied, and the release of the references that an update replaces. For the ray tracing pass of RHI-40, it gains `IRayTracingPassEncoder`, so that the unit tests cover the end of the pass after its closure and the refusals before any call. The checks of RHI-33 to RHI-40 are pure functions over the values that the crate holds, so they run under Miri, as those of RHI-11 do. The unit tests that record a build do not run under Miri (Section 10.2).

The unit tests of the checks of `CommandQueue::submit` cover these cases:

- A source that an earlier command buffer of the submission changes, and one that only a later command changes, which is accepted.
- A bound structure before and after a change of a bottom-level structure that it names, with the changes of one submission counted in the order of the commands and a binding checked at its place in its command buffer.
- A copy of a stale structure, and a copy that goes stale later.
- An instance record of OptiX that is older than a build of its structure or a copy into it, which is refused, and one that is older than an update in place, which is accepted.

Another test submits a stale update to the fake queue, and shows that the refusal reaches no native call and changes no state.

#### 11.5.2. Tests of Ray Tracing

The `gpu` tests of ray tracing sit in the module `gpu/ray_tracing.rs` of the binary `tests/rhi/`, with those of ray tracing pipelines, shader tables, and the ray tracing pass in its submodule `gpu/ray_tracing/pipeline.rs` and those of stale recordings and structures in `gpu/ray_tracing/stale.rs`. They run on Vulkan and D3D12 through the helper of RHI-41 and cover these cases:

- The features of RHI-31, which the helper of RHI-41 reads before each test, and each refusal with `Unsupported` on a device that lacks a feature, which a unit test of the check covers. No unit test calls the public methods on a device without the feature, because they hold a `Device`, which the fake does not provide (Section 10.2), and no `gpu` test runs on such a device while the adapters of CI and of the development container offer every feature.
- A bottom-level structure of one triangle and of boxes, a top-level structure of two instances, and a ray query in a compute kernel that reports the closest hit, the barycentrics of a triangle, and the instance identifier of each ray.
- A ray tracing pipeline with a ray generation, two miss shaders, a hit group of a triangle, a hit group of boxes with an intersection entry point, and a callable shader, whose hits write the identifier, the mask, and the offset of the hit group of each instance back, so that the record of RHI-34 is checked on the device. The mask of a ray selects the instances that it sees, and the offset of the hit group of an instance selects the hit group that runs. Clones of the pipeline and the table trace after their originals and the program are dropped. A second ray generation record runs its own entry point, a closest-hit entry point traces a ray at the depth 2 under a pipeline with the recursion 2, and the order of the callable records of a table selects the callable entry point that runs. A dispatch of rays with an extent of 0 along any axis runs nothing, and the next one runs (Section 11.6.6).
- An update of a bottom-level structure with moved vertices and of a top-level structure with moved instances, which a ray query then hits at the new places, and an update with another shape or without `ALLOW_UPDATE`, which is refused.
- A compaction: a build with the query, a wait, a read of the size, which is at most the size of the build, a compacted copy, and a ray query against the copy, and a compacted copy into a structure that is too small, which is refused.
- A clone copy, and the refusals of every check of RHI-33 to RHI-40 with their kind and operation.
- A top-level structure built and waited for, after which the program drops its `InstanceBuffer` and every handle of its bottom-level structures, waits again, and traces rays that hit every instance, so that the counted references of RHI-37 keep the structures alive. The same case for a top-level structure made by a clone copy and by a compacted copy, and for one whose update names other bottom-level structures than its build.
- A submission after which every handle is dropped before the wait, so that the retention of slang-rhi keeps the objects alive.
- An instance with the largest identifier and offset of the hit group, whose values a ray query reads back, and a ray whose mask shares no bit with that of the instance, which misses it.
- An encoder that rebuilds a bottom-level structure, which then refuses a build of instances of it and the binding of a top-level structure that names it, and the binding of a top-level structure that is not built, of a bottom-level structure, and at a parameter that is not an acceleration structure.
- A panic in a ray tracing pass ends the pass, and the encoder still finishes.
- Stale recordings and structures, and updates of compacted structures, in the twelve tests of `gpu/ray_tracing/stale.rs`:
  - After an update, a rebuild, or a copy into a bottom-level structure, `CommandQueue::submit` refuses a ray query of its top-level structure, recorded before or after the change, and one of a copy of that structure. After an update or a build of the top-level structure, the query hits the geometry at its new place, and the copy stays refused.
  - A build of the top-level structure from an instance buffer that is older than each of these changes is accepted and traces correctly.
  - An update of the top-level structure whose instance names another bottom-level structure, or the same one after a rebuild of it or a copy into it, is accepted and traces correctly.
  - Frames that rebuild the bottom-level structure, build the top-level one, and trace it run in one submission and in three.
  - A ray query that precedes a rebuild of the bottom-level structure in its submission, in the same command buffer or in another, is accepted and hits the earlier geometry.
  - `CommandQueue::submit` refuses a clone copy recorded before a rebuild of its source. Recorded again, the copy is accepted, and a ray query hits it after its source and the bottom-level structures are dropped.
  - It refuses a compacted copy recorded before a larger rebuild of its source.
  - It refuses an update recorded before a rebuild of its source from boxes.
  - A ray query recorded before a rebuild of its structure traces the rebuilt structure.
  - A command buffer that rebuilds a bottom-level structure and then traces a top-level structure runs while the top-level structure names another one, and is refused once the top-level structure was rebuilt over the one that the command buffer writes.
  - Updates in place of the compacted copies of a bottom-level and a top-level structure over four frames, after each of which a ray query hits the geometry at its new place.
  - An update of a compacted top-level structure into another structure of its size, which a ray query then hits.

In the last two tests, the bottom-level structure holds 128 triangles, so that its compacted copy is smaller than its build on an NVIDIA adapter. On Windows it holds one, because the tests run on WARP there (WKB-2). The top-level structure holds one instance on every platform.

Each test asserts that no error message reached the debug callback. Both adapters of the development container list the extensions of the three features (Section 3), and CI runs the tests on lavapipe and on WARP with the variable of ARCH-38 set, so none may skip there (TOOL-58 of `docs/design/tooling.md`).

### 11.6. The CUDA and CPU Device Types for M15

M15 adds the device types `Cuda`, with ray tracing through OptiX, and `Cpu`, within the owner's decisions of 2026-12-08 (Section 15.18 of the architecture design), on Linux with the GNU C library and on x86_64 Windows, where `slang-rhi-sys` builds them (Section 5.7 of the sys design). Vulkan and D3D12 stay the device types of the platforms, and `DeviceType::Default` chooses neither new type (Section 3.2). Section 3.2 states the facts that this section relies on, and every addition keeps the rule of RHI-20.

#### 11.6.1. Features and Device Types

RHI-42. The crate MUST declare the features `cuda = ["slang-rhi-sys/cuda"]`, `optix = ["cuda", "slang-rhi-sys/optix"]`, and `cpu = ["slang-rhi-sys/cpu"]`, and no default feature. `DeviceType` MUST keep its variants `Cuda` and `Cpu` in every build, and the documentation of each MUST state the feature that a device of the type needs and what it needs at run time (Section 11.6.2).

Without its feature, slang-rhi holds no backend of the type, so `adapters` returns an empty list and `Device::new` fails with the kind `NoDevice` (Section 6.3). Variants behind a `cfg` would make a program that names one fail to compile when a dependency turns the feature off. The crate adds no public item for the features apart from the option of RHI-44.

#### 11.6.2. Compile Sessions and the OptiX Headers

RHI-43. `create_slang_session` (RHI-30) MUST reproduce the session of a device of the type `Cuda` with `CompileTarget::Ptx`, no profile, and the macro `__CUDA__`, and that of a device of the type `Cpu` with `CompileTarget::ShaderHostCallable`, no profile, and the macro `__CPU__` (SLC-42 of the `slang-compiler` design), with every other setting of RHI-30. For a CUDA device with the option of RHI-44, it MUST also add the entry of the option `DownstreamArgs` that the device session holds.

These are the targets, profiles, and macros that slang-rhi chooses for the two device types (Section 3.2). The comparison of RHI-30 holds for the layouts on both and for the code on CUDA. The code of the CPU target is not reproducible byte for byte (Section 3.2), so the test of the CPU session compares the layouts only.

RHI-44. With the feature `optix`, `DeviceDesc` MUST offer `with_optix_include_dir(self, dir: impl Into<PathBuf>) -> Self`, whose default is none. `Device::new` MUST fail with the kind `InvalidArgument` when the option is set and the device type of the description is not `Cuda`, or when the path is not UTF-8 or holds a NUL byte. It MUST also fail with `InvalidArgument` when the path holds a newline, because Slang splits the arguments of a downstream compiler at each newline. For a CUDA device with the option, it MUST pass one compiler option entry `DownstreamArgs` of kind `String` with the strings `nvrtc` and `-I<dir>` followed by a newline in `SlangDesc::compilerOptionEntries`, the form that `CompilerOptions::downstream_args` writes (SLC-43 of the `slang-compiler` design), and the crate MUST keep the strings alive through the call. The device keeps the argument, so that `create_slang_session` adds the same entry through that setter (RHI-43). The crate MUST NOT name a directory of its own, such as one of the clone of `slang-src` at build time.

NVRTC compiles the OptiX modules of a ray tracing pipeline from source, so it needs the OptiX headers at run time, and the only way that reached it is this option entry, because Slang passes search paths to a downstream compiler only for pass-through compilation (Section 3.2). A path of the build machine would name a directory that the machine of the program may not have, and the clone may be removed after the build, so the program names the directory.

Without the option, Slang searches its own fallbacks, among them `$HOME/NVIDIA-OptiX-SDK-*/include` on Linux (Section 3.2). The crate documentation names them and does not rely on them, and a ray tracing pipeline that finds no headers fails with the kind `Compile` and the message of NVRTC. A compute pipeline on CUDA needs no OptiX headers.

A CUDA device also needs the NVIDIA driver, and the CUDA toolkit with NVRTC and `cuda_runtime.h` where slang-rhi and Slang find them (Section 3.2). Without the driver, `adapters(DeviceType::Cuda)` is empty, and without the toolkit `Device::new` fails with `NoDevice`. A CPU device needs `g++` on `PATH` on Linux, or a Visual Studio that Slang finds through `vswhere` on Windows, and without it the creation of a compute pipeline fails with `Compile` and `E52002`. The crate documentation states these needs for each device type.

#### 11.6.3. Limits That a Device Does Not Report

RHI-45. The crate MUST read a limit of 0 that slang-rhi gives, or a component of 0 in a limit of three axes, as a limit that the device does not report, and every check of a limit, in RHI-7, RHI-26, RHI-27, RHI-40, RHI-60, and the dispatch of Section 6.7, MUST skip the comparison with that limit or that component. Each accessor of RHI-29 and RHI-67 MUST return `None` for such a limit, and the accessor of a limit of three axes MUST return `None` unless the device reports every axis. The bound of 2^26 rays of RHI-40 stays, because it is no limit of `DeviceInfo`.

The CPU backend reports every limit as 0 except the largest counts of thread groups of a dispatch (RKB-17), and no device can run a thread group of no threads, so a limit of 0 carries no information. The checks keep their effect on every device that reports its limits, which Vulkan, D3D12, and CUDA do (Section 3.2). The CPU backend runs a dispatch on the host, one thread group after another (Section 3.2), where a large count of groups costs time and is not an invalid use of a graphics API. Reading 0 as not reported is therefore how the crate reads the information that slang-rhi gives, not a guard against RKB-17, which stays recorded in Section 3.1.

With an `Option`, a program that compares a size with a limit has to handle a limit that the device does not report, where a plain 0 would refuse every size. The checks of the crate read each axis apart, so an axis that the device reports is still checked when the accessor returns `None` because of another one.

#### 11.6.4. What Each Device Type Does Not Offer

RHI-46. Before any native call, the crate MUST fail with the kind `Unsupported` for these calls on these device types:

| Device type | Calls |
| --- | --- |
| `Cuda` | `create_render_pipeline` and `CommandEncoder::render_pass` |
| `Cpu` | `create_texture`, `create_texture_with_data`, `format_support`, `create_sampler`, `create_render_pipeline`, and `CommandEncoder::render_pass`, and every call of RHI-31 |

On a CPU device, `DeviceInfo` MUST report the three features of RHI-31 as false. In a build without the feature `optix`, `DeviceInfo` of a CUDA device MUST report them as false as well.

The CPU backend creates no render pipeline, no acceleration structure, no ray tracing pipeline, and no shader table, creates a sampler as a null object with success, and records draws, rays, and builds as commands that print a message and do nothing (Section 3.2). A safe call there would either fail without a cause or report success for work that never runs, so the crate refuses it by the device type, with the kind of RHI-31 for a call that another device can run. Textures follow samplers on the CPU, because a texture that no sampler and no render pass can use serves no call of the crate there.

CUDA has no rasterization, so slang-rhi offers no render pipeline on it, while textures and samplers on CUDA serve compute kernels (Section 3.2). Without OptiX, slang-rhi compiles a stub in place of OptiX (Section 3.6 of the sys design), so a CUDA device of such a build has no ray tracing, and the crate reports the features from its own feature rather than from a stub. On CUDA with OptiX, slang-rhi reports no `RayQuery`, so RHI-31 refuses a ray query on CUDA, and Slang refuses `TraceRayInline` for CUDA in any case (Section 3.2).

#### 11.6.5. Ray Tracing on OptiX

RHI-47. On a device of the type `Cuda`, `create_instance_buffer` (RHI-34) MUST write one record of 80 bytes for each instance in the type `AccelerationStructureInstanceDescOptix` of the bindings, the OptiX instance of `include/slang-rhi-device.h:168-177`, field by field with `to_ne_bytes`, and an `InstanceBuffer` MUST keep the layout of its records, so that a build of instances passes the stride of that layout. Before it reads the handles of the bottom-level structures, it MUST check every instance and then wait on the host until the queue of the device has finished every submitted command buffer. On every device type, it MUST fail with the kind `Failed` when a handle is 0. On Vulkan and D3D12, it MUST keep writing the record of 64 bytes of RHI-34.

On CUDA, two more uses MUST fail with `InvalidArgument`:

- `CommandQueue::submit` MUST refuse, in the order of the commands as RHI-36 states, a build or an update of a top-level structure from an instance buffer that is older than a build of a bottom-level structure that it names, or than a copy into one. An `InstanceBuffer` MUST keep for this check the count of handles of RHI-32 for each instance. An update in place keeps the instance buffer valid.
- `build_acceleration_structure` MUST refuse an update of a top-level structure in which the instance at some position names another bottom-level structure than in the contents of the source, or one that was built or copied into since. The state of RHI-32 MUST keep the handles of the instances of its last build for this check, by position.

A build of a structure, or a copy into it, may give it another handle, which an older record does not hold. An update in place keeps the handle. OptiX does not let an update of a top-level structure change the handles of its instances, so a program builds the structure again instead. The records of Vulkan and D3D12 hold an address that never changes, so an old record stays valid there. The DXR specification lets an update redefine the instances completely, with other bottom-level structures, and Vulkan allows changed instance definitions, so the crate accepts such an update there. Section 10.4 states what these facts about the handles rest on.

OptiX reads an instance of 80 bytes, and the record of 64 bytes gave an illegal memory access (Section 3.2). Unlike RHI-34, the crate defines no record type of its own here. The bindings already hold the type, because the record has no bit-fields, and the generated code asserts its size, its alignment, and the offset of each field, which the ABI probe checks against the compiler that builds slang-rhi (SCS-78 of `docs/design/slang-compiler-sys.md`), so the crate uses it and writes no layout of its own. This is the sounder choice of Hard Rule 7 of `AGENTS.md`. The record holds the identifier, the offset of the hit group, and the mask each in a `u32` of its own, and the bits of `AccelerationStructureInstanceFlags` unchanged, because they are the bits of the OptiX flags with the same effects (Section 3.2). A unit test checks the size, the alignment, the offset of each field, and the bytes of a record, and the `gpu` tests of Section 11.6.6 check the fields and the effect of each flag on the device. The record keeps the range checks of RHI-34 on every device type, so one program gives the same errors on each.

The check of a handle of 0 applies to every device type, because a handle of 0 names no structure on any of them and the check costs one comparison, which Hard Rule 7 of `AGENTS.md` prefers to a record that points nowhere.

On CUDA, slang-rhi gives a bottom-level structure its handle only when its build executes, and `getHandle` returns 0 until then (Section 3.2). RHI-34 already refuses a structure that no submitted command buffer has built, and a submitted build may not have executed yet, so the crate waits for the queue. The wait costs a pause of the host at each creation of an instance buffer on CUDA, which the documentation of `create_instance_buffer` states. A handle of 0 is a null return, which the crate checks as Hard Rule 14 of `AGENTS.md` keeps.

Apart from the checks of RHI-47, every call of Section 11.5 works on OptiX as on Vulkan and D3D12, with its checks unchanged, and these differences come from Slang and slang-rhi, which the crate documentation states:

- OptiX refuses a pipeline whose `TraceRay` passes more payload values than the payload size of its descriptor covers, with the kind `Compile` (Section 3.2, KB-62 of `docs/design/slang-compiler.md`). The crate cannot check the size (RHI-38). The API documentation MUST state the padding rule of Section 3.2, because no error tells the user which payloads need padding.
- An entry point named `main` fails (RKB-15). The crate does not guard against it.
- An update into another structure than its source ignores the source (RKB-22), and a clone copy works only when its source was built with `ALLOW_COMPACTION` (RKB-23). Neither gives an error, and the crate guards against neither.

The bounds of 32 bytes of hit attributes of RHI-38 and of 2^26 rays of RHI-40 come from D3D12 and Vulkan, and OptiX accepts both: its pipeline takes up to 8 values of 32 bits of attributes, and a dispatch of 2^26 rays ran on it (Section 3.2).

#### 11.6.6. Tests of the Device Types

The unit tests cover the reading of a limit of 0 of RHI-45 for each check, the refusals of RHI-46 for each device type, the targets of RHI-43, and the entry of RHI-44 with its refusals and the same entry in the options of a compile session (RHI-43). They also cover the OptiX record of RHI-47 with its size, its alignment, the offset of each field, and the bytes of a record with distinct values in each field, the stride that a build of instances passes for each layout of records, and the wait of RHI-47 before the handles are read, which runs for the layout of OptiX only and whose error stops the call, and the refusal of an update that changes the handle of an instance, which applies to the layout of OptiX only. They run under Miri, as those of RHI-11 do, with the features of TOOL-60 of `docs/design/tooling.md`, so that the code that only `optix` compiles runs there as well.

The `gpu` tests of the CPU device sit in the module `gpu/cpu.rs` of the binary `tests/rhi/`, which compiles with the feature `cpu` only. A CPU device needs no hardware, so these tests follow ARCH-23 and fail when no adapter of the type is found or the device does not open, and they run in CI on Linux and Windows. They cover the compute path with a global uniform, a constant buffer, a parameter block, and nested objects, a dispatch that the limits of 0 do not refuse, an empty dispatch followed by one that runs, the session of RHI-43 with its layouts and its macro, the features of RHI-31 reported as false, the uploads of Section 11.7, the place of a buffer and the checks of RHI-58 (Section 10.3), and the refusals of RHI-46, among them those of the calls of RHI-31 through those features.

The `gpu` tests of the CUDA device sit in the module `gpu/cuda.rs`, which compiles with the feature `cuda`. Its submodule `gpu/cuda/optix.rs`, which compiles with `optix`, holds those of OptiX. Its submodule `gpu/cuda/textures.rs` holds those of textures of integers, of textures with several mip levels, and of views of layers and of mip levels (Section 11.10.9). The tests of the CUDA device cover the compute path with a constant buffer and a `uniform` parameter of the entry point, the session of RHI-43 with its layouts, code, and macro, the limits of the device with the checks of a thread group and of a dispatch against them, an empty dispatch followed by one that runs, the three features of RHI-31, which are false without `optix`, a texture that a compute kernel samples and `read_texture` reads back, the uploads of Section 11.7, the place of a buffer and the checks of RHI-58 (Section 10.3), and the refusals of RHI-46. In `gpu/cuda/optix.rs`, a device with the option of RHI-44 and its compile session give the same layouts and code, and the device reports acceleration structures and ray tracing and no ray queries.

The tests of ray tracing on OptiX run a portable program, which the submodule `gpu/ray_tracing/portable.rs` holds together with five tests that run it on Vulkan and D3D12 through the helper of RHI-41. The program names no entry point `main`, and its intersection entry point calls `ReportHit` with eight float attributes, 32 bytes. It takes the mask and the ray flags of its rays from two global `uniform` values. Its ray generation entry point writes the hit or miss of each ray, the facing that `HitKind()` reports, and whether an any-hit entry point ran. Two miss entry points write their own values, and the second of them calls the second of two callable records for its value.

A second ray generation entry point traces no ray and writes the width of the dispatch, which the test of an empty dispatch of rays reads on each device. The functions of the module return the results of two scenes, and each test, on any device, asserts the same values:

- A top-level structure of three instances over a bottom-level structure of triangles and one of boxes, traced with every mask and with the mask of each instance alone, whose hits read back the identifier, including 2^24 - 1, the barycentrics, the offset of the hit group, and the eight attributes of a box. This checks each field of the record of RHI-34 and of RHI-47 on the device.
- Six instances of one triangle with each flag of `AccelerationStructureInstanceFlags`, over geometry that is opaque and geometry that is not, traced with no ray flag and with the ray flags that cull back-facing and front-facing triangles. This checks that each flag has the same effect on every device.

A fourth test checks that a bind of the pipeline fails without its top-level structure or one of its buffers (RHI-58). Section 11.13.6 describes the fifth.

`gpu/cuda/optix.rs` also covers a build of a bottom-level structure that is submitted and not waited for, whose instance buffer the wait of RHI-47 makes trace correctly, a dispatch of 2^26 rays, which RHI-40 allows, an empty dispatch of rays followed by one that runs, a ray tracing pass recorded before a rebuild of its structure, which traces the rebuilt structure (RHI-36), and the refusal of a ray query in a compute pass with `Unsupported`.

Six of its tests run the checks of `gpu/ray_tracing/stale.rs` (Section 11.5.2) with a ray tracing pass in place of a ray query:

- The refusal of a stale top-level structure and of its copy.
- An older instance buffer, which is refused after a build of its bottom-level structure or a copy into it, and accepted after an update in place (RHI-47).
- An update of the top-level structure whose instance names another bottom-level structure, or the same one after a rebuild of it or a copy into it, which is refused, and a build in its place, which traces correctly.
- The frames in one submission and in three, which update the bottom-level structure in place instead of rebuilding it, so that one instance buffer serves every frame.
- Rays that precede a change of a bottom-level structure in their submission.
- Updates in place of the compacted copies of both structures over four frames.

RHI-48. Every `gpu` test of the CUDA device MUST take its device through one helper of the test binary, `cuda_device` in `common.rs` or its form `cuda_device_with` that changes the description, which skips the test when `adapters(DeviceType::Cuda)` returns an empty list, under ARCH-39 of the architecture design, and fails it instead when `SLANG_RUST_REQUIRE_CUDA` holds `1`. The helper MUST fail the test when the device does not open. A test of OptiX MUST take the directory of the OptiX headers from the environment variable `SLANG_RUST_OPTIX_INCLUDE_DIR` and MUST fail with a message that names the variable when it is unset.

The hosted runners of CI have no NVIDIA adapter, so their list of CUDA adapters is empty and the tests skip there with the line of ARCH-39. In the development container, the recipe `test-rhi` sets `SLANG_RUST_OPTIX_INCLUDE_DIR` to the include directory of `external/optix-dev` in the clone of the shared folder, and a developer sets `SLANG_RUST_REQUIRE_CUDA=1` so that the tests run on the NVIDIA RTX 4070 and a lost adapter fails them (TOOL-60 of `docs/design/tooling.md`). The test shaders that run on CUDA hold no entry point named `main` (RKB-15).

The unit tests of RHI-110 sit in the module `parameters` and cover each kind of buffer and of resource, pointers and handles, interfaces, arrays without a length, types of Slang that hide their contents in memory or their size in a parameter, each `Optional` with a wrong size and those with the right one, the vectors and matrices that move a value on CUDA and those that move none, pointees with another layout on CUDA and on the CPU and the same structures with padding, a handle to each kind of resource behind a pointer with its size in the code of both devices, types that a link or a specialization gives, also in an `Optional`, the limit of the depth, the advice for a pair and for a handle in a `Tuple` or a `Conditional`, and parameters that stay accepted. The helpers in `gpu/elements.rs`, which the tests of both device types call, check the refusal of a pipeline, and that no bind succeeds for an interface outside memory. On the CPU device, `gpu/cpu/strings.rs` checks the refusal of a `NativeString` in memory, and `gpu/cpu/pairs.rs` that of a `DifferentialPair` and that a shader makes a pair from the separate fields that the message advises. In `gpu/cpu/pointers.rs`, a kernel writes bytes through pointers to 21 types, and the test checks that they are at the places of C, which are the ones that the search compares with. The same file checks the refusal of a pointee with another layout.

`gpu/cpu/names.rs` checks the lookup of RHI-10 in a `Tuple`, an `Optional`, and structures that inherit over two levels, also in a constant buffer, and that a shader reads the values set through the paths found. On the CPU, CUDA, and Vulkan, a helper in `gpu/required.rs` sets a buffer that a structure inherits.

#### 11.6.7. Refused Parameter Types

RHI-110. On a device of the type `Cuda` or `Cpu`, `create_compute_pipeline` and `create_ray_tracing_pipeline` MUST fail with the kind `Unsupported`, before the native call, when a parameter of the program, used or not, holds a value whose size or place Slang reports wrongly, or leads to memory that holds such a value or one of these at any depth:

- A resource, such as the buffer in `struct S { RWStructuredBuffer<float> b; }; StructuredBuffer<S> s;`.
- An interface.
- An array without a length, such as `x` in `struct H { uint count; float x[]; };` behind a pointer.
- A value that Slang does not describe, because it can hold a resource or another address, or shift the fields after it (KB-66 of `docs/design/slang-compiler.md`). Every type for which `TypeLayout::hides_contents` returns `true` counts (Section 9.6 of that design), such as a `TensorView`, a `NativeString`, a `DifferentialPair`, a `DifferentialPtrPair`, or a `CoopVec`.
- A type that nests more than 64 levels deep, counted from the first buffer, pointer, or handle that leads to the memory.

The memory is the elements of a buffer, the pointee of a pointer, or the target of a `DescriptorHandle`, which includes the contents of a constant buffer or a parameter block behind the handle. These devices store a resource there as an address, and the crate cannot check the number that a program wrote in its place. Unused parameters count because the metadata of Slang reports no use on these devices (Section 6.7).

Slang reports a wrong size or place for the values of this list. Apart from the forms at the end of this section, the rule MUST find them in memory and anywhere in a parameter, also inside a structure, an array, an `Optional`, a constant buffer, or a parameter block. Section 3.1 gives the reason and the approval:

- A value with a hidden size, for whose type `TypeLayout::hides_contents` returns `true` and to which reflection gives the uniform size 0 (KB-66).
- Any other value to which reflection gives the uniform size 0 and whose contents Slang does not describe, whatever its kind. The known types with bytes in the code are `OutputVertices`, `OutputIndices`, and `OutputPrimitives` (KB-78).
- An `Optional` of another `Optional` that reflection lays out as a value and one flag, such as `Optional<Optional<float>>` (KB-68).
- An `Optional<T>` that reflection lays out as a pointer and a flag, because `T` stands for the pointer. Such a `T` is a type parameter or an `extern` type that the link or the program replaces by `uint*`, or a `Conditional<uint*, true>` (KB-69).
- On CUDA only, a value that the code reads from another place than reflection gives, because of a vector of small floats (KB-70) or a matrix stored by columns (KB-71).
- The pointee of a pointer `T*` when the code reads a field, an array element, or the next pointee from another place than reflection gives (KB-15 and KB-77).

`Optional<float*>` and `Optional<Optional<float*>>` have no flag in reflection or in the code, so the rule MUST accept them.

For the values of the last two items, the search MUST compare the offset of each field, the stride of each array, and the stride of the elements of a buffer or a pointer with those in the code, and MUST accept a type that moves no value. A pointee whose layout differs in its alignment alone, such as that of a lone `float4*`, is therefore accepted. A lone `bool*`, and on CUDA a lone `half3*`, is refused, because its values have another size in the code.

The search MUST compare every layout of a type that it reaches, also when it has already compared another layout of the same type. Slang can give one structure two layouts, of which only one is wrong (KB-77 of `docs/design/slang-compiler.md`).

Behind a pointer, the search MUST refuse a field whose reported place does not follow from the bytes of the fields before it, and an array whose reported stride does not follow from the bytes of its element, whatever the cause. In the second input of KB-77, reflection puts two fields at one offset, although neither type moves a value by itself.

For a matrix in a pointee, the search MUST first read the counts of rows and columns from the name of the type, because a row can fill more bytes than its numbers. A row of 3 halves, for example, has 8 bytes in reflection and would count as 4.

When the name gives no number, as for a count that a link gives, the search MUST compute the counts from the reported sizes. It MUST NOT ask Slang for them, because that call then aborts the process (KB-75). For a vector in a pointee, `slang-rhi` reads the count in the same way, while `slango` computes it from the reported sizes.

Outside a pointee, these types can move a value:

- A vector of 4 `BFloat16`, a vector of 2 or 4 `FloatE4M3` or `FloatE5M2`, and a matrix that Slang stores in such vectors.
- A matrix stored by columns among the `uniform` parameters of a compute entry point, also inside a structure, an array, or an `Optional` there. By the comparison, nearly all shapes that are not square move the values after them. The search reads the counts of such a matrix from the name of its type, and MUST refuse the matrix when the name gives no number, as for a count that a link gives.

A matrix stored by columns in any other place outside a pointee moves no value, because the code reserves the bytes there that reflection gives.

The message MUST say what to declare instead:

- For an `Optional` of an `Optional`, a single `Optional`, or a structure with a flag for each level.
- For an `Optional` of a type that stands for a pointer, the pointer alone, which can be null, or an `Optional` that names the pointer type.
- For a vector of small floats, an array of the numbers.
- For a matrix stored by columns, a `row_major` matrix, or a global parameter.
- For a pointee, the replacement that the table below gives for the type that moves a value. The message MUST also name the field that moves, or the type of the pointee when only the distance between its values differs.

| Type in the pointee | Moves a value on | What the message advises |
| --- | --- | --- |
| A vector or a matrix that the code only aligns more, such as a `float4` | CUDA | The same structure with its fields reordered or padded, or a `StructuredBuffer` |
| A `half3`, or a matrix stored in such vectors | CUDA | Vectors of 4 numbers, such as a `half4` |
| A nested structure that the code pads at its end | CUDA and the CPU | Padding fields at the end of that structure, or a `StructuredBuffer` |
| A `bool`, or a vector or a matrix of `bool` | CUDA and the CPU | A `uint8_t` or a `uint` in its place, which have the same size in both |
| A `DescriptorHandle` to an append or consume buffer | CUDA and the CPU | A handle to a `StructuredBuffer` or an `RWStructuredBuffer` instead, passed in a `StructuredBuffer` |
| A `DescriptorHandle` to a `Buffer<T>` or an `RWBuffer<T>` | CUDA and the CPU | On the CPU, the same as for an append or consume buffer. On CUDA, a `StructuredBuffer` for the handles |
| Any other `DescriptorHandle` | CUDA and the CPU | A `StructuredBuffer` for the handles |
| A `Tuple`, or an `Optional` that Slang lays out as one, by its contents | CUDA and the CPU | A structure with fields of its own |
| A field whose type leads back, through a pointer, to the structure that holds the field (KB-77) | CUDA and the CPU | A pointer to that type |

Reordering or padding the fields does not help for a `half3`, a `bool`, a handle, a `Tuple`, or an `Optional`. A `bool`, a `half3`, and a handle have another size in the code, and a program cannot pad the parts of a `Tuple` or an `Optional`.

The search MUST take every layout from the layout of the program, and MUST NOT ask for one with `ProgramLayout::type_layout`, because that request can end the process for a type that names an `extern` type or a global type parameter (KB-43 of `docs/design/slang-compiler.md`). The layout of the program is enough, because a handle has the layout of its resource on these devices. The search MUST refuse a type that has no layout there as one that Slang does not describe. Only the search for handles asks for a layout by type (RHI-88).

Slang lays out an `Optional<T>` in one of two ways, and the search MUST take the layout of the value from that layout, also when the link or the program replaces `T`:

- As the layout of `T` alone, when the declared `T` is a pointer, an interface, or another `Optional`. The layout of the `Optional` is then that of its value, so an `Optional<Optional<float>>` has the layout of an `Optional<float>`.
- As a `Tuple` of the value and a flag otherwise. The layout of the first field is then that of the value.

An interface is refused because reflection does not show the types that implement it, and one of them can hold a resource. The message MUST advise a concrete type, a generic parameter that the program specializes, or an `extern` type that the link replaces.

The generated code holds an array without a length as an address and a count, which the crate cannot check in memory. An array of the length 0, such as `float x[0]`, is refused as well, because Slang reports the same count for both.

Slang does not report a length that a link gives or that is computed from such a constant. The search MUST then refuse the array when its size has no end, or is 0 while the stride is above 0, and MUST accept it otherwise, because only an array declared without a length is an address in the code.

For a refused array, the message MUST advise a separate pointer or `StructuredBuffer` that is a parameter, or a fixed length above 0.

For the types of Slang that reflection shows as empty structures, the rule refuses by default in memory, because the crate cannot see what a value holds or how large it is. It therefore also refuses types whose values hold no address that a shader follows, such as a `NullPtr`, an `UntypedResourceHandle`, or a `DifferentialPair` of plain numbers.

A `CoopVec` holds only numbers, but its hidden size shifts the fields after it and makes the stride of the elements too small (KB-66), so the shader could take a number of the program for an address.

For a `DifferentialPair` or a `DifferentialPtrPair`, the message MUST advise a structure with separate fields for the value, of the type `T`, and the differential, of the type `T.Differential`, because reflection describes both. The shader makes the pair from them, with `diffPair` or with the constructor of `DifferentialPtrPair`.

For a `CoopVec`, the message MUST advise an array of numbers in the structure, from which the shader builds the `CoopVec`, because reflection gives an array its real size. For any other value that Slang does not describe, the message MUST advise a type that Slang describes, such as a structure of numbers.

The rule also refuses a `Tuple` with a `DescriptorHandle` in memory, and a `Conditional` around one whose flag is true. Slang shows the handle there as its resource, so the crate cannot tell the two apart. For the same reason, a `DescriptorHandle` that the program gives for a type parameter counts as its resource in memory. A handle that is declared as a field of a structure is accepted.

The message MUST therefore advise a program to declare the handle as a field of a structure when the resource is in a `Tuple` or a `Conditional` that can hold a handle, or is the argument of a type parameter. For any other resource, it MUST advise a parameter or a parameter block. The full name of the type shows whether it can hold a handle. The crate reads that name behind at most 8 buffers, pointers, or handles, because its type arguments can double with each of them. Behind more than 8, every `Tuple` and `Conditional` gets this advice.

The name is also the only source of the types of the parts of a `Tuple`. Behind more than 8 links, the search MUST therefore refuse a `Tuple` with a part that is laid out as a `Tuple`, as every `Optional` with a flag is, also when that part has the right size.

The path of a field in a message leaves out the name `$base` that Slang gives a base structure, because a shader reads the inherited fields without it.

The limit of the depth and the refusal of an array without a length apply to memory only. Everywhere, the rule accepts an empty structure of the user, a `Conditional<T, false>`, and a `Tuple<>`, apart from those that `hides_contents` still counts (Section 9.6 of `docs/design/slang-compiler.md`). It also accepts a type with a wrong size that only a local variable, a ray payload, or an output of a mesh shader entry point has, because a program sets none of them.

A `TensorView` stays accepted outside memory, because reflection gives its size, so the fields after it keep their places. No call can set it, because `set_data` refuses its bytes (RHI-11), so its data pointer is null. The crate documentation MUST state this and what to declare instead.

A `void*` stays accepted, because a shader needs a cast to read through it, which is one of the forms below. A resource that is a parameter stays accepted, and so does a resource or an interface in a parameter block or a constant buffer that no handle or pointer leads to. The search does not see the type that a program gives to such an interface. No call sets its value, so every bind of that pipeline fails (RHI-58).

The rule does not find these values with a wrong size or place. Reflection does not show the first three as such, and the search compares handles only behind a pointer:

- An `Optional` of an `Optional` that a link or the program gives as a whole for a type, as in `uniform T`, `StructuredBuffer<T>`, or an `extern` type. Reflection shows a single `Optional` there.
- An `Optional<E>` with `extern struct E = Optional<Conditional<uint*, true>>`.
- An `Optional<Ref<float>>`, for which reflection gives 8 bytes and the code uses 16.
- A handle to an append or consume buffer in the elements of a `StructuredBuffer`, and on the CPU also one to a `Buffer<T>` or an `RWBuffer<T>` (KB-76 of `docs/design/slang-compiler.md`). The replacement that the table above gives for these handles applies here as well.

RHI-110 does not find a shader whose code takes a resource or an address from raw bytes, and the crate checks no such form. No source shows every form reliably: the metadata of Slang names none, the generated C++ and CUDA source is identical for a load of a structure with a buffer and for one with a `DescriptorHandle`, and the IR after specialization is reachable only as an unversioned debug dump, which does not show what `__intrinsic_asm` does and also shows harmless uses of `reinterpret`. The crate documentation MUST name the known forms as a duty of whoever loads the shader:

- A byte-address load of a type with a resource or an interface.
- `reinterpret` and `bit_cast`.
- A cast to a pointer.
- `createDynamicObject`.
- `__intrinsic_asm`.

### 11.7. The Upload into a Buffer for M16

`slango` writes into the storage of a tensor that already exists (SLO-79 of `docs/design/slango.md`), while `create_buffer` takes data only when it creates a buffer.

RHI-49. `CommandEncoder::upload_buffer(&mut self, buffer: &Buffer, offset: u64, data: &[u8]) -> Result<()>` MUST record a copy of `data` into the buffer through `ICommandEncoder::uploadBufferData`. It MUST fail with `ErrorKind::InvalidArgument` before the native call in these cases, because slang-rhi checks them only with its debug device on (RHI-20):

- The buffer belongs to another device, or lacks the usage `COPY_DESTINATION`.
- The memory type of the buffer is not `DeviceLocal`.
- `data` is empty.
- The range exceeds the buffer, computed with checked arithmetic.
- The offset or the length is not a multiple of 4, which slang-rhi requires of the offsets of a buffer copy.

D3D12 allows no copy into `Upload` memory, the only other memory type of the crate. slang-rhi records no barrier for a buffer in that memory (`src/state-tracking.h:47`, read), so a later command would race with the copy. The crate refuses it on every device type, so that a program behaves the same on each.

slang-rhi copies the data into its staging memory during the call and keeps that memory until the commands have run (`src/command-buffer.cpp:684-702`, read), so the borrow of `data` ends with the call. Its command list keeps a reference to the destination buffer until the submitted command buffer has run (`src/command-list.cpp:25-28`, read). The crate therefore keeps none, and a program can drop the buffer before the submission.

The copy runs in the order of the recorded commands on every device type, with one exception. On Vulkan, two consecutive uploads into one buffer with no other use of it between them are not ordered, so the bytes where their ranges overlap are undefined (RKB-20). The crate does not refuse such an upload, as Hard Rule 14 of `AGENTS.md` requires, and its documentation states the limit.

`ICommandEncoder::clearBuffer` would set a range to zero without staging memory. It takes its range by value, so it needs a generated wrapper function (Section 6.5 of `docs/design/slang-rhi-sys.md`), and `upload_buffer` serves every value, so the crate leaves it out.

Unit tests cover each refusal, an accepted upload, and an error of slang-rhi against the fake of `ICommandEncoder` (Section 10.2). The `gpu` tests sit in the module `gpu/upload.rs`, and the tests of the CPU and CUDA devices call its functions for these three cases, which therefore run on every device type:

- An upload into a part of a buffer leaves the other bytes unchanged, and a change of `data` after the call does not reach the buffer.
- Two uploads and the dispatches around them in one encoder apply in their order.
- An upload reaches a later dispatch after the program drops the buffer before the submission.

On Vulkan and D3D12, the tests also check that an encoder keeps working after it refuses an empty upload, and that a buffer of another device, without `COPY_DESTINATION`, or in `Upload` memory is refused.

### 11.8. Cooperative Vectors and Device Addresses for M17

`slango` needs the matrices of cooperative vectors, the address of a buffer as a parameter, and the experimental features of Slang (Sections 6.9, 7.13, 8.6, and 9.15 of `docs/design/slango.md`). The bindings hold every method that this section calls, so `slang-rhi-sys` does not change. Sections 11.8.1 and 11.8.2 belong to the code step for cooperative vectors, and Sections 11.8.3 and 11.8.4 to the step for `slang.neural` (Section 15.20 of the architecture design).

#### 11.8.1. The Feature and Its Combinations

RHI-50. `DeviceInfo` MUST offer `cooperative_vectors(&self) -> bool`, which is true only for a Vulkan device whose `hasFeature(Feature::CooperativeVector)` is true, and `cooperative_vector_training(&self) -> bool`, which is true only when the first is true and the capabilities of the device hold `spvCooperativeVectorTrainingNV`. Every call of this section and of Section 11.8.2 MUST fail with the kind `Unsupported` before any native call when `cooperative_vectors` is false.

CUDA reports the feature and runs only loops, with silent wrong values for the optimal layouts, so the crate takes the feature as absent there (Section 3.3). The crate does not refuse a kernel that uses cooperative vectors on CUDA or the CPU. Slang decides whether it compiles there (Section 3.15 of `docs/design/slango.md`), and one that compiles runs as an ordinary kernel.

RHI-51. `Device::cooperative_vector_properties(&self) -> Result<Vec<CooperativeVectorProperties>>` MUST return the combinations of `IDevice::getCooperativeVectorProperties`, through the two calls that first read the count and then fill the list. `CooperativeVectorProperties` MUST have the fields `input_type`, `input_interpretation`, `matrix_interpretation`, `bias_interpretation`, and `result_type`, each a `CooperativeVectorComponentType`, and `transpose: bool`, and MUST be `#[non_exhaustive]`.

`CooperativeVectorComponentType` mirrors the 15 enumerators of slang-rhi (`include/slang-rhi.h:2634-2651`) under their names, and `CooperativeVectorMatrixLayout` mirrors `RowMajor`, `ColumnMajor`, `InferencingOptimal`, and `TrainingOptimal`. The list leaves out a combination with a component type that the recorded slang-rhi does not list, and the documentation of the method says so. A program cannot name such a type, and one new type of a driver would otherwise hide every other combination.

The crate does not compare a shader with the list. Slang reports the combinations that the code of a kernel uses, and `slango` compares them before it creates a pipeline (SLO-83 of `docs/design/slango.md`). A check here would need the metadata of code that slang-rhi generates itself, which costs a second generation in every creation of a pipeline.

`create_compute_pipeline` and the other creations of a pipeline document that a combination outside the list is not valid use of Vulkan and can end the process.

#### 11.8.2. Matrices and Their Conversion

`CooperativeVectorMatrixDesc` describes one matrix in a buffer or a slice of bytes:

```rust
pub struct CooperativeVectorMatrixDesc { /* private fields */ }

impl CooperativeVectorMatrixDesc {
    pub fn new(
        rows: u32,
        columns: u32,
        component_type: CooperativeVectorComponentType,
        layout: CooperativeVectorMatrixLayout,
    ) -> Self;
    pub fn with_offset(self, offset: u64) -> Self;
    pub fn with_stride(self, stride: u64) -> Self;
}

pub struct CooperativeVectorConversionDesc {
    pub destination: CooperativeVectorMatrixDesc,
    pub source: CooperativeVectorMatrixDesc,
}

impl Device {
    pub fn cooperative_vector_matrix_size(&self, matrix: &CooperativeVectorMatrixDesc) -> Result<u64>;
    pub fn convert_cooperative_vector_matrix(
        &self,
        destination: &mut [u8],
        source: &[u8],
        matrix: &CooperativeVectorConversionDesc,
    ) -> Result<()>;
}

impl CommandEncoder {
    pub fn convert_cooperative_vector_matrices(
        &mut self,
        destination: &Buffer,
        source: &Buffer,
        matrices: &[CooperativeVectorConversionDesc],
    ) -> Result<()>;
}
```

Each `CooperativeVectorConversionDesc` describes one matrix in `destination` and the one in `source` that it is converted from, for the conversion on the host and for the one in an encoder. A program builds it with a struct literal, whose field names keep the two descriptors of one type apart, so the struct is not `#[non_exhaustive]`.

The offset is 0 by default. The stride is that of a row in `RowMajor` and of a column in `ColumnMajor`, and by default it is the length of that row or column without padding.

RHI-52. The three calls MUST fail with the kind `InvalidArgument` before the native call in these cases:

- A count of rows or columns is outside 1 to 128.
- A stride is given for an optimal layout, or the stride of another layout is below the length of its row or column or not a multiple of the size of a component.
- The stride times the count of rows or columns overflows, because slang-rhi hands the stride on without a check.
- The layout is `RowMajor` or `ColumnMajor` and the component type is `FloatE4M3` or `FloatE5M2`.
- The component type is neither `Float32` nor the matrix interpretation of an entry of RHI-51, in any layout.

The last check applies to the size as well, because slang-rhi asks Vulkan for it through the conversion call (Section 3.3). Vulkan states that rule for the optimal layouts, and the crate applies it to every layout.

`cooperative_vector_matrix_size` MUST return the size that `IDevice::getCooperativeVectorMatrixSize` gives, and the two conversions MUST fill the field `size` of each native descriptor from the same call. A size of 0 MUST fail with the kind `Failed`.

The bound of 128 is that of the debug device of slang-rhi, because slang-rhi does not report the largest number of components of the device (REQ-3 of `docs/upstream-reports.md`).

RHI-53. Both conversions MUST also fail with the kind `InvalidArgument` in these cases:

- The two matrices of a conversion differ in their rows or columns.
- Their component types differ, and the pair is not one of `Float32` or `Float16` with a floating-point type of lower precision.
- A matrix does not fit into its slice or buffer from its offset, computed with checked arithmetic.

`Device::convert_cooperative_vector_matrix` MUST pass slang-rhi a pointer that comes from a mutable destination descriptor, because the driver writes the field `size` through it (Section 3.3).

`CommandEncoder::convert_cooperative_vector_matrices` MUST also refuse these with the kind `InvalidArgument`:

- An empty list, a buffer of another device, or one buffer as both source and destination.
- A destination without the usage `UNORDERED_ACCESS`, or a source without `SHADER_RESOURCE`, which are the states that slang-rhi puts them in.
- A matrix whose device address plus offset is not a multiple of 64, or whose offset is not.
- Two destination ranges that overlap, or two source ranges that do.

Vulkan forbids an overlap of any memory that the conversions of one command access (Section 3.3). Read literally, the rule also covers two matrices that the command only reads, so the crate refuses them. A caller that wants one matrix in two layouts records two calls.

The encoder MUST read each device address through the check of the capability that RHI-54 states. A device address of 0 MUST fail with the kind `Failed`. The crate keeps no reference of its own to the two buffers, as for `upload_buffer`, because slang-rhi retains both when it records the command (`src/command-list.cpp:350-353`).

Vulkan requires both addresses to be multiples of 64 bytes, and no message shows a breach (Section 3.3), so the encoder checks them although a driver may accept less. The host conversion takes any offset. With the debug device on, slang-rhi refuses a host offset that is not a multiple of 64 for an optimal layout, which was read and not run. The refusal of one buffer on both sides is stricter than Vulkan, which allows ranges that do not overlap, because slang-rhi puts one buffer into two states for one command.

On Vulkan, the barriers of slang-rhi do not order a conversion with the dispatches around it (RKB-18). The crate records no barrier of its own for it, as Hard Rule 14 of `AGENTS.md` requires. The probes met no wrong value (Section 3.3).

#### 11.8.3. The Address of a Buffer

RHI-54. `ShaderObject::set_buffer_address(&mut self, offset: ShaderOffset, buffer: &Buffer, byte_offset: u64) -> Result<()>` MUST write the device address of the buffer plus the byte offset into a parameter that reflection shows as a pointer, as 8 bytes, through the same native call as `set_data`. It fails with `Failed` when slang-rhi returns no layout for the object. It MUST then fail in these cases before that call, checked in this order:

1. With `InvalidArgument` when the buffer belongs to another device or lacks the usage `UNORDERED_ACCESS`.
2. With `Unsupported` on a D3D12 device, for which Slang compiles no pointers.
3. With `InvalidArgument` when the parameter is not a pointer. A `uint64_t`, a `uint2`, a resource, and a structure of more than 8 bytes are refused. So is a pointer in an array, also in an array of one element. A structure whose only field is a pointer is accepted, because a parameter `s` and its field `s.p` have the same `ShaderOffset`.
4. With `Unsupported` on a Vulkan device without the capability `spvPhysicalStorageBufferEXT`, before `IBuffer::getDeviceAddress` is called. slang-rhi reports the capability only with the Vulkan feature `bufferDeviceAddress`. CUDA and the CPU have addresses without it.
5. With `Unsupported` when `IBuffer::getDeviceAddress` returns 0.
6. With `Unsupported` when Slang does not know the size of the pointee, on every device type. This is so when the length of an array in it is computed from a constant that the link gives, as in `float x[N * N]`.
7. With `InvalidArgument` when one whole value of the pointee does not fit the buffer after the byte offset, computed with checked arithmetic.
8. With `InvalidArgument` when the address plus the byte offset is not a multiple of the alignment of the pointee.
9. With `InvalidArgument` when the 8 bytes do not lie within the uniform data of the object, as `set_data` does.

The size and the alignment of the pointee come from reflection. Where the size is 0 or has no end, as for `void*` or an empty structure, the alignment is 16, and at least 16 bytes MUST remain after the byte offset.

On CUDA and the CPU, RHI-110 refuses a pointee whose values the generated code reads from other places. On CUDA, the code can still need a larger alignment than reflection reports for a pointee that RHI-110 accepts, such as 16 instead of 4 for a `float4*` (KB-15 of `docs/design/slang-compiler.md`). An address that passes the checks can then be misaligned for the code. The method checks the reported alignment only, as Hard Rule 14 of `AGENTS.md` requires, and its documentation states the limit.

On CUDA and the CPU, the reported size leaves out the padding at the end of a structure, so the size check accepts a buffer that ends before the padding of the last value. For `struct Tail { float x; uint8_t y; }`, Slang reports 5 bytes and the code uses 8. By a reading, which was not run, a shader that copies the whole structure then reads up to 3 bytes past the buffer. The documentation of the method asks the program to leave room for the padding.

The method works on the shader objects of compute, render, and ray tracing passes.

The encoder of the pass MUST keep a reference to the buffer until the submission, in the same record that keeps a bound acceleration structure (RHI-36).

The usage `UNORDERED_ACCESS` is required for every address, because the type of a pointer does not say whether the shader writes through it.

A shader can read and write past the end of the buffer through a pointer, and no feature of the device bounds that access. Shader source is trusted input (Hard Rule 14 of `AGENTS.md`), so the method is safe to call, and its documentation states that the shader MUST stay within the buffer. This is the same trust that the crate places in the bounds of a structured buffer on CUDA and the CPU.

RHI-55. `CommandEncoder::global_barrier(&mut self)` MUST record `ICommandEncoder::globalBarrier`. The documentation of `set_buffer_address` MUST state that slang-rhi orders no access by address with the commands before and after it, and that a program records a global barrier between a pass that writes through an address and a command that reads the data, and between a command that writes a buffer and a pass that reads it by address.

The barrier is a call that the caller of slang-rhi owes for a buffer that it does not bind, so it is no guard against a defect. On Vulkan, it does not cover a write by address after any earlier write of the same bytes (RKB-19), which the crate documents and does not guard against. The method takes no buffer, because slang-rhi offers no barrier for a buffer that it does not track.

#### 11.8.4. The Experimental Features of Slang

RHI-56. `create_slang_session` (RHI-30) MUST set the option `CompilerOptionName::ExperimentalFeature` of the session when `CompileSessionDesc::with_experimental_features(true)` was called. The setting is off by default.

The option is the one departure of a compile session from the settings of the device session. It lets a program import a module that Slang marks as experimental, such as `slang.neural`, and slang-rhi generates the code of the program from its own session, so the code gets the option as well (Section 11.1).

#### 11.8.5. Errors, Structure, and Tests

`Operation` gains `GetCooperativeVectorProperties`, `GetCooperativeVectorMatrixSize`, `ConvertCooperativeVectorMatrix`, and `SetBufferAddress`. The types and calls of Sections 11.8.1 and 11.8.2 sit in a new private module `cooperative_vector`, a wrapper module under RHI-2, and the others in the modules `shader_object`, `command`, and `compile_session`.

The unit tests cover the checks of RHI-52 to RHI-54 through pure functions that take the values of the device, and the reference that the encoder keeps for RHI-54, also that a refusal keeps none. They also cover the refusal of addresses in `set_data`, the pointee without a size or with an unknown one, and the elements of an array that a range of bytes overlaps. They run under Miri.

A pure function decides what a device reports for RHI-50 from its device type, the feature, and the capability of training. Its unit test covers Vulkan, CUDA, and D3D12, because no device of the tests has cooperative vectors without their training.

The unit tests do not check the references of a conversion, because slang-rhi keeps them and the fake does not. The `gpu` tests cover the refusals of RHI-50 and the native calls on `IDevice`, which the fake does not model.

RHI-57. Every `gpu` test that needs cooperative vectors MUST take its device through one helper of the test binary, `cooperative_vector_device` in `common.rs`, which skips the test under ARCH-40 of the architecture design when `DeviceInfo::cooperative_vectors` is false, and fails it instead when `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` holds `1`. The helper MUST fail the test when no adapter is found or the device does not open.

The tests of cooperative vectors sit in `gpu/cooperative_vector.rs` and cover these:

- The list of RHI-51, which holds the combination that is `Float16` throughout.
- A `Float16` matrix that the host converts from `RowMajor` into each optimal layout, that a kernel multiplies with a vector, and that the host converts back.
- The same matrix converted in a command encoder, with the same bytes as the host conversion, and a `Float32` matrix in `RowMajor` converted to `Float16` in `TrainingOptimal` and back in one submission.
- Two matrices in one call at offsets of 64 bytes.
- A host conversion into `ColumnMajor` at an offset of 2 bytes with a stride, which leaves the bytes around the matrix unchanged.
- The refusal of a component type that the device does not list by the size, and of a slice that is too short by the host conversion.
- The refusal by an encoder of an empty list, of a matrix past its buffer, of an offset that is not a multiple of 64, and of overlapping destinations and overlapping sources. The encoder stays usable.

The two tests of refusals compare the reason of each error with the expected text.

These tests need no cooperative vectors and never skip for lack of them:

- The refusal of every call of Sections 11.8.1 and 11.8.2 with `Unsupported`, on each adapter of the platform without the feature, on the CPU, and on CUDA.
- A kernel that writes one buffer from another through two addresses, one with a byte offset and one in a nested structure that `offset_of` finds by its path, with a global barrier between two passes, on Vulkan, CUDA, and the CPU.
- On Vulkan, CUDA, and the CPU, the refusal by `set_data` of bytes that cover a pointer, a part of one, a pointer in a structure or an array, or a buffer, while the bytes before a pointer and a plain field beside it are written.
- Unit tests of the module `lookup`, which find an address in the bytes of a `TensorView` for CUDA, also inside a structure, and none in the bytes after it or in an empty structure of the user.
- On the same devices, the refusal by `set_buffer_address` of a `uint2`, a structure with another field beside its pointer, an array of structures, an array of one pointer, and a buffer parameter, of a misaligned offset, and of an offset that leaves no room for one value, also for a `float3*` and a `void*`, and of a pointer to a structure of an unknown size. The tests also set a structure whose only field is a pointer, by its own name and by the path of the field.
- The refusal of an address on D3D12, after which the pass stays usable.
- A module marked `[ExperimentalModule]` that loads only in a session of RHI-56.

### 11.10. Textures for M20

A renderer writes high dynamic range images from a compute kernel and samples textures of several shapes with mip levels. This section adds the shapes, formats, views, read-write parameters, and sampler settings for that. All of it is additive to version 1.0.0. This document has no Section 11.9.

#### 11.10.1. Facts of the Recorded slang-rhi

This section is non-normative. Its facts were read in the source and not run, except where an item names a probe or a test. Its line numbers are those of the recorded slang-rhi, or of the recorded Slang where it says so.

Creation:

- `TextureDesc` holds a type, a size, `arrayLength`, and `mipCount`, whose default is 1. `getLayerCount` multiplies `arrayLength` by 6 for a cube (`include/slang-rhi.h:1066-1122`). `kAllMips` as the count becomes a full chain (`src/resource-desc-utils.cpp:33-78`).
- The Vulkan backend creates a 3D image, and a cube image with the flag for cube views, and passes the mip count and the layer count to the driver unchecked (`src/vulkan/vk-texture.cpp:17-67`).
- The initial data is an array of `SubresourceData`, one for each mip level of each layer, at the index of the mip level plus the layer times the mip count (`include/slang-rhi.h:947-990`). A null array leaves the contents undefined on Vulkan (Section 11.2).
- `uploadTextureData` takes its range, offset, and extent by value (`include/slang-rhi.h:2891-2898`). It copies the rows into staging memory during the call (`src/command-buffer.cpp:577-682`) and requires the state `CopyDestination` (`src/vulkan/vk-command.cpp:517-574`).

Views and states:

- `resolveSubresourceRange` clamps a range that runs past the texture without an error (`src/rhi-shared.cpp:199-207`). A view holds a reference to its texture (`src/rhi-shared.cpp:300-329`).
- The Vulkan backend takes the type of a view from the type of the texture (`src/vulkan/vk-texture.cpp:190-216`), so a view of one layer of a 2D array is still an array. A view that the driver refuses fails an assertion, which aborts the process (`:231-232`).
- A binding moves the subresources of its view to the state that the parameter needs, one binding after another (`src/vulkan/vk-command.cpp:1742-1758`). `setTextureState` also moves every later layer of the mip levels of the view (`src/state-tracking.h:60-128`, RKB-110).
- The D3D12 backend gives a view for a read-write parameter only the first mip level of its range (`src/d3d12/d3d12-texture.cpp:165-230`). The CUDA backend does the same and ignores the layers of the range (`src/cuda/cuda-texture.cpp:242-260`, RKB-113).
- The CUDA backend creates a 2D texture of one mip level with `cuArrayCreate`, which takes no flags (`src/cuda/cuda-texture.cpp:346-354`), so a fix of RKB-114 needs another call for this shape.
- The section "Surface Memory" of the CUDA C Programming Guide 12.6 [CUDA-GUIDE] says that a CUDA array created with the flag `cudaArraySurfaceLoadStore` can be read and written through a surface object. That flag belongs to the runtime API, and `CUDA_ARRAY3D_SURFACE_LDST` is its counterpart in the driver API, which slang-rhi calls. The reference of `cuSurfObjectCreate` asks only for a valid array handle, and that of `cuArray3DCreate` names the flag for surface references only.
- On CUDA, a failure to create a surface object or a texture object aborts the process (`src/cuda/cuda-texture.cpp:236-238`, `:258`). RKB-118 is such a failure.
- The CUDA backend describes a view of a part of a texture with the view format of its format table. That is a format of integers for every normalized format that the backend supports, except the block-compressed ones (`src/cuda/cuda-texture.cpp:23-119`, `:230-238`). Floating-point formats get a floating-point view format. A kernel still read views of layers of normalized formats correctly in the probes of 2026-12-26 in this section.
- The CUDA backend uses a sampler only for a texture that is combined with one (`src/cuda/cuda-shader-object.cpp:65-72`). A shader reads every other texture with the settings of the sampler in the description of the texture, as slang-rhi documents for that field (`include/slang-rhi.h:1097-1103`), and not with those of the sampler that it names. A texture without a sampler in its description gets linear filters, repeating coordinates, and a largest level of detail of 0 (`src/cuda/cuda-texture.cpp:276-290`, RKB-117).

Probes outside the test suite gave these results on CUDA on 2026-12-25, on an NVIDIA GeForce RTX 4070 Laptop GPU. Only the first went through slang-rhi, and the others called the driver API directly:

- A kernel wrote an `RWTexture2D<float4>` on an `RGBA32Float` texture of 5 by 3 texels, and another read and changed it. Every texel was right when read back, and no error occurred, in spite of RKB-114.
- A texture object for `R32Uint` with a linear filter and `CU_TRSF_READ_AS_INTEGER` was created, and it fetched 4 texels exactly.
- A view of layer 1 of an `R32Float` array of 3 layers was created. The layers 0, 1, and 2 of the view all gave the value of layer 1.
- A view of a normalized RGBA8 array with a view format of integers was created. It was not sampled.
- With a largest level of detail of 0, as slang-rhi sets it, a texture whose three mip levels hold 10, 20, and 30 gave 10 for each level.

Through slang-rhi on CUDA, these facts hold on the same GPU, by the tests and by probes of 2026-12-26:

- An upload into a 3D texture with several slices gives every texel right when read back.
- A kernel reads every format of integers of the crate exactly, in every shape. It uses `Load`, or samples at the texel centres for a cube, because Slang rejects `Load` of a cube for CUDA. For 2D textures of the three formats that the row of RKB-119 names, samples at the texel centres are exact as well.
- A kernel reads views of one layer and of a range of layers correctly in every format that CUDA offers, and views of whole cubes of a cube array in every format that was tried. For floating-point and normalized formats, linear filtering through a view of layers gives the same values as through the whole array.
- After an upload into an existing texture, a kernel reads the new values through the texture and through its views, also through a view that it read before.
- The shaders of a ray tracing pipeline of OptiX read textures of integers and views of layers correctly.
- The `SamplerState` of a shader has no effect on textures of floating-point and normalized formats. The row of RKB-119 states what a sample of a texture of integers gives.

Formats and limits:

- `getFormatSupport` on Vulkan reads the features of optimal tiling and asks for an image of two dimensions only (`src/vulkan/vk-device.cpp:1935-2026`). It adds the features of texel buffers to `ShaderLoad`, `ShaderUavLoad`, and `ShaderUavStore` (`:2004-2014`), so these three can be set for a format that supports them only in a buffer.
- The CUDA backend has no array format for `Bgra8Unorm`, `Bgra8UnormSrgb`, and `R11G11B10Float` (`src/cuda/cuda-texture.cpp:43-44`, `:91`). It reports no `RenderTarget`, `Blendable`, or `DepthStencil` for any format (`src/cuda/cuda-device.cpp:363-379`).
- `DeviceLimits` holds `maxTextureDimension3D`, `maxTextureDimensionCube`, and `maxTextureLayers` (`include/slang-rhi.h:3461-3475`). They come from the driver on Vulkan (`src/vulkan/vk-device.cpp:1821-1825`) and are constants on D3D12 (`src/d3d12/d3d12-device.cpp:798-802`).
- Slang writes the image format of a read-write parameter from its `[format(...)]` attribute (`source/slang/ir-passes/slang-ir-resolve-texture-format.cpp:40-76` of Slang). Without the attribute, it uses the format that the type of the parameter names as an argument.
- When a parameter has neither and its elements are `half` or integers of at most 32 bits with 1, 2, or 4 components, Slang adds the attribute itself, with a format of the same type and count of components, such as `rgba32ui` for `uint4`. For integers of 64 bits, it does so only with 1 component. It adds none for 3 components, such as those of `uint3` (`source/slang/semantic-checking/slang-check-decl.cpp:2475-2678` of Slang). It also adds none for a field of a generic structure whose elements are a parameter of the structure, such as `RWTexture2D<T>`, whatever type the program gives for `T`.
- When a parameter still has no format and its elements have the modifier `unorm` or `snorm`, the generator derives a format of 8 bits for each component, with 4 components in place of 3. It writes `Unknown` for every other parameter without a format, such as one with `float4` or `uint3` elements (`source/slang/emission/slang-emit-spirv.cpp:3345-3398` of Slang). `Unknown` makes the shader need the capabilities `StorageImageReadWithoutFormat` and `StorageImageWriteWithoutFormat` (`:3444-3451`).
- The `gpu` test `slang_writes_the_declared_image_format_and_the_unknown_one_without_a_declaration` reads the formats in the generated SPIR-V for `float`, `half`, and integers of 8, 16, and 32 bits with 1 to 4 components, for integers of 64 bits with 1 component, for `unorm float4` and `snorm float4`, and for `float4` with `[format("rgba16f")]`. The test `a_field_of_a_generic_structure_has_no_format_and_takes_each_format_of_its_elements` reads `Unknown` for a generic field with `uint4` elements. Both passed on lavapipe on 2026-12-25 and confirm the other entries of this list for these elements. Two statements were only read in the source of Slang, and no test covers them. They are the formats of `unorm` and `snorm` elements with 1 to 3 components, and that Slang adds no format for integers of 64 bits with more than 1 component.
- Reflection reports the format of the attribute, including one that Slang added, and the format that the type names as an argument. It does not report the format that the generator derives. The full name of the type shows the modifier, also through a `typedef`, as in `RWTexture2D<unorm vector<float,4>>`.
- Slang also writes an image format for a texture that a shader only reads. A probe read these in the generated SPIR-V: `Rgba32ui` for `Texture2D<uint4>`, `R32ui` for `uint`, `R32i` for `int`, `Rgba16f` for `half4`, `R16f` for `half`, `Rgba8` for `unorm float4`, and `Unknown` for `float` elements and for `uint4` elements with `[format("unknown")]`. With the attribute `[format("unknown")]`, `unorm float4` still gives `Rgba8`. That `snorm` elements behave in the same way was only read in the source (`slang-emit-spirv.cpp:3345`).
- The chapter "Image Operations" of the Vulkan specification [VULKAN-IMAGE] lists "The SPIR-V Image Format is not compatible with the image view's or buffer view's format" among the cases where "the value of the texel returned is poison". It does not limit this to storage images.

Samplers:

- The Vulkan backend turns the anisotropy on when it is above 1 and passes it to the driver unchecked, and takes the range of the level of detail and the comparison from the descriptor (`src/vulkan/vk-sampler.cpp:60-143`). It never reads `mipLODBias` (RKB-111).
- slang-rhi reports neither the Vulkan feature `samplerAnisotropy` nor its limit.

#### 11.10.2. Creation and Data

RHI-60. `TextureDesc` MUST describe a texture by its `TextureDimension`, extent, count of layers, count of mip levels, `Format`, and `TextureUsage`. `create_texture` and `create_texture_with_data` MUST check these conditions before the native call and MUST fail with the kind `InvalidArgument` when one does not hold, because slang-rhi passes the values to the driver unchecked:

- Each extent is from 1 to the limit of its shape (RHI-29, RHI-67), and the count of layers is from 1 to the limit of layers.
- The count of mip levels is from 1 to that of a full chain, which is 1 plus the base-2 logarithm, rounded down, of the largest extent.
- The usage is not empty and holds no unknown bit.
- A depth format has the shape `D2`, one mip level, and the usage `DEPTH_STENCIL`, and beside it at most `SHADER_RESOURCE`.
- A colour format has no `DEPTH_STENCIL`.
- A texture with `RENDER_TARGET` has a format of floating-point or normalized numbers and the shape `D2` or `D2Array`, which are the shapes that a pass can draw into (RHI-65).

The crate MUST pass the count of mip levels to slang-rhi explicitly and never as `kAllMips`, so that the texture has the count that its getter returns.

These constructors create a descriptor with one mip level, and two methods change the count:

| Constructor or method | Texture |
| --- | --- |
| `new([width, height], format, usage)` | A 2D texture |
| `new_2d_array([width, height], layers, format, usage)` | A 2D array |
| `new_3d([width, height, depth], format, usage)` | A 3D texture |
| `new_cube(edge, format, usage)` | A cube of 6 layers |
| `new_cube_array(edge, cubes, format, usage)` | An array of cubes with 6 layers each |
| `with_mip_count(n)` | The same texture with `n` mip levels |
| `with_full_mip_chain()` | The same texture with every mip level down to one texel |

`TextureDimension` is a `#[non_exhaustive]` enumeration of `D2`, `D2Array`, `D3`, `Cube`, and `CubeArray`. It mirrors the C++ `TextureType` and not the C++ `TextureDimension`, which does not tell an array from a single texture. `TextureDesc` stays `Copy`, `Eq`, and `Hash`.

A depth texture has one shape and one mip level because no call of the crate could fill another one. A colour target of integers would need clear values and blending of its own, which no user needs.

`Texture` MUST offer `dimension`, `extent`, which returns `[u32; 3]`, `layer_count`, which counts 6 for each cube, `mip_count`, and `mip_extent(mip) -> Option<[u32; 3]>`, so that a program can compute the length of its data. `size` keeps returning the width and the height. Each extent of a mip level is the extent of the texture shifted right by the level, and at least 1. An extent has the depth 1 unless the texture is `D3`.

`TextureUsage` gains `UNORDERED_ACCESS`, whose value is `1 << 1`. `Format` gains these variants:

| Numeric kind | Formats |
| --- | --- |
| Normalized | `R8Unorm`, `Rg8Unorm` |
| Floating point | `R16Float`, `Rg16Float`, `Rgba16Float`, `R32Float`, `Rg32Float`, `Rgba32Float`, `R11G11B10Float` |
| Unsigned integer | `R8Uint`, `Rgba8Uint`, `R16Uint`, `R32Uint`, `Rg32Uint`, `Rgba32Uint` |
| Signed integer | `R32Sint`, `Rgba32Sint` |

The block-compressed formats are the last step of the milestone, and the milestone MAY end without them. They are `Bc1`, `Bc3`, and `Bc7`, each `Unorm` and `UnormSrgb`, `Bc4Unorm`, `Bc5Unorm`, and `Bc6hUfloat`. A texture of one takes `SHADER_RESOURCE` and the copy usages only, and the size of its data counts blocks of 4 by 4 texels, rounded up.

RHI-61. The bytes of one mip level of one layer MUST be tightly packed, with the rows from the top and, for a 3D texture, the slices from the first. Each of these calls MUST fail with the kind `InvalidArgument` before the native call when a length, computed with checked arithmetic, is wrong, because native code would otherwise read or write out of bounds:

- `Device::create_texture(desc, Some(bytes))` takes the data of a texture with one mip level and one layer, which for a 3D texture is all of its slices.
- `Device::create_texture_with_data(&self, desc: &TextureDesc, data: &[&[u8]]) -> Result<Texture>` takes one slice for each subresource, at the index of the mip level plus the layer times the mip count.
- `Device::read_texture_level(&self, texture: &Texture, mip: u32, layer: u32, out: &mut [u8]) -> Result<()>` reads one mip level of one layer and otherwise follows RHI-28. `read_texture` reads mip level 0 of layer 0.
- `CommandEncoder::upload_texture(&mut self, texture: &Texture, mip: u32, layer: u32, data: &[u8]) -> Result<()>` records a copy into one mip level of one layer through the wrapper function of `uploadTextureData` (RSYS-35 of the sys design). It MUST also check that the texture belongs to the device and has a colour format and `COPY_DESTINATION`.

The mip level and the layer MUST exist, or the call fails with the same kind. A depth format takes no data and gives none.

slang-rhi copies the data during the call, so the borrow of `data` ends with it. On Vulkan, slang-rhi records no barrier between two consecutive uploads into the same mip level and layer, for the reason that RKB-20 gives for a buffer, so the result of the two is undefined. The crate does not guard against it, and its documentation states the limit.

#### 11.10.3. Views and Binding

RHI-62. `Texture::view(&self, desc: &TextureViewDesc) -> Result<TextureView>` MUST check that the ranges of mip levels and layers are not empty and lie inside the texture, that a view of a `Cube` holds its 6 layers, that a view of a `CubeArray` starts at a multiple of 6 and holds a multiple of 6 layers, and that a view of a 3D texture names the layer 0 only. It MUST fail with the kind `InvalidArgument` otherwise. slang-rhi would clamp a range past the end, and the view would then hold other subresources than the program asked for. slang-rhi documents that the first layer and the count of layers of a range of a cube should be multiples of 6 (`include/slang-rhi.h:923-929`), so a view of one face breaks the contract of its interface. The conditions on the layers of a cube follow that contract and are not a guard against RKB-112. On CUDA, the call also refuses the view that the CUDA table of RHI-66 names.

`TextureViewDesc::new()` covers the whole texture, and `with_mips(Range<u32>)` and `with_layers(Range<u32>)` narrow it. A view keeps the shape and the format of its texture. One layer of a 2D array is therefore still an array and does not bind to a `Texture2D`. `TextureView` is `Clone`, holds its `Texture`, and is neither `Send` nor `Sync` (RHI-13).

RHI-63. `ShaderObject::set_texture` MUST bind the default view of a texture, and `ShaderObject::set_texture_view(&mut self, offset: ShaderOffset, view: &TextureView) -> Result<()>` the given view, to a read-only or a read-write texture parameter. Both MUST make the checks of RHI-25 and MUST also check these conditions:

- The shape of the parameter is that of the texture, as the table of this section states.
- The elements of the parameter are floating-point numbers of 16 or 32 bits or integers of 32 bits, and their numeric kind, which is floating point, unsigned integer, or signed integer, is that of the format. A normalized format and a depth format read as floating point.
- A texture for a read-only parameter has `SHADER_RESOURCE`, and one for a read-write parameter has `UNORDERED_ACCESS`.
- A view for a read-write parameter holds exactly one mip level.
- When a read-write parameter has a format, the texture has the same one. The format of the parameter is that of its `[format(...)]` attribute, which the program writes or Slang adds. Without the attribute, it is the format that the type of the parameter names as an argument. Without either, elements with `unorm` or `snorm` give the format that Slang derives for them (Section 11.10.1).
- When a read-only parameter with integer elements has a format by the same rule, the texture has the same one, because a read through another format gives a poison value on Vulkan (Section 11.10.1). Such a parameter with `[format("unknown")]` has no format. The same attribute removes the format of `half` elements, but not that of `unorm` and `snorm` elements (Section 11.10.1).

A check that fails MUST give the kind `InvalidArgument`, because a view that does not match its parameter breaks valid use of the graphics API (Section 11.2). When the reflection of Slang does not tell the format of a read-write parameter or of a read-only parameter with integer elements, both setters MUST fail with the same kind, because the crate could otherwise accept a texture of another format.

The setters MUST NOT refuse a texture for the format of a read-only parameter with floating-point elements, because that could stop a program that runs with version 1.0.0. This includes `half`, `unorm`, and `snorm` elements, for the reason that Section 9.1 gives.

The crate asks Slang for the declared format only for a read-write parameter and for a read-only parameter with integer elements, because no check uses the format of any other parameter.

Reflection does not tell the format when the element of a `ParameterBlock` or a `ConstantBuffer` is itself such a texture or an array of them, such as `ParameterBlock<RWTexture2D<float4>>`, because the texture then has no variable (KB-45 of `docs/design/slang-compiler.md`). Both setters therefore refuse it on the object of the block. The way around it is a block whose element is a structure that has the texture as a field.

A block whose element is itself a read-only texture with floating-point elements works. The program passes the offset of the block in its parent to `set_texture` on the object of the block, because `find_offset` on that object gives no offset. This works only when the binding range index of that offset is 0, which is the index of the texture in the block.

The error for a format MUST name the parameter and the `[format(...)]` attribute to add for the texture, such as `[format("rgba16f")]`, because the program cannot see a format that Slang added or derived in its own source.

| `TextureDimension` | Read-only parameter | Read-write parameter |
| --- | --- | --- |
| `D2` | `Texture2D` | `RWTexture2D` |
| `D2Array` | `Texture2DArray` | `RWTexture2DArray` |
| `D3` | `Texture3D` | `RWTexture3D` |
| `Cube` | `TextureCube` | None |
| `CubeArray` | `TextureCubeArray` | None |

Slang has no read-write cube texture, so a cube never binds to a read-write parameter.

D3D12 uses only the first mip level of a view for a read-write parameter, so the crate refuses a view with several on every device type. Whether Vulkan has such a rule is not confirmed (RHA-32).

For a read-write parameter with `unorm` or `snorm` elements and neither an attribute nor a format argument, the crate reads the modifier from the full name of the type and treats the format in this table as declared:

| Components | `unorm` | `snorm` |
| --- | --- | --- |
| 1 | `r8` | `r8_snorm` |
| 2 | `rg8` | `rg8_snorm` |
| 3 or 4 | `rgba8` | `rgba8_snorm` |

A read-write parameter with `unorm float4` elements therefore takes a texture of `Rgba8Unorm` and refuses one of `Rgba32Float`, because another format is not valid use of Vulkan. `Format` has no `snorm` format, so a read-write parameter whose format comes from `snorm` elements takes no texture of the crate.

A parameter that has no format, such as one with `float4` elements and no declaration, takes a texture of any format of its numeric kind. When it is a read-write parameter, its shader needs a Vulkan device that reads and writes images without a format, which the crate does not check (Section 9.1).

#### 11.10.4. Conflicts of Access

RHI-64. After the closure of a bind has set its parameters, `bind_pipeline` of each of the three passes MUST fail with the kind `InvalidArgument` when a read-only and a read-write parameter hold a common subresource, which is one mip level of one layer of a texture, because the subresource would have to be in two states. In a render pass, `draw`, `draw_indexed`, `draw_indirect`, and `draw_indexed_indirect` MUST fail with the same kind when two parameters of any successful binds of the pass conflict in this way. The message MUST name the mip level and the layer.

One bind may read some mip levels or layers of a texture and write others, which is valid use of the graphics API. A kernel computes one mip level from the level before it in this way. Two read-write parameters may hold the same subresource, because both need the same state.

For disjoint layers of one mip level, slang-rhi can leave a layer in the wrong state, because the state that it sets for one view also reaches every later layer (RKB-110). The crate does not guard against this defect, as Hard Rule 14 of `AGENTS.md` requires, and the crate documentation states the limit (Section 12).

In a compute or ray tracing pass, the check covers one bind, because slang-rhi sets the states before each dispatch or trace. In a render pass, it covers all binds, because slang-rhi sets the states for all draws before the pass begins (`prepareSetRenderState`, `src/vulkan/vk-command.cpp:735`).

The check counts every texture that a bind set, used or not, because slang-rhi sets the state of each. It does not count a texture that a failed bind set, or one that a later setter of the same bind replaced.

The record of a bind MUST identify a binding by its shader object, its binding range, and its array index, and a shader object by the path to it from the root object with the array index of each step. The layout gives all elements of an array of constant buffers or parameter blocks one place, while slang-rhi keeps an object with its own bindings for each element. A record by the layout alone would let the texture of one element replace that of another, and the checks would miss a conflict.

For the same reason, the record MUST identify the shader object of each handle that is set, each buffer from which the shader reads handles, and each buffer that it can write (RHI-88).

A render pass keeps the textures that each successful bind left bound, by texture, mip level, and kind of access. When a bind adds its textures, the pass compares them with those that it holds and with its targets. It stores the first subresource that is both read and written, and the first that is both bound and a target. A draw reads only these stored results, so its cost does not grow with the number of earlier binds.

#### 11.10.5. Render Targets

RHI-65. A whole texture as a target of `RenderPassDesc` MUST be a `D2` texture with one mip level. `RenderPassDesc::colour_view(view: &TextureView, load)` and `with_colour_target_view(view, load)` MUST take a view of one mip level and one layer of a `D2` or `D2Array` texture as the colour target. `render_pass` MUST check this with the checks of RHI-27 and fail with the kind `InvalidArgument` otherwise, because a view of several mip levels is not a valid target.

The size of the pass is the extent of the mip level, so a depth target beside it has that size, and the viewport covers it.

The check of RHI-27 that no parameter of the pass is a target MUST compare mip levels and layers and not whole textures. A draw can then sample mip level 0 of a texture into its mip level 1, or one layer into another layer of the same mip level, which is valid use of the graphics API. The second case can meet the defect RKB-110, which the crate does not guard against (Section 11.10.4).

A cube texture is never a target. A pass draws into one layer, and a view of one face breaks the contract of slang-rhi on every device type, as RHI-62 states. RHI-60 therefore refuses `RENDER_TARGET` when a program creates a cube, as it does for a 3D texture. RHQ-37 asks for a way to draw into a face.

#### 11.10.6. Format Support and Limits

RHI-66. `Device::format_support(&self, format: Format) -> Result<FormatSupport>` MUST return the uses of the format as a set of flags of `bitflags`, taken from `getFormatSupport` as this table states:

| Flag | Bits of slang-rhi, all of which must be set | Needed by |
| --- | --- | --- |
| `SHADER_RESOURCE` | `Texture`, `ShaderLoad` | `SHADER_RESOURCE` |
| `LINEAR_FILTER` | `ShaderSample` | A sampler with a linear filter (RHI-69) |
| `RENDER_TARGET` | `RenderTarget` | `RENDER_TARGET` |
| `BLEND` | `Blendable` | `Blend::Alpha` |
| `DEPTH_STENCIL` | `DepthStencil` | `DEPTH_STENCIL` |
| `UNORDERED_ACCESS` | `Texture`, `ShaderUavLoad`, `ShaderUavStore` | `UNORDERED_ACCESS` |

`create_texture` and `create_texture_with_data` MUST fail with the kind `Unsupported`, and a message that names the format and the use, when the device lacks the flag of a usage. `create_render_pipeline` MUST do the same for its colour format and its blend. Without the check, the driver would get a format that it does not support.

Six cases differ from this rule:

- The check of `DEPTH_STENCIL` is that of RHI-23, which the crate makes on Vulkan only. On D3D12, `format_support` does not report the flag for `D32Float`, although D3D12 supports it (RKB-7).
- For a depth format, `format_support` MUST leave out `RENDER_TARGET`, `BLEND`, and `UNORDERED_ACCESS`. The D3D12 backend asks about the format through which a shader reads the depth (`src/d3d12/d3d12-device.cpp:1147`), so the answer would otherwise name uses that a depth texture does not have.
- For a format of integers, `format_support` MUST leave out `RENDER_TARGET` and `BLEND`, because RHI-60 refuses such a colour target and the answer would otherwise name uses that the texture does not have. It MUST also leave out `LINEAR_FILTER`, because a linear filter blends floating-point numbers only, and the CUDA backend sets `ShaderSample` for the formats of integers as well (`src/cuda/cuda-device.cpp:363-379`).
- For the two sRGB formats, `format_support` MUST leave out `UNORDERED_ACCESS`. Slang has no image format for them (`include/slang-image-format-defs.h` of Slang), so no `[format(...)]` attribute can declare one, and a read-write parameter with a format could never take such a texture (RHI-63). A parameter without a format could take one where the device supports the use. Leaving the use out there as well is a choice of the crate, which keeps one rule for each format.
- On a CUDA device, the crate does not ask for `RENDER_TARGET`. No format has the flag there, and no call can use such a texture as a target (RHI-46). A description with this usage therefore works on CUDA as well, if it uses nothing that the CUDA table of this section refuses.
- On a CPU device, `format_support` fails with `Unsupported`, as every call of a texture does (RHI-46).

On a CUDA device, the crate supports fewer uses of a texture than the format bits report. It MUST fail there with the kind `Unsupported` for the uses in this table, because slang-rhi returns an error for none of them. Section 11.10.1 holds the readings and the probes behind the reasons.

| Refused on CUDA | Call | Status | Reason |
| --- | --- | --- | --- |
| `UNORDERED_ACCESS`, for every format | The creation of a texture | Decided (Section 3.1) | RKB-114 |
| A view of only some of the mip levels of a `Cube` | `Texture::view` | Decided (Section 3.1) | RKB-118 |
| A comparison | `create_sampler` | A missing feature of Slang, not a guard | A kernel could not use the sampler, because Slang does not offer `SampleCmp` and `SampleCmpLevelZero` for CUDA (`source/slang/hlsl.meta.slang:3459` and `:3514` of Slang, read and not compiled) |

On CUDA, `format_support` MUST therefore leave out `UNORDERED_ACCESS` for every format, because the answer would otherwise name a use that the crate refuses.

A shader on CUDA can read a texture of integers and a view of some of the layers of a texture. For a cube array, the view covers whole cubes, as on every device type (RHI-62). It can also read every mip level of a texture and, for every shape but `Cube`, a view of some of the mip levels.

For a texture with more than one mip level on CUDA, the crate MUST put a sampler into the description that it passes to slang-rhi, because of RKB-117 (Section 3.1). The sampler has linear filters, also between mip levels, repeating coordinates, an anisotropy of 1, and a largest level of detail of 1000. The filters and the coordinates are those that slang-rhi sets without a sampler, so textures with one and with several mip levels behave alike. Section 12 states the effect on the sampler that a shader names.

The crate offers no flag for copies, because those bits are wrong on Vulkan (RKB-8). On Vulkan, `SHADER_RESOURCE` and `UNORDERED_ACCESS` can be set for a format that supports the use only in a texel buffer, and the support is that of a 2D image (Section 11.10.1). The documentation of `format_support` states both limits.

RHI-67. `DeviceInfo` MUST offer `max_texture_dimension_3d`, `max_texture_dimension_cube`, and `max_texture_layers`, each as an `Option<u32>` that follows RHI-29 and RHI-45, because the checks of RHI-60 use them. The layers of a cube array count 6 for each cube.

#### 11.10.7. Samplers

RHI-68. `SamplerDesc` MUST offer these methods, and `create_sampler` MUST fail with the kind `InvalidArgument` for a value outside the stated bounds, because slang-rhi does not check the values:

| Method | Bounds | Default |
| --- | --- | --- |
| `unsafe with_max_anisotropy(u32)` | 1 to 16 | 1 |
| `with_level_range(min: f32, max: f32)` | Both finite, 0 <= `min` <= `max`, and `min` <= 1000 | 0 to 1000 |
| `with_comparison(ComparisonFunc)` | None | No comparison |

The bound of 1000 for `min` is a guard against RKB-116, which the owner approved (Section 3.1). It applies to every device type, so that a program does not fail on Vulkan only.

`with_max_anisotropy` MUST be an `unsafe fn`. An anisotropy above 1 is valid use of Vulkan only on a device with the feature `samplerAnisotropy` and up to its limit, and slang-rhi reports neither (Section 11.10.1), so the crate cannot check them. Its `# Safety` section MUST require that every device on which the program creates a sampler from the description supports the value. The bounds of the table still give an error from `create_sampler`. RHQ-36 asks for a safe way.

A sampler with a comparison MUST use the reduction `Comparison` of slang-rhi. `set_sampler` MUST accept it only for a `SamplerComparisonState`, and any other sampler only for a `SamplerState`, and MUST fail with the kind `InvalidArgument` otherwise, because the wrong pair breaks valid use of Vulkan (Section 11.2).

`ComparisonFunc` mirrors the enumeration of slang-rhi. `SamplerDesc` stays `Copy`, `Eq`, and `Hash`, so it stores the bits of its two `f32` values in private fields.

The crate offers no bias of the level of detail, because slang-rhi ignores it on Vulkan (RKB-111). A shader can add a bias with `SampleBias`.

RHI-69. After the closure of a bind has set its parameters, `bind_pipeline` of each of the three passes MUST fail with the kind `InvalidArgument` when one of its samplers has no texture in the bind that it can validly sample:

- The bind holds a sampler with a linear filter for minification, magnification, or the mip levels, or with an anisotropy above 1. It also holds at least one texture for a read-only parameter, and the format of none of them has `LINEAR_FILTER` on the device (RHI-66).
- The bind holds a comparison sampler and at least one texture for a read-only parameter, and none of them has a depth format.

The message MUST name the setting of the sampler that no texture supports. The check counts the textures and samplers that the bind set, used or not, as RHI-64 does. RHI-87 exempts a pipeline that uses the bindless heap.

The shader decides which sampler meets which texture, and reflection does not report the pairs. Shader source is trusted input (Hard Rule 14 of `AGENTS.md`), as it is for a pointer in Section 11.8.3, so the crate refuses only a bind in which no pair can be valid. It accepts these binds:

- A mixed bind, such as a shadow map with a comparison sampler beside colour textures, or a linear sampler beside an `R32Uint` texture that the shader only loads and a texture that it filters.
- A bind of samplers without a read-only texture.

In an accepted bind, the shader MUST sample a texture through a linear sampler only when its format has `LINEAR_FILTER`, and through a comparison sampler only when its format is a depth format. Another pair is not valid use of the graphics API, and the crate does not detect it. The documentation of `set_sampler` and of the settings of `SamplerDesc` states this duty of the shader.

Slang does not refuse every wrong pair. It refuses to sample a texture of integers on D3D12, while its code for SPIR-V accepts every element type (read, `Sample` and `SampleCmp` in `source/slang/hlsl.meta.slang:3002-3122` and `:3460-3491` of Slang).

#### 11.10.8. Errors and Left-Out Parts

`Operation` gains `CreateTextureView`, `GetFormatSupport`, and `UploadTexture`. `create_texture_with_data`, `read_texture_level`, and `set_texture_view` report `CreateTexture`, `ReadTexture`, and `SetTexture`.

These parts stay out of the crate:

- Copies between textures and buffers, and clears of a texture, other than `upload_texture`. Initial data and render passes serve the same needs.
- One-dimensional textures and textures with several samples.
- Views with another format or shape than their texture.
- Read-write textures of a cube, and render targets of a cube, a 3D texture, or integers.
- Combined textures and samplers.
- The generation of mip levels, for which slang-rhi has no helper.

A `RasterizerOrderedTexture2D` binds as a read-write texture, and no test of the crate covers it.

#### 11.10.9. Tests of M20

The unit tests cover the checks of RHI-60 to RHI-69 as pure functions over numbers and flags, and run under Miri as those of RHI-11 do (RHI-16). They include the extents and lengths of each mip level, the overlap of ranges, the record of a bind, and the mapping of the format support bits. The wrapper function of `uploadTextureData` is native code, which Miri cannot run, so only the checks of `upload_texture` run there.

A unit test against the fake MUST check that a bind which reads one layer of a texture and writes another layer of the same mip level passes the check of RHI-64. The same holds for a draw that samples one layer into another (RHI-65). No `gpu` test covers these two cases, because they meet RKB-110. Another unit test checks that two read-write parameters may hold one subresource.

The unit tests of RHI-69 cover the refusal for each linear filter alone, for the anisotropy, and for a comparison sampler, each beside textures that it cannot sample. They also check that these binds are accepted: a mixed bind of each kind, samplers without a texture, and samplers beside a read-write texture alone, which the check does not count. A `gpu` test runs a mixed bind and a bind without a texture. The `gpu` tests create a sampler with an anisotropy only on an adapter that is known to support it, and the safety comment names the reason.

The `gpu` tests compare exact values on each adapter of Section 10.3:

- A compute kernel writes textures of `Rgba32Float`, `Rgba16Float`, `R11G11B10Float`, and `R32Uint` with values that the format represents exactly, and they read back equal.
- A kernel writes an `RWTexture3D`, and another writes a texture that the next dispatch samples.
- A kernel reads mip level 0 while it writes mip level 1.
- `SampleLevel` returns the known contents of each mip level, and a range of the level of detail clamps them.
- A comparison sampler, a 3D texture at its texel centres, each face of a cube by its direction, and each layer of a 2D array return the known values.
- A draw samples mip level 0 of a texture into its mip level 1.
- An upload into one mip level of one layer leaves the others unchanged.
- Each refusal of RHI-60 to RHI-69 is asserted with its kind and operation.

A test also binds textures to a parameter with `unorm float4` elements, written directly and through a `typedef`. It checks that `Rgba32Float` is refused and that `Rgba8Unorm` holds the written values. Another test does the same for a parameter that names `r16f` as an argument of its type, with `R32Float` and `R16Float`. A third test checks that the error for a format names the parameter, and that the bind succeeds with the attribute that the error names.

For a read-only parameter, a test MUST check that integer elements refuse a texture of another format than the one that Slang adds, and accept it with the declared format or `[format("unknown")]`, because a missing refusal would let the shader read poison values. It MUST also check that `unorm` or `half` elements accept a texture of another format, because a refusal would stop programs that run with version 1.0.0 (Section 9.1).

For the render pass of RHI-64, a test MUST check that a draw is refused when one bind of the pass reads a mip level of a layer that another bind writes, because a check of each bind alone would miss this conflict. It MUST also check that a replaced texture and the textures of a failed bind do not count, because the check would otherwise refuse a valid draw.

Unit tests of the record MUST check that each element of an array of blocks keeps its own textures and samplers, because a record that confuses the elements would miss a conflict (Section 11.10.4). No `gpu` test covers this, or the handles in the elements of such an array (Section 11.11.8). On Vulkan, a program that binds different textures or handles to two elements meets RKB-5, and Hard Rule 14 of `AGENTS.md` allows no test for a defect. On D3D12, such a program is not verified (Section 10.4).

On a CUDA device, a test samples a 3D texture, a 2D array, and a cube. The tests also check each refusal in the CUDA table of Section 11.10.6 and the refusal of two formats that CUDA lacks.

The tests on CUDA MUST also compare the values that a kernel reads from textures of integers and from views of one layer and of a range of layers, because slang-rhi reports no error for a wrong value. They read the views with `Load` or at the texel centres in normalized, floating-point, and integer formats. Through views of layers of a 2D array, they also sample halfway between two texels, inside the texture and across the repeating edges, in `Rgba32Float`, `Rgba8Unorm`, and `Rgba8UnormSrgb`. A test of the whole texture does not cover these reads, because slang-rhi creates a texture object of its own for a view of a part of a texture, and for a normalized format its view format is one of integers (Section 11.10.1).

For a texture with several mip levels, the tests on CUDA MUST compare the values that a kernel reads from each level of every shape, because slang-rhi reports no error when a kernel reads the wrong level (RKB-117). They also read the levels through views of some levels of a 2D texture, a 2D array, a 3D texture, and cube arrays of one cube and of two, and through a view of some cubes of a cube array.

The tests on CUDA MUST also sample a 2D texture with several mip levels halfway between two texels, also across the repeating edges, at level 0 and at level 1, because the crate itself sets the filters and the coordinates of such a texture (RHI-66). Another test samples a 2D texture between two levels, through the texture and through a view, and compares the blend. The sampler of both tests MUST have the filters `Point`, the address modes `ClampToEdge`, and a range of levels from 0 to 0, because a sampler with the settings of the texture could not show that the shader ignores it (Section 12).

A test on the adapter of the platform skips a format that the device does not support and prints the format and the adapter. The tests on CUDA skip no format. Section 15.24 of `docs/design/architecture.md` states the run under the Khronos validation layer.

### 11.11. Bindless Resources for M21

`slango` lets a shader choose among many resources through `DescriptorHandle` (Sections 6.11, 8.9, and 9.17 of `docs/design/slango.md`). This section adds the table that keeps such resources alive and in the right state, and the handles that it issues.

Version 1.0.0 took a handle as bytes from `set_data` and did not check it. The checks of this section therefore refuse a program for that version whose code uses the bindless heap (RHI-87) until it uses a table. The section `# Changes from 1.0.0` of the crate documentation MUST state what such a program has to change, because the refusals appear only at run time.

#### 11.11.1. Facts

These facts were read in the recorded Slang and slang-rhi. A probe, which the text after this list describes, confirmed only those on the layout of a handle and on the generated SPIR-V with its metadata:

- `IBuffer`, `ITextureView`, `ISampler`, and `IAccelerationStructure` each have `getDescriptorHandle`, and `ITextureView` also has `getCombinedTextureSamplerDescriptorHandle`. Each returns a `DescriptorHandle`, which holds a type and a value of 64 bits (`include/slang-rhi.h:671-695`).
- `DeviceDesc::bindless` sets the number of descriptors of the device: 1024 buffers, 1024 textures, 128 samplers, 1024 combined texture-samplers, and 128 acceleration structures by default (`include/slang-rhi.h:3587-3599`).
- On Vulkan, a device has one descriptor set for all handles, with the samplers in binding 0, the combined texture-samplers in binding 1, and the buffers, textures, and acceleration structures one after the other in binding 2. The set is partially bound and is updated after it is bound. A full range returns `SLANG_E_OUT_OF_MEMORY`, and a combined handle of a texture without a sampler returns `SLANG_FAIL` (`src/vulkan/vk-bindless-descriptor-set.cpp`).
- A resource caches its handle and frees the descriptor in its destructor. A buffer, a texture, a sampler, and an acceleration structure defer that destructor past the last submission made before their release (`CommandQueueImpl::deferDelete`). `submit` and `waitOnHost` of the queue run the deferred destructors of the submissions that the GPU has finished (`src/vulkan/vk-command.cpp:2044-2096` and `src/d3d12/d3d12-command.cpp:2093-2141`).
- The default view of a texture is destroyed with the texture. Any other view keeps its texture alive, but is destroyed at once with its last reference (`src/rhi-shared.cpp:303-338`), so its descriptor could be reused while a submission still reads it.
- `IShaderObject::setDescriptorHandle` only copies 8 bytes into the uniform data. slang-rhi neither retains nor transitions a resource that a shader reaches by a handle.
- Inside one command buffer, a resource keeps the state that an earlier pass gave it, and it returns to its default state at the end of the command buffer. `ICommandEncoder::setBufferState` and `setTextureState` queue a barrier, which the next bind of a pass commits.
- CUDA reports `Feature::Bindless`, but returns `SLANG_E_NOT_IMPLEMENTED` for the handle of a buffer and has none for a sampler. The CPU returns `SLANG_E_NOT_AVAILABLE`. D3D12 reports the feature only with resource binding tier 3 and shader model 6.6.
- Slang lays a `DescriptorHandle<T>` out as a `uint2` on Vulkan and D3D12, except that a handle of a texture or a sampler is a `uint64_t` when the target has the capability `spvBindlessTextureNV` (`source/slang/layout-and-binding/slang-type-layout.cpp:5766-5789`). Both have 8 bytes.
- For an acceleration structure, the handle of `getDescriptorHandle` fits the generated code on D3D12, where the shader indexes the descriptor heap with it. On Vulkan it does not, because Slang takes the handle as a device address (RKB-120). `IAccelerationStructure::getDeviceAddress` returns the address that `vkGetAccelerationStructureDeviceAddressKHR` gives, or 0 when the device lacks that function (`src/vulkan/vk-acceleration-structure.cpp:43-72`).
- On D3D12, slang-rhi creates one sampler heap of 2048 descriptors that the shaders see, and takes the bindless samplers from it (`src/d3d12/d3d12-device.cpp:705-713`, `src/d3d12/d3d12-bindless-descriptor-set.cpp:39`).
- `slang::IBindlessResourceMetadata::usesBindlessResourceHeap` says whether generated code reaches a resource through a handle. On the CPU and CUDA, it counts only the conversions of a handle to its resource that Slang inserts itself (`source/slang/ir-passes/slang-ir-metadata.cpp:157-190`), such as those for `*h`, an index, an implicit use, `nonuniform`, and an `Optional`. A shader that converts the handle with `bit_cast` gives `false` there (KB-63 of `docs/design/slang-compiler.md`), and Section 11.11.7 makes it a duty of the shader to avoid this.

A probe ran the reflection of `DescriptorHandle<T>` for SPIR-V in a session of a Vulkan device on the NVIDIA RTX 4070, and for DXIL with the profile `sm_6_6` in a session without a device. `T` was `Texture2D`, `StructuredBuffer<float>`, `RWStructuredBuffer<float>`, `SamplerState`, and `RaytracingAccelerationStructure`, and each gave the same results:

- Only the declared type shows a handle. The type of the layout is `vector<uint,2>`, as for a plain `uint2`. This holds for a global uniform, a `uniform` parameter of an entry point, a field of a constant buffer or of a structure in a structured buffer, the element of a structured buffer, and an array of handles as a field.
- The declared type is a structure named `DescriptorHandle` with no fields. Its generic container has one type parameter, whose concrete type is `T`. The probe found no other call that returns `T`. A structure of the user can look the same, so the crate does not identify a handle by these marks (RHI-88).
- A handle has the size 8, the stride 8, and the alignment 4, so it can lie at an offset that is not a multiple of 8. After one `uint`, it lay at the offset 4.
- An array of handles has the stride 8 and the alignment 4. In a constant buffer for DXIL, it has the stride 16 and the alignment 16.

The probe also generated SPIR-V, with these results:

- The metadata reports the use of the heap when the code uses a handle, and no use when the code only declares handles.
- Code that uses only the handle of an acceleration structure declares no descriptor heap and converts the 8 bytes with `OpConvertUToAccelerationStructureKHR`. The metadata still reports the use of the heap.
- The other handles index a heap in a descriptor set of its own, with a sampler in binding 0 and the textures and buffers in binding 2.

A second probe read the image format of `OpTypeImage` in the SPIR-V of `slangc` 2026.23.1, for textures that a shader only reads and for read-write ones:

- Behind a handle, elements of `uint4`, `int4`, `uint`, `half4`, and `float4` give the format `Unknown`. Slang adds the formats of Section 11.10.1 for integer and `half` elements only to a parameter that is a texture itself.
- Elements with the modifier `unorm` or `snorm` give a format behind a handle too, such as `Rgba8` for `unorm float4`.

A third probe declared a format for a texture behind a handle:

- `[format("rgba8ui")]` on a variable or a field of a `DescriptorHandle` type compiles and changes nothing, so the format stays `Unknown`. On the type inside the handle, it is a compile error.
- The third argument of a texture type gives its format. `DescriptorHandle<RWTexture2D<uint4, 0, 5>>` gives `R11fG11fB10f`, and reflection shows the argument.

In the element of a structured buffer, reflection and the generated SPIR-V can disagree on the offsets:

- Reflection ignores the data layout that the buffer names, such as `Std430DataLayout`, while the generated code follows it (KB-41 of `docs/design/slang-compiler.md`). For a `ConstantBuffer`, both follow it.
- Reflection ignores the attribute `[[vk::offset(...)]]` of a field, while the generated code follows it (KB-42 of that design).

The state tracking of slang-rhi adds a barrier each time a buffer or a texture is set to `UnorderedAccess`, even when it is already in that state (`src/state-tracking.h:53`, `:75`, and `:95-96`, read). The next bind of a pipeline commits it, on Vulkan and on D3D12. A dump of the API calls showed the barrier between the dispatches of two passes.

No DXIL code was generated, because Slang found no `dxcompiler` in the environment, so its metadata is known from the source only. The metadata of HLSL for `sm_6_6` gave the same answers as that of SPIR-V. Tests, not the probes, cover a structure of the user with the name `DescriptorHandle` (Section 11.11.8).

#### 11.11.2. The Feature and Its Limits

RHI-80. `DeviceInfo` MUST offer `bindless(&self) -> bool`, which is true only for a Vulkan or D3D12 device whose `hasFeature(Feature::Bindless)` is true. `Device::create_resource_table` MUST fail with the kind `Unsupported` before any native call when `bindless` is false.

On CUDA, slang-rhi does not support the feature in full, although it reports it. `getDescriptorHandle` of a buffer returns `SLANG_E_NOT_IMPLEMENTED`, with a comment that bindless buffers are not supported yet (`src/cuda/cuda-buffer.cpp:69-73`), and a sampler has no handle. A table could hold neither, so `bindless` is false there.

RHI-81. `DeviceDesc::with_bindless_limits(BindlessLimits)` MUST set every count of `DeviceDesc::bindless`. `BindlessLimits` MUST be `#[non_exhaustive]`, MUST have the counts of Section 11.11.1 as its default, and MUST offer one builder method for each count. `Device::new` MUST refuse these counts with `InvalidArgument`, and MUST name the maximum in the message when a count or a sum exceeds it:

- A count of 0.
- Counts whose sum exceeds 262144.
- On D3D12, a count of samplers above 1024, half of the sampler heap (Section 11.11.1), because the ordinary bound samplers need the other half. Combined texture-samplers do not count here, because slang-rhi takes none of them from that heap.

`BindlessLimits` MUST offer the maximum of the sum as the constant `MAX_DESCRIPTORS`, so that a program can compute its counts from it.

slang-rhi sizes its descriptor set from the counts and does not report how many descriptors the driver allows. A larger count than the driver allows is not valid use of the graphics API, so the maximums lie within what these specifications guarantee on every device:

- The section "Required Limits" of the Vulkan specification 1.4.372 requires at least 500000, with `descriptorIndexing`, for `maxUpdateAfterBindDescriptorsInAllPools` and `maxPerStageUpdateAfterBindResources`. It requires the same for each stage and each set of samplers, sampled images, storage images, storage buffers, and acceleration structures. The maximum of 262144 leaves room for the ordinary bindings of a pipeline.
- D3D12 with resource binding tier 3 guarantees 1000000 views and 2048 samplers in a heap that the shaders see.

These minimums do not cover `maxPerSetDescriptors`, which slang-rhi can exceed with its default counts (RKB-121), or the count of uniform buffers (RHQ-46). The documentation of `with_bindless_limits` MUST state both maximums, because a program that needs more cannot raise them.

The documentation of `with_acceleration_structures` MUST state that its count does not limit a table on Vulkan (RHI-82), because a user would otherwise raise it for nothing.

This illustration shows the interface of this section and the next ones:

```rust
impl BindlessLimits {
    pub const MAX_DESCRIPTORS: u32 = 262_144;

    pub fn new() -> Self;
    pub fn with_buffers(self, count: u32) -> Self;
    pub fn with_textures(self, count: u32) -> Self;
    pub fn with_samplers(self, count: u32) -> Self;
    pub fn with_combined_texture_samplers(self, count: u32) -> Self;
    pub fn with_acceleration_structures(self, count: u32) -> Self;
}

impl Device {
    pub fn create_resource_table(&self) -> Result<ResourceTable>;
    pub fn create_buffer_with_handles(
        &self,
        desc: &BufferDesc,
        data: &[u8],
        stride: u64,
        handles: &[(u64, DescriptorHandle)],
    ) -> Result<Buffer>;
}

impl ResourceTable {
    pub fn add_buffer(&mut self, buffer: &Buffer) -> Result<DescriptorHandle>;
    pub fn add_read_write_buffer(&mut self, buffer: &Buffer) -> Result<DescriptorHandle>;
    pub fn add_texture(&mut self, texture: &Texture) -> Result<DescriptorHandle>;
    pub fn add_texture_view(&mut self, view: &TextureView) -> Result<DescriptorHandle>;
    pub fn add_read_write_texture_view(&mut self, view: &TextureView) -> Result<DescriptorHandle>;
    pub fn add_sampler(&mut self, sampler: &Sampler) -> Result<DescriptorHandle>;
    pub fn add_acceleration_structure(
        &mut self,
        structure: &AccelerationStructure,
    ) -> Result<DescriptorHandle>;
}

impl DescriptorHandle {
    pub fn kind(&self) -> DescriptorHandleKind;
    pub fn to_bytes(&self) -> [u8; 8];
}

impl CommandEncoder {
    pub fn attach_resource_table(&mut self, table: &ResourceTable) -> Result<()>;
    pub fn upload_buffer_with_handles(
        &mut self,
        buffer: &Buffer,
        offset: u64,
        data: &[u8],
        stride: u64,
        handles: &[(u64, DescriptorHandle)],
    ) -> Result<()>;
}

impl ShaderObject<'_> {
    pub fn set_descriptor_handle(
        &mut self,
        offset: ShaderOffset,
        handle: &DescriptorHandle,
    ) -> Result<()>;
}
```

#### 11.11.3. The Table and Its Handles

RHI-82. A `ResourceTable` MUST keep a counted reference to each of its entries for as long as it lives, and MUST offer no way to remove one, so that a handle of a live table always names a live resource. Each method that adds an entry MUST fail with `InvalidArgument` before the native call in these cases:

- The resource belongs to another device.
- The resource lacks the usage that the matching setter requires: `SHADER_RESOURCE` for a read-only buffer (RHI-11), a texture (RHI-25), and a read-only view, and `UNORDERED_ACCESS` for a read-write buffer (RHI-11) and a read-write view (RHI-63).
- The view of `add_read_write_texture_view` does not have exactly one mip level, or its texture is a cube or a cube array, because neither binds to a read-write parameter (RHI-63).
- The buffer is already an entry of the same table with the other access, because it cannot be in both states in one pass.
- The acceleration structure is not top-level or not built (RHI-36).
- The sampler is a comparison sampler (RHI-68), because the crate offers no handle of a `SamplerComparisonState`.

`add_acceleration_structure` MUST also fail with the kind `Unsupported` on a device that has neither `RayTracing` nor `RayQuery` (RHI-31), because no shader of that device can trace the structure.

On a Vulkan device, `add_acceleration_structure` MUST put the device address of the structure into the handle and MUST NOT call `getDescriptorHandle`, because the address is the documented form of such a handle: the SPIR-V that Slang generates by default uses it as a GPU address (`docs/user-guide/03-convenience-features.md:810` of Slang). Whether the index that `getDescriptorHandle` returns there is a defect is open (RKB-120). The method MUST fail with the kind `Unsupported` when that address is 0, as `set_buffer_address` does (RHI-54). On D3D12, it calls `getDescriptorHandle`.

On Vulkan, such an entry takes no descriptor, so the count of acceleration structures does not limit it. Every other rule on an entry applies to it unchanged.

When slang-rhi returns `SLANG_E_OUT_OF_MEMORY`, the method MUST fail with the kind `OutOfMemory` and a message that names the kind of descriptor and the count of the device for it (RHI-81), because the native code alone does not say which count to raise. When the kind is that of a texture, the message MUST also name `CommandQueue::wait_on_host`, which can free the descriptors of views (RHI-84).

`add_texture` uses the default view of the texture, which covers every mip level and layer. `add_texture_view` and `add_read_write_texture_view` take a `TextureView` (RHI-62), which RHI-84 keeps past the submission.

Read-write textures stay in the safe interface, because the crate checks what the caller controls: the usage, the mip level, and the shape here, the type of the parameter in RHI-88, and the states and conflicts in RHI-85 and RHI-86.

A read-write texture behind a handle has an image format only when its type names one as an argument or its elements are `unorm` or `snorm` (Section 11.11.1). For any other texture, the shader needs the features of the device that Section 9.1 states for a read-write parameter without a format. Two unordered writes of one texel leave its value undefined, as for a bound read-write buffer.

The crate offers no handle of a combined texture-sampler. Its sampler would have to be the texture's own, set at creation, for the same reason of lifetime. A `TextureDesc` that holds a `Sampler` could no longer be `Copy`, `Eq`, `Hash`, `Send`, or `Sync`, which breaks its callers, and a shader reads the same texel through one handle of a texture and one of a sampler.

RHI-83. `DescriptorHandle` MUST be `Copy`, `Send`, and `Sync`, and MUST hold in private fields its kind, its native value, the identities of its device and its table, its index in that table, and, for a texture, its shape and format, which gives the numeric kind (RHI-63). Each identity MUST be a number that is unique in the process, because an address can be reused after the device is dropped, and so can a number that each device counts from its own start. The crate MUST offer no way to build a handle from numbers, because the checks of RHI-88 rest on the table that issued it.

`kind` returns a `DescriptorHandleKind`, which is `#[non_exhaustive]` and names the six kinds of entries of RHI-82: a read-only or read-write buffer, a read-only or read-write texture, a sampler, and an acceleration structure. `to_bytes` returns the 8 bytes that a shader reads as a `DescriptorHandle`, for the contents of a buffer. Its documentation MUST name `Device::create_buffer_with_handles` and `CommandEncoder::upload_buffer_with_handles`, because a pipeline refuses a buffer that got its handles in another way.

These two calls write data that holds handles. Each pair in `handles` is a byte offset in `data` and the handle there. Both MUST make the checks of the call without handles (RHI-8, RHI-49), and MUST fail with `InvalidArgument` before the native call in these cases:

- `stride` is 0, or does not divide the length of `data` or the offset of the upload.
- `data` for a new buffer does not cover the whole buffer.
- Two handles overlap, or one leaves its element.
- The 8 bytes of `data` at the offset of a handle are not those of the handle.
- The elements do not all have handles at the same offsets.
- A handle is of another device.

The sessions of the crate force the scalar layout (Section 3), so the element `struct { float factor; DescriptorHandle<T> value; }` has the stride 12 and its handle at the offset 4.

A `Buffer` and all its clones MUST share one record of the handles in its contents, because the bytes do not name the table that issued a handle. The record is either "none" or the stride of the element with, for each offset in the element, the set of the entries written there. An entry is the identity of its table, its index, its kind, and the shape and the format of a texture.

These rules set the record:

- `create_buffer_with_handles` sets it from its handles, and every other new buffer has the record "none".
- An upload with handles that covers the whole buffer defines a new record, with its own stride, offsets, and sets, because no earlier handle remains in the contents. The old record can be "none" or have another stride.
- An upload with handles that covers a part of the buffer adds its entries to the sets, because the other elements keep their handles. It leaves "none" as it is, because the other elements could then hold any bytes.
- An upload with handles takes effect on the record only when `CommandQueue::submit` succeeds, because the contents change only then. A bind before that sees the old record. A program therefore submits the first upload with handles into a buffer before it records a bind that reads them.
- Every other command that can write the buffer sets the record to "none" when it is recorded, even if the command buffer is never submitted. A command that lets a shader write does so whether or not the shader writes, because the crate does not see what a shader writes. The list after these rules names the commands.
- A bind that fails changes no record.
- A native submission that fails sets the record of every buffer that its commands write to "none", because part of its work can have run.
- A submission applies the effects of its commands in their order, so an upload with handles does not restore the record when a later command of the encoder overwrites the buffer. Among several encoders, the order of submission decides.
- After another write was recorded, the record stays "none" until the submission of an upload with handles that covers the whole buffer and comes after that write, in the same encoder or in a later submission.

When two uploads of one encoder overlap, the later one counts, as for `upload_buffer`. On Vulkan, slang-rhi does not order the two (RKB-20), and the crate does not guard against it. The documentation of `upload_buffer_with_handles` MUST state this limit, because the shader could read handles that no check saw.

These commands can write a buffer:

- `upload_buffer`, a conversion of matrices into the buffer, and a build of an acceleration structure or of a micromap that uses it as scratch memory.
- A bind of the buffer to a read-write parameter, in each of the three passes.
- A bind that sets the address of the buffer with `set_buffer_address`, because a pointer does not say whether the shader writes through it (RHI-54).
- A bind of a pipeline that uses the bindless heap (RHI-87), for each buffer that is a read-write entry of an attached table.

For the last case, the encoder MUST record the writes only once for the same snapshots until the next upload with handles, because a second record would change nothing.

`CommandQueue::submit` MUST fail with `InvalidArgument` before the native call when an upload with handles covers a part of a buffer and its stride or offsets differ from those of the record at that place in the order of the commands, because one record cannot describe elements of two layouts. When the record is "none", there is nothing to compare.

`upload_buffer_with_handles` MUST NOT compare the upload with the record, because an earlier command can still change the record before the submission.

Where the crate cannot tell the state of the record, it MUST take "none", because that only refuses a bind. Only `create_buffer_with_handles` and `upload_buffer_with_handles` write handles that a shader can read.

#### 11.11.4. Attachment and States

RHI-84. `CommandEncoder::attach_resource_table` MUST take a snapshot of the entries that the table holds at the call, and the snapshot MUST apply to every later pass of the encoder. The encoder MUST keep a counted reference to each entry of the snapshot until `CommandQueue::submit` has received the command buffer, in the record that keeps a bound acceleration structure (RHI-36). It MUST refuse a table of another device with `InvalidArgument`.

slang-rhi retains none of these resources, so a program that drops the table and its resources before the submission would otherwise let slang-rhi free what the submission reads. After the submission, the deferred destructors of Section 11.11.1 keep every entry but a view that is not the default one. An entry that joins the table after the call needs another call.

`CommandQueue::submit` MUST move the reference of the encoder to each such view into a list of the `Device`, which holds each view once, because slang-rhi does not defer its destruction (Section 11.11.1). It MUST do so before the native call and keep the views in the list when that call fails, because the GPU can have received a part of the work.

A successful `CommandQueue::wait_on_host` MUST empty the list, because it waits for the whole queue. No other call empties it while the device lives.

A program that never waits therefore keeps every submitted view, with its texture and its descriptor, and can run out of descriptors. The documentation of `add_texture_view` and `add_read_write_texture_view` MUST state this, or else a user cannot tell why a range is full.

The list MUST hold native references only, because a value of the crate holds a clone of the `Device`, and the two would keep each other alive.

When the last clone of the `Device` is dropped, the crate MUST wait for the queue before it releases the references of the list and the native device. When that wait fails, the crate MUST leak those references, because a leak is sound and freeing a view that the GPU may still read is not.

Each top-level acceleration structure of the snapshot MUST take part in the check of a stale structure of RHI-36 for every later pass, at the place of that pass among the commands. A later pass MUST fail with `InvalidArgument` when a build or a copy of the encoder has written such an entry, or a bottom-level structure that its state names, because a build counts only from its submission (RHI-33, RHI-36). RHI-109 gives the check of these entries against the flags of a ray tracing pipeline.

RHI-85. Before each compute, render, or ray tracing pass that follows the attachment, the encoder MUST record the state of every entry of its snapshots: `ShaderResource` for a read-only texture or buffer, and `UnorderedAccess` for a read-write one. The state of a view MUST cover the subresource range of the view, because another mip level or layer of its texture can need another state. The encoder MUST also record one global barrier (RHI-55) when an entry is an acceleration structure.

The encoder records the states for each pass, because an earlier pass can change them. A texture that a pass draws into before the attachment is therefore in the right state when a later pass reads it by its handle. The cost is one state command for each entry in each pass.

The states also order two passes that use one read-write entry, because slang-rhi adds a barrier for each such state (Section 11.11.1). Inside one pass, nothing orders two dispatches or draws that reach the entry through its handle. When a dispatch reads what an earlier one wrote to the entry, the program needs to put it into a pass of its own. The documentation of `attach_resource_table` MUST say so, because the crate cannot see such a use.

After the attachment, no pass of the encoder can draw into a subresource of an entry (RHI-86). A program draws into it before the attachment or in another encoder, and the documentation of `attach_resource_table` MUST say so, because the refusal alone does not tell the user how to avoid it.

#### 11.11.5. Conflicts and the Check of a Pipeline

RHI-86. A pass with an attached table MUST fail with `InvalidArgument` in these cases, because one resource would need two states in one pass:

- A target of the pass and an entry share a subresource, which is one mip level of one layer of a texture (RHI-64).
- A read-only entry shares a subresource with a read-write entry or a read-write parameter.
- A read-only parameter shares a subresource with a read-write entry.
- A parameter binds, with any access, a buffer that is a read-write entry.
- A parameter binds with read-write access a buffer that is a read-only entry.
- A vertex buffer, an index buffer, or the argument buffer of an indirect command is a read-write entry.
- Two attached tables hold one buffer with different access.

When a resource that a setter binds conflicts with an entry, the setter MUST refuse it. The setters are `set_texture`, `set_texture_view`, `set_buffer`, `set_vertex_buffers`, and `set_index_buffer`. An indirect command MUST refuse its own argument buffer. The start of the pass MUST refuse a conflict between two entries or between a target and an entry, because no setter binds either of them.

`attach_resource_table` MUST look for a conflict between two entries, so that the encoder compares the entries once for each attachment and not for each pass. The attachment itself succeeds, and each later pass MUST report the conflict.

For a conflict of textures, the message MUST name the mip level and the layer, so that the user can find the two uses. Two read-write uses of one subresource agree on its state, so the pass accepts them, whether each is an entry or a parameter and whether or not both use the same view.

Uses of disjoint mip levels or of disjoint layers do not conflict. For disjoint layers of one mip level, slang-rhi can leave a layer in the wrong state (RKB-110). The crate does not guard against this defect, as Hard Rule 14 of `AGENTS.md` requires, and the crate documentation states the limit for entries (Section 12).

A command that writes an entry outside a pass, such as an upload, needs no check, because the next pass records the states again (RHI-85). A write to an acceleration structure is the exception (RHI-84).

RHI-87. The creation of a compute, render, or ray tracing pipeline whose generated code uses the bindless heap MUST fail with the kind `Unsupported` when `DeviceInfo::bindless` is false. `dispatch`, `draw`, `draw_indexed`, `dispatch_rays`, and the indirect commands of Section 11.12.2 with such a pipeline MUST fail with `InvalidArgument` in these cases:

- No table is attached to the encoder, so no resource that the shader reaches is kept alive or in a known state.
- An attached table holds an acceleration structure, and the pass is a render pass.

`dispatch` and `dispatch_indirect` with such a pipeline MUST fail with the kind `Unsupported` when an attached table holds an acceleration structure and the device lacks `RayQuery`, the kind that RHI-31 gives for a bound structure.

Both rules on acceleration structures apply the limits of RHI-36 to entries. They refuse the call whichever handles the shader reads, because the crate cannot see them.

A pipeline uses the heap when the metadata of the code of any of its entry points says so (Section 11.11.1), which the crate reads through `slang-compiler`. When the metadata does not report the use, the crate MUST take a program that declares a `DescriptorHandle` anywhere, or a type that can hold one (RHI-88), as one that uses the heap, because it would otherwise skip the checks without an error. It takes any other program as one that does not.

When an error keeps the crate from finding out whether the code uses the heap, the creation of the pipeline MUST return that error, because the checks would otherwise be skipped.

On a device without the feature, reading the metadata generates the code before the native call. When the code does not compile, the creation of the pipeline MUST return that first failure with the kind `Compile` and its diagnostics, because Slang names the cause, such as a compiler that it does not find, only for the first attempt to compile a program. The native call does not run, so the debug callback receives no message of Slang.

A pipeline that does not use the heap is free of the checks of this rule: it needs neither the feature nor a table, and an acceleration structure in an attached table does not stop it. RHI-84 and RHI-86 still apply to its pass.

Code that only traces through a declared handle of an acceleration structure counts as code that uses the heap, because its metadata says so. The handle can be a parameter, an element of a buffer, or a member of a parameter block. On Vulkan, such code reads no descriptor set (Section 11.11.1), so the rule is stricter there than Vulkan needs. The crate keeps one rule for every kind of declared handle.

A handle of an acceleration structure that the shader builds from numbers is different on Vulkan. It compiles to a plain address, which the metadata does not report, so neither this rule nor RHI-109 sees it. Section 11.11.7 makes such a handle a duty of the shader.

The check of RHI-69 MUST NOT run for a pipeline that uses the heap, because it cannot see a sampler or a texture that the shader reaches by a handle. The pairing is then a duty of the shader (Section 11.11.7).

#### 11.11.6. A Handle as a Parameter

RHI-88. `ShaderObject::set_descriptor_handle` MUST write the 8 bytes of the handle into a parameter whose declared type is a `DescriptorHandle`. It MUST fail with `InvalidArgument` before the native call in these cases:

- The table that issued the handle is not attached to the encoder of the pass, or the handle joined the table after the attachment.
- The parameter is not a `DescriptorHandle`, or is one of another kind of resource, or of a texture of another shape or numeric kind.
- The declared texture is read-write or has integer elements, its type gives a format, and the texture has another one. The type gives a format when it names one as an argument, or when its elements are `unorm` or `snorm`. For a read-only texture with floating-point elements, the setter MUST ignore the format, as RHI-63 does for a binding.
- The components of the element of the declared texture do not have 16 or 32 bits, as RHI-63 requires of a texture parameter. The check of the record of a buffer refuses such a handle too.
- The 8 bytes do not lie within the uniform data of the object, as for `set_data`.

The setter, the check of the record of a buffer, and the setters of RHI-63 MUST share the check of the shape and the numeric kind with its messages, so that a texture gets the same answer on every path. `add_read_write_texture_view` and RHI-63 MUST share the check of the usage, the cube, and the one mip level for the same reason.

When the pipeline uses the bindless heap (RHI-87), `set_data` MUST refuse with `InvalidArgument` bytes that cover a `DescriptorHandle`, as it does for a pointer (RHI-11), because the handle would then reach the shader without these checks. For any other pipeline, it MUST accept them, as version 1.0.0 did, because the code reaches no resource through a handle.

`set_data` accepts the bytes of an `Optional` or a `Tuple` with a handle, because `bind_pipeline` refuses a pipeline that could read the handle.

The format of `unorm` or `snorm` elements has 8 bits for each component (Section 11.10.1), and the crate reads the modifier from the full name of the declared type. For a type that gives no format, the setter compares none, because Slang writes none behind a handle (Section 11.11.1). Such a texture of integers therefore needs no matching format, in contrast to one that a parameter binds (RHI-63).

The setter compares no `[format(...)]` either, because Slang ignores one on a variable of a `DescriptorHandle` type.

Every check for a handle MUST walk the declared type of a variable, and the element types that follow from it, beside the layout, because the type of the layout is that of a plain `uint2` (Section 11.11.1). The walk MUST test a type with the six methods of `Type` at the end of Section 9.6 of `docs/design/slang-compiler.md`, so that `slango` recognizes the same handles. It MUST walk a structure of the user with the name `DescriptorHandle` or `Optional` like any other structure, with the fields that it inherits, because these can hold handles.

The type inside a handle gives its kind, and the shape, the numeric kind, and, where it counts, the format of a texture. When a table cannot hold that type, such as `SamplerComparisonState`, the setter MUST refuse every handle for it.

The check MUST accept a handle at any offset that is a multiple of 4, the alignment that Slang gives it.

The walk MUST read what buffers and pointers hold only when the code uses the heap or the metadata does not report the use (RHI-87), because no other code reaches a resource through a handle. In every other program, it stops at the uniform data, whose handles `set_descriptor_handle` needs.

The walk MUST take the layout of a parameter, and of everything in it, from the layout of the program. That layout shows the fields that a structure inherits, which the declared type leaves out, and the type that the linked program gives an `extern` type or a global type parameter.

The walk MUST ask Slang for a layout by type, with `ProgramLayout::type_layout`, only for the target of a handle, because the layout of the program holds none for it. KB-43 of `docs/design/slang-compiler.md` applies to that request, and the crate does not guard against it.

The walk MUST take every type that it does not fully understand as one that can hold a handle, because a handle that it missed would reach the shader without a check. These are such types:

- An interface or existential type, also as the element of a `ConstantBuffer` or a `ParameterBlock`.
- A type of any kind that the walk does not know.
- A type in which structures, buffers, or handles nest more than 64 levels deep, because a generic type can name an unlimited number of types. The walk MUST limit only the depth, because a program can declare many element types that are not nested.

A value without a handle MUST stay usable where the walk can tell, such as `Optional<float>`. For an `Optional<T>`, the `T` decides, also through several `Optional`s. For a `Tuple`, reflection gives only the types that Slang lowers its parts to, in which a handle is a `uint2` or a `uint64_t`. The walk therefore takes a part of a `Tuple` that is a `uint2` or a `uint64_t` as a handle, so it also refuses a `Tuple` with a plain `uint2` or `uint64_t`. For the same reason, it takes a `uint2` or a `uint64_t` that the link or the program gives for a type parameter or an `extern` type as a handle, also in an `Optional`.

When the pipeline uses the bindless heap (RHI-87), `bind_pipeline` of each of the three passes MUST fail with `InvalidArgument`, as RHI-58 states, if its closure leaves any declared `DescriptorHandle` parameter unset. The metadata of Slang does not say which handle the code uses, and the zeros of an unset one can name a real descriptor.

The closure MAY leave every handle unset when the pipeline does not use the heap, because its code reaches no resource through one.

When the pipeline uses the heap, `bind_pipeline` MUST fail in the same way if an array whose elements hold handles has an unset element. Slang does not report which elements the code uses, and an unset element reads as the handle zero, which can name a real descriptor. These are such arrays:

- An array of handles, or of structures that hold a handle. A pipeline that declares one can never be bound, because the crate offers no path to an element of an array (RHQ-25).
- An array of structured buffers that the code uses and whose element holds a handle.
- An array of structures that hold such a buffer. When the structure holds no other resource, `with_binding_array_index` reaches the buffer of each element. Otherwise no setter reaches it (RHI-11), and the pipeline can never be bound.
- An array of constant buffers or parameter blocks whose contents hold a handle.

When reflection does not report the length of such an array, `bind_pipeline` MUST fail too, because the crate lacks the number of elements that the closure has to set.

For any other array, one set element is enough (RHI-58).

When the pipeline uses the bindless heap, `set_buffer` MUST also check the record (RHI-83) of a structured buffer whose declared element holds a `DescriptorHandle`, at any depth of its fields and arrays. The shader could otherwise read a freed descriptor after safe calls only. The setter MUST fail with `InvalidArgument`, naming the parameter, unless all of these hold:

- The buffer has a record, and its stride is that of the declared element.
- The record has entries at every offset at which the declared element has a handle.
- The table of each entry there is attached, and its snapshot holds the index of the entry.
- Each entry there has the declared kind, and a texture passes the checks of `set_descriptor_handle` on its shape, numeric kind, and format.

A declared handle can itself name a structured buffer whose element holds handles. `set_buffer` MUST then make the same check on the buffer of each entry in the set, and `set_descriptor_handle` on the buffer of its handle. A pair of an entry and a declared type that was already visited ends its branch of the walk, because buffers can name each other in a cycle.

The error carries the operation of the setter, `SetBuffer` or `SetDescriptorHandle`.

`bind_pipeline` MUST fail with `InvalidArgument` when the bind can write a buffer (RHI-83) from which it also reads handles, because a dispatch could read what an earlier one wrote.

It MUST also fail in these cases when an earlier bind of the pass reads handles from a buffer that the bind can write:

- The bind sets the address of the buffer (RHI-54), in a pass of any kind. slang-rhi adds no barrier for an address, and `global_barrier` cannot run in an open pass (RHI-55).
- The bind sets the buffer as a read-write parameter, in a render pass, because the draws of a pass run without a barrier between them. In the other passes, slang-rhi adds a barrier for such a buffer.

The message of these two cases MUST name the parameter of the earlier bind and advise writing the buffer in another pass, because uploading the handles again would not help here.

A bind that reads handles from a buffer that is a read-write entry of an attached table MUST fail in every pass, because any draw or dispatch of the pass can write the entry.

The check follows the entries that the shader can reach. An entry of a table that no handle names therefore blocks no bind.

`CommandQueue::submit` MUST repeat the check for each such setter before the native call, with the record that the order of the commands gives the buffer at that place, and MUST fail with `InvalidArgument` when the check does not hold. An upload with handles of another table could otherwise reach the GPU between the check of the setter and the pass. The comparison of a partial upload (RHI-83) uses the record in the same order.

The submission MUST also repeat the check of the writes of each pass. Another submission can change the handles of a buffer while the pass is open, so that they reach a buffer that a later bind of the pass writes.

For these checks, the encoder MUST keep the buffer, the declared element, the snapshots that were attached at the pass, and the buffers that each bind can write. RHI-36 checks a stale acceleration structure in the same way.

A program can bind one buffer of thousands of handles many times in a pass. The encoder MUST therefore keep the result of each walk over the handles of a buffer that found no fault, and the setter, the bind, and the submission MUST share these results. A result MUST serve again only when all of these hold, because it depends on them:

- The declared elements are equal.
- The attached snapshots are the same objects.
- The contents of each buffer that the walk reached are the same object, and the check can trust them at that place in the order of the commands.

A result MUST hold the objects that it compares, because the address of a freed object can be reused. It MUST NOT serve for a buffer that the bind itself can write. The submission therefore walks again only after a change.

An upload into a part of a buffer that adds no new handle MUST leave the contents the same object, so that the results for the buffer stay valid.

When the pipeline uses the bindless heap, `bind_pipeline` MUST fail with `InvalidArgument`, naming the parameter and the reason, if a shader can read a handle that the crate does not check. These are the cases:

- The parameter has, at any depth, a type that the walk does not fully understand, or an `Optional` or a `Tuple` that can hold a handle. Reflection does not show the handles there, so the crate has nothing to check. For a `Tuple`, the message MUST also name the `uint2` or the `uint64_t` that the walk takes as a handle.
- A `GLSLShaderStorageBuffer` or a `TextureBuffer` holds a handle.
- The element of a read-write structured buffer holds a handle, whether the buffer is bound or named by a handle, because a dispatch could read what an earlier one wrote.
- The pointee of a pointer holds a `DescriptorHandle` at any depth, because the crate does not follow the record of a buffer through an address. A pointer whose pointee Slang does not report counts as one that holds a handle.
- The element of a structured buffer has an array whose length neither reflection nor the size of the layout gives, because the crate lacks the information to list the offsets of the handles in it. The bind also fails when the array holds plain numbers.
- Reflection reports no finite number for the offset of a field of the uniform data that leads to a handle, or for the size of the element of a structured buffer that holds one. The crate then cannot tell where the handle lies. Inside an element, an unknown offset or stride always makes the size unknown, so the crate MUST check only the size there.
- The arrays in the element of a structured buffer hold more than 4096 handles. The limit bounds the work of the check.

When a constant of another module gives the length of an array, Slang does not report the length. What the crate does depends on the place of the array:

- In the element of a buffer that a parameter binds, the size of the layout includes the length, so the crate MUST take the length from that size and the stride. Without this, it would refuse the array.
- In the element of a buffer behind a handle, the size is unknown too, so the bind fails, unless Slang already ends the process when the pipeline is created (KB-43).

The first case also refuses a type without a handle that the walk does not understand, because the crate cannot tell it from one with a handle. The refusals cover every parameter that the program declares, whether or not its code uses it. A pipeline that does not use the heap is not affected.

The name of a generic type can grow exponentially with the depth. Behind more than one handle, a message MUST therefore give a type without its arguments. At the limit of 64 levels, it MUST name the limit and no type.

A byte-address buffer declares no element, so the crate cannot check a handle that a shader loads from it (Section 11.11.7).

#### 11.11.7. Duties of the Shader

The crate checks what the caller passes (RHI-88). It does not check what the source of the shader does, and the documentation of `attach_resource_table` MUST state these duties of the shader:

- An index into a buffer of handles stays within the buffer.
- A handle that differs between the threads of one dispatch, the pixels of one draw, or the rays of one trace is marked with `nonuniform`.
- A handle that the crate cannot see names a live entry of an attached table, of the declared kind. This is a handle that the shader casts from numbers, that it loads with `ByteAddressBuffer.Load<T>` for a `T` that holds a handle, or that it reads through an address that it takes from data.
- No handle becomes a resource through `bit_cast`, also not in an `export` override of `getDescriptorFromHandle`. On the CPU and CUDA, the metadata does not report such a use of the heap, so the crate runs none of the checks of RHI-87 and RHI-88 (KB-63 of `docs/design/slang-compiler.md`).
- A structured buffer whose element holds a handle names no data layout other than `DefaultDataLayout` or `ScalarDataLayout`. Reflection ignores the one that the buffer names, and the crate checks the handles at the offsets that reflection reports. With another layout, the shader can therefore read bytes that nothing checked as a handle (KB-41 of `docs/design/slang-compiler.md`).
- No field of a structure that holds a handle has the attribute `[[vk::offset(...)]]`, because reflection does not show it (KB-42 of that design).
- No type behind a handle is one to which KB-43 of that design applies, because Slang can then crash the process when a pipeline whose code uses the heap is created.
- A sampler fits the texture that the shader samples with it, when the shader reaches either by a handle.

By the rules of Vulkan, a read through a descriptor that was never written or was freed is undefined. A correct shader keeps these duties for every value that the caller passes, for example by a check of each index. Shader source is trusted input, so the calls are safe on the same terms as an access through a device address (RHI-54).

#### 11.11.8. Errors, Structure, and Tests

`Operation` gains `CreateResourceTable`, `GetDescriptorHandle`, `AttachResourceTable`, and `SetDescriptorHandle`. The types `BindlessLimits`, `ResourceTable`, `DescriptorHandle`, and `DescriptorHandleKind` sit in a new private module `resource_table`, a wrapper module under RHI-2. A second new private module, `buffer_handles`, tracks and checks the handles in the contents of buffers and holds no unsafe code. The other additions sit in the modules of the types that they extend.

The unit tests cover these. Those that walk a program that Slang compiled do not run under Miri, and the others run there with the fake of RHI-16:

- The references that an encoder keeps until the submission, and the list of views that only a successful wait empties (RHI-84).
- The drop of the last clone of a `Device` with views in its list, which waits before it releases them, and leaks them when the wait fails (RHI-84).
- The states and the global barrier that each pass records, with the subresource range of a view.
- Each conflict of RHI-86, with the mip level and the layer in the message for a texture.
- Two read-write uses of one subresource, which the pass accepts, for two entries and for an entry and a parameter.
- Disjoint layers of one mip level, which the pass accepts, for an entry against a parameter, another entry, and a target. No `gpu` test covers these cases, because they meet RKB-110.
- The checks of a handle, with each part of the type of a texture and the formats that its type gives, and an unset one, which is refused only in a pipeline that uses the heap (RHI-88).
- An array of structured buffers with one element unset, which is refused only when the element of the buffers holds a handle and the pipeline uses the heap (RHI-88).
- An array of constant buffers whose contents hold a handle or a buffer of handles, refused with one element unset (RHI-88), in `parameters::tests::ffi::the_handles_in_each_element_of_an_array_of_blocks_are_required`. The test walks a program that Slang compiled and creates no pipeline. Section 11.10.9 states why no `gpu` test covers this.
- Each refusal of the two calls that write handles (RHI-83).
- Each rule that sets the record: a partial upload, which keeps the earlier entries, a whole upload, which drops them and can change the stride and the offsets, every other command that can write the buffer, a bind that fails, both orders of an upload with handles and another write in one encoder and in two, two uploads with handles in one encoder, of which the later one counts where they overlap, a failed submission, and a clone (RHI-83).
- Each condition of the check of a record, also for a buffer that the shader reaches only through a handle in another buffer or in a parameter, for two nested buffers that differ in shape, for an entry that no handle names, and for a cycle of buffers (RHI-88).
- A submission that is refused because another upload with handles, in the same encoder or in one submitted before, changed the record after the bind (RHI-88).
- A partial upload with another stride or other offsets than the record, which only the submission refuses (RHI-83).
- Metadata that does not report the use of the heap, for a program with a declared handle and for one without (RHI-87).
- A bind that can write a buffer from which an earlier bind of the pass reads handles, which is refused for an address in every kind of pass and for a read-write parameter only in a render pass, with the message of that case (RHI-88).
- A walk over the handles of a buffer, which serves the setter, a later bind, and the submission, and stays valid after a partial upload of handles that the buffer has. It does not serve after a change of the contents of the buffer or of a nested one, after a write of a shader, for other tables, or for another declared element (RHI-88).
- `set_data` with bytes that cover a handle, which is refused only in a pipeline that uses the heap (RHI-88).
- A pass whose later bind writes a buffer that newer handles reach, which only the submission refuses, and a bind that reads handles from a read-write entry (RHI-88).
- The writes of the same tables, which the encoder records once between two uploads (RHI-83).
- An error while the crate reads whether the code uses the heap, which is returned, with the kind `Compile` and the diagnostics when the code does not compile (RHI-87).
- The place and the type of each declared handle, beside a plain `uint2` that is not one, and in a structure of the user with the name `DescriptorHandle` that inherits its fields (RHI-88).
- The refusal of a handle without a finite offset, and of an array behind a handle whose length another module sets (RHI-88).
- The limit of the depth, which many element types that are not nested do not reach (RHI-88).
- The messages for types whose names double at each handle, which give no type at the limit and no arguments before it (RHI-88).
- Each refusal of `bind_pipeline` in RHI-88, which applies only to a pipeline that uses the heap, the types without a handle that it accepts, and a texture whose components have neither 16 nor 32 bits (RHI-88).
- The refusals for an entry that is an acceleration structure (RHI-82, RHI-84, RHI-87).
- The handle of an acceleration structure, which holds the device address on Vulkan without a call of `getDescriptorHandle` and the native handle on D3D12, and the refusal of an address of 0 (RHI-82).
- A sampler in the bind with its texture in a table, and the reverse, which no check of the pairing refuses (RHI-87).
- The limits of RHI-81, each maximum and one more, combined texture-samplers on D3D12, which count only in the total, and the message of a full range.

RHI-89. Every `gpu` test that needs bindless resources MUST take its device through one helper of the test binary, `bindless_device` in `common.rs`. The helper MUST skip the test under ARCH-62 of the architecture design when `DeviceInfo::bindless` is false, and MUST fail it instead when `SLANG_RUST_REQUIRE_BINDLESS` holds `1`, so that a lost feature does not pass unseen. It MUST fail the test when no adapter is found or the device does not open.

The `gpu` tests sit in `gpu/resource_table.rs` and its submodules: `textures`, for the shapes, views, and conflicts of textures, `writes`, for the native writes that overwrite handles, `shader_writes`, for the binds that can overwrite them, `refusals`, for the parameters whose handles the crate cannot check, `arrays`, for the arrays whose elements can hold handles, `link_time`, for the types that another module or an argument of the program supplies, and `commands`, for handles together with indirect commands, fences, read-backs, and renamed entry points. They cover these:

- One dispatch that samples at least 300 different small textures, chosen for each pixel by an index buffer, and a check of every value.
- Several buffers of different lengths that a compute shader and a closest-hit shader read through handles. The test of the closest-hit shader also skips as the tests of ray tracing do (RHI-41).
- Compute, ray generation, closest-hit, and miss shaders read the same values through the handle of a uniform, the first handle of a buffer, and a chosen handle marked `nonuniform`. This test also skips as the tests of ray tracing do (RHI-41).
- A ray that a shader traces through the handle of an acceleration structure, and a check of the hit. The test also skips as the tests of ray tracing do (RHI-41).
- A handle at an offset that is not a multiple of 8, through which the shader reads the expected values.
- Handles in a buffer that another handle names, through which a shader reads the expected values, and the refusal of such a buffer without a record.
- A partial and a whole upload with handles. After each, a later submission reads the expected values.
- An upload with handles of a table that is not attached, before the bind in the same encoder or in an earlier command buffer, which the submission refuses.
- A texture that a pass draws into before the attachment and a later pass of the same encoder reads by its handle.
- A program that drops every resource and the table right after the submission.
- A view of one mip level and one of one layer that a shader reads by their handles.
- A cube, an array of cubes, and a 3D texture that a shader samples by their handles.
- A read-only and a read-write entry of two mip levels of one texture in one dispatch, and a second table through which a later pass samples the written level.
- A draw that samples one mip level through a handle and writes the next one.
- A mip level that an entry and a parameter need in different states, which the setter refuses, and one that two entries need in different states, which the start of the pass refuses.
- Textures of another shape, numeric kind, or format than a handle parameter declares, each refused, with the format of a read-write texture of `unorm float4` and that of a read-only texture of integers whose type names a format, in `a_handle_parameter_takes_only_a_texture_of_its_shape_numbers_and_format`. A handle of a read-only texture of `unorm float4` takes a texture of another format.
- An indirect dispatch that reads through a handle and takes its arguments from a read-only entry, and the refusal of a read-write entry as the argument buffer by each of the three indirect commands (RHI-95).
- An indirect dispatch of a kernel that makes its own handle from numbers, which needs an attached table (RHI-87).
- A submission that fails on its fences, after which the handles in the buffers that it writes are not known (RHI-83).
- A read-back of a buffer of handles, which gives their bytes and leaves its record as it was.
- A kernel with a renamed entry point that reads through its handles.
- A sampler in a table with a bound texture, and the reverse.
- A view dropped right after the submission, whose descriptor no new entry reuses before a wait, and an unsubmitted view, whose descriptor is free at once.
- A build with a buffer of handles as its scratch buffer, and a conversion of a matrix into one. Each makes a bind of the buffer fail, in the same encoder and after the submission. The test of the conversion also skips without cooperative vectors.
- A buffer of handles that a shader could write through a read-write parameter, in each of the three passes, through an address, or as a read-write entry. Each makes a later bind of the buffer for its handles fail. So does a kernel that copies a handle into the buffer.
- A whole upload with handles after a shader write in the same encoder, after which a later submission reads through the handles.
- A bind that fails, which leaves the records of its buffers as they were, and a submission that refuses a bind after a command buffer that can write the handles.
- A dispatch through handles without an attached table or from a buffer without a record, which is refused.
- A draw through handles with an acceleration structure in the attached table, which is refused. This test also skips without ray queries.
- A draw whose fragment shader alone uses the heap, which needs its handle.
- A handle in an `Optional`, a `Tuple`, an interface value, and a `GLSLShaderStorageBuffer`, each refused, and an `Optional` and a `Tuple` without a handle, which a pipeline that uses the heap accepts.
- A structure of the user with the name `DescriptorHandle`. One that inherits a handle takes only a handle of the inherited type, and one without fields is no handle, so the shader reads the plain numbers beside it.
- A bound texture of integers whose format is not that of its parameter, which the setter also refuses in a pipeline that uses the heap (RHI-63).
- Arrays of structured buffers of handles and of structures with one such buffer each, each refused with one element unset and accepted with every element set. An array of buffers without handles needs only one set element.
- An array of handles and an array of structures that hold a handle, each refused.
- Buffers whose element type is an `extern` structure or a global type parameter, with and without handles in it, from which a shader reads the expected values.
- Handles in constant buffers with `Std140DataLayout` and `CDataLayout`, through which a shader reads the expected values.
- Each refusal of RHI-82, RHI-84, and RHI-86 to RHI-88 that the device can show.
- A device with small limits whose descriptors run out.

On Windows, these tests take a D3D12 device on WARP. Four of them differ there. Two skip on an old WARP (ARCH-83 of the architecture design): the test of buffers of different lengths in a closest-hit shader, and the test in which four kinds of shader read the same values. A unit test checks which versions of WARP count as old.

The other two differ because HLSL lacks what their shaders use:

- The test that gives a shader the address of a buffer of handles prints a line and skips, because HLSL has no pointers.
- The test of the handles in constant buffers with other data layouts checks that Slang refuses `Std140DataLayout` for HLSL, and reads no value.

A test that reads a handle from a buffer MUST read one at an index above 0, because a wrong stride or offset can still give the right handle at index 0.

The refusals of RHI-80 and of the creation of a pipeline (RHI-87) need a device without the feature. Their tests use the CPU device and never skip for lack of bindless resources. A further test there binds and dispatches a pipeline that declares a handle and does not use it.

### 11.12. Commands and Synchronization for M22

M22 adds fences to the submission of command buffers, indirect commands, timestamps, read-back without a wait, and debug groups. Every addition keeps the rule of RHI-20. Each new call that can fail reports its failures under an `Operation` of its own (RHI-12), apart from `submit_with`, which reports `Operation::Submit`.

#### 11.12.1. Fences

`CommandQueue::wait_on_host` waits for every submission of the queue. With a fence, a program waits for one submission, asks without waiting how far the queue has come, and names in a submission the earlier work that it depends on. The types and calls sit in the private module `fence`, a wrapper module under RHI-2, and Section 3 states the native facts that this section relies on.

These are the public signatures, without the bodies:

```rust
impl FenceDesc {
    pub fn new() -> Self;
    pub fn with_initial_value(self, initial_value: u64) -> Self;
}

impl Device {
    pub fn create_fence(&self, desc: &FenceDesc) -> Result<Fence>;
}

impl Fence {
    pub fn current_value(&self) -> Result<u64>;
    pub fn wait(&self, value: u64, timeout: Duration) -> Result<bool>;
}

impl<'a> SubmitDesc<'a> {
    pub fn new() -> Self;
    pub fn with_wait(self, fence: &'a Fence, value: u64) -> Self;
    pub fn with_signal(self, fence: &'a Fence, value: u64) -> Self;
}

impl CommandQueue {
    pub fn submit_with(
        &self,
        command_buffers: impl IntoIterator<Item = CommandBuffer>,
        desc: &SubmitDesc<'_>,
    ) -> Result<()>;
}
```

RHI-90. `Device::create_fence` MUST create a fence with the initial value of its `FenceDesc`, which is 0 by default, through `IDevice::createFence` with `isShared` set to false. On a device of the type `Cuda`, it MUST fail with the kind `Unsupported` before the native call, or else a fence would report work as complete before it is. RKB-131 states the owner's decision on this refusal.

On D3D12, `create_fence` MUST refuse the initial value `u64::MAX` with the kind `InvalidArgument` before the native call, because that value means a removed device there (RHI-94).

A Vulkan device without the feature `timelineSemaphore` gives the kind `Unsupported` as well, through the result code of slang-rhi. `createFence` returns the fence with one reference, which the `Fence` owns (RHI-3), together with its `Device` (RHI-4).

The fields of `FenceDesc` are private, so a later setting is an additive change. The descriptor has no label, because no other descriptor of the crate has one.

`Fence` is not `Clone`, because it holds the record of its submissions that RHI-92 and RHI-93 read, and a clone with a record of its own would miss the submissions of the other. It is neither `Send` nor `Sync` (RHI-13).

RHI-91. `CommandQueue::submit_with` MUST submit its command buffers under RHI-21, RHI-35, RHI-36, RHI-47, and RHI-109 as `submit` does, with the fences and values of its `SubmitDesc` as those to wait for and to signal. It MUST accept an empty list of command buffers. `submit` MUST keep its signature and behaviour and share the implementation.

Each call of `with_wait` or `with_signal` adds one fence with its value, so a program cannot give slang-rhi two parallel arrays of different lengths. The descriptor borrows its fences, so each of them lives through the call. After the call, RHI-93 keeps it alive as long as the submission needs it.

On Vulkan, the commands of a submission are not guaranteed to run after the fences that it waits for have reached their values (RKB-130, RHA-51). The documentation of `with_wait` states this limit. A wait on the host with `Fence::wait` before the submission does not meet the defect.

RHI-92. Before the native call, `submit_with` MUST check these conditions, and `Fence::wait` MUST check the fourth of them for its own value. Each MUST fail with the kind `InvalidArgument`:

- Every fence belongs to the device of the queue.
- A fence appears at most once among the fences to signal.
- A value to signal is greater than the current value of the fence, which the check reads at the call, and than the last value that a submission tried to signal. On D3D12, it is also not `u64::MAX`, the value of a removed device (RHI-94).
- A value to wait for is at most the current value of the fence or the last value that a successful submission signals.

These conditions apply on every device type that has fences. On a Vulkan device, `submit_with` MUST also refuse, with the same kind, a value to signal that exceeds the current value by more than 2^30 - 1 and a value to wait for that is more than 2^30 - 1 below it, because Vulkan limits the distance between values. D3D12 and the CPU take any 64-bit value, so neither these limits nor the wait for the queue below applies there.

The limits come from two rules of Vulkan (`VUID-VkSubmitInfo-pWaitSemaphores-03243` and `VUID-VkSubmitInfo-pSignalSemaphores-03244`, Section 3). slang-rhi does not report the largest difference that a device allows, so the crate relies on the smallest limit that Vulkan permits a device to report, 2^31 - 1.

Vulkan applies that limit also between a wait and a signal that are both outstanding. The crate therefore allows half of it, rounded down, on each side of the current value, so a wait and a signal that are checked at the same current value stay within the limit.

A pair that is checked at different current values needs a rule of its own. When the fence advances after the check of a wait that stays outstanding, a later signal could lie up to 3 * (2^30 - 1) above the value of that wait. Each fence MUST therefore record, before the native call, the lowest value that a submission waited for since the crate last waited for the queue on behalf of that fence.

When a value to signal or to wait for lies more than 2^31 - 1 above that record on a Vulkan device, `submit_with` MUST, after every check, call `ICommandQueue::waitOnHost`, clear the record, and then submit, or else safe calls could break the limit. When that wait fails, it MUST return the error and submit nothing. The documentation of `submit_with` MUST state that the call can block on Vulkan for this reason. A fence has to advance by about two billion values while its record stands, so this wait practically never runs.

No other pair can exceed the limit. An outstanding signal lies above the current value, and an outstanding signal or wait lies at most 2^30 - 1 above it, so only an outstanding wait far below a new value can be too distant. The wait for the queue advances the fence by at most 2^30 - 1, so the values that were checked before it stay within the limit as well.

`Fence::wait` accepts a value at any distance below the current one, because the limits concern submissions only.

Nothing would signal a value above the last submitted one, so a wait for it would hang the queue or the thread. The fourth rule also refuses a submission that waits for the value that it signals itself. One private function, `check_wait`, makes the check for both calls.

The checks read the current value at each call instead of deriving it from the submissions of the crate. They still cannot prevent that another API signals the fence between the check and the native submission, or before the GPU signals. The value to signal is then invalid, which is undefined behaviour in Vulkan. The API documentation of the check MUST state this limit, or else a caller takes the check as a guarantee.

Safe code cannot cause this, because the crate gives no other API access to a fence. The crate creates no fence that another API can signal. Code that adds one follows these rules:

- Every function that gives another API access to a fence MUST be unsafe, because the check cannot prevent the case above. Its `# Safety` section MUST demand that no signal of the other API overlaps a submission that signals the same fence, and that the other API keeps the values increasing. On Vulkan, it MUST also demand that the other API never raises the fence by more than 2^30 - 1 beyond the value that the fence has, because a larger step could break the distance limit. On D3D12, it MUST also demand that the other API never signals `u64::MAX`, because the crate reads that value as a removed device (RHI-94).
- `Fence::wait` on such a fence accepts a value that nothing in the crate has signalled, because the timeout bounds the wait.
- A submission can wait for such a value too, but it can hang the queue, and then the drop of the fence and of the device as well. The caller MUST therefore promise that the signal comes.
- `check_wait` is the one place that exempts such a fence. For every fence that the crate creates, the refusal stands.

A failed submission may still have used its fences, so RHI-93 records the use before the native call. For the same reason, the crate keeps the last value that a submission tried to signal apart from the last value of a successful submission.

The first decides which values a later submission may signal, and a failed submission does not lower it. The second decides which values may be waited for, because a failed submission may never signal its value.

The value of a failed submission therefore counts as used. On Vulkan, a fence can end up with no value left that is both greater than that one and within 2^30 - 1 of the current value, and the program then needs a new fence.

RHI-93. After every check and before the native call, `submit_with` MUST record in each of its fences that a submission used the fence, to signal it or to wait for it, and the value that it tries to signal. It MUST record the value as submitted only after the native call has succeeded. When a `Fence` is dropped, the crate MUST act by these rules, or else it could destroy a semaphore that a pending submission uses, which Vulkan forbids:

1. When no submission used the fence, it releases the fence at once.
2. When a submission used the fence, it calls `ICommandQueue::waitOnHost` on the graphics queue and then releases the fence.
3. When it cannot obtain the queue or the wait fails, it leaks its reference.

`submit` of slang-rhi keeps no reference to a fence, and releasing the last reference on Vulkan destroys the semaphore at once (Section 3), so the crate has to keep the fence itself.

A fence that has reached its last value takes no shortcut, because a value never proves that a submission has finished (RHI-94), and Vulkan requires that every submitted batch that refers to the semaphore has completed before the semaphore is destroyed (Section 3). The successful `waitOnHost` of rule 2 gives that proof.

Dropping a `Fence` that a submission used can therefore block until the queue has finished every submission, which API-16 of the coding standard allows as its one exception. Using that exception is a choice of this design and not a decision of the owner. The documentation of `Fence` MUST state that a drop can block, because a caller does not expect a drop to wait. It MUST also name `CommandQueue::wait_on_host` as the explicit wait, because a caller that has to choose the point of the wait calls it before the drop.

The alternatives are a list of retired fences and a hidden fence for each submission. The crate has neither, because dropping a fence at teardown would wait in any case, and `slango` keeps one long-lived fence for each device (SLO-124 of `docs/design/slango.md`).

The wait also ends when the device is lost. This is knowledge of the two APIs, and no test has confirmed it: `vkQueueWaitIdle` returns an error for a lost device, after which rule 3 leaks the fence, and D3D12 completes every fence of a removed device (Section 3).

A leaked fence costs one native object. A failed wait does not show that the submissions have finished, so the leak is the sound choice (Hard Rule 7 of `AGENTS.md`).

RHI-94. `Fence::current_value` MUST return the value that `IFence::getCurrentValue` reports. `Fence::wait` MUST wait on the host through `IDevice::waitForFences`, and MUST return `true` when that call reports success and `false` when it reports a time-out. It MUST pass the timeout in nanoseconds and use `u64::MAX`, which sets no limit, for a longer one.

On D3D12, the native wait can report success before the fence has reached the value (RKB-132). The documentation of `Fence::wait` MUST therefore state that `Fence::current_value` is the authority on the value that the fence has reached, and that a program reads it to follow the progress of its submissions.

A removed D3D12 device is the exception to RHI-94, because it reports `u64::MAX` as the value of every fence (Section 3). On D3D12, `Fence::current_value` MUST therefore return an error of the kind `Failed` for that value, and `submit_with` MUST return one and submit nothing when the current value of one of its fences is `u64::MAX`, or else work that never finished would count as done.

`Fence::wait` MUST return the same error when it reads that value before the native wait, and MUST read the value again after a native success, because removing the device also ends the wait.

RHI-90 and RHI-92 keep the value free for this one meaning. On every other device type, `u64::MAX` is an ordinary value.

For soundness, a value of a fence never proves that a submission has finished. Code of the crate that needs that proof MUST take it from a query in the state `Resolved`, which slang-rhi derives from its own tracking of submissions and which is wrong only in the case of RKB-138, or from a successful `ICommandQueue::waitOnHost`. It MUST NOT take it from `current_value` or `Fence::wait`, or else it could release an object that the GPU still uses.

A timeout is an expected outcome of a wait and not a failure, so `wait` handles `SLANG_E_TIME_OUT` itself instead of returning an error. D3D12 counts whole milliseconds, so a wait there can end up to one millisecond early, and a timeout below one millisecond does not wait. On the CPU, a finite timeout of centuries can give `false` for a value that the fence has reached (RKB-135).

These parts of the native API are left out:

- `IFence::setCurrentValue`: No program of the crate needs to signal a fence from the host, and the check of a value to wait for would have to follow such signals. Adding it later is an additive change.
- A wait for several fences in one call: The CPU and CUDA backends stop at the first signalled entry (Section 3). Adding it later is an additive change.
- Native and shared handles: No part of the crate needs them. Code that adds them follows the rules above for a fence that another API can signal.

The unit tests run under Miri against the fakes of `IDevice`, `IFence`, and `ICommandQueue`. They cover each refusal of RHI-92, among them a submission that waits for a value more than 2^30 - 1 below the current one, which `Fence::wait` accepts, and the values at the limit, which a submission accepts. A failed read of the current value refuses the submission. For the lowest waited value, they cover a submission at the limit of 2^31 - 1, which does not wait for the queue, one past it, which waits, clears the record, and submits, and one whose wait fails, which submits nothing.

These tests of the limits use a Vulkan device. On D3D12 and the CPU, the same distances are accepted without a wait for the queue. On D3D12, the unit tests cover the refusal of `u64::MAX` as an initial value and as a value to signal. They also cover the error that `current_value`, `submit_with`, and `Fence::wait` give for that value, for `Fence::wait` both before the native call and after its success. On the other device types, they cover `u64::MAX` as an ordinary value.

The unit tests also cover the arguments that reach `createFence` and `waitForFences`, a creation that fails or gives no fence, a time-out that gives `false`, and every other failure of a wait, which stays an error. They also cover the values that count after a failed submission, the fences and values that reach the native submission, and each rule of RHI-93: the release of an unused fence without a wait, the wait for a fence that a submission signalled or waited for, also when its last value is reached or the submission failed, and the leak after a failed wait.

The `gpu` tests sit in `gpu/fence.rs`. They cover the initial value, a submission that signals a fence and a wait on the host for it, a submission without command buffers, two submissions that signal one fence and one wait for the second value, the refusals of RHI-92, after which the refused value stays free, the values at its limits, a fence that rises by more than 2^31 - 1 above a value that a submission waited for, and a drop of a fence right after the submission of a long dispatch, which returns only once a read-back of that submission has its bytes. One test checks that values past the limits are refused on Vulkan and accepted elsewhere, and that only D3D12 refuses `u64::MAX`.

One more `gpu` test makes a submission wait for an earlier one. It shows only that the queue accepts such a submission and completes it, because it cannot detect the order of the two (Section 10.4).

A test of the CPU device runs all of these but the refusals that every device type shares and the values at the limits, and a test of the CUDA device covers its refusal of RHI-90.

#### 11.12.2. Indirect Commands

With an indirect command, one pass can compute how much work the next one does, without a read on the host in between. The argument types, the promise, and the checks of the argument buffer sit in the private module `indirect`, and the three calls sit with their pass encoders:

```rust
#[repr(C)]
pub struct DispatchArguments {
    pub thread_groups: [u32; 3],
}

#[repr(C)]
pub struct DrawArguments {
    pub vertex_count_per_instance: u32,
    pub instance_count: u32,
    pub start_vertex_location: u32,
    pub start_instance_location: u32,
}

#[repr(C)]
pub struct DrawIndexedArguments {
    pub index_count_per_instance: u32,
    pub instance_count: u32,
    pub start_index_location: u32,
    pub base_vertex_location: i32,
    pub start_instance_location: u32,
}

#[derive(Clone, Copy)]
pub struct IndirectPromise { /* private */ }

impl IndirectPromise {
    pub unsafe fn new() -> Self;
}

impl ComputePassEncoder<'_> {
    pub fn dispatch_indirect(
        &mut self,
        arguments: &Buffer,
        offset: u64,
        promise: IndirectPromise,
    ) -> Result<()>;
}

impl RenderPassEncoder<'_> {
    pub fn draw_indirect(
        &mut self,
        arguments: &Buffer,
        offset: u64,
        promise: IndirectPromise,
    ) -> Result<()>;
    pub fn draw_indexed_indirect(
        &mut self,
        arguments: &Buffer,
        offset: u64,
        promise: IndirectPromise,
    ) -> Result<()>;
}
```

The three argument structures have the layout of the native ones (Section 3). The structures are exhaustive under API-9 of the coding standard, so that a program can write a literal of one, because the graphics APIs fix their fields. Each type offers a safe conversion to its bytes, field by field with `to_ne_bytes`, as the crate writes the records of an instance buffer (RHI-34), so it needs no new dependency.

RHI-95. `dispatch_indirect`, `draw_indirect`, and `draw_indexed_indirect` MUST each record one indirect command that reads its arguments at `offset` in the buffer `arguments`, through the wrapper functions of RSYS-45 of the sys design. Before the native call, each MUST check these conditions and fail with the kind `InvalidArgument` when one does not hold, because the native calls check none of them:

- The buffer belongs to the device of the pass and has the usage `INDIRECT_ARGUMENT`.
- The buffer is not a read-write entry of an attached table (RHI-86). A read-only entry is allowed, as for a vertex or index buffer.
- The offset is a multiple of 4, and the arguments fit between it and the end of the buffer, with checked arithmetic.
- A pipeline is bound in the pass.
- For a draw, the checks of RHI-27 that need no count hold: the formats of the pipeline, a vertex buffer for each stream, an index buffer for `draw_indexed_indirect`, and no target that the pass samples. The check of RHI-64 for conflicts between the textures of the pass holds as well. Direct and indirect draws share one private method, `prepare`, which makes both texture checks through `PassTextures::check_draw`.
- For a draw, no buffer is both an argument buffer and a vertex or index buffer in the draws of the pass so far, this one included.

The last check exists because a second role of the argument buffer in one render pass can make slang-rhi record a barrier inside rendering, which Vulkan forbids (Section 3). For the same reason, a direct draw MUST refuse a vertex or index buffer that an earlier indirect draw of the pass used as its argument buffer.

Every refusal of an indirect call MUST report the operation of that call, `DispatchIndirect`, `DrawIndirect`, or `DrawIndexedIndirect`, so that a program can tell it from a direct one. `Operation::Draw` belongs to the two direct draws only, also when an earlier indirect draw causes the refusal.

The danger of a barrier inside rendering also exists for an argument buffer that a shader of the pass reads or writes through a parameter. The crate keeps no record of the buffers that the parameters of a pass name, so it cannot refuse that case, and the promise below covers it.

The promise also covers a shader that reads a read-only entry through its handle, because the crate cannot see which handles a shader uses.

The crate cannot check the values in the buffer, because the device can write them after any check has run. Safe code could write values that Vulkan forbids, so each of the three calls MUST take an `IndirectPromise` as its last parameter, and the only constructor of that type MUST be the unsafe function `IndirectPromise::new`. The `# Safety` section of `new` MUST demand these conditions for every command that receives the value or a copy of it. Those on the arguments hold at the time when the device reads them:

- The counts of thread groups stay within the limits of a dispatch that `DeviceInfo` reports (`VUID-VkDispatchIndirectCommand-x-00417`, `-y-00418`, and `-z-00419`), or within those of the graphics API when it reports none. On CUDA, a count above the limit aborts the process at `submit`.
- For a dispatch, its shader neither reads nor writes the argument buffer, through a parameter, an address, or a handle, because no barrier would cover that access (Section 3).
- The first instance is 0. Vulkan requires this without the feature `drawIndirectFirstInstance` (`VUID-VkDrawIndirectCommand-firstInstance-00501`, `VUID-VkDrawIndexedIndirectCommand-firstInstance-00554`), and slang-rhi does not report the feature.
- For a draw, the ranges of vertices, indices, and instances lie inside the buffers that are set, as the direct draws check them (RHI-27).
- For a draw, no shader of the same render pass reads or writes the argument buffer, through a parameter, an address, or a handle. A write through an address would race with the read of the arguments.

The three calls stay safe functions, because the caller of `new` has taken on every condition that they cannot check. Unsafe calls would force unsafe code into `slango`, which has none (SLO-2 of `docs/design/slango.md`). With the promise, `slango` passes on a value that its own caller made.

slang-rhi does not order the read of the arguments, or the copy of a read-back (RHI-97), after a write through an address. The documentation of the three indirect calls and of `read_back` MUST state this and name `global_barrier` (RHI-55), because the device could otherwise read old bytes. For a draw, the barrier belongs before the render pass, because the encoder cannot record it inside one.

A hidden compute pass that clamps the arguments would need no promise. It was rejected because it costs a dispatch for each command and a shader inside the crate. It can be added later as a safe method.

These parts of the native calls are left out:

- A count buffer, which would read the wrong count on Vulkan (RKB-133).
- More than one draw in a call, because slang-rhi does not report whether a Vulkan device allows it (Section 3).
- An indirect dispatch of rays, which slang-rhi does not have.

#### 11.12.3. Timestamps

The private module `timestamp` holds these items:

```rust
impl Device {
    pub fn create_timestamp_pool(&self, count: u32) -> Result<TimestampPool>;
}

impl DeviceInfo {
    pub fn timestamp_frequency(&self) -> Option<NonZeroU64>;
}

impl CommandEncoder {
    pub fn write_timestamp(&mut self, pool: &TimestampPool, index: u32) -> Result<()>;
}

impl TimestampPool {
    pub fn read(&self) -> Result<Option<Vec<u64>>>;
}
```

RHI-96. `create_timestamp_pool` MUST fail with the kind `InvalidArgument` for a count of 0, which Vulkan forbids. `write_timestamp` MUST fail with `InvalidArgument`, before the native call, when the pool belongs to another device, when `index` is not below the count of the pool, or when a timestamp was already recorded for that slot in the life of the pool. `TimestampPool::read` MUST return `None` unless `getResultState` reports `Resolved` for every slot of the pool, and MUST call `getResult` only then, because that call waits for a pending query.

When slang-rhi does not report the feature `TimestampQuery` for the device, `create_timestamp_pool` and `write_timestamp` MUST fail with the kind `Unsupported` before the native call, because such a device cannot write a timestamp. The recorded slang-rhi reports the feature on every device that the crate opens. On Vulkan, it does so without a check of the queue family (RKB-137), so the crate cannot detect a family without timestamps.

A slot is written once, so a result can never come from an earlier use of the slot. The slot counts as used when the command is recorded. When the encoder or its command buffer is dropped without a submission, the slot has no result, and `read` returns `None` for that pool forever. The same can happen when the submission fails. A program that measures again creates another pool.

A count whose memory cannot be allocated ends the process, which was observed with `u32::MAX` under a memory limit. The documentation of `create_timestamp_pool` MUST state this, because the caller gets no error.

`write_timestamp` exists on the encoder only, and not inside a pass. On Vulkan, the device writes the timestamp once the commands before it have finished. It does not hold back the commands after it, so the ranges of two pairs of timestamps can overlap when no barrier separates their commands.

A result is a count of ticks, and `timestamp_frequency` is the number of ticks in one second, as slang-rhi reports it, or `None` when slang-rhi reports 0, so that no caller divides by zero. The crate does not convert or mask either value. A clock with fewer than 64 valid bits can wrap between two timestamps (Section 3), and the later value is then the smaller one. The documentation of `read` MUST state this, because a caller that subtracts the two values would overflow.

#### 11.12.4. Read-Back

`Device::read_buffer` waits for the device. A read-back is recorded among the other commands and is read later, so the host does not wait. The private module `readback` holds these items:

```rust
impl CommandEncoder {
    pub fn read_back(&mut self, buffer: &Buffer, offset: u64, size: u64) -> Result<Readback>;
}

impl Readback {
    pub fn is_ready(&self) -> Result<bool>;
    pub fn size(&self) -> usize;
    pub fn read(&self) -> Result<Option<Vec<u8>>>;
    pub fn read_into(&self, out: &mut [u8]) -> Result<bool>;
}
```

RHI-97. `read_back` MUST record a copy of the range into a new buffer in `ReadBack` memory and then a timestamp into a new pool of one slot, and the returned `Readback` MUST own both. `Readback::read_into` MUST map the buffer only when `getResultState` reports `Resolved` for that slot, and MUST otherwise return `false` without a map and without a wait. It MUST NOT take a value of a `Fence` or the result of `Fence::wait` as proof that the copy has finished (RHI-94), or else the host could read memory that the device still writes.

`Readback::is_ready` MUST return whether `getResultState` reports `Resolved` for that slot, without a map and without a wait, and MUST return a failure of that call as an error, as `read_into` does. `Readback::read` MUST ask `is_ready` before it allocates the bytes that it returns, so that a loop over `read` allocates only once. It then calls `read_into`, so the rules for `read_into` hold for `read` as well, with `None` in place of `false`.

`Resolved` means that the whole submission has finished, with the exception that Section 3 states. A read-back uses no fence, so it does not depend on who can advance one, and it stays sound if a fence is ever advanced from outside the crate.

Each call creates a new buffer and a new pool. Reusing them is left out, and a call that does so can be added later without a breaking change. `read_back` takes a buffer only. A mip level of a texture has no read-back, and a program reads it with `Device::read_texture_level`, which waits for the device.

`read_back` MUST fail with the kind `Unsupported`, before any native call, on a device without the feature `TimestampQuery`, as RHI-96 states for a timestamp. It MUST fail with the kind `InvalidArgument`, before any native call, when the buffer belongs to another device, when its usage lacks `COPY_SOURCE`, when `size` is 0, or when the range exceeds the buffer, with checked arithmetic. `read_into` MUST fail with `InvalidArgument` when the length of `out` is not the size of the range, which `size` returns. Without these checks, a copy or a write into `out` could go out of bounds in native code.

The private buffer has the usage `COPY_DESTINATION` only, because slang-rhi creates such memory on D3D12 without `CopySource` (Section 6.6). `read_into` maps it, copies it into `out`, unmaps it, and returns `true`, and it can be called again. The command list keeps the buffer and the pool until the submission has finished, so a `Readback` can be dropped at any time without a wait.

`is_ready` and `read_into` return `false` forever, and `read` returns `None`, when the command buffer of a `Readback` is dropped or never submitted, and they can do so when its submission failed. The documentation MUST state both cases, because a loop that waits for the bytes would not end.

On Vulkan, slang-rhi records no barrier to the host after the copy (RKB-134), and the documentation of `read_into` states this limit.

#### 11.12.5. Debug Groups

The private module `debug` adds three calls to the encoder:

```rust
impl CommandEncoder {
    pub fn push_debug_group(&mut self, name: &str, colour: [f32; 3]) -> Result<()>;
    pub fn pop_debug_group(&mut self) -> Result<()>;
    pub fn insert_debug_marker(&mut self, name: &str, colour: [f32; 3]) -> Result<()>;
}
```

RHI-98. Each `CommandEncoder` MUST count its open debug groups. `pop_debug_group` MUST fail with the kind `InvalidArgument`, before the native call, when the encoder has no open group, and `finish` MUST pop every group that is still open. Every command buffer is then balanced. Without the count, safe code could end a group that never began, which Vulkan forbids.

`push_debug_group` and `insert_debug_marker` MUST fail with the kind `InvalidArgument`, before the native call, for a name with a NUL byte or a colour value outside 0 to 1. The native call takes a C string, and the D3D12 backend converts each colour value to 8 bits, which is undefined behaviour for a value that does not fit.

The crate has no form that takes a closure, unlike the passes. Such a form would lend out the encoder while the closure runs, and the `Batch` of `slango` owns its encoder and offers the closure itself (SLO-127 of `docs/design/slango.md`).

A group can hold passes and other groups. On Vulkan, the groups and markers reach a tool only on a device that was opened with `DeviceDesc::with_debug_labels(true)`. For such a device, `Device::new` MUST pass a `VulkanDeviceExtendedDesc` whose instance extensions hold `VK_EXT_debug_utils`, because slang-rhi requests the extension in no other case that the crate can reach (Section 3). `with_validation` does not turn the labels on.

The option is off by default, because an instance extension can make the creation of a device fail. When the Vulkan loader does not offer the extension, `Device::new` fails with the error that slang-rhi reports. Every other device type ignores the option.

On a Vulkan device without the option, the three calls and `finish` MUST make no native label call, because the extension is then off and Vulkan forbids the call (Section 3). The three calls MUST still run every check and keep the count of open groups, so that a program gets the same errors with and without the option. The documentation of the three calls MUST name the option, because nothing reports a label that has no effect.

#### 11.12.6. Device Types

RHI-99. On a device of the type `Cpu`, `dispatch_indirect` MUST fail with the kind `Unsupported` before any native call, because slang-rhi prints a warning there and records nothing. The indirect draws need a render pass, which a device of the type `Cpu` or `Cuda` refuses (RHI-46).

This table states what each device type offers:

| Call | Vulkan, D3D12 | CUDA | CPU |
| --- | --- | --- | --- |
| `create_fence`, and with it a submission with fences | Yes, on Vulkan only with the feature `timelineSemaphore` (RHI-90) | `Unsupported` (RKB-131) | Yes |
| `dispatch_indirect` | Yes | Yes | `Unsupported` |
| `draw_indirect`, `draw_indexed_indirect` | Yes | No render pass | No render pass |
| Timestamps and read-back (RHI-96, RHI-97) | Yes | Yes | Yes |
| Debug groups and markers | On Vulkan, accepted, but without effect unless `with_debug_labels` is on (RHI-98). On D3D12, yes, with the limits of Section 3 | Accepted without effect | Accepted without effect |

#### 11.12.7. Tests of the Commands

The unit tests run under Miri. They cover the checks of the argument buffer and of an indirect draw with the operation that each refusal reports (RHI-95), of the slots of a pool (RHI-96), and of the range and the output of a read-back (RHI-97). They also cover the bytes of the three argument types, the answers of `TimestampPool::read`, `Readback::is_ready`, `Readback::read`, and `Readback::read_into` for each state of a query, and the failures of the native calls. Among these are a query of the state that fails in `is_ready`, `read`, or `read_into` of a `Readback`, and a creation of a query pool or of the buffer of a read-back that fails or gives no object.

For RHI-98, they cover nested groups, a pop without an open group, the pops of `finish`, which come before the native finish, a name with a NUL byte, and a colour value outside 0 to 1. They also cover a Vulkan device without `with_debug_labels`, on which no native label call is made and every check gives the same result.

For textures, the unit tests run both kinds of indirect draw on fakes. A draw after a bind that fails for a texture of another shape, numeric kind, usage, or format, or for a conflict of access, is refused and does not use the pipeline of the bind before it. A draw is also refused when its target is bound as a parameter, or when one bind reads a subresource that another bind writes. Binds of another mip level or layer than that of the target are accepted.

The `gpu` tests check computed values:

- A pass writes `DispatchArguments`, and the next pass runs with them. The same runs for each of the two draws, checked by pixels.
- A dispatch writes a texture, and a direct draw of the same command buffer samples the new texels.
- An indirect draw into one mip level of a texture leaves the other level unchanged.
- An indirect dispatch is refused after a bind that fails for one of the reasons that the unit tests cover, or for a sampler that suits no texture. The dispatch before that bind still runs.
- Two submissions are in flight, each with a `Readback`, and both hold the right bytes when they are read in the reverse order. `is_ready` and `read_into` return `false`, and `read` returns `None`, for a command buffer that was dropped.
- Two timestamps around a dispatch are in order, a slot refuses a second timestamp, and `read` returns `None` before the submission.
- `read` returns `None` after the submission for two pools of two slots, one with only its first slot written and one with only its last.
- The refusals on a real device, among them an indirect dispatch without a pipeline and a timestamp in a pool of another device.
- A costly pass takes longer than the shortest of several cheap passes. This test measures time, and it holds on a busy machine, because load can only make a pass longer. The costly pass cannot fall below its own work, and one undisturbed cheap pass is enough.
- A buffer, a `Readback`, and a pool are dropped right after the submission.
- A debug group holds a pass, with the debug device on and no message of the debug callback, on a device with `with_debug_labels` and on one without it.

A test on each of the CUDA and CPU devices covers the column of its device type in the table of Section 11.12.6.

### 11.13. Spheres, Swept Spheres, and Opacity Micromaps for M23

M23 adds two kinds of geometry to the bottom-level structures of Section 11.5, spheres and linear swept spheres, and opacity micromaps for triangles. Every addition keeps the rule of RHI-20.

UNS-3 of the coding standard requires a safe function to be sound for every input. The crate cannot read the contents of a raw buffer, and `slango` holds no unsafe code (SLO-2 of `docs/design/slango.md`). Each input whose contents could break valid use therefore has two paths:

- An `unsafe fn` takes raw buffers. Its `# Safety` section states what their contents must hold, from the call that records the use until the device has finished it.
- The safe `from_data` takes a data type, which checks host data and writes it into private buffers that nothing else can write. `slango` uses only this one.

The functions that size, build, and link stay safe. An error of a data type names the element that it refuses, so that `slango` can pass it on.

#### 11.13.1. Facts

This subsection is non-normative. Its line numbers are those of the recorded slang-rhi, and every fact is a reading of its source unless it says otherwise.

These facts concern the devices:

- The Vulkan backend reports `AccelerationStructureSpheres` and `AccelerationStructureLinearSweptSpheres` only from the extension `VK_NV_ray_tracing_linear_swept_spheres`, each from its own feature bit (`src/vulkan/vk-device.cpp:1038-1057`). It reports `OpacityMicromap` from `VK_EXT_opacity_micromap` on a device with synchronization 2 (`:989-1003`).
- The D3D12 backend reports `OpacityMicromap` from the ray tracing tier 1.2 (`src/d3d12/d3d12-device.cpp:995-998`). It reports the two kinds of spheres only through NVAPI (`:1030`, `:1056-1077`), which the wrapper build turns off (Section 5.2 of the sys design), so a D3D12 device of this crate never has them. Without NVAPI, a build of either fails with `SLANG_E_NOT_AVAILABLE` (`src/d3d12/d3d12-acceleration-structure.cpp:258-260`).
- DXR leaves a ray query undefined that meets a micromap without the flag `RAYQUERY_FLAG_ALLOW_OPACITY_MICROMAPS` (the DirectX Raytracing functional specification). The recorded Slang declares the flag and cannot emit it, because `RayQuery` has one generic parameter (`source/slang/hlsl.meta.slang:22891`, `:22897`) and the HLSL emitter writes only that one (`source/slang/emission/slang-emit-hlsl.cpp:2010-2016`). The entry REQ-45 of `docs/upstream-reports.md` asks Slang to emit it. Vulkan needs no flag for a ray query.
- The CUDA backend with OptiX always reports `OpacityMicromap`, and both kinds of spheres from OptiX 9.0 (`src/cuda/cuda-device.cpp:294-308`).
- `vulkaninfo` on the NVIDIA RTX 4070 Laptop GPU with the driver 620.85.02 lists `VK_EXT_opacity_micromap`, with a largest subdivision level of 12 for both formats, and does not list `VK_NV_ray_tracing_linear_swept_spheres`. lavapipe lists neither.

These facts concern the geometries:

- OptiX refuses an index buffer for spheres (`src/cuda/optix-api-impl.cpp:453-456`).
- For linear swept spheres, OptiX requires an index buffer, the chained end caps, and the successive mode (`:493-504`), and it never reads the format of the indices, so they are 32-bit (`:506-523`). Vulkan requires an index buffer in the successive mode (`VUID-VkAccelerationStructureGeometryLinearSweptSpheresDataNV-indexingMode-10427`) and radii of at least 0 (`VUID-VkAccelerationStructureGeometryLinearSweptSpheresDataNV-radiusData-10426`).
- For both kinds, OptiX takes only positions of `RGB32Float` and radii of `R32Float` (`:445-452`, `:485-492`).
- The chapter "Acceleration Structure Update Rules" of the Vulkan specification forbids in general that an update changes indices, which covers those of swept spheres. No source was found that OptiX forbids it.
- slang-rhi creates the built-in intersection modules of OptiX with the build flags 0. RKB-141 records which structures rays then miss and which they hit. Rays hit several structures whose flags differ from 0, so the tests do not confirm that the flags must match those of the acceleration structure. That rule rests on these sources:
  - The OptiX programming guide, seen only in the output of a search and not read on its page.
  - An NVIDIA employee in the developer forum: "all the buildFlags need to match".
  - Pull request 25 of `warp-optix`, which reports a CUDA fault for curves after a mismatch with `PREFER_FAST_BUILD`.
- One Vulkan flag serves both pipeline flags of spheres (`src/vulkan/vk-utils.cpp:324-326`). OptiX loads one built-in intersection module for each flag, and a hit group selects it with the intersection name `__builtin_intersection__sphere` or `__builtin_intersection__linear_swept_spheres` (`src/cuda/optix-api-impl.cpp:949-983`, `:1010-1019`). On Vulkan and D3D12, the hit group names no intersection.

These facts concern the micromaps:

- `getMicromapSizes` and `createMicromap` of `IDevice` take their descriptors by reference (`include/slang-rhi.h:4103`, `:4118`). `ICommandEncoder::buildMicromap` takes the scratch as a `BufferOffsetPair` by value (`:2958`), so its slot is a placeholder of the bindings (RSYS-50 of the sys design).
- A build of triangles reads its link from an `AccelerationStructureOpacityMicromapDesc` in the chain `next` of the input (`:1394-1395`, `:1622-1628`). The command list copies the link and its usage counts, and retains the micromap and the index buffer until the command buffer completes (`src/command-list.cpp:222-240`). The header requires that the micromap stays alive while a structure built with the link may be used (`include/slang-rhi.h:1609-1610`).
- The debug device refuses a link without usage counts (`src/debug-layer/debug-helper-functions.cpp:331-337`).
- slang-rhi offers no copy, compaction, or update of a micromap, and it does not report the largest subdivision level of a device.
- The Vulkan specification guarantees a level of 3 only, for both formats (its table of required limits). OptiX takes the levels up to 12 (`OPTIX_OPACITY_MICROMAP_MAX_SUBDIVISION_LEVEL`).
- An update may not change the indices of a link. OptiX requires that "all opacity micromap inputs must remain unchanged between the initial AS builds and their subsequent refits" without the build flag `OPTIX_BUILD_FLAG_ALLOW_OPACITY_MICROMAP_UPDATE` (`optix_types.h:1239-1242` of `external/optix-dev`), and the DXR specification on `OpacityMicromapIndexBuffer` and the chapter "Acceleration Structure Update Rules" of the Vulkan specification forbid the change as well.
- In the linear mode, OptiX gives the triangle `i` the entry `i` (`optix_types.h:436-437` of `external/optix-dev`), so a link with a base above 0 has no linear form there.
- The deletion of a micromap is deferred as that of an acceleration structure is (`src/vulkan/vk-acceleration-structure.cpp:112-116`).
- Every buffer that the crate creates starts its own allocation. The Vulkan backend binds it at the offset 0 of its own memory (`src/vulkan/vk-buffer.cpp:179`), the D3D12 backend creates a committed resource (`src/d3d12/d3d12-resource.cpp:135`), and the CUDA backend aligns it to 128 bytes (`src/cuda/cuda-buffer.cpp:93`), which is what OptiX requires of a micromap array.
- Vulkan requires the addresses of the data and the records of a micromap build to be multiples of 256 (`VUID-vkCmdBuildMicromapsEXT-pInfos-07515`), and that of the scratch to be a multiple of `minAccelerationStructureScratchOffsetAlignment` (`VUID-vkCmdBuildMicromapsEXT-pInfos-07514`). OptiX requires 128 bytes for the data (`optix_types.h:1294` of `external/optix-dev`) and 8 bytes for the records (`OPTIX_OPACITY_MICROMAP_DESC_BUFFER_BYTE_ALIGNMENT`). slang-rhi aligns none of these addresses itself, so `build_micromap` checks those of the data and the records (RHI-104).
- In the record of an entry, the offset of the data can be any byte on Vulkan, whose specification calls it "a byte aligned value".

#### 11.13.2. Spheres and Linear Swept Spheres

RHI-100. `DeviceInfo` MUST offer `spheres`, `linear_swept_spheres`, and `opacity_micromaps`, read once by `Device::new` from the features `AccelerationStructureSpheres`, `AccelerationStructureLinearSweptSpheres`, and `OpacityMicromap`. Each use in this table MUST fail with the kind `Unsupported` before any native call when the device lacks the feature, because the use is then not valid use of the graphics API (RHI-31):

| Feature | Uses that need it |
| --- | --- |
| `spheres` | Inputs of spheres, and `RayTracingPipelineFlags::SPHERES` |
| `linear_swept_spheres` | Inputs of linear swept spheres, and `RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES` |
| `opacity_micromaps` | Every call on a micromap, a link to one, `BufferUsage::MICROMAP_BUILD_INPUT`, `AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE`, and `RayTracingPipelineFlags::OPACITY_MICROMAPS` |

On a device of the type `D3d12`, `opacity_micromaps` MUST be `false` whatever slang-rhi reports. A ray query there needs a flag that the recorded Slang cannot emit (Section 11.13.1), and the crate cannot see a ray query inside a ray tracing pipeline, so it could not refuse one. The feature can be added there once Slang emits the flag.

`Operation` gains one operation for each new call.

RHI-101. `AccelerationStructureBuildInputs` MUST gain the variant `Spheres`, a slice of `AccelerationStructureBuildInputSpheres<'a>`, which `new(vertices: SphereVertices<'a>)` or `from_data(&'a SphereData)` creates and `with_flags(AccelerationStructureGeometryFlags)` changes. `SphereVertices<'a>` is `Copy` and has these functions:

- `unsafe fn new(positions: &'a Buffer, radii: &'a Buffer, count: u32)` takes positions of three `f32` values with the stride 12 and radii of one `f32` value with the stride 4, both at the offset 0. One buffer may hold both.
- `unsafe fn with_position_layout(offset: u64, stride: u32)` and `unsafe fn with_radius_layout(offset: u64, stride: u32)` change them.

The build MUST fail with `InvalidArgument` when a count is 0, an offset or a stride is not a multiple of 4, a stride is smaller than its element, a span leaves its buffer by the arithmetic of RHI-33, or a buffer lacks `ACCELERATION_STRUCTURE_BUILD_INPUT`. Otherwise, the device would read past a buffer.

The caller of `SphereVertices::new` promises that every position is finite and that every radius is finite and not negative. The caller of a layout function makes the same promise for the new layout, because the device then reads other bytes.

`SphereData::new(device: &Device, positions: &[[f32; 3]], radii: &[f32]) -> Result<SphereData>` MUST check these values, and that the two slices have the same length and are not empty, and MUST fail with `InvalidArgument` otherwise.

The input takes no indices, because OptiX refuses them and Vulkan builds the wrong number of spheres with them (RKB-140). They can be added later without a breaking change.

On every device type, spheres and linear swept spheres (RHI-102) take the same `AccelerationStructureBuildFlags` as other inputs, so they can be updated and compacted. On OptiX, rays miss linear swept spheres built with `PREFER_FAST_BUILD` (RKB-141).

The API documentation of `AccelerationStructureBuildFlags` MUST state this failure and its remedy, because the crate does not guard against the defect and no error tells the user of it. It MUST also state that other flags on linear swept spheres, and any flag on spheres, may lead to a wrong trace, because the cause is not confirmed and passing tests do not rule out other failures.

RHI-102. `AccelerationStructureBuildInputs` MUST gain the variant `LinearSweptSpheres`, a slice of `AccelerationStructureBuildInputLinearSweptSpheres<'a>`, with these functions:

- `unsafe fn new(vertices: SphereVertices<'a>, indices: &'a Buffer, index_count: u32, mode: LinearSweptSpheresIndexingMode)`.
- `from_data(&'a LinearSweptSpheresData)`.
- `with_end_caps(LinearSweptSpheresEndCaps)`, which is `Chained` by default and can be `None`.
- `with_flags(AccelerationStructureGeometryFlags)`.

In the mode `List`, each pair of indices gives one segment, so the build MUST refuse an odd count with `InvalidArgument`, and the count of primitives is half the count of indices. In the mode `Successive`, each index `k` gives the segment from the vertex `k` to the vertex `k + 1`, and the count of primitives is the count of indices.

The build MUST check the vertices as RHI-101 does, and that the index buffer has the usage and holds an index count above 0 of 32-bit indices at the offset 0. On a device of the type `Cuda`, it MUST refuse the mode `List` and the end caps `None` with `Unsupported` before any native call, because OptiX takes neither.

The indices are always 32-bit and always present, so one form with the mode `Successive` and the default end caps is valid on every device type that offers the geometry.

The caller of `new` promises that every index is below the vertex count, and in the mode `Successive` that `k + 1` is too. The caller also promises that an update has the same index values as the build of its source, because a raw buffer gives the crate no values to compare.

`LinearSweptSpheresData::new(device: &Device, positions: &[[f32; 3]], radii: &[f32], indices: &[u32], mode: LinearSweptSpheresIndexingMode) -> Result<LinearSweptSpheresData>` MUST check the vertices as `SphereData` does, the count of indices as the build does, and that each index keeps this promise, and MUST fail with `InvalidArgument` otherwise.

For both kinds of geometry, the destination of a build is of the kind `BottomLevel`, and the shape that an update keeps (RHI-33) holds the counts, the flags, the mode, and the end caps. For swept spheres from `LinearSweptSpheresData`, it also holds the index values when the build has `ALLOW_UPDATE`, because only a structure built with that flag can be the source of an update. An update with other values MUST fail with `InvalidArgument` on every device type, because Vulkan forbids it and the crate stays on the safe side on CUDA (Section 11.13.1). The values are compared, so an update takes equal data that the program created again. An update between an input from data and one from a raw index buffer MUST fail with `InvalidArgument`.

#### 11.13.3. Opacity Micromaps

RHI-103. The crate MUST offer a micromap as a `Micromap`, which holds its `Device`, its size, and a state that its clones share, with these calls:

- `Device::micromap_sizes(&self, desc: &MicromapBuildDesc<'_>) -> Result<MicromapSizes>` returns the size of the micromap and that of its scratch, after the checks of RHI-104 on the descriptor.
- `Device::create_micromap(&self, size: u64) -> Result<Micromap>` refuses a size of 0 with `InvalidArgument`.
- `CommandEncoder::build_micromap(&mut self, desc: &MicromapBuildDesc<'_>, micromap: &Micromap, scratch: &Buffer) -> Result<()>` records the build.

A `MicromapBuildDesc` comes from `from_data(&MicromapData)` (RHI-104) or from `unsafe fn new(data, triangles, usage)`, which takes these three values:

- `data: &Buffer` holds the opacity values of the entries.
- `triangles: &Buffer` holds one record of 8 bytes for each entry. `MicromapTriangle` has the fields `data_offset: u32`, `subdivision_level: u16`, and `format`, and `to_bytes() -> [u8; 8]` gives the record.
- `usage: &[MicromapUsage]` is the histogram of the entries. `MicromapUsage` has the fields `count`, `subdivision_level`, and `format`, an `OpacityMicromapFormat` of `TwoState` or `FourState`.

`with_flags` sets `MicromapBuildFlags`, which has `PREFER_FAST_TRACE` and `PREFER_FAST_BUILD`. The flag `AllowCompaction` of the header is left out, because slang-rhi offers no copy of a micromap.

The descriptor takes no offsets into its two buffers, so the device reads each from its first byte, whose alignment RHI-104 checks.

RHI-104. `build_micromap` MUST check every condition of this list before the native call, and MUST fail with `InvalidArgument` when one does not hold:

- Every object belongs to the device of the encoder. The two inputs have `MICROMAP_BUILD_INPUT`, and the scratch has `UNORDERED_ACCESS` and `DeviceLocal` memory and is neither input.
- The flags hold no bit outside their `all()` and not both preferences.
- The histogram is not empty, holds no pair of a level and a format twice, and has only counts above 0, whose sum does not overflow.
- Each level is at most 12.
- The buffer of the records holds 8 bytes for each entry of the histogram.
- The device address of the data is a multiple of 256 on Vulkan and of 128 on CUDA. That of the records is a multiple of 256 on Vulkan and of 8 on CUDA.
- The micromap and the scratch have at least the sizes that `getMicromapSizes` reports for the descriptor.
- No earlier call recorded a build of the micromap.

A micromap is therefore built at most once. The recording marks it, so a second build is refused even when the program dropped the first command buffer, and the program creates another micromap. The micromap counts as built once a submitted command buffer has built it.

A rebuild would change a micromap under the structures that link it, and the crate would have to track stale links as RHI-36 tracks stale structures. With one build, a link cannot go stale.

The caller of `MicromapBuildDesc::new` promises these conditions, from the size query or the recording, whichever uses the descriptor, until the device has finished with it:

- The records agree with the histogram.
- The data of each record lies inside the data buffer, at an offset with the alignment that the graphics API needs (Section 11.13.1).
- Each level is within the limit of the device.

`MicromapData::new(device: &Device, entries: &[MicromapEntry]) -> Result<MicromapData>` MUST lay out the data of the entries without gaps and compute the records and the histogram. A `MicromapEntry` holds a level, a format, and the packed bits. The bits have exactly `4^level * b / 8` bytes for `b` bits for each micro-triangle, and at least 1 byte, and any other length MUST fail with `InvalidArgument`.

`MicromapData::new` MUST fail with `Unsupported` for a level above 3 on Vulkan, or above 12 on CUDA. slang-rhi does not report the limit of the device, so the safe path stops at the level that every device of the type takes (Section 11.13.1). The entry REQ-44 of `docs/upstream-reports.md` asks slang-rhi to report the limit, and the bound can be raised later without a breaking change.

RHI-105. `AccelerationStructureBuildInputTriangles::with_opacity_micromap(OpacityMicromapLink<'a>)` MUST link a micromap to a geometry of triangles. `OpacityMicromapLink<'a>` has these functions:

- `unsafe fn new(micromap: &'a Micromap, usage: &'a [MicromapUsage], base: u32)` gives a linear link, in which the triangle `i` uses the entry `base + i`. No function changes the base later, because the usage holds for one base only.
- `unsafe fn with_indices(indices: &'a Buffer)` gives an indexed link, with one 32-bit index for each triangle at the offset 0.
- `from_data(micromap: &'a Micromap, data: &'a OpacityMicromapLinkData) -> Result<Self>` gives the link that the data describes.

`usage` counts how often the triangles of the geometry use the entries of each level and format. `OpacityMicromapSpecialIndex::to_bits() -> u32` gives the four index values that name no entry: fully transparent, fully opaque, fully unknown transparent, and fully unknown opaque, which are -1 to -4.

`acceleration_structure_sizes` and `build_acceleration_structure` MUST fail with `InvalidArgument` when one of these conditions does not hold:

- The micromap is built and belongs to the device.
- The usage meets the conditions of the histogram in RHI-104, and each of its pairs of a level and a format occurs in the histogram of the micromap.
- For a linear link, the sum of the usage is the count of triangles, and the base plus that count is at most the count of entries.
- For an indexed link, the sum of the usage is at most the count of triangles. Equal indices count each time, and special indices do not count. The index buffer has `ACCELERATION_STRUCTURE_BUILD_INPUT` and holds one index for each triangle.
- For a link from `OpacityMicromapLinkData`, the count of triangles of the data is that of the geometry.

On a device of the type `Cuda`, a linear link with a base above 0 MUST fail with `Unsupported`, because OptiX has no such link (Section 11.13.1). `OpacityMicromapLinkData::linear` refuses it for data, and `acceleration_structure_sizes` and `build_acceleration_structure` refuse it for a raw link. An indexed link reaches the same entries.

A link whose indices are all special has an empty usage, which the crate refuses, because the debug device of slang-rhi does.

The caller of `new` promises that the usage is the histogram of the entries that the triangles name. The caller of `with_indices` promises that each value is a special index or, with the base, names an entry of the micromap, and that the usage of the link is the histogram of the entries that the indices name. That caller also promises that an update has the same index values as the build of its source.

`OpacityMicromapLinkData` has two constructors. Both MUST compute the usage, and MUST fail with `InvalidArgument` when a triangle would name an entry past those of the `MicromapData`:

- `linear(data: &MicromapData, base: u32, triangle_count: u32) -> Result<OpacityMicromapLinkData>` gives the triangle `i` the entry `base + i`.
- `indexed(device: &Device, data: &MicromapData, indices: &[OpacityMicromapIndex]) -> Result<OpacityMicromapLinkData>` takes one index for each triangle, which is an entry or a special index.

A micromap keeps the identity of the `MicromapData` that it was built from. `OpacityMicromapLink::from_data` MUST fail with `InvalidArgument` for a micromap that was not built from the `MicromapData` of the link data, because the checked indices and usage hold for that data only.

RHI-106. From the submission of its build, the shared state of a bottom-level structure (RHI-32) MUST hold a clone of each micromap that its contents link, because the micromap must outlive the structure and slang-rhi does not ensure it (Section 11.13.1). A copy or a compaction MUST take the clones of its source. An update MUST link the same micromaps in the same way as the build, with the same usage and base, linear or indexed, or fail with `InvalidArgument`.

For an indexed link from `OpacityMicromapLinkData`, an update MUST also have the same index values, compared by value as RHI-102 compares those of swept spheres. An update between a link from data and one with a raw index buffer MUST fail with `InvalidArgument`. For two raw index buffers, the promise of `with_indices` covers the values (RHI-105).

A top-level structure keeps the micromaps alive as well, because it holds the shared state of its bottom-level structures (RHI-37).

The crate leaves out the build flags `AllowOpacityMicromapUpdate` and `AllowDisableOpacityMicromaps` and the instance flag `DisableOpacityMicromaps`. That instance flag is valid only for a structure built with the second build flag, and a later rebuild can change the flags of a structure that an instance already names.

RHI-107. The value that holds the raw inputs of a build MUST own each `AccelerationStructureOpacityMicromapDesc` and its usage counts in heap storage that lives until the native call returns, and `next` MUST point to that storage. Otherwise, a move of the inputs would leave the native call with a dangling pointer. The pointer is needed for the call only, because slang-rhi copies the descriptor and the counts (Section 11.13.1).

#### 11.13.4. Pipelines and Traces

RHI-108. `RayTracingPipelineDesc::with_flags(RayTracingPipelineFlags)` MUST set the geometry that a pipeline can trace beside triangles and boxes: `SPHERES`, `LINEAR_SWEPT_SPHERES`, and `OPACITY_MICROMAPS`, with no flag by default. `HitGroupDesc::with_built_in_intersection(BuiltInIntersection)` MUST mark a hit group for `Spheres` or `LinearSweptSpheres`. `create_ray_tracing_pipeline` MUST fail with `InvalidArgument` when a hit group names an intersection entry point and a built-in intersection, or when the descriptor lacks the flag of a built-in intersection.

The crate passes OptiX the intersection name of Section 11.13.1, and a null name on every other device type, so one descriptor works on all of them. The hit group still needs an entry point of RHI-38, because a built-in intersection is not an entry point.

The shader chooses the hit group that a ray reaches. The crate therefore does not detect a sphere or a swept sphere that a ray reaches through a hit group without the matching built-in intersection, just as it does not detect a box that a ray reaches through a hit group without an intersection entry point. This is the one exception of M23 to UNS-3, and the documentation of `with_built_in_intersection` MUST state it.

RHI-109. `CommandQueue::submit` MUST refuse, with `InvalidArgument` and a message that names the missing flag, a ray tracing pass in which a bound top-level structure needs a flag that the pipeline bound with it lacks. It MUST then submit nothing and change no state. A bind counts only when a dispatch of rays with every extent above 0 used it.

A bind that failed, or that a later bind replaced before any such dispatch, therefore does not count. For a bind that counts, the crate checks every structure that its closure set, even one that the closure replaced or that the shader never reads, so the check can refuse too much but never too little. The check on stale structures (RHI-36) covers every bind, with or without a dispatch.

The shared state of a bottom-level structure records which of the three flags its contents need, and a copy carries the record. For a top-level structure, the check reads the records of the structures that it names, which still describe what its build read, because the structure is not stale (RHI-36). The check runs at the submission, because a structure may change between its binding and the submission (RHI-36).

A dispatch of rays with every extent above 0, by a pipeline that uses the bindless heap (RHI-87), can also reach each top-level structure in an attached table. `CommandQueue::submit` MUST therefore apply the same refusal to every such entry, with the contents that the entry has at the place of the pass among the commands. When several such pipelines dispatch in one pass, it MUST compare each entry with the flags that all of them have, because it does not record which pipeline reaches which entry.

This check does not depend on the walk over the handles of a buffer or on its shared results (RHI-88). It therefore also refuses a pipeline for an entry that its shader never traces. The program then sets the flag, or dispatches in an encoder without that table.

A trace of geometry that the pipeline does not allow is not valid use of the graphics API. A ray query needs no flag on Vulkan, so the check does not cover a compute pass.

#### 11.13.5. Threading, Invariants, and the Fake

`Micromap` implements `Clone` as the handles of Section 6.4 do. `Micromap`, `MicromapBuildDesc`, `OpacityMicromapLink`, `SphereVertices`, the two inputs, and the four data types hold a native object or borrow one, so they are neither `Send` nor `Sync`. The flags, the enumerations, `MicromapSizes`, `MicromapUsage`, and `MicromapTriangle` are both (RHI-13).

M23 adds these rows to the invariants of Section 9.2:

| Invariant | Kept by |
| --- | --- |
| Every build of spheres, swept spheres, or a micromap stays within its destination, its scratch, and the buffers of its inputs, and reads only contents that valid use allows | The checks and the data types of RHI-101, RHI-102, RHI-104, and RHI-105, or the promise of the caller of an unsafe function |
| No structure links a micromap that is not built or that changes later | The single build of RHI-104 and the check of RHI-105 |
| Every micromap lives while a structure that links it can be traced | The clones of RHI-106 and the deferred deletion of slang-rhi |
| Every `next` pointer of a build points to live storage | RHI-107 |
| No ray tracing pass traces geometry that its pipeline does not allow | RHI-109 |

The unit tests MUST call `record_build` and `record_micromap_build` against the command encoder of the fake (Section 10.2), because a test of one check alone does not show that a build runs the check before the native call.

#### 11.13.6. Tests

The unit tests cover the cases below. They run under Miri, except those in the modules `ffi` (Section 10.1), which check the recording of the builds, the raw inputs and the links of the data types, and the refusals of a device without the features.

- The encoding of each input: every offset, stride, mode, end cap, count, and flag, and the link with its base and its `next` pointer.
- Every refusal of RHI-100 to RHI-105 and of RHI-108, except those that `micromap_sizes` and `create_micromap` make after their check of the feature (Section 10.2), and the refusal of RHI-106 for an update with another micromap, usage, base, or indexing, or with a link on one side only.
- An update with other index values of a link or of swept spheres, which is refused, one with equal data that was created again, which is accepted, and one between data and a raw index buffer, which is refused.
- The refusal of a linear link with a base above 0 on CUDA, from data and from raw buffers.
- The absence of opacity micromaps on D3D12, whatever slang-rhi reports.
- The data, records, histogram, and usage that the data types compute, the bound on the level for each device type, and a link to a micromap that was built from other data.
- The clones of a micromap through a build, an update, a copy, and a drop of every handle.
- The second build of a micromap, also after a drop of the first command buffer.
- The check of RHI-109 for each flag.
- The check of RHI-109 for the entries of an attached table: each entry that a pipeline can reach, the flags that several pipelines of one pass share, the contents of an entry at its pass, and no check for an entry that no dispatch can reach.
- The intersection names that OptiX gets, and the null name on the other device types.

The `gpu` tests of micromaps on Vulkan compare each result with a computed value, through a ray query and through a ray tracing pipeline:

- Entries in the 2-state format at the levels 0 and 1.
- Unknown states of the 4-state format, which give candidates of a ray query and run the any-hit entry point.
- The 2-state override by the instance flag. No test uses the ray flag `RAY_FLAG_FORCE_OMM_2_STATE` (Section 10.4).
- The special indices.
- An update, a compaction, and a drop of every handle before the trace.

The test `rays_meet_the_states_of_a_micromap_that_they_reach_only_through_a_handle` traces a micromap through a table. Without the flag of RHI-108, the submission is refused and the result buffer stays unchanged. With it, the ten rays meet the same computed states as in the test of a linear link. The test also skips without bindless resources (RHI-89).

The tests that trace a micromap on Vulkan skip on lavapipe, which lacks the extension (Section 11.13.1).

The `gpu` tests on a CUDA device with OptiX trace spheres and linear swept spheres, and check the hit distance, the index of the primitive, `IsSphereHit` or `IsLssHit`, and the position and the radius that the shader reads. They also trace a micromap, and check the refusal of a pipeline without the flag. No test of this crate builds either kind with `PREFER_FAST_BUILD` (RKB-141). These tests check the hit distances after a build with `PREFER_FAST_TRACE`, an update, or a compaction:

- `rays_hit_spheres_built_for_fast_trace_on_optix` and `rays_hit_strands_built_for_fast_trace_on_optix`
- `rays_hit_updated_spheres_on_optix` and `rays_hit_updated_strands_on_optix`
- `rays_hit_compacted_spheres_on_optix` and `rays_hit_compacted_strands_on_optix`

On a Vulkan device without `VK_NV_ray_tracing_linear_swept_spheres`, a test checks the `Unsupported` errors and their text. The tests that trace spheres or linear swept spheres on Vulkan skip there. One of them, `rays_hit_spheres_and_strands_of_a_structure_that_they_reach_through_a_handle`, reaches them through a table. Section 10.4 states which adapters lack the extension.

A test of `gpu/ray_tracing/portable.rs` creates a pipeline with each flag of RHI-108. The flag is refused on a device without its feature, and otherwise the pipeline traces triangles and boxes as one without flags does.

The three tests of `tests/rhi/ffi.rs` compile shaders with `slang-compiler` and need no device:

- The intrinsics of spheres and swept spheres, and their ray queries, compile to SPIR-V with the expected capabilities, built-ins, and instructions.
- The shaders of the `gpu` tests of spheres and micromaps compile to SPIR-V, so an error in one shows on a machine without the feature.
- The shaders of the pipelines of these tests compile to CUDA source.

On Vulkan and D3D12, a test that needs a feature of RHI-100 takes its device through the helper of RHI-41 and skips under ARCH-82 of the architecture design when the device lacks that feature. On OptiX, it takes its device through the helper of RHI-48 and fails without the feature.

## 12. Crate Documentation

RHI-17. The crate-level documentation MUST state the compute path with a runnable example of the `gpu` tier marked `no_run`, that the crate always builds Slang and slang-rhi from source and what that build needs, the platforms of Section 7 of the sys design with the need of a program on Windows for `dxcompiler.dll`, that no type that holds a native object is `Send` or `Sync` and why, that the debug callback object of a device is never freed, that a panic in the debug callback or a C++ exception that escapes slang-rhi aborts the process, and a `# Features` section that names the Cargo features of the crate with their defaults. The methods of the compute path point to that example instead of repeating it.

It also has these sections:

- "Errors in the closure of a pass" states how a closure returns an error of the program's own, and how to name the error type where the compiler cannot infer it (RHI-9).
- "Unset parameters" states RHI-58 for each device type.
- "Changes from 0.2.0-alpha.1" lists each change of the API from that release to `1.0.0`.
- "Changes from 1.0.0" lists each change of the API since `1.0.0`.

From the rendering phase, the crate-level documentation also states the path of a draw, the textures and pipelines that the crate creates, render passes in its section on ownership and threads, the undefined contents of a texture without initial data on Vulkan, the depth clamping of Vulkan (RKB-9), and what the crate does not cover.

From M14, the crate-level documentation also states the path of a ray query and of a dispatch of rays, the three features of RHI-31 and the kind `Unsupported`, that a structure counts as built only once a submitted command buffer has built it, that a top-level structure keeps the bottom-level structures of its last build alive (RHI-37), and the limits that it does not check: the indices of a build (RHQ-21), a payload larger than the stated size, and a recursion above the limit of the device (RHI-38).

From M15, the crate-level documentation also states for the CUDA and CPU device types the run-time needs of Section 11.6.2, the option of RHI-44 with the fallbacks of Slang that it does not rely on, the limits that a device does not report (RHI-45), the calls that each type refuses (RHI-46), the wait of RHI-47, the differences of Section 11.6.5 with RKB-15, and the refusals of RHI-110 with the `TensorView` that no call sets and the forms that the rule does not find. It states, with a link to the crate documentation of `slang-rhi-sys`, that the feature `optix` links code under the NVIDIA SDK licence into the program (RSYS-22 of the sys design).

From M16, the crate-level documentation also states the limit on overlapping uploads on Vulkan (RKB-20).

From M17, the crate-level documentation also states the path of a cooperative vector from the list of combinations to a converted matrix, that only a Vulkan device with the feature offers these calls, and what the crate cannot check: the combinations that a shader uses, the offsets inside a shader, which MUST be multiples of 64 bytes for a matrix and of 16 for a vector, and the bounds of an access through a device address.

From M20, the crate-level documentation also states the shapes, formats, and views of textures, the order of the subresources of initial data, the rule of RHI-64, and the rule of RHI-69 with the duty that it leaves to the shader: which textures a linear sampler and a comparison sampler may sample. It states that a view of one layer of a 2D array is still an array, that the crate draws into no cube texture (RHI-65), and that it offers no bias of the level of detail (RKB-111).

It also MUST name these limits, because the crate accepts each input and the result is wrong or undefined without an error:

- On Vulkan and D3D12, a bind that reads one layer of a texture and writes another layer of the same mip level, or a draw that samples one and draws into the other, can leave one of the two in the wrong state (RKB-110). A program avoids this with separate textures.
- On CUDA, a sampler has no effect on the values that a shader reads, because a shader reads each texture with settings that belong to the texture (Section 11.10.1). A shader reads textures of floating-point and normalized formats with linear filters and repeating coordinates. For these formats, a level of detail between two mip levels gives a linear blend of both, whatever mip filter and range of levels the sampler has (RHI-66). A sample of a texture of integers away from the texel centres has no specified value, even with the filter `Point` (RKB-119). A kernel therefore reads integers with `Load` or samples them at the texel centres. For a cube, only the sample is possible, because Slang rejects `Load` of a cube for CUDA.
- On CUDA, the result of `Gather` is not specified, because slang-rhi creates the array without the flag that CUDA requires for it (RKB-129, read in the source and not observed).
- On Vulkan, two uploads of one encoder into the same mip level and layer have no order (Section 11.10.2).

From M21, the crate-level documentation also states these points:

- The path from a resource table to a handle in a shader, which only a Vulkan or D3D12 device with the feature offers.
- The two calls that write handles into a buffer (RHI-83).
- The duties of the shader (Section 11.11.7).
- The limit of RKB-110, which also affects an entry of a table that shares a mip level, but no layer, with another entry, a parameter, or a target that needs another state (RHI-86).
- The defect WKB-4 of WARP, and that the tables have run on D3D12 with WARP only (Section 10.4).

From M22, the crate-level documentation also states how a program follows its submissions with a fence and reads results with a `Readback` or a `TimestampPool` without a wait, what a caller of `IndirectPromise::new` promises (RHI-95), what each device type offers (Section 11.12.6), and that debug groups need `DeviceDesc::with_debug_labels` on Vulkan.

From M23, the crate-level documentation also states the three features of RHI-100, the pipeline flags of RHI-108, that no D3D12 device offers any of the three, that a micromap is built at most once, the safe path from host data with its bound on the level (RHI-104), and the hit group that the crate cannot check (RHI-108). It MUST say that the support of spheres and swept spheres on Vulkan is untested, because no test of the crate has run them on Vulkan hardware (Section 10.4). The documentation of the items does not repeat this.

## 13. Security Considerations

The threat model has four parts:

1. A program passes shader source that an attacker controls through `slang-compiler` to a device, and parameter values and buffer contents that the attacker controls to a dispatch.
2. A program calls the API in an order or with values that its author did not foresee, such as a range past the end of a buffer.
3. slang-rhi and the graphics driver run inside the program's process and report messages through the debug callback from threads of the driver.
4. The debug callback runs the user's code inside a call of slang-rhi.

Unsafe code and FFI invariants. Section 9 lists what the crate relies on and what keeps it. The crate guarantees its callers that no safe call reaches undefined behaviour, on the reading of Section 7 for devices on several threads within the conditions of valid use that Section 9.1 checks, and as long as the caller of an unsafe function, such as `IndirectPromise::new`, keeps its contract.

Untrusted shader source and file paths. The crate passes no path or source to Slang itself. Shader source reaches Slang through `slang-compiler`, with the considerations of Section 17 of the `slang-compiler` design. A shader that an attacker controls runs on the GPU with the buffers that the program binds, and can read and write them. On a CPU or CUDA device, it runs like native code of the process, and RHI-110 does not contain it, so a program loads only source that it trusts there.

Build scripts that run native builds. The crate has no build script. Its dependencies build Slang and slang-rhi, as Section 11 of the sys design states.

Dependencies. The crate depends on `slang-rhi-sys`, `slang-compiler-sys`, `slang-compiler`, and `bitflags`, whose versions the workspace fixes.

Programs of the system at run time. With the features of RHI-42, a device runs code of the system that no hash of the build fixes. A CUDA device loads the NVIDIA driver and NVRTC, and NVRTC reads the headers of the directory of RHI-44, so a program names a directory that only trusted users can write. A CPU device makes Slang run the `g++` that `PATH` names on Linux, or the Microsoft compiler that `vswhere` finds on Windows, and load the shared library that it builds into the process, so the `PATH` of such a program decides which compiler runs with the program's privileges. OptiX writes its cache under `/var/tmp` on Linux when a CUDA device opens (Section 3.2).

These attacks are out of scope:

- A malicious graphics driver or Vulkan loader, which runs with the full privileges of the program.
- A shader that hangs the GPU or reads data that the program bound to it, which is the program's choice of what to bind.
- Attacks on the repository itself, which are a matter of access control.

The residual risk has six parts:

1. slang-rhi documents no threading rule, so the soundness of devices on several threads rests on a reading of its Vulkan backend (Section 7).
2. A defect of slang-rhi or of the driver can corrupt memory of the process, and slang-rhi aborts the process on a failed assertion in every build type (Section 3.3 of the sys design).
3. A panic of the user's debug callback, and a call from it into `slang-compiler` or into this crate while slang-rhi is inside a call, abort the process (Sections 6.4 and 8).
4. The crate leaks the debug callback object of each device (RHI-6).
5. The conditions of valid use that the crate does not check, which Section 9.1 lists, can reach the driver.
6. A `PATH` or a directory of OptiX headers that an attacker controls runs the attacker's compiler, or compiles the attacker's headers, inside a program that opens a CPU or a CUDA device.

## 14. Operational Considerations

### 14.1. Cargo Features

This table lists the Cargo features of the crate (RHI-42). Every feature is off by default, and every build builds the vendored Slang and slang-rhi (RHI-1).

| Feature | Default | Enables |
| --- | --- | --- |
| `cuda` | Off | The feature `cuda` of `slang-rhi-sys`, so a device of the type `Cuda` opens |
| `optix` | Off | `cuda`, the feature `optix` of `slang-rhi-sys`, ray tracing on a CUDA device, and the option of RHI-44 |
| `cpu` | Off | The feature `cpu` of `slang-rhi-sys`, so a device of the type `Cpu` opens |

### 14.2. Environment Variables

The crate reads no environment variable. Its dependencies read those of Section 12.2 of the sys design and of `slang-compiler`. At run time, slang-rhi reads `CUDA_PATH` to find NVRTC for a CUDA device, and Slang and the dynamic loader read `PATH` and the search path of shared libraries (Section 3.2). The test binary reads `SLANG_RUST_REQUIRE_RAY_TRACING`, `SLANG_RUST_REQUIRE_CUDA`, `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS`, `SLANG_RUST_REQUIRE_BINDLESS`, and `SLANG_RUST_OPTIX_INCLUDE_DIR` (RHI-41, RHI-48, RHI-57, RHI-89).

### 14.3. Platforms and Minimum Supported Rust Version

The crate builds where `slang-rhi-sys` builds, which is Linux with the GNU C library with the Vulkan backend and x86_64 Windows with the Microsoft toolchain with the D3D12 backend (RSYS-13 of the sys design). It is tested on x86_64 Linux on lavapipe and on an NVIDIA adapter, and on x86_64 Windows on WARP. A program on Windows that creates a pipeline needs `dxcompiler.dll` on its `PATH` or beside its executable, which the Windows SDK ships and which the program provides, by the owner's decision of 2026-11-18 (Section 4.1 of the sys design). The crate documentation states this. With the features of RHI-42, it also opens CUDA and CPU devices on both platforms. The CPU device is tested in CI on x86_64 Linux and Windows and in the development container, and the CUDA device only on the NVIDIA RTX 4070 of the development container (Section 11.6.6). It uses the workspace's `rust-version`.

### 14.4. Failure Modes

| Failure | Reported by | Recovery |
| --- | --- | --- |
| No Vulkan loader, driver, or adapter on Linux, or no D3D12 adapter on Windows | `ErrorKind::NoDevice` from `Device::new` | Install the Vulkan loader and a driver, such as lavapipe, or use a Windows with D3D12 |
| No `dxcompiler.dll` on Windows | `ErrorKind::Compile` from `create_compute_pipeline` or `create_render_pipeline`, by a reading of the source (Section 7.3 of the sys design) | Put the directory of `dxcompiler.dll` of the Windows SDK on `PATH`, or copy the DLL beside the executable |
| An adapter of another device type, or one that slang-rhi no longer lists | `ErrorKind::InvalidArgument` from `Device::new` | Pass an adapter of `adapters` to `with_adapter`, which also sets the device type, and do not set another one after it |
| A program of another session | `ErrorKind::InvalidArgument` from `create_shader_program` | Load and link the program through `Device::slang_session`, or through the session of a `CompileSession` and its own `create_shader_program` (RHI-30) |
| A program with a specialization parameter left | `ErrorKind::InvalidArgument` from `create_shader_program` | Specialize the program before it is linked |
| A program without exactly one compute entry point, or a shader program of another device | `ErrorKind::InvalidArgument` from `create_compute_pipeline` | Link one compute entry point on the same device |
| A shader that does not compile for the device | `ErrorKind::Compile` with the diagnostics | Fix the shader source that the diagnostics name |
| A buffer of size 0, without a usage, or with an unknown usage | `ErrorKind::InvalidArgument` from `create_buffer` | Give a size and the usage flags of each use |
| `UNORDERED_ACCESS` in `Upload` memory | `ErrorKind::InvalidArgument` from `create_buffer` | Use `DeviceLocal` memory for a buffer that a shader writes |
| A read of a buffer without `COPY_SOURCE` | `ErrorKind::InvalidArgument` from `read_buffer` | Create the buffer with `COPY_SOURCE` |
| An upload into a buffer of another device, without `COPY_DESTINATION`, or outside `DeviceLocal` memory, or of empty data, or of a range that is not aligned to 4 bytes or exceeds the buffer | `ErrorKind::InvalidArgument` from `upload_buffer` (RHI-49) | Create the buffer on the device in `DeviceLocal` memory with `COPY_DESTINATION`, and upload a range of whole 4-byte units inside it |
| A buffer without the usage that its range needs, a typed buffer range, a parameter without a binding range, or a structure of several resources | `ErrorKind::InvalidArgument` from `set_buffer` | Add `UNORDERED_ACCESS` or `SHADER_RESOURCE`, declare a structured or raw buffer, use the offset of a buffer parameter, or declare each resource as a parameter of its own or inside a `ConstantBuffer` or `ParameterBlock` |
| A parameter that is not a `ConstantBuffer`, `cbuffer`, or `ParameterBlock`, an array index past its range, or a structure of several resources | `ErrorKind::InvalidArgument` from `object` | Use the offset of a constant buffer or parameter block within its array |
| A device that is neither Vulkan nor D3D12 of shader model 6.0 or later | `ErrorKind::Unsupported` from `create_slang_session` | Use the device session through `Device::slang_session` |
| A parameter without uniform data, or data longer than the parameter | `ErrorKind::InvalidArgument` from `set_data` | Use the offset of a uniform parameter and data of its size |
| Data that covers a pointer, on CUDA and the CPU a resource, or on CUDA a `TensorView` | `ErrorKind::InvalidArgument` from `set_data` (RHI-11) | Set each plain field by its path, a pointer with `set_buffer_address`, and a resource with its own setter. Declare a buffer or a pointer instead of a `TensorView`, which no call sets |
| A name that the layout of the object does not have | `ErrorKind::InvalidArgument` from `offset_of` (RHI-10) | Use the name that the shader declares, or `find_offset` to ask whether it exists |
| A required parameter that the closure of a bind leaves unset | `ErrorKind::InvalidArgument` from `bind_pipeline`, with the path of the parameter (RHI-58) | Set the parameter. On the CPU and CUDA, set every parameter that the program declares, and remove one that the crate cannot set from the shader |
| A parameter or a range out of bounds | `ErrorKind::InvalidArgument` | Use the offsets that `offset_of` returns and the size of the buffer |
| A dispatch without a bound pipeline, or past the limit of the device | `ErrorKind::InvalidArgument` from `dispatch` | Bind a pipeline, and split the work into dispatches within the limit |
| A command buffer of another device | `ErrorKind::InvalidArgument` from `submit` | Submit each command buffer to a queue of its own device |
| A fence on CUDA, or on a Vulkan device without `timelineSemaphore` | `ErrorKind::Unsupported` from `create_fence` (RHI-90, and RKB-131 for CUDA) | Wait with `CommandQueue::wait_on_host` |
| A fence of another device, a fence that a submission signals twice, or a value to signal that does not exceed the earlier ones or, on Vulkan, exceeds the current value by more than 2^30 - 1 | `ErrorKind::InvalidArgument` from `submit_with`, which submits nothing (RHI-92) | Signal each fence of the device once in a submission, with a value that grows in smaller steps |
| A wait for a value that no successful submission signals | `ErrorKind::InvalidArgument` from `submit_with` or `Fence::wait` (RHI-92) | Submit the work that signals the value first |
| On Vulkan, a submission that waits for a value more than 2^30 - 1 below the current value of the fence | `ErrorKind::InvalidArgument` from `submit_with`, which submits nothing (RHI-92) | Leave the wait out, because the fence has already reached the value |
| On D3D12, `u64::MAX` as the initial value of a fence or as a value to signal | `ErrorKind::InvalidArgument` from `create_fence` (RHI-90) or `submit_with` (RHI-92) | Use a smaller value |
| On D3D12, a fence of a removed device | `ErrorKind::Failed` from `Fence::current_value`, `Fence::wait`, and `submit_with`, which submits nothing (RHI-94). Not observed | Create a new device, and repeat the work that had not finished |
| On D3D12, timestamps, a compacted size, the bytes of a read-back, or `true` from `Readback::is_ready` for work that never finished, because the device was removed (RKB-138) | Not detected. Read in the source and never observed | Signal a fence with the submission, and call `Fence::current_value` after the call that gave the result. When it fails, create a new device, and repeat the work |
| On D3D12, a wait that reports success before the fence has reached the value, or a finite timeout above about 49.7 days that ends early (RKB-132) | Not detected. Read in the source and never observed | Read `Fence::current_value` after the wait, and wait again when the value is too low |
| On Vulkan, a submission whose commands run before the fence that it waits for reaches its value (RKB-130) | Not detected by the crate. Not observed on the two drivers tried | Wait on the host with `Fence::wait` before the submission |
| On the CPU, a wait with a finite timeout of centuries that gives `false` for a value that the fence has reached (RKB-135) | Not detected | Use `Duration::MAX` or a shorter timeout |
| On Vulkan, a render pass that loads old colour or depth, because an earlier pass wrote the same target directly before it (RKB-139) | Not detected by the crate. No wrong pixel was observed | Record the draws into the target in one render pass |
| A lookup of the queue or a wait for it that fails while a used fence is dropped | Not reported. The crate leaks the fence (RHI-93) | None in the program |
| An indirect command with an argument buffer of another device, without `INDIRECT_ARGUMENT`, at an offset that is not a multiple of 4 or leaves no room for the arguments, that is a read-write entry of an attached table, or, for a draw, that is also a vertex or index buffer of the pass | `ErrorKind::InvalidArgument` from `dispatch_indirect`, `draw_indirect`, or `draw_indexed_indirect` (RHI-95) | Keep the arguments in a buffer of their own with the usage |
| An indirect command that breaks the contract of `IndirectPromise::new`, such as one with counts past the limits of the device or with a shader that uses the argument buffer | Not detected, and undefined behaviour (RHI-95). On CUDA, counts past the limit abort the process at `submit` | Bound the counts in the shader that writes them, and keep the arguments in a buffer of their own |
| An indirect dispatch on the CPU | `ErrorKind::Unsupported` from `dispatch_indirect` (RHI-99) | Read the counts on the host and call `dispatch` |
| A timestamp in a slot that is already used, past the count of its pool, or in a pool of another device | `ErrorKind::InvalidArgument` from `write_timestamp` (RHI-96) | Give each timestamp a slot of its own, and create a new pool to measure again |
| A read-back of a buffer of another device or without `COPY_SOURCE`, of an empty range, or past the buffer, or a read into an output of another length | `ErrorKind::InvalidArgument` from `read_back` or `Readback::read_into` (RHI-97) | Create the buffer with `COPY_SOURCE`, and give a range inside it and an output of its size |
| A read-back or a timestamp whose command buffer is never submitted, or whose submission failed | Not reported as an error. `Readback::is_ready` and `Readback::read_into` return `false`, and `Readback::read` and `TimestampPool::read` return `None`, forever without a submission and possibly forever after a failed one | Submit the command buffer, and stop waiting when `submit` fails |
| A timestamp or a read-back on a device whose slang-rhi does not report the feature `TimestampQuery` | `ErrorKind::Unsupported` from `create_timestamp_pool`, `write_timestamp`, and `read_back` (RHI-96, RHI-97) | Read a buffer with `Device::read_buffer`, and measure on the host |
| On Vulkan, a timestamp or a read-back on a queue family without valid timestamp bits (RKB-137) | Not detected, and not valid use of Vulkan. Read in the source and never observed | Read a buffer with `Device::read_buffer`, and measure on the host |
| A timestamp pool whose memory cannot be allocated | The process ends (RHI-96) | Create a smaller pool |
| On Vulkan, a read-back that gives stale bytes (RKB-134) | Not detected. Deduced and never observed | Read the buffer with `Device::read_buffer` |
| A name of a debug group or marker with a NUL byte, or a colour value outside 0 to 1 | `ErrorKind::InvalidArgument` from `push_debug_group` or `insert_debug_marker` (RHI-98) | Remove the byte, or keep the value in the range |
| Debug groups and markers that no tool shows on Vulkan | Not reported. The device was opened without `with_debug_labels` (RHI-98) | Set the option |
| `with_debug_labels` with a Vulkan loader that lacks `VK_EXT_debug_utils` | The error that slang-rhi reports, from `Device::new` (RHI-98) | Leave the option off |
| A pop without an open debug group | `ErrorKind::InvalidArgument` from `pop_debug_group` (RHI-98) | Pop each group once, on the encoder that pushed it |
| A texture with a size, a count of layers, or a count of mip levels of 0 or above its limit, without a usage, with an unknown usage, or with a usage that its format or shape does not allow | `ErrorKind::InvalidArgument` from `create_texture` (RHI-60) | Give a size and layers within the limits of `DeviceInfo`, at most the mip levels of a full chain, and the usage flags that suit the format and shape |
| Initial data for a depth format, of another length than its mip levels need, or for one subresource of a texture with several | `ErrorKind::InvalidArgument` from `create_texture` or `create_texture_with_data` (RHI-61) | Give no initial data for a depth texture and clear it with a render pass, and give one slice for each subresource otherwise |
| A Vulkan device that does not support `D32Float` as a depth target | `ErrorKind::InvalidArgument` from `create_texture` (RHI-23) | Draw without a depth target, or use another adapter |
| A read of a texture of another device, of a depth format, without `COPY_SOURCE`, or into an output of a length other than that of the mip level | `ErrorKind::InvalidArgument` from `read_texture` or `read_texture_level` | Read a colour texture with `COPY_SOURCE` into an output of the size of the mip level |
| A subresource layout that does not describe the texture | `ErrorKind::Failed` from `read_texture` or `read_texture_level` | None in the program. The layout comes from slang-rhi |
| A texture or sampler of another device, a range that does not take a texture or a sampler, or a texture range that is combined with a sampler | `ErrorKind::InvalidArgument` from `set_texture`, `set_texture_view`, or `set_sampler` | Bind each texture and sampler of the device to a texture parameter and a separate sampler parameter |
| A texture parameter of another shape than the texture, such as a `Texture2D` for one layer of a 2D array, or of a shape that the crate does not create, such as a `Texture1D` or a `Texture2DMS` | `ErrorKind::InvalidArgument` from `set_texture` or `set_texture_view` (RHI-63) | Declare the parameter with the shape of the texture |
| A texture parameter whose elements have another numeric kind than the format, such as a `Texture2D<uint4>` for `Rgba8Unorm`, or a parameter that is read-write or has integer elements and whose format is not that of the texture | `ErrorKind::InvalidArgument` from `set_texture` or `set_texture_view` (RHI-63) | Declare the elements as the texture has them, and the format with the attribute that the error names |
| A texture without `SHADER_RESOURCE` for a read-only parameter, or without `UNORDERED_ACCESS` for a read-write one | `ErrorKind::InvalidArgument` from `set_texture` or `set_texture_view` | Create the texture with the usage |
| A texture or view with several mip levels for a read-write parameter | `ErrorKind::InvalidArgument` from `set_texture` or `set_texture_view` (RHI-63) | Bind a view of one mip level |
| A comparison sampler for a `SamplerState`, or another sampler for a `SamplerComparisonState` | `ErrorKind::InvalidArgument` from `set_sampler` (RHI-68) | Create the sampler with or without `with_comparison`, as the parameter needs |
| A shader program of another device, or without exactly one vertex and one fragment entry point | `ErrorKind::InvalidArgument` from `create_render_pipeline` | Link one vertex and one fragment entry point on the same device |
| A depth format as the colour format, or a depth format other than `D32Float` | `ErrorKind::InvalidArgument` from `create_render_pipeline` | Give a colour format for the colour target and `D32Float` for the depth target |
| More vertex streams than the device allows or than 16, a stride above 2048 or not a multiple of 4, a semantic that is empty or holds a NUL byte, two streams at one location, or a highest location past the limit of vertex input elements | `ErrorKind::InvalidArgument` from `create_render_pipeline` | Give each input its own stream with a semantic and a stride that is a multiple of 4 |
| A vertex input that the vertex entry point declares and that no stream feeds, even one that the shader does not read | `ErrorKind::InvalidArgument` from `create_render_pipeline` | Give a stream at the location of every declared input, or remove the input from the shader |
| A vertex input of a type that no vertex format feeds, such as a `double` or a matrix | `ErrorKind::InvalidArgument` from `create_render_pipeline` | Declare the input as a scalar or vector of `float`, `uint`, or `int` |
| A stream whose numeric kind differs from that of its input, such as `Rg32Uint` for a `float2` | `ErrorKind::InvalidArgument` from `create_render_pipeline` | Give the stream a format of the numeric kind of the input |
| A stream whose semantic name or index differs from that of its input | `ErrorKind::InvalidArgument` from `create_render_pipeline` | Give the stream the semantic that the shader declares, in any ASCII case |
| A render pipeline that slang-rhi or the driver refuses | `ErrorKind::Compile` from `create_render_pipeline`, with the messages of Slang as diagnostics when there are any | Fix the shader source or the descriptor that the diagnostics name |
| A colour target of a depth format or without `RENDER_TARGET`, a depth target other than `D32Float` or without `DEPTH_STENCIL`, a depth target of another size than the colour target, a clear depth outside the range 0 to 1, or a target of another device | `ErrorKind::InvalidArgument` from `render_pass` | Give each target the formats, uses, and size that the pass needs |
| A pipeline of another device | `ErrorKind::InvalidArgument` from `RenderPassEncoder::bind_pipeline` | Bind a pipeline of the device of the pass |
| More than 16 vertex buffers, or a vertex or index buffer of another device or without `VERTEX_BUFFER` or `INDEX_BUFFER` | `ErrorKind::InvalidArgument` from `set_vertex_buffers` or `set_index_buffer` | Create the buffers on the device with the usage of their use |
| A draw without a bound pipeline, with a pipeline whose formats differ from the targets of the pass, in a pass with only a depth target, or in a pass that binds the mip level and layer of one of its targets as a parameter | `ErrorKind::InvalidArgument` from `draw` or `draw_indexed` | Bind a pipeline of the formats of the pass, and sample no target of the pass |
| A draw without a vertex buffer for a stream, with a buffer too small for its count, without an index buffer for indices, or with an index buffer too small for its count, or into a target wider or taller than 65535 texels | `ErrorKind::InvalidArgument` from `draw` or `draw_indexed` | Set a buffer for each stream that holds the count, and an index buffer of 32-bit indices for `draw_indexed` |
| A call of ray tracing on a device without `AccelerationStructure`, `RayTracing`, or `RayQuery` | `ErrorKind::Unsupported` from that call (RHI-31) | Use an adapter that offers the feature, which `DeviceInfo` reports |
| A build with a structure, scratch, or input buffer that is too small, without its usage, of another device, or of the wrong kind, or an update with another shape or flags than its source | `ErrorKind::InvalidArgument` from `build_acceleration_structure` (RHI-33) | Create the structure and the scratch with the sizes of `acceleration_structure_sizes`, give the inputs `ACCELERATION_STRUCTURE_BUILD_INPUT`, and update with the shape and flags of the build, into the source or a structure of at least the size of the source |
| A source, an instance, a copy, or a binding that names a structure that no submitted command buffer has built | `ErrorKind::InvalidArgument` from the call that names it | Submit the build before the use |
| An update or a copy whose source changed after the recording | `ErrorKind::InvalidArgument` from `submit`, which submits nothing (RHI-35) | Record the commands again, and submit each update of a structure before recording the next |
| A trace of a top-level structure after a build or an update of a bottom-level structure that it names, or a copy into one | `ErrorKind::InvalidArgument` from `submit`, which submits nothing (RHI-36) | Update or build the top-level structure before the trace |
| On CUDA, a build or an update from an instance buffer that is older than a build of a structure that it names or a copy into one | `ErrorKind::InvalidArgument` from `submit`, which submits nothing (RHI-47) | Create the instance buffer again, and record the build of the top-level structure again |
| On CUDA, an update of a top-level structure that changes the handle of an instance | `ErrorKind::InvalidArgument` from `build_acceleration_structure` (RHI-47) | Build the top-level structure with `AccelerationStructureBuildMode::Build` |
| A compacted copy without `ALLOW_COMPACTION`, without a read size, or into a smaller structure | `ErrorKind::InvalidArgument` from `copy_acceleration_structure` (RHI-35) | Build with the flag and the query, wait, read the size, and create the destination with it |
| A ray tracing pipeline whose hit groups name missing entry points or entry points of another stage, whose sizes are outside the bounds, or a shader table whose names are not entry points of their stage | `ErrorKind::InvalidArgument` from `create_ray_tracing_pipeline` or `create_shader_table` (RHI-38, RHI-39) | Name the entry points of the program with their stages, and keep the sizes within the bounds |
| A ray tracing pipeline whose maximum recursion exceeds the limit of the device | Not detected. The call reaches the driver, which is not valid use of the graphics API (RHI-38) | Keep the recursion within the `maxRayRecursionDepth` of the device on Vulkan and within 31 on D3D12 |
| A dispatch of rays without a bound pipeline, with an index past the ray generation shaders of its table, or past the limits | `ErrorKind::InvalidArgument` from `dispatch_rays` (RHI-40) | Bind a pipeline with its table and dispatch within the limits |
| A panic in the debug callback, or a call from it into this crate during a call of slang-rhi | The process aborts | Do not panic in the callback, and do not use the objects of this crate from it |
| A device of the type `Cuda` or `Cpu` in a build without its feature, or no NVIDIA driver for `Cuda` | An empty list from `adapters`, and `ErrorKind::NoDevice` from `Device::new`. Without the driver, slang-rhi also prints a line about `cuGetErrorString` itself (Section 3.2) | Enable the feature of RHI-42, or install the NVIDIA driver |
| No CUDA toolkit, or no NVRTC that slang-rhi finds | `ErrorKind::NoDevice` from `Device::new` (Section 3.2) | Install the CUDA toolkit, or set `CUDA_PATH` to it |
| The option of RHI-44 on another device type, or a path that is not UTF-8 or holds a NUL byte | `ErrorKind::InvalidArgument` from `Device::new` | Set the option for a CUDA device only, with a UTF-8 path |
| No OptiX headers where the option of RHI-44 or Slang's fallbacks point | `ErrorKind::Compile` from `create_ray_tracing_pipeline`, with the message of NVRTC that names `optix.h` | Pass the `include` directory of the OptiX SDK, or of `external/optix-dev`, through `with_optix_include_dir` |
| No `g++` on `PATH` on Linux, or no Visual Studio that `vswhere` finds on Windows, for a CPU device | `ErrorKind::Compile` from `create_compute_pipeline`, with `error[E52002]: pass-through compiler not found` in the diagnostics, which the documentation of `DeviceType::Cpu` explains | Install `g++` or Visual Studio with its C++ tools |
| A render pipeline or render pass on CUDA or the CPU, a texture or sampler on the CPU, or a call of ray tracing on the CPU or without `optix` on CUDA | `ErrorKind::Unsupported` (RHI-46) | Use a Vulkan or D3D12 device for these calls |
| On CUDA or the CPU, a parameter that holds a value whose size or place Slang reports wrongly, or that leads to memory with such a value, a resource, an interface, an array without a length, a value that Slang does not describe, or types that nest too deep | `ErrorKind::Unsupported` from `create_compute_pipeline` or `create_ray_tracing_pipeline`, naming the parameter (RHI-110) | Declare the resource as a parameter or in a parameter block, a handle in a `Tuple` or a `Conditional` as a field of a structure, the value and the differential of a pair as separate fields, and an array of numbers in place of a `CoopVec`. Declare an array without a length as a separate pointer or `StructuredBuffer` parameter, or give it a fixed length. Use a concrete type that Slang describes instead of the interface or any other value. For a value with a wrong size or place, follow the advice of the message, which Section 11.6.7 lists |
| A ray query on CUDA | `ErrorKind::Unsupported` from `set_acceleration_structure` in a compute pass (RHI-31) | Trace rays through a ray tracing pipeline on CUDA |
| A pipeline released on one thread while another thread dispatches on WARP (WKB-1) | Not detected. The access violation 0xc0000005 can end the process | Keep the pipelines until no other thread dispatches |
| Rays that miss geometry on WARP after an update of a compacted or cloned copy, or after an update into another structure (WKB-2) | Not detected. No call fails | Build again in a structure of the full build size, or update in place a structure that is no copy |
| Wrong values that hit, miss, or intersection shaders read through handles on a WARP with the defect WKB-4 | Not detected. No call fails | Bind the resources that these shaders read as parameters |
| An entry point named `main` on CUDA or the CPU (RKB-15) | `ErrorKind::Compile` from the creation of the pipeline | Rename the entry point |
| A handle of 0 of a bottom-level structure (RHI-47) | `ErrorKind::Failed` from `create_instance_buffer` | None in the program. The handle comes from slang-rhi |
| A payload size in the descriptor of a ray tracing pipeline that is too small on OptiX, which the exact size of the payload can be (Section 11.6.5) | `ErrorKind::Compile` from `create_ray_tracing_pipeline`, with the error of OptiX in a message of the debug callback | Pad the payload structure as Section 3.2 requires, and state its size as Slang lays it out, which rounds a structure with a `float4` up to a multiple of 16 bytes |
| A payload of 9 to 15 or 17 to 31 values of 32 bits on OptiX, in a pipeline whose payload size is 64 or 128 bytes (KB-62 of `docs/design/slang-compiler.md`) | Not detected. By a reading, the shader reads and may write memory past the payload | Pad the payload structure as Section 3.2 requires |
| A call of cooperative vectors on a device without the feature, which is every device but a Vulkan device that has it | `ErrorKind::Unsupported` (RHI-50) | Use an adapter whose `DeviceInfo::cooperative_vectors` is true |
| A matrix with a count outside 1 to 128, a wrong stride, a component type that the device does not list, a range past its buffer, or, in an encoder, an address that is not a multiple of 64 or two sources or destinations that overlap | `ErrorKind::InvalidArgument` from the size or the conversion (RHI-52, RHI-53) | Give the matrix a valid shape and a listed type, and in an encoder an offset that is a multiple of 64. Record two calls to convert one matrix into two layouts |
| A pipeline whose shader uses a combination that the device does not list | Not detected. The driver may end the process (RHI-51) | Compare the combinations of the shader with `cooperative_vector_properties` first |
| A buffer address on D3D12, or on a Vulkan device without `bufferDeviceAddress` | `ErrorKind::Unsupported` from `set_buffer_address` (RHI-54) | Declare a buffer parameter and bind the buffer with `set_buffer` |
| A buffer address for a pointer whose values hold an array with a length that is computed from a constant of the link | `ErrorKind::Unsupported` from `set_buffer_address` (RHI-54) | Give the array a length that is a number or a single constant |
| More than 65536 bytes of global uniform parameters, or about 32 KB of `uniform` parameters of an entry point, on CUDA | The creation of the pipeline fails for the global parameters, and the kernel fails for those of the entry point (Section 3.2) | Move large data to a buffer |
| A path to a part of a `Tuple` or an `Optional`, or to an inherited field without `$base` | `ErrorKind::InvalidArgument` from `offset_of`, and for the inherited field also from `find_offset` (RHI-10) | Set the `Tuple` or the `Optional` as a whole with `set_data`, and name an inherited field by the path in the message, such as `t.$base.x` |
| A `ParameterBlock` or a `ConstantBuffer` whose element is itself a read-write texture, a texture of integers, or an array of either | `ErrorKind::InvalidArgument` from `set_texture` or `set_texture_view` on the object of the block (RHI-63) | Declare a structure that has the texture as a field, and use it as the element |
| A resource bound with an offset of another program | `ErrorKind::InvalidArgument` when the object has no such binding. Otherwise the call binds the resource of this object at that index (RHI-11) | Use an offset only on the object that returned it, or on another object of the same parameters |
| An unset pointer that a shader reads on Vulkan | Not detected (RHI-58) | Set every pointer that the shader reads |
| An unset element of an array on Vulkan or D3D12, where another element is set and RHI-88 does not require every element | Not detected. It reads zeros, on Vulkan only with the feature `nullDescriptor` (RHQ-7) | Set every element that the shader reads |
| A buffer address for a parameter that is not a pointer or for a pointer in an array, at a misaligned offset, or without room for one value of the pointee | `ErrorKind::InvalidArgument` from `set_buffer_address` (RHI-54) | Declare the parameter as a pointer, and give an offset that is a multiple of the alignment of its values and leaves room for one |
| Spheres, linear swept spheres, or an opacity micromap on a device without the feature, such as every D3D12 device | `ErrorKind::Unsupported` from the call that names it (RHI-100) | Use an adapter or a device type that offers the feature, which `DeviceInfo` reports |
| The mode `List` or the end caps `None` for linear swept spheres on CUDA | `ErrorKind::Unsupported` from the call that takes the input (RHI-102) | Use the mode `Successive` and the default end caps |
| A trace on CUDA of linear swept spheres in a structure that was built with `PREFER_FAST_BUILD` (RKB-141) | Not detected. Every ray misses the structure | Build with `PREFER_FAST_TRACE` or without a preference |
| A linear link with a base above 0 on CUDA | `ErrorKind::Unsupported` from `OpacityMicromapLinkData::linear`, or for a raw link from the size query or the build (RHI-105) | Use an indexed link |
| An update that changes the index values of swept spheres or of a link to a micromap | `ErrorKind::InvalidArgument` for inputs from data, or when only one side is from data (RHI-102, RHI-106). Not detected for two raw index buffers, whose values the caller of the unsafe function promises | Build the structure again |
| A second build of a micromap, or a link to one that no submitted command buffer has built | `ErrorKind::InvalidArgument` (RHI-104, RHI-105) | Create another micromap, or submit the build before the link |
| A trace with a pipeline without the matching flag, while a bound structure, or an entry of an attached table that the pipeline can reach, has spheres, linear swept spheres, or a micromap | `ErrorKind::InvalidArgument` from `submit`, which submits nothing (RHI-109) | Set the flag with `RayTracingPipelineDesc::with_flags`, or trace in an encoder without that table |
| A subdivision level of a micromap above the bound of the device type | `ErrorKind::Unsupported` from `MicromapData::new` (RHI-104) | Use a lower level, or the unsafe `MicromapBuildDesc::new` for a level up to 12 that the device is known to take |
| A sphere or a swept sphere that a ray reaches through a hit group without the matching built-in intersection | Not detected (RHI-108) | Match the hit groups of the shader table to the geometry |
| A texture whose format or use the device lacks, or a render pipeline whose colour format the device cannot draw into or blend | `ErrorKind::Unsupported` from `create_texture`, `create_texture_with_data`, or `create_render_pipeline`, with the format and the use (RHI-66). A depth target on Vulkan gives `InvalidArgument` instead (RHI-23) | Ask `Device::format_support` first, and choose another format or use |
| A mip level or layer that the texture does not have, an empty range, or a view of a part of a cube | `ErrorKind::InvalidArgument` from `Texture::view`, `read_texture_level`, or `upload_texture` (RHI-61, RHI-62) | Keep the ranges within `mip_count` and `layer_count`, and take whole cubes |
| An upload into a texture without `COPY_DESTINATION`, or with data of another length than the mip level | `ErrorKind::InvalidArgument` from `upload_texture` (RHI-61) | Create the texture with `COPY_DESTINATION`, and give the bytes of the whole mip level of one layer |
| Two uploads of one encoder into the same mip level and layer on Vulkan, with no other use of the texture between them | Not detected. The contents are undefined (Section 11.10.2) | Record the second upload into another command buffer, or upload once |
| A read-only and a read-write parameter of one bind that hold the same mip level of the same layer | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-64) | Read and write different mip levels, or read a copy of the data in another texture |
| A read-only and a read-write parameter of two binds of one render pass that hold the same mip level of the same layer | `ErrorKind::InvalidArgument` from `draw` or `draw_indexed` (RHI-64) | Draw in two render passes |
| A read-only parameter with `half`, `unorm`, or `snorm` elements, or a handle of a read-only texture with floating-point elements whose type gives a format (RHI-88), and a texture of another format than the one that Slang writes for it, on Vulkan | Not detected. The value that the shader reads is poison (Section 9.1) | Declare the format of the texture, or read it through `float` elements. Behind a handle, only the second helps for `unorm` and `snorm` elements |
| A texture larger than the device allows for its format, or larger than its memory heap | Not checked. `ErrorKind::Failed` from the creation in the cases that were tried (Section 9.1) | Create a smaller texture |
| A read of one layer and a write of another layer of the same mip level in one bind, or a draw that samples one and draws into the other, on Vulkan or D3D12 | Not detected. One of the layers can be in the wrong state (RKB-110) | Use separate textures |
| A read-write texture or a comparison sampler on CUDA | `ErrorKind::Unsupported` from the call that creates it (RHI-66) | Write into a buffer, compare in the shader, or use a Vulkan or D3D12 device |
| A view of only some of the mip levels of a `Cube` on CUDA | `ErrorKind::Unsupported` from `Texture::view` (RHI-66) | Use a view of every mip level, and name the level in the shader with `SampleLevel` |
| A view of several mip levels or layers as a colour target | `ErrorKind::InvalidArgument` from `render_pass` (RHI-65) | Draw into a view of one mip level and one layer of a 2D texture or a 2D array |
| An anisotropy outside 1 to 16, or a range of the level of detail that is not finite, is negative, or ends before it starts | `ErrorKind::InvalidArgument` from `create_sampler` (RHI-68) | Give values within these bounds |
| A bind with a linear or anisotropic sampler and read-only textures, none of whose formats has `LINEAR_FILTER` | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-69) | Ask `Device::format_support`, and use a sampler with the filter `Point` or another format |
| A bind with a comparison sampler and read-only textures, none of which has a depth format | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-69) | Bind a `D32Float` texture for the comparison sampler |
| A shader that samples a texture without `LINEAR_FILTER` through a linear sampler, or a colour texture through a comparison sampler, in a bind that also holds a valid texture for the sampler | Not detected (RHI-69) | Correct the shader |
| An anisotropy above 1 on a Vulkan device that does not support it | Not detected. The caller broke the promise of an unsafe function (RHI-68) | Call `with_max_anisotropy` only for a device that is known to support the value |
| A read-write parameter, or a read-only parameter with integer elements, that is not itself the element of a block and whose format the reflection of Slang does not tell | `ErrorKind::InvalidArgument` from `set_texture` or `set_texture_view` (RHI-63) | Declare the format with the attribute that the error names |
| A resource table, or a pipeline whose code uses the bindless heap, on a device without bindless resources, which includes CUDA and the CPU | `ErrorKind::Unsupported` from `create_resource_table` or the creation of the pipeline (RHI-80, RHI-87) | Use an adapter whose `DeviceInfo::bindless` is true |
| A bindless count of 0, or counts above a maximum of RHI-81 | `ErrorKind::InvalidArgument` from `Device::new`, with the maximum (RHI-81) | Give counts above 0 that fit |
| More entries of one kind than the device has descriptors | `ErrorKind::OutOfMemory` from the method that adds the entry, with the kind and the count (RHI-82) | Raise the count with `with_bindless_limits`, or, for views of textures, call `wait_on_host` after dropping them (RHI-84) |
| A resource without the usage of its entry, a buffer added with both kinds of access, a read-write view of several mip levels or of a cube, or a comparison sampler | `ErrorKind::InvalidArgument` from the method that adds the entry (RHI-82) | Create the resource with the usage, add a buffer with one kind of access, give a view of one mip level, and bind a comparison sampler to a parameter |
| A target, a parameter, a vertex or index buffer, or another entry that conflicts with an entry of an attached table | `ErrorKind::InvalidArgument` from the setter for a parameter or a vertex or index buffer, and from the start of the pass for a target or another entry (RHI-86) | Attach the table to an encoder of its own, leave the resource out of it, or use views of different mip levels |
| A pipeline whose code uses the bindless heap, without an attached table | `ErrorKind::InvalidArgument` from the dispatch or the draw (RHI-87) | Call `attach_resource_table` before the pass |
| A handle of a table that is not attached, or of an entry added after the attachment, or for a parameter of another kind, or of a texture of another shape or numeric kind, or, for a read-write texture or one of integers, of another format than the one that the declared type gives | `ErrorKind::InvalidArgument` from `set_descriptor_handle` (RHI-88) | Attach the table after its last entry was added, and set a handle of the declared type |
| A pipeline whose code uses the bindless heap, with an acceleration structure in an attached table, in a render pass or in a compute pass without `RayQuery` | `ErrorKind::InvalidArgument` from the draw, or `ErrorKind::Unsupported` from the dispatch (RHI-87) | Keep acceleration structures in a table of their own, and attach it only where they are traced |
| A pass after a build or a copy that the same encoder recorded into an entry, or into a bottom-level structure that it names | `ErrorKind::InvalidArgument` from the pass (RHI-84) | Submit the build first, and attach the table to a later encoder |
| An acceleration structure added to a table on a device with neither `RayTracing` nor `RayQuery` | `ErrorKind::Unsupported` from `add_acceleration_structure` (RHI-82) | Use an adapter that offers one of them |
| An acceleration structure for which a Vulkan device gives the address 0 | `ErrorKind::Unsupported` from `add_acceleration_structure` (RHI-82) | Bind the structure to a parameter instead |
| A declared `DescriptorHandle` parameter that the closure of a bind leaves unset, in a pipeline whose code uses the bindless heap | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-88) | Set the handle, and declare an array of handles as a structured buffer instead |
| An array of structured buffers, constant buffers, or parameter blocks that hold handles, with an unset element or a length that reflection does not report, in a pipeline whose code uses the bindless heap | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-88) | Declare the length as a number, and set every element |
| A handle whose target is a type to which KB-43 of `docs/design/slang-compiler.md` applies, in a program whose code uses the bindless heap | Not detected. The process can crash when the pipeline is created | Name a type and a length that the module defines in the target of the handle |
| Wrong offsets, a wrong stride, or bytes that are not those of the handle, in a write of handles into a buffer | `ErrorKind::InvalidArgument` from `create_buffer_with_handles` or `upload_buffer_with_handles` (RHI-83) | Take the offsets and the stride from the layout of the element, and the bytes from `to_bytes` |
| A buffer whose declared element holds a `DescriptorHandle`, in one of these cases: another command could have written the buffer since its handles were written (RHI-83), or the handles were written in another way, belong to a table that is not attached, or name a resource of another type, in a pipeline whose code uses the bindless heap | `ErrorKind::InvalidArgument` from `set_buffer` or `set_descriptor_handle`, with the parameter (RHI-88) | Write the handles with one of the two calls and submit the upload first, and attach every table that issued one |
| A write that changes the handles of a buffer between the bind and its place in the submission | `ErrorKind::InvalidArgument` from `submit` (RHI-88) | Submit the write before recording the pass |
| An upload with handles into a part of a buffer, with another stride or other offsets than the record of the buffer | `ErrorKind::InvalidArgument` from `submit` (RHI-83) | Use the layout of the elements in the buffer, or upload the whole buffer |
| An upload with handles that overlaps an earlier upload of the same encoder into the buffer, on Vulkan, with no other use of the buffer between them | Not detected. The shader could read the bytes of the earlier upload as handles (RKB-20) | Record the later upload in another encoder |
| A `DescriptorHandle` behind a pointer, at an offset that reflection does not report as a number, or in an element with more than 4096 handles, in a pipeline whose code uses the bindless heap. Also an element with an array whose length reflection does not report, even one of plain numbers, in such a pipeline | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-88) | Declare a structured buffer instead of the pointer, declare the length of each array as a number, and keep at most 4096 handles in the element |
| A parameter, used or not, of a type that can hold a handle and that the crate cannot check, such as an interface, a `GLSLShaderStorageBuffer` or an `Optional` with a handle, or a `Tuple` with a handle, a `uint2`, or a `uint64_t`, in a pipeline whose code uses the bindless heap | `ErrorKind::InvalidArgument` from `bind_pipeline`, with the parameter and the reason (RHI-88) | Declare a concrete type, or move the parameter to a program that uses no handles |
| A `DescriptorHandle` in the element of a read-write structured buffer, in a pipeline whose code uses the bindless heap | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-88) | Declare a `StructuredBuffer`, and write the handles from the CPU |
| A bind that can write a buffer from which it reads handles. Also a bind that can write a buffer from which an earlier bind of the same pass reads handles, in a render pass or by the address of the buffer | `ErrorKind::InvalidArgument` from `bind_pipeline` (RHI-88) | Write the buffer in an encoder of its own, and upload the handles again with `upload_buffer_with_handles` before a later bind reads them, because the write ends the record (RHI-83) |
| A dispatch that reads through a handle what an earlier dispatch of the same pass wrote through one | Not detected (RHI-85) | Put the second dispatch into a pass of its own |
| A wrong index, a missing `nonuniform`, a field with `[[vk::offset(...)]]` beside a handle, a structured buffer of handles with another data layout than the default or the scalar one, or a wrong handle that the shader builds from numbers or loads from a byte-address buffer | Not detected (Section 11.11.7) | Correct the shader |

### 14.5. Logs

The crate emits no logs and has no logging dependency. slang-rhi reports its messages through the debug callback, which the user supplies. This answers Q-16 of the architecture design for this crate.

## 15. Assumptions to Confirm

Each row is a fact that this design relies on and that is not verified. A section that relies on one cites its identifier. The change in the last column confirms or corrects it, states the result in the section that relies on it, and removes the row. An identifier is never reused.

RHA-1 to RHA-4 were confirmed, and Sections 3, 6.4, 6.5, 6.7, and 7 state the results. RHA-5 was confirmed, and Sections 3 and 11.1 state the result. RHA-8 was confirmed on Vulkan and with DXIL on WARP, and Section 11.1 states the result.

RHA-6, that an input layout with filler elements for the unused locations matches the shader on both backends, held on Vulkan and was refuted on D3D12, where DXIL keeps a declared input that the shader does not read. The rule on vertex inputs of RHI-26 replaces it, and Sections 3 and 11.2 state the facts. RHA-7, that a Vulkan device of slang-rhi enables `robustBufferAccess`, was confirmed by reading and by test, and Section 3 states the result. RHA-10, that the compilers of the tested targets give the instance record of slang-rhi the layout of the hand-written record of RHI-34, was confirmed with the LLVM IR of Clang on four targets, and Section 3 states the result. The `gpu` test that reads each field back still runs (Section 11.5.2). The part of RHA-9 on the usage of a device address was confirmed by reading and its Vulkan part by test, and Section 3 states both. RHA-12, that slang-rhi inserts the barriers that a build, an update, or a copy needs before a later submission reads the structure, was confirmed on Vulkan by test under synchronization validation, except for an update in place (RKB-24), and Section 3 states the result. RHA-11, the bounds of the graphics APIs that RHI-38 and RHI-40 check, was confirmed by a reading of both specifications. RHA-14, that textures and samplers work on a CUDA device for compute kernels, was confirmed by test, and Section 3.2 states the result. RHA-15, that the instance of OptiX has the fields, size, and alignment of RHI-47 and that each flag of `AccelerationStructureInstanceFlags` maps to the OptiX flag with the same effect, was confirmed by a reading of the headers of slang-rhi and OptiX, by the unit test of the record, and by the `gpu` tests of Section 11.6.6 on OptiX and Vulkan. RHA-16, that OptiX accepts hit attributes of 32 bytes and a dispatch of 2^26 rays, was confirmed by a reading of the headers of OptiX for the attributes and by the `gpu` tests of OptiX for both, and the OptiX programming guide was not read. Section 3.2 states both results. RHA-17, that a CPU device finds the Microsoft compiler through `vswhere` on the hosted runner `windows-latest` and that a CUDA device on x86_64 Windows loads `nvcuda.dll` and finds NVRTC, was confirmed for the CPU device by CI, and Section 3.2 states the result. Its CUDA part is not verified, because no Windows machine with an NVIDIA adapter ran the tests, and Section 10.4 lists it. RHA-13, that every Vulkan adapter reports a `maxRayDispatchInvocationCount` of at least 2^26, holds on every device that meets the Vulkan specification, which requires 2^30, and on lavapipe. Section 3 states both results.

RHA-18, that a conversion of a matrix in a command encoder gives the bytes of the host conversion and rounds between `Float32` and `Float16`, RHA-19, that a dispatch, a conversion, and a dispatch run in order on the NVIDIA adapter in spite of RKB-18, and RHA-20, that the device address of a buffer is a multiple of 64, were confirmed by probes on the NVIDIA adapter, and Section 3.3 states the results.

RHA-31, that a read-write texture parameter without a format has the image format `Unknown` in the SPIR-V that Slang generates unless its elements have the modifier `unorm` or `snorm`, was confirmed by test on the NVIDIA adapter for `float4`, `unorm float4`, and `snorm float4`. A reading of the source of Slang corrected it for integer and `half` elements, for most of which Slang adds a format, and the `gpu` tests confirmed the correction on lavapipe. Section 11.10.1 states the results and which of them a test covers.

RHA-33, that a shader on CUDA can write a texture that slang-rhi created without the flag `CUDA_ARRAY3D_SURFACE_LDST`, was confirmed by a probe for one case only, a 2D texture of `RGBA32Float` with `float4` elements (Section 11.10.1). It is retired because nothing depends on it: the crate refuses `UNORDERED_ACCESS` on CUDA (RHI-66), and the owner decided to keep that refusal (Section 3.1).

RHA-41, that reflection shows a parameter that is declared as `DescriptorHandle<T>` as that type, was confirmed by a probe on SPIR-V and DXIL for the declared type only, and Section 11.11.1 states the result. The type of the layout does not show it, so RHI-88 rests on the declared type.

RHA-42, that the type inside a `DescriptorHandle` can declare no format, was refuted by a probe. The attribute `[format(...)]` has no effect there, but the type can name a format as an argument. Section 11.11.1 states the results, and RHI-88 compares that format.

RHA-62, that a buffer at the offset 0 of its own allocation meets the alignment that Vulkan and D3D12 require of the inputs of a micromap build, is not needed, because `build_micromap` checks both addresses (RHI-104). RHA-63, that the data of an entry can start at any byte of the data buffer on D3D12, is not needed either, because the crate offers no micromaps there (RHI-100).

| Identifier | Assumption | What depends on it | Where it is confirmed |
| --- | --- | --- | --- |
| RHA-9 | The buffers that slang-rhi creates on a D3D12 device with ray tracing meet the alignment of a scratch buffer at the offset 0, which is 256 bytes. slang-rhi does not align a scratch buffer itself (Section 3). The Vulkan part of the assumption is confirmed (Section 3) | RHI-33 | The `gpu` tests of Section 11.5.2 on WARP in CI |
| RHA-32 | No rule of Vulkan limits a view that a read-write parameter binds to one mip level. Nobody has checked this in the specification. The crate requires one mip level in any case (RHI-63) | The reason that RHI-63 gives, not the rule | A reading of the Vulkan specification during M20 |
| RHA-34 | Vulkan requires the count of layers of a cube view to be 6, and that of a cube array view to be a multiple of 6. This was written from memory, and nobody has checked it in the specification | RKB-112 and RHQ-37 | A reading of the Vulkan specification during M20 |
| RHA-51 | On Vulkan, the commands of a submission are not ordered after the fences that it waits for, because slang-rhi waits at the stage `VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT`. Synchronization validation supports this, and no command was observed to run early (RKB-130) | The limit that the documentation of `SubmitDesc::with_wait` states (RHI-91) | A trial on another Vulkan driver that runs a command early, which is not assigned to a milestone |

RHA-1 to RHA-8, RHA-10 to RHA-20, RHA-31, RHA-33, RHA-41, RHA-42, RHA-62, and RHA-63 are retired, as the paragraphs before the table state. The next assumption takes RHA-64.

## 16. Open Questions

Each row is a question that this document leaves open. The owner in the third column answers it before or during the milestone in the last column, and the change that answers it removes the row. An identifier is never reused.

The owner's decision 7 of Section 4.8 of `docs/design/slango.md` answers RHQ-22, whose row is removed: the crate passes the maximum recursion of a ray tracing pipeline unchecked and documents that a depth above the limit of the device is not valid use of the graphics API (RHI-38). The entry REQ-2 of `docs/upstream-reports.md` asks slang-rhi to report the limits of ray tracing. The owner's decision 10 of that section keeps RHQ-21. The probe of the fourth code step of M14 answers RHQ-23, whose row is removed: reflection gives no size of a payload or of hit attributes that the crate could check, so both sizes stay unchecked (Section 3). The owner's decision of 2026-12-25 answers RHQ-51, whose row is removed: `create_fence` keeps refusing a CUDA device (RKB-131).

RHQ-38 asked how the crate refuses a texture of the wrong format for a read-write parameter with `unorm` or `snorm` elements and without `[format(...)]`. Reflection answers it, and its row is removed. The full name of the type shows the modifier (Section 11.10.1), so RHI-63 checks the format of 8 bits for each component that Slang derives.

RHQ-39 asked whether the crate keeps the refusal of read-write textures on CUDA. The owner decided to keep it, and its row is removed. Section 3.1 states the decision and its reason. A later change that lifts the refusal needs one more check on CUDA. The elements of a parameter without a declared format must have exactly the size of a texel, because, by a reading, CUDA writes the raw bytes of an element.

RHQ-40 asked whether the crate keeps the refusal of several mip levels on CUDA. The owner decided to lift it, and its row is removed. Section 3.1 states the decision, its reason, and its scope.

RHQ-41 asked whether the crate may refuse a range of levels of detail whose smallest level is above 1000. The owner decided that it does, and its row is removed. Section 3.1 states the decision and its reason.

RHQ-67 asked whether `slang-rhi` and `slango` refuse a buffer whose element type holds a resource on the CPU and CUDA. The decision is to refuse it in both crates, and its row is removed (RHI-110).

RHQ-68 asked whether both crates refuse, on the CPU and CUDA, a type whose contents reflection hides anywhere in a parameter. The owner decided to refuse the types whose size or alignment Slang reports wrongly, and its row is removed. Section 3.1 states the decision, its reason, and its scope.

| Identifier | Question | Owner | Milestone |
| --- | --- | --- | --- |
| RHQ-1 | Should `check-slang-call-guard` check that every call of this crate into slang-rhi and into Slang sits alone in its abort guard, as it checks for `slang-compiler`? Extending the checker changes a mechanism that `AGENTS.md` declares frozen, and leaving it out keeps a deterministic check as a judgement rule (Section 8.1) | The owner of the project, by a decision | Not assigned |
| RHQ-2 | Will slang-rhi document which of its objects tolerate use from several threads, so that the types of this crate and of the `rhi` backend of `slango` can be `Send` and `Sync`? The owner's decision of 2026-11-18 removes both traits from `slango` without waiting for an answer (Section 7), so M10 does not need it | The owner, through an issue in the slang-rhi repository, `shader-slang/slang-rhi`, for which `docs/upstream-reports.md` holds no entry yet | Not assigned |
| RHQ-3 | Can the crate free the debug callback object of a device, if slang-rhi offers a notice when a native device is freed? | This document, after RHQ-2 is asked upstream | Not assigned |
| RHQ-5 | Should the wrappers get the raw accessors `from_raw`, `into_raw`, and `as_raw` that COM-11 of the coding standard asks of every interface wrapper? The crate has none, so a program that combines it with other native code cannot hand over or adopt an object (Section 5.1) | The owner of the project, by a decision | Not assigned |
| RHQ-6 | Should the crate offer the validation layer of the graphics API through `IRHI::enableDebugLayers`, which affects the whole process and cannot be turned off again? The crate does not call it, so only the recipe `test-rhi-validation`, which turns the layer on through the Vulkan loader, has the Khronos layer check the `gpu` tests (Section 10.4) | The owner of the project, by a decision | Not assigned |
| RHQ-7 | Should the crate require the Vulkan feature `nullDescriptor` for an array of resources with an unset element? `bind_pipeline` accepts such an array when one element is set, because Slang does not report which elements a shader uses (RHI-58). The crate documents the limit and does not check it. D3D12 binds a null descriptor without a feature, so the question concerns Vulkan only | The owner of the project, by a decision | Not assigned |
| RHQ-8 | Should `create_buffer` and the calls that create a texture check the size against what the device allows? For a texture, the crate does not check the limits of its format or the memory heap (Section 9.1), and slang-rhi does not report the limits of a format. For a buffer, the crate does not check the size, and what slang-rhi and a driver do with a larger size, such as `u64::MAX`, is not verified (Section 6.6). `DeviceInfo::max_buffer_size` cannot answer it alone, because on Vulkan and D3D12 it is the 2 GiB that slang-rhi assumes and not a value of the device (RHI-29) | The owner of the project, by a decision | Not assigned |
| RHQ-9 | Should CI run `check-miri-rhi`? It clones Slang a second time and builds it natively for the build scripts, which took 8 min 33 s on its first run in the development container (TOOL-52 of `docs/design/tooling.md`) | The owner of the project, by a decision | Not assigned |
| RHQ-11 | Should the crate support setting a resource inside a structure that is a plain parameter, or a field of one, and add a way to write the whole uniform data of a sub-object, such as that of a constant buffer whose element is not a structure? For the first, `offset_of` finds the resource by its path (RHI-10) and the checks of the setters accept the offset, but only the tests of the CPU and CUDA devices bind one, in an array of structures (Section 10.3). For the second, `ShaderOffset` has no constructor. The backend `rhi` of `slango` refuses such used parameters at load (Section 6.5 and SOQ-11 of `docs/design/slango.md`). Neither is a defect of slang-rhi | The owner of the project, by a decision | Not assigned |
| RHQ-12 | Should the crate refuse a render pipeline on a Vulkan device without the feature `depthClamp`? slang-rhi enables depth clamping in every render pipeline, which is valid use of Vulkan only with that feature (RKB-9), and the crate does not check it. The NVIDIA RTX 4070 and lavapipe have the feature, and the D3D12 backend does not clamp | The owner of the project, by a decision | Not assigned |
| RHQ-21 | Should the crate refuse a build whose indices reach past the vertex count of their geometry? It does not read the index buffer, so such a build reaches the driver, which is not valid use of either graphics API (RHI-33). The same holds for an update of triangles whose index values differ from those of the build of its source. The options are a read of the indices on the host before each build, which needs the buffer to be readable and costs a copy, a check in a compute kernel of the crate, or the documented limit, which the crate keeps now. `slango` checks the indices that it writes (Section 8.4 of `docs/design/slango.md`) | The owner of the project, by a decision | Not assigned |
| RHQ-25 | Should the crate offer a path to an element of an array? Without one, a pointer in an array cannot be set, and on CUDA and the CPU neither can a plain value in an array of structures that also hold a resource (RHI-11). The options are an index in the path of `offset_of`, such as `s[1].g`, a method that takes an offset and an index, or the documented limit, which the crate keeps now. The recommendation is the index in the path, because it needs no new method, adds to the API without breaking it, and can give the uniform offset and the binding array index of the element together, as `ShaderCursor` does | The owner of the project, by a decision | Not assigned |
| RHQ-36 | How can the crate offer an anisotropy above 1 through a safe call? slang-rhi reports neither the Vulkan feature `samplerAnisotropy` nor its limit, so `with_max_anisotropy` is an unsafe function (RHI-68). The options are a report in slang-rhi, or a query of the driver through a native handle of the device | The owner of the project, by a decision | Not assigned |
| RHQ-37 | How should the crate let a program draw into one face of a cube texture on Vulkan? slang-rhi documents no view of one face (RHI-62), and the view that it would create is not valid use there if RHA-34 holds (RKB-112), so the crate refuses `RENDER_TARGET` for a cube (RHI-60). The options are a fix in slang-rhi, or the documented limit, which the crate keeps now | The owner of the project, by a decision | Not assigned |
| RHQ-46 | How does a mutable descriptor, whose list of types holds the uniform buffer, count against the limits of uniform buffers in Vulkan? Their guaranteed minimums are 12 for each stage and 72 for each set, and slang-rhi puts every buffer, texture, and acceleration structure into mutable descriptors with that type in the list (`src/vulkan/vk-bindless-descriptor-set.cpp:77-113`). The rule was not found in the specification, so whether the counts of RHI-81 respect these limits is unknown | The owner, through a question to the Vulkan working group or an issue in the slang-rhi repository | Not assigned |
| RHQ-66 | Does the owner accept the exception of ARCH-82 of the architecture design, by which a test of spheres, swept spheres, or opacity micromaps skips even when `SLANG_RUST_REQUIRE_RAY_TRACING` holds `1`? Without it, these tests fail wherever the variable is set, on the devices that ARCH-82 names | The owner of the project, by a decision | M23 |

## 17. References

### 17.1. Normative References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.

### 17.2. Informative References

- [CUDA-GUIDE] NVIDIA, "CUDA C Programming Guide", version 12.6, sections "Texture Memory" and "Surface Memory", <https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html>, read on 2026-12-26.
- [VULKAN-IMAGE] The Khronos Group, "Vulkan Specification", chapter "Image Operations", <https://docs.vulkan.org/spec/latest/chapters/textures.html>, read on 2026-12-25.

## Appendix A. Requirement Summary

This table lists every labelled requirement of this document with a one-line summary.

| Label | Section | Summary |
| --- | --- | --- |
| RHI-1 | 4.1 | The crate depends on `slang-rhi-sys`, `slang-compiler-sys`, `slang-compiler` with `vendored`, and `bitflags`, and has the features of RHI-42 only. |
| RHI-2 | 4.2 | A crate-level `unsafe_code` expectation, four private modules for the unsafe abstractions, each wrapper module with the thunk calls of its own wrapper, and the shared calls on query pools in `query`. |
| RHI-3 | 5.1 | One crate-private owning interface pointer does all counting. |
| RHI-4 | 5.2 | Every wrapper holds its `Device`, the device holds its global session and session, and every unowned pointer lives in a value that borrows its owner. |
| RHI-5 | 6.4 | A device always gets the global session of its `DeviceDesc` and serial pipeline compilation, and an adapter is checked against the device type and fetched again. |
| RHI-6 | 6.4 | Every device gets a leaked, non-unwinding callback object that feeds the collector and lends each message to the user's closure for one call. |
| RHI-7 | 6.5 | A shader program takes only a linked, fully specialized program of the device's session, a compute pipeline only one compute entry point whose thread group is within the limits of the device, and both collect diagnostics. |
| RHI-8 | 6.6 | Buffer size, usage, memory type, initial data, and read-back ranges are checked before any native call. |
| RHI-9 | 6.7 | A compute pass exists only inside a closure that begins it and ends it on every path, including a panic, and that returns any error type with a conversion from `Error`. |
| RHI-10 | 6.7 | `offset_of` and `find_offset` find a field by name, or a field of a nested structure by a path with full stops, as `ShaderCursor` does, with its uniform size and range count. For a missing name, the first fails and the second returns `None`. Both fail for an inherited field without `$base` in its path. Neither calls the lookup of Slang for a structure with a field without a variable. The uniform offset of an array is that of its first element. |
| RHI-11 | 6.7 | `set_data` and `set_buffer` check the parameter, offsets, ranges, binding types, buffer usage, and the device before each call, `set_data` refuses bytes that cover an address, `set_buffer` refuses a parameter of several binding ranges, and every setter of a resource and `object` take the uniform offset from the layout of their own object. |
| RHI-12 | 6.8 | One `Error` with a kind, an operation, the result code, and the `Diagnostics` of `slang-compiler`, and one mapping of result codes. |
| RHI-13 | 7 | Types that hold native objects are neither `Send` nor `Sync`, and value types are both, with assertion tests. |
| RHI-14 | 7 | Every call through `IRHI` holds one crate-private lock, taken after the per-thread guard, and the crate never destroys the instance. |
| RHI-15 | 8.1 | Every native call runs in the per-thread guard, the Slang call guard of `slang-compiler`, and the crate's abort guard, innermost. |
| RHI-16 | 10.2 | Miri tests the counting, the closures of passes and binds, the record of required parameters, the guards, the checks, `Binding`, `submit`, the checks and the release of a fence, and the result mapping against a fake of fourteen interfaces. The tests that record a build use the fake without Miri. |
| RHI-17 | 12 | The crate documentation states the path, the build, the platforms, the threading, the leaked callback, the aborts, the features, the errors of a closure, unset parameters, and the changes since the last release. |
| RHI-18 | 8.2 | A per-thread mark makes a reentrant call into slang-rhi panic before it starts. |
| RHI-19 | 8.3 | A per-thread collector returns the messages of Slang with the call of the same thread that caused them. |
| RHI-20 | 9.1 | The crate checks every condition of valid use of the graphics API that a safe call could break and that it can check. |
| RHI-21 | 6.7 | `submit` takes its command buffers, checks their device, and releases them after the call. |
| RHI-22 | 11.1 | `ShaderObject::object` returns the checked object of a constant buffer or parameter block, which borrows its parent, refuses a parameter of several binding ranges, and gives an error for a null object. |
| RHI-23 | 11.2 | `create_texture` creates a checked texture with its default view and checked initial data, and checks `D32Float` depth support on Vulkan. RHI-60 states the shapes and mip levels. |
| RHI-24 | 11.2 | `create_sampler` creates a sampler from the crate's descriptor and writes every other raw field explicitly. |
| RHI-25 | 11.2 | `set_texture` and `set_sampler` check the range and the device, and keep a reference through the call. RHI-63 and RHI-68 state the checks of the shape, the element type, the usage, and the comparison. |
| RHI-26 | 11.2 | `create_render_pipeline` checks the program, formats, vertex streams, and a matching stream for every declared vertex input, and creates a pipeline of triangles with one colour target. |
| RHI-27 | 11.2 | A render pass exists only inside a closure that ends it on every path, may hold a depth target alone, and each draw checks its pipeline, buffers, counts, and targets against one record of the pass. |
| RHI-28 | 11.2 | `read_texture` checks the texture and the output, reads `sizeInBytes` at the default alignment, and returns the rows without padding. |
| RHI-29 | 11.1 | `DeviceInfo` offers the seven limits of dispatches, thread groups, buffers, 2D textures, vertex streams, and vertex input elements that the checks use, each as an `Option`. RHI-67 adds three. |
| RHI-30 | 11.1 | `create_slang_session` takes a `CompileSessionDesc` and returns a `CompileSession` that reproduces the device session, whose own `create_shader_program` accepts programs of its session. |
| RHI-31 | 11.5 | `DeviceInfo` reports the three features of ray tracing, and each call of ray tracing on a device without its feature fails with `Unsupported` before any native call. |
| RHI-32 | 11.5 | The sizes of a build and the creation of a structure of a kind, size, and flags, with a state that its clones share. |
| RHI-33 | 11.5 | A build checks devices, flags, kinds, counts, usages, bounds, strides, the sizes of the destination and the scratch, where the destination of an update may have the size of its source, that the scratch is no input, the shape and flags of an update, that its source is built, and that its encoder writes no structure that it reads, and records the build for its destination. |
| RHI-34 | 11.5 | An instance buffer checks its instances, with their flags and the determinant of their transforms, and writes each as a hand-written record of 64 bytes, or as the generated OptiX instance of 80 bytes on CUDA, with the handle of its structure, and keeps those structures alive. |
| RHI-35 | 11.5 | A query reads the compacted size into the state of its structure, and a copy checks the kinds, the built source, and the size of the destination for its mode. `submit` refuses an update or a copy whose source changed after the recording. |
| RHI-36 | 11.5 | `set_acceleration_structure` binds a built top-level structure of the device that its encoder does not write to a range of its type, in a compute pass only with `RayQuery`, and never in a render pass, and the encoder keeps the structure and its state until the submission. The structure may change until then, and `submit` refuses it when a bottom-level structure that it names changed after its last build or update. |
| RHI-37 | 11.5 | The state of a top-level structure holds counted references to the native object and the state of every bottom-level structure that its last build, update, or copy names, added at recording and moved in at submission, with the count of changes of each when the build or the update read it. A copy takes the references and the counts of its source. |
| RHI-38 | 11.5 | A ray tracing pipeline checks its program, its hit groups with their names and entry points, and the sizes of payload and attributes, passes the recursion unchecked by the owner's decision, and collects diagnostics. |
| RHI-39 | 11.5 | A shader table checks that its names are entry points of the program of the stage of their lists and has at least one ray generation shader. |
| RHI-40 | 11.5 | A ray tracing pass exists only inside a closure that ends it on every path, binds a pipeline with a table of its program and hit groups, checks each dispatch of rays against its table, the limits of a compute dispatch, and 2^26 rays, and returns from an empty one without a native call. |
| RHI-41 | 11.5 | Each `gpu` test of ray tracing takes its device through one helper that skips on a missing feature under ARCH-38 and fails without an adapter. |
| RHI-42 | 11.6.1 | The features `cuda`, `optix`, which implies `cuda`, and `cpu`, all off by default and forwarded to `slang-rhi-sys`, and `DeviceType` keeps `Cuda` and `Cpu` in every build. |
| RHI-43 | 11.6.2 | `create_slang_session` reproduces a CUDA device with PTX and `__CUDA__` and a CPU device with the host-callable target and `__CPU__`, with the OptiX entry of the device. |
| RHI-44 | 11.6.2 | With `optix`, `DeviceDesc::with_optix_include_dir` passes `DownstreamArgs` with `nvrtc` and `-I<dir>` and a newline to a CUDA device, is refused on another device type and for a path with a newline, and the crate names no directory of its own. |
| RHI-45 | 11.6.3 | A limit of 0, or a component of 0, is a limit that the device does not report. Every check of a limit skips it, and its accessor returns `None`. |
| RHI-46 | 11.6.4 | Rendering on CUDA and the CPU, textures and samplers on the CPU, and ray tracing on the CPU or on CUDA without `optix` fail with `Unsupported` before any native call. |
| RHI-47 | 11.6.5 | On CUDA, an instance buffer holds records of 80 bytes in the layout of OptiX, and its creation waits for the queue before it reads the handles. `submit` refuses a build from handles that a later build or copy may have changed, and `build_acceleration_structure` refuses an update that changes the handle of an instance. A handle of 0 fails on every device type. |
| RHI-48 | 11.6.6 | Each `gpu` test of the CUDA device takes its device through one helper that skips without a CUDA adapter under ARCH-39 unless `SLANG_RUST_REQUIRE_CUDA` is `1`, and a test of OptiX takes the headers from `SLANG_RUST_OPTIX_INCLUDE_DIR`. |
| RHI-49 | 11.7 | `CommandEncoder::upload_buffer` copies bytes into a range of an existing buffer, after checks of its device, usage, memory type, range, and alignment, and refuses empty data. |
| RHI-50 | 11.8.1 | `DeviceInfo` reports cooperative vectors and their training only for a Vulkan device with the feature, and every call of them fails with `Unsupported` elsewhere. |
| RHI-51 | 11.8.1 | `Device::cooperative_vector_properties` returns the combinations of component types of the device, without those of an unknown type. |
| RHI-52 | 11.8.2 | The size and the conversions check the counts of 1 to 128, the stride, the layout, and the component type of each matrix, and take its size from the device. |
| RHI-53 | 11.8.2 | A conversion checks that the shapes are equal, that the component types convert into each other, and that the ranges fit, and in an encoder also usages, addresses that are multiples of 64, and overlaps. slang-rhi keeps both buffers. |
| RHI-54 | 11.8.3 | `ShaderObject::set_buffer_address` writes the address of a buffer into a pointer parameter outside an array in any pass, not on D3D12, after checks of the capability, the alignment, and the room for one value, and the encoder keeps the buffer. |
| RHI-55 | 11.8.3 | `CommandEncoder::global_barrier` records a global barrier, which a program needs around accesses by address. |
| RHI-56 | 11.8.4 | A `CompileSessionDesc` can turn on the experimental features of Slang for its session. |
| RHI-57 | 11.8.5 | Each `gpu` test of cooperative vectors takes its device through one helper that skips without the feature under ARCH-40 unless `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is `1`. |
| RHI-58 | 6.7 | A bind fails when its closure leaves a required parameter unset: every declared resource and pointer on the CPU and CUDA, and every used resource on Vulkan and D3D12. When the code uses the bindless heap, every declared descriptor handle is required, and every element of an array whose elements hold handles. |
| RHI-60 | 11.10.2 | A `TextureDesc` describes a texture of five shapes with mip levels, and its creation checks the size, layers, mip levels, usage, and format, allows `RENDER_TARGET` for a 2D texture and a 2D array only, and passes the mip count explicitly. |
| RHI-61 | 11.10.2 | Initial data for one or every subresource, `read_texture_level`, and `upload_texture` take tightly packed bytes of one mip level of one layer, whose length is checked. |
| RHI-62 | 11.10.3 | `Texture::view` checks its ranges of mip levels and layers, keeps the shape and format of its texture, and holds whole cubes only. |
| RHI-63 | 11.10.3 | `set_texture` and `set_texture_view` match shape, numeric kind, and usage with a read-only or read-write parameter. A read-write parameter takes one mip level and, when it declares a format or gets one from Slang, a texture of that format only. A read-only parameter with integer elements that has a format also takes that format only. The error for a format names the parameter and the attribute to add. |
| RHI-64 | 11.10.4 | A bind fails when a read-only and a read-write parameter hold the same mip level of the same layer of one texture, and a draw fails when two binds of its render pass do. |
| RHI-65 | 11.10.5 | A render pass draws into a 2D texture with one mip level or into a view of one mip level and one layer of a 2D texture or 2D array, and its check for a target bound as a parameter compares mip levels and layers. |
| RHI-66 | 11.10.6 | `Device::format_support` reports six uses of a format, and a texture or render pipeline that needs a missing one fails with `Unsupported`, apart from the exceptions that the section lists. On CUDA, the crate also refuses the uses in the CUDA table of the section, and it puts a sampler into the description of a texture with several mip levels. |
| RHI-67 | 11.10.6 | `DeviceInfo` offers the limits of 3D textures, cube textures, and layers. |
| RHI-68 | 11.10.7 | A `SamplerDesc` takes a range of the level of detail, a comparison, and, through an unsafe function, an anisotropy, and a comparison sampler binds only to a `SamplerComparisonState`. |
| RHI-69 | 11.10.7 | A bind with read-only textures fails when none of them can be filtered for its linear sampler, or none is a depth texture for its comparison sampler. The shader answers for every other pair. |
| RHI-80 | 11.11.2 | `DeviceInfo::bindless` is true only for a Vulkan or D3D12 device with the feature, and a resource table fails with `Unsupported` elsewhere. |
| RHI-81 | 11.11.2 | `BindlessLimits` sets the descriptor counts of a device, and `Device::new` refuses a count of 0, a sum above 262144, and on D3D12 more than 1024 samplers. |
| RHI-82 | 11.11.3 | A `ResourceTable` keeps its entries alive, removes none, takes textures whole or by view, checks the device, usage, and access of each, refuses a comparison sampler and an acceleration structure that no shader of the device can trace, and names the count that ran out. On Vulkan, the handle of an acceleration structure is its device address. |
| RHI-83 | 11.11.3 | A `DescriptorHandle` is a `Copy` value that knows its device, its table, and its kind, gives its 8 bytes, and cannot be built from numbers. A buffer keeps a record of the handles that `create_buffer_with_handles` and `upload_buffer_with_handles` wrote, and every other command that can write the buffer, also from a shader, and a failed submission clear it. Of two overlapping uploads, the later one counts. The submission refuses an upload into a part of a buffer whose stride or offsets differ from the record. |
| RHI-84 | 11.11.4 | An attached table counts for every later pass, its entries live until the submission, its views live until a wait of the queue succeeds, even when the submission failed, the drop of the device waits too, its acceleration structures join the check for stale ones, and a pass fails after the encoder has written one. |
| RHI-85 | 11.11.4 | Each pass after an attachment first records the state of every entry, and a global barrier when one is an acceleration structure. This orders two passes, and nothing orders two dispatches of one pass. |
| RHI-86 | 11.11.5 | A pass refuses a target, parameter, vertex or index buffer, or entry that conflicts with an entry of an attached table. The setter refuses what it binds, and the start of the pass refuses the rest. Textures conflict where uses of one mip level of one layer need different states. |
| RHI-87 | 11.11.5 | A pipeline that uses the bindless heap needs a device with the feature at its creation and an attached table at each dispatch or draw, without an acceleration structure in a render pass or in a compute pass without `RayQuery`. No check pairs its samplers with its textures. Any other pipeline needs neither the feature nor a table. |
| RHI-88 | 11.11.6 | `ShaderObject::set_descriptor_handle` writes a handle of an attached table into a parameter whose declared type is of its kind and, for a texture, of its shape and numeric kind. A read-write texture and one of integers also has any format that the type gives. In a pipeline that uses the bindless heap, `set_data` refuses bytes that cover one, and a bind fails when a declared handle or an element of an array that holds handles is unset, when the record of a buffer does not fit the declared handles and the attached tables, when it can write a buffer from which it reads handles, or in some cases an earlier bind of the pass does, or when a shader can read a handle that the crate does not check. The last case includes every type that the walk does not understand, an `Optional` or a `Tuple` with a handle, and every read-write buffer of handles. The submission checks the records and the writes of each pass again. The setter, the bind, and the submission share each walk over the handles of a buffer until something that it depends on changes. |
| RHI-89 | 11.11.8 | Each `gpu` test of bindless resources takes its device through one helper that skips without the feature under ARCH-62 unless `SLANG_RUST_REQUIRE_BINDLESS` is `1`. |
| RHI-90 | 11.12.1 | `Device::create_fence` creates a fence with an initial value that is not shared, fails with `Unsupported` on CUDA (RKB-131), and refuses the initial value `u64::MAX` on D3D12. |
| RHI-91 | 11.12.1 | `CommandQueue::submit_with` submits command buffers, or none, with the fences to wait for and to signal of a `SubmitDesc`, and shares its implementation with `submit`. |
| RHI-92 | 11.12.1 | A submission checks the device of its fences, that it signals each fence once, that a value to signal grows, and that it is not `u64::MAX` on D3D12. A submission and `Fence::wait` refuse a value that nothing signals. On Vulkan only, a submission also refuses a value more than 2^30 - 1 from the current value, and first waits for the queue when a value lies more than 2^31 - 1 above the lowest recorded wait. A function that lets another API signal a fence has to be unsafe. |
| RHI-93 | 11.12.1 | A submission records its use of a fence before the native call, and dropping a fence that any submission used waits for the queue before the release. When the crate cannot obtain the queue or the wait fails, it leaks the fence. |
| RHI-94 | 11.12.1 | `Fence::current_value` is the authority on the value that a fence has reached, and `Fence::wait` returns whether the native wait for a value succeeded or timed out. On D3D12, both fail for the value of a removed device, and so does a submission. Neither proves for soundness that a submission has finished. |
| RHI-95 | 11.12.2 | An indirect dispatch or draw checks the device, usage, offset, and range of its argument buffer, the bound pipeline, and for a draw its buffers and that none of them holds the arguments. It takes an `IndirectPromise`, whose unsafe constructor states the conditions that the crate cannot check. |
| RHI-96 | 11.12.3 | A timestamp takes a slot that no timestamp of the pool has used, and `TimestampPool::read` returns the results without a wait, once every slot has one. A device whose slang-rhi reports no timestamps refuses pools and timestamps with `Unsupported`. |
| RHI-97 | 11.12.4 | A `Readback` owns the buffer of its copy and a timestamp after it, and maps the buffer only when slang-rhi reports that the submission of that timestamp has finished. `is_ready` returns whether it has, without a map. Without timestamps, `read_back` fails with `Unsupported`. |
| RHI-98 | 11.12.5 | Each encoder counts its open debug groups, refuses a pop without one, and pops those that are still open in `finish`. A name with a NUL byte and a colour value outside 0 to 1 are refused. On a Vulkan device without `with_debug_labels`, the checks stay and no native label call is made. |
| RHI-99 | 11.12.6 | An indirect dispatch fails with `Unsupported` on the CPU. |
| RHI-100 | 11.13.2 | `DeviceInfo` reports the features of spheres, linear swept spheres, and opacity micromaps, and each use without its feature fails with `Unsupported` before any native call. A D3D12 device never offers micromaps. |
| RHI-101 | 11.13.2 | A build takes spheres without indices, from `SphereData`, which checks host data, or through an unsafe constructor from spans of raw buffers. Spheres and swept spheres take every build flag on every device type, and the documentation states the failure of RKB-141, its remedy, and the limit of the other flags. |
| RHI-102 | 11.13.2 | A build takes linear swept spheres with 32-bit indices, a mode, and end caps, from `LinearSweptSpheresData` or through an unsafe constructor, and refuses on CUDA what OptiX does not take. An update keeps the index values. |
| RHI-103 | 11.13.3 | `Micromap` with its sizes, its creation, and its build from a data buffer, a buffer of 8-byte records, and a histogram, all at the offset 0. |
| RHI-104 | 11.13.3 | A build of a micromap checks its histogram, levels up to 12, buffers and the alignment of their addresses, sizes, and scratch, and each micromap is built at most once. `MicromapData` computes the inputs from host data, with levels up to a bound for each device type. |
| RHI-105 | 11.13.3 | A link gives each triangle an entry of a built micromap, linear or indexed, after checks of its usage, base, and index buffer. On CUDA, a linear link has the base 0. `OpacityMicromapLinkData` checks the entries of a linear or an indexed link, and fits only a micromap of its own data and a geometry with its count of triangles. |
| RHI-106 | 11.13.3 | The state of a structure keeps the micromaps that it links, a copy takes them, and an update links the same ones in the same way, with the same index values. |
| RHI-107 | 11.13.3 | The raw inputs own the storage of each link that `next` points to. |
| RHI-108 | 11.13.4 | A pipeline states by flags which of the new geometries it traces, and a hit group can name a built-in intersection, which only OptiX gets by name. |
| RHI-109 | 11.13.4 | `submit` refuses a ray tracing pass that dispatches rays while a bound structure needs a flag that the pipeline lacks, or while an entry of an attached table does and the pipeline uses the bindless heap. |
| RHI-110 | 11.6.7 | On CUDA and the CPU, the creation of a pipeline fails with `Unsupported` when a parameter, used or not, holds a value whose size or place Slang reports wrongly, or leads to memory with such a value, a resource, an interface, an array without a length, a value that Slang does not describe, or types that nest more than 64 levels deep. |
