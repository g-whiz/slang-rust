# Architecture Design

| Field | Value |
| --- | --- |
| Status | Draft |
| Date | 2026-12-29 |
| Applies to | The whole workspace |

## Abstract

This document specifies the architecture of slang-rust, a set of Rust crates for using the Slang shader language and its compiler. It defines the crates, the direction of the dependencies between them, and what each crate is responsible for. It also fixes how the native Slang library is obtained, which Slang version the workspace records and tests, and sets out the roadmap of milestones M0 to M23.

## 1. Introduction

### 1.1. Problem

Slang is a shader language and compiler with a C++ application programming interface (API) in the style of the Component Object Model (COM). Rust code that uses it has to call that API through raw pointers and vtables, manage reference counts by hand, and keep each object alive for as long as any object created from it lives.

It then has to load the compiled code into a graphics API and pass arguments to it, which takes many more steps. The one existing third-party Rust binding writes its vtables by hand and has a reported soundness issue in which objects crash when they outlive their session [SLANG-RS-26].

### 1.2. Purpose

The workspace provides a layered set of crates. The lowest layer binds the native library exactly and safely enough to build on. The middle layer gives a safe, idiomatic compiler API.

The upper layers make calling Slang code from Rust as simple as SlangPy makes it from Python, and let a Slint user interface show content that a Slang render pipeline draws. This document fixes the structure that all of these crates share, so that each crate's own design document can be written against it.

### 1.3. Audience

The primary readers are the coding agents that implement a milestone or write a per-crate design document. The secondary readers are the reviewers who check that a change stays within this architecture, and the owner of the repository, who approves its decisions.

### 1.4. Scope

This document covers the crates and their layering, how Slang is obtained and which version is recorded, the responsibilities and limits of each crate, the examples, the test tiers, platform support, publishing, the roadmap, the assumptions to confirm, and the open questions. It applies to every crate, tool, and example in the workspace.

### 1.5. Non-Goals

This document does not specify the public API of any crate. Each crate's design document does that, as Section 3.4 requires.

It does not specify the workspace configuration, the lint configuration, the `just` recipes, the nextest profiles, the continuous integration (CI) workflows, or the requirements on the development container image. The document `docs/design/tooling.md` owns those topics.

It does not design the slang-rhi crates, the slang-rhi backend of `slango`, the new pipeline kinds, or the path-tracing demo. The milestone of Section 15 that delivers each one designs it, and `docs/design/slang-rhi-sys.md` and `docs/design/slang-rhi.md` design the slang-rhi crates of M9. It does not restate the rules of `docs/rust-coding-standards.md`, which it cites by rule identifier.

## 2. Requirements Language

Best Current Practice (BCP) 14 defines the key words in this section.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

### 2.1. Terminology

This document uses the terms that Section 2.2 of `docs/writing-documentation.md` defines, such as agent, role, user, and design document.

It also uses the terms that Section 2.2 of `docs/rust-coding-standards.md` defines, such as binding generator, `-sys` crate, safe crate, library crate, native library, interface, vtable, thunk, interface pointer, result code, blob, diagnostics blob, and universally unique identifier (UUID). This document calls those two files the writing guide and the coding standard. It adds these terms:

- acceleration structure: A GPU data structure over geometry that ray tracing traverses to find the geometry that a ray hits.
- adapter: The wgpu name for one implementation of a graphics API that a program can open a device on, such as a hardware GPU or a software implementation such as lavapipe.
- application binary interface (ABI): The layout of types and the calling conventions that compiled code relies on. A library whose ABI is not stable can change these between versions without a change in its source API.
- automatic differentiation: A Slang feature that derives the derivative of a function from its source code.
- best effort: The support that the crates give a Slang version other than the recorded Slang: a build may work, but nothing tests it, and the crate documentation states it as unsupported (Section 5.3).
- broadcasting: Calling a function written for single values over arrays of values, where an argument with fewer dimensions is repeated across the others, as in NumPy.
- buffer: A block of GPU memory that holds data for a shader.
- build tag: The version string of one Slang build, such as `2026.17-25-gc7954ebd1`, which is the output of `git describe` on the Slang commit: the nearest tag, the number of commits after it, and `g` followed by the abbreviated commit hash. The build tag of a tagged release, such as `2026.23.1`, has neither the number nor the hash.
- build information: The constant of `slang-compiler-sys` that records the build tag of the Slang that a build generated its bindings from and links, and whether it links it dynamically or statically (Section 6.1).
- CMake: A build system generator for C and C++ projects. Slang builds with it.
- COM-style interface: An interface in the sense of Section 2.2 of the coding standard. COM is a binary convention for objects in which every object counts its references through `AddRef` and `Release`, and a caller selects one of the object's interfaces through `QueryInterface` with a UUID.
- component type: Slang's name for a unit of code that can be composed with others and linked, such as a module or an entry point.
- compute dispatch: One GPU command that runs a compute shader over a grid of threads.
- compute kernel: A function that runs on the GPU in many threads at once, started by a compute dispatch.
- cooperative vector: A vector whose operations, such as a matrix-vector product, the threads of a group carry out together on hardware for machine learning. Slang names its type `CoopVec`.
- crates.io: The public registry of Rust crates.
- CUDA: NVIDIA's platform and API for computing on its GPUs.
- device: An open connection to an adapter, through which a program creates GPU resources and submits work.
- Direct3D 12 (D3D12): The graphics API of Windows.
- docs.rs: The service that builds and hosts the API documentation of every crate published on crates.io.
- dynamic route: The default way of obtaining Slang, which generates the bindings from the headers of an installed Vulkan SDK and links its Slang dynamically (Section 4.2).
- entry point: A function in Slang source that a pipeline starts, such as the main function of a compute shader.
- geometry stage: The optional stage of a render pipeline that runs once per primitive and can emit new primitives.
- GitHub Pages: GitHub's service that hosts static web pages from a repository.
- global session: The Slang object that holds the shared state of the compiler, from which sessions are created.
- graphics processing unit (GPU): A processor for parallel graphics and compute work.
- headless: Running without a window or a display.
- hit group: The set of shaders, such as a closest-hit shader and an any-hit shader, that a ray tracing pipeline runs when a ray hits one kind of geometry.
- hot reload: Recompiling a shader and replacing it in the running program when its source file changes.
- hull and domain stages: The stages of a render pipeline that control and evaluate tessellation, which subdivides primitives on the GPU. Vulkan calls them the tessellation control and tessellation evaluation stages.
- lavapipe: The software implementation of Vulkan in the Mesa project.
- libclang: The C interface to the parser of the Clang compiler, which reads C and C++ headers.
- marshalling: Converting a Rust value into the memory layout that a shader parameter expects, and converting a result back.
- mesh shading: A render pipeline in which a task stage and a mesh stage, which run like compute shaders, produce the primitives that the fragment stage draws, in place of the vertex stage.
- Metal: The graphics API of macOS. Metal Shading Language (MSL) is its shader language.
- milestone: One step of the roadmap in Section 15, identified as M0 to M23.
- Miri: An interpreter for Rust that detects some undefined behaviour in unsafe code. It runs on the nightly toolchain and cannot call native code.
- module: One file of Slang source, like a Rust module.
- nextest profile: A named set of settings in the configuration of cargo-nextest, such as a filter that selects tests.
- OptiX: NVIDIA's ray-tracing API, which runs on CUDA.
- pkg-config: A tool that reports the compiler and linker flags of an installed library from a `.pc` file.
- pre-release identifier: The part of a Semantic Versioning (SemVer) 2.0.0 version after the first hyphen and before any plus sign, such as `slang.2026.23.1.0.g2cce5d213` in `1.0.0-slang.2026.23.1.0.g2cce5d213`. It consists of identifiers separated by dots, and SemVer compares identifiers that consist of digits only numerically.
- procedural macro: A Rust macro, compiled as a crate of its own, that runs during the compilation of the code that uses it and generates Rust code.
- ray query: A query that traces a ray through an acceleration structure from inside an ordinary shader, without a ray tracing pipeline.
- ray tracing pipeline: A GPU pipeline whose stages generate rays, run a hit group on each hit, and run a miss shader on each miss.
- recorded commit: The Slang commit that `slang-src` records and clones by default, which is the commit of the Slang in the Vulkan SDK that CI installs (Section 5.1).
- recorded Slang: The Slang build at the recorded commit, against which the crates are written and tested (Section 5.1).
- reflection: Slang's API for querying the parameters, types, layouts, functions, and entry points of compiled Slang code.
- render pipeline: A GPU object that combines the shaders and the fixed settings that draw an image.
- run-time search path (rpath): A list of directories, stored in a binary, where the dynamic loader of the operating system looks for shared libraries.
- session: A Slang object that holds the settings of one compilation context, such as its targets and search paths, and loads modules.
- shader: A program that runs on a GPU.
- shader passthrough: A path in wgpu that passes shader code in the backend's own format to the backend without translating it.
- shader table: The table in GPU memory through which a ray tracing pipeline finds the ray generation shader, the miss shaders, and the hit group for each ray.
- shader target: The output format that Slang compiles a shader to, such as SPIR-V or MSL.
- shallow clone: A git clone that fetches only the named commit, without the history before it.
- shared folder: The directory `slang-src` in the Cargo target directory, or in the build directory when Cargo uses a separate one, in which `slang-src` keeps its clone and the crates that build Slang keep their built libraries for every profile and every host and target unit of a project (Section 4.3).
- Slint: A Rust toolkit for graphical user interfaces.
- slang-glslang: The library of the Slang tree around glslang and SPIRV-Tools, which compiles GLSL to SPIR-V and optimizes, disassembles, validates, and links SPIR-V. The Vulkan SDK's Slang ships it, and Slang uses it to optimize the SPIR-V it emits.
- slang-rhi: Slang's render hardware interface, a C++ library that gives one API over several graphics and compute APIs.
- SlangPy: A Python library that calls Slang functions on the GPU from Python.
- smoke test: A short test that shows that the basic path works, such as creating one object and reading one value.
- software adapter: An adapter that runs on the central processing unit (CPU), such as lavapipe or WARP.
- SPIR-V: The binary intermediate shader format of Vulkan.
- spike: A short experiment whose result is a recorded finding, not shipped code.
- tensor: A multi-dimensional array of elements in GPU memory.
- trainable primitive: A Slang function with parameters that a training loop adjusts from the gradients of a loss, in the style of SlangPy.
- vendored build: A build in which `slang-compiler-sys` has its opt-in Cargo feature `vendored`, so that it takes the vendored route.
- vendored route: The opt-in way of obtaining Slang, which builds Slang from the source tree that `slang-src` obtains and links it statically (Section 4.3).
- Vulkan: A cross-platform graphics and compute API.
- Vulkan SDK: The LunarG Vulkan software development kit (SDK), which ships Vulkan tools, headers, and libraries, including Slang.
- vulkano: A Rust library that wraps Vulkan in a safe API. Its companion crate vulkano-shaders generates typed Rust code from shaders at build time.
- Windows Advanced Rasterization Platform (WARP): The software implementation of D3D12 on Windows.
- wgpu: A Rust graphics library with one API over Vulkan, Metal, D3D12, and other backends. wgpu-hal is its lower-level hardware abstraction layer.
- winit: A Rust library that creates windows and handles their events.

## 3. Crates and Layering

### 3.1. Workspace Members

This table lists the members of the workspace. The examples form one workspace member, the unpublished package `slang-rust-examples`. The rows of `slang-rhi-sys` and `slang-rhi` are the crates of M9, which their design documents specify (Section 15.12).

`slang-src` and `slang-glslang-sys` exist only for a vendored build, and their build scripts clone and build native code. `slang-rhi-sys` and `slang-rhi` always build Slang and slang-rhi from source (Section 4.1 of `docs/design/slang-rhi-sys.md`). The workspace leaves these four out of its default members, and every recipe that builds the default excludes them, as `docs/design/tooling.md` specifies.

| Member | Directory | Responsibility | Published | Milestone |
| --- | --- | --- | --- | --- |
| `slang-compiler-sys` | `crates/slang-compiler-sys/` | Raw bindings that its build script generates, the build information, and the linking of Slang (Section 6) | Yes | M1, M7 |
| `slang-compiler` | `crates/slang-compiler/` | Safe wrappers over the compile and reflection API (Section 7) | Yes | M2 |
| `slango` | `crates/slango/` | High-level library for calling Slang code on the GPU (Section 8) | Yes | M3, M4 |
| `slang-slint` | `crates/slang-slint/` | A Slint view backed by a Slang render pipeline (Section 9) | Yes, from the second release (Section 13) | M5 |
| `slango-macros` | `crates/slango-macros/` | Typed Rust bindings to Slang code, generated at build time (Section 8.4) | Yes | M6 |
| `slango-codegen` | `crates/slango-codegen/` | The generator of `slango-macros`, as a library (Section 4.2 of `docs/design/slango-macros.md`) | Yes | M6 |
| `slang-src` | `crates/slang-src/` | Obtains the Slang source tree and exports its path to the build scripts of the crates that build Slang (`docs/design/slang-src.md`) | Yes | M7 |
| `slang-glslang-sys` | `crates/slang-glslang-sys/` | Builds slang-glslang and holds the in-process loader that hands it to a statically linked Slang (`docs/design/slang-glslang-sys.md`) | Yes | M7 |
| `slang-bindgen` | `crates/slang-bindgen/` | The binding generator, which the build script of `slang-compiler-sys` runs to generate the raw bindings (Section 6.2) | Yes | M1, M7 |
| `slang-rhi-sys` | `crates/slang-rhi-sys/` | Raw bindings of slang-rhi that its build script generates, and the build of slang-rhi from the tree of `slang-src` (`docs/design/slang-rhi-sys.md`) | Yes, from the second release (Section 13) | M9 |
| `slang-rhi` | `crates/slang-rhi/` | Safe wrappers over `slang-rhi-sys`, for the compute path in M9 (`docs/design/slang-rhi.md`) | Yes, from the second release (Section 13) | M9 |
| Examples | `examples/` | Example programs that also serve as the integration testbed (Section 10) | No, `publish = false` | M2 to M6 |

### 3.2. Dependency Direction

Dependencies between the library crates point strictly downward, as this diagram shows. An arrow points from a crate to a crate that it depends on.

`slango-macros` is a procedural macro crate. It depends on `slango` through its generator, the library crate `slango-codegen`, and runs the compile and reflection of `slango` at build time on the `.slang` file that the macro reads. `slango` does not re-export it (Sections 4.1 and 4.2 of `docs/design/slango-macros.md`).

`slango` depends on `slang-compiler` directly. The examples depend on whichever library crate they demonstrate.

`slang-compiler-sys` depends on `slang-src` only under its feature `vendored`, and `slang-compiler` depends on `slang-glslang-sys` only under its own feature `vendored`, which also enables that of `slang-compiler-sys`. `slang-glslang-sys` depends on `slang-src` and on the vendored `slang-compiler-sys`, whose Slang its loader serves (SGL-1 of `docs/design/slang-glslang-sys.md`). `slang-bindgen` is a build dependency of `slang-compiler-sys`, drawn with a dotted arrow.

```text
  slang-slint                     Slint view, wgpu only
       |
       |    slango-macros         procedural macro, runs the compile and
       |     |                    reflection of slango at build time
       |     v
       |    slango-codegen        generator of slango-macros
       |     |
       v     v
    slango                        high-level library, wgpu first
       |
       v
  slang-compiler ----------+      safe compile and reflection API
       |                   |  vendored
       |                   v
       |            slang-glslang-sys        slang-glslang and its loader
       |               |          |
       v               |          |
  slang-compiler-sys <-+          |          raw bindings, links Slang
       |   :   |                  |
       |   :   +-- vendored --+   |
       |   :                  v   v
       |   :               slang-src         obtains the Slang source tree
       |   :
       |   :..> slang-bindgen                generates the raw bindings
       v
  native Slang library
  (Vulkan SDK, or built from the tree of slang-src)
```

The crates of M9 depend on the crates of the first diagram as this second diagram shows. `slang-rhi` depends on `slang-compiler` with its feature `vendored`, on `slang-rhi-sys`, and on `slang-compiler-sys`, whose reflection functions it calls (RHI-1 of `docs/design/slang-rhi.md`). `slang-rhi-sys` depends on `slang-src` and on the vendored `slang-compiler-sys`, as `slang-glslang-sys` does, and on `slang-bindgen` as a build dependency (RSYS-1 of `docs/design/slang-rhi-sys.md`):

```text
  slang-rhi ------------------> slang-compiler, with vendored
     |       |
     |       v
     |    slang-rhi-sys                  raw bindings, builds slang-rhi
     |       |   |   :
     |       |   |   :..> slang-bindgen  generates the raw bindings
     |       |   v
     |       |  slang-src                obtains the Slang source tree
     v       v
  slang-compiler-sys, with vendored
```

ARCH-1. A library crate MUST depend only on the library crates below it in the diagrams of this section, which are the crates that a path of arrows from it reaches. An upward or circular dependency forces a lower crate to change and be released whenever a higher one does, and makes the lower crate unusable on its own.

ARCH-26. A library crate MUST NOT depend on an example. A crate other than a `-sys` crate MUST NOT depend on `slang-bindgen`, and a `-sys` crate MUST depend on it only as a build dependency or a development dependency, because the generator runs while the crate builds, and a normal dependency would link libclang's crates into the user's program for no use.

M10 makes `slang-rhi` a dependency of `slango` behind the opt-in feature `rhi`, while wgpu stays the default backend (Section 15.13). Because `slang-rhi-sys` always enables `vendored`, the feature `rhi` implies `vendored` (Section 4.1 of `docs/design/slang-rhi-sys.md`).

M17 makes `slang-src` an optional dependency of `slango` behind the opt-in feature `neural`, whose build script reads the source of `slang.neural` from the clone (SLO-85 of `docs/design/slango.md`). `slang-src` is below `slango` in both diagrams, so ARCH-1 holds.

### 3.3. Unsafe Code

Unsafe code appears only in `slang-compiler-sys`, `slang-compiler`, `slang-glslang-sys`, `slang-rhi-sys`, and `slang-rhi`, as Hard Rule 7 of `AGENTS.md` and Section 4.4 of the coding standard state. `slang-glslang-sys` declares the one foreign function that returns its loader, in an `unsafe extern "C"` block, and has no other unsafe code (SGL-13 of `docs/design/slang-glslang-sys.md`). The other crates have none:

- `slang-src` runs git and `slang-bindgen` parses headers, both through safe APIs (SRC-2 of `docs/design/slang-src.md` and SCS-57 of `docs/design/slang-compiler-sys.md`).
- `slango` loads every shader through wgpu's validated path on the backend `wgpu`, and calls only the safe API of `slang-rhi` on the backend `rhi` (SLO-2 of `docs/design/slango.md`).
- `slang-slint` shares Slint's device and imports textures through safe APIs (SLS-4 of `docs/design/slang-slint.md`).
- `slango-codegen` and `slango-macros` generate and compile Rust tokens only.

A later feature of `slango` or `slang-slint` may need unsafe code, such as for shader passthrough or for interoperation with Slint or wgpu-hal. Each such need follows the procedure of Section 4.4 of the coding standard, and the design document of that crate decides it (Section 17, Q-19).

The crates `slang-rhi-sys` and `slang-rhi` of M9 hold unsafe code, as `slang-compiler-sys` and `slang-compiler` do, and Hard Rule 7 of `AGENTS.md` lists them. `slang-rhi-sys` includes the generated declarations of slang-rhi, which are unsafe foreign items (RSYS-2 of `docs/design/slang-rhi-sys.md`). `slang-rhi` calls them and the reflection functions of `slang-compiler-sys` to give a safe API, with its unsafe code in its private modules (RHI-2 of `docs/design/slang-rhi.md`).

### 3.4. Design Documents per Crate

Each crate gets its own design document at `docs/design/<crate-name>.md`, such as `docs/design/slang-compiler.md`. The design document of `slang-compiler-sys` also covers the binding generator `slang-bindgen`, because the two change together. `slang-src` and `slang-glslang-sys` have their own design documents, `docs/design/slang-src.md` and `docs/design/slang-glslang-sys.md`, and so do `slang-rhi-sys` and `slang-rhi`, `docs/design/slang-rhi-sys.md` and `docs/design/slang-rhi.md`. The generator's part of `slang-rhi-sys` is in the design document of `slang-compiler-sys`, which covers `slang-bindgen`. The design document of `slango-macros` also covers `slango-codegen`.

The design document of each crate answers the open questions that Section 17 assigns to it.

ARCH-3. An agent MUST write the design document of a crate as the first task of the milestone that delivers the crate. The document then exists before work on any code of that milestone starts.

A reviewer checks code against its design document, and code written first fixes decisions that nobody has reviewed. The agent writes it no earlier than that milestone, because a design document written long before its milestone describes a context that has changed by the time the code is written.

## 4. Obtaining Slang

### 4.1. Two Routes

Slang is obtained in exactly one of two ways: the dynamic route by default, and the vendored route when the Cargo feature `vendored` of `slang-compiler-sys` is on. There is no prebuilt download and no other way. Section 14.6 gives the reason.

| Route | Selected by | Slang comes from | Linking | The user needs |
| --- | --- | --- | --- | --- |
| Dynamic | Default | An installed LunarG Vulkan SDK at `VULKAN_SDK` | Dynamic | libclang and a Vulkan SDK at build time, and the Slang shared library on the library path at run time |
| Vendored | The Cargo feature `vendored` | The source tree that `slang-src` obtains, which is always a shallow clone of the recorded commit | Static | libclang, git, CMake, Ninja, a C++ compiler, network access for the first build in a target directory, and Python 3 when the build includes slang-glslang. No Slang library at run time |

