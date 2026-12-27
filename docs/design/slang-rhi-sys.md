# `slang-rhi-sys` Design

| Field | Value |
| --- | --- |
| Status | Draft |
| Date | 2026-12-27 |
| Applies to | `crates/slang-rhi-sys` |

## Abstract

This document specifies `slang-rhi-sys`, the crate of raw Rust bindings to slang-rhi, Slang's render hardware interface, and the build script that builds slang-rhi as static libraries from the Slang source tree that `slang-src` obtains. The crate always links the statically built Slang of the vendored `slang-compiler-sys`, so that Slang and slang-rhi come from one Slang commit. The document defines how the build script builds slang-rhi without network access, what it links, how `slang-bindgen` generates the bindings from the slang-rhi headers with a decision for each construct that `slang.h` does not use, the safety contract of the bindings, the platforms, the tests, and the failure modes. The crate builds on Linux with the Vulkan backend and on x86_64 Windows with the Microsoft toolchain and the Direct3D 12 backend, offline and with a Slang built with DXIL support. On Windows, a program provides `dxcompiler.dll` at run time. The opt-in Cargo features `cuda`, `optix`, and `cpu` add the CUDA backend, OptiX on CUDA, and the CPU backend to the build on both platforms, still offline, with unchanged bindings. On macOS the crate stays unsupported, because the Metal backend does not compile with the headers of the Slang tree.

## 1. Introduction

### 1.1. Problem

slang-rhi is a C++ library in the Slang source tree that gives one API over Vulkan, Direct3D 12 (D3D12), Metal, CUDA, the CPU, and WebGPU. Its API consists of COM-style interfaces like those of `slang.h`, with C++ constructs that `slang.h` does not use, such as overloaded virtual methods, classes with virtual methods and no UUID, and records with constructors.

slang-rhi publishes no binaries, and its CMake build downloads a prebuilt Slang and other dependencies when it configures. A build script that ran that build unchanged would reach the network, link a second Slang, and break ARCH-35 of the architecture design.

### 1.2. Purpose

`slang-rhi-sys` builds slang-rhi from the tree of `slang-src` without network access, links it with the Slang of the vendored `slang-compiler-sys`, and exposes the raw bindings that `slang-bindgen` generates from its headers in every build. The safe crate `slang-rhi` builds on it (`docs/design/slang-rhi.md`).

This document implements the part of Section 15.12 of the architecture design that concerns `slang-rhi-sys`. It answers Q-39 and Q-35 of the architecture design, by the owner's decisions of Section 4.1, and confirms or corrects A-15, A-16, and A-19 to A-21 of that design (Section 3).

### 1.3. Audience

The primary readers are the coding agents that implement the crate, its wrapper build, and the rule set of its bindings. The secondary readers are the reviewers of those changes and the owner. A reader is expected to know Rust, Cargo build scripts, CMake, and C++, but not slang-rhi.

### 1.4. Scope

This document covers the crate and its dependencies, its Cargo features, the wrapper build and its options, the libraries that the crate links, the entry of the shared folder, the generation of the bindings with the decision for each kind of declaration, the safety contract, the platforms, the build script, its tests, the crate documentation, and the security and operational considerations.

### 1.5. Non-Goals

This document does not cover:

- The mechanisms of the generator, which Section 7.8 of `docs/design/slang-compiler-sys.md` specifies. This document states the decisions that the rule set of slang-rhi takes with them.
- The safe API, which `docs/design/slang-rhi.md` specifies.
- A build for macOS with Metal, which stays unsupported (Section 7.4).
- The WebGPU backend, whose build downloads a prebuilt library (Section 3.5).
- The header-only helpers of slang-rhi, such as `ShaderCursor` in `include/slang-rhi/shader-cursor.h`, which are inline C++ and not part of the ABI.

## 2. Requirements Language

Best Current Practice (BCP) 14 defines the key words in this section.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

### 2.1. Terminology

This document uses the terms that these documents define:

- Section 2.2 of `docs/writing-documentation.md`, such as agent, role, and user.
- Section 2.2 of `docs/rust-coding-standards.md`, such as binding generator, interface, interface pointer, native library, thunk, vtable, and `-sys` crate.
- Section 2.1 of `docs/design/architecture.md`, such as adapter, application binary interface (ABI), CMake, device, global session, lavapipe, slang-rhi, vendored build, and vendored route.
- Section 2.1 of `docs/design/slang-compiler-sys.md`, such as aggregate, compiler probe, default member initializer, inclusion rule, shim header, and translation unit.
- Section 2.1 of `docs/design/slang-src.md`, such as dependent build script, entry, entry key, required submodule, shared folder, source tree, and stamp file.
- Section 2.1 of `docs/design/slang-glslang-sys.md`, such as position-independent code (PIC) and wrapper project.

This document calls those files the writing guide, the coding standard, the architecture design, the sys design, the `slang-src` design, and the `slang-glslang-sys` design. It adds these terms:

- ABI probe: The C++ translation unit that the generator writes for the slang-rhi headers, which asserts the layout of every generated struct and reports the vtable slot of every generated method (SCS-78 of the sys design).
- backend: One graphics or compute API that slang-rhi can open a device on, such as Vulkan or D3D12. slang-rhi calls it a device type.
- FetchContent: The CMake module that downloads a dependency when a project configures. slang-rhi calls it through its macro `FetchPackage`.
- Itanium C++ ABI: The C++ ABI that GCC and Clang use on Linux and macOS, which fixes the layout of vtables.
- Microsoft ABI: The C++ ABI of the Microsoft compiler on Windows.
- NVRTC: The run-time compilation library of the CUDA toolkit, which compiles CUDA C++ source in the process of a program.
- OptiX: NVIDIA's ray tracing API on CUDA, through which slang-rhi offers ray tracing on a CUDA device.
- OptiX headers: The headers of the OptiX SDK, which the submodule `external/optix-dev` of the source tree holds.
- placeholder slot: A field of a generated vtable struct that keeps the position of a method that Rust cannot call (SCS-75 of the sys design).
- slang-rhi tree: The directory `external/slang-rhi` of the source tree. Paths in this document without a leading `external/` or `/` are paths in it.

## 3. Facts

This section is non-normative. It states what the slang-rhi tree of the recorded commit contains, with the file and line of each fact. Section 13 records the facts that only a build or a run can confirm.

### 3.1. The Library and Its Version