No environment variable selects a route. Every crate between a user and `slang-compiler-sys` forwards the feature under the same name (Section 19.1). On both routes, the build script generates the bindings from the headers of the Slang that it links (Section 6). SCS-50 of `docs/design/slang-compiler-sys.md` decides the selection and gives the reasons.

### 4.2. Dynamic Route

ARCH-4. The build script of `slang-compiler-sys` MUST, on the dynamic route, read `VULKAN_SDK` when it runs, generate the bindings from the Slang headers under `$VULKAN_SDK/include/slang`, record the build tag of those headers in its build information, and link the library `slang-compiler` under `$VULKAN_SDK/lib` dynamically. The SDK is the only source of Slang that the default route allows, and headers and library from one SDK are one Slang, so the bindings match the library whatever its version (Section 9.2 of `docs/design/slang-compiler-sys.md`).

ARCH-5. The build script of `slang-compiler-sys` MUST stop the build with an error that names `VULKAN_SDK` and the feature `vendored` when it takes the dynamic route and `VULKAN_SDK` is unset. It MUST NOT search other locations, because a search outside the two routes finds a library that nobody chose. A build that continues without Slang fails later with a link error that does not say what is missing.

The Vulkan SDK provides the headers under `$VULKAN_SDK/include/slang`, the shared library `libslang-compiler.so` under `$VULKAN_SDK/lib`, a CMake package configuration, and the pkg-config file `slang-compiler.pc`. The SDKs for Windows and macOS have the same layout and ship the same Slang build (Sections 3.6, 3.7, and 9.2 of `docs/design/slang-compiler-sys.md`). The build script expects that layout on every platform and does not use pkg-config.

### 4.3. Vendored Route

ARCH-27. With the feature `vendored`, the build script of `slang-compiler-sys` MUST build Slang with CMake and the setting `SLANG_LIB_TYPE=STATIC` from a copy of the source tree that `slang-src` exports, MUST keep all build output inside `OUT_DIR` or the shared folder, MUST generate the bindings from the headers of that build, and MUST link the result statically. One tree then serves `slang-compiler-sys`, `slang-glslang-sys`, and later `slang-rhi-sys`, so all the native code of a build comes from one Slang commit, and a copy keeps Slang's build from writing into a tree that other builds read.

ARCH-28. On the vendored route, a build script MUST NOT fall back to the dynamic route, and the build script of `slang-compiler-sys` MUST NOT read `VULKAN_SDK`. A user who asked for a static build and silently gets a dynamic one ships a binary that fails on a machine without the SDK. When `slang-src` cannot obtain the tree, such as without network access and without an earlier clone in the shared folder, it stops the build with an error that says that a build without the feature `vendored` links an installed Vulkan SDK and needs no network access (SRC-9 of `docs/design/slang-src.md`).

ARCH-35. The build script of `slang-src` MUST be the only code of the workspace that reaches the network while a crate builds, and only to clone the recorded commit by its full hash with its required submodules (Section 6.1 of `docs/design/slang-src.md`). A build script MUST NOT write outside `OUT_DIR`, except into the shared folder in the Cargo target directory of the build. A download in a build script breaks offline and sandboxed builds and runs where no reviewer looks, so one crate that fetches by commit hash over HTTPS keeps the network access in one reviewable place. The build script honours `CARGO_NET_OFFLINE` and needs the network only for the first build in a target directory.

`slang-src` has no environment variable of its own and always clones the recorded commit (SRC-21 of `docs/design/slang-src.md`). A user who needs another Slang commit names a fork of `slang-src` that records it in Cargo's `[patch]` table, which is best effort (SRC-22 of `docs/design/slang-src.md`, Section 5.3 of this document).

The vendored route of `slang-compiler-sys` links six static libraries, followed by the C++ standard library of the target. The six are the four that Slang's building documentation lists, `slang-compiler` itself, and `cmark-gfm`. The route refuses cross-compilation (Section 9.3 of `docs/design/slang-compiler-sys.md`).

Slang's build produces slang-glslang, which Slang uses to optimize SPIR-V, only as a module that it loads at run time, so a statically linked Slang alone emits SPIR-V that is not optimized. `slang-glslang-sys` builds slang-glslang as static libraries from the same tree, and `slang-compiler` with its feature `vendored` installs its in-process loader on every global session, so a vendored build of `slang-compiler` emits optimized SPIR-V (SGL-12 of `docs/design/slang-glslang-sys.md`).

By default, the clone and the built libraries live in the shared folder, which every profile and every host and target unit of a project use, so a procedural macro that links Slang, such as `slango-macros`, and the program clone and build Slang once for each target directory. `cargo clean` removes the folder, and projects share it only by sharing a target directory. Where the build script finds no tag of Cargo above `OUT_DIR`, each unit builds in its own `OUT_DIR` instead (Sections 8 and 9 of `docs/design/slang-src.md`). The lookup works on x86_64 Linux, Windows, and macOS in a target directory that Cargo creates without `--target`, where the build script clones once. That the lookup holds under `--target` and with a separate build directory, and that every unit shares one native build, are assumptions (Section 16, A-28).

The recipe `test-vendored` runs the tests of the native crates and `slang-compiler` with the feature, without the SDK (SCS-63 of `docs/design/slang-compiler-sys.md`).

This command builds a crate on the vendored route from a clone of the recorded commit, which needs network access for the first build in a target directory:

```sh
cargo build --features vendored
```

### 4.4. Finding the Shared Library at Run Time

On the dynamic route, the operating system's dynamic loader has to find the Slang shared library when the program starts. That is the job of the user's environment: the SDK's setup script on Linux and macOS, and `PATH` on Windows. The build script of a dependency is understood to have no way to set the rpath of the final binary (Section 16, A-6).

The crate-level documentation of `slang-compiler-sys` says how the library is found on each platform, as Section 7.4 of the writing guide requires. The CI workflow does not run the setup script. Its install step sets the same loader variables directly, and `PATH` on Windows (Section 7.3 of `docs/design/tooling.md`).

In this repository, each recipe that runs compiled code which loads Slang puts the library path assignment on the command line of the program that it runs, without exporting it (SCS-32 of `docs/design/slang-compiler-sys.md`). A program run outside the recipes needs the path in its environment, which Section 10 of `docs/design/tooling.md` requires of the container image.

### 4.5. Documentation Builds

A documentation build of a crate that depends on `slang-compiler-sys` runs its build script like any other build, so it generates the bindings with libclang and needs a Vulkan SDK or a vendored build. No build script reads `DOCS_RS` or has a route for a build without Slang.

docs.rs is not supported, so no build has to work without Slang. CI builds the documentation and hosts it outside docs.rs (Section 13).

## 5. Slang Version Policy

### 5.1. Version Target and Recorded Commit

The workspace targets the Slang that ships in the latest stable LunarG Vulkan SDK. Section 14.5 gives the reason for this target.

The recorded Slang is the Slang of Vulkan SDK 1.4.370.0, whose `slangc -version` prints `2026.23.1`, the tagged release `v2026.23.1`. The Slang of an SDK can also lie past a tag, so `slang-src` records the full commit with its build tag (Section 7.1 of `docs/design/slang-src.md`).

This command prints the Slang version of the installed SDK:

```sh
"$VULKAN_SDK/bin/slangc" -version
```

ARCH-29. An agent MUST record the recorded commit and its build tag only in `slang-src` (SRC-11 of `docs/design/slang-src.md`), and the Vulkan SDK version that CI installs, with its checksums, only in the CI configuration. The check of the installed SDK in CI MUST fail when the Slang of that SDK differs from the recorded Slang. Two copies of one value diverge, and CI tests the dynamic route and the vendored route against one Slang only when the two records name the same one.

No recorded version gates a build. A dynamic build accepts the Slang of any installed SDK, generates the bindings from its headers, and records its build tag in the build information (ARCH-4). A vendored build records the build tag that `slang-src` exports.

ARCH-34. `slang-compiler` MUST check, when it creates a global session, that the build tag of the Slang that the program loaded at run time equals the build tag of the build information of `slang-compiler-sys`, and MUST return an error otherwise. A library of another Slang has layouts and vtables that differ from the bindings, and the dynamic loader can find a library other than the one whose headers the build read. `docs/design/slang-compiler.md` specifies the check.

### 5.2. Moving the Recorded Slang

ARCH-30. An agent that moves the recorded Slang to the Slang of a new Vulkan SDK MUST, in one change, update the SDK version and its checksums in the CI configuration, the recorded commit and build tag of `slang-src` with its manifest version and every exact requirement of it, fix what the new headers break, and run every check, including the vendored CI jobs. Records that disagree on the main branch make CI test two different Slangs or fail on every run (Section 8.2 of `docs/design/slang-compiler-sys.md`).

ARCH-32. An agent that prepares a release after a move of the recorded Slang MUST release `slang-src` at the version that SRC-13 of `docs/design/slang-src.md` gives for the new Slang and release every crate that requires it exactly. The release MUST raise at least the minor number of the shared version. It MUST raise the major number when the move breaks something that the promise of ARCH-41 covers, such as when a public item of `slang-compiler` disappears with a feature of Slang.

The generated bindings are outside that promise, so a change of them alone does not raise the major number. They follow the headers of the Slang that a build links, and a user of the dynamic route can change that Slang without any release of the crates.

Slang is reported to release every one to three weeks. That is background to why the recorded Slang follows the SDK and not each Slang release.

### 5.3. Another Slang Version

ARCH-31. The crates MUST be written and tested against the recorded Slang only. An agent MUST NOT add code that exists only to support another Slang version, and MUST NOT add a setting that relaxes the rule set of the binding generator or the check of ARCH-34. Slang's documentation states that its ABI is not stable (Section 3.7 of `docs/design/slang-compiler-sys.md`), so code for several versions needs tests that no CI job runs, and a relaxed check links declarations that do not match the library.

Another Slang version, from another SDK or from a fork of `slang-src` that the user names in Cargo's `[patch]` table (SRC-22 of `docs/design/slang-src.md`), is best effort. The generator refuses headers that its rule set does not cover (SCS-2 of `docs/design/slang-compiler-sys.md`), and the safe crates can name items that an older Slang lacks. The crate documentation of `slang-compiler-sys` and of `slang-src` states another version as unsupported.

## 6. The `slang-compiler-sys` Crate

### 6.1. Contents

`slang-compiler-sys` contains the build script of Section 4, which generates the bindings into `OUT_DIR` in every build, the inclusion of those bindings, the build information, and its crate-level documentation, with no other hand-written API, as FFI-1 of the coding standard requires. No generated code is in the repository or the published package. Its manifest declares `links = "slang-compiler"` and the one feature `vendored`, and its build script emits every link directive (FFI-2).

The build information `BUILD_INFO` records the build tag of the Slang of the build, its full commit on the vendored route, its linkage, and a full version whose build metadata names the Slang version, such as `1.0.0+slang.2026.23.1.0` (SCS-53 of `docs/design/slang-compiler-sys.md`). The build script also exports the include directory, the library directory, the linkage, and the build tag as `links` metadata, which a later `-sys` crate that builds against the same Slang reads (SCS-54).

The generated code consists of these items:

- Plain C types and constants.
- Enumerations in the form that FFI-10 requires.
- `extern "C-unwind"` functions in the form that FFI-3 and FFI-7 require.
- For each COM-style interface, a `#[repr(C)]` vtable struct, a UUID constant, and thunks.

The generated module carries the lint exception that Section 7.9 of the writing guide defines.

### 6.2. Binding Generator

The binding generator is the published library crate `slang-bindgen`, which parses the Slang headers with libclang for one target and returns the bindings and the list of their C functions as text. The build script of `slang-compiler-sys` runs it in every build, so every build needs libclang, and the build script of `slang-rhi-sys` runs it in every build on the slang-rhi headers (Section 7.8 of `docs/design/slang-compiler-sys.md`). A thin binary of the crate writes the same text into files for the checker of the guard around calls into Slang (SCS-60 of `docs/design/slang-compiler-sys.md`).

The library follows ERR-1 and ERR-2 of the coding standard. Its binary is an application, so those rules do not apply to the binary (Section 1.1 of the coding standard).

ARCH-33. The binding generator MUST produce every generated item of Section 6.1, including each vtable struct, UUID constant, and thunk, from the headers of the Slang that the same build links, because a hand-written vtable or UUID diverges from the headers without any check failing, and Slang reuses vtable slots and renumbers enumerations between releases. COM-4 and COM-9 forbid writing them by hand.

No test compares the bindings with a file, because none is kept. Every build compiles the generated code and its layout assertions, a test references every native symbol of the generated list so that a broken link fails a test, and the safe crate compiles and runs against the generated items (Section 7.6 of `docs/design/slang-compiler-sys.md`).

`docs/design/slang-compiler-sys.md` specifies the generator, the generated code, and the tests.

## 7. The `slang-compiler` Crate

`slang-compiler` wraps the compile and reflection API of Slang: the global session, sessions, module loading, entry points, the composition and linking of component types, target code returned as blobs, diagnostics, and reflection of types, variables, layouts, functions, and entry-point parameters. It follows Section 12 of the coding standard (COM-1 to COM-13).

In particular, one owning interface pointer type holds every interface (COM-1), and every child holds a reference to its parent so that a session cannot be destroyed under its modules (COM-5). Result codes map to the crate's one `Error` type in one place (COM-7, ERR-1), and diagnostics are always collected (COM-8).

ARCH-14. `slang-compiler` MUST NOT depend on wgpu or on any other graphics API crate, because users who only compile and reflect shaders, such as the first example of Section 10, would otherwise build a GPU stack they do not use. Every breaking upgrade of that stack would also become a breaking release of the compiler crate (DEP-3).

`docs/design/slang-compiler.md` specifies the crate and example 1. It answers the questions on thread safety, the file-system and include-path model, compile options, deprecated API, and, for this crate, logs. These decisions of that document shape the crates above it:

- Every wrapper holds the object that Slang created it from, so a module or a linked program keeps its session and global session alive (Section 5.2 of that document).
- No wrapper, builder that holds one, reflection handle, or iterator over them is `Send` or `Sync`, so a program that compiles on several threads creates a global session on each (Section 10 of that document).
- A reentrant call into Slang panics, and a release during a call into Slang waits until the call returns (SLC-28 of that document).
- A call that returns diagnostics returns them with its value on success and in the error on failure (Section 6.8 of that document).
- Compiler options have typed setters for the options of its Section 7.2 and `unsafe` raw setters for every other option. A setting in the options of a session reaches every target, and an option that Slang reads only from the session is an error in the options of a target (Section 7 of that document).
- A loaded module stays loaded for the life of its session, so hot reload creates a new session from the same global session and loads the module again (Section 8.5 of that document).
- A user cannot give a session a custom file system. It is deferred with no milestone assigned (Section 15.22).

When a C++ exception escapes Slang, which the recorded Slang does for types nested past its limit of 128 levels, `slang-compiler` aborts the process instead of returning an error. It writes a message on standard error unless the program builds with `panic = "abort"`. Rust offers no defined way to turn a foreign exception into an error, and a C++ shim that could would make every build need a C++ compiler (Section 11.6 of that document).

A crate above `slang-compiler` that compiles untrusted source and must survive such a shader compiles in a separate process.

## 8. The `slango` Crate

### 8.1. Purpose and Feature Set

`slango` makes calling Slang code from Rust simple, in the way that SlangPy does for Python. SlangPy's portable core consists of kernels generated from Slang reflection and cached per call signature, automatic broadcasting of arguments with an explicit `map()`, a unified tensor type, and automatic differentiation through its call `bwds` (Section 3.14 of `docs/design/slango.md`).

`slango` calls existing compute entry points, which are functions marked `[shader("compute")]`, on the one backend of the build, with bindings built from reflection. M16 adds calls of plain Slang functions through generated kernels, with broadcasting, tensors, and gradients (Section 15.19). M17 adds the optimizer Adam on both backends, and cooperative vectors and `slang.neural` on the backend `rhi` (Section 15.20). `slango` has no library of layers, because a layer is a function of plain Slang (Section 13.12 of `docs/design/slango.md`).

The wrappers of `slang-compiler` stay on the thread that created them, and its reflection handles borrow the program they came from (Section 7). A load of `slango` therefore compiles on the calling thread, copies what the kernels need into a private, owned layout snapshot, and, on the backend `wgpu`, releases every Slang object before it returns.

The public types of `slango` hold the objects of their backend and owned data. From version 0.2, which M10 brings, the types that hold a GPU object are neither `Send` nor `Sync` on either backend, because the objects of slang-rhi are neither (Section 11 of `docs/design/slango.md`). A call sets each parameter by name (Sections 4.1, 7.1, and 9.1 of that design). On the backend `rhi` of M10, a device keeps its global session, each load creates a session of its own that reproduces the device's session, and its modules keep their Slang objects, because slang-rhi generates the code of a pipeline from the session of its program (Section 7.6 of that design).

### 8.2. Runtime Backend

The runtime backend of `slango` is wgpu first, and M10 adds slang-rhi as a second backend behind the opt-in feature `rhi` (Section 15.13). Section 14.4 gives the reason.

ARCH-15. `slango` MUST keep its backend-specific types behind a narrow internal boundary and MUST expose wgpu types only in one clearly separated public module. A later slang-rhi backend then adds code without changing the rest of the public API, while wgpu types that appear throughout the API would make that backend a breaking change everywhere.

This constraint does not ask for a backend trait. With two backends, the features `wgpu` and `rhi` of `slango` exclude each other, so each build compiles the private module of exactly one backend, and `slango` offers no public trait over the backends (SLO-29 and SLO-34 of `docs/design/slango.md`). Section 6 of that design defines the boundary.

### 8.3. Patterns From vulkano

`slango` takes these patterns from vulkano:

- Ownership through `Arc`, with children holding their parents.
- Structs of creation options.
- Validated calls with clearly named unchecked variants.
- Typed shader interfaces generated from reflection.

Section 3.7 of `docs/design/slango.md` confirms the first three, and Section 3.2 of `docs/design/slango-macros.md` confirms the fourth from vulkano-shaders 0.35.0.

ARCH-16. `slango` MUST NOT adopt the `GpuFuture` synchronization model of vulkano, because a maintainer describes it as hard to chain correctly while building an experimental replacement (Section 3.7 of `docs/design/slango.md`). A model that is hard to use correctly in a library leads users to synchronization defects that no test finds.

### 8.4. Call Style

`slango` offers two call styles on one core. The runtime API is driven by reflection. The user loads a module, looks up a compute entry point, sets its arguments by name through a sealed marshalling trait, dispatches it, reads the results back, and receives errors at run time.

Section 5.2 of `docs/design/slango.md` illustrates it.

The crate `slango-macros` provides the second style, a build-time macro that reads a `.slang` file and generates typed Rust functions and structs, in the way vulkano-shaders does for vulkano. Section 14.7 gives the reason for building the runtime style first.

ARCH-17. `slango-macros` MUST generate code that calls the same core of `slango` that the runtime API uses, and MUST NOT generate code that compiles or dispatches shaders by a separate path, because two paths diverge in behaviour. A fix to one leaves the defect in the other.

### 8.5. Shader Target

The backend `wgpu` of `slango` compiles shaders to SPIR-V only, for compute and for rendering. Section 14.9 gives the reason for SPIR-V first. A shader target of that backend configurable per graphics API, such as MSL on macOS, is deferred with no milestone assigned (Section 15.22, Section 17, Q-23), for the reason that Section 1.5 of `docs/design/slango.md` states. The backend `rhi` of M10 compiles to the target that slang-rhi chooses for its device, SPIR-V on Vulkan and DXIL on D3D12 (SLO-37 of that design).

wgpu's SPIR-V reader rejects some valid SPIR-V modules (Section 3.5 of `docs/design/slango.md`). wgpu offers a shader passthrough path, which runs SPIR-V (Section 3.2 of that document) and is reported to cover other targets (Section 16, A-11).

ARCH-18. An agent MUST carry out a spike as the first task of milestone M3. The spike compiles a set of test shaders to SPIR-V and loads them through wgpu on lavapipe.

The agent MUST record what fails in the design document of `slango` before the runtime call API is designed. An API built before the spike can depend on a shader path that wgpu rejects.

### 8.6. wgpu Version

ARCH-19. `slango` MUST use a wgpu major version that the current Slint release supports, because `slang-slint` passes wgpu objects between `slango` and Slint, and two major versions of wgpu in one build have incompatible types.

Slint 1.18 and 1.19 support wgpu 29 and 30 through features named `unstable-wgpu-29` and `unstable-wgpu-30` (Section 3.7 of `docs/design/slango.md`). `slango` uses wgpu 30 (SLO-1 of that document).

wgpu gets a new, incompatible major version often, and `slango` does not follow each one with a major version of its own. The types of wgpu therefore appear in the public API of `slango` only in the module `slango::wgpu_30` behind the opt-in feature `unstable-wgpu-30`, which the promise of ARCH-41 excludes. The promise also excludes the items of `slang-slint` that depend on the version of wgpu, so an incompatible move of wgpu is a minor release (DEP-3 of the coding standard).

## 9. The `slang-slint` Crate

`slang-slint` provides a Slint view backed by a Slang render pipeline, built on `slango`. External GPU content enters Slint through its rendering notifier and its import of wgpu textures, and Slint names the features of that API unstable (Section 3 of `docs/design/slang-slint.md`). Slint is reported to have no public Vulkan hook, and that API is reported to be able to change in minor releases (Section 16, A-14).

`docs/design/slang-slint.md` settles these points:

- A minimal view that hands a texture that `slango` draws to an ordinary Slint `Image` element.
- A device that Slint creates from a configuration that `slang-slint` supplies.
- The licence consequence of depending on Slint (Section 4.2 of that document).