slang-rhi is the submodule `external/slang-rhi` of the Slang tree (Slang's `.gitmodules:41-43`), whose gitlink in the recorded commit is `4b4067df36942343199cfd09904f1ceead8d31da`. Its CMake project declares no version (`CMakeLists.txt:6`), and its README says that it is under active development and guarantees no source or binary compatibility (`README.md:37-40`). The submodule holds no release tag: in a clone of it that is not shallow, `git tag` lists only `pre-vulkan-1.3-baseline`, and `git describe --tags` fails for the pinned commit. The recorded Slang commit therefore determines which slang-rhi a build gets. This confirms A-19 of the architecture design.

The Vulkan SDK ships no slang-rhi, so every build that uses it builds it from source. Its CMake build needs CMake 3.20 (`CMakeLists.txt:1`) and compiles C++20 (`CMakeLists.txt:1038`), which confirms the build part of A-15. Whether slang-rhi publishes releases elsewhere cannot be read from the tree. The tree itself downloads only a prebuilt Slang from Slang's releases (Section 3.5).

slang-rhi is under `Apache-2.0 WITH LLVM-exception` (`LICENSE:1`), the licence of Slang. The `slang-src` design lists `external/slang-rhi` as a required submodule (Section 3.4 of the `slang-src` design).

### 3.2. The Public Headers

`include/slang-rhi.h` includes `slang-rhi-device.h`, `slang-rhi-config.h`, `slang-com-ptr.h`, `slang.h`, and `slang-rhi/capabilities.h` (`include/slang-rhi.h:3-9`). `slang-com-ptr.h` brings in `<algorithm>`, `<atomic>`, and `<iterator>` through `slang-com-helper.h:9-12`, and `slang-rhi-device.h:6-7` includes `<cstdint>` and `<cstddef>`. The other headers of `include/slang-rhi/` are not included.

`slang-rhi-config.h` comes from the template `include/slang-rhi-config.h.in`, which the configure step writes to `include/slang-rhi-config.h` in the binary directory of the project (`CMakeLists.txt:704-706`). The template defines `SLANG_RHI_SHARED` and one `SLANG_RHI_ENABLE_*` macro for each backend. The only conditionals of `slang-rhi.h` are the export macro under `SLANG_RHI_SHARED` (`include/slang-rhi.h:11-23`) and the layout of `WindowHandle` under `SLANG_WASM` (`:2373-2435`), so the declarations do not depend on which backends a build enables.

The library exports two C functions, `rhiGetInstance`, which returns the process-wide `IRHI`, and `rhiDestroyInstance` (`include/slang-rhi.h:4494`, `:4499`). Every other entry point is a virtual method.

The interfaces derive from `ISlangUnknown` with single inheritance and carry a UUID through `SLANG_COM_INTERFACE`, as those of `slang.h` do, such as `IShaderObject` (`:1931`), `IComputePassEncoder` (`:2754`), `ICommandEncoder` (`:2832`), `ICommandQueue` (`:3121`), and `IDevice` (`:3721`).

Three classes have pure virtual methods and no base, no UUID, and no virtual destructor:

| Class | Line | Methods | Implemented by |
| --- | --- | --- | --- |
| `IAdapter` | 3455 | `getInfo` | slang-rhi |
| `IDebugCallback` | 3550 | `handleMessage` | The caller, which here is Rust |
| `IRHI` | 4374 | 15 methods from `enableDebugLayers` to `initTaskPool`, after one non-virtual inline method | slang-rhi |

The headers use these constructs, which `slang.h` does not use:

- Virtual methods that share a name: `IDevice::hasFeature` (`:3735-3736`), `hasCapability` (`:3743-3744`), `readTexture` (`:4070`, `:4079`), and `readBuffer` (`:4087`, `:4089`), `IQueryPool::reset` (`:2538`, `:2543`), and `bindPipeline` of the three pass encoders (`:2735-2736`, `:2759-2760`, `:2771-2779`).
- Non-virtual inline methods with the name of a virtual method, such as `IDevice::createBuffer` (`:3839`, `:3845`) and `ICommandEncoder::finish` (`:3035-3054`). They are not part of a vtable.
- Virtual methods that take or return an aggregate by value, such as `IRHI::setDebugLayerOptions` and `getDebugLayerOptions` (`:4388`, `:4391`), `IComputePassEncoder::dispatchComputeIndirect` (`:2763`), and `ICommandEncoder::uploadTextureData` (`:2891`). None of them is on the path of a direct compute dispatch.
- Bit-fields in `FormatInfo` (`:500-509`), in `AccelerationStructureInstanceDescGeneric` (`:1338-1346`), and in the instance descriptions of `slang-rhi-device.h:51-84` and `:115-118`.
- Records with constructors, operators, or static member functions, such as `Binding` (`:1892`), whose members are a `BindingType`, two `Slang::ComPtr<IResource>`, and an anonymous union that holds a `BufferRange`, and `NativeHandle` (`:663`) and `ShaderOffset` (`:1845`). `BufferOffsetPair` (`:1273-1296`) holds `IBuffer* buffer` and `Offset offset`, and only one of its constructors takes a `Slang::ComPtr<IBuffer>`.
- Default member initializers with values of scoped enumerations, such as `StructType structType = kStructType` in `DeviceDesc` (`:3634`), where `kStructType` is a `static constexpr` member with the value `StructType::DeviceDesc` (`:3633`), with expressions such as `16 * 1024 * 1024` and `uint32_t(-1)`, and with `= {}` on fields of struct types, such as `SlangDesc slang = {}`.
- Default member initializers that libclang does not evaluate to one value: a nested list in braces in `ClearValue` (`:848-850`), such as `ColorClearValue color = {{0.0f, 0.0f, 0.0f, 0.0f}}`, lists in braces in `TextureDesc` (`:1066`), `SamplerDesc` (`:1241`), and `RenderPassColorAttachment` (`:2450`), the struct constant `kEntireTexture` in `TextureViewDesc` (`:1132`), and the pointer constant `kInvalidCUDAStream` in `SubmitDesc` (`:3118`) and `HeapAllocDesc` (`:3286`).
- Constants of struct types, `kEntireBuffer` (`:765`), `kEntireTexture` (`:943`), and `kAllSubresources` (`:1064`), which are `static const` and not `constexpr`, next to the integer constant `kTimeoutInfinite` (`:60`) and the pointer constant `void* const kInvalidCUDAStream = reinterpret_cast<void*>(~uintptr_t{0})` (`:3102`).
- Function pointers in both directions. A program supplies the `ExecuteCallbackFunc` and `ExecuteCallbackObjectFunc` of `ExecuteCallbackDesc` (`:2817-2830`), which slang-rhi calls, while `ITaskPool::submitTask` (`:4279`) receives the pointers `func` and `payloadDeleter` from slang-rhi, which a task pool that a program installs with `IRHI::setTaskPool` (`:4440`) calls.
- The class `DeviceScope` (`:4215-4230`), an inline helper that pushes and pops a CUDA context.

Every virtual method is declared `SLANG_NO_THROW` and `SLANG_MCALL`, and the C functions `SLANG_STDCALL`. These are macros of Slang's `include/slang.h`. `SLANG_MCALL` is `SLANG_STDCALL` (`slang.h:225-227`), which is `__stdcall` with the Microsoft compilers and empty elsewhere (`slang.h:218-224`), so these methods have the calling convention of the methods of Slang, which the bindings declare `extern "system"`. `SLANG_NO_THROW` names no calling convention. It is `__declspec(nothrow)` on Windows and empty elsewhere (`slang.h:205-213`).

### 3.3. Objects, Lifetime, and Threading

Reference counts are atomic (the class `RefObject`, `src/core/smart-pointer.h:54-125`), and an object frees itself when its count reaches zero. A child of a device keeps its device alive while a program holds a reference to the child (`src/device-child.h:27-31`, `src/device-child.cpp:13-15`). The references that slang-rhi holds internally do not keep the device alive (`docs/object-lifetime.md:3-5`).

`rhiGetInstance` creates the `IRHI` once under a mutex and never frees it on its own (`src/rhi.cpp:469-479`). `rhiDestroyInstance` frees it, but while a device lives it first fails an assertion that aborts the process in every build type (`src/rhi.cpp:138-144`, `src/core/assert.cpp:21-29`).

A method with an out-parameter of an interface pointer returns it with one reference added, as COM convention requires. A reading of the Vulkan backend confirmed this for every method of the compute path. `returnComPtr` hands over the reference of a new object (`src/reference.h:28-40`), and `returnComPtrCopy` adds one for an object that slang-rhi keeps (`:12-26`), as `getQueue` and `getEntryPoint` need. These methods return through one of the two:

- `IRHI::createDevice` (`src/rhi.cpp:349`, `:355`).
- `IDevice::createBuffer` (`src/vulkan/vk-buffer.cpp:554`).
- `IDevice::createShaderProgram` (`src/vulkan/vk-device.cpp:2866`).
- `IDevice::createComputePipeline` (`src/vulkan/vk-pipeline.cpp:889`, and for a virtual pipeline `src/device.cpp:692`).
- `IDevice::getQueue` (`src/vulkan/vk-device.cpp:2089`).
- `ICommandQueue::createCommandEncoder` (`src/vulkan/vk-command.cpp:2108`).
- `ICommandEncoder::finish` (`src/vulkan/vk-command.cpp:2328`).
- `IShaderObject::getEntryPoint` of a root object (`src/shader-object.cpp:835`).

`IDevice::getSlangSession` adds the reference explicitly (`src/device.cpp:616-621`).

Three methods return a pointer that carries no reference:

| Method | Object | Valid until |
| --- | --- | --- |
| `IRHI::getAdapter` | An element of a vector of the backend, filled once (`src/vulkan/vk-backend.cpp:32-36`, `src/backend.h:21-30`) | `rhiDestroyInstance` |
| `ICommandEncoder::beginComputePass` | A member of the command encoder whose `addRef` and `release` do nothing (`src/command-buffer.cpp:467-473`, `src/command-buffer.h:109-110`, `:207`) | The encoder is freed. After `end`, its methods do nothing (`src/command-buffer.cpp:313-321`) |
| `IComputePassEncoder::bindPipeline(IComputePipeline*)` | The root shader object, which the pass encoder holds (`src/command-buffer.cpp:223-234`, `src/command-buffer.h:115`) | The next `bindPipeline` of the pass, or the encoder is freed |

The header states these threading rules:

- `IDebugCallback::handleMessage` may be called from several threads at once, and its message is valid only during the call (`include/slang-rhi.h:3553-3554`, `docs/error-handling.md:63`).
- The methods of `ITaskPool` may be called concurrently, and task functions and payload deleters must be thread-safe and must not throw (`include/slang-rhi.h:4252-4259`).
- An implementation of `IPersistentCache` must support concurrent calls of `writeCache` and `queryCache` (`include/slang-rhi.h:4337-4344`).

Neither the headers nor the documents of `docs/` state whether a device, a queue, an encoder, or a shader object tolerates use from several threads.

slang-rhi catches exceptions only around the callbacks of a task in its own task pool (`src/core/task-pool.cpp:356-376`). It calls Slang, whose methods can let a C++ exception escape (KB-1 of `docs/design/slang-compiler.md`), and allocations of the standard library can throw.

`IDevice::createShaderProgram` with one global scope and no entry points uses the global scope as the linked program, and takes the Slang session from it (`src/shader.cpp:64-68`). A device creates its own Slang session from the global session of `SlangDesc::slangGlobalSession` (`include/slang-rhi.h:3562-3565`), or creates a global session of its own when that field is null.

### 3.4. Backends

The platform tables of `CMakeLists.txt:116-156` give Windows the backends CPU, D3D11, D3D12, Vulkan, CUDA, and WebGPU, Linux CPU, Vulkan, CUDA, and WebGPU, and macOS CPU, Vulkan, Metal, and WebGPU. Each `SLANG_RHI_ENABLE_*` option defaults to on where the platform has the backend (`CMakeLists.txt:174-183`), and `SLANG_RHI_ENABLE_AFTERMATH` defaults to off (`:184`).

A-16 of the architecture design is confirmed: the CUDA, OptiX, and CPU backends exist. slang-rhi loads the native API of each backend at run time, such as `libvulkan.so.1` with `dlopen` (`src/vulkan/vk-api.cpp:25-46`), so a build links no graphics library.

A-21 of the architecture design is corrected in part. Ray tracing pipelines exist on Vulkan, D3D12, and CUDA (`docs/api.md:35`, `:180-185`, `:274-279`). Ray queries exist on D3D12, Metal, and Vulkan, not only on Metal (`src/d3d12/d3d12-device.cpp:993`, `src/metal/metal-device.cpp:258`, `src/vulkan/vk-device.cpp:1032-1036`). Mesh shading exists on Vulkan and D3D12 (`docs/api.md:254`), and cooperative vectors on CUDA, D3D12, and Vulkan (`docs/api.md:53-55`, `:222`). The headers name no hull, domain, or geometry stage and no feature for them, and whether cooperative vectors on D3D12 need NVAPI is not settled. A-29 of the architecture design records both.

### 3.5. The CMake Build

The default configure step downloads, each with the macro `FetchPackage` over FetchContent (`cmake/FetchPackage.cmake:7-51`):

| Download | Condition | Line | Need of a Linux build with Vulkan only |
| --- | --- | --- | --- |
| A prebuilt Slang 2026.22 | `SLANG_RHI_FETCH_SLANG`, on by default | 197, 409 | Turned off. The wrapper supplies the Slang of the vendored build |
| The Vulkan headers | The Vulkan backend | 264-266, 632 | Redirected to `external/vulkan` of the source tree |
| DXC | Windows, D3D12, and `SLANG_RHI_FETCH_DXC` | 539 | None |
| WinPixEventRuntime | Windows and D3D12 | 553 | None |
| The Agility SDK | Windows and `SLANG_RHI_ENABLE_AGILITY_SDK` | 564 | None |
| Aftermath | `SLANG_RHI_ENABLE_AFTERMATH` | 580 | None |
| NVAPI | Windows x86_64 and `SLANG_RHI_ENABLE_NVAPI` | 598 | None |
| The OptiX headers | CUDA and OptiX | 613 | None |
| metal-cpp | Metal | 640 | None |
| Dawn | WebGPU | 648 | None. Its prebuilt library is a download, so the WebGPU backend is off |
| GLFW | Tests with GLFW or examples | 668-676 | None. Both are off outside a top-level build |

This confirms A-20 of the architecture design in kind and extends it by the prebuilt Slang, WinPixEventRuntime, the Vulkan headers, Aftermath, and GLFW.

The macro verifies a download only when its call passes a hash, which must have the form `SHA256=` with 64 hexadecimal digits, and downloads without verification otherwise (`cmake/FetchPackage.cmake:12-23`). Every call passes a hash variable (`CMakeLists.txt:409-648`), the default of the DXC hash is a SHA-256 hash (`:211`), and a user who overrides a URL may leave its hash empty (`:206`). Whether the default of every package on every platform carries a hash is not settled, and no requirement depends on it, because RSYS-4 turns every download off or redirects it to the tree.

The Vulkan headers that slang-rhi pins and those of `external/vulkan` are of the same version, 1.4.347 (`CMakeLists.txt:264-266`, Slang's `external/vulkan/include/vulkan/vulkan_core.h:69`). FetchContent uses the directory that `FETCHCONTENT_SOURCE_DIR_VULKAN_HEADERS` names in place of a download.

The Vulkan backend needs no header of the X Window System. On Linux, `src/vulkan/vk-api.h:18-28` declares the three Xlib types that `vulkan_xlib.h` names and includes that header itself, so `vulkan.h` includes no `<X11/Xlib.h>`.

With `SLANG_RHI_BUILD_FROM_SLANG_REPO` on, slang-rhi expects a CMake target named `slang` from its parent project and defines none (`CMakeLists.txt:418-480`). It links that target publicly (`:483`) and adds `SLANG_RHI_SLANG_INCLUDE_DIR` to its include directories (`:530`). Without the option, it defines `slang` as an imported shared library, and a static Slang only for Emscripten (`:418-469`).

Slang's own build adds slang-rhi when `SLANG_ENABLE_SLANG_RHI` is on, its default (Slang's `CMakeLists.txt:136`, `external/CMakeLists.txt:456-506`). It then forces the tests of slang-rhi on (`external/CMakeLists.txt:458`) and leaves the CPU, CUDA, OptiX, and Vulkan options at their defaults. The vendored route of `slang-compiler-sys` turns the option off (Section 9.3 of the sys design).

The build produces the static libraries `slang-rhi` (`CMakeLists.txt:314`), `slang-rhi-vma` from the Vulkan Memory Allocator (VMA) when Vulkan is on (`:508-525`), and `slang-rhi-resources` from CMakeRC, which embeds two shader files and is built whatever the backends (`:678-686`). `slang-rhi-d3d12ma` exists only with D3D12 (`:487`). `slang-rhi` compiles as position-independent code (`:1039`).

The INTERFACE target `slang-rhi-warnings-as-errors` adds `-Werror`, or `/WX` with the Microsoft compiler, to the sources of `slang-rhi`, with no option to turn it off (`CMakeLists.txt:774-781`).

The compiled third-party code of a build is in this table, read in `external/slang-rhi` of the recorded tree. Each file is tracked in the repository of slang-rhi itself, not in a submodule, so slang-rhi obtains it offline and the recorded commit fixes its content.

| Code | File in slang-rhi | Version | Licence and copyright notice | Linked |
| --- | --- | --- | --- | --- |
| Vulkan Memory Allocator | `external/vma/vk_mem_alloc.h` | 3.3.0 | MIT, in the header (`:2-20`), "Copyright (c) 2017-2025 Advanced Micro Devices, Inc. All rights reserved." | On Linux, as `slang-rhi-vma` |
| D3D12 Memory Allocator | `external/d3d12ma/D3D12MemAlloc.h` | "3.1.0-development (2025-XX-XX)" | MIT, in the header (`:2-20`), "Copyright (c) 2019-2025 Advanced Micro Devices, Inc." | On Windows only, as `slang-rhi-d3d12ma` |
| Runtime of CMakeRC | `cmake/CMakeRC.cmake` | 2.0.0, by its `set(_version 2.0.0)` | No licence text in the file. Upstream, MIT, with "Copyright (c) 2017 vector-of-bool <vectorofbool@gmail.com>" | On both platforms, as `slang-rhi-resources`, which holds the runtime and which slang-rhi builds whatever the backends (`CMakeLists.txt:678-686`) |
| OffsetAllocator | `src/core/offset-allocator.cpp` | None stated | MIT, in the header, which says "Based on https://github.com/sebbbi/OffsetAllocator" and "(C) Sebastian Aaltonen 2023" | On both platforms, compiled into `slang-rhi` itself (`CMakeLists.txt:818`) |

The file `cmake/CMakeRC.cmake` of the tree is byte for byte the file `CMakeRC.cmake` on the branch `master` of the upstream repository `vector-of-bool/cmrc`, whose `LICENSE.txt`, read on 2026-11-21, is the MIT licence with the notice above. `CMakeRC.cmake` states no licence for the code that it generates. On Linux, `libslang-rhi-resources.a` holds the runtime, with symbols in the namespace `cmrc`, and `libslang-rhi.a` defines the symbols of `rhi::OffsetAllocator`. This confirmed the former assumption RSA-8, and RSYS-16 covers OffsetAllocator as well.

The file `REUSE.toml` of slang-rhi gives VMA, the D3D12 Memory Allocator, and OffsetAllocator the licence MIT, as the table does. Its entry for `cmake/**` gives CMakeRC the licence of slang-rhi, `Apache-2.0 WITH LLVM-exception`, which the upstream project of CMakeRC contradicts. The crate takes the licence of the table for it.

`src/core/stable_vector.h` says "based on https://github.com/david-grs/stable_vector" and "MIT license" and carries no copyright notice. `d3d12-pipeline.cpp` uses it on Windows, and the OptiX backend uses it on both platforms (`src/cuda/optix-api-impl.cpp:13`). On 2026-11-22, the owner stated that the file is under the MIT licence and raises no problem, which answers the former question RSQ-8. The crate documentation therefore does not name it.

The Vulkan headers are compiled in only as declarations, under `Apache-2.0 OR MIT` (Slang's `external/vulkan/LICENSE.md`). stb, doctest, and renderdoc serve only the tests (`CMakeLists.txt:1042-1050`).

### 3.6. The CUDA, OptiX, and CPU Backends

The facts of this section come from a build of the wrapper project with the CUDA, OptiX, and CPU backends beside Vulkan on x86_64 Linux, with GCC and without a CUDA toolkit on the include path, except those marked as read, which come from the source only. Section 7.3 states the build with these backends on Windows.

The platform tables give both x86_64 Windows and x86_64 Linux the CPU and CUDA backends (`CMakeLists.txt:116-131`, read). OptiX is an option of the CUDA backend.

slang-rhi downloads the OptiX headers once for each version in `SLANG_RHI_OPTIX_VERSIONS`, whose default is `8_0;8_1;9_0`, each through `FetchPackage`. It compiles one source file for each version and stops the compiler when `OPTIX_VERSION` of the headers is another one (`src/cuda/optix-api-impl.cpp:32-34`). The recorded commit names the headers of OptiX 9.1 for `external/optix-dev`, which slang-rhi does not support.

`slang-src` therefore holds that submodule at `a1280c1863ff19d87f8e827468a4cc906ba9032a`, the release v9.0.0-1, whose `OPTIX_VERSION` is 90000 (SRC-27 of the `slang-src` design). That is exactly the commit of `SLANG_RHI_OPTIX_9_0_URL`, so the tree serves OptiX 9.0 only.

With `SLANG_RHI_OPTIX_VERSIONS` set to `9_0` and `FETCHCONTENT_SOURCE_DIR_OPTIX_9_0` set to that directory, the configure step downloads nothing, and the cache records the directory of the tree. The log then holds the status message `-- Fetching OptiX headers ...` beside that of the Vulkan headers, which slang-rhi prints before it calls `FetchPackage`. The default list would need two downloads, for 8.0 and 8.1.

The CPU sources include `slang-cpp-types.h` from Slang's `prelude` directory (`src/cpu/cpu-base.h:12`). slang-rhi adds `${SLANG_RHI_SLANG_INCLUDE_DIR}/../prelude` to its include directories only when that directory exists, and the include directory of the entry of `slang-compiler-sys` has none beside it. Without another include directory, the build stops with `src/cpu/cpu-base.h:12:10: fatal error: slang-cpp-types.h: No such file or directory`. With `<tree>/prelude` among the include directories of the wrapper's `slang` target, it compiles.

A build needs no CUDA toolkit. `include/slang-rhi/cuda-driver-api.h:3` sets `SLANG_RHI_USE_DYNAMIC_CUDA` to 1, so slang-rhi loads the driver API from `libcuda.so.1` or `nvcuda.dll` at run time, and it loads NVRTC at run time as well (`src/cuda/cuda-nvrtc.cpp:193-258`, read). The cache and `build.ninja` of the build name no path under `/usr/local/cuda`, and a rebuild in a namespace without network access, with an empty file system mounted over `/usr/local/cuda` and `CARGO_NET_OFFLINE=true`, succeeded.

The three backends add no library target and no link library. With them, `libslang-rhi.a` grows from 3335774 to 4802662 bytes, and a clean build of slang-rhi takes about 15 s.

The generated `bindings.rs`, `symbols.rs`, ABI probe, and wrapper functions are the same, byte for byte, as those of the build with Vulkan only, which confirms for these backends that the declarations do not depend on the enabled backends (Section 3.2). Only the configured header differs: it defines `SLANG_RHI_ENABLE_CPU`, `SLANG_RHI_ENABLE_CUDA`, and `SLANG_RHI_ENABLE_OPTIX` as 1, and `SLANG_RHI_OPTIX_VERSIONS_X(x)` as `x(v9_0, 90000)`. With the three backends built in, the tests of `slang-rhi-sys` and `slang-rhi` passed on Vulkan as they do without them.

The file `LICENSE.txt` of `external/optix-dev` is NVIDIA's Software Developer Kits, Samples and Tools License Agreement, the NVIDIA SDK licence of this document. It permits the software to run only on the hardware that NVIDIA specifies as supported, which is certain NVIDIA GPUs when the documentation is silent, and to be distributed only in binary form inside a product. It requires a distributor to bind each recipient by an enforceable agreement to consistent terms, and it holds a confidentiality clause and a clause on open-source software, which a user reads in the file itself.

Section 1.5 of the agreement requires a licensee to notify NVIDIA through a web form before it uses "the NVIDIA DesignWorks Licensed Software in a commercial application (including a plug-in to a commercial application)", and it counts a failure to notify as a material breach. The agreement does not define "DesignWorks Licensed Software". Its last line names it `DESIGNWORKS NVIDIA SDKS, SAMPLES AND TOOLS AGREEMENT, DISTRIBUTION RIGHTS (V.13.06.2017)`, and the file `license_info.txt` beside it places the OptiX headers under "the NVIDIA DesignWorks license outlined in LICENSE.txt", so the clause applies to the headers as the two files word it.

`license_info.txt` places each header, in addition, under a licence of its own, which the header states. Some headers carry `BSD-3-Clause`: `optix_stubs.h`, `optix_function_table_definition.h`, `optix_stack_size.h`, `optix_micromap.h`, `optix_denoiser_tiling.h`, and `internal/optix_micromap_impl.h`. Others carry `LicenseRef-NvidiaProprietary`: `optix.h`, `optix_types.h`, `optix_host.h`, `optix_function_table.h`, `optix_device.h`, and `internal/optix_device_impl*.h`.

`src/cuda/optix-api-impl.cpp:28-36` includes `optix.h`, `optix_stubs.h`, and `optix_function_table_definition.h`, so a build with OptiX links object code compiled from a proprietary header into the program. A CUDA build without OptiX compiles a stub instead and includes no NVIDIA header (`src/cuda/optix-api.cpp:67-76`, read). NVRTC also compiles the OptiX device headers at run time (Section 3.2 of `docs/design/slang-rhi.md`). The three backends add no other third-party code: the CUDA kernel `clear-texture.cu` is a file of slang-rhi that CMakeRC already embedded.

## 4. Crate and Dependencies

### 4.1. Owner Decisions

The owner decided on 2026-11-17:

1. `slang-rhi-sys` always uses the vendored Slang. It depends on `slang-compiler-sys` with the feature `vendored`, as `slang-glslang-sys` does, so that Slang and slang-rhi come from the one tree of `slang-src`. The feature `rhi` of `slango` in M10 therefore implies `vendored`. This answers Q-39 of the architecture design.
2. M9 delivers `slang-rhi-sys` on Linux with the Vulkan backend, built with no network access beyond the clone of `slang-src`. For Windows with D3D12 and macOS with Metal, a code step first tests whether slang-rhi builds with its optional downloads turned off, and brings the result to the owner before any download is designed (Section 7.2). This answered the Linux part of Q-35.
3. The raw bindings cover the whole public API of slang-rhi wherever the generator can produce them soundly, and the safe crate wraps only the compute path in M9 (`docs/design/slang-rhi.md`).

On 2026-11-18, after the test of Section 7.2, the owner also decided:

1. slang-rhi is supported on Windows with the D3D12 backend, built offline with no download. The vendored Slang turns on its DXIL support, and a program needs `dxcompiler.dll` on its `PATH` or beside its executable at run time, which is the user's responsibility and which the documentation states. The build uses neither NVAPI nor the Agility SDK (Section 7.3).
2. slang-rhi stays unsupported on macOS. The project asks Slang upstream to update its submodule `external/metal-cpp`, through the entry REQ-1 of `docs/upstream-reports.md`, and the build adds no download (Section 7.4).

These decisions answer the rest of Q-35 of the architecture design.

The earlier decisions of Section 15.12 of the architecture design hold: `slang-bindgen` is a build dependency of the crate, the Vulkan, D3D12, and Metal backends are built by default on their platforms, and CUDA with OptiX and the CPU are opt-in features of M15. On macOS, the Metal backend waits for the update of metal-cpp of decision 2.

The owner's decisions of 2026-12-08 for M15, which Section 15.18 of the architecture design records, settle those features: `cuda`, `optix`, which implies `cuda`, and `cpu`, all off by default, with Vulkan and D3D12 staying the backends of the platforms, and `external/optix-dev` among the required submodules of every clone. Section 5.7 specifies the features.

### 4.2. The Manifest

RSYS-1. The manifest of `slang-rhi-sys` MUST declare `links = "slang-rhi"` and MUST have exactly the Cargo features of RSYS-20. It MUST depend on `slang-src` with its exact version and on `slang-compiler-sys` with the feature `vendored`, both in the table `[target.'cfg(any(all(target_os = "linux", target_env = "gnu"), all(target_os = "windows", target_env = "msvc", target_arch = "x86_64")))'.dependencies]`. It MUST have the build dependencies `slang-bindgen` with its exact version and `find-msvc-tools`, for every target. Both are also its development dependencies, which the tests of `build_script::ffi` use through `system.rs`.

The table of the target keeps the dependencies out of every build that RSYS-13 refuses. A build for another target then compiles neither `slang-src` nor `slang-compiler-sys`, so it clones and builds nothing before the build script of this crate stops it.

`links` keeps two builds of slang-rhi out of one build graph (FFI-2). The exact version of `slang-src` keeps the tree of this crate and that of `slang-compiler-sys` one tree (SRC-14 of the `slang-src` design). The dependency on the vendored `slang-compiler-sys` places Slang's libraries after slang-rhi's on the link line, gives this build script the metadata of the Slang build (SCS-54 of the sys design), and starts this build only after the build of Slang, as SGL-1 of the `slang-glslang-sys` design explains for that crate.

The crate takes the version of the workspace and sets its own `license` field to `Apache-2.0 WITH LLVM-exception`, the licence of Slang and of slang-rhi (ARCH-36 of the architecture design, Section 3.1). Its package directory holds the symbolic link `LICENSE` to `LICENSE-APACHE-LLVM` (TOOL-33 of `docs/design/tooling.md`). The package holds no code of slang-rhi or of its third-party files, because the build reads them from the clone, so the licence of the crate covers the whole package.

The crate belongs to the second release (Section 13 of the architecture design), so it is in `release_packages` and sets no `publish = false` (TOOL-35 of `docs/design/tooling.md`), and it has the `documentation` field of TOOL-40 of that design. The workspace leaves it out of `default-members`, and every recipe that passes `--workspace` excludes it, as for `slang-glslang-sys` (TOOL-32), because its build clones and builds native code.

`find-msvc-tools` serves the lookup of the Microsoft compiler, which only the build for Windows uses (Section 7.3). It is declared for every target, as in `slang-glslang-sys`, because the build logic and its tests compile on every host.

The manifest declares `slang-bindgen` and `find-msvc-tools` outside the table of the target, so a build for a refused target compiles them, and the build script stops before it calls either (RSYS-13).

### 4.3. The Crate Root

RSYS-2. `src/lib.rs` MUST hold, in this order and with no other code: the crate-level documentation (Section 10), the opt-out `#![expect(unsafe_code, reason = "...")]` of Section 4.4 of the coding standard, `pub use slang_compiler_sys;` and `use slang_src as _;`, each under the condition of the target table of RSYS-1, the module `bindings` with its lint exceptions and the body `include!(concat!(env!("OUT_DIR"), "/bindings.rs"));`, and `pub use bindings::*;`. The integration-test binary MUST declare the module `symbols` that includes `symbols.rs` from `OUT_DIR`, with an `unsafe_code` expectation, because `symbols.rs` declares the C function of the ABI probe in an `unsafe extern` block (RSYS-11).

The two `use` declarations name the dependencies whose `links` metadata the build script reads (DEP-2 of the coding standard), and carry the condition of the table of RSYS-1, because on another target the dependencies do not exist. The first is public, because the bindings name items of `slang-compiler-sys` (Section 10).

The module `bindings` carries two expectations, as Section 4.4 of the coding standard defines them. The first lists the lints that fire on the bindings of slang-rhi on x86_64 Linux: `missing_docs`, `non_snake_case`, `non_upper_case_globals`, `non_camel_case_types`, `clippy::exhaustive_structs`, `clippy::missing_safety_doc`, `clippy::undocumented_unsafe_blocks`, `clippy::multiple_unsafe_ops_per_block`, `clippy::upper_case_acronyms`, `clippy::too_many_arguments`, `clippy::derivable_impls`, and `clippy::pub_underscore_fields`. The second is `ffi_unwind_calls`, with its own reason. A change of the headers or the generator that changes the set changes this list, as Section 5.10 of the sys design states for Slang.

The crate is the raw layer of FFI-1 for slang-rhi. A hand-written item would be a second record of the headers that diverges from them, which COM-9 and Hard Rule 7 of `AGENTS.md` forbid. The crate keeps no build information of its own, because the Slang of a build is the one that `BUILD_INFO` of `slang-compiler-sys` records and the slang-rhi of a build is the gitlink of that commit.

The generated declarations hold unsafe foreign items, so the crate is in the list of crates that may hold unsafe code (Section 3.3 of the architecture design).

## 5. The Wrapper Build

### 5.1. The Route

RSYS-3. The build script MUST build slang-rhi through the wrapper project `native/CMakeLists.txt` of the crate, with CMake and the Ninja generator, out of tree in `OUT_DIR/build`, reading the source tree in place from `DEP_SLANG_SRC_ROOT`. It MUST NOT copy the tree and MUST NOT write into it. The wrapper project MUST define an INTERFACE library named `slang` whose include directory is the directory that `DEP_SLANG_COMPILER_INCLUDE` names and which carries the definition `SLANG_STATIC`, and MUST then add `external/slang-rhi` of the tree with `add_subdirectory` and `EXCLUDE_FROM_ALL`.

Two routes exist. The other one turns on `SLANG_ENABLE_SLANG_RHI` in the configure step of Slang that the vendored route of `slang-compiler-sys` runs. This table compares them:

| Concern | Slang's configure step of `slang-compiler-sys` | Wrapper project of `slang-rhi-sys` |
| --- | --- | --- |
| Crate boundaries | `slang-compiler-sys` builds slang-rhi, so its entry and its configure options change for every vendored build, also one that never uses slang-rhi | Only a build that depends on `slang-rhi-sys` builds slang-rhi |
| Rebuild cost | A change of a slang-rhi option changes the entry key of Slang, so Slang builds again | A change rebuilds slang-rhi only, from its own entry |
| Options | Slang's hook forces the tests of slang-rhi on and leaves CPU, CUDA, and OptiX at their defaults (Section 3.5) | The wrapper sets every option (Section 5.2) |
| Entry of the shared folder | One entry holds both | An entry of its own, keyed by its own inputs (RSYS-7) |
| `SLANG_STATIC` on Windows | Not set for the sources of slang-rhi, so `SLANG_API` would be a DLL import (`slang.h:230-262`) | Carried by the wrapper's `slang` target |
| Headers of Slang | Slang's source include directory | The include directory of the vendored entry, which `slang-compiler-sys` exports and from which it generates its own bindings (SCS-54 of the sys design) |

The wrapper project is the sounder choice on every row, and it is the pattern of the `slang-glslang-sys` design (SGL-2). The INTERFACE library `slang` links nothing, because rustc links Slang's static libraries from `slang-compiler-sys`, and a static library needs no link of its own dependencies.

With `SLANG_RHI_BUILD_FROM_SLANG_REPO` on, slang-rhi takes the wrapper's `slang` target and, as `SLANG_RHI_SLANG_INCLUDE_DIR`, the include directory of the entry of `slang-compiler-sys`. That include directory has no `prelude` directory beside it, which the CPU backend needs, so the `slang` target also names `<tree>/prelude` (RSYS-21).

The wrapper build writes nothing into the tree, which `git status --short --ignored` shows after a build, in the source tree, in `external/slang-rhi`, and in `external/vulkan`.

A change of `native/CMakeLists.txt` makes Cargo run the build script of this crate again and not that of `slang-compiler-sys`. The build script then builds a new entry of slang-rhi beside the old one, while the shared folder keeps its one entry of Slang.

### 5.2. Configure Options

RSYS-4. The wrapper project MUST set the options of this table before it adds the subdirectory, and the configure step MUST pass `-DFETCHCONTENT_FULLY_DISCONNECTED=ON` and `-DFETCHCONTENT_SOURCE_DIR_VULKAN_HEADERS=<root>/external/vulkan`. With these, the configure step reaches no network, because every download of Section 3.5 is either turned off or redirected to the tree.

| Option | Value | Reason |
| --- | --- | --- |
| `CMAKE_POSITION_INDEPENDENT_CODE` | `ON` | PIC for a Rust executable, also for VMA and the resources |
| `BUILD_SHARED_LIBS` | `OFF` | Static libraries only |
| `SLANG_RHI_BUILD_FROM_SLANG_REPO` | `ON` | slang-rhi takes the wrapper's `slang` target and defines no imported Slang |
| `SLANG_RHI_BUILD_SHARED` | `OFF` | A static library |
| `SLANG_RHI_BUILD_TESTS`, `SLANG_RHI_BUILD_TESTS_WITH_GLFW`, `SLANG_RHI_BUILD_EXAMPLES` | `OFF` | No tests, examples, or GLFW download |
| `SLANG_RHI_INSTALL` | `OFF` | No installation |
| `SLANG_RHI_FETCH_SLANG` | `OFF` | No prebuilt Slang |
| `SLANG_RHI_FETCH_DXC` | `OFF` | No DXC download |
| `SLANG_RHI_SLANG_INCLUDE_DIR` | The value of `DEP_SLANG_COMPILER_INCLUDE` | The headers of the Slang that the build links |
| `SLANG_RHI_ENABLE_D3D12` | `ON` on Windows, where CMake defines `WIN32` | The backend of Windows (Section 7.3) |
| `SLANG_RHI_ENABLE_VULKAN` | `ON` on every other platform | The backend of Linux |
| `SLANG_RHI_ENABLE_D3D11`, `_AGILITY_SDK`, `_NVAPI`, `_METAL`, `_WGPU`, `_AFTERMATH` | `OFF` | Not built. WebGPU needs a download |
| `SLANG_RHI_ENABLE_CPU`, `_CUDA`, `_OPTIX` | The value of the feature of RSYS-20 that the build script passes | The opt-in backends of M15 (RSYS-21) |

The wrapper project first sets every backend option to `OFF`, then turns on the backend of its platform, and then sets the three opt-in backends from the options that the build script passes (RSYS-21). The build script passes no other backend option.

The configure step is `cmake -S <native> -B <OUT_DIR>/build -G Ninja`, followed by `-DCMAKE_BUILD_TYPE=Release`, the two FetchContent options, `-DSLANG_TREE_DIR=<root>`, `-DSLANG_INCLUDE_DIR=<include>`, and `-DCMAKE_ARCHIVE_OUTPUT_DIRECTORY=<OUT_DIR>/lib`. On Windows, it also passes `-DFETCHCONTENT_SOURCE_DIR_WINPIX=<OUT_DIR>/winpix` (RSYS-18) and `-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded` when `CARGO_CFG_TARGET_FEATURE` holds `crt-static`, or `-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL` otherwise, as the vendored route of `slang-compiler-sys` does (Section 9.3 of the sys design), and it writes every path in a `-D` value with forward slashes. It joins the paths into the tree by component. The Vulkan headers are redirected on Windows as well, where the build does not use them, so that both platforms keep one list of options. The build step is `cmake --build <OUT_DIR>/build --target slang-rhi slang-rhi-sys-abi-probe slang-rhi-sys-wrappers`, followed by `--parallel` and the value of `NUM_JOBS` when it is a whole number. The build script runs every CMake command with standard input closed, removes `build/CMakeCache.txt` before every configure step, as SGL-2 does, and appends their output to `OUT_DIR/build.log`.

The options of the table are set as normal variables before `add_subdirectory`, which `option` and `cmake_dependent_option` in a subdirectory respect, as the wrapper of `slang-glslang-sys` does for SPIRV-Tools.

The configure and build steps need no network. With the clone and the build of Slang already in the shared folder, they succeed under `unshare -rn`, which gives a network namespace without any network interface, with `CARGO_NET_OFFLINE=true`, and every compile command includes `external/vulkan/include` of the tree.

On Linux, the configured header defines `SLANG_RHI_SHARED` as 0 and `SLANG_RHI_ENABLE_VULKAN` as the only enabled backend. The only line of the log about a download is the status message `-- Fetching Vulkan headers ...`, which slang-rhi prints before it calls `FetchPackage`.

### 5.3. Warnings as Errors

RSYS-5. The wrapper project MUST clear the property `INTERFACE_COMPILE_OPTIONS` of the target `slang-rhi-warnings-as-errors` after it adds the subdirectory, so that a warning of the compiler does not fail the build.

slang-rhi turns every warning of its own sources into an error with no option to turn it off (Section 3.5). The CI of slang-rhi runs on runner images such as `ubuntu-26.04` and `windows-2025` and sets up its compilers with no pinned version (`.github/workflows/ci.yml:45-67`, `:84-88`), so the tree records no compiler version that upstream tests.

A user's compiler can differ from all of them, and a warning that upstream never saw would stop a user's build in code that the user cannot change. The wrapper of `slang-glslang-sys` sets `SPIRV_WERROR` to `OFF` for the same reason, and the warnings stay in `OUT_DIR/build.log`.

In the build tree of a build on Linux, `build.ninja` holds no `-Werror`, and every compile command of `slang-rhi` carries `-Wall -Wextra -Wpedantic` without it, so clearing the property removes the flag from every compile command.

### 5.4. Libraries and Link Order

RSYS-6. After the build, the build script MUST check that each library of this table for its platform and the library `slang-rhi-sys-abi-probe` exist in `OUT_DIR/lib`, as `lib<name>.a` on Linux and as `<name>.lib` on Windows, and MUST emit a search path for the directory `lib` of its entry (RSYS-7) and the link instructions of the libraries of its platform, in this order. On Linux, they MUST be followed by `stdc++` and then by the system libraries `dl` and `pthread`, each as a `dylib` link instruction. On Windows, the build script MUST emit no `dylib` link instruction:

| Library on Linux | Library on Windows | Content |
| --- | --- | --- |
| `slang-rhi-sys-wrappers` | `slang-rhi-sys-wrappers` | The C++ wrapper functions of RSYS-19, RSYS-35, RSYS-45, and RSYS-50, from M14 |
| `slang-rhi` | `slang-rhi` | slang-rhi with the Vulkan backend on Linux and the D3D12 backend on Windows, and the CUDA, OptiX, and CPU backends of the features of RSYS-20 when they are on |
| `slang-rhi-vma` | `slang-rhi-d3d12ma` | VMA on Linux, and the D3D12 Memory Allocator on Windows |
| `slang-rhi-resources` | `slang-rhi-resources` | The resources that CMakeRC embeds |

On Windows, slang-rhi loads `d3d12.dll` and DXGI at run time, so the crate links no import library of D3D12, and the libraries of `slang-compiler-sys` already link the ten system libraries of SCS-69 of the sys design, which the test of Section 7.2 found sufficient.

Each library precedes the libraries that it uses, which the static linker of Linux needs, and the dependency on `slang-compiler-sys` places Slang's libraries after these (RSYS-1). slang-rhi uses `dlopen` and starts the worker threads of its task pool with `std::thread` (`src/core/task-pool.cpp:135`, `:172`), which need `dl` and `pthread` on Linux, and it links no graphics library, because it loads `libvulkan.so.1` at run time (Section 3.4). The vendored route of `slang-compiler-sys` also links `dl` and `pthread` (SCS-69 of the sys design), and a repeated system library changes nothing.

The build places the archives under `OUT_DIR/lib` with these names, and the link order resolves every symbol, which the tests of Section 9 show: their binary links the crate and the probe, and a test runs a compute dispatch through the generated bindings.

The library `slang-rhi-sys-abi-probe`, which the wrapper project builds from the ABI probe (RSYS-9), is not linked into the crate. After the link instructions of the table, the build script emits `cargo::rustc-link-arg-tests=<entry>/lib/<archive>`, where `<archive>` is the archive name of the probe on the platform, so that only the integration-test binary links it. This instruction reaches the integration-test binary and no other target: the library and its documentation build without the probe, and the test binary resolves `slang_rhi_sys_abi_probe_slots`.

### 5.5. The Entry of the Shared Folder

RSYS-7. The build script MUST keep the libraries of RSYS-6, RSYS-9, and RSYS-19, under `lib`, and the configured header `slang-rhi-config.h`, under `include`, in an entry of the directory `slang-rhi-sys` of the shared folder that `DEP_SLANG_SRC_SHARED_DIR` names, with the entry protocol of SRC-16 and the entry key of SRC-17 of the `slang-src` design, and MUST use a complete entry whose inputs equal those of the current build instead of building.

The inputs of the key follow SRC-17, with these values, and end with the three lines `config`, `probe`, and `wrappers` of their own:

- `files` is the FNV-1a hash of the name and content of `native/CMakeLists.txt`, as SGL-6 hashes its native files.
- `clone` is the name of the clone entry, which SRC-17 requires because a build with `optix` reads `external/optix-dev`. Every build writes the line, whatever its features. A `DEP_SLANG_SRC_ROOT` without a named directory above it stops the build (RSYS-15).
- `configure` holds the lines `-DCMAKE_BUILD_TYPE=Release`, `-DFETCHCONTENT_FULLY_DISCONNECTED=ON`, and `-DFETCHCONTENT_SOURCE_DIR_VULKAN_HEADERS=external/vulkan`, with the path of the Vulkan headers relative to the root of the tree, so that the path of the tree stays out of the key, and the three options of the features of RSYS-21 as the build passes them. On Windows, it also holds `-DFETCHCONTENT_SOURCE_DIR_WINPIX=<empty directory>` as that fixed text, because the directory lies under `OUT_DIR`, and the option `CMAKE_MSVC_RUNTIME_LIBRARY` of the build.
- `compiler` is found as SCS-56 of the sys design states, which with the Microsoft toolchain is the path of `cl.exe` that the lookup of Section 7.3 finds.
- `config` is the FNV-1a hash of the configured header `slang-rhi-config.h` that the configure step of this build wrote.
- `probe` is the FNV-1a hash of the text of the ABI probe that the generator of this build returned.
- `wrappers` is the FNV-1a hash of the translation unit of the wrapper functions that the generator of this build returned (RSYS-19).

The archive of the probe depends on the text that the generator writes, and a generator changed without a new version, such as during development or through `[patch]`, would otherwise reuse an archive of another probe. The probe would then assert other layouts than the bindings of the build, and the comparison of slots would fail or pass by accident.

The hash of the configured header keeps the entry tied to the configuration that its libraries were built with. The variables through which the compiler reads include and library directories are not inputs of the key, which Section 9.4 of the `slang-src` design states as a limit of every entry of libraries (SRCQ-4 of that design).

On Windows, the key holds the path of `cl.exe` and the toolset version of `VCToolsVersion`, but not the version of the Windows SDK whose D3D12 headers the build reads. An upgrade of the Windows SDK alone therefore reuses libraries built against the older headers. The entries of Slang (SCS-56 of the sys design) and of slang-glslang (SGL-6 of the `slang-glslang-sys` design) have the same limit, and whether the key should hold the version is RSQ-5.

An entry is complete only when its file `inputs` equals the inputs of the current build byte for byte, and each of its five archives and the configured header exist as files. The build script replaces an entry that fails either check. It never rewrites a complete entry, and a changed input gives a new key, so a new entry is built beside the old one, which keeps the archives of a finished build stable for the later link of its dependents. Removing old entries is left to the user.

The build script takes these steps, in this order. A step that fails returns the error of RSYS-15 for it, and no later step runs.

1. Emit the rerun instructions of RSYS-8 and check the target (RSYS-13).
2. Read the metadata of `slang-src` and `slang-compiler-sys`, `OUT_DIR`, and `CARGO_MANIFEST_DIR`.
3. Run `ninja --version`, find the compiler, which is the lookup of `cl.exe` with the Microsoft toolchain and the compiler probe otherwise, and run `cmake --version`.
4. On Windows, remove `OUT_DIR/winpix` and create it empty (RSYS-18). Run the configure step into `OUT_DIR/build`, after it truncates the log and removes `CMakeCache.txt` (RSYS-4).
5. Generate the bindings, the ABI probe, and the wrapper functions from the headers of the tree and the configured header of step 4 (RSYS-9, RSYS-19).
6. Read the configured header and compute the inputs and the key.
7. Lock the entry, emit the rerun instruction for its stamp file, and inspect it. When it is not complete, write the probe and the wrapper functions, run the build step, check the libraries and the header (RSYS-6), and store the entry.
8. Write `bindings.rs` and `symbols.rs` into `OUT_DIR`, and emit the link instructions of RSYS-6.

Steps 4 and 5 run in every build, also when a complete entry exists, because the key needs the probe, the wrapper functions, and the configured header. They write only under `OUT_DIR`, and nothing under the shared folder is touched before the lock of step 7, which follows the lock protocol of SRC-16.

### 5.6. Rerun Instructions

RSYS-8. The build script MUST emit `cargo::rerun-if-env-changed` for `CC`, `CXX`, `CFLAGS`, `CXXFLAGS`, `LDFLAGS`, `CMAKE_TOOLCHAIN_FILE`, `MACOSX_DEPLOYMENT_TARGET`, `VCINSTALLDIR`, `VCToolsVersion`, and `LIBCLANG_PATH`. It MUST emit `cargo::rerun-if-changed` for the stamp file of the entry that it uses (SYS-1). The build logic compiles in `native/CMakeLists.txt` with `include_str!`, so a change of it recompiles and reruns the build script, as SGL-7 explains.

`LIBCLANG_PATH` steers only the generator, which runs in every build (RSYS-9).

### 5.7. The Features `cuda`, `optix`, and `cpu`

This section specifies the opt-in backends of M15 within the owner's decisions of Section 4.1. Section 3.6 states the facts that it relies on.

RSYS-20. The manifest MUST declare the features `cuda = []`, `optix = ["cuda"]`, and `cpu = []`, and no default feature. A feature MUST add no dependency. The build script MUST read them from `CARGO_FEATURE_CUDA`, `CARGO_FEATURE_OPTIX`, and `CARGO_FEATURE_CPU`.

OptiX runs on a CUDA device only, so `optix` implies `cuda`, and a program that wants ray tracing on a CUDA device enables `optix`. A feature without dependencies leaves the build graph of the crate the same on every combination, and the safe crates forward the features to this crate (Section 11.6 of `docs/design/slang-rhi.md`).

RSYS-21. The configure step MUST pass `-DSLANG_RHI_SYS_CUDA=<value>`, `-DSLANG_RHI_SYS_OPTIX=<value>`, and `-DSLANG_RHI_SYS_CPU=<value>`, each `ON` when its feature is on and `OFF` otherwise. After it turns on the backend of its platform, the wrapper project MUST set `SLANG_RHI_ENABLE_CUDA`, `SLANG_RHI_ENABLE_OPTIX`, and `SLANG_RHI_ENABLE_CPU` to these values. When OptiX is on, it MUST set `SLANG_RHI_OPTIX_VERSIONS` to `9_0` and `FETCHCONTENT_SOURCE_DIR_OPTIX_9_0` to `${SLANG_TREE_DIR}/external/optix-dev`. In every build, it MUST add `${SLANG_TREE_DIR}/prelude` to the include directories of its INTERFACE target `slang`.

With these settings, the configure step with every feature reaches no network, as RSYS-4 requires. OptiX 9.0 is the one version that the tree holds (SRC-27 of the `slang-src` design), and the other versions of the default list would be downloads (Section 3.6).

The `prelude` directory is the prelude of the same Slang commit, read in place. Only the CPU sources are known to need it, and it is added in every build so that no combination of features depends on which sources of slang-rhi include it, which only a build of each combination would show.

The build script passes all three options in every build, also when they are `OFF`, so that the configure step never depends on a default of the wrapper project. The options enter the line `configure` of the entry key (RSYS-7), so each combination of features keeps its own entry in the shared folder, and the configured header, whose hash the key holds as well, differs between them (Section 3.6).

The features change neither the libraries of RSYS-6 nor their order, because the three backends add no library target and no link library (Section 3.6). They change neither the bindings nor the ABI probe nor the wrapper functions, because the declarations of the headers do not depend on the enabled backends. RSYS-9 already generates the bindings from the configured header of the build, so a later slang-rhi that conditions a declaration on a backend changes the bindings of that build only.

A build with any of the features needs no CUDA toolkit, no installed OptiX SDK, and no program beyond those that a build without them needs, on both platforms of RSYS-13. slang-rhi loads the CUDA driver and NVRTC at run time. A CI run confirmed this on Windows (Section 7.3).

At run time, a program that opens a device of these backends needs more than the build. A CUDA device needs the NVIDIA driver and the CUDA toolkit with NVRTC and its headers, ray tracing on it needs the directory of the OptiX headers, which the program passes to the device, and a CPU device needs `g++` on `PATH` on Linux, or a Visual Studio that Slang finds on Windows. Section 11.6 of `docs/design/slang-rhi.md` states these needs and how the safe crate reports each one.

RSYS-22. The crate-level documentation MUST name the three features in its `# Features` section, with their defaults and that `optix` implies `cuda`. It MUST state that a build with `optix` links object code compiled from the OptiX headers of `external/optix-dev` into the program, among them `optix.h`, which carries `LicenseRef-NvidiaProprietary`, and `optix_stubs.h` and `optix_function_table_definition.h` under `BSD-3-Clause`, and that the program then takes on the terms of the NVIDIA SDK licence, which Section 3.6 summarizes: the hardware it may run on, distribution in binary form only, the agreement that binds each recipient, and the notification of NVIDIA before use in a commercial application. It MUST say that the user reads `external/optix-dev/LICENSE.txt` in the clone for the full terms, and that a build with `cuda` without `optix`, or with `cpu`, compiles no NVIDIA header and no other new third-party code. It MUST state the run-time needs of the previous paragraph, and that the package holds none of the OptiX headers.

This statement stands beside that of RSYS-16 on the code under the MIT licence. The two differ in kind: the MIT code is in every program built with the crate, while the OptiX code is in a program only when it enables `optix`, and its licence limits use and distribution, so a user decides whether to enable the feature with the terms in view. The documentation states the terms as facts and gives no legal advice.

Every clone of `slang-src` holds the OptiX headers whatever the features (Section 3.4 of the `slang-src` design), so a user's machine holds them after a vendored build. Only a build with `optix` compiles them.

## 6. The Bindings

### 6.1. Generation

RSYS-9. On every run, after the configure step, the build script MUST call `slang_bindgen::generate_slang_rhi(headers: &SlangRhiHeaders<'_>, target: &str)` for `TARGET`, and MUST write `bindings.rs` and `symbols.rs` into `OUT_DIR`. When it builds, it MUST write the ABI probe into `OUT_DIR/build/abi-probe.cpp` before the build step, from which the wrapper project builds the static library `slang-rhi-sys-abi-probe`. A failure of the generator MUST stop the build with an error, before any lock and any link instruction.

The fields of `SlangRhiHeaders` name the three header directories:

- `rhi` is `<root>/external/slang-rhi/include`.
- `config` is `OUT_DIR/build/slang-rhi/include`, which holds the configured header.
- `slang` is the directory that `DEP_SLANG_COMPILER_INCLUDE` names.

The generator returns a `GeneratedSlangRhi`, whose fields `bindings`, `symbols`, `abi_probe`, and `wrappers` are always present, so the build script has no case for a missing one.

The bindings then come from the headers and the configuration that the libraries of the same build were compiled with, as SCS-64 of the sys design requires for Slang. The configured header changes no declaration (Section 3.2), and reading it from the build keeps that true for a later slang-rhi that conditions a declaration on a backend.

The generated items that name Slang types are paths into `slang_compiler_sys` (SCS-71 of the sys design), so a pointer passes between the two crates without a cast.

### 6.2. Decisions of the Rule Set

RSYS-10. The rule set `SLANG_RHI` MUST decide each kind of declaration of the slang-rhi headers as this table states. A declaration that the table does not cover matches no rule, and the generator fails on it (SCS-2 of the sys design).

| Declarations | Decision | Reason | Consequence for the safe crate |
| --- | --- | --- | --- |
| Every declaration of the Slang headers | External (SCS-71) | One Rust type for each native type | None |
| The interfaces with a UUID | Included, with every slot, and implementing `::slang_compiler_sys::Interface` (SCS-72) | The API of slang-rhi | None |
| `IAdapter`, `IDebugCallback`, and `IRHI` | Included as interfaces without a UUID (SCS-72) | They have no destructor and no base, so their vtable is the list of their methods | No checked cast. Rust implements `IDebugCallback` |
| The overloads of Section 3.2 | Included with a distinct Rust name for each (SCS-73). The first declared overload keeps the C++ name, and a later one gets the suffix that the rule names: `hasFeature_name`, `hasCapability_name`, `readTexture_blob`, `readBuffer_blob`, `reset_range`, and `bindPipeline_root` | Itanium places them in declaration order, and the Microsoft ABI places each of the 8 adjacent pairs in reverse order, which the generator follows for each ABI and the ABI probe checks (SCS-73) | None. The field order of a pair in the vtable struct differs between Linux and Windows, and the Rust names stay the same |
| The non-virtual methods of interfaces and records, the inline free functions `getRHI`, `destroyRHI`, `getTextureDimension`, and `getFormatInfo`, the operators and helpers of `SLANG_RHI_ENUM_CLASS_OPERATORS`, which are `operator*`, `is_set`, and `flip_bit`, the using declarations of `ComPtr` and `Guid`, and the `static_assert`s of the headers | Excluded (SCS-3, SCS-74) | Inline C++ or declarations of no type, not part of the ABI | The safe crate writes the logic of an inline helper that it needs |
| `Binding`, `NativeHandle`, `WindowHandle`, `AdapterLUID`, `ShaderOffset`, `BufferOffsetPair`, and the other records with members that are not data | Included with those members ignored, and the `Slang::ComPtr<T>` fields of `Binding` as `*mut T` (SCS-74) | Their data layout is plain, and the layout assertions and the ABI probe check it. `BufferOffsetPair` holds a plain pointer (Section 3.2), and the inputs of acceleration structures, `RenderState`, and `ClusterOperationDesc` hold it | The caller keeps its own reference to each object that a field of `Binding` names during the call (Section 6.4) |
| `AdapterList` and `DeviceScope` | Excluded | `AdapterList` holds a `Slang::ComPtr<ISlangBlob>` by value, and `DeviceScope` is an inline helper with a constructor and a destructor that call the device | None in M9 |
| The virtual methods that take or return an aggregate by value, which are 25 methods of `IRHI`, `IDevice`, `IHeap`, `ICommandEncoder`, `IComputePassEncoder`, `IRenderPassEncoder`, `IAccelerationStructure`, and `IBuffer` | Placeholder slots (SCS-75), also where the method takes an array, as `clearTextureFloat`, `clearTextureUint`, and `clearTextureSint` of `ICommandEncoder` do. Nine of them also get a C++ wrapper function and a thunk that calls it (Section 6.5): `ICommandEncoder::buildAccelerationStructure` and `IAccelerationStructure::getHandle` from M14, `ICommandEncoder::uploadTextureData` from M20, `ICommandEncoder::setTextureState` and `IBuffer::getDescriptorHandle` from M21, the three methods of RSYS-45 from M22, and `ICommandEncoder::buildMicromap` from M23 | The ABI of such a call differs between targets | The safe crate calls the wrapped methods through their thunks and cannot call the others. None of the others is on the compute path, on the render path of M10, on the ray tracing path of M14, or on the paths of the bindless resources of M21 and the micromaps of M23 (Section 3.2, Sections 11.2, 11.5, 11.11, and 11.13 of `docs/design/slang-rhi.md`) |
| `FormatInfo`, `AccelerationStructureInstanceDescGeneric`, the instance descriptions of `slang-rhi-device.h:51-84` and `:115-118`, and `TriangleClusterArgs` | Excluded, and `FormatInfo` opaque, because a pointer names it (SCS-4) | Bit-fields, which a Rust struct cannot express | The safe crate cannot read the information of a format |
| The motion instances of Vulkan that hold one of those descriptions by value | Excluded | They hold a record with bit-fields | None in M9 |
| `ClearValue`, `TextureDesc`, `TextureViewDesc`, `SamplerDesc`, and `RenderPassColorAttachment` | Included without `Default`, by a rule of SCS-79 for each, with the C++ default of each field in its documentation | libclang does not evaluate a list in braces or the struct constant `kEntireTexture` to one value | A caller states every field. None of them is on the compute path, and the render path of `slang-rhi` in M10 writes every field of `TextureDesc`, `SamplerDesc`, and `RenderPassColorAttachment`, and from M20 also those of `TextureViewDesc` (Sections 11.2 and 11.10 of `docs/design/slang-rhi.md`) |
| Every other struct with default member initializers | Included with a `Default` that reproduces the C++ default, and zero for a field without an initializer, which is the value of the C++ value initialization `T{}` | The defaults of SCS-9 and SCS-76 | A caller writes `..T::default()`, such as for `SubmitDesc` and `HeapAllocDesc`, whose CUDA streams default to `kInvalidCUDAStream` (SCS-80) |
| `kEntireBuffer`, `kEntireTexture`, and `kAllSubresources` | Excluded | Constants of struct types that are not `constexpr`, which libclang does not evaluate, so nothing gives their exact value | The safe crate states its own ranges, such as `{0, u64::MAX}` for `kEntireBuffer` |
| `kInvalidCUDAStream` | Included as a constant of type `*mut c_void` with the address of the header (SCS-80) | A cast of an unsigned integer of the size of a pointer, whose address is exact | None |
| `kTimeoutInfinite` and the other integer constants | Included | Plain constants | None |
| The parameters `func` and `payloadDeleter` of `ITaskPool::submitTask` | Included with the type `Option<unsafe extern "C-unwind" fn(..)>`, by a rule of SCS-81 for each | Functions of slang-rhi that a task pool in Rust calls (Section 3.2) | A task pool in Rust follows the rules of Section 6.4 |
| `rhiGetInstance` and `rhiDestroyInstance` | Included in an `unsafe extern "C-unwind"` block | The C functions of the library | The safe crate never calls `rhiDestroyInstance` (Section 6.4) |

The design of M10 answers two questions about this table, and the generator does not change in M10:

- The generator does not support aggregates passed by value, which answers RSQ-2. The render path of `slang-rhi` in M10 calls only methods that take their descriptors by pointer or reference, which are `createTexture` with its initial data, `createSampler`, `createInputLayout`, `createRenderPipeline`, `beginRenderPass`, `bindPipeline` of the render pass, `setRenderState`, `draw`, `drawIndexed`, `getSubresourceLayout`, and `readTexture`, so no placeholder slot is on it. `drawIndirect`, which the question named, is not on it either. For the acceleration structures of M14, the design chose C++ wrapper functions over an extension of the ABI probe, because a compiler then decides the calling convention on both ABIs (Section 6.5). M20 wraps `uploadTextureData` in the same way (RSYS-35), M22 the indirect commands (RSYS-45), and M23 `buildMicromap` (RSYS-50). The bindless resources of M21 use the same mechanism. Every other placeholder slot, such as those of the copy commands, waits for a user that needs it.
- The generator does not evaluate default member initializers that are lists in braces or constants of struct types, which answers RSQ-3. `slang-rhi` writes every field of the four of the five structs that it uses, and a unit test of that crate compares the values with the C++ defaults in the documentation of each generated field. It does not use `ClearValue`, because it creates no texture with an optimal clear value.

The rules name every overload, every member that is not data or a virtual method, every placeholder slot, every struct without `Default`, every called callback, and every excluded record, so a new slang-rhi that adds one fails the generator and becomes a reviewed decision, as SCS-2 intends. On x86_64 Linux, the bindings hold 33 interfaces, of which 30 have a UUID, 25 placeholder slots, 81 enumerations, and 22 constants, and 5 structs have no `Default`.

### 6.3. The ABI Probe

RSYS-11. The wrapper project MUST compile the ABI probe of SCS-78 of the sys design with the compiler and the flags of slang-rhi, into the static library `slang-rhi-sys-abi-probe`. A `static_assert` that fails MUST fail the build step, and the integration-test binary MUST call `slang_rhi_sys_abi_probe_slots`, check that it reports one slot for each entry of `VTABLE_SLOTS` of `symbols.rs`, and compare every offset that it reports with the `offset_of!` of that entry.

The compiler that builds slang-rhi is the only authority on its ABI. The probe checks the layout of each struct and the size and signedness of each enumeration at compile time, so a disagreement stops every build, and checks each vtable slot in a test, because the probe reads it from a value at run time. The order of the overloads, which the generator takes from declaration order on the Itanium C++ ABI and reverses for each adjacent run on the Microsoft ABI, is checked by the same comparison. The `gpu` tests call both overloads of `readBuffer` and the overload of `bindPipeline` for a compute pipeline, which adds a check that depends on no representation of member pointers for the overloads on the compute path (Section 9).

### 6.4. Safety Contract and Unwinding

RSYS-12. The crate-level section `# Safety` MUST state one contract that every generated function and thunk shares, with these conditions:

- Every pointer argument is valid for the access that the C++ signature implies, and every interface pointer points to a live object of that interface.
- A pointer that a method returns without a reference, which are the adapter of `IRHI::getAdapter`, the pass encoder of `beginComputePass` and the other pass beginnings, and the root object of `bindPipeline`, is used only while its owner of Section 3.3 keeps it valid, and is never released.
- An object that a field of type `*mut T` of `Binding` names stays alive through a reference that the caller owns until the call returns, because the callee adds its own references and Rust runs no C++ destructor.
- `rhiDestroyInstance` is never called while a device lives, because it then aborts the process (Section 3.3).
- No object is used from two threads at once unless slang-rhi documents that the object tolerates it, which it documents only for `IDebugCallback` and `ITaskPool` (Section 3.3).
- A program that implements `IDebugCallback` in Rust defines `handleMessage` `extern "system"` and stores it in its `"system-unwind"` field through a conversion of the function pointer. The implementation tolerates calls from several threads at once, reads the message only during the call, and stays alive at the same address while a device that names it lives.
- A program that implements `ITaskPool` in Rust and installs it with `IRHI::setTaskPool` defines each function of its vtable `extern "system"` and stores it through a conversion of the function pointer, as for `IDebugCallback`. It calls the `func` and `payloadDeleter` that `submitTask` receives through their `"C-unwind"` type, and it tolerates calls from several threads at once.

The generated vtable entries use `"system-unwind"` and the C functions `"C-unwind"`, as SCS-10 and SCS-11 of the sys design require for Slang. slang-rhi itself holds no `throw`, but it calls Slang and the standard library, through which a C++ exception can escape (Section 3.3), and an exception that enters Rust through a non-unwinding ABI is undefined behaviour (FFI-7). A Rust implementation of `IDebugCallback` or `ITaskPool` stays non-unwinding, so that a panic aborts at the boundary instead of unwinding into slang-rhi.

The two function pointers of `ITaskPool::submitTask` are the reverse direction of FFI-7: they run code of slang-rhi when a task pool in Rust calls them, so their type is `"C-unwind"` (SCS-81 of the sys design). An exception from them unwinds into the frames of the task pool, and one that reaches a function of its vtable aborts the process at that non-unwinding boundary. Every other function pointer of the headers, such as those of `ExecuteCallbackDesc`, is one that a program supplies and slang-rhi calls, so its type stays `"C"`.

The generated code carries no `Send` or `Sync` implementation, and its raw pointer fields make every interface struct neither (FFI-9).

### 6.5. The Wrapper Functions of M14 and M20 to M23

Nine methods that the safe crate needs are placeholder slots. The acceleration structures of M14 need `ICommandEncoder::buildAccelerationStructure` and `IAccelerationStructure::getHandle`, the textures of M20 need `ICommandEncoder::uploadTextureData` (RSYS-35), the bindless resources of M21 need `ICommandEncoder::setTextureState` and `IBuffer::getDescriptorHandle`, the indirect commands of M22 need the three methods of RSYS-45, and the opacity micromaps of M23 need `ICommandEncoder::buildMicromap` (RSYS-50). Section 7.9 of the sys design weighs five options and chooses C++ wrapper functions that the compiler of slang-rhi compiles. This section specifies how the crate builds and links them.

RSYS-19. On every run that builds, the build script MUST write the translation unit of `GeneratedSlangRhi::wrappers` (SCS-83 of the sys design) into `OUT_DIR/build/wrappers.cpp` before the build step, next to the ABI probe of RSYS-9, and the wrapper project MUST compile it with the compiler and the flags of slang-rhi, against the slang-rhi headers and the configured header, into the static library `slang-rhi-sys-wrappers`. The build script MUST check that the library exists, keep it in the entry of RSYS-7, and link it into every target before the libraries of slang-rhi, as the table of RSYS-6 orders, because the wrappers call slang-rhi. The inputs of the entry key of RSYS-7 MUST gain a line `wrappers` with the FNV-1a hash of the translation unit, as the line `probe` holds that of the probe.

The library is linked into the crate and not only into the tests, unlike the probe, because the safe crate calls the wrappers in a program. It holds one function of a few instructions for each wrapped method and no data, so it adds no third-party code to the statement of RSYS-16.

The wrappers are `noexcept`, so a C++ exception that escapes slang-rhi inside one aborts the process through `std::terminate` (Section 7.9 of the sys design).

The crate-level section `# Safety` of RSYS-12 MUST state these points about the thunks of the wrapped methods:

- Each calls a C++ wrapper function.
- Each takes by pointer every struct that the method takes by value.
- The thunk of `IAccelerationStructure::getHandle` returns the handle through a pointer.
- Every condition of the contract applies to them as to every other thunk.

The tests gain these cases, which Section 9 lists:

- The native-symbol test references every wrapper through `symbols.rs`, so a missing or misnamed wrapper fails the link of the test binary.
- A `gpu` test builds a bottom-level acceleration structure of one triangle and a top-level structure of one instance through the raw bindings, with the handle of the first from `getHandle`, and traces one ray query against it in a compute kernel. It runs on a device that offers `AccelerationStructure` and `RayQuery`, and skips otherwise under ARCH-38 of the architecture design. It is the call test of the two wrappers of M14.
- A `gpu` test reads a range of a buffer and two mip levels of a texture in a compute kernel through descriptor handles, with the handle of the range from `IBuffer::getDescriptorHandle` and the state of each mip level from `setTextureState`. It runs on a device that offers `Bindless`, and skips otherwise under ARCH-62 of the architecture design. It is the call test of the two wrappers of M21.

No layout of the bindings changes, because every wrapped vtable field stays a placeholder and the ABI probe does not change (SCS-83 of the sys design).

RSYS-35. For M20, the rule set MUST also name `ICommandEncoder::uploadTextureData` in its rules `wrapped`, and RSYS-19 applies to its wrapper unchanged, because the safe crate needs the call for an upload into an existing texture (RHI-61 of `docs/design/slang-rhi.md`). The wrapper takes the `SubresourceRange`, the `Offset3D`, and the `Extent3D` of the method by pointer to `const`, and the pointer to the `SubresourceData` and their count as the method declares them.

The fifth `gpu` test of Section 9 is the call test of the wrapper.

No other copy or clear method of a texture gets a wrapper, because no call of the safe crate needs one.

RSYS-45. From M22, the rule set MUST also name `IComputePassEncoder::dispatchComputeIndirect`, `IRenderPassEncoder::drawIndirect`, and `IRenderPassEncoder::drawIndexedIndirect` in its rules `wrapped`, and RSYS-19 applies to their wrappers unchanged, because the safe crate calls them for its indirect commands (RHI-95 of `docs/design/slang-rhi.md`). Each takes every `BufferOffsetPair` by value, so its wrapper function and its thunk take each of them by pointer (SCS-83 of the sys design).

The two draws take a second `BufferOffsetPair` for the count buffer. The safe crate passes one whose buffer is null, because it offers no count buffer. The `gpu` tests of the safe crate are the call tests of these three wrappers (Section 11.12.7 of `docs/design/slang-rhi.md`).

RSYS-50. For the opacity micromaps of M23, the rule set MUST also wrap `rhi::ICommandEncoder::buildMicromap`, a placeholder slot because it takes its scratch as a `BufferOffsetPair` by value. The wrapper is `slang_rhi_sys_ICommandEncoder_buildMicromap`, which takes the scratch as `const BufferOffsetPair*`, and RSYS-19 builds and links it with the others.

The native-symbol test references the wrapper. The `gpu` tests of micromaps of `slang-rhi` call it on a device (Section 11.13.6 of `docs/design/slang-rhi.md`), so this crate gets no call test of its own.

## 7. Platforms

### 7.1. Linux

RSYS-13. The build script MUST check the target first, after it reads `TARGET` and `HOST` and before it reads any metadata of its dependencies or starts any program. It MUST build on a target whose `CARGO_CFG_TARGET_OS` is `linux` and whose `CARGO_CFG_TARGET_ENV` is `gnu`, and on a target whose `CARGO_CFG_TARGET_OS` is `windows`, whose `CARGO_CFG_TARGET_ENV` is `msvc`, and whose `CARGO_CFG_TARGET_ARCH` is `x86_64`. It MUST stop the build on every other target with an error that names the target, says that `slang-rhi-sys` builds slang-rhi only for these two kinds of target, with the Vulkan backend for the first and the D3D12 backend for the second, and says to build for one of them. It MUST then stop on a cross-compilation, with the message of SGL-5 of the `slang-glslang-sys` design adapted to slang-rhi.

A build of Windows or macOS with only the Vulkan backend would contradict the owner's decision that D3D12 and Metal are the backends of those platforms (Section 4.1).

macOS stays unsupported (Section 7.4), and ARM64 Windows is refused, because no test has run there. A stop in the build script names the reason before CMake fails in a way that does not. The vendored `slang-compiler-sys` cannot cross-compile, so this crate cannot either.

The requirement accepts every x86_64 triple of Windows with the Microsoft toolchain, while only `x86_64-pc-windows-msvc` is tested.

On a target that RSYS-13 refuses, the crate has no dependencies (RSYS-1), so Cargo sets none of the variables of their metadata, and a check after the reading of the metadata would report a missing dependency instead of the platform. A cross-compilation between two accepted targets keeps the dependencies, so the build script of `slang-src` clones first, and the build script of `slang-compiler-sys` stops with its own error that it cannot cross-compile before this build script runs.

A build on Linux needs everything that a vendored build of `slang-compiler-sys` needs (SRC-20 of the `slang-src` design), and nothing else.

x86_64 Linux is the tested target. Another architecture of Linux with the GNU C library is allowed, untested, and unsupported, as ARCH-37 of the architecture design requires, and the build script of `slang-compiler-sys` already states it in its warning. On AArch64, the ABI probe relies on SA-21 of the sys design.

At run time, a program needs the Vulkan loader `libvulkan.so.1` and a Vulkan driver, such as lavapipe, to open a device. A program without them builds and links, and fails when it creates a device.

### 7.2. The Test for Windows and macOS

RSYS-14. Before any design of a build for Windows or macOS, a code step MUST run, on the hosted Windows and macOS runners of CI and on a branch whose result does not reach `main`, a configure and build step of the wrapper project with `FETCHCONTENT_FULLY_DISCONNECTED=ON`, with every download of Section 3.5 turned off or redirected, and with only the default backend of the platform. The agent MUST bring the result to the owner, and MUST NOT design or add a download.

On Windows, the step turns on D3D12 and turns off the Agility SDK, NVAPI, the fetch of DXC, and every other backend, and it uses the D3D12 headers of the Windows SDK of the runner. On macOS, it turns on Metal and redirects metal-cpp to `external/metal-cpp` of the source tree, which is a submodule for macOS 14.2 while slang-rhi pins metal-cpp for macOS 15.2 (Slang's `external/CMakeLists.txt:178-183`). The step records for each platform whether the configure step reached the network, whether it failed for the missing WinPixEventRuntime on Windows, whether the sources compiled, and the frameworks or libraries that a link needs.

The test ran the wrapper project directly with CMake, outside Cargo, against the static Slang and its headers that the vendored `slang-compiler-sys` builds, with a proxy that cut the network during the configure and build steps. A control configure with downloads allowed failed at its first download under the same proxy, which shows that the proxy cut the network.

A probe program in C++, linked by hand, created a device, compiled a compute kernel through `IDevice::getSlangSession`, dispatched it, and read the result back. This table states the result:

| Question | Windows, D3D12 | macOS, Metal |
| --- | --- | --- |
| Did the configure step reach the network? | No | No |
| Did the configure step fail for the missing WinPixEventRuntime? | No. It printed a warning that the source directory of `winpix` is not populated, because the policy CMP0170 is unset. With CMP0170 set to `NEW`, it fails | Not applicable |
| Did the sources compile? | Yes | No. Every source under `src/metal/` fails, and every other source compiles (Section 7.4) |
| What does a link need? | The three archives `slang-rhi`, `slang-rhi-d3d12ma`, and `slang-rhi-resources`, then Slang's six archives and the ten system libraries of SCS-69 of the sys design. No import library of D3D12 or DXGI | Not tested. The configure step names the frameworks `Foundation`, `QuartzCore`, and `Metal` |
| Does a device open, and does a shader run? | A device opens on WARP. A shader runs only with a Slang built with DXIL support and `dxcompiler.dll` at run time (Section 7.3) | Not reached |

The owner decided on the result (Section 4.1), and Section 7.3 states the build for Windows that follows from it.

### 7.3. Windows

The build for Windows targets x86_64 with the Microsoft toolchain and the D3D12 backend, and it builds offline from the tree of `slang-src`, as the Linux build does. Its parts are these:

- The wrapper project turns on `SLANG_RHI_ENABLE_D3D12` and leaves `SLANG_RHI_ENABLE_VULKAN`, `SLANG_RHI_ENABLE_AGILITY_SDK`, `SLANG_RHI_ENABLE_NVAPI`, `SLANG_RHI_FETCH_DXC`, and every other backend off, with the other options of RSYS-4. The D3D12 headers come from the Windows SDK of the Microsoft toolchain.
- The configure step redirects WinPixEventRuntime to an empty directory (RSYS-18) and passes the runtime library of the build (Section 5.2).
- The build produces the archives `slang-rhi`, `slang-rhi-d3d12ma`, and `slang-rhi-resources`, and no VMA, which the crate links in that order before the libraries of `slang-compiler-sys` (RSYS-6).
- The vendored Slang builds with DXIL support for this target (SCS-82 of the sys design).
- The build script finds `cl.exe` with `find-msvc-tools`, as the vendored route of `slang-compiler-sys` does (SCS-68 of the sys design), gives the environment of the lookup to every `cmake` run, and stops with an error that names `VCINSTALLDIR` and `VCToolsVersion` when it finds none, as `slang-glslang-sys` does. The test of Section 7.2 found Visual Studio with `vswhere -latest`, the same choice of the latest installation that `find-msvc-tools` makes.
- The generator writes the bindings for the Microsoft ABI with the 8 pairs of overloads in reverse order, and the ABI probe reports every slot there (SCS-73 and SCS-78 of the sys design).

The build can download nothing. Every fetch of the CMake build of slang-rhi is behind an option that is off, except WinPixEventRuntime, which RSYS-18 redirects, and the configure step passes `-DFETCHCONTENT_FULLY_DISCONNECTED=ON`. slang-rhi loads D3D12 dynamically, so the crate links no Windows system library for it. An adversarial review of the code step for Windows confirmed both by a reading of the CMake build and of the link instructions.

In the CI job `vendored` on the hosted Windows runner, run 44291885863 built Slang with DXIL support and slang-rhi with D3D12 offline, and the tests of `slang-rhi-sys` and `slang-rhi` passed on a D3D12 device on WARP, the adapter "Microsoft Basic Render Driver". The probe compiled by the Microsoft compiler agreed with every slot of the bindings, and the vendored tests of `slang-compiler-sys` and `slang-compiler` passed with DXIL support.

The features `optix` and `cpu` of RSYS-20 build on Windows as on Linux (Section 3.6). In CI run 48203063741, `check-rhi` in the job `vendored` on the hosted Windows runner, which installs no CUDA toolkit, built `slang-rhi-sys` and `slang-rhi` with both features, the Microsoft compiler, and the configure options of RSYS-21, and the job succeeded. So the D3D12, CUDA, OptiX, and CPU backends compile together there, offline and without a CUDA toolkit.

RSYS-18. On Windows, the configure step MUST pass `-DFETCHCONTENT_SOURCE_DIR_WINPIX=<directory>` with an empty directory under `OUT_DIR`, and MUST NOT download WinPixEventRuntime. The configure step then succeeds without the warning of Section 7.2, whatever CMP0170 is. The build compiles no reference to it, because slang-rhi loads `WinPixEventRuntime.dll` at run time and copies it only when it exists (`CMakeLists.txt:322`).

A later slang-rhi that raises its minimum CMake to 3.30 or later turns on CMP0170, and a configure step that relied on the warning would then fail.

On a device of shader model 6 or later, which WARP is, slang-rhi compiles every shader to DXIL through Slang's pass-through to the DirectX Shader Compiler (`src/d3d12/d3d12-device.cpp:1216-1232`), and slang-rhi never loads `dxcompiler.dll` itself. DXBC serves only a device below shader model 6.0, and no option requests it on a newer device.

A program on Windows therefore needs `dxcompiler.dll` on its `PATH` or beside its executable at run time, which the Windows SDK ships and which the user provides (Section 4.1). Without it, the creation of a compute pipeline fails, and the debug callback receives `failed to load downstream compiler 'dxc'` and `pass-through compiler not found`. The crate documentation states this requirement (RSYS-16).

The build loses the PIX markers of WinPixEventRuntime, the newer D3D12 runtime of the Agility SDK, and the NVIDIA extensions of NVAPI on D3D12, which include 64-bit and floating-point atomics, the shader extension of NVAPI, and cooperative vectors through NVAPI.

The CI job `vendored` puts the directory of `dxcompiler.dll` of the newest Windows SDK of the runner on `PATH` before it runs `test-rhi`, so the version of DXC that the tests use follows the runner image (Section 7.4 of `docs/design/tooling.md`).

These are not verified:

- A hardware D3D12 adapter, ARM64 Windows, a version of Visual Studio other than the one of the runner, and the D3D12 debug layer, which the option `validation` of `slang-rhi` does not turn on.
- What a program of `slang-rhi` observes without `dxcompiler.dll`. A reading of the source traces it to an error of `create_compute_pipeline`, the messages above come from the C++ probe program of Section 7.2, and no test of the crates runs without the DLL.
- Whether DXC needs `dxil.dll` on a hardware adapter.
- Whether a program may redistribute the binaries of the DirectX Shader Compiler, whose licence the tree does not state.

### 7.4. macOS

slang-rhi is unsupported on macOS, and the crate refuses every macOS target (RSYS-13), by the owner's decision of Section 4.1.

The Metal backend does not compile with the metal-cpp of the Slang tree. The submodule `external/metal-cpp` of the recorded commit is `a63bd172ddcba73a3d87ca32032b66ad41ddb9a6`, the release `metal-cpp_macOS14.2_iOS17.2`, while slang-rhi pins `metal-cpp_macOS15.2_iOS18.2.zip` (`CMakeLists.txt:270-273`) and uses the residency set API of macOS 15 without a guard. The compiler reports that `MTL::ResidencySet`, `MTL::ResidencySetDescriptor`, `MTL::Device::newResidencySet`, `MTL::CommandQueue::addResidencySet`, and `MTL::CommandQueue::removeResidencySet` are missing (`src/metal/metal-device.h:202`, `src/metal/metal-device.cpp:60`, `:136-141`), and every other error cascades from them. slang-rhi takes its fallback only at run time, when `newResidencySet` fails (`src/metal/metal-device.cpp:133-150`).

A newer metal-cpp is a download, which the owner declined, so the project asks Slang to update its submodule (Section 4.1). A Slang that records metal-cpp for macOS 15.2 or later would let a later recorded commit build the Metal backend offline, with `external/metal-cpp` among the required submodules of the `slang-src` design and a new clone entry. Whether the Metal backend has a gap other than the residency set, its link, and a device and a dispatch on the hosted runner stay unknown until then.

## 8. The Build Script

RSYS-15. The build script MUST keep its logic in `build_logic.rs` behind the trait `Host`, and its real host in `system.rs`, which `build.rs` and the tests include, as SYS-8 requires. It MUST check every exit status and return the errors of this table from `main` (SYS-4), and it MUST stop the build only for the cases of this table:

| Failure | The error contains |
| --- | --- |
| `DEP_SLANG_SRC_*` or `DEP_SLANG_COMPILER_*` missing, or `DEP_SLANG_COMPILER_LINKAGE` not `static` | The variable, and that the crate depends on `slang-src` and on the vendored `slang-compiler-sys` directly |
| `DEP_SLANG_SRC_ROOT` has no named directory above it, so it gives no name of a clone entry (Section 5.5) | The variable with its value, "which is not the tree of a clone entry", and the same statement on the dependencies of the crate |
| The target is neither Linux with the GNU C library nor x86_64 Windows with the Microsoft toolchain, or differs from the host | RSYS-13 |
| `cmake`, `ninja`, or the compiler probe cannot start | The program, the command, the reason, and that the build needs CMake 3.22 or later, Ninja, and on Linux a C++20 compiler or on Windows the Microsoft C++ compiler with the Windows SDK |
| With the Microsoft toolchain, no `cl.exe` is found | "cannot find the Microsoft C++ compiler cl.exe", the target, where the build script looked with the values of `VCINSTALLDIR` and `VCToolsVersion`, and the advice to install Visual Studio or its Build Tools with the workload for desktop development with C++ |
| On Windows, the empty directory for WinPixEventRuntime cannot be removed or created | The action, the path, and the reason, as for every file under `OUT_DIR` |
| The configure or build step fails, or a `static_assert` of the ABI probe fails | The command, the step, the log `build.log`, and its last 40 lines |
| A library or the configured header is missing after the build | The path |
| The generator fails | "cannot generate the slang-rhi bindings from", the header directory, the target, the error of `slang-bindgen` with its sources, and, for an error of kind `Libclang`, that the crate generates its bindings with libclang in every build |
| The configured header cannot be read after the configure step | The path and the reason, as for every file under `OUT_DIR` |
| An operation on the entry fails | The action, the path, the reason, and that removing the entry when no build runs is safe (SGL-6) |

The build logic repeats the parts of `route.rs` and `system.rs` of `slang-compiler-sys` that `build_logic.rs` of `slang-glslang-sys` repeats, as the fourth copy of the entry protocol of SRC-16 (Section 4.1 of the `slang-glslang-sys` design). CMake 3.22 is the minimum of the wrapper project, as for `slang-glslang-sys`, above the 3.20 of slang-rhi.

A failure of the configure step or of the generator, and a configured header that cannot be read, stop the build before the lock of Section 5.5, also when a complete entry exists, because those steps come first.

The build script exports no `links` metadata, because no crate builds native code against slang-rhi.

## 9. Tests

The crate has one integration-test binary, `tests/rhi_sys/`, which carries the `unsafe_code` expectation on its modules `ffi`, `gpu`, and `symbols`. It has these modules:

- `build_script`: pure tests of `build_logic.rs` against a fake host. They cover the arguments and the environment of each CMake run on Linux and on Windows, the build and the link instructions on Windows for both runtime libraries, the lookup of `cl.exe` and its failure, the empty directory of RSYS-18 and its failures, the order of the link instructions, the instruction of the probe archive, the wrapper library and its place before slang-rhi, the key of the entry with its inputs `clone`, `config`, `probe`, and `wrappers`, the three options of the features of RSYS-21 in the configure step and in the line `configure` of the key for each feature alone, for all three, and for none, its use and replacement, the order of the steps of Section 5.5 with the lock after the generation and before any access to the shared folder, the stop for each target of RSYS-13 before any metadata is read or any program runs, and every failure of RSYS-15 with its message.
- `build_script::ffi`: tests of `system.rs`, which start processes and write files, as for `slang-glslang-sys`, compare the lookup of `cl.exe` with `find-msvc-tools`, create directories, and map a failure of the generator with its causes.
- `defaults`: pure tests that `kInvalidCUDAStream` has the address with every bit set and that the `Default` of `SubmitDesc` and of `HeapAllocDesc` has the values of the header. These defaults equal, byte for byte, what the C++ value initialization `T{}` writes into a zeroed buffer.
- `ffi`: the native-symbol test, which references every C function of `symbols.rs`, the two of slang-rhi and the wrapper functions of RSYS-19, RSYS-35, RSYS-45, and RSYS-50, the comparison of every slot offset of the ABI probe with `VTABLE_SLOTS` (RSYS-11), and a smoke test that calls `rhiGetInstance` and then `IRHI::getDeviceTypeName` for the device type of the platform through the generated thunk and checks that the result names it, `Vulkan` on Linux and `D3D12` on Windows. These tests open no device.
- `gpu`: five tests on an adapter of the device type of the platform, each with a debug callback implemented in Rust as RSYS-12 states, whose pointer is derived from the whole callback object so that it covers the counter of error messages. The submodule `gpu::common` holds the callback and the helpers that open a device, create a buffer, build a compute pipeline from a source and an entry point, and submit and wait, which the tests share. It leaks each callback object, so the object outlives its device on every path, including a test that panics before it releases the device. Otherwise the device would call into a freed stack frame. Each test fails when a message of type `Error` arrives or a device does not release to the count 0.
  - The first opens a device on the first adapter, creates a buffer with initial data, reads it back through `readBuffer` and through `readBuffer_blob`, and compares both with the data. It is the call test of one pair of overloads.
  - The second runs a whole compute dispatch through the raw bindings: it loads a kernel through `IDevice::getSlangSession`, creates the shader program and the compute pipeline, binds a buffer with a `Binding` whose range is the value of `kEntireBuffer`, dispatches, submits with `..SubmitDesc::default()`, waits, and reads the expected values back.
  - The third, in the submodule `gpu::ray_query`, is the call test of the two wrappers of M14 (Section 6.5). It builds a bottom-level structure of one opaque triangle through `buildAccelerationStructure`, reads its handle through `getHandle` and checks that it equals the device address of the structure, which holds on Vulkan and D3D12 (Section 7.9 of the sys design), writes one instance record of 64 bytes by hand in the layout that Vulkan and D3D12 share, builds a top-level structure from it, and traces two rays with ray queries in a compute kernel. It checks the distance and the instance identifier of the hit and that the second ray misses. It takes its device through the helper of RHI-41 of `docs/design/slang-rhi.md`, which prints the line `slang-rhi-sys ray tracing test skipped: <test> needs <feature>, which <adapter> lacks` and skips without `AccelerationStructure` or `RayQuery`, and fails with that line instead when `SLANG_RUST_REQUIRE_RAY_TRACING` holds `1` (ARCH-38 of the architecture design). An override of `.config/nextest.toml` keeps the output of the module `gpu::ray_query`, so the log shows the line of a skip and the adapter of a test that ran (Section 4 of `docs/design/tooling.md`).
  - The fourth, in the submodule `gpu::bindless`, is the call test of the two wrappers of M21. It gets the handle of a range of 16 bytes at the offset 256 of a buffer through `IBuffer::getDescriptorHandle`, and the handle of the default view of a texture with two mip levels. It sets the state of each mip level through `setTextureState` before the pass, sets both handles with `setDescriptorHandle`, and dispatches a compute kernel that reads through them. It checks the element count and two values of the range, and texels of both mip levels. It takes its device through the helper `bindless_device` of `gpu::common`, which prints the line `slang-rhi-sys bindless test skipped: <test> needs bindless, which <adapter> lacks` and skips without `Bindless`, and fails with that line instead when `SLANG_RUST_REQUIRE_BINDLESS` holds `1` (ARCH-62 of the architecture design). An override of `.config/nextest.toml` keeps its output as well.
  - The fifth is the call test of the wrapper of RSYS-35. It creates a 2D array of `R8Uint` with two layers, two mip levels, and initial data, uploads the second mip level of the second layer through `uploadTextureData`, and reads every subresource back. The uploaded one holds the new texels, and the other three hold the initial data.

No recipe runs Miri on the crate. Its unsafe code is the generated bindings, which only the tests in `ffi` and `gpu` execute, so the pure tests of `build_script` and `defaults` give Miri no unsafe code to check (TEST-12 of the coding standard). The tests of the safe crate exercise the rest of the compute path (`docs/design/slang-rhi.md`).

The same tests run on Linux and on Windows. Besides the third and the fourth `gpu` test, the tests of the build script cover RSYS-19.

The features of Section 5.7 add pure tests to `build_script` and no `gpu` test. The tests of devices of the CUDA and CPU backends belong to the safe crate (Section 11.6.6 of `docs/design/slang-rhi.md`), and the `gpu` tests of this crate run unchanged in a build with the features, on the device type of the platform. The recipe `test-rhi` runs the binary with the three features on, and `check-rhi` lints the crate with and without them (TOOL-60 of `docs/design/tooling.md`).

The recipe `test-rhi` runs these tests with the nextest profile `gpu`, and the CI job `vendored` runs it on Linux, where lavapipe provides the adapter, and on Windows, where WARP provides a D3D12 adapter (TOOL-52 and Section 7.4 of `docs/design/tooling.md`). The `gpu` tests fail, and never skip, without an adapter (ARCH-23 of the architecture design). The call test of the wrappers of M14 skips on a device without `AccelerationStructure` or `RayQuery` under ARCH-38 of that design, and CI sets the variable that turns that skip into a failure (TOOL-58 of `docs/design/tooling.md`). The call test of the wrappers of M21 skips on a device without `Bindless` under ARCH-62.

The device of the second `gpu` test creates its own global session, because the test passes none, so on Vulkan its debug callback receives the warning `failed to load downstream compiler 'spirv-opt'` and the SPIR-V is not optimized (Section 3 of `docs/design/slang-rhi.md`). The test counts only messages of type `Error`.

## 10. Crate Documentation

RSYS-16. The crate-level documentation MUST state what the crate builds and links, that it always builds Slang from source through the vendored `slang-compiler-sys`, the build requirements of Sections 7.1 and 7.3 and of a vendored build, the platform rule of RSYS-13, the need of a program on Windows for `dxcompiler.dll` at run time, the safety contract of RSYS-12, and its Cargo features with the statement of RSYS-22, in a `# Features` section and a `# Platform support` section. It MUST state the third-party code that a program built with the crate contains, which is VMA on Linux or the D3D12 Memory Allocator on Windows, and on both platforms the runtime of CMakeRC and OffsetAllocator, all four under the MIT licence (Section 3.5). For each of them, it MUST name the licence and state what a distributor of a binary built with the crate carries, which for code under the MIT licence is its copyright notice and the permission notice of the licence. It MUST also name the shared folder as SRC-20 of the `slang-src` design lists it.

A program that ships a binary built with the crate carries the notices of the code in it, and the package of the crate holds none of that code, so the documentation is where a user learns of it. By the owner's decision of 2026-11-19, the statement in the documentation is enough, and the package gains no licence text of that code (decision 3 of Section 9.10.1 of `docs/design/tooling.md`). That decision answers the former question RSQ-4.

The documentation names, for each of the four, its licence, its copyright notice, and what a distributor carries, and states that the package holds none of that code or of those texts. It takes the notice of CMakeRC from the upstream project, because the copy in the tree has no licence text. It states no version of the four, because a version goes stale when the recorded commit moves, and Section 3.5 records the versions. It does not name `src/core/stable_vector.h`, which the owner stated raises no problem (Section 3.5).

The documentation also states the shape of the bindings: the structs without `Default` and why, `kInvalidCUDAStream`, the order of the overloads on each ABI, and the declarations that have no binding.

The bindings name items of `slang-compiler-sys` in public signatures and fields, such as `Result`, which is `SlangResult`, and the trait `slang_compiler_sys::Interface`, which the interfaces implement. `slang-compiler-sys` is therefore a public dependency (DEP-3 of the coding standard), and the crate re-exports it at its root (RSYS-2). A program names such an item as `slang_rhi_sys::slang_compiler_sys::ISlangUnknown`, with no second dependency whose version must match. The crate documentation states this after the paragraph on those items.

A program that also declares its own dependency on `slang-compiler-sys` must require exactly the version of this crate. Another version stops the build, because both copies declare `links = "slang-compiler"`.

The bindings keep the aliases `Result`, which is `SlangResult`, `Size`, and `Offset` under the names of the headers, as they do for every other item. A glob import of the crate would shadow `std::result::Result`, so the crate documentation MUST advise against `use slang_rhi_sys::*;` and give the reason.

## 11. Security Considerations

The threat model has four parts:

1. The source tree comes from `slang-src`, which fetches it by commit hash (Section 14 of the `slang-src` design), and the wrapper build runs the CMake scripts of slang-rhi on it with the user's permissions.
2. A CMake build of slang-rhi downloads dependencies by default, including a prebuilt Slang and a prebuilt Dawn (Section 3.5).
3. The generated bindings declare several hundred methods whose layout a defect of libclang or of the generator could get wrong without a compile error.
4. A program calls slang-rhi with GPU resources and shader programs, and slang-rhi calls a graphics driver.

Unsafe code and foreign function interface (FFI) invariants. The crate's only unsafe code is the generated declarations, whose shared contract RSYS-12 states. The layout assertions of SCS-12 of the sys design and the ABI probe of RSYS-11 check every struct and every slot against the compiler that built slang-rhi. The crate relies on slang-rhi being built from the same tree and against the same headers as the Slang that it links, which the exact version of `slang-src` and the include directory of RSYS-3 ensure.

Untrusted shader source and file paths. The crate passes nothing to slang-rhi itself. Shader source reaches Slang through `slang-compiler` and slang-rhi, with the considerations of Section 17 of `docs/design/slang-compiler.md`.

Build scripts that run native builds. The build script runs CMake, Ninja, and the compiler, and writes only under `OUT_DIR` and its entries in the shared folder (RSYS-7). The configure step disconnects FetchContent and redirects the Vulkan headers to the tree, so it reaches no network, and RSYS-14 forbids adding a download.

Dependencies. The crate depends on `slang-src` with its exact version and on `slang-compiler-sys`, on the targets of RSYS-13 only, and on `slang-bindgen` with its exact version and on `find-msvc-tools` at build time (RSYS-1). The build also reads the D3D12 headers of the Windows SDK on Windows. slang-rhi, VMA, the D3D12 Memory Allocator, and CMakeRC come from the gitlink of the recorded commit, so the commit hash fixes their content. The OptiX headers that a build with `optix` compiles come from the commit of `external/optix-dev` that `slang-src` sets by its full hash (SRC-27 of the `slang-src` design). At run time, a device of the CUDA backend loads the NVIDIA driver and NVRTC from the system, and Slang runs the C++ compiler that it finds for a device of the CPU backend, so these devices run code of the system that no hash fixes (Section 13 of `docs/design/slang-rhi.md`).

These attacks are out of scope:

- A source tree whose content is malicious, which the user chose by patching in a fork of `slang-src`.
- An attacker with write access to the target directory, as Section 14 of the `slang-src` design states.
- Defects of a graphics driver, which run in the program's process.
- Attacks on the repository itself, which are a matter of access control.

The residual risk has four parts:

1. slang-rhi documents no thread safety for its objects, so the safe crate keeps them to one thread (`docs/design/slang-rhi.md`), and a user of the raw bindings carries that duty alone.
2. The ABI probe checks every slot on both ABIs, but on the Microsoft ABI it reads each slot from the machine code of a thunk, which depends on the compiler (SCS-78 of the sys design), and the order of overloads that are not adjacent rests on Clang's emulation of the ABI, which the generator refuses instead of writing (SA-24 of the sys design).
3. The removal of warnings as errors (RSYS-5) lets code that a newer compiler warns about compile, as it does for every other native library of the workspace.
4. slang-rhi aborts the process on a failed assertion in every build type (Section 3.3), so a misuse that its assertions catch stops the program.

## 12. Operational Considerations

### 12.1. Cargo Features

This table lists the Cargo features of the crate (RSYS-20). Every feature is off by default.

| Feature | Default | Enables |
| --- | --- | --- |
| `cuda` | Off | The CUDA backend of slang-rhi (RSYS-21) |
| `optix` | Off | `cuda`, and OptiX 9.0 on the CUDA backend from the headers of the tree, which links code under the NVIDIA SDK licence into the program (RSYS-22) |
| `cpu` | Off | The CPU backend of slang-rhi (RSYS-21) |

### 12.2. Environment Variables

This table lists every environment variable that the build script reads or sets, with its default.

| Variable | Read by | Default and behaviour when absent |
| --- | --- | --- |
| `DEP_SLANG_SRC_ROOT`, `DEP_SLANG_SRC_COMMIT`, `DEP_SLANG_SRC_BUILD_TAG`, `DEP_SLANG_SRC_SHARED_DIR` | The build script | Set by Cargo from the metadata of `slang-src`. Absence, or a root without a named directory above it, stops the build (RSYS-15) |
| `DEP_SLANG_COMPILER_INCLUDE`, `DEP_SLANG_COMPILER_LIB`, `DEP_SLANG_COMPILER_LINKAGE`, `DEP_SLANG_COMPILER_BUILD_TAG` | The build script | Set by Cargo from the metadata of `slang-compiler-sys` (SCS-54 of the sys design). Absence, or a linkage other than `static`, stops the build |
| `OUT_DIR`, `CARGO_MANIFEST_DIR`, `TARGET`, `HOST`, `NUM_JOBS` | The build script | Set by Cargo, as for `slang-glslang-sys` (Section 12.2 of that design) |
| `CARGO_CFG_TARGET_OS`, `CARGO_CFG_TARGET_ENV`, `CARGO_CFG_TARGET_ARCH` | The build script | Set by Cargo. They select the platform or the stop of RSYS-13 |
| `CARGO_CFG_TARGET_FEATURE` | The build script on Windows | Set by Cargo. `crt-static` selects the static runtime library (Section 5.2) |
| `CARGO_FEATURE_CUDA`, `CARGO_FEATURE_OPTIX`, `CARGO_FEATURE_CPU` | The build script | Set by Cargo for each enabled feature. When absent, the build passes `OFF` for the backend (RSYS-21) |
| `LIBCLANG_PATH` | The generator, which the build script runs in every build (RSYS-8) | As for `slang-compiler-sys` (Section 18.2 of the sys design) |
| `CC`, `CXX`, `CFLAGS`, `CXXFLAGS`, `LDFLAGS`, `CMAKE_TOOLCHAIN_FILE`, `MACOSX_DEPLOYMENT_TARGET`, `VCINSTALLDIR`, `VCToolsVersion` | CMake, the compiler probe, the lookup of `cl.exe` on Windows, and the entry key | Passed through unchanged. The build script reruns when one changes (RSYS-8) |
| `PATH` | The operating system, when the build script starts `cmake`, `ninja`, and the compiler probe | A program that cannot start stops the build (RSYS-15). On Windows, the `cmake` runs get the environment of the lookup of `cl.exe` |

### 12.3. Platforms and Minimum Supported Rust Version

The crate builds on Linux with the GNU C library and on x86_64 Windows with the Microsoft toolchain (RSYS-13), with any combination of the features of RSYS-20. It is tested on x86_64 Linux and on x86_64 Windows on WARP in the CI job `vendored`, which builds it with the three features on (TOOL-60 of `docs/design/tooling.md`). It uses the workspace's `rust-version`.

### 12.4. Failure Modes

This table lists the failure modes of the crate, how each is reported, and the recovery.

| Failure | Reported by | Recovery |
| --- | --- | --- |
| A target other than Linux with the GNU C library or x86_64 Windows with the Microsoft toolchain, or a cross-compilation | The error of the build script (RSYS-13) | Build on Linux or on x86_64 Windows. macOS stays unsupported (Section 7.4) |
| A program of the build cannot start, or the configure or build step fails | The error of the build script, with the log (RSYS-15) | Install CMake, Ninja, or a C++20 compiler, or fix the toolchain that the log names |
| With the Microsoft toolchain, no `cl.exe` is found | The error of the build script (RSYS-15) | Install Visual Studio or its Build Tools with the workload for desktop development with C++ |
| No `dxcompiler.dll` on `PATH` or beside the executable at run time on Windows | The creation of a compute pipeline fails, and the debug callback receives `failed to load downstream compiler 'dxc'` and `pass-through compiler not found` (Section 7.3) | Put the directory of `dxcompiler.dll` of the Windows SDK on `PATH`, or copy the DLL beside the executable |
| The generator refuses a declaration of a slang-rhi other than that of the recorded commit | The error of the generator (SCS-2 of the sys design) | Use the recorded commit, or change the rule set and this design |
| A `static_assert` of the ABI probe fails, or a slot offset differs in the test | The build step, or the `ffi` test | A defect of the generator or of libclang for the target. Do not use the bindings on that target until it is fixed |
| No Vulkan loader or driver at run time on Linux | The creation of a device fails, through the safe crate (`docs/design/slang-rhi.md`) | Install the Vulkan loader and a driver, such as lavapipe |
| `rhiDestroyInstance` while a device lives | slang-rhi aborts the process (Section 3.3) | Do not call it while a device lives. The safe crate never calls it |

### 12.5. Logs

The build script writes the output of every CMake step to `OUT_DIR/build.log` and shows its last 40 lines only in the error of a failed step. The crate writes nothing at run time. slang-rhi reports its messages through the debug callback of a device, which answers Q-16 of the architecture design for this crate.

## 13. Assumptions to Confirm

Each row is a fact that this design relies on and that is not verified. A section that relies on one cites its identifier. The change in the last column confirms or corrects it, states the result in the section that relies on it, and removes the row. An identifier is never reused.

RSA-8, on the licence of CMakeRC, is confirmed in Section 3.5, and RSA-10, on the build with the features of RSYS-20 on Windows, is confirmed in Section 7.3. No assumption is open.

The next assumption takes RSA-11.

## 14. Open Questions

Each row is a question that this document leaves open. The owner in the third column answers it before or during the milestone in the last column, and the change that answers it removes the row. An identifier is never reused. Section 6.2 answers RSQ-2 and RSQ-3, and Section 10 answers RSQ-4, whether the statement of the third-party code in the crate documentation is enough: it is, and the package ships no licence text of that code. Section 3.5 answers RSQ-8, whether a distributor carries a notice for `src/core/stable_vector.h`: by the owner's statement, the file raises no problem.

| Identifier | Question | Owner | Milestone |
| --- | --- | --- | --- |
| RSQ-5 | Should the entry keys of the native crates on Windows hold the version of the Windows SDK, so that an upgrade of the SDK alone no longer reuses libraries built against older headers (Section 5.5)? The keys of Slang and of slang-glslang have the same limit | This document, with `docs/design/slang-compiler-sys.md` and `docs/design/slang-glslang-sys.md` | Not assigned |

## 15. References

### 15.1. Normative References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.

## Appendix A. Requirement Summary

This table lists every labelled requirement of this document with a one-line summary. The label RSYS-17 belonged to a requirement that this design removed, and it is not reused.

| Label | Section | Summary |
| --- | --- | --- |
| RSYS-1 | 4.2 | `links = "slang-rhi"`, the features of RSYS-20 only, the exact `slang-src` and the vendored `slang-compiler-sys` for Linux with the GNU C library and x86_64 Windows with the Microsoft toolchain only, and the exact `slang-bindgen` and `find-msvc-tools` at build time for every target. |
| RSYS-2 | 4.3 | The crate root holds the documentation, the `unsafe_code` expectation, the re-export of `slang-compiler-sys` and the `use` of `slang-src` under the condition of the target table, the generated module with its two expectations, and its re-export, and nothing hand-written, and the test binary declares `symbols`. |
| RSYS-3 | 5.1 | A wrapper project builds slang-rhi out of tree from the tree in place, with an INTERFACE `slang` target over the headers of the vendored Slang and `SLANG_STATIC`. |
| RSYS-4 | 5.2 | The options of the table, FetchContent disconnected, and the Vulkan headers taken from the tree, so the configure step reaches no network. |
| RSYS-5 | 5.3 | The wrapper removes the warnings as errors of slang-rhi. |
| RSYS-6 | 5.4 | The archives of the platform, with the wrappers from M14, and the probe archive checked, those of the platform linked in order, then `stdc++`, `dl`, and `pthread` on Linux and no system library on Windows, and the probe archive only for the tests. |
| RSYS-7 | 5.5 | The archives and the configured header live in an entry of the shared folder with the protocol and key of `slang-src`, whose inputs also hold the hashes of the configured header, of the probe, and of the wrappers. |
| RSYS-8 | 5.6 | Rerun instructions for the variables of CMake and the lookup of `cl.exe`, for `LIBCLANG_PATH`, and for the stamp file of the used entry. |
| RSYS-9 | 6.1 | Every run generates the bindings from the headers and the configured header of its configure step, before the lock, and a build writes the ABI probe before the build step. |
| RSYS-10 | 6.2 | The rule set decides each kind of declaration as the table states. |
| RSYS-11 | 6.3 | The ABI probe compiles with slang-rhi's compiler, and a test compares every slot offset with `VTABLE_SLOTS`. |
| RSYS-12 | 6.4 | One shared safety contract, unwinding ABIs for calls into slang-rhi and for the function pointers that a task pool calls, and a non-unwinding Rust debug callback and task pool. |
| RSYS-13 | 7.1 | Linux with the GNU C library and x86_64 Windows with the Microsoft toolchain only, no cross-compilation, and a clear stop on every other target, checked before the metadata of the dependencies is read. |
| RSYS-14 | 7.2 | A test of Windows and macOS with downloads off, whose result goes to the owner before any design of those builds. |
| RSYS-15 | 8 | The logic behind `Host`, every exit status checked, and the failures of the table. |
| RSYS-16 | 10 | The crate documentation states the build, the requirements, the platforms with `dxcompiler.dll` on Windows, the contract, the features, and the third-party code in a program, VMA or the D3D12 Memory Allocator, CMakeRC, and OffsetAllocator, with its licences and the notices that a distributor of a binary carries. |
| RSYS-18 | 7.3 | On Windows, the configure step redirects WinPixEventRuntime to an empty directory and downloads nothing. |
| RSYS-19 | 6.5 | The build writes the C++ wrappers, compiles them with the compiler of slang-rhi into `slang-rhi-sys-wrappers`, keeps them in the entry under the hash of their source, and links them into every target before slang-rhi. |
| RSYS-20 | 5.7 | The features `cuda`, `optix`, which implies `cuda`, and `cpu`, all off by default, with no dependency of their own. |
| RSYS-21 | 5.7 | The configure step passes the three features as options, the wrapper turns on the matching backends, redirects OptiX 9.0 to `external/optix-dev`, which `slang-src` holds at OptiX 9.0, and adds the `prelude` of the tree to the `slang` target, and the options enter the entry key. |
| RSYS-22 | 5.7 | The crate documentation names the features, states that `optix` links code under the NVIDIA SDK licence with what a program takes on, and states the run-time needs of the new backends. |
| RSYS-35 | 6.5 | The rule set wraps `ICommandEncoder::uploadTextureData` as RSYS-19 states, with its range, offset, and extent as pointers. |
| RSYS-45 | 6.5 | The indirect dispatch and the two indirect draws also get C++ wrapper functions, which take each `BufferOffsetPair` by pointer. |
| RSYS-50 | 6.5 | The rule set also wraps `ICommandEncoder::buildMicromap`, which the `gpu` tests of `slang-rhi` call on a device. |