ARCH-20. `slang-slint` MUST support wgpu only, permanently, and MUST pin a narrow range of Slint versions, because its only entry into Slint is the wgpu texture import, and that API is marked unstable, which would otherwise let a release of Slint break the builds of users. The design document of `slang-slint` chooses the range (SLS-1 of that document).

## 10. Examples

The examples are complete programs that also serve as the integration testbed, as TEST-5 of the coding standard requires. This table lists them with the milestone that delivers each one and its automated check.

| Number | Example | Needs | Milestone | Automated check |
| --- | --- | --- | --- | --- |
| 1 | `compile-and-reflect`, a command-line program that compiles Slang source and prints its reflection | Slang, no GPU | M2 | Runs headless in CI |
| 2 | `compute-kernel`, a compute kernel, and a call of a plain differentiable function with broadcasting and its gradients (Sections 8.1 and 15.19) | Slang and any adapter | M3, and M16 for the function | Runs headless in CI on a software adapter, on the backend `rhi` too from M10 (Section 13.7 of `docs/design/slango.md`) |
| 3 | `windowed-renderer`, a windowed renderer with winit and shader hot reload | Slang, a display, and an adapter | M4 | Built in CI on the three platforms and run locally, with its scene drawn offscreen by tests in CI (Section 13.5 of `docs/design/slango.md`), on the backend `rhi` too from M10, while its window stays on wgpu |
| 4 | `shader-playground`, a Slint application with a `slang-slint` view and sliders bound to shader parameters | Slang, a display, and an adapter | M5 | Built in CI and run locally, with its scene drawn offscreen by tests (Section 10 of `docs/design/slang-slint.md`), on the backend `rhi` too from M10, while its window stays on wgpu |
| 5 | `typed-kernel`, a headless compute kernel called through the typed bindings of `slango-macros`, with a generated struct for a Slang structure | Slang at build time and any adapter | M6 | Runs headless in the GPU tier on a software adapter (Section 10 of `docs/design/slango-macros.md`), on the backend `rhi` too from M10 |
| 6 | `path-tracer`, a headless path-tracing demo, which shows the ray tracing of `slango`, renders a fixed scene with progressive accumulation, and writes the image to a PNG file (Section 15.17) | Slang and an adapter whose device of slang-rhi offers acceleration structures, ray tracing pipelines, and ray queries, on the backend `rhi` only, and no window | M14 | A `gpu` test runs it on the backend `rhi` on lavapipe and on WARP in CI, at a small size and sample count, in both of its modes, and checks probe pixels of the PNG file (Section 13.9 of `docs/design/slango.md`) |
| 7 | A renderer with hull, domain, and geometry stages | Not designed | M12, deferred (Section 15.15) | Not designed |
| 8 | A renderer with a mesh shading pipeline | Not designed | M13, deferred (Section 15.16) | Not designed |
| 9 | `fit-function`, a headless program that fits a small network to a function with layers of plain Slang and Adam, and in a second mode with cooperative vectors (Section 15.20) | Slang and any adapter, and for the second mode the backend `rhi` on Vulkan and an adapter with the training of cooperative vectors | M17 | `gpu` tests run it on both backends and check its final loss, on the adapters of CI for the plain mode and in the development container for the cooperative mode (Section 13.12 of `docs/design/slango.md`) |

The shader hot reload of example 3 loads the module again through `slango` for each change of a source file, because a session never reloads a module (Section 7). Each load creates a new global session, and Section 7.2 of `docs/design/slango.md` states why that cost is acceptable.

ARCH-21. An agent MUST give each example at least one automated check, as the table of this section states, because an example that no check builds or runs breaks without notice, and the examples are the testbed of the whole workspace. The windows of examples 3 and 4 run only locally until a headless check of a window is designed (Section 17, Q-24).

## 11. Test Tiers

Tests belong to one of three tiers, selected by the name of the module that holds them. The nextest profiles that select each tier are defined in `docs/design/tooling.md`.

| Tier | Module name | Needs | Runs in CI | Runs locally |
| --- | --- | --- | --- | --- |
| Default | Any name other than `gpu` and `hw_gpu` | No adapter. It may need the Slang shared library, which the build needs anyway | Yes, on Linux, Windows, and macOS | Yes |
| GPU | `gpu` | Any adapter, including a software adapter such as lavapipe or WARP | Yes, on lavapipe, WARP, and hosted Metal (Section 3.8 of `docs/design/slango.md`) | Yes |
| Hardware GPU | `hw_gpu` | A hardware GPU | No | Yes |

ARCH-22. An agent MUST put every test that needs an adapter in a module named `gpu`, or in a module named `hw_gpu` when the test needs a hardware GPU, because the default tier runs everywhere, and a test that needs an adapter fails there. This is the tagging mechanism that TEST-3 of the coding standard asks the design document to define.

ARCH-23. An agent MUST write every test in a `gpu` or `hw_gpu` module so that it fails when it finds no adapter, and MUST NOT write it to skip itself, because a skipped test reports success for a check that never ran. A CI runner that loses its adapter would then pass every GPU test. The first exception is a test of ray tracing, by the owner's decision of 2026-11-28: a test that found an adapter and opened a device MAY skip itself when that device lacks a feature of slang-rhi that the test needs, which is `AccelerationStructure`, `RayTracing`, or `RayQuery`, under ARCH-38. The exception never covers a missing adapter, a device that fails to open, or any other feature, which still fail the test. ARCH-39 makes a second exception, by the owner's decision of 2026-12-08, for the tests of the CUDA device type of M15. ARCH-40 makes a third, by the owner's decision of 2026-12-22, for the tests of cooperative vectors of M17. ARCH-62 makes a fourth, by a decision of the design of M21, for the tests of bindless resources. ARCH-82 proposes a fifth for the tests of M23. ARCH-83 makes a sixth, by the owner's decision of 2026-12-27, for three tests of bindless resources on an old WARP.

Ray tracing is optional on both graphics APIs, so a device without it is a valid device on which the rest of the `gpu` tier must still pass. A call of `slango` that needs ray tracing on such a device returns `ErrorKind::Unsupported` (Section 10 of `docs/design/slango.md`).

ARCH-38. A test that skips under the exception of ARCH-23 MUST print one line that names the test, the missing feature, and the adapter, and MUST fail instead of skipping when the environment variable `SLANG_RUST_REQUIRE_RAY_TRACING` holds `1`. Every CI job that runs tests that can skip under this exception MUST set that variable (TOOL-58 of `docs/design/tooling.md`), because its adapters support ray tracing, so a runner that loses ray tracing fails every such test instead of passing it. Without this rule, a change of a runner image that dropped ray tracing would turn every test of M14 into a skip that reports success.

ARCH-39. A `gpu` test of the CUDA device type of slang-rhi MAY skip itself when slang-rhi lists no CUDA adapter. It MUST then print one line that names the test and says that no CUDA adapter was found, and MUST fail instead of skipping when the environment variable `SLANG_RUST_REQUIRE_CUDA` holds `1`. The exception never covers a CUDA adapter whose device fails to open, or a test of another device type, which still fail. No CI job sets the variable (TOOL-61 of `docs/design/tooling.md`), and a developer sets it on a machine with an NVIDIA adapter, such as the development container.

No hosted runner of CI has an NVIDIA adapter, so a test of the CUDA device can run only on a machine of a developer, by the decisions of Section 15.18. Without the exception, these tests would fail every run of CI, or sit in the tier `hw_gpu`, which needs a recipe of its own on the vendored route, while `test-rhi` already builds them with the features. With it, one recipe runs every test of the backends of slang-rhi, the log of CI shows each skip, and the variable turns a lost adapter into a failure where the tests are meant to run. The owner accepted this exception on 2026-12-08, which is decision 3 of Section 15.18.

ARCH-40. A `gpu` test of cooperative vectors MAY skip itself when it opened a device that does not offer cooperative vectors, or not their training where the test needs it. It MUST then print one line that names the test, the missing part, and the adapter, and MUST fail instead of skipping when the environment variable `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` holds `1`. The exception never covers a missing adapter, a device that fails to open, or a test that checks a refusal, which still fail. No CI job sets the variable (TOOL-62 of `docs/design/tooling.md`), and a developer sets it on a machine whose adapter offers the feature, such as the development container.

slang-rhi reports no cooperative vectors on lavapipe or, by a reading, on D3D12 without NVAPI (Section 3.3 of `docs/design/slang-rhi.md`), so the hosted runners cannot run these tests, as they cannot run those of ARCH-39. This is decision 4 of Section 15.19.

ARCH-62. A `gpu` test of bindless resources MAY skip itself when it opened a device that does not offer them. It MUST then print one line that names the test, the missing feature, and the adapter, and MUST fail instead of skipping when the environment variable `SLANG_RUST_REQUIRE_BINDLESS` holds `1`, because a lost feature would otherwise pass unseen. The exception never covers a missing adapter, a device that fails to open, or a test of the refusal that a device without the feature gives, which still fail. A CI job sets the variable only where its adapter is known to offer the feature (Section 7.4 of `docs/design/tooling.md`).

This exception is a decision of the design of M21 (Section 15.27). Vulkan and D3D12 devices without the feature are valid devices, on which the rest of the `gpu` tier must still pass.

ARCH-82. A `gpu` test of spheres, linear swept spheres, or opacity micromaps MAY skip itself when it opened a Vulkan or D3D12 device that lacks one of these three features that the test needs. It MUST then print the line of ARCH-38. `SLANG_RUST_REQUIRE_RAY_TRACING` does not turn this skip into a failure, because lavapipe offers none of the three features and no Vulkan device of the development container offers spheres.

Neither reason applies to a CUDA device with OptiX, which offers all three features, so a test there MUST fail when a feature is missing and the variable holds `1`.

The exception of ARCH-82 never covers a missing adapter, a device that fails to open, a device without the features that ARCH-23 names, or a test of the refusal for the missing feature itself. A test of a refusal that only a device with the feature can reach MAY skip on a device without it. The owner has yet to confirm the exception (RHQ-66 of `docs/design/slang-rhi.md`).

ARCH-83. The three `gpu` tests that WKB-4 of `docs/design/slang-rhi.md` names MAY skip themselves on a WARP with that defect, because its closest-hit and miss shaders read zeros through handles. The test MUST read the version of the `d3d10warp.dll` that its process has loaded, and MUST print one line that names the test, the reason, and that version. It skips in these cases only:

- The version is one of the NuGet package `Microsoft.Direct3D.WARP`, such as `1.0.13`, and is below 1.0.14, the release that has the fix.
- The version is one of Windows, whose numbers cannot be compared with those of the package, and its build is at most 26100. Only `10.0.26100.33648` was tested.

On a newer build of Windows, and when the version cannot be read or has another form, the test MUST run, so that a WARP without the defect gets tested. `SLANG_RUST_REQUIRE_BINDLESS` and `SLANG_RUST_REQUIRE_RAY_TRACING` do not turn this skip into a failure, because the Windows job of CI sets both and its WARP has the defect. The exception covers no other test.

Each crate has one integration-test binary, as TEST-10 of the coding standard requires. This illustration shows where the tiers sit in that layout. The suite name is a placeholder:

```text
crates/slango/tests/<suite>/main.rs      declares the modules
crates/slango/tests/<suite>/gpu.rs       tests that need any adapter
crates/slango/tests/<suite>/hw_gpu.rs    tests that need a hardware GPU
```

The root `main.rs` also starts with crate-level documentation, as the row of `missing_docs` in Section 4.5 of the coding standard requires.

## 12. Platform Support

This table states the support tier of each platform.

| Platform | Graphics API in tests | Tier | Tested where |
| --- | --- | --- | --- |
| Linux x86_64 | Vulkan | Primary. Developed and fully tested | The development container, on an NVIDIA RTX 4070 and on lavapipe, and CI, which runs every check, the default test tier, and the GPU tier on lavapipe |
| Windows x86_64 | D3D12 through WARP | Supported as far as CI proves | CI only, which runs Clippy, the doctests, the default test tier, and the GPU tier on WARP |
| macOS arm64 | Metal on the hosted runner | Supported as far as CI proves | CI only, which runs Clippy, the doctests, the default test tier, and the GPU tier on hosted Metal |
| Every other 64-bit target | None | Allowed, untested, and unsupported | Nowhere |

CI installs the Vulkan SDK version that its configuration records on all three platforms, and its Slang on Windows and macOS is the same build as on Linux (Section 3.6 of `docs/design/slang-compiler-sys.md`). One CI job on each platform also builds and tests the vendored route (SCS-62 of that document). On each runner, the GPU tier uses SPIR-V as the only shader target (Section 3.8 of `docs/design/slango.md`).

The crates of slang-rhi have narrower platforms than this table: `slang-rhi-sys` builds on Linux with the GNU C library with the Vulkan backend and on x86_64 Windows with the Microsoft toolchain with the D3D12 backend, where a program provides `dxcompiler.dll` at run time, and macOS has no slang-rhi (Section 7 of `docs/design/slang-rhi-sys.md`). Their shaders are SPIR-V on Vulkan and DXIL on D3D12, which slang-rhi chooses for the device. On both platforms, the opt-in features `cuda`, `optix`, and `cpu` of M15 add the CUDA device type, with OptiX, and the CPU device type, whose code is PTX and a host-callable library (Section 15.18). CI tests the CPU device on Linux and Windows, and the CUDA device is tested only in the development container, on its NVIDIA RTX 4070 (ARCH-39).

The tested targets are x86_64 Linux, x86_64 Windows with the Microsoft toolchain, and aarch64 and x86_64 macOS, of which CI only type-checks x86_64 macOS with Clippy (Section 6 of `docs/design/slang-compiler-sys.md`).

ARCH-37. A build MUST NOT stop because its target is not one of the tested targets. The build script of `slang-compiler-sys` MUST state an untested target as untested and unsupported, in a warning and in its build information (SCS-65 of `docs/design/slang-compiler-sys.md`). A build MUST stop for its target only where a correct build is impossible, and MUST name the reason: a target whose pointer width is not 64, and on the vendored route a cross-compilation or a target without a link rule for its C++ runtime library (SCS-66 and SCS-43 of that document). The owner decided that untested platforms are allowed, because a refusal blocks a user whose build would work, while the statement keeps the support honest.

`slang-compiler-sys` stops a target whose pointer width is not 64, because on 32-bit Windows the Slang headers give one method another calling convention and every struct that holds a pointer another layout. Every crate that depends on it inherits that stop. The dynamic route is never refused for the platform.

## 13. Publishing

The workspace is published on crates.io in the releases of this table. The examples set `publish = false` and are never published. Every other member that a release does not publish also sets `publish = false` until the release that publishes it, so Cargo refuses to publish it (TOOL-35 of `docs/design/tooling.md`).

| Release | Milestone | Crates | Condition |
| --- | --- | --- | --- |
| First | M8 | `slang-bindgen`, `slang-src`, `slang-glslang-sys`, `slang-compiler-sys`, `slang-compiler`, `slango`, `slango-codegen`, and `slango-macros` | The rework of M7, the forward-compatibility pass of `slango`, and the publishing prerequisites of M8 are done |
| Second | M11 | The eight crates of the first release, with the versions of `slango`, `slango-codegen`, and `slango-macros` that carry the feature `rhi`, and the new `slang-rhi-sys`, `slang-rhi`, and `slang-slint`, all at `0.2.0-alpha.1` (Section 9.10 of `docs/design/tooling.md`) | M10 has added the opt-in `rhi` backend to `slango` |
| Third | None, after M18 | The eleven crates of the second release, at `1.0.0` (Section 9.11 of `docs/design/tooling.md`) | M14 to M18 are done, and no question of a review of the public API is open |
| Fourth | None, with the implemented parts of M19 to M23 | The eleven crates of the third release, at `1.1.0` (Section 9.12 of `docs/design/tooling.md`) | The owner has accepted the exception to ARCH-41 for descriptor handles |

The first release holds the crates whose shape the rework of M7 settles, together with `slango` and its two macro crates, whose default backend stays wgpu. `slang-slint` is not in it. A published version locks in its public API and its build behaviour, so every change that would break them comes before the release that publishes them (Section 15.23).

The owner accepts one exception to that order, a breaking version 0.2 of `slango` if the `rhi` backend of M10 needs one (Section 15.11). M10 breaks the API of `slango`, so the second release raises the minor number of every crate, which marks a break below version 1.0 (Section 9.10.1 of `docs/design/tooling.md`).

ARCH-41. From `1.0.0` on, every release MUST keep the promise of Semantic Versioning for the documented public API of every crate, safe and unsafe functions alike, and for the names and meanings of its Cargo features. The crate-level documentation of each crate MUST state the promise with the exclusions that apply to that crate. The promise excludes these parts, which a minor release can change incompatibly:

| Excluded part | Reason |
| --- | --- |
| The generated bindings of `slang-compiler-sys` and `slang-rhi-sys`, also where another crate re-exports them | They follow the headers of the Slang that a build links, which the user chooses |
| Every `as_raw`, `from_raw`, and `into_raw`, and every other public item that takes or returns a raw type, such as `OptionName::new` of `slang-compiler` and `loader` of `slang-glslang-sys` | Their signatures name types of the generated bindings |
| The text that `slang-bindgen` and `slango-codegen` generate, apart from the generated items that the documentation of `shader!` describes | The text changes with Slang and with the hidden interface of `slango` |
| Every item with `#[doc(hidden)]` | The crates share them with each other only |
| The value of `all()` and of a complement, such as `!flags`, of every flag type of `slang-rhi` and `slango`, such as `TextureUsage` | A minor release can add a flag, which both values then hold |
| Every Cargo feature whose name starts with `unstable-`, and the items behind it, such as the module `slango::wgpu_30` behind `unstable-wgpu-30` | wgpu releases major versions more often than the crates can (Section 8.6) |
| Every item of `slang-slint` whose signature names a type of wgpu or of Slint's unstable wgpu API, which is `wgpu_configuration`, and the version of wgpu that `slang_slint::device` accepts | They change with the version of wgpu, and Slint does not keep its wgpu API stable (A-14) |

The promise covers every other hand-written item of a `-sys` crate, such as `BUILD_INFO`, and the functions and types through which a program calls the two generators. TOOL-37 of `docs/design/tooling.md` derives the version of a release from the promise.

A minor or patch release MAY refuse input that an earlier release accepted when that input let a program reach memory it must not reach, or gave wrong results without an error. The rule covers no other refusal. The documentation of each crate that takes input through a function or a macro that the promise covers MUST state the rule. The owner decided it on 2026-12-29, because `1.1.0` refuses some shaders that `1.0.0` ran, most of which could reach memory out of bounds or get wrong values without an error. Without the rule, a safe function would stay unsound, or keep giving wrong results, until the next major release.

ARCH-41 has one exception, for descriptor handles in the release `1.1.0`. That release can stop a program written for `1.0.0` from compiling, or make its calls fail, when its Slang code has a `DescriptorHandle`. `1.0.0` took such a handle for a `uint2`, and `1.1.0` treats it as a handle:

- `shader!` generates a field of a handle type of `slango` where it generated a `[u32; 2]`. With the feature `wgpu`, it generates no struct that holds a handle, and no kernel that reads a resource through one or uses a buffer of such a struct (SLM-50 to SLM-54 of `docs/design/slango-macros.md`).
- `slang-rhi` and `slango` refuse a handle given as plain numbers when the shader reads a resource through a handle, and refuse such a shader on a device without bindless resources (RHI-87 and RHI-88 of `docs/design/slang-rhi.md`, SLO-117 of `docs/design/slango.md`).

The owner accepted this exception on 2026-12-29, because `slang-rhi` and `slango` had no call in `1.0.0` that creates a descriptor handle, so a program could not get one from them. The exception covers only descriptor handles, and no later release.

On 2026-11-15, every planned crate name above was free on crates.io in both its hyphen and its underscore form.

Each crate of the workspace has the licence of its kind, as this table shows. The licences are SPDX licence expressions.

| Kind | Crates | Licence |
| --- | --- | --- |
| A `-sys` or `-src` crate, which binds or builds Slang or a part of the Slang tree | `slang-compiler-sys`, `slang-src`, `slang-glslang-sys`, and `slang-rhi-sys` | `Apache-2.0 WITH LLVM-exception` |
| The Slint view | `slang-slint` | `GPL-3.0-or-later` |
| Every other crate | `slang-compiler`, `slango`, `slango-codegen`, `slango-macros`, the binding generator `slang-bindgen`, `slang-rhi`, and the unpublished examples package | `MIT OR Apache-2.0` |

ARCH-36. Every crate MUST carry the licence that the table assigns to its kind, and a new crate MUST take that licence when it is created.

The owner wants the crates usable under permissive licences before they are published. A `-sys` or `-src` crate takes the licence of Slang, whose code it binds or builds, and every other crate takes the dual licence that is the convention of the Rust ecosystem.

`slang-slint` stays under the GNU General Public License (GPL), because it depends on Slint under `GPL-3.0-only`. The example `shader-playground` links Slint as well, so the program built from it is under version 3 of the GPL only, whatever the licence of the examples' source (Section 4.2 of `docs/design/slang-slint.md`). `docs/design/tooling.md` defines where each licence text is kept and the licence policy for dependencies.

Publishing readiness means complete publication metadata, the text of its licence in each published package, a release procedure, hosted documentation, and checks for breaking changes with cargo-semver-checks. `docs/design/tooling.md` specifies these, and M0 and M8 delivered them.

docs.rs is not supported. CI builds the documentation of every published crate and hosts it outside docs.rs, such as on GitHub Pages, and the documentation link of each crate's manifest points there. The reason is that every build of `slang-compiler-sys` after M7 generates its bindings with libclang and either clones Slang over the network or links an installed Slang, and docs.rs builds without network access. Section 9.4 of `docs/design/tooling.md` gives the source and the hosted site.

Milestone M0 set up the metadata so that it is checked from the start. The check for breaking changes came after the first release in M8, because cargo-semver-checks needs a published version to compare with (TOOL-39 of `docs/design/tooling.md`).

ARCH-24. An agent MUST NOT publish a crate to crates.io without the owner's explicit go-ahead, because a published version cannot be deleted, only yanked, so a mistaken release stays visible to every user.

## 14. Decisions and Rationale

This section is non-normative. It records each decision between alternatives, the alternatives considered, and the reason.

### 14.1. Generated Vtables

The bindings reach the COM-style interfaces through `#[repr(C)]` vtable structs, UUID constants, and thunks that the binding generator in this repository produces. The alternatives were vtables written by hand, a C shim compiled at build time that flattens the interfaces into plain C functions, and the experimental vtable generation of bindgen.

Hand-written vtables have to be checked by hand against every Slang release, and the one existing third-party binding, which writes its vtables by hand, has a reported soundness issue in which objects crash when they outlive their session [SLANG-RS-26]. A C shim would need a C++ toolchain on every user's machine on the default route, which the dynamic route exists to avoid.

bindgen's vtable generation was reported to be experimental when this decision was made, and Section 4.2 of `docs/rust-references.md` records the same gap. A generator in this repository gives exact vtables, and its rule set turns every declaration of a new Slang into a reviewed decision.

### 14.2. Bindings Generated in Every Build

The build script of `slang-compiler-sys` generates the bindings in every build, from the headers of the Slang that the build links, and no generated file is kept in the repository or the package. The alternatives were bindings generated once for one Slang and checked in, which was the earlier decision, and bindings generated at release time and shipped only in the published package.

The owner decided that a build accepts the Slang of any installed SDK and that a user can select another Slang commit. Slang reuses vtable slots and renumbers enumerations between releases, so bindings of one Slang compiled against the library of another are wrong without any error. Only bindings generated from the headers of the linked Slang stay sound when the Slang varies, and they make the run-time check of ARCH-34 the only version check that a build needs.

The cost is that every user needs libclang at build time, the generator's dependencies compile on every user's machine, and docs.rs, which has neither Slang nor libclang, cannot build the documentation. docs.rs is not supported for that reason (Section 13). The earlier decision avoided these costs and paid with a gate that refused every Slang but one.

### 14.3. Separate Raw and Safe Crates

The raw bindings live in `slang-compiler-sys`, separate from the safe crate `slang-compiler`. The alternative was one crate with private raw bindings.

The separate `-sys` crate changes only when Slang changes. It is the one package that carries `links = "slang-compiler"`, which stops two copies of the native library from entering one build (FFI-2). Every decision about ownership, lifetimes, and errors stays in the safe crate (FFI-1), and users who need raw access can depend on the `-sys` crate without the safe API.

### 14.4. wgpu as the Default Backend, slang-rhi as an Opt-In Backend

`slango` uses wgpu as its first backend. slang-rhi publishes no binaries in its tree, declares no version, and needs a C++20 build with CMake (Section 3.1 of `docs/design/slang-rhi-sys.md`). When M3 began, binding it would have put a C++ build on every user's machine, which the default route avoided.

Slint accepts wgpu textures directly (Section 3.4 of `docs/design/slang-slint.md`), so a wgpu backend serves `slang-slint` without any bridge. A slang-rhi backend would add targets that wgpu does not offer, which include CUDA, the CPU, and OptiX (Section 3.4 of `docs/design/slang-rhi-sys.md`). That is why ARCH-15 keeps a later slang-rhi backend possible without building an abstraction now.

The owner decided to add slang-rhi as a second backend of `slango` behind the opt-in Cargo feature `rhi`, with wgpu kept as the default backend (Section 15.13). The owner's goals include ray tracing, render pipelines with hull, domain, and geometry stages, mesh shading, and cooperative vectors. wgpu 30 cannot run a kernel with cooperative vectors (Section 3.15 of `docs/design/slango.md`). It is reported to offer no tessellation or geometry stage, and to offer ray tracing pipelines and mesh shaders only as experimental features (Section 16, A-22).

slang-rhi covers ray tracing pipelines, ray queries, mesh shading, and cooperative vectors on at least one of its device backends (Section 3.4 of `docs/design/slang-rhi-sys.md`). Its headers name no hull, domain, or geometry stage (Section 16, A-29). It is a submodule of the Slang tree that the Vulkan SDK does not ship, so every build that uses it builds slang-rhi from source with a C++ toolchain (Section 3.1 of `docs/design/slang-rhi-sys.md`).

wgpu stays the default so that default builds stay fast and small unless the user opts in. A default build links the Slang of an installed Vulkan SDK and builds neither Slang nor slang-rhi from source (Section 15.10), while a user who needs the new pipeline kinds opts into the native build of slang-rhi. Because `rhi` adds a backend and leaves the default as it is, `slango` can ship in the first release before the slang-rhi crates exist (Section 15.23).

wgpu also stays because `slang-slint` needs it and a wgpu backend keeps compute kernels and vertex plus fragment pipelines free of unsafe code. The new pipeline kinds exist on the slang-rhi backend only, and the wgpu backend reports them as unsupported (Section 15.13).

### 14.5. The Vulkan SDK's Slang as the Version Target

The workspace targets the Slang in the latest stable Vulkan SDK, not the latest Slang release. The alternative was to follow Slang's own releases.

Slang's ABI is not stable, as its documentation states (Section 3.7 of `docs/design/slang-compiler-sys.md`), and Slang is reported to release every one to three weeks. Following each release would make nearly every Slang release a breaking release of `slang-compiler-sys`.

The SDK ships Slang with its headers, its shared library, and a pkg-config file, so the default route needs one installation besides libclang. Because the SDK's Slang is a commit past a tag, `slang-src` records the commit and its build tag, and the CI configuration records the SDK version.

### 14.6. Two Routes, a Cloned Source Tree, and No Prebuilt Download

Slang comes from an installed SDK, linked dynamically by default, or from a static build of a source tree that `slang-src` obtains, selected by the Cargo feature `vendored`, and nothing else. The alternatives were a prebuilt download in the build script, a search of system locations, building from source by default, and a source tree that the user always supplies.

A prebuilt download runs a binary that nobody built from reviewed source, and official release archives are reported to contain no static libraries, which rules out a prebuilt static download in any case. Building from source by default would require a long native build and a C++ toolchain of every user, so the owner made it opt-in, with the dynamic route as the fast and small default. A search of other locations would find libraries that nobody chose.

A vendored build obtains its source by itself, so that it is visible as a feature in a manifest and needs no source tree from the user. `slang-src` clones by full commit hash, which identifies the content that git verifies, over HTTPS only, in one crate that is the only network access of the workspace (ARCH-35). It has no environment variable of its own, and a user who needs another commit patches in a fork of `slang-src` (Section 4.3). The clone lives in the shared folder, so every later build in the same target directory needs no network access.

### 14.7. Runtime Call API Before the Build-Time Macro

`slango` first offers the runtime API driven by reflection, and `slango-macros` follows in M6. The alternative was to start with the macro.

The macro generates code that calls the runtime core (ARCH-17), so the core has to exist first, and the examples are the best way to decide its shape. The runtime API also serves shaders known only at run time, such as the shaders of the hot-reload example.

### 14.8. Compute Before Rendering

The first `slango` milestone covers compute kernels, and rendering follows. The alternative was to start with rendering, or to do both at once.

Compute kernels run headless, so the milestone is tested on lavapipe in CI, which keeps every milestone up to M3 headless. Compute also needs fewer GPU concepts than a render pipeline, and it is the core of what SlangPy offers (Section 8.1).

### 14.9. SPIR-V First

The first `slango` milestone compiles to SPIR-V only. The alternative was a configurable shader target from the start.

Vulkan on Linux is the primary platform, lavapipe runs SPIR-V, and one target keeps the spike of ARCH-18 small. wgpu rejects some valid SPIR-V modules, so the spike measures that risk before the API depends on it. Section 3.5 of `docs/design/slango.md` lists what it rejects. Rendering keeps SPIR-V as the only target, and the configurable target is deferred (Section 8.5).

## 15. Roadmap

### 15.1. Milestone Rules

ARCH-25. An agent MUST NOT start work on the code of a milestone before the design document that the milestone requires exists, because work without a design cannot be reviewed against one. Writing that document, when it does not exist yet, is the first task of the milestone (ARCH-3).

The agent MUST NOT report a milestone complete until its exit criteria hold, because a milestone reported complete with failing checks or stale documents misleads the agent that starts the next one.

The exit criteria of every milestone include every check passing and every affected document updated, including this document. When a milestone's design document confirms an assumption of Section 16 or answers a question of Section 17, the same change removes that row and records the answer in that design document.

From M7 on, each milestone opens with its own design round, which writes or revises the design documents that the milestone names. The owner's decisions that bind a milestone are stated in its subsection, and its design round works within them.

Several milestones replace requirements of this document that the code satisfies today. Those requirements stay in force until the milestone that names them, and the first task of that milestone rewrites them together with the sections that hold them.

### 15.2. Summary

| Milestone | Delivers | Depends on | Design document before any code |
| --- | --- | --- | --- |
| M0 | Tooling and skeleton | The container image, which provides every tool | `docs/design/tooling.md` |
| M1 | Binding generator and `slang-compiler-sys` | M0 | `docs/design/slang-compiler-sys.md` |
| M2 | `slang-compiler` and example 1, without the custom file system | M1 | `docs/design/slang-compiler.md` |
| M3 | `slango` compute kernels and example 2 | M2 | `docs/design/slango.md` |
| M4 | `slango` rendering and example 3, without the configurable shader target | M3 | The rendering design in `docs/design/slango.md` |
| M5 | `slang-slint` and example 4 | M4 | `docs/design/slang-slint.md` |
| M6 | `slango-macros`, `slango-codegen`, and example 5 | M3 | `docs/design/slango-macros.md` |
| M7 | Rework of the native crates: `slang-bindgen`, `slang-src`, `slang-glslang-sys`, and `slang-compiler-sys` with the opt-in feature `vendored` | M6 | `docs/design/slang-compiler-sys.md`, revised, and `docs/design/slang-src.md` and `docs/design/slang-glslang-sys.md`, new |
| M8 | Forward-compatibility pass of `slango` and the first release | M7 | The publishing sections of `docs/design/tooling.md` and `docs/design/slango.md`, revised |
| M9 | `slang-rhi-sys`, `slang-rhi`, and additive reflection in `slang-compiler` | M7 | `docs/design/slang-rhi-sys.md` and `docs/design/slang-rhi.md`, new, and `docs/design/slang-compiler-sys.md`, `docs/design/slang-compiler.md`, and `docs/design/slang-src.md`, revised |
| M10 | The opt-in `rhi` backend of `slango`, with wgpu kept as the default backend | M9 | `docs/design/slango.md`, `docs/design/slango-macros.md`, `docs/design/slang-slint.md`, `docs/design/slang-rhi.md`, `docs/design/slang-rhi-sys.md`, and `docs/design/tooling.md`, revised |
| M11 | The second release | M10 | The release procedure in `docs/design/tooling.md` |
| M12 | Render pipelines with hull, domain, and geometry stages, and example 7, deferred on 2026-11-22 (Section 15.15) | M10, and slang-rhi with tessellation on Vulkan and D3D12 | A design in `docs/design/slango.md` |
| M13 | Mesh shading pipelines and example 8, deferred on 2026-11-28 (Section 15.16) | M10 | A design in `docs/design/slango.md` |
| M14 | Ray tracing and example 6 | M9, M10 | A design in `docs/design/slango.md` |
| M15 | The opt-in slang-rhi backends CUDA with OptiX, and CPU | M14 | Designs in `docs/design/slang-rhi-sys.md`, `docs/design/slang-rhi.md`, and `docs/design/slango.md`, with revisions of `docs/design/slang-src.md`, `docs/design/slang-compiler.md`, and `docs/design/tooling.md` |
| M16 | Generated kernels with broadcasting, automatic differentiation, and tensors, and the new cases of example 2 | M9, M10 | A design in `docs/design/slango.md` |
| M17 | Neural primitives and example 9 | M16 | Designs in `docs/design/slango.md` and `docs/design/slang-rhi.md` |
| M18 | Typed bindings of `slango-macros` for ray tracing pipelines | M14 | `docs/design/slango-macros.md`, revised |
| M19 | Link sessions of `slango`, which link the Slang modules of a program's user at run time (Section 15.26) | M10, M14, M18 | `docs/design/slango.md` and `docs/design/slango-macros.md`, revised |
| M20 | Textures of every shape but one-dimensional and multisample ones, with mip levels, high dynamic range formats, and writes from a shader (Section 15.24) | M10, M14 | Designs in `docs/design/slang-rhi.md` and `docs/design/slango.md`, with revisions of `docs/design/slang-rhi-sys.md` and `docs/design/slango-macros.md` |
| M21 | Bindless resources on the backend `rhi` (Section 15.27) | M10, M14, M18 | `docs/design/slang-rhi.md`, `docs/design/slango.md`, and `docs/design/slango-macros.md`, revised |
| M22 | Fences, indirect commands, timestamps, read-back without a wait, and debug groups in `slang-rhi`, the batch of `slango`, and the generated methods of `slango-macros` for batches and indirect dispatches (Section 15.25) | M10, M14 | `docs/design/slang-rhi.md`, `docs/design/slang-rhi-sys.md`, `docs/design/slango.md`, and `docs/design/slango-macros.md`, revised |
| M23 | Spheres, linear swept spheres, and opacity micromaps (Section 15.28) | M14, M15, M18 | `docs/design/slang-rhi-sys.md`, `docs/design/slang-rhi.md`, `docs/design/slango.md`, and `docs/design/slango-macros.md`, revised |

### 15.3. M0: Tooling and Skeleton

- Deliverables: the contents of `docs/design/tooling.md`. They include the deletion of the abandoned sketch in `crates/slang-compiler-sys` and an empty and documented skeleton crate so that every tool has something to check. They also include the workspace lint configuration, `clippy.toml`, `deny.toml`, the nextest configuration, the `just` recipes for the Rust checks, the licence file, `README.md`, the CI workflow, and the publication metadata, so that it is checked from the start.

  The recipes for typos, taplo, cargo machete, Miri, cargo hack, and cargo llvm-cov are part of M0, and the recipe that runs actionlint arrives with the first workflow. The check for breaking changes is not part of M0 and arrives in M8 (Section 15.11).
- Depends on: the container image defined in the repository slang-rs-env, which provides every tool that M0 needs.
- Design document, which exists before any code of the milestone: `docs/design/tooling.md`.
- Exit criteria: `just check` passes with the Rust checks, Miri, and the checks of typos, taplo, actionlint, and cargo machete included, and the CI workflow passes on Linux, Windows, and macOS, including the jobs for the feature combinations and the MSRV. The coverage job is part of M1. No example exists yet.

  `AGENTS.md`, Section 4.1 of the coding standard, and `README.md` describe the new state.

### 15.4. M1: Binding Generator and `slang-compiler-sys`

- Deliverables: the binding generator, the checked-in bindings, the two tests of TEST-8, and the build script with the dynamic route first and the static route second. They also include a smoke test that creates a global session and reads the Slang version string, the installation of the pinned Vulkan SDK in every CI job, and the CI job that measures test coverage.
- Depends on: M0.
- Design document, which exists before any code of the milestone: `docs/design/slang-compiler-sys.md`, which also covers the binding generator.
- Exit criteria: every check passes, including the two binding tests and the smoke test in the default tier. The smoke test passes on both routes in the development container.

  CI does not build the static route on every pull request, and a recipe verifies it locally (Section 12 of `docs/design/slang-compiler-sys.md`). No example exists yet.

  `AGENTS.md`, `README.md` with how to obtain Slang, and this document are updated. Section 4.4 of the coding standard is updated if the lints that fire on the generated module differ from its list.

### 15.5. M2: `slang-compiler`

- Deliverables: the safe API of Section 7 and example 1. The custom file system of Section 8 of `docs/design/slang-compiler.md` is not a deliverable (Section 15.22).
- Depends on: M1.
- Design document, which exists before any code of the milestone: `docs/design/slang-compiler.md`.
- Exit criteria: every check passes, and example 1 runs headless in CI. `AGENTS.md`, `README.md`, and this document are updated.

### 15.6. M3: `slango` Compute Kernels

- Deliverables: the SPIR-V spike of ARCH-18, the runtime call API for existing compute entry points (Section 8.1), buffers, reading results back, and example 2 without its broadcasting case and differentiable function, which arrive with those features in a later milestone.
- Depends on: M2.
- Design document, which exists before any code of the milestone: `docs/design/slango.md`.
- Exit criteria: every check passes, including the GPU tier in CI on lavapipe, WARP, and hosted Metal, and example 2 runs headless on lavapipe in CI. The design document of `slango` records the results of the spike. `AGENTS.md`, `README.md`, and this document are updated.

### 15.7. M4: `slango` Rendering

- Deliverables: render pipelines built from Slang entry points and example 3. A shader target configurable per backend is not a deliverable (Section 8.5).
- Depends on: M3.
- Design document, which exists before any code of the milestone: the rendering design in `docs/design/slango.md`, whose Section 1.4 lists its sections.
- Exit criteria: every check passes, example 3 builds in CI, and it runs locally. `AGENTS.md`, `README.md`, and this document are updated.

### 15.8. M5: `slang-slint`

- Deliverables: the Slint view of Section 9 and example 4.
- Depends on: M4.
- Design document, which exists before any code of the milestone: `docs/design/slang-slint.md`.
- Exit criteria: every check passes, example 4 builds in CI, and it runs locally. `AGENTS.md`, `README.md`, and this document are updated.

### 15.9. M6: `slango-macros`

- Deliverables: the build-time macro of Section 8.4, which generates typed Rust functions and structs, its generator crate `slango-codegen`, and example 5.
- Depends on: M3, whose runtime core the generated code calls. The roadmap places M6 after M5.
- Design document, which exists before any code of the milestone: `docs/design/slango-macros.md`.
- Exit criteria: every check passes, including the tests that Section 10 of `docs/design/slango-macros.md` names. `AGENTS.md`, `README.md`, and this document are updated.

### 15.10. M7: Rework of the Native Crates

- Deliverables: these changes to `slang-compiler-sys`, the binding generator, and `slang-compiler`, and two new crates:
  - The binding generator as the published library crate `slang-bindgen` and a build dependency of `slang-compiler-sys`.
  - Bindings that the build script of `slang-compiler-sys` generates with libclang in every build. The checked-in bindings and the checked-in list of C functions leave the repository.
  - The new crate `slang-src`, which obtains the Slang source tree with a shallow clone of the recorded Slang commit and exports its path to the build scripts of the crates that depend on it.
  - The new crate `slang-glslang-sys`, which builds slang-glslang and holds the in-process loader that hands it to Slang.
  - The opt-in Cargo feature `vendored` of `slang-compiler-sys`, off by default, which every crate between a user and `slang-compiler-sys` forwards. With it, the build script builds Slang from the tree of `slang-src` and links it statically, and `slang-compiler` installs the loader of `slang-glslang-sys` when it creates a global session. Without it, the build script links the Slang of an installed Vulkan SDK dynamically.
  - The constant of `slang-compiler-sys` with the build information, and the run-time check that the loaded Slang is the Slang of the build's own record.
  - The shared folder in the Cargo target directory, which keeps the clone and the built libraries for every profile and every host and target unit of a project, and its documentation in the crate-level documentation of `slang-src`.
  - A warning and a field of the build information on a target that is not tested, instead of a refusal.
  - Recipes that pass an explicit list of Cargo features instead of `--all-features`, which would force a vendored build.
  - One CI job per operating system that builds and tests `vendored`.

  Slang's CMake build builds slang-glslang only as a module that Slang loads at run time. A C++ test linked it into a statically linked Slang through `IGlobalSession::setSharedLibraryLoader`, and that Slang emitted optimized SPIR-V with no diagnostic, so the design starts from such a loader. The Rust side of the loader is a deliverable of M7, and its tests answer Q-32 (Section 17).
- Owner decisions that bind it:
  - Every build generates the bindings with libclang in the build script, from the headers of the Slang that it links, and no package contains pregenerated bindings.
  - The binding generator is published as its own crate, `slang-bindgen`, a build dependency of `slang-compiler-sys` and later of `slang-rhi-sys`.
  - `slang-src` only obtains the Slang source tree and exports its path. It is the one place for network access, and `slang-compiler-sys`, `slang-glslang-sys`, and later `slang-rhi-sys` build from that one tree.
  - `slang-src` always clones, and it has no environment variable of its own. There is no local source directory and no variable that selects a commit.
  - `slang-glslang-sys` builds slang-glslang, which consists of glslang, SPIRV-Tools, and Slang's glue code. A statically built `slang-compiler` depends on it and installs its loader when it creates a global session, so a vendored build emits optimized SPIR-V.
  - `vendored` is an opt-in Cargo feature, off by default, and no environment variable selects the linkage. Dynamic linking keeps default builds fast and small.
  - No pin gates a build. A dynamic build accepts the Slang of any installed Vulkan SDK, generates the bindings from its headers, and records the real version. This is best effort, because the safe crates are written and tested against one Slang version and document any other version as unsupported.
  - The recorded Slang commit lives only in `slang-src`. The manifest version of `slang-src` carries the Slang version as pre-release identifiers, by deliberate abuse of the notation, for example `1.0.0-slang.2026.23.1.0.g2cce5d213`. The design fixes the spelling of the identifiers (SRC-13 of `docs/design/slang-src.md`).
  - `slang-compiler-sys` has a plain manifest version. It exposes a constant with the build information, which names the real Slang version or commit and whether Slang is linked statically or dynamically.
  - The Slang loaded at run time must be the Slang that the bindings were generated from, and the check compares it with the build's own record.
  - The dynamic CI jobs install a pinned Vulkan SDK version, recorded in the CI configuration. The commit of `slang-src` is the commit of the Slang in that SDK, and a check fails when the two differ, so that the crates are tested against one Slang.
  - A user who wants another Slang commit uses Cargo's `[patch]` table with a fork of `slang-src` that records it. The crates offer no other mechanism, and another commit is best effort.
  - By default, `slang-src` keeps the clone, and the native crates keep their built libraries, in one shared folder inside the Cargo target directory of the build, so that the host and target units, such as a procedural macro and the program, and every profile of one project clone once and build Slang once. `cargo clean` removes it. The crate-level documentation of `slang-src` MUST document it (SRC-20 of `docs/design/slang-src.md`).
  - Untested and unsupported platforms are allowed. The build states that the platform is untested and unsupported and does not stop for it.
  - The recipes of this repository and most CI jobs build the default, which links dynamically. One dedicated CI job per operating system builds and tests `vendored`.
- Choices of the design within these decisions:
  - Without network access and without a clone in the shared folder, a vendored build fails with an error that says that a build without `vendored` links an installed Vulkan SDK and needs no network access. It honours `CARGO_NET_OFFLINE` and never falls back silently, and git stops a transfer that stays below 1000 bytes per second for 60 seconds (SRC-8 of `docs/design/slang-src.md`).
  - The build tag of the tree is always the recorded build tag, so the clone fetches no tags.
  - The build script finds the shared folder from the nearest ancestor of `OUT_DIR` that holds Cargo's file `CACHEDIR.TAG`, with a rule for the directory of the target triple under `--target`, and uses `OUT_DIR` when it finds none, which is correct and loses only the sharing (SRC-23 of `docs/design/slang-src.md`).
  - Each entry of the shared folder is created once under a file lock and renamed into place when complete, and a stamp file with an old modification time makes Cargo rebuild an entry that was removed.
  - The statement on an untested target is a warning of the build script, which Cargo shows when the build fails, and a field of the build information. A build stops only where a correct build is impossible: a target whose pointer width is not 64, and on the vendored route a cross-compilation or a target without a link rule for its C++ runtime library (ARCH-37).
  - The pre-release identifier of `slang-src` uses numeric identifiers separated by dots, so that versions order correctly, and the crates that depend on `slang-src` require an exact version.
- Replaces: the requirements on the binding generator, the static route, the pin, `DOCS_RS`, and the supported targets with ARCH-26 to ARCH-35 and ARCH-37, together with Sections 4, 5, 6, 12, 14.2, 14.6, 18, 19.1, and 19.2 of this document, and ARCH-1 with the diagram of Section 3.2, which gains `slang-bindgen`, `slang-src`, and `slang-glslang-sys`. The design also rewrites ARCH-4 and ARCH-5 where the feature changes how Slang is obtained. Outside this document, it replaces SYS-5, SYS-6, SYS-7, TEST-8, and COM-9 of the coding standard, SCS-5, SCS-14, SCS-16 to SCS-18, SCS-20, SCS-22 to SCS-25, SCS-27, SCS-29, SCS-36, SCS-38, SCS-42, and SCS-49 of `docs/design/slang-compiler-sys.md`, and Hard Rule 7 of `AGENTS.md`.
- Depends on: M6.
- Design document, which exists before any code of the milestone: `docs/design/slang-compiler-sys.md`, revised, which also covers `slang-bindgen`, and `docs/design/slang-src.md` and `docs/design/slang-glslang-sys.md`, new (ARCH-3). The CI job is specified in `docs/design/tooling.md`.
- Exit criteria: every check passes, including the vendored CI job on Linux, Windows, and macOS. Git tracks no generated bindings, the recipes still link the Slang of the Vulkan SDK, and the crate-level documentation of `slang-src` documents the shared folder. `AGENTS.md`, `README.md`, the coding standard, `docs/design/tooling.md`, and this document are updated.

### 15.11. M8: Forward Compatibility of `slango` and the First Release

- Deliverables:
  - The forward-compatibility pass of `slango` that the owner decided, as listed below.
  - The publishing prerequisites: a release procedure, the recipe `check-semver` with its CI job, and a review of the public API of each crate of the release against the coding standard.
  - The hosted documentation of each crate of the release, built in CI.
  - The first release, after the owner's go-ahead (ARCH-24).
- Owner decisions that bind it:
  - The first release holds `slang-bindgen`, `slang-src`, `slang-glslang-sys`, `slang-compiler-sys`, `slang-compiler`, `slango`, `slango-codegen`, and `slango-macros`, and not `slang-slint`. It follows as soon as the rework of M7 and the publishing prerequisites are done.
  - Before the release, `slango` gets a small forward-compatibility pass, so that the feature `rhi` of M10 is additive where that is cheap. The wgpu backend moves behind a default Cargo feature `wgpu`, and a check confirms that the option structs and enumerations are `#[non_exhaustive]`. The access to raw wgpu objects is in the module `slango::wgpu_30`, behind a feature of its own (SLO-31 of `docs/design/slango.md`).
  - No slang-rhi spike precedes the release. The owner accepts a breaking version 0.2 of `slango` if the `rhi` backend later needs one, for example if slang-rhi objects are not thread-safe while the public types of `slango` are `Send` and `Sync`.
  - docs.rs is not supported. CI builds the documentation and hosts it elsewhere, such as on GitHub Pages, and the documentation link of each crate points there.
  - Nothing is published without the owner's explicit go-ahead.
  - The crates of the release are published under the licences that Section 13 assigns (ARCH-36).
  - The public API ships as it is after the review of the public API. The first two releases are alphas, and `1.0.0` is the first release that is not (Section 9.11 of `docs/design/tooling.md`).
- Replaces: the docs.rs requirements of `docs/design/tooling.md`, and the statement of `docs/design/slango.md` that the crate has exactly one Cargo feature, `vendored` (SLO-27).
- Depends on: M7.
- Design document, which exists before any code of the milestone: the publishing sections of `docs/design/tooling.md`, revised, and `docs/design/slango.md`, revised for the forward-compatibility pass.
- Exit criteria: every check passes, including the check for breaking changes against the release. The documentation link of each released crate leads to its hosted documentation, and the owner has approved the release. `AGENTS.md`, `README.md`, and this document are updated.

### 15.12. M9: `slang-rhi-sys`, `slang-rhi`, and Additive Reflection

- Deliverables:
  - The crate `slang-rhi-sys`, with raw bindings that `slang-bindgen`, extended to the slang-rhi headers, generates in its build script, and a build script that builds slang-rhi from the Slang tree that `slang-src` obtains.
  - The crate `slang-rhi`, with safe wrappers over `slang-rhi-sys`.
  - Additive reflection in `slang-compiler`: functions found by name, function modifiers such as `Differentiable`, function attributes, specialization with argument types, generics, and the metadata of cooperative types (Section 9.6 of `docs/design/slang-compiler.md`).

  The CMake build of slang-rhi downloads its dependencies when it configures by default. On Linux with the Vulkan backend, the build script of `slang-rhi-sys` turns every download off or redirects it to the Slang tree (Section 5.2 of `docs/design/slang-rhi-sys.md`), and the build for x86_64 Windows with the D3D12 backend does the same (Section 7.3 of that design). macOS has no slang-rhi in M9, because its Metal backend does not compile with the metal-cpp of the Slang tree (Section 7.4 of that design).
- Owner decisions that bind it:
  - `slang-bindgen` is a build dependency of `slang-rhi-sys`, as it is of `slang-compiler-sys`, and `slang-rhi-sys` builds slang-rhi from the one Slang tree of `slang-src`.
  - The Vulkan, D3D12, and Metal device backends of slang-rhi are built by default on their platforms. CUDA with OptiX, and the CPU, are opt-in Cargo features, which M15 delivers.
  - On 2026-11-18, after the test of Windows and macOS, the owner decided that slang-rhi is supported on Windows with the D3D12 backend, built offline with no download, NVAPI, or Agility SDK, with the vendored Slang built with DXIL support and `dxcompiler.dll` provided by the user's program at run time. slang-rhi stays unsupported on macOS, and the project asks Slang upstream to update its submodule `external/metal-cpp`. Section 4.1 of `docs/design/slang-rhi-sys.md` states these decisions, and its Sections 7.3 and 7.4 the design that follows from them.
  - On 2026-11-17, the owner decided that `slang-rhi-sys` always uses the vendored Slang, so that the feature `rhi` of `slango` implies `vendored`, which answered Q-39. The owner also decided that M9 delivers `slang-rhi-sys` on Linux with the Vulkan backend first, that a code step tests the builds of Windows and macOS with their downloads off before any download is designed, and that the safe crate wraps the compute path in M9 while the raw bindings cover the whole API wherever the generator can produce them soundly. Section 4.1 of `docs/design/slang-rhi-sys.md` states these decisions.
- Code steps, in this order, each on its own branch with its own CI run. The first two remove the largest uncertainty, and the second brings the result of Windows and macOS to the owner early:
  1. The build of slang-rhi: `external/slang-rhi` in the required submodules with the clone entry of SRC-25 of `docs/design/slang-src.md`, the crate `slang-rhi-sys` with its wrapper build and its entry of the shared folder on Linux and no bindings yet, the recipes `check-rhi` and `test-rhi`, and the steps of the CI job `vendored` for them (TOOL-52 of `docs/design/tooling.md`). It confirms the wrapper build of Section 5 of `docs/design/slang-rhi-sys.md`.
  2. The test of Windows and macOS of Section 7.2 of `docs/design/slang-rhi-sys.md`, on a branch whose result does not reach `main`, with the result brought to the owner.
  3. The generator on the slang-rhi headers (Section 7.8 of `docs/design/slang-compiler-sys.md`), the rule set `SLANG_RHI`, the bindings of `slang-rhi-sys`, and its symbol, ABI probe, smoke, and `gpu` tests.
  4. The additive reflection and the two accessors of Sections 9.6 and 9.7 of `docs/design/slang-compiler.md`. This step depends on no other step and can run beside the first three.
  5. The safe crate `slang-rhi` with its `gpu` tests on lavapipe, and the new rule CONC-8, which that step adds to the coding standard (Section 7 of `docs/design/slang-rhi.md`).
  6. The build for Windows with D3D12 of Section 7.3 of `docs/design/slang-rhi-sys.md`: the ABI probe extended to the Microsoft ABI, which settles the former assumption SA-19 of `docs/design/slang-compiler-sys.md`, on the order of overloads, before any binding is emitted for that ABI (SCS-73 of that design), the DXIL support of the vendored Slang on Windows (SCS-82 of that design), the wrapper build with D3D12 and the lookup of the Microsoft compiler, the redirection of WinPixEventRuntime (RSYS-18), the tests of both crates on a D3D12 device, and the steps of `check-rhi` and `test-rhi` in the CI job `vendored` on Windows. It comes after the safe crate, because SA-19 concerns only bindings for the Microsoft ABI, which no earlier step needs, and the safe crate then runs on Windows without a change of its design.
  7. The crate documentation, the crate READMEs, and the documents that the exit criteria name.
- Replaces: ARCH-1 and the diagram of Section 3.2, which gain the two crates in a second diagram, and Section 3.3 with the list of crates in Hard Rule 7 of `AGENTS.md` that may hold unsafe code. Its design confirms A-15, A-16, A-19, and A-20, corrects A-21, whose unsettled part is A-29 (Section 16), and answers Q-39 and Q-35 (Section 17).
- Depends on: M7, whose `slang-bindgen` and `slang-src` it builds on. The roadmap places M9 after M8.
- Design document, which exists before any code of the milestone: `docs/design/slang-rhi-sys.md` and `docs/design/slang-rhi.md`, new, `docs/design/slang-compiler-sys.md`, revised for the generator, `docs/design/slang-compiler.md`, revised for reflection, and `docs/design/slang-src.md`, revised for the new required submodule.
- Exit criteria: every check passes, including the tests of both new crates in the GPU tier on lavapipe in the CI job `vendored` on Linux and on a D3D12 device on WARP in that job on Windows (Section 9 of `docs/design/slang-rhi-sys.md`, Section 10 of `docs/design/slang-rhi.md`). The former assumption SA-19 of `docs/design/slang-compiler-sys.md` is settled (SCS-73 of that design), and the entry REQ-1 of `docs/upstream-reports.md` is in the list. `AGENTS.md`, `README.md`, and this document are updated.

### 15.13. M10: The Opt-In slang-rhi Backend of `slango`

- Deliverables:
  - The slang-rhi backend of `slango` behind the opt-in Cargo feature `rhi`, at parity with the wgpu backend for compute kernels and vertex plus fragment pipelines.
  - `slango-macros` and `slango-codegen` reworked for the `rhi` backend.
  - The five existing examples on both backends.

  The slang-rhi backend compiles to the target that slang-rhi chooses for each device backend, SPIR-V on Vulkan and DXIL on D3D12 (SLO-37 of `docs/design/slango.md`), which answers Q-36.
- Owner decisions that bind it:
  - wgpu stays the default backend, behind the default feature `wgpu` of M8, and slang-rhi is opt-in through the feature `rhi`. M10 adds a backend and does not switch the default.
  - The wgpu backend keeps compute kernels and vertex plus fragment pipelines, stays free of unsafe code, and reports an unsupported error for every other pipeline kind.
  - `slang-slint` stays on wgpu. A Slint view shows compute output and vertex plus fragment output only, so ARCH-20 stays.
  - A breaking version 0.2 of `slango` is accepted if the `rhi` backend needs one (Section 15.11).
  - On 2026-11-18, the owner decided six more points, which Section 4.6 of `docs/design/slango.md` states:
    - The public types of `slango` that hold a GPU object lose `Send` and `Sync` on both backends in version 0.2.
    - The generated code of `slango-macros` loads precompiled SPIR-V on wgpu and compiles the embedded Slang source on slang-rhi.
    - Compute parity comes before rendering within M10.
    - The scenes of the two windowed examples draw offscreen on slang-rhi in the tests, while their windows stay on wgpu.
    - The features `wgpu` and `rhi` of `slango` exclude each other.
    - Each load on slang-rhi creates its own Slang session.
- Code steps, in this order, each on its own branch with its own CI run, and each merged when it is verified. The compute phase comes before the rendering phase. Each step adds the commands of TOOL-53 of `docs/design/tooling.md` that its own work makes pass, and the tests of what a later step adds skip the backend `rhi` until that step (Section 13.7 of `docs/design/slango.md`):
  1. The version 0.2 boundary of `slango`, on wgpu alone and with no feature `rhi` yet:
     - The shared modules and the private backend module of wgpu, with the crate root that still gates on the feature `wgpu` alone with the message of M8 (SLO-34 of `docs/design/slango.md`), and the change of SIMP-2 in the coding standard.
     - The loss of `Send` and `Sync` with the marker field, the `compile_fail` doctests in `slango` and `slang-slint`, and the compile-time assertions in `slango-macros`, the removal of the `gpu` tests that dispatch and draw from several threads, including `gpu/render/sharing.rs`, and the rule CONC-9 in the coding standard (SLO-17).
     - The check of one buffer bound read-only and read-write (SLO-44), and the row stride of matrices with `ENCODING_VERSION` 3 (SLO-46).
     - The features `wgpu`, the default, and `vendored` of the examples package, with `slango` without default features, the optional dependencies of the windowed programs, and `required-features`, and the second command of `check-features` for the examples package (TOOL-48).

     It builds no slang-rhi.
  2. The compute phase of `slang-rhi`: `create_slang_session` with `CompileSession`, the objects of constant buffers and parameter blocks, and the limits of a device (RHI-22, RHI-29, and RHI-30 of `docs/design/slang-rhi.md`), with the test of RHA-8.
  3. Compute on the backend `rhi` of `slango`:
     - The feature `rhi` with the optional dependency on `slang-rhi`, and `publish = false` on `slango`, `slango-codegen`, and `slango-macros` with their removal from `release_packages` (TOOL-54).
     - The crate root that compiles exactly one backend with the message of SLO-29 for neither or both (SLO-28 and SLO-29), and the exclusion of `rhi` in `check-features` (TOOL-48).
     - The backend module of `rhi` with its crate-private `Module`, the device, the load in a session of its own, the kernels, buffers, the call, the kind `Unsupported` for rendering until step 6 and for precompiled loads until step 4, and the mapping of errors (SLO-33 and SLO-36 to SLO-40, and SLO-42).
     - The `ffi` tests of the walk on the layouts of the backend, and the commands of TOOL-53 for `slango`, whose tests of rendering and of precompiled loads skip the backend `rhi` (SLO-43).
     - The check of the thread group in `create_compute_pipeline` of `slang-rhi` with two more limits of a device (RHI-7 and RHI-29), the parameters of the entry point that are resources or blocks, and the derivation of the features of `doc-site` from `cargo metadata` (TOOL-41). These were not in the first plan of the step.
  4. The macro on the backend `rhi`: the helper macros, the embedded sources with `load_embedded`, the imported modules in the order of their imports, and the packed struct layouts with the check of their field offsets (SLM-24 to SLM-26 of `docs/design/slango-macros.md`), with the rule of the coding standard for the helper macros. It also adds the feature `rhi` of the examples package, the module of `gpu` tests of the generated code in the examples package, and the commands of TOOL-53 for the examples package, whose tests of the scenes skip the backend `rhi`, so that `compute-kernel` and `typed-kernel` run on the backend `rhi`.
  5. The rendering phase of `slang-rhi`: textures, samplers, render pipelines, render passes, and the reading of textures (RHI-23 to RHI-28 of `docs/design/slang-rhi.md`).
  6. Rendering on the backend `rhi` of `slango`, with these parts:
     - Textures with their zeroed creation, samplers, render pipelines with their checks of semantics and streams, and the draw (SLO-41, SLO-45, and Sections 8.3 and 9.7 of `docs/design/slango.md`).
     - A vertex buffer in place of the vertex index for the positions in the shader of `shader-playground` and in the shader of the one `gpu` render test.
     - The scene of `shader-playground` drawn into a texture of its own on the backend `rhi`, and no skip of the backend `rhi` in the tests of rendering, of the conventions, and of both scenes.
     - A stream over zeros of stride 0 for each vertex attribute that the shader declares and does not use, with the stride 0 in `slang-rhi` (RHI-26).
     - A key of the merge of the bindings of the two stages that each backend chooses.
     - A second compile to SPIR-V on D3D12 that reads which vertex inputs are used.
     - The refusal of a vertex attribute without a semantic at load (Sections 6.1, 7.6, and 7.7 of `docs/design/slango.md`).
  7. The crate documentation of `slango`, `slango-macros`, `slango-codegen`, `slang-slint`, and `slang-rhi`, with the migration of Section 17.6 of `docs/design/slango.md`, the crate READMEs, and the documents that the exit criteria name.
- Replaces: ARCH-15 with Section 8.2, the parts of Sections 3.3, 8.1, 8.5, and 8.6 that assume wgpu is the only backend, and SLO-17 of `docs/design/slango.md`. ARCH-19 then binds the wgpu feature. The design answers Q-36 (Section 17).
- Depends on: M9.
- Design document, which exists before any code of the milestone: `docs/design/slango.md`, `docs/design/slango-macros.md`, and `docs/design/slang-slint.md`, revised, and `docs/design/slang-rhi.md`, `docs/design/slang-rhi-sys.md`, and `docs/design/tooling.md`, revised for the additions that the backend needs.
- Exit criteria: every check passes, including the GPU tier on the backend `wgpu` on lavapipe, WARP, and hosted Metal, and on the backend `rhi` on lavapipe in the CI job `vendored` on Linux and on WARP in that job on Windows (Section 13.7 of `docs/design/slango.md`). `compute-kernel` and `typed-kernel` run on both backends, the scenes of `windowed-renderer` and `shader-playground` draw offscreen on both backends in their `gpu` tests while their windows stay on wgpu, and `compile-and-reflect`, which creates no device, runs unchanged. A build of `slango` with its default features builds no slang-rhi, and a build with both backend features stops with the error of SLO-29 of `docs/design/slango.md`. `AGENTS.md`, `README.md`, and this document are updated.

### 15.14. M11: The Second Release

- Deliverables: the second release, of `slang-rhi-sys`, `slang-rhi`, `slang-slint`, and the versions of `slango`, `slango-codegen`, and `slango-macros` that carry the feature `rhi`, together with new versions of the other five crates of the first release, with their hosted documentation and the check for breaking changes extended to `slang-slint`, after the owner's go-ahead (ARCH-24). The release returns `slango`, `slango-codegen`, and `slango-macros` to `release_packages` and removes their `publish = false`, which M10 set (Section 9.10.2 of `docs/design/tooling.md`). `slang-rhi-sys` and `slang-rhi` stay outside the check for breaking changes, because they build only on the vendored route (Section 9.10.5 of that design).
- Owner decisions that bind it: the second release follows once M10 has added the opt-in `rhi` backend to `slango`, and nothing is published without the owner's explicit go-ahead. On 2026-11-19, the owner decided four more points, which Section 9.10.1 of `docs/design/tooling.md` records: the release holds all eleven crates, its version reflects the breaking changes of M10 by Semantic Versioning, the crate documentation of `slang-rhi-sys` states its third-party code with no licence text added, and the review of the public API covers the new crates and the changes of M10.
- Code steps, in this order, each on its own branch with its own CI run, which Section 9.10.7 of `docs/design/tooling.md` specifies with who performs each:
  1. The review of the public API of the new crates, of the changes of M10, and of the additions of M9 to `slang-compiler` and `slang-bindgen`, with its fixes.
  2. The preparation of the release: the crates, manifests, and versions, the workflow change for the hosted documentation with its test on a branch that does not reach `main`, the exclusion of `slang-slint` from the check for breaking changes until it is published, and the statement of the third-party code of `slang-rhi-sys` with the verified licence of CMakeRC.
  3. The release, by the procedure of Section 9.6 of that design, with the publish by the owner.
  4. The change that follows the release.
- Depends on: M10.
- Design document, which exists before any code of the milestone: the release procedure in `docs/design/tooling.md`, extended to these crates in its Section 9.10.
- Exit criteria: every check passes, including the check for breaking changes with `slang-slint` after the change that follows the release. The documentation link of each released crate leads to its hosted documentation, and the owner has approved the release. `AGENTS.md`, `README.md`, and this document are updated.

### 15.15. M12: Hull, Domain, and Geometry Stages

- Deliverables: render pipelines with hull, domain, and geometry stages on the slang-rhi backend, and example 7.
- Owner decisions that bind it: the new stages exist on the slang-rhi backend only, and the wgpu backend reports them as unsupported. A Slint view does not show them.
- Deferral: on 2026-11-22, the owner deferred all of M12 until slang-rhi supports tessellation on Vulkan and D3D12. A probe of that day found that slang-rhi cannot create a render pipeline with a hull and a domain stage on Vulkan, through two defects, and that its D3D12 backend does not translate the topology of patches, by a third (RKB-10 to RKB-12 of `docs/design/slang-rhi.md`). The owner chose the deferral over two other options, to deliver the geometry stage now and defer tessellation, or to patch slang-rhi in the project's build.

  The design round of M12, when it resumes, starts from these facts of the probe:
  - A pipeline of a vertex, a geometry, and a fragment stage works on Vulkan through the raw bindings of `slang-rhi-sys`, and slang-rhi reports no capability or feature for the new stages (Section 3 of `docs/design/slang-rhi.md`).
  - The recorded Slang compiles vertex, hull, domain, geometry, and fragment entry points, linked into one program, to SPIR-V with correct execution modes. DXIL was not tested, because the probe ran on Linux.
  - Slang's reflection reports the stages `Hull`, `Domain`, and `Geometry` and their varying parameters. It does not report the number of control points, the patch constant function, the partitioning, the output topology, or `maxvertexcount`, and `slang.h` has no function of entry point reflection for them. `InputPatch` and `OutputPatch` reflect with no type kind.
  - Slang's tree holds a test of a known defect, `tests/current-bugs/spirv-hull-sv_tessfactor-float4-cast-crash.slang`, in which an `SV_TessFactor` of a vector type crashes the emission of SPIR-V. The probe did not reproduce it.
- Depends on: M10, and slang-rhi with tessellation on Vulkan and D3D12. The roadmap placed M12 after M11 until the deferral.
- Design document, which exists before any code of the milestone: a design in `docs/design/slango.md`.
- Exit criteria: every check passes, including the tests of the new stages on the adapters that the design names and the automated check of example 7 (ARCH-21). `AGENTS.md`, `README.md`, and this document are updated.

### 15.16. M13: Mesh Shading

- Deliverables: mesh shading pipelines on the slang-rhi backend, and example 8.
- Owner decisions that bind it: mesh shading exists on the slang-rhi backend only, and the wgpu backend reports it as unsupported. A Slint view does not show it.
- Deferral: on 2026-11-28, the owner deferred M13 because it has a lower priority, and chose M14 as the next milestone. No defect of Slang or slang-rhi blocks M13.
- Depends on: M10. The roadmap placed M13 after M11 until the deferral.
- Design document, which exists before any code of the milestone: a design in `docs/design/slango.md`.
- Exit criteria: every check passes, including the tests of mesh shading on the adapters that the design names and the automated check of example 8 (ARCH-21). `AGENTS.md`, `README.md`, and this document are updated.

### 15.17. M14: Ray Tracing

- Deliverables: these parts on the slang-rhi backend, with any support for hardware ray tracing that `slang-compiler-sys` and `slang-compiler` still lack:
  - Acceleration structures: bottom-level structures of triangle geometry, top-level structures of instances, and their update, refit, and compaction.
  - Procedural geometry: bottom-level structures of axis-aligned bounding boxes, with intersection shaders.
  - Ray tracing pipelines with shader tables, hit groups, and callable shaders.
  - Ray queries from compute kernels.

  Example 6, the path-tracing demo, shows them.
- Owner decisions that bind it:
  - On 2026-11-28, the owner decided five points. This section is their one place, and other documents cite them by number:
    1. A program names each hit group, with its closest-hit, any-hit, and intersection entry points, in Rust through a builder of the ray tracing pipeline, which mirrors the hit group descriptor of slang-rhi, because Slang offers no reflection of hit groups (Section 3.12 of `docs/design/slango.md`). This confirms A-23.
    2. Example 6 is a headless path tracer of a fixed scene with progressive accumulation. It writes the image to a PNG file and has an automated check (ARCH-21). It needs no window on the slang-rhi backend.
    3. M14 covers bottom-level structures of triangles and of axis-aligned bounding boxes with intersection shaders, top-level structures of instances, their update, refit, and compaction, ray tracing pipelines with shader tables, hit groups, and callable shaders, and ray queries from compute kernels. Ray tracing exists on the slang-rhi backend only. The wgpu backend returns `ErrorKind::Unsupported` for it, and `slang-slint` does not show it.
    4. The tests of ray tracing sit in the `gpu` tier and run on lavapipe in CI on Linux, on WARP in CI on Windows, and locally on the NVIDIA RTX 4070 and on lavapipe. A probe on the hosted Windows runner decides whether its built-in WARP offers ray tracing. Otherwise the Windows job downloads the NuGet package `Microsoft.Direct3D.WARP`, verifies its checksum, and puts its `d3d10warp.dll` beside the test binaries, never in the repository or a package. The probe found that the built-in WARP offers ray tracing, so the Windows job downloads nothing (TOOL-57 of `docs/design/tooling.md`).
    5. A test of ray tracing skips when its device lacks the feature of slang-rhi that it needs, which is the narrow exception to ARCH-23 that ARCH-38 makes visible. A call of `slango` that needs ray tracing on such a device returns `ErrorKind::Unsupported`.
  - Later on 2026-11-28, after a review of the design, the owner decided five further points, which are decisions 6 to 10 of Section 4.8 of `docs/design/slango.md`. Among them, example 6 does not refit, and the maximum recursion of a ray tracing pipeline passes unchecked, a departure from the default of Hard Rule 7 of `AGENTS.md` that RHI-38 of `docs/design/slang-rhi.md` states.
- Code steps, in this order, each on its own branch with its own CI run, and each merged when it is verified:
  1. The probe of WARP on the hosted Windows runner, on an experiment branch that is never merged, as the platform test of M9 was (Section 7.6 of `docs/design/tooling.md`). By its result, which that section records, step 3 adds no download of WARP (TOOL-57).
  2. The C++ wrapper functions of the generator for the two placeholder methods that ray tracing needs, `ICommandEncoder::buildAccelerationStructure` and `IAccelerationStructure::getHandle`, with the output for the Slang headers unchanged byte for byte (SCS-83 and SCS-84 of `docs/design/slang-compiler-sys.md`, RSYS-19 of `docs/design/slang-rhi-sys.md`), and the variable of TOOL-58 in CI. The step sets the variable because its call test of the wrappers is the first test that can skip under ARCH-38, which requires the variable in every CI job that runs such a test.
  3. The acceleration structures of `slang-rhi`: the features of a device, the usages of a build input, the creation, build, update, copy, and compaction of acceleration structures, the record of an instance, the binding of a top-level structure in a compute pass for ray queries, and the clones of its bottom-level structures that a top-level structure keeps (RHI-31 to RHI-37 of `docs/design/slang-rhi.md`), with the helper of the test binary of `slang-rhi` for the skips of ARCH-38 (RHI-41), because step 2 adds that of `slang-rhi-sys`.
  4. The ray tracing pipelines of `slang-rhi`: pipelines with hit groups, shader tables, and the ray tracing pass (RHI-38 to RHI-40 of that design).
  5. The acceleration structures of `slango` and the ray queries of a kernel, with `ErrorKind::Unsupported` on the backend `wgpu` (SLO-47 to SLO-51 of `docs/design/slango.md`).
  6. The ray tracing pipelines of `slango`: the builder with its hit groups, the shader table of a pipeline, and the dispatch of rays with parameters set by name (SLO-52 to SLO-55 of that design).
  7. Example 6 with its `gpu` test, the crate documentation of `slango`, `slang-rhi`, and `slang-rhi-sys`, the crate READMEs, and the documents that the exit criteria name, which close the milestone (SLO-57 of that design).

  The tests of ray tracing follow RHI-41 of `docs/design/slang-rhi.md` in steps 2 to 4, for `slang-rhi-sys` and `slang-rhi`, and SLO-56 of `docs/design/slango.md` in steps 5 to 7, for `slango` and the examples. Hard Rules 13 and 14 of `AGENTS.md` bind every step. Where a step needs a design pattern that `docs/rust-coding-standards.md` does not cover, such as the hand-written record of an instance with packed fields, the clones that a top-level structure keeps of its bottom-level structures, or the C++ wrapper functions, the step consults `docs/rust-references.md` and extends the standard in the same change. A defect of slang-rhi that a step meets is recorded in Section 3.1 of `docs/design/slang-rhi.md` and not guarded against.
- Depends on: M9 and M10. The roadmap places M14 after M11, while M12 and M13 are deferred (Sections 15.15 and 15.16).
- Design document, which exists before any code of the milestone: Sections 3.12, 4.8, 5.6, 6.6, 7.8, 8.4, 9.8, 9.9, 13.8, and 13.9 of `docs/design/slango.md`, which also design example 6, Section 11.5 of `docs/design/slang-rhi.md`, Section 6.5 of `docs/design/slang-rhi-sys.md`, Section 7.9 of `docs/design/slang-compiler-sys.md`, and Section 7.6 with TOOL-57 to TOOL-59 of `docs/design/tooling.md`, within ARCH-23 and ARCH-38 of this document.
- Exit criteria: every check passes, including the tests of ray tracing on the adapters that the design names and the automated check of example 6 (ARCH-21). No test of ray tracing skips in CI (ARCH-38). `AGENTS.md`, `README.md`, and this document are updated.

### 15.18. M15: The CUDA and CPU Backends

- Deliverables: the opt-in device backends of slang-rhi for CUDA with OptiX and for the CPU, as Cargo features of `slang-rhi-sys`, `slang-rhi`, and `slango`, on Linux with the GNU C library and on x86_64 Windows. OptiX runs the ray tracing pipelines of M14 on CUDA, and CUDA has no ray queries. Example 6 stays on Vulkan and D3D12 (Section 13.10 of `docs/design/slango.md`).
- Owner decisions that bind it:
  - On 2026-12-08, the owner decided four points. This section is their one place, and other documents cite them by number:
    1. Three opt-in Cargo features, all off by default: `cuda`, `optix`, which implies `cuda`, and `cpu`, on `slang-rhi-sys`, `slang-rhi`, and `slango`, where each implies `rhi`. Vulkan and D3D12 stay the device backends of the platforms. The crate documentation states the licence of the OptiX headers and what a program that enables `optix` takes on. Section 3.6 of `docs/design/slang-rhi-sys.md` states the terms of that licence, and RSYS-22 of that document what the crate documentation says. A program passes the path of the OptiX headers at run time. Ray tracing on a CUDA device needs `optix`.
    2. `slang-src` always clones `external/optix-dev`, so it has twelve required submodules and a new clone entry. Only a build with `optix` compiles any of its headers.
    3. The tests of the CUDA device sit in the `gpu` tier under ARCH-39, rather than in the tier `hw_gpu`. Each skips with one line when slang-rhi lists no CUDA adapter, and fails instead when `SLANG_RUST_REQUIRE_CUDA` holds `1`, which a developer sets for local runs on the NVIDIA RTX 4070 of the development container. CI builds these tests and never sets the variable (TOOL-61 of `docs/design/tooling.md`).
    4. The CI job `vendored` compiles and lints the feature `optix` on its hosted runners. That build compiles against the OptiX headers and distributes nothing (TOOL-60). The hosted documentation is built without `optix`, so no published build touches the OptiX headers, and the crate documentation names the feature in its text (Section 7.7 of `docs/design/tooling.md`).
  - Within these decisions, the design makes these choices, each stated with its reason in the section that its item names:
    - The directory of the OptiX headers is an option of the device, which `slang-rhi` passes to NVRTC through the Slang option `DownstreamArgs`, and which `slango` forwards. No crate embeds a path of the build (RHI-44 of `docs/design/slang-rhi.md`).
    - A CUDA device needs the NVIDIA driver and the CUDA toolkit at run time, and a CPU device `g++` on Linux or a Visual Studio that Slang finds on Windows. No crate downloads slang-llvm, which Hard Rule 7 of `AGENTS.md` would forbid as a binary download (Section 11.6.2 of that design).
    - A limit that slang-rhi gives as 0 is a limit that the device does not report, and `DeviceInfo` returns `None` for it (RHI-45 of that design).
    - `slango` chooses the device type through `DeviceType` in `DeviceOptions`, with `Platform` as its default, and returns `ErrorKind::Unsupported` for what a device type does not offer (SLO-59 and SLO-60 of `docs/design/slango.md`).
    - On PTX and host-callable, the walk of `slango` takes every binding as used (SLO-61 of that design), and a `bool` of one byte is supported (SLO-62).
    - The instance record follows the device type, and a CUDA device waits for the builds before it reads their handles (RHI-47 of `docs/design/slang-rhi.md`).
    - CI builds the three features on Linux and Windows and runs the tests of the CPU device there (TOOL-60 of `docs/design/tooling.md`).
    - The defects that the probe met are recorded and not guarded against, under Hard Rule 14 of `AGENTS.md`. Those that the recorded Slang still has are RKB-15 and RKB-17 of `docs/design/slang-rhi.md`, each with its entry in `docs/upstream-reports.md`.
- Code steps, in this order, each on its own branch with its own CI run, and each merged when it is verified:
  1. The twelfth required submodule `external/optix-dev` of `slang-src` and its new clone entry (Section 3.4 of `docs/design/slang-src.md`).
  2. `CompileTarget::Ptx`, `CompileTarget::ShaderHostCallable`, and `CompilerOptions::downstream_args` of `slang-compiler` (SLC-42 and SLC-43 of `docs/design/slang-compiler.md`), which are additive.
  3. The features of `slang-rhi-sys` with the options of its wrapper project, its entry key, and its crate documentation (RSYS-20 to RSYS-22 of `docs/design/slang-rhi-sys.md`), and the commands of TOOL-60 for `slang-rhi-sys` and `slang-rhi`. These commands pass the features in the form `slang-rhi-sys/<feature>`, because `slang-rhi` has no features before step 4. Its CI run on Windows confirmed the former assumption RSA-10 of `docs/design/slang-rhi-sys.md` (Section 7.3 of that design).
  4. The device types of `slang-rhi` without the instance record of OptiX: the features, the targets of the sessions, the option of the OptiX headers, the reading of a limit of 0, and the refusals (RHI-42 to RHI-46 of `docs/design/slang-rhi.md`), with the tests of the CPU device and of the compute path of the CUDA device, the helper of RHI-48, and the override of TOOL-61. The step reports the three features of RHI-31 as false on CUDA, even with `optix`, because without the record of RHI-47 a build of instances on OptiX reads records of the wrong size. The step switches the commands of TOOL-60 to the form `slang-rhi/<feature>` and makes `test-rhi` set `SLANG_RUST_OPTIX_INCLUDE_DIR`.
  5. Ray tracing on OptiX in `slang-rhi`: the instance record of OptiX and the wait before the handles (RHI-47 of that design), the report of the features of RHI-31 on CUDA with `optix` that RHI-46 states, the crate documentation of the wait and of the differences of Section 11.6.5 of that design, and the tests of OptiX.
  6. The device types of `slango`: the features, `DeviceType`, the refusals, the walk on PTX and host-callable, the `bool` of one byte, and the tests (SLO-58 to SLO-63 of `docs/design/slango.md`), with the commands of TOOL-60 for `slango` and the change of TOOL-48.
  7. The crate documentation of `slang-rhi-sys`, `slang-rhi`, and `slango`, the crate READMEs, the root `README.md`, and the documents that the exit criteria name, which close the milestone.

  The tests of the CUDA device run in each step that adds them, in the development container on the NVIDIA RTX 4070 with `SLANG_RUST_REQUIRE_CUDA=1`, and the step records their result. Hard Rules 13 and 14 of `AGENTS.md` bind every step. A defect of Slang or slang-rhi that a step meets is recorded in Section 3.12 of `docs/design/slang-compiler.md` or Section 3.1 of `docs/design/slang-rhi.md` and not guarded against.
- Depends on: M14.
- Design document, which exists before any code of the milestone: Sections 3.6 and 5.7 of `docs/design/slang-rhi-sys.md`, Sections 3.2 and 11.6 of `docs/design/slang-rhi.md`, Sections 3.13, 4.9, 6.7, 7.9, 9.10, and 13.10 of `docs/design/slango.md`, Section 3.4 of `docs/design/slang-src.md`, SLC-42 and SLC-43 of `docs/design/slang-compiler.md`, and TOOL-60, TOOL-61, and Section 7.7 of `docs/design/tooling.md`, within ARCH-23 and ARCH-39 of this document.
- Exit criteria: every check passes, including the tests of the CPU device in CI on Linux and Windows, and the tests of the CUDA device with OptiX in the development container with `SLANG_RUST_REQUIRE_CUDA=1`, whose result `AGENTS.md` records. `AGENTS.md`, `README.md`, and this document are updated.

### 15.19. M16: Generated Kernels, Automatic Differentiation, and Tensors

- Deliverables: kernels that `slango` generates around plain Slang functions, with broadcasting over array arguments, automatic differentiation, and tensors. Example 2 gains its broadcasting case and its differentiable function (Section 10).

  Slang offers no API that returns a derivative, so a generated kernel calls `bwd_diff(f)` in Slang source. The design uses the reflection of functions that M9 adds.
- Owner decisions that bind it:
  - On 2026-12-22, the owner decided four points on M16 to M18. This section is their one place, and other documents cite them by number:
    1. The order is M16, M17, M18, and then the release `1.0.0`. M18 delivers the typed bindings of ray tracing pipelines and does not wait for the deferred M12 and M13.
    2. Generated kernels, broadcasting, tensors, and gradients work on both backends of `slango`: on wgpu, and on slang-rhi with Vulkan, D3D12, CUDA, and the CPU. On wgpu, only the kernels that hold a derivative generate SPIR-V through Slang's GLSL route, because naga rejects most derivative kernels with loops on the direct route. The design applies this to the kernels of `backward` (SLO-65 of `docs/design/slango.md`).
    3. In M17, trainable parameters and the optimizer work wherever the gradients of M16 do. Cooperative vectors and `slang.neural` exist on the backend `rhi` only.
    4. A test of cooperative vectors skips with a printed line on a device that does not support them, and fails instead when an environment variable requires them, as ARCH-39 allows for the CUDA device. The design of M17 names the variable and states the exception to ARCH-23.
  - Within these decisions, the design makes these choices, each stated with its reason in the section or rule that its item names, of `docs/design/slango.md` unless the item names another document:
    - A plain function has a run-time API only, whose call sets its arguments by name (Sections 1.5 and 5.7).
    - A module caches one kernel for each signature, which holds no size and no value (SLO-68).
    - Tensors hold `f32`, `i32`, or `u32`, and the parameters of a function are scalars, vectors, matrices, and arrays of them (Sections 7.10 and 8.5).
    - Gradients are reverse mode only and accumulate without an optional feature of the device, through a merge within each thread group on a GPU (SLO-75 and SLO-76).
    - A loop of gradient descent creates no tensor: a program sets the cotangent directly and writes into the tensors that it has (SLO-75 and SLO-79). `slang-rhi` gains an upload into a buffer for it (RHI-49 of `docs/design/slang-rhi.md`).
    - The defects that the probes and the tests of the milestone met are recorded and not guarded against: KB-9 of `docs/design/slang-compiler.md`, NKB-1 to NKB-3 of Section 3.5 of `docs/design/slango.md`, and RKB-20 of `docs/design/slang-rhi.md`.
- Code steps, in this order, each on its own branch with its own CI run, and each merged when it is verified:
  1. The declarations of reflection in `slang-compiler` (SLC-44), and then the lookup: `Module::function` with its checks (SLO-67), the session of functions on the backend `wgpu` (SLO-66), and the composition of a program from several modules on both backends.
  2. The generator with its snapshots, the kernel cache, the limits that `Device::new` requests (SLO-18), and calls in which every argument is a plain value or a tensor without leading dimensions, with `evaluate` and `result` (SLO-64, SLO-68 to SLO-70, SLO-74). This step adds `Tensor<T>` without its views, and its tests on WARP show that generated kernels, each linked from two modules, run on D3D12 and on the backend `wgpu`.
  3. The upload into a buffer of `slang-rhi` (RHI-49), and then the views of `Tensor<T>`, `write` and `fill`, the call shape, broadcasting, `map`, and the dispatch grid (SLO-72, SLO-73, SLO-79).
  4. Gradients: `attach_gradient`, `cotangent`, `backward`, the accumulation in its forms with the contended tests, and the GLSL route on the backend `wgpu` (SLO-65, SLO-71, SLO-75, SLO-76).
  5. The new cases of example 2, the crate documentation with SLO-78, the README of `slango`, the root `README.md`, and the documents that the exit criteria name, which close the milestone.

  Each step adds its tests of SLO-77 for the backend `wgpu`, for the backend `rhi`, and for the CPU and CUDA device types. The tests of the CUDA device run in the development container with `SLANG_RUST_REQUIRE_CUDA=1`.
- Depends on: M9 and M10. The roadmap places M16 after M15.
- Design document, which exists before any code of the milestone: Sections 3.14, 4.10, 5.7, 6.8, 7.10 to 7.12, 8.5, 9.11 to 9.13, 13.3, and 13.11 of `docs/design/slango.md`, with SLO-64 to SLO-79, Section 11.7 of `docs/design/slang-rhi.md`, and SLC-44 in Section 9.6 of `docs/design/slang-compiler.md`.
- Exit criteria: every check passes, including the GPU tier tests of the new cases of example 2 on both backends, and the tests of the CUDA device in the development container. The tests of gradients of Section 13.11 of `docs/design/slango.md` pass on WARP and on hosted Metal. `AGENTS.md`, `README.md`, and this document are updated.

### 15.20. M17: Neural Primitives

- Deliverables: the optimizer Adam over the tensors of M16 on both backends, cooperative vectors in `slang-rhi` and `slango` with a flow that trains through them, the opt-in feature `neural` of `slango` for the module `slang.neural` of Slang, and example 9, which fits a small network to a function.
- Owner decisions that bind it:
  - The neural scope is cooperative vectors (Slang's `CoopVec`), trainable primitives with a SlangPy-style interface of tensors, gradients of Slang functions, and an optimizer loop, and Slang's own `slang.neural` module, which the recorded Slang marks experimental (Section 3.15 of `docs/design/slango.md`).
  - Decisions 3 and 4 of 2026-12-22 (Section 15.19), on the backends and on the tests of cooperative vectors.
  - Within these decisions, the design makes these choices, each stated with its reason in the section or rule that its item names, of `docs/design/slango.md` unless the item names another document:
    - `Adam` is the one optimizer, and no trait for optimizers exists (Section 9.14).
    - No library of layers exists. A layer is a function of plain Slang with a derivative written by hand, which reads its weights from a global buffer (Section 13.12). A `Call` binds the gradient of a tensor to such a kernel (SLO-82).
    - Trained parameters stay in `f32`, and the GPU converts them to and from the `half` matrices of cooperative vectors in each step (SLO-84).
    - `slango` refuses a combination of cooperative vectors that the device does not list, because the driver can end the process for one, and also a training layout on a device without training and cooperative vectors in render and ray tracing pipelines (Section 6.9, SLO-83). `slang-rhi` only reports the combinations of the device (RHI-51 of `docs/design/slang-rhi.md`).
    - `slang.neural` is embedded from the clone of `slang-src` by a build script, and an option of the device turns it on (SLO-85 and SLO-86).
    - A call can bind a buffer to a pointer parameter on Vulkan, CUDA, and the CPU, which the layers of `slang.neural` need and which does not depend on the feature `neural` (SLO-87).
    - The defects that the probes and the code steps of the milestone met are recorded and not guarded against: KB-10 to KB-20 of `docs/design/slang-compiler.md`, RKB-18, RKB-19, and RKB-21 of `docs/design/slang-rhi.md`, and NKB-4 to NKB-6 of Section 3.5 of `docs/design/slango.md`. NKB-6 changes nothing in decision 2 of Section 15.19, by the owner's decision of 2026-12-23 (Section 4.12 of that design).
- Code steps, in this order, each on its own branch with its own CI run, and each merged when it is verified:
  1. `Adam` on both backends and every device type, with `Call::gradient` (SLO-80 to SLO-82, for the parts without cooperative vectors).
  2. Example 9 in its mode `plain`, with its shader, its automated check on both backends (SLO-88), and the override of TOOL-62 for `gpu::fit_function`. Its CI run, with that of step 1, settles SOA-31.
  3. Cooperative vectors in `slang-rhi` (RHI-50 to RHI-53 and RHI-57 of `docs/design/slang-rhi.md`), with the helper of ARCH-40 and the override of TOOL-62 for `gpu::cooperative_vector`.
  4. Cooperative vectors in `slango`, with the training flow and the mode `cooperative` of example 9 (SLO-80, SLO-83, SLO-84, SLO-88, SLO-89).
  5. The addresses, the global barrier, and the experimental option of `slang-rhi` (RHI-54 to RHI-56), and then the pointer parameters and the feature `neural` of `slango` with the commands of TOOL-63 (SLO-85 to SLO-87). The step also adds `neural` to the `# Features` section of the crate documentation, with the licence of the embedded text and Slang's warning, because `check-feature-docs` fails for a feature that the section does not name. Its CI run settled SOA-33 of `docs/design/slango.md` and TA-37 of `docs/design/tooling.md`.
  6. The rest of the crate documentation of `slango` and `slang-rhi`, the crate READMEs, the root `README.md`, and the documents that the exit criteria name, which close the milestone.

  The tests of cooperative vectors and of the CUDA device run in each step that adds them, in the development container with `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS=1` and `SLANG_RUST_REQUIRE_CUDA=1`, and the step records their result. Hard Rules 13 and 14 of `AGENTS.md` bind every step.
- Depends on: M16, and M9 for the metadata of cooperative types.
- Design document, which exists before any code of the milestone: Sections 3.15, 4.11, 4.12, 5.8, 6.9, 7.13, 8.6, 9.14, 9.15, 13.12, and 13.13 of `docs/design/slango.md`, with SLO-80 to SLO-89, Sections 3.3 and 11.8 of `docs/design/slang-rhi.md`, with RHI-50 to RHI-57, and Section 7.8 of `docs/design/tooling.md`, within ARCH-23 and ARCH-40 of this document.
- Exit criteria: every check passes, including the automated check of example 9 on both backends (ARCH-21), and the tests of cooperative vectors and of the CUDA device in the development container with both variables set. SOA-31 and SOA-33 of `docs/design/slango.md` are settled. `AGENTS.md`, `README.md`, and this document are updated.

### 15.21. M18: Typed Bindings for the New Pipeline Kinds

- Deliverables: typed bindings of `slango-macros` for ray tracing pipelines. Those for render pipelines with hull, domain, and geometry stages and for mesh shading pipelines follow M12 and M13, with no milestone assigned.
- Owner decisions that bind it: the new pipeline kinds exist on the slang-rhi backend only, so their typed bindings do too. By decision 1 of 2026-12-22 (Section 15.19), M18 does not wait for M12 and M13, and the release `1.0.0` follows it.
  - Within these decisions, the design makes these choices, each stated with its reason in the section or rule that its item names:
    - Each ray tracing stage gets an enumeration of its entry points, and structs hold the statement of a pipeline and the arguments of a trace (SLM-30 to SLM-34 of `docs/design/slango-macros.md`). The pipeline is not part of the input of the macro (Section 7.10 of that design).
    - Every kernel with a parameter of an acceleration structure is reached through a method that returns `Result`. Every other kernel stays a field (SLM-29).
    - In a module with a ray generation entry point, a ray tracing entry point that the walk rejects is an error at build time (SLM-28), so a file that compiled before can fail (Section 14.7 of that design).
- Depends on: M14.
- Design document, which exists before any code of the milestone: `docs/design/slango-macros.md`, revised, in its Sections 3.11, 5.5, 7.7 to 7.10, and 14.7 with SLM-27 to SLM-34.
- Code steps, in this order, each on its own branch with its own CI run, and each merged when it is verified. Each step corrects the documentation, the migration text, and the sections `# Lints` and `# Limits` of the crate documentation of `slango-macros` that it makes false:
  1. The interface description of `slango`: the ray tracing entry points with their shared global parameters, the parameter kind of an acceleration structure, the walk that takes every binding as used, the errors for refused entry points, and the `ffi` tests of `slango` (SLM-27, SLM-28). It replaces the test `a_kernel_with_an_acceleration_structure_has_no_description` of `slango`, whose statement it makes false. An `ffi` test that compares the interface on DXIL, from reflection alone, confirms the former assumption SLMA-8 of `docs/design/slango-macros.md`. The step also states the limit of generated structs on a CUDA device in `# Limits` (Section 14.6 of `docs/design/slango-macros.md`).

     The step also changes `slango-codegen`, which names every field and variant of the description: its exhaustive `let Interface { .. }`, its matches on `ParameterKind`, two literals of its tests, and the doctest of `generate_precompiled` in `src/lib.rs`. A file that SLM-28 refuses fails from this step on.
  2. The kernels of files with an acceleration structure in `slango-codegen`: the parameter, the method of `Shader`, and their unit tests, with the `gpu` test of `slango-macros` on the backend `wgpu` (SLM-29). This step alone makes a file with both kinds of entry points usable.
  3. The ray tracing items in `slango-codegen`: the enumerations, `ShaderHitGroup`, `RayTracingPipelineOptions`, `RayTracingArgs`, `RayTracingPipeline`, their names and conflicts, the unit tests, and the snapshots (SLM-30 to SLM-34).
  4. The trybuild cases of `slango-macros`, the `gpu` tests and compile-time assertions of the examples package with its feature `optix`, the change of `check-rhi` and `test-rhi` for that feature and for the documentation build of that package, which changes TOOL-53 and TOOL-60 of `docs/design/tooling.md`, and the move of the example `path-tracer` to the typed bindings (Section 10 of `docs/design/slango-macros.md`). Its tests confirm the former assumption SLMA-9 of that design on Direct3D 12 (Section 3.11 of that design).

     The test with OptiX needs a module whose kernel only declares the acceleration structure, or reaches the ray query through an interface. On CUDA, a module whose kernel calls `TraceRayInline` directly does not load (Section 3.11 of `docs/design/slango-macros.md`).
  5. The overview of the ray tracing bindings in the crate documentation of `slango-macros` and `slango-codegen`, with the feature `rhi` that the items need, and the READMEs of both crates. This step closes the milestone.

  The tests on a CUDA device run in the development container with `SLANG_RUST_REQUIRE_CUDA=1`, because no CI runner has one (ARCH-39).
- Exit criteria: every check passes, including the tests that Section 10 of `docs/design/slango-macros.md` names for the ray tracing bindings, on lavapipe and on WARP in CI and on a CUDA device with OptiX in the development container. The example `path-tracer` uses the typed bindings. `AGENTS.md`, `README.md`, and this document are updated.

### 15.22. Later Items

These items are not scheduled and have no design yet:

- A shader target of `slango` configurable per backend, deferred out of M4 (Section 8.5, Section 17, Q-23).
- The custom file system of `slang-compiler`, deferred out of M2 because it serves hosts that keep shaders in a virtual file system and nothing on the roadmap is such a host (Section 8 of `docs/design/slang-compiler.md`).
- Further platforms.

Each one gets a design document when the owner schedules it.

### 15.23. Order Rationale

This subsection is non-normative. Up to M6, each milestone is the smallest step that the next one needs.

The bindings come before the safe crate that wraps them, the safe crate before the library that compiles through it, and compute before rendering, as Section 14.8 explains. Every milestone up to M3 runs headless, so CI tests each one fully before any work that needs a display begins.

From M7 on, compatibility impact sets the order. What a published version locks in comes before the release that publishes it, because a published version cannot be deleted and a later change to it is a breaking release. Additive work follows the releases.

Every user of the first release depends on how M7 makes `slang-compiler-sys` build, link, and record its Slang, and on the crates that M7 adds for a vendored build, so M7 precedes the first release in M8. The forward-compatibility pass of M8 comes before that release, so that the feature `rhi` of M10 can arrive in `slango` without a breaking change where that is cheap.

wgpu staying the default backend is what lets `slango` and its macro crates ship in the first release. The `rhi` backend of M10 adds a feature and leaves the default build as it is, so the first release does not wait for slang-rhi.

M9 and M10 add slang-rhi and the feature `rhi` of `slango` and its macro crates, so they precede the second release in M11. The reflection of M9 is additive, but M16 and M17 depend on it.

M12 to M18 add pipeline kinds, backends, and features without breaking the released API. M15 follows M14 because OptiX runs the ray tracing interface of M14, and comes before M16 because training workloads commonly run on CUDA. M18 comes last before the release `1.0.0`, by the owner's decision 1 of 2026-12-22 (Section 15.19), and its typed bindings wrap the ray tracing pipelines of M14.

On 2026-11-22, the owner deferred M12 until slang-rhi supports tessellation (Section 15.15). On 2026-11-28, the owner deferred M13 for its lower priority, so M14 follows M11 (Section 15.16).

M19, M20, M22, and M23 are additive to the released API, so they need no place before a release. M21 changes the API for programs whose shaders use a `DescriptorHandle`, which the exception to ARCH-41 allows in a minor release (Section 13).

### 15.24. M20: Textures

- Deliverables: textures of `slang-rhi` and `slango` for a renderer. They cover 2D textures, 2D arrays, 3D textures, cubes, and cube arrays with mip levels, formats of high dynamic range and of integers, a query of format support, textures that a shader writes on the backend `rhi`, and samplers with a range of levels, a comparison, and an anisotropy, which `slango` offers on the backend `wgpu` only. `slango-macros` binds each of them.
- The design makes these choices, each stated with its reason in the section or rule that its item names:
  - Read-write textures exist on the backend `rhi` only (SLO-98 of `docs/design/slango.md`).
  - A dispatch cannot read and write the same mip level of the same layer through two parameters (RHI-64 of `docs/design/slang-rhi.md`).
  - The shader answers for the pairs of samplers and textures that it uses, and a bind fails only when no pair can be valid (RHI-69 of that design).
  - No draw goes into a cube texture (RHI-60 and RHI-65 of that design), so `slango` does not generate the mip levels of a cube (SLO-93).
  - No crate offers a copy between textures. New textures get their contents as initial data, and a draw or a kernel computes the mip levels (Section 11.10.8 of `docs/design/slang-rhi.md`).
- Code steps, in this order:
  1. The wrapper of `uploadTextureData` in `slang-rhi-sys` (RSYS-35 of `docs/design/slang-rhi-sys.md`).
  2. The textures and samplers of `slang-rhi` (RHI-60 to RHI-69).
  3. The textures and samplers of `slango` on both backends, with the encoding and the bindings of `slango-macros` (SLO-90 to SLO-99, SLM-45).
  4. The block-compressed formats, which the milestone can leave out.
- Depends on: M10 for textures and M14 for the trace that binds them.
- Design document, which exists before any code of the milestone: Section 11.10 of `docs/design/slang-rhi.md`, Section 6.5 of `docs/design/slang-rhi-sys.md`, Sections 8.1.1 to 8.1.6, 8.3, 9.3, and 13.14 of `docs/design/slango.md`, and Section 7.2 of `docs/design/slango-macros.md`.
- Exit criteria:
  - Every check passes, including the `gpu` tests of Section 11.10.9 of `docs/design/slang-rhi.md` and of SLO-99, on lavapipe and on WARP in CI, and on the CUDA device in the development container with `SLANG_RUST_REQUIRE_CUDA=1`.
  - The assumptions RHA-32 and RHA-34 of `docs/design/slang-rhi.md` and SOA-44 of `docs/design/slango.md` are settled.
  - The recipe `test-rhi-validation` passes, when the Khronos validation layer is installed.
  - `AGENTS.md`, `README.md`, and this document are updated.

### 15.25. M22: Commands and Synchronization

- Deliverables: fences, indirect commands, timestamps, read-back without a wait, and debug groups in `slang-rhi`, and the batch of `slango` on the backend `rhi` with completion, read-back, and timers. `slango-macros` generates methods that record typed kernels and ray tracing pipelines into a batch and run typed kernels indirectly. Section 1.5 of `docs/design/slango.md` lists what the milestone leaves out, such as batches on the backend `wgpu`.
- Depends on: M10, and M14 for the dispatch of rays in a batch.
- Design document, which exists before any code of the milestone: Section 11.12 of `docs/design/slang-rhi.md`, with RHI-90 to RHI-99, Section 6.5 of `docs/design/slang-rhi-sys.md`, with RSYS-45, Sections 5.9, 6.10, 8.7, 9.16, and 13.15 of `docs/design/slango.md`, with SLO-120 to SLO-129, and Section 7.12 of `docs/design/slango-macros.md`, with SLM-55 and SLM-56.
- Exit criteria: every check passes, including the tests of the backend `rhi` that Section 13.15 of `docs/design/slango.md` names as the exit criteria. `AGENTS.md`, `README.md`, and this document are updated.

### 15.26. M19: Link Sessions

- Deliverables: `LinkSession` of `slango` on both backends, with link-time types and constants, specializations of generic entry points, and type conformances, and the methods `Shader::link_modules` and `Shader::from_module` of the bindings of `slango-macros` on the backend `rhi`. A generic entry point does not fail the load of its module.
- Depends on: M10 for the backend `rhi`, M14 for ray tracing pipelines, and M18 for their typed bindings.
- Design document: Sections 3.16, 5.10, 7.14 to 7.16, and 13.16 of `docs/design/slango.md`, with SLO-100 to SLO-109, and Section 7.11 of `docs/design/slango-macros.md`, with SLM-40.
- Exit criteria: every check passes, including the tests that Section 13.16 of `docs/design/slango.md` and Section 10 of `docs/design/slango-macros.md` name for linking, on lavapipe and on WARP in CI. `AGENTS.md` and this document are updated.

### 15.27. M21: Bindless Resources

- Deliverables: a table of buffers, textures, samplers, and acceleration structures in `slang-rhi` and `slango`, whose handles a shader reads from a buffer or a parameter, and the handles in the typed bindings of `slango-macros`. Only Vulkan and D3D12 devices with the feature offer it.
- Depends on: M10, M14 for the acceleration structures, M18 for the typed bindings, and the texture views of Section 11.10 of `docs/design/slang-rhi.md`.
- Design document, which exists before any code of the milestone: Section 11.11 of `docs/design/slang-rhi.md`, with RHI-80 to RHI-89, Sections 5.11, 6.11, 8.9, 9.17, and 13.17 of `docs/design/slango.md`, with SLO-110 to SLO-119, and Section 7.13 of `docs/design/slango-macros.md`, with SLM-50 to SLM-54, within ARCH-23 and ARCH-62 of this document.
- Exit criteria: every check passes, including these tests:
  - `gpu` tests of `slang-rhi` and `slango` in which one dispatch samples at least 300 different small textures, chosen for each pixel by an index buffer, and every value is checked.
  - `gpu` tests of both crates that read several buffers of different lengths through handles in a compute shader and in a closest-hit shader. The tests of the closest-hit shader also skip as the tests of ray tracing do (ARCH-38), and on an old WARP (ARCH-83).
  - `gpu` tests of a texture that an earlier pass of the same encoder draws into and a later one reads by its handle, of a program that drops every resource and the table right after the submission, of each refusal, and of small limits that run out.
  - `gpu` tests of a view of one mip level read by its handle, of a read-write view written by its handle and read back, of a read and a write of disjoint mip levels in one dispatch, of a conflict on one mip level of one layer that is refused, and of a view dropped right after the submission, whose descriptor is not reused before a wait.
  - A printed line and a skip on a device without bindless resources, and a failure there with `SLANG_RUST_REQUIRE_BINDLESS=1` (ARCH-62).
  - Tests under Miri with the fake of `slang-rhi` that cover the references kept until the submission, the states recorded for each pass, the conflicts, the disjoint layers of one mip level that are accepted, the checks of a handle, and the limits.

  `AGENTS.md`, `README.md`, and this document are updated.

### 15.28. M23: Spheres, Swept Spheres, and Opacity Micromaps

- Deliverables: spheres and linear swept spheres as geometry of bottom-level acceleration structures, and opacity micromaps for triangles, in `slang-rhi` and on the backend `rhi` of `slango`, with a generated method of `slango-macros` that reaches the new settings of a ray tracing pipeline.
- Depends on: M14, M15, and M18.
- Design document, which exists before any code of the milestone: Section 11.13 of `docs/design/slang-rhi.md`, Section 8.8 of `docs/design/slango.md`, Section 7.8 of `docs/design/slango-macros.md`, and Section 6.5 of `docs/design/slang-rhi-sys.md`, within ARCH-23 and ARCH-82 of this document.
- Exit criteria: every check passes, including the tests of opacity micromaps on Vulkan and of all three features on a CUDA device with OptiX in the development container. The documentation states that this project has not run spheres or swept spheres on Vulkan hardware, and that no D3D12 device of the crate offers them. `AGENTS.md`, `README.md`, and this document are updated.

## 16. Assumptions to Confirm

Each row is a fact that comes from research that was not independently confirmed. A section that relies on one of them cites its identifier.

The design document or milestone in the last column confirms or corrects it, and the change that does so removes the row. An identifier is never reused.

| Identifier | Assumption | What depends on it | Where it is confirmed |
| --- | --- | --- | --- |
| A-6 | The build script of a dependency cannot set the rpath of the final binary | Section 4.4 | Section 10 of `docs/design/slang-compiler-sys.md`, if a change of it proposes an rpath. The recipes put the library path on the command line instead (SCS-32), which does not rely on A-6 |
| A-11 | wgpu offers a shader passthrough path for targets other than SPIR-V | Section 8.5 | The design of the configurable shader target. Section 3.2 of `docs/design/slango.md` confirms the path for SPIR-V |
| A-14 | Slint has no public Vulkan hook, and its wgpu API can change in minor releases | Section 9 | The design of a change that widens the Slint range of SLS-1 of `docs/design/slang-slint.md` or needs a Vulkan hook |
| A-22 | wgpu 30 offers no tessellation or geometry stage, and offers ray tracing pipelines and mesh shaders only as experimental features | Section 14.4 | The designs of M12 and M13, each for the pipeline kind that it adds. The design of M10 adds only compute and vertex plus fragment pipelines, which wgpu 30 offers, and the design of M14 adds ray tracing on the backend `rhi` only, so neither needs the assumption |
| A-28 | On Windows and macOS, the build script of `slang-src` also finds the shared folder under `--target` and with a separate build directory, and every host and target unit of a project share one native build | Section 4.3 | A vendored build on Windows and macOS with `--target` and with a native build (SRCA-9 of `docs/design/slang-src.md`) |
| A-29 | slang-rhi offers a geometry stage on D3D12, although its headers name no such stage or feature, which the tree does not settle. A probe of 2026-11-22 found the geometry stage working on Vulkan and the hull and domain stages broken on Vulkan and, by a reading, on D3D12 (Section 15.15) | Section 14.4 | The design of M12 |

A-25, that docs.rs builds crates without network access, is confirmed by the documentation of docs.rs (Section 9.4 of `docs/design/tooling.md`).

A-23, that Slang offers no reflection of hit groups, is confirmed (Section 15.17).

A-9, on SlangPy's portable core, is confirmed by its source for generated kernels, their cache, broadcasting, tensors, and gradients. A-24, that a derivative comes from compiling `bwd_diff(f)` or `fwd_diff(f)` in Slang source, is confirmed by probes (Section 3.14 of `docs/design/slango.md`).

A-26, on the module `slang.neural` and its experimental flag, and the part of A-22 on cooperative vectors are confirmed (Section 3.15 of `docs/design/slango.md`). The part of A-29 on cooperative vectors is refuted by a reading: slang-rhi reports them on D3D12 only through NVAPI, which the build turns off (Section 3.3 of `docs/design/slang-rhi.md`).

Section 3 of `docs/design/slang-rhi-sys.md` confirms A-15, A-16, A-19, and A-20, extends A-20 by the downloads of a prebuilt Slang, WinPixEventRuntime, the Vulkan headers, Aftermath, and GLFW, and corrects A-21: ray queries exist on D3D12, Metal, and Vulkan, not only on Metal, and the rest of A-21 that the tree does not settle is A-29.

## 17. Open Questions

Each row is a question that this document leaves open. The design document in the third column answers it before or during the milestone in the fourth column, and the change that answers it removes the row. An identifier is never reused.

| Identifier | Question | Owning design document | Milestone |
| --- | --- | --- | --- |
| Q-16 | Does each crate other than `slang-compiler`, `slango`, `slang-slint`, `slango-macros`, `slango-codegen`, `slang-rhi-sys`, and `slang-rhi` emit logs, and through which crate? | Each later crate's design document | The milestone of each later crate |
| Q-19 | Which unsafe code would `slango` need for shader passthrough or another later feature, and why? | The design of the configurable shader target | The milestone of that target |
| Q-23 | How is the shader target configured per backend? | The design of the configurable shader target | Deferred with no milestone assigned (Section 15.22) |
| Q-24 | Can the windows of examples 3 and 4 be checked headless, and how? | A design document, written when a CI runner can show a window | Not scheduled |

SLO-37 of `docs/design/slango.md` answers Q-36: the slang-rhi backend of `slango` compiles to the target that slang-rhi chooses for each device backend, SPIR-V on Vulkan and DXIL on D3D12, because each load compiles in a session that reproduces the device's own session (RHI-30 of `docs/design/slang-rhi.md`). The answer does not settle Q-23, which concerns the backend `wgpu`.

Q-39 is answered by the owner's decision of 2026-11-17: `slang-rhi-sys` always uses the vendored Slang, so the feature `rhi` of `slango` implies `vendored` (Section 4.1 of `docs/design/slang-rhi-sys.md`). Q-35 is answered for Linux with the Vulkan backend, which builds without any download (Section 5.2 of that design), and by the owner's decisions of 2026-11-18 for Windows and macOS: Windows is to build the D3D12 backend offline, and macOS stays without slang-rhi until Slang's tree holds a newer metal-cpp (Sections 4.1, 7.3, and 7.4 of that design).

Q-29, the design of the path-tracing demo, is answered by the owner's decision of 2026-11-28 that example 6 is headless, which Section 15.17 states. The design of M14 designs the rest of the demo.

Q-41, whether the owner accepts the exception of ARCH-39 for the tests of the CUDA device, is answered by the owner's decision 3 of 2026-12-08 (Section 15.18).

Q-37 and Q-40 are answered by the owner's decisions of 2026-12-22 (Section 15.19). Decisions 2 and 3 give the backends of generated kernels, gradients, tensors, and the neural primitives, and by decision 1, M18 does not wait for M12 and M13.

Q-32, whether the in-process loader of `slang-glslang-sys` gives a vendored build optimized SPIR-V on Linux, Windows, and macOS, is answered yes for the hosted runners of the three platforms by the vendored tests of `slang-compiler` and `slang-glslang-sys` (Section 9 of `docs/design/slang-glslang-sys.md`).

## 18. Security Considerations

The threat model has five parts:

1. An application passes shader source, module names, include paths, and module search paths that an attacker controls to `slang-compiler` or `slango`. The attacker chooses their content but not the code of the application or of these crates.
2. An agent introduces a defect into unsafe code or into a generated declaration, which turns a malformed input or a misuse into undefined behaviour.
3. The build scripts of `slang-compiler-sys`, `slang-src`, `slang-glslang-sys`, and `slang-rhi-sys` run on the user's machine with the user's permissions and read environment variables. Every build runs the binding generator with libclang. On the vendored route, `slang-src` clones Slang over the network, and the others run CMake and native builds on the source tree. The CMake build of slang-rhi downloads dependencies by default, which the build script of `slang-rhi-sys` turns off (Section 11 of `docs/design/slang-rhi-sys.md`).
4. A dependency, whether a crate or the native library, contains a defect or a published vulnerability.
5. A CI workflow downloads the Vulkan SDK (Section 7.3 of `docs/design/tooling.md`) and other tools, and an attacker on the network or at the download host tampers with them.

The design addresses each part, mostly through the rules that Section 20 of the coding standard summarizes:

- Untrusted input: `slang-compiler` returns errors instead of panicking (ERR-5), and its design document states which files Slang can read through include paths and module search paths. The crates treat text passed to Slang as trusted input and do not guard against defects of Slang (Section 1.6 of `docs/design/slang-compiler.md`).

  Slang reads standard modules, the files of some options, and downstream compilers directly from the operating system. An application that compiles untrusted source and needs isolation therefore runs the compiler in a separate process (Sections 8.6 and 17 of `docs/design/slang-compiler.md`).
- Unsafe code: the crates rely on the native library matching the bindings, which the generation from the headers of the linked Slang (ARCH-33) and the run-time check (ARCH-34) secure, and on the reference counting and lifetime contracts of the Slang API, which Section 12 of the coding standard constrains. Unsafe code stays in the five crates of Section 3.3, and generated declarations are never written by hand (ARCH-33, COM-9).
- Build scripts: only `slang-src` reaches the network, to clone the recorded commit by its full hash over HTTPS only, without tags or history, and no build script writes outside `OUT_DIR` except into the shared folder in the Cargo target directory (ARCH-35, Section 14 of `docs/design/slang-src.md`). ARCH-27 keeps the vendored build out of the source tree, and ARCH-5 and ARCH-28 stop the build instead of searching for a library elsewhere or falling back.
- Dependencies: the exact version of `slang-src` fixes the recorded commit for each version of the crates that depend on it, the dynamic route links whichever SDK the user installed, and cargo-deny checks the advisories, licences, and sources of every crate, including the dependencies of the generator, which now compile on every user's machine.
- CI: every download whose upstream publishes a SHA-256 checksum is verified against it, as Hard Rule 7 of `AGENTS.md` requires, and `docs/design/tooling.md` specifies how. No file in the repository contains a secret.

These attacks are out of scope:

- A malicious or compromised Slang library or Vulkan SDK runs with the full privileges of the application, so no crate here can constrain it.
- A commit that the user records in a fork of `slang-src` and patches in through `[patch]` is code that the user chose to build, and CMake runs it with the user's permissions, so the crates cannot defend the user against it.
- An attacker who can write into the Cargo target directory can place any library in the shared folder, and can already replace any artifact that Cargo builds there.
- Defects in GPU drivers are outside every crate here.
- Attacks on the repository itself are a matter of access control.

The residual risk has five parts:

1. Slang is a large C++ code base that parses shader source inside the application's process. A memory-safety defect in Slang can be reached by an attacker's shader source, and shader source can make the compiler use unbounded time or memory unless the application limits it.
2. The soundness of the unsafe code rests on judgement rules and on contracts in the Slang documentation that no tool verifies, and Miri cannot run the native library.
3. The custom checkers of `docs/design/tooling.md` do not read every form of documentation or workflow. The rules or parts of rules that no tool checks depend on review, as Section 13 of `docs/design/tooling.md` states.
4. A shader from an untrusted source can abort the process. When its types nest past Slang's limit of 128 levels, a C++ exception escapes Slang, and `slang-compiler` aborts the process on purpose instead of returning an error (Section 11.6 of `docs/design/slang-compiler.md`). An application that must survive such a shader compiles in a separate process.
5. A vendored build trusts its clone by a git commit hash, which is a SHA-1 hash with detection of the known collision attacks (Section 14 of `docs/design/slang-src.md`), and a Slang other than the recorded one is best effort, so its bindings match it but the safe crates are not tested against it (Section 5.3).

## 19. Operational Considerations

### 19.1. Cargo Features

This table summarizes the Cargo feature `vendored`, which selects the vendored route (Section 4.1). It is off by default in every crate that has it. Each crate's design document defines its own features, and the rows cite them.

| Crate | Feature `vendored` |
| --- | --- |
| `slang-compiler-sys` | Enables the optional dependency `slang-src` and selects the vendored route (SCS-50 of `docs/design/slang-compiler-sys.md`) |
| `slang-compiler` | Enables the feature of `slang-compiler-sys` and the dependency `slang-glslang-sys`, and installs its loader on every global session (SGL-12 of `docs/design/slang-glslang-sys.md`) |
| `slango`, `slango-codegen`, and `slang-slint` | Forwards the feature to the crate below |
| `slango-macros` | Forwards the feature to the copy of Slang that the macro links on the host, whose features Cargo resolves apart from the program's copy, so a program without a Vulkan SDK at build time enables it on both `slango` and `slango-macros`. Both copies share the shared folder (Section 8 of `docs/design/slang-src.md`) |

`slang-src`, `slang-glslang-sys`, and `slang-bindgen` have no Cargo features. `--all-features` enables `vendored`, so the recipes pass an explicit list of features (`docs/design/tooling.md`).

`slang-rhi-sys` and `slang-rhi` have no feature `vendored`. They always enable it through their dependencies, so a build graph that holds either links the vendored Slang (Section 4.1 of `docs/design/slang-rhi-sys.md`). From M15, they and `slango` have the opt-in features `cuda`, `optix`, and `cpu` of the device types of Section 15.18 (RSYS-20 of `docs/design/slang-rhi-sys.md`, RHI-42 of `docs/design/slang-rhi.md`, SLO-58 of `docs/design/slango.md`). From M17, `slango` also has the opt-in feature `neural` (SLO-85 of that design).

### 19.2. Environment Variables

This table lists every environment variable that a user sets to control how Slang is obtained, with its behaviour when unset. `slang-src` has no environment variable of its own (SRC-21 of `docs/design/slang-src.md`). The design document of each crate lists every variable that its build script reads.

| Variable | Read by | Behaviour when unset |
| --- | --- | --- |
| `VULKAN_SDK` | The build script of `slang-compiler-sys` on the dynamic route. The vendored route does not read it. | The build stops with an error that names the variable and the feature `vendored` (ARCH-5) |
| `LIBCLANG_PATH` | The binding generator, in every build | The generator searches the standard locations of libclang, and the build stops with advice when it finds none (Section 7.7 of `docs/design/slang-compiler-sys.md`) |
| `CARGO_NET_OFFLINE` | The build script of `slang-src` | `slang-src` may clone. When `true`, it reaches no network and stops a build that would need to clone (SRC-9 of `docs/design/slang-src.md`) |
| `CARGO_TARGET_DIR` | Cargo, which places the shared folder in the target directory | The target directory of the workspace. Two projects that set it to one directory share one shared folder (Section 9.1 of `docs/design/slang-src.md`) |

### 19.3. Platforms and Minimum Supported Rust Version

Section 12 lists the tested platforms and graphics APIs, and the tier of every other 64-bit target. The workspace declares its minimum supported Rust version (MSRV) in `rust-version`, as DEP-4 of the coding standard requires, and `docs/design/tooling.md` sets its value and the check that verifies it.

### 19.4. Failure Modes

This table lists the failure modes that this document defines, how each is reported, and the recovery.

| Failure | Reported by | Recovery |
| --- | --- | --- |
| No Vulkan SDK on the dynamic route | A build script error that names `VULKAN_SDK` and the feature `vendored` (ARCH-5) | Install the Vulkan SDK and set `VULKAN_SDK`, or enable `vendored` |
| No libclang | A build script error of the generator that names `LIBCLANG_PATH` (Section 9.6 of `docs/design/slang-compiler-sys.md`) | Install libclang or set `LIBCLANG_PATH` |
| The headers of another Slang hold declarations or constructs that the generator's rule set does not cover | A build script error that names each one (Section 9.6 of `docs/design/slang-compiler-sys.md`) | Use the SDK that ships the recorded Slang, or enable `vendored` without a fork of `slang-src` (Section 5.3) |
| No source tree on the vendored route, such as without network access and without a clone in the shared folder | A build script error of `slang-src` that says that a build without `vendored` needs no network access (ARCH-28) | Build once with network access in the same target directory, or build without `vendored` |
| The target differs from the host on the vendored route, or has no link rule for its C++ runtime library | A build script error that names the target triples (Section 9.6 of `docs/design/slang-compiler-sys.md`) | Build on a host of the target, or build without `vendored` |
| The target is not a tested target | A warning of the build script of `slang-compiler-sys`, which Cargo shows when the build fails, and the build information (ARCH-37) | None needed. The build goes on, unsupported |
| The native build of Slang or slang-glslang fails | A build script error that names the command, its exit status, and its log (SYS-4) | Fix the toolchain that the error names |
| The Slang loaded at run time is not the Slang of the build information | An error of `slang-compiler` when it creates a global session (ARCH-34) | Make the dynamic loader find the library of the SDK that the build used |
| The shared library is not found at run time | The operating system's dynamic loader, which stops the program before `main` runs | Run the SDK's setup script on Linux or macOS, or add the SDK to `PATH` on Windows (Section 4.4) |
| Slang rejects a shader | The `Error` of `slang-compiler`, with the diagnostic text (ERR-1, COM-8) | Fix the shader source that the diagnostics name |
| No adapter is found | `ErrorKind::NoAdapter` of `slango` (Section 10 of `docs/design/slango.md`). A test in a GPU tier fails (ARCH-23). | Run on a machine with an adapter, such as lavapipe |

### 19.5. Logs

This document defines no logs. No crate of the workspace emits logs or has a logging dependency (Section 18.5 of `docs/design/slang-compiler.md`, Section 17.5 of `docs/design/slango.md`, SLS-4 of `docs/design/slang-slint.md`, and SLM-4 of `docs/design/slango-macros.md`). `slang-rhi-sys` and `slang-rhi` emit no logs either, and slang-rhi reports its messages through a debug callback that the user supplies (Section 14.5 of `docs/design/slang-rhi.md`). Whether each later crate emits logs is open (Section 17, Q-16).

## 20. References

### 20.1. Normative References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.

### 20.2. Informative References

- [SLANG-RS-26] "Objects must outlive Session?", issue 26 of the FloatyMonkey/slang-rs repository on GitHub, <https://github.com/FloatyMonkey/slang-rs/issues/26>.

## Appendix A. Requirement Summary

This table lists every labelled requirement of this document with a one-line summary. The labels ARCH-2 and ARCH-6 to ARCH-13 belonged to requirements that the design of M7 replaced, and they are not reused.

| Label | Section | Summary |
| --- | --- | --- |
| ARCH-1 | 3.2 | Library crates depend only on the crates that a path of arrows in the diagrams reaches from them. |
| ARCH-3 | 3.4 | A crate's design document is the first task of its milestone and exists before any code. |
| ARCH-4 | 4.2 | The dynamic route reads `VULKAN_SDK`, generates the bindings from its headers, records their build tag, and links its library dynamically. |
| ARCH-5 | 4.2 | On the dynamic route without `VULKAN_SDK`, the build stops with an error that names it and `vendored`, and searches nowhere else. |
| ARCH-14 | 7 | `slang-compiler` depends on no graphics API crate. |
| ARCH-15 | 8.2 | `slango` keeps backend types internal and wgpu types in one separate public module. |
| ARCH-16 | 8.3 | `slango` does not adopt vulkano's `GpuFuture` model. |
| ARCH-17 | 8.4 | `slango-macros` generates code that calls the same core as the runtime API. |
| ARCH-18 | 8.5 | M3 starts with a SPIR-V spike on lavapipe, recorded before the API is designed. |
| ARCH-19 | 8.6 | `slango` uses a wgpu major version that the current Slint release supports. |
| ARCH-20 | 9 | `slang-slint` supports wgpu only and pins a narrow range of Slint versions. |
| ARCH-21 | 10 | Each example has at least one automated check. |
| ARCH-22 | 11 | Tests that need an adapter sit in a `gpu` or `hw_gpu` module. |
| ARCH-23 | 11 | A test in a `gpu` or `hw_gpu` module fails, and never skips, when it finds no adapter, except a test of ray tracing on a device without the feature of slang-rhi that it needs, a test of the CUDA device without a CUDA adapter under ARCH-39, a test of cooperative vectors on a device without them under ARCH-40, a test of bindless resources on a device without them under ARCH-62, a test of M23 under ARCH-82, and three tests of bindless resources on an old WARP under ARCH-83. |
| ARCH-24 | 13 | No crate is published without the owner's explicit go-ahead. |
| ARCH-25 | 15.1 | Work on a milestone's code starts only once its design document exists, and the milestone ends only when its exit criteria hold. |
| ARCH-26 | 3.2 | No library crate depends on an example, and only a `-sys` crate depends on `slang-bindgen`, as a build or development dependency. |
| ARCH-27 | 4.3 | With `vendored`, Slang is built with CMake from a copy of the tree of `slang-src`, inside `OUT_DIR` or the shared folder, with bindings from that build, and linked statically. |
| ARCH-28 | 4.3 | The vendored route never falls back to the dynamic route and never reads `VULKAN_SDK`. |
| ARCH-29 | 5.1 | The recorded commit lives only in `slang-src`, the SDK version of CI only in the CI configuration, and CI fails when their Slang differs. |
| ARCH-30 | 5.2 | Moving the recorded Slang updates the CI SDK, `slang-src`, and its exact requirements, fixes the breakage, and runs every check in one change. |
| ARCH-31 | 5.3 | The crates target only the recorded Slang, and nothing relaxes the generator or the run-time check for another version. |
| ARCH-32 | 5.2 | A release after a move of the recorded Slang publishes `slang-src` and every dependent, as a minor release, or as a major one when the move breaks what ARCH-41 covers. |
| ARCH-33 | 6.2 | The binding generator produces every generated item from the headers of the Slang that the same build links. |
| ARCH-34 | 5.1 | `slang-compiler` checks that the loaded Slang reports the build tag of the build information. |
| ARCH-35 | 4.3 | Only `slang-src` reaches the network during a build, only to clone the recorded commit by its hash, and no build script writes outside `OUT_DIR` except into the shared folder in the Cargo target directory. |
| ARCH-36 | 13 | Every crate carries the licence of its kind from its creation. |
| ARCH-37 | 12 | An untested target never stops a build and gets a statement that it is untested and unsupported, and a build stops for its target only where a correct build is impossible. |
| ARCH-38 | 11 | A skipped test of ray tracing prints what it lacks and on which adapter, fails when `SLANG_RUST_REQUIRE_RAY_TRACING` holds `1`, and every CI job that runs such tests sets it. |
| ARCH-39 | 11 | A test of the CUDA device skips with one line when slang-rhi lists no CUDA adapter, and fails instead when `SLANG_RUST_REQUIRE_CUDA` is `1`, which no CI job sets. |
| ARCH-40 | 11 | A test of cooperative vectors may skip with one line on a device without them, or without their training where the test needs it, and fails instead when `SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS` is `1`, which no CI job sets. |
| ARCH-41 | 13 | From `1.0.0` on, Semantic Versioning covers the documented public API and the Cargo features, without the generated bindings, raw items, generated text, hidden items, the values of `all()` and of complements of flag types, `unstable-` features, and the wgpu items of `slango` and `slang-slint`, and each crate states this in its documentation. A minor or patch release may refuse input that let a program reach memory it must not reach, or gave wrong results without an error, and each crate that takes input states this too. The release `1.1.0` has an exception for descriptor handles. |
| ARCH-62 | 11 | A test of bindless resources may skip with one line on a device without them, and fails instead when `SLANG_RUST_REQUIRE_BINDLESS` is `1`, which a CI job sets only where its adapter is known to offer the feature. |
| ARCH-82 | 11 | A test of spheres, linear swept spheres, or opacity micromaps may skip with one line on a Vulkan or D3D12 device without the feature, whatever `SLANG_RUST_REQUIRE_RAY_TRACING` holds, unless it tests the refusal for the missing feature. The owner has yet to confirm it. |
| ARCH-83 | 11 | The three tests that WKB-4 of `docs/design/slang-rhi.md` names may skip with one line on a WARP package below 1.0.14 and on a WARP of Windows up to the build 26100, whatever the variables of ARCH-38 and ARCH-62 hold. |
